//! Real-process proof for pairing (U67): single use, confirmation, expiry, the
//! auto-claim guard, and federation off.
mod federation_support;

use federation_support::*;
use serde_json::json;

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
