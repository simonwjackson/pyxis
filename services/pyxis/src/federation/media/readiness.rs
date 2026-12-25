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
    /// Bytes on this core of each track's files, for the tracks a reason names (D90).
    pub track_bytes: BTreeMap<String, u64>,
    /// Ready files no peer may receive, by where they came from (`soulseek`, `unknown`,
    /// an operator's forbidden `operatorImport`): (files, bytes). They stay behind.
    pub staying: BTreeMap<String, (u64, u64)>,
    /// Permitted versions here that a better version of the same (origin, track)
    /// supersedes: (files, bytes). Never copied, never a blocker (D94).
    pub superseded: (u64, u64),
    /// Each permitted version only this core holds: the blocker, file by file (D114).
    pub only_here: Vec<OnlyHere>,
    /// Versions only here whose loss the operator accepted: consequences, not blockers.
    pub accepted: Vec<OnlyHere>,
}

/// One permitted version only this core holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlyHere {
    pub file: String,
    pub track: String,
    pub origin: String,
    pub version: String,
    pub bytes: u64,
    /// The digest the origin signed: a peer names what its storage setting holds back by it.
    pub digest: String,
}

impl OnlyHere {
    /// The `<origin>/<version>` name pulls and acceptances use.
    pub fn name(&self) -> String {
        format!("{}/{}", self.origin, self.version)
    }
}

/// Where a file that may not be copied came from, in the words readiness uses.
fn origin_label(file: &HeldFile) -> String {
    match &file.provenance {
        Provenance::ProviderDownload { plugin_id } => plugin_id.clone(),
        other => other.kind().unwrap_or("unknown").to_string(),
    }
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
    (!plan.withdrawn.contains(&id)).then_some(id)
}

pub fn assess(
    me: &NodeId,
    plan: &Plan,
    files: &[HeldFile],
    tracks: &[String],
    streams: &BTreeSet<String>,
) -> Assessment {
    assess_with(me, plan, files, tracks, streams, &BTreeSet::new())
}

/// [`assess`], with the versions (`<origin>/<version>`) whose loss the operator accepted.
pub fn assess_with(
    me: &NodeId,
    plan: &Plan,
    files: &[HeldFile],
    tracks: &[String],
    streams: &BTreeSet<String>,
    accepted: &BTreeSet<String>,
) -> Assessment {
    let mut assessment = Assessment::default();
    let mut counted = BTreeSet::new();
    let mut permitted_here = BTreeSet::new();
    let mut excluded_here = BTreeSet::new();
    for file in files.iter().filter(|f| f.status == MediaFileStatus::Ready) {
        let offered = version_here(file, me, plan);
        if offered.is_none() {
            let slot = assessment.staying.entry(origin_label(file)).or_default();
            slot.0 += 1;
            slot.1 += file.bytes;
        }
        let Some(track) = &file.track_id else {
            continue;
        };
        *assessment.track_bytes.entry(track.clone()).or_default() += file.bytes;
        match offered {
            // Superseded by a better version of the same (origin, track): nobody copies
            // it, and the current version is what keeps the track playable (D94).
            Some(id)
                if plan
                    .replacement(&id)
                    .is_some_and(|current| plan.held_elsewhere(current, me)) =>
            {
                if counted.insert(id) {
                    assessment.superseded.0 += 1;
                    assessment.superseded.1 += file.bytes;
                }
            }
            Some(id) => {
                permitted_here.insert(track.clone());
                if !plan.held_elsewhere(&id, me) && counted.insert(id.clone()) {
                    let only = OnlyHere {
                        file: file.id.clone(),
                        track: track.clone(),
                        origin: id.0.to_string(),
                        version: id.1.clone(),
                        bytes: file.bytes,
                        digest: file.checksum.clone(),
                    };
                    if accepted.contains(&only.name()) {
                        assessment.accepted.push(only);
                    } else {
                        assessment.uncopied_bytes += file.bytes;
                        assessment.uncopied_versions += 1;
                        assessment.only_here.push(only);
                    }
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

/// Media's part of a readiness report: the two checks, and what a switch-off would leave
/// behind (D90), which never blocks.
pub(crate) struct MediaReadiness {
    pub checks: [Value; 2],
    pub consequences: Value,
}

const REASONS: [Reason; 4] = [
    Reason::NotCopied,
    Reason::ExcludedByPermission,
    Reason::ProviderOnly,
    Reason::Missing,
];

fn reason_name(reason: Reason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Per reason: how many library tracks no other member can play, and this core's bytes of
/// them; per origin: the files that may never be copied.
fn consequences(assessment: &Assessment) -> Value {
    let mut tracks = serde_json::Map::new();
    for reason in REASONS {
        let named: Vec<&String> = assessment
            .unavailable
            .iter()
            .filter(|(_, r)| **r == reason)
            .map(|(t, _)| t)
            .collect();
        let bytes: u64 = named
            .iter()
            .map(|t| assessment.track_bytes.get(*t).copied().unwrap_or(0))
            .sum();
        tracks.insert(
            reason_name(reason),
            json!({ "count": named.len(), "bytes": bytes }),
        );
    }
    let staying: serde_json::Map<String, Value> = assessment
        .staying
        .iter()
        .map(|(origin, (files, bytes))| (origin.clone(), json!({ "files": files, "bytes": bytes })))
        .collect();
    json!({
        "tracks": tracks,
        "filesStayingBehind": staying,
        "supersededVersions": { "files": assessment.superseded.0, "bytes": assessment.superseded.1 },
        "acceptedLosses": {
            "files": assessment.accepted.len(),
            "bytes": assessment.accepted.iter().map(|o| o.bytes).sum::<u64>(),
            "versions": assessment.accepted.iter().take(NAMED).collect::<Vec<_>>(),
        },
    })
}

/// Which only-here versions the members' storage settings hold back (D158), from each
/// confirmed member's reply. A version is `stuck` when no confirmed member that advertises
/// `holdsMedia` is free to copy it: waiting copies nothing, so it is lost on switch-off unless
/// a member makes room or raises its limit, a pull pins it on a member with room, or the
/// operator accepts the loss. A member whose reply predates D158 counts as free, and so does
/// a member that did not answer: nothing is stuck while one that holds media is unconfirmed.
pub(super) fn held_back_on_peers(
    plan: &Plan,
    evidence: &crate::federation::sync::confirmation::Evidence,
    only_here: &[OnlyHere],
) -> Value {
    let holding: Vec<(&NodeId, &BTreeSet<String>)> = evidence
        .current
        .iter()
        .filter(|(node, _)| plan.holds(node))
        .map(|(node, reply)| (node, &reply.held_back))
        .collect();
    let unconfirmed_holder = evidence
        .missing
        .iter()
        .any(|node| node.parse::<NodeId>().is_ok_and(|n| plan.holds(&n)));
    let mut by_node: BTreeMap<String, u64> = BTreeMap::new();
    let (mut versions, mut bytes, mut stuck, mut stuck_bytes) = (0u64, 0u64, 0u64, 0u64);
    for only in only_here {
        let holding_back: Vec<&NodeId> = holding
            .iter()
            .filter(|(_, held)| held.contains(&only.digest))
            .map(|(node, _)| *node)
            .collect();
        for node in &holding_back {
            *by_node.entry(node.to_string()).or_default() += 1;
        }
        if !holding_back.is_empty() {
            versions += 1;
            bytes += only.bytes;
        }
        if holding_back.len() == holding.len() && !unconfirmed_holder {
            stuck += 1;
            stuck_bytes += only.bytes;
        }
    }
    json!({
        "versions": versions,
        "bytes": bytes,
        "byNode": by_node,
        "stuck": { "versions": stuck, "bytes": stuck_bytes },
    })
}

impl Engine {
    pub(super) fn retirement_plan(
        &self,
        account: &AccountKey,
        evidence: &crate::federation::sync::confirmation::Evidence,
    ) -> Plan {
        let (mut plan, _) = self.media_plan(account);
        evidence.select(self, account, &mut plan);
        for holders in plan.holders.values_mut() {
            holders.retain(|(node, held)| {
                evidence
                    .current
                    .get(node)
                    .is_some_and(|reply| reply.digests.contains(&held.digest))
            });
        }
        plan
    }

    /// `unreplicatedPermittedBytes`, `excludedOrUnavailableTracks` and the media
    /// consequences for one binding.
    pub(crate) fn media_readiness(
        &self,
        account: &AccountKey,
        local: &AccountId,
        evidence: &crate::federation::sync::confirmation::Evidence,
    ) -> Result<MediaReadiness, Fault> {
        let Some(mirror) = self.mirror() else {
            return Ok(MediaReadiness {
                checks: [
                    json!({ "check": "unreplicatedPermittedBytes", "status": "notFederated", "ok": false }),
                    json!({ "check": "excludedOrUnavailableTracks", "status": "notFederated", "ok": false }),
                ],
                consequences: json!({}),
            });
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
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let plan = self.retirement_plan(account, evidence);
        let accepted = mirror.accepted.list(local.as_str());
        let assessment = assess_with(&self.id(), &plan, &files, &tracks, &streams, &accepted);
        let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
        for reason in assessment.unavailable.values() {
            *by_reason.entry(reason_name(*reason)).or_default() += 1;
        }
        let named: Vec<Value> = assessment
            .unavailable
            .iter()
            .take(NAMED)
            .map(|(track, reason)| json!({ "track": track, "reason": reason }))
            .collect();
        let count = assessment.unavailable.len();
        Ok(MediaReadiness {
            checks: [
                json!({
                    "check": "unreplicatedPermittedBytes",
                    "fallback": plan.fallback,
                    "bytes": assessment.uncopied_bytes,
                    "versions": assessment.uncopied_versions,
                    // D114: every file only this core holds, by name; pull them to named cores
                    // (`media-pull`) or accept their loss (`media-accept`).
                    "files": assessment.only_here.iter().take(NAMED).collect::<Vec<_>>(),
                    // D158: which of them members' storage settings hold back.
                    "heldBack": held_back_on_peers(&plan, evidence, &assessment.only_here),
                    "byProvenance": by_provenance(&files),
                    "ok": assessment.uncopied_versions == 0,
                }),
                json!({
                    "check": "excludedOrUnavailableTracks",
                    "count": count,
                    "byReason": by_reason,
                    "tracks": named,
                    "ok": count == 0,
                }),
            ],
            consequences: {
                let mut listed = consequences(&assessment);
                // D158: versions this core never copied because its own setting holds them
                // back. Other members hold them, so a switch-off loses none of them.
                listed["heldBackHere"] = json!(mirror.held_back_count(Some(local.as_str())));
                listed
            },
        })
    }
}
