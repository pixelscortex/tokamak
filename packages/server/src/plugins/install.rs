//! Move folders on the plugins volume and keep the old builds until reload commits.

use super::{Catalog, Manifest, catalog, invalid, release::manifest_hash};
use crate::Error;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

const SOURCES_FILE: &str = "plugin-sources.json";

pub(crate) type Sources = BTreeMap<String, Source>;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Source {
    pub repo: String,
    pub release: String,
    pub sha256: String,
    pub manifest_sha256: String,
}

impl Source {
    pub fn public(&self) -> Value {
        json!({"repo": self.repo, "release": self.release})
    }

    pub fn matches_manifest(&self, folder: &Path) -> bool {
        manifest_hash(folder).is_ok_and(|hash| hash == self.manifest_sha256)
    }
}

pub(crate) fn read_sources(directory: Option<&Path>) -> Result<Sources, Error> {
    let Some(directory) = directory else {
        return Ok(Sources::new());
    };
    match File::open(directory.join(SOURCES_FILE)) {
        Ok(file) => serde_json::from_reader(BufReader::new(file))
            .map_err(|error| invalid(format!("Read plugin sources: {error}"))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Sources::new()),
        Err(error) => Err(invalid(format!("Read plugin sources: {error}"))),
    }
}

pub(crate) fn persist_sources(directory: Option<&Path>, sources: &Sources) -> Result<(), Error> {
    let Some(directory) = directory else {
        return Ok(());
    };
    if read_sources(Some(directory))? == *sources {
        return Ok(());
    }
    let failure = |error: &dyn std::fmt::Display| invalid(format!("Save plugin sources: {error}"));
    let file = tempfile::NamedTempFile::new_in(directory).map_err(|error| failure(&error))?;
    serde_json::to_writer(&file, sources).map_err(|error| failure(&error))?;
    file.as_file().sync_all().map_err(|error| failure(&error))?;
    file.persist(directory.join(SOURCES_FILE))
        .map_err(|error| failure(&error))?;
    Ok(())
}

pub(crate) struct Build {
    pub stage: tempfile::TempDir,
    pub source: Source,
}

pub(crate) enum Change {
    Install(BTreeMap<String, Build>),
    Remove(BTreeSet<String>),
}

impl Change {
    pub fn sources(&self, previous: &Sources) -> Sources {
        let mut sources = previous.clone();
        match self {
            Self::Install(builds) => sources.extend(
                builds
                    .iter()
                    .map(|(id, build)| (id.clone(), build.source.clone())),
            ),
            Self::Remove(ids) => sources.retain(|id, _| !ids.contains(id)),
        }
        sources
    }

    pub fn skips(&self, id: &str) -> bool {
        matches!(self, Self::Remove(ids) if ids.contains(id))
    }

    pub fn check(
        &self,
        catalog: &Catalog,
        skipped: &BTreeMap<String, String>,
    ) -> Result<(), Error> {
        match self {
            Self::Install(builds) => {
                for (id, build) in builds {
                    if !catalog.plugins.contains_key(id)
                        || catalog.public_source(id).is_none()
                        || catalog.sources.get(id) != Some(&build.source)
                    {
                        let reason = skipped
                            .get(id)
                            .map(String::as_str)
                            .or_else(|| catalog.scan_skip_reason(id))
                            .unwrap_or("the release build was not selected by the catalog");
                        return Err(invalid(format!("{id}: {reason}")));
                    }
                }
            }
            Self::Remove(ids) => {
                for id in ids {
                    if catalog.plugins.contains_key(id) {
                        return Err(invalid(format!("Plugin {id} is still installed")));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn plan<'a>(&'a self, root: &Path, catalog: &Catalog) -> Result<Plan<'a>, Error> {
        if catalog::artifact_directory(root).is_some()
            || catalog.folders.values().any(|folder| folder == root)
        {
            return Err(invalid(
                "Plugin management requires a folder of plugin builds",
            ));
        }
        let Installed {
            mut folders,
            dependencies,
            identities,
        } = Installed::read(root, catalog)?;
        let mut plan = Plan {
            backups: BTreeSet::new(),
            builds: Vec::new(),
        };
        match self {
            Self::Install(builds) => {
                for (id, build) in builds {
                    let target = root.join(id);
                    if let Some(other) = identities.get(&target)
                        && other != id
                    {
                        return Err(invalid(format!(
                            "The folder for {id} contains plugin {other}"
                        )));
                    }
                    plan.backups
                        .extend(folders.remove(id).into_iter().flatten());
                    if exists(&target)? {
                        plan.backups.insert(target.clone());
                    }
                    plan.builds.push((target, &build.stage));
                }
            }
            Self::Remove(ids) => {
                for id in ids {
                    let dependents: Vec<_> = dependencies
                        .iter()
                        .filter(|(other, deps)| !ids.contains(*other) && deps.contains(id))
                        .map(|(other, _)| other.as_str())
                        .collect();
                    if !dependents.is_empty() {
                        return Err(invalid(format!(
                            "Cannot remove {id}; required by {}",
                            dependents.join(", ")
                        )));
                    }
                    let folders = folders
                        .remove(id)
                        .ok_or_else(|| invalid(format!("Plugin is not installed: {id}")))?;
                    plan.backups.extend(folders);
                }
            }
        }
        Ok(plan)
    }
}

struct Installed {
    folders: BTreeMap<String, BTreeSet<PathBuf>>,
    dependencies: BTreeMap<String, BTreeSet<String>>,
    identities: BTreeMap<PathBuf, String>,
}

impl Installed {
    fn read(root: &Path, catalog: &Catalog) -> Result<Self, Error> {
        let mut folders = BTreeMap::<String, BTreeSet<PathBuf>>::new();
        let mut dependencies = BTreeMap::<String, BTreeSet<String>>::new();
        let mut identities = BTreeMap::new();
        // Include skipped and duplicate builds when checking what is on disk.
        for folder in catalog::plugin_folders(root, false)? {
            if let Some(artifact) = catalog::artifact_directory(&folder)
                && let Ok(manifest) = Manifest::read(&artifact)
            {
                let plugin = manifest.plugin;
                dependencies
                    .entry(plugin.id.clone())
                    .or_default()
                    .extend(plugin.depends.into_keys());
                folders
                    .entry(plugin.id.clone())
                    .or_default()
                    .insert(folder.clone());
                identities.insert(folder, plugin.id);
            }
        }
        for (id, artifact) in &catalog.plugins {
            dependencies
                .entry(id.clone())
                .or_default()
                .extend(artifact.manifest.plugin.depends.keys().cloned());
            let folder = &catalog.folders[id];
            if !identities.contains_key(folder) && exists(folder)? {
                folders
                    .entry(id.clone())
                    .or_default()
                    .insert(folder.clone());
                identities.insert(folder.clone(), id.clone());
            }
        }
        Ok(Self {
            folders,
            dependencies,
            identities,
        })
    }
}

pub(crate) struct Plan<'a> {
    backups: BTreeSet<PathBuf>,
    builds: Vec<(PathBuf, &'a tempfile::TempDir)>,
}

impl Plan<'_> {
    pub fn apply(self, transaction: &mut Folders) -> io::Result<()> {
        for folder in self.backups {
            transaction.back_up(folder)?;
        }
        for (target, stage) in self.builds {
            transaction.place(stage.path(), target)?;
        }
        Ok(())
    }
}

pub(crate) struct Folders {
    backup: tempfile::TempDir,
    old: Vec<(PathBuf, PathBuf)>,
    placed: Vec<PathBuf>,
}

impl Folders {
    pub fn new(root: &Path) -> io::Result<Self> {
        let backup = tempfile::Builder::new()
            .prefix(".plugin-backup-")
            .tempdir_in(root)?;
        Ok(Self {
            backup,
            old: Vec::new(),
            placed: Vec::new(),
        })
    }

    fn back_up(&mut self, original: PathBuf) -> io::Result<()> {
        let saved = self.backup.path().join(format!("old-{}", self.old.len()));
        fs::rename(&original, &saved)?;
        self.old.push((original, saved));
        Ok(())
    }

    fn place(&mut self, stage: &Path, target: PathBuf) -> io::Result<()> {
        fs::rename(stage, &target)?;
        self.placed.push(target);
        Ok(())
    }

    pub fn restore(self) -> io::Result<()> {
        let mut errors = Vec::new();
        for (index, target) in self.placed.into_iter().enumerate() {
            if let Err(error) = fs::rename(target, self.backup.path().join(format!("new-{index}")))
            {
                errors.push(error.to_string());
            }
        }
        for (original, saved) in self.old.into_iter().rev() {
            if let Err(error) = fs::rename(saved, original) {
                errors.push(error.to_string());
            }
        }
        if !errors.is_empty() {
            let backup = self.backup.keep();
            return Err(io::Error::other(format!(
                "Restore plugin folders from {}: {}",
                backup.display(),
                errors.join("; ")
            )));
        }
        Ok(())
    }
}

fn exists(path: &Path) -> Result<bool, Error> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(invalid(error.to_string())),
    }
}
