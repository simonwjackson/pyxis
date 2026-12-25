//! Membership of one federated account, as a replicated domain (D47, D120).
//!
//! Key: the member's node id. Values: [`MemberValue::Admitted`] with the first author seq
//! it authorizes, and [`MemberValue::Removed`] with the last author seq it still accepts,
//! each per lane of the member (a [`Cut`]). Rules, evaluated the same way on every core
//! that holds the same records:
//!
//! 1. The founder's seq-1 self-admission is the root. The account key is derived from the
//!    founder and a nonce, so no other self-admission can pose as the root.
//! 2. A record by author `x` on lane `l` at seq `s` is authorized when an authorized
//!    admission of `x` has `since(l) <= s` and every effective removal of `x` that the
//!    admission did not supersede (its version does not cover the removal's) has
//!    `until(l) >= s`. A removal concurrent with an admission therefore wins. A lane an
//!    admission does not name starts at 1: the member's later starts open new lanes. A lane
//!    a removal does not name stops at 0: the removed member's later starts are cut off.
//! 3. A removal is effective when its author was admitted at its position and it was not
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

use super::records::{covers, Cut, Lane, Log, LogId, NodeId, Record, Version};

pub const DOMAIN: &str = "membership";
const MAX_ROUNDS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum MemberValue {
    Admitted {
        label: String,
        /// First seq of the member's lane-zero log that this admission authorizes.
        since: u64,
        /// Direct addresses at admission, a routing hint only.
        #[serde(default)]
        addrs: Vec<SocketAddr>,
        /// The author's held seq per log when it wrote this record.
        seen: BTreeMap<LogId, u64>,
        /// First authorized seq of each other lane the member had; any lane not named here
        /// starts at 1.
        #[serde(
            default,
            rename = "sinceLanes",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        since_lanes: BTreeMap<Lane, u64>,
    },
    Removed {
        /// Last seq of the removed member's lane-zero log that stays authorized.
        until: u64,
        seen: BTreeMap<LogId, u64>,
        /// Last authorized seq of each other lane; any lane not named here stops at 0.
        #[serde(
            default,
            rename = "untilLanes",
            skip_serializing_if = "BTreeMap::is_empty"
        )]
        until_lanes: BTreeMap<Lane, u64>,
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
            since_lanes,
            ..
        } = &value
        {
            if *since == 0
                || since_lanes.values().any(|s| *s == 0)
                || since_lanes.contains_key(&Lane::ZERO)
                || label.len() > 256
                || label.contains(char::is_control)
                || addrs.len() > 16
            {
                return None;
            }
        }
        if let MemberValue::Removed { until_lanes, .. } = &value {
            if until_lanes.contains_key(&Lane::ZERO) {
                return None;
            }
        }
        Some(value)
    }

    fn seen(&self) -> &BTreeMap<LogId, u64> {
        match self {
            MemberValue::Admitted { seen, .. } | MemberValue::Removed { seen, .. } => seen,
        }
    }

    /// The first seq an admission authorizes on `lane` (`None`: a lane no record names).
    fn since(&self, lane: Option<Lane>) -> Option<u64> {
        match self {
            MemberValue::Admitted {
                since, since_lanes, ..
            } => Some(at(*since, since_lanes, lane, 1)),
            MemberValue::Removed { .. } => None,
        }
    }

    /// The last seq a removal keeps on `lane`.
    fn until(&self, lane: Option<Lane>) -> Option<u64> {
        match self {
            MemberValue::Removed {
                until, until_lanes, ..
            } => Some(at(*until, until_lanes, lane, 0)),
            MemberValue::Admitted { .. } => None,
        }
    }
}

/// One seq of a cut stored as a lane-zero field and a map of the other lanes.
fn at(zero: u64, lanes: &BTreeMap<Lane, u64>, lane: Option<Lane>, absent: u64) -> u64 {
    match lane {
        Some(lane) if lane.is_zero() => zero,
        Some(lane) => lanes.get(&lane).copied().unwrap_or(absent),
        None => absent,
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
    lane: Lane,
    seq: u64,
    version: Version,
    value: MemberValue,
}

impl Entry {
    fn from_record(record: &Record) -> Option<Self> {
        Some(Entry {
            subject: record.key.parse().ok()?,
            author: record.author,
            lane: record.lane,
            seq: record.seq,
            version: record.version.clone(),
            value: MemberValue::decode(&record.value)?,
        })
    }

    fn id(&self) -> (LogId, u64) {
        (LogId::new(self.author, self.lane), self.seq)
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
            .filter(|record| seen.insert((record.log(), record.seq)))
            .filter_map(Entry::from_record)
            .collect();
        // The founder writes one self-admission, at seq 1 of the lane it founded on; the
        // smallest such position decides should a broken founder write two.
        let genesis = entries
            .iter()
            .filter(|entry| {
                entry.author == *founder
                    && entry.subject == *founder
                    && entry.seq == 1
                    && matches!(entry.value, MemberValue::Admitted { since: 1, .. })
            })
            .min_by_key(|entry| entry.id());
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
        let mut accepted: BTreeSet<(LogId, u64)> = BTreeSet::from([genesis.id()]);
        let mut roster = Roster::default();
        for _ in 0..MAX_ROUNDS {
            roster = Roster::from_sets(&admissions, &removals, &accepted);
            let mut next = BTreeSet::from([genesis.id()]);
            for admission in &admissions {
                if roster.authorized(&admission.author, Some(admission.lane), admission.seq) {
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
        accepted: &BTreeSet<(LogId, u64)>,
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
                list.iter().any(|a| {
                    a.value
                        .since(Some(removal.lane))
                        .is_some_and(|since| since <= removal.seq)
                })
            });
            let saw_own_removal = removals.iter().any(|other| {
                let (log, seq) = other.id();
                other.subject == removal.author
                    && removal.value.seen().get(&log).copied().unwrap_or_default() >= seq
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

    /// Rule 2: may `author` write the record at `seq` of `lane` (`None`: of a lane no
    /// membership record names, such as one it opens later)?
    pub fn authorized(&self, author: &NodeId, lane: Option<Lane>, seq: u64) -> bool {
        let removals = self.removals.get(author);
        self.admissions.get(author).is_some_and(|list| {
            list.iter().any(|admission| {
                let Some(since) = admission.value.since(lane) else {
                    return false;
                };
                since <= seq
                    && removals.into_iter().flatten().all(|removal| {
                        covers(&admission.version, &removal.version)
                            || removal.value.until(lane).is_some_and(|until| until >= seq)
                    })
            })
        })
    }

    /// Rule 2 for one held record.
    pub fn allows(&self, record: &Record) -> bool {
        self.authorized(&record.author, Some(record.lane), record.seq)
    }

    /// Currently admitted: authorized for any future seq on a lane it opens later.
    pub fn is_member(&self, id: &NodeId) -> bool {
        self.authorized(id, None, u64::MAX)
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

    /// The node ids of [`Roster::members`], in id order.
    pub fn member_ids(&self) -> Vec<NodeId> {
        self.admissions
            .keys()
            .filter(|id| self.is_member(id))
            .copied()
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

    /// The `since` a fresh admission of `id` needs: just past every seq it wrote, per lane.
    pub fn fresh_since(log: &Log, id: &NodeId) -> Cut {
        let mut cut = Cut::from(1);
        for (lane, held) in log.lanes(id) {
            cut.raise(lane, held + 1);
        }
        cut
    }
}

/// Build the value a member writes when it admits `subject`, from `since` on.
pub fn admission(
    label: &str,
    since: impl Into<Cut>,
    addrs: Vec<SocketAddr>,
    log: &Log,
) -> MemberValue {
    let since = since.into();
    MemberValue::Admitted {
        label: label
            .chars()
            .filter(|c| !c.is_control())
            .take(256)
            .collect(),
        since: since.zero.max(1),
        addrs,
        seen: log.held(),
        since_lanes: since.lanes.into_iter().filter(|(_, s)| *s > 0).collect(),
    }
}

/// `reported` is, per lane, the highest seq of `subject` that another current member said,
/// in its last durable summary, it holds (D98). Those records were accepted while
/// `subject` was a member, so the removal keeps them everywhere rather than only where they
/// already arrived: a remover that has not yet received a gone core's last writes must not
/// reject them on every member that learns the removal first.
pub fn removal(subject: &NodeId, log: &Log, reported: impl Into<Cut>) -> MemberValue {
    let mut until = reported.into();
    for (lane, held) in log.lanes(subject) {
        until.raise(lane, held);
    }
    MemberValue::Removed {
        until: until.zero,
        seen: log.held(),
        until_lanes: until.lanes.into_iter().filter(|(_, s)| *s > 0).collect(),
    }
}

#[cfg(test)]
#[path = "membership_tests.rs"]
mod tests;
