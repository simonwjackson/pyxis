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
