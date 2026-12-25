//! Wire shapes of the stage-2 federation operations: conflicts, the library snapshot,
//! device continuation (D58, D59) and this core's storage setting for copies (D158).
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

/// Where a storage value in force came from (D158).
#[typeshare]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcStorageSource {
    /// `core.storage.set` or `pyxis federation media-storage` set it on this core.
    Setting,
    /// The core's environment (`PYXIS_FEDERATION_MEDIA_LIMIT_BYTES`, `_RESERVE_BYTES`).
    Environment,
    /// The built-in default: no limit; a reserve of the larger of the floor and the
    /// percentage of the filesystem.
    Default,
}

/// Permitted versions this core wants and its storage setting holds back.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStorageHeldBack {
    #[typeshare(serialized_as = "number")]
    pub files: u64,
    /// The full length of those versions.
    #[typeshare(serialized_as = "number")]
    pub bytes: u64,
    /// Files the byte limit holds back.
    #[typeshare(serialized_as = "number")]
    pub by_limit: u64,
    /// Files the free-space reserve holds back.
    #[typeshare(serialized_as = "number")]
    pub by_reserve: u64,
}

/// This core's storage for copies of the account's files from other cores (D158). The
/// setting belongs to the core that answers: every core of an account has its own.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcCoreStorage {
    /// The byte limit on copies; absent: unlimited.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[typeshare(serialized_as = "Option<number>")]
    pub limit_bytes: Option<u64>,
    pub limit_source: RpcStorageSource,
    /// Free space every copy leaves on the filesystem of the media directory.
    #[typeshare(serialized_as = "number")]
    pub reserve_bytes: u64,
    pub reserve_source: RpcStorageSource,
    /// The default reserve: the larger of this many bytes and `reservePercent` of the
    /// filesystem.
    #[typeshare(serialized_as = "number")]
    pub reserve_floor_bytes: u64,
    #[typeshare(serialized_as = "number")]
    pub reserve_percent: u64,
    /// The media directory's filesystem, as statvfs reports it.
    #[typeshare(serialized_as = "number")]
    pub filesystem_bytes: u64,
    #[typeshare(serialized_as = "number")]
    pub available_bytes: u64,
    /// Every ready media file of this core, originals and copies.
    #[typeshare(serialized_as = "number")]
    pub media_bytes: u64,
    /// Ready copies, which the limit counts with the partial files.
    #[typeshare(serialized_as = "number")]
    pub copy_bytes: u64,
    #[typeshare(serialized_as = "number")]
    pub partial_bytes: u64,
    /// Bytes more copies may take now before the limit or the reserve stops them.
    #[typeshare(serialized_as = "number")]
    pub room_bytes: u64,
    pub held_back: RpcStorageHeldBack,
}

#[typeshare]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum RpcStorageLimit {
    Unlimited,
    /// Copies may take at most this many bytes; 0 copies nothing.
    Bytes(#[typeshare(serialized_as = "number")] u64),
}

#[typeshare]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum RpcStorageReserve {
    /// Back to the environment's reserve, or the default rule.
    Default,
    /// Leave at least this many bytes free.
    Bytes(#[typeshare(serialized_as = "number")] u64),
}

/// Change this core's storage setting. An omitted value stays as it is. Copies already
/// here are never removed; new copies wait until they fit.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoreStorageSetRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<RpcStorageLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<RpcStorageReserve>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum CoreStorageOutcome {
    Ready(RpcCoreStorage),
    /// The request names no change, or a value out of range.
    Rejected(RpcFailure),
    /// Federation is off here, the caller's account is not federated on this core, or the
    /// setting could not be read or saved.
    Unavailable(RpcFailure),
}
