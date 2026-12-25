//! Records accepted but not yet durable.
//!
//! A commit rewrites the whole database file, so a caller that must answer fast (a search
//! registering its tracks) holds its records here and commits them right after. Every
//! read through `Store::get` and `Store::list` sees a held record like a stored one, so
//! no reader has to know the difference. A durable write or delete of a held id takes the
//! held record into account and releases it. A crash loses held records; only rebuildable
//! rows may be held.
//!
//! Order: the newer record wins, whichever commit lands last. `Store` takes its write
//! lock across reading the held records a commit writes or replaces, the commit, and
//! their release, so a commit of held records never writes a snapshot that a durable
//! write or delete has replaced meanwhile. A hold takes no lock: a record held while a
//! commit runs is newer than it and stays held (`release_if`).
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
    /// the held fields under the written ones. Returns the held record used, which the
    /// write releases once it is durable (`release_if`).
    pub(super) fn fold(&self, collection: &str, id: &str, write: &mut Value) -> Option<Value> {
        let held = self.get(collection, id)?;
        if let (Value::Object(base), Value::Object(fields)) = (&held, write) {
            for (name, value) in base {
                fields.entry(name.clone()).or_insert_with(|| value.clone());
            }
        }
        Some(held)
    }

    /// Release a record only if it is still the one written (not held again meanwhile):
    /// a record held after a write began is newer than that write and stays held.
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
#[path = "held_tests.rs"]
mod tests;
