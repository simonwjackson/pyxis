//! Output plays and the LAN stream: a play while it cannot bind fails with the reason
//! (D149); with only a port configured, the stream URL names this host's route to the
//! speaker and the speaker can fetch it (D150).

#[path = "federation_support/ports.rs"]
#[allow(dead_code)]
mod ports;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use pyxis::api::{router, AppState};
use pyxis::db::store::{AccountId, Store};
use pyxis::lan_stream::LanStream;
use pyxis::library::{AlbumInput, Library, TrackInput};
use pyxis::media::LocalCandidateInput;
use pyxis::optional_listener::ListenerState;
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

/// A core with one track, its local audio and the laboratory plugin as `sonos`. With a
/// speaker address the plugin reports one room there.
fn sonos_state(dir: &Path, lan: LanStream, speaker: Option<&str>) -> AppState {
    let mut candidate =
        PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
            .with_env("PYXIS_LAB_ID", "sonos")
            .with_env("PYXIS_LAB_CAPABILITY", "output")
            .with_env("PYXIS_LAB_OUTPUT_STATE_FILE", dir.join("output-state"))
            .with_env("PYXIS_LAB_CALL_LOG", dir.join("calls.log"));
    if let Some(speaker) = speaker {
        let topology = dir.join("topology.json");
        let room = json!({
            "id": "RINCON_TEST", "name": "Test Room", "address": speaker,
            "locationUrl": format!("http://{speaker}:1400/xml/device_description.xml"),
            "coordinator": true
        });
        let groups = json!([{
            "id": "group-test", "coordinatorId": "RINCON_TEST",
            "coordinatorName": "Test Room", "rooms": [room]
        }]);
        let value = json!({ "groups": groups, "refreshedAt": 1, "authoritative": true });
        std::fs::write(&topology, value.to_string()).unwrap();
        candidate = candidate.with_env("PYXIS_LAB_OUTPUT_TOPOLOGY_FILE", topology);
    }
    let host = PluginHost::start(vec![candidate], HostPolicy::default()).unwrap();
    let store = Store::open(dir).unwrap();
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
    let state = AppState::open_with_plugins_and_lan(store, host, lan).unwrap();
    let audio = dir.join("track.mp3");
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
    state
}

/// Serve the LAN stream and wait until `settled` holds for its state.
async fn serve_lan(
    state: &AppState,
    settled: impl Fn(&ListenerState) -> bool,
) -> CancellationToken {
    let stop = CancellationToken::new();
    let lan = state.lan_stream().clone();
    tokio::spawn(lan.serve(pyxis::api::stream_router(state.clone()), stop.clone()));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !settled(&state.lan_stream().status().state()) {
        assert!(Instant::now() < deadline, "the LAN stream never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    stop
}

/// Claim a device, create a session on the room and queue the track; return the device
/// token and the session id.
async fn session_with_track(app: &axum::Router) -> (String, String) {
    let claim = rpc(
        app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "console" } }),
        None,
    )
    .await;
    let token = claim["outcome"]["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .to_string();
    let created = rpc(
        app,
        json!({
            "_tag": "output.session.create",
            "payload": { "pluginId": "sonos", "targetId": "RINCON_TEST", "name": "Test Room" }
        }),
        Some(&token),
    )
    .await;
    let session_id = created["outcome"]["value"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("session: {created}"))
        .to_string();
    let queued = rpc(
        app,
        command(
            &session_id,
            "QUEUE",
            json!({ "_tag": "queue.add", "payload": { "trackIds": ["track-1"] } }),
        ),
        Some(&token),
    )
    .await;
    assert_eq!(queued["outcome"]["status"], "dispatched", "{queued}");
    (token, session_id)
}

fn command(session_id: &str, id: &str, command: Value) -> Value {
    json!({
        "_tag": "session.command.send",
        "payload": { "sessionId": session_id, "commandId": id, "command": command }
    })
}

#[tokio::test]
async fn a_play_fails_with_the_lan_stream_reason_until_it_binds() {
    let dir = tempfile::tempdir().unwrap();
    // TEST-NET-1 (RFC 5737): never an address of this host.
    let lan = LanStream::from_base_url(Some("http://192.0.2.1:9000".into()));
    let state = sonos_state(dir.path(), lan, None);
    let stop = serve_lan(&state, |s| matches!(s, ListenerState::Unbound { .. })).await;
    let reason = state.lan_stream().status().unavailable_reason().unwrap();

    let app = router(state);
    let (token, session_id) = session_with_track(&app).await;
    let targets = rpc(
        &app,
        json!({ "_tag": "output.targets.list", "payload": { "pluginId": "sonos" } }),
        Some(&token),
    )
    .await;
    assert_eq!(targets["outcome"]["value"]["streamUnavailable"], reason);

    let played = rpc(
        &app,
        command(
            &session_id,
            "PLAY",
            json!({ "_tag": "transport.play", "payload": {} }),
        ),
        Some(&token),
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
        Some(&token),
    )
    .await;
    let session = listed["outcome"]["value"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == session_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(session["reachable"], true, "{session}");
    stop.cancel();
}

#[tokio::test]
async fn with_only_a_port_the_speaker_gets_a_url_on_its_route_and_can_fetch_it() {
    let dir = tempfile::tempdir().unwrap();
    let port = ports::hold(ports::Kind::Tcp);
    // The speaker sits on this host's loopback, so the route to it starts at 127.0.0.1.
    let state = sonos_state(dir.path(), LanStream::auto(port.port), Some("127.0.0.1"));
    let stop = serve_lan(&state, |s| matches!(s, ListenerState::Bound { .. })).await;
    assert_eq!(
        state.lan_stream().status().state(),
        ListenerState::Bound {
            address: format!("0.0.0.0:{}", port.port)
        }
    );

    let app = router(state);
    let (token, session_id) = session_with_track(&app).await;
    let played = rpc(
        &app,
        command(
            &session_id,
            "PLAY",
            json!({ "_tag": "transport.play", "payload": {} }),
        ),
        Some(&token),
    )
    .await;
    assert_eq!(played["outcome"]["status"], "dispatched", "{played}");

    let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
    let play = calls
        .lines()
        .rfind(|line| line.starts_with("transport.play|"))
        .expect("play call");
    let input: Value = serde_json::from_str(play.split_once('|').unwrap().1).unwrap();
    let url = reqwest::Url::parse(input["streamUrl"].as_str().unwrap()).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"), "{url}");
    assert_eq!(url.port(), Some(port.port));
    assert_eq!(url.path(), "/stream/track-1");
    // The speaker's fetch: a real request to the listener bound on every IPv4 address.
    let fetched = reqwest::get(url).await.unwrap();
    assert_eq!(fetched.status(), reqwest::StatusCode::OK);
    assert_eq!(fetched.bytes().await.unwrap().as_ref(), b"sonos-audio");
    stop.cancel();
}
