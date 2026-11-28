//! Host-owned file storage. The coordinator owns metadata; HTTP moves bytes.
pub(crate) mod http;
mod records;

pub(crate) use records::{Progress, RecordTables, Records, Removed, UploadLease};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("a file already exists at that path")]
    PathTaken,
    #[error("the upload is gone")]
    Gone,
    #[error("the upload already started")]
    UploadStarted,
    #[error("could not access storage metadata: {0}")]
    Database(#[from] crate::data::Error),
    #[error("invalid storage record: {0}")]
    Record(#[from] serde_json::Error),
    #[error("storage I/O: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Service(#[from] crate::Error),
}

/// Rules resolved for a plugin's file field before opening the upload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenUpload {
    pub plugin: String,
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub max_size: u64,
    pub accept: Vec<String>,
}

/// The path contains a bearer token; only its hash is stored by the server.
pub struct UploadLink {
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileRecord {
    pub id: String,
    pub plugin: String,
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub content_type: String,
    pub size: u64,
    pub sha256: String,
    pub created_at: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UploadRecord {
    pub id: String,
    #[serde(flatten)]
    pub rules: OpenUpload,
    pub received: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
    pub created_at: u64,
    pub state: UploadState,
    pub token_hash: String,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UploadState {
    Open,
    Failed,
}

pub(crate) struct Folder {
    root: PathBuf,
    _temp: Option<tempfile::TempDir>,
}

impl Folder {
    pub async fn open(directory: Option<&Path>) -> io::Result<Self> {
        let (root, temp) = if let Some(directory) = directory {
            (directory.join("storage"), None)
        } else {
            let temp = tokio::task::spawn_blocking(tempfile::tempdir).await??;
            (temp.path().to_owned(), Some(temp))
        };
        tokio::fs::create_dir_all(root.join("files")).await?;
        tokio::fs::create_dir_all(root.join("uploads")).await?;
        Ok(Self { root, _temp: temp })
    }

    pub fn part(&self, id: &str) -> PathBuf {
        self.root.join("uploads").join(format!("{id}.part"))
    }

    pub fn blob(&self, id: &str) -> PathBuf {
        self.root.join("files").join(format!("{id}.blob"))
    }
}

pub(crate) async fn unlink(path: &Path) -> io::Result<()> {
    match tokio::fs::remove_file(path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(crate) fn random_id() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn token_hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token))
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
