//! Real-process proof for stage 1 (U68): revocation and the partition limits B and C of
//! `docs/architecture/federation-authority.md`.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use serde_json::{json, Value};

async fn post_removal_keys(core: &Core) -> Vec<String> {
    let conflicts = core
        .ok(json!({ "op": "conflicts", "account": ACCOUNT }))
        .await;
    conflicts["postRemoval"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["domain"] == "listen")
        .map(|r| r["key"].as_str().unwrap().to_string())
        .collect()
}

/// Records in the core's durable federation log for the first binding.
async fn records(core: &Core) -> u64 {
    let status = core.ok(json!({ "op": "status" })).await;
    status["bindings"][0]["records"]
        .as_u64()
        .unwrap_or_default()
}

async fn is_member(core: &Core) -> bool {
    let status = core.ok(json!({ "op": "status" })).await;
    status["bindings"][0]["member"] == true
}

async fn trio() -> (Core, Core, Core) {
    let (mut a, mut b, mut c) = (Core::new("a"), Core::new("b"), Core::new("c"));
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    for core in [&a, &b, &c] {
        eventually("three members", || async {
            core.members(ACCOUNT).await.len() == 3
        })
        .await;
    }
    (a, b, c)
}

/// Limit B, and forwarded writes. A forwarded write by C reaches A through B and is
/// accepted. After A removes C, a write C makes without knowing it reaches stale B, which
/// keeps it; A rejects it, and both list it as post-removal.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_member_keeps_a_removed_peers_write_that_the_remover_rejects() {
    let (mut a, mut b, mut c) = trio().await;
    let c_node = c.node().await;

    // Forwarded write: C writes while A is down; A receives it from B alone.
    a.kill();
    let forwarded = listen("forwarded");
    let forwarded_id = event_id(&forwarded);
    c.append(ACCOUNT, vec![forwarded]).await;
    eventually("b holds c's write", || async {
        b.journal(ACCOUNT).await.contains(&forwarded_id)
    })
    .await;
    c.kill();
    a.start().await;
    eventually("a holds c's write, forwarded by b", || async {
        a.journal(ACCOUNT).await.contains(&forwarded_id)
    })
    .await;

    // A removes C while B and C are down, then A goes down too.
    b.kill();
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": c_node }))
        .await;
    a.kill();

    // C does not know; B is stale. C's new listen reaches B and B projects it.
    c.start().await;
    b.start().await;
    let late = listen("after-removal");
    let late_id = event_id(&late);
    c.append(ACCOUNT, vec![late]).await;
    eventually("stale b accepts c's late write", || async {
        b.journal(ACCOUNT).await.contains(&late_id)
    })
    .await;

    // A returns. B learns the removal; A never accepts the late write.
    a.start().await;
    eventually("b learns that c was removed", || async {
        !b.members(ACCOUNT).await.contains(&c_node)
    })
    .await;
    eventually("c learns its own removal", || async {
        !is_member(&c).await
    })
    .await;
    eventually("b lists the late write as post-removal", || async {
        post_removal_keys(&b).await.contains(&late_id)
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(
        !a.journal(ACCOUNT).await.contains(&late_id),
        "the remover must reject it"
    );
    assert!(
        b.journal(ACCOUNT).await.contains(&late_id),
        "a delivered copy is not retracted"
    );
    assert!(
        a.journal(ACCOUNT).await.contains(&forwarded_id),
        "the forwarded write stays"
    );
}

/// A member that was removed admits a pending joiner without knowing it was removed. The
/// remover never treats the joiner as a member and never receives its writes.
#[tokio::test(flavor = "multi_thread")]
async fn an_admission_by_a_removed_member_is_never_accepted() {
    let (mut a, mut s, mut n) = (Core::new("a"), Core::new("s"), Core::new("n"));
    for core in [&mut a, &mut s, &mut n] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &s, ACCOUNT).await;
    let s_node = s.node().await;
    let n_node = n.node().await;
    eventually("s sees both members", || async {
        s.members(ACCOUNT).await.len() == 2
    })
    .await;
    let ticket = s.ok(json!({ "op": "invite", "account": ACCOUNT })).await["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let joined = n
        .ok(json!({ "op": "join", "account": ACCOUNT, "ticket": ticket }))
        .await;
    let code = joined["code"].as_str().expect("pending code").to_string();

    s.kill();
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": s_node }))
        .await;
    a.kill();
    s.start().await;
    s.ok(json!({ "op": "admit", "account": ACCOUNT, "code": code }))
        .await;
    eventually("n binds through s", || async {
        n.ok(json!({ "op": "joinStatus", "account": ACCOUNT }))
            .await["phase"]
            == "joined"
    })
    .await;
    let write = listen("from-n");
    let write_id = event_id(&write);
    n.append(ACCOUNT, vec![write]).await;
    eventually("s accepts n's write while s is unaware", || async {
        s.journal(ACCOUNT).await.contains(&write_id)
    })
    .await;

    a.start().await;
    eventually("s learns its removal from a", || async {
        !is_member(&s).await
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let members = a.members(ACCOUNT).await;
    assert!(
        !members.contains(&n_node) && !members.contains(&s_node),
        "{members:?}"
    );
    assert!(!a.journal(ACCOUNT).await.contains(&write_id));
}

/// Removal closes a round that is streaming records to the removed peer.
#[tokio::test(flavor = "multi_thread")]
async fn removal_cuts_a_live_stream() {
    let slow = [("PYXIS_FEDERATION_SEND_DELAY_MS", "20")];
    let (mut a, mut b) = (Core::with_env("a", &slow), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    let events: Vec<Value> = (0..400).map(|i| listen(&format!("t{i}"))).collect();
    a.append(ACCOUNT, events).await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let b_node = b.node().await;
    eventually("b receives part of the stream", || async {
        records(&b).await >= 64
    })
    .await;
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": b_node }))
        .await;
    // Durable records, not the journal: projection of records received before the
    // removal may still be running.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let held = records(&b).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        records(&b).await,
        held,
        "no record arrives after the removal"
    );
    assert!(held < 400, "the stream was cut before it finished");
    eventually("b learns its removal", || async { !is_member(&b).await }).await;
}

/// Limit C. A write that exists only on a destroyed disk is lost, and readiness said so.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_on_a_destroyed_disk_is_lost_and_readiness_said_so() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let kept = listen("kept");
    let kept_id = event_id(&kept);
    a.append(ACCOUNT, vec![kept]).await;
    eventually("b holds the first write", || async {
        b.journal(ACCOUNT).await.contains(&kept_id)
    })
    .await;
    eventually("a sees nothing unsent", || async {
        a.ok(json!({ "op": "readiness", "account": ACCOUNT })).await["unsentWrites"] == 0
    })
    .await;

    b.kill();
    let lost = listen("lost");
    let lost_id = event_id(&lost);
    a.append(ACCOUNT, vec![lost]).await;
    eventually("readiness reports the unsent write", || async {
        a.ok(json!({ "op": "readiness", "account": ACCOUNT })).await["unsentWrites"].as_u64()
            >= Some(1)
    })
    .await;
    a.destroy();
    b.start().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let held = b.journal(ACCOUNT).await;
    assert!(
        held.contains(&kept_id) && !held.contains(&lost_id),
        "{held:?}"
    );
}
