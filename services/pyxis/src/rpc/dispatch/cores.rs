//! `account.cores.list` (D151): every core of the caller's account with the API URL it
//! advertises, so a client that knows one core can reach any of them.

use super::auth_required;
use crate::accounts::AuthContext;
use crate::api::AppState;
use crate::federation::access_domain;
use crate::rpc::contract::{AccountCoresListOutcome, EmptyRequest, RpcAccountCore, RpcResponse};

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
