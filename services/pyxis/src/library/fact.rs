//! The replicated facts of one album (D55, D56): its identity, its value and the merge
//! of concurrent values. Pure functions; no store.
//!
//! Identity: an album's federated key is derived from its upstream source reference
//! (plugin id and external id) when it has one, else from its normalized title, artist
//! and year: the rule `find_existing` already uses on one core. Two cores that add the
//! same upstream album therefore write the same key, whatever local ids they chose.
//!
//! Merge of concurrent live values: the album keeps the smallest album id; every other id
//! becomes an alias, and each aliased track maps by position to the canonical track.
//! `addedAt` is the earliest. Tags merge as an add-wins set (an observed-remove set with
//! a compact causal context), so concurrent tag edits never conflict. Other fields come
//! from the value with the canonical id; when live values disagree on them the merge
//! reports a conflict. A removal concurrent with a live value loses: the album stays and
//! the merge reports a conflict, so nothing a peer did unseen is deleted.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub const ALBUM_PREFIX: &str = "album/";
const MAX_TRACKS: usize = 1000;
const MAX_ALIASES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFact {
    pub plugin_id: String,
    pub external_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackFact {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<u32>,
    pub track_number: Option<u32>,
    /// Upstream references of the recording (plugin id, external id), sorted. A core that
    /// runs one of these plugins makes the track playable with its own credentials.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SourceFact>,
}

/// An add-wins set. Each entry is `(member, origin, counter)`; `context` holds, per
/// origin, the highest counter whose add this state has observed. A member is in the
/// merge of two states when both hold its entry, or when one holds it and the other has
/// not observed it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagSet {
    pub entries: Vec<(String, String, u64)>,
    pub context: BTreeMap<String, u64>,
}

impl TagSet {
    pub fn tags(&self) -> Vec<String> {
        let set: BTreeSet<&String> = self.entries.iter().map(|(tag, _, _)| tag).collect();
        set.into_iter().cloned().collect()
    }

    /// The state after a local edit to exactly `tags` (sorted, distinct).
    pub fn edit(&self, tags: &[String], origin: &str) -> TagSet {
        let mut next = self.clone();
        next.entries.retain(|(tag, _, _)| tags.contains(tag));
        let held: BTreeSet<String> = next.entries.iter().map(|(t, _, _)| t.clone()).collect();
        let counter = next.context.entry(origin.to_string()).or_default();
        for tag in tags.iter().filter(|tag| !held.contains(*tag)) {
            *counter += 1;
            next.entries
                .push((tag.clone(), origin.to_string(), *counter));
        }
        next.entries.sort();
        next
    }

    fn observed(&self, origin: &str, counter: u64) -> bool {
        self.context
            .get(origin)
            .is_some_and(|seen| *seen >= counter)
    }

    pub fn merge(&self, other: &TagSet) -> TagSet {
        let mine: BTreeSet<&(String, String, u64)> = self.entries.iter().collect();
        let theirs: BTreeSet<&(String, String, u64)> = other.entries.iter().collect();
        let mut entries: Vec<(String, String, u64)> = mine
            .union(&theirs)
            .filter(|entry| {
                let (_, origin, counter) = entry;
                (mine.contains(*entry) || !self.observed(origin, *counter))
                    && (theirs.contains(*entry) || !other.observed(origin, *counter))
            })
            .map(|entry| (*entry).clone())
            .collect();
        entries.sort();
        let mut context = self.context.clone();
        for (origin, counter) in &other.context {
            let slot = context.entry(origin.clone()).or_default();
            *slot = (*slot).max(*counter);
        }
        TagSet { entries, context }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlbumFact {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub added_at: String,
    pub artwork_url: Option<String>,
    pub source: Option<SourceFact>,
    pub tracks: Vec<TrackFact>,
    pub tags: TagSet,
    /// Album ids merged into this one, sorted.
    pub aliases: Vec<String>,
    /// `(old track id, canonical track id)`, sorted.
    pub track_aliases: Vec<(String, String)>,
}

// Short-lived values decoded per projection; boxing would only add noise at every match.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum AlbumValue {
    Live(AlbumFact),
    /// The album and every alias it had are removed.
    #[serde(rename_all = "camelCase")]
    Removed {
        ids: Vec<String>,
    },
}

pub fn canonical(value: &AlbumValue) -> Vec<u8> {
    serde_json::to_vec(value).expect("album value serializes")
}

/// The identity text of an album, before hashing.
pub fn identity(
    source: Option<&SourceFact>,
    normalized_title: &str,
    normalized_artist: &str,
    year: Option<u32>,
) -> String {
    match source {
        Some(s) => format!("src\0{}\0{}", s.plugin_id, s.external_id),
        None => format!(
            "meta\0{normalized_title}\0{normalized_artist}\0{}",
            year.map(|y| y.to_string()).unwrap_or_default()
        ),
    }
}

pub fn album_key(identity: &str) -> String {
    let hash = blake3::hash(format!("pyxis/library/album\0{identity}").as_bytes());
    format!("{ALBUM_PREFIX}{}", &hash.to_hex()[..32])
}

impl AlbumFact {
    pub fn key(&self) -> String {
        album_key(&identity(
            self.source.as_ref(),
            &super::albums::normalize(&self.title),
            &super::albums::normalize(&self.artist),
            self.year,
        ))
    }

    /// Every album id this fact names: its own and its aliases.
    pub fn ids(&self) -> Vec<String> {
        let mut ids = self.aliases.clone();
        ids.push(self.id.clone());
        ids.sort();
        ids.dedup();
        ids
    }

    /// The fields a conflict compares: everything but ids, aliases, addedAt and tags.
    fn content(&self) -> serde_json::Value {
        let tracks: Vec<_> = self
            .tracks
            .iter()
            .map(|t| (&t.title, &t.artist, t.duration_ms, t.track_number))
            .collect();
        serde_json::json!([
            self.title,
            self.artist,
            self.year,
            self.artwork_url,
            self.source,
            tracks
        ])
    }
}

/// Shape check for a value from any peer.
pub fn check(key: &str, value: &AlbumValue) -> Result<(), &'static str> {
    let id_ok = |id: &str| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control);
    match value {
        AlbumValue::Removed { ids } => {
            if ids.is_empty() || ids.len() > MAX_ALIASES || !ids.iter().all(|id| id_ok(id)) {
                return Err("album removal must name 1..1024 ids");
            }
            if !ids.windows(2).all(|w| w[0] < w[1]) {
                return Err("album removal ids must be sorted and distinct");
            }
            if !key.starts_with(ALBUM_PREFIX) || key.len() != ALBUM_PREFIX.len() + 32 {
                return Err("album key is malformed");
            }
        }
        AlbumValue::Live(fact) => {
            if fact.key() != key {
                return Err("album key is not the album's identity");
            }
            if !id_ok(&fact.id) || fact.title.trim().is_empty() || fact.artist.trim().is_empty() {
                return Err("album needs an id, a title and an artist");
            }
            let sources_ok =
                |t: &TrackFact| t.sources.len() <= 16 && t.sources.windows(2).all(|w| w[0] < w[1]);
            if fact.tracks.len() > MAX_TRACKS
                || !fact.tracks.iter().all(|t| id_ok(&t.id) && sources_ok(t))
            {
                return Err("album tracks are malformed");
            }
            if fact.aliases.len() > MAX_ALIASES
                || fact.track_aliases.len() > MAX_ALIASES * 4
                || !fact.aliases.windows(2).all(|w| w[0] < w[1])
                || !fact.track_aliases.windows(2).all(|w| w[0] < w[1])
                || fact.aliases.contains(&fact.id)
            {
                return Err("album aliases are malformed");
            }
            let tags = fact.tags.tags();
            if tags.len() > 64
                || !fact.tags.entries.windows(2).all(|w| w[0] < w[1])
                || tags.iter().any(|tag| {
                    crate::rpc::contract::tag_expression::normalize_tag(tag).as_ref() != Some(tag)
                })
                || fact
                    .tags
                    .entries
                    .iter()
                    .any(|(_, origin, counter)| !fact.tags.observed(origin, *counter))
            {
                return Err("album tags are malformed");
            }
        }
    }
    Ok(())
}

/// The merge of concurrent values of one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    pub value: AlbumValue,
    pub conflict: Option<String>,
}

/// Deterministic: equal inputs in any order give equal bytes on every core.
pub fn merge(values: &[AlbumValue]) -> Option<Merged> {
    let mut live: Vec<&AlbumFact> = Vec::new();
    let mut removed: BTreeSet<String> = BTreeSet::new();
    for value in values {
        match value {
            AlbumValue::Live(fact) => live.push(fact),
            AlbumValue::Removed { ids } => removed.extend(ids.iter().cloned()),
        }
    }
    if live.is_empty() {
        if removed.is_empty() {
            return None;
        }
        return Some(Merged {
            value: AlbumValue::Removed {
                ids: removed.into_iter().collect(),
            },
            conflict: None,
        });
    }
    // The canonical value: the smallest album id, then the smallest bytes.
    live.sort_by(|a, b| {
        a.id.cmp(&b.id)
            .then_with(|| canonical_fact(a).cmp(&canonical_fact(b)))
    });
    let base = live[0];
    let mut merged = base.clone();
    let mut aliases: BTreeSet<String> = BTreeSet::new();
    let mut track_aliases: BTreeMap<String, String> = BTreeMap::new();
    for fact in &live {
        merged.tags = merged.tags.merge(&fact.tags);
        if fact.added_at < merged.added_at {
            merged.added_at = fact.added_at.clone();
        }
        aliases.extend(fact.ids());
        track_aliases.extend(fact.track_aliases.iter().cloned());
        for (old, new) in fact.tracks.iter().zip(&base.tracks) {
            if old.id != new.id {
                track_aliases.insert(old.id.clone(), new.id.clone());
            }
        }
        for (merged_track, other) in merged.tracks.iter_mut().zip(&fact.tracks) {
            merged_track.sources.extend(other.sources.iter().cloned());
            merged_track.sources.sort();
            merged_track.sources.dedup();
            merged_track.sources.truncate(16);
        }
    }
    aliases.extend(removed.iter().cloned());
    aliases.remove(&merged.id);
    let canonical_tracks: BTreeSet<&String> = merged.tracks.iter().map(|t| &t.id).collect();
    track_aliases.retain(|old, _| !canonical_tracks.contains(old));
    merged.aliases = aliases.into_iter().collect();
    merged.track_aliases = track_aliases.into_iter().collect();
    let mut reasons = Vec::new();
    if live.iter().any(|f| f.content() != base.content()) {
        reasons.push(format!(
            "album {}: concurrent edits disagree on its facts; the value with the smallest id is shown",
            merged.id
        ));
    }
    if !removed.is_empty() {
        reasons.push(format!(
            "album {}: removed on one core while edited on another; the album is kept",
            merged.id
        ));
    }
    Some(Merged {
        value: AlbumValue::Live(merged),
        conflict: (!reasons.is_empty()).then(|| reasons.join("; ")),
    })
}

fn canonical_fact(fact: &AlbumFact) -> Vec<u8> {
    serde_json::to_vec(fact).expect("album fact serializes")
}

#[cfg(test)]
#[path = "fact_tests.rs"]
mod tests;
