//! The readiness check before a core is retired (D90).
//!
//! It is evidence, not a lock. It answers two questions and keeps them apart:
//!
//! - **Blockers** make `ready: false`: something only this core holds would be lost.
//!   Writes no other current member holds (`unsentWrites`), permitted bytes no other
//!   current member holds (`unreplicatedPermittedBytes`), playback that only this core can
//!   finish (`unsettledSessions`: a session playing here, a release or request in flight)
//!   and conflicts whose records only this core holds (`conflictsOnlyHere`). Not being a
//!   member blocks too: nothing could be judged.
//! - **Consequences** never block. They say what a switch-off costs although nothing is
//!   lost from the account: library tracks no other member can play, by reason
//!   (`excludedByPermission`, `providerOnly`, `missing`), with counts and this core's bytes;
//!   files whose permission allows no copy, by origin (Soulseek by name); paused sessions that a
//!   peer continues from its view; conflicts listed only on this core; versions this core's
//!   own storage setting holds back (`heldBackHere`, D160).
//!
//! The bytes blocker also names which of its versions members' storage settings hold back,
//! and which no member with room will copy (`heldBack.stuck`): waiting does not clear those.
//!
//! `summary` says every blocker and every consequence in words. `checks` keeps the earlier
//! per-check list, each entry marked `blocking`.

use serde_json::{json, Value};

use crate::db::schema;
use crate::db::store::AccountId;
use crate::sessions::Settlement;

use super::engine::{carried, Engine, Fault};
use super::sync::confirmation::Evidence;

struct Coverage {
    member: bool,
    uncovered: usize,
    unexported: usize,
    conflicts_only_here: usize,
}

impl Engine {
    fn coverage(
        &self,
        local: &str,
        local_id: &AccountId,
        open: &Value,
        evidence: &Evidence,
    ) -> Result<Coverage, Fault> {
        let me = self.id();
        let members = self.read(|s| {
            s.binding_for_local(local)
                .map(|b| b.roster.member_ids())
                .unwrap_or_default()
        });
        let mut exports = Vec::new();
        for domain in self.domains() {
            for export in domain.export(local_id, &members).map_err(|e| e.0)? {
                exports.push((domain.name(), export));
            }
        }
        self.read(|s| {
            let binding = s
                .binding_for_local(local)
                .ok_or("that account is not federated")?;
            let peers: Vec<_> = binding
                .roster
                .members()
                .into_iter()
                .filter(|m| m.id != me)
                .map(|m| m.id)
                .collect();
            let covered = |log: &super::records::LogId, seq: u64| {
                peers.iter().any(|peer| {
                    evidence
                        .current
                        .get(peer)
                        .and_then(|reply| reply.held.get(log))
                        .is_some_and(|held| *held >= seq)
                })
            };
            let uncovered = binding
                .log
                .iter()
                .filter(|r| !covered(&r.log(), r.seq))
                .count();
            let unexported = exports
                .iter()
                .filter(|(domain, export)| !carried(binding, &me, domain, export))
                .count();
            // A conflict another member holds every record of survives there, listed the
            // same way; one with a record only here would be lost.
            let conflicts_only_here = open["conflicts"]
                .as_array()
                .map(|listed| {
                    listed
                        .iter()
                        .filter(|c| {
                            let (domain, key) = (c["domain"].as_str(), c["key"].as_str());
                            let (Some(domain), Some(key)) = (domain, key) else {
                                return false;
                            };
                            binding
                                .log
                                .by_key(domain, key)
                                .iter()
                                .any(|r| !covered(&r.log(), r.seq))
                        })
                        .count()
                })
                .unwrap_or(0);
            Ok::<_, Fault>(Coverage {
                member: binding.roster.is_member(&me),
                uncovered,
                unexported,
                conflicts_only_here,
            })
        })
    }

    fn settlement(&self, local_id: &AccountId) -> Result<Settlement, Fault> {
        match self.sessions.get() {
            Some(sessions) => sessions.settlement(local_id).map_err(|e| e.to_string()),
            // Sessions are not federated: every row would be lost.
            None => Ok(Settlement {
                playing: self
                    .store
                    .list::<Value>(schema::SESSIONS, local_id)
                    .map_err(|e| e.to_string())?
                    .len(),
                ..Settlement::default()
            }),
        }
    }

    pub(crate) fn readiness(&self, local: &str, evidence: &Evidence) -> Result<Value, Fault> {
        let local_id = AccountId::new(local);
        let account = self
            .read(|s| s.binding_for_local(local).map(|b| b.account))
            .ok_or("that account is not federated")?;
        let open = self.conflicts(&account);
        let cov = self.coverage(local, &local_id, &open, evidence)?;
        let sessions = self.settlement(&local_id)?;
        let unsettled = sessions.playing + sessions.open;
        let listed = |field: &str| open[field].as_array().map_or(0, Vec::len);
        // `projection` lists every key a projection reported, record conflicts included;
        // only the keys without differing heads (an id another local account holds) are
        // listings of this core alone.
        let with_heads: std::collections::BTreeSet<(String, String)> = open["conflicts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| (c["domain"].to_string(), c["key"].to_string()))
            .collect();
        let projection_only = open["projection"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| !with_heads.contains(&(c["domain"].to_string(), c["key"].to_string())))
            .count();
        let listed_here = projection_only + listed("equivocations");
        let all_conflicts = listed("conflicts")
            + listed("projection")
            + listed("postRemoval")
            + listed("equivocations");
        let unsent = cov.uncovered + cov.unexported;
        let media = self.media_readiness(&account, &local_id, evidence)?;
        let [media_bytes, media_tracks] = media.checks;
        let bytes_ok = media_bytes["ok"] == true;
        let checks = vec![
            json!({ "check": "membership", "ok": cov.member, "blocking": true }),
            json!({ "check": "unsentWrites", "count": unsent, "ok": unsent == 0, "blocking": true }),
            with_blocking(media_bytes, true),
            with_blocking(media_tracks, false),
            json!({ "check": "unresolvedSessions", "count": sessions.playing + sessions.queued + sessions.open, "status": "federated", "ok": sessions.playing + sessions.queued + sessions.open == 0, "blocking": false }),
            json!({ "check": "conflicts", "count": all_conflicts, "ok": all_conflicts == 0, "blocking": false }),
            json!({ "check": "unsettledSessions", "count": unsettled, "playing": sessions.playing, "inFlight": sessions.open, "ok": unsettled == 0, "blocking": true }),
            json!({ "check": "conflictsOnlyHere", "count": cov.conflicts_only_here, "ok": cov.conflicts_only_here == 0, "blocking": true }),
        ];
        let blockers: Vec<Value> = checks
            .iter()
            .filter(|c| c["blocking"] == true && c["ok"] != true)
            .cloned()
            .collect();
        let consequences = json!({
            "tracks": media.consequences["tracks"].clone(),
            "filesStayingBehind": media.consequences["filesStayingBehind"].clone(),
            "supersededVersions": media.consequences["supersededVersions"].clone(),
            "acceptedLosses": media.consequences["acceptedLosses"].clone(),
            "heldBackHere": media.consequences["heldBackHere"].clone(),
            "sessionsToContinueFromViews": sessions.queued,
            "conflictsListedOnlyHere": listed_here,
        });
        let summary = summary(
            unsent,
            &media_bytes_view(bytes_ok, &blockers),
            &sessions,
            cov.conflicts_only_here,
            cov.member,
            &consequences,
        );
        Ok(json!({
            "ready": blockers.is_empty(),
            "unconfirmedPeers": evidence.missing,
            "confirmedEpochs": evidence.current.iter().map(|(peer, reply)| (peer.to_string(), reply.epoch.hex())).collect::<std::collections::BTreeMap<_,_>>(),
            "account": account.hex(),
            "unsentWrites": unsent,
            "blockers": blockers,
            "consequences": consequences,
            "summary": summary,
            "checks": checks,
        }))
    }
}

fn with_blocking(mut check: Value, blocking: bool) -> Value {
    check["blocking"] = blocking.into();
    check
}

/// The bytes blocker as the summary reads it, when it blocks: bytes and versions, and the
/// versions and bytes no member with room will copy (D158).
fn media_bytes_view(ok: bool, blockers: &[Value]) -> Option<[u64; 4]> {
    if ok {
        return None;
    }
    blockers
        .iter()
        .find(|b| b["check"] == "unreplicatedPermittedBytes")
        .map(|b| {
            let stuck = &b["heldBack"]["stuck"];
            [
                b["bytes"].as_u64().unwrap_or(0),
                b["versions"].as_u64().unwrap_or(0),
                stuck["versions"].as_u64().unwrap_or(0),
                stuck["bytes"].as_u64().unwrap_or(0),
            ]
        })
}

fn summary(
    unsent: usize,
    bytes: &Option<[u64; 4]>,
    sessions: &Settlement,
    conflicts_only_here: usize,
    member: bool,
    consequences: &Value,
) -> Vec<String> {
    let mut out = Vec::new();
    if !member {
        out.push(
            "blocker: this core is not a member of the account, so nothing can be judged".into(),
        );
    }
    if unsent > 0 {
        out.push(format!(
            "blocker: {unsent} write(s) that no other member holds yet"
        ));
    }
    if let Some([bytes, versions, stuck, stuck_bytes]) = bytes {
        out.push(format!("blocker: {versions} permitted file version(s), {bytes} bytes, that no other member holds yet"));
        if *stuck > 0 {
            out.push(format!("blocker: {stuck} of them ({stuck_bytes} bytes) no member will copy as things stand: every member that holds media holds them back by its storage limit or reserve, or none holds media; they are lost on switch-off unless a member makes room, a pull pins them on a member with room, or you accept the loss"));
        }
    }
    if sessions.playing > 0 {
        out.push(format!(
            "blocker: {} session(s) playing here; stop them or hand them off first",
            sessions.playing
        ));
    }
    if sessions.open > 0 {
        out.push(format!(
            "blocker: {} handoff(s) in flight that only this core can finish",
            sessions.open
        ));
    }
    if conflicts_only_here > 0 {
        out.push(format!(
            "blocker: {conflicts_only_here} conflict(s) with records only this core holds"
        ));
    }
    consequence_lines(&mut out, sessions, consequences);
    if out.is_empty() {
        out.push("nothing blocks a switch-off and nothing stays behind".into());
    }
    out
}

/// The summary's consequence lines: what a switch-off costs although nothing is lost.
fn consequence_lines(out: &mut Vec<String>, sessions: &Settlement, consequences: &Value) {
    let tracks = &consequences["tracks"];
    let n = |reason: &str, field: &str| tracks[reason][field].as_u64().unwrap_or(0);
    if n("excludedByPermission", "count") > 0 {
        out.push(format!(
            "consequence: {} track(s) stay playable only here: their files may not be copied ({} bytes)",
            n("excludedByPermission", "count"),
            n("excludedByPermission", "bytes"),
        ));
    }
    if n("providerOnly", "count") > 0 {
        out.push(format!(
            "consequence: {} track(s) have only provider streams; another core plays them only with its own provider plugin",
            n("providerOnly", "count"),
        ));
    }
    if n("missing", "count") > 0 {
        out.push(format!(
            "consequence: {} track(s) have nothing playable on any core",
            n("missing", "count")
        ));
    }
    if n("notCopied", "count") > 0 {
        out.push(format!(
            "consequence: {} track(s) wait for their permitted copy",
            n("notCopied", "count")
        ));
    }
    for (origin, files) in consequences["filesStayingBehind"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let name = match origin.as_str() {
            // Names the origin only. Whether a file may be copied is its own permission,
            // set by the one policy (`media::provenance::default_replication`) or by an
            // operator grant, never by its kind here.
            "soulseek" => "Soulseek downloads".to_string(),
            "unknown" => "files of unknown provenance".to_string(),
            other => format!("{other} files"),
        };
        out.push(format!(
            "consequence: {} {name} stay behind: their permission does not allow a copy ({} bytes)",
            files["files"].as_u64().unwrap_or(0),
            files["bytes"].as_u64().unwrap_or(0),
        ));
    }
    let accepted = &consequences["acceptedLosses"];
    if accepted["files"].as_u64().unwrap_or(0) > 0 {
        out.push(format!(
            "consequence: {} file version(s) only here are lost on switch-off; the operator accepted it ({} bytes)",
            accepted["files"].as_u64().unwrap_or(0),
            accepted["bytes"].as_u64().unwrap_or(0),
        ));
    }
    let held = &consequences["heldBackHere"];
    if held["files"].as_u64().unwrap_or(0) > 0 {
        out.push(format!(
            "consequence: this core never copied {} permitted file version(s) ({} bytes): its storage limit or reserve holds them back; other members hold them, so a switch-off loses none",
            held["files"].as_u64().unwrap_or(0),
            held["bytes"].as_u64().unwrap_or(0),
        ));
    }
    let superseded = &consequences["supersededVersions"];
    if superseded["files"].as_u64().unwrap_or(0) > 0 {
        out.push(format!(
            "consequence: {} older version(s) stay behind: a better version of the same track is the one copied ({} bytes)",
            superseded["files"].as_u64().unwrap_or(0),
            superseded["bytes"].as_u64().unwrap_or(0),
        ));
    }
    if sessions.queued > 0 {
        out.push(format!(
            "consequence: {} paused session(s) hosted here; a peer continues them from its view",
            sessions.queued
        ));
    }
    let here = consequences["conflictsListedOnlyHere"]
        .as_u64()
        .unwrap_or(0);
    if here > 0 {
        out.push(format!("consequence: {here} conflict listing(s) exist only on this core; their records stay on the peers"));
    }
}
