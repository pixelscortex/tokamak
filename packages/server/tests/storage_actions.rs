#![cfg(any(target_os = "linux", target_os = "macos"))]

#[path = "helpers/storage_plugins.rs"]
mod storage_plugins;

use reqwest::StatusCode;
use serde_json::{Value, json};
use server::{Event, Session, protocol::Request};
use sha2::{Digest, Sha256};
use std::time::Duration;
use storage_plugins::{Fixture, PNG};
use tokio::time::timeout;

const LIMIT: usize = 32 * 1024 * 1024;

#[tokio::test]
async fn actions_open_and_read_plugin_scoped_records_and_contents() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut session = fixture.backend.server().connect().await.unwrap();
    let url = action(&mut session, "storage-one", "open", json!({}))
        .await
        .unwrap();
    let id = fixture.upload(url["url"].as_str().unwrap()).await;
    let args = json!({ "id": id, "path": "action.png" });
    let found = action(&mut session, "storage-one", "records", args.clone())
        .await
        .unwrap();
    assert_eq!(found["record"]["id"], id);
    assert_eq!(found["record"]["type"], "image/png");
    assert_eq!(found["byPath"], found["record"]);
    assert_eq!(found["list"], json!([found["record"]]));
    assert_eq!(found["prefix"], found["list"]);
    assert_eq!(found["url"], format!("/storage/files/{id}"));
    assert_eq!(
        action(&mut session, "storage-two", "records", args)
            .await
            .unwrap(),
        json!({"record": null, "byPath": null, "list": [], "prefix": [], "url": null})
    );

    assert_context_restrictions(&fixture, &mut session, &id).await;
    let sniffed = action(&mut session, "storage-one", "sniffedType", json!({}))
        .await
        .unwrap();
    let download = fixture.get(sniffed.as_str().unwrap()).await;
    assert_eq!(download.headers()["content-type"], "image/png");

    let http = fixture
        .client
        .get(format!("{}/plugins/storage-one/files", fixture.origin))
        .send()
        .await
        .unwrap();
    assert_eq!(http.status(), StatusCode::OK, "{http:?}");
    let http = http.json::<Value>().await.unwrap();
    assert_eq!(http["text"], "HTTP storage 🥁");
    assert_eq!(http["record"]["path"], "http.txt");
    assert_eq!(http["record"]["type"], "text/plain");
    fixture.close().await;
}

async fn assert_context_restrictions(fixture: &Fixture, session: &mut Session, id: &str) {
    assert_error(
        action(session, "storage-two", "readBytes", json!({ "id": id })).await,
        "storage file does not exist in this plugin",
    );
    assert_error(
        action(
            session,
            "storage-one",
            "readText",
            json!({ "id": "f".repeat(32) }),
        )
        .await,
        "storage file does not exist in this plugin",
    );
    assert_error(
        action(
            session,
            "storage-one",
            "deleteInAction",
            json!({ "id": id }),
        )
        .await,
        "storage.delete is only available in mutations",
    );
    assert_eq!(fixture.get(id).await.bytes().await.unwrap().as_ref(), PNG);
    for (name, args, message) in [
        (
            "storeInMutation",
            json!({}),
            "storage.store is only available in server and HTTP actions",
        ),
        (
            "bytesInQuery",
            json!({ "id": id }),
            "storage.bytes is only available in server and HTTP actions",
        ),
    ] {
        session
            .call(1, format!("storage-one/actions:{name}"), args)
            .unwrap();
        assert_error(response(session).await, message);
    }
}

#[tokio::test]
async fn action_stores_validate_publish_and_round_trip_chunked_contents() {
    let root = tempfile::tempdir().unwrap();
    let fixture = Fixture::start(root.path()).await;
    let mut session = fixture.backend.server().connect().await.unwrap();

    for length in [0, 5 * 1024 * 1024] {
        let result = action(
            &mut session,
            "storage-one",
            "roundTrip",
            json!({ "length": length }),
        )
        .await
        .unwrap();
        assert_eq!(result["equal"], true);
        let blob = std::fs::read(fixture.blob(result["id"].as_str().unwrap())).unwrap();
        let expected = (0..length).map(|i| ((i * 31 + (i >> 17)) & 255) as u8);
        assert!(blob.iter().copied().eq(expected), "stored bytes differ");
    }

    // The emoji starts on the string encoder's slice boundary.
    let text = format!("{}🥁,こんにちは\n", "a".repeat(16 * 1024 - 1));
    let args = json!({ "text": text, "path": "reports/2026-11.csv" });
    let text_file = action(&mut session, "storage-one", "storeText", args.clone())
        .await
        .unwrap();
    assert_eq!(text_file["text"], text);
    let record = &text_file["record"];
    assert_eq!(record["path"], args["path"]);
    assert_eq!(record["name"], "report.csv");
    assert_eq!(record["type"], "text/csv");
    assert_eq!(record["size"], text.len());
    assert_eq!(
        record["sha256"],
        format!("{:x}", Sha256::digest(text.as_bytes()))
    );

    let big_upload = action(
        &mut session,
        "storage-one",
        "roundTrip",
        json!({ "length": LIMIT + 1 }),
    )
    .await;
    assert_error(
        big_upload,
        "32 MiB; use the upload URL and the download link for bigger files",
    );
    assert_invalid_uploads_leave_no_records(root.path(), &mut session, args).await;
    assert_read_limits(&fixture, &mut session).await;
    fixture.close().await;
}

async fn assert_invalid_uploads_leave_no_records(
    root: &std::path::Path,
    session: &mut Session,
    args: Value,
) {
    for (name, args, message) in [
        ("wrongType", json!({}), "type is not accepted"),
        ("tooBigForField", json!({}), "maximum size of 32 bytes"),
        ("storeText", args, "a file already exists at that path"),
    ] {
        assert_error(action(session, "storage-one", name, args).await, message);
        assert_eq!(
            std::fs::read_dir(root.join("storage/files"))
                .unwrap()
                .count(),
            3
        );
        assert_eq!(
            std::fs::read_dir(root.join("storage/uploads"))
                .unwrap()
                .count(),
            0
        );
        session
            .call(1, "storage-one/files:list", json!({}))
            .unwrap();
        assert_eq!(
            response(session).await.unwrap().as_array().unwrap().len(),
            3
        );
    }
}

async fn assert_read_limits(fixture: &Fixture, session: &mut Session) {
    session
        .call(
            1,
            "storage-one/files:open",
            json!({ "field": "attachments.other" }),
        )
        .unwrap();
    let url = response(session).await.unwrap();
    let big = fixture
        .post(url["url"].as_str().unwrap(), &vec![0; LIMIT + 1])
        .await;
    assert_eq!(big.status(), StatusCode::OK);
    let file = big.json::<Value>().await.unwrap();
    for name in ["readBytes", "readText"] {
        assert_error(
            action(session, "storage-one", name, json!({ "id": file["id"] })).await,
            "32 MiB; use the upload URL and the download link for bigger files",
        );
    }
}

async fn action(
    session: &mut Session,
    plugin: &str,
    name: &str,
    args: Value,
) -> Result<Value, String> {
    session
        .sender()
        .request(Request::Action {
            id: 1,
            name: format!("{plugin}/actions:{name}"),
            args,
            on: None,
            window: None,
            hook_plans: None,
            point_plans: None,
        })
        .unwrap();
    response(session).await
}

async fn response(session: &mut Session) -> Result<Value, String> {
    match timeout(Duration::from_secs(20), session.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    {
        Event::Response { id: 1, result, .. } => result,
        event => panic!("expected response, got {event:?}"),
    }
}

fn assert_error(result: Result<Value, String>, expected: &str) {
    let error = result.unwrap_err();
    assert!(
        error.contains(expected),
        "expected {expected:?}, got {error}"
    );
}
