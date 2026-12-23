//! Real-process proof for D151 and D152: every core of an account lists every other core
//! with the API URL it advertises, and a device token issued by one core is accepted by
//! every core of the account, also after the issuing core is gone, until it is revoked.
mod federation_support;

use federation_support::*;
use serde_json::{json, Value};

async fn pair_device(core: &Core, name: &str) -> (String, String) {
    let code = core
        .library(ACCOUNT, "auth.pairing.create", json!({}))
        .await["outcome"]["value"]["code"]
        .as_str()
        .unwrap()
        .to_string();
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

async fn cores(core: &Core, token: &str) -> Vec<Value> {
    let listed = core
        .rpc(
            json!({ "_tag": "account.cores.list", "payload": {} }),
            Some(token),
        )
        .await;
    assert_eq!(listed["outcome"]["status"], "ready", "{listed}");
    listed["outcome"]["value"].as_array().unwrap().clone()
}

/// The status of an authenticated read with `token` on `core`.
async fn signed_in(core: &Core, token: &str) -> bool {
    let read = core
        .rpc(
            json!({ "_tag": "account.settings.get", "payload": {} }),
            Some(token),
        )
        .await;
    read["outcome"]["status"] == "ready"
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lone_core_lists_itself_with_its_bind_address() {
    let mut core = Core::with_env("solo", &[("PYXIS_FEDERATION", "off")]);
    core.start().await;
    let token = core
        .rpc(
            json!({ "_tag": "auth.device.claim", "payload": { "name": "player" } }),
            None,
        )
        .await["outcome"]["value"]["bearerToken"]
        .as_str()
        .unwrap()
        .to_string();
    let listed = cores(&core, &token).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["thisCore"], true);
    assert_eq!(
        listed[0]["apiUrl"],
        format!("http://127.0.0.1:{}", core.http)
    );
    let anonymous = core
        .rpc(json!({ "_tag": "account.cores.list", "payload": {} }), None)
        .await;
    assert_ne!(anonymous["outcome"]["status"], "ready", "{anonymous}");
}

#[tokio::test(flavor = "multi_thread")]
async fn three_cores_list_each_other_and_accept_a_device_from_any_core_until_it_is_revoked() {
    let mut a = Core::with_env("a", &[("PYXIS_API_URL", "https://a.pyxis.example/")]);
    let (mut b, mut c) = (Core::new("b"), Core::new("c"));
    for core in [&mut a, &mut b, &mut c] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    pair(&a, ACCOUNT, &c, ACCOUNT).await;
    let (player, token) = pair_device(&a, "player").await;
    let (_, tablet) = pair_device(&c, "tablet").await;

    // Every core learns every core, with the URL each one advertises.
    for core in [&a, &b, &c] {
        let own = core.device(ACCOUNT);
        eventually("every core lists three cores with URLs", || async {
            let listed = cores(core, &own).await;
            listed.len() == 3 && listed.iter().all(|c| c["apiUrl"].is_string())
        })
        .await;
        let listed = cores(core, &own).await;
        assert_eq!(listed[0]["thisCore"], true, "this core first: {listed:?}");
        assert_eq!(listed.iter().filter(|c| c["thisCore"] == true).count(), 1);
        let mut urls: Vec<String> = listed
            .iter()
            .map(|c| c["apiUrl"].as_str().unwrap().to_string())
            .collect();
        urls.sort();
        let mut want = vec![
            "https://a.pyxis.example".to_string(),
            format!("http://127.0.0.1:{}", b.http),
            format!("http://127.0.0.1:{}", c.http),
        ];
        want.sort();
        assert_eq!(urls, want, "{listed:?}");
        assert!(listed.iter().all(|c| c["nodeId"].is_string()));
    }

    // A token one core issued works on every other core.
    for core in [&b, &c] {
        eventually("the player's token from a works here", || async {
            signed_in(core, &token).await
        })
        .await;
    }
    for core in [&a, &b] {
        eventually("the tablet's token from c works here", || async {
            signed_in(core, &tablet).await
        })
        .await;
    }
    // The device is the same principal everywhere: it hosts a session as itself.
    let session = b
        .rpc(
            json!({ "_tag": "session.create", "payload": { "name": "player" } }),
            Some(&token),
        )
        .await;
    assert_eq!(
        session["outcome"]["value"]["hostDeviceId"],
        player.as_str(),
        "{session}"
    );
    assert!(
        !signed_in(&b, "pyx_dev_0000").await,
        "a made-up token is refused"
    );

    // The issuing core going away changes nothing.
    a.kill();
    assert!(signed_in(&b, &token).await);
    assert!(signed_in(&c, &token).await);
    assert_eq!(cores(&b, &token).await.len(), 3);

    // A revocation on any core stops the token on every core.
    let revoked = b
        .library(ACCOUNT, "auth.device.revoke", json!({ "deviceId": player }))
        .await;
    assert_eq!(revoked["outcome"]["status"], "revoked", "{revoked}");
    assert!(
        !signed_in(&b, &token).await,
        "refused at once where revoked"
    );
    eventually("c refuses the revoked device", || async {
        !signed_in(&c, &token).await
    })
    .await;
    a.start().await;
    eventually("a refuses its own revoked device", || async {
        !signed_in(&a, &token).await
    })
    .await;
}

/// A core removed from the account keeps its binding but no longer serves it: it accepts
/// no token another core issued, and it lists only itself.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_core_accepts_no_peer_token_and_lists_only_itself() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let (_, token) = pair_device(&a, "player").await;
    eventually("b accepts a's device", || async {
        signed_in(&b, &token).await
    })
    .await;
    let node = b.node().await;
    a.ok(json!({ "op": "remove", "account": ACCOUNT, "node": node }))
        .await;
    eventually("b learns its removal", || async {
        let status = b.ok(json!({ "op": "status" })).await;
        status["bindings"][0]["member"] == false
    })
    .await;
    assert!(
        !signed_in(&b, &token).await,
        "a removed core refuses peer tokens"
    );
    let listed = cores(&b, &b.device(ACCOUNT)).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["thisCore"], true);
}

/// A realtime socket opened with a peer's device token closes once the device is revoked,
/// without the client reconnecting.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_devices_realtime_socket_closes_on_every_core() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    let (player, token) = pair_device(&a, "player").await;
    eventually("b accepts a's device", || async {
        signed_in(&b, &token).await
    })
    .await;
    let url = format!("ws://127.0.0.1:{}/realtime", b.http);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let hello = json!({ "_tag": "realtime.hello", "payload": { "bearerToken": token,
        "topics": ["sessions"], "contractId": pyxis::rpc::contract::CONTRACT_ID } });
    socket.send(Message::Text(hello.to_string())).await.unwrap();
    let welcome = socket.next().await.unwrap().unwrap();
    assert!(
        welcome.to_string().contains("realtime.welcome"),
        "{welcome}"
    );

    let revoked = a
        .library(ACCOUNT, "auth.device.revoke", json!({ "deviceId": player }))
        .await;
    assert_eq!(revoked["outcome"]["status"], "revoked", "{revoked}");
    let refused = tokio::time::timeout(std::time::Duration::from_secs(40), async {
        while let Some(Ok(frame)) = socket.next().await {
            if frame.to_string().contains("auth.invalidToken") {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(refused, Ok(true), "b closes the revoked device's socket");
}

/// D155: a core proves its node id to a fresh nonce without any token, and only its node
/// key verifies; a core without federation has no identity to prove.
#[tokio::test(flavor = "multi_thread")]
async fn a_core_proves_its_node_id_to_a_nonce() {
    use pyxis::federation::identity::{verify, Purpose};
    let mut a = Core::new("a");
    a.start().await;
    let nonce = "ab".repeat(32);
    let proved = a
        .rpc(
            json!({ "_tag": "system.identity.prove", "payload": { "nonce": nonce } }),
            None,
        )
        .await;
    assert_eq!(proved["outcome"]["status"], "ready", "{proved}");
    let value = &proved["outcome"]["value"];
    assert_eq!(value["nodeId"], a.node().await);
    let node: pyxis::federation::NodeId = value["nodeId"].as_str().unwrap().parse().unwrap();
    let hex = value["signature"].as_str().unwrap();
    let signature: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
        .collect();
    assert!(verify(&node, Purpose::ApiIdentity, &[0xab; 32], &signature));
    assert!(!verify(
        &node,
        Purpose::ApiIdentity,
        &[0xac; 32],
        &signature
    ));
    let short = a
        .rpc(
            json!({ "_tag": "system.identity.prove", "payload": { "nonce": "ab" } }),
            None,
        )
        .await;
    assert_eq!(short["outcome"]["status"], "invalid", "{short}");

    let mut solo = Core::with_env("solo", &[("PYXIS_FEDERATION", "off")]);
    solo.start().await;
    let none = solo
        .rpc(
            json!({ "_tag": "system.identity.prove", "payload": { "nonce": nonce } }),
            None,
        )
        .await;
    assert_eq!(none["outcome"]["status"], "unavailable", "{none}");
}
