//! The application protocol.
//!
//! This module is the source of truth for every wire shape. `contracts/generated/pyxis.ts`
//! and `contracts/generated/pyxis.schema.json` are build artifacts produced from it by
//! `services/pyxis/generate-contracts.sh` and must never be hand-edited.
//!
//! Conventions, which third-party clients can rely on:
//!
//! - A request is `{ "_tag": "entity.concept.action", "payload": { .. } }`.
//! - A response is `{ "_tag": "entity.concept.action", "outcome": { .. } }`.
//! - An outcome is `{ "status": "..", "value": .. }`. Operations report failure through
//!   their outcome rather than through transport status codes, so a client handles one
//!   shape instead of two.
//! - Every operation has an `unavailable` outcome carrying [`RpcFailure`].
//!
//! Media bytes are deliberately outside this contract. They travel over plain HTTP at
//! `/stream/:trackId` so that ordinary range requests, caching and speaker hardware work
//! without protocol translation.
//!
//! Layout: one file per area (`account`, `source`, `plugin`, `session`, `peer_sessions`,
//! `library`, `listen`, `matching`, `realtime`, `federation`) holds its shapes, and
//! `operations` holds the request and response unions with their tag lists. This file is
//! the public import surface: it re-exports every shape, so callers name
//! `crate::rpc::contract::X` whatever file declares it. typeshare reads every file and
//! schemars starts from [`RpcContractSchema`], so the generated contracts do not depend on
//! this layout.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

use crate::plugins::protocol::{PluginRequestEnvelope, PluginResponseEnvelope, PluginValue};

mod account;
mod federation;
mod library;
mod listen;
mod matching;
mod operations;
mod peer_sessions;
mod plugin;
mod realtime;
mod session;
mod source;

pub use account::*;
pub use federation::*;
pub use library::*;
pub use listen::*;
pub use matching::*;
pub use operations::*;
pub use peer_sessions::*;
pub use plugin::*;
pub use realtime::*;
pub use session::*;
pub use source::*;

/// Wire identity, not a rewrite number. Incompatible clients fail closed before writes.
/// Persisted current-rewrite sessions default new mode fields; v1 formats are never read.
pub const CONTRACT_ID: &str = "pyxis-rpc-v4";

/// Uniform failure envelope.
///
/// `retryable` exists so an offline client can decide whether to keep a queued write or
/// surface it as a permanent error, without parsing `code` strings.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

impl RpcFailure {
    pub fn permanent(code: impl Into<String>, message: impl Into<String>) -> Self {
        RpcFailure {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }

    pub fn retryable(code: impl Into<String>, message: impl Into<String>) -> Self {
        RpcFailure {
            code: code.into(),
            message: message.into(),
            retryable: true,
        }
    }
}

#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmptyRequest {}

/// Service health and capability summary.
///
/// `pluginCount` and `capabilities` are part of status because the core is required to run
/// with zero plugins installed. A client discovers what is actually possible here rather
/// than assuming a provider exists.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSystemStatus {
    pub version: String,
    pub contract_id: String,
    pub account_count: u32,
    pub plugin_count: u32,
    /// Capability classes currently served by at least one live plugin, for example
    /// `source` or `output`. Empty is a valid, working state.
    pub capabilities: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SystemStatusOutcome {
    Ready(RpcSystemStatus),
    Unavailable(RpcFailure),
}

/// Schema root, so one generated JSON Schema covers both directions of the wire.
#[derive(JsonSchema)]
pub struct RpcContractSchema {
    pub request: RpcRequest,
    pub response: RpcResponse,
    pub realtime_client: RealtimeClientMessage,
    pub realtime_server: RealtimeServerMessage,
    pub plugin_request: PluginRequestEnvelope,
    pub plugin_response: PluginResponseEnvelope,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_id_declares_v4() {
        assert_eq!(CONTRACT_ID, "pyxis-rpc-v4");
    }

    #[test]
    fn requests_serialize_as_tag_and_payload() {
        let encoded =
            serde_json::to_value(RpcRequest::SystemStatusGet(EmptyRequest {})).expect("serialize");

        assert_eq!(encoded["_tag"], "system.status.get");
        assert!(encoded["payload"].is_object());
    }

    #[test]
    fn outcomes_serialize_as_status_and_value() {
        let encoded = serde_json::to_value(RpcResponse::AccountList(AccountListOutcome::Ready(
            Vec::new(),
        )))
        .expect("serialize");

        assert_eq!(encoded["_tag"], "account.list");
        assert_eq!(encoded["outcome"]["status"], "ready");
        assert!(encoded["outcome"]["value"].is_array());
    }

    #[test]
    fn failures_travel_inside_the_outcome_not_the_transport() {
        let outcome = SystemStatusOutcome::Unavailable(RpcFailure::retryable(
            "store.locked",
            "another process holds the store lock",
        ));
        let encoded = serde_json::to_value(outcome).expect("serialize");

        assert_eq!(encoded["status"], "unavailable");
        assert_eq!(encoded["value"]["code"], "store.locked");
        assert_eq!(encoded["value"]["retryable"], true);
    }

    #[test]
    fn unknown_fields_are_rejected_at_the_trust_boundary() {
        let decoded: Result<EmptyRequest, _> = serde_json::from_str(r#"{"surprise":1}"#);

        assert!(decoded.is_err());
    }

    #[test]
    fn every_request_tag_has_a_matching_response_tag() {
        assert_eq!(RpcRequest::KNOWN_TAGS, RpcResponse::KNOWN_OPERATION_TAGS);
    }

    #[test]
    fn round_trips_through_json() {
        let original = RpcRequest::AccountList(EmptyRequest {});
        let text = serde_json::to_string(&original).expect("serialize");
        let decoded: RpcRequest = serde_json::from_str(&text).expect("deserialize");

        assert_eq!(decoded.tag(), original.tag());
    }
}
