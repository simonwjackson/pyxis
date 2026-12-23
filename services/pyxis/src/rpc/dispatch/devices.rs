//! `auth.device.continue`, `auth.device.revoke` (D59) and `auth.device.rename`.

use super::{account_failure, rpc_grant};
use crate::accounts::continuation::ContinueOutcome;
use crate::accounts::{AuthContext, Principal, RenameOutcome, RevokeOutcome};
use crate::api::AppState;
use crate::rpc::contract::RpcResponse;
use crate::rpc::contract::{
    DeviceContinueOutcome, DeviceContinueRequest, DeviceRenameOutcome, DeviceRenameRequest,
    DeviceRevokeOutcome, DeviceRevokeRequest, RpcDevice, RpcFailure,
};

const MAX_DEVICE_NAME_CHARS: usize = 80;

pub(super) fn rename_device(
    state: &AppState,
    auth: &AuthContext,
    request: DeviceRenameRequest,
) -> RpcResponse {
    let Principal::Device { id } = &auth.principal else {
        return RpcResponse::AuthDeviceRename(DeviceRenameOutcome::NotDevice);
    };
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > MAX_DEVICE_NAME_CHARS {
        return RpcResponse::AuthDeviceRename(DeviceRenameOutcome::Invalid(RpcFailure::permanent(
            "device.invalidName",
            format!("a device name has 1 to {MAX_DEVICE_NAME_CHARS} characters"),
        )));
    }
    RpcResponse::AuthDeviceRename(match state.accounts.rename_device(auth, id, name) {
        Ok(RenameOutcome::Renamed) => DeviceRenameOutcome::Ready(RpcDevice {
            id: id.clone(),
            name: name.into(),
        }),
        Ok(RenameOutcome::Unknown) => DeviceRenameOutcome::NotDevice,
        Err(error) => DeviceRenameOutcome::Unavailable(account_failure(error)),
    })
}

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
            Ok(RevokeOutcome::Revoked) => DeviceRevokeOutcome::Revoked,
            Ok(RevokeOutcome::HereOnly) => DeviceRevokeOutcome::RevokedHereOnly,
            Ok(RevokeOutcome::Unknown) => DeviceRevokeOutcome::Unknown,
            Err(error) => DeviceRevokeOutcome::Unavailable(account_failure(error)),
        },
    )
}
