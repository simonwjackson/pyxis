//! Account access as a replicated domain (D151, D152).
//!
//! Keys, each written only by the core it names (`authorize`), exported with
//! `Basis::OwnLatest`:
//! - `core/<node id>`: `{"apiUrl"}`, the API base URL the core advertises
//!   (`PYXIS_API_URL`, else its bind address). `account.cores.list` joins it with
//!   membership, so a client learns every core of its account from any one of them.
//! - `device/<device id>/<node id>`: `{"verifier"}`, the BLAKE3 hash of the device token
//!   that core issued. Another core accepts that token while the device's replicated fact
//!   (D59, library domain) is present and unrevoked there (`accounts::peers`). A hash
//!   cannot be turned back into a token; the token itself never leaves the core that
//!   issued it.
//!
//! A domain of its own, not new library keys: a core that predates it stores these
//! records without a validator and ignores them, so mixed versions keep syncing.
//! Nothing is projected; readers take the authorized heads from the engine.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::domain::{Basis, Domain, DomainError, Export, Head, NodeId, Projection};
use super::engine::Engine;
use crate::accounts::peers::{PeerCredentials, PeerDevice};
use crate::db::store::{AccountId, Store};

pub const DOMAIN: &str = "access";
const CORE_PREFIX: &str = "core/";
const DEVICE_PREFIX: &str = "device/";
const MAX_URL: usize = crate::settings::MAX_API_URL;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CoreFact {
    api_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct VerifierFact {
    verifier: String,
}

fn bytes<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect("access value serializes")
}

fn core_key(node: &NodeId) -> String {
    format!("{CORE_PREFIX}{node}")
}

fn device_key(device: &str, node: &NodeId) -> String {
    format!("{DEVICE_PREFIX}{device}/{node}")
}

/// The core a key names: the only author `authorize` allows.
fn named_node(key: &str) -> Option<NodeId> {
    if let Some(node) = key.strip_prefix(CORE_PREFIX) {
        return node.parse().ok();
    }
    let rest = key.strip_prefix(DEVICE_PREFIX)?;
    let (device, node) = rest.split_once('/')?;
    let id_ok = !device.is_empty() && device.len() <= 128 && !device.contains(char::is_control);
    id_ok.then(|| node.parse().ok()).flatten()
}

fn decode<T: Serialize + for<'de> Deserialize<'de>>(value: &[u8]) -> Option<T> {
    let decoded: T = serde_json::from_slice(value).ok()?;
    (bytes(&decoded) == value).then_some(decoded)
}

pub struct AccessDomain {
    store: Store,
    me: NodeId,
    api_url: String,
}

impl AccessDomain {
    pub fn new(store: Store, me: NodeId, api_url: String) -> Self {
        AccessDomain { store, me, api_url }
    }
}

impl Domain for AccessDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(
        &self,
        account: &AccountId,
        _members: &[super::NodeId],
    ) -> Result<Vec<Export>, DomainError> {
        let mut out = Vec::new();
        if !self.api_url.is_empty() {
            out.push(Export {
                key: core_key(&self.me),
                value: bytes(&CoreFact {
                    api_url: self.api_url.clone(),
                }),
                basis: Basis::OwnLatest,
            });
        }
        let verifiers = crate::accounts::continuation::local_verifiers(&self.store, account)
            .map_err(|e| DomainError::new(e.to_string()))?;
        for (device, verifier) in verifiers {
            out.push(Export {
                key: device_key(&device, &self.me),
                value: bytes(&VerifierFact { verifier }),
                basis: Basis::OwnLatest,
            });
        }
        Ok(out)
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        if named_node(key).is_none() {
            return Err(DomainError::new("access key is malformed"));
        }
        if key.starts_with(CORE_PREFIX) {
            let fact: CoreFact =
                decode(value).ok_or_else(|| DomainError::new("core value is not canonical"))?;
            let origin = crate::settings::api_origin(&fact.api_url).ok();
            if fact.api_url.len() > MAX_URL || origin.as_deref() != Some(fact.api_url.as_str()) {
                return Err(DomainError::new("core API URL is not an http(s) origin"));
            }
            return Ok(());
        }
        let fact: VerifierFact =
            decode(value).ok_or_else(|| DomainError::new("verifier value is not canonical"))?;
        let hex = fact.verifier.len() == 64
            && fact
                .verifier
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !hex {
            return Err(DomainError::new("verifier is not a BLAKE3 hex hash"));
        }
        Ok(())
    }

    fn authorize(&self, author: &NodeId, key: &str, _value: &[u8]) -> bool {
        named_node(key).as_ref() == Some(author)
    }

    fn project(&self, _: &AccountId, _: &str, _: &[Head]) -> Result<Projection, DomainError> {
        Ok(Projection::Unchanged)
    }
}

/// One core of an account, as `account.cores.list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCore {
    pub node: NodeId,
    pub label: String,
    /// `None` until the core's own record arrives (or it predates D151).
    pub api_url: Option<String>,
    pub this_core: bool,
}

/// Every current member of the federated account bound to `local`, this core first.
/// `None`: the account is not federated here. `own_url` is this core's setting, used
/// for itself before its own record is exported.
pub fn cores(engine: &Engine, local: &str, own_url: &str) -> Option<Vec<AccountCore>> {
    let me = engine.id();
    let (account, members) = engine.read(|s| {
        // A core removed from the account no longer serves it: it lists only itself.
        s.binding_for_local(local)
            .filter(|b| b.roster.is_member(&me))
            .map(|b| (b.account, b.roster.members()))
    })?;
    let domain = engine.domain(DOMAIN)?;
    let mut out: Vec<AccountCore> = members
        .into_iter()
        .map(|member| {
            let advertised = engine
                .heads_of(&account, &domain, &core_key(&member.id))
                .iter()
                .filter_map(|h| decode::<CoreFact>(&h.value))
                .map(|f| f.api_url)
                .max();
            let this_core = member.id == me;
            let api_url = match (this_core, advertised) {
                (true, _) if !own_url.is_empty() => Some(own_url.to_string()),
                (_, advertised) => advertised,
            };
            AccountCore {
                node: member.id,
                label: member.label,
                api_url,
                this_core,
            }
        })
        .collect();
    out.sort_by_key(|c| (!c.this_core, c.label.clone(), c.node.to_string()));
    Some(out)
}

/// The device whose token hashes to `token_hash`, from a verifier a current member
/// published for a bound account.
fn device_for(engine: &Engine, token_hash: &str) -> Option<PeerDevice> {
    let domain = engine.domain(DOMAIN)?;
    let me = engine.id();
    let candidates: Vec<(super::AccountKey, String, BTreeSet<NodeId>, Vec<String>)> =
        engine.read(|s| {
            s.bindings
                .iter()
                // A core removed from an account accepts no token through it (D152).
                .filter(|b| b.roster.is_member(&me))
                .map(|b| {
                    let members = b.roster.members().into_iter().map(|m| m.id).collect();
                    let keys = b
                        .log
                        .keys(DOMAIN)
                        .into_iter()
                        .filter(|k| k.starts_with(DEVICE_PREFIX))
                        .collect();
                    (b.account, b.local.clone(), members, keys)
                })
                .collect()
        });
    for (account, local, members, keys) in candidates {
        for key in keys {
            let Some(author) = named_node(&key) else {
                continue;
            };
            if !members.contains(&author) {
                continue;
            }
            let matches = engine.heads_of(&account, &domain, &key).iter().any(|h| {
                decode::<VerifierFact>(&h.value).is_some_and(|f| {
                    constant_time_eq::constant_time_eq(f.verifier.as_bytes(), token_hash.as_bytes())
                })
            });
            if matches {
                let rest = key.strip_prefix(DEVICE_PREFIX).unwrap_or_default();
                let device = rest.split_once('/').map(|(d, _)| d).unwrap_or_default();
                return Some(PeerDevice {
                    account: local,
                    device: device.to_string(),
                });
            }
        }
    }
    None
}

/// The engine as the verifier source of `accounts`, once it opens.
pub struct EnginePeers {
    pub slot: Arc<std::sync::OnceLock<Arc<Engine>>>,
    /// Set when the engine could not open (`Federation::failed`).
    pub failed: Arc<std::sync::atomic::AtomicBool>,
}

impl PeerCredentials for EnginePeers {
    fn device(&self, token_hash: &str) -> Option<PeerDevice> {
        let engine: &Arc<Engine> = self.slot.get()?;
        device_for(engine, token_hash)
    }

    fn opening(&self) -> bool {
        self.slot.get().is_none() && !self.failed.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(test)]
#[path = "access_domain_tests.rs"]
mod tests;
