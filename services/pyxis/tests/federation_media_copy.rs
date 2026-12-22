//! Real-process proof for media transfers and playback (U78): verified copies, relay while
//! the origin is gone, resume after a crash, replacement, corrupt relays, and isolation of
//! colliding ids across accounts.
mod federation_support;
mod media_mirror_support;

use std::time::Duration;

use federation_support::*;
use media_mirror_support::*;
use pyxis::media::Provenance;
use serde_json::{json, Value};

fn candidate(format: &Value) -> String {
    format["value"]["candidateId"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verified_copy_plays_and_relays_while_its_origin_is_gone() {
    let (mut a, mut b, mut c) = (Core::new("a"), Core::new("b"), Core::new("c"));
    let flac = audio(300_000, 1);
    seed(
        &a,
        ACCOUNT,
        &["own", "soulseek", "mystery"],
        &[
            Seed::own("own", &flac),
            Seed::soulseek("soulseek", b"downloaded"),
            Seed::unknown("mystery", b"no evidence"),
        ],
    );
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    let origin = a.node().await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually(
        "b holds verified copies of the import and the download",
        || async { has_copy(&b, ACCOUNT, "own").await && has_copy(&b, ACCOUNT, "soulseek").await },
    )
    .await;
    // D89: the Soulseek file copied between the account's cores; Soulseek itself was
    // never involved.
    assert_eq!(
        play(&b, ACCOUNT, "soulseek", None).await.body,
        b"downloaded"
    );
    eventually("b lists the copy as playable", || async {
        formats(&b, ACCOUNT)
            .await
            .get("own")
            .is_some_and(|f| f["status"] == "known")
    })
    .await;
    // The listing, /stream and the copy agree.
    let listed = formats(&b, ACCOUNT).await;
    assert_eq!(listed["own"]["value"]["format"], "flac");
    let played = play(&b, ACCOUNT, "own", None).await;
    assert_eq!(played.status, 200);
    assert_eq!(played.body, flac);
    assert_eq!(played.candidate, Some(candidate(&listed["own"])));
    // A file of unknown provenance never left a: honestly unavailable on b.
    assert_eq!(listed["mystery"]["status"], "unavailable", "{listed:?}");
    assert_eq!(play(&b, ACCOUNT, "mystery", None).await.status, 404);

    // The origin is gone for good.
    a.kill();
    let ranged = play(&b, ACCOUNT, "own", Some("bytes=1000-1999")).await;
    assert_eq!(ranged.status, 206);
    assert_eq!(ranged.body, flac[1000..2000]);
    assert_eq!(
        ranged.content_range.as_deref(),
        Some("bytes 1000-1999/300000")
    );

    // A new core pairs through b and copies from b, proven by a's signature.
    pair(&b, ACCOUNT, &c, ACCOUNT).await;
    eventually("c copies from the relay", || async {
        has_copy(&c, ACCOUNT, "own").await
    })
    .await;
    let copy = copies(&c, ACCOUNT).await.remove(0);
    assert_eq!(
        copy["origin"], origin,
        "the proof names the origin, not the relay"
    );
    assert_eq!(play(&c, ACCOUNT, "own", None).await.body, flac);
    assert!(
        transfers(&media(&b, ACCOUNT).await)["servedBytes"]
            .as_u64()
            .unwrap()
            >= 300_000
    );
    // Judged from b, c now holds the version, so b's bytes are not at risk.
    eventually("b's readiness counts c's copy", || async {
        check(&readiness(&b, ACCOUNT).await, "unreplicatedPermittedBytes")["ok"] == true
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_transfer_resumes_from_its_partial_after_a_crash() {
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "40")]);
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_TURN_BYTES", "65536")]);
    let file = audio(1024 * 1024, 4);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b holds part of the file", || async {
        let status = media(&b, ACCOUNT).await;
        transfers(&status)["partials"]
            .as_array()
            .is_some_and(|p| p.len() == 1 && p[0]["bytes"].as_u64().unwrap() >= 65536)
    })
    .await;
    // A crash mid-transfer: no graceful shutdown.
    b.kill();
    b.start().await;
    eventually("b finishes the copy", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    let after = media(&b, ACCOUNT).await;
    assert!(
        transfers(&after)["resumedFromBytes"].as_u64().unwrap() >= 65536,
        "the restarted core resumed its partial instead of starting over: {after}"
    );
    assert_eq!(transfers(&after)["partials"], json!([]));
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, file);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_plays_at_once_while_a_better_version_never_arrives_then_is_replaced() {
    // 64 KiB chunks at 500 ms: the better version takes several seconds to send.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "500")]);
    let mut b = Core::new("b");
    let mp3 = audio(200_000, 2);
    let flac = audio(400_000, 3);
    let ids = seed(
        &a,
        ACCOUNT,
        &["own", "nothing"],
        &[
            Seed {
                format: "mp3",
                lossless: false,
                ..Seed::own("own", &mp3)
            },
            // Better, but of unknown provenance: local only until the operator grants it.
            Seed {
                provenance: Provenance::Unknown,
                ..Seed::own("own", &flac)
            },
        ],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b lists its copy", || async {
        formats(&b, ACCOUNT)
            .await
            .get("own")
            .is_some_and(|f| f["status"] == "known")
    })
    .await;
    let first = formats(&b, ACCOUNT).await["own"].clone();
    assert_eq!(first["value"]["format"], "mp3");
    // The origin offers a better version, then hangs mid-transfer: it never answers again
    // and never closes a socket.
    a.ok(json!({ "op": "mediaPermit", "account": ACCOUNT, "file": ids[1], "permit": true }))
        .await;
    eventually("b wants the better version", || async {
        media(&b, ACCOUNT).await["wanted"]
            .as_array()
            .is_some_and(|w| w.iter().any(|o| o["version"] == ids[1].as_str()))
    })
    .await;
    a.signal("STOP");
    for _ in 0..8 {
        let played = play(&b, ACCOUNT, "own", None).await;
        assert_eq!(
            played.status,
            200,
            "{}",
            String::from_utf8_lossy(&played.body)
        );
        assert_eq!(played.body, mp3, "the verified copy plays");
        assert!(
            played.elapsed < Duration::from_secs(2),
            "{:?}",
            played.elapsed
        );
        assert_eq!(played.candidate, Some(candidate(&first)));
        let listed = formats(&b, ACCOUNT).await;
        assert_eq!(
            listed["own"], first,
            "a manifest or a partial is never listed"
        );
        assert_eq!(listed["nothing"]["status"], "unavailable");
        let missing = play(&b, ACCOUNT, "nothing", None).await;
        assert_eq!(missing.status, 404);
        assert!(missing.elapsed < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // The origin answers again: the better copy replaces the old one only once verified.
    a.signal("CONT");
    eventually("b plays the better version", || async {
        formats(&b, ACCOUNT).await["own"]["value"]["format"] == "flac"
    })
    .await;
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, flac);
    let rows = media(&b, ACCOUNT).await;
    let released = rows["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["provenance"] == "mirror" && f["status"] == "released")
        .count();
    assert_eq!(
        released, 1,
        "the replaced copy keeps a released row: {rows}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrupt_relay_is_refused_and_the_copy_comes_from_the_origin() {
    // Corrupt between mirror passes so the receiver must detect the damage (D137).
    let (mut a, mut b, mut c) = (
        Core::new("a"),
        Core::with_env("b", &[("PYXIS_FEDERATION_INTERVAL_MS", "10000")]),
        Core::new("c"),
    );
    let file = audio(200_000, 5);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b holds a copy", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    // b's disk corrupts the copy; b has not read it since, so its row still says ready.
    corrupt(&copy_file(&b));
    let relay = b.node().await;
    a.kill();
    pair(&b, ACCOUNT, &c, ACCOUNT).await;
    eventually("c refuses b's corrupt bytes", || async {
        transfers(&media(&c, ACCOUNT).await)["rejected"]
            .as_array()
            .is_some_and(|r| {
                r.iter()
                    .any(|x| x["holder"] == relay && x["reason"] == "digest")
            })
    })
    .await;
    assert!(
        !has_copy(&c, ACCOUNT, "own").await,
        "corrupt bytes are never published"
    );
    a.start().await;
    eventually("c copies from the origin", || async {
        has_copy(&c, ACCOUNT, "own").await
    })
    .await;
    assert_eq!(play(&c, ACCOUNT, "own", None).await.body, file);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_accounts_with_colliding_track_ids_never_share_bytes_or_ranges() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    let kids_a = a.create_account("kids").await;
    let kids_b = b.create_account("kids").await;
    let (grown, child) = (audio(50_000, 6), audio(50_000, 7));
    a.kill();
    seed(&a, ACCOUNT, &[], &[Seed::own("shared", &grown)]);
    seed(&a, &kids_a, &[], &[Seed::own("shared", &child)]);
    a.start().await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, &kids_a, &b, &kids_b).await;
    eventually("b copies both accounts' files", || async {
        has_copy(&b, ACCOUNT, "shared").await && has_copy(&b, &kids_b, "shared").await
    })
    .await;
    let mut seen = Vec::new();
    for (account, bytes) in [(ACCOUNT, &grown), (kids_b.as_str(), &child)] {
        let full = play(&b, account, "shared", None).await;
        assert_eq!(&full.body, bytes, "{account} reads its own bytes");
        let part = play(&b, account, "shared", Some("bytes=10-19")).await;
        assert_eq!(part.status, 206);
        assert_eq!(part.body, bytes[10..20]);
        assert_eq!(part.content_range.as_deref(), Some("bytes 10-19/50000"));
        let tail = play(&b, account, "shared", Some("bytes=-5")).await;
        assert_eq!(tail.body, bytes[bytes.len() - 5..]);
        seen.push(full.candidate.unwrap());
    }
    assert_ne!(seen[0], seen[1]);
}

/// Regression test for the iroh 1.4.1 redial stall (`federation/links.rs`). An origin is
/// killed while a peer's media stream to it is open and restarts on a new IPv6 port. Before
/// the workaround the peer's iroh kept sending every new handshake to the dead port, and
/// this failed 3 of 4 runs (never within 180 s); with it, 20 of 20 runs copied within 22 s
/// under a parallel release build on aka (2026-12-20).
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_resumes_soon_after_its_origin_restarts_mid_transfer() {
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "500")]);
    let mut b = Core::new("b");
    let file = audio(1024 * 1024, 10);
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
    a.kill();
    a.set_env("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "0");
    a.start().await;
    eventually("b finishes the copy from the restarted origin", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
}

fn partial_bytes(status: &Value) -> u64 {
    transfers(status)["partials"][0]["bytes"]
        .as_u64()
        .unwrap_or(0)
}

/// The pause file cuts a core off for bytes as well as records (D80): a paused core starts
/// no media pass, and it finishes the copy once it heals.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_core_fetches_no_media_bytes_until_it_heals() {
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "40")]);
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_TURN_BYTES", "65536")]);
    b.pausable();
    let file = audio(4 * 1024 * 1024, 6);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b holds part of the file", || async {
        partial_bytes(&media(&b, ACCOUNT).await) >= 65536
    })
    .await;
    b.pause().await;
    // A pass already in its turn finishes that turn; after it nothing moves.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let held = partial_bytes(&media(&b, ACCOUNT).await);
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        partial_bytes(&media(&b, ACCOUNT).await),
        held,
        "a paused core kept fetching bytes"
    );
    assert!(!has_copy(&b, ACCOUNT, "own").await);
    b.heal();
    eventually("b finishes the copy once it heals", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, file);
}
