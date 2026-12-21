//! Real-process proof for rows that existed before federation (D92). Their first export is
//! `Supersedes([])`, and their key is held from projection only until that export exists:
//! then the origin merges peers' edits like any other key, and stops rebuilding the value
//! on every interval. Found by the migration trial: on a copy of the real library no
//! album of 370 ever settled, so a peer's edit of one never reached its origin, and every
//! export rebuilt all 370 values.
mod federation_support;

use federation_support::*;
use pyxis::db::schema;
use pyxis::db::store::{AccountId, Store};

#[tokio::test(flavor = "multi_thread")]
async fn a_peers_edit_of_an_album_from_before_pairing_reaches_its_origin() {
    let (mut a, mut b) = (Core::new("a"), Core::new("b"));
    for core in [&mut a, &mut b] {
        core.start().await;
        core.claim().await;
    }
    // a holds the album as a core from before federation wrote it: the row without any
    // replica row (the deployed v2 binary writes none). a never edits it again.
    let album = a.add_album(ACCOUNT, "OLAK-before", &["before-1"]).await;
    let id = album["id"].as_str().unwrap().to_string();
    a.kill();
    {
        let store = Store::open(a.state_dir()).expect("store");
        let account = AccountId::new(ACCOUNT);
        // D130: even with the engine running, an unbound account writes no metadata.
        for collection in [schema::REPLICA_PENDING, schema::REPLICA_BASIS] {
            assert!(store
                .list::<serde_json::Value>(collection, &account)
                .expect("replica rows")
                .is_empty());
        }
        store.close().expect("close");
    }
    a.start().await;
    pair(&a, ACCOUNT, &b, ACCOUNT).await;
    eventually("b receives the album", || async {
        b.albums(ACCOUNT)
            .await
            .iter()
            .any(|x| x["id"] == id.as_str())
    })
    .await;

    b.set_tags(ACCOUNT, &id, &["from-b"]).await;
    eventually("a shows b's tag", || async {
        a.album_tags(ACCOUNT)
            .await
            .iter()
            .any(|(album, tags)| *album == id && tags == &vec!["from-b".to_string()])
    })
    .await;
    assert!(a.domain_conflicts(ACCOUNT, "library").await.is_empty());
}
