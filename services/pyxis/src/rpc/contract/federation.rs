//! Wire shapes of the stage-2 federation operations: conflicts, the library snapshot and
//! device continuation (D58, D59).
//!
//! Part of the protocol source of truth: `operations.rs` names these types in its request
//! and response unions; typeshare and schemars read them from here.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use super::{RpcAuthGrant, RpcFailure, RpcLibraryAlbum};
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
    /// account holds, or a write only a removed core made).
    pub alternatives: Vec<RpcConflictAlternative>,
    /// Writes a removed core made past the point its removal cut (partition limit B,
    /// D103). This core keeps them as evidence and never applies them: a listen listed
    /// here is missing from this core's journal, and any other value here is shown by no
    /// authorized record of this key. Absent when there are none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post_removal: Option<Vec<RpcPostRemovalRecord>>,
}

/// One record a removed core wrote after its removal's cut (D103).
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPostRemovalRecord {
    /// The removed core (node id) that wrote it.
    pub author: String,
    /// Its position in that core's log.
    pub seq: u32,
    /// The record's value as its domain describes it.
    pub value: PluginValue,
    /// A listen's public event id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    /// The device that sent a listen, when the event names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    /// When a listen happened (`listenedAt`, a station session's `startedAt`, a
    /// capture's `capturedAt`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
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
    /// The federated account this core binds the caller's account to, when federated. A
    /// client that switches cores checks it, so it never drains into another account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub federated_account: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum LibrarySnapshotOutcome {
    Ready(RpcLibrarySnapshot),
    Unavailable(RpcFailure),
}

/// Continue a replicated device of this account on this core (D59). A person issues the
/// pairing code here with `auth.pairing.create`, as for a new device; the grant keeps the
/// device id, so listens the device queued drain unchanged.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceContinueRequest {
    pub code: String,
    pub device_id: String,
    /// Defaults to the replicated name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum DeviceContinueOutcome {
    Ready(RpcAuthGrant),
    InvalidCode,
    Expired,
    /// No replicated device of this account has that id.
    UnknownDevice,
    Revoked,
    /// This core or a peer already continued the device.
    AlreadyContinued,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceRevokeRequest {
    pub device_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum DeviceRevokeOutcome {
    /// The device's token stops working here, and on each peer when the fact arrives.
    Revoked,
    /// The token stops working here only: the account is federated, but federation is
    /// off or did not start, so the other cores still accept the device until it is
    /// revoked there (D157).
    RevokedHereOnly,
    Unknown,
    Unavailable(RpcFailure),
}
