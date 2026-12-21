//! Media files as the media mirror sees them, and verified mirror copies (D70–D74).
//!
//! A mirror copy is published in one direction only: the verified partial file is renamed
//! to its final path, then its row is written, then its candidate. Until the candidate
//! exists, nothing lists or plays it. Each step is idempotent, so a crash between steps
//! is finished by the next publication of the same version: a final file that is already
//! in place and matches the digest is reused, and a row without a candidate gets one.
//!
//! The final path of a copy is derived from (account, origin, version), so a retry never
//! leaves a second file. The row id is fresh for every publication, so the held and
//! released records of an earlier copy never name a later one.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::db::schema;
use crate::db::store::AccountId;

use super::candidates::{CandidateLocation, CandidateRepository, LocalFileCandidate};
use super::fidelity::Fidelity;
use super::provenance::{Provenance, Replication};
use super::store::{
    matches_digest, now, safe_extension, safe_segment, LocalMediaStore, MediaFileRecord,
    MediaFileStatus, MediaStoreError,
};
use super::MediaError;

/// One media file row with what the mirror needs to describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldFile {
    pub id: String,
    /// Absent only for a row from before D70 that has no local candidate either.
    pub track_id: Option<String>,
    pub bytes: u64,
    /// blake3, lowercase hex.
    pub checksum: String,
    pub format: Option<String>,
    pub fidelity: Fidelity,
    pub status: MediaFileStatus,
    pub provenance: Provenance,
    pub replication: Replication,
    pub withdrawn: bool,
    /// When playback last served the file; eviction goes least recently played first (D112).
    pub last_accessed_at: String,
    /// For a row from before D70: the evidence its classification used, or `none` (D78).
    pub provenance_evidence: Option<String>,
    /// For a mirror copy: the origin's version id and its signed manifest record.
    pub mirror_version: Option<String>,
    pub mirror_proof: Option<String>,
    /// True when a local candidate names the file, so playback can use it.
    pub playable: bool,
    pub absolute_path: PathBuf,
}

/// A verified copy to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyInput {
    pub track_id: String,
    pub origin: String,
    pub version: String,
    pub digest: String,
    pub bytes: u64,
    pub format: Option<String>,
    pub fidelity: Fidelity,
    /// The origin's signed manifest record, as JSON, kept unchanged.
    pub proof: String,
}

const NO_FIDELITY: Fidelity = Fidelity {
    lossless: false,
    bitrate_kbps: None,
    sample_rate_hz: None,
};

impl LocalMediaStore {
    fn account_dir(&self, account: &AccountId) -> PathBuf {
        self.root.join(safe_segment(account.as_str()))
    }

    /// Unfinished mirror transfers of one account. Nothing here is ever served.
    pub fn mirror_partials(&self, account: &AccountId) -> PathBuf {
        self.account_dir(account).join(".mirror-partials")
    }

    /// The one final path of a copy of (origin, version) for this account.
    pub fn copy_path(
        &self,
        account: &AccountId,
        origin: &str,
        version: &str,
        format: Option<&str>,
    ) -> PathBuf {
        let mut hash = blake3::Hasher::new();
        for part in [account.as_str(), origin, version] {
            hash.update(&(part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        let stem = format!("mirror-{}", &hash.finalize().to_hex()[..32]);
        let name = match format
            .and_then(|f| f.split('/').next())
            .and_then(safe_extension)
        {
            Some(extension) => format!("{stem}.{extension}"),
            None => stem,
        };
        self.account_dir(account).join(name)
    }

    fn records(&self, account: &AccountId) -> Result<Vec<MediaFileRecord>, MediaStoreError> {
        Ok(self
            .store
            .list::<MediaFileRecord>(schema::MEDIA_FILES, account)?)
    }

    fn record(
        &self,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<MediaFileRecord>, MediaStoreError> {
        Ok(self
            .store
            .get::<MediaFileRecord>(schema::MEDIA_FILES, account, id)?)
    }

    fn put_record(
        &self,
        account: &AccountId,
        record: &MediaFileRecord,
    ) -> Result<(), MediaStoreError> {
        self.store
            .put(schema::MEDIA_FILES, account, &record.id, record)?;
        Ok(())
    }
}

/// Every media file row of the account, joined with its local candidates.
pub(super) fn held_files(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
) -> Result<Vec<HeldFile>, MediaError> {
    let locals = candidates.locals(account)?;
    let records = local.records(account)?;
    Ok(records
        .into_iter()
        .map(|record| {
            let candidate = locals.iter().find(|c| {
                matches!(&c.location, CandidateLocation::Local { media_file_id } if *media_file_id == record.id)
            });
            HeldFile {
                track_id: record
                    .track_id
                    .clone()
                    .or_else(|| candidate.map(|c| c.track_id.clone())),
                bytes: record.bytes,
                checksum: record.checksum.clone(),
                format: candidate
                    .and_then(|c| c.format.clone())
                    .or_else(|| record.format.clone()),
                fidelity: candidate.map_or(NO_FIDELITY, |c| c.fidelity),
                status: record.status,
                provenance: record.provenance(),
                replication: record.replication(),
                withdrawn: record.withdrawn.unwrap_or(false),
                last_accessed_at: record.last_accessed_at.clone(),
                provenance_evidence: record.provenance_evidence.clone(),
                mirror_version: record.mirror_version.clone(),
                mirror_proof: record.mirror_proof.clone(),
                playable: candidate.is_some(),
                absolute_path: local.root.join(&record.path),
                id: record.id,
            }
        })
        .collect())
}

/// Publish a verified copy (see the module comment for the order of steps).
pub(super) fn publish(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
    input: CopyInput,
    partial: &Path,
    updated_by: &str,
) -> Result<String, MediaError> {
    // The manifest names the track its origin signed; a merge here may have retired it.
    let mut input = input;
    input.track_id = crate::db::aliases::canonical(&local.store, account, &input.track_id)
        .map_err(MediaStoreError::from)?;
    let target = local.copy_path(
        account,
        &input.origin,
        &input.version,
        input.format.as_deref(),
    );
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(MediaStoreError::from)?;
    }
    if partial.is_file() {
        // A peer stream can publish outside settlement. Do not rename over a
        // copy whose contents we cannot read, even when a new transfer finished.
        if target.try_exists().map_err(MediaStoreError::from)? {
            matches_digest(&target, &input.digest, input.bytes).map_err(MediaStoreError::from)?;
        }
        crate::ambient::durable(&target).map_err(MediaStoreError::from)?;
        fs::rename(partial, &target).map_err(MediaStoreError::from)?;
        if let Some(parent) = target.parent() {
            fs::File::open(parent)
                .and_then(|dir| dir.sync_all())
                .map_err(MediaStoreError::from)?;
        }
    }
    let intact =
        matches_digest(&target, &input.digest, input.bytes).map_err(MediaStoreError::from)?;
    if !intact {
        let _ = fs::remove_file(&target);
        return Err(MediaStoreError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "the copy does not match its manifest",
        ))
        .into());
    }
    let origin = Provenance::Mirror {
        origin: input.origin.clone(),
    };
    let existing = local.records(account)?.into_iter().find(|r| {
        r.status == MediaFileStatus::Ready
            && r.provenance() == origin
            && r.mirror_version.as_deref() == Some(input.version.as_str())
    });
    let candidate = |id: &str| LocalFileCandidate {
        media_file_id: id.to_string(),
        format: input.format.clone(),
        fidelity: input.fidelity,
        provenance: origin.clone(),
    };
    let id = match existing {
        Some(record) => record.id,
        None => {
            let timestamp = now();
            let record = MediaFileRecord {
                id: crate::ambient::ulid().to_string(),
                account_id: String::new(),
                path: target
                    .strip_prefix(&local.root)
                    .expect("copy is beneath media root")
                    .to_string_lossy()
                    .into_owned(),
                bytes: input.bytes,
                checksum: input.digest.clone(),
                format: input.format.clone(),
                last_accessed_at: timestamp.clone(),
                // A copy stays until it is released explicitly; readiness relies on it.
                pinned: true,
                status: MediaFileStatus::Ready,
                quarantined_at: None,
                track_id: Some(input.track_id.clone()),
                provenance: origin.kind().map(str::to_owned),
                provenance_detail: origin.detail().map(str::to_owned),
                provenance_evidence: None,
                replication: Some(Replication::Replicate),
                withdrawn: None,
                mirror_version: Some(input.version.clone()),
                mirror_proof: Some(input.proof.clone()),
                revision: 1,
                updated_by: updated_by.into(),
                updated_at: timestamp,
            };
            // The row and its candidate commit together, as for an import.
            let row =
                crate::db::store::Store::write(schema::MEDIA_FILES, record.id.clone(), &record)
                    .map_err(MediaStoreError::from)?;
            candidates.add_file_with_local(
                account,
                row,
                &input.track_id,
                candidate(&record.id),
                updated_by,
            )?;
            return Ok(record.id);
        }
    };
    // A row from an earlier crash between the two writes (before they were one): name it.
    let named = candidates.locals(account)?.into_iter().any(|c| {
        matches!(&c.location, CandidateLocation::Local { media_file_id } if *media_file_id == id)
    });
    if !named {
        candidates.add_local(account, &input.track_id, candidate(&id), updated_by)?;
    }
    Ok(id)
}

/// Stop playing a file and remove its bytes; a copy keeps a `released` row.
pub(super) fn release(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
    id: &str,
    updated_by: &str,
) -> Result<bool, MediaError> {
    let Some(record) = local.record(account, id)? else {
        return Ok(false);
    };
    // Refuse before the candidate goes, so an original stays playable (D145).
    if !record.removable() {
        return Err(MediaStoreError::Irreplaceable(record.id).into());
    }
    candidates.remove_for_media_files(account, &[id.to_string()].into_iter().collect())?;
    if record.status == MediaFileStatus::Released {
        return Ok(false);
    }
    local.forget(account, record, updated_by)?;
    Ok(true)
}

/// The operator's grant or withdrawal of permission for one original file.
#[derive(Debug, thiserror::Error)]
pub enum PermitError {
    #[error("no media file '{0}' in this account")]
    Unknown(String),
    #[error("'{0}' is a mirror copy; it follows its origin's manifest")]
    Copy(String),
    #[error("'{0}' is not a kind of original file (operatorImport, providerDownload, unknown)")]
    Kind(String),
    /// Its origin signed a withdrawal, which is never taken back (D72, D99): copying it
    /// again needs a new version, a fresh import of the file.
    #[error("'{0}' was withdrawn; import the file again to offer it as a new version")]
    Withdrawn(String),
    #[error(transparent)]
    Media(#[from] MediaError),
}

pub(super) fn set_permission(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
    id: &str,
    permit: bool,
    updated_by: &str,
) -> Result<Replication, PermitError> {
    let mut record = local
        .record(account, id)
        .map_err(MediaError::from)?
        .ok_or_else(|| PermitError::Unknown(id.into()))?;
    if matches!(record.provenance(), Provenance::Mirror { .. }) {
        return Err(PermitError::Copy(id.into()));
    }
    if permit && withdrawn(&record) {
        return Err(PermitError::Withdrawn(id.into()));
    }
    let was = record.replication();
    let now_replication = if permit {
        record.withdrawn = None;
        Replication::Replicate
    } else {
        if was == Replication::Replicate {
            record.withdrawn = Some(true);
        }
        Replication::LocalOnly
    };
    record.replication = Some(now_replication);
    record.revision += 1;
    record.updated_by = updated_by.into();
    record.updated_at = now();
    let file_row = crate::db::store::Store::write(schema::MEDIA_FILES, id.to_string(), &record)
        .map_err(MediaStoreError::from)
        .map_err(MediaError::from)?;
    candidates
        .set_replication(account, id, file_row, now_replication, updated_by)
        .map_err(MediaError::from)?;
    Ok(now_replication)
}

/// A permitted original whose origin signed a withdrawal: never offered again (D99).
fn withdrawn(record: &MediaFileRecord) -> bool {
    record.withdrawn == Some(true)
}

/// One file a bulk grant or withdrawal changes (or, in a dry run, would change).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermitChange {
    pub file: String,
    pub track: Option<String>,
    pub bytes: u64,
    pub from: Replication,
    pub to: Replication,
}

/// Grant or take back copy permission for every original of one provenance kind
/// (`operatorImport`, `providerDownload` or `unknown`). A dry run lists the changes only.
pub(super) fn set_permission_by_kind(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
    kind: &str,
    permit: bool,
    dry_run: bool,
    updated_by: &str,
) -> Result<Vec<PermitChange>, PermitError> {
    if !matches!(kind, "operatorImport" | "providerDownload" | "unknown") {
        return Err(PermitError::Kind(kind.into()));
    }
    let to = if permit {
        Replication::Replicate
    } else {
        Replication::LocalOnly
    };
    let changes: Vec<PermitChange> = local
        .records(account)
        .map_err(MediaError::from)?
        .into_iter()
        .filter(|r| r.provenance().kind().unwrap_or("unknown") == kind)
        .filter(|r| r.replication() != to)
        // A withdrawn original stays withdrawn: a grant skips it (D99).
        .filter(|r| !(permit && withdrawn(r)))
        .map(|r| PermitChange {
            file: r.id.clone(),
            track: r.track_id.clone(),
            bytes: r.bytes,
            from: r.replication(),
            to,
        })
        .collect();
    if !dry_run {
        for change in &changes {
            set_permission(local, candidates, account, &change.file, permit, updated_by)?;
        }
    }
    Ok(changes)
}

/// First step of releasing a copy in two steps (D112): it stops playing and its row says
/// released, so the next export signs the release while the bytes are still here. The
/// bytes go in [`finish_releases`].
pub(super) fn begin_release(
    local: &LocalMediaStore,
    candidates: &CandidateRepository,
    account: &AccountId,
    id: &str,
    updated_by: &str,
) -> Result<bool, MediaError> {
    let Some(mut record) = local.record(account, id)? else {
        return Ok(false);
    };
    if !record.removable() {
        return Err(MediaStoreError::Irreplaceable(record.id).into());
    }
    candidates.remove_for_media_files(account, &[id.to_string()].into_iter().collect())?;
    if record.status == MediaFileStatus::Released {
        return Ok(false);
    }
    record.status = MediaFileStatus::Released;
    record.revision += 1;
    record.updated_by = updated_by.into();
    record.updated_at = now();
    local.put_record(account, &record)?;
    Ok(true)
}

/// Second step: remove the bytes of released copies that are still on disk, also after a
/// crash between the steps. A path a ready row names again (the same version copied anew)
/// is kept.
pub(super) fn finish_releases(
    local: &LocalMediaStore,
    account: &AccountId,
) -> Result<usize, MediaError> {
    let records = local.records(account)?;
    let live: BTreeSet<&str> = records
        .iter()
        .filter(|r| r.status != MediaFileStatus::Released)
        .map(|r| r.path.as_str())
        .collect();
    let mut removed = 0;
    for record in records.iter().filter(|r| {
        r.status == MediaFileStatus::Released
            && matches!(r.provenance(), Provenance::Mirror { .. })
            && !live.contains(r.path.as_str())
    }) {
        match fs::remove_file(local.root.join(&record.path)) {
            Ok(()) => removed += 1,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(MediaStoreError::from(error).into()),
        }
    }
    Ok(removed)
}
