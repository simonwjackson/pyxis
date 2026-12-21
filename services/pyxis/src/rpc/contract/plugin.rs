//! Installed plugins, their configuration, and the output targets they drive.

use super::*;

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub capabilities: Vec<String>,
    pub status: String,
    pub configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Seed kinds this source accepts for `source.station.create`. Empty for a plugin that is
    /// not a source, and for a source whose stations cannot be derived from a seed.
    pub station_seed_kinds: Vec<StationSeedKind>,
    #[serde(default)]
    pub source_operations: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum PluginListOutcome {
    Ready(Vec<RpcPlugin>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum OutputTargetsListOutcome {
    Ready(RpcOutputTopology),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum OutputSessionCreateOutcome {
    Ready(Box<RpcSession>),
    UnknownTarget,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum OutputGroupSetOutcome {
    Ready(RpcOutputTopology),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginConfigSetRequest {
    pub plugin_id: String,
    pub config: PluginValue,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginConfigRemoveRequest {
    pub plugin_id: String,
}
