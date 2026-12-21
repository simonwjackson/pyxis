//! Installed plugins and their configuration.

use super::*;
use crate::rpc::contract::{PluginConfigRemoveRequest, PluginConfigSetRequest};

/// `plugin.list`.
pub(super) fn plugin_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let mut plugins = Vec::new();
    for plugin in state.plugins.list().into_iter().filter(|plugin| {
        plugin
            .capabilities
            .iter()
            .any(|capability| matches!(capability.as_str(), "source" | "output"))
    }) {
        let configured = match state
            .plugin_credentials
            .is_configured(&auth.account_id, &plugin.id)
        {
            Ok(configured) => !plugin.requires_config || configured,
            Err(error) => {
                return RpcResponse::PluginList(PluginListOutcome::Unavailable(
                    RpcFailure::retryable("plugin.configUnavailable", error.to_string()),
                ));
            }
        };
        plugins.push(RpcPlugin {
            id: plugin.id,
            name: plugin.name,
            version: plugin.version,
            capabilities: plugin.capabilities,
            status: plugin.status.as_str().into(),
            configured,
            reason: plugin.reason,
            station_seed_kinds: plugin.station_seed_kinds,
            source_operations: plugin.source_operations,
        });
    }
    RpcResponse::PluginList(PluginListOutcome::Ready(plugins))
}

/// `plugin.config.set`.
pub(super) fn plugin_config_set(
    state: &AppState,
    auth: Option<AuthContext>,
    request: PluginConfigSetRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.plugin_credentials.set(
        &auth.account_id,
        &request.plugin_id,
        &request.config,
        auth.principal_id(),
    ) {
        Ok(()) => RpcResponse::PluginConfigSet(CommandOutcome::Succeeded),
        Err(error) => RpcResponse::PluginConfigSet(CommandOutcome::Unavailable(
            RpcFailure::retryable("plugin.configUnavailable", error.to_string()),
        )),
    }
}

/// `plugin.config.remove`.
pub(super) fn plugin_config_remove(
    state: &AppState,
    auth: Option<AuthContext>,
    request: PluginConfigRemoveRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .plugin_credentials
        .remove(&auth.account_id, &request.plugin_id)
    {
        Ok(true) => RpcResponse::PluginConfigRemove(CommandOutcome::Succeeded),
        Ok(false) => RpcResponse::PluginConfigRemove(CommandOutcome::Unknown),
        Err(error) => RpcResponse::PluginConfigRemove(CommandOutcome::Unavailable(
            RpcFailure::retryable("plugin.configUnavailable", error.to_string()),
        )),
    }
}
