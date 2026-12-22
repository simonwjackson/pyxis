//! In-memory routing hints and counters of the media mirror. None of this is a fact: a
//! restart forgets it, and the next pass learns it again. Times are monotonic and only
//! decide whom to ask first; they never order records.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use iroh::endpoint::Connection;
use serde_json::{json, Value};

use crate::db::store::AccountId;
use crate::federation::records::NodeId;

use super::transfer::REJECT_FOR;
use super::MediaMirror;

const REJECTIONS_SHOWN: usize = 32;

#[derive(Default)]
pub(crate) struct MirrorState {
    connections: BTreeMap<NodeId, Connection>,
    backoff: BTreeMap<NodeId, Instant>,
    unavailable: BTreeMap<(NodeId, String), Instant>,
    rejected: BTreeMap<(NodeId, String), (Instant, &'static str)>,
    served_bytes: u64,
    resumed_bytes: u64,
    /// Bytes read to check held files against their digests (`MediaMirror::intact`).
    hashed_bytes: u64,
    published: u64,
    refused: BTreeMap<&'static str, u64>,
    /// Versions that did not fit, with the bytes they were short by (D111).
    short: BTreeMap<String, u64>,
    /// When a write last hit a full disk, and how often that happened.
    full_at: Option<Instant>,
    no_space: u64,
    evicted: u64,
    peer_corrupt: u64,
    /// One writer per partial file: the pass and a peer stream share it by digest.
    partial_locks: BTreeMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>,
}

impl MediaMirror {
    fn with<R>(&self, f: impl FnOnce(&mut MirrorState) -> R) -> R {
        f(&mut self.state.lock().expect("media mirror state poisoned"))
    }

    pub(crate) fn cached_connection(&self, peer: &NodeId) -> Option<Connection> {
        self.with(|s| {
            s.connections
                .get(peer)
                .filter(|c| c.close_reason().is_none())
                .cloned()
        })
    }

    pub(crate) fn cache_connection(&self, peer: NodeId, connection: Connection) {
        self.with(|s| s.connections.insert(peer, connection));
    }

    pub(crate) fn forget_connection(&self, peer: &NodeId, connection: &Connection) {
        self.with(|s| {
            if s.connections
                .get(peer)
                .is_some_and(|c| c.stable_id() == connection.stable_id())
            {
                s.connections.remove(peer);
            }
        });
        connection.close(0u32.into(), b"silent");
    }

    /// Close outgoing media connections to peers that are members of no binding.
    pub(crate) fn keep_peers(&self, members: &BTreeSet<NodeId>) {
        self.with(|s| {
            s.connections.retain(|peer, connection| {
                let keep = members.contains(peer);
                if !keep {
                    connection.close(0u32.into(), b"revoked");
                }
                keep
            })
        });
    }

    pub(crate) fn back_off(&self, peer: NodeId) {
        self.with(|s| s.backoff.insert(peer, crate::ambient::instant()));
    }

    pub(crate) fn reject(&self, peer: NodeId, version: &str, reason: &'static str) {
        tracing::warn!(%peer, %version, %reason, "refused a media offer");
        self.with(|s| {
            s.rejected.insert(
                (peer, version.to_string()),
                (crate::ambient::instant(), reason),
            )
        });
    }

    pub(crate) fn note_unavailable(&self, peer: NodeId, version: &str) {
        self.with(|s| {
            s.unavailable
                .insert((peer, version.to_string()), crate::ambient::instant())
        });
    }

    /// Whether to skip this holder for this version now.
    pub(crate) fn skipped(
        &self,
        peer: &NodeId,
        version: &str,
        back_off: std::time::Duration,
    ) -> bool {
        self.with(|s| {
            let backing = s.backoff.get(peer).is_some_and(|at| {
                crate::ambient::instant().saturating_duration_since(*at) < back_off
            });
            let rejected = s
                .rejected
                .get(&(*peer, version.to_string()))
                .is_some_and(|(at, _)| {
                    crate::ambient::instant().saturating_duration_since(*at) < REJECT_FOR
                });
            let refused = s
                .unavailable
                .get(&(*peer, version.to_string()))
                .is_some_and(|at| {
                    crate::ambient::instant().saturating_duration_since(*at) < back_off
                });
            backing || rejected || refused
        })
    }

    pub(crate) fn note_served(&self, bytes: u64) {
        self.with(|s| s.served_bytes += bytes);
    }

    pub(crate) fn note_hashed(&self, bytes: u64) {
        self.with(|s| s.hashed_bytes += bytes);
    }

    pub(crate) fn note_resumed(&self, from: u64) {
        self.with(|s| s.resumed_bytes += from);
    }

    pub(crate) fn note_published(&self) {
        self.with(|s| s.published += 1);
    }

    pub(crate) fn note_short(&self, version: &str, bytes: u64) {
        self.with(|s| s.short.insert(version.to_string(), bytes));
    }

    pub(crate) fn note_peer_corrupt(&self) {
        self.with(|s| s.peer_corrupt += 1);
    }

    /// The lock of one partial file, by digest.
    pub(crate) fn partial_lock(&self, digest: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        self.with(|s| {
            s.partial_locks
                .entry(digest.to_string())
                .or_default()
                .clone()
        })
    }

    pub(crate) fn note_evicted(&self) {
        self.with(|s| s.evicted += 1);
    }

    /// Versions that did not fit when last tried, with the bytes they were short by.
    pub(crate) fn short(&self) -> BTreeMap<String, u64> {
        self.with(|s| s.short.clone())
    }

    pub(crate) fn clear_short(&self, version: &str) {
        self.with(|s| s.short.remove(version));
    }

    pub(crate) fn note_no_space(&self) {
        self.with(|s| {
            s.no_space += 1;
            s.full_at = Some(crate::ambient::instant());
        });
    }

    /// Whether a write hit a full disk within `back_off`: no transfer starts until then.
    pub(crate) fn out_of_space(&self, back_off: std::time::Duration) -> bool {
        self.with(|s| {
            s.full_at.is_some_and(|at| {
                crate::ambient::instant().saturating_duration_since(at) < back_off
            })
        })
    }

    pub(crate) fn note_refused(&self, reason: &'static str) {
        self.with(|s| *s.refused.entry(reason).or_default() += 1);
    }

    /// Counters, rejections and the partial files of one account, for `media`.
    pub(crate) fn describe_transfers(&self, local: &AccountId, status: &mut Value) {
        let partials: Vec<Value> = std::fs::read_dir(self.media.mirror_partials(local))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                json!({
                    "name": entry.file_name().to_string_lossy(),
                    "bytes": entry.metadata().map_or(0, |m| m.len()),
                })
            })
            .collect();
        self.with(|s| {
            status["transfers"] = json!({
                "servedBytes": s.served_bytes,
                "resumedFromBytes": s.resumed_bytes,
                "hashedBytes": s.hashed_bytes,
                "published": s.published,
                "refused": s.refused,
                "noSpace": s.no_space,
                "evicted": s.evicted,
                "peerCorrupt": s.peer_corrupt,
                "short": s.short,
                "rejected": s.rejected.iter().take(REJECTIONS_SHOWN).map(|((peer, version), (_, reason))| {
                    json!({ "holder": peer.to_string(), "version": version, "reason": reason })
                }).collect::<Vec<_>>(),
                "partials": partials,
            });
        });
    }
}
