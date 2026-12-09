//! A listed track states the format `/stream` serves, and the two never disagree.
//!
//! Each source here is the laboratory plugin in a provider's shape: a YouTube Music-like
//! search source whose stream resolves to yt-dlp's `webm/opus`, and a Pandora-like station
//! source whose stream resolves to a fixed 128 kbps mp3. Neither states a format before
//! `/stream` resolves the track, so listings must say `atFetch`, not guess. A local file has
//! a recorded format, so a listing states it, with the media type `/stream` then sends.

use std::path::PathBuf;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use pyxis::api::{router, AppState};
use pyxis::db::store::{AccountId, Store};
use pyxis::media::LocalCandidateInput;
use pyxis::plugins::host::{HostPolicy, PluginCandidate, PluginHost};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

const AUDIO: &[u8] = b"laboratory-audio-bytes";

struct Upstream {
    url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The provider's media host. It labels every answer `application/octet-stream`, so a
/// `/stream` media type can only come from the format the plugin stated.
async fn upstream() -> Upstream {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let address = listener.local_addr().expect("upstream address");
    let app = Router::new().route(
        "/audio",
        get(|| async { ([(header::CONTENT_TYPE, "application/octet-stream")], AUDIO) }),
    );
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve upstream");
    });
    Upstream {
        url: format!("http://{address}/audio"),
        task,
    }
}

fn laboratory(id: &str, stream_url: &str) -> PluginCandidate {
    PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
        .with_env("PYXIS_LAB_ID", id)
        .with_env("PYXIS_LAB_BEHAVIOR", "ready")
        .with_env("PYXIS_LAB_STREAM_URL", stream_url)
}

/// YouTube Music's shape: catalog search, and yt-dlp's `ext/acodec` format at resolve time.
fn ytmusic_like(stream_url: &str) -> PluginCandidate {
    laboratory("ytmusic-like", stream_url)
        .with_env("PYXIS_LAB_SEARCH", "Heroes|David Bowie|Heroes|372000")
        .with_env("PYXIS_LAB_STREAM_FORMAT", "webm/opus")
}

/// Pandora's shape: tracks come only from stations, and resolve as a fixed 128 kbps mp3.
fn pandora_like(stream_url: &str) -> PluginCandidate {
    laboratory("pandora-like", stream_url)
        .with_env("PYXIS_LAB_STATION", "pandora-like-station|Pandora Radio")
        .with_env(
            "PYXIS_LAB_STATION_LIST",
            "pandora-like-station|Pandora Radio",
        )
        .with_env("PYXIS_LAB_STREAM_FORMAT", "mp3")
        .with_env("PYXIS_LAB_STREAM_BITRATE_KBPS", "128")
}

struct Harness {
    app: Router,
    state: AppState,
    token: String,
    _dir: tempfile::TempDir,
}

async fn harness(candidates: Vec<PluginCandidate>) -> Harness {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let host = PluginHost::start(candidates, HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state.clone());
    let claim = rpc(
        &app,
        json!({"_tag": "auth.device.claim", "payload": {"name": "format test"}}),
        None,
    )
    .await;
    let token = claim["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("token")
        .to_owned();
    Harness {
        app,
        state,
        token,
        _dir: dir,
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
        .oneshot(
            builder
                .body(Body::from(request.to_string()))
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body");
    serde_json::from_slice(&body).expect("JSON")
}

/// What `/stream` said about the bytes it served: `Content-Type` and `x-pyxis-candidate-id`.
async fn stream(harness: &Harness, track_id: &str) -> (String, String) {
    let response = harness
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/stream/{track_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {}", harness.token))
                .body(Body::empty())
                .expect("stream request"),
        )
        .await
        .expect("stream response");
    assert_eq!(response.status(), StatusCode::OK);
    let header_text = |name: &str| {
        response.headers()[name]
            .to_str()
            .expect("header text")
            .to_owned()
    };
    let headers = (
        header_text("content-type"),
        header_text("x-pyxis-candidate-id"),
    );
    to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("stream body");
    headers
}

async fn search_track(harness: &Harness) -> Value {
    let result = rpc(
        &harness.app,
        json!({"_tag": "source.search.run", "payload": {"query": "Bowie", "limit": 1}}),
        Some(&harness.token),
    )
    .await;
    assert_eq!(result["outcome"]["status"], "ready");
    result["outcome"]["value"]["tracks"][0].clone()
}

fn candidate_id(format: &Value) -> &str {
    format["value"]["candidateId"]
        .as_str()
        .expect("candidate id")
}

#[tokio::test]
async fn a_ytmusic_shaped_search_track_states_its_format_at_fetch() {
    let upstream = upstream().await;
    let harness = harness(vec![ytmusic_like(&upstream.url)]).await;

    let track = search_track(&harness).await;
    let format = &track["playableFormat"];
    assert_eq!(format["status"], "atFetch", "{track}");
    assert_eq!(
        format["value"].as_object().expect("value").len(),
        1,
        "atFetch names only the candidate: {format}"
    );

    let (content_type, served) = stream(&harness, track["id"].as_str().expect("id")).await;
    assert_eq!(content_type, "audio/webm");
    assert_eq!(served, candidate_id(format));
}

#[tokio::test]
async fn a_pandora_shaped_station_track_states_its_format_at_fetch() {
    let upstream = upstream().await;
    let harness = harness(vec![pandora_like(&upstream.url)]).await;

    let batch = rpc(
        &harness.app,
        json!({
            "_tag": "source.station.next",
            "payload": {"pluginId": "pandora-like", "stationId": "pandora-like-station"}
        }),
        Some(&harness.token),
    )
    .await;
    assert_eq!(batch["outcome"]["status"], "ready");
    let track = &batch["outcome"]["value"]["tracks"][0];
    let format = &track["playableFormat"];
    assert_eq!(format["status"], "atFetch", "{track}");

    let (content_type, served) = stream(&harness, track["id"].as_str().expect("id")).await;
    assert_eq!(content_type, "audio/mpeg");
    assert_eq!(served, candidate_id(format));
}

#[tokio::test]
async fn a_library_track_with_a_local_file_states_the_format_stream_sends() {
    let upstream = upstream().await;
    let harness = harness(vec![ytmusic_like(&upstream.url)]).await;
    let track = search_track(&harness).await;
    let track_id = track["id"].as_str().expect("id").to_owned();

    let added = rpc(
        &harness.app,
        json!({
            "_tag": "library.album.add",
            "payload": {
                "title": "Heroes",
                "artist": "David Bowie",
                "tracks": [{"id": track_id, "title": "Heroes", "artist": "David Bowie"}]
            }
        }),
        Some(&harness.token),
    )
    .await;
    assert_eq!(added["outcome"]["status"], "ready");
    let added_format = &added["outcome"]["value"]["tracks"][0]["playableFormat"];
    assert_eq!(added_format["status"], "atFetch", "{added}");

    // A lossless local file, as a fidelity upgrade leaves it, outranks the remote candidate.
    let source = harness._dir.path().join("heroes.flac");
    std::fs::write(&source, AUDIO).expect("local file");
    // The first claimed device owns the `default` account.
    let account = AccountId::new("default");
    harness
        .state
        .media
        .import_local_candidate(
            &account,
            &track_id,
            &source,
            LocalCandidateInput::lossless("flac", false),
            "test",
        )
        .expect("local candidate");

    let listed = rpc(
        &harness.app,
        json!({"_tag": "library.albums.list", "payload": {}}),
        Some(&harness.token),
    )
    .await;
    assert_eq!(listed["outcome"]["status"], "ready");
    let format = &listed["outcome"]["value"][0]["tracks"][0]["playableFormat"];
    assert_eq!(format["status"], "known", "{listed}");
    assert_eq!(format["value"]["format"], "flac");
    assert_eq!(format["value"]["contentType"], "audio/flac");
    assert_eq!(format["value"]["fidelity"]["lossless"], true);
    assert_ne!(candidate_id(format), candidate_id(added_format));

    // The source listing names the same recording, so it states the same bytes.
    assert_eq!(search_track(&harness).await["playableFormat"], *format);

    let (content_type, served) = stream(&harness, &track_id).await;
    assert_eq!(content_type, format["value"]["contentType"]);
    assert_eq!(served, candidate_id(format));
}
