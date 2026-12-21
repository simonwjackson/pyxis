//! Replicated values of the other account-shared library rows (D57): playlists,
//! bookmarks, shelves, account settings and match overrides. Pure functions; no store.
//!
//! - `playlist/<id>`: the title, the tracks it was created with, and every append as a
//!   command (`commandId`, the track count its author saw before it, its tracks). Appends
//!   merge as a grow-only set by command id. The order is the creation tracks, then the
//!   appends by (position, command id): a linear extension of causal order, equal on every
//!   core. A repeat inside one append, or the same track in two appends, is kept.
//! - `bookmark/<track id>`: present or absent. A present value wins over a concurrent
//!   absent one (add-wins); the earliest creation time is kept.
//! - `shelf/<id>`, `override/<pair hash>`, `settings/account`: plain registers. Concurrent
//!   different values are a listed conflict; a live value wins over a concurrent removal;
//!   the value shown is the smallest live value by bytes, equal on every core.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub const PLAYLIST_PREFIX: &str = "playlist/";
pub const BOOKMARK_PREFIX: &str = "bookmark/";
pub const SHELF_PREFIX: &str = "shelf/";
pub const OVERRIDE_PREFIX: &str = "override/";
pub const SETTINGS_KEY: &str = "settings/account";
pub const DEVICE_PREFIX: &str = "device/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Append {
    pub command_id: String,
    pub position: u64,
    pub track_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistFact {
    pub title: String,
    pub initial: Vec<String>,
    /// Sorted by (position, command id).
    pub appends: Vec<Append>,
}

impl PlaylistFact {
    pub fn order(&self) -> Vec<String> {
        let mut out = self.initial.clone();
        for append in &self.appends {
            out.extend(append.track_ids.iter().cloned());
        }
        out
    }

    pub fn append(&mut self, append: Append) {
        self.appends.retain(|a| a.command_id != append.command_id);
        self.appends.push(append);
        self.appends
            .sort_by(|a, b| (a.position, &a.command_id).cmp(&(b.position, &b.command_id)));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookmarkFact {
    /// A local re-add vouches for a projected bookmark even if its author is later cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
    pub present: bool,
    pub created_at: Option<String>,
}

/// A register value: live content, or removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "camelCase")]
pub enum Register {
    Live(serde_json::Value),
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfFact {
    pub name: String,
    pub tag_expression: serde_json::Value,
    pub sort: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverrideFact {
    pub left_id: String,
    pub right_id: String,
    pub decision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsFact {
    pub source_priority: Vec<String>,
}

/// A device identity that follows the account (D59): never a token or a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceFact {
    pub name: String,
    pub revoked_at: Option<String>,
    /// Replica origins of the cores that continued this device, sorted. One continuation
    /// per device: two are a listed conflict.
    pub continued_on: Vec<String>,
}

pub fn bytes<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("row value serializes")
}

/// The merge of concurrent values of one key, as canonical bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub value: Vec<u8>,
    pub conflict: Option<String>,
}

pub fn merge(key: &str, values: &[&[u8]]) -> Option<Merged> {
    let distinct: BTreeSet<&[u8]> = values.iter().copied().collect();
    if distinct.len() <= 1 {
        return distinct.first().map(|v| Merged {
            value: v.to_vec(),
            conflict: None,
        });
    }
    if key.starts_with(PLAYLIST_PREFIX) {
        return Some(merge_playlists(key, &distinct));
    }
    if key.starts_with(BOOKMARK_PREFIX) {
        return Some(merge_bookmarks(&distinct));
    }
    if key.starts_with(DEVICE_PREFIX) {
        return Some(merge_devices(key, &distinct));
    }
    Some(merge_registers(key, &distinct))
}

fn merge_playlists(key: &str, values: &BTreeSet<&[u8]>) -> Merged {
    let facts: Vec<PlaylistFact> = values
        .iter()
        .filter_map(|v| serde_json::from_slice(v).ok())
        .collect();
    let mut merged = facts[0].clone();
    let mut reasons = Vec::new();
    let mut appends: BTreeMap<String, Append> = BTreeMap::new();
    for fact in &facts {
        if fact.title != merged.title || fact.initial != merged.initial {
            reasons.push(format!("{key}: created with different titles or tracks"));
        }
        for append in &fact.appends {
            match appends.get(&append.command_id) {
                Some(held) if held != append => reasons.push(format!(
                    "{key}: command {} carries different tracks",
                    append.command_id
                )),
                Some(_) => {}
                None => {
                    appends.insert(append.command_id.clone(), append.clone());
                }
            }
        }
    }
    merged.appends = Vec::new();
    for append in appends.into_values() {
        merged.append(append);
    }
    reasons.dedup();
    Merged {
        value: bytes(&merged),
        conflict: (!reasons.is_empty()).then(|| reasons.join("; ")),
    }
}

fn merge_bookmarks(values: &BTreeSet<&[u8]>) -> Merged {
    let facts: Vec<BookmarkFact> = values
        .iter()
        .filter_map(|v| serde_json::from_slice(v).ok())
        .collect();
    let created = facts
        .iter()
        .filter(|f| f.present)
        .filter_map(|f| f.created_at.clone())
        .min();
    let present = facts.iter().any(|f| f.present);
    Merged {
        value: bytes(&BookmarkFact {
            confirmed_by: None,
            present,
            created_at: if present { created } else { None },
        }),
        conflict: None,
    }
}

/// Revocation wins and keeps the earliest time; continuations are a union.
fn merge_devices(key: &str, values: &BTreeSet<&[u8]>) -> Merged {
    let facts: Vec<DeviceFact> = values
        .iter()
        .filter_map(|v| serde_json::from_slice(v).ok())
        .collect();
    let mut merged = facts[0].clone();
    let mut continued: BTreeSet<String> = BTreeSet::new();
    for fact in &facts {
        merged.name = merged.name.clone().min(fact.name.clone());
        merged.revoked_at = match (&merged.revoked_at, &fact.revoked_at) {
            (Some(a), Some(b)) => Some(a.clone().min(b.clone())),
            (a, b) => a.clone().or(b.clone()),
        };
        continued.extend(fact.continued_on.iter().cloned());
    }
    merged.continued_on = continued.into_iter().collect();
    let conflict = (merged.continued_on.len() > 1 && merged.revoked_at.is_none())
        .then(|| format!("{key}: the device was continued on two cores"));
    Merged {
        value: bytes(&merged),
        conflict,
    }
}

fn merge_registers(key: &str, values: &BTreeSet<&[u8]>) -> Merged {
    let decoded: Vec<(Register, &[u8])> = values
        .iter()
        .filter_map(|v| serde_json::from_slice(v).ok().map(|r| (r, *v)))
        .collect();
    let removed = decoded.iter().any(|(r, _)| *r == Register::Removed);
    let chosen = decoded
        .iter()
        .find(|(r, _)| *r != Register::Removed)
        .or(decoded.first())
        .map(|(_, v)| v.to_vec())
        .unwrap_or_default();
    let reason = if removed && decoded.iter().any(|(r, _)| *r != Register::Removed) {
        format!("{key}: removed on one core while edited on another; the edit is kept")
    } else {
        format!("{key}: concurrent edits differ; the smallest value is shown")
    };
    Merged {
        value: chosen,
        conflict: Some(reason),
    }
}

/// Shape check for a value from any peer.
pub fn check(key: &str, value: &[u8]) -> Result<(), &'static str> {
    fn same<T: Serialize + for<'de> Deserialize<'de>>(value: &[u8]) -> Result<T, &'static str> {
        let decoded: T = serde_json::from_slice(value).map_err(|_| "row value does not decode")?;
        if bytes(&decoded) != value {
            return Err("row value is not canonical");
        }
        Ok(decoded)
    }
    let id =
        |rest: &str| !rest.is_empty() && rest.len() <= 256 && !rest.chars().any(char::is_control);
    if let Some(rest) = key.strip_prefix(PLAYLIST_PREFIX) {
        let fact: PlaylistFact = same(value)?;
        let sorted = fact
            .appends
            .windows(2)
            .all(|w| (w[0].position, &w[0].command_id) < (w[1].position, &w[1].command_id));
        if !id(rest) || !sorted || fact.order().len() > 100_000 {
            return Err("playlist value is malformed");
        }
        return Ok(());
    }
    if let Some(rest) = key.strip_prefix(BOOKMARK_PREFIX) {
        let fact: BookmarkFact = same(value)?;
        if !id(rest) || fact.present != fact.created_at.is_some() {
            return Err("bookmark value is malformed");
        }
        return Ok(());
    }
    if let Some(rest) = key.strip_prefix(DEVICE_PREFIX) {
        let fact: DeviceFact = same(value)?;
        let sorted = fact.continued_on.windows(2).all(|w| w[0] < w[1]);
        if !id(rest) || fact.name.chars().count() > 256 || !sorted || fact.continued_on.len() > 64 {
            return Err("device value is malformed");
        }
        return Ok(());
    }
    let register: Register = same(value)?;
    let live = match &register {
        Register::Live(content) => Some(content.clone()),
        Register::Removed => None,
    };
    let fits = |ok: bool| {
        if ok {
            Ok(())
        } else {
            Err("register value is malformed")
        }
    };
    if let Some(rest) = key.strip_prefix(SHELF_PREFIX) {
        return fits(
            id(rest) && live.is_none_or(|v| serde_json::from_value::<ShelfFact>(v).is_ok()),
        );
    }
    if let Some(rest) = key.strip_prefix(OVERRIDE_PREFIX) {
        return fits(
            id(rest) && live.is_none_or(|v| serde_json::from_value::<OverrideFact>(v).is_ok()),
        );
    }
    if key == SETTINGS_KEY {
        return fits(live.is_some_and(|v| serde_json::from_value::<SettingsFact>(v).is_ok()));
    }
    Err("unknown library key")
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
