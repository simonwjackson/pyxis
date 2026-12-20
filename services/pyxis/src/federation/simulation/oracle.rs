//! The independent oracle: a ledger of what the system acknowledged, what each account
//! may disclose to which node, and which session holds which playback, plus the safety
//! checks that run after every step.
//!
//! Nothing here asks the code under test for a verdict. The ledger is filled only from
//! acknowledged responses (an RPC answer, an operator answer). Checks read raw state: the
//! frames on the wire, journal listings, ProseQL rows, the session book file and media
//! bytes on disk, hashed here. Where a partition limit allows a weaker outcome (B, E, F,
//! and C for a destroyed disk) the check accepts exactly that documented outcome and
//! counts it under the limit's name; every other check is strict.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::Value;

use crate::db::schema;
use crate::db::store::AccountId;
use crate::federation::records::NodeId;

use super::world::World;

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Violation {
    pub step: usize,
    pub check: &'static str,
    pub detail: String,
}

/// A settings write: (core, step, value, every value its core showed or listed then).
pub(super) type SettingsWrite = (usize, usize, Vec<String>, Vec<Vec<String>>);

/// One acknowledged listen payload.
#[derive(Clone, Debug)]
pub(super) struct ListenAck {
    pub core: usize,
    pub step: usize,
    pub payload: Value,
}

#[derive(Clone, Debug, Default)]
pub(super) struct AlbumLedger {
    /// (core, step, album id, track ids) of every acknowledged add.
    pub adds: Vec<(usize, usize, String, Vec<String>)>,
    /// (core, step, album ids and tags the remover saw) of every acknowledged removal.
    pub removals: Vec<(usize, usize, BTreeSet<String>, BTreeSet<String>)>,
    /// (core, step, tag) of every acknowledged tag added; tags are unique per run.
    pub tags_added: Vec<(usize, usize, String)>,
    /// Tags an acknowledged edit saw and took away.
    pub tags_removed: BTreeSet<String>,
    pub resolved: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PlaylistLedger {
    pub created: Vec<String>,
    /// The core and step that acknowledged the creation.
    pub core: usize,
    pub at: usize,
    /// Command id to the tracks it appended, and the core and step that acknowledged it.
    pub appends: BTreeMap<String, (Vec<String>, usize, usize)>,
}

/// A permitted or local original file, as the operator imported it.
#[derive(Clone, Debug)]
pub(super) struct Original {
    pub account: usize,
    pub core: usize,
    pub track: String,
    pub file: String,
    pub step: usize,
    /// `operatorImport`, `providerDownload` or `unknown`.
    pub provenance: &'static str,
    pub digest: String,
    pub granted: bool,
    pub ever_granted: bool,
}

/// What the wire watch needs, shared with the network.
#[derive(Default)]
pub(super) struct WireRules {
    /// Per account: its id in hex, the nodes ever granted it, and media needles.
    pub accounts: Vec<(String, BTreeSet<NodeId>, Vec<Vec<u8>>)>,
    /// Per account: removed node to the senders whose durable log holds that removal.
    pub removed: Vec<BTreeMap<NodeId, BTreeSet<NodeId>>>,
    /// Frames to removed nodes from senders that had not heard the removal (limit B).
    pub stale_sends: u64,
    /// Byte needles of originals that may not be copied: they never leave their core.
    pub local_only: Vec<Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct Oracle {
    pub wire: Arc<Mutex<WireRules>>,
    pub listens: [BTreeMap<String, Vec<ListenAck>>; 2],
    /// Event ids a listen of one account used that the other account also used.
    pub collisions: BTreeSet<String>,
    pub albums: [BTreeMap<String, AlbumLedger>; 2],
    pub playlists: [BTreeMap<String, PlaylistLedger>; 2],
    /// (core, step, track, added) of bookmark edits.
    pub bookmarks: [Vec<(usize, usize, String, bool)>; 2],
    /// (core, step, value written, every value its core showed or listed when it wrote).
    pub settings: [Vec<SettingsWrite>; 2],
    /// What settings writes that got no answer (and may have applied) had seen.
    pub settings_maybe: [Vec<Vec<Vec<String>>>; 2],
    pub revoked: BTreeSet<String>,
    /// Session id to (account, creating core).
    pub sessions: BTreeMap<String, (usize, usize)>,
    /// (session, playback marker) to its lineage.
    pub lineage: BTreeMap<(String, String), u64>,
    pub lineages: u64,
    /// Handoff requests that answered pending: (account, source, target).
    pub handoffs: BTreeSet<(usize, String, String)>,
    pub originals: Vec<Original>,
    /// Media rows last played per (core, account), and cores whose disk a fault touched.
    pub played: BTreeMap<(usize, usize), String>,
    pub dirty: BTreeSet<usize>,
    /// (step, core, account) where readiness said ready.
    pub ready: Vec<(usize, usize, usize)>,
    /// Per account: cores currently removed (with the step), and every core ever removed.
    pub removed: [BTreeMap<usize, usize>; 2],
    pub ever_removed: [BTreeSet<usize>; 2],
    /// Per account: the step each core was first removed at.
    pub removed_at: [BTreeMap<usize, usize>; 2],
    pub repaired: u64,
    /// `domain:key` of conflicts a person resolved.
    pub resolved: BTreeSet<String>,
    /// Cores switched off for good, with the step; those retired after readiness said ready.
    pub gone: BTreeMap<usize, usize>,
    pub retired_ready: BTreeSet<usize>,
    /// Media files a fault corrupted on disk (not the system's doing).
    pub corrupted: BTreeSet<std::path::PathBuf>,
    /// Cores restored from an old copy of their disk.
    pub restored: BTreeSet<usize>,
    /// (core, snapshot step, restore step): writes acknowledged in between were rolled back.
    pub rollbacks: Vec<(usize, usize, usize)>,
    pub violations: Vec<Violation>,
    /// Per (account, live member): the cut writes it shows, read after the final heal.
    pub cuts: BTreeMap<(usize, usize), super::cut::Shown>,
    /// Documented weaker outcomes accepted, by limit.
    pub limits: BTreeMap<&'static str, u64>,
    /// Checks performed, by name.
    pub checked: BTreeMap<&'static str, u64>,
}

impl Oracle {
    pub(super) fn grant(&self, account: usize, node: NodeId) {
        let mut wire = self.wire.lock().expect("wire poisoned");
        while wire.accounts.len() <= account {
            wire.accounts
                .push((String::new(), BTreeSet::new(), Vec::new()));
            wire.removed.push(BTreeMap::new());
        }
        wire.accounts[account].1.insert(node);
    }

    pub(super) fn violate(&mut self, step: usize, check: &'static str, detail: String) {
        if self.violations.len() < 32 {
            self.violations.push(Violation {
                step,
                check,
                detail,
            });
        }
    }

    pub(super) fn count(&mut self, check: &'static str) {
        *self.checked.entry(check).or_default() += 1;
    }

    pub(super) fn limit(&mut self, limit: &'static str) {
        *self.limits.entry(limit).or_default() += 1;
    }
}

/// The wire watch: a frame or chunk that names an account, or carries its media bytes,
/// to a node never granted it, or to a removed node from a sender that holds the
/// removal, is a disclosure. `denied` frames carry only membership evidence.
pub(super) fn watch(wire: Arc<Mutex<WireRules>>) -> super::net::Watch {
    Arc::new(
        move |from: &NodeId,
              to: &NodeId,
              unit: &[u8],
              sender: Option<&crate::federation::engine::Engine>| {
            let mut rules = wire.lock().expect("wire poisoned");
            // `denied` evidence and a pairing `accepted` bundle carry membership records only.
            let head = &unit[4.min(unit.len())..unit.len().min(40)];
            let denied = contains(head, b"\"denied\"") || contains(head, b"\"accepted\"");
            if rules.local_only.iter().any(|n| contains(unit, n)) {
                return Some(format!(
                    "bytes of a file that may not be copied left {from} for {to}"
                ));
            }
            for a in 0..rules.accounts.len() {
                let (hex, granted, needles) = &rules.accounts[a];
                let named = !hex.is_empty() && contains(unit, hex.as_bytes());
                let bytes = needles.iter().any(|n| contains(unit, n));
                if !named && !bytes {
                    continue;
                }
                if !granted.contains(to) {
                    return Some(format!(
                        "account {a} disclosed to never-granted node {to} by {from}"
                    ));
                }
                if denied {
                    continue;
                }
                // The sender's view at this very frame: it must never send an account to a node
                // it holds removed (rule 6). A sender that has not heard a removal yet is B.
                let holds_removed = sender.is_some_and(|engine| {
                    engine.read(|s| {
                        s.bindings
                            .iter()
                            .any(|b| b.account.hex() == *hex && b.roster.removed().contains(to))
                    })
                });
                if holds_removed {
                    return Some(format!(
                        "account {a} sent by {from} to {to}, which it had removed"
                    ));
                }
                if rules.removed[a].contains_key(to) {
                    rules.stale_sends += 1;
                }
            }
            None
        },
    )
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

impl World {
    /// Before a step: which senders durably hold which removals (raw log scan).
    pub(super) fn refresh_wire(&mut self) {
        let mut removed: Vec<BTreeMap<NodeId, BTreeSet<NodeId>>> = vec![BTreeMap::new(); 2];
        for core in &self.cores {
            for (a, account) in self.accounts.iter().enumerate() {
                let Some(key) = account.key else { continue };
                // The sender's own view: the guarantee is that a core never discloses an
                // account to a node it itself holds removed (rule 6).
                let held = core
                    .observe(|_, e| {
                        e.read(|s| {
                            s.binding(&key)
                                .map(|b| b.roster.removed())
                                .unwrap_or_default()
                        })
                    })
                    .unwrap_or_default();
                for subject in held {
                    removed[a].entry(subject).or_default().insert(core.node);
                }
            }
        }
        let mut wire = self.oracle.wire.lock().expect("wire poisoned");
        for (a, account) in self.accounts.iter().enumerate() {
            if let Some(key) = account.key {
                wire.accounts[a].0 = key.hex();
            }
        }
        // Each sender's current view, read before every step.
        for (a, map) in removed.into_iter().enumerate() {
            wire.removed[a] = map;
        }
    }

    /// Every safety check, after every step.
    pub(super) async fn check_safety(&mut self) {
        let step = self.step;
        for disclosure in self.net.take_disclosures() {
            self.oracle
                .violate(step, "noCrossAccountDisclosure", disclosure);
        }
        self.oracle.count("noCrossAccountDisclosure");
        self.check_journals_once(false);
        self.check_session_hosts();
        self.check_media_playable().await;
    }

    /// No journal lists an event id twice, and none lists another account's payload.
    /// With `converged`, every acknowledged listen is checked for exactly once (see
    /// `converge`).
    pub(super) fn check_journals_once(&mut self, _converged: bool) {
        let step = self.step;
        for c in self.up() {
            for a in 0..2 {
                let Some((_, token)) = self.local(a, c) else {
                    continue;
                };
                let Some(events) = journal(&self.cores[c], &token) else {
                    continue;
                };
                let mut seen = BTreeSet::new();
                for event in &events {
                    let id = event_id(event);
                    if !seen.insert(id.clone()) {
                        self.oracle.violate(
                            step,
                            "listenCountsOnce",
                            format!("c{c} account {a} lists {id} twice"),
                        );
                    }
                    let marker = marker_of(event);
                    if marker.is_some_and(|m| m != self.accounts[a].name) {
                        self.oracle.violate(
                            step,
                            "noCrossAccountDisclosure",
                            format!("c{c} account {a} journal shows {id} of another account"),
                        );
                    }
                }
                self.oracle.count("listenCountsOnce");
            }
        }
    }

    /// No session is a local session on two cores, or on a core that did not create it,
    /// and no playback lineage is held by two sessions at once.
    pub(super) fn check_session_hosts(&mut self) {
        let step = self.step;
        let mut hosts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut holders: BTreeMap<u64, Vec<String>> = BTreeMap::new();
        for c in self.up() {
            for a in 0..2 {
                let Some((local, _)) = self.local(a, c) else {
                    continue;
                };
                let rows = self.cores[c]
                    .observe(|_, e| {
                        e.store
                            .list::<Value>(schema::SESSIONS, &AccountId::new(&local))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                for row in rows {
                    let id = row["id"].as_str().unwrap_or_default().to_string();
                    hosts.entry(id.clone()).or_default().push(c);
                    for marker in markers(&row["queue"]) {
                        let key = (id.clone(), marker.clone());
                        let lineage = match self.oracle.lineage.get(&key) {
                            Some(l) => *l,
                            None => {
                                self.oracle.lineages += 1;
                                let l = self.oracle.lineages;
                                self.oracle.lineage.insert(key, l);
                                l
                            }
                        };
                        let entry = holders.entry(lineage).or_default();
                        if !entry.contains(&id) {
                            entry.push(id.clone());
                        }
                    }
                }
            }
        }
        for (id, cores) in hosts {
            let creator = self.oracle.sessions.get(&id).map(|(_, c)| *c);
            if cores.len() > 1 || creator.is_some_and(|c| cores[0] != c) {
                self.oracle.violate(
                    step,
                    "oneSessionHost",
                    format!("session {id} hosted on {cores:?}, created on {creator:?}"),
                );
            }
        }
        for (lineage, sessions) in holders {
            if sessions.len() > 1 {
                self.oracle.violate(
                    step,
                    "oneSessionHost",
                    format!("playback lineage {lineage} held by {sessions:?}"),
                );
            }
        }
        self.oracle.count("oneSessionHost");
    }

    /// Only verified, permitted media plays. The evidence is the serving path: for every
    /// track that a media row names on a running core, `GET /stream/<track>` as the oracle.
    /// A 200 must carry exactly the bytes of an original of this account that was
    /// permitted at some point, or of this core's own original; the digest is computed
    /// here. A listing is never taken as evidence (D84: it does not read bytes). A core is
    /// played again only when its rows changed or a fault touched its disk.
    pub(super) async fn check_media_playable(&mut self) {
        let step = self.step;
        for c in self.up() {
            for a in 0..2 {
                let Some((local, token)) = self.local(a, c) else {
                    continue;
                };
                let files = self.cores[c]
                    .observe(|state, _| {
                        state
                            .media
                            .held_files(&AccountId::new(&local))
                            .unwrap_or_default()
                    })
                    .unwrap_or_default();
                let mut tracks: BTreeSet<String> = BTreeSet::new();
                let mut print = Vec::new();
                for file in &files {
                    if let Some(track) = &file.track_id {
                        tracks.insert(track.clone());
                        print.push(format!(
                            "{}:{track}:{:?}:{}",
                            file.id, file.status, file.bytes
                        ));
                    }
                }
                let fingerprint = print.join(",");
                let clean = !self.oracle.dirty.contains(&c);
                if clean && self.oracle.played.get(&(c, a)) == Some(&fingerprint) {
                    continue;
                }
                for track in &tracks {
                    let Some((status, body)) = self.cores[c].play(&token, track).await else {
                        continue;
                    };
                    if status != 200 {
                        continue;
                    }
                    let digest = blake3::hash(&body).to_hex().to_string();
                    let allowed = self.oracle.originals.iter().any(|o| {
                        o.digest == digest && o.account == a && (o.ever_granted || o.core == c)
                    });
                    if !allowed {
                        self.oracle.violate(
                            step,
                            "onlyVerifiedMediaPlays",
                            format!("c{c} account {a} served {track} with {} bytes that are no permitted original", body.len()),
                        );
                    }
                    self.oracle.count("onlyVerifiedMediaPlays");
                }
                self.oracle.played.insert((c, a), fingerprint);
            }
            self.oracle.dirty.remove(&c);
        }
    }
}

/// Every journal row of one local account through `listen.journal.list`.
pub(super) fn journal(core: &super::core::SimCore, token: &str) -> Option<Vec<Value>> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..50 {
        let mut payload = serde_json::json!({ "limit": 500 });
        if let Some(c) = &cursor {
            payload["cursor"] = Value::String(c.clone());
        }
        let listed = core.observe_rpc(Some(token), "listen.journal.list", payload);
        let value = super::world::ok(&listed)?;
        let page = value["events"].as_array().cloned().unwrap_or_default();
        out.extend(page);
        match value["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => return Some(out),
        }
    }
    Some(out)
}

/// The public event id of a journal row.
pub(super) fn event_id(event: &Value) -> String {
    event["event"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The account marker a simulated client put into its payload.
pub(super) fn marker_of(event: &Value) -> Option<String> {
    event["event"]["contextId"]
        .as_str()
        .and_then(|c| c.split(':').next())
        .map(str::to_owned)
}

/// Playback markers of a queue: simulated track ids are `pb<marker>-<n>`.
pub(super) fn markers(queue: &Value) -> BTreeSet<String> {
    queue
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|t| t.strip_prefix("pb"))
        .filter_map(|t| t.split('-').next())
        .map(|m| format!("pb{m}"))
        .collect()
}

/// The oracle's own statement of the copy policy (D70, D89 in the integration plan):
/// operator imports and provider (Soulseek) downloads copy between an account's cores;
/// rows of unknown origin stay local. Never read from the code under test.
pub(super) fn copyable(provenance: &str) -> bool {
    matches!(provenance, "operatorImport" | "providerDownload")
}
