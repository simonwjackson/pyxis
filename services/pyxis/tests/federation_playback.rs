//! Real-process proof for U72a: after the core that added an album is gone, a survivor
//! that runs the same source plugin plays its replicated tracks with its own plugin, and
//! a survivor without that plugin reports them unavailable.
mod federation_support;

use std::path::Path;

use axum::http::header;
use axum::routing::get;
use axum::Router;
use federation_support::*;
use pyxis::db::schema;
use pyxis::db::store::{AccountId, Store};
use serde_json::{json, Value};

const AUDIO: &[u8] = b"replicated-track-bytes";

async fn upstream() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/audio",
        get(|| async { ([(header::CONTENT_TYPE, "audio/webm")], AUDIO) }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{address}/audio")
}

/// Install the laboratory source plugin into a core's plugin directory.
fn install_plugin(state: &Path) {
    let dir = state.join("plugins");
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_pyxis-plugin-laboratory"),
        dir.join("pyxis-plugin-laboratory"),
    )
    .unwrap();
}

async fn first_track(core: &Core) -> Option<Value> {
    core.albums(ACCOUNT)
        .await
        .first()
        .map(|album| album["tracks"][0].clone())
}

async fn stream(core: &Core, track: &str) -> (u16, Vec<u8>) {
    let response = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{}/stream/{track}", core.http))
        .bearer_auth(core.device(ACCOUNT))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.bytes().await.unwrap().to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_survivor_plays_replicated_tracks_with_its_own_plugin_or_reports_unavailable() {
    let url = upstream().await;
    let env = [
        ("PYXIS_LAB_ALBUM", "olak-geogaddi|Geogaddi|Boards of Canada"),
        ("PYXIS_LAB_STREAM_URL", url.as_str()),
    ];
    let (mut a, mut b, mut c) = (
        Core::with_env("a", &env),
        Core::with_env("b", &env),
        Core::new("c"),
    );
    install_plugin(&a.path);
    install_plugin(&b.path);
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;

    // A reads the album from its plugin (which registers candidates there) and adds it.
    let get = json!({ "pluginId": "laboratory", "externalId": "olak-geogaddi" });
    eventually("a's plugin answers", || async {
        a.library(ACCOUNT, "source.album.get", get.clone()).await["outcome"]["status"] == "ready"
    })
    .await;
    let source = a.library(ACCOUNT, "source.album.get", get).await;
    let read = &source["outcome"]["value"];
    let tracks: Vec<Value> = read["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| json!({ "id": t["id"], "title": t["title"], "artist": t["artist"] }))
        .collect();
    let added = a
        .library(
            ACCOUNT,
            "library.album.add",
            json!({
                "title": read["title"],
                "artist": read["artist"],
                "sourceReference": { "pluginId": "laboratory", "externalId": "olak-geogaddi" },
                "tracks": tracks,
            }),
        )
        .await;
    assert_eq!(added["outcome"]["status"], "ready", "{added}");
    let track = added["outcome"]["value"]["tracks"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    for core in [&b, &c] {
        eventually("the album reached every survivor", || async {
            first_track(core)
                .await
                .is_some_and(|t| t["id"] == track.as_str())
        })
        .await;
    }
    a.destroy();

    // b runs the same plugin: the track is playable and /stream serves its bytes.
    eventually("b plays it with its own plugin", || async {
        first_track(&b)
            .await
            .is_some_and(|t| t["playableFormat"]["status"] != "unavailable")
    })
    .await;
    let (status, body) = stream(&b, &track).await;
    assert_eq!(status, 200);
    assert_eq!(body, AUDIO);

    // c has no such plugin: the track is honestly unavailable.
    let on_c = first_track(&c).await.unwrap();
    assert_eq!(on_c["playableFormat"]["status"], "unavailable", "{on_c}");
    assert_ne!(stream(&c, &track).await.0, 200);

    // Re-projection at every start registers nothing twice.
    b.kill();
    b.start().await;
    first_track(&b).await.unwrap();
    b.kill();
    let store = Store::open(&b.path).unwrap();
    let candidates: Vec<Value> = store
        .list(schema::TRACK_CANDIDATES, &AccountId::new(ACCOUNT))
        .unwrap();
    let held: Vec<&Value> = candidates
        .iter()
        .filter(|c| c["trackId"] == track.as_str())
        .collect();
    assert_eq!(held.len(), 1, "{held:?}");
    store.close().unwrap();
}
