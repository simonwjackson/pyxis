//! Records accepted but not yet durable.
//!
//! A commit rewrites the whole database file, so a caller that must answer fast (a search
//! registering its tracks) holds its records here and commits them right after. Every
//! read through `Store::get` and `Store::list` sees a held record like a stored one, so
//! no reader has to know the difference. A durable write or delete of a held id takes the
//! held record into account and releases it. A crash loses held records; only rebuildable
//! rows may be held.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;

type Key = (String, String);

#[derive(Clone, Default)]
pub(super) struct Held(Arc<Mutex<HashMap<Key, Value>>>);

fn key(collection: &str, id: &str) -> Key {
    (collection.into(), id.into())
}

impl Held {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Value>> {
        self.0.lock().expect("held records poisoned")
    }

    /// Hold a whole record (with its `id` and `accountId`), replacing an older one.
    pub(super) fn hold(&self, collection: &str, id: &str, value: Value) {
        self.lock().insert(key(collection, id), value);
    }

    pub(super) fn get(&self, collection: &str, id: &str) -> Option<Value> {
        self.lock().get(&key(collection, id)).cloned()
    }

    /// Every held record of a collection.
    pub(super) fn of(&self, collection: &str) -> Vec<Value> {
        self.lock()
            .iter()
            .filter(|((c, _), _)| c == collection)
            .map(|(_, value)| value.clone())
            .collect()
    }

    /// `(id, record)` of every held record of a collection in one account.
    pub(super) fn snapshot(&self, collection: &str, account: &str) -> Vec<(String, Value)> {
        self.lock()
            .iter()
            .filter(|((c, _), v)| c == collection && super::store::belongs_to_id(v, account))
            .map(|((_, id), v)| (id.clone(), v.clone()))
            .collect()
    }

    pub(super) fn count(&self, collection: &str) -> usize {
        self.lock().keys().filter(|(c, _)| c == collection).count()
    }

    /// A durable write merges over the stored row, so a held row must be its base: put
    /// the held fields under the written ones.
    pub(super) fn fold(&self, collection: &str, id: &str, write: &mut Value) {
        let Some(Value::Object(base)) = self.get(collection, id) else {
            return;
        };
        let Value::Object(fields) = write else {
            return;
        };
        for (name, value) in base {
            fields.entry(name).or_insert(value);
        }
    }

    pub(super) fn release(&self, collection: &str, id: &str) {
        self.lock().remove(&key(collection, id));
    }

    /// Release a record only if it is still the one committed (not replaced meanwhile).
    pub(super) fn release_if(&self, collection: &str, id: &str, committed: &Value) {
        let mut held = self.lock();
        if held.get(&key(collection, id)) == Some(committed) {
            held.remove(&key(collection, id));
        }
    }
}

/// Stored rows of one collection with the held ones on top, by `id`.
pub(super) fn overlay(stored: Vec<Value>, held: Vec<Value>) -> Vec<Value> {
    if held.is_empty() {
        return stored;
    }
    let id = |v: &Value| v.get("id").and_then(Value::as_str).map(str::to_owned);
    let mut held: HashMap<String, Value> = held
        .into_iter()
        .filter_map(|v| Some((id(&v)?, v)))
        .collect();
    let mut rows: Vec<Value> = stored
        .into_iter()
        .map(|row| match id(&row).and_then(|i| held.remove(&i)) {
            Some(newer) => newer,
            None => row,
        })
        .collect();
    let mut rest: Vec<_> = held.into_iter().collect();
    rest.sort_by(|a, b| a.0.cmp(&b.0));
    rows.extend(rest.into_iter().map(|(_, v)| v));
    rows
}

#[cfg(test)]
mod tests {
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
}
