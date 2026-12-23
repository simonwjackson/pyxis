//! An output play while the LAN stream cannot bind fails with the reason (D149).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use pyxis::api::{router, AppState};
use pyxis::db::store::{AccountId, Store};
use pyxis::library::{AlbumInput, Library, TrackInput};
use pyxis::media::LocalCandidateInput;
use pyxis::plugins::host::{HostPolicy, PluginCandidate, PluginHost};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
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
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn a_play_fails_with_the_lan_stream_reason_until_it_binds() {
    let dir = tempfile::tempdir().unwrap();
    let candidate =
        PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
            .with_env("PYXIS_LAB_ID", "sonos")
            .with_env("PYXIS_LAB_CAPABILITY", "output")
            .with_env(
                "PYXIS_LAB_OUTPUT_STATE_FILE",
                dir.path().join("output-state"),
            );
    let host = PluginHost::start(vec![candidate], HostPolicy::default()).unwrap();
    let store = Store::open(dir.path()).unwrap();
    let account = AccountId::new("default");
    Library::open(store.clone())
        .add_album(
            &account,
            AlbumInput {
                title: "Heroes".into(),
                artist: "David Bowie".into(),
                year: Some(1977),
                artwork_url: None,
                source_reference: None,
                tracks: vec![TrackInput {
                    id: Some("track-1".into()),
                    title: "Heroes".into(),
                    artist: "David Bowie".into(),
                    duration_ms: Some(180_000),
                    track_number: Some(1),
                }],
            },
            "test",
        )
        .unwrap();
    // TEST-NET-1 (RFC 5737): never an address of this host.
    let state =
        AppState::open_with_plugins_and_lan_base(store, host, Some("http://192.0.2.1:9000".into()))
            .unwrap();
    let audio = dir.path().join("track.mp3");
    std::fs::write(&audio, b"sonos-audio").unwrap();
    state
        .media
        .import_local_candidate(
            &account,
            "track-1",
            &audio,
            LocalCandidateInput::lossless("mp3", true),
            "test",
        )
        .unwrap();
    let stop = CancellationToken::new();
    let lan = state.lan_stream().clone();
    tokio::spawn(lan.serve(pyxis::api::stream_router(state.clone()), stop.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while state.lan_stream().status().unavailable_reason().is_none() {
        assert!(
            Instant::now() < deadline,
            "the LAN stream never tried to bind"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let reason = state.lan_stream().status().unavailable_reason().unwrap();

    let app = router(state);
    let claim = rpc(
        &app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "console" } }),
        None,
    )
    .await;
    let token = claim["outcome"]["value"]["bearerToken"].as_str().unwrap();
    let targets = rpc(
        &app,
        json!({ "_tag": "output.targets.list", "payload": { "pluginId": "sonos" } }),
        Some(token),
    )
    .await;
    assert_eq!(targets["outcome"]["value"]["streamUnavailable"], reason);
    let created = rpc(
        &app,
        json!({
            "_tag": "output.session.create",
            "payload": { "pluginId": "sonos", "targetId": "RINCON_TEST", "name": "Test Room" }
        }),
        Some(token),
    )
    .await;
    let session_id = created["outcome"]["value"]["id"].as_str().expect("session");
    let send = |id: &str, command: Value| {
        json!({
            "_tag": "session.command.send",
            "payload": { "sessionId": session_id, "commandId": id, "command": command }
        })
    };
    let queued = rpc(
        &app,
        send(
            "QUEUE",
            json!({ "_tag": "queue.add", "payload": { "trackIds": ["track-1"] } }),
        ),
        Some(token),
    )
    .await;
    assert_eq!(queued["outcome"]["status"], "dispatched", "{queued}");

    let played = rpc(
        &app,
        send("PLAY", json!({ "_tag": "transport.play", "payload": {} })),
        Some(token),
    )
    .await;
    assert_eq!(played["outcome"]["status"], "unavailable", "{played}");
    assert_eq!(
        played["outcome"]["value"]["code"],
        "output.lanStreamUnavailable"
    );
    assert_eq!(played["outcome"]["value"]["retryable"], true);
    assert_eq!(played["outcome"]["value"]["message"], reason);
    // The room stays reachable: a missing LAN stream is not a missing speaker.
    let listed = rpc(
        &app,
        json!({ "_tag": "session.list", "payload": { "includeUnreachable": true } }),
        Some(token),
    )
    .await;
    let session = listed["outcome"]["value"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == session_id)
        .unwrap()
        .clone();
    assert_eq!(session["reachable"], true, "{session}");
    stop.cancel();
}
