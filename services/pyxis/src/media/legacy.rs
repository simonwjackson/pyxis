//! One-time classification of media rows written before provenance existed (D78).
//!
//! Every `mediaFiles` row from before D70 has no provenance and reads as unknown, which
//! never copies. On open, each such row is classified once from evidence the store already
//! holds, and the evidence is written beside it:
//!
//! - `operatorImport`: a local candidate of the file, or the untouched row itself, was
//!   written by `media import-local` ([`OPERATOR_IMPORT_ACTOR`], the 2026-11-24 recovery
//!   manifest).
//! - `providerDownload` (Soulseek): a local candidate of the file was written by a fidelity
//!   upgrade ([`PROVIDER_DOWNLOAD_ACTOR`]); the evidence also names the track's completed
//!   upgrade job when there is one.
//! - otherwise the row stays unknown with evidence `none`.
//!
//! The candidates that name a classified file restate its provenance and permission in the
//! same commit. A row with recorded provenance or with evidence is never classified again,
//! so a second open changes nothing. The permission follows the policy
//! (`provenance::default_replication`): operator imports and Soulseek downloads (D89)
//! replicate.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::db::schema;
use crate::db::store::{AccountId, Store, StoreWrite};

use super::provenance::{
    default_replication, Provenance, OPERATOR_IMPORT_ACTOR, PROVIDER_DOWNLOAD_ACTOR,
};
use super::store::{LocalMediaStore, MediaFileRecord, MediaStoreError};

pub const NO_EVIDENCE: &str = "none";

/// What the store says about one file.
#[derive(Debug, Default)]
struct Evidence {
    /// `updatedBy` of each local candidate that names the file, with its track.
    candidates: Vec<(String, String)>,
}

/// The provenance a row's evidence supports, and the evidence in words.
fn judge(
    row: &MediaFileRecord,
    evidence: &Evidence,
    jobs: &BTreeMap<String, (String, u64)>,
) -> (Provenance, String) {
    let by = |actor: &str| evidence.candidates.iter().find(|(by, _)| by == actor);
    if by(OPERATOR_IMPORT_ACTOR).is_some() {
        return (
            Provenance::OperatorImport,
            format!("candidate updatedBy {OPERATOR_IMPORT_ACTOR} (media import-local)"),
        );
    }
    if row.revision == 1 && row.updated_by == OPERATOR_IMPORT_ACTOR {
        return (
            Provenance::OperatorImport,
            format!("untouched row updatedBy {OPERATOR_IMPORT_ACTOR} (media import-local)"),
        );
    }
    if let Some((_, track)) = by(PROVIDER_DOWNLOAD_ACTOR) {
        let job = jobs
            .get(track)
            .map(|(status, attempts)| {
                format!(
                    "; fidelityUpgradeJobs soulseek:{track} status {status}, {attempts} attempts"
                )
            })
            .unwrap_or_default();
        return (
            Provenance::ProviderDownload {
                plugin_id: "soulseek".into(),
            },
            format!("candidate updatedBy {PROVIDER_DOWNLOAD_ACTOR}{job}"),
        );
    }
    (Provenance::Unknown, NO_EVIDENCE.into())
}

/// How many rows one open classified, by result.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Classified {
    pub operator_import: usize,
    pub provider_download: usize,
    pub unknown: usize,
}

fn text(value: &Value, field: &str) -> Option<String> {
    value[field].as_str().map(str::to_owned)
}

fn classify_account(
    local: &LocalMediaStore,
    account: &AccountId,
    counts: &mut Classified,
) -> Result<(), MediaStoreError> {
    let store: &Store = &local.store;
    let rows: Vec<MediaFileRecord> = store
        .list::<MediaFileRecord>(schema::MEDIA_FILES, account)?
        .into_iter()
        .filter(|r| {
            r.provenance.is_none() && r.provenance_evidence.is_none() && r.replication.is_none()
        })
        .collect();
    if rows.is_empty() {
        return Ok(());
    }
    let candidates: Vec<Value> = store.list::<Value>(schema::TRACK_CANDIDATES, account)?;
    let jobs: BTreeMap<String, (String, u64)> = store
        .list::<Value>(schema::FIDELITY_UPGRADE_JOBS, account)?
        .iter()
        .filter(|job| job["attempts"].as_u64().unwrap_or(0) > 0)
        .filter(|job| matches!(job["status"].as_str(), Some("satisfied" | "retry")))
        .filter_map(|job| {
            Some((
                text(job, "trackId")?,
                (text(job, "status")?, job["attempts"].as_u64()?),
            ))
        })
        .collect();
    let mut writes: Vec<StoreWrite> = Vec::new();
    for mut row in rows {
        let naming: Vec<&Value> = candidates
            .iter()
            .filter(|c| c["kind"] == "local" && c["mediaFileId"].as_str() == Some(row.id.as_str()))
            .collect();
        let evidence = Evidence {
            candidates: naming
                .iter()
                .filter_map(|c| Some((text(c, "updatedBy")?, text(c, "trackId")?)))
                .collect(),
        };
        let (provenance, said) = judge(&row, &evidence, &jobs);
        match provenance {
            Provenance::OperatorImport => counts.operator_import += 1,
            Provenance::ProviderDownload { .. } => counts.provider_download += 1,
            _ => counts.unknown += 1,
        }
        let replication = default_replication(&provenance);
        if row.track_id.is_none() {
            row.track_id = evidence.candidates.first().map(|(_, track)| track.clone());
        }
        row.provenance = provenance.kind().map(str::to_owned);
        row.provenance_detail = provenance.detail().map(str::to_owned);
        row.provenance_evidence = Some(said);
        row.replication = Some(replication);
        for candidate in naming {
            let id = text(candidate, "id").unwrap_or_default();
            let mut restated = candidate.clone();
            if let Some(kind) = provenance.kind() {
                restated["provenance"] = kind.into();
            }
            if let Some(detail) = provenance.detail() {
                restated["provenanceDetail"] = detail.into();
            }
            restated["replication"] = serde_json::to_value(replication).expect("replication");
            writes.push(Store::write(schema::TRACK_CANDIDATES, id, &restated)?);
        }
        writes.push(Store::write(schema::MEDIA_FILES, row.id.clone(), &row)?);
    }
    // One commit per account: a row and the candidates that restate it never disagree.
    store.apply(account, &writes, &[])?;
    Ok(())
}

/// Classify every account's pre-D70 rows. Idempotent; a second call writes nothing.
pub fn classify(local: &LocalMediaStore) -> Result<Classified, MediaStoreError> {
    let mut counts = Classified::default();
    let accounts: Vec<Value> = local.store.list_accounts()?;
    for account in accounts.iter().filter_map(|a| a["id"].as_str()) {
        classify_account(local, &AccountId::new(account), &mut counts)?;
    }
    if counts != Classified::default() {
        tracing::info!(
            ?counts,
            "classified media rows from before provenance (D78)"
        );
    }
    Ok(counts)
}
