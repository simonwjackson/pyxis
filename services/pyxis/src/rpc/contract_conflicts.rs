//! Wire shapes of the public conflict operations and the library change feed (D58, D59).
//!
//! Part of the protocol source of truth: `contract.rs` names these types in its request
//! and response unions; typeshare and schemars read them from here.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use super::contract::{RpcFailure, RpcLibraryAlbum};
use crate::plugins::protocol::PluginValue;

/// One value a conflict can be settled on.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcConflictAlternative {
    /// Stable on every core: name it in `account.conflict.resolve`.
    pub id: String,
    /// The core (node id) that wrote it, when it came from a peer record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The domain's value as JSON.
    pub value: PluginValue,
}

/// One unresolved key of a replicated or local domain.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcConflict {
    /// `library`, `listen`, or a later domain.
    pub domain: String,
    pub key: String,
    pub reason: String,
    /// Empty when the conflict cannot be settled by a choice (an id another local
    /// account holds).
    pub alternatives: Vec<RpcConflictAlternative>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ConflictsListOutcome {
    Ready(Vec<RpcConflict>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConflictResolveRequest {
    pub domain: String,
    pub key: String,
    /// An alternative id from `account.conflicts.list`.
    pub choice: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcConflictResolution {
    pub domain: String,
    pub key: String,
    /// The id of the value written as the successor of every alternative.
    pub resolved: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ConflictResolveOutcome {
    Resolved(RpcConflictResolution),
    /// No open conflict has that domain and key on this core.
    Unknown,
    /// The alternatives changed since they were read, or the choice names none of them.
    Rejected(RpcFailure),
    Unavailable(RpcFailure),
}

/// An album or track id that left the library: removed, or merged into `successor`.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcRetiredId {
    pub id: String,
    /// `album` or `track`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
    pub retired_at: String,
}

/// The library as one core holds it: every album, and an explicit tombstone for every id
/// that left. A client deletes only what `retired` names, never what `albums` omits.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcLibrarySnapshot {
    pub albums: Vec<RpcLibraryAlbum>,
    pub retired: Vec<RpcRetiredId>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum LibrarySnapshotOutcome {
    Ready(RpcLibrarySnapshot),
    Unavailable(RpcFailure),
}
