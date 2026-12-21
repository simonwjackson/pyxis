//! Capture and projection of playlists, bookmarks and shelves (D57). The values and
//! their merges live in `rows`; this module maps them to and from local rows.

use serde_json::Value;

use super::rows::{
    self, Append, BookmarkFact, PlaylistFact, Register, ShelfFact, BOOKMARK_PREFIX,
    PLAYLIST_PREFIX, SHELF_PREFIX,
};
use super::shelves::{shelf_key, shelf_value, ShelfRecord};
use super::{
    bookmark_id, now, playlist_key, playlist_receipt_id, BookmarkRecord, Library, LibraryError,
    PlaylistCommandReceipt, PlaylistRecord,
};
use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreWrite};

/// The rows one merged value projects to.
#[derive(Default)]
pub struct RowWrites {
    pub writes: Vec<StoreWrite>,
    pub deletes: Vec<(String, String)>,
}

impl Library {
    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// The pending row for an edit of `key`. Call under the replica lock until the commit.
    pub(crate) fn capture_row(
        &self,
        account: &AccountId,
        key: &str,
        value: &[u8],
        updated_by: &str,
    ) -> Result<Option<StoreWrite>, LibraryError> {
        Ok(self.replica.capture(account, key, value, updated_by)?)
    }

    pub(crate) fn capture_bookmark(
        &self,
        account: &AccountId,
        track_id: &str,
        created_at: Option<String>,
        confirmed_by: Option<String>,
        updated_by: &str,
    ) -> Result<Option<StoreWrite>, LibraryError> {
        let fact = BookmarkFact {
            confirmed_by,
            present: created_at.is_some(),
            created_at,
        };
        self.capture_row(
            account,
            &format!("{BOOKMARK_PREFIX}{track_id}"),
            &rows::bytes(&fact),
            updated_by,
        )
    }

    /// The playlist's value before an append: the base, else the row as it stands.
    pub(super) fn playlist_base(
        &self,
        account: &AccountId,
        record: &PlaylistRecord,
    ) -> Result<PlaylistFact, LibraryError> {
        let key = playlist_key(&record.id);
        if let Some(base) = self.replica.base(account, &key)? {
            if let Ok(fact) = serde_json::from_slice::<PlaylistFact>(&base) {
                return Ok(fact);
            }
        }
        Ok(PlaylistFact {
            title: record.title.clone(),
            initial: record.track_ids.clone(),
            appends: Vec::new(),
        })
    }

    /// The value the local rows hold for `key`, if any row exists.
    pub fn local_row_value(
        &self,
        account: &AccountId,
        key: &str,
    ) -> Result<Option<Vec<u8>>, LibraryError> {
        if let Some(id) = key.strip_prefix(PLAYLIST_PREFIX) {
            return Ok(self
                .store
                .get::<PlaylistRecord>(schema::PLAYLISTS, account, id)?
                .map(|r| {
                    rows::bytes(&PlaylistFact {
                        title: r.title,
                        initial: r.track_ids,
                        appends: vec![],
                    })
                }));
        }
        if let Some(track) = key.strip_prefix(BOOKMARK_PREFIX) {
            return Ok(self
                .store
                .get::<BookmarkRecord>(schema::BOOKMARKS, account, &bookmark_id(account, track))?
                .map(|r| {
                    rows::bytes(&BookmarkFact {
                        confirmed_by: None,
                        present: true,
                        created_at: Some(r.created_at),
                    })
                }));
        }
        if let Some(id) = key.strip_prefix(SHELF_PREFIX) {
            return Ok(self
                .store
                .get::<ShelfRecord>(schema::SHELVES, account, id)?
                .map(|r| shelf_value(&r)));
        }
        Ok(None)
    }

    /// Playlists, bookmarks and shelves this core holds but never replicated or edited
    /// since: their first export.
    pub fn unreplicated_rows(
        &self,
        account: &AccountId,
    ) -> Result<Vec<(String, Vec<u8>)>, LibraryError> {
        let mut keys: Vec<String> = Vec::new();
        keys.extend(
            self.store
                .list::<PlaylistRecord>(schema::PLAYLISTS, account)?
                .into_iter()
                .map(|r| playlist_key(&r.id)),
        );
        keys.extend(
            self.store
                .list::<BookmarkRecord>(schema::BOOKMARKS, account)?
                .into_iter()
                .map(|r| format!("{BOOKMARK_PREFIX}{}", r.track_id)),
        );
        keys.extend(
            self.store
                .list::<ShelfRecord>(schema::SHELVES, account)?
                .into_iter()
                .map(|r| shelf_key(&r.id)),
        );
        let mut out = Vec::new();
        for key in keys {
            if self.replica.pending(account, &key)?.is_some()
                || self.replica.basis(account, &key)?.is_some()
            {
                continue;
            }
            if let Some(value) = self.local_row_value(account, &key)? {
                out.push((key, value));
            }
        }
        out.sort();
        Ok(out)
    }

    /// The rows of one merged playlist, bookmark or shelf value.
    pub(crate) fn row_writes(
        &self,
        account: &AccountId,
        key: &str,
        value: &[u8],
    ) -> Result<RowWrites, LibraryError> {
        let corrupt = |what: &str| LibraryError::Corrupt(format!("{what} value does not decode"));
        let mut out = RowWrites::default();
        let at = now();
        if let Some(id) = key.strip_prefix(PLAYLIST_PREFIX) {
            let fact: PlaylistFact =
                serde_json::from_slice(value).map_err(|_| corrupt("playlist"))?;
            let previous = self
                .store
                .get::<PlaylistRecord>(schema::PLAYLISTS, account, id)?;
            let record = PlaylistRecord {
                id: id.into(),
                account_id: String::new(),
                title: fact.title.clone(),
                track_ids: fact.order(),
                revision: previous.as_ref().map_or(1, |p| p.revision + 1),
                updated_by: "federation".into(),
                updated_at: at.clone(),
            };
            for append in &fact.appends {
                out.writes
                    .extend(self.receipt_write(account, id, append, &record)?);
            }
            out.writes
                .push(Store::write(schema::PLAYLISTS, id, &record)?);
        } else if let Some(track) = key.strip_prefix(BOOKMARK_PREFIX) {
            let fact: BookmarkFact =
                serde_json::from_slice(value).map_err(|_| corrupt("bookmark"))?;
            let id = bookmark_id(account, track);
            match fact.created_at {
                Some(created_at) => out.writes.push(Store::write(
                    schema::BOOKMARKS,
                    id.clone(),
                    &BookmarkRecord {
                        id,
                        account_id: String::new(),
                        track_id: track.into(),
                        created_at,
                        revision: 1,
                        updated_by: "federation".into(),
                        updated_at: at,
                    },
                )?),
                None => out.deletes.push((schema::BOOKMARKS.into(), id)),
            }
        } else if let Some(id) = key.strip_prefix(SHELF_PREFIX) {
            match serde_json::from_slice::<Register>(value).map_err(|_| corrupt("shelf"))? {
                Register::Removed => out.deletes.push((schema::SHELVES.into(), id.into())),
                Register::Live(content) => {
                    let fact: ShelfFact =
                        serde_json::from_value(content).map_err(|_| corrupt("shelf"))?;
                    let previous = self
                        .store
                        .get::<ShelfRecord>(schema::SHELVES, account, id)?;
                    let record = ShelfRecord {
                        id: id.into(),
                        name: fact.name,
                        tag_expression: serde_json::from_value(fact.tag_expression)
                            .map_err(|_| corrupt("shelf"))?,
                        sort: serde_json::from_value(fact.sort).map_err(|_| corrupt("shelf"))?,
                        revision: previous.map_or(1, |p| p.revision.saturating_add(1)),
                        updated_by: "federation".into(),
                        updated_at: at,
                    };
                    out.writes.push(Store::write(schema::SHELVES, id, &record)?);
                }
            }
        }
        Ok(out)
    }

    /// A receipt for a replicated append this core has not applied, so a client that
    /// replays the command here gets the original answer: one append, on every core.
    fn receipt_write(
        &self,
        account: &AccountId,
        playlist_id: &str,
        append: &Append,
        record: &PlaylistRecord,
    ) -> Result<Option<StoreWrite>, LibraryError> {
        let id = playlist_receipt_id(account, &append.command_id);
        if self
            .store
            .get::<Value>(schema::PLAYLIST_COMMAND_RECEIPTS, account, &id)?
            .is_some()
        {
            return Ok(None);
        }
        let receipt = PlaylistCommandReceipt {
            id: id.clone(),
            account_id: String::new(),
            command_id: append.command_id.clone(),
            fingerprint: serde_json::to_string(&(playlist_id, &append.track_ids))
                .expect("playlist content serializes"),
            outcome: serde_json::to_string(record).expect("playlist serializes"),
            revision: 1,
            updated_by: "federation".into(),
            updated_at: record.updated_at.clone(),
        };
        Ok(Some(Store::write(
            schema::PLAYLIST_COMMAND_RECEIPTS,
            id,
            &receipt,
        )?))
    }
}
