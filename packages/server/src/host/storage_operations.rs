use super::*;
use crate::{
    plugins::Loaded,
    schema,
    storage::{self, FileRecord, OpenUpload},
};

pub(super) fn register(
    ops: &mut OpRegistry,
    tx: &TransactionContext,
    scope: &CallScope,
    writable: bool,
    plugins: Arc<Loaded>,
    owner: &str,
) {
    let operation = StorageOperation {
        tx: tx.clone(),
        scope: scope.clone(),
        writable,
        owner: owner.into(),
        plugins,
    };
    for name in [
        "storage.get",
        "storage.byPath",
        "storage.list",
        "storage.url",
        "storage.upload",
        "storage.delete",
    ] {
        let operation = operation.clone();
        ops.register_async(name, move |payload| {
            Box::pin(operation.clone().run(name, payload))
        })
        .expect("fixed unique operation names");
    }
}

#[derive(Clone)]
struct StorageOperation {
    tx: TransactionContext,
    scope: CallScope,
    writable: bool,
    owner: Arc<str>,
    plugins: Arc<Loaded>,
}

impl StorageOperation {
    async fn run(self, op: &'static str, payload: Json) -> Result<Json, String> {
        let _scope = self.scope.clone().enter().await?;
        let mut shared = self.tx.shared.lock().await;
        let tx = shared
            .as_mut()
            .ok_or("invocation transaction is finished")?;
        let observed = self.tx.observations.lock().await;
        if observed.error.is_some() || self.tx.failure.lock().expect("failure lock").is_some() {
            return Err("an earlier host operation failed".into());
        }
        let mut lease = Operation {
            observed,
            completed: false,
        };
        let result = Box::pin(self.apply(tx, op, &payload)).await;
        lease.completed = true;
        result.map_err(|error| {
            lease.observed.conflict |=
                matches!(&error, storage::Error::Database(error) if error.is_retryable_conflict());
            let message = error.to_string();
            lease.observed.error = Some(message.clone());
            message
        })
    }

    async fn apply(&self, tx: &mut Transaction, op: &str, payload: &Json) -> storage::Result<Json> {
        if !self.writable && matches!(op, "storage.upload" | "storage.delete") {
            return Err(
                crate::Error::Invalid(format!("{op} is only available in mutations")).into(),
            );
        }
        let tables = &self.tx.storage;
        let owner = &*self.owner;
        match op {
            "storage.get" | "storage.url" | "storage.delete" => {
                let id = text(payload, "id")?;
                let Some(key) = tables.file_key(id)? else {
                    return Ok(Json::Null);
                };
                self.tx.reads.lock().await.record(key.clone());
                if op == "storage.delete" {
                    if tables.delete(tx, &key, Some(owner)).await? {
                        self.tx.removed_files.lock().await.push(id.to_owned());
                    }
                    return Ok(Json::Null);
                }
                let file = tables
                    .file(tx, &key)
                    .await?
                    .filter(|file| file.plugin == owner);
                Ok(match op {
                    "storage.url" => json!(file.map(|file| {
                        let origin = self.tx.machines.public_url().unwrap_or_default();
                        format!("{origin}/storage/files/{}", file.id)
                    })),
                    _ => file.map_or(Json::Null, present),
                })
            }
            "storage.byPath" => {
                let path = text(payload, "path")?;
                self.tx.reads.lock().await.filter(
                    tables.files.clone(),
                    vec![
                        ("plugin".into(), json!(owner)),
                        ("path".into(), json!(path)),
                    ],
                );
                Ok(tables
                    .by_path(tx, owner, path)
                    .await?
                    .map_or(Json::Null, present))
            }
            "storage.list" => {
                let prefix = optional_text(payload, "prefix")?;
                self.tx
                    .reads
                    .lock()
                    .await
                    .filter(tables.files.clone(), vec![("plugin".into(), json!(owner))]);
                Ok(Json::Array(
                    tables
                        .list(tx, owner, prefix)
                        .await?
                        .into_iter()
                        .map(present)
                        .collect(),
                ))
            }
            "storage.upload" => self.open_upload(tx, payload).await,
            _ => unreachable!("registry contains only storage operations"),
        }
    }
    async fn open_upload(&self, tx: &mut Transaction, payload: &Json) -> storage::Result<Json> {
        let field = text(payload, "field")?;
        let rules = schema::file_rules(&self.plugins.descriptor["schema"][&*self.owner], field)?;
        let upload = self
            .tx
            .storage
            .open(
                tx,
                OpenUpload {
                    plugin: self.owner.to_string(),
                    field: field.to_owned(),
                    path: optional_text(payload, "path")?.map(str::to_owned),
                    name: optional_text(payload, "name")?.map(str::to_owned),
                    max_size: rules.max_size,
                    accept: rules.accept,
                },
            )
            .await?;
        Ok(json!({ "url": upload.url }))
    }
}

fn optional_text<'a>(payload: &'a Json, key: &str) -> data::Result<Option<&'a str>> {
    payload.get(key).map(|_| text(payload, key)).transpose()
}

fn present(file: FileRecord) -> Json {
    json!({
        "id": file.id, "size": file.size, "type": file.content_type, "name": file.name,
        "path": file.path, "sha256": file.sha256, "field": file.field, "createdAt": file.created_at,
    })
}
