//! Playable candidates and quality-first resolution.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};

use crate::db::store::{AccountId, Store, StoreError, StoreWrite};
use crate::db::{aliases, schema};

use super::fidelity::Fidelity;
use super::provenance::{default_replication, Provenance, Replication};
use super::store::{LocalMediaStore, MediaStoreError};

#[derive(Debug, thiserror::Error)]
pub enum CandidateError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Media(#[from] MediaStoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginCandidateInput {
    pub plugin_id: String,
    pub external_id: String,
    pub format: Option<String>,
    pub fidelity: Fidelity,
}

/// A local media file to register as a candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFileCandidate {
    pub media_file_id: String,
    pub format: Option<String>,
    pub fidelity: Fidelity,
    pub provenance: Provenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateLocation {
    Plugin {
        plugin_id: String,
        external_id: String,
    },
    Local {
        media_file_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateMetadata {
    pub title: String,
    pub artist: String,
    // ProseQL deep-merges objects. Persist None as null so rediscovery clears old values.
    pub album_title: Option<String>,
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaCandidate {
    pub metadata: Option<CandidateMetadata>,
    pub id: String,
    pub track_id: String,
    pub location: CandidateLocation,
    pub format: Option<String>,
    pub fidelity: Fidelity,
    pub discovered_at: String,
    /// Where the bytes come from (D70). A plugin candidate is a provider stream.
    pub provenance: Provenance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLocation {
    Plugin {
        plugin_id: String,
        external_id: String,
    },
    Local {
        media_file_id: String,
        absolute_path: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCandidate {
    pub id: String,
    pub track_id: String,
    pub location: ResolvedLocation,
    pub format: Option<String>,
    pub fidelity: Fidelity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    Ready(ResolvedCandidate),
    Unavailable,
}

impl ResolveOutcome {
    pub fn ready(self) -> Option<ResolvedCandidate> {
        match self {
            ResolveOutcome::Ready(candidate) => Some(candidate),
            ResolveOutcome::Unavailable => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidateRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<CandidateMetadata>,
    id: String,
    account_id: String,
    track_id: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media_file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    lossless: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample_rate_hz: Option<u32>,
    discovered_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provenance_detail: Option<String>,
    /// Absent means local only. For a local candidate the media file's own permission
    /// decides; this field states it beside the candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replication: Option<Replication>,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

// A sibling file: tests read src/media as one flat directory.
#[path = "candidate_pending.rs"]
mod pending;

#[derive(Clone)]
pub struct CandidateRepository {
    store: Store,
    mutation: Arc<Mutex<()>>,
    pending: pending::Pending,
}

type Created = Vec<(MediaCandidate, CandidateRecord)>;

impl CandidateRepository {
    pub fn new(store: Store) -> Self {
        CandidateRepository {
            pending: pending::Pending::start(store.clone()),
            store,
            mutation: Arc::new(Mutex::new(())),
        }
    }

    /// Register source recordings and commit them before answering.
    pub fn ensure_plugins(
        &self,
        account: &AccountId,
        inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)>,
        updated_by: &str,
    ) -> Result<Vec<MediaCandidate>, CandidateError> {
        let _guard = self.mutation.lock().expect("candidate mutation poisoned");
        let (candidates, created) = self.plan(account, inputs, updated_by)?;
        let records: Vec<_> = created.into_iter().map(|(c, r)| (c.id, r)).collect();
        self.store
            .put_batch(schema::TRACK_CANDIDATES, account, &records)?;
        Ok(candidates)
    }

    /// Register source recordings for a listing: they play at once and become durable
    /// right after, so the listing does not wait for a commit whose cost grows with the
    /// database (about 1.1-1.7 s of a new search on the real core, measured 2026-12-22).
    pub fn ensure_plugins_soon(
        &self,
        account: &AccountId,
        inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)>,
        updated_by: &str,
    ) -> Result<Vec<MediaCandidate>, CandidateError> {
        let _guard = self.mutation.lock().expect("candidate mutation poisoned");
        let (candidates, created) = self.plan(account, inputs, updated_by)?;
        self.pending.add(account, created);
        Ok(candidates)
    }

    /// Wait up to `limit` for candidates registered soon to be durable. False if not.
    pub fn settle(&self, limit: std::time::Duration) -> bool {
        self.pending.settle(limit)
    }

    /// While the guard lives, candidates registered soon stay in memory only (tests).
    #[doc(hidden)]
    pub fn hold_commits(&self) -> std::sync::MutexGuard<'_, ()> {
        self.pending.hold()
    }

    /// Which inputs are new or changed, without writing. Call under the mutation lock.
    fn plan(
        &self,
        account: &AccountId,
        inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)>,
        updated_by: &str,
    ) -> Result<(Vec<MediaCandidate>, Created), CandidateError> {
        let existing = self.list(account)?;
        let mut created = Vec::new();
        let mut candidates = Vec::with_capacity(inputs.len());
        for (track_id, input, metadata) in inputs {
            if let Some(candidate) = existing.iter().find(|candidate| {
                candidate.track_id == track_id
                    && matches!(
                        &candidate.location,
                        CandidateLocation::Plugin { plugin_id, external_id }
                            if plugin_id == &input.plugin_id && external_id == &input.external_id
                    )
            }) {
                let mut candidate = candidate.clone();
                if candidate.metadata.as_ref() != Some(&metadata) {
                    candidate.metadata = Some(metadata);
                    let record = candidate_record(&candidate, updated_by);
                    created.push((candidate.clone(), record));
                }
                candidates.push(candidate);
                continue;
            }
            let candidate = MediaCandidate {
                metadata: Some(metadata),
                id: crate::ambient::ulid().to_string(),
                track_id,
                provenance: Provenance::ProviderStream {
                    plugin_id: input.plugin_id.clone(),
                },
                location: CandidateLocation::Plugin {
                    plugin_id: input.plugin_id,
                    external_id: input.external_id,
                },
                format: input.format,
                fidelity: input.fidelity,
                discovered_at: now(),
            };
            let record = candidate_record(&candidate, updated_by);
            created.push((candidate.clone(), record));
            candidates.push(candidate);
        }
        Ok((candidates, created))
    }

    pub fn add_plugin(
        &self,
        account: &AccountId,
        track_id: &str,
        input: PluginCandidateInput,
        updated_by: &str,
    ) -> Result<MediaCandidate, CandidateError> {
        let candidate = MediaCandidate {
            metadata: None,
            id: crate::ambient::ulid().to_string(),
            track_id: track_id.into(),
            provenance: Provenance::ProviderStream {
                plugin_id: input.plugin_id.clone(),
            },
            location: CandidateLocation::Plugin {
                plugin_id: input.plugin_id,
                external_id: input.external_id,
            },
            format: input.format,
            fidelity: input.fidelity,
            discovered_at: now(),
        };
        self.put(account, &candidate, updated_by)?;
        Ok(candidate)
    }

    pub fn add_local(
        &self,
        account: &AccountId,
        track_id: &str,
        file: LocalFileCandidate,
        updated_by: &str,
    ) -> Result<MediaCandidate, CandidateError> {
        let candidate = local_candidate(track_id, file);
        self.put(account, &candidate, updated_by)?;
        Ok(candidate)
    }

    /// Commit a new media file row and its local candidate in one durable write, so no
    /// crash leaves a ready row that playback never sees while the mirror announces it.
    /// Every path that makes a new playable file (an import, a mirror copy) goes through
    /// here.
    pub(super) fn add_file_with_local(
        &self,
        account: &AccountId,
        file_row: StoreWrite,
        track_id: &str,
        file: LocalFileCandidate,
        updated_by: &str,
    ) -> Result<MediaCandidate, CandidateError> {
        let candidate = local_candidate(track_id, file);
        let candidate_row = Store::write(
            schema::TRACK_CANDIDATES,
            candidate.id.clone(),
            &candidate_record(&candidate, updated_by),
        )?;
        self.store
            .put_mixed_batch(account, &[file_row, candidate_row])?;
        Ok(candidate)
    }
}

fn local_candidate(track_id: &str, file: LocalFileCandidate) -> MediaCandidate {
    MediaCandidate {
        metadata: None,
        id: crate::ambient::ulid().to_string(),
        track_id: track_id.into(),
        location: CandidateLocation::Local {
            media_file_id: file.media_file_id,
        },
        format: file.format,
        fidelity: file.fidelity,
        discovered_at: now(),
        provenance: file.provenance,
    }
}

impl CandidateRepository {
    pub fn resolve_id(
        &self,
        account: &AccountId,
        track_id: &str,
        candidate_id: &str,
        live_plugin_ids: &BTreeSet<String>,
        local: &LocalMediaStore,
    ) -> Result<ResolveOutcome, CandidateError> {
        let stored =
            self.store
                .get::<CandidateRecord>(schema::TRACK_CANDIDATES, account, candidate_id)?;
        let candidate = match stored {
            Some(record) => MediaCandidate::try_from(record)?,
            None => match self.pending.get(account, candidate_id) {
                Some(candidate) => candidate,
                None => return Ok(ResolveOutcome::Unavailable),
            },
        };
        if candidate.track_id != aliases::canonical(&self.store, account, track_id)? {
            return Ok(ResolveOutcome::Unavailable);
        }
        resolve_candidate(candidate, account, live_plugin_ids, local, Check::Serve)
    }

    pub fn resolve(
        &self,
        account: &AccountId,
        track_id: &str,
        live_plugin_ids: &BTreeSet<String>,
        local: &LocalMediaStore,
    ) -> Result<ResolveOutcome, CandidateError> {
        // A retired id (an album alias, D55) plays as its canonical track (D87): the
        // candidates moved there with the merge.
        let track_id = aliases::canonical(&self.store, account, track_id)?;
        let candidates = self.list_for_track(account, &track_id)?;
        let settings = crate::accounts::settings::read(&self.store, account)?;
        resolve_best(
            candidates,
            &settings.source_priority,
            account,
            live_plugin_ids,
            local,
            Check::Serve,
        )
    }

    /// The candidate playback falls back to when the provider candidate `resolve` chose
    /// fails before its first byte: the best verified local one, in the same order (D88).
    /// Quality-first ranking is unchanged; this is `resolve` with no provider available.
    pub fn resolve_local(
        &self,
        account: &AccountId,
        track_id: &str,
        local: &LocalMediaStore,
    ) -> Result<ResolveOutcome, CandidateError> {
        self.resolve(account, track_id, &BTreeSet::new(), local)
    }

    /// Resolves many tracks for a listing, with one read of the candidates and settings.
    /// Each requested id gets the candidate `resolve` would pick from the same candidates;
    /// an id with no candidate is `Unavailable`. A local file counts when its row is ready
    /// and a file of its length is present: a listing reads no media bytes and writes no
    /// row (D84), so a file whose bytes changed is found out, and quarantined, by `/stream`.
    pub fn resolve_many<'a>(
        &self,
        account: &AccountId,
        track_ids: impl IntoIterator<Item = &'a str>,
        live_plugin_ids: &BTreeSet<String>,
        local: &LocalMediaStore,
    ) -> Result<BTreeMap<String, ResolveOutcome>, CandidateError> {
        let requested: BTreeSet<String> = track_ids.into_iter().map(str::to_owned).collect();
        if requested.is_empty() {
            return Ok(BTreeMap::new());
        }
        // Each requested id reads the candidates of its canonical track (D87).
        let retired = aliases::track_aliases(&self.store, account)?;
        let canonical = |id: &str| retired.get(id).cloned().unwrap_or_else(|| id.to_owned());
        let mut grouped: BTreeMap<String, Vec<MediaCandidate>> = requested
            .iter()
            .map(|id| (canonical(id), Vec::new()))
            .collect();
        for candidate in self.list(account)? {
            if let Some(candidates) = grouped.get_mut(&candidate.track_id) {
                candidates.push(candidate);
            }
        }
        let settings = crate::accounts::settings::read(&self.store, account)?;
        requested
            .into_iter()
            .map(|track_id| {
                let candidates = grouped
                    .get(&canonical(&track_id))
                    .cloned()
                    .unwrap_or_default();
                let outcome = resolve_best(
                    candidates,
                    &settings.source_priority,
                    account,
                    live_plugin_ids,
                    local,
                    Check::List,
                )?;
                Ok((track_id, outcome))
            })
            .collect()
    }

    pub(crate) fn best_local_fidelity(
        &self,
        account: &AccountId,
        track_id: &str,
        local: &LocalMediaStore,
    ) -> Result<Option<Fidelity>, CandidateError> {
        let mut best = None;
        for candidate in self.list_for_track(account, track_id)? {
            if let CandidateLocation::Local { media_file_id } = &candidate.location {
                if local.verified_exists(account, media_file_id)? {
                    best = Some(best.map_or(candidate.fidelity, |current: Fidelity| {
                        current.max(candidate.fidelity)
                    }));
                }
            }
        }
        Ok(best)
    }

    pub fn remove_for_media_files(
        &self,
        account: &AccountId,
        media_file_ids: &BTreeSet<String>,
    ) -> Result<(), CandidateError> {
        for candidate in self.list(account)? {
            if matches!(
                &candidate.location,
                CandidateLocation::Local { media_file_id } if media_file_ids.contains(media_file_id)
            ) {
                self.store
                    .delete(schema::TRACK_CANDIDATES, account, &candidate.id)?;
            }
        }
        Ok(())
    }

    /// Every local candidate of the account, for the media mirror.
    pub(crate) fn locals(
        &self,
        account: &AccountId,
    ) -> Result<Vec<MediaCandidate>, CandidateError> {
        Ok(self.list(account)?.into_iter().filter(is_local).collect())
    }

    /// Tracks that have at least one plugin candidate.
    pub(crate) fn tracks_with_streams(
        &self,
        account: &AccountId,
    ) -> Result<BTreeSet<String>, CandidateError> {
        Ok(self
            .list(account)?
            .into_iter()
            .filter(|candidate| !is_local(candidate))
            .map(|candidate| candidate.track_id)
            .collect())
    }

    /// Restate the permission of every local candidate of one media file.
    pub(crate) fn set_replication(
        &self,
        account: &AccountId,
        media_file_id: &str,
        file_row: StoreWrite,
        replication: Replication,
        updated_by: &str,
    ) -> Result<(), CandidateError> {
        let _guard = self.mutation.lock().expect("candidate mutation poisoned");
        let mut writes = vec![file_row];
        for candidate in self.list(account)? {
            if matches!(&candidate.location, CandidateLocation::Local { media_file_id: id } if id == media_file_id)
            {
                let mut record = candidate_record(&candidate, updated_by);
                record.replication = Some(replication);
                writes.push(Store::write(
                    schema::TRACK_CANDIDATES,
                    candidate.id,
                    &record,
                )?);
            }
        }
        self.store.put_mixed_batch(account, &writes)?;
        Ok(())
    }

    fn list_for_track(
        &self,
        account: &AccountId,
        track_id: &str,
    ) -> Result<Vec<MediaCandidate>, CandidateError> {
        Ok(self
            .list(account)?
            .into_iter()
            .filter(|candidate| candidate.track_id == track_id)
            .collect())
    }

    /// Stored candidates, then those registered soon that are not durable yet.
    fn list(&self, account: &AccountId) -> Result<Vec<MediaCandidate>, CandidateError> {
        let mut candidates = self
            .store
            .list::<CandidateRecord>(schema::TRACK_CANDIDATES, account)?
            .into_iter()
            .map(MediaCandidate::try_from)
            .collect::<Result<Vec<_>, _>>()?;
        for waiting in self.pending.of(account) {
            match candidates.iter_mut().find(|c| c.id == waiting.id) {
                Some(stored) => *stored = waiting,
                None => candidates.push(waiting),
            }
        }
        Ok(candidates)
    }

    fn put(
        &self,
        account: &AccountId,
        candidate: &MediaCandidate,
        updated_by: &str,
    ) -> Result<(), CandidateError> {
        self.store.put(
            schema::TRACK_CANDIDATES,
            account,
            &candidate.id,
            &candidate_record(candidate, updated_by),
        )?;
        Ok(())
    }
}

/// Picks the candidate that playback uses: the highest fidelity first, then a local file, then
/// the account's source priority, then the newest id. The first one that can play now wins.
fn resolve_best(
    mut candidates: Vec<MediaCandidate>,
    source_priority: &[String],
    account: &AccountId,
    live_plugin_ids: &BTreeSet<String>,
    local: &LocalMediaStore,
    check: Check,
) -> Result<ResolveOutcome, CandidateError> {
    let priority = |candidate: &MediaCandidate| match &candidate.location {
        CandidateLocation::Plugin { plugin_id, .. } => source_priority
            .iter()
            .position(|id| id == plugin_id)
            .unwrap_or(usize::MAX),
        CandidateLocation::Local { .. } => 0,
    };
    candidates.sort_by(|left, right| {
        right
            .fidelity
            .cmp(&left.fidelity)
            .then_with(|| is_local(right).cmp(&is_local(left)))
            .then_with(|| priority(left).cmp(&priority(right)))
            .then_with(|| right.id.cmp(&left.id))
    });

    for candidate in candidates {
        if let ResolveOutcome::Ready(candidate) =
            resolve_candidate(candidate, account, live_plugin_ids, local, check)?
        {
            return Ok(ResolveOutcome::Ready(candidate));
        }
    }

    Ok(ResolveOutcome::Unavailable)
}

/// How much a resolution checks a local file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// Playback: verify the digest, touch the access time, quarantine changed bytes.
    Serve,
    /// A listing: the ready row and a file of its length; no bytes read, no write (D84).
    List,
}

fn resolve_candidate(
    candidate: MediaCandidate,
    account: &AccountId,
    live_plugin_ids: &BTreeSet<String>,
    local: &LocalMediaStore,
    check: Check,
) -> Result<ResolveOutcome, CandidateError> {
    let location = match &candidate.location {
        CandidateLocation::Plugin {
            plugin_id,
            external_id,
        } if live_plugin_ids.contains(plugin_id) => ResolvedLocation::Plugin {
            plugin_id: plugin_id.clone(),
            external_id: external_id.clone(),
        },
        CandidateLocation::Plugin { .. } => return Ok(ResolveOutcome::Unavailable),
        CandidateLocation::Local { media_file_id } => {
            let file = match check {
                Check::Serve => local.ready(account, media_file_id)?,
                Check::List => local.listed(account, media_file_id)?,
            };
            let Some(file) = file else {
                return Ok(ResolveOutcome::Unavailable);
            };
            ResolvedLocation::Local {
                media_file_id: media_file_id.clone(),
                absolute_path: file.absolute_path,
            }
        }
    };
    Ok(ResolveOutcome::Ready(ResolvedCandidate {
        id: candidate.id,
        track_id: candidate.track_id,
        location,
        format: candidate.format,
        fidelity: candidate.fidelity,
    }))
}

fn candidate_record(candidate: &MediaCandidate, updated_by: &str) -> CandidateRecord {
    let (kind, plugin_id, external_id, media_file_id) = match &candidate.location {
        CandidateLocation::Plugin {
            plugin_id,
            external_id,
        } => (
            "plugin",
            Some(plugin_id.clone()),
            Some(external_id.clone()),
            None,
        ),
        CandidateLocation::Local { media_file_id } => {
            ("local", None, None, Some(media_file_id.clone()))
        }
    };
    CandidateRecord {
        provenance: candidate.provenance.kind().map(str::to_owned),
        provenance_detail: candidate.provenance.detail().map(str::to_owned),
        replication: Some(default_replication(&candidate.provenance)),
        metadata: candidate.metadata.clone(),
        id: candidate.id.clone(),
        account_id: String::new(),
        track_id: candidate.track_id.clone(),
        kind: kind.into(),
        plugin_id,
        external_id,
        media_file_id,
        format: candidate.format.clone(),
        lossless: candidate.fidelity.lossless,
        bitrate_kbps: candidate.fidelity.bitrate_kbps,
        sample_rate_hz: candidate.fidelity.sample_rate_hz,
        discovered_at: candidate.discovered_at.clone(),
        revision: 1,
        updated_by: updated_by.into(),
        updated_at: now(),
    }
}

impl TryFrom<CandidateRecord> for MediaCandidate {
    type Error = CandidateError;

    fn try_from(record: CandidateRecord) -> Result<Self, Self::Error> {
        let mut provenance = Provenance::from_stored(
            record.provenance.as_deref(),
            record.provenance_detail.as_deref(),
        );
        let location = match record.kind.as_str() {
            "plugin" => CandidateLocation::Plugin {
                plugin_id: record.plugin_id.ok_or_else(invalid_candidate)?,
                external_id: record.external_id.ok_or_else(invalid_candidate)?,
            },
            "local" => CandidateLocation::Local {
                media_file_id: record.media_file_id.ok_or_else(invalid_candidate)?,
            },
            _ => return Err(invalid_candidate()),
        };
        // A plugin candidate from before D70 is still a provider stream: its kind says so.
        if let CandidateLocation::Plugin { plugin_id, .. } = &location {
            if provenance == Provenance::Unknown {
                provenance = Provenance::ProviderStream {
                    plugin_id: plugin_id.clone(),
                };
            }
        }
        Ok(MediaCandidate {
            provenance,
            metadata: record.metadata,
            id: record.id,
            track_id: record.track_id,
            location,
            format: record.format,
            fidelity: Fidelity {
                lossless: record.lossless,
                bitrate_kbps: record.bitrate_kbps,
                sample_rate_hz: record.sample_rate_hz,
            },
            discovered_at: record.discovered_at,
        })
    }
}

fn is_local(candidate: &MediaCandidate) -> bool {
    matches!(candidate.location, CandidateLocation::Local { .. })
}

fn invalid_candidate() -> CandidateError {
    CandidateError::Store(StoreError::Decode {
        collection: schema::TRACK_CANDIDATES.into(),
        message: "candidate location fields do not match kind".into(),
    })
}

fn now() -> String {
    crate::ambient::now().to_rfc3339_opts(SecondsFormat::Nanos, true)
}

#[cfg(test)]
mod guard {
    /// D106: a new playable file's row and its candidate commit together
    /// (`add_file_with_local`). `add_local` alone only names a row an earlier binary left
    /// without a candidate, in the mirror's publish step. A new call elsewhere would bring
    /// back the window in which a crash leaves an announced row that never plays.
    #[test]
    fn a_local_candidate_is_added_alone_only_to_repair_an_old_row() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut callers = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    if text.contains(concat!(".add_", "local(")) {
                        callers.push(path.strip_prefix(&root).unwrap().display().to_string());
                    }
                }
            }
        }
        assert_eq!(callers, vec!["media/copies.rs".to_string()]);
    }
}
