//! Real-process proof that membership guards the media bytes (U78): a removed peer gets
//! no byte on its live transfer, its existing connection or a fresh one; and readiness on
//! an origin follows a mirror that loses its copy.
mod federation_support;
mod media_mirror_support;

use std::time::Duration;

use federation_support::*;
use media_mirror_support::*;
use serde_json::json;

async fn served(core: &Core) -> u64 {
    transfers(&media(core, ACCOUNT).await)["servedBytes"]
        .as_u64()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_peer_gets_no_bytes_on_a_live_or_a_fresh_connection() {
    // 64 chunks of 64 KiB at 50 ms each: the transfer is in flight for about 3 s.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "50")]);
    let mut b = Core::new("b");
    let file = audio(4 * 1024 * 1024, 8);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b's transfer is in flight", || async {
        transfers(&media(&b, ACCOUNT).await)["partials"]
            .as_array()
            .is_some_and(|p| p.len() == 1 && p[0]["bytes"].as_u64().unwrap() > 0)
    })
    .await;
    let node = b.node().await;
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": node }))
        .await;
    eventually("a cuts the live transfer", || async {
        let status = media(&a, ACCOUNT).await;
        let refused = &transfers(&status)["refused"];
        refused["revokedMidTransfer"].as_u64().unwrap_or(0)
            + refused["notMember"].as_u64().unwrap_or(0)
            >= 1
    })
    .await;
    // In-flight chunks already written to the stream may still count once.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let cut = served(&a).await;
    assert!(cut < file.len() as u64, "a stopped before the last byte");
    // b keeps asking on its existing connection until it learns its removal.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(served(&a).await, cut, "no byte after the removal");
    assert!(!has_copy(&b, ACCOUNT, "own").await);
    // A fresh process dials a fresh connection.
    b.kill();
    b.start().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(served(&a).await, cut, "no byte on a fresh connection");
    assert!(!has_copy(&b, ACCOUNT, "own").await);
    // A partial is never playable; streaming it from a, which removed b, is refused (D113).
    let played = play(&b, ACCOUNT, "own", None).await;
    assert_ne!(played.status, 200, "a partial is never playable");
    assert_ne!(played.body, file);
    assert_eq!(
        served(&a).await,
        cut,
        "no byte through a peer stream either"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_origin_is_not_ready_while_its_only_other_copy_is_released_or_partial() {
    // 16 chunks at 200 ms: a copy takes about 3 s, long enough to read readiness between.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "200")]);
    // b must not refill its copy by streaming it from a when the rotten one is played.
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_STREAMS_FROM_PEERS", "off")]);
    let file = audio(1024 * 1024, 9);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let at_risk = || async {
        let report = readiness(&a, ACCOUNT).await;
        check(&report, "unreplicatedPermittedBytes")["bytes"].as_u64() == Some(1024 * 1024)
            && check(&report, "excludedOrUnavailableTracks")["byReason"]["notCopied"] == 1
    };
    // While b holds only a partial, retiring a would lose the track.
    eventually("b has a partial", || async {
        transfers(&media(&b, ACCOUNT).await)["partials"]
            .as_array()
            .is_some_and(|p| !p.is_empty())
    })
    .await;
    assert!(at_risk().await);
    eventually("a counts b's copy", || async {
        check(&readiness(&a, ACCOUNT).await, "unreplicatedPermittedBytes")["ok"] == true
    })
    .await;
    // b's copy rots on disk; playing it quarantines it, and b signs the release.
    corrupt(&copy_file(&b));
    assert_eq!(play(&b, ACCOUNT, "own", None).await.status, 404);
    eventually("a learns that b released its copy", at_risk).await;
    // b copies again from the origin, and a is covered again.
    eventually("a counts b's new copy", || async {
        check(&readiness(&a, ACCOUNT).await, "unreplicatedPermittedBytes")["ok"] == true
    })
    .await;
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, file);
}

/// Partition limit B for bytes. A removal reaches a holder only when the holder hears it,
/// so a holder that has not heard it still serves the removed peer, and a delivered copy
/// cannot be taken back. Counterexample: a, b and c share an account; b holds a copy.
/// b and c stop; a removes c and stops. b and c start without a: b still sees c as a
/// member and serves it. Nothing waits for the removal; every core keeps playing.
#[tokio::test(flavor = "multi_thread")]
async fn a_holder_that_has_not_heard_a_removal_still_serves_the_removed_peer() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    // c takes no copy while a is reachable.
    let mut c = Core::with_env("c", &[("PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES", "0")]);
    let file = audio(100_000, 11);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    eventually("b holds a copy", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    eventually("c knows b holds it", || async {
        media(&c, ACCOUNT).await["wanted"][0]["holders"]
            .as_array()
            .is_some_and(|h| h.len() == 2)
    })
    .await;
    let removed = c.node().await;
    b.kill();
    c.kill();
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": removed }))
        .await;
    a.kill();
    c.set_env("PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES", "8589934592");
    b.start().await;
    c.start().await;
    eventually("b, which has not heard the removal, serves c", || async {
        has_copy(&c, ACCOUNT, "own").await
    })
    .await;
    assert_eq!(play(&c, ACCOUNT, "own", None).await.body, file);
    // a returns: b learns the removal; c's copy stays, as limit B says.
    a.start().await;
    eventually("b learns that c was removed", || async {
        !b.members(ACCOUNT).await.contains(&removed)
    })
    .await;
    assert!(has_copy(&c, ACCOUNT, "own").await);
}

async fn copied() -> (Core, Core, String) {
    let mut a = Core::new("a");
    let mut b = Core::new("b");
    let ids = seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &audio(16384, 7))]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b has the copy", || has_copy(&b, ACCOUNT, "own")).await;
    (a, b, ids[0].clone())
}

#[tokio::test(flavor = "multi_thread")]
async fn review_non_holder_finishes_withdrawal_after_restart() {
    let (a, mut b, id) = copied().await;
    let path = copy_file(&b);
    let bytes = std::fs::read(&path).unwrap();
    a.ok(json!({ "op":"mediaPermit", "account":ACCOUNT, "file":id, "permit":false }))
        .await;
    eventually("b releases the withdrawn version", || async {
        !path.exists()
    })
    .await;
    b.kill();
    // Restore the disk state between committing the release and unlinking the file.
    std::fs::write(&path, bytes).unwrap();
    b.set_env("PYXIS_FEDERATION_MEDIA_HOLDS", "off");
    b.start().await;
    eventually("non-holder completes release", || async { !path.exists() }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn review_metadata_error_preserves_copy_until_retry() {
    let (mut a, mut b, _) = copied().await;
    a.kill();
    b.kill();
    let path = copy_file(&b);
    let saved = path.with_extension("saved");
    std::fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink(&path, &path).unwrap();
    b.start().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(path.is_symlink(), "metadata failed; do not unlink");
    std::fs::rename(saved, path).unwrap();
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, audio(16384, 7));
}

#[tokio::test(flavor = "multi_thread")]
async fn review_unreadable_preferred_original_still_blocks_retirement() {
    use std::os::unix::fs::PermissionsExt;

    let (mut a, b, old) = copied().await;
    eventually("a counts the peer's older copy", || async {
        check(&readiness(&a, ACCOUNT).await, "unreplicatedPermittedBytes")["ok"] == true
    })
    .await;
    a.kill();
    let new = seed(&a, ACCOUNT, &[], &[Seed::own("own", &audio(32768, 8))]).remove(0);
    assert!(new > old, "equal fidelity ranks by version id");
    let path = a.state_dir().join(format!("media/{ACCOUNT}/{new}.flac"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(std::fs::File::open(&path).is_err());
    a.start().await;
    eventually("b sees both versions", || async {
        media(&b, ACCOUNT).await["stale"] == 1
    })
    .await;
    let report = readiness(&a, ACCOUNT).await;
    let risk = check(&report, "unreplicatedPermittedBytes");
    assert_eq!(risk["ok"], false, "{report}");
    assert_eq!(risk["versions"], 1, "{report}");
    assert_eq!(risk["files"][0]["version"], new);
    assert_eq!(risk["fallback"], json!([]));
    let peer = media(&b, ACCOUNT).await;
    assert_eq!(peer["fallback"], json!([]), "{peer}");
    assert_eq!(peer["wanted"][0]["version"], new);
}
