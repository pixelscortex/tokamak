//! Fetch and validate public release assets before touching installed builds.

use super::{Artifact, invalid};
use crate::data::DataSpace;
use axum::http::StatusCode;
use flate2::read::MultiGzDecoder;
use reqwest::{Client, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path},
    time::Duration,
};

const INDEX_LIMIT: u64 = 1024 * 1024;
const ARCHIVE_LIMIT: u64 = 64 * 1024 * 1024;
const UNPACKED_LIMIT: u64 = 256 * 1024 * 1024;
const ENTRY_LIMIT: usize = 5_000;
const BATCH_UNPACKED_LIMIT: u64 = 512 * 1024 * 1024;
const BATCH_ENTRY_LIMIT: usize = 20_000;
// Bound tar metadata, padding and trailing gzip data as well as file contents.
const TAR_LIMIT: u64 = UNPACKED_LIMIT + 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
#[error("{reason}")]
pub(crate) struct Failure {
    pub status: StatusCode,
    pub reason: String,
}

impl Failure {
    pub fn input(reason: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, reason)
    }

    pub fn release(reason: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, reason)
    }

    fn upstream(reason: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, reason)
    }

    pub fn local(error: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    }

    pub fn busy() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "A plugin install or remove is already running",
        )
    }

    fn new(status: StatusCode, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct Location {
    pub repo: String,
    pub tag: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Index {
    format_version: u32,
    pub release: String,
    tokamaq: Build,
    pub plugins: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
struct Build {
    commit: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Entry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depends: Option<Vec<String>>,
    file: String,
    pub sha256: String,
    size: u64,
}

pub(crate) struct Release {
    client: Client,
    base: Url,
}

impl Release {
    pub fn new(location: &Location) -> Result<Self, Failure> {
        let (owner, repo) = location
            .repo
            .split_once('/')
            .filter(|(owner, repo)| valid_owner(owner) && valid_repo(repo))
            .ok_or_else(|| Failure::input("Expected a GitHub repository as owner/repo"))?;
        if location.tag.as_deref().is_some_and(|tag| !valid_tag(tag)) {
            return Err(Failure::input("Invalid release tag"));
        }
        let mut base = github()?;
        let release_origin = base.origin();
        let mut path = base
            .path_segments_mut()
            .map_err(|_| Failure::local("Invalid GitHub URL"))?;
        path.extend([owner, repo, "releases"]);
        if let Some(tag) = &location.tag {
            path.extend(["download", tag]);
        } else {
            path.extend(["latest", "download"]);
        }
        drop(path);
        let client = Client::builder()
            .no_proxy()
            .referer(false)
            .user_agent("tokamaq-server")
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(25))
            .redirect(Policy::custom(move |attempt| {
                let url = attempt.url();
                let github = url.scheme() == "https"
                    && url.host_str().is_some_and(|host| {
                        host == "github.com" || host.ends_with(".githubusercontent.com")
                    });
                let fixture = cfg!(debug_assertions)
                    && url.scheme() == "http"
                    && url.origin() == release_origin;
                if (github || fixture) && url.username().is_empty() && url.password().is_none() {
                    Policy::limited(5).redirect(attempt)
                } else {
                    attempt
                        .error("Release assets must redirect to GitHub HTTPS without credentials")
                }
            }))
            .build()
            .map_err(Failure::local)?;
        Ok(Self { client, base })
    }

    pub async fn index(&self) -> Result<Index, Failure> {
        let bytes = self.fetch("plugins.json", INDEX_LIMIT).await?;
        let mut index: Index = serde_json::from_slice(&bytes)
            .map_err(|error| Failure::release(format!("Invalid plugins.json: {error}")))?;
        if index.format_version != 1 || !valid_tag(&index.release) {
            return Err(Failure::release(
                "Unsupported plugin index version or invalid release tag",
            ));
        }
        let mut ids = BTreeSet::new();
        for entry in &mut index.plugins {
            if !valid_id(&entry.id)
                || built_in(&entry.id)
                || !ids.insert(entry.id.as_str())
                || semver::Version::parse(&entry.version).is_err()
                || !entry.file.ends_with(".tar.gz")
                || !valid_repo(&entry.file)
                || entry.sha256.len() != 64
                || !entry.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
                || entry.size == 0
                || entry.size > ARCHIVE_LIMIT
                || entry.depends.iter().flatten().any(|id| !valid_id(id))
            {
                return Err(Failure::release(format!(
                    "Invalid release entry for {}",
                    entry.id
                )));
            }
            entry.sha256.make_ascii_lowercase();
        }
        Ok(index)
    }

    pub async fn download(&self, entry: &Entry) -> Result<Vec<u8>, Failure> {
        let bytes = self.fetch(&entry.file, entry.size).await?;
        if bytes.len() as u64 != entry.size {
            return Err(Failure::release(format!(
                "Archive size mismatch for {}",
                entry.id
            )));
        }
        Ok(bytes)
    }

    async fn fetch(&self, asset: &str, limit: u64) -> Result<Vec<u8>, Failure> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|_| Failure::local("Invalid GitHub URL"))?
            .push(asset);
        let mut response = self.client.get(url).send().await.map_err(|error| {
            Failure::upstream(format!(
                "Could not download {asset} from GitHub: {}",
                error.without_url()
            ))
        })?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::NOT_FOUND
            | StatusCode::GONE
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN => {
                return Err(Failure::release(format!(
                    "Release asset {asset} is not publicly available"
                )));
            }
            status => {
                return Err(Failure::upstream(format!(
                    "GitHub returned {status} for {asset}"
                )));
            }
        }
        let too_large = || Failure::release(format!("Release asset {asset} exceeds {limit} bytes"));
        if response.content_length().is_some_and(|size| size > limit) {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            Failure::upstream(format!(
                "Could not read {asset} from GitHub: {}",
                error.without_url()
            ))
        })? {
            if bytes.len() as u64 + chunk.len() as u64 > limit {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

impl Index {
    pub fn select(&self, requested: &[String]) -> Result<Vec<&Entry>, Failure> {
        if requested.is_empty() {
            return Ok(self.plugins.iter().collect());
        }
        let entries: BTreeMap<_, _> = self
            .plugins
            .iter()
            .map(|entry| (entry.id.as_str(), entry))
            .collect();
        let mut pending = Vec::new();
        for id in requested {
            if !valid_id(id) || built_in(id) {
                return Err(Failure::input(format!("Invalid install plugin ID: {id}")));
            }
            pending.push(
                *entries
                    .get(id.as_str())
                    .ok_or_else(|| Failure::input(format!("Release does not list plugin {id}")))?,
            );
        }
        let mut selected = BTreeSet::new();
        while let Some(entry) = pending.pop() {
            if selected.insert(entry.id.as_str()) {
                pending.extend(
                    entry
                        .depends
                        .iter()
                        .flatten()
                        .filter(|id| !built_in(id))
                        .filter_map(|id| entries.get(id.as_str()).copied()),
                );
            }
        }
        Ok(self
            .plugins
            .iter()
            .filter(|entry| selected.contains(entry.id.as_str()))
            .collect())
    }
}

impl Entry {
    pub fn unpack(
        &self,
        bytes: &[u8],
        root: &Path,
        batch: &mut UnpackBudget,
    ) -> Result<(tempfile::TempDir, String), Failure> {
        if !format!("{:x}", Sha256::digest(bytes)).eq_ignore_ascii_case(&self.sha256) {
            return Err(Failure::release(format!(
                "Archive SHA-256 mismatch for {}",
                self.id
            )));
        }
        let stage = super::install::stage(root).map_err(Failure::local)?;
        unpack(bytes, stage.path(), batch).map_err(|error| {
            Failure::release(format!("Invalid archive for {}: {error}", self.id))
        })?;
        if !stage.path().join("manifest.json").is_file() {
            return Err(Failure::release(format!(
                "Archive for {} needs manifest.json at its root",
                self.id
            )));
        }
        let artifact =
            Artifact::read(stage.path()).map_err(|error| Failure::release(error.to_string()))?;
        let plugin = &artifact.manifest.plugin;
        if plugin.id != self.id || plugin.version != self.version {
            return Err(Failure::release(format!(
                "Manifest ID or version does not match the release entry for {}",
                self.id
            )));
        }
        let hash = manifest_hash(stage.path()).map_err(Failure::local)?;
        Ok((stage, hash))
    }
}

#[derive(Default)]
pub(crate) struct UnpackBudget {
    bytes: u64,
    entries: usize,
}

fn unpack(bytes: &[u8], stage: &Path, batch: &mut UnpackBudget) -> io::Result<()> {
    let stage = stage.canonicalize()?;
    let mut archive = tar::Archive::new(MultiGzDecoder::new(bytes).take(TAR_LIMIT + 1));
    archive.set_ignore_zeros(true);
    let mut total = 0;
    for (index, entry) in archive.entries()?.enumerate() {
        if index >= ENTRY_LIMIT {
            return Err(io::Error::other("Archive contains more than 5,000 entries"));
        }
        batch.entries += 1;
        if batch.entries > BATCH_ENTRY_LIMIT {
            return Err(io::Error::other(
                "Install batch contains more than 20,000 entries",
            ));
        }
        let mut entry = entry?;
        let path = entry.path()?;
        let safe = path.components().all(|part| match part {
            Component::CurDir => true,
            Component::Normal(part) => !part
                .as_encoded_bytes()
                .iter()
                .any(|byte| matches!(byte, b'\\' | b':' | 0)),
            _ => false,
        });
        if !safe || path.as_os_str().is_empty() {
            return Err(io::Error::other(
                "Archive path must stay inside the plugin folder",
            ));
        }
        let target = stage.join(path);
        let kind = entry.header().entry_type();
        if kind.is_dir() && entry.size() == 0 {
            fs::create_dir_all(target)?;
        } else if kind.is_file() {
            total += entry.size().min(UNPACKED_LIMIT + 1);
            if total > UNPACKED_LIMIT {
                return Err(io::Error::other("Unpacked files exceed 256 MiB"));
            }
            batch.bytes += entry.size();
            if batch.bytes > BATCH_UNPACKED_LIMIT {
                return Err(io::Error::other("Unpacked install batch exceeds 512 MiB"));
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if io::copy(&mut entry, &mut File::create_new(target)?)? != entry.size() {
                return Err(io::Error::other("Truncated archive file"));
            }
        } else {
            return Err(io::Error::other(
                "Archive entries must be regular files or directories",
            ));
        }
    }
    if archive.into_inner().limit() == 0 {
        return Err(io::Error::other("Tar stream exceeds its size limit"));
    }
    Ok(())
}

pub(super) fn manifest_hash(artifact: &Path) -> Result<String, crate::Error> {
    let mut file = super::Manifest::open(artifact)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash).map_err(|error| invalid(error.to_string()))?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn valid_id(id: &str) -> bool {
    DataSpace::plugin(id).is_ok()
}

pub(crate) fn built_in(id: &str) -> bool {
    matches!(id, "auth" | "tokamaq.host")
}

fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
}

fn valid_repo(repo: &str) -> bool {
    !repo.is_empty()
        && repo.len() <= 100
        && repo.bytes().any(|byte| byte != b'.')
        && repo
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag != "."
        && !tag.contains("..")
        && !tag
            .contains(|ch: char| ch == '/' || ch == '\\' || ch.is_whitespace() || ch.is_control())
}

fn github() -> Result<Url, Failure> {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("TOKAMAQ_PLUGIN_RELEASES_URL") {
        let url = Url::parse(&value.to_string_lossy()).map_err(Failure::local)?;
        let loopback = url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
        if url.scheme() == "http"
            && loopback
            && url.path() == "/"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
        {
            return Ok(url);
        }
        return Err(Failure::local(
            "Test release URL must be a loopback HTTP origin",
        ));
    }
    Url::parse("https://github.com").map_err(Failure::local)
}
