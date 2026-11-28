use super::{Command, Coordinator, FunctionKind, Json, Server, admit};
use crate::{
    actions::caller_storage::Operation,
    identity::CallNote,
    plugins::Loaded,
    storage::{
        self, Claim, FileRecord, Folder, OpenUpload, Removed, UploadLease, UploadLink,
        UploadRecord, UploadStatus,
    },
};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

type Reply<T> = oneshot::Sender<storage::Result<T>>;

pub(crate) enum StorageCommand {
    Open(OpenUpload, Reply<UploadLink>),
    Caller(Arc<Loaded>, Box<Operation>, Reply<Json>),
    OpenAction(Arc<Loaded>, OpenUpload, Reply<UploadLink>),
    Claim(String, Reply<Claim>),
    Upload(String, Reply<UploadRecord>),
    Uploads(Reply<Vec<UploadRecord>>),
    RemoveUploads(Reply<usize>),
    Finish(String, FileRecord, Reply<()>),
    Progress(UploadRecord, Reply<()>),
    File(String, Reply<Option<FileRecord>>),
    ByPath(String, String, Reply<Option<FileRecord>>),
    List(String, Option<String>, Reply<Vec<FileRecord>>),
    ActionFile(String, Reply<(Option<FileRecord>, Arc<Folder>)>),
    BeginStore(
        Arc<Loaded>,
        OpenUpload,
        u64,
        Option<String>,
        Reply<(UploadLease, Arc<Folder>)>,
    ),
    AbortStore(String, Reply<()>),
    Delete(String, Reply<()>),
    RemovePlugin(String, Reply<()>),
}

impl Server {
    pub async fn open_upload(&self, rules: OpenUpload) -> storage::Result<UploadLink> {
        self.storage_call(|reply| StorageCommand::Open(rules, reply))
            .await
    }

    pub async fn storage_file(&self, id: &str) -> storage::Result<Option<FileRecord>> {
        self.storage_call(|reply| StorageCommand::File(id.to_owned(), reply))
            .await
    }

    pub async fn storage_file_by_path(
        &self,
        plugin: &str,
        path: &str,
    ) -> storage::Result<Option<FileRecord>> {
        self.storage_call(|reply| StorageCommand::ByPath(plugin.to_owned(), path.to_owned(), reply))
            .await
    }

    pub async fn list_storage_files(
        &self,
        plugin: &str,
        prefix: &str,
    ) -> storage::Result<Vec<FileRecord>> {
        self.storage_call(|reply| {
            StorageCommand::List(plugin.to_owned(), Some(prefix.to_owned()), reply)
        })
        .await
    }

    pub async fn delete_storage_file(&self, id: &str) -> storage::Result<()> {
        self.storage_call(|reply| StorageCommand::Delete(id.to_owned(), reply))
            .await
    }

    pub async fn remove_plugin_storage(&self, plugin: &str) -> storage::Result<()> {
        self.storage_call(|reply| StorageCommand::RemovePlugin(plugin.to_owned(), reply))
            .await
    }

    pub(crate) async fn claim_upload(&self, token: String) -> storage::Result<Claim> {
        self.storage_call(|reply| StorageCommand::Claim(token, reply))
            .await
    }

    pub(crate) async fn upload_record(&self, token: String) -> storage::Result<UploadRecord> {
        self.storage_call(|reply| StorageCommand::Upload(token, reply))
            .await
    }

    pub(crate) async fn storage_uploads(&self) -> storage::Result<Vec<UploadStatus>> {
        let records = self.storage_call(StorageCommand::Uploads).await?;
        storage::describe_uploads(&self.storage_folder, records).await
    }

    pub(crate) async fn remove_storage_uploads(&self) -> storage::Result<usize> {
        self.storage_call(StorageCommand::RemoveUploads).await
    }

    pub(crate) async fn finish_upload(
        &self,
        upload: &str,
        file: FileRecord,
    ) -> storage::Result<()> {
        self.settle_upload(|reply| StorageCommand::Finish(upload.to_owned(), file, reply))
            .await
    }

    pub(crate) async fn record_upload_progress(&self, record: UploadRecord) -> storage::Result<()> {
        self.settle_upload(|reply| StorageCommand::Progress(record, reply))
            .await
    }

    async fn storage_call<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> StorageCommand,
    ) -> storage::Result<T> {
        storage_call(&self.commands, command).await
    }

    async fn settle_upload(
        &self,
        command: impl FnOnce(Reply<()>) -> StorageCommand,
    ) -> storage::Result<()> {
        settle_upload(&self.commands, command).await
    }
}

pub(crate) async fn storage_call<T>(
    commands: &mpsc::Sender<Command>,
    command: impl FnOnce(Reply<T>) -> StorageCommand,
) -> storage::Result<T> {
    let (reply, wait) = oneshot::channel();
    admit(commands, Command::Storage(Box::new(command(reply))))?;
    wait.await.map_err(|_| crate::Error::Closed)?
}

pub(crate) async fn settle_upload(
    commands: &mpsc::Sender<Command>,
    command: impl FnOnce(Reply<()>) -> StorageCommand,
) -> storage::Result<()> {
    // A full queue may refuse a new upload, but it must not strand bytes
    // whose request was already admitted.
    let (reply, wait) = oneshot::channel();
    commands
        .send(Command::Storage(Box::new(command(reply))))
        .await
        .map_err(|_| crate::Error::Closed)?;
    wait.await.map_err(|_| crate::Error::Closed)?
}

impl Coordinator {
    pub(super) async fn caller_storage(
        &self,
        note: &CallNote,
        expected: Option<FunctionKind>,
        args: &Json,
    ) -> Result<Json, String> {
        let name = args["operation"].as_str().unwrap_or_default();
        let kind = if name == "storage.upload" {
            FunctionKind::Mutation
        } else {
            FunctionKind::Query
        };
        let owner = note
            .window_plugin
            .as_deref()
            .filter(|owner| expected == Some(kind) && args["plugin"] == *owner)
            .ok_or("A matching window action continuation is required for storage")?;
        let loaded = self.plugins.as_ref().ok_or("No plugins are loaded")?;
        let operation = Operation::new(
            name,
            &args["payload"],
            loaded,
            owner,
            self.runner.public_url(),
        )
        .map_err(|error| error.to_string())?;
        operation
            .run(&self.storage_records, &self.database)
            .await
            .map_err(|error| error.to_string())
    }

    async fn run_caller_storage(
        &self,
        generation: &Arc<Loaded>,
        operation: Operation,
    ) -> storage::Result<Json> {
        if let Operation::Upload { rules, .. } = &operation {
            check_generation(self.plugins.as_ref(), generation, &rules.plugin)?;
        }
        operation.run(&self.storage_records, &self.database).await
    }

    pub(super) async fn storage_command(&mut self, command: StorageCommand) {
        let records = &mut self.storage_records;
        let db = &self.database;
        match command {
            StorageCommand::Caller(generation, operation, reply) => {
                if !reply.is_closed() {
                    let result = self.run_caller_storage(&generation, *operation).await;
                    let _ = reply.send(result);
                }
            }
            StorageCommand::Open(rules, reply) => {
                let _ = reply.send(records.open(db, rules).await);
            }
            StorageCommand::OpenAction(generation, rules, reply) => {
                let result =
                    match check_generation(self.plugins.as_ref(), &generation, &rules.plugin) {
                        Ok(()) => records.open(db, rules).await,
                        Err(error) => Err(error),
                    };
                let _ = reply.send(result);
            }
            StorageCommand::Claim(token, reply) => {
                let _ = reply.send(records.claim(db, &token).await);
            }
            StorageCommand::Upload(token, reply) => {
                let _ = reply.send(records.upload(db, &token).await);
            }
            StorageCommand::Uploads(reply) => {
                let _ = reply.send(records.uploads(db).await);
            }
            StorageCommand::RemoveUploads(reply) => {
                let result = records.remove_uploads(db).await;
                let folder = self.storage_folder.clone();
                self.storage_unlinks.spawn(async move {
                    let result = async {
                        let removed = result?;
                        let count = removed.upload_count();
                        removed.unlink(&folder).await?;
                        Ok(count)
                    }
                    .await;
                    let _ = reply.send(result);
                });
            }
            StorageCommand::Finish(upload, file, reply) => {
                let _ = reply.send(records.finish(db, &upload, file).await);
            }
            StorageCommand::Progress(record, reply) => {
                let _ = reply.send(records.progress(db, record).await);
            }
            StorageCommand::File(id, reply) => {
                let _ = reply.send(records.file(db, &id).await);
            }
            StorageCommand::ActionFile(id, reply) => {
                let result = records.file(db, &id).await;
                let _ = reply.send(result.map(|file| (file, self.storage_folder.clone())));
            }
            StorageCommand::BeginStore(generation, rules, length, declared_type, reply) => {
                Box::pin(self.begin_action_store(&generation, rules, length, declared_type, reply))
                    .await;
            }
            StorageCommand::AbortStore(id, reply) => {
                let _ = reply.send(Box::pin(records.abort_store(db, &id)).await);
            }
            StorageCommand::ByPath(plugin, path, reply) => {
                let _ = reply.send(records.by_path(db, &plugin, &path).await);
            }
            StorageCommand::List(plugin, prefix, reply) => {
                let _ = reply.send(records.list(db, &plugin, prefix.as_deref()).await);
            }
            StorageCommand::Delete(id, reply) => {
                let result = records.delete(db, id).await;
                self.unlink_storage(result, Some(reply));
            }
            StorageCommand::RemovePlugin(plugin, reply) => {
                let result = records.remove_plugins(db, &[plugin]).await;
                self.unlink_storage(result, Some(reply));
            }
        }
    }

    async fn begin_action_store(
        &mut self,
        generation: &Arc<Loaded>,
        rules: OpenUpload,
        length: u64,
        declared_type: Option<String>,
        reply: Reply<(UploadLease, Arc<Folder>)>,
    ) {
        let records = &mut self.storage_records;
        let db = &self.database;
        let result = match check_generation(self.plugins.as_ref(), generation, &rules.plugin) {
            Ok(()) => Box::pin(records.begin_store(db, rules, length, declared_type)).await,
            Err(error) => Err(error),
        };
        if let Err(Ok((lease, _))) =
            reply.send(result.map(|lease| (lease, self.storage_folder.clone())))
        {
            let id = lease.record.id.clone();
            drop(lease);
            if let Err(error) = Box::pin(records.abort_store(db, &id)).await {
                eprintln!("Could not discard storage upload {id}: {error}");
            }
        }
    }

    pub(super) fn unlink_storage(
        &self,
        removed: storage::Result<Removed>,
        reply: Option<Reply<()>>,
    ) {
        let folder = self.storage_folder.clone();
        self.storage_unlinks.spawn(async move {
            let result = match removed {
                Ok(removed) => removed.unlink(&folder).await.map_err(Into::into),
                Err(error) => Err(error),
            };
            if let Some(reply) = reply {
                let _ = reply.send(result);
            }
        });
    }
}

// An in-flight HTTP handler can outlive plugin removal. Check at command
// admission so it cannot create a new upload after cleanup has run.
fn check_generation(
    current: Option<&Arc<Loaded>>,
    generation: &Arc<Loaded>,
    owner: &str,
) -> storage::Result<()> {
    if current.is_some_and(|current| {
        Arc::ptr_eq(current, generation) || current.same_plugin(generation, owner)
    }) {
        return Ok(());
    }
    Err(
        crate::Error::Invalid("storage action belongs to a retired plugin generation".into())
            .into(),
    )
}
