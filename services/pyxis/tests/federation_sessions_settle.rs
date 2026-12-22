//! Real-process proof for U75a: the ways forward from a session whose host core is cut
//! off or gone for good. None of them makes a second host of that session.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use serde_json::json;

async fn started(name: &str) -> Core {
    let mut core = Core::new(name);
    core.pausable();
    core.start().await;
    core.claim().await;
    core
}

async fn holds(core: &Core, session: &str, queue: &[&str]) -> bool {
    core.queue_of(ACCOUNT, session)
        .await
        .is_some_and(|held| held == queue)
}

async fn host_is(core: &Core, session: &str, state: &str) {
    eventually(
        &format!("{} sees the host of {session} as {state}", core.name),
        || async { core.peer_host(ACCOUNT, session).await.as_deref() == Some(state) },
    )
    .await;
}

/// X plays S; a session on Y waits for it; both host devices are connected.
async fn playing_pair() -> (Core, Core, HostSockets, String, String) {
    let (x, y) = (started("x").await, started("y").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    let sockets = vec![x.host_socket(ACCOUNT).await, y.host_socket(ACCOUNT).await];
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1", "t2"]).await;
    let t = y.create_session(ACCOUNT, "Kitchen").await;
    eventually("y sees s", || holds(&y, &s, &["t1", "t2"])).await;
    host_is(&y, &s, "reachable").await;
    (x, y, sockets, s, t)
}

type HostSockets = Vec<federation_support::sessions::HostSocket>;

#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_cancelled_while_the_host_is_cut_off_never_moves_the_queue() {
    let (x, y, _sockets, s, t) = playing_pair().await;
    x.pause().await;
    assert_eq!(y.handoff(ACCOUNT, &s, &t).await, "pending");
    host_is(&y, &s, "unreachable").await;
    assert_eq!(y.cancel_handoff(ACCOUNT, &s, &t).await, "cancelled");
    x.heal();
    host_is(&y, &s, "reachable").await;
    // Several rounds after the heal the queue is still where it was.
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(holds(&x, &s, &["t1", "t2"]).await);
    assert!(holds(&y, &t, &[]).await);
    assert_eq!(y.cancel_handoff(ACCOUNT, &s, &t).await, "nothingPending");
}

#[tokio::test(flavor = "multi_thread")]
async fn continuing_from_a_cut_off_host_leaves_its_session_whole() {
    let (x, y, _sockets, s, _t) = playing_pair().await;
    x.pause().await;
    host_is(&y, &s, "unreachable").await;
    let c = y.continue_from(ACCOUNT, &s).await;
    assert!(holds(&y, &c, &["t1", "t2"]).await);
    assert_eq!(
        y.peer_host(ACCOUNT, &c).await,
        None,
        "the copy is hosted here"
    );
    x.heal();
    eventually("x sees the copy as y's session", || async {
        x.peer_host(ACCOUNT, &c).await.is_some()
    })
    .await;
    // X still owns its session, whole; Y still shows it as a view; each id once.
    assert!(holds(&x, &s, &["t1", "t2"]).await);
    assert_eq!(x.peer_host(ACCOUNT, &s).await, None);
    host_is(&y, &s, "reachable").await;
    for core in [&x, &y] {
        let ids: Vec<String> = core
            .sessions(ACCOUNT)
            .await
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids.iter().filter(|id| **id == s).count(), 1, "{ids:?}");
        assert_eq!(ids.iter().filter(|id| **id == c).count(), 1, "{ids:?}");
    }
}

/// Z waits for S while X is cut off, and is down when Y removes X. Z comes back, learns
/// the removal from Y alone, and settles its view and its waiting takeover explicitly.
#[tokio::test(flavor = "multi_thread")]
async fn a_removal_that_reaches_a_stale_peer_late_settles_its_views() {
    let (x, y, mut z) = (started("x").await, started("y").await, started("z").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    pair(&x, ACCOUNT, &z, ACCOUNT).await;
    let _dx = x.host_socket(ACCOUNT).await;
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1"]).await;
    let tz = z.create_session(ACCOUNT, "Z").await;
    eventually("y sees s", || holds(&y, &s, &["t1"])).await;
    eventually("z sees s", || holds(&z, &s, &["t1"])).await;

    x.pause().await;
    let dz = z.host_socket(ACCOUNT).await;
    assert_eq!(z.handoff(ACCOUNT, &s, &tz).await, "pending");
    drop(dz);
    z.kill();
    let x_node = x.node().await;
    y.ok(json!({ "op": "remove", "account": ACCOUNT, "node": x_node }))
        .await;
    host_is(&y, &s, "removed").await;

    z.start().await;
    let _dz = z.host_socket(ACCOUNT).await;
    host_is(&z, &s, "removed").await;
    assert_eq!(z.handoff(ACCOUNT, &s, &tz).await, "hostRemoved");
    assert!(holds(&z, &tz, &[]).await);
    // The way forward: a copy hosted on Z. The removed core's view stays a view.
    let copy = z.continue_from(ACCOUNT, &s).await;
    assert!(holds(&z, &copy, &["t1"]).await);
    assert!(holds(&z, &s, &["t1"]).await);
}

/// Conflicts list current state. A local write that settles a listed key (a cancel, a
/// continue) drops it from the next listing, with no restart and no new record.
#[tokio::test(flavor = "multi_thread")]
async fn a_settled_entry_leaves_the_conflict_listing_without_a_restart() {
    let (x, y, _sockets, s, t) = playing_pair().await;
    // Y asks while X is cut off, then fills its target, so X's release has to wait.
    x.pause().await;
    assert_eq!(y.handoff(ACCOUNT, &s, &t).await, "pending");
    y.play(ACCOUNT, &t, &["mine"]).await;
    x.heal();
    eventually("x releases s", || holds(&x, &s, &[])).await;
    eventually("y lists the waiting release", || async {
        !y.domain_conflicts(ACCOUNT, "sessions").await.is_empty()
    })
    .await;
    // X moves on before it hears the cancel, so the returned queue is stranded on X.
    x.play(ACCOUNT, &s, &["new"]).await;
    assert_eq!(y.cancel_handoff(ACCOUNT, &s, &t).await, "cancelled");
    let left = y.domain_conflicts(ACCOUNT, "sessions").await;
    assert!(
        left.is_empty(),
        "the cancel settled y's waiting release at once: {left:?}"
    );
    eventually("x holds the stranded queue", || async {
        x.stranded(ACCOUNT).await.len() == 1
    })
    .await;
    assert_eq!(x.domain_conflicts(ACCOUNT, "sessions").await.len(), 1);

    let id = x.stranded(ACCOUNT).await.remove(0);
    let continued = x.continue_stranded(ACCOUNT, &id, "c-1").await;
    assert_eq!(continued["status"], "ready", "{continued}");
    let left = x.domain_conflicts(ACCOUNT, "sessions").await;
    assert!(
        left.is_empty(),
        "the continue settled x's stranded entry at once: {left:?}"
    );
    let held = continued["value"]["id"].as_str().unwrap().to_string();
    assert!(holds(&x, &held, &["t1", "t2"]).await);
    assert!(holds(&x, &s, &["new"]).await);
    assert!(holds(&y, &t, &["mine"]).await);
}
