//! What registering a search page's tracks costs on a real-size database.
//! Run on a COPY of a state directory:
//! PYXIS_COPY_STATE=/path/to/copy cargo test --release --test commit_cost -- --ignored --nocapture
use pyxis::api::AppState;
use pyxis::db::store::{AccountId, Store};
use pyxis::media::{CandidateMetadata, Fidelity, PluginCandidateInput};
use std::time::Instant;

fn page(run: usize) -> Vec<(String, PluginCandidateInput, CandidateMetadata)> {
    (0..12)
        .map(|i| {
            (
                format!("commit-cost-{run}-{i}-{}", ulid::Ulid::new()),
                PluginCandidateInput {
                    plugin_id: "ytmusic".into(),
                    external_id: format!("cost{run}x{i}"),
                    format: None,
                    fidelity: Fidelity {
                        lossless: false,
                        bitrate_kbps: None,
                        sample_rate_hz: None,
                    },
                },
                CandidateMetadata {
                    title: format!("Song {i}"),
                    artist: "Artist".into(),
                    album_title: None,
                    duration_ms: Some(180_000),
                },
            )
        })
        .collect()
}

#[test]
#[ignore = "measures a copy of a real state directory"]
fn registering_a_search_page() {
    let dir = std::path::PathBuf::from(std::env::var("PYXIS_COPY_STATE").unwrap());
    let size = std::fs::metadata(Store::path_for(&dir))
        .map(|m| m.len())
        .unwrap_or(0);
    let opened = Instant::now();
    let store = Store::open(&dir).expect("store");
    let state = AppState::open(store.clone()).expect("state");
    eprintln!(
        "database {size} bytes; opened in {} ms",
        opened.elapsed().as_millis()
    );
    let account = AccountId::new("default");
    for run in 0..3 {
        let started = Instant::now();
        let before = store.commits();
        state
            .media
            .ensure_plugin_candidates(&account, page(run), "commit-cost")
            .expect("register");
        eprintln!(
            "durable: 12 new tracks in {} ms, {} commit(s)",
            started.elapsed().as_millis(),
            store.commits() - before
        );
    }
    for run in 3..6 {
        let started = Instant::now();
        let before = store.commits();
        state
            .media
            .ensure_plugin_candidates_soon(&account, page(run), "commit-cost")
            .expect("register");
        let answered = started.elapsed();
        assert!(state
            .media
            .settle_candidates(std::time::Duration::from_secs(30)));
        eprintln!(
            "soon: 12 new tracks answered in {} ms, durable after {} ms, {} commit(s)",
            answered.as_millis(),
            started.elapsed().as_millis(),
            store.commits() - before
        );
    }
    let size = std::fs::metadata(Store::path_for(&dir))
        .map(|m| m.len())
        .unwrap_or(0);
    eprintln!("database now {size} bytes");
}

/// New-query search latency on the copy, with the plugins found on PATH (ytmusic).
/// Each query is new to the copy, so its tracks must be registered.
#[tokio::test]
#[ignore = "measures a copy of a real state directory with live plugins"]
async fn new_query_search_on_a_real_size_database() {
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use tower::ServiceExt;
    let dir = std::path::PathBuf::from(std::env::var("PYXIS_COPY_STATE").unwrap());
    let store = Store::open(&dir).expect("store");
    let found = pyxis::plugins::host::discover_candidates(
        &dir.join("plugins"),
        std::env::var_os("PATH").as_deref(),
    );
    let host = pyxis::plugins::host::PluginHost::start(found, Default::default()).expect("host");
    std::thread::sleep(std::time::Duration::from_secs(2));
    let state = AppState::open_with_plugins(store.clone(), host).expect("state");
    let media = state.media.clone();
    let app = pyxis::api::router(state);
    let rpc = |body: serde_json::Value, token: Option<String>| {
        let app = app.clone();
        async move {
            let mut request = Request::builder()
                .method("POST")
                .uri("/rpc")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-pyxis-contract", pyxis::rpc::contract::CONTRACT_ID);
            if let Some(token) = token {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let response = app
                .oneshot(request.body(Body::from(body.to_string())).unwrap())
                .await
                .unwrap();
            let bytes = to_bytes(response.into_body(), 64 << 20).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        }
    };
    // A copy with several accounts refuses a claim: use a device token the copy holds.
    let token = match std::env::var("PYXIS_TOKEN") {
        Ok(token) => token,
        Err(_) => {
            let grant = rpc(
                serde_json::json!({ "_tag": "auth.device.claim", "payload": { "name": "commit-cost" } }),
                None,
            )
            .await;
            grant["outcome"]["value"]["bearerToken"]
                .as_str()
                .unwrap_or_else(|| panic!("claim on the copy: {grant}"))
                .to_owned()
        }
    };
    // The copy is fresh each run, so the first pass of each query registers new tracks.
    let queries =
        std::env::var("PYXIS_QUERIES").unwrap_or_else(|_| "poop,kazoo polka,mogwai".into());
    for query in queries.split(',') {
        for pass in ["new", "again"] {
            let before = store.commits();
            let started = Instant::now();
            let answer = rpc(
                serde_json::json!({ "_tag": "source.search.run",
                    "payload": { "query": query, "limit": 12, "deadlineMs": 8000 } }),
                Some(token.clone()),
            )
            .await;
            let answered = started.elapsed();
            assert!(media.settle_candidates(std::time::Duration::from_secs(30)));
            eprintln!(
                "{pass:5} {query:18} answered {} ms, durable {} ms, {} tracks, {} commit(s)",
                answered.as_millis(),
                started.elapsed().as_millis(),
                answer["outcome"]["value"]["tracks"]
                    .as_array()
                    .map_or(0, Vec::len),
                store.commits() - before
            );
        }
    }
}
