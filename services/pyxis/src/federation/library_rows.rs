//! Playlists, bookmarks, shelves, account settings and match overrides in the library
//! domain (D57). The values and merges live in `library::rows`; the rows each one writes
//! live with the module that owns the collection.

use std::collections::BTreeSet;

use crate::accounts::continuation as devices;
use crate::accounts::settings as account_settings;
use crate::db::store::{AccountId, StoreError};
use crate::library::fact::ALBUM_PREFIX;
use crate::library::rows::{
    self, PlaylistFact, BOOKMARK_PREFIX, DEVICE_PREFIX, OVERRIDE_PREFIX, PLAYLIST_PREFIX,
    SETTINGS_KEY, SHELF_PREFIX,
};
use crate::matching::overrides;

use super::domain::{DomainError, Head, Projection, Version};
use super::library_domain::{versions_text, LibraryDomain};

pub(super) fn is_library_key(key: &str) -> bool {
    [
        ALBUM_PREFIX,
        PLAYLIST_PREFIX,
        BOOKMARK_PREFIX,
        SHELF_PREFIX,
        OVERRIDE_PREFIX,
        DEVICE_PREFIX,
    ]
    .iter()
    .any(|prefix| key.starts_with(prefix))
        || key == SETTINGS_KEY
}

/// How a listing names a row key to a person (D108). Every row key names its ids except a
/// match override's, a hash of the pair: name the pair from its value.
fn row_label(key: &str, value: &[u8]) -> String {
    if !key.starts_with(OVERRIDE_PREFIX) {
        return key.to_string();
    }
    match serde_json::from_slice::<rows::Register>(value) {
        Ok(rows::Register::Live(content)) => {
            match serde_json::from_value::<rows::OverrideFact>(content) {
                Ok(fact) => format!("override {} / {} ({key})", fact.left_id, fact.right_id),
                Err(_) => key.to_string(),
            }
        }
        _ => key.to_string(),
    }
}

fn failure(error: impl std::fmt::Display) -> DomainError {
    DomainError::new(error.to_string())
}

/// The chosen alternative. A playlist keeps every append the other heads hold, so a
/// resolve never drops a track another core appended.
pub(super) fn resolve_row(key: &str, heads: &[Head], chosen: &Head) -> Vec<u8> {
    if !key.starts_with(PLAYLIST_PREFIX) {
        return chosen.value.clone();
    }
    let Ok(mut fact) = serde_json::from_slice::<PlaylistFact>(&chosen.value) else {
        return chosen.value.clone();
    };
    let held: BTreeSet<String> = fact.appends.iter().map(|a| a.command_id.clone()).collect();
    for head in heads {
        if let Ok(other) = serde_json::from_slice::<PlaylistFact>(&head.value) {
            for append in other.appends {
                if !held.contains(&append.command_id) {
                    fact.append(append);
                }
            }
        }
    }
    rows::bytes(&fact)
}

impl LibraryDomain {
    fn local_row(&self, account: &AccountId, key: &str) -> Result<Option<Vec<u8>>, DomainError> {
        let store = self.library().store();
        if key == SETTINGS_KEY {
            return account_settings::local_value(store, account).map_err(failure);
        }
        if key.starts_with(DEVICE_PREFIX) {
            return Ok(devices::local_values(store, account)
                .map_err(failure)?
                .into_iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v));
        }
        if key.starts_with(OVERRIDE_PREFIX) {
            return Ok(overrides::local_values(store, account)
                .map_err(failure)?
                .into_iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v));
        }
        self.library()
            .local_row_value(account, key)
            .map_err(failure)
    }

    /// Rows held before this core replicated anything: their first export.
    pub(super) fn unreplicated_rows(
        &self,
        account: &AccountId,
    ) -> Result<Vec<(String, Vec<u8>)>, DomainError> {
        let library = self.library();
        let replica = library.replica();
        let mut out = library.unreplicated_rows(account).map_err(failure)?;
        let mut others = overrides::local_values(library.store(), account).map_err(failure)?;
        others.extend(devices::local_values(library.store(), account).map_err(failure)?);
        if let Some(value) =
            account_settings::local_value(library.store(), account).map_err(failure)?
        {
            others.push((SETTINGS_KEY.to_string(), value));
        }
        for (key, value) in others {
            if replica.pending(account, &key).map_err(failure)?.is_none()
                && replica.basis(account, &key).map_err(failure)?.is_none()
            {
                out.push((key, value));
            }
        }
        out.sort();
        Ok(out)
    }

    pub(super) fn project_row(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        let library = self.library();
        let _library = library.mutation();
        let replica = library.replica();
        let _replica = replica.lock();
        let local = self.local_row(account, key)?.is_some();
        let Some(mut deletes) = self.hold(account, key, heads, local)? else {
            return Ok(Projection::Unchanged);
        };
        let values: Vec<&[u8]> = heads.iter().map(|h| h.value.as_slice()).collect();
        let Some(merged) = rows::merge(key, &values) else {
            library.commit_deletes(account, &deletes).map_err(failure)?;
            return Ok(Projection::Unchanged);
        };
        let versions: Vec<Version> = heads.iter().map(|h| h.version.clone()).collect();
        let versions = versions_text(&versions);
        let unchanged = replica
            .basis(account, key)
            .map_err(failure)?
            .is_some_and(|b| b.value == merged.value && b.versions == versions);
        let mut writes = Vec::new();
        if !unchanged {
            writes.push(
                replica
                    .basis_write(account, key, &versions, &merged.value)
                    .map_err(failure)?,
            );
            let store = library.store();
            if key == SETTINGS_KEY {
                writes.extend(
                    account_settings::projected_write(store, account, &merged.value)
                        .map_err(failure)?,
                );
            } else if key.starts_with(DEVICE_PREFIX) {
                deletes.extend(
                    devices::projected_deletes(store, account, key, &merged.value)
                        .map_err(failure)?,
                );
            } else if key.starts_with(OVERRIDE_PREFIX) {
                let (more, gone) =
                    overrides::projected(store, account, &merged.value).map_err(failure)?;
                writes.extend(more);
                deletes.extend(gone);
            } else {
                let rows = library
                    .row_writes(account, key, &merged.value)
                    .map_err(failure)?;
                writes.extend(rows.writes);
                deletes.extend(rows.deletes);
            }
        }
        match library.store().apply(account, &writes, &deletes) {
            Ok(()) => {}
            Err(StoreError::Engine(message)) if message.contains("scope-collision") => {
                return Ok(Projection::Conflict(format!(
                    "{}: an id is already used by another local account",
                    row_label(key, &merged.value)
                )))
            }
            Err(error) => return Err(failure(error)),
        }
        Ok(match merged.conflict {
            Some(reason) => Projection::Conflict(reason),
            None if unchanged => Projection::Unchanged,
            None => Projection::Applied,
        })
    }
}
