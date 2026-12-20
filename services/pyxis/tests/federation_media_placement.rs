//! Real-process proof for media placement (D110–D114): capabilities, disk limits, pins and
//! eviction, streaming from a peer, and readiness when copies are not everywhere.
mod federation_support;
mod media_mirror_support;

use std::time::Duration;

use federation_support::*;
use media_mirror_support::*;

const MIB: usize = 1024 * 1024;

#[tokio::test(flavor = "multi_thread")]
async fn the_reserve_is_kept_on_a_small_filesystem() {
    let mut a = Core::new("a");
    // 32 MiB of disk with a 20 MiB reserve: one 8 MiB copy fits, a second does not.
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "20971520")]);
    b.mount_media_tmpfs("32m", false);
    let (one, two) = (audio(8 * MIB, 21), audio(8 * MIB, 22));
    seed(
        &a,
        ACCOUNT,
        &["one", "two"],
        &[Seed::own("one", &one), Seed::own("two", &two)],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b copies what fits and names what does not", || async {
        let status = media(&b, ACCOUNT).await;
        copies(&b, ACCOUNT).await.len() == 1
            && transfers(&status)["short"]
                .as_object()
                .is_some_and(|s| s.len() == 1)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(copies(&b, ACCOUNT).await.len(), 1, "the reserve stays free");
    let status = media(&b, ACCOUNT).await;
    let short = transfers(&status)["short"].as_object().unwrap().clone();
    let (_, by) = short.iter().next().unwrap();
    assert!(by.as_u64().unwrap() > 0, "{status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_that_fills_mid_transfer_aborts_cleanly_and_recovers() {
    // 64 chunks at 50 ms: the copy is in flight when the filler takes the disk.
    let mut a = Core::with_env("a", &[("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "50")]);
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES", "0")]);
    b.mount_media_tmpfs("16m", true);
    let file = audio(4 * MIB, 23);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("the full disk aborts the transfer", || async {
        transfers(&media(&b, ACCOUNT).await)["noSpace"]
            .as_u64()
            .is_some_and(|n| n >= 1)
    })
    .await;
    assert!(
        !has_copy(&b, ACCOUNT, "own").await,
        "no copy while the disk is full"
    );
    // The filler frees the disk after 3 s; the copy then completes, whole and verified.
    eventually("b copies once space returns", || async {
        has_copy(&b, ACCOUNT, "own").await
    })
    .await;
    assert_eq!(play(&b, ACCOUNT, "own", None).await.body, file);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_that_holds_no_media_copies_nothing_and_says_so() {
    let mut a = Core::new("a");
    let mut b = Core::with_env("b", &[("PYXIS_FEDERATION_MEDIA_HOLDS", "off")]);
    let file = audio(100_000, 24);
    seed(&a, ACCOUNT, &["own"], &[Seed::own("own", &file)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let b_node = b.node().await;
    eventually("a sees b's advertisement", || async {
        media(&a, ACCOUNT).await["capabilities"][&b_node]["holdsMedia"] == false
    })
    .await;
    eventually("b sees a's offer", || async {
        media(&b, ACCOUNT).await["wanted"]
            .as_array()
            .is_some_and(|w| w.len() == 1)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(copies(&b, ACCOUNT).await.is_empty());
    assert_eq!(media(&b, ACCOUNT).await["own"]["holdsMedia"], false);
    let report = readiness(&a, ACCOUNT).await;
    assert_eq!(
        check(&report, "unreplicatedPermittedBytes")["ok"],
        false,
        "{report}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pins_come_first_evict_the_least_recently_played_copy_and_name_what_does_not_fit() {
    let mut a = Core::new("a");
    let mut b = Core::new("b");
    // 20 MiB of disk, no reserve: three 6 MiB copies fit, a fourth does not.
    b.mount_media_tmpfs("20m", false);
    let fill: Vec<Vec<u8>> = (0..3).map(|i| audio(6 * MIB, 30 + i)).collect();
    let pinned = audio(6 * MIB, 40);
    let huge = audio(25 * MIB, 41);
    seed_album(
        &a,
        ACCOUNT,
        "Fill",
        &["f1", "f2", "f3"],
        &[
            Seed::own("f1", &fill[0]),
            Seed::own("f2", &fill[1]),
            Seed::own("f3", &fill[2]),
        ],
    );
    seed_album(&a, ACCOUNT, "Pinned", &["p1"], &[Seed::own("p1", &pinned)]);
    seed_album(&a, ACCOUNT, "Huge", &["h1"], &[Seed::own("h1", &huge)]);
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b fills its disk in offer order", || async {
        let mut held: Vec<String> = copies(&b, ACCOUNT)
            .await
            .iter()
            .map(|f| f["track"].as_str().unwrap().to_string())
            .collect();
        held.sort();
        held == ["f1", "f2", "f3"]
    })
    .await;
    // f1 was played; f2 is now the least recently played copy.
    assert_eq!(play(&b, ACCOUNT, "f1", None).await.body, fill[0]);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        copies(&b, ACCOUNT).await.len(),
        3,
        "filling never evicts to fill"
    );
    let pinned_id = library_album(&b, "Pinned").await;
    b.ok(serde_json::json!({ "op": "mediaPin", "account": ACCOUNT, "kind": "album", "id": pinned_id, "pinned": true }))
        .await;
    eventually(
        "the pin evicts the least recently played copy and copies",
        || async { has_copy(&b, ACCOUNT, "p1").await },
    )
    .await;
    assert!(
        !has_copy(&b, ACCOUNT, "f2").await,
        "f2 was played least recently"
    );
    assert!(has_copy(&b, ACCOUNT, "f1").await && has_copy(&b, ACCOUNT, "f3").await);
    assert_eq!(transfers(&media(&b, ACCOUNT).await)["evicted"], 1);
    // A pin larger than the whole disk evicts nothing and says it does not fit.
    let huge_id = library_album(&b, "Huge").await;
    b.ok(serde_json::json!({ "op": "mediaPin", "account": ACCOUNT, "kind": "album", "id": huge_id, "pinned": true }))
        .await;
    eventually("b names the pin that does not fit", || async {
        media(&b, ACCOUNT).await["pins"]
            .as_array()
            .is_some_and(|pins| {
                pins.iter()
                    .any(|p| p["id"] == huge_id.as_str() && p["fits"] == false)
            })
    })
    .await;
    let status = media(&b, ACCOUNT).await;
    let pins = status["pins"].as_array().unwrap();
    assert!(pins
        .iter()
        .any(|p| p["id"] == pinned_id.as_str() && p["fits"] == true));
    assert_eq!(transfers(&status)["evicted"], 1, "nothing more was evicted");
    assert!(
        has_copy(&b, ACCOUNT, "p1").await,
        "a pinned copy is never evicted"
    );
}

/// Wait for an album to reach a core's library through library replication; its id.
async fn library_album(core: &Core, title: &str) -> String {
    let started = std::time::Instant::now();
    loop {
        if let Some(id) = album_id(core, ACCOUNT, title).await {
            return id;
        }
        assert!(
            started.elapsed() < WAIT,
            "album {title} never reached {}",
            core.name
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
