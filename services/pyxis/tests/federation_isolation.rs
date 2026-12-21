//! Real-process proof for stage 1 (U68): accounts with overlapping names and ids on two
//! cores never leak into each other. Only an explicit pairing links two local accounts.
mod federation_support;

use std::time::Duration;

use federation_support::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn isolated_accounts_with_overlapping_names_and_ids_never_leak() {
    let (mut one, mut two) = (Core::new("one"), Core::new("two"));
    for core in [&mut one, &mut two] {
        core.start().await;
        core.claim().await;
    }
    // Both cores have `default` (id `default`) and an account named `music`.
    let one_music = one.create_account("music").await;
    let two_music = two.create_account("music").await;

    // Cross the names on purpose: one.default <-> two.music, one.music <-> two.default.
    pair(&one, ACCOUNT, &two, &two_music).await;
    pair(&one, &one_music, &two, ACCOUNT).await;
    let status = one.ok(json!({ "op": "status" })).await;
    let keys: Vec<&str> = status["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["account"].as_str().unwrap())
        .collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);

    let x = listen("one-default");
    let y = listen("one-music");
    let z = listen("two-default");
    let w = listen("two-music");
    let (xi, yi, zi, wi) = (event_id(&x), event_id(&y), event_id(&z), event_id(&w));
    one.append(ACCOUNT, vec![x]).await;
    one.append(&one_music, vec![y]).await;
    two.append(ACCOUNT, vec![z]).await;
    two.append(&two_music, vec![w]).await;

    eventually("two.music holds exactly one.default's history", || {
        has_exactly(&two, &two_music, ids(&[&xi, &wi]))
    })
    .await;
    eventually("one.default holds exactly its pair's history", || {
        has_exactly(&one, ACCOUNT, ids(&[&xi, &wi]))
    })
    .await;
    eventually("one.music holds exactly its pair's history", || {
        has_exactly(&one, &one_music, ids(&[&yi, &zi]))
    })
    .await;
    eventually("two.default holds exactly its pair's history", || {
        has_exactly(&two, ACCOUNT, ids(&[&yi, &zi]))
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(has_exactly(&two, &two_music, ids(&[&xi, &wi])).await);
    assert!(has_exactly(&one, ACCOUNT, ids(&[&xi, &wi])).await);
    assert!(has_exactly(&one, &one_music, ids(&[&yi, &zi])).await);
    assert!(has_exactly(&two, ACCOUNT, ids(&[&yi, &zi])).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn unpaired_cores_with_the_same_account_id_share_nothing() {
    let (mut one, mut two, mut three) = (Core::new("one"), Core::new("two"), Core::new("three"));
    for core in [&mut one, &mut two, &mut three] {
        core.start().await;
        core.claim().await;
    }
    // one and two pair; three is a stranger whose `default` has the same id and name.
    pair(&one, ACCOUNT, &two, ACCOUNT).await;
    let secret = listen("private");
    let secret_id = event_id(&secret);
    one.append(ACCOUNT, vec![secret]).await;
    eventually("two receives it", || async {
        two.journal(ACCOUNT).await.contains(&secret_id)
    })
    .await;
    let stranger = listen("stranger");
    three.append(ACCOUNT, vec![stranger]).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(three.journal(ACCOUNT).await.len(), 1);
    assert_eq!(one.journal(ACCOUNT).await, vec![secret_id.clone()]);
    assert!(three.members(ACCOUNT).await.is_empty());
}
