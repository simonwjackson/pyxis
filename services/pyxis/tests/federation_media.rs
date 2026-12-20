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
        &["own", "soulseek", "stream-only", "nothing"],
        &[
            Seed::own("own", &bytes),
            Seed::soulseek("soulseek", b"downloaded bytes"),
        ],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    // The permitted original reaches b as a signed offer; the download never does.
    eventually("b sees a's offer", || async {
        media(&b, ACCOUNT).await["wanted"]
            .as_array()
            .is_some_and(|w| w.len() == 1 && w[0]["track"] == "own")
    })
    .await;
    let on_b = media(&b, ACCOUNT).await;
    assert_eq!(on_b["wanted"][0]["bytes"], 4096);
    assert_eq!(
        on_b["forbidden"],
        json!([]),
        "a forbidden file is never announced"
    );
    let on_a = media(&a, ACCOUNT).await;
    let soulseek = on_a["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["track"] == "soulseek")
        .unwrap();
    assert_eq!(soulseek["replication"], "localOnly");
    assert_eq!(soulseek["provenance"], "providerDownload");
    // b holds only a signed manifest: a's bytes are still at risk, judged from a.
    let report = readiness(&a, ACCOUNT).await;
    let bytes = check(&report, "unreplicatedPermittedBytes");
    assert_eq!(bytes["bytes"], 4096, "{report}");
    assert_eq!(bytes["ok"], false);
    let tracks = check(&report, "excludedOrUnavailableTracks");
    assert_eq!(tracks["count"], 4, "{report}");
    let reasons = &tracks["byReason"];
    assert_eq!(reasons["notCopied"], 1);
    assert_eq!(reasons["excludedByPermission"], 1);
    assert_eq!(reasons["missing"], 2);
    assert_eq!(report["ready"], false);
}
