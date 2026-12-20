//! Real-process proof for stage 1 (U68): replay, lost answers and restarts mid-round.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use serde_json::{json, Value};

fn batch(prefix: &str, count: usize) -> Vec<Value> {
    (0..count)
        .map(|index| listen(&format!("{prefix}-{index}")))
        .collect()
}

async fn count(core: &Core) -> usize {
    let events = core.journal(ACCOUNT).await;
    let unique: std::collections::BTreeSet<_> = events.iter().collect();
    assert_eq!(
        unique.len(),
        events.len(),
        "{} counted a listen twice",
        core.name
    );
    events.len()
}

#[tokio::test(flavor = "multi_thread")]
async fn bidirectional_full_replay_counts_every_listen_once() {
    let replay = [("PYXIS_FEDERATION_REPLAY_ALL", "1")];
    let (mut a, mut b) = (Core::with_env("a", &replay), Core::with_env("b", &replay));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    let mut first = batch("a", 18);
    first.push(json!({ "kind": "stationSession", "event": {
        "id": ulid::Ulid::new().to_string(), "deviceId": "phone", "sourcePluginId": "ytmusic",
        "stationId": "station-1", "sessionId": "session-1",
        "startedAt": "2026-12-20T09:00:00Z", "endedAt": "2026-12-20T09:30:00Z" } }));
    first.push(json!({ "kind": "capture", "event": {
        "id": ulid::Ulid::new().to_string(), "albumId": "album-9", "deviceId": "phone",
        "capturedAt": "2026-12-20T09:10:00Z",
        "entryContext": { "origin": "stationTrack", "trackId": "track-9" } } }));
    assert_eq!(
        a.append(ACCOUNT, first).await["outcome"]["value"]["accepted"],
        20
    );
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    b.append(ACCOUNT, batch("b", 20)).await;
    for core in [&a, &b] {
        eventually("both sides hold all 40", || async {
            count(core).await == 40
        })
        .await;
    }
    // Station-session and capture events arrive with every content field intact.
    let kinds = |events: Vec<Value>| {
        let mut kept: Vec<Value> = events
            .into_iter()
            .filter(|e| e["kind"] != "trackPlayed")
            .collect();
        kept.sort_by_key(|e| e["kind"].to_string());
        kept
    };
    let on_a = kinds(a.journal_events(ACCOUNT).await);
    assert_eq!(on_a.len(), 2);
    assert_eq!(on_a, kinds(b.journal_events(ACCOUNT).await));
    // Every round resends everything in both directions; nothing is counted twice.
    tokio::time::sleep(Duration::from_secs(2)).await;
    a.kill();
    b.kill();
    a.start().await;
    b.start().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    for core in [&a, &b] {
        assert_eq!(count(core).await, 40);
        let conflicts = core
            .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
            .await;
        assert_eq!(conflicts["conflicts"], json!([]));
        assert_eq!(conflicts["equivocations"], json!([]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflicting_listen_is_listed_on_both_cores_and_counted_once() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let id = ulid::Ulid::new().to_string();
    // Apart, each core accepts the same event id with a different payload.
    a.kill();
    b.append(ACCOUNT, vec![listen_with_id(&id, "track-1", 1000)])
        .await;
    b.kill();
    a.start().await;
    a.append(ACCOUNT, vec![listen_with_id(&id, "track-1", 2000)])
        .await;
    b.start().await;
    for core in [&a, &b] {
        eventually("the conflict is listed with both payloads", || async {
            let conflicts = core
                .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
                .await;
            conflicts["conflicts"][0]["heads"]
                .as_array()
                .is_some_and(|heads| heads.len() == 2)
        })
        .await;
    }
    async fn played(core: &Core) -> u64 {
        let events = core.journal_events(ACCOUNT).await;
        assert_eq!(events.len(), 1, "{} counted the listen twice", core.name);
        events[0]["event"]["playedMs"].as_u64().unwrap()
    }
    assert_eq!(
        played(&a).await,
        2000,
        "a keeps the payload it accepted first"
    );
    assert_eq!(
        played(&b).await,
        1000,
        "b keeps the payload it accepted first"
    );
    let readiness = a.ok(json!({ "op": "readiness", "account": ACCOUNT })).await;
    assert_eq!(readiness["checks"][5]["ok"], false, "{readiness}");
    // Each alternative has an id that is equal on both cores.
    let listed = a.ok(json!({ "op": "conflicts", "account": ACCOUNT })).await;
    let ids = |conflicts: &serde_json::Value| -> Vec<String> {
        let mut ids: Vec<String> = conflicts["conflicts"][0]["heads"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids
    };
    let on_b = b.ok(json!({ "op": "conflicts", "account": ACCOUNT })).await;
    assert_eq!(ids(&listed), ids(&on_b));
    let choice = ids(&listed)[0].clone();
    let resolved = a
        .control(json!({ "op": "resolve", "account": ACCOUNT, "domain": "listen", "key": id, "choice": choice }))
        .await;
    resolved.expect("the listen domain resolves");
    // Both cores settle on one payload; the count for the id stays one.
    let chosen = |events: Vec<serde_json::Value>| -> u64 {
        assert_eq!(events.len(), 1, "a resolve never changes the count");
        events[0]["event"]["playedMs"].as_u64().unwrap()
    };
    for core in [&a, &b] {
        eventually("the resolution reaches both cores", || async {
            let open = core
                .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
                .await;
            open["conflicts"].as_array().unwrap().is_empty()
                && open["projection"].as_array().unwrap().is_empty()
        })
        .await;
    }
    assert_eq!(
        chosen(a.journal_events(ACCOUNT).await),
        chosen(b.journal_events(ACCOUNT).await)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_or_a_restart_mid_round_only_repeats_work() {
    let slow = [("PYXIS_FEDERATION_SEND_DELAY_MS", "4")];
    let (mut a, mut b) = (Core::with_env("a", &slow), Core::with_env("b", &slow));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    a.append(ACCOUNT, batch("first", 300)).await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;

    // The receiver crashes mid-round, after some batches are durable.
    eventually("b holds part of the history", || async {
        count(&b).await >= 64
    })
    .await;
    b.kill();
    b.start().await;
    eventually("b converges after its restart", || async {
        count(&b).await == 300
    })
    .await;

    // The sender crashes mid-round: records b committed whose answer a never read.
    a.append(ACCOUNT, batch("second", 200)).await;
    eventually("b holds part of the second batch", || async {
        count(&b).await >= 364
    })
    .await;
    a.kill();
    a.start().await;
    for core in [&a, &b] {
        eventually("both converge after the sender restarted", || async {
            count(core).await == 500
        })
        .await;
    }
    let readiness = a.ok(json!({ "op": "readiness", "account": ACCOUNT })).await;
    eventually("a sees every write on b", || async {
        a.ok(json!({ "op": "readiness", "account": ACCOUNT })).await["unsentWrites"] == 0
    })
    .await;
    // Media is federated (M20): its checks report counts, never `notFederated`. With no
    // media and no tracks they hold, so `ready` now depends only on the other checks.
    for check in readiness["checks"].as_array().unwrap() {
        if matches!(
            check["check"].as_str(),
            Some("unreplicatedPermittedBytes" | "excludedOrUnavailableTracks")
        ) {
            assert_ne!(check["status"], "notFederated", "{readiness}");
            assert_eq!(check["ok"], true, "{readiness}");
        }
    }
}
