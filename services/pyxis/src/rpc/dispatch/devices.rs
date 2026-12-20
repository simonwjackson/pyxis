//! `auth.device.continue` and `auth.device.revoke` (D59).

use super::{account_failure, rpc_grant};
use crate::accounts::continuation::ContinueOutcome;
use crate::accounts::AuthContext;
use crate::api::AppState;
use crate::rpc::contract::RpcResponse;
use crate::rpc::contract_federation::{
    DeviceContinueOutcome, DeviceContinueRequest, DeviceRevokeOutcome, DeviceRevokeRequest,
};

pub(super) fn continue_device(state: &AppState, request: DeviceContinueRequest) -> RpcResponse {
    let outcome = match state.accounts.continue_device(
        &request.code,
        &request.device_id,
        request.name.as_deref(),
    ) {
        Ok(ContinueOutcome::Ready(grant)) => DeviceContinueOutcome::Ready(rpc_grant(grant)),
        Ok(ContinueOutcome::InvalidCode) => DeviceContinueOutcome::InvalidCode,
        Ok(ContinueOutcome::Expired) => DeviceContinueOutcome::Expired,
        Ok(ContinueOutcome::UnknownDevice) => DeviceContinueOutcome::UnknownDevice,
        Ok(ContinueOutcome::Revoked) => DeviceContinueOutcome::Revoked,
        Ok(ContinueOutcome::AlreadyContinued) => DeviceContinueOutcome::AlreadyContinued,
        Err(error) => DeviceContinueOutcome::Unavailable(account_failure(error)),
    };
    RpcResponse::AuthDeviceContinue(outcome)
}

pub(super) fn revoke_device(
    state: &AppState,
    auth: &AuthContext,
    request: DeviceRevokeRequest,
) -> RpcResponse {
    RpcResponse::AuthDeviceRevoke(
        match state.accounts.revoke_device(auth, &request.device_id) {
            Ok(true) => DeviceRevokeOutcome::Revoked,
            Ok(false) => DeviceRevokeOutcome::Unknown,
            Err(error) => DeviceRevokeOutcome::Unavailable(account_failure(error)),
        },
    )
}
