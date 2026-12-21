//! Real-process proof for stage 2 (U72): a device of a core that is switched off for
//! good continues on a survivor under its own id, and its queued listens drain once.
mod federation_support;

use federation_support::*;
use serde_json::{json, Value};

/// A new device on `core` for `account`, paired with a code from an existing device.
async fn pair_device(core: &Core, account: &str, name: &str) -> (String, String) {
    let code = issue_code(core, account).await;
    let paired = core
        .rpc(
            json!({ "_tag": "auth.device.pair", "payload": { "code": code, "name": name } }),
            None,
        )
        .await;
    let grant = &paired["outcome"]["value"];
    (
        grant["device"]["id"].as_str().expect("device").to_string(),
        grant["bearerToken"].as_str().unwrap().to_string(),
    )
}

async fn issue_code(core: &Core, account: &str) -> String {
    core.library(account, "auth.pairing.create", json!({}))
        .await["outcome"]["value"]["code"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn continue_as(core: &Core, device: &str) -> Value {
    let code = issue_code(core, ACCOUNT).await;
    core.rpc(
        json!({ "_tag": "auth.device.continue", "payload": { "code": code, "deviceId": device } }),
        None,
    )
    .await["outcome"]
        .clone()
}

fn listen_by(id: &str, device: &str) -> Value {
    let mut event = listen_with_id(id, "track-1", 1000);
    event["deviceId"] = json!(device);
    event
}

async fn append_as(core: &Core, token: &str, events: Vec<Value>) -> Value {
    core.rpc(
        json!({ "_tag": "listen.events.append", "payload": { "events": events } }),
        Some(token),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_continues_on_a_survivor_once_and_drains_its_listens_exactly_once() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let (phone, phone_on_a) = pair_device(&a, ACCOUNT, "phone").await;
    let (tablet, _) = pair_device(&a, ACCOUNT, "tablet").await;
    let revoked = a
        .library(ACCOUNT, "auth.device.revoke", json!({ "deviceId": tablet }))
        .await;
    assert_eq!(revoked["outcome"]["status"], "revoked", "{revoked}");

    // The old core committed L1 (and exported it); the phone never saw the answer.
    let (l1, l2) = (ulid::Ulid::new().to_string(), ulid::Ulid::new().to_string());
    let first = append_as(&a, &phone_on_a, vec![listen_by(&l1, &phone)]).await;
    assert_eq!(first["outcome"]["status"], "ready", "{first}");
    eventually("b holds L1", || async {
        b.journal(ACCOUNT).await.contains(&l1)
    })
    .await;
    // The revoked tablet is refused as soon as b knows it; never continued.
    eventually("b knows the revoked tablet", || async {
        continue_as(&b, &tablet).await["status"] == "revoked"
    })
    .await;
    a.destroy();

    // A person issues a code on the survivor and the phone continues as itself.
    let mut continued = continue_as(&b, &phone).await;
    while continued["status"] == "unknownDevice" {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        continued = continue_as(&b, &phone).await;
    }
    assert_eq!(continued["status"], "ready", "{continued}");
    assert_eq!(continued["value"]["device"]["id"], phone.as_str());
    let token = continued["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .to_string();

    // The queue drains unchanged: L1 again (already counted) and L2.
    let drained = append_as(
        &b,
        &token,
        vec![listen_by(&l1, &phone), listen_by(&l2, &phone)],
    )
    .await;
    assert_eq!(drained["outcome"]["status"], "ready", "{drained}");
    assert_eq!(drained["outcome"]["value"]["duplicates"], 1);
    assert_eq!(drained["outcome"]["value"]["accepted"], 1);
    assert!(has_exactly(&b, ACCOUNT, vec![l1.clone(), l2.clone()]).await);

    // Single use, and only for this account's replicated devices.
    assert_eq!(continue_as(&b, &phone).await["status"], "alreadyContinued");
    let other = b.create_account("music").await;
    let (stranger, _) = pair_device(&b, &other, "stranger").await;
    assert_eq!(continue_as(&b, &stranger).await["status"], "unknownDevice");
    assert_eq!(
        continue_as(&b, "01KCZ8Q4N9W6X2V5R7T3Y1M0PA").await["status"],
        "unknownDevice"
    );
}

/// Partition limit F (`docs/architecture/federation-authority.md`): two survivors that
/// cannot reach each other can both continue one device. Both accept it; when they meet,
/// the device is a listed conflict on both.
#[tokio::test(flavor = "multi_thread")]
async fn two_partitioned_survivors_both_continue_a_device_and_list_it() {
    let (mut a, mut b, mut c) = (Core::new("a"), Core::new("b"), Core::new("c"));
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let (phone, phone_on_a) = pair_device(&a, ACCOUNT, "phone").await;
    // A later record of a's own log: holding it proves holding the device fact before it.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let marker = ulid::Ulid::new().to_string();
    append_as(&a, &phone_on_a, vec![listen_by(&marker, &phone)]).await;
    for core in [&b, &c] {
        eventually("the device fact reached every survivor", || async {
            core.journal(ACCOUNT).await.contains(&marker)
        })
        .await;
    }
    a.destroy();
    c.kill();
    assert_eq!(continue_as(&b, &phone).await["status"], "ready");
    b.kill();
    c.start().await;
    assert_eq!(
        continue_as(&c, &phone).await["status"],
        "ready",
        "c cannot know"
    );
    b.start().await;
    for core in [&b, &c] {
        eventually("both continuations are listed", || async {
            core.domain_conflicts(ACCOUNT, "library")
                .await
                .iter()
                .any(|c| {
                    c["reason"]
                        .as_str()
                        .is_some_and(|r| r.contains("continued on two cores"))
                })
        })
        .await;
    }
}
