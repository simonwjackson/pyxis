//! Real-process proof for stage 3 (U74): one host per session across cores. Cores pair
//! over iroh; a host device holds a realtime socket; `PYXIS_FEDERATION_PAUSE_FILE` cuts a
//! running core off from its peers without stopping it. See
//! `docs/architecture/federation-authority.md`, partition limit A.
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

/// The core lists `session` with exactly `queue`.
async fn holds(core: &Core, session: &str, queue: &[&str]) -> bool {
    core.queue_of(ACCOUNT, session)
        .await
        .is_some_and(|held| held == queue)
}

/// Each of the two cores lists the other as a member, so they sync without the third.
async fn knows(a: &Core, b: &Core) {
    let (na, nb) = (a.node().await, b.node().await);
    eventually("the two cores know each other", || async {
        a.members(ACCOUNT).await.contains(&nb) && b.members(ACCOUNT).await.contains(&na)
    })
    .await;
}

async fn sees(core: &Core, session: &str, queue: &[&str]) {
    eventually(
        &format!("{} sees {session} with {queue:?}", core.name),
        || holds(core, session, queue),
    )
    .await;
}

/// Partition limit A. X plays S. X is cut off. Y asks for S: the request waits for X's
/// durable release however long it takes, and no timeout turns it into one. Meanwhile Y
/// starts its own session, browses, edits its library and plays; X keeps playing S.
/// After the heal exactly one core holds the queue.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_from_an_unreachable_host_waits_while_both_cores_keep_working() {
    let (x, y) = (started("x").await, started("y").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    let mut dx = x.host_socket(ACCOUNT).await;
    let _dy = y.host_socket(ACCOUNT).await;
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1", "t2"]).await;
    let t = y.create_session(ACCOUNT, "Kitchen").await;
    sees(&y, &s, &["t1", "t2"]).await;

    x.pause().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(y.handoff(ACCOUNT, &s, &t).await, "pending");

    // Y works alone: a new session plays, the library takes an album and a tag edit.
    let album = y.add_album(ACCOUNT, "OLAK-local", &["y-1", "y-2"]).await;
    y.set_tags(ACCOUNT, album["id"].as_str().unwrap(), &["evening"])
        .await;
    assert_eq!(y.albums(ACCOUNT).await.len(), 1);
    let local = y.create_session(ACCOUNT, "Den").await;
    y.play(ACCOUNT, &local, &["y-1"]).await;
    let state = y
        .session_rpc(ACCOUNT, "session.state.get", json!({ "sessionId": local }))
        .await;
    assert_eq!(state["value"]["transport"], "playing", "{state}");
    // X keeps S; a console command from Y against its view is refused, not applied.
    let refused = y
        .session_rpc(
            ACCOUNT,
            "session.command.send",
            json!({ "sessionId": s, "command": { "_tag": "transport.pause", "payload": {} } }),
        )
        .await;
    assert_eq!(refused["status"], "unreachable", "{refused}");
    assert!(holds(&x, &s, &["t1", "t2"]).await);
    // Long after any round would have run, the takeover still waits.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(y.handoff(ACCOUNT, &s, &t).await, "pending");
    assert!(holds(&x, &s, &["t1", "t2"]).await);
    assert!(holds(&y, &t, &[]).await);

    x.heal();
    eventually("the takeover completes after the heal", || async {
        y.handoff(ACCOUNT, &s, &t).await == "ready"
    })
    .await;
    assert!(holds(&y, &t, &["t1", "t2"]).await);
    assert!(holds(&x, &s, &[]).await, "the source is empty");
    let stop = dx.command_for(&s, Duration::from_secs(10)).await;
    assert_eq!(
        stop.expect("the source host is told to stop")["command"]["_tag"],
        "transport.stop"
    );
    sees(&x, &t, &["t1", "t2"]).await;
}

/// Two cores take one session while its host is cut off. After the heal exactly one
/// wins and the other is answered `superseded`.
#[tokio::test(flavor = "multi_thread")]
async fn two_cores_take_one_session_during_a_partition_and_exactly_one_wins() {
    let (x, y, z) = (started("x").await, started("y").await, started("z").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    pair(&x, ACCOUNT, &z, ACCOUNT).await;
    let _dx = x.host_socket(ACCOUNT).await;
    let (_dy, _dz) = (y.host_socket(ACCOUNT).await, z.host_socket(ACCOUNT).await);
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1"]).await;
    let ty = y.create_session(ACCOUNT, "Y").await;
    let tz = z.create_session(ACCOUNT, "Z").await;
    sees(&y, &s, &["t1"]).await;
    sees(&z, &s, &["t1"]).await;

    x.pause().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(y.handoff(ACCOUNT, &s, &ty).await, "pending");
    assert_eq!(z.handoff(ACCOUNT, &s, &tz).await, "pending");
    x.heal();

    // Each taker keeps the first answer it gets. A refusal is answered once (D63): asking
    // again after it is a new request, at the epoch the release made, so it is not asked.
    let deadline = std::time::Instant::now() + WAIT;
    let (mut a, mut b) = (None, None);
    let mut answers = loop {
        for (answer, core, target) in [(&mut a, &y, &ty), (&mut b, &z, &tz)] {
            if answer.is_none() {
                let got = core.handoff(ACCOUNT, &s, target).await;
                *answer = (got != "pending").then_some(got);
            }
        }
        if let (Some(a), Some(b)) = (&a, &b) {
            break vec![a.clone(), b.clone()];
        }
        assert!(
            std::time::Instant::now() < deadline,
            "both takers get an answer"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    answers.sort();
    assert_eq!(answers, ["ready", "superseded"]);
    let held_y = holds(&y, &ty, &["t1"]).await;
    let held_z = holds(&z, &tz, &["t1"]).await;
    assert!(held_y != held_z, "exactly one target holds the queue");
    assert!(holds(&x, &s, &[]).await);
}

/// The target dies after asking. The host releases while it is down (the request
/// reaches the host through a third core). The target restarts and accepts.
#[tokio::test(flavor = "multi_thread")]
async fn a_target_killed_between_release_and_accept_accepts_after_restart() {
    let (x, mut y, z) = (started("x").await, started("y").await, started("z").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    pair(&x, ACCOUNT, &z, ACCOUNT).await;
    let _dx = x.host_socket(ACCOUNT).await;
    let dy = y.host_socket(ACCOUNT).await;
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1", "t2"]).await;
    let t = y.create_session(ACCOUNT, "Kitchen").await;
    sees(&y, &s, &["t1", "t2"]).await;

    knows(&y, &z).await;
    x.pause().await;
    assert_eq!(y.handoff(ACCOUNT, &s, &t).await, "pending");
    // Every write of Y, its request included, is held by a peer: Z, as X is cut off.
    tokio::time::sleep(Duration::from_millis(500)).await;
    eventually("z holds y's request", || async {
        y.ok(json!({ "op": "readiness", "account": ACCOUNT })).await["unsentWrites"] == 0
    })
    .await;
    drop(dy);
    y.kill();
    x.heal();
    eventually("x releases while y is down", || holds(&x, &s, &[])).await;

    y.start().await;
    eventually("y accepts after its restart", || async {
        y.handoff(ACCOUNT, &s, &t).await == "ready"
    })
    .await;
    assert!(holds(&y, &t, &["t1", "t2"]).await);
    sees(&x, &t, &["t1", "t2"]).await;
}

/// Z is away while Y takes S from X, then comes back with its old view (epoch 0) and
/// asks for S. X refuses it as superseded; Z's view moves to the new epoch.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_peer_rejoins_with_an_old_host_epoch_and_is_refused() {
    let (x, y, mut z) = (started("x").await, started("y").await, started("z").await);
    pair(&x, ACCOUNT, &y, ACCOUNT).await;
    pair(&x, ACCOUNT, &z, ACCOUNT).await;
    let _dx = x.host_socket(ACCOUNT).await;
    let _dy = y.host_socket(ACCOUNT).await;
    let s = x.create_session(ACCOUNT, "Desk").await;
    x.play(ACCOUNT, &s, &["t1"]).await;
    let ty = y.create_session(ACCOUNT, "Y").await;
    let tz = z.create_session(ACCOUNT, "Z").await;
    // Y asks for S below, so it must know S first, like every other asking core here.
    sees(&y, &s, &["t1"]).await;
    sees(&z, &s, &["t1"]).await;

    z.kill();
    assert_eq!(y.handoff(ACCOUNT, &s, &ty).await, "pending");
    eventually("y takes s", || async {
        y.handoff(ACCOUNT, &s, &ty).await == "ready"
    })
    .await;

    // Z returns cut off, still at epoch 0, and asks.
    z.pause().await;
    z.start().await;
    let _dz = z.host_socket(ACCOUNT).await;
    assert!(holds(&z, &s, &["t1"]).await, "z's view is stale");
    assert_eq!(z.handoff(ACCOUNT, &s, &tz).await, "pending");
    z.heal();
    eventually("x refuses the stale request", || async {
        z.handoff(ACCOUNT, &s, &tz).await == "superseded"
    })
    .await;
    sees(&z, &s, &[]).await;
    assert!(holds(&z, &tz, &[]).await);
    assert!(holds(&y, &ty, &["t1"]).await);
    assert!(holds(&x, &s, &[]).await);
}
