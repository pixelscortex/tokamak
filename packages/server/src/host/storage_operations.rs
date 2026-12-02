use super::*;
use crate::{
    plugins::Loaded,
    storage::{self, present},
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
                        storage::download_link(self.tx.machines.public_url(), &file)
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
        let rules = storage::upload_rules(
            &self.plugins.descriptor,
            &self.owner,
            text(payload, "field")?,
            optional_text(payload, "path")?.map(str::to_owned),
            optional_text(payload, "name")?.map(str::to_owned),
        )?;
        let upload = self.tx.storage.open(tx, rules).await?;
        Ok(json!({ "url": upload.url }))
    }
}

fn optional_text<'a>(payload: &'a Json, key: &str) -> data::Result<Option<&'a str>> {
    payload.get(key).map(|_| text(payload, key)).transpose()
}
