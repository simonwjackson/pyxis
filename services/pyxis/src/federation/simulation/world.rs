//! The world of one seed: its cores, its two accounts, its clients and its network.
//!
//! Setup is fixed per world shape and never shrunk: every core claims a device and
//! creates a second local account, `music` on every core; then account P pairs
//! every core but the fifth, and account Q pairs every core but the third. The local
//! account bound to P is `default` on even cores and the second account on odd ones, so
//! equal local names and ids never line up with one federated account. Core 2 never
//! holds Q: it is the peer without access to the second account.

use std::collections::BTreeMap;
use std::path::PathBuf;

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{json, Value};

use crate::federation::records::{AccountKey, NodeId};

use super::ambient::Clock;
use super::core::SimCore;
use super::net::Net;
use super::oracle::Oracle;

/// One federated account of the world.
pub(super) struct Account {
    /// `P` or `Q`: also the marker its clients put into payloads.
    pub name: &'static str,
    pub key: Option<AccountKey>,
    /// The cores granted this account at setup, with the local account id on each.
    pub local: BTreeMap<usize, String>,
    /// The operator's own device token for the bound local account, per core.
    pub admin: BTreeMap<usize, String>,
}

/// A queued client write that its core has not acknowledged yet.
#[derive(Clone, Debug)]
pub(super) enum Queued {
    Listen(Value),
}

/// A listening device of one account, as the worker would hold it.
pub(super) struct Client {
    pub account: usize,
    pub device: String,
    /// The device's token on each core that issued one.
    pub tokens: BTreeMap<usize, String>,
    pub core: usize,
    pub outbox: Vec<Queued>,
    /// Every listen payload this client sent, in order.
    pub sent: Vec<Value>,
    pub revoked: bool,
}

pub(super) struct World {
    pub root: tempfile::TempDir,
    pub clock: Clock,
    pub net: Net,
    pub cores: Vec<SimCore>,
    pub accounts: Vec<Account>,
    pub clients: Vec<Client>,
    pub oracle: Oracle,
    pub rng: StdRng,
    /// The last copy of each core's disk, with the step it was taken at.
    pub snapshots: BTreeMap<usize, (PathBuf, usize)>,
    pub step: usize,
    /// Session id to the client whose device hosts it.
    pub owners: BTreeMap<String, usize>,
    /// Playback markers handed out so far.
    pub playbacks: u64,
    /// Notes of documented weaker outcomes and skipped steps, for the report.
    pub notes: Vec<String>,
}

pub(super) fn ok(response: &Value) -> Option<&Value> {
    let outcome = &response["outcome"];
    matches!(
        outcome["status"].as_str(),
        Some("ready" | "applied" | "removed" | "unchanged")
    )
    .then(|| &outcome["value"])
}

impl World {
    pub(super) fn new(seed: u64, cores: u8) -> World {
        let tmp = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let root = tempfile::Builder::new()
            .prefix("pyxis-fedsim-")
            .tempdir_in(tmp)
            .expect("temp dir");
        let clock = Clock::new();
        let net = Net::new();
        let cores = (0..cores as usize)
            .map(|i| SimCore::new(i, root.path(), seed, clock.clone(), &net))
            .collect();
        World {
            root,
            clock,
            net,
            cores,
            accounts: vec![
                Account {
                    name: "P",
                    key: None,
                    local: BTreeMap::new(),
                    admin: BTreeMap::new(),
                },
                Account {
                    name: "Q",
                    key: None,
                    local: BTreeMap::new(),
                    admin: BTreeMap::new(),
                },
            ],
            clients: Vec::new(),
            oracle: Oracle::default(),
            rng: StdRng::seed_from_u64(seed ^ 0x5eed_5eed),
            snapshots: BTreeMap::new(),
            step: 0,
            owners: BTreeMap::new(),
            playbacks: 0,
            notes: Vec::new(),
        }
    }

    pub(super) fn node(&self, core: usize) -> NodeId {
        self.cores[core].node
    }

    /// Cores that may hold account `a` from setup.
    pub(super) fn granted(&self, a: usize, core: usize) -> bool {
        let n = self.cores.len();
        match a {
            0 => !(n == 5 && core == 4),
            _ => core != 2,
        }
    }

    pub(super) fn draw(&mut self) -> u64 {
        self.rng.gen()
    }

    /// A ULID for a client-chosen id, from the world's clock and randomness.
    pub(super) fn ulid(&mut self) -> String {
        let random: u128 = self.rng.gen();
        ulid::Ulid::from_parts(self.clock.millis() as u64, random).to_string()
    }

    /// Open every core, claim devices, create the second accounts, pair, add clients.
    pub(super) async fn setup(&mut self) -> Result<(), String> {
        let net = self.net.clone();
        for core in &mut self.cores {
            core.open(&net)?;
        }
        for i in 0..self.cores.len() {
            let claimed = self.cores[i].rpc(
                None,
                "auth.device.claim",
                json!({ "name": format!("op{i}") }),
            );
            let grant = ok(&claimed)
                .ok_or(format!("claim on c{i}: {claimed}"))?
                .clone();
            let default_token = grant["bearerToken"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let created = self.cores[i].rpc(
                Some(&default_token),
                "account.create",
                json!({ "name": "music", "deviceName": format!("op{i}") }),
            );
            let second = ok(&created)
                .ok_or(format!("account.create on c{i}: {created}"))?
                .clone();
            let second_id = second["account"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let second_token = second["bearerToken"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let p_default = i % 2 == 0;
            for a in 0..2 {
                if !self.granted(a, i) {
                    continue;
                }
                let only = !self.granted(1 - a, i);
                let use_default = only || (a == 0) == p_default;
                let (local, token) = if use_default {
                    ("default".to_string(), default_token.clone())
                } else {
                    (second_id.clone(), second_token.clone())
                };
                self.accounts[a].local.insert(i, local);
                self.accounts[a].admin.insert(i, token);
            }
        }
        for a in 0..2 {
            self.pair_account(a).await?;
        }
        self.gossip_until_quiet(6).await;
        for a in 0..2 {
            let homes: Vec<usize> = self.accounts[a].local.keys().copied().collect();
            for c in 0..2 {
                let core = homes[(c * 2 + a) % homes.len()];
                self.add_client(a, core)?;
            }
        }
        Ok(())
    }

    /// Pair every granted core into account `a`, founded on its first granted core.
    async fn pair_account(&mut self, a: usize) -> Result<(), String> {
        let members: Vec<usize> = self.accounts[a].local.keys().copied().collect();
        let founder = if a == 0 {
            members[0]
        } else {
            members[1.min(members.len() - 1)]
        };
        for &joiner in members.iter().filter(|&&m| m != founder) {
            self.pair(a, founder, joiner).await?;
        }
        let key = self.cores[founder]
            .engine()
            .and_then(|e| {
                e.read(|s| {
                    s.binding_for_local(&self.accounts[a].local[&founder])
                        .map(|b| b.account)
                })
            })
            .ok_or("no binding after pairing")?;
        self.accounts[a].key = Some(key);
        for &m in &members {
            self.oracle.grant(a, self.node(m));
        }
        Ok(())
    }

    /// One pairing through the real protocol: invite, join, a person compares the code
    /// and admits it, the joiner polls and binds.
    pub(super) async fn pair(
        &mut self,
        a: usize,
        host: usize,
        joiner: usize,
    ) -> Result<(), String> {
        let host_local = self.accounts[a].local[&host].clone();
        let joiner_local = self.accounts[a].local[&joiner].clone();
        let invited = self.cores[host]
            .operate(json!({ "op": "invite", "account": host_local }))
            .await?;
        let ticket = invited["ticket"].as_str().ok_or("no ticket")?.to_string();
        let joined = self.cores[joiner]
            .operate(json!({ "op": "join", "account": joiner_local, "ticket": ticket, "label": format!("c{joiner}") }))
            .await?;
        self.net.settle().await;
        let code = joined["code"]
            .as_str()
            .ok_or(format!("no code: {joined}"))?
            .to_string();
        self.cores[host]
            .operate(json!({ "op": "admit", "account": host_local, "code": code }))
            .await?;
        self.cores[joiner].poll_joins().await;
        self.net.settle().await;
        let status = self.cores[joiner]
            .operate(json!({ "op": "joinStatus", "account": joiner_local }))
            .await?;
        if status["phase"] != "joined" {
            return Err(format!(
                "c{joiner} did not join {}: {status}",
                self.accounts[a].name
            ));
        }
        Ok(())
    }

    /// A new device for account `a` on `core`: a pairing code from the operator's device,
    /// redeemed by the new device.
    fn add_client(&mut self, a: usize, core: usize) -> Result<(), String> {
        let admin = self.accounts[a].admin[&core].clone();
        let code = self.cores[core].rpc(Some(&admin), "auth.pairing.create", json!({}));
        let code = ok(&code).ok_or(format!("pairing.create: {code}"))?["code"].clone();
        let index = self.clients.len();
        let paired = self.cores[core].rpc(
            None,
            "auth.device.pair",
            json!({ "name": format!("client{index}"), "code": code }),
        );
        let grant = ok(&paired).ok_or(format!("device.pair: {paired}"))?.clone();
        let device = grant["device"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let token = grant["bearerToken"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if let Some(state) = self.cores[core].state() {
            state.sessions.attach_device(&device);
        }
        self.clients.push(Client {
            account: a,
            device,
            tokens: BTreeMap::from([(core, token)]),
            core,
            outbox: Vec::new(),
            sent: Vec::new(),
            revoked: false,
        });
        Ok(())
    }

    /// Cores that are running.
    pub(super) fn up(&self) -> Vec<usize> {
        (0..self.cores.len())
            .filter(|&i| self.cores[i].is_up())
            .collect()
    }

    /// Cores not switched off for good.
    pub(super) fn alive(&self) -> Vec<usize> {
        (0..self.cores.len())
            .filter(|&i| !self.cores[i].gone)
            .collect()
    }

    /// Resolve a generated core index to a running core.
    pub(super) fn pick_up(&self, core: u8) -> Option<usize> {
        let up = self.up();
        (!up.is_empty()).then(|| up[core as usize % up.len()])
    }

    pub(super) fn client(&self, client: u8) -> usize {
        client as usize % self.clients.len()
    }

    /// The local account and an operator token of account `a` on `core`, while bound.
    pub(super) fn local(&self, a: usize, core: usize) -> Option<(String, String)> {
        let account = &self.accounts[a];
        Some((
            account.local.get(&core)?.clone(),
            account.admin.get(&core)?.clone(),
        ))
    }

    /// One sync round from `from` to `to` (every account both hold), served to the end.
    pub(super) async fn round(&mut self, from: usize, to: usize) {
        if from == to || !self.cores[from].is_up() {
            return;
        }
        let peer = self.node(to);
        self.cores[from].export();
        self.cores[from].round(peer, None).await;
        self.net.settle().await;
        self.reap();
    }

    /// Rounds between every pair of running cores that can reach each other.
    pub(super) async fn gossip(&mut self) {
        let up = self.up();
        for &from in &up {
            for &to in &up {
                self.round(from, to).await;
            }
        }
    }

    /// Gossip until no core holds a record another reachable member lacks, or `limit`.
    pub(super) async fn gossip_until_quiet(&mut self, limit: usize) {
        for _ in 0..limit {
            let before = self.record_counts();
            self.gossip().await;
            if self.record_counts() == before {
                return;
            }
        }
    }

    fn record_counts(&self) -> Vec<usize> {
        self.cores
            .iter()
            .map(|c| {
                c.inside(|_, e| e.read(|s| s.bindings.iter().map(|b| b.log.len()).sum()))
                    .unwrap_or(0)
            })
            .collect()
    }

    /// Drop every core whose armed crash fired during the last call.
    pub(super) fn reap(&mut self) {
        let net = self.net.clone();
        for core in &mut self.cores {
            core.reap(&net);
        }
    }

    /// Reopen a crashed core (never a gone one) and reconnect its clients' devices.
    pub(super) fn reopen(&mut self, core: usize) -> bool {
        if self.cores[core].gone || self.cores[core].is_up() {
            return false;
        }
        let net = self.net.clone();
        if self.cores[core].open(&net).is_err() {
            self.cores[core].crash(&net);
            return false;
        }
        let devices: Vec<String> = self
            .clients
            .iter()
            .filter(|c| c.core == core)
            .map(|c| c.device.clone())
            .collect();
        if let Some(state) = self.cores[core].state() {
            for device in devices {
                state.sessions.attach_device(&device);
            }
        }
        true
    }
}
