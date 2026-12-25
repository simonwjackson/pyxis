//! The federation engine: durable state, export, import, projection and the background
//! loop that drives rounds and joins.
//!
//! Every method that touches disk or ProseQL is synchronous and runs on the blocking
//! pool. The state lock is a std mutex held only for in-memory work and the state save;
//! it is never held across a network await or a ProseQL call.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::db::store::{AccountId, Store};
use crate::listen::ListenLog;
use crate::media::Media;
use crate::sessions::{SessionEvents, Sessions};

use super::access_domain::AccessDomain;
use super::config::FederationConfig;
use super::domain::{alternative_id, Domain, Export, Head, Projection};
use super::identity::NodeKey;
use super::library_domain::{LibraryDomain, LibraryEvents};
use super::listen_domain::ListenDomain;
use super::media::MediaMirror;
use super::membership::{self, DOMAIN as MEMBERSHIP};
use super::plugin_domain::PluginDomain;
use super::records::{
    heads, AccountKey, Appended, Basis, Lane, LogId, NodeId, Record, Version, Writer,
};
use super::session_domain::SessionDomain;
use super::state::{Binding, State};
use crate::library::Library;
use crate::plugin_credentials::CredentialVault;

pub type Fault = String;
/// Cancellation tokens of live rounds per (peer, account), each with a registration id.
pub(crate) type LiveRounds = BTreeMap<(NodeId, AccountKey), Vec<(u64, CancellationToken)>>;

/// The running federation of one core. Dropping it stops every task.
pub struct Federation {
    stop: CancellationToken,
    engine: Arc<OnceLock<Arc<Engine>>>,
    /// Set when the engine could not open: the core serves without federation.
    failed: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Federation {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Where committed projections are announced: session effects and album changes, both
/// published by the realtime layer to the account's subscribers (D61, D91).
pub struct Events {
    pub sessions: Arc<dyn SessionEvents>,
    pub library: Arc<dyn LibraryEvents>,
}

/// The core's services that the replicated domains read and project into.
pub struct Services {
    pub listen: ListenLog,
    pub library: Library,
    pub sessions: Sessions,
    pub media: Media,
    /// Plugin configuration, replicated sealed to the members (D162).
    pub credentials: CredentialVault,
}

impl Federation {
    /// Start in the background and return at once. Local startup never waits for key
    /// loading, the endpoint, a dial or a peer. A failure is logged and leaves the core
    /// serving without federation.
    pub fn start(
        config: FederationConfig,
        store: Store,
        services: Services,
        events: Events,
    ) -> Federation {
        let stop = CancellationToken::new();
        let slot: Arc<OnceLock<Arc<Engine>>> = Arc::default();
        let failed: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let (task_stop, task_slot, task_failed) = (stop.clone(), slot.clone(), failed.clone());
        tokio::spawn(async move {
            let opened = crate::ambient::blocking(move || {
                Engine::open_core(config, store, services, events)
            })
            .await;
            let engine = match opened {
                Ok(Ok(engine)) => Arc::new(engine),
                Ok(Err(error)) => {
                    task_failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return tracing::error!(%error, "federation did not start");
                }
                Err(error) => {
                    task_failed.store(true, std::sync::atomic::Ordering::SeqCst);
                    return tracing::error!(%error, "federation did not start");
                }
            };
            let _ = task_slot.set(engine.clone());
            // D113: members' verified copies become remote candidates for playback.
            if let Some(mirror) = engine.mirror() {
                mirror
                    .media
                    .set_peer_source(Arc::new(super::media::peer::EnginePeers::new(
                        Arc::downgrade(&engine),
                        super::transport::Iroh,
                    )));
            }
            tracing::info!(node = %engine.node.id(), "federation started");
            super::network::run(engine, task_stop).await;
        });
        Federation {
            stop,
            engine: slot,
            failed,
        }
    }

    /// The engine once it has opened; `None` while starting or after a start failure.
    pub fn engine(&self) -> Option<Arc<Engine>> {
        self.engine.get().cloned()
    }

    /// The slot the engine appears in once it opens, for readers such as the RPC layer.
    pub fn slot(&self) -> Arc<OnceLock<Arc<Engine>>> {
        self.engine.clone()
    }

    /// True once the engine failed to open; it stays false while it is still opening.
    pub fn failed(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.failed.clone()
    }
}

pub struct Engine {
    pub(crate) config: FederationConfig,
    pub(crate) dir: PathBuf,
    pub(crate) state_dir: PathBuf,
    pub(crate) node: NodeKey,
    /// The node key and the lane this start writes on (D120).
    pub(crate) writer: Writer,
    pub(crate) store: Store,
    state: Mutex<State>,
    domains: Vec<Arc<dyn Domain>>,
    /// The media mirror, which owns the byte channel beside the record sync (M20).
    pub(crate) media: Option<Arc<MediaMirror>>,
    /// Projection conflicts from the latest pass, per (account, domain, key).
    conflicts: Mutex<BTreeMap<(AccountKey, String, String), String>>,
    /// Held by each projection from reading its heads to storing its outcomes. Without it,
    /// two overlapping projections of one key (an export's and a round's) can end in the
    /// wrong order: the one that read fewer heads stores its outcome last and erases the
    /// other's conflict, and nothing projects that key again.
    projecting: Mutex<()>,
    /// Live rounds per (peer, account), cancelled when the peer loses membership.
    pub(crate) live: Mutex<LiveRounds>,
    pub(crate) live_ids: std::sync::atomic::AtomicU64,
    /// Outgoing connections per peer, reused across rounds.
    pub(crate) connections: Mutex<BTreeMap<NodeId, iroh::endpoint::Connection>>,
    pub(crate) endpoint: OnceLock<iroh::Endpoint>,
    /// Whether the endpoint is bound, or why not (D149); `status` reports it.
    pub(crate) endpoint_status: crate::optional_listener::ListenerStatus,
    pub(crate) wake: tokio::sync::Notify,
    /// One join attempt at a time, so an explicit `join` and the background poll never
    /// hold two pairing streams to one inviter.
    pub(crate) joining: tokio::sync::Mutex<()>,
    /// The session service, for readiness. Set right after open.
    pub(crate) sessions: OnceLock<Sessions>,
}

/// What an import did.
#[derive(Debug, Default)]
pub struct Imported {
    pub stored: usize,
    pub keys: BTreeSet<(String, String)>,
    pub membership: bool,
}

impl Engine {
    /// Open the engine of one core with every domain registered, without the network
    /// loop. Blocking: `Federation::start` runs it on the blocking pool, then
    /// `network::run`; the federation fault campaign drives the opened engine itself.
    pub(crate) fn open_core(
        config: FederationConfig,
        store: Store,
        services: Services,
        events: Events,
    ) -> Result<Engine, Fault> {
        let Services {
            listen,
            library,
            sessions,
            media,
            credentials,
        } = services;
        let mirror = Arc::new(MediaMirror::new(
            media,
            config.media.capabilities,
            &store.state_dir().join("federation"),
        ));
        mirror.attach(library.clone(), sessions.clone());
        let registered = mirror.clone();
        // A domain that names this core (the library's own-ancestor fold, the session
        // host) needs the node id, which exists once the key is loaded.
        let held = sessions.clone();
        let (access_store, api_url) = (store.clone(), config.api_url.clone());
        let domains = move |node: &NodeKey| -> Vec<Arc<dyn Domain>> {
            let me = node.id();
            registered.set_node(me);
            let mut domains: Vec<Arc<dyn Domain>> = vec![
                Arc::new(ListenDomain::new(listen)),
                Arc::new(LibraryDomain::new(library, me).with_events(events.library)),
                registered,
                Arc::new(AccessDomain::new(access_store, me, api_url)),
                Arc::new(PluginDomain::new(credentials, node.clone())),
            ];
            match SessionDomain::new(sessions, me, events.sessions) {
                Ok(domain) => domains.push(Arc::new(domain)),
                // Sessions then stay local: no view, no handoff across cores.
                Err(error) => tracing::error!(%error, "sessions are not federated"),
            }
            domains
        };
        let engine = Engine::open(config, store, domains, Some(mirror))?;
        let _ = engine.sessions.set(held);
        Ok(engine)
    }

    fn open(
        config: FederationConfig,
        store: Store,
        domains: impl FnOnce(&NodeKey) -> Vec<Arc<dyn Domain>>,
        media: Option<Arc<MediaMirror>>,
    ) -> Result<Engine, Fault> {
        let state_dir = store.state_dir().to_path_buf();
        let dir = state_dir.join("federation");
        let node = NodeKey::load_or_create(&dir).map_err(|e| format!("node key: {e}"))?;
        let domains = domains(&node);
        let state = State::load(&dir).map_err(|e| format!("federation state: {e}"))?;
        // Every start writes on a fresh lane, after every lane of its own this disk holds:
        // a disk restored from an older copy cannot know the records it wrote after the
        // copy, so it must never write at their positions (D120).
        let me = node.id();
        let lane = Lane::open(
            state
                .bindings
                .iter()
                .flat_map(|b| b.log.lanes(&me).into_keys()),
        );
        let writer = Writer::new(node.clone(), lane);
        let engine = Engine {
            config,
            dir,
            state_dir,
            node,
            writer,
            store,
            state: Mutex::new(state),
            domains,
            media,
            conflicts: Mutex::default(),
            projecting: Mutex::default(),
            live: Mutex::default(),
            live_ids: Default::default(),
            connections: Mutex::default(),
            endpoint: OnceLock::new(),
            endpoint_status: crate::optional_listener::ListenerStatus::new("federation endpoint"),
            wake: tokio::sync::Notify::new(),
            joining: tokio::sync::Mutex::new(()),
            sessions: OnceLock::new(),
        };
        // Projection after commit: a crash between an import and its projection leaves
        // durable records that this pass applies.
        for account in engine.accounts() {
            engine.tell_membership(&account);
            engine.project_all(&account);
        }
        Ok(engine)
    }

    pub fn id(&self) -> NodeId {
        self.node.id()
    }

    /// `PYXIS_FEDERATION_PAUSE_FILE` exists: no round or media pass starts and none is served.
    pub(crate) fn paused(&self) -> bool {
        self.config
            .pause_file
            .as_ref()
            .is_some_and(|path| path.exists())
    }

    pub(crate) fn domains(&self) -> &[Arc<dyn Domain>] {
        &self.domains
    }

    /// Node, address, bindings with members, and outgoing joins.
    pub fn status(&self) -> Value {
        let me = self.id();
        let live: usize = self
            .live
            .lock()
            .expect("live rounds poisoned")
            .values()
            .map(Vec::len)
            .sum();
        let addr = self.endpoint.get().map(super::network::own_addr);
        self.read(|s| {
            let bindings: Vec<Value> = s
                .bindings
                .iter()
                .map(|b| {
                    let members: Vec<Value> = b
                        .roster
                        .members()
                        .iter()
                        .map(|m| json!({ "node": m.id.to_string(), "label": m.label, "self": m.id == me }))
                        .collect();
                    let removed: Vec<String> = b.roster.removed().iter().map(ToString::to_string).collect();
                    let pending: Vec<Value> = b
                        .pending
                        .iter()
                        .filter(|p| !p.refused && p.expires_at > super::state::now())
                        .map(|p| json!({ "node": p.peer.to_string(), "label": p.label, "expiresAt": p.expires_at }))
                        .collect();
                    json!({
                        "localAccount": b.local,
                        "account": b.account.hex(),
                        "member": b.roster.is_member(&me),
                        "members": members,
                        "removed": removed,
                        "pending": pending,
                        "records": b.log.len(),
                    })
                })
                .collect();
            let joins: Vec<Value> = s
                .joins
                .iter()
                .map(|j| json!({ "localAccount": j.local, "host": j.host.id.to_string(), "phase": j.phase, "code": j.code }))
                .collect();
            json!({
                "node": me.to_string(),
                // Sync rounds and media transfers in flight, with any peer.
                "liveRounds": live,
                "addrs": addr.map(|a| a.ip_addrs().map(ToString::to_string).collect::<Vec<_>>()),
                "endpoint": self.endpoint_status.to_json(),
                "bindings": bindings,
                "joins": joins,
            })
        })
    }

    pub(crate) fn domain(&self, name: &str) -> Option<Arc<dyn Domain>> {
        self.domains.iter().find(|d| d.name() == name).cloned()
    }

    /// Read the state under its lock.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        f(&self.state.lock().expect("federation state poisoned"))
    }

    /// Change routing hints in memory only; they reach disk with the next commit.
    pub(crate) fn with_hints(&self, f: impl FnOnce(&mut State)) {
        f(&mut self.state.lock().expect("federation state poisoned"));
    }

    /// Change the state and save it. On an error from `f` or from the save, the
    /// in-memory state is reloaded from disk, so memory never runs ahead of the file.
    pub(crate) fn commit<R>(
        &self,
        f: impl FnOnce(&mut State) -> Result<R, Fault>,
    ) -> Result<R, Fault> {
        let mut state = self.state.lock().expect("federation state poisoned");
        let result = f(&mut state).and_then(|value| {
            state
                .save(&self.dir)
                .map(|()| value)
                .map_err(|e| format!("save federation state: {e}"))
        });
        if result.is_err() {
            match State::load(&self.dir) {
                Ok(fresh) => *state = fresh,
                Err(error) => tracing::error!(%error, "federation state reload failed"),
            }
        }
        result
    }

    pub(crate) fn accounts(&self) -> Vec<AccountKey> {
        self.read(|s| s.bindings.iter().map(|b| b.account).collect())
    }

    /// Bindings where this core is still a member.
    pub(crate) fn active(&self) -> Vec<(AccountKey, String)> {
        let me = self.id();
        self.read(|s| {
            s.bindings
                .iter()
                .filter(|b| b.roster.is_member(&me))
                .map(|b| (b.account, b.local.clone()))
                .collect()
        })
    }

    /// Write a record for every exported local value that the log does not already carry
    /// (see [`carried`]), then project the keys it wrote, so a local write that is
    /// concurrent with a held head is merged or listed at once.
    pub(crate) fn export(&self, account: &AccountKey) -> Result<usize, Fault> {
        let Some((local, members)) = self.read(|s| {
            s.binding(account)
                .map(|b| (b.local.clone(), b.roster.member_ids()))
        }) else {
            return Ok(0);
        };
        let local_id = AccountId::new(&local);
        if !self.config.export_delay.is_zero() {
            // Runs on the blocking pool, never on a runtime thread.
            std::thread::sleep(self.config.export_delay);
        }
        let mut exports = Vec::new();
        for domain in &self.domains {
            let values = domain.export(&local_id, &members).map_err(|e| e.0)?;
            // A record every peer would refuse must never be written: it would stop the
            // peers taking anything more from this core's log.
            exports.extend(values.into_iter().filter_map(|e| {
                match domain.validate(&e.key, &e.value) {
                    Ok(()) => Some((domain.name(), e)),
                    Err(error) => {
                        tracing::warn!(domain = domain.name(), key = %e.key, %error, "an export fails its own check; not written");
                        None
                    }
                }
            }));
        }
        let me = self.id();
        // Every tick exports; an export the log already carries writes no state. A save
        // rewrites the whole state file, so a no-op commit per tick costs its full size.
        let fresh = self.read(|s| {
            s.binding(account).is_some_and(|b| {
                b.roster.is_member(&me)
                    && exports
                        .iter()
                        .any(|(domain, export)| !carried(b, &me, domain, export))
            })
        });
        if !fresh {
            return Ok(0);
        }
        let writer = &self.writer;
        let written = self.commit(|state| {
            let binding = state.binding_mut(account).ok_or("binding vanished")?;
            if !binding.roster.is_member(&me) {
                return Ok(BTreeSet::new());
            }
            let mut written = BTreeSet::new();
            for (domain, export) in exports {
                if carried(binding, &me, domain, &export) {
                    continue;
                }
                binding.log.write(
                    writer,
                    *account,
                    domain,
                    &export.key,
                    export.value,
                    &export.basis,
                );
                written.insert((domain.to_string(), export.key));
            }
            Ok(written)
        })?;
        if !written.is_empty() {
            self.project(account, &written);
        }
        Ok(written.len())
    }

    /// Settle an open conflict of one key: the domain turns the chosen alternative into a
    /// value, and this core writes it as a successor of every current head, then projects
    /// the key. Refused when the heads changed since `heads_of` read them.
    pub fn resolve(
        &self,
        account: &AccountKey,
        domain_name: &str,
        key: &str,
        choice: &str,
    ) -> Result<Value, Fault> {
        let domain = self
            .domain(domain_name)
            .ok_or_else(|| format!("unknown domain '{domain_name}'"))?;
        let Some(local) = self.read(|s| s.binding(account).map(|b| b.local.clone())) else {
            return Err("unknown account".into());
        };
        let heads = self.heads_of(account, &domain, key);
        if heads.is_empty() {
            return Err(format!("no records for {domain_name} key '{key}'"));
        }
        let value = domain
            .resolve(&AccountId::new(local), key, &heads, choice)
            .map_err(|e| e.0)?;
        domain.validate(key, &value).map_err(|e| e.0)?;
        let parents: Vec<Version> = heads.iter().map(|h| h.version.clone()).collect();
        let me = self.id();
        let writer = &self.writer;
        self.commit(|state| {
            let binding = state.binding_mut(account).ok_or("binding vanished")?;
            if !binding.roster.is_member(&me) {
                return Err("this core is no longer a member of the account".into());
            }
            let records = binding.log.by_key(domain_name, key);
            let mut now: Vec<&Version> = authorized_heads(binding, &records)
                .into_iter()
                .map(|r| &r.version)
                .collect();
            let mut then: Vec<&Version> = parents.iter().collect();
            now.sort();
            then.sort();
            if now != then {
                return Err("the conflict changed; read it again".into());
            }
            binding.log.write(
                writer,
                *account,
                domain_name,
                key,
                value.clone(),
                &Basis::Supersedes(parents.clone()),
            );
            Ok(())
        })?;
        let keys = BTreeSet::from([(domain_name.to_string(), key.to_string())]);
        self.project(account, &keys);
        Ok(json!({
            "domain": domain_name,
            "key": key,
            "resolved": alternative_id(&value),
        }))
    }

    /// The authorized heads of one key that the domain's own rule allows.
    pub(crate) fn heads_of(
        &self,
        account: &AccountKey,
        domain: &Arc<dyn Domain>,
        key: &str,
    ) -> Vec<Head> {
        self.read(|s| {
            let Some(binding) = s.binding(account) else {
                return Vec::new();
            };
            let records = binding.log.by_key(domain.name(), key);
            authorized_heads(binding, &records)
                .into_iter()
                .filter(|r| domain.authorize(&r.author, &r.key, &r.value))
                .map(|r| Head {
                    author: r.author,
                    version: r.version.clone(),
                    value: r.value.clone(),
                })
                .collect()
        })
    }

    /// Verify and store records from a member. Unknown authors are skipped (with the
    /// rest of their records in this batch) until their admission arrives.
    pub(crate) fn import(
        &self,
        account: &AccountKey,
        records: Vec<Record>,
    ) -> Result<Imported, Fault> {
        let mut checked = Vec::with_capacity(records.len());
        // A signed record whose value this core refuses stops its own log here, and only
        // that log: logs stay contiguous, and every other log of the batch still applies.
        let mut refused: BTreeMap<LogId, u64> = BTreeMap::new();
        for record in records {
            if record.account != *account || record.check().is_err() {
                return Err("peer sent an invalid record".into());
            }
            let problem = if record.domain == MEMBERSHIP {
                (membership::MemberValue::decode(&record.value).is_none()
                    || record.key.parse::<NodeId>().is_err())
                .then(|| "invalid membership record".to_string())
            } else {
                self.domain(&record.domain)
                    .and_then(|d| d.validate(&record.key, &record.value).err())
                    .map(|e| e.0)
            };
            if let Some(problem) = problem {
                tracing::warn!(author = %record.author, seq = record.seq, domain = %record.domain, key = %record.key, %problem, "refused a record; its log stops there for this batch");
                let at = refused.entry(record.log()).or_insert(record.seq);
                *at = (*at).min(record.seq);
                continue;
            }
            checked.push(record);
        }
        checked.retain(|r| refused.get(&r.log()).is_none_or(|bad| r.seq < *bad));
        // Fork pairs come again every round; a batch that adds nothing writes no state.
        let known = self.read(|s| {
            s.binding(account).is_some_and(|b| {
                checked
                    .iter()
                    .all(|r| b.log.get(&r.log(), r.seq) == Some(r) || b.evidence.contains(r))
            })
        });
        if known {
            return Ok(Imported::default());
        }
        let imported = self.commit(|state| {
            let binding = state.binding_mut(account).ok_or("unknown account")?;
            let mut imported = Imported::default();
            let mut skipped: BTreeSet<LogId> = BTreeSet::new();
            // A log that forked in this batch takes nothing more from it: a record above the
            // fork would extend this core's branch with the other branch's records.
            let mut forked: BTreeSet<LogId> = BTreeSet::new();
            let mut pending = checked;
            loop {
                let before = imported.stored;
                let mut later = Vec::new();
                for record in pending {
                    let log = record.log();
                    if forked.contains(&log) {
                        continue;
                    }
                    if skipped.contains(&log) || !binding.roster.is_known(&record.author) {
                        skipped.insert(log);
                        later.push(record);
                        continue;
                    }
                    match binding.log.append(record.clone()) {
                        Appended::Stored => {
                            imported.stored += 1;
                            if record.domain == MEMBERSHIP {
                                imported.membership = true;
                                binding.refresh();
                            }
                            imported.keys.insert((record.domain, record.key));
                        }
                        Appended::Held => {}
                        Appended::Gap => {
                            skipped.insert(log);
                        }
                        Appended::Equivocation => {
                            forked.insert(log);
                            binding.note_evidence(record);
                        }
                    }
                }
                // A membership record later in this batch can make an earlier author known.
                if imported.stored == before || later.is_empty() {
                    break;
                }
                skipped.clear();
                pending = later;
            }
            Ok(imported)
        })?;
        if imported.membership {
            self.revoke_lost(account);
        }
        Ok(imported)
    }

    /// Hold checked membership records outside the log (removal evidence), then apply
    /// what they change.
    pub(crate) fn learn(&self, account: &AccountKey, records: Vec<Record>) -> Result<(), Fault> {
        self.commit(|state| {
            state
                .binding_mut(account)
                .ok_or("unknown account")?
                .learn(records);
            Ok(())
        })?;
        self.revoke_lost(account);
        Ok(())
    }

    /// Project the given keys of one account after their records are durable.
    pub(crate) fn project(&self, account: &AccountKey, keys: &BTreeSet<(String, String)>) {
        let Some(local) = self.read(|s| s.binding(account).map(|b| b.local.clone())) else {
            return;
        };
        let local = AccountId::new(local);
        let _one_at_a_time = self
            .projecting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for domain in &self.domains {
            let name = domain.name();
            let items: Vec<(String, Vec<Head>)> = keys
                .iter()
                .filter(|(d, _)| d == name)
                .map(|(_, key)| (key.clone(), self.heads_of(account, domain, key)))
                .collect();
            if items.is_empty() {
                continue;
            }
            // Bounded chunks keep one store commit small.
            for chunk in items.chunks(256) {
                let outcomes = domain.project_batch(&local, chunk);
                let mut conflicts = self.conflicts.lock().expect("conflicts poisoned");
                for ((key, _), outcome) in chunk.iter().zip(outcomes) {
                    let slot = (*account, name.to_string(), key.clone());
                    match outcome {
                        Ok(Projection::Conflict(reason)) => {
                            conflicts.insert(slot, reason);
                        }
                        Ok(_) => {
                            conflicts.remove(&slot);
                        }
                        Err(error) => {
                            tracing::warn!(domain = %name, %key, %error, "federation projection failed");
                            conflicts.insert(slot, format!("projection failed: {error}"));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn project_all(&self, account: &AccountKey) {
        let keys: BTreeSet<(String, String)> = self.read(|s| {
            s.binding(account)
                .map(|b| {
                    self.domains
                        .iter()
                        .flat_map(|d| {
                            b.log
                                .keys(d.name())
                                .into_iter()
                                .map(|k| (d.name().to_string(), k))
                        })
                        .collect()
                })
                .unwrap_or_default()
        });
        self.project(account, &keys);
    }

    /// Cancel live rounds of peers that are no longer members, and close a peer's
    /// connection when it is a member of no binding (revocation closes live access).
    pub(crate) fn revoke_lost(&self, account: &AccountKey) {
        let members: BTreeSet<NodeId> = self.read(|s| {
            s.binding(account)
                .map(|b| b.roster.members().into_iter().map(|m| m.id).collect())
                .unwrap_or_default()
        });
        let mut live = self.live.lock().expect("live rounds poisoned");
        live.retain(|(peer, acct), tokens| {
            if acct == account && !members.contains(peer) {
                tokens.iter().for_each(|(_, token)| token.cancel());
                return false;
            }
            true
        });
        drop(live);
        let me = self.id();
        let still: BTreeSet<NodeId> = self.read(|s| {
            s.bindings
                .iter()
                .filter(|b| b.roster.is_member(&me))
                .flat_map(|b| b.roster.members())
                .map(|m| m.id)
                .collect()
        });
        self.connections
            .lock()
            .expect("connections poisoned")
            .retain(|peer, connection| {
                let keep = still.contains(peer);
                if !keep {
                    connection.close(0u32.into(), b"revoked");
                }
                keep
            });
        if let Some(mirror) = &self.media {
            mirror.keep_peers(&still);
        }
        // Re-project: a membership change can authorize or deauthorize stored records.
        self.project_all(account);
        self.tell_membership(account);
    }

    /// Tell every domain which nodes membership removed from the account. The evidence
    /// is the durable log, so this runs after a membership import and again at open.
    pub(crate) fn tell_membership(&self, account: &AccountKey) {
        let Some((local, removed)) = self.read(|s| {
            s.binding(account)
                .map(|b| (AccountId::new(&b.local), b.roster.removed()))
        }) else {
            return;
        };
        for domain in &self.domains {
            domain.membership(&local, &removed);
        }
    }

    /// Open conflicts of one account: keys whose projection reported a conflict (with
    /// their different heads, each with its [`alternative_id`]), post-removal records and
    /// equivocations. Different heads that the domain merged cleanly are not a conflict.
    pub fn conflicts(&self, account: &AccountKey) -> Value {
        // The listing reads current state, not the result of the last pass: a local write
        // since then (a continue, a cancel, an accept on retry, a retirement) can settle a
        // listed key without a new record for it. Every listed key is projected again first;
        // projection is idempotent. Runs on the blocking pool.
        let listed: BTreeSet<(String, String)> = self
            .conflicts
            .lock()
            .expect("conflicts poisoned")
            .keys()
            .filter(|(acct, _, _)| acct == account)
            .map(|(_, domain, key)| (domain.clone(), key.clone()))
            .collect();
        if !listed.is_empty() {
            self.project(account, &listed);
        }
        let open: BTreeMap<(String, String), String> = self
            .conflicts
            .lock()
            .expect("conflicts poisoned")
            .iter()
            .filter(|((acct, _, _), _)| acct == account)
            .map(|((_, domain, key), reason)| ((domain.clone(), key.clone()), reason.clone()))
            .collect();
        let projected: Vec<Value> = open
            .iter()
            .map(
                |((domain, key), reason)| json!({ "domain": domain, "key": key, "reason": reason }),
            )
            .collect();
        self.read(|s| {
            let Some(binding) = s.binding(account) else {
                return json!({ "conflicts": [], "postRemoval": [], "equivocations": [] });
            };
            let mut heads_out = Vec::new();
            for domain in &self.domains {
                for key in binding.log.keys(domain.name()) {
                    if !open.contains_key(&(domain.name().to_string(), key.clone())) {
                        continue;
                    }
                    let records = binding.log.by_key(domain.name(), &key);
                    let heads = authorized_heads(binding, &records);
                    let distinct: BTreeSet<&[u8]> = heads.iter().map(|r| r.value.as_slice()).collect();
                    if distinct.len() > 1 {
                        let values: Vec<Value> = heads
                            .iter()
                            .map(|r| json!({
                                "id": alternative_id(&r.value),
                                "author": r.author.to_string(),
                                "value": domain.describe(&r.value),
                            }))
                            .collect();
                        heads_out.push(json!({ "domain": domain.name(), "key": key, "heads": values }));
                    }
                }
            }
            let post_removal: Vec<Value> = binding
                .log
                .iter()
                .filter(|r| !binding.roster.allows(r))
                .map(|r| {
                    let value = self
                        .domains
                        .iter()
                        .find(|d| d.name() == r.domain)
                        .map_or(Value::Null, |d| d.describe(&r.value));
                    // `shown`: an authorized record of the key holds the same value, so the
                    // cut takes nothing away from this core.
                    let shown = binding
                        .log
                        .by_key(&r.domain, &r.key)
                        .iter()
                        .any(|o| o.value == r.value && binding.roster.allows(o));
                    json!({ "author": r.author.to_string(), "lane": r.lane, "seq": r.seq, "domain": r.domain, "key": r.key, "value": value, "shown": shown })
                })
                .collect();
            // A fork: two signed records at one (author, lane, seq). Both are kept and
            // listed; neither is dropped, applied in place of the other or signed again
            // (D121).
            let describe = |r: &Record| {
                let value = self
                    .domain(&r.domain)
                    .map_or_else(|| json!(r.value.len()), |d| d.describe(&r.value));
                json!({ "domain": r.domain, "key": r.key, "digest": r.digest(), "value": value })
            };
            let equivocations: Vec<Value> = binding
                .forks()
                .into_iter()
                .map(|(held, other)| json!({
                    "author": held.author.to_string(),
                    "lane": held.lane,
                    "seq": held.seq,
                    "records": [describe(held), describe(other)],
                }))
                .collect();
            json!({
                "conflicts": heads_out,
                "projection": projected,
                "postRemoval": post_removal,
                "equivocations": equivocations,
            })
        })
    }
}

/// Whether the log already carries an exported value. An independent value (an append) is
/// carried by any record of its key, so a value that a resolution superseded is never
/// written again. A successor value is carried only by a current authorized head with the
/// same value that also covers every version of its basis: a peer that wrote the same
/// value on another basis does not supersede what this edit supersedes. An `OwnLatest`
/// value is carried only by what this core (`author`) wrote last. When that is two concurrent
/// records (a start that forgot what an earlier start wrote, D122), nothing carries it, so
/// the next write supersedes both and the single writer never lists itself. In every case only
/// authorized records carry a value (D101, D105): a local principal's write that a removed
/// peer also recorded after its removal is still this core's to export, and a core that
/// pairs again writes once more what it wrote past its own removal's cut. A removed peer's
/// write is never re-authored because no domain exports what its projector wrote.
pub(crate) fn carried(binding: &Binding, author: &NodeId, domain: &str, export: &Export) -> bool {
    let records = binding.log.by_key(domain, &export.key);
    let authorized = |r: &Record| binding.roster.allows(r);
    match export.basis {
        Basis::Independent => records
            .iter()
            .any(|r| r.value == export.value && authorized(r)),
        Basis::Supersedes(ref parents) => authorized_heads(binding, &records)
            .iter()
            .any(|r| super::domain::carries(&r.version, &r.value, &export.value, parents)),
        // What this core wrote last already says it; another author's equal value does not.
        Basis::OwnLatest => match binding.log.own_latest(author, domain, &export.key)[..] {
            [only] => only.value == export.value && authorized(only),
            _ => false,
        },
    }
}

/// Heads among the records an author was authorized to write.
pub(crate) fn authorized_heads<'a>(binding: &Binding, records: &[&'a Record]) -> Vec<&'a Record> {
    let allowed: Vec<&Record> = records
        .iter()
        .filter(|r| binding.roster.allows(r))
        .copied()
        .collect();
    heads(&allowed)
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
