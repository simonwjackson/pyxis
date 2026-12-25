//! The interface a replicated domain implements.
//!
//! The engine owns records, membership, sync, signatures and authorization by membership.
//! A domain owns the meaning of its keys and values: what local writes it exports, which
//! values it accepts, an optional rule on top of membership, and how authorized heads
//! become local state. The library, sessions and media workers each add one
//! implementation and register it in [`super::engine::Federation::start`].
//!
//! Rules (see `docs/architecture/federation-authority.md`, "Domain interface"):
//! - `export` reads committed local state and the current members only, and must be
//!   idempotent: the same state and members give the same bytes. The engine writes
//!   a record only when an exported value is not already the value of a current head of
//!   its key, so a value the projector wrote is never exported again as a local write.
//! - Deletion is an exported tombstone value. The engine never infers deletion (D51).
//! - Keys and values are canonical: two cores that mean the same fact produce the same
//!   bytes.
//! - `project` runs after the records are durable, at start and after membership
//!   changes. It is idempotent, never waits on the network and is called from the
//!   blocking pool.

use crate::db::store::AccountId;

pub use super::records::{Basis, NodeId, Version};

/// One value a domain wants in the account's federated state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub key: String,
    pub value: Vec<u8>,
    pub basis: Basis,
}

/// Whether a head with `value` at `version` carries a local edit to `edited` made on
/// `basis`: the same value, and its version covers every version of that basis. One rule
/// for both sides: the engine writes no record for such an edit (`engine::carried`), and a
/// domain settles the edit's pending row on such a head, whoever authored it. Two rules
/// that disagree leave an edit pending that no record will ever settle.
pub fn carries(version: &Version, value: &[u8], edited: &[u8], basis: &[Version]) -> bool {
    value == edited && basis.iter().all(|p| super::records::covers(version, p))
}

/// One authorized head of a key, as the domain sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub author: NodeId,
    pub version: Version,
    pub value: Vec<u8>,
}

/// What projecting one key did to local state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Projection {
    Applied,
    Unchanged,
    /// The key is in conflict; the text says why. Listed by `conflicts`.
    Conflict(String),
}

/// The stable id of one alternative of an open conflict: the first 16 bytes of the
/// BLAKE3 hash of its value, in hex. Equal values have one id on every core, so a person
/// can read a conflict on one core and resolve it on another.
pub fn alternative_id(value: &[u8]) -> String {
    blake3::hash(value).to_hex()[..32].to_string()
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct DomainError(pub String);

impl DomainError {
    pub fn new(message: impl Into<String>) -> Self {
        DomainError(message.into())
    }
}

pub trait Domain: Send + Sync + 'static {
    /// Stable wire name. Never reuse a name. `membership` is reserved.
    fn name(&self) -> &'static str;

    /// Local durable writes this core authored for one bound local account. `members` are
    /// the account's current members in this core's view, itself included: a value sealed
    /// to them (D162) names them, so a change of membership changes the value.
    fn export(&self, account: &AccountId, members: &[NodeId]) -> Result<Vec<Export>, DomainError>;

    /// Shape and size check for a value from any peer. `Err`: the record is refused.
    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError>;

    /// A rule on top of membership, such as "only the session host". Default: allow.
    fn authorize(&self, _author: &NodeId, _key: &str, _value: &[u8]) -> bool {
        true
    }

    /// Apply the authorized heads of one key to local state.
    fn project(
        &self,
        account: &AccountId,
        key: &str,
        heads: &[Head],
    ) -> Result<Projection, DomainError>;

    /// Apply many keys at once; the engine calls this with each imported batch. Override
    /// it to commit a batch in one store write. The result has one entry per item, in
    /// order. Default: `project` per key.
    fn project_batch(
        &self,
        account: &AccountId,
        items: &[(String, Vec<Head>)],
    ) -> Vec<Result<Projection, DomainError>> {
        items
            .iter()
            .map(|(key, heads)| self.project(account, key, heads))
            .collect()
    }

    /// Settle an open conflict of one key explicitly. `heads` are the key's authorized
    /// heads (at least one); `choice` is the [`alternative_id`] a person chose. Return the
    /// value the engine writes as a successor of every head, then projects. The result
    /// must pass `validate`. Default: refuse, for a domain that never reports a conflict.
    fn resolve(
        &self,
        _account: &AccountId,
        _key: &str,
        _heads: &[Head],
        _choice: &str,
    ) -> Result<Vec<u8>, DomainError> {
        Err(DomainError::new(format!(
            "domain {} has no conflicts to resolve",
            self.name()
        )))
    }

    /// Membership of the account changed, or the engine opened: `removed` are the nodes
    /// with an effective, durable removal (stage 3 trait change, D69). Idempotent; must
    /// not wait on the network. Default: nothing.
    fn membership(&self, _account: &AccountId, _removed: &[NodeId]) {}

    /// How a value reads in a conflict listing. Default: UTF-8 text when it is, else
    /// the byte count.
    fn describe(&self, value: &[u8]) -> serde_json::Value {
        serde_json::from_slice(value).unwrap_or_else(|_| match std::str::from_utf8(value) {
            Ok(text) => serde_json::Value::String(text.into()),
            Err(_) => serde_json::json!({ "bytes": value.len() }),
        })
    }
}
