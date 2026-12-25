use std::path::PathBuf;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use pyxis::api::{router, AppState};
use pyxis::db::store::{AccountId, Store};
use pyxis::media::ResolveOutcome;
use pyxis::plugins::host::{HostPolicy, PluginCandidate, PluginHost};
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

async fn claim(app: &axum::Router) -> String {
    rpc(
        app,
        json!({
            "_tag": "auth.device.claim",
            "payload": { "name": "search test" }
        }),
        None,
    )
    .await["outcome"]["value"]["bearerToken"]
        .as_str()
        .expect("token")
        .to_string()
}

fn search_plugin() -> PluginCandidate {
    PluginCandidate::new(PathBuf::from(env!("CARGO_BIN_EXE_pyxis-plugin-laboratory")))
        .with_env("PYXIS_LAB_ID", "search-source")
        .with_env("PYXIS_LAB_BEHAVIOR", "ready")
        .with_env("PYXIS_LAB_SEARCH", "Heroes|David Bowie|Heroes|372000")
}

#[tokio::test]
async fn one_search_returns_albums_artists_and_songs() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let candidate = search_plugin()
        .with_env("PYXIS_LAB_ALBUM", "MPRE_album|Heroes|David Bowie")
        .with_env("PYXIS_LAB_ARTIST", "UC1234567890123456789012|David Bowie");
    let host = PluginHost::start(vec![candidate], HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let result = rpc(
        &app,
        json!({
            "_tag": "source.search.run",
            "payload": { "query": "Bowie", "limit": 5 }
        }),
        Some(&token),
    )
    .await;

    let value = &result["outcome"]["value"];
    assert_eq!(result["outcome"]["status"], "ready");
    assert_eq!(value["tracks"][0]["title"], "Heroes");
    assert_eq!(value["albums"][0]["externalId"], "MPRE_album");
    assert_eq!(value["albums"][0]["sourcePluginId"], "search-source");
    assert_eq!(
        value["artists"][0]["externalId"],
        "UC1234567890123456789012"
    );
    assert_eq!(value["artists"][0]["name"], "David Bowie");
    assert_eq!(value["artists"][0]["sourcePluginId"], "search-source");
    assert_eq!(value["failures"].as_array().expect("failures").len(), 0);
    let source = &value["tracks"][0];
    let lookup = rpc(
        &app,
        json!({"_tag":"library.tracks.get", "payload":{"trackIds":[source["id"]]}}),
        Some(&token),
    )
    .await;
    let metadata = &lookup["outcome"]["value"]["tracks"][0];
    assert_eq!(metadata["title"], source["title"]);
    assert_eq!(metadata["artist"], source["artist"]);
    assert_eq!(metadata["durationMs"], source["durationMs"]);
    assert_eq!(metadata["albumTitle"], source["album"]);
    assert!(metadata.get("albumId").is_none());
}

#[tokio::test]
async fn a_source_that_cannot_search_every_kind_is_not_a_failure() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let host = PluginHost::start(vec![search_plugin()], HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let result = rpc(
        &app,
        json!({
            "_tag": "source.search.run",
            "payload": { "query": "Bowie", "limit": 5 }
        }),
        Some(&token),
    )
    .await;

    let value = &result["outcome"]["value"];
    assert_eq!(result["outcome"]["status"], "ready");
    assert_eq!(value["tracks"].as_array().expect("tracks").len(), 1);
    assert_eq!(value["artists"].as_array().expect("artists").len(), 0);
    assert_eq!(value["playlists"], json!([]));
    assert_eq!(value["failures"].as_array().expect("failures").len(), 0);
}

#[tokio::test]
async fn every_result_kind_honours_the_requested_limit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let candidate = search_plugin()
        .with_env("PYXIS_LAB_ALBUM", "MPRE_album|Heroes|David Bowie")
        .with_env("PYXIS_LAB_ARTIST", "UC1234567890123456789012|David Bowie")
        .with_env("PYXIS_LAB_RESULT_COPIES", "4");
    let host = PluginHost::start(vec![candidate], HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let result = rpc(
        &app,
        json!({
            "_tag": "source.search.run",
            "payload": { "query": "Bowie", "limit": 2 }
        }),
        Some(&token),
    )
    .await;

    let value = &result["outcome"]["value"];
    assert_eq!(value["tracks"].as_array().expect("tracks").len(), 2);
    assert_eq!(value["albums"].as_array().expect("albums").len(), 2);
    assert_eq!(value["artists"].as_array().expect("artists").len(), 2);
}

#[tokio::test]
async fn search_returns_canonical_tracks_and_registers_playable_candidates() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let host = PluginHost::start(vec![search_plugin()], HostPolicy::default()).expect("host");
    let plugins = host.clone();
    let state = AppState::open_with_plugins(store, host).expect("state");
    let media = state.media.clone();
    let app = router(state);
    let token = claim(&app).await;

    let result = rpc(
        &app,
        json!({
            "_tag": "source.search.run",
            "payload": { "query": "Bowie", "limit": 5 }
        }),
        Some(&token),
    )
    .await;

    assert_eq!(result["outcome"]["status"], "ready");
    let track = &result["outcome"]["value"]["tracks"][0];
    assert_eq!(track["title"], "Heroes");
    assert_eq!(track["artist"], "David Bowie");
    assert_eq!(track["sourcePluginId"], "search-source");
    let track_id = track["id"].as_str().expect("track id");
    assert!(!track_id.contains("search-source"));

    assert!(matches!(
        media
            .resolve(&AccountId::new("default"), track_id, &plugins.live_ids())
            .expect("resolve"),
        ResolveOutcome::Ready(_)
    ));
}

#[tokio::test]
async fn search_with_no_source_plugins_is_an_honest_no_sources_outcome() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state = AppState::open(Store::open(dir.path()).expect("store")).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let result = rpc(
        &app,
        json!({
            "_tag": "source.search.run",
            "payload": { "query": "Bowie", "limit": 5 }
        }),
        Some(&token),
    )
    .await;

    assert_eq!(result["outcome"]["status"], "noSources");
}

/// A search answers before its labels are durable (D161). A test that stops a core stops
/// it as `main` does: the held candidates become durable first.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

#[tokio::test]
// The guard keeps the second search's commit after its answer, the order that once let
// the reopened core read the first label (D161).
#[allow(clippy::await_holding_lock)]
async fn rediscovery_replaces_the_persisted_label_including_removed_fields() {
    let dir = tempfile::tempdir().unwrap();
    let open = |candidate| {
        let host = PluginHost::start(vec![candidate], HostPolicy::default()).unwrap();
        let state = AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap();
        (router(state.clone()), state.media.clone())
    };
    let (app, media) = open(search_plugin());
    let token = claim(&app).await;
    let search = json!({"_tag":"source.search.run","payload":{"query":"Bowie"}});
    let first = rpc(&app, search.clone(), Some(&token)).await;
    let id = first["outcome"]["value"]["tracks"][0]["id"]
        .as_str()
        .unwrap();
    let lookup = json!({"_tag":"library.tracks.get","payload":{"trackIds":[id]}});
    let first_label = rpc(&app, lookup.clone(), Some(&token)).await;
    assert_eq!(
        first_label["outcome"]["value"]["tracks"][0],
        json!({"id":id,"title":"Heroes","artist":"David Bowie","albumTitle":"Heroes","durationMs":372000})
    );
    // Stop as `main` does: what the search holds becomes durable first.
    assert!(media.settle_candidates(SETTLE));
    drop(app);

    let (app, media) =
        open(search_plugin().with_env("PYXIS_LAB_SEARCH", "Revised title|David Bowie"));
    let held = media.hold_candidate_commits();
    let updated = rpc(&app, search, Some(&token)).await;
    assert_eq!(updated["outcome"]["value"]["tracks"][0]["id"], id);
    let revised =
        json!({"tracks":[{"id":id,"title":"Revised title","artist":"David Bowie"}],"misses":[]});
    let before_commit = rpc(&app, lookup.clone(), Some(&token)).await;
    assert_eq!(before_commit["outcome"]["value"], revised);
    drop(held);
    assert!(media.settle_candidates(SETTLE));
    drop(app);

    let app = router(AppState::open(Store::open(dir.path()).unwrap()).unwrap());
    let read = rpc(&app, lookup, Some(&token)).await;
    assert_eq!(read["outcome"]["value"], revised);
}

#[tokio::test]
async fn search_pages_resume_only_the_issuing_plugin_kind_and_query() {
    let source = |id| {
        search_plugin()
            .with_env("PYXIS_LAB_ID", id)
            .with_env("PYXIS_LAB_ALBUM", "album|Heroes|David Bowie")
            .with_env("PYXIS_LAB_ARTIST", "artist|David Bowie")
            .with_env("PYXIS_LAB_CONTINUATION", "private")
    };
    let dir = tempfile::tempdir().unwrap();
    let host =
        PluginHost::start(vec![source("one"), source("two")], HostPolicy::default()).unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    let first = rpc(
        &app,
        json!({"_tag":"source.search.run","payload":{"query":"Bowie"}}),
        Some(&token),
    )
    .await;
    let pages = first["outcome"]["value"]["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 6);
    for page in pages {
        let kind = page["kind"].as_str().unwrap();
        let result = rpc(
            &app,
            json!({"_tag":"source.search.run","payload":{"query":"Bowie","page":page}}),
            Some(&token),
        )
        .await;
        let value = &result["outcome"]["value"];
        assert_eq!(result["outcome"]["status"], "ready");
        assert!(value["pages"].is_null());
        assert_eq!(value["failures"], json!([]));
        assert_eq!(value[kind][0]["sourcePluginId"], page["pluginId"]);
        for section in ["albums", "artists", "tracks"] {
            assert_eq!(
                value[section].as_array().unwrap().len(),
                usize::from(kind == section)
            );
        }
    }
    let issued = &pages[0];
    let mut wrong_kind = issued.clone();
    wrong_kind["kind"] = json!(if issued["kind"] == "tracks" {
        "albums"
    } else {
        "tracks"
    });
    let mut wrong_source = issued.clone();
    wrong_source["pluginId"] = json!(if issued["pluginId"] == "one" {
        "two"
    } else {
        "one"
    });
    let mut tampered = issued.clone();
    let token_text = issued["cursor"].as_str().unwrap();
    let replacement = if token_text.starts_with('A') {
        "B"
    } else {
        "A"
    };
    tampered["cursor"] = json!(format!("{replacement}{}", &token_text[1..]));
    for (query, page) in [
        ("Bowie", &wrong_kind),
        ("Bowie", &wrong_source),
        ("other", issued),
        ("Bowie", &tampered),
    ] {
        let refused = rpc(
            &app,
            json!({"_tag":"source.search.run","payload":{"query":query,"page":page}}),
            Some(&token),
        )
        .await;
        assert_eq!(refused["outcome"]["status"], "invalid");
    }
}

#[tokio::test]
async fn declared_catalog_pages_are_bounded_and_query_sealed() {
    let dir = tempfile::tempdir().unwrap();
    let reads = json!({"playlist.search":{"playlists":[{"externalId":"a","title":"A"},{"externalId":"b","title":"B"}],"cursor":"raw"},"search.suggest":{"items":["a","b"],"cursor":"raw"}});
    let host = PluginHost::start(
        vec![search_plugin().with_env("PYXIS_LAB_READS", reads.to_string())],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    let search = rpc(
        &app,
        json!({"_tag":"source.search.run","payload":{"query":"a","limit":1}}),
        Some(&token),
    )
    .await;
    assert_eq!(
        search["outcome"]["value"]["playlists"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_ne!(
        search["outcome"]["value"]["pages"][0]["cursor"]
            .as_str()
            .unwrap(),
        "raw"
    );
    let mut req = json!({"_tag":"source.search.suggest","payload":{"pluginId":"search-source","query":"a","limit":1}});
    let page = rpc(&app, req.clone(), Some(&token)).await;
    assert_eq!(page["outcome"]["value"]["items"], json!(["a"]), "{page}");
    req["payload"]["cursor"] = page["outcome"]["value"]["cursor"].clone();
    req["payload"]["query"] = "b".into();
    assert_eq!(
        rpc(&app, req, Some(&token)).await["outcome"]["status"],
        "invalid"
    );
}

#[tokio::test]
// The guard keeps the commit window open across the requests; the writer is its own
// thread, so nothing on this runtime waits for it.
#[allow(clippy::await_holding_lock)]
async fn related_tracks_are_playable_but_not_saved_and_discography_pages_bind_artist() {
    let dir = tempfile::tempdir().unwrap();
    let reads = json!({"track.related":{"items":[{"source":"lab","externalId":"recording","title":"Related","artist":"Artist"}],"cursor":"next"},"artist.discography":{"items":[{"externalId":"release","title":"Single","artist":"Artist","releaseType":"single"}],"cursor":"next"}});
    let host = PluginHost::start(
        vec![search_plugin().with_env("PYXIS_LAB_READS", reads.to_string())],
        HostPolicy::default(),
    )
    .unwrap();
    let state = AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap();
    let media = state.media.clone();
    let app = router(state);
    let token = claim(&app).await;
    // The related track is not durable before library.tracks.get reads it: that read must
    // see it anyway (it once raced the commit and read nothing).
    let held = media.hold_candidate_commits();
    let read = |tag: &str, id: &str| json!({"_tag":tag,"payload":{"pluginId":"search-source","externalId":id}});
    let page = rpc(&app, read("source.track.related", "seed"), Some(&token)).await;
    let track = &page["outcome"]["value"]["items"][0];
    assert_eq!(track["externalId"], "recording");
    let lookup = rpc(
        &app,
        json!({"_tag":"library.tracks.get","payload":{"trackIds":[track["id"]]}}),
        Some(&token),
    )
    .await;
    assert_eq!(lookup["outcome"]["value"]["tracks"][0]["title"], "Related");
    assert!(lookup["outcome"]["value"]["tracks"][0]
        .get("albumId")
        .is_none());
    drop(held);
    let page = rpc(
        &app,
        read("source.artist.discography", "artist"),
        Some(&token),
    )
    .await;
    assert_eq!(
        page["outcome"]["value"]["items"][0]["releaseType"],
        "single"
    );
    let mut wrong = read("source.artist.discography", "other");
    wrong["payload"]["cursor"] = page["outcome"]["value"]["cursor"].clone();
    assert_eq!(
        rpc(&app, wrong, Some(&token)).await["outcome"]["status"],
        "invalid"
    );
}

#[tokio::test]
async fn lyrics_distinguish_plain_and_timed_lines_from_an_unsupported_source() {
    let dir = tempfile::tempdir().unwrap();
    let lyrics = json!({"status":"found","value":{"lines":[{"text":"plain"},{"text":"timed","startMs":320}]}});
    let host = PluginHost::start(
        vec![search_plugin().with_env(
            "PYXIS_LAB_READS",
            json!({"track.lyrics":lyrics}).to_string(),
        )],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    let read = |plugin: &str| json!({"_tag":"source.track.lyrics","payload":{"pluginId":plugin,"externalId":"recording"}});
    assert_eq!(
        rpc(&app, read("search-source"), Some(&token)).await["outcome"],
        json!({"status":"ready","value":lyrics})
    );
    assert_eq!(
        rpc(&app, read("absent"), Some(&token)).await["outcome"]["status"],
        "unsupported"
    );
}

#[tokio::test]
async fn a_search_page_must_fit_the_resume_request_with_its_query() {
    // Leave one byte on the safe side of the paging budget. The next source's
    // continuation is two raw bytes longer and crosses it after sealing.
    let mut query = "\"".repeat(450_000); // Each quote takes two bytes on the wire.
    let plugin_id = "search-source";
    let prefix = "x".repeat(4096);
    for extra in ["", "xx"] {
        let dir = tempfile::tempdir().unwrap();
        let host = PluginHost::start(
            vec![search_plugin().with_env("PYXIS_LAB_CONTINUATION", format!("{prefix}{extra}"))],
            HostPolicy::default(),
        )
        .unwrap();
        let app =
            router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
        let bearer = claim(&app).await;
        let request = |query: &str| json!({"_tag":"source.search.run","payload":{"query":query}});
        if extra.is_empty() {
            let probe = rpc(&app, request("size probe"), Some(&bearer)).await;
            let token_len = probe["outcome"]["value"]["pages"][0]["cursor"]
                .as_str()
                .unwrap()
                .len();
            let varying_bytes = json!(["default", plugin_id, "search", {"query": &query}])
                .to_string()
                .len();
            let remaining = 1024 * 1024 - 1024 - varying_bytes - token_len;
            query.push_str(&"q".repeat(remaining - 1));
        }
        let first = rpc(&app, request(&query), Some(&bearer)).await;
        if extra.is_empty() {
            assert_eq!(first["outcome"]["status"], "ready");
            assert!(first["outcome"]["value"]["pages"][0]["cursor"].is_string());
            let mut next = request(&query);
            next["payload"]["page"] = first["outcome"]["value"]["pages"][0].clone();
            let resumed = rpc(&app, next, Some(&bearer)).await;
            assert_eq!(resumed["outcome"]["status"], "ready");
            assert!(resumed["outcome"]["value"]["pages"].is_null());
            assert_eq!(resumed["outcome"]["value"]["failures"], json!([]));
        } else {
            assert_eq!(first["outcome"]["status"], "unavailable");
        }
    }
}

#[tokio::test]
async fn positional_playlist_rows_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let reads =
        json!({"playlist.search":{"playlists":[["id","title",null,null,null,"another-source"]]}});
    let host = PluginHost::start(
        vec![search_plugin().with_env("PYXIS_LAB_READS", reads.to_string())],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    let search = rpc(
        &app,
        json!({"_tag":"source.search.run","payload":{"query":"one"}}),
        Some(&token),
    )
    .await;
    assert_eq!(search["outcome"]["value"]["playlists"], json!([]));
    assert_eq!(
        search["outcome"]["value"]["failures"][0]["failure"]["code"],
        "plugin.invalidSearch"
    );
}

#[tokio::test]
async fn positional_source_pages_and_discography_rows_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let reads = json!({"artist.discography":{"items":[[null,"id","title","artist",null,null,"another-source"]]},"search.suggest":[["one","two"],"raw-secret"]});
    let host = PluginHost::start(
        vec![search_plugin().with_env("PYXIS_LAB_READS", reads.to_string())],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    for (tag, payload) in [
        (
            "source.search.suggest",
            json!({"pluginId":"search-source","query":"one","limit":1}),
        ),
        (
            "source.artist.discography",
            json!({"pluginId":"search-source","externalId":"artist"}),
        ),
    ] {
        let page = rpc(&app, json!({"_tag":tag,"payload":payload}), Some(&token)).await;
        assert_eq!(page["outcome"]["status"], "unavailable");
        assert!(!page.to_string().contains("raw-secret"));
    }
}

#[tokio::test]
async fn a_misspelled_cursor_field_is_refused_not_read_as_exhaustion() {
    let dir = tempfile::tempdir().unwrap();
    let reads = json!({
        "search.suggest":{"items":["one"],"nextCursor":"more"},
        "playlist.search":{"playlists":[],"nextCursor":"more"}
    });
    let host = PluginHost::start(
        vec![search_plugin().with_env("PYXIS_LAB_READS", reads.to_string())],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    let suggest = rpc(
        &app,
        json!({"_tag":"source.search.suggest","payload":{"pluginId":"search-source","query":"one","limit":1}}),
        Some(&token),
    )
    .await;
    assert_eq!(suggest["outcome"]["status"], "unavailable");
    let search = rpc(
        &app,
        json!({"_tag":"source.search.run","payload":{"query":"one"}}),
        Some(&token),
    )
    .await;
    assert_eq!(
        search["outcome"]["value"]["failures"][0]["failure"]["code"],
        "plugin.invalidSearch"
    );
}

#[tokio::test]
async fn atomic_metadata_reads_send_only_the_documented_selectors() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("inputs");
    let reads = json!({"track.details":{"items":[]},"track.credits":[],"track.lyrics":{"status":"notFound"}});
    let host = PluginHost::start(
        vec![search_plugin()
            .with_env("PYXIS_LAB_READS", reads.to_string())
            .with_env("PYXIS_LAB_CALL_LOG", log.to_str().unwrap())],
        HostPolicy::default(),
    )
    .unwrap();
    let app = router(AppState::open_with_plugins(Store::open(dir.path()).unwrap(), host).unwrap());
    let token = claim(&app).await;
    for (op, selector) in [
        ("track.details", json!({"externalIds":["id"]})),
        ("track.credits", json!({"externalId":"id"})),
        ("track.lyrics", json!({"externalId":"id"})),
    ] {
        let mut payload = selector.clone();
        payload["pluginId"] = "search-source".into();
        let result = rpc(
            &app,
            json!({"_tag":format!("source.{op}"),"payload":payload}),
            Some(&token),
        )
        .await;
        assert_eq!(result["outcome"]["status"], "ready", "{result}");
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.lines().any(|line| line == format!("{op}|{selector}")),
            "{calls}"
        );
    }
}

#[tokio::test]
async fn a_search_page_registers_its_tracks_in_one_commit() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let counter = store.clone();
    let candidate = search_plugin().with_env("PYXIS_LAB_RESULT_COPIES", "8");
    let host = PluginHost::start(vec![candidate], HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let media = state.media.clone();
    let app = router(state);
    let token = claim(&app).await;
    let search = json!({
        "_tag": "source.search.run",
        "payload": { "query": "Bowie", "limit": 10 }
    });

    let before = counter.commits();
    let first = rpc(&app, search.clone(), Some(&token)).await;
    assert_eq!(
        first["outcome"]["value"]["tracks"].as_array().map(Vec::len),
        Some(8)
    );
    // A commit per track cost about 0.85 s each on a busy core: 17 s for one page. The
    // page now commits once, after the answer.
    assert!(media.settle_candidates(std::time::Duration::from_secs(10)));
    assert_eq!(
        counter.commits() - before,
        1,
        "eight new tracks, one commit"
    );

    let before = counter.commits();
    rpc(&app, search, Some(&token)).await;
    assert!(media.settle_candidates(std::time::Duration::from_secs(10)));
    assert_eq!(
        counter.commits() - before,
        0,
        "known tracks are not written again"
    );
}

/// A source whose search kinds answer only when the test opens them (see the laboratory).
fn held_source(id: &str, gate: &std::path::Path) -> PluginCandidate {
    search_plugin()
        .with_env("PYXIS_LAB_ID", id)
        .with_env("PYXIS_LAB_ALBUM", "MPRE_album|Heroes|David Bowie")
        .with_env("PYXIS_LAB_ARTIST", "UC1234567890123456789012|David Bowie")
        .with_env("PYXIS_LAB_SEARCH_GATE", gate.to_str().expect("gate path"))
}

/// Wait until every named file exists in `gate`, and say when that was.
async fn asked(gate: &std::path::Path, files: &[&str]) -> std::time::Instant {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !files.iter().all(|f| gate.join(f).exists()) {
        assert!(
            std::time::Instant::now() < deadline,
            "never asked: {files:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    std::time::Instant::now()
}

/// Sources answer side by side, and the deadline names what is late. The two sources hold
/// every answer until the test releases it, so the outcome follows from the order of
/// events, not from how fast this machine is:
/// 1. Both sources are asked for tracks while neither has answered: side by side. In
///    series, the second would never be asked while the first is held.
/// 2. Tracks are held until the deadline has passed for certain, then released. A kind
///    already asked still answers; neither source is asked for albums or artists, and
///    both name those kinds as late.
#[tokio::test(flavor = "multi_thread")]
async fn sources_answer_side_by_side_and_the_deadline_names_what_is_late() {
    const DEADLINE_MS: u64 = 1_000;
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = dir.path().join("gate");
    std::fs::create_dir(&gate).expect("gate dir");
    let store = Store::open(dir.path()).expect("store");
    let host = PluginHost::start(
        vec![held_source("slow-a", &gate), held_source("slow-b", &gate)],
        HostPolicy::default(),
    )
    .expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let search = {
        let (app, token) = (app.clone(), token.clone());
        tokio::spawn(async move {
            rpc(
                &app,
                json!({
                    "_tag": "source.search.run",
                    "payload": { "query": "Bowie", "limit": 5, "deadlineMs": DEADLINE_MS }
                }),
                Some(&token),
            )
            .await
        })
    };
    // The core starts its deadline before it asks for tracks, so it has started by now.
    let started = asked(&gate, &["slow-a.search.asked", "slow-b.search.asked"]).await;
    tokio::time::sleep_until((started + std::time::Duration::from_millis(DEADLINE_MS)).into())
        .await;
    std::fs::write(gate.join("search.open"), b"").expect("open tracks");
    // A core that ignored the deadline would ask for albums, which stay held: fail, not hang.
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), search)
        .await
        .expect("the search waited on a kind asked after the deadline")
        .expect("search task");

    let value = &result["outcome"]["value"];
    assert_eq!(result["outcome"]["status"], "ready", "{result}");
    assert_eq!(
        value["tracks"].as_array().map(Vec::len),
        Some(2),
        "{result}"
    );
    assert_eq!(value["albums"].as_array().map(Vec::len), Some(0));
    assert_eq!(value["artists"].as_array().map(Vec::len), Some(0));
    let mut late: Vec<_> = value["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|f| {
            assert_eq!(f["failure"]["code"], "source.searchDeadline", "{f}");
            assert_eq!(f["failure"]["retryable"], true);
            format!(
                "{}/{}",
                f["pluginId"].as_str().expect("plugin"),
                f["failure"]["message"].as_str().unwrap_or_default()
            )
        })
        .collect();
    late.sort();
    let mut expected: Vec<String> = Vec::new();
    for source in ["slow-a", "slow-b"] {
        for kind in ["albums", "artists"] {
            expected.push(format!(
                "{source}/Laboratory {source} did not return {kind} in time."
            ));
        }
    }
    assert_eq!(late, expected);
    for source in ["slow-a", "slow-b"] {
        for op in ["album.search", "artist.search"] {
            assert!(
                !gate.join(format!("{source}.{op}.asked")).exists(),
                "{source} was asked for {op} after the deadline"
            );
        }
    }
}

/// A player drops its older search when the person types on. The core then asks the
/// source for no more kinds: a plugin takes one call at a time, and calls for nobody would
/// hold up the search the person is waiting for.
#[tokio::test]
async fn a_search_whose_caller_left_asks_the_source_for_nothing_more() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = dir.path().join("gate");
    std::fs::create_dir(&gate).expect("gate dir");
    let store = Store::open(dir.path()).expect("store");
    let calls = dir.path().join("calls.log");
    let source =
        held_source("held", &gate).with_env("PYXIS_LAB_CALL_LOG", calls.to_str().expect("path"));
    let host = PluginHost::start(vec![source], HostPolicy::default()).expect("host");
    let state = AppState::open_with_plugins(store, host).expect("state");
    let app = router(state);
    let token = claim(&app).await;

    let dropped = {
        let (app, token) = (app.clone(), token.clone());
        tokio::spawn(async move {
            rpc(
                &app,
                json!({ "_tag": "source.search.run", "payload": { "query": "Bowie", "limit": 5 } }),
                Some(&token),
            )
            .await
        })
    };
    asked(&gate, &["held.search.asked"]).await;
    // The client goes away while the source still holds the songs.
    dropped.abort();
    let _ = dropped.await;
    std::fs::write(gate.join("search.open"), b"").expect("open tracks");
    // Albums and artists stay open for the next search; none may be asked for the first.
    std::fs::write(gate.join("album.search.open"), b"").expect("open albums");
    std::fs::write(gate.join("artist.search.open"), b"").expect("open artists");

    let next = rpc(
        &app,
        json!({ "_tag": "source.search.run", "payload": { "query": "Heroes", "limit": 5 } }),
        Some(&token),
    )
    .await;
    assert_eq!(next["outcome"]["status"], "ready", "{next}");
    assert_eq!(
        next["outcome"]["value"]["albums"].as_array().map(Vec::len),
        Some(1)
    );
    let log = std::fs::read_to_string(&calls).expect("call log");
    let first: Vec<_> = log.lines().filter(|l| l.contains("Bowie")).collect();
    assert_eq!(
        first.len(),
        1,
        "the dropped search asked for more: {first:?}"
    );
    assert!(first[0].starts_with("search|"), "{first:?}");
    assert!(log
        .lines()
        .any(|l| l.starts_with("album.search|") && l.contains("Heroes")));
}

/// A person types on: the device's newer search replaces its older one, which asks for
/// nothing more and names what it skipped, even when the older request is still open.
#[tokio::test]
async fn a_newer_search_from_the_same_device_replaces_the_older_one() {
    let dir = tempfile::tempdir().expect("temp dir");
    let gate = dir.path().join("gate");
    std::fs::create_dir(&gate).expect("gate dir");
    let calls = dir.path().join("calls.log");
    let source =
        held_source("held", &gate).with_env("PYXIS_LAB_CALL_LOG", calls.to_str().expect("path"));
    let host = PluginHost::start(vec![source], HostPolicy::default()).expect("host");
    let app = router(
        AppState::open_with_plugins(Store::open(dir.path()).expect("store"), host).expect("state"),
    );
    let token = claim(&app).await;
    let search = |query: &'static str| {
        let (app, token) = (app.clone(), token.clone());
        tokio::spawn(async move {
            rpc(
                &app,
                json!({ "_tag": "source.search.run", "payload": { "query": query, "limit": 5 } }),
                Some(&token),
            )
            .await
        })
    };
    let older = search("Bowie");
    asked(&gate, &["held.search.asked"]).await;
    let newer = search("Heroes");
    // The newer search registers before it can ask: its songs call waits behind the
    // older one, which the plugin still holds. Give its dispatch time to start.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(!older.is_finished());
    std::fs::write(gate.join("search.open"), b"").expect("open tracks");
    std::fs::write(gate.join("album.search.open"), b"").expect("open albums");
    std::fs::write(gate.join("artist.search.open"), b"").expect("open artists");
    let (older, newer) = (older.await.expect("older"), newer.await.expect("newer"));

    assert_eq!(
        newer["outcome"]["value"]["albums"].as_array().map(Vec::len),
        Some(1)
    );
    let skipped: Vec<_> = older["outcome"]["value"]["failures"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|f| f["failure"]["code"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(
        skipped,
        ["source.searchReplaced", "source.searchReplaced"],
        "{older}"
    );
    let log = std::fs::read_to_string(&calls).expect("call log");
    let first: Vec<_> = log.lines().filter(|l| l.contains("Bowie")).collect();
    assert_eq!(
        first.len(),
        1,
        "the replaced search asked for more: {first:?}"
    );
}

/// A search answers before its tracks are durable, and a track tapped in that window
/// plays: playback reads the candidates still waiting for their commit.
#[tokio::test]
// The guard is the point: it keeps the commit window open across the request. The writer
// is its own thread, so nothing on this runtime waits for it.
#[allow(clippy::await_holding_lock)]
async fn a_found_track_plays_before_its_registration_is_durable() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let counter = store.clone();
    let host = PluginHost::start(vec![search_plugin()], HostPolicy::default()).expect("host");
    let plugins = host.clone();
    let state = AppState::open_with_plugins(store, host).expect("state");
    let media = state.media.clone();
    let app = router(state);
    let token = claim(&app).await;

    let before = counter.commits();
    let held = media.hold_candidate_commits();
    let result = rpc(
        &app,
        json!({ "_tag": "source.search.run", "payload": { "query": "Bowie", "limit": 5 } }),
        Some(&token),
    )
    .await;
    let track = &result["outcome"]["value"]["tracks"][0];
    let track_id = track["id"].as_str().expect("track id");
    assert_eq!(counter.commits(), before, "the answer waited for no commit");
    assert!(matches!(
        media
            .resolve(&AccountId::new("default"), track_id, &plugins.live_ids())
            .expect("resolve"),
        ResolveOutcome::Ready(_)
    ));
    assert_eq!(track["playableFormat"]["status"], "atFetch", "{track}");

    drop(held);
    assert!(media.settle_candidates(std::time::Duration::from_secs(10)));
    assert_eq!(counter.commits() - before, 1);
    // Durable now: a core opened on the same state plays it too.
    drop(app);
    drop(media);
    drop(plugins);
    let reopened = AppState::open(counter.clone()).expect("reopen");
    assert!(matches!(
        reopened
            .media
            .resolve(
                &AccountId::new("default"),
                track_id,
                &std::collections::BTreeSet::from(["search-source".to_owned()])
            )
            .expect("resolve"),
        ResolveOutcome::Ready(_)
    ));
}

/// Guard: a track whose registration is still held (not durable) answers every public
/// read of a track id the same as a stored one. Each read goes through the Store, which
/// overlays held rows; a new read that bypassed it would fail here.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_held_track_is_visible_through_every_public_read() {
    let dir = tempfile::tempdir().expect("temp dir");
    let store = Store::open(dir.path()).expect("store");
    let host = PluginHost::start(vec![search_plugin()], HostPolicy::default()).expect("host");
    let plugins = host.clone();
    let state = AppState::open_with_plugins(store, host).expect("state");
    let media = state.media.clone();
    let app = router(state);
    let token = claim(&app).await;
    let account = AccountId::new("default");

    let held = media.hold_candidate_commits();
    let found = rpc(
        &app,
        json!({ "_tag": "source.search.run", "payload": { "query": "Bowie", "limit": 5 } }),
        Some(&token),
    )
    .await;
    let id = found["outcome"]["value"]["tracks"][0]["id"]
        .as_str()
        .expect("track id")
        .to_owned();

    // library.tracks.get: the label a held candidate carries.
    let lookup = rpc(
        &app,
        json!({"_tag":"library.tracks.get","payload":{"trackIds":[id]}}),
        Some(&token),
    )
    .await;
    let track = &lookup["outcome"]["value"]["tracks"][0];
    assert_eq!(track["title"], "Heroes", "{lookup}");
    assert_eq!(track["durationMs"], 372000, "{lookup}");
    // /stream and output sessions resolve one track.
    assert!(matches!(
        media
            .resolve(&account, &id, &plugins.live_ids())
            .expect("resolve"),
        ResolveOutcome::Ready(_)
    ));
    // Listings, playable formats and fidelity upgrades resolve many.
    let many = media
        .resolve_many(&account, [id.as_str()], &plugins.live_ids())
        .expect("resolve many");
    assert!(matches!(many.get(&id), Some(ResolveOutcome::Ready(_))));
    drop(held);
    assert!(media.settle_candidates(std::time::Duration::from_secs(10)));
    let again = rpc(
        &app,
        json!({"_tag":"library.tracks.get","payload":{"trackIds":[id]}}),
        Some(&token),
    )
    .await;
    assert_eq!(again["outcome"]["value"]["tracks"][0]["title"], "Heroes");
}
