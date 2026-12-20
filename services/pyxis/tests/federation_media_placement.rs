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
