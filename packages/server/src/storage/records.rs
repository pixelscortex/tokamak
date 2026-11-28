use super::*;
use crate::data::{self, DataSpace, Database, Document, Id, Table, Transaction, json_object};
use serde::de::DeserializeOwned;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use tokio_util::sync::CancellationToken;

const BY_PLUGIN: &str = "by_plugin";
const BY_PATH: &str = "by_path";
const BY_TOKEN: &str = "by_token";
const TOKEN_LIFETIME_MS: u64 = 60 * 60 * 1000;

pub(crate) struct Records {
    files: Table,
    uploads: Table,
    // A second POST must never truncate or append to the first one's part.
    active: HashMap<String, Weak<CancellationToken>>,
}

/// The table handles can enter plugin calls without sharing HTTP leases.
#[derive(Clone)]
pub(crate) struct RecordTables {
    pub files: Table,
    uploads: Table,
}

pub(crate) struct UploadLease {
    pub record: UploadRecord,
    pub cancelled: Arc<CancellationToken>,
}

pub(crate) struct Progress {
    pub received: u64,
    pub length: Option<u64>,
    pub state: UploadState,
}

#[derive(Default)]
pub(crate) struct Removed {
    files: Vec<String>,
    uploads: Vec<String>,
}

impl Removed {
    pub fn files(files: Vec<String>) -> Self {
        Self {
            files,
            ..Self::default()
        }
    }

    pub async fn unlink(self, folder: &Folder) -> io::Result<()> {
        let mut result = Ok(());
        for path in self
            .files
            .iter()
            .map(|id| folder.blob(id))
            .chain(self.uploads.iter().map(|id| folder.part(id)))
        {
            if let Err(error) = unlink(&path).await {
                eprintln!("Could not remove storage file {}: {error}", path.display());
                result = Err(error);
            }
        }
        result
    }
}

impl Records {
    pub async fn initialize(db: &Database) -> Result<Self> {
        let host = DataSpace::plugin("tokamak.host")?;
        let files = host.table(&Table::new("storage_files")?)?;
        let uploads = host.table(&Table::new("storage_uploads")?)?;
        let mut tx = db.begin().await?;
        let result = async {
            tx.define_index(&files, BY_PLUGIN, &["plugin"], false)
                .await?;
            tx.define_index(&files, BY_PATH, &["plugin", "path"], true)
                .await?;
            tx.define_index(&uploads, BY_PLUGIN, &["plugin"], false)
                .await?;
            tx.define_index(&uploads, BY_TOKEN, &["tokenHash"], true)
                .await?;
            Ok(())
        }
        .await;
        write(tx, result).await?;
        Ok(Self {
            files,
            uploads,
            active: HashMap::new(),
        })
    }

    pub fn tables(&self) -> RecordTables {
        RecordTables {
            files: self.files.clone(),
            uploads: self.uploads.clone(),
        }
    }

    pub async fn open(&self, db: &Database, rules: OpenUpload) -> Result<UploadLink> {
        let mut tx = db.begin().await?;
        let result = self.tables().open(&mut tx, rules).await;
        write(tx, result).await
    }

    pub async fn claim(&mut self, db: &Database, token: &str) -> Result<UploadLease> {
        if !valid_id(token) {
            return Err(Error::Gone);
        }

        let mut tx = db.read_only().await?;
        let rows = tx
            .query(&self.uploads)
            .with_index(BY_TOKEN)
            .eq("tokenHash", token_hash(token))
            .limit(1)
            .collect()
            .await;
        tx.rollback().await?;
        let record: UploadRecord = rows?
            .into_iter()
            .next()
            .map(decode)
            .transpose()?
            .ok_or(Error::Gone)?;
        if now().saturating_sub(record.created_at) >= TOKEN_LIFETIME_MS
            || record.state == UploadState::Failed
        {
            return Err(Error::Gone);
        }

        self.active.retain(|_, lease| lease.strong_count() != 0);
        if record.received != 0 || self.active.contains_key(&record.id) {
            return Err(Error::UploadStarted);
        }
        let cancelled = Arc::new(CancellationToken::new());
        self.active
            .insert(record.id.clone(), Arc::downgrade(&cancelled));
        Ok(UploadLease { record, cancelled })
    }

    pub async fn finish(&self, db: &Database, upload_id: &str, file: FileRecord) -> Result<()> {
        let upload = Id::new(self.uploads.clone(), upload_id)?;
        let file_id = Id::new(self.files.clone(), &file.id)?;
        let fields = encode(&file)?;
        let mut tx = db.begin().await?;
        let result = async {
            if tx.get(&upload).await?.is_none() {
                return Err(Error::Gone);
            }
            match tx.insert_keyed(&file_id, fields).await {
                Err(data::Error::UniqueViolation { index }) if index == BY_PATH => {
                    return Err(Error::PathTaken);
                }
                result => {
                    result?;
                }
            }
            tx.delete(&upload).await?;
            Ok(())
        }
        .await;
        write(tx, result).await
    }

    pub async fn progress(&self, db: &Database, upload_id: &str, progress: Progress) -> Result<()> {
        let upload = Id::new(self.uploads.clone(), upload_id)?;
        let mut tx = db.begin().await?;
        let result = async {
            let mut record: UploadRecord = decode(tx.get(&upload).await?.ok_or(Error::Gone)?)?;
            record.received = progress.received;
            record.length = progress.length;
            record.state = progress.state;
            tx.replace(&upload, encode(&record)?).await?;
            Ok(())
        }
        .await;
        write(tx, result).await
    }

    pub async fn file(&self, db: &Database, id: &str) -> Result<Option<FileRecord>> {
        let tables = self.tables();
        let Some(key) = tables.file_key(id)? else {
            return Ok(None);
        };
        let mut tx = db.read_only().await?;
        let result = tables.file(&mut tx, &key).await;
        tx.rollback().await?;
        result
    }

    pub async fn by_path(
        &self,
        db: &Database,
        plugin: &str,
        path: &str,
    ) -> Result<Option<FileRecord>> {
        let mut tx = db.read_only().await?;
        let result = self.tables().by_path(&mut tx, plugin, path).await;
        tx.rollback().await?;
        result
    }

    pub async fn list(&self, db: &Database, plugin: &str, prefix: &str) -> Result<Vec<FileRecord>> {
        let mut tx = db.read_only().await?;
        let result = self.tables().list(&mut tx, plugin, Some(prefix)).await;
        tx.rollback().await?;
        result
    }

    pub async fn delete(&self, db: &Database, id: String) -> Result<Removed> {
        let tables = self.tables();
        let Some(key) = tables.file_key(&id)? else {
            return Ok(Removed::default());
        };
        let mut tx = db.begin().await?;
        let result = tables.delete(&mut tx, &key, None).await;
        let deleted = write(tx, result).await?;
        Ok(Removed::files(deleted.then_some(id).into_iter().collect()))
    }

    pub async fn remove_plugins(&mut self, db: &Database, plugins: &[String]) -> Result<Removed> {
        let mut removed = Removed::default();
        if plugins.is_empty() {
            return Ok(removed);
        }
        let mut tx = db.begin().await?;
        let result = async {
            for plugin in plugins {
                removed
                    .files
                    .extend(remove_owner(&mut tx, &self.files, plugin).await?);
                removed
                    .uploads
                    .extend(remove_owner(&mut tx, &self.uploads, plugin).await?);
            }
            Ok(())
        }
        .await;
        write(tx, result).await?;
        for id in &removed.uploads {
            if let Some(lease) = self.active.remove(id).and_then(|lease| lease.upgrade()) {
                lease.cancel();
            }
        }
        Ok(removed)
    }
}

impl RecordTables {
    pub async fn open(&self, tx: &mut Transaction, rules: OpenUpload) -> Result<UploadLink> {
        if rules.max_size > i64::MAX as u64 {
            return Err(data::Error::Invalid("upload size limit is out of range").into());
        }
        if let Some(path) = &rules.path
            && self.by_path(tx, &rules.plugin, path).await?.is_some()
        {
            return Err(Error::PathTaken);
        }

        let token = random_id()?;
        let record = UploadRecord {
            id: random_id()?,
            rules,
            received: 0,
            length: None,
            created_at: now(),
            state: UploadState::Open,
            token_hash: token_hash(&token),
        };
        let key = Id::new(self.uploads.clone(), &record.id)?;
        let fields = encode(&record)?;
        tx.insert_keyed(&key, fields).await?;
        Ok(UploadLink {
            url: format!("/storage/uploads/{token}"),
        })
    }

    pub fn file_key(&self, id: &str) -> Result<Option<Id>> {
        valid_id(id)
            .then(|| Id::new(self.files.clone(), id).map_err(Into::into))
            .transpose()
    }

    pub async fn file(&self, tx: &mut Transaction, key: &Id) -> Result<Option<FileRecord>> {
        tx.get(key).await?.map(decode).transpose()
    }

    pub async fn by_path(
        &self,
        tx: &mut Transaction,
        plugin: &str,
        path: &str,
    ) -> Result<Option<FileRecord>> {
        tx.query(&self.files)
            .with_index(BY_PATH)
            .eq("plugin", plugin)
            .eq("path", path)
            .limit(1)
            .collect()
            .await?
            .into_iter()
            .next()
            .map(decode)
            .transpose()
    }

    pub async fn list(
        &self,
        tx: &mut Transaction,
        plugin: &str,
        prefix: Option<&str>,
    ) -> Result<Vec<FileRecord>> {
        let mut files = tx
            .query(&self.files)
            .with_index(BY_PLUGIN)
            .eq("plugin", plugin)
            .collect()
            .await?
            .into_iter()
            .map(decode)
            .collect::<Result<Vec<FileRecord>>>()?;
        if let Some(prefix) = prefix {
            files.retain(|file| {
                file.path
                    .as_ref()
                    .is_some_and(|path| path.starts_with(prefix))
            });
        }
        files.sort_unstable_by(|a, b| {
            a.path
                .is_none()
                .cmp(&b.path.is_none())
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(files)
    }

    pub async fn delete(
        &self,
        tx: &mut Transaction,
        key: &Id,
        plugin: Option<&str>,
    ) -> Result<bool> {
        let found = if let Some(plugin) = plugin {
            self.file(tx, key)
                .await?
                .is_some_and(|file| file.plugin == plugin)
        } else {
            tx.get(key).await?.is_some()
        };
        if found {
            tx.delete(key).await?;
        }
        Ok(found)
    }
}

async fn remove_owner(tx: &mut Transaction, table: &Table, plugin: &str) -> Result<Vec<String>> {
    let rows = tx
        .query(table)
        .with_index(BY_PLUGIN)
        .eq("plugin", plugin)
        .collect()
        .await?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        tx.delete(&row.id).await?;
        ids.push(row.id.key().to_owned());
    }
    Ok(ids)
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn encode(record: &impl Serialize) -> Result<data::Object> {
    Ok(json_object(&serde_json::to_value(record)?)?)
}

fn decode<T: DeserializeOwned>(row: Document) -> Result<T> {
    Ok(serde_json::from_value(row.into_json())?)
}

async fn write<T>(tx: Transaction, result: Result<T>) -> Result<T> {
    match result {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
