//! Real-process proof for the media mirror (U77): only permitted files are announced, and
//! readiness counts what no other member holds.
mod federation_support;
mod media_mirror_support;

use federation_support::*;
use media_mirror_support::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn only_permitted_files_are_announced_and_readiness_counts_what_no_peer_holds() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    // Readiness is judged while b holds only a manifest: keep b from copying the bytes.
    b.set_env("PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES", "0");
    let bytes = vec![5u8; 4096];
    seed(
        &a,
        ACCOUNT,
        &["own", "soulseek", "mystery", "stream-only", "nothing"],
        &[
            Seed::own("own", &bytes),
            Seed::soulseek("soulseek", b"downloaded bytes"),
            Seed::unknown("mystery", b"unknown bytes"),
        ],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    // The operator import and the Soulseek download (D89) reach b as signed offers; the
    // file of unknown provenance never does.
    eventually("b sees a's offers", || async {
        let wanted = media(&b, ACCOUNT).await["wanted"].clone();
        let mut tracks: Vec<&str> = wanted
            .as_array()
            .map(|w| w.iter().filter_map(|o| o["track"].as_str()).collect())
            .unwrap_or_default();
        tracks.sort();
        tracks == ["own", "soulseek"]
    })
    .await;
    let on_b = media(&b, ACCOUNT).await;
    assert_eq!(
        on_b["forbidden"],
        json!([]),
        "a forbidden file is never announced"
    );
    let on_a = media(&a, ACCOUNT).await;
    let row = |track: &str| {
        on_a["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["track"] == track)
            .unwrap()
            .clone()
    };
    assert_eq!(row("soulseek")["replication"], "replicate");
    assert_eq!(row("soulseek")["provenance"], "providerDownload");
    assert_eq!(row("mystery")["replication"], "localOnly");
    // b holds only signed manifests: a's bytes are still at risk, judged from a. The
    // Soulseek file counts as permitted bytes to copy, not as a file left behind.
    let report = readiness(&a, ACCOUNT).await;
    let at_risk = check(&report, "unreplicatedPermittedBytes");
    assert_eq!(at_risk["bytes"], 4096 + 16, "{report}");
    assert_eq!(at_risk["versions"], 2);
    assert_eq!(at_risk["ok"], false);
    let tracks = check(&report, "excludedOrUnavailableTracks");
    assert_eq!(tracks["count"], 5, "{report}");
    let reasons = &tracks["byReason"];
    assert_eq!(reasons["notCopied"], 2);
    assert_eq!(reasons["excludedByPermission"], 1);
    assert_eq!(reasons["missing"], 2);
    assert_eq!(report["ready"], false);
}

/// Readiness judges library tracks. Removing an album deletes its track links but keeps
/// its track rows, so a removed album's track is no library track and never holds
/// readiness back (found by the real-process matrix: every removed album kept readiness
/// at `ready: false` for good).
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_albums_tracks_never_hold_readiness_back() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let album = a.add_album(ACCOUNT, "OLAK-gone", &["gone-1"]).await;
    a.remove_album(ACCOUNT, album["id"].as_str().unwrap()).await;
    eventually("a has no unsent write", || async {
        check(&readiness(&a, ACCOUNT).await, "unsentWrites")["ok"] == true
    })
    .await;
    let report = readiness(&a, ACCOUNT).await;
    let tracks = check(&report, "excludedOrUnavailableTracks");
    assert_eq!(tracks["count"], 0, "{report}");
    assert_eq!(report["ready"], true, "{report}");
}

/// A fully synced pair that copied every permitted file, with a stale version on the
/// origin (so placement asks for live evidence): both cores confirm each other and reach
/// `unsentWrites: 0`. Asking again reads no held byte a second time on either side (D146):
/// an answer that re-read every file timed out on a large library, left the peer
/// unconfirmed, and then every record of the log counted as unsent.
#[tokio::test(flavor = "multi_thread")]
async fn a_synced_pair_with_copies_reaches_no_unsent_writes_and_answers_from_the_cache() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    let (older, current, other) = (audio(4096, 7), audio(200_000, 8), audio(150_000, 9));
    seed(
        &a,
        ACCOUNT,
        &["one", "two"],
        &[
            Seed {
                format: "mp3",
                lossless: false,
                ..Seed::own("one", &older)
            },
            Seed::own("one", &current),
            Seed::own("two", &other),
        ],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b copies both current versions", || async {
        has_copy(&b, ACCOUNT, "one").await && has_copy(&b, ACCOUNT, "two").await
    })
    .await;
    for core in [&a, &b] {
        eventually("every write is held by the other core", || async {
            let report = readiness(core, ACCOUNT).await;
            report["unsentWrites"] == 0 && report["unconfirmedPeers"] == json!([])
        })
        .await;
    }
    let hashed = |status: serde_json::Value| transfers(&status)["hashedBytes"].as_u64().unwrap();
    let before = (
        hashed(media(&a, ACCOUNT).await),
        hashed(media(&b, ACCOUNT).await),
    );
    for _ in 0..3 {
        for core in [&a, &b] {
            let report = readiness(core, ACCOUNT).await;
            assert_eq!(report["unsentWrites"], 0, "{report}");
        }
    }
    let after = (
        hashed(media(&a, ACCOUNT).await),
        hashed(media(&b, ACCOUNT).await),
    );
    assert_eq!(after, before, "confirmations re-read no held file");
}
