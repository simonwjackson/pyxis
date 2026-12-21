//! Canonical ids through the library's tombstones (D55, D82).
//!
//! The one place that maps an album or track id that a merge retired to the live id that
//! replaced it: follow the successors of `libraryRetired` rows. The library writes the
//! tombstones and resolves `get_track` through here; the media store and the media mirror
//! read through here too, so a media file, a candidate or a peer's signed manifest that
//! names an old track id lands on the canonical track. It sits in `db`, below both,
//! because the library already depends on media.

use std::collections::BTreeMap;

use serde::Deserialize;

use super::schema;
use super::store::{AccountId, Store, StoreError};

/// A chain of merges longer than this is treated as broken: no successor.
const MAX_HOPS: usize = 8;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tombstone {
    id: String,
    kind: String,
    #[serde(default)]
    successor: Option<String>,
}

/// The live id a retired id resolves to, if it was merged into one. `None` for an id that
/// is live, removed without a successor, or in a broken chain.
pub fn successor(
    store: &Store,
    account: &AccountId,
    id: &str,
) -> Result<Option<String>, StoreError> {
    let mut current = id.to_string();
    for _ in 0..MAX_HOPS {
        let Some(row) = store.get::<Tombstone>(schema::LIBRARY_RETIRED, account, &current)? else {
            return Ok((current != id).then_some(current));
        };
        match row.successor {
            Some(next) => current = next,
            None => return Ok(None),
        }
    }
    Ok(None)
}

/// The canonical id of `id`: its successor when a merge retired it, else `id` itself.
pub fn canonical(store: &Store, account: &AccountId, id: &str) -> Result<String, StoreError> {
    Ok(successor(store, account, id)?.unwrap_or_else(|| id.to_string()))
}

/// Every retired track id of the account that resolves to a live successor, mapped to
/// that successor. For callers that map many ids at once (a mirror plan).
pub fn track_aliases(
    store: &Store,
    account: &AccountId,
) -> Result<BTreeMap<String, String>, StoreError> {
    let rows = store.list::<Tombstone>(schema::LIBRARY_RETIRED, account)?;
    let next: BTreeMap<&str, &str> = rows
        .iter()
        .filter(|r| r.kind == "track")
        .filter_map(|r| r.successor.as_deref().map(|s| (r.id.as_str(), s)))
        .collect();
    let retired: std::collections::BTreeSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let mut aliases = BTreeMap::new();
    for start in next.keys() {
        let mut current = *start;
        let mut hops = 0;
        while let Some(&following) = next.get(current) {
            current = following;
            hops += 1;
            if hops > MAX_HOPS {
                break;
            }
        }
        // As `successor`: a chain that ends on a removed id resolves to nothing.
        if hops <= MAX_HOPS && current != *start && !retired.contains(current) {
            aliases.insert(start.to_string(), current.to_string());
        }
    }
    Ok(aliases)
}

/// `id` through `aliases` (from [`track_aliases`]).
pub fn mapped<'a>(aliases: &'a BTreeMap<String, String>, id: &'a str) -> &'a str {
    aliases.get(id).map_or(id, String::as_str)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn retire(store: &Store, account: &AccountId, kind: &str, id: &str, successor: Option<&str>) {
        let mut row = json!({
            "kind": kind,
            "retiredAt": "2026-12-20T00:00:00Z",
            "revision": 1,
            "updatedBy": "test",
            "updatedAt": "2026-12-20T00:00:00Z",
        });
        if let Some(successor) = successor {
            row["successor"] = json!(successor);
        }
        store
            .put(schema::LIBRARY_RETIRED, account, id, &row)
            .unwrap();
    }

    #[test]
    fn a_retired_track_maps_to_the_end_of_its_chain_and_a_removal_to_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let account = AccountId::new("default");
        retire(&store, &account, "track", "b-2", Some("c-2"));
        retire(&store, &account, "track", "c-2", Some("a-2"));
        retire(&store, &account, "track", "gone", None);
        retire(&store, &account, "track", "to-gone", Some("gone"));
        retire(&store, &account, "album", "album-b", Some("album-a"));

        assert_eq!(canonical(&store, &account, "b-2").unwrap(), "a-2");
        assert_eq!(canonical(&store, &account, "a-2").unwrap(), "a-2");
        assert_eq!(successor(&store, &account, "to-gone").unwrap(), None);
        let aliases = track_aliases(&store, &account).unwrap();
        assert_eq!(
            aliases,
            BTreeMap::from([
                ("b-2".to_string(), "a-2".to_string()),
                ("c-2".to_string(), "a-2".to_string()),
            ])
        );
        assert_eq!(mapped(&aliases, "b-2"), "a-2");
        assert_eq!(mapped(&aliases, "live"), "live");
    }
}
