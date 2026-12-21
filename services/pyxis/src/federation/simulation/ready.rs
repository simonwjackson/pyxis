//! The readiness check: "ready" must never be said while a write, a permitted file or a
//! playing queue exists only on the core that would retire.
//!
//! The evidence is durable state read here: each core's federation state file (parsed,
//! not asked), each core's media files hashed on disk, and raw session rows. A member is
//! "current" in the oracle's own view: granted at setup, not removed, not switched off.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::db::schema;
use crate::db::store::AccountId;
use crate::federation::state::State;

use super::world::World;

/// Every (log, seq) of one account in a core's durable federation state.
pub(super) fn durable_records(
    dir: &std::path::Path,
    hex: &str,
) -> BTreeSet<(String, u64, String, String)> {
    let Ok(state) = State::load(&dir.join("federation")) else {
        return BTreeSet::new();
    };
    state
        .bindings
        .iter()
        .filter(|b| b.account.hex() == hex)
        .flat_map(|b| b.log.iter().chain(b.bootstrap.iter()))
        .map(|r| (r.log().to_string(), r.seq, r.domain.clone(), r.key.clone()))
        .collect()
}

/// blake3 of every finished media file under a core's media folder.
pub(super) fn disk_digests(dir: &std::path::Path) -> BTreeSet<String> {
    fn walk(path: &std::path::Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if p.is_dir() {
                if !name.starts_with(".mirror-partials") {
                    walk(&p, out);
                }
            } else if !name.ends_with(".partial") {
                if let Ok(bytes) = std::fs::read(&p) {
                    out.insert(blake3::hash(&bytes).to_hex().to_string());
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(&dir.join("media"), &mut out);
    out
}

impl World {
    /// Current members of account `a` in the oracle's view, other than `core`.
    pub(super) fn other_members(&self, a: usize, core: usize) -> Vec<usize> {
        self.accounts[a]
            .local
            .keys()
            .copied()
            .filter(|&m| {
                m != core && !self.cores[m].gone && !self.oracle.removed[a].contains_key(&m)
            })
            .collect()
    }

    pub(super) async fn check_ready(&mut self, c: usize, a: usize) {
        let step = self.step;
        let Some(key) = self.accounts[a].key else {
            return;
        };
        let hex = key.hex();
        let others = self.other_members(a, c);
        let mine = durable_records(&self.cores[c].dir, &hex);
        let elsewhere: BTreeSet<(String, u64, String, String)> = others
            .iter()
            .flat_map(|&m| durable_records(&self.cores[m].dir, &hex))
            .collect();
        // A member this core has not heard was removed still counts in its own view: a
        // stale view is limit B, accepted only when such a member does hold the record.
        let removed_here = durable_removals(&self.cores[c].dir, &hex);
        let believed: BTreeSet<(String, u64, String, String)> = self.accounts[a]
            .local
            .keys()
            .copied()
            .filter(|&m| {
                m != c && !self.cores[m].gone && !removed_here.contains(&self.node(m).to_string())
            })
            .flat_map(|m| durable_records(&self.cores[m].dir, &hex))
            .collect();
        // A member whose disk is gone, but that this core still holds as a member: its
        // summary covered the record when it was sent, and nothing told this core the disk
        // went (limit C: readiness is evidence, not a lock).
        let gone_held: BTreeSet<(String, u64, String, String)> = self.accounts[a]
            .local
            .keys()
            .copied()
            .filter(|&m| {
                m != c && self.cores[m].gone && !removed_here.contains(&self.node(m).to_string())
            })
            .flat_map(|m| durable_records(&self.cores[m].dir, &hex))
            .collect();
        for record in mine.difference(&elsewhere) {
            if believed.contains(record) {
                self.oracle
                    .limit("B.readinessCountedAMemberItHadNotHeardWasRemoved");
                continue;
            }
            if gone_held.contains(record) {
                self.oracle
                    .limit("C.readinessCountedAMemberWhoseDiskIsGone");
                continue;
            }
            self.oracle.violate(step, "readyMeansNothingOnlyHere", format!("c{c} said ready for account {a} while {record:?} is on no other current member"));
        }
        // Every listen a client got acknowledged here is exported and held elsewhere.
        let keys: BTreeSet<String> = elsewhere
            .iter()
            .filter(|r| r.2 == "listen")
            .map(|r| r.3.clone())
            .collect();
        let acked: Vec<String> = self.oracle.listens[a]
            .iter()
            .filter(|(_, acks)| {
                acks.iter()
                    .any(|ack| ack.core == c && !self.lost(c, ack.step))
            })
            .map(|(id, _)| id.clone())
            .collect();
        let gone_keys: BTreeSet<String> = gone_held
            .iter()
            .chain(believed.iter())
            .filter(|r| r.2 == "listen")
            .map(|r| r.3.clone())
            .collect();
        for id in acked {
            if !keys.contains(&id) && gone_keys.contains(&id) {
                self.oracle
                    .limit("C.readinessCountedAMemberWhoseDiskIsGone");
                continue;
            }
            if !keys.contains(&id) && !self.oracle.collisions.contains(&id) {
                self.oracle.violate(step, "readyMeansNothingOnlyHere", format!("c{c} said ready for account {a} while acknowledged listen {id} is held by no other member"));
            }
        }
        // Every permitted file here has a copy of its exact bytes on another member.
        let held_here = disk_digests(&self.cores[c].dir);
        let held_there: BTreeSet<String> = others
            .iter()
            .flat_map(|&m| disk_digests(&self.cores[m].dir))
            .collect();
        let successors = self.successors(a);
        let permitted: Vec<String> = self
            .oracle
            .originals
            .iter()
            .filter(|o| o.account == a && o.granted && held_here.contains(&o.digest))
            // D94: a version that a better one of the same origin and track supersedes is
            // never copied, so it never blocks. Equal fidelity here: the larger id wins (D72).
            .filter(|o| {
                let track = super::media_check::canonical(&successors, &o.track);
                !self.oracle.originals.iter().any(|p| {
                    p.account == a
                        && p.granted
                        && p.core == o.core
                        && p.file > o.file
                        && super::media_check::canonical(&successors, &p.track) == track
                })
            })
            .map(|o| o.digest.clone())
            .collect();
        let held_gone: BTreeSet<String> = self.accounts[a]
            .local
            .keys()
            .copied()
            .filter(|&m| {
                m != c && !removed_here.contains(&self.node(m).to_string()) && !others.contains(&m)
            })
            .flat_map(|m| disk_digests(&self.cores[m].dir))
            .collect();
        for digest in permitted {
            if !held_there.contains(&digest) && held_gone.contains(&digest) {
                self.oracle
                    .limit("C.readinessCountedAMemberWhoseDiskIsGone");
                continue;
            }
            if !held_there.contains(&digest) {
                self.oracle.violate(step, "readyMeansNothingOnlyHere", format!("c{c} said ready for account {a} while permitted bytes {digest} are on no other member"));
            }
        }
        // No session hosted here still holds a queue.
        let local = self.accounts[a].local[&c].clone();
        let rows = self.cores[c]
            .observe(|_, e| {
                e.store
                    .list::<Value>(schema::SESSIONS, &AccountId::new(&local))
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        for row in rows {
            // D90: a session playing here blocks; a paused queue is a consequence.
            if row["transport"] == "playing" {
                self.oracle.violate(
                    step,
                    "readyMeansNothingOnlyHere",
                    format!(
                        "c{c} said ready while its session {} holds a queue",
                        row["id"]
                    ),
                );
            }
        }
        self.oracle.count("readyMeansNothingOnlyHere");
    }
}

/// Bytes in unfinished mirror transfers under a core's media folder.
pub(super) fn partial_bytes(dir: &std::path::Path) -> u64 {
    fn walk(path: &std::path::Path) -> u64 {
        std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let p = entry.path();
                if p.is_dir() {
                    walk(&p)
                } else if entry.file_name().to_string_lossy().ends_with(".partial") {
                    entry.metadata().map_or(0, |m| m.len())
                } else {
                    0
                }
            })
            .sum()
    }
    walk(&dir.join("media"))
}

/// Nodes a core's durable federation state shows removed from one account.
pub(super) fn durable_removals(dir: &std::path::Path, hex: &str) -> BTreeSet<String> {
    use crate::federation::membership::{MemberValue, DOMAIN};
    let Ok(state) = State::load(&dir.join("federation")) else {
        return BTreeSet::new();
    };
    state
        .bindings
        .iter()
        .filter(|b| b.account.hex() == hex)
        .flat_map(|b| b.log.iter().chain(b.bootstrap.iter()))
        .filter(|r| {
            r.domain == DOMAIN
                && matches!(
                    MemberValue::decode(&r.value),
                    Some(MemberValue::Removed { .. })
                )
        })
        .map(|r| r.key.clone())
        .collect()
}
