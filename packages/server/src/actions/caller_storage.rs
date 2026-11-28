use super::{Json, Loaded, Machines, OpRegistry};
use crate::{
    data::Database,
    schema,
    service::{Command, storage::StorageCommand},
    storage::{self, FileRecord, OpenUpload, Records},
};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const OPERATIONS: [&str; 5] = [
    "storage.get",
    "storage.byPath",
    "storage.list",
    "storage.url",
    "storage.upload",
];

pub(super) fn register(
    ops: &mut OpRegistry,
    commands: &mpsc::WeakSender<Command>,
    loaded: &Arc<Loaded>,
    owner: &str,
    runner: &Arc<Machines>,
    lifetime: &CancellationToken,
) -> Result<(), engine::Error> {
    let owner: Arc<str> = owner.into();
    for name in OPERATIONS {
        let (commands, loaded, owner, runner, lifetime) = (
            commands.clone(),
            loaded.clone(),
            owner.clone(),
            runner.clone(),
            lifetime.clone(),
        );
        ops.register_call(name, move |payload| {
            let (commands, loaded, owner, runner, lifetime) = (
                commands.clone(),
                loaded.clone(),
                owner.clone(),
                runner.clone(),
                lifetime.clone(),
            );
            async move {
                let operation =
                    Operation::new(name, &payload, &loaded, &owner, runner.public_url())
                        .map_err(|error| error.to_string())?;
                let commands = commands.upgrade().ok_or("Server closed")?;
                let (reply, wait) = oneshot::channel();
                tokio::select! {
                    biased;
                    () = lifetime.cancelled() => Err("Caller action cancelled".into()),
                    result = async {
                        commands.send(Command::Storage(Box::new(StorageCommand::Caller(
                            Box::new(operation), reply,
                        )))).await.map_err(|_| "Server closed")?;
                        wait.await.map_err(|_| "Server closed")?
                            .map_err(|error| error.to_string().into())
                    } => result,
                }
            }
        })?;
    }
    Ok(())
}

pub(crate) enum Operation {
    File {
        id: String,
        owner: String,
        url: Option<String>,
    },
    ByPath {
        owner: String,
        path: String,
    },
    List {
        owner: String,
        prefix: Option<String>,
    },
    Upload {
        rules: OpenUpload,
        recover: bool,
    },
}

impl Operation {
    pub(crate) fn new(
        name: &str,
        payload: &Json,
        loaded: &Loaded,
        owner: &str,
        origin: Option<&str>,
    ) -> storage::Result<Self> {
        Ok(match name {
            "storage.get" | "storage.url" => Self::File {
                id: text(payload, "id")?.to_owned(),
                owner: owner.to_owned(),
                url: (name == "storage.url").then(|| origin.unwrap_or_default().to_owned()),
            },
            "storage.byPath" => Self::ByPath {
                owner: owner.to_owned(),
                path: text(payload, "path")?.to_owned(),
            },
            "storage.list" => Self::List {
                owner: owner.to_owned(),
                prefix: optional_text(payload, "prefix")?.map(str::to_owned),
            },
            "storage.upload" => Self::Upload {
                rules: open_rules(loaded, owner, payload)?,
                recover: payload["recover"] == true,
            },
            _ => {
                return Err(
                    crate::Error::Invalid("Unknown caller storage operation".into()).into(),
                );
            }
        })
    }

    pub(crate) async fn run(self, records: &Records, db: &Database) -> storage::Result<Json> {
        Ok(match self {
            Self::File { id, owner, url } => {
                let file = records
                    .file(db, &id)
                    .await?
                    .filter(|file| file.plugin == owner);
                match url {
                    Some(origin) => {
                        json!(file.map(|file| format!("{origin}/storage/files/{}", file.id)))
                    }
                    None => file.map_or(Json::Null, present),
                }
            }
            Self::ByPath { owner, path } => records
                .by_path(db, &owner, &path)
                .await?
                .map_or(Json::Null, present),
            Self::List { owner, prefix } => Json::Array(
                records
                    .list(db, &owner, prefix.as_deref())
                    .await?
                    .into_iter()
                    .map(present)
                    .collect(),
            ),
            Self::Upload { rules, recover } => {
                let link = records.open(db, rules).await?;
                if recover {
                    json!({ "url": link.url, "id": link.file_id })
                } else {
                    json!({ "url": link.url })
                }
            }
        })
    }
}

pub(crate) fn open_rules(
    loaded: &Loaded,
    owner: &str,
    payload: &Json,
) -> storage::Result<OpenUpload> {
    let field = text(payload, "field")?;
    let rules = schema::file_rules(&loaded.descriptor["schema"][owner], field)?;
    Ok(OpenUpload {
        plugin: owner.to_owned(),
        field: field.to_owned(),
        path: optional_text(payload, "path")?.map(str::to_owned),
        name: optional_text(payload, "name")?.map(str::to_owned),
        max_size: rules.max_size,
        accept: rules.accept,
    })
}

pub(crate) fn present(file: FileRecord) -> Json {
    json!({
        "id": file.id, "size": file.size, "type": file.content_type, "name": file.name,
        "path": file.path, "sha256": file.sha256, "field": file.field, "createdAt": file.created_at,
    })
}

fn text<'a>(payload: &'a Json, key: &str) -> storage::Result<&'a str> {
    payload[key]
        .as_str()
        .ok_or_else(|| crate::Error::Invalid(format!("expected {key} to be a string")).into())
}

fn optional_text<'a>(payload: &'a Json, key: &str) -> storage::Result<Option<&'a str>> {
    payload.get(key).map(|_| text(payload, key)).transpose()
}
