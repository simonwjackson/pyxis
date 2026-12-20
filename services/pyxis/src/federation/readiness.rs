//! The readiness check before a core is retired.
//!
//! It is evidence, not a lock: it says what would be lost if this core were switched off
//! now. Sessions report what a switch-off would lose (stage 3). The media checks
//! (permitted bytes no other member holds, and tracks that become unavailable without this
//! core) come from `media::readiness` (M20). Domains that are not federated yet report
//! `notFederated`, and the core is never ready while they hold data that follows the
//! account.

use serde_json::{json, Value};

use crate::db::schema;
use crate::db::store::AccountId;

use super::engine::{carried, Engine, Fault};

impl Engine {
    pub(crate) fn readiness(&self, local: &str) -> Result<Value, Fault> {
        let me = self.id();
        let local_id = AccountId::new(local);
        let mut exports = Vec::new();
        for domain in self.domains() {
            for export in domain.export(&local_id).map_err(|e| e.0)? {
                exports.push((domain.name(), export));
            }
        }
        let (account, member, uncovered, unexported) = self.read(|s| {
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
            let uncovered = binding
                .log
                .iter()
                .filter(|record| {
                    !peers.iter().any(|peer| {
                        binding
                            .peer_heads
                            .get(peer)
                            .and_then(|held| held.get(&record.author))
                            .is_some_and(|held| *held >= record.seq)
                    })
                })
                .count();
            let unexported = exports
                .iter()
                .filter(|(domain, export)| !carried(binding, &me, domain, export))
                .count();
            Ok::<_, Fault>((
                binding.account,
                binding.roster.is_member(&me),
                uncovered,
                unexported,
            ))
        })?;
        // Sessions replicate as summaries (stage 3). What a switch-off would lose: hosted
        // sessions that still hold a queue, released playback nobody accepted yet, and
        // requests still waiting for an answer.
        let sessions = match self.sessions.get() {
            Some(sessions) => sessions.unresolved(&local_id).map_err(|e| e.to_string())?,
            None => self
                .store
                .list::<Value>(schema::SESSIONS, &local_id)
                .map_err(|e| e.to_string())?
                .len(),
        };
        let conflicts = self.conflicts(&account);
        let conflict_count = ["conflicts", "projection", "postRemoval", "equivocations"]
            .iter()
            .map(|field| conflicts[field].as_array().map_or(0, Vec::len))
            .sum::<usize>();
        let unsent = uncovered + unexported;
        let [media_bytes, media_tracks] = self.media_readiness(&account, &local_id)?;
        let checks = vec![
            json!({ "check": "membership", "ok": member }),
            json!({ "check": "unsentWrites", "count": unsent, "ok": unsent == 0 }),
            media_bytes,
            media_tracks,
            json!({ "check": "unresolvedSessions", "count": sessions, "status": "federated", "ok": sessions == 0 }),
            json!({ "check": "conflicts", "count": conflict_count, "ok": conflict_count == 0 }),
        ];
        let ready = checks.iter().all(|c| c["ok"] == true);
        Ok(
            json!({ "ready": ready, "account": account.hex(), "unsentWrites": unsent, "checks": checks }),
        )
    }
}
