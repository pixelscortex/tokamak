#[path = "helpers/storage_plugins.rs"]
mod storage_plugins;

use reqwest::StatusCode;
use serde_json::{Value, json};
use server::{Event, Session};
use std::time::Duration;
use storage_plugins::{Fixture, PNG};
use tokio::time::timeout;

const PATH: &str = "avatars/kira.png";

#[tokio::test]
async fn plugin_files_are_scoped_reactive_and_transactional() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut writer = fixture.backend.server().connect().await.unwrap();
    let mut watcher = fixture.backend.server().connect().await.unwrap();
    watcher
        .subscribe(1, "storage-one/files:list", json!({"prefix":"avatars/"}))
        .unwrap();
    watcher
        .subscribe(
            2,
            "storage-one/files:inspect",
            json!({"id":"f".repeat(32), "path":PATH}),
        )
        .unwrap();
    assert_eq!(update(&mut watcher, 1).await, json!([]));
    assert_eq!(
        update(&mut watcher, 2).await,
        json!({"record":null,"atPath":null,"url":null})
    );

    assert_upload_rules(&fixture, &mut writer).await;

    let upload = open(
        &mut writer,
        json!({"field":"attachments.file","path":PATH,"name":"kira.png"}),
    )
    .await;
    let id = fixture.send_file(&upload).await;
    let added = update(&mut watcher, 1).await;
    let record = &added[0];
    assert_eq!(record["id"], id);
    assert_eq!(record["field"], "attachments.file");
    assert_eq!(record["path"], PATH);
    assert_eq!(record["name"], "kira.png");
    assert_eq!(record["type"], "image/png");
    assert_eq!(record["size"], PNG.len());
    assert_eq!(
        record["sha256"],
        format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(PNG))
    );
    assert!(record["createdAt"].is_u64());
    assert_eq!(record.as_object().unwrap().len(), 8);
    assert_eq!(update(&mut watcher, 2).await["atPath"], *record);

    assert_ownership_and_row_writes(&fixture, &mut writer, &id, record).await;
    let (alpha, unnamed) = store_other_files(&fixture, &mut writer, &id).await;
    assert_delete(&fixture, &mut writer, &mut watcher, &id, record).await;

    let pending = open(&mut writer, json!({"field":"attachments.file"})).await;
    drop(watcher);
    std::fs::rename(
        root.path().join("plugins/storage-one"),
        root.path().join("removed"),
    )
    .unwrap();
    fixture
        .backend
        .server()
        .reload_plugin("storage-one".into())
        .await
        .unwrap();
    assert_eq!(fixture.get(&alpha).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(fixture.post(&pending, PNG).await.status(), StatusCode::GONE);
    assert_eq!(fixture.get(&unnamed).await.status(), StatusCode::NOT_FOUND);
    let blob = fixture.blob(&alpha);
    fixture.close().await;
    assert!(!blob.exists());
}

async fn assert_upload_rules(fixture: &Fixture, writer: &mut Session) {
    for (field, message) in [
        ("missing.file", "Unknown storage table"),
        ("attachments.missing", "Unknown storage field"),
        ("attachments.name", "must be declared with v.file()"),
    ] {
        let error = call(writer, "storage-one/files:open", json!({"field":field}))
            .await
            .unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    let error = call(writer, "storage-one/files:queryUpload", json!({}))
        .await
        .unwrap_err();
    assert!(
        error.contains("storage.upload is only available in mutations"),
        "{error}"
    );

    let rolled_back = call(writer, "storage-one/files:rollbackUpload", json!({}))
        .await
        .unwrap();
    assert_eq!(rolled_back["kind"], "discard");
    assert_eq!(
        fixture
            .post(rolled_back["data"]["url"].as_str().unwrap(), PNG)
            .await
            .status(),
        StatusCode::GONE
    );

    let first = open(writer, json!({"field":"attachments.file"})).await;
    let second = open(writer, json!({"field":"attachments.file"})).await;
    assert_ne!(first, second);
    assert_eq!(
        fixture.post(&first, b"plain text").await.status(),
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let large = [PNG, &[0; 32]].concat();
    assert_eq!(
        fixture.post(&second, &large).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

async fn assert_ownership_and_row_writes(
    fixture: &Fixture,
    writer: &mut Session,
    id: &str,
    record: &Value,
) {
    let args = json!({"id":id, "path":PATH});
    let inspection = call(writer, "storage-one/files:inspect", args.clone())
        .await
        .unwrap();
    assert_eq!(inspection["record"], *record);
    assert_eq!(inspection["atPath"], *record);
    let link = format!("/storage/files/{id}");
    assert_eq!(inspection["url"], link);
    assert_eq!(fixture.get(id).await.bytes().await.unwrap().as_ref(), PNG);

    let foreign = call(writer, "storage-two/files:inspect", args)
        .await
        .unwrap();
    assert_eq!(foreign, json!({"record":null,"atPath":null,"url":null}));
    assert_eq!(
        call(writer, "storage-two/files:list", json!({}))
            .await
            .unwrap(),
        json!([])
    );
    call(writer, "storage-two/files:remove", json!({"id":id}))
        .await
        .unwrap();
    assert_eq!(fixture.get(id).await.status(), StatusCode::OK);

    let row = call(writer, "storage-one/files:insert", json!({"file":id}))
        .await
        .unwrap();
    let missing = call(
        writer,
        "storage-one/files:insert",
        json!({"file":"f".repeat(32)}),
    )
    .await
    .unwrap_err();
    assert!(
        missing.contains("attachments.file: file does not exist"),
        "{missing}"
    );
    let foreign = call(writer, "storage-two/files:insert", json!({"file":id}))
        .await
        .unwrap_err();
    assert!(
        foreign.contains("attachments.file: file does not exist"),
        "{foreign}"
    );
    for name in ["storage-one/files:patch", "storage-one/files:replace"] {
        let error = call(writer, name, json!({"row":row,"file":id}))
            .await
            .unwrap_err();
        assert!(
            error.contains("attachments.other: file was uploaded for attachments.file"),
            "{error}"
        );
    }
}

async fn store_other_files(fixture: &Fixture, writer: &mut Session, id: &str) -> (String, String) {
    let unrelated = open(writer, json!({"field":"attachments.file","path":"alpha"})).await;
    let alpha = fixture.upload(&unrelated).await;
    let unnamed = open(writer, json!({"field":"attachments.other"})).await;
    let unnamed = fixture.upload(&unnamed).await;
    let all = call(writer, "storage-one/files:list", json!({}))
        .await
        .unwrap();
    assert_eq!(all[0]["id"], alpha);
    assert_eq!(all[1]["id"], id);
    assert_eq!(all[2]["id"], unnamed);
    assert_eq!(all[2]["path"], Value::Null);
    assert_eq!(all[2]["name"], Value::Null);
    (alpha, unnamed)
}

async fn assert_delete(
    fixture: &Fixture,
    writer: &mut Session,
    watcher: &mut Session,
    id: &str,
    record: &Value,
) {
    watcher
        .subscribe(3, "storage-one/files:get", json!({"id":id}))
        .unwrap();
    assert_eq!(update(watcher, 3).await, *record);
    let error = call(
        writer,
        "storage-one/files:throwAfterDelete",
        json!({"id":id}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("discard delete"), "{error}");
    assert!(fixture.blob(id).is_file());
    assert_eq!(fixture.get(id).await.status(), StatusCode::OK);
    assert_eq!(
        call(writer, "storage-one/files:keepAfterChild", json!({"id":id}))
            .await
            .unwrap(),
        *record
    );
    assert_eq!(fixture.get(id).await.status(), StatusCode::OK);

    assert_eq!(
        call(writer, "storage-one/files:remove", json!({"id":id}))
            .await
            .unwrap(),
        Value::Null
    );
    assert_eq!(update(watcher, 1).await, json!([]));
    assert_eq!(update(watcher, 2).await["atPath"], Value::Null);
    assert_eq!(update(watcher, 3).await, Value::Null);
    assert_eq!(fixture.get(id).await.status(), StatusCode::NOT_FOUND);
    assert!(!fixture.blob(id).exists());
}

async fn open(session: &mut Session, args: Value) -> String {
    call(session, "storage-one/files:open", args).await.unwrap()["url"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn call(session: &mut Session, name: &str, args: Value) -> Result<Value, String> {
    session.call(1, name, args).unwrap();
    match next(session).await {
        Event::Response { id: 1, result, .. } => result,
        event => panic!("expected response for {name}, got {event:?}"),
    }
}

async fn update(session: &mut Session, id: u64) -> Value {
    match next(session).await {
        Event::Subscription {
            id: actual, result, ..
        } if actual == id => result.unwrap(),
        event => panic!("expected update {id}, got {event:?}"),
    }
}

async fn next(session: &mut Session) -> Event {
    timeout(Duration::from_secs(10), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}
