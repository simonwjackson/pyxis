//! Domain errors as wire failures, shared by every operation module.

use super::*;

pub(super) fn auth_required() -> RpcResponse {
    RpcResponse::rejected(RpcFailure::permanent(
        "auth.required",
        "this RPC operation requires a bearer token",
    ))
}

pub(crate) fn session_failure(error: SessionError) -> RpcFailure {
    match error {
        SessionError::OutputHeldByPeer(_) => {
            RpcFailure::permanent("session.outputHeldByPeer", error.to_string())
        }
        error => RpcFailure::retryable("session.unavailable", error.to_string()),
    }
}

pub(super) fn library_failure(error: LibraryError) -> RpcFailure {
    RpcFailure::retryable("library.unavailable", error.to_string())
}

pub(super) fn listen_failure(error: ListenError) -> RpcFailure {
    RpcFailure::retryable("listen.unavailable", error.to_string())
}

pub(super) fn account_failure(error: AccountError) -> RpcFailure {
    RpcFailure::retryable("account.unavailable", error.to_string())
}
