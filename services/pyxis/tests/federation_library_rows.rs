//! Real-process proof for stage 2 (U70): playlists, bookmarks and account settings
//! across paired cores. See `docs/architecture/federation-authority.md`.
mod federation_support;

use federation_support::*;
use serde_json::{json, Value};

async fn paired() -> (Core, Core) {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    (a, b)
}

async fn playlist_tracks(core: &Core) -> Vec<String> {
    let listed = core
        .library(ACCOUNT, "library.playlists.list", json!({}))
        .await;
    listed["outcome"]["value"][0]["trackIds"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .map(|t| t.as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

async fn bookmark(core: &Core, command: &str) -> Value {
    core.library(
        ACCOUNT,
        "library.bookmark.command.run",
        json!({ "trackId": "k-1", "command": { "_tag": command, "payload": {} } }),
    )
    .await
}

async fn marks(core: &Core) -> usize {
    core.library(ACCOUNT, "library.bookmarks.list", json!({}))
        .await["outcome"]["value"]
        .as_array()
        .map_or(0, Vec::len)
}

async fn settings(core: &Core) -> Value {
    core.library(ACCOUNT, "account.settings.get", json!({}))
        .await["outcome"]["value"]
        .clone()
}

async fn set(core: &Core, revision: u64, order: Vec<&str>) -> Value {
    core.library(
        ACCOUNT,
        "account.settings.set",
        json!({ "expectedRevision": revision, "sourcePriority": order }),
    )
    .await
}

async fn append(core: &Core, playlist: &str, tracks: &[&str], command: &str) -> Value {
    core.library(
        ACCOUNT,
        "library.playlist.tracks.add",
        json!({ "playlistId": playlist, "trackIds": tracks, "commandId": command }),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn playlist_appends_on_both_cores_keep_repeats_in_one_order_and_count_once() {
    let (mut a, mut b) = paired().await;
    a.add_album(ACCOUNT, "OLAK-mix", &["m-1", "m-2", "m-3"])
        .await;
    let created = a
        .library(
            ACCOUNT,
            "library.playlist.create",
            json!({ "title": "Road", "trackIds": ["m-1"] }),
        )
        .await;
    let playlist = created["outcome"]["value"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    eventually("b holds the playlist", || async {
        playlist_tracks(&b).await == vec!["m-1"]
    })
    .await;

    b.kill();
    let first = append(&a, &playlist, &["m-2", "m-2"], "cmd-a").await;
    assert_eq!(first["outcome"]["status"], "applied", "{first}");
    a.kill();
    b.start().await;
    append(&b, &playlist, &["m-3"], "cmd-b").await;
    a.start().await;

    let want: Vec<String> = ["m-1", "m-2", "m-2", "m-3"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for core in [&a, &b] {
        eventually("both appends, the deliberate repeat, one order", || async {
            playlist_tracks(core).await == want
        })
        .await;
    }
    // A client that switched cores replays a's command on b: it is applied once.
    let replay = append(&b, &playlist, &["m-2", "m-2"], "cmd-a").await;
    assert_eq!(replay["outcome"]["status"], "applied", "{replay}");
    assert_eq!(playlist_tracks(&b).await, want);
    assert!(a.domain_conflicts(ACCOUNT, "library").await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bookmark_added_while_another_core_removes_it_stays_on_both() {
    let (mut a, mut b) = paired().await;
    a.add_album(ACCOUNT, "OLAK-mark", &["k-1"]).await;
    bookmark(&a, "add").await;
    eventually("b holds the bookmark", || async { marks(&b).await == 1 }).await;
    b.kill();
    bookmark(&a, "remove").await;
    a.kill();
    b.start().await;
    // b, apart, removes and adds it again: an add a never saw.
    bookmark(&b, "remove").await;
    bookmark(&b, "add").await;
    a.start().await;
    for core in [&a, &b] {
        eventually("the unseen add wins", || async { marks(core).await == 1 }).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_source_priorities_are_one_listed_conflict_with_one_value() {
    let (mut a, mut b) = paired().await;
    set(&a, 0, vec!["ytmusic"]).await;
    eventually("b holds the order", || async {
        settings(&b).await["sourcePriority"] == json!(["ytmusic"])
    })
    .await;
    b.kill();
    let rev = settings(&a).await["revision"].as_u64().unwrap();
    set(&a, rev, vec!["ytmusic", "pandora"]).await;
    a.kill();
    b.start().await;
    let rev = settings(&b).await["revision"].as_u64().unwrap();
    set(&b, rev, vec!["pandora"]).await;
    a.start().await;
    for core in [&a, &b] {
        eventually("one listed conflict", || async {
            !core.domain_conflicts(ACCOUNT, "library").await.is_empty()
        })
        .await;
    }
    eventually("both cores show the same order", || async {
        settings(&a).await["sourcePriority"] == settings(&b).await["sourcePriority"]
    })
    .await;
    let conflict = a
        .domain_conflicts(ACCOUNT, "library")
        .await
        .into_iter()
        .find(|c| c["heads"].is_array())
        .unwrap();
    let pick = conflict["heads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["value"]["value"]["sourcePriority"] == json!(["pandora"]))
        .unwrap()["id"]
        .clone();
    a.ok(json!({ "op": "resolve", "account": ACCOUNT, "domain": "library", "key": conflict["key"], "choice": pick }))
        .await;
    for core in [&a, &b] {
        eventually("the chosen order everywhere, no conflict", || async {
            settings(core).await["sourcePriority"] == json!(["pandora"])
                && core.domain_conflicts(ACCOUNT, "library").await.is_empty()
        })
        .await;
    }
}
