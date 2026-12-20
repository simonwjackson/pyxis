//! The two readiness checks that media owns, judged as if this core were gone (D76).
//!
//! - **Unreplicated permitted bytes.** Each permitted version whose bytes are on this core
//!   (its own offered originals, and copies of current offers) counts until another
//!   current member holds it: an unreleased held record for the digest the origin signed.
//!   This core never counts, as holder or as origin. A signed manifest alone, a partial
//!   file, or a held record that its author released proves nothing.
//! - **Tracks that become unavailable.** A library track stays playable elsewhere only if
//!   another member holds a copy of some version of it. Every other track is listed with
//!   why: `notCopied` (permitted bytes here, no copy elsewhere yet), `excludedByPermission`
//!   (bytes here that may not be copied), `providerOnly` (only provider streams, which other
//!   cores resolve with their own plugins or not at all), or `missing` (nothing playable).

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::{json, Value};

use crate::db::schema;
use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::federation::records::{AccountKey, NodeId};
use crate::media::{HeldFile, MediaFileStatus, Provenance};

use super::own_offer;
use super::plan::{Plan, VersionId};

/// How many unavailable tracks a report names; the counts are always complete.
const NAMED: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Reason {
    NotCopied,
    ExcludedByPermission,
    ProviderOnly,
    Missing,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Assessment {
    pub uncopied_bytes: u64,
    pub uncopied_versions: usize,
    pub unavailable: BTreeMap<String, Reason>,
}

/// The version a ready file here holds, if it is a permitted, current or stale offer.
fn version_here(file: &HeldFile, me: &NodeId, plan: &Plan) -> Option<VersionId> {
    if file.status != MediaFileStatus::Ready {
        return None;
    }
    if own_offer(file) {
        return Some((*me, file.id.clone()));
    }
    let Provenance::Mirror { origin } = &file.provenance else {
        return None;
    };
    let id = (origin.parse().ok()?, file.mirror_version.clone()?);
    plan.offer(&id).map(|_| id)
}

pub fn assess(
    me: &NodeId,
    plan: &Plan,
    files: &[HeldFile],
    tracks: &[String],
    streams: &BTreeSet<String>,
) -> Assessment {
    let mut assessment = Assessment::default();
    let mut counted = BTreeSet::new();
    let mut permitted_here = BTreeSet::new();
    let mut excluded_here = BTreeSet::new();
    for file in files.iter().filter(|f| f.status == MediaFileStatus::Ready) {
        let Some(track) = &file.track_id else {
            continue;
        };
        match version_here(file, me, plan) {
            Some(id) => {
                permitted_here.insert(track.clone());
                if !plan.held_elsewhere(&id, me) && counted.insert(id) {
                    assessment.uncopied_bytes += file.bytes;
                    assessment.uncopied_versions += 1;
                }
            }
            None => {
                excluded_here.insert(track.clone());
            }
        }
    }
    let elsewhere: BTreeSet<&str> = plan
        .holders
        .values()
        .flatten()
        .filter(|(holder, _)| holder != me)
        .map(|(_, held)| held.track.as_str())
        .collect();
    for track in tracks {
        if elsewhere.contains(track.as_str()) {
            continue;
        }
        let reason = if permitted_here.contains(track) {
            Reason::NotCopied
        } else if excluded_here.contains(track) {
            Reason::ExcludedByPermission
        } else if streams.contains(track) {
            Reason::ProviderOnly
        } else {
            Reason::Missing
        };
        assessment.unavailable.insert(track.clone(), reason);
    }
    assessment
}

/// Ready files and bytes on this core per provenance kind and permission, so an operator
/// sees what a retirement would leave behind before granting anything (D78).
pub fn by_provenance(files: &[HeldFile]) -> Value {
    let mut table: BTreeMap<&str, BTreeMap<&str, (u64, u64)>> = BTreeMap::new();
    for file in files.iter().filter(|f| f.status == MediaFileStatus::Ready) {
        let kind = file.provenance.kind().unwrap_or("unknown");
        let permission = match file.replication {
            crate::media::Replication::Replicate => "replicate",
            crate::media::Replication::LocalOnly => "localOnly",
        };
        let slot = table
            .entry(kind)
            .or_default()
            .entry(permission)
            .or_default();
        slot.0 += 1;
        slot.1 += file.bytes;
    }
    json!(table
        .into_iter()
        .map(|(kind, permissions)| {
            let row: serde_json::Map<String, Value> = permissions
                .into_iter()
                .map(|(p, (files, bytes))| {
                    (p.to_string(), json!({ "files": files, "bytes": bytes }))
                })
                .collect();
            (kind.to_string(), Value::Object(row))
        })
        .collect::<serde_json::Map<String, Value>>())
}

impl Engine {
    /// `unreplicatedPermittedBytes` and `excludedOrUnavailableTracks` for one binding.
    pub(crate) fn media_readiness(
        &self,
        account: &AccountKey,
        local: &AccountId,
    ) -> Result<[Value; 2], Fault> {
        let Some(mirror) = self.mirror() else {
            return Ok([
                json!({ "check": "unreplicatedPermittedBytes", "status": "notFederated", "ok": false }),
                json!({ "check": "excludedOrUnavailableTracks", "status": "notFederated", "ok": false }),
            ]);
        };
        let files = mirror.media.held_files(local).map_err(|e| e.to_string())?;
        let streams = mirror
            .media
            .tracks_with_streams(local)
            .map_err(|e| e.to_string())?;
        // Library tracks are the tracks a live album links. Removing an album deletes its
        // links and keeps its track rows, so `tracks` alone would count removed music.
        let tracks: Vec<String> = self
            .store
            .list::<Value>(schema::ALBUM_TRACKS, local)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|link| link["trackId"].as_str().map(str::to_owned))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let (plan, _) = self.media_plan(account);
        let assessment = assess(&self.id(), &plan, &files, &tracks, &streams);
        let mut by_reason: BTreeMap<Reason, usize> = BTreeMap::new();
        for reason in assessment.unavailable.values() {
            *by_reason.entry(*reason).or_default() += 1;
        }
        let named: Vec<Value> = assessment
            .unavailable
            .iter()
            .take(NAMED)
            .map(|(track, reason)| json!({ "track": track, "reason": reason }))
            .collect();
        let count = assessment.unavailable.len();
        Ok([
            json!({
                "check": "unreplicatedPermittedBytes",
                "bytes": assessment.uncopied_bytes,
                "versions": assessment.uncopied_versions,
                "byProvenance": by_provenance(&files),
                "ok": assessment.uncopied_versions == 0,
            }),
            json!({
                "check": "excludedOrUnavailableTracks",
                "count": count,
                "byReason": by_reason.iter().map(|(r, n)| (serde_json::to_value(r).unwrap().as_str().unwrap().to_string(), *n)).collect::<BTreeMap<_, _>>(),
                "tracks": named,
                "ok": count == 0,
            }),
        ])
    }
}
