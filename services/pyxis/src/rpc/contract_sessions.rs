//! Payload types of the federated session operations (stage 3, D68, D69). The operation
//! variants and tag lists live in `contract.rs`; the shapes live here so that file only
//! gains variants. Without federation every operation here answers as if no peer exists:
//! `session.peers.list` is empty, `session.continue` names an unknown session and
//! `session.handoff.cancel` has nothing pending.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use super::contract::{RpcFailure, RpcSession};

/// Start a new session on this core from a peer's session view: a copy of its queue,
/// cursor and position, hosted by the calling device. The peer keeps its own session.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionContinueRequest {
    /// The view to copy from: a session listed by `session.peers.list`.
    pub session_id: String,
    /// Name of the new session. Default: the view's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionContinueOutcome {
    /// The new session, hosted here by the caller's device.
    Ready(Box<RpcSession>),
    /// No view with that id: a session this core hosts, or none at all.
    UnknownSession,
    NotDevice,
    Unavailable(RpcFailure),
}

/// Cancel this core's waiting `session.handoff` of `sessionId` into `targetSessionId`.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionHandoffCancelOutcome {
    /// Durably cancelled. This core never accepts that release; a host that released
    /// before it saw the cancel puts the playback back into its own session.
    Cancelled,
    /// Too late: the target already holds the playback.
    Accepted(Box<RpcSession>),
    /// No request is waiting for that pair.
    NothingPending,
    UnknownSession,
    Unavailable(RpcFailure),
}

/// How this core sees the host core of a view.
#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RpcPeerHost {
    /// A sync round with the host core completed in the last few intervals. A takeover
    /// can complete; it is not a promise.
    Reachable,
    /// No recent round. A takeover waits for the host's durable release.
    Unreachable,
    /// The host core was removed from the account. A takeover is refused; continue
    /// from the view instead.
    Removed,
}

/// A read-only view of a session that another core hosts.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPeerSession {
    pub session: RpcSession,
    /// The host core's federation node id.
    pub host_core: String,
    pub host: RpcPeerHost,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionPeersListOutcome {
    Ready(Vec<RpcPeerSession>),
    Unavailable(RpcFailure),
}

/// A queue that a cancelled handoff returned into a session that had moved on. It is held
/// in this core's session book until a person continues it.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStrandedQueue {
    pub id: String,
    /// The session it was released from.
    pub source_session_id: String,
    pub queue: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u32>,
    pub position_ms: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionStrandedListOutcome {
    Ready(Vec<RpcStrandedQueue>),
    Unavailable(RpcFailure),
}

/// Continue a stranded queue into a new session hosted by the calling device.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionStrandedContinueRequest {
    pub stranded_id: String,
    /// Chosen by the caller, 1 to 128 characters. A repeat with the same id returns the
    /// same session; a continue with another id is refused once one succeeded.
    pub continue_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The session an earlier continue created.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcContinuedRef {
    pub session_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionStrandedContinueOutcome {
    /// The new session; also the answer to a repeat with the same continue id.
    Ready(Box<RpcSession>),
    /// Another continue already took this queue.
    AlreadyContinued(RpcContinuedRef),
    /// No stranded queue with that id, or its session is gone.
    UnknownStranded,
    NotDevice,
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}
