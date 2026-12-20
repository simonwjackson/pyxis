//! Real-process proof that readiness separates what blocks a switch-off from what it costs
//! (D90): a core whose every write and permitted file another member holds answers ready,
//! and still names what stays behind with it.
mod federation_support;
mod media_mirror_support;

use federation_support::*;
use media_mirror_support::*;
use pyxis::db::store::{AccountId, Store};
use pyxis::media::provenance::{default_replication, Replication};
use pyxis::media::{Fidelity, Media, PluginCandidateInput, Provenance};
use serde_json::Value;

/// Poll readiness until `holds` is true, then return that report.
async fn readiness_until(core: &Core, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let report = readiness(core, ACCOUNT).await;
        if holds(&report) {
            return report;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting: {what}: {report}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

fn consequence<'a>(report: &'a Value, reason: &str) -> &'a Value {
    &report["consequences"]["tracks"][reason]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_core_is_ready_when_nothing_blocks_and_it_names_what_stays_behind() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    let own = vec![5u8; 4096];
    let downloaded = vec![7u8; 2048];
    seed(
        &a,
        ACCOUNT,
        &["own", "soulseek", "stream-only", "nothing"],
        &[
            Seed::own("own", &own),
            Seed::soulseek("soulseek", &downloaded),
        ],
    );
    {
        let store = Store::open(a.state_dir()).expect("store");
        Media::open(store.clone())
            .expect("media")
            .add_plugin_candidate(
                &AccountId::new(ACCOUNT),
                "stream-only",
                PluginCandidateInput {
                    plugin_id: "ytmusic".into(),
                    external_id: "stream-only".into(),
                    format: None,
                    fidelity: Fidelity {
                        lossless: false,
                        bitrate_kbps: Some(128),
                        sample_rate_hz: None,
                    },
                },
                "test",
            )
            .expect("stream candidate");
        store.close().expect("close");
    }
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    // Whether a Soulseek download may be copied is the one policy's answer, not this test's.
    let soulseek_copies = default_replication(&Provenance::ProviderDownload {
        plugin_id: "soulseek".into(),
    }) == Replication::Replicate;
    eventually("b copies every permitted original", || async {
        has_copy(&b, ACCOUNT, "own").await
            && (!soulseek_copies || has_copy(&b, ACCOUNT, "soulseek").await)
    })
    .await;

    let report = readiness_until(&a, "a answers ready", |r| r["ready"] == true).await;
    assert_eq!(report["blockers"], serde_json::json!([]), "{report}");
    // What a switch-off costs, by reason, with counts and bytes.
    assert_eq!(consequence(&report, "providerOnly")["count"], 1, "{report}");
    assert_eq!(consequence(&report, "missing")["count"], 1, "{report}");
    let said = report["summary"].to_string();
    assert!(said.contains("provider"), "{report}");
    let staying = &report["consequences"]["filesStayingBehind"];
    if soulseek_copies {
        // A permitted download blocked until b held it; nothing stays behind.
        assert_eq!(
            consequence(&report, "excludedByPermission")["count"],
            0,
            "{report}"
        );
        assert_eq!(staying, &serde_json::json!({}), "{report}");
    } else {
        assert_eq!(
            consequence(&report, "excludedByPermission")["count"],
            1,
            "{report}"
        );
        assert_eq!(consequence(&report, "excludedByPermission")["bytes"], 2048);
        // Files that never leave this core, named by where they came from.
        assert_eq!(staying["soulseek"]["files"], 1, "{report}");
        assert_eq!(staying["soulseek"]["bytes"], 2048);
        assert!(said.contains("Soulseek"), "{report}");
    }
    // The old checks stay, each marked whether it blocks.
    let tracks = check(&report, "excludedOrUnavailableTracks");
    assert_eq!(tracks["ok"], false);
    assert_eq!(tracks["blocking"], false);
    assert_eq!(check(&report, "unsentWrites")["blocking"], true);
}

/// An unsent write still blocks, and the answer names it.
#[tokio::test(flavor = "multi_thread")]
async fn an_unsent_write_blocks_and_is_named() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    b.kill();
    a.append(ACCOUNT, vec![listen("only-on-a")]).await;
    let report = readiness_until(&a, "a reports the unsent write", |r| {
        r["blockers"]
            .as_array()
            .is_some_and(|b| b.iter().any(|x| x["check"] == "unsentWrites"))
    })
    .await;
    assert_eq!(report["ready"], false);
    assert!(report["summary"].to_string().contains("write"), "{report}");
}

/// Readiness reads each file's permission, never its kind: turning one Soulseek download's
/// permission around (an operator grant or a forbid, whichever the policy did not choose)
/// turns it from a file that stays behind into one a peer must hold, or back.
#[tokio::test(flavor = "multi_thread")]
async fn readiness_follows_a_files_permission_not_its_kind() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    let downloaded = vec![9u8; 3072];
    let ids = seed(
        &a,
        ACCOUNT,
        &["soulseek"],
        &[Seed::soulseek("soulseek", &downloaded)],
    );
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let copies_by_policy = default_replication(&Provenance::ProviderDownload {
        plugin_id: "soulseek".into(),
    }) == Replication::Replicate;
    // The opposite of the policy, for this one file.
    let permit = !copies_by_policy;
    a.ok(serde_json::json!({
        "op": "mediaPermit", "account": ACCOUNT, "file": ids[0], "permit": permit,
    }))
    .await;
    if permit {
        eventually("b copies the granted download", || async {
            has_copy(&b, ACCOUNT, "soulseek").await
        })
        .await;
    }
    let report = readiness_until(&a, "a answers ready", |r| r["ready"] == true).await;
    let staying = report["consequences"]["filesStayingBehind"]["soulseek"]["files"].clone();
    if permit {
        assert_eq!(
            staying,
            Value::Null,
            "a granted download stays behind: {report}"
        );
    } else {
        assert_eq!(staying, 1, "a forbidden download is not listed: {report}");
    }
}
