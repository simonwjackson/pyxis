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
