//! The public conflict operations on one core with federation off (U71): a listen the
//! core refuses with `listen.eventIdConflict` is kept as evidence, read through
//! `account.conflicts.list` and settled through `account.conflict.resolve`.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use pyxis::api::{router, AppState};
use pyxis::db::store::Store;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn rpc(app: &axum::Router, request: Value, bearer: Option<&str>) -> Value {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/rpc")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-pyxis-contract", pyxis::rpc::contract::CONTRACT_ID);
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(request.to_string())).unwrap())
        .await
        .unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
}

fn listen(device: &str, played: u32) -> Value {
    json!({
        "id": "01KCZ8Q4N9W6X2V5R7T3Y1M0PA",
        "trackId": "track-1",
        "deviceId": device,
        "listenedAt": "2026-12-20T10:00:00Z",
        "playedMs": played,
        "completed": true,
        "context": "album",
    })
}

async fn journal(app: &axum::Router, token: &str) -> Vec<Value> {
    rpc(
        app,
        json!({ "_tag": "listen.journal.list", "payload": { "limit": 10 } }),
        Some(token),
    )
    .await["outcome"]["value"]["events"]
        .as_array()
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn a_refused_listen_is_kept_listed_and_resolved_without_changing_the_count() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(AppState::open(Store::open(dir.path()).unwrap()).unwrap());
    let claim = rpc(
        &app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "phone" } }),
        None,
    )
    .await;
    let token = claim["outcome"]["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .to_string();
    let device = claim["outcome"]["value"]["device"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let append = |played| json!({ "_tag": "listen.events.append", "payload": { "events": [listen(&device, played)] } });

    let first = rpc(&app, append(1000), Some(&token)).await;
    assert_eq!(first["outcome"]["status"], "ready", "{first}");
    let refused = rpc(&app, append(2000), Some(&token)).await;
    assert_eq!(
        refused["outcome"]["value"]["code"], "listen.eventIdConflict",
        "{refused}"
    );

    let listed = rpc(
        &app,
        json!({ "_tag": "account.conflicts.list", "payload": {} }),
        Some(&token),
    )
    .await;
    assert_eq!(listed["outcome"]["status"], "ready", "{listed}");
    let conflicts = listed["outcome"]["value"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["domain"], "listen");
    let alternatives = conflicts[0]["alternatives"].as_array().unwrap();
    assert_eq!(alternatives.len(), 2);
    let client = alternatives
        .iter()
        .find(|a| a["value"]["event"]["playedMs"] == 2000)
        .expect("the client's payload is kept");

    let unknown = rpc(
        &app,
        json!({ "_tag": "account.conflict.resolve", "payload": { "domain": "library", "key": "x", "choice": "y" } }),
        Some(&token),
    )
    .await;
    assert_eq!(unknown["outcome"]["status"], "unknown");
    let resolved = rpc(
        &app,
        json!({ "_tag": "account.conflict.resolve", "payload": {
            "domain": "listen", "key": conflicts[0]["key"], "choice": client["id"] } }),
        Some(&token),
    )
    .await;
    assert_eq!(resolved["outcome"]["status"], "resolved", "{resolved}");
    let events = journal(&app, &token).await;
    assert_eq!(events.len(), 1, "a resolve never changes the count");
    assert_eq!(events[0]["event"]["playedMs"], 2000);
    let after = rpc(
        &app,
        json!({ "_tag": "account.conflicts.list", "payload": {} }),
        Some(&token),
    )
    .await;
    assert_eq!(after["outcome"]["value"], json!([]));
}

#[tokio::test]
async fn the_library_snapshot_names_every_removed_album() {
    let dir = tempfile::tempdir().unwrap();
    let app = router(AppState::open(Store::open(dir.path()).unwrap()).unwrap());
    let claim = rpc(
        &app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "phone" } }),
        None,
    )
    .await;
    let token = claim["outcome"]["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .to_string();
    let added = rpc(
        &app,
        json!({ "_tag": "library.album.add", "payload": { "title": "Heroes", "artist": "David Bowie", "tracks": [] } }),
        Some(&token),
    )
    .await;
    let id = added["outcome"]["value"]["id"].clone();
    let snapshot = || {
        rpc(
            &app,
            json!({ "_tag": "library.albums.snapshot", "payload": {} }),
            Some(&token),
        )
    };
    let before = snapshot().await;
    assert_eq!(before["outcome"]["value"]["albums"][0]["id"], id);
    assert_eq!(before["outcome"]["value"]["retired"], json!([]));
    rpc(
        &app,
        json!({ "_tag": "library.album.command.run", "payload": { "albumId": id, "command": { "_tag": "remove", "payload": {} } } }),
        Some(&token),
    )
    .await;
    let after = snapshot().await;
    assert_eq!(after["outcome"]["value"]["albums"], json!([]));
    assert_eq!(after["outcome"]["value"]["retired"][0]["id"], id);
    assert_eq!(after["outcome"]["value"]["retired"][0]["kind"], "album");
}
