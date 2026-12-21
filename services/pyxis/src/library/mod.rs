//! Account-scoped album library.
//!
//! Albums enter only through [`Library::add_album`] and always start in Discovery. Source
//! ids live in `albumSourceRefs`; album and track ids remain opaque core identity.

pub mod albums;
mod artwork;
pub mod fact;
pub mod playback;
mod query;
pub mod replicated;
pub mod rows;
mod rows_store;
mod shelves;
mod tracks;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError};
use crate::replica::Replica;

use fact::{AlbumFact, AlbumValue, SourceFact, TagSet, TrackFact};

pub(crate) use query::AlbumPage;

pub use albums::{Album, AlbumInput, SourceReference, Track, TrackInput};

use albums::{normalize, AlbumRecord, AlbumTrackRecord, SourceReferenceRecord, TrackRecord};
use artwork::{AlbumArtworkStore, ArtworkStoreError, StoredArtwork};

#[derive(Clone, Copy)]
enum ArtworkUpdate {
    FillMissing,
    Replace,
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Artwork(#[from] ArtworkStoreError),
    #[error("album title and artist are required")]
    InvalidAlbum,
    #[error("trackIds exceeds 200 entries")]
    TooManyTracks,
    #[error("{0}")]
    InvalidShelf(&'static str),
    #[error("unknown shelf")]
    UnknownShelf,
    #[error("shelf revision is now {0}")]
    ShelfConflict(u32),
    #[error(transparent)]
    CursorSeal(#[from] crate::sealed_tokens::SealError),
    #[error("{0}")]
    InvalidQuery(&'static str),
    #[error("tags must contain at most 64 distinct nonempty labels of at most 64 characters without control characters")]
    InvalidTags,
    #[error("{0}")]
    InvalidPlaylistCommand(String),
    #[error("commandId was already used for different playlist content")]
    PlaylistCommandConflict,
    #[error("library relationship is corrupt: {0}")]
    Corrupt(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub id: String,
    pub track_id: String,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistInput {
    pub title: String,
    pub track_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub track_ids: Vec<String>,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BookmarkRecord {
    id: String,
    account_id: String,
    track_id: String,
    created_at: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistRecord {
    id: String,
    account_id: String,
    title: String,
    track_ids: Vec<String>,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaylistCommandReceipt {
    id: String,
    account_id: String,
    command_id: String,
    fingerprint: String,
    outcome: String,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

#[derive(Clone)]
pub struct Library {
    store: Store,
    artwork: AlbumArtworkStore,
    mutation: Arc<Mutex<()>>,
    /// Basis capture for every replicated library write (D54). Lock order: `mutation`,
    /// then the replica lock.
    replica: Replica,
    /// Media and plugins, so projection can make replicated tracks playable (U72a).
    playback: Option<playback::Playback>,
}

fn append_capture(
    writes: &mut Vec<crate::db::store::StoreWrite>,
    album_id: &str,
    context: Option<(crate::rpc::contract::CaptureEntryContext, Option<&str>)>,
    actor: &str,
) -> Result<(), StoreError> {
    if let Some((ctx, device)) = context {
        writes.push(crate::listen::events::capture_write(
            album_id, ctx, device, actor,
        )?);
    }
    Ok(())
}

impl Library {
    pub fn open(store: Store) -> Self {
        Self::open_with_replica(Replica::new(store.clone()), store)
    }

    /// Share one replica (and its lock) with the other writers of registers.
    pub fn open_with_replica(replica: Replica, store: Store) -> Self {
        Library {
            artwork: AlbumArtworkStore::open(store.state_dir()),
            store,
            mutation: Arc::new(Mutex::new(())),
            replica,
            playback: None,
        }
    }

    /// The library mutation lock. Projection takes it before the replica lock.
    pub(crate) fn mutation(&self) -> std::sync::MutexGuard<'_, ()> {
        self.mutation.lock().expect("library mutation poisoned")
    }

    pub fn add_album(
        &self,
        account: &AccountId,
        input: AlbumInput,
        updated_by: &str,
    ) -> Result<Album, LibraryError> {
        self.add_album_with_context(account, input, updated_by, None)
    }

    pub fn add_album_with_context(
        &self,
        account: &AccountId,
        input: AlbumInput,
        updated_by: &str,
        entry_context: Option<(crate::rpc::contract::CaptureEntryContext, Option<&str>)>,
    ) -> Result<Album, LibraryError> {
        if input.title.trim().is_empty() || input.artist.trim().is_empty() {
            return Err(LibraryError::InvalidAlbum);
        }
        let _guard = self.mutation.lock().expect("library mutation poisoned");

        if let Some(existing_id) = self.find_existing(account, &input)? {
            let existing = self
                .refresh_existing_locked(
                    account,
                    &existing_id,
                    input,
                    updated_by,
                    ArtworkUpdate::FillMissing,
                    entry_context,
                )?
                .ok_or_else(|| LibraryError::Corrupt("album vanished during re-add".into()))?;

            return Ok(existing);
        }

        let id = crate::ambient::ulid().to_string();
        let timestamp = now();
        let artwork_url = input.artwork_url.clone();
        let mut track_facts = Vec::with_capacity(input.tracks.len());
        let album = AlbumRecord {
            tags: Vec::new(),
            id: id.clone(),
            account_id: String::new(),
            title: input.title.trim().into(),
            artist: input.artist.trim().into(),
            normalized_title: normalize(&input.title),
            normalized_artist: normalize(&input.artist),
            year: input.year,
            added_at: timestamp.clone(),
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: timestamp.clone(),
        };
        let mut writes = vec![Store::write(schema::ALBUMS, id.clone(), &album)?];
        for (index, input) in input.tracks.into_iter().enumerate() {
            let (fact, track_writes) =
                self.new_album_track(account, &id, index, input, updated_by, &timestamp)?;
            track_facts.push(fact);
            writes.extend(track_writes);
        }

        let source = input.source_reference.as_ref().map(|r| SourceFact {
            plugin_id: r.plugin_id.clone(),
            external_id: r.external_id.clone(),
        });
        // Candidates a source read registered before this add carry the tracks' upstream ids.
        let sources = self.plugin_sources(account)?;
        for track in &mut track_facts {
            track.sources = sources.get(&track.id).cloned().unwrap_or_default();
        }
        let new_fact = AlbumFact {
            id: id.clone(),
            title: album.title.clone(),
            artist: album.artist.clone(),
            year: album.year,
            added_at: album.added_at.clone(),
            artwork_url: artwork_url.clone(),
            source,
            tracks: track_facts,
            tags: TagSet::default(),
            aliases: Vec::new(),
            track_aliases: Vec::new(),
        };
        if let Some(reference) = input.source_reference {
            let reference_id =
                source_reference_id(account, &reference.plugin_id, &reference.external_id);
            let record = SourceReferenceRecord {
                id: reference_id.clone(),
                account_id: String::new(),
                album_id: id.clone(),
                plugin_id: reference.plugin_id,
                external_id: reference.external_id,
                revision: 1,
                updated_by: updated_by.into(),
                updated_at: timestamp.clone(),
            };
            writes.push(Store::write(
                schema::ALBUM_SOURCE_REFS,
                reference_id,
                &record,
            )?);
        }
        append_capture(&mut writes, &id, entry_context, updated_by)?;
        let _replica = self.replica.lock();
        writes.extend(self.capture_album(
            account,
            &new_fact.key(),
            &AlbumValue::Live(new_fact),
            updated_by,
        )?);
        self.store.put_mixed_batch(account, &writes)?;
        drop(_replica);
        if let Some(artwork_url) = artwork_url {
            self.artwork.put(
                account,
                &id,
                StoredArtwork {
                    url: artwork_url,
                    revision: 1,
                    updated_by: updated_by.into(),
                    updated_at: timestamp,
                },
            )?;
        }

        self.get_album(account, &id)?
            .ok_or_else(|| LibraryError::Corrupt("new album could not be read back".into()))
    }

    /// The rows one input track of a new album writes (its track row when it is new, or a
    /// fill of placeholder fields when the id exists, and its album link) and its fact.
    fn new_album_track(
        &self,
        account: &AccountId,
        album_id: &str,
        position: usize,
        input: albums::TrackInput,
        updated_by: &str,
        timestamp: &str,
    ) -> Result<(TrackFact, Vec<crate::db::store::StoreWrite>), LibraryError> {
        let mut writes = Vec::new();
        let fact;
        let track_id = input
            .id
            .unwrap_or_else(|| crate::ambient::ulid().to_string());
        if let Some(mut track) =
            self.store
                .get::<TrackRecord>(schema::TRACKS, account, &track_id)?
        {
            let mut changed = false;
            if is_placeholder(&track.title) && !is_placeholder(&input.title) {
                track.title = input.title.clone();
                changed = true;
            }
            if is_placeholder(&track.artist) && !is_placeholder(&input.artist) {
                track.artist = input.artist.clone();
                changed = true;
            }
            if track.duration_ms.is_none() && input.duration_ms.is_some() {
                track.duration_ms = input.duration_ms;
                changed = true;
            }
            if changed {
                track.revision += 1;
                track.updated_by = updated_by.into();
                track.updated_at = timestamp.to_string();
                writes.push(Store::write(schema::TRACKS, track_id.clone(), &track)?);
            }
            fact = TrackFact {
                id: track_id.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                duration_ms: track.duration_ms,
                track_number: input.track_number,
                sources: Vec::new(),
            };
        } else {
            fact = TrackFact {
                id: track_id.clone(),
                title: input.title.clone(),
                artist: input.artist.clone(),
                duration_ms: input.duration_ms,
                track_number: input.track_number,
                sources: Vec::new(),
            };
            let track = TrackRecord {
                id: track_id.clone(),
                account_id: String::new(),
                title: input.title.clone(),
                artist: input.artist.clone(),
                duration_ms: input.duration_ms,
                track_number: None,
                artwork_url: None,
                revision: 1,
                updated_by: updated_by.into(),
                updated_at: timestamp.to_string(),
            };
            writes.push(Store::write(schema::TRACKS, track_id.clone(), &track)?);
        }
        let relationship_id = relationship_id(album_id, &track_id);
        let relationship = AlbumTrackRecord {
            id: relationship_id.clone(),
            account_id: String::new(),
            album_id: album_id.to_string(),
            track_id,
            position: u32::try_from(position).unwrap_or(u32::MAX),
            track_number: input.track_number,
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: timestamp.to_string(),
        };
        writes.push(Store::write(
            schema::ALBUM_TRACKS,
            relationship_id,
            &relationship,
        )?);
        Ok((fact, writes))
    }

    pub fn refresh_artwork(
        &self,
        account: &AccountId,
        album_id: &str,
        input: AlbumInput,
        updated_by: &str,
    ) -> Result<Option<Album>, LibraryError> {
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        self.refresh_existing_locked(
            account,
            album_id,
            input,
            updated_by,
            ArtworkUpdate::Replace,
            None,
        )
    }

    fn refresh_existing_locked(
        &self,
        account: &AccountId,
        album_id: &str,
        input: AlbumInput,
        updated_by: &str,
        artwork_update: ArtworkUpdate,
        entry_context: Option<(crate::rpc::contract::CaptureEntryContext, Option<&str>)>,
    ) -> Result<Option<Album>, LibraryError> {
        let Some(mut album) = self
            .store
            .get::<AlbumRecord>(schema::ALBUMS, account, album_id)?
        else {
            return Ok(None);
        };
        let timestamp = now();
        let mut writes = Vec::new();
        let mut aggregate_changed = false;
        let mut artwork_write = None;
        let mut updated_tracks: HashMap<String, TrackRecord> = HashMap::new();

        if let Some(next_artwork) = input.artwork_url {
            let current = self.artwork.get(account, album_id);
            let should_write = match &current {
                None => true,
                Some(current) => {
                    matches!(artwork_update, ArtworkUpdate::Replace) && current.url != next_artwork
                }
            };
            if should_write {
                artwork_write = Some(StoredArtwork {
                    url: next_artwork,
                    revision: current.map_or(1, |record| record.revision + 1),
                    updated_by: updated_by.into(),
                    updated_at: timestamp.clone(),
                });
                aggregate_changed = true;
            }
        }

        for input in input.tracks {
            let Some(track_id) = input.id else {
                continue;
            };
            let Some(mut track) =
                self.store
                    .get::<TrackRecord>(schema::TRACKS, account, &track_id)?
            else {
                continue;
            };
            let mut changed = false;
            if is_placeholder(&track.title) && !is_placeholder(&input.title) {
                track.title = input.title;
                changed = true;
            }
            if is_placeholder(&track.artist) && !is_placeholder(&input.artist) {
                track.artist = input.artist;
                changed = true;
            }
            if track.duration_ms.is_none() && input.duration_ms.is_some() {
                track.duration_ms = input.duration_ms;
                changed = true;
            }
            if changed {
                track.revision += 1;
                track.updated_by = updated_by.into();
                track.updated_at = timestamp.clone();
                writes.push(Store::write(schema::TRACKS, track_id.clone(), &track)?);
                updated_tracks.insert(track_id, track);
                aggregate_changed = true;
            }
        }
        append_capture(&mut writes, album_id, entry_context, updated_by)?;
        let origin = self.replica.edit_origin(account)?;
        let _replica = self.replica.lock();
        if aggregate_changed {
            album.revision += 1;
            album.updated_by = updated_by.into();
            album.updated_at = timestamp;
            writes.push(Store::write(schema::ALBUMS, album_id, &album)?);
            let key = self.album_key_of(account, &album)?;
            let base = self.album_base(account, &key)?;
            let mut fact = self.fact_from_rows(account, &album, base.as_ref(), &origin)?;
            for track in &mut fact.tracks {
                if let Some(updated) = updated_tracks.get(&track.id) {
                    track.title = updated.title.clone();
                    track.artist = updated.artist.clone();
                    track.duration_ms = updated.duration_ms;
                }
            }
            if let Some(artwork) = &artwork_write {
                fact.artwork_url = Some(artwork.url.clone());
            }
            writes.extend(self.capture_album(
                account,
                &key,
                &AlbumValue::Live(fact),
                updated_by,
            )?);
        }
        if !writes.is_empty() {
            self.store.put_mixed_batch(account, &writes)?;
        }
        drop(_replica);
        if let Some(artwork) = artwork_write {
            self.artwork.put(account, album_id, artwork)?;
        }
        self.get_album(account, album_id)
    }

    pub fn source_reference(
        &self,
        account: &AccountId,
        album_id: &str,
    ) -> Result<Option<SourceReference>, LibraryError> {
        Ok(self
            .store
            .list::<SourceReferenceRecord>(schema::ALBUM_SOURCE_REFS, account)?
            .into_iter()
            .find(|reference| reference.album_id == album_id)
            .map(|reference| SourceReference {
                plugin_id: reference.plugin_id,
                external_id: reference.external_id,
            }))
    }

    /// A track by id. An id that a merge retired resolves to its successor (D55).
    pub fn get_track(
        &self,
        account: &AccountId,
        track_id: &str,
    ) -> Result<Option<Track>, LibraryError> {
        let mut record = self
            .store
            .get::<TrackRecord>(schema::TRACKS, account, track_id)?;
        if record.is_none() {
            if let Some(successor) = self.successor(account, track_id)? {
                record = self
                    .store
                    .get::<TrackRecord>(schema::TRACKS, account, &successor)?;
            }
        }
        Ok(record.map(|record| Track {
            id: record.id,
            title: record.title,
            artist: record.artist,
            duration_ms: record.duration_ms,
            track_number: record.track_number,
            artwork_url: record.artwork_url,
            revision: record.revision,
        }))
    }

    pub fn get_album(
        &self,
        account: &AccountId,
        album_id: &str,
    ) -> Result<Option<Album>, LibraryError> {
        let Some(record) = self
            .store
            .get::<AlbumRecord>(schema::ALBUMS, account, album_id)?
        else {
            return Ok(None);
        };
        Ok(Some(self.album(account, record)?))
    }

    pub fn list_albums(&self, account: &AccountId) -> Result<Vec<Album>, LibraryError> {
        let mut relationships_by_album: HashMap<String, Vec<AlbumTrackRecord>> = HashMap::new();
        for relationship in self
            .store
            .list::<AlbumTrackRecord>(schema::ALBUM_TRACKS, account)?
        {
            relationships_by_album
                .entry(relationship.album_id.clone())
                .or_default()
                .push(relationship);
        }
        let tracks: HashMap<String, TrackRecord> = self
            .store
            .list::<TrackRecord>(schema::TRACKS, account)?
            .into_iter()
            .map(|track| (track.id.clone(), track))
            .collect();
        let artwork = self.artwork.list(account);
        let mut albums = self
            .store
            .list::<AlbumRecord>(schema::ALBUMS, account)?
            .into_iter()
            .map(|record| {
                let relationships = relationships_by_album
                    .remove(&record.id)
                    .unwrap_or_default();
                let artwork_url = artwork.get(&record.id).map(|artwork| artwork.url.clone());
                album_from_records(record, relationships, &tracks, artwork_url)
            })
            .collect::<Result<Vec<_>, _>>()?;
        albums.sort_by(|left, right| {
            left.artist
                .cmp(&right.artist)
                .then_with(|| left.title.cmp(&right.title))
        });
        Ok(albums)
    }

    pub fn set_tags(
        &self,
        account: &AccountId,
        album_id: &str,
        tags: Vec<String>,
        updated_by: &str,
    ) -> Result<Option<Album>, LibraryError> {
        if tags.len() > 64 {
            return Err(LibraryError::InvalidTags);
        }
        let mut normalized = std::collections::BTreeSet::new();
        for tag in tags {
            normalized.insert(
                crate::rpc::contract::tag_expression::normalize_tag(&tag)
                    .ok_or(LibraryError::InvalidTags)?,
            );
        }
        let tags: Vec<_> = normalized.into_iter().collect();
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let Some(mut record) = self
            .store
            .get::<AlbumRecord>(schema::ALBUMS, account, album_id)?
        else {
            return Ok(None);
        };
        if record.tags != tags {
            let origin = self.replica.edit_origin(account)?;
            let _replica = self.replica.lock();
            let key = self.album_key_of(account, &record)?;
            let base = self.album_base(account, &key)?;
            record.tags = tags;
            record.revision += 1;
            record.updated_by = updated_by.into();
            record.updated_at = now();
            let value =
                AlbumValue::Live(self.fact_from_rows(account, &record, base.as_ref(), &origin)?);
            let mut writes = vec![Store::write(schema::ALBUMS, album_id, &record)?];
            writes.extend(self.capture_album(account, &key, &value, updated_by)?);
            self.store.put_mixed_batch(account, &writes)?;
        }
        Ok(Some(self.album(account, record)?))
    }

    /// Delete the album's rows and commit, in the same commit, its tombstone and the
    /// removal value that federation exports (D51, D55).
    pub fn remove_album(&self, account: &AccountId, album_id: &str) -> Result<bool, LibraryError> {
        self.remove_album_by(account, album_id, "library")
    }

    pub fn remove_album_by(
        &self,
        account: &AccountId,
        album_id: &str,
        updated_by: &str,
    ) -> Result<bool, LibraryError> {
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let Some(album) = self
            .store
            .get::<AlbumRecord>(schema::ALBUMS, account, album_id)?
        else {
            return Ok(false);
        };
        let mut records: Vec<(String, String)> = self
            .store
            .list::<SourceReferenceRecord>(schema::ALBUM_SOURCE_REFS, account)?
            .into_iter()
            .filter(|reference| reference.album_id == album_id)
            .map(|reference| (schema::ALBUM_SOURCE_REFS.into(), reference.id))
            .collect();
        records.extend(
            self.store
                .list::<AlbumTrackRecord>(schema::ALBUM_TRACKS, account)?
                .into_iter()
                .filter(|relationship| relationship.album_id == album_id)
                .map(|relationship| (schema::ALBUM_TRACKS.into(), relationship.id)),
        );
        records.push((schema::ALBUMS.into(), album_id.into()));
        let _replica = self.replica.lock();
        let writes = self.removal_writes(account, &album, updated_by)?;
        self.store.apply(account, &writes, &records)?;
        drop(_replica);
        if let Err(error) = self.artwork.remove(account, album_id) {
            tracing::warn!(%album_id, %error, "removed album left a harmless artwork cache entry");
        }
        Ok(true)
    }

    pub fn add_bookmark(
        &self,
        account: &AccountId,
        track_id: &str,
        updated_by: &str,
    ) -> Result<Bookmark, LibraryError> {
        let id = bookmark_id(account, track_id);
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let origin = self.replica.origin(account)?;
        let _replica = self.replica.lock();
        if let Some(existing) = self
            .store
            .get::<BookmarkRecord>(schema::BOOKMARKS, account, &id)?
        {
            if let Some(write) = self.capture_bookmark(
                account,
                track_id,
                Some(existing.created_at.clone()),
                Some(origin),
                updated_by,
            )? {
                self.store.put_mixed_batch(account, &[write])?;
            }
            return Ok(bookmark(existing));
        }
        let timestamp = now();
        let record = BookmarkRecord {
            id: id.clone(),
            account_id: String::new(),
            track_id: track_id.into(),
            created_at: timestamp.clone(),
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: timestamp.clone(),
        };
        let mut writes = vec![Store::write(schema::BOOKMARKS, id, &record)?];
        writes.extend(self.capture_bookmark(
            account,
            track_id,
            Some(timestamp),
            Some(origin),
            updated_by,
        )?);
        self.store.put_mixed_batch(account, &writes)?;
        Ok(bookmark(record))
    }

    pub fn remove_bookmark(
        &self,
        account: &AccountId,
        track_id: &str,
    ) -> Result<bool, LibraryError> {
        let id = bookmark_id(account, track_id);
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let _replica = self.replica.lock();
        if self
            .store
            .get::<BookmarkRecord>(schema::BOOKMARKS, account, &id)?
            .is_none()
        {
            return Ok(false);
        }
        let writes: Vec<_> = self
            .capture_bookmark(account, track_id, None, None, "library")?
            .into_iter()
            .collect();
        self.store
            .apply(account, &writes, &[(schema::BOOKMARKS.into(), id)])?;
        Ok(true)
    }

    pub fn list_bookmarks(&self, account: &AccountId) -> Result<Vec<Bookmark>, LibraryError> {
        Ok(self
            .store
            .list::<BookmarkRecord>(schema::BOOKMARKS, account)?
            .into_iter()
            .map(bookmark)
            .collect())
    }

    pub fn create_playlist(
        &self,
        account: &AccountId,
        input: PlaylistInput,
        updated_by: &str,
    ) -> Result<Playlist, LibraryError> {
        let id = crate::ambient::ulid().to_string();
        let record = PlaylistRecord {
            id: id.clone(),
            account_id: String::new(),
            title: input.title,
            track_ids: input.track_ids,
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: now(),
        };
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let _replica = self.replica.lock();
        let fact = rows::PlaylistFact {
            title: record.title.clone(),
            initial: record.track_ids.clone(),
            appends: Vec::new(),
        };
        let mut writes = vec![Store::write(schema::PLAYLISTS, id.clone(), &record)?];
        writes.extend(self.capture_row(
            account,
            &playlist_key(&id),
            &rows::bytes(&fact),
            updated_by,
        )?);
        self.store.put_mixed_batch(account, &writes)?;
        Ok(playlist(record))
    }

    /// Receipt and playlist revision commit together. Replays return the original value.
    pub fn add_playlist_tracks(
        &self,
        account: &AccountId,
        playlist_id: &str,
        track_ids: Vec<String>,
        command_id: &str,
        updated_by: &str,
    ) -> Result<Option<Playlist>, LibraryError> {
        if command_id.trim().is_empty()
            || command_id.chars().count() > 128
            || track_ids.is_empty()
            || track_ids.len() > 1000
        {
            return Err(LibraryError::InvalidPlaylistCommand(
                "commandId must be 1..128 characters and trackIds must contain 1..1000 tracks"
                    .into(),
            ));
        }
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let id = playlist_receipt_id(account, command_id);
        let fingerprint =
            serde_json::to_string(&(playlist_id, &track_ids)).expect("playlist content serializes");
        if let Some(receipt) = self.store.get::<PlaylistCommandReceipt>(
            schema::PLAYLIST_COMMAND_RECEIPTS,
            account,
            &id,
        )? {
            if receipt.command_id != command_id || receipt.fingerprint != fingerprint {
                return Err(LibraryError::PlaylistCommandConflict);
            }
            let record: PlaylistRecord = serde_json::from_str(&receipt.outcome)
                .map_err(|error| LibraryError::Corrupt(error.to_string()))?;
            return Ok(Some(playlist(record)));
        }
        let Some(mut record) =
            self.store
                .get::<PlaylistRecord>(schema::PLAYLISTS, account, playlist_id)?
        else {
            return Ok(None);
        };
        for track_id in &track_ids {
            if self.get_track(account, track_id)?.is_none() {
                return Err(LibraryError::InvalidPlaylistCommand(
                    "trackIds must reference tracks owned by this account".into(),
                ));
            }
        }
        let _replica = self.replica.lock();
        let mut fact = self.playlist_base(account, &record)?;
        fact.append(rows::Append {
            command_id: command_id.into(),
            position: record.track_ids.len() as u64,
            track_ids: track_ids.clone(),
        });
        let pending = self.capture_row(
            account,
            &playlist_key(playlist_id),
            &rows::bytes(&fact),
            updated_by,
        )?;
        record.track_ids = fact.order();
        record.revision += 1;
        record.updated_by = updated_by.into();
        record.updated_at = now();
        let receipt = PlaylistCommandReceipt {
            id: id.clone(),
            account_id: String::new(),
            command_id: command_id.into(),
            fingerprint,
            outcome: serde_json::to_string(&record).expect("playlist serializes"),
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: record.updated_at.clone(),
        };
        let mut writes = vec![
            Store::write(schema::PLAYLISTS, playlist_id, &record)?,
            Store::write(schema::PLAYLIST_COMMAND_RECEIPTS, id, &receipt)?,
        ];
        writes.extend(pending);
        self.store.put_mixed_batch(account, &writes)?;
        Ok(Some(playlist(record)))
    }

    pub fn list_playlists(&self, account: &AccountId) -> Result<Vec<Playlist>, LibraryError> {
        Ok(self
            .store
            .list::<PlaylistRecord>(schema::PLAYLISTS, account)?
            .into_iter()
            .map(playlist)
            .collect())
    }

    fn find_existing(
        &self,
        account: &AccountId,
        input: &AlbumInput,
    ) -> Result<Option<String>, LibraryError> {
        if let Some(reference) = &input.source_reference {
            if let Some(record) = self
                .store
                .list::<SourceReferenceRecord>(schema::ALBUM_SOURCE_REFS, account)?
                .into_iter()
                .find(|record| {
                    record.plugin_id == reference.plugin_id
                        && record.external_id == reference.external_id
                })
            {
                return Ok(Some(record.album_id));
            }
        }
        let title = normalize(&input.title);
        let artist = normalize(&input.artist);
        Ok(self
            .store
            .list::<AlbumRecord>(schema::ALBUMS, account)?
            .into_iter()
            .find(|record| {
                record.normalized_title == title
                    && record.normalized_artist == artist
                    && record.year == input.year
            })
            .map(|record| record.id))
    }

    fn album(&self, account: &AccountId, record: AlbumRecord) -> Result<Album, LibraryError> {
        let relationships: Vec<AlbumTrackRecord> = self
            .store
            .list::<AlbumTrackRecord>(schema::ALBUM_TRACKS, account)?
            .into_iter()
            .filter(|relationship| relationship.album_id == record.id)
            .collect();
        let mut tracks = HashMap::new();
        for relationship in &relationships {
            if let Some(track) =
                self.store
                    .get::<TrackRecord>(schema::TRACKS, account, &relationship.track_id)?
            {
                tracks.insert(track.id.clone(), track);
            }
        }
        let artwork_url = self
            .artwork
            .get(account, &record.id)
            .map(|artwork| artwork.url);
        album_from_records(record, relationships, &tracks, artwork_url)
    }
}

fn album_from_records(
    record: AlbumRecord,
    mut relationships: Vec<AlbumTrackRecord>,
    tracks_by_id: &HashMap<String, TrackRecord>,
    artwork_url: Option<String>,
) -> Result<Album, LibraryError> {
    relationships.sort_by_key(|relationship| relationship.position);
    let tracks = relationships
        .into_iter()
        .map(|relationship| {
            let track = tracks_by_id.get(&relationship.track_id).ok_or_else(|| {
                LibraryError::Corrupt(format!(
                    "album '{}' references missing track '{}'",
                    record.id, relationship.track_id
                ))
            })?;
            Ok(Track {
                id: track.id.clone(),
                title: track.title.clone(),
                artist: track.artist.clone(),
                duration_ms: track.duration_ms,
                track_number: relationship.track_number.or(track.track_number),
                artwork_url: artwork_url.clone().or_else(|| track.artwork_url.clone()),
                revision: track.revision,
            })
        })
        .collect::<Result<Vec<_>, LibraryError>>()?;
    Ok(Album {
        tags: record.tags,
        id: record.id,
        title: record.title,
        artist: record.artist,
        year: record.year,
        artwork_url,
        added_at: record.added_at,
        revision: record.revision,
        tracks,
    })
}

fn is_placeholder(value: &str) -> bool {
    let value = value.trim();
    value.is_empty()
        || value.eq_ignore_ascii_case("unknown")
        || value.eq_ignore_ascii_case("unknown track")
        || value.eq_ignore_ascii_case("unknown artist")
}

fn relationship_id(album_id: &str, track_id: &str) -> String {
    short_hash(&format!("album-track\0{album_id}\0{track_id}"))
}

fn source_reference_id(account: &AccountId, plugin_id: &str, external_id: &str) -> String {
    short_hash(&format!(
        "album-source\0{}\0{plugin_id}\0{external_id}",
        account.as_str()
    ))
}

fn playlist_receipt_id(account: &AccountId, command_id: &str) -> String {
    short_hash(&format!(
        "playlist-command\0{}\0{command_id}",
        account.as_str()
    ))
}

fn playlist_key(id: &str) -> String {
    format!("{}{id}", rows::PLAYLIST_PREFIX)
}

fn bookmark_id(account: &AccountId, track_id: &str) -> String {
    short_hash(&format!("bookmark\0{}\0{track_id}", account.as_str()))
}

fn short_hash(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex()[..26].to_string()
}

fn bookmark(record: BookmarkRecord) -> Bookmark {
    Bookmark {
        id: record.id,
        track_id: record.track_id,
        created_at: record.created_at,
    }
}

fn playlist(record: PlaylistRecord) -> Playlist {
    Playlist {
        id: record.id,
        title: record.title,
        track_ids: record.track_ids,
        revision: record.revision,
    }
}

fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}
