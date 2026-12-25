//! The library as a replicated domain (D54–D56).
//!
//! Keys: `album/<identity hash>` (one register per upstream album, see `library::fact`).
//! Values: canonical JSON of `AlbumValue`.
//!
//! Export: every pending row, exactly as the edit captured it, as `Supersedes(basis)`;
//! and, once, every album this core held before it replicated anything, with an empty
//! basis. Projection of a key with a pending row never touches local rows: an own head
//! with the pending value settles the row; an own head whose value is in the pending
//! chain is folded into its basis (an own earlier edit, never a peer's equal value).
//! Without a pending row, the heads merge deterministically and the rows and basis row
//! are written in one commit.

use std::collections::{BTreeMap, BTreeSet};

use crate::db::store::AccountId;
use crate::library::fact::{self, AlbumValue, ALBUM_PREFIX};
use crate::library::replicated::{decode, AlbumProjection};
use crate::library::rows;
use crate::library::{Library, LibraryError};

use super::library_rows::{is_library_key, resolve_row};
use crate::replica::{value_hash, Replica};

use super::domain::{
    alternative_id, carries, Basis, Domain, DomainError, Export, Head, NodeId, Projection, Version,
};

pub const DOMAIN: &str = "library";

pub struct LibraryDomain {
    library: Library,
    me: NodeId,
    events: std::sync::Arc<dyn LibraryEvents>,
}

/// Where an album change that projection committed goes: the realtime layer publishes it
/// as a local write of the same album would (`library.album.state`,
/// `library.album.removed`), to the subscribers of that local account only (D91).
pub trait LibraryEvents: Send + Sync + 'static {
    fn album_changed(&self, account: &AccountId, album_id: &str);
    fn album_removed(&self, account: &AccountId, album_id: &str);
}

/// No listener (tests, and cores without a realtime layer).
pub struct NoLibraryEvents;

impl LibraryEvents for NoLibraryEvents {
    fn album_changed(&self, _: &AccountId, _: &str) {}
    fn album_removed(&self, _: &AccountId, _: &str) {}
}

/// An album id a committed projection changed.
enum Change {
    Changed(String),
    Removed(String),
}

fn failure(error: impl std::fmt::Display) -> DomainError {
    DomainError::new(error.to_string())
}

/// Opaque versions as the replica rows hold them: sorted, distinct, JSON.
pub(crate) fn versions_text(versions: &[Version]) -> String {
    let set: BTreeSet<&Version> = versions.iter().collect();
    serde_json::to_string(&set.into_iter().collect::<Vec<_>>()).expect("versions serialize")
}

pub(crate) fn parse_versions(text: &str) -> Result<Vec<Version>, DomainError> {
    serde_json::from_str(text).map_err(|_| DomainError::new("stored basis does not decode"))
}

impl LibraryDomain {
    pub fn new(library: Library, me: NodeId) -> Self {
        LibraryDomain {
            library,
            me,
            events: std::sync::Arc::new(NoLibraryEvents),
        }
    }

    /// Publish committed album changes to `events`.
    pub fn with_events(mut self, events: std::sync::Arc<dyn LibraryEvents>) -> Self {
        self.events = events;
        self
    }

    pub(super) fn library(&self) -> &Library {
        &self.library
    }

    /// The pending-row rule shared by every library key (D54). `None`: hold the key, do
    /// not touch rows (an unexported local edit, or a local row never exported). `Some`:
    /// merge, and commit these deletes (a settled pending row) with the projection.
    /// Call with the library mutation and replica locks held.
    pub(super) fn hold(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
        local_row: bool,
    ) -> Result<Option<Vec<(String, String)>>, DomainError> {
        let replica = self.library.replica();
        let Some(pending) = replica.pending(account, key).map_err(failure)? else {
            // A row from before federation is held only until its first export exists as
            // this node's head; from then on its key merges like any other (D92). Held for
            // good, a peer's edit of it never reached this core.
            if local_row
                && replica.basis(account, key).map_err(failure)?.is_none()
                && !heads.iter().any(|h| h.author == self.me)
            {
                return Ok(None);
            }
            return Ok(Some(Vec::new()));
        };
        let own: Vec<&Head> = heads.iter().filter(|h| h.author == self.me).collect();
        let wanted = value_hash(&pending.value);
        if own.iter().any(|h| value_hash(&h.value) == wanted) {
            return Ok(Some(vec![Replica::pending_delete(account, key)]));
        }
        let mut basis = parse_versions(&pending.basis)?;
        // A peer's head that carries this edit (the same value on a version covering its
        // whole basis) settles it: the engine writes no record for an edit such a head
        // carries, so no head of this node would ever settle it (`domain::carries`).
        if heads
            .iter()
            .any(|h| carries(&h.version, &h.value, &pending.value, &basis))
        {
            return Ok(Some(vec![Replica::pending_delete(account, key)]));
        }
        // Fold only heads this node wrote whose value is an earlier value of this run.
        let before = basis.len();
        for head in own
            .iter()
            .filter(|h| pending.chain.contains(&value_hash(&h.value)))
        {
            if !basis.contains(&head.version) {
                basis.push(head.version.clone());
            }
        }
        if basis.len() != before {
            let write = replica
                .pending_write(
                    account,
                    key,
                    &versions_text(&basis),
                    &pending.value,
                    pending.chain,
                    "federation",
                )
                .map_err(failure)?;
            self.library
                .commit_writes(account, &[write])
                .map_err(failure)?;
        }
        Ok(None)
    }

    /// Project one album key, then publish what changed once the locks are released.
    fn project_album(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
        keys: &BTreeMap<String, Vec<String>>,
    ) -> Result<Projection, DomainError> {
        let mut changes = Vec::new();
        let projection = self.project_album_locked(account, key, heads, keys, &mut changes)?;
        for change in changes {
            match change {
                Change::Changed(id) => self.events.album_changed(account, &id),
                Change::Removed(id) => self.events.album_removed(account, &id),
            }
        }
        Ok(projection)
    }

    fn project_album_locked(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
        keys: &BTreeMap<String, Vec<String>>,
        changes: &mut Vec<Change>,
    ) -> Result<Projection, DomainError> {
        let _library = self.library.mutation();
        let _replica = self.library.replica().lock();
        let Some(settle) = self.hold(account, key, heads, keys.contains_key(key))? else {
            return Ok(Projection::Unchanged);
        };
        let values: Vec<AlbumValue> = heads.iter().filter_map(|h| decode(&h.value)).collect();
        let Some(merged) = fact::merge(&values) else {
            self.library
                .commit_deletes(account, &settle)
                .map_err(failure)?;
            return Ok(Projection::Unchanged);
        };
        let versions: Vec<Version> = heads.iter().map(|h| h.version.clone()).collect();
        let local = keys.get(key).cloned().unwrap_or_default();
        let outcome = self
            .library
            .apply_album_locked(
                account,
                key,
                &merged.value,
                &versions_text(&versions),
                &local,
                &settle,
            )
            .map_err(failure)?;
        if outcome == AlbumProjection::Applied {
            match &merged.value {
                AlbumValue::Live(fact) => {
                    changes.push(Change::Changed(fact.id.clone()));
                    // The local ids this key held before: aliases of the canonical id now.
                    for id in local.iter().filter(|id| **id != fact.id) {
                        changes.push(Change::Removed(id.clone()));
                    }
                }
                AlbumValue::Removed { ids } => {
                    let gone: BTreeSet<&String> = ids.iter().chain(local.iter()).collect();
                    changes.extend(gone.into_iter().map(|id| Change::Removed(id.clone())));
                }
            }
        }
        // Also when the rows were unchanged: a plugin installed since then plays them now.
        if let (AlbumValue::Live(fact), false) =
            (&merged.value, outcome == AlbumProjection::Collision)
        {
            if let Err(error) = self.library.ensure_replicated_candidates(account, fact) {
                tracing::warn!(%key, %error, "replicated tracks got no local candidates");
            }
        }
        Ok(match (outcome, merged.conflict) {
            (AlbumProjection::Collision, _) => Projection::Conflict(format!(
                "{}: an album or track id is already used by another local account",
                album_label(key, &merged.value)
            )),
            (_, Some(reason)) => Projection::Conflict(reason),
            (AlbumProjection::Applied, None) => Projection::Applied,
            (AlbumProjection::Unchanged, None) => Projection::Unchanged,
        })
    }
}

/// How a listing names an album key to a person (D108): its key is a hash of the source
/// reference, which says nothing. A live value names the title, artist and album id; a
/// removal names the ids it removes.
pub(super) fn album_label(key: &str, value: &AlbumValue) -> String {
    match value {
        AlbumValue::Live(fact) => format!(
            "album '{}' by {} ({}, {key})",
            fact.title, fact.artist, fact.id
        ),
        AlbumValue::Removed { ids } => format!("removed album {} ({key})", ids.join(", ")),
    }
}

impl Domain for LibraryDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn membership(&self, account: &AccountId, _removed: &[NodeId]) {
        self.library.replica().bind(account);
    }

    fn export(
        &self,
        account: &AccountId,
        _members: &[super::NodeId],
    ) -> Result<Vec<Export>, DomainError> {
        let mut out = Vec::new();
        for pending in self
            .library
            .replica()
            .all_pending(account)
            .map_err(failure)?
        {
            if !is_library_key(&pending.key) {
                continue;
            }
            out.push(Export {
                key: pending.key,
                value: pending.value,
                basis: Basis::Supersedes(parse_versions(&pending.basis)?),
            });
        }
        let mut first = self.library.unreplicated_albums(account).map_err(failure)?;
        first.extend(self.unreplicated_rows(account)?);
        for (key, value) in first {
            out.push(Export {
                key,
                value,
                basis: Basis::Supersedes(Vec::new()),
            });
        }
        Ok(out)
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        if !key.starts_with(ALBUM_PREFIX) {
            return rows::check(key, value).map_err(DomainError::new);
        }
        let decoded =
            decode(value).ok_or_else(|| DomainError::new("album value does not decode"))?;
        if fact::canonical(&decoded) != value {
            return Err(DomainError::new("album value is not canonical"));
        }
        fact::check(key, &decoded).map_err(DomainError::new)
    }

    fn project(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        self.project_batch(account, &[(key.to_string(), heads.to_vec())])
            .remove(0)
    }

    fn project_batch(
        &self,
        account: &AccountId,
        items: &[(String, Vec<Head>)],
    ) -> Vec<Result<Projection, DomainError>> {
        let keys = match self.library.album_keys(account) {
            Ok(keys) => keys,
            Err(error) => return items.iter().map(|_| Err(failure(&error))).collect(),
        };
        items
            .iter()
            .map(|(key, heads)| {
                if key.starts_with(ALBUM_PREFIX) {
                    self.project_album(account, key, heads, &keys)
                } else {
                    self.project_row(account, key, heads)
                }
            })
            .collect()
    }

    fn resolve(
        &self,
        _account: &AccountId,
        key: &str,
        heads: &[Head],
        choice: &str,
    ) -> Result<Vec<u8>, DomainError> {
        let chosen = heads
            .iter()
            .find(|h| alternative_id(&h.value) == choice)
            .ok_or_else(|| DomainError::new("no such alternative"))?;
        if key.starts_with(ALBUM_PREFIX) {
            resolve_album(heads, chosen)
        } else {
            Ok(resolve_row(key, heads, chosen))
        }
    }
}

/// Choosing a removal removes the album; choosing a live value keeps its facts and the
/// merged tags and aliases of every head.
fn resolve_album(heads: &[Head], chosen: &Head) -> Result<Vec<u8>, DomainError> {
    let values: Vec<AlbumValue> = heads.iter().filter_map(|h| decode(&h.value)).collect();
    let picked = decode(&chosen.value).ok_or_else(|| DomainError::new("value does not decode"))?;
    let merged = fact::merge(&values).ok_or_else(|| DomainError::new("nothing to resolve"))?;
    let value = match (picked, merged.value) {
        (AlbumValue::Removed { .. }, AlbumValue::Live(all)) => {
            AlbumValue::Removed { ids: all.ids() }
        }
        (removed @ AlbumValue::Removed { .. }, _) => removed,
        (AlbumValue::Live(chosen), AlbumValue::Live(mut all)) => {
            all.title = chosen.title;
            all.artist = chosen.artist;
            all.year = chosen.year;
            all.artwork_url = chosen.artwork_url;
            all.source = chosen.source;
            if all.tracks.len() == chosen.tracks.len() {
                for (kept, picked) in all.tracks.iter_mut().zip(chosen.tracks) {
                    *kept = fact::TrackFact {
                        id: kept.id.clone(),
                        ..picked
                    };
                }
            } else {
                let ids: BTreeSet<String> = chosen.tracks.iter().map(|t| t.id.clone()).collect();
                all.track_aliases.retain(|(old, _)| !ids.contains(old));
                all.tracks = chosen.tracks;
            }
            AlbumValue::Live(all)
        }
        (AlbumValue::Live(fact), AlbumValue::Removed { .. }) => AlbumValue::Live(fact),
    };
    Ok(fact::canonical(&value))
}

impl From<LibraryError> for DomainError {
    fn from(error: LibraryError) -> Self {
        failure(error)
    }
}

#[cfg(test)]
#[path = "library_domain_tests.rs"]
mod tests;
