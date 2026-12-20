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
use crate::library::{Library, LibraryError};
use crate::replica::value_hash;

use super::domain::{
    alternative_id, Basis, Domain, DomainError, Export, Head, NodeId, Projection, Version,
};

pub const DOMAIN: &str = "library";

pub struct LibraryDomain {
    library: Library,
    me: NodeId,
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
        LibraryDomain { library, me }
    }

    fn project_album(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
        keys: &BTreeMap<String, Vec<String>>,
    ) -> Result<Projection, DomainError> {
        let _library = self.library.mutation();
        let replica = self.library.replica();
        let _replica = replica.lock();
        let mut settle = Vec::new();
        if let Some(pending) = replica.pending(account, key).map_err(failure)? {
            let own: Vec<&Head> = heads.iter().filter(|h| h.author == self.me).collect();
            let wanted = value_hash(&pending.value);
            if own.iter().any(|h| value_hash(&h.value) == wanted) {
                settle.push(crate::replica::Replica::pending_delete(account, key));
            } else {
                let mut basis = parse_versions(&pending.basis)?;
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
                // The local edit is exported first; its projection merges.
                return Ok(Projection::Unchanged);
            }
        } else if replica.basis(account, key).map_err(failure)?.is_none() && keys.contains_key(key)
        {
            // A local album that was never exported: export it before merging.
            return Ok(Projection::Unchanged);
        }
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
        Ok(match (outcome, merged.conflict) {
            (AlbumProjection::Collision, _) => Projection::Conflict(format!(
                "{key}: an album or track id is already used by another local account"
            )),
            (_, Some(reason)) => Projection::Conflict(reason),
            (AlbumProjection::Applied, None) => Projection::Applied,
            (AlbumProjection::Unchanged, None) => Projection::Unchanged,
        })
    }
}

impl Domain for LibraryDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(&self, account: &AccountId) -> Result<Vec<Export>, DomainError> {
        let mut out = Vec::new();
        for pending in self
            .library
            .replica()
            .all_pending(account)
            .map_err(failure)?
        {
            if !pending.key.starts_with(ALBUM_PREFIX) {
                continue;
            }
            out.push(Export {
                key: pending.key,
                value: pending.value,
                basis: Basis::Supersedes(parse_versions(&pending.basis)?),
            });
        }
        for (key, value) in self.library.unreplicated_albums(account).map_err(failure)? {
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
            return Err(DomainError::new("unknown library key"));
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
        let keys = self.library.album_keys(account).map_err(failure)?;
        self.project_album(account, key, heads, &keys)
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
            .map(|(key, heads)| self.project_album(account, key, heads, &keys))
            .collect()
    }

    /// Choosing a removal removes the album; choosing a live value keeps its facts and
    /// the merged tags and aliases of every head.
    fn resolve(
        &self,
        _account: &AccountId,
        _key: &str,
        heads: &[Head],
        choice: &str,
    ) -> Result<Vec<u8>, DomainError> {
        let chosen = heads
            .iter()
            .find(|h| alternative_id(&h.value) == choice)
            .ok_or_else(|| DomainError::new("no such alternative"))?;
        let values: Vec<AlbumValue> = heads.iter().filter_map(|h| decode(&h.value)).collect();
        let picked =
            decode(&chosen.value).ok_or_else(|| DomainError::new("value does not decode"))?;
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
                    let ids: BTreeSet<String> =
                        chosen.tracks.iter().map(|t| t.id.clone()).collect();
                    all.track_aliases.retain(|(old, _)| !ids.contains(old));
                    all.tracks = chosen.tracks;
                }
                AlbumValue::Live(all)
            }
            (AlbumValue::Live(fact), AlbumValue::Removed { .. }) => AlbumValue::Live(fact),
        };
        Ok(fact::canonical(&value))
    }
}

impl From<LibraryError> for DomainError {
    fn from(error: LibraryError) -> Self {
        failure(error)
    }
}

#[cfg(test)]
#[path = "library_domain_tests.rs"]
mod tests;
