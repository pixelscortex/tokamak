use engine::PoolConfig;
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use server::{
    Backend,
    data::{DataSpace, Database, Storage, Table, json_object},
    storage::{Error, FileRecord, OpenUpload},
    websocket::{self, HostedWeb, LocalAccess},
};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
    time::timeout,
};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfile bytes";
const OWNER: &str = "1234567890abcdef1234567890abcdef1234567890abcdef1234567890abcdef";

struct Fixture {
    backend: Backend,
    origin: String,
    client: Client,
    stop: oneshot::Sender<()>,
    listener: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    async fn start(root: &Path) -> Self {
        let plugins = root.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let backend = Backend::start_plugins(
            Storage::Disk(root.join("db")),
            PoolConfig::default(),
            &plugins,
        )
        .await
        .unwrap();
        let web_dir = root.join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), "storage test shell").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let origin = format!("http://{address}");
        let web = HostedWeb::configure(Some(web_dir), address).unwrap();
        let (stop, shutdown) = oneshot::channel();
        let listener = tokio::spawn(websocket::serve_with_web(
            listener,
            Arc::clone(backend.server()),
            async move {
                let _ = shutdown.await;
            },
            Some(LocalAccess {
                token: OWNER.into(),
                identity: json!({}),
            }),
            web,
        ));
        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        Self {
            backend,
            origin,
            client,
            stop,
            listener,
        }
    }

    async fn close(self) {
        self.stop.send(()).unwrap();
        self.listener.await.unwrap().unwrap();
        self.backend.close().await.unwrap();
    }

    async fn open(&self, rules: OpenUpload) -> String {
        self.backend.server().open_upload(rules).await.unwrap().url
    }

    async fn post(&self, path: &str, bytes: &'static [u8]) -> Response {
        self.client
            .post(format!("{}{path}", self.origin))
            .body(bytes)
            .send()
            .await
            .unwrap()
    }

    async fn start_upload(&self, path: &str, length: usize, bytes: &'static [u8]) -> Response {
        self.client
            .post(format!("{}{path}", self.origin))
            .header("upload-length", length)
            .header("content-type", "text/plain")
            .header("x-file-name", "started.txt")
            .body(bytes)
            .send()
            .await
            .unwrap()
    }

    async fn head(&self, path: &str) -> Response {
        self.client
            .head(format!("{}{path}", self.origin))
            .header("origin", &self.origin)
            .send()
            .await
            .unwrap()
    }

    async fn patch(&self, path: &str, offset: usize, bytes: &'static [u8]) -> Response {
        self.client
            .patch(format!("{}{path}", self.origin))
            .header("upload-offset", offset)
            .body(bytes)
            .send()
            .await
            .unwrap()
    }

    async fn store(&self, rules: OpenUpload, bytes: &'static [u8]) -> String {
        let path = self.open(rules).await;
        uploaded_id(self.post(&path, bytes).await).await
    }

    fn file_url(&self, id: &str) -> String {
        format!("{}/storage/files/{id}", self.origin)
    }

    async fn file(&self, id: &str) -> FileRecord {
        self.backend
            .server()
            .storage_file(id)
            .await
            .unwrap()
            .unwrap()
    }

    async fn tcp(&self) -> TcpStream {
        TcpStream::connect(self.origin.strip_prefix("http://").unwrap())
            .await
            .unwrap()
    }
}

fn rules(plugin: &str, path: Option<&str>) -> OpenUpload {
    OpenUpload {
        plugin: plugin.into(),
        field: "attachments.file".into(),
        path: path.map(str::to_owned),
        name: None,
        max_size: 1024,
        accept: Vec::new(),
    }
}

async fn uploaded_id(response: Response) -> String {
    assert_eq!(response.status(), 200);
    let value = response.json::<Value>().await.unwrap();
    let id = value["id"].as_str().unwrap();
    assert_eq!(id.len(), 32);
    assert!(
        id.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    id.to_owned()
}

fn dir(root: &TempDir, name: &str) -> PathBuf {
    root.path().join("storage").join(name)
}

fn host_table(name: &str) -> Table {
    DataSpace::plugin("tokamak.host")
        .unwrap()
        .table(&Table::new(name).unwrap())
        .unwrap()
}

#[tokio::test]
async fn stored_bytes_and_metadata_survive_restart_and_are_served_without_a_device_key() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut upload = rules("chat", Some("images/example.png"));
    upload.name = Some("example.png".into());
    upload.accept = vec!["image/*".into()];
    let path = fixture.open(upload).await;
    let response = fixture
        .client
        .post(format!("{}{path}", fixture.origin))
        .header("content-type", "text/plain")
        .header("x-file-name", "ignored.txt")
        .body(PNG)
        .send()
        .await
        .unwrap();
    let id = uploaded_id(response).await;
    let sum = format!("{:x}", Sha256::digest(PNG));
    assert_eq!(
        std::fs::read(dir(&root, "files").join(format!("{id}.blob"))).unwrap(),
        PNG
    );
    assert_eq!(dir(&root, "uploads").read_dir().unwrap().count(), 0);
    let record = fixture.file(&id).await;
    assert_eq!(record.id, id);
    assert_eq!(record.plugin, "chat");
    assert_eq!(record.field, "attachments.file");
    assert_eq!(record.path.as_deref(), Some("images/example.png"));
    assert_eq!(record.name.as_deref(), Some("example.png"));
    assert_eq!(record.content_type, "image/png");
    assert_eq!(record.size, PNG.len() as u64);
    assert_eq!(record.sha256, sum);
    assert!(record.created_at > 0);
    assert_eq!(fixture.post(&path, PNG).await.status(), 410);
    fixture.close().await;

    let fixture = Fixture::start(root.path()).await;
    let url = fixture.file_url(&id);
    check_download(&fixture, &url, &sum).await;
    check_ranges(&fixture, &url).await;
    check_storage_routes(&fixture, &path, &id).await;

    fixture
        .backend
        .server()
        .delete_storage_file(&id)
        .await
        .unwrap();
    assert!(
        fixture
            .backend
            .server()
            .storage_file(&id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!dir(&root, "files").join(format!("{id}.blob")).exists());
    assert_eq!(fixture.client.get(&url).send().await.unwrap().status(), 404);
    fixture.close().await;
}

async fn check_download(fixture: &Fixture, url: &str, sum: &str) {
    assert_eq!(
        fixture
            .client
            .get(format!("{}/account", fixture.origin))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let response = fixture.client.get(url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let headers = response.headers();
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["content-length"], PNG.len().to_string());
    assert!(
        headers["content-disposition"]
            .to_str()
            .unwrap()
            .contains("filename=\"example.png\"")
    );
    assert_eq!(headers["accept-ranges"], "bytes");
    assert_eq!(headers["etag"], format!("\"{sum}\""));
    assert_eq!(
        headers["cache-control"],
        "private, max-age=31536000, immutable"
    );
    assert_eq!(response.bytes().await.unwrap().as_ref(), PNG);
}

async fn check_ranges(fixture: &Fixture, url: &str) {
    let response = fixture.client.head(url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-length"], PNG.len().to_string());
    assert!(response.bytes().await.unwrap().is_empty());
    let response = fixture
        .client
        .get(url)
        .header("range", "bytes=2-5")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(
        response.headers()["content-range"],
        format!("bytes 2-5/{}", PNG.len())
    );
    assert_eq!(response.headers()["content-length"], "4");
    assert_eq!(response.bytes().await.unwrap().as_ref(), &PNG[2..=5]);
    let response = fixture
        .client
        .get(url)
        .header("range", "bytes=-2")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(
        response.bytes().await.unwrap().as_ref(),
        &PNG[PNG.len() - 2..]
    );
    for range in ["bytes=0-0,2-3", "bytes=100-"] {
        let response = fixture
            .client
            .get(url)
            .header("range", range)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 416, "{range}");
        assert_eq!(
            response.headers()["content-range"],
            format!("bytes */{}", PNG.len())
        );
    }
}

async fn check_storage_routes(fixture: &Fixture, upload_path: &str, id: &str) {
    let file_path = format!("/storage/files/{id}");
    let upload_headers = "upload-offset, upload-length, content-type, x-file-name";
    for (path, method, headers) in [
        (upload_path, "POST", upload_headers),
        (upload_path, "PATCH", upload_headers),
        (upload_path, "HEAD", upload_headers),
        (file_path.as_str(), "HEAD", "range"),
    ] {
        let response = fixture
            .client
            .request(
                reqwest::Method::OPTIONS,
                format!("{}{path}", fixture.origin),
            )
            .header("origin", &fixture.origin)
            .header("access-control-request-method", method)
            .header("access-control-request-headers", headers)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 204);
        assert_eq!(
            response.headers()["access-control-allow-origin"],
            fixture.origin
        );
        assert_eq!(response.headers()["access-control-allow-headers"], headers);
    }
    assert_eq!(
        fixture
            .client
            .get(fixture.file_url(&"0".repeat(32)))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    let shell = fixture
        .client
        .get(format!("{}/not-an-api", fixture.origin))
        .send()
        .await
        .unwrap();
    assert_eq!(shell.text().await.unwrap(), "storage test shell");
    assert_eq!(
        fixture
            .client
            .get(format!("{}/storage/not-a-route", fixture.origin))
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test]
async fn streams_a_64_mib_upload() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut upload = rules("chat", None);
    upload.max_size = 64 * 1024 * 1024;
    let path = fixture.open(upload).await;
    let mut socket = fixture.tcp().await;
    socket.write_all(format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", 64 * 1024 * 1024).as_bytes()).await.unwrap();
    let chunk = vec![42; 64 * 1024];
    for _ in 0..1024 {
        socket.write_all(&chunk).await.unwrap();
    }
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    let (_, json) = response.split_once("\r\n\r\n").unwrap();
    let result: Value = serde_json::from_str(json).unwrap();
    let id = result["id"].as_str().unwrap();
    assert_eq!(fixture.file(id).await.size, 64 * 1024 * 1024);
    assert_eq!(
        std::fs::metadata(dir(&root, "files").join(format!("{id}.blob")))
            .unwrap()
            .len(),
        64 * 1024 * 1024
    );
    fixture.close().await;
}

#[tokio::test]
async fn size_and_sniffed_type_refusals_never_publish_a_file() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut upload = rules("chat", Some("big"));
    upload.max_size = 4;
    let path = fixture.open(upload).await;
    // Deliberately never send the final chunk: 413 must arrive before EOF.
    let mut socket = fixture.tcp().await;
    socket.write_all(format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n1234\r\n2\r\n56\r\n").as_bytes()).await.unwrap();
    let mut status = [0; 12];
    timeout(Duration::from_secs(5), socket.read_exact(&mut status))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&status, b"HTTP/1.1 413");
    drop(socket);
    assert_eq!(fixture.patch(&path, 0, b"12").await.status(), 410);
    let mut upload = rules("chat", Some("wrong-type"));
    upload.accept = vec!["application/pdf".into()];
    let path = fixture.open(upload).await;
    let response = fixture
        .client
        .post(format!("{}{path}", fixture.origin))
        .header("content-type", "application/pdf")
        .body(PNG)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(fixture.patch(&path, 0, b"other").await.status(), 410);
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 0);
    assert!(
        fixture
            .backend
            .server()
            .list_storage_files("chat", "")
            .await
            .unwrap()
            .is_empty()
    );
    fixture.close().await;
}

#[tokio::test]
async fn falls_back_to_declared_type_and_request_name_and_allows_unset_paths() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut upload = rules("chat", None);
    upload.accept = vec!["text/plain".into()];
    let path = fixture.open(upload).await;
    let id = uploaded_id(
        fixture
            .client
            .post(format!("{}{path}", fixture.origin))
            .header("content-type", "text/plain; charset=utf-8")
            .header("x-file-name", "café.txt")
            .body("some plain text")
            .send()
            .await
            .unwrap(),
    )
    .await;
    let record = fixture.file(&id).await;
    assert_eq!(record.content_type, "text/plain; charset=utf-8");
    assert_eq!(record.name.as_deref(), Some("café.txt"));
    let response = fixture
        .client
        .head(fixture.file_url(&id))
        .send()
        .await
        .unwrap();
    assert!(
        response.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .contains("filename*=UTF-8''caf%C3%A9%2Etxt")
    );

    assert!(record.path.is_none());
    let other = fixture.store(rules("chat", None), b"some plain text").await;
    assert_ne!(id, other);
    assert_eq!(
        fixture.file(&other).await.content_type,
        "application/octet-stream"
    );
    fixture.close().await;
}

#[tokio::test]
async fn path_index_scopes_to_plugin_and_resolves_racing_uploads() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = "folder/z";
    let first = fixture.open(rules("chat", Some(path))).await;
    let second = fixture.open(rules("chat", Some(path))).await;
    let (one, two) = tokio::join!(
        fixture.post(&first, b"first"),
        fixture.post(&second, b"second")
    );
    let (winner, loser, winner_bytes): (_, _, &[u8]) = if one.status() == 200 {
        (one, two, b"first")
    } else {
        (two, one, b"second")
    };
    let id = uploaded_id(winner).await;
    assert_eq!(loser.status(), 409);
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 1);
    assert_eq!(dir(&root, "uploads").read_dir().unwrap().count(), 0);
    assert_eq!(
        std::fs::read(dir(&root, "files").join(format!("{id}.blob"))).unwrap(),
        winner_bytes
    );
    let server = fixture.backend.server();
    assert!(matches!(
        server.open_upload(rules("chat", Some(path))).await,
        Err(Error::PathTaken)
    ));
    let other = fixture
        .store(rules("notes", Some(path)), b"other plugin")
        .await;
    assert_eq!(
        server
            .storage_file_by_path("notes", path)
            .await
            .unwrap()
            .unwrap()
            .id,
        other
    );
    assert_eq!(
        server
            .storage_file_by_path("chat", path)
            .await
            .unwrap()
            .unwrap()
            .id,
        id
    );

    fixture
        .store(rules("chat", Some("folder/a")), b"earlier path")
        .await;
    fixture
        .store(rules("chat", Some("outside")), b"outside prefix")
        .await;
    let records = server.list_storage_files("chat", "folder/").await.unwrap();
    let paths: Vec<_> = records
        .iter()
        .map(|file| file.path.as_deref().unwrap())
        .collect();
    assert_eq!(paths, ["folder/a", "folder/z"]);
    fixture.close().await;
}

async fn begin_partial(fixture: &Fixture, path: &str) -> TcpStream {
    let mut socket = fixture.tcp().await;
    socket
        .write_all(
            format!(
                "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100\r\n\r\npartial"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    socket
}

async fn populated_part(root: &TempDir, size: u64) -> PathBuf {
    timeout(Duration::from_secs(5), async {
        loop {
            for entry in dir(root, "uploads").read_dir().unwrap() {
                let entry = entry.unwrap();
                if entry.metadata().unwrap().len() == size {
                    return entry.path();
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn disconnect_retains_progress_and_expiry_survives_restart() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", Some("partial"))).await;
    let expired = fixture.open(rules("chat", Some("expired"))).await;
    let expired_resume = fixture.open(rules("chat", Some("expired-resume"))).await;
    assert_offset(
        &fixture.start_upload(&expired_resume, 4, b"1").await,
        204,
        1,
    );
    let socket = begin_partial(&fixture, &path).await;
    let part = populated_part(&root, 7).await;
    assert_eq!(fixture.post(&path, b"second POST").await.status(), 409);
    drop(socket);
    // A cleanly truncated TCP request still leaves the disk bytes and row.
    // Wait for its upload lease to settle by allowing the server to shut down.
    fixture.close().await;

    assert_eq!(std::fs::read(&part).unwrap(), b"partial");
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 0);
    age_uploads(&root, &part, &path).await;

    let fixture = Fixture::start(root.path()).await;
    assert_eq!(
        fixture.post(&expired, b"no longer valid").await.status(),
        410
    );
    assert_eq!(fixture.head(&expired_resume).await.status(), 410);
    assert_eq!(
        fixture.patch(&expired_resume, 1, b"234").await.status(),
        410
    );
    let remaining = fixture
        .client
        .get(format!("{}/storage/control/uploads", fixture.origin))
        .bearer_auth(OWNER)
        .send()
        .await
        .unwrap()
        .json::<Vec<server::storage::UploadStatus>>()
        .await
        .unwrap();
    assert!(
        remaining
            .iter()
            .any(|row| row.path.as_deref() == Some("expired-resume") && row.received == 1)
    );
    assert_offset(&fixture.head(&path).await, 204, 7);
    let rest: &'static [u8] = &[b'x'; 93];
    let expected = [b"partial".as_slice(), rest].concat();
    let id = uploaded_id(fixture.patch(&path, 7, rest).await).await;
    assert_file(&fixture, &id, &expected).await;
    fixture.close().await;
}

async fn age_uploads(root: &TempDir, part: &Path, upload_url: &str) {
    let table = host_table("storage_uploads");
    let mut db = Database::open(Storage::Disk(root.path().join("db")))
        .await
        .unwrap();
    let mut tx = db.begin().await.unwrap();
    let rows = tx.query(&table).collect().await.unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        let key = row.id.clone();
        let mut data = row.into_json();
        match data["path"].as_str().unwrap() {
            "partial" => {
                assert_eq!(data["received"], 7);
                assert_eq!(data["length"], 100);
                assert_eq!(data["state"], "open");
                assert_eq!(
                    part.file_stem().unwrap().to_str().unwrap(),
                    data["id"].as_str().unwrap()
                );
                let token = upload_url.rsplit('/').next().unwrap();
                assert_eq!(token.len(), 32);
                assert_eq!(data["tokenHash"], format!("{:x}", Sha256::digest(token)));
                assert!(!data.to_string().contains(token));
                // Model a process restart after advancing the part but before
                // updating its record, and prove resume works past one hour.
                data["received"] = json!(0);
                data["createdAt"] = json!(data["createdAt"].as_u64().unwrap() - 3_600_001);
            }
            "expired" => {
                data["createdAt"] = json!(data["createdAt"].as_u64().unwrap() - 3_600_001);
            }
            "expired-resume" => {
                data["createdAt"] = json!(data["createdAt"].as_u64().unwrap() - 86_400_001);
            }
            path => panic!("unexpected upload path {path}"),
        }
        let fields = data.as_object_mut().unwrap();
        fields.remove("_id");
        fields.remove("_creationTime");
        tx.replace(&key, json_object(&data).unwrap()).await.unwrap();
    }
    tx.commit().await.unwrap();
    db.close().await.unwrap();
}

#[tokio::test]
async fn removing_plugin_storage_cancels_active_uploads_and_removes_only_its_own_data() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let id = fixture
        .store(rules("chat", Some("done")), b"finished")
        .await;
    let kept = fixture.store(rules("notes", Some("done")), b"keep").await;
    let pending = fixture.open(rules("chat", Some("pending"))).await;
    let path = fixture.open(rules("chat", Some("partial"))).await;
    let mut socket = begin_partial(&fixture, &path).await;
    let part = populated_part(&root, 7).await;
    fixture
        .backend
        .server()
        .remove_plugin_storage("chat")
        .await
        .unwrap();
    let mut status = [0; 12];
    timeout(Duration::from_secs(5), socket.read_exact(&mut status))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&status, b"HTTP/1.1 410");
    drop(socket);
    assert_eq!(fixture.post(&pending, b"gone").await.status(), 410);
    assert_eq!(fixture.post(&path, b"gone").await.status(), 410);
    assert!(
        fixture
            .backend
            .server()
            .storage_file(&id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!dir(&root, "files").join(format!("{id}.blob")).exists());
    assert!(!part.exists());
    assert_eq!(
        fixture
            .client
            .get(fixture.file_url(&kept))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    fixture.close().await;
    let mut db = Database::open(Storage::Disk(root.path().join("db")))
        .await
        .unwrap();
    let mut tx = db.read_only().await.unwrap();
    assert!(
        tx.query(&host_table("storage_uploads"))
            .collect()
            .await
            .unwrap()
            .is_empty()
    );
    tx.rollback().await.unwrap();
    db.close().await.unwrap();
}

#[tokio::test]
async fn write_error_marks_the_upload_failed_without_publishing_a_file() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", Some("unwritable"))).await;
    // A file in place of the uploads directory reliably fails even as root.
    std::fs::remove_dir(dir(&root, "uploads")).unwrap();
    std::fs::write(dir(&root, "uploads"), b"not a directory").unwrap();
    assert_eq!(fixture.post(&path, b"no space").await.status(), 500);
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 0);
    assert!(
        fixture
            .backend
            .server()
            .storage_file_by_path("chat", "unwritable")
            .await
            .unwrap()
            .is_none()
    );
    fixture.close().await;
    let mut db = Database::open(Storage::Disk(root.path().join("db")))
        .await
        .unwrap();
    let mut tx = db.read_only().await.unwrap();
    let rows = tx
        .query(&host_table("storage_uploads"))
        .collect()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows.into_iter().next().unwrap().into_json()["state"],
        "failed"
    );
    tx.rollback().await.unwrap();
    db.close().await.unwrap();
}

fn assert_offset(response: &Response, status: u16, offset: usize) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()["upload-offset"], offset.to_string());
}

async fn assert_file(fixture: &Fixture, id: &str, expected: &[u8]) {
    let record = fixture.file(id).await;
    assert_eq!(record.size, expected.len() as u64);
    assert_eq!(record.sha256, format!("{:x}", Sha256::digest(expected)));
    let download = fixture
        .client
        .get(fixture.file_url(id))
        .send()
        .await
        .unwrap();
    assert_eq!(download.bytes().await.unwrap().as_ref(), expected);
}

#[tokio::test]
async fn post_and_two_patches_publish_one_file_and_retire_the_token() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", Some("parts"))).await;
    assert_offset(&fixture.head(&path).await, 204, 0);
    let response = fixture.start_upload(&path, PNG.len(), &PNG[..3]).await;
    assert_offset(&response, 204, 3);
    let head = fixture.head(&path).await;
    assert_offset(&head, 204, 3);
    assert_eq!(head.headers()["upload-length"], PNG.len().to_string());
    assert_eq!(
        head.headers()["access-control-expose-headers"],
        "Upload-Offset, Upload-Length"
    );
    assert_eq!(
        head.headers()["access-control-allow-origin"],
        fixture.origin
    );
    assert_offset(&fixture.patch(&path, 3, &PNG[3..8]).await, 204, 8);
    let id = uploaded_id(fixture.patch(&path, 8, &PNG[8..]).await).await;
    assert_file(&fixture, &id, PNG).await;
    let record = fixture.file(&id).await;
    assert_eq!(record.content_type, "image/png");
    assert_eq!(record.name.as_deref(), Some("started.txt"));
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 1);
    assert_eq!(dir(&root, "uploads").read_dir().unwrap().count(), 0);
    for path in [path, format!("/storage/uploads/{}", "0".repeat(32))] {
        assert_eq!(fixture.head(&path).await.status(), 404);
        assert_eq!(fixture.patch(&path, 8, b"extra").await.status(), 404);
    }
    fixture.close().await;
}

#[tokio::test]
async fn dropped_connection_can_resume_without_restarting() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", None)).await;
    let mut socket = fixture.tcp().await;
    socket.write_all(format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: 11\r\nContent-Type: text/plain\r\n\r\nhello ").as_bytes()).await.unwrap();
    populated_part(&root, 6).await;
    drop(socket);
    let head = fixture.head(&path).await;
    assert_offset(&head, 204, 6);
    assert_eq!(head.headers()["upload-length"], "11");
    let response = timeout(Duration::from_secs(5), async {
        loop {
            let response = fixture.patch(&path, 6, b"world").await;
            if response.status() != 409 {
                break response;
            }
            assert_offset(&response, 409, 6);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let id = uploaded_id(response).await;
    assert_file(&fixture, &id, b"hello world").await;
    assert_eq!(fixture.file(&id).await.content_type, "text/plain");
    fixture.close().await;
}

#[tokio::test]
async fn wrong_offset_leaves_part_unchanged_and_oversize_patch_stays_refused() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", Some("bounds"))).await;
    assert_offset(&fixture.start_upload(&path, 4, b"ab").await, 204, 2);
    let part = populated_part(&root, 2).await;
    assert_offset(&fixture.patch(&path, 1, b"wrong").await, 409, 2);
    assert_eq!(std::fs::read(part).unwrap(), b"ab");
    // A chunked request reaches the limit, then sends extra bytes without
    // ending the request. Being exactly at the limit must not publish early.
    let mut socket = fixture.tcp().await;
    socket.write_all(format!("PATCH {path} HTTP/1.1\r\nHost: localhost\r\nUpload-Offset: 2\r\nTransfer-Encoding: chunked\r\n\r\n2\r\ncd\r\n1\r\ne\r\n").as_bytes()).await.unwrap();
    let mut status = [0; 12];
    timeout(Duration::from_secs(5), socket.read_exact(&mut status))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&status, b"HTTP/1.1 413");
    drop(socket);
    assert_eq!(fixture.patch(&path, 2, b"cd").await.status(), 410);
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 0);
    fixture.close().await;
}

#[tokio::test]
async fn concurrent_patch_loses_even_with_the_current_offset() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let path = fixture.open(rules("chat", None)).await;
    assert_offset(&fixture.start_upload(&path, 3, b"a").await, 204, 1);
    let mut winner = fixture.tcp().await;
    winner.write_all(format!("PATCH {path} HTTP/1.1\r\nHost: localhost\r\nUpload-Offset: 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nb").as_bytes()).await.unwrap();
    populated_part(&root, 2).await;
    assert_offset(&fixture.patch(&path, 2, b"x").await, 409, 2);
    winner.write_all(b"c").await.unwrap();
    let mut response = String::new();
    timeout(Duration::from_secs(5), winner.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let result: Value = serde_json::from_str(body).unwrap();
    assert_file(&fixture, result["id"].as_str().unwrap(), b"abc").await;
    assert_eq!(dir(&root, "files").read_dir().unwrap().count(), 1);
    fixture.close().await;
}

async fn storage_cli(root: &TempDir, offline: bool, remove: bool) -> String {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_tokamak-server"));
    command
        .kill_on_drop(true)
        .env("TOKAMAK_SERVER_DIR", root.path());
    if offline {
        command.arg("--data").arg(root.path().join("db"));
    }
    command.args(["storage", "uploads"]);
    if remove {
        command.arg("--remove");
    }
    let output = timeout(Duration::from_secs(10), command.output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[tokio::test]
async fn cli_lists_and_removes_uploads_on_running_and_stopped_servers() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let done = fixture
        .store(rules("chat", Some("finished")), b"keep")
        .await;
    let path = fixture.open(rules("chat", Some("partial"))).await;
    let mut socket = begin_partial(&fixture, &path).await;
    let part = populated_part(&root, 7).await;
    let discovery = root.path().join(server::local_endpoint::LEGACY_DISCOVERY);
    let token = root.path().join(server::local_endpoint::LEGACY_TOKEN);
    let url = format!(
        "ws://{}/ws",
        fixture.origin.strip_prefix("http://").unwrap()
    );
    std::fs::write(discovery, json!({ "url": url }).to_string()).unwrap();
    std::fs::write(&token, OWNER).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(token, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert_eq!(
        fixture
            .client
            .post(format!("{}/storage/control/uploads", fixture.origin))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let list = storage_cli(&root, false, false).await;
    let columns: Vec<_> = list.trim_end().split('\t').collect();
    assert_eq!(
        &columns[..5],
        [
            "\"chat\"",
            "\"attachments.file\"",
            "\"partial\"",
            "7",
            "100"
        ]
    );
    assert!(columns[5].parse::<u64>().unwrap() > 0);
    assert_eq!(columns[6], "open");
    assert_eq!(
        storage_cli(&root, false, true).await,
        "Removed 1 unfinished uploads\n"
    );
    assert!(!part.exists());
    let mut status = [0; 12];
    timeout(Duration::from_secs(5), socket.read_exact(&mut status))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&status, b"HTTP/1.1 410");
    drop(socket);
    assert_eq!(fixture.head(&path).await.status(), 404);
    let path = fixture.open(rules("chat", Some("offline"))).await;
    assert_offset(&fixture.start_upload(&path, 10, b"some").await, 204, 4);
    fixture.close().await;

    assert!(
        storage_cli(&root, true, false)
            .await
            .contains("\"offline\"\t4\t10")
    );
    assert_eq!(
        storage_cli(&root, true, true).await,
        "Removed 1 unfinished uploads\n"
    );
    assert_eq!(storage_cli(&root, true, false).await, "");
    assert_eq!(dir(&root, "uploads").read_dir().unwrap().count(), 0);
    let fixture = Fixture::start(root.path()).await;
    assert_file(&fixture, &done, b"keep").await;
    fixture.close().await;
}
