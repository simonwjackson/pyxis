//! What the media records of one account say, from this core's point of view (D72).
//!
//! The plan is a pure function of the authorized heads of the `media` domain, the current
//! members and this core's node id. Nothing here reads a clock or the network.
//!
//! - An **offer** is a manifest whose only head is authored by its origin, whose permission
//!   is `replicate` and whose provenance kind may be an origin's own file. Anything else
//!   is **forbidden** and nobody copies it.
//! - A **withdrawal** by the origin ends an offer.
//! - Per (origin, track) the **current** offer is the best by fidelity, then by version id.
//!   The others are **stale**: a receiver refuses their bytes and replaces a stale copy
//!   once the current one is published.
//! - Two different manifests on one key are a **conflict**; neither is copied.
//! - A **holder** of (origin, version) is a current member whose held record for it has no
//!   released record by the same author.

use std::collections::{BTreeMap, BTreeSet};

use crate::federation::records::{NodeId, Record};

use super::values::{Capability, Held, Manifest, Value, PERMISSION_REPLICATE};

/// Provenance kinds an origin may offer as its own file (see `media::provenance`).
const ORIGINAL_KINDS: [&str; 3] = ["operatorImport", "providerDownload", "unknown"];

/// One version an origin offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub key: String,
    pub origin: NodeId,
    pub manifest: Manifest,
    /// The origin's signed record: the proof a holder serves unchanged.
    pub proof: Record,
}

/// (origin, version).
pub type VersionId = (NodeId, String);

#[derive(Debug, Default)]
pub struct Plan {
    pub fallback: Vec<serde_json::Value>,
    /// Current offers by origin and track, including this core's own.
    pub current: BTreeMap<VersionId, Offer>,
    /// Permitted offers that a better version of the same (origin, track) supersedes.
    pub stale: BTreeMap<VersionId, Offer>,
    /// Manifest keys whose permission or provenance forbids a copy.
    pub forbidden: BTreeSet<String>,
    /// Versions their origin withdrew.
    pub withdrawn: BTreeSet<VersionId>,
    pub withdrawn_formats: BTreeMap<VersionId, Option<String>>,
    /// Manifest keys with more than one value.
    pub conflicts: BTreeSet<String>,
    /// Current, unreleased held records of members, by version.
    pub holders: BTreeMap<VersionId, Vec<(NodeId, Held)>>,
    /// Each member's latest advertised capabilities (D110); absent means the defaults.
    pub capabilities: BTreeMap<NodeId, Capability>,
}

impl Plan {
    /// Only a complete live census may displace the signed preferred version.
    /// This changes one pass, never the signed ordering of the next one.
    /// An unreadable preferred file prevents fallback but proves no custody.
    pub fn select_live(
        &mut self,
        live: &BTreeMap<NodeId, BTreeSet<String>>,
        unreadable: &BTreeSet<String>,
    ) {
        let held = |id: &VersionId| {
            self.holders.get(id).is_some_and(|claims| {
                claims.iter().any(|(node, h)| {
                    live.get(node)
                        .is_some_and(|digests| digests.contains(&h.digest))
                })
            })
        };
        let mut replace = Vec::new();
        for (id, preferred) in &self.current {
            if held(id) || unreadable.contains(&preferred.manifest.digest) {
                continue;
            }
            let fallback = self
                .stale
                .iter()
                .filter(|(key, offer)| {
                    key.0 == id.0 && offer.manifest.track == preferred.manifest.track && held(key)
                })
                .max_by_key(|(_, o)| rank(&o.manifest));
            if let Some((key, _)) = fallback {
                replace.push((id.clone(), key.clone()));
            }
        }
        for (id, key) in replace {
            let preferred = self.current.remove(&id).expect("preferred offer");
            let fallback = self.stale.remove(&key).expect("fallback offer");
            self.fallback.push(serde_json::json!({"track":preferred.manifest.track,"origin":id.0.to_string(),"preferred":id.1,"version":key.1,"status":"older version in use"}));
            self.stale.insert(id, preferred);
            self.current.insert(key, fallback);
        }
    }
    /// Members that serve this version to this core, origin first.
    pub fn sources(&self, me: NodeId, offer: &Offer) -> Vec<NodeId> {
        let id = (offer.origin, offer.manifest.version.clone());
        let mut sources = Vec::new();
        for (holder, _) in self.holders.get(&id).into_iter().flatten() {
            if !sources.contains(holder) {
                sources.push(*holder);
            }
        }
        sources.sort_by_key(|n| *n != offer.origin);
        sources.retain(|n| *n != me && self.serves(n));
        sources
    }
    /// Offers this core should hold a copy of: current, including a missing original.
    pub fn wanted<'a>(&'a self, me: &'a NodeId) -> impl Iterator<Item = &'a Offer> + 'a {
        self.current.values().filter(move |o| {
            o.origin != *me
                || !self.sources(*me, o).is_empty()
                    && !self
                        .holders
                        .get(&(o.origin, o.manifest.version.clone()))
                        .is_some_and(|h| h.iter().any(|(holder, _)| holder == me))
        })
    }

    /// Only a current version of the same origin and track can replace an older one.
    pub fn replacement(&self, id: &VersionId) -> Option<&VersionId> {
        let old = self.stale.get(id)?;
        self.current.iter().find_map(|(key, offer)| {
            (key.0 == id.0 && offer.manifest.track == old.manifest.track).then_some(key)
        })
    }

    /// Members other than `me` that hold the version (an origin holds its own original only
    /// through its own held record).
    pub fn held_elsewhere(&self, version: &VersionId, me: &NodeId) -> bool {
        self.holders
            .get(version)
            .is_some_and(|h| h.iter().any(|(holder, _)| holder != me))
    }

    /// Whether a core serves media to members, by its own latest advertisement. A core that
    /// never advertised runs the defaults: it serves.
    pub fn serves(&self, node: &NodeId) -> bool {
        self.capabilities.get(node).is_none_or(|c| c.serves_media)
    }

    /// Whether a core keeps copies, by its own latest advertisement (default: yes).
    pub fn holds(&self, node: &NodeId) -> bool {
        self.capabilities.get(node).is_none_or(|c| c.holds_media)
    }

    /// The offer for a version, current or stale.
    pub fn offer(&self, version: &VersionId) -> Option<&Offer> {
        self.current
            .get(version)
            .or_else(|| self.stale.get(version))
    }
}

fn rank(manifest: &Manifest) -> (crate::media::Fidelity, String) {
    (manifest.fidelity(), manifest.version.clone())
}

/// `heads`: every media key with its authorized heads. `members`: current members.
pub fn plan(heads: &[(String, Vec<Record>)], members: &BTreeSet<NodeId>) -> Plan {
    plan_with(heads, members, &BTreeMap::new())
}

/// As [`plan`], with this core's track aliases (`db::aliases::track_aliases`): every
/// track a manifest, withdrawal or held record names is read as its canonical track.
/// A record keeps the id its author signed; only the reading maps it (D82).
pub fn plan_with(
    heads: &[(String, Vec<Record>)],
    members: &BTreeSet<NodeId>,
    aliases: &BTreeMap<String, String>,
) -> Plan {
    let canonical = |track: String| crate::db::aliases::mapped(aliases, &track).to_string();
    let mut plan = Plan::default();
    let mut offers: Vec<Offer> = Vec::new();
    let mut held: Vec<(NodeId, Held)> = Vec::new();
    let mut released: BTreeSet<(NodeId, String)> = BTreeSet::new();
    let mut advertised: BTreeMap<NodeId, (u64, Capability)> = BTreeMap::new();
    let mut withdrawals: BTreeSet<(NodeId, String, String)> = BTreeSet::new();
    for (key, records) in heads {
        let values: BTreeSet<&[u8]> = records.iter().map(|r| r.value.as_slice()).collect();
        if key.starts_with("m/") && values.len() > 1 {
            plan.conflicts.insert(key.clone());
            continue;
        }
        for record in records {
            match Value::decode(key, &record.value) {
                Ok(Value::Manifest(mut manifest)) => {
                    manifest.track = canonical(manifest.track);
                    if manifest.permission != PERMISSION_REPLICATE
                        || !ORIGINAL_KINDS.contains(&manifest.provenance.as_str())
                    {
                        plan.forbidden.insert(key.clone());
                        continue;
                    }
                    offers.push(Offer {
                        key: key.clone(),
                        origin: record.author,
                        manifest,
                        proof: record.clone(),
                    });
                }
                Ok(Value::Withdrawal(w)) => {
                    withdrawals.insert((record.author, w.version, canonical(w.track)));
                }
                Ok(Value::Held(mut h)) => {
                    h.track = canonical(h.track);
                    held.push((record.author, h));
                }
                Ok(Value::Released(r)) => {
                    released.insert((record.author, r.file));
                }
                // Only the node itself advertises; its highest generation wins.
                Ok(Value::Capability(c)) if c.node == record.author.to_string() => {
                    let newer = advertised.get(&record.author).is_none_or(
                        |(generation, _): &(u64, Capability)| c.generation > *generation,
                    );
                    if newer {
                        advertised.insert(record.author, (c.generation, c));
                    }
                }
                Ok(Value::Capability(_)) => {}
                Err(_) => {}
            }
        }
    }
    // One offer per version. An origin may announce a version again under its canonical
    // track after a merge; its first manifest stays the offer (the proof every holder
    // stored), whatever key order or alias state a core has.
    // Lanes of one origin sort in start order (D120), so "first" survives its restarts.
    offers.sort_by_key(|o| {
        (
            o.origin,
            o.manifest.version.clone(),
            o.proof.lane,
            o.proof.seq,
        )
    });
    offers.dedup_by(|later, first| {
        later.origin == first.origin && later.manifest.version == first.manifest.version
    });
    let mut by_track: BTreeMap<(NodeId, String), Vec<Offer>> = BTreeMap::new();
    for offer in offers {
        let id = (offer.origin, offer.manifest.version.clone());
        if withdrawals.contains(&(offer.origin, id.1.clone(), offer.manifest.track.clone())) {
            plan.withdrawn_formats
                .insert(id.clone(), offer.manifest.format.clone());
            plan.withdrawn.insert(id);
            continue;
        }
        by_track
            .entry((offer.origin, offer.manifest.track.clone()))
            .or_default()
            .push(offer);
    }
    for (_, mut versions) in by_track {
        versions.sort_by_key(|o| std::cmp::Reverse(rank(&o.manifest)));
        let mut versions = versions.into_iter();
        if let Some(best) = versions.next() {
            plan.current
                .insert((best.origin, best.manifest.version.clone()), best);
        }
        for older in versions {
            plan.stale
                .insert((older.origin, older.manifest.version.clone()), older);
        }
    }
    for (holder, value) in held {
        if !members.contains(&holder) || released.contains(&(holder, value.file.clone())) {
            continue;
        }
        let origin = match &value.origin {
            None => holder,
            Some(hex) => match hex.parse::<NodeId>() {
                Ok(origin) => origin,
                Err(_) => continue,
            },
        };
        let id = (origin, value.version.clone());
        // A held record counts only for the digest its origin signed.
        if plan
            .offer(&id)
            .is_some_and(|offer| offer.manifest.digest == value.digest)
        {
            plan.holders.entry(id).or_default().push((holder, value));
        }
    }
    plan.capabilities = advertised
        .into_iter()
        .filter(|(node, _)| members.contains(node))
        .map(|(node, (_, c))| (node, c))
        .collect();
    plan
}

#[cfg(test)]
#[path = "plan_tests.rs"]
pub(crate) mod tests;
