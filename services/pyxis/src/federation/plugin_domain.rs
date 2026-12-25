//! Plugin configuration as a replicated domain (D162).
//!
//! An account's plugin configuration (Pandora's username and password, a Sonos seed host)
//! is the account's, not one core's: every core of the account uses it, and nobody sets it
//! up again per core.
//!
//! Keys: `config/<plugin id>/<node id>`, each written only by the core it names
//! (`authorize`), exported with `Basis::OwnLatest`. Value: canonical JSON of
//! [`ConfigFact`], the latest edit this core holds for that plugin: when and where it was
//! made, and the configuration sealed to every current member of the account
//! ([`super::sealed`]), or no seal for a removal. The state file and every peer's log hold
//! only the sealed bytes; the plaintext exists only in each core's own vault, encrypted
//! under that core's `credentials.key`, and in the plugin call.
//!
//! Every core publishes what its vault holds, also an edit it learned from a peer. That is
//! how a core that joins later gets the configuration: any member that sees it as a member
//! seals to it, so the core that made the edit need not be up. A core removed from the
//! account is never a recipient of a seal written after its removal, and the sync sends it
//! no record at all (authority rule 6).
//!
//! Projection keeps the latest edit by `(at, origin)` (`plugin_credentials::Edit`). Two
//! edits made on two cores at once both stand until the next round, then the later one
//! wins on both; there is no conflict to resolve. A domain of its own: a core that
//! predates it stores these records without a validator and ignores them.

use serde::{Deserialize, Serialize};

use super::domain::{Basis, Domain, DomainError, Export, Head, NodeId, Projection};
use super::identity::NodeKey;
use super::sealed::{self, SealError, Sealed};
use crate::db::store::AccountId;
use crate::plugin_credentials::{CredentialVault, Edit};
use crate::plugins::protocol::PluginValue;

pub const DOMAIN: &str = "plugins";
const PREFIX: &str = "config/";
const MAX_PLUGIN_ID: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConfigFact {
    /// Unix milliseconds of the edit.
    at: u64,
    /// The node id of the core that made the edit.
    origin: String,
    /// The configuration, sealed to the members; absent for a removal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed: Option<Sealed>,
}

fn key(plugin_id: &str, node: &NodeId) -> String {
    format!("{PREFIX}{plugin_id}/{node}")
}

/// The plugin id and the only author of a key.
fn parse_key(key: &str) -> Option<(&str, NodeId)> {
    let (plugin, node) = key.strip_prefix(PREFIX)?.rsplit_once('/')?;
    let plugin_ok = !plugin.is_empty()
        && plugin.len() <= MAX_PLUGIN_ID
        && !plugin.contains(|c: char| c == '/' || c.is_control());
    let node: NodeId = node.parse().ok()?;
    plugin_ok.then_some((plugin, node))
}

/// What a seal is bound to: the plugin and the edit, so a sealed value cannot be replayed
/// as another plugin's or another edit's.
fn context(plugin_id: &str, at: u64, origin: &str) -> Vec<u8> {
    format!("pyxis/federation/v1/plugin-config\0{plugin_id}\0{at}\0{origin}").into_bytes()
}

fn decode(value: &[u8]) -> Option<ConfigFact> {
    let fact: ConfigFact = serde_json::from_slice(value).ok()?;
    (serde_json::to_vec(&fact).ok()? == value).then_some(fact)
}

pub struct PluginDomain {
    vault: CredentialVault,
    node: NodeKey,
}

impl PluginDomain {
    pub fn new(vault: CredentialVault, node: NodeKey) -> Self {
        PluginDomain { vault, node }
    }

    /// The configuration a fact carries, as this core reads it. `Ok(None)`: a removal.
    /// `Err(NotForMe)`: sealed before this core was a member; a later seal will name it.
    fn read(&self, plugin_id: &str, fact: &ConfigFact) -> Result<Option<PluginValue>, SealError> {
        let Some(sealed) = &fact.sealed else {
            return Ok(None);
        };
        let plaintext = sealed::open(
            &self.node,
            &context(plugin_id, fact.at, &fact.origin),
            sealed,
        )?;
        serde_json::from_slice(&plaintext)
            .map(Some)
            .map_err(|_| SealError::Broken)
    }
}

fn failure(error: impl std::fmt::Display) -> DomainError {
    DomainError::new(error.to_string())
}

impl Domain for PluginDomain {
    fn name(&self) -> &'static str {
        DOMAIN
    }

    fn export(&self, account: &AccountId, members: &[NodeId]) -> Result<Vec<Export>, DomainError> {
        let me = self.node.id();
        let mut out = Vec::new();
        for entry in self.vault.entries(account).map_err(failure)? {
            let origin = entry.edit.origin.clone().unwrap_or_else(|| me.to_string());
            let sealed = match &entry.config {
                Some(config) => Some(sealed::seal(
                    &self.node,
                    &context(&entry.plugin_id, entry.edit.at, &origin),
                    &serde_json::to_vec(config).map_err(failure)?,
                    members,
                )),
                None => None,
            };
            let fact = ConfigFact {
                at: entry.edit.at,
                origin,
                sealed,
            };
            out.push(Export {
                key: key(&entry.plugin_id, &me),
                value: serde_json::to_vec(&fact).map_err(failure)?,
                basis: Basis::OwnLatest,
            });
        }
        Ok(out)
    }

    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError> {
        if parse_key(key).is_none() {
            return Err(DomainError::new("plugin config key is malformed"));
        }
        let fact =
            decode(value).ok_or_else(|| DomainError::new("plugin config is not canonical"))?;
        if fact.origin.parse::<NodeId>().is_err() {
            return Err(DomainError::new("plugin config origin is not a node id"));
        }
        if fact
            .sealed
            .as_ref()
            .is_some_and(|s| !sealed::well_formed(s))
        {
            return Err(DomainError::new("plugin config seal is malformed"));
        }
        Ok(())
    }

    fn authorize(&self, author: &NodeId, key: &str, _value: &[u8]) -> bool {
        parse_key(key).is_some_and(|(_, node)| node == *author)
    }

    fn project(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError> {
        let Some((plugin_id, author)) = parse_key(key) else {
            return Ok(Projection::Unchanged);
        };
        let me = self.node.id();
        if author == me {
            return Ok(Projection::Unchanged);
        }
        let mut facts: Vec<ConfigFact> = heads.iter().filter_map(|h| decode(&h.value)).collect();
        facts.sort_by(|a, b| (b.at, &b.origin).cmp(&(a.at, &a.origin)));
        for fact in facts {
            let config = match self.read(plugin_id, &fact) {
                Ok(config) => config,
                Err(SealError::NotForMe) => continue,
                Err(SealError::Broken) => {
                    return Err(DomainError::new(format!(
                        "the configuration of {plugin_id} from {author} does not open"
                    )))
                }
            };
            let edit = Edit {
                at: fact.at,
                origin: Some(fact.origin),
            };
            let applied = self
                .vault
                .apply(account, plugin_id, edit, config.as_ref(), &me.to_string())
                .map_err(failure)?;
            return Ok(match applied {
                true => Projection::Applied,
                false => Projection::Unchanged,
            });
        }
        Ok(Projection::Unchanged)
    }

    /// Never the configuration: when, where, and how many cores it is sealed to.
    fn describe(&self, value: &[u8]) -> serde_json::Value {
        match decode(value) {
            Some(fact) => serde_json::json!({
                "at": fact.at,
                "origin": fact.origin,
                "removed": fact.sealed.is_none(),
                "recipients": fact.sealed.map_or(0, |s| s.to.len()),
            }),
            None => serde_json::json!({ "bytes": value.len() }),
        }
    }
}

#[cfg(test)]
#[path = "plugin_domain_tests.rs"]
mod tests;
