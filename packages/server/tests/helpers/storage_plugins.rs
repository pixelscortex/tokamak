use engine::PoolConfig;
use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use server::{Backend, data::Storage, websocket};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot};

pub const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfile bytes";

pub struct Fixture {
    pub backend: Backend,
    root: PathBuf,
    pub origin: String,
    pub client: Client,
    stop: oneshot::Sender<()>,
    listener: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    pub async fn start(root: &Path) -> Self {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let plugins = root.join("plugins");
        let output = Command::new("proto")
            .args([
                "run",
                "bun",
                "--",
                "packages/server/tests/build-storage-plugins.mjs",
            ])
            .arg(&plugins)
            .current_dir(workspace)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "fixture build:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let backend = Backend::start_plugins(
            Storage::Disk(root.join("db")),
            PoolConfig::default(),
            &plugins,
        )
        .await
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let web_dir = root.join("web");
        std::fs::create_dir(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), "fixture").unwrap();
        let web = websocket::HostedWeb::configure(Some(web_dir), address).unwrap();
        let (stop, shutdown) = oneshot::channel();
        let listener = tokio::spawn(websocket::serve_with_web(
            listener,
            Arc::clone(backend.server()),
            async move {
                let _ = shutdown.await;
            },
            Some(websocket::LocalAccess {
                token: "storage-plugin-test-with-32-characters".into(),
                identity: json!({}),
            }),
            web,
        ));
        Self {
            backend,
            root: root.to_owned(),
            origin: format!("http://{address}"),
            client: Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap(),
            stop,
            listener,
        }
    }

    pub async fn post(&self, path: &str, bytes: &[u8]) -> Response {
        self.client
            .post(format!("{}{path}", self.origin))
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap()
    }

    pub async fn upload(&self, path: &str) -> String {
        let response = self.post(path, PNG).await;
        assert_eq!(response.status(), StatusCode::OK);
        response.json::<Value>().await.unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[allow(dead_code)]
    pub async fn send_file(&self, path: &str) -> String {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = tokio::process::Command::new("proto")
            .args([
                "run",
                "bun",
                "--",
                "packages/server/tests/storage-upload-driver.mjs",
            ])
            .arg(&self.origin)
            .arg(path)
            .current_dir(workspace)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "SDK upload:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    pub async fn get(&self, id: &str) -> Response {
        self.client
            .get(format!("{}/storage/files/{id}", self.origin))
            .send()
            .await
            .unwrap()
    }

    pub fn blob(&self, id: &str) -> PathBuf {
        self.root.join("storage/files").join(format!("{id}.blob"))
    }

    pub async fn close(self) {
        self.stop.send(()).unwrap();
        self.listener.await.unwrap().unwrap();
        self.backend.close().await.unwrap();
    }
}
