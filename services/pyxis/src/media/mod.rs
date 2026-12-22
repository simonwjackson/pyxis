//! Deep media module: candidate registration, fidelity resolution and local file storage.

pub mod candidates;
pub mod copies;
pub mod fidelity;
pub mod import_local;
pub mod legacy;
pub mod mime;
pub mod peers;
pub mod probe;
pub mod provenance;
pub mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::db::store::{AccountId, Store};

pub use candidates::{
    CandidateLocation, CandidateMetadata, MediaCandidate, PluginCandidateInput, ResolveOutcome,
    ResolvedCandidate, ResolvedLocation,
};
pub use copies::{CopyInput, HeldFile, PermitChange, PermitError};
pub use fidelity::Fidelity;
pub use mime::media_mime_type;
pub use peers::{is_peer_candidate, PeerFile, PeerOffer, PeerSource};
pub use provenance::{Provenance, Replication};
pub use store::MediaFileStatus;

use candidates::{CandidateError, CandidateRepository};
use store::{Eviction, FileOrigin, LocalMediaStore, MediaStoreError};

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error(transparent)]
    Candidate(#[from] CandidateError),
    #[error(transparent)]
    Store(#[from] MediaStoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCandidateInput {
    pub format: Option<String>,
    pub fidelity: Fidelity,
    pub pinned: bool,
}

impl LocalCandidateInput {
    pub fn lossless(format: &str, pinned: bool) -> Self {
        LocalCandidateInput {
            format: Some(format.into()),
            fidelity: Fidelity {
                lossless: true,
                bitrate_kbps: None,
                sample_rate_hz: None,
            },
            pinned,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedLocalCandidate {
    pub candidate: MediaCandidate,
    pub media_file_id: String,
    pub absolute_path: PathBuf,
    pub bytes: u64,
}

#[derive(Clone)]
pub struct Media {
    candidates: CandidateRepository,
    local: LocalMediaStore,
    /// Members' verified copies, once federation registers them (D113).
    peers: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn PeerSource>>>,
}

impl Media {
    /// Open the media store. Rows from before provenance existed are classified once from
    /// the evidence the store holds (D78).
    pub fn open(store: Store) -> Result<Self, MediaError> {
        let local = LocalMediaStore::open(store.clone())?;
        legacy::classify(&local)?;
        Ok(Media {
            candidates: CandidateRepository::new(store),
            local,
            peers: Default::default(),
        })
    }

    pub(crate) fn inspect(store: Store) -> Self {
        Media {
            candidates: CandidateRepository::new(store.clone()),
            local: LocalMediaStore::inspect(store),
            peers: Default::default(),
        }
    }

    pub(crate) fn best_local_fidelity(
        &self,
        account: &AccountId,
        track_id: &str,
    ) -> Result<Option<Fidelity>, MediaError> {
        Ok(self
            .candidates
            .best_local_fidelity(account, track_id, &self.local)?)
    }

    pub fn add_plugin_candidate(
        &self,
        account: &AccountId,
        track_id: &str,
        input: PluginCandidateInput,
        updated_by: &str,
    ) -> Result<MediaCandidate, MediaError> {
        Ok(self
            .candidates
            .add_plugin(account, track_id, input, updated_by)?)
    }

    /// Register a listing's source recordings without waiting for the commit: they play
    /// at once, and a writer thread makes them durable right after.
    pub fn ensure_plugin_candidates_soon(
        &self,
        account: &AccountId,
        inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)>,
        updated_by: &str,
    ) -> Result<Vec<MediaCandidate>, MediaError> {
        Ok(self
            .candidates
            .ensure_plugins_soon(account, inputs, updated_by)?)
    }

    /// Wait up to `limit` for recordings registered soon to be durable. False if not.
    pub fn settle_candidates(&self, limit: std::time::Duration) -> bool {
        self.candidates.settle(limit)
    }

    /// While the guard lives, recordings registered soon are not committed (tests).
    #[doc(hidden)]
    pub fn hold_candidate_commits(&self) -> std::sync::MutexGuard<'_, ()> {
        self.candidates.hold_commits()
    }

    /// Register many source recordings in one durable commit. There is no one-track form:
    /// a commit per track made a search page cost a commit per result.
    pub fn ensure_plugin_candidates(
        &self,
        account: &AccountId,
        inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)>,
        updated_by: &str,
    ) -> Result<Vec<MediaCandidate>, MediaError> {
        Ok(self
            .candidates
            .ensure_plugins(account, inputs, updated_by)?)
    }

    /// Import a file whose provenance the caller does not state. It is recorded as
    /// unknown, so it is never copied to a peer by default (D70).
    pub fn import_local_candidate(
        &self,
        account: &AccountId,
        track_id: &str,
        source: &Path,
        input: LocalCandidateInput,
        updated_by: &str,
    ) -> Result<ImportedLocalCandidate, MediaError> {
        self.import_local_candidate_from(
            account,
            track_id,
            source,
            input,
            Provenance::Unknown,
            updated_by,
        )
    }

    /// Import a file and record where it came from. The permission follows the policy in
    /// [`provenance::default_replication`].
    pub fn import_local_candidate_from(
        &self,
        account: &AccountId,
        track_id: &str,
        source: &Path,
        input: LocalCandidateInput,
        provenance: Provenance,
        updated_by: &str,
    ) -> Result<ImportedLocalCandidate, MediaError> {
        let (imported, row) = self.local.stage_import(
            account,
            source,
            FileOrigin {
                track_id: track_id.into(),
                format: input.format.clone(),
                pinned: input.pinned,
                provenance: provenance.clone(),
            },
            updated_by,
        )?;
        // The row and its candidate commit together: a crash leaves both or neither.
        let candidate = match self.candidates.add_file_with_local(
            account,
            row,
            track_id,
            candidates::LocalFileCandidate {
                media_file_id: imported.id.clone(),
                format: input.format,
                fidelity: input.fidelity,
                provenance,
            },
            updated_by,
        ) {
            Ok(candidate) => candidate,
            Err(error) => {
                let _ = std::fs::remove_file(&imported.absolute_path);
                return Err(error.into());
            }
        };

        Ok(ImportedLocalCandidate {
            candidate,
            media_file_id: imported.id,
            absolute_path: imported.absolute_path,
            bytes: imported.bytes,
        })
    }

    pub fn resolve_id(
        &self,
        account: &AccountId,
        track_id: &str,
        candidate_id: &str,
        live_plugin_ids: &BTreeSet<String>,
    ) -> Result<ResolveOutcome, MediaError> {
        Ok(self.candidates.resolve_id(
            account,
            track_id,
            candidate_id,
            live_plugin_ids,
            &self.local,
        )?)
    }

    pub fn resolve(
        &self,
        account: &AccountId,
        track_id: &str,
        live_plugin_ids: &BTreeSet<String>,
    ) -> Result<ResolveOutcome, MediaError> {
        Ok(self
            .candidates
            .resolve(account, track_id, live_plugin_ids, &self.local)?)
    }

    /// The one fallback rule of playback (D88), used by `/stream` and the output path: when
    /// `failed` is a provider candidate whose stream failed before its first byte, the best
    /// verified local candidate of the track, if any. Never for a local candidate.
    pub fn fallback_local(
        &self,
        account: &AccountId,
        track_id: &str,
        failed: &ResolvedCandidate,
    ) -> Result<Option<ResolvedCandidate>, MediaError> {
        if !matches!(failed.location, ResolvedLocation::Plugin { .. }) {
            return Ok(None);
        }
        Ok(self
            .candidates
            .resolve_local(account, track_id, &self.local)?
            .ready())
    }

    /// Register the source of members' copies (D113). Once; later calls change nothing.
    pub fn set_peer_source(&self, source: std::sync::Arc<dyn PeerSource>) {
        let _ = self.peers.set(source);
    }

    /// The best version a member can stream for each track, read from local state only.
    /// Callers ask only for tracks without a verified local copy (D113).
    pub fn peer_offers(
        &self,
        account: &AccountId,
        track_ids: &[String],
    ) -> BTreeMap<String, PeerOffer> {
        self.peers
            .get()
            .map(|source| source.offers(account, track_ids))
            .unwrap_or_default()
    }

    /// Fetch and verify one peer candidate; `None` with federation off.
    pub fn peer_fetch(&self, account: &AccountId, offer_id: &str) -> Option<peers::PeerFetch> {
        self.peers
            .get()
            .map(|source| source.fetch(account.clone(), offer_id.to_string()))
    }

    /// The local candidate that names a media file, if any.
    pub fn candidate_of_file(&self, account: &AccountId, media_file_id: &str) -> Option<String> {
        self.candidates
            .locals(account)
            .ok()?
            .into_iter()
            .find(|c| matches!(&c.location, CandidateLocation::Local { media_file_id: id } if id == media_file_id))
            .map(|c| c.id)
    }

    /// `resolve` for many tracks at once, with one read of the candidates.
    pub fn resolve_many<'a>(
        &self,
        account: &AccountId,
        track_ids: impl IntoIterator<Item = &'a str>,
        live_plugin_ids: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, ResolveOutcome>, MediaError> {
        Ok(self
            .candidates
            .resolve_many(account, track_ids, live_plugin_ids, &self.local)?)
    }

    pub fn touch_local(
        &self,
        account: &AccountId,
        media_file_id: &str,
        updated_by: &str,
    ) -> Result<bool, MediaError> {
        Ok(self.local.touch(account, media_file_id, updated_by)?)
    }

    pub fn local_exists(
        &self,
        account: &AccountId,
        media_file_id: &str,
    ) -> Result<bool, MediaError> {
        Ok(self.local.exists(account, media_file_id)?)
    }

    pub fn local_status(
        &self,
        account: &AccountId,
        media_file_id: &str,
    ) -> Result<Option<MediaFileStatus>, MediaError> {
        Ok(self.local.status(account, media_file_id)?)
    }

    /// Every media file row of the account as the media mirror sees it.
    pub fn held_files(&self, account: &AccountId) -> Result<Vec<HeldFile>, MediaError> {
        copies::held_files(&self.local, &self.candidates, account)
    }

    /// Tracks with at least one provider stream candidate.
    pub fn tracks_with_streams(&self, account: &AccountId) -> Result<BTreeSet<String>, MediaError> {
        Ok(self.candidates.tracks_with_streams(account)?)
    }

    /// The media directory; its filesystem is the one whose free space copies use (D111).
    pub fn media_root(&self) -> PathBuf {
        self.local.root.clone()
    }

    /// Where unfinished mirror transfers of the account live. Never served.
    pub fn mirror_partials(&self, account: &AccountId) -> PathBuf {
        self.local.mirror_partials(account)
    }

    /// The final path a copy of (origin, version) is published to.
    pub fn copy_path(
        &self,
        account: &AccountId,
        origin: &str,
        version: &str,
        format: Option<&str>,
    ) -> PathBuf {
        self.local.copy_path(account, origin, version, format)
    }

    /// Publish a verified mirror copy from `partial`; returns its media file id.
    pub fn publish_copy(
        &self,
        account: &AccountId,
        input: CopyInput,
        partial: &Path,
        updated_by: &str,
    ) -> Result<String, MediaError> {
        copies::publish(
            &self.local,
            &self.candidates,
            account,
            input,
            partial,
            updated_by,
        )
    }

    /// Release a copy in two steps (D112): first stop playing it and mark it released, so
    /// the release can be signed while the bytes remain; [`Media::finish_releases`] then
    /// removes the bytes.
    pub fn begin_release(
        &self,
        account: &AccountId,
        media_file_id: &str,
        updated_by: &str,
    ) -> Result<bool, MediaError> {
        copies::begin_release(
            &self.local,
            &self.candidates,
            account,
            media_file_id,
            updated_by,
        )
    }

    /// Remove the bytes of copies already released.
    pub fn finish_releases(&self, account: &AccountId) -> Result<usize, MediaError> {
        copies::finish_releases(&self.local, account)
    }

    /// Stop playing a file and drop its bytes; returns whether anything changed.
    pub fn release_file(
        &self,
        account: &AccountId,
        media_file_id: &str,
        updated_by: &str,
    ) -> Result<bool, MediaError> {
        copies::release(
            &self.local,
            &self.candidates,
            account,
            media_file_id,
            updated_by,
        )
    }

    /// The operator's grant (`permit`) or withdrawal of copy permission for an original.
    pub fn set_permission(
        &self,
        account: &AccountId,
        media_file_id: &str,
        permit: bool,
        updated_by: &str,
    ) -> Result<Replication, PermitError> {
        copies::set_permission(
            &self.local,
            &self.candidates,
            account,
            media_file_id,
            permit,
            updated_by,
        )
    }

    /// Grant or take back copy permission for every original of one provenance kind; a dry
    /// run only lists what would change.
    pub fn set_permission_by_kind(
        &self,
        account: &AccountId,
        kind: &str,
        permit: bool,
        dry_run: bool,
        updated_by: &str,
    ) -> Result<Vec<PermitChange>, PermitError> {
        copies::set_permission_by_kind(
            &self.local,
            &self.candidates,
            account,
            kind,
            permit,
            dry_run,
            updated_by,
        )
    }

    pub fn quarantine_path(&self, media_file_id: &str) -> PathBuf {
        self.local.quarantine_path(media_file_id)
    }

    pub fn evict(
        &self,
        account: &AccountId,
        budget: u64,
        retain: &BTreeSet<String>,
        _updated_by: &str,
    ) -> Result<Eviction, MediaError> {
        let eviction = self.local.evict(account, budget, retain)?;
        self.candidates.remove_for_media_files(
            account,
            &eviction.removed_media_file_ids.iter().cloned().collect(),
        )?;
        Ok(eviction)
    }
}
