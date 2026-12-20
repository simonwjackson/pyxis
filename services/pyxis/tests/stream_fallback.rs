//! D88: quality first, the local copy on failure. A provider candidate outranks the local
//! file; when its stream fails before the first byte, the same request plays the local file
//! and names it in `x-pyxis-candidate-id`. A failure after bytes started is returned as is.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use pyxis::api::{router, AppState};
use pyxis::db::store::{AccountId, Store};
use pyxis::library::{AlbumInput, Library, TrackInput};
use pyxis::media::{Fidelity, LocalCandidateInput, PluginCandidateInput};
use pyxis::plugins::host::{HostPolicy, PluginCandidate, PluginHost};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

const REMOTE: &[u8] = b"remote-lossless-bytes";
const LOCAL: &[u8] = b"local-mp3-bytes";
const CALL_TIMEOUT: Duration = Duration::from_secs(1);

struct Upstream {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve(app: Router) -> Upstream {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve upstream");
    });
    Upstream {
        url: format!("http://{address}/audio"),
        task,
    }
}

async fn upstream(status: StatusCode) -> Upstream {
    serve(Router::new().route("/audio", get(move || async move { (status, REMOTE) }))).await
}

/// Sends the first range of a 4096-byte file, then fails every later request.
async fn failing_mid_stream() -> Upstream {
    serve(Router::new().route(
        "/audio",
        get(|headers: HeaderMap| async move {
            let range = headers
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            if range.starts_with("bytes=0-") {
                (
                    StatusCode::PARTIAL_CONTENT,
                    [(header::CONTENT_RANGE, "bytes 0-1023/4096")],
                    vec![7u8; 1024],
                )
                    .into_response()
            } else {
                StatusCode::INTERNAL_SERVER_ERROR.into_response()
            }
        }),
    ))
    .await
}

fn source(behavior: &str, url: Option<&str>) -> PluginCandidate {
    let candidate =
        PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
            .with_env("PYXIS_LAB_ID", "remote")
            .with_env("PYXIS_LAB_BEHAVIOR", behavior);
    match url {
        Some(url) => candidate.with_env("PYXIS_LAB_STREAM_URL", url),
        // Without a URL the plugin answers stream.resolve with a value that is not a stream.
        None => candidate,
    }
}

fn policy() -> HostPolicy {
    HostPolicy {
        call_timeout: CALL_TIMEOUT,
        ..HostPolicy::default()
    }
}

struct Harness {
    dir: tempfile::TempDir,
    state: AppState,
    remote_candidate: String,
    local_candidate: Option<String>,
}

/// A track with a lossless provider candidate and, optionally, a lossy local file.
fn harness(plugins: Vec<PluginCandidate>, with_local: bool, lan: bool) -> Harness {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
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
        .expect("album");
    let host = PluginHost::start(plugins, policy()).expect("host");
    let state = AppState::open_with_plugins_and_lan_base(
        store,
        host,
        lan.then(|| "http://192.168.1.2:4488".to_string()),
    )
    .expect("state");
    let remote = state
        .media
        .add_plugin_candidate(
            &account,
            "track-1",
            PluginCandidateInput {
                plugin_id: "remote".into(),
                external_id: "external-1".into(),
                format: Some("mp3".into()),
                fidelity: Fidelity {
                    lossless: true,
                    bitrate_kbps: Some(1_000),
                    sample_rate_hz: Some(44_100),
                },
            },
            "test",
        )
        .expect("remote candidate");
    let local = with_local.then(|| {
        let path = dir.path().join("local.mp3");
        std::fs::write(&path, LOCAL).unwrap();
        let mut input = LocalCandidateInput::lossless("mp3", true);
        input.fidelity = Fidelity {
            lossless: false,
            bitrate_kbps: Some(192),
            sample_rate_hz: None,
        };
        state
            .media
            .import_local_candidate(&account, "track-1", &path, input, "test")
            .expect("local")
            .candidate
            .id
    });
    Harness {
        dir,
        state,
        remote_candidate: remote.id,
        local_candidate: local,
    }
}

async fn rpc(app: &Router, request: Value, bearer: Option<&str>) -> Value {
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

async fn claim(app: &Router) -> String {
    let claimed = rpc(
        app,
        json!({ "_tag": "auth.device.claim", "payload": { "name": "fallback" } }),
        None,
    )
    .await;
    claimed["outcome"]["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .into()
}

struct Played {
    status: StatusCode,
    candidate: Option<String>,
    body: Vec<u8>,
    elapsed: Duration,
}

async fn send(app: &Router, request: Request<Body>) -> Played {
    let started = Instant::now();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let candidate = response
        .headers()
        .get("x-pyxis-candidate-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap()
        .to_vec();
    Played {
        status,
        candidate,
        body,
        elapsed: started.elapsed(),
    }
}

async fn play(harness: &Harness) -> Played {
    let app = router(harness.state.clone());
    let token = claim(&app).await;
    send(
        &app,
        Request::builder()
            .uri("/stream/track-1")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
}

fn code(played: &Played) -> String {
    let value: Value = serde_json::from_slice(&played.body).expect("failure JSON");
    value["failure"]["code"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_never_answers_falls_back_to_the_local_copy_within_its_timeout() {
    let h = harness(
        vec![source("hang", Some("http://127.0.0.1:9/never"))],
        true,
        false,
    );
    let played = play(&h).await;
    assert_eq!(played.status, StatusCode::OK);
    assert_eq!(played.body, LOCAL);
    assert_eq!(played.candidate, h.local_candidate);
    // The plugin host waits the call timeout plus its one-second supervisor margin.
    assert!(
        played.elapsed < CALL_TIMEOUT + Duration::from_secs(3),
        "{:?}",
        played.elapsed
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_error_or_an_upstream_error_falls_back_to_the_local_copy() {
    let plugin_error = harness(vec![source("ready", None)], true, false);
    let played = play(&plugin_error).await;
    assert_eq!(played.status, StatusCode::OK);
    assert_eq!(played.body, LOCAL);
    assert_eq!(played.candidate, plugin_error.local_candidate);

    let failing = upstream(StatusCode::INTERNAL_SERVER_ERROR).await;
    let network_error = harness(vec![source("ready", Some(&failing.url))], true, false);
    let played = play(&network_error).await;
    assert_eq!(played.body, LOCAL);
    assert_eq!(played.candidate, network_error.local_candidate);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_provider_is_served_ahead_of_the_local_copy() {
    let ok = upstream(StatusCode::OK).await;
    let h = harness(vec![source("ready", Some(&ok.url))], true, false);
    let played = play(&h).await;
    assert_eq!(played.status, StatusCode::OK);
    assert_eq!(played.body, REMOTE);
    assert_eq!(
        played.candidate.as_deref(),
        Some(h.remote_candidate.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_local_copy_the_original_failure_is_returned() {
    let failing = upstream(StatusCode::INTERNAL_SERVER_ERROR).await;
    let h = harness(vec![source("ready", Some(&failing.url))], false, false);
    let played = play(&h).await;
    assert_eq!(played.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&played), "upstream.status");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_after_bytes_started_is_not_retried_locally() {
    let broken = failing_mid_stream().await;
    let h = harness(vec![source("ready", Some(&broken.url))], true, false);
    let played = play(&h).await;
    assert_eq!(played.status, StatusCode::BAD_GATEWAY);
    assert_eq!(code(&played), "upstream.status");
    assert_ne!(played.body, LOCAL);
}

/// The `streamUrl` of the last `transport.play` the laboratory output received.
fn last_play_url(log: &Path) -> String {
    let log = std::fs::read_to_string(log).expect("call log");
    let line = log
        .lines()
        .rev()
        .find(|line| line.starts_with("transport.play|"))
        .expect("a play call");
    let input: Value = serde_json::from_str(line.split_once('|').unwrap().1).expect("input");
    input["streamUrl"].as_str().expect("stream url").to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_output_path_plays_the_local_copy_when_the_provider_never_answers() {
    let dir = tempfile::tempdir().unwrap();
    let call_log = dir.path().join("calls.log");
    let output = PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
        .with_env("PYXIS_LAB_ID", "sonos")
        .with_env("PYXIS_LAB_CAPABILITY", "output")
        .with_env("PYXIS_LAB_OUTPUT_STATE_FILE", dir.path().join("state"))
        .with_env("PYXIS_LAB_PLAY_POSITION_FILE", dir.path().join("position"))
        .with_env("PYXIS_LAB_CALL_LOG", call_log.as_os_str());
    let h = harness(
        vec![output, source("hang", Some("http://127.0.0.1:9/never"))],
        true,
        true,
    );
    let app = router(h.state.clone());
    let token = claim(&app).await;
    let grouped = rpc(
        &app,
        json!({ "_tag": "output.group.set", "payload": {
            "pluginId": "sonos", "coordinatorId": "RINCON_TEST", "memberIds": ["RINCON_TEST"] } }),
        Some(&token),
    )
    .await;
    assert_eq!(grouped["outcome"]["status"], "ready", "{grouped}");
    let created = rpc(
        &app,
        json!({ "_tag": "output.session.create", "payload": {
            "pluginId": "sonos", "targetId": "RINCON_TEST", "name": "Room" } }),
        Some(&token),
    )
    .await;
    let session = created["outcome"]["value"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    for (id, command) in [
        (
            "QUEUE",
            json!({ "_tag": "queue.add", "payload": { "trackIds": ["track-1"] } }),
        ),
        ("PLAY", json!({ "_tag": "transport.play", "payload": {} })),
    ] {
        let sent = rpc(
            &app,
            json!({ "_tag": "session.command.send", "payload": {
                "sessionId": session, "commandId": id, "command": command } }),
            Some(&token),
        )
        .await;
        assert_eq!(sent["outcome"]["status"], "dispatched", "{sent}");
    }
    // The speaker fetches the URL it was given; it names the local candidate.
    let url = last_play_url(&call_log);
    let path = url.trim_start_matches("http://192.168.1.2:4488");
    let lan = pyxis::api::stream_router(h.state.clone());
    let fetched = send(
        &lan,
        Request::builder().uri(path).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(fetched.status, StatusCode::OK);
    assert_eq!(fetched.body, LOCAL);
    assert_eq!(fetched.candidate, h.local_candidate);
    drop(h.dir);
}
