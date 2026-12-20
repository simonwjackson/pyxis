//! Album registers: capture at edit time, the rows a value projects to, and explicit
//! tombstones (D54, D55).
//!
//! An edit builds the album's new value from its rows and its base value (the unexported
//! edit, else the value last projected), and commits the pending row with the rows. A
//! projection writes the rows of a merged value and the basis row in one commit. A
//! removal or a merge never deletes silently: every album or track id that leaves the
//! library gets a `libraryRetired` row naming its successor, if any.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::albums::{normalize, AlbumRecord, AlbumTrackRecord, SourceReferenceRecord, TrackRecord};
use super::artwork::StoredArtwork;
use super::fact::{self, AlbumFact, AlbumValue, SourceFact, TagSet, TrackFact};
use super::{now, relationship_id, source_reference_id, Library, LibraryError};
use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreWrite};
use crate::replica::Replica;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RetiredRecord {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    pub retired_at: String,
    pub revision: u64,
    pub updated_by: String,
    pub updated_at: String,
}

/// An album or track id that left the library, and the id that replaced it, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retired {
    pub id: String,
    pub kind: String,
    pub successor: Option<String>,
    pub retired_at: String,
}

/// What projecting one album value did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumProjection {
    Applied,
    Unchanged,
    /// An id in the value belongs to another local account on this core.
    Collision,
}

fn retired_write(
    kind: &str,
    id: &str,
    successor: Option<&str>,
) -> Result<StoreWrite, LibraryError> {
    let at = now();
    Ok(Store::write(
        schema::LIBRARY_RETIRED,
        id,
        &RetiredRecord {
            id: id.into(),
            kind: kind.into(),
            successor: successor.map(str::to_owned),
            retired_at: at.clone(),
            revision: 1,
            updated_by: "library".into(),
            updated_at: at,
        },
    )?)
}

pub(crate) fn decode(value: &[u8]) -> Option<AlbumValue> {
    serde_json::from_slice(value).ok()
}

impl Library {
    pub fn replica(&self) -> &Replica {
        &self.replica
    }

    /// The federated key of an album row.
    pub(crate) fn album_key_of(
        &self,
        account: &AccountId,
        record: &AlbumRecord,
    ) -> Result<String, LibraryError> {
        let source = self.source_fact(account, &record.id)?;
        Ok(fact::album_key(&fact::identity(
            source.as_ref(),
            &record.normalized_title,
            &record.normalized_artist,
            record.year,
        )))
    }

    fn source_fact(
        &self,
        account: &AccountId,
        album_id: &str,
    ) -> Result<Option<SourceFact>, LibraryError> {
        Ok(self
            .source_reference(account, album_id)?
            .map(|s| SourceFact {
                plugin_id: s.plugin_id,
                external_id: s.external_id,
            }))
    }

    /// The album's value as its rows hold it now. Tags keep the add identities of `base`;
    /// an album this core never replicated gets them from `origin`.
    pub(crate) fn fact_from_rows(
        &self,
        account: &AccountId,
        record: &AlbumRecord,
        base: Option<&AlbumValue>,
        origin: &str,
    ) -> Result<AlbumFact, LibraryError> {
        let mut links: Vec<AlbumTrackRecord> = self
            .store
            .list::<AlbumTrackRecord>(schema::ALBUM_TRACKS, account)?
            .into_iter()
            .filter(|link| link.album_id == record.id)
            .collect();
        links.sort_by_key(|link| link.position);
        let sources = self.plugin_sources(account)?;
        let mut tracks = Vec::with_capacity(links.len());
        for link in links {
            let Some(track) =
                self.store
                    .get::<TrackRecord>(schema::TRACKS, account, &link.track_id)?
            else {
                continue;
            };
            let track_sources = sources.get(&track.id).cloned().unwrap_or_default();
            tracks.push(TrackFact {
                id: track.id,
                title: track.title,
                artist: track.artist,
                duration_ms: track.duration_ms,
                track_number: link.track_number,
                sources: track_sources,
            });
        }
        let base = match base {
            Some(AlbumValue::Live(fact)) if fact.ids().contains(&record.id) => Some(fact),
            _ => None,
        };
        // References a peer replicated stay, also for a plugin this core does not run.
        if let Some(fact) = base {
            for track in &mut tracks {
                if let Some(held) = fact.tracks.iter().find(|t| t.id == track.id) {
                    track.sources.extend(held.sources.iter().cloned());
                    track.sources.sort();
                    track.sources.dedup();
                    track.sources.truncate(16);
                }
            }
        }
        let tags = match base {
            Some(fact) => fact.tags.edit(&record.tags, origin),
            None => TagSet::default().edit(&record.tags, origin),
        };
        Ok(AlbumFact {
            id: record.id.clone(),
            title: record.title.clone(),
            artist: record.artist.clone(),
            year: record.year,
            added_at: record.added_at.clone(),
            artwork_url: self.artwork.get(account, &record.id).map(|a| a.url),
            source: self.source_fact(account, &record.id)?,
            tracks,
            tags,
            aliases: base.map(|f| f.aliases.clone()).unwrap_or_default(),
            track_aliases: base.map(|f| f.track_aliases.clone()).unwrap_or_default(),
        })
    }

    /// The base value of a key, decoded.
    pub(crate) fn album_base(
        &self,
        account: &AccountId,
        key: &str,
    ) -> Result<Option<AlbumValue>, LibraryError> {
        Ok(self.replica.base(account, key)?.as_deref().and_then(decode))
    }

    /// The pending row for a new value of `key`, to commit with the edit's rows.
    pub(crate) fn capture_album(
        &self,
        account: &AccountId,
        key: &str,
        value: &AlbumValue,
        updated_by: &str,
    ) -> Result<Option<StoreWrite>, LibraryError> {
        Ok(self
            .replica
            .capture(account, key, &fact::canonical(value), updated_by)?)
    }

    /// Values of albums this core holds but never replicated or edited since: the first
    /// export of a library that existed before federation. Deterministic per row.
    pub fn unreplicated_albums(
        &self,
        account: &AccountId,
    ) -> Result<Vec<(String, Vec<u8>)>, LibraryError> {
        let _guard = self.mutation.lock().expect("library mutation poisoned");
        let origin = self.replica.origin(account)?;
        let mut out = Vec::new();
        for record in self.store.list::<AlbumRecord>(schema::ALBUMS, account)? {
            let key = self.album_key_of(account, &record)?;
            if self.replica.pending(account, &key)?.is_some()
                || self.replica.basis(account, &key)?.is_some()
            {
                continue;
            }
            let value = AlbumValue::Live(self.fact_from_rows(account, &record, None, &origin)?);
            out.push((key, fact::canonical(&value)));
        }
        out.sort();
        Ok(out)
    }

    /// Album ids per federated key, for every album row of the account.
    pub fn album_keys(
        &self,
        account: &AccountId,
    ) -> Result<BTreeMap<String, Vec<String>>, LibraryError> {
        let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for record in self.store.list::<AlbumRecord>(schema::ALBUMS, account)? {
            keys.entry(self.album_key_of(account, &record)?)
                .or_default()
                .push(record.id);
        }
        Ok(keys)
    }

    /// Write the rows of one album value and its basis row in one commit. Call with the
    /// library mutation lock and the replica lock held.
    pub(crate) fn apply_album_locked(
        &self,
        account: &AccountId,
        key: &str,
        value: &AlbumValue,
        versions: &str,
        local_ids: &[String],
        also_delete: &[(String, String)],
    ) -> Result<AlbumProjection, LibraryError> {
        let bytes = fact::canonical(value);
        if self
            .replica
            .basis(account, key)?
            .is_some_and(|b| b.value == bytes && b.versions == versions)
        {
            self.store.apply(account, &[], also_delete)?;
            return Ok(AlbumProjection::Unchanged);
        }
        let mut writes = vec![self.replica.basis_write(account, key, versions, &bytes)?];
        let mut deletes = also_delete.to_vec();
        let artwork = match value {
            AlbumValue::Live(fact) => {
                self.live_rows(account, fact, local_ids, &mut writes, &mut deletes)?;
                fact.artwork_url.clone().map(|url| (fact.id.clone(), url))
            }
            AlbumValue::Removed { ids } => {
                let mut ids = ids.clone();
                ids.extend(local_ids.iter().cloned());
                ids.sort();
                ids.dedup();
                for id in &ids {
                    self.album_deletes(account, id, &mut deletes)?;
                    writes.push(retired_write("album", id, None)?);
                }
                for id in &ids {
                    if let Err(error) = self.artwork.remove(account, id) {
                        tracing::warn!(album_id = %id, %error, "removed album left a harmless artwork cache entry");
                    }
                }
                None
            }
        };
        match self.store.apply(account, &writes, &deletes) {
            Ok(()) => {}
            Err(crate::db::store::StoreError::Engine(message))
                if message.contains("scope-collision") =>
            {
                return Ok(AlbumProjection::Collision)
            }
            Err(error) => return Err(error.into()),
        }
        if let Some((album_id, url)) = artwork {
            if self.artwork.get(account, &album_id).map(|a| a.url) != Some(url.clone()) {
                let at = now();
                self.artwork.put(
                    account,
                    &album_id,
                    StoredArtwork {
                        url,
                        revision: 1,
                        updated_by: "federation".into(),
                        updated_at: at,
                    },
                )?;
            }
        }
        Ok(AlbumProjection::Applied)
    }

    fn album_deletes(
        &self,
        account: &AccountId,
        album_id: &str,
        deletes: &mut Vec<(String, String)>,
    ) -> Result<(), LibraryError> {
        deletes.extend(
            self.store
                .list::<SourceReferenceRecord>(schema::ALBUM_SOURCE_REFS, account)?
                .into_iter()
                .filter(|r| r.album_id == album_id)
                .map(|r| (schema::ALBUM_SOURCE_REFS.to_string(), r.id)),
        );
        deletes.extend(
            self.store
                .list::<AlbumTrackRecord>(schema::ALBUM_TRACKS, account)?
                .into_iter()
                .filter(|r| r.album_id == album_id)
                .map(|r| (schema::ALBUM_TRACKS.to_string(), r.id)),
        );
        deletes.push((schema::ALBUMS.into(), album_id.into()));
        Ok(())
    }

    fn live_rows(
        &self,
        account: &AccountId,
        fact: &AlbumFact,
        local_ids: &[String],
        writes: &mut Vec<StoreWrite>,
        deletes: &mut Vec<(String, String)>,
    ) -> Result<(), LibraryError> {
        let at = now();
        let mut ids = fact.ids();
        ids.extend(local_ids.iter().cloned());
        ids.sort();
        ids.dedup();
        let existing: Vec<AlbumRecord> = ids
            .iter()
            .filter_map(|id| {
                self.store
                    .get::<AlbumRecord>(schema::ALBUMS, account, id)
                    .transpose()
            })
            .collect::<Result<_, _>>()?;
        let revision = existing.iter().map(|r| r.revision).max().unwrap_or(0) + 1;
        // Old ids leave first; the canonical rows are then written whole.
        for id in &ids {
            self.album_deletes(account, id, deletes)?;
            if *id != fact.id {
                writes.push(retired_write("album", id, Some(&fact.id))?);
            }
        }
        deletes.push((schema::LIBRARY_RETIRED.into(), fact.id.clone()));
        writes.push(Store::write(
            schema::ALBUMS,
            fact.id.clone(),
            &AlbumRecord {
                tags: fact.tags.tags(),
                id: fact.id.clone(),
                account_id: String::new(),
                title: fact.title.clone(),
                artist: fact.artist.clone(),
                normalized_title: normalize(&fact.title),
                normalized_artist: normalize(&fact.artist),
                year: fact.year,
                added_at: fact.added_at.clone(),
                revision,
                updated_by: "federation".into(),
                updated_at: at.clone(),
            },
        )?);
        let tracks: HashMap<String, TrackRecord> = self
            .store
            .list::<TrackRecord>(schema::TRACKS, account)?
            .into_iter()
            .map(|t| (t.id.clone(), t))
            .collect();
        for (position, track) in fact.tracks.iter().enumerate() {
            let previous = tracks.get(&track.id);
            let changed = previous.is_none_or(|p| {
                p.title != track.title
                    || p.artist != track.artist
                    || p.duration_ms != track.duration_ms
            });
            if changed {
                writes.push(Store::write(
                    schema::TRACKS,
                    track.id.clone(),
                    &TrackRecord {
                        id: track.id.clone(),
                        account_id: String::new(),
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        duration_ms: track.duration_ms,
                        track_number: previous.and_then(|p| p.track_number),
                        artwork_url: previous.and_then(|p| p.artwork_url.clone()),
                        revision: previous.map_or(1, |p| p.revision + 1),
                        updated_by: "federation".into(),
                        updated_at: at.clone(),
                    },
                )?);
            }
            let link = relationship_id(&fact.id, &track.id);
            writes.push(Store::write(
                schema::ALBUM_TRACKS,
                link.clone(),
                &AlbumTrackRecord {
                    id: link,
                    account_id: String::new(),
                    album_id: fact.id.clone(),
                    track_id: track.id.clone(),
                    position: u32::try_from(position).unwrap_or(u32::MAX),
                    track_number: track.track_number,
                    revision: 1,
                    updated_by: "federation".into(),
                    updated_at: at.clone(),
                },
            )?);
            deletes.push((schema::LIBRARY_RETIRED.into(), track.id.clone()));
        }
        if let Some(source) = &fact.source {
            let id = source_reference_id(account, &source.plugin_id, &source.external_id);
            writes.push(Store::write(
                schema::ALBUM_SOURCE_REFS,
                id.clone(),
                &SourceReferenceRecord {
                    id,
                    account_id: String::new(),
                    album_id: fact.id.clone(),
                    plugin_id: source.plugin_id.clone(),
                    external_id: source.external_id.clone(),
                    revision: 1,
                    updated_by: "federation".into(),
                    updated_at: at.clone(),
                },
            )?);
        }
        self.alias_tracks(account, fact, &tracks, writes, deletes)
    }

    /// Point local references of each aliased track at its canonical track, keep a
    /// tombstone that names the successor, and drop the old track row.
    fn alias_tracks(
        &self,
        account: &AccountId,
        fact: &AlbumFact,
        tracks: &HashMap<String, TrackRecord>,
        writes: &mut Vec<StoreWrite>,
        deletes: &mut Vec<(String, String)>,
    ) -> Result<(), LibraryError> {
        // Every core keeps every alias, so a listen or playlist from any core resolves.
        for (old, new) in &fact.track_aliases {
            writes.push(retired_write("track", old, Some(new))?);
        }
        let aliases: HashMap<&str, &str> = fact
            .track_aliases
            .iter()
            .filter(|(old, _)| tracks.contains_key(old))
            .map(|(old, new)| (old.as_str(), new.as_str()))
            .collect();
        if aliases.is_empty() {
            return Ok(());
        }
        for candidate in self
            .store
            .list::<serde_json::Value>(schema::TRACK_CANDIDATES, account)?
        {
            let (Some(id), Some(track)) = (candidate["id"].as_str(), candidate["trackId"].as_str())
            else {
                continue;
            };
            if let Some(new) = aliases.get(track) {
                writes.push(Store::write(
                    schema::TRACK_CANDIDATES,
                    id,
                    &json!({ "trackId": new }),
                )?);
            }
        }
        for old in aliases.keys() {
            deletes.push((schema::TRACKS.into(), old.to_string()));
        }
        Ok(())
    }

    pub(crate) fn commit_writes(
        &self,
        account: &AccountId,
        writes: &[StoreWrite],
    ) -> Result<(), LibraryError> {
        Ok(self.store.apply(account, writes, &[])?)
    }

    pub(crate) fn commit_deletes(
        &self,
        account: &AccountId,
        deletes: &[(String, String)],
    ) -> Result<(), LibraryError> {
        Ok(self.store.apply(account, &[], deletes)?)
    }

    /// Tombstones of one account, in id order.
    pub fn retired(&self, account: &AccountId) -> Result<Vec<Retired>, LibraryError> {
        let mut rows: Vec<Retired> = self
            .store
            .list::<RetiredRecord>(schema::LIBRARY_RETIRED, account)?
            .into_iter()
            .map(|r| Retired {
                id: r.id,
                kind: r.kind,
                successor: r.successor,
                retired_at: r.retired_at,
            })
            .collect();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(rows)
    }

    /// Follow tombstones from a retired id to its live successor, if any.
    pub(crate) fn successor(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<String>, LibraryError> {
        let mut current = id.to_string();
        for _ in 0..8 {
            let Some(row) =
                self.store
                    .get::<RetiredRecord>(schema::LIBRARY_RETIRED, account, &current)?
            else {
                return Ok((current != id).then_some(current));
            };
            match row.successor {
                Some(next) => current = next,
                None => return Ok(None),
            }
        }
        Ok(None)
    }

    /// The tombstone a local removal commits with the delete. Call with the replica lock
    /// held until the commit.
    pub(crate) fn removal_writes(
        &self,
        account: &AccountId,
        record: &AlbumRecord,
        updated_by: &str,
    ) -> Result<Vec<StoreWrite>, LibraryError> {
        let key = self.album_key_of(account, record)?;
        let base = self.album_base(account, &key)?;
        let ids = match &base {
            Some(AlbumValue::Live(fact)) if fact.ids().contains(&record.id) => fact.ids(),
            _ => vec![record.id.clone()],
        };
        let mut writes = Vec::new();
        for id in &ids {
            writes.push(retired_write("album", id, None)?);
        }
        writes.extend(self.capture_album(
            account,
            &key,
            &AlbumValue::Removed { ids },
            updated_by,
        )?);
        Ok(writes)
    }
}
