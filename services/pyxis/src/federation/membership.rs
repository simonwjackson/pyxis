//! Membership of one federated account, as a replicated domain (D47).
//!
//! Key: the member's node id. Values: [`MemberValue::Admitted`] with the first author seq
//! it authorizes, and [`MemberValue::Removed`] with the last author seq it still accepts.
//! Rules, evaluated the same way on every core that holds the same records:
//!
//! 1. The founder's seq-1 self-admission is the root. The account key is derived from the
//!    founder and a nonce, so no other self-admission can pose as the root.
//! 2. A record by author `x` at seq `s` is authorized when an authorized admission of `x`
//!    has `since <= s` and every effective removal of `x` that the admission did not
//!    supersede (its version does not cover the removal's) has `until >= s`. A removal
//!    concurrent with an admission therefore wins.
//! 3. A removal is effective when its author was admitted at its seq and it was not
//!    written after its author had seen a removal of itself. Concurrent removals of each
//!    other therefore both take effect: neither member keeps access until a survivor
//!    pairs it again.
//! 4. An admission is authorized by rule 2 applied to its author.
//!
//! Records an author wrote above its removal's `until` stay in the log (logs stay
//! contiguous) and are listed as post-removal evidence; they are never projected by a
//! core that knows the removal.

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

use super::records::{covers, Log, NodeId, Record, Version};

pub const DOMAIN: &str = "membership";
const MAX_ROUNDS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum MemberValue {
    Admitted {
        label: String,
        /// First seq of the member's own log that this admission authorizes.
        since: u64,
        /// Direct addresses at admission, a routing hint only.
        #[serde(default)]
        addrs: Vec<SocketAddr>,
        /// The author's held seq per author when it wrote this record.
        seen: BTreeMap<NodeId, u64>,
    },
    Removed {
        /// Last seq of the removed member's log that stays authorized.
        until: u64,
        seen: BTreeMap<NodeId, u64>,
    },
}

impl MemberValue {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("membership value serializes")
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let value: MemberValue = serde_json::from_slice(bytes).ok()?;
        if let MemberValue::Admitted {
            label,
            since,
            addrs,
            ..
        } = &value
        {
            if *since == 0
                || label.len() > 256
                || label.contains(char::is_control)
                || addrs.len() > 16
            {
                return None;
            }
        }
        Some(value)
    }

    fn seen(&self) -> &BTreeMap<NodeId, u64> {
        match self {
            MemberValue::Admitted { seen, .. } | MemberValue::Removed { seen, .. } => seen,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub id: NodeId,
    pub label: String,
    #[serde(skip)]
    pub addrs: Vec<SocketAddr>,
}

#[derive(Clone, Debug)]
struct Entry {
    subject: NodeId,
    author: NodeId,
    seq: u64,
    version: Version,
    value: MemberValue,
}

impl Entry {
    fn from_record(record: &Record) -> Option<Self> {
        Some(Entry {
            subject: record.key.parse().ok()?,
            author: record.author,
            seq: record.seq,
            version: record.version.clone(),
            value: MemberValue::decode(&record.value)?,
        })
    }

    fn id(&self) -> (NodeId, u64) {
        (self.author, self.seq)
    }
}

/// The evaluated membership of one account.
#[derive(Clone, Debug, Default)]
pub struct Roster {
    admissions: BTreeMap<NodeId, Vec<Entry>>,
    removals: BTreeMap<NodeId, Vec<Entry>>,
    known: BTreeSet<NodeId>,
}

impl Roster {
    pub fn evaluate(founder: &NodeId, log: &Log) -> Roster {
        Roster::evaluate_with(founder, log, &[])
    }

    /// As `evaluate`, plus signed membership records held outside the contiguous log: the
    /// bundle a joiner receives, or the removal evidence a refused core receives.
    pub fn evaluate_with(founder: &NodeId, log: &Log, extra: &[Record]) -> Roster {
        let mut seen = BTreeSet::new();
        let entries: Vec<Entry> = log
            .iter()
            .chain(extra.iter())
            .filter(|record| record.domain == DOMAIN)
            .filter(|record| seen.insert((record.author, record.seq)))
            .filter_map(Entry::from_record)
            .collect();
        let genesis = entries.iter().find(|entry| {
            entry.author == *founder
                && entry.subject == *founder
                && entry.seq == 1
                && matches!(entry.value, MemberValue::Admitted { since: 1, .. })
        });
        let known = entries.iter().map(|entry| entry.subject).collect();
        let Some(genesis) = genesis.cloned() else {
            return Roster {
                known,
                ..Roster::default()
            };
        };
        let admissions: Vec<&Entry> = entries
            .iter()
            .filter(|e| matches!(e.value, MemberValue::Admitted { .. }))
            .collect();
        let removals: Vec<&Entry> = entries
            .iter()
            .filter(|e| matches!(e.value, MemberValue::Removed { .. }))
            .collect();
        let mut accepted: BTreeSet<(NodeId, u64)> = BTreeSet::from([genesis.id()]);
        let mut roster = Roster::default();
        for _ in 0..MAX_ROUNDS {
            roster = Roster::from_sets(&admissions, &removals, &accepted);
            let mut next = BTreeSet::from([genesis.id()]);
            for admission in &admissions {
                if roster.authorized(&admission.author, admission.seq) {
                    next.insert(admission.id());
                }
            }
            if next == accepted {
                break;
            }
            accepted = next;
        }
        roster.known = known;
        roster
    }

    fn from_sets(
        admissions: &[&Entry],
        removals: &[&Entry],
        accepted: &BTreeSet<(NodeId, u64)>,
    ) -> Roster {
        let mut roster = Roster::default();
        // The genesis is one of `admissions` and always in `accepted`.
        for admission in admissions.iter().filter(|a| accepted.contains(&a.id())) {
            roster
                .admissions
                .entry(admission.subject)
                .or_default()
                .push((*admission).clone());
        }
        for removal in removals {
            let admitted = roster.admissions.get(&removal.author).is_some_and(|list| {
                list.iter().any(|a| match a.value {
                    MemberValue::Admitted { since, .. } => since <= removal.seq,
                    MemberValue::Removed { .. } => false,
                })
            });
            let saw_own_removal = removals.iter().any(|other| {
                other.subject == removal.author
                    && removal
                        .value
                        .seen()
                        .get(&other.author)
                        .copied()
                        .unwrap_or_default()
                        >= other.seq
            });
            if admitted && !saw_own_removal {
                roster
                    .removals
                    .entry(removal.subject)
                    .or_default()
                    .push((*removal).clone());
            }
        }
        roster
    }

    /// Rule 2: may `author` write the record at `seq`?
    pub fn authorized(&self, author: &NodeId, seq: u64) -> bool {
        let removals = self.removals.get(author);
        self.admissions.get(author).is_some_and(|list| {
            list.iter().any(|admission| {
                let MemberValue::Admitted { since, .. } = admission.value else {
                    return false;
                };
                since <= seq
                    && removals.into_iter().flatten().all(|removal| {
                        covers(&admission.version, &removal.version)
                            || matches!(removal.value, MemberValue::Removed { until, .. } if until >= seq)
                    })
            })
        })
    }

    /// Currently admitted: authorized for any future seq.
    pub fn is_member(&self, id: &NodeId) -> bool {
        self.authorized(id, u64::MAX)
    }

    /// A node any membership record names: the only authors whose records are stored.
    pub fn is_known(&self, id: &NodeId) -> bool {
        self.known.contains(id) || self.admissions.contains_key(id)
    }

    pub fn members(&self) -> Vec<Member> {
        self.admissions
            .iter()
            .filter(|(id, _)| self.is_member(id))
            .map(|(id, list)| {
                let latest = list
                    .iter()
                    .max_by_key(|a| a.version.values().sum::<u64>())
                    .expect("admitted member has an admission");
                let (label, addrs) = match &latest.value {
                    MemberValue::Admitted { label, addrs, .. } => (label.clone(), addrs.clone()),
                    MemberValue::Removed { .. } => unreachable!("admission list holds admissions"),
                };
                Member {
                    id: *id,
                    label,
                    addrs,
                }
            })
            .collect()
    }

    /// Nodes with an effective removal and no later admission.
    pub fn removed(&self) -> Vec<NodeId> {
        self.removals
            .keys()
            .filter(|id| !self.is_member(id))
            .copied()
            .collect()
    }

    /// The `since` a fresh admission of `id` needs: just past every seq it wrote.
    pub fn fresh_since(log: &Log, id: &NodeId) -> u64 {
        log.next_seq(id)
    }
}

/// Build the value a member writes when it admits or removes `subject`.
pub fn admission(label: &str, since: u64, addrs: Vec<SocketAddr>, log: &Log) -> MemberValue {
    MemberValue::Admitted {
        label: label
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect(),
        since,
        addrs,
        seen: log.held(),
    }
}

/// `reported` is the highest seq of `subject` that another current member said, in its
/// last durable summary, it holds (D98). Those records were accepted while `subject` was a
/// member, so the removal keeps them everywhere rather than only where they already
/// arrived: a remover that has not yet received a gone core's last writes must not
/// reject them on every member that learns the removal first.
pub fn removal(subject: &NodeId, log: &Log, reported: u64) -> MemberValue {
    MemberValue::Removed {
        until: log
            .held()
            .get(subject)
            .copied()
            .unwrap_or_default()
            .max(reported),
        seen: log.held(),
    }
}

#[cfg(test)]
#[path = "membership_tests.rs"]
mod tests;
