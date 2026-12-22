//! Real-process proof for stage 1 (U68): pairing, survival of the introducer and
//! pairing through a survivor.
mod federation_support;

use federation_support::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn three_cores_survive_the_introducer_and_a_fourth_pairs_through_a_survivor() {
    let (mut a, mut b, mut c) = (Core::new("a"), Core::new("b"), Core::new("c"));
    c.pausable();
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    for core in [&a, &b, &c] {
        eventually("every core sees three members", || async {
            core.members(ACCOUNT).await.len() == 3
        })
        .await;
    }

    // One listen accepted on two peers counts once everywhere. c is cut off while both
    // accept it, so neither copy can reach the other first, on any machine.
    c.pause().await;
    let first = listen("track-1");
    let id1 = event_id(&first);
    assert_eq!(
        b.append(ACCOUNT, vec![first.clone()]).await["outcome"]["value"]["accepted"],
        1
    );
    assert_eq!(
        c.append(ACCOUNT, vec![first]).await["outcome"]["value"]["accepted"],
        1
    );
    c.heal();
    for core in [&a, &b, &c] {
        eventually("the shared listen reaches every core once", || {
            has_exactly(core, ACCOUNT, ids(&[&id1]))
        })
        .await;
    }
    let conflicts = a.ok(json!({ "op": "conflicts", "account": ACCOUNT })).await;
    assert_eq!(conflicts["conflicts"], json!([]), "{conflicts}");

    // The introducer goes away for good. The other two keep syncing, also after restarts.
    a.destroy();
    let second = listen("track-2");
    let id2 = event_id(&second);
    b.append(ACCOUNT, vec![second]).await;
    eventually("b's listen reaches c without a", || {
        has_exactly(&c, ACCOUNT, ids(&[&id1, &id2]))
    })
    .await;
    b.kill();
    c.kill();
    b.start().await;
    c.start().await;
    let third = listen("track-3");
    let id3 = event_id(&third);
    c.append(ACCOUNT, vec![third]).await;
    eventually("c's listen reaches b after both restarted", || {
        has_exactly(&b, ACCOUNT, ids(&[&id1, &id2, &id3]))
    })
    .await;

    // A fourth core pairs through a survivor; no founder is needed.
    let mut d = Core::new("d");
    d.start().await;
    d.claim().await;
    pair(&b, ACCOUNT, &d, ACCOUNT).await;
    eventually("d receives the history", || {
        has_exactly(&d, ACCOUNT, ids(&[&id1, &id2, &id3]))
    })
    .await;
    let d_node = d.node().await;
    eventually("c learns d's admission from b", || async {
        c.members(ACCOUNT).await.contains(&d_node)
    })
    .await;
    b.kill();
    let fourth = listen("track-4");
    let id4 = event_id(&fourth);
    d.append(ACCOUNT, vec![fourth]).await;
    eventually("d and c sync directly", || {
        has_exactly(&c, ACCOUNT, ids(&[&id1, &id2, &id3, &id4]))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pairing_is_single_use_confirmed_and_needs_a_principal() {
    let (mut host, mut joiner, mut thief, mut bare) = (
        Core::new("host"),
        Core::new("joiner"),
        Core::new("thief"),
        Core::new("bare"),
    );
    for core in [&mut host, &mut joiner, &mut thief, &mut bare] {
        core.start().await;
    }
    // No device or token yet: no invite, no join (D49).
    let refused = host
        .control(json!({ "op": "invite", "account": ACCOUNT }))
        .await;
    assert!(refused.unwrap_err().contains("claim a device first"));
    host.claim().await;
    joiner.claim().await;
    thief.claim().await;
    let ticket = host.ok(json!({ "op": "invite", "account": ACCOUNT })).await["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let bare_join = bare
        .control(json!({ "op": "join", "account": ACCOUNT, "ticket": ticket }))
        .await;
    assert!(bare_join.unwrap_err().contains("claim a device first"));

    let joined = joiner
        .ok(json!({ "op": "join", "account": ACCOUNT, "ticket": ticket }))
        .await;
    assert_eq!(joined["phase"], "waiting");
    let code = joined["code"].as_str().unwrap().to_string();
    // Single use: the same ticket gets nothing for another core.
    let stolen = thief
        .ok(json!({ "op": "join", "account": ACCOUNT, "ticket": ticket }))
        .await;
    assert_ne!(stolen["phase"], "waiting", "{stolen}");
    assert!(stolen["code"].is_null());
    // A refused request stays refused.
    let mut refused = Core::new("refused");
    refused.start().await;
    refused.claim().await;
    let other = host.ok(json!({ "op": "invite", "account": ACCOUNT })).await["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let asked = refused
        .ok(json!({ "op": "join", "account": ACCOUNT, "ticket": other }))
        .await;
    host.ok(json!({ "op": "refuse", "account": ACCOUNT, "code": asked["code"] }))
        .await;
    eventually("the refused core learns it", || async {
        refused
            .ok(json!({ "op": "joinStatus", "account": ACCOUNT }))
            .await["phase"]
            == "refused"
    })
    .await;
    // A wrong code admits nobody.
    let wrong = if code == "000000" { "000001" } else { "000000" };
    assert!(host
        .control(json!({ "op": "admit", "account": ACCOUNT, "code": wrong }))
        .await
        .is_err());
    assert_eq!(host.members(ACCOUNT).await.len(), 1);
    host.ok(json!({ "op": "admit", "account": ACCOUNT, "code": code }))
        .await;
    eventually("the joiner binds", || async {
        joiner
            .ok(json!({ "op": "joinStatus", "account": ACCOUNT }))
            .await["phase"]
            == "joined"
    })
    .await;
    assert_eq!(host.members(ACCOUNT).await.len(), 2);
    assert!(thief.members(ACCOUNT).await.is_empty());

    // The bound single account is never adopted by an unknown caller again.
    for core in [&host, &joiner] {
        let claim = core
            .rpc(
                json!({ "_tag": "auth.device.claim", "payload": { "name": "stranger" } }),
                None,
            )
            .await;
        assert_eq!(claim["outcome"]["status"], "pairingRequired", "{claim}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_ticket_admits_nobody() {
    let mut host = Core::with_env("host", &[("PYXIS_FEDERATION_INVITE_SECONDS", "1")]);
    let mut late = Core::new("late");
    host.start().await;
    late.start().await;
    host.claim().await;
    late.claim().await;
    let ticket = host.ok(json!({ "op": "invite", "account": ACCOUNT })).await["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::sleep(std::time::Duration::from_millis(2100)).await;
    let joined = late
        .ok(json!({ "op": "join", "account": ACCOUNT, "ticket": ticket }))
        .await;
    assert_eq!(joined["phase"], "expired", "{joined}");
    assert_eq!(host.members(ACCOUNT).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn federation_off_writes_nothing_and_serves_as_before() {
    let mut core = Core::with_env("plain", &[("PYXIS_FEDERATION", "off")]);
    core.start().await;
    core.claim().await;
    let listen = listen("track");
    assert_eq!(
        core.append(ACCOUNT, vec![listen]).await["outcome"]["value"]["accepted"],
        1
    );
    assert_eq!(core.journal(ACCOUNT).await.len(), 1);
    assert!(!core.state_dir().join("federation").exists());
    assert!(core.control(json!({ "op": "status" })).await.is_err());
}

/// A restarted core finds its ports free: they sit below the ephemeral range, so no
/// `bind(":0")` on the host can take them while the core is down, and the lock keeps
/// every other holder off them for the core's whole life.
#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_core_gets_back_the_ports_it_held() {
    let mut core = Core::new("a");
    let floor = ports::ephemeral_floor();
    assert!(
        core.http < floor && core.udp < floor,
        "{} {}",
        core.http,
        core.udp
    );
    core.start().await;
    core.kill();
    assert!(ports::try_hold(ports::Kind::Tcp, core.http).is_none());
    assert!(ports::try_hold(ports::Kind::Udp, core.udp).is_none());
    // While the core is down, other processes take ephemeral ports.
    let taken: Vec<(std::net::UdpSocket, std::net::TcpListener)> = (0..256)
        .map(|_| {
            (
                std::net::UdpSocket::bind("127.0.0.1:0").unwrap(),
                std::net::TcpListener::bind("127.0.0.1:0").unwrap(),
            )
        })
        .collect();
    assert!(taken.iter().all(|(udp, tcp)| {
        udp.local_addr().unwrap().port() != core.udp
            && tcp.local_addr().unwrap().port() != core.http
    }));
    core.start().await;
    let addrs = core.ok(json!({ "op": "status" })).await["addrs"].to_string();
    assert!(addrs.contains(&format!(":{}", core.udp)), "{addrs}");
}

/// Guard: the shared harness never probes an ephemeral port and lets it go.
#[test]
fn the_harness_takes_ports_only_through_ports_hold() {
    for (name, source) in [
        ("mod.rs", include_str!("federation_support/mod.rs")),
        ("library.rs", include_str!("federation_support/library.rs")),
        (
            "sessions.rs",
            include_str!("federation_support/sessions.rs"),
        ),
    ] {
        assert!(
            !source.contains("127.0.0.1:0"),
            "{name} probes an ephemeral port"
        );
    }
}

/// The inviter is switched off for good before any sync round reached the core it paired:
/// that core knows the inviter's records only from pairing. It still pairs a new core,
/// because its bundle carries every membership record it holds, not only its log's.
#[tokio::test(flavor = "multi_thread")]
async fn a_core_pairs_a_newcomer_after_its_inviter_left_before_any_round() {
    let (mut a, mut s, mut n) = (Core::new("a"), Core::new("s"), Core::new("n"));
    // Paused, a pairs (pairing has its own channel) but serves and starts no round.
    a.pausable();
    for core in [&mut a, &mut s, &mut n] {
        core.start().await;
        core.claim().await;
    }
    a.pause().await;
    pair(&a, ACCOUNT, &s, ACCOUNT).await;
    a.destroy();
    pair(&s, ACCOUNT, &n, ACCOUNT).await;
    for core in [&s, &n] {
        eventually("both survivors list three members", || async {
            core.members(ACCOUNT).await.len() == 3
        })
        .await;
    }
    let write = listen("after-the-inviter");
    let id = event_id(&write);
    n.append(ACCOUNT, vec![write]).await;
    eventually("s receives the newcomer's listen", || async {
        s.journal(ACCOUNT).await.contains(&id)
    })
    .await;
}
