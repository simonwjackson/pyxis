//! `account.cores.list` (D151): every core of the caller's account with the API URL it
//! advertises, so a client that knows one core can reach any of them.

use super::auth_required;
use crate::accounts::AuthContext;
use crate::api::AppState;
use crate::federation::access_domain;
use crate::federation::identity::Purpose;
use crate::rpc::contract::{
    AccountCoresListOutcome, EmptyRequest, IdentityProveOutcome, IdentityProveRequest,
    RpcAccountCore, RpcFailure, RpcIdentityProof, RpcResponse,
};

pub(super) fn list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let own_url = (!state.api_url.is_empty()).then(|| state.api_url.clone());
    let federated = state
        .federation
        .get()
        .and_then(|engine| access_domain::cores(engine, auth.account_id.as_str(), &state.api_url));
    let cores = match federated {
        Some(cores) => cores
            .into_iter()
            .map(|core| RpcAccountCore {
                node_id: Some(core.node.to_string()),
                label: core.label,
                api_url: core.api_url,
                this_core: core.this_core,
            })
            .collect(),
        // Federation off, or this account is not federated: this core alone.
        None => vec![RpcAccountCore {
            node_id: state.federation.get().map(|engine| engine.id().to_string()),
            label: "This core".into(),
            api_url: own_url,
            this_core: true,
        }],
    };
    RpcResponse::AccountCoresList(AccountCoresListOutcome::Ready(cores))
}

/// `system.identity.prove` (D155): sign the caller's nonce with the node key, so a client
/// on plain http can tell this core from any other process on the port before it sends a
/// device token. Public: it proves an identity and reveals nothing else.
pub(super) fn prove(state: &AppState, request: IdentityProveRequest) -> RpcResponse {
    let nonce = decode_nonce(&request.nonce);
    let outcome = match (nonce, state.federation.get()) {
        (None, _) => IdentityProveOutcome::Invalid(RpcFailure::permanent(
            "identity.invalidNonce",
            "the nonce is 32 bytes as 64 lowercase hex characters",
        )),
        (Some(_), None) => IdentityProveOutcome::Unavailable(RpcFailure::retryable(
            "identity.unavailable",
            "this core has no federation identity yet",
        )),
        (Some(nonce), Some(engine)) => {
            let signature = engine.node.sign(Purpose::ApiIdentity, &nonce);
            IdentityProveOutcome::Ready(RpcIdentityProof {
                node_id: engine.id().to_string(),
                signature: signature.iter().map(|b| format!("{b:02x}")).collect(),
            })
        }
    };
    RpcResponse::SystemIdentityProve(outcome)
}

fn decode_nonce(text: &str) -> Option<[u8; 32]> {
    let lower = text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if !lower {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
