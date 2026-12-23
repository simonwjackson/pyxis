//! Accounts, devices, pairing codes, API tokens and account settings.

use super::*;

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcAccount {
    pub id: String,
    pub name: String,
    /// True for the account created automatically on first boot. Exactly one account
    /// carries this flag.
    pub is_default: bool,
    pub created_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcDevice {
    pub id: String,
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcAuthGrant {
    pub account: RpcAccount,
    pub device: RpcDevice,
    /// Returned exactly once. Clients persist this in their local ProseQL worker store.
    pub bearer_token: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceClaimRequest {
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevicePairRequest {
    pub name: String,
    pub code: String,
}

/// Rename the calling device. The name follows the device to every core of the account.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceRenameRequest {
    /// 1 to 80 characters after trimming.
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum DeviceRenameOutcome {
    Ready(RpcDevice),
    Invalid(RpcFailure),
    /// The caller is an API token, not a device.
    NotDevice,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountCreateRequest {
    pub name: String,
    /// The creating physical device gets a new grant scoped to the new account.
    pub device_name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPairingCode {
    pub code: String,
    pub expires_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiTokenCreateRequest {
    pub name: String,
    pub scopes: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiTokenRevokeRequest {
    pub token_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcApiToken {
    pub id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcApiTokenGrant {
    pub token: RpcApiToken,
    /// Returned once; only its hash is stored.
    pub bearer_token: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcAccountSettings {
    pub revision: u32,
    pub source_priority: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountSettingsSetRequest {
    pub expected_revision: u32,
    pub source_priority: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AccountSettingsGetOutcome {
    Ready(RpcAccountSettings),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AccountSettingsSetOutcome {
    Ready(RpcAccountSettings),
    Conflict(RpcAccountSettings),
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AccountListOutcome {
    Ready(Vec<RpcAccount>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum DeviceClaimOutcome {
    Ready(RpcAuthGrant),
    PairingRequired,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum DevicePairOutcome {
    Ready(RpcAuthGrant),
    InvalidCode,
    Expired,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AccountCreateOutcome {
    Ready(RpcAuthGrant),
    NameTaken,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum PairingCreateOutcome {
    Ready(RpcPairingCode),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ApiTokenCreateOutcome {
    Ready(RpcApiTokenGrant),
    InvalidScope(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum CommandOutcome {
    Succeeded,
    Unknown,
    Unavailable(RpcFailure),
}

/// One core that serves the caller's account (D151): this core, and with federation every
/// current member of the account's federation.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcAccountCore {
    /// The core's federation node id. Absent while federation is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// The label the core was admitted with; `This core` without federation.
    pub label: String,
    /// The API base URL (an http or https origin) the core advertises. A loopback URL
    /// (`http://127.0.0.1:4488`) works only for a client on the same host. Absent until
    /// the core's own record arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_url: Option<String>,
    /// True for the core that answered.
    pub this_core: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AccountCoresListOutcome {
    /// This core first. The list holds every member: there is no limit.
    Ready(Vec<RpcAccountCore>),
    Unavailable(RpcFailure),
}

/// Ask a core to prove its federation identity (D155): it signs `nonce` with its node key.
/// A client sends its device token over plain http only to a core that proved the node id
/// the account listed for that URL.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IdentityProveRequest {
    /// 32 random bytes as 64 lowercase hex characters, fresh for every request.
    pub nonce: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcIdentityProof {
    /// The core's node id: the hex Ed25519 public key.
    pub node_id: String,
    /// Hex Ed25519 signature over `pyxis/api/v1/identity`, a zero byte and the 32 nonce
    /// bytes.
    pub signature: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum IdentityProveOutcome {
    Ready(RpcIdentityProof),
    /// The nonce is not 64 hex characters.
    Invalid(RpcFailure),
    /// Federation is off or not open: this core has no node identity to prove.
    Unavailable(RpcFailure),
}
