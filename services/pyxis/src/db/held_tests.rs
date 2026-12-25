use crate::db::schema::TRACK_CANDIDATES;
use crate::db::store::{AccountId, Store};
use serde_json::{json, Value};

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    (dir, store)
}

fn row(track: &str) -> Value {
    json!({ "trackId": track, "kind": "plugin", "pluginId": "p", "externalId": "x",
            "lossless": false, "discoveredAt": "2026-12-22T00:00:00Z",
            "revision": 1, "updatedBy": "t", "updatedAt": "2026-12-22T00:00:00Z" })
}

#[test]
fn every_read_sees_a_held_row_and_only_in_its_account() {
    let (_dir, store) = store();
    let (a, b) = (AccountId::new("a"), AccountId::new("b"));
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    let got: Option<Value> = store.get(TRACK_CANDIDATES, &a, "c1").unwrap();
    assert_eq!(got.unwrap()["trackId"], "t1");
    let listed: Vec<Value> = store.list(TRACK_CANDIDATES, &a).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(store
        .get::<Value>(TRACK_CANDIDATES, &b, "c1")
        .unwrap()
        .is_none());
    assert!(store
        .list::<Value>(TRACK_CANDIDATES, &b)
        .unwrap()
        .is_empty());
}

#[test]
fn a_merge_write_to_a_held_row_keeps_its_fields_and_releases_it() {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    // A federation alias rewrite writes only trackId over the row it listed.
    let write = Store::write(TRACK_CANDIDATES, "c1", &json!({ "trackId": "t2" })).unwrap();
    store.put_mixed_batch(&a, &[write]).unwrap();
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    let got: Value = store.get(TRACK_CANDIDATES, &a, "c1").unwrap().unwrap();
    assert_eq!(
        (got["trackId"].as_str(), got["externalId"].as_str()),
        (Some("t2"), Some("x"))
    );
}

#[test]
fn commit_keeps_a_row_held_again_meanwhile_and_delete_releases() {
    let (_dir, store) = store();
    let a = AccountId::new("a");
    store
        .hold_batch(TRACK_CANDIDATES, &a, &[("c1".into(), row("t1"))])
        .unwrap();
    assert_eq!(store.commit_held(TRACK_CANDIDATES, &a).unwrap(), 1);
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    let durable: Value = store.get(TRACK_CANDIDATES, &a, "c1").unwrap().unwrap();
    assert_eq!(durable["trackId"], "t1");
    // A row held again after a snapshot is not released by the older commit.
    store.held.hold(
        TRACK_CANDIDATES,
        "c1",
        json!({"id":"c1","accountId":"a","trackId":"t9"}),
    );
    store.held.release_if(TRACK_CANDIDATES, "c1", &durable);
    assert_eq!(store.held_count(TRACK_CANDIDATES), 1);
    assert!(store.delete(TRACK_CANDIDATES, &a, "c1").unwrap());
    assert_eq!(store.held_count(TRACK_CANDIDATES), 0);
    assert!(store
        .get::<Value>(TRACK_CANDIDATES, &a, "c1")
        .unwrap()
        .is_none());
}
