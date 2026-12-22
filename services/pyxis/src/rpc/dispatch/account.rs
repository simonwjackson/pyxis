//! System status, device and token grants, accounts and account settings operations.

use super::*;
use crate::rpc::contract::{
    AccountCreateRequest, AccountSettingsSetRequest, ApiTokenCreateRequest, ApiTokenRevokeRequest,
    ConflictResolveRequest, DeviceClaimRequest, DeviceContinueRequest, DevicePairRequest,
    DeviceRenameRequest, DeviceRevokeRequest,
};

/// `system.status.get`.
pub(super) fn system_status_get(
    state: &AppState,
    _auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    system_status(state)
}

/// `auth.device.claim`.
pub(super) fn auth_device_claim(
    state: &AppState,
    _auth: Option<AuthContext>,
    request: DeviceClaimRequest,
) -> RpcResponse {
    match state.accounts.claim_device(&request.name) {
        Ok(ClaimOutcome::Ready(grant)) => {
            RpcResponse::AuthDeviceClaim(DeviceClaimOutcome::Ready(rpc_grant(grant)))
        }
        Ok(ClaimOutcome::PairingRequired) => {
            RpcResponse::AuthDeviceClaim(DeviceClaimOutcome::PairingRequired)
        }
        Err(error) => {
            RpcResponse::AuthDeviceClaim(DeviceClaimOutcome::Unavailable(account_failure(error)))
        }
    }
}

/// `auth.device.pair`.
pub(super) fn auth_device_pair(
    state: &AppState,
    _auth: Option<AuthContext>,
    request: DevicePairRequest,
) -> RpcResponse {
    match state.accounts.pair_device(&request.code, &request.name) {
        Ok(PairOutcome::Ready(grant)) => {
            RpcResponse::AuthDevicePair(DevicePairOutcome::Ready(rpc_grant(grant)))
        }
        Ok(PairOutcome::InvalidCode) => RpcResponse::AuthDevicePair(DevicePairOutcome::InvalidCode),
        Ok(PairOutcome::Expired) => RpcResponse::AuthDevicePair(DevicePairOutcome::Expired),
        Err(error) => {
            RpcResponse::AuthDevicePair(DevicePairOutcome::Unavailable(account_failure(error)))
        }
    }
}

/// `auth.pairing.create`.
pub(super) fn auth_pairing_create(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let pairing = state.accounts.issue_pairing(&auth);
    RpcResponse::AuthPairingCreate(PairingCreateOutcome::Ready(RpcPairingCode {
        code: pairing.code,
        expires_at: pairing.expires_at,
    }))
}

/// `auth.token.create`.
pub(super) fn auth_token_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ApiTokenCreateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .accounts
        .create_api_token(&auth, &request.name, &request.scopes)
    {
        Ok(grant) => {
            RpcResponse::AuthTokenCreate(ApiTokenCreateOutcome::Ready(rpc_api_token_grant(grant)))
        }
        Err(AccountError::InvalidScope(scope)) => RpcResponse::AuthTokenCreate(
            ApiTokenCreateOutcome::InvalidScope(RpcFailure::permanent(
                "auth.invalidScope",
                format!("unknown API token scope '{scope}'"),
            )),
        ),
        Err(error) => {
            RpcResponse::AuthTokenCreate(ApiTokenCreateOutcome::Unavailable(account_failure(error)))
        }
    }
}

/// `auth.token.revoke`.
pub(super) fn auth_token_revoke(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ApiTokenRevokeRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.accounts.revoke_api_token(&auth, &request.token_id) {
        Ok(true) => RpcResponse::AuthTokenRevoke(CommandOutcome::Succeeded),
        Ok(false) => RpcResponse::AuthTokenRevoke(CommandOutcome::Unknown),
        Err(error) => {
            RpcResponse::AuthTokenRevoke(CommandOutcome::Unavailable(account_failure(error)))
        }
    }
}

/// `account.conflicts.list`.
pub(super) fn account_conflicts_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    match auth {
        Some(auth) => conflicts::list(state, &auth),
        None => auth_required(),
    }
}

/// `account.conflict.resolve`.
pub(super) fn account_conflict_resolve(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ConflictResolveRequest,
) -> RpcResponse {
    match auth {
        Some(auth) => conflicts::resolve(state, &auth, request),
        None => auth_required(),
    }
}

/// `auth.device.continue`.
pub(super) fn auth_device_continue(
    state: &AppState,
    _auth: Option<AuthContext>,
    request: DeviceContinueRequest,
) -> RpcResponse {
    devices::continue_device(state, request)
}

/// `auth.device.revoke`.
pub(super) fn auth_device_revoke(
    state: &AppState,
    auth: Option<AuthContext>,
    request: DeviceRevokeRequest,
) -> RpcResponse {
    match auth {
        Some(auth) => devices::revoke_device(state, &auth, request),
        None => auth_required(),
    }
}

/// `auth.device.rename`.
pub(super) fn auth_device_rename(
    state: &AppState,
    auth: Option<AuthContext>,
    request: DeviceRenameRequest,
) -> RpcResponse {
    match auth {
        Some(auth) => devices::rename_device(state, &auth, request),
        None => auth_required(),
    }
}

/// `account.settings.get`.
pub(super) fn account_settings_get(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    use crate::rpc::contract::AccountSettingsGetOutcome as Outcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::AccountSettingsGet(match state.accounts.settings(&auth.account_id) {
        Ok(settings) => Outcome::Ready(settings),
        Err(e) => {
            Outcome::Unavailable(RpcFailure::retryable("settings.unavailable", e.to_string()))
        }
    })
}

/// `account.settings.set`.
pub(super) fn account_settings_set(
    state: &AppState,
    auth: Option<AuthContext>,
    request: AccountSettingsSetRequest,
) -> RpcResponse {
    use crate::accounts::settings::SetError;
    use crate::rpc::contract::AccountSettingsSetOutcome as Outcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::AccountSettingsSet(
        match state
            .accounts
            .set_settings(&auth, request.expected_revision, request.source_priority)
        {
            Ok(settings) => Outcome::Ready(settings),
            Err(SetError::Conflict(settings)) => Outcome::Conflict(settings),
            Err(SetError::Invalid) => Outcome::Invalid(RpcFailure::permanent(
                "settings.invalidPriority",
                "sourcePriority requires distinct nonempty plugin ids",
            )),
            Err(SetError::Store(e)) => {
                Outcome::Unavailable(RpcFailure::retryable("settings.unavailable", e.to_string()))
            }
        },
    )
}

/// `account.list`.
pub(super) fn account_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.accounts.list_for(&auth) {
        Ok(accounts) => RpcResponse::AccountList(AccountListOutcome::Ready(
            accounts.into_iter().map(rpc_account).collect(),
        )),
        Err(error) => {
            RpcResponse::AccountList(AccountListOutcome::Unavailable(account_failure(error)))
        }
    }
}

/// `account.create`.
pub(super) fn account_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: AccountCreateRequest,
) -> RpcResponse {
    if auth.is_none() {
        return auth_required();
    }
    match state
        .accounts
        .create_account(&request.name, &request.device_name)
    {
        Ok(grant) => RpcResponse::AccountCreate(AccountCreateOutcome::Ready(rpc_grant(grant))),
        Err(AccountError::NameTaken(_)) => {
            RpcResponse::AccountCreate(AccountCreateOutcome::NameTaken)
        }
        Err(error) => {
            RpcResponse::AccountCreate(AccountCreateOutcome::Unavailable(account_failure(error)))
        }
    }
}

pub(super) fn system_status(state: &AppState) -> RpcResponse {
    match state.accounts.count() {
        Ok(account_count) => {
            let visible = state.plugins.list().into_iter().filter(|plugin| {
                plugin.status == crate::plugins::registry::PluginStatus::Live
                    && plugin
                        .capabilities
                        .iter()
                        .any(|capability| matches!(capability.as_str(), "source" | "output"))
            });
            let mut plugin_count = 0_u32;
            let mut capabilities = std::collections::BTreeSet::new();
            for plugin in visible {
                plugin_count = plugin_count.saturating_add(1);
                capabilities.extend(plugin.capabilities);
            }
            RpcResponse::SystemStatusGet(SystemStatusOutcome::Ready(RpcSystemStatus {
                version: crate::version().to_string(),
                contract_id: CONTRACT_ID.to_string(),
                account_count: u32::try_from(account_count).unwrap_or(u32::MAX),
                plugin_count,
                capabilities: capabilities.into_iter().collect(),
            }))
        }
        Err(error) => {
            RpcResponse::SystemStatusGet(SystemStatusOutcome::Unavailable(account_failure(error)))
        }
    }
}

pub(super) fn rpc_account(account: Account) -> RpcAccount {
    RpcAccount {
        id: account.id,
        name: account.name,
        is_default: account.is_default,
        created_at: account.created_at,
    }
}

pub(super) fn rpc_grant(grant: AuthGrant) -> RpcAuthGrant {
    RpcAuthGrant {
        account: rpc_account(grant.account),
        device: RpcDevice {
            id: grant.device.id,
            name: grant.device.name,
        },
        bearer_token: grant.bearer_token,
    }
}

pub(super) fn rpc_api_token_grant(grant: ApiTokenGrant) -> RpcApiTokenGrant {
    RpcApiTokenGrant {
        token: RpcApiToken {
            id: grant.token.id,
            name: grant.token.name,
            scopes: grant.token.scopes,
            created_at: grant.token.created_at,
        },
        bearer_token: grant.bearer_token,
    }
}
