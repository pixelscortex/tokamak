use super::{Command, Coordinator, FunctionKind, Json, Server, admit};
use crate::storage::{
    self, Claim, FileRecord, OpenUpload, Removed, UploadLink, UploadRecord, UploadStatus,
};
use crate::{actions::caller_storage::Operation, identity::CallNote};
use tokio::sync::oneshot;

type Reply<T> = oneshot::Sender<storage::Result<T>>;

pub(crate) enum StorageCommand {
    Open(OpenUpload, Reply<UploadLink>),
    Caller(Box<Operation>, Reply<serde_json::Value>),
    Claim(String, Reply<Claim>),
    Upload(String, Reply<UploadRecord>),
    Uploads(Reply<Vec<UploadRecord>>),
    RemoveUploads(Reply<usize>),
    Finish(String, FileRecord, Reply<()>),
    Progress(UploadRecord, Reply<()>),
    File(String, Reply<Option<FileRecord>>),
    ByPath(String, String, Reply<Option<FileRecord>>),
    List(String, String, Reply<Vec<FileRecord>>),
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
        self.storage_call(|reply| StorageCommand::List(plugin.to_owned(), prefix.to_owned(), reply))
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
        let (reply, wait) = oneshot::channel();
        admit(&self.commands, Command::Storage(Box::new(command(reply))))?;
        wait.await.map_err(|_| crate::Error::Closed)?
    }

    async fn settle_upload(
        &self,
        command: impl FnOnce(Reply<()>) -> StorageCommand,
    ) -> storage::Result<()> {
        // A full queue may refuse a new upload, but it must not strand bytes
        // whose request was already admitted.
        let (reply, wait) = oneshot::channel();
        self.commands
            .send(Command::Storage(Box::new(command(reply))))
            .await
            .map_err(|_| crate::Error::Closed)?;
        wait.await.map_err(|_| crate::Error::Closed)?
    }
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

    pub(super) async fn storage_command(&mut self, command: StorageCommand) {
        let records = &mut self.storage_records;
        let db = &self.database;
        match command {
            StorageCommand::Caller(operation, reply) => {
                if !reply.is_closed() {
                    let _ = reply.send(operation.run(records, db).await);
                }
            }
            StorageCommand::Open(rules, reply) => {
                let _ = reply.send(records.open(db, rules).await);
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
            StorageCommand::ByPath(plugin, path, reply) => {
                let _ = reply.send(records.by_path(db, &plugin, &path).await);
            }
            StorageCommand::List(plugin, prefix, reply) => {
                let _ = reply.send(records.list(db, &plugin, Some(&prefix)).await);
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
