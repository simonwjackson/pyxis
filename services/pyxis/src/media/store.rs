//! Checksummed local media files and bounded eviction.
//!
//! Imports copy into a same-directory temporary file and rename only after hashing, so a
//! crash never leaves a partial path that looks ready. Every access rechecks the checksum;
//! a mismatch moves the bytes out of the serving tree and marks the record quarantined.
//!
//! Every file states its provenance and replication permission (D70). A file that may have
//! been announced to peers (permission `replicate`) is never forgotten silently: eviction
//! keeps its row as `released`, so the media mirror can sign that this core no longer holds
//! it. Mirror copies (`copies.rs`) are pinned and outside the acquisition budget.
//!
//! Only bytes this core can get back ever go automatically (D145): the acquisition budget
//! counts and evicts provider downloads only, and [`MediaFileRecord::removable`] refuses to
//! remove an operator import or a file of unknown origin on any path.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreError, StoreWrite};

use super::provenance::{default_replication, Provenance, Replication};

#[derive(Debug, thiserror::Error)]
pub enum MediaStoreError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("media file I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// The bytes are the user's own original (an operator import or unknown origin): no
    /// path removes them (D145).
    #[error("media file '{0}' is an original this core cannot get back; it is never removed")]
    Irreplaceable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaFileStatus {
    Ready,
    Quarantined,
    /// The bytes are gone (evicted, replaced or withdrawn); the row stays as evidence for
    /// the media mirror. Never served.
    Released,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MediaFileRecord {
    pub(super) id: String,
    pub(super) account_id: String,
    pub(super) path: String,
    pub(super) bytes: u64,
    pub(super) checksum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) format: Option<String>,
    pub(super) last_accessed_at: String,
    pub(super) pinned: bool,
    pub(super) status: MediaFileStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) quarantined_at: Option<String>,
    /// The track this file was imported or copied for. Absent on rows from before D70.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) track_id: Option<String>,
    /// Provenance kind and its detail; absent means unknown (D70).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provenance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provenance_detail: Option<String>,
    /// How a row from before D70 was classified, once, on open (D78): the evidence used,
    /// or `none`. Absent on rows that recorded their provenance when they were made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provenance_evidence: Option<String>,
    /// Absent means local only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) replication: Option<Replication>,
    /// Set when an operator takes back a permission that was granted: the mirror then
    /// signs a withdrawal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) withdrawn: Option<bool>,
    /// A mirror copy: the origin's version id and the origin's signed manifest record,
    /// kept unchanged so a relay serves it as proof (D71).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mirror_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mirror_proof: Option<String>,
    pub(super) revision: u64,
    pub(super) updated_by: String,
    pub(super) updated_at: String,
}

impl MediaFileRecord {
    pub(super) fn provenance(&self) -> Provenance {
        Provenance::from_stored(
            self.provenance.as_deref(),
            self.provenance_detail.as_deref(),
        )
    }

    pub(super) fn replication(&self) -> Replication {
        self.replication.unwrap_or(Replication::LocalOnly)
    }

    /// The provider-acquisition budget counts provider downloads only, and only they are
    /// evicted to keep it (D145). An operator import or a file of unknown origin is the
    /// user's own original; a mirror copy follows placement eviction (D112).
    fn budgeted(&self) -> bool {
        matches!(self.provenance(), Provenance::ProviderDownload { .. })
    }

    /// Whether any path may remove this file's bytes: only bytes this core can get back, a
    /// provider download (from its provider) or a mirror copy (from its origin). Never an
    /// operator import and never a file of unknown origin (D145).
    pub(super) fn removable(&self) -> bool {
        matches!(
            self.provenance(),
            Provenance::ProviderDownload { .. } | Provenance::Mirror { .. }
        )
    }
}

/// What an import knows about a new file besides its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOrigin {
    pub track_id: String,
    pub format: Option<String>,
    pub pinned: bool,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMediaFile {
    pub id: String,
    pub absolute_path: PathBuf,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyMediaFile {
    pub id: String,
    pub absolute_path: PathBuf,
    pub bytes: u64,
    pub format: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eviction {
    pub removed_media_file_ids: Vec<String>,
    pub bytes_after: u64,
}

#[derive(Clone)]
pub struct LocalMediaStore {
    pub(super) store: Store,
    pub(super) root: PathBuf,
}

impl LocalMediaStore {
    pub fn open(store: Store) -> Result<Self, MediaStoreError> {
        let root = store.state_dir().join("media");
        fs::create_dir_all(root.join("quarantine"))?;
        Ok(LocalMediaStore { store, root })
    }

    pub(crate) fn inspect(store: Store) -> Self {
        let root = store.state_dir().join("media");
        LocalMediaStore { store, root }
    }

    /// Unlike serving, inspection does not touch access times or quarantine bytes.
    pub(crate) fn verified_exists(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<bool, MediaStoreError> {
        let Some(record) = self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(false);
        };
        let path = self.root.join(record.path);
        Ok(record.status == MediaFileStatus::Ready
            && path.is_file()
            && checksum(&path).is_ok_and(|value| value == record.checksum))
    }

    /// Copy `source` into the media folder and build its ready row, without committing it:
    /// the caller commits the row with its candidate in one write
    /// (`CandidateRepository::add_file_with_local`), and removes the file if that fails.
    pub fn stage_import(
        &self,
        account: &AccountId,
        source: &Path,
        origin: FileOrigin,
        updated_by: &str,
    ) -> Result<(ImportedMediaFile, StoreWrite), MediaStoreError> {
        let FileOrigin {
            track_id,
            format,
            pinned,
            provenance,
        } = origin;
        let id = crate::ambient::ulid().to_string();
        let account_dir = self.root.join(safe_segment(account.as_str()));
        fs::create_dir_all(&account_dir)?;
        let extension = format.as_deref().and_then(safe_extension).or_else(|| {
            source
                .extension()
                .and_then(|extension| extension.to_str())
                .and_then(safe_extension)
        });
        let filename = match extension {
            Some(extension) => format!("{id}.{extension}"),
            None => id.clone(),
        };
        let destination = account_dir.join(filename);
        let temporary = account_dir.join(format!(".{id}.partial"));
        crate::ambient::durable(&destination)?;
        fs::copy(source, &temporary)?;
        File::open(&temporary)?.sync_all()?;
        let checksum = checksum(&temporary)?;
        let bytes = temporary.metadata()?.len();
        fs::rename(&temporary, &destination)?;

        let timestamp = now();
        let relative = destination
            .strip_prefix(&self.root)
            .expect("destination is beneath media root")
            .to_string_lossy()
            .into_owned();
        let record = MediaFileRecord {
            id: id.clone(),
            account_id: String::new(),
            path: relative,
            bytes,
            checksum,
            format,
            last_accessed_at: timestamp.clone(),
            pinned,
            status: MediaFileStatus::Ready,
            quarantined_at: None,
            track_id: Some(track_id),
            replication: Some(default_replication(&provenance)),
            provenance: provenance.kind().map(str::to_owned),
            provenance_detail: provenance.detail().map(str::to_owned),
            provenance_evidence: None,
            withdrawn: None,
            mirror_version: None,
            mirror_proof: None,
            revision: 1,
            updated_by: updated_by.into(),
            updated_at: timestamp,
        };
        let row = Store::write(schema::MEDIA_FILES, id.clone(), &record)?;
        Ok((
            ImportedMediaFile {
                id,
                absolute_path: destination,
                bytes,
            },
            row,
        ))
    }

    /// Verify and return a file ready for serving. A mismatch quarantines it and returns
    /// `None`, so callers cannot accidentally serve bytes after detecting corruption.
    pub fn ready(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<ReadyMediaFile>, MediaStoreError> {
        let Some(mut record) =
            self.store
                .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(None);
        };
        if record.status != MediaFileStatus::Ready {
            return Ok(None);
        }
        let path = self.root.join(&record.path);
        match matches_digest(&path, &record.checksum, record.bytes) {
            Ok(true) => (),
            Ok(false) => {
                self.quarantine(account, &mut record)?;
                return Ok(None);
            }
            Err(_) => return Ok(None),
        }

        record.last_accessed_at = now();
        record.revision += 1;
        record.updated_by = "system".into();
        record.updated_at = now();
        self.store.put(schema::MEDIA_FILES, account, id, &record)?;

        Ok(Some(ReadyMediaFile {
            id: record.id,
            absolute_path: path,
            bytes: record.bytes,
            format: record.format,
        }))
    }

    /// A ready file as a listing states it: the row says ready and a regular file of the
    /// recorded length is at its path. Reads no bytes and writes nothing, so listing a
    /// whole library costs one stat per file. Serving ([`Self::ready`]) still verifies the
    /// digest, touches the access time and quarantines a file whose bytes changed.
    pub fn listed(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<ReadyMediaFile>, MediaStoreError> {
        let Some(record) = self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(None);
        };
        if record.status != MediaFileStatus::Ready {
            return Ok(None);
        }
        let path = self.root.join(&record.path);
        let present = fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() == record.bytes);
        Ok(present.then_some(ReadyMediaFile {
            id: record.id,
            absolute_path: path,
            bytes: record.bytes,
            format: record.format,
        }))
    }

    pub fn touch(
        &self,
        account: &AccountId,
        id: &str,
        updated_by: &str,
    ) -> Result<bool, MediaStoreError> {
        let Some(mut record) =
            self.store
                .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(false);
        };
        record.last_accessed_at = now();
        record.revision += 1;
        record.updated_by = updated_by.into();
        record.updated_at = now();
        self.store.put(schema::MEDIA_FILES, account, id, &record)?;
        Ok(true)
    }

    pub fn status(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<MediaFileStatus>, MediaStoreError> {
        Ok(self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
            .map(|record| record.status))
    }

    pub fn exists(&self, account: &AccountId, id: &str) -> Result<bool, MediaStoreError> {
        let Some(record) = self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(false);
        };
        Ok(record.status == MediaFileStatus::Ready && self.root.join(record.path).is_file())
    }

    pub fn delete(&self, account: &AccountId, id: &str) -> Result<bool, MediaStoreError> {
        let Some(record) = self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?
        else {
            return Ok(false);
        };
        if !record.removable() {
            return Err(MediaStoreError::Irreplaceable(record.id));
        }
        match fs::remove_file(self.root.join(record.path)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        self.store.delete(schema::MEDIA_FILES, account, id)?;
        Ok(true)
    }

    pub fn quarantine_path(&self, id: &str) -> PathBuf {
        self.root.join("quarantine").join(id)
    }

    pub fn evict(
        &self,
        account: &AccountId,
        budget: u64,
        retain: &BTreeSet<String>,
    ) -> Result<Eviction, MediaStoreError> {
        let records = self
            .store
            .list::<MediaFileRecord>(schema::MEDIA_FILES, account)?;
        let mut total: u64 = records
            .iter()
            .filter(|record| record.status == MediaFileStatus::Ready && record.budgeted())
            .map(|record| record.bytes)
            .sum();
        let mut candidates: Vec<_> = records
            .into_iter()
            .filter(|record| {
                record.status == MediaFileStatus::Ready
                    && record.budgeted()
                    && record.removable()
                    && !record.pinned
                    && !retain.contains(&record.id)
            })
            .collect();
        candidates.sort_by(|left, right| {
            left.last_accessed_at
                .cmp(&right.last_accessed_at)
                .then_with(|| left.id.cmp(&right.id))
        });

        let mut removed = Vec::new();
        for record in candidates {
            if total <= budget {
                break;
            }
            let bytes = record.bytes;
            let id = record.id.clone();
            // One line per eviction, so an audit never depends on a row that is gone.
            tracing::info!(
                media_file_id = %id,
                track_id = record.track_id.as_deref().unwrap_or(""),
                provenance = record.provenance.as_deref().unwrap_or("unknown"),
                bytes,
                "evicted a media file to keep the provider-acquisition budget"
            );
            self.forget(account, record, "system")?;
            total = total.saturating_sub(bytes);
            removed.push(id);
        }

        Ok(Eviction {
            removed_media_file_ids: removed,
            bytes_after: total,
        })
    }

    /// Remove a file's bytes. A file that may have been announced to peers keeps its row
    /// as `released`; any other row is deleted. Refuses a file that is not
    /// [`MediaFileRecord::removable`].
    pub(super) fn forget(
        &self,
        account: &AccountId,
        mut record: MediaFileRecord,
        updated_by: &str,
    ) -> Result<(), MediaStoreError> {
        if !record.removable() {
            return Err(MediaStoreError::Irreplaceable(record.id));
        }
        match fs::remove_file(self.root.join(&record.path)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if record.replication() == Replication::Replicate || record.withdrawn == Some(true) {
            record.status = MediaFileStatus::Released;
            record.revision += 1;
            record.updated_by = updated_by.into();
            record.updated_at = now();
            let id = record.id.clone();
            self.store.put(schema::MEDIA_FILES, account, &id, &record)?;
        } else {
            self.store
                .delete(schema::MEDIA_FILES, account, &record.id)?;
        }
        Ok(())
    }

    fn quarantine(
        &self,
        account: &AccountId,
        record: &mut MediaFileRecord,
    ) -> Result<(), MediaStoreError> {
        let source = self.root.join(&record.path);
        let destination = self.quarantine_path(&record.id);
        if source.is_file() {
            fs::rename(source, &destination)?;
        }
        let timestamp = now();
        record.path = destination
            .strip_prefix(&self.root)
            .expect("quarantine is beneath media root")
            .to_string_lossy()
            .into_owned();
        record.status = MediaFileStatus::Quarantined;
        record.quarantined_at = Some(timestamp.clone());
        record.revision += 1;
        record.updated_by = "system".into();
        record.updated_at = timestamp;
        self.store
            .put(schema::MEDIA_FILES, account, &record.id, record)?;
        Ok(())
    }
}

/// Only a completed hash can establish corruption. A matching digest with a
/// conflicting length indicates inconsistent metadata, not disposable bytes.
pub(crate) fn matches_digest(path: &Path, digest: &str, bytes: u64) -> std::io::Result<bool> {
    let metadata = path.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::Error::other("expected a regular media file"));
    }
    if checksum(path)? != digest {
        return Ok(false);
    }
    if metadata.len() != bytes {
        return Err(std::io::Error::other("media length disagrees with digest"));
    }
    Ok(true)
}

pub(crate) fn checksum(path: &Path) -> Result<String, std::io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

pub(super) fn safe_extension(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric()))
    .then_some(value)
}

pub(super) fn safe_segment(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        value.to_string()
    } else {
        blake3::hash(value.as_bytes()).to_hex().to_string()
    }
}

pub(super) fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}
