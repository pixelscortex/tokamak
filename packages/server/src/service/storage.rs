use super::{Command, Coordinator, Server, admit};
use crate::storage::{self, FileRecord, OpenUpload, Progress, Removed, UploadLease, UploadLink};
use tokio::sync::oneshot;

type Reply<T> = oneshot::Sender<storage::Result<T>>;

pub(crate) enum StorageCommand {
    Open(OpenUpload, Reply<UploadLink>),
    Claim(String, Reply<UploadLease>),
    Finish(String, FileRecord, Reply<()>),
    Progress(String, Progress, Reply<()>),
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

    pub(crate) async fn claim_upload(&self, token: String) -> storage::Result<UploadLease> {
        self.storage_call(|reply| StorageCommand::Claim(token, reply))
            .await
    }

    pub(crate) async fn finish_upload(
        &self,
        upload: &str,
        file: FileRecord,
    ) -> storage::Result<()> {
        self.settle_upload(|reply| StorageCommand::Finish(upload.to_owned(), file, reply))
            .await
    }

    pub(crate) async fn record_upload_progress(
        &self,
        upload: &str,
        progress: Progress,
    ) -> storage::Result<()> {
        self.settle_upload(|reply| StorageCommand::Progress(upload.to_owned(), progress, reply))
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
    pub(super) async fn storage_command(&mut self, command: StorageCommand) {
        let records = &mut self.storage_records;
        let db = &self.database;
        match command {
            StorageCommand::Open(rules, reply) => {
                let _ = reply.send(records.open(db, rules).await);
            }
            StorageCommand::Claim(token, reply) => {
                let _ = reply.send(records.claim(db, &token).await);
            }
            StorageCommand::Finish(upload, file, reply) => {
                let _ = reply.send(records.finish(db, &upload, file).await);
            }
            StorageCommand::Progress(upload, progress, reply) => {
                let _ = reply.send(records.progress(db, &upload, progress).await);
            }
            StorageCommand::File(id, reply) => {
                let _ = reply.send(records.file(db, &id).await);
            }
            StorageCommand::ByPath(plugin, path, reply) => {
                let _ = reply.send(records.by_path(db, &plugin, &path).await);
            }
            StorageCommand::List(plugin, prefix, reply) => {
                let _ = reply.send(records.list(db, &plugin, &prefix).await);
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
