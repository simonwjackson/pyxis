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

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use typeshare::typeshare;

pub use super::contract_sessions::{
    RpcContinuedRef, RpcPeerHost, RpcPeerSession, RpcStrandedQueue, SessionContinueOutcome,
    SessionContinueRequest, SessionHandoffCancelOutcome, SessionPeersListOutcome,
    SessionStrandedContinueOutcome, SessionStrandedContinueRequest, SessionStrandedListOutcome,
};
use crate::plugins::protocol::{PluginRequestEnvelope, PluginResponseEnvelope, PluginValue};

/// What a station can be started from.
///
/// A source declares the kinds it accepts so a client can offer "start a station here" only
/// where it works. `Album` is in the vocabulary because the library is album-centric, and no
/// shipped plugin accepts it yet: declaring support is exactly how that stays visible instead
/// of being discovered through a failed call.
#[typeshare]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum StationSeedKind {
    Track,
    Album,
    Artist,
    Playlist,
}

/// Source abilities that an operation name alone cannot express.
///
/// A plugin that implements `station.create` still cannot say which seeds it accepts.
/// Probing every kind against every source on every render is the cost this removes, and
/// `plugin.list` is the one place a third-party client has to look.
#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceFeatures {
    /// Seed kinds `station.create` accepts. Empty is honest for a provider whose stations are
    /// all account-owned and cannot be derived from something you point at.
    #[serde(default)]
    pub station_seed_kinds: Vec<StationSeedKind>,
    #[serde(default)]
    pub operations: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourcePlaylist {
    pub external_id: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSuggestRequest {
    pub plugin_id: String,
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourcePage<T> {
    pub items: Vec<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceReadOutcome<T> {
    Ready(T),
    Unsupported,
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum StationMode {
    Radio,
    Shuffle,
}
#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReleaseType {
    Album,
    Single,
    Ep,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceEntityRequest {
    pub plugin_id: String,
    pub external_id: String,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceEntityPageRequest {
    pub plugin_id: String,
    pub external_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackDetailsRequest {
    pub plugin_id: String,
    pub external_ids: Vec<String>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackCredit {
    pub role: String,
    pub names: Vec<String>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LyricLine {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u32>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrackLyrics {
    pub lines: Vec<LyricLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum LyricsResult {
    Found(TrackLyrics),
    NotFound,
}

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

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceSearchRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exact_match: Option<bool>,
    /// Resume only this source and result kind, with the same query. Absent fans out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<RpcSearchPage>,
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[typeshare]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcSearchKind {
    Tracks,
    Albums,
    Artists,
    Playlists,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSearchPage {
    pub plugin_id: String,
    pub kind: RpcSearchKind,
    /// Opaque, expiring core-issued token. Return the whole page descriptor unchanged.
    pub cursor: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSearchTrack {
    pub id: String,
    /// The source's own reference for this recording. It addresses `source.station.create`
    /// with a `track` seed, so a client can start a station from a song it just found.
    /// Without it a client can list and play stations but can never begin one.
    pub external_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    /// The source's reference for the album this recording belongs to, when it has one.
    /// It addresses `source.album.get`, so a client can open the album behind a song.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_external_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
    pub playable_format: RpcPlayableFormat,
}

/// The format that `/stream/:trackId` serves for a track, as Pyxis knows it when it answers.
///
/// Pyxis takes it from the candidate that `/stream` picks and from the same format record
/// that sets `/stream`'s `Content-Type`. A source plugin states a remote format only when
/// `/stream` resolves the track, so a remote track is `atFetch` and Pyxis does not guess.
/// The statement is about the candidate it names. `/stream` names the candidate it served in
/// `x-pyxis-candidate-id`, so a client can see when a better candidate arrived in between.
#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum RpcPlayableFormat {
    /// Pyxis holds the bytes and their format. `/stream` sends `contentType`.
    Known(RpcKnownFormat),
    /// The source states the format only when `/stream` resolves the track. Read it from
    /// `/stream`'s `Content-Type`.
    AtFetch(RpcPlayableCandidate),
    /// Pyxis holds the bytes but has no format record for them. `/stream` sends
    /// `application/octet-stream`.
    Unrecorded(RpcPlayableCandidate),
    /// No candidate can play the track now, so `/stream` answers `stream.unavailable`.
    Unavailable,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcKnownFormat {
    pub candidate_id: String,
    /// The recorded format, for example `flac`, `mp3` or yt-dlp's `webm/opus`.
    pub format: String,
    /// The media type `/stream` sends as `Content-Type` for this candidate.
    pub content_type: String,
    pub fidelity: RpcFidelity,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPlayableCandidate {
    pub candidate_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourceFailure {
    pub plugin_id: String,
    pub failure: RpcFailure,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourceArtistSummary {
    pub external_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

/// Every kind a discovery search can return. A source that cannot answer one kind
/// contributes the kinds it can and appears in no failure, because an unimplemented
/// operation is a capability boundary rather than a provider fault.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourceSearchResult {
    #[serde(default)]
    pub playlists: Vec<RpcSourcePlaylist>,
    /// One next page per source and kind that supplied a continuation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<Vec<RpcSearchPage>>,
    pub tracks: Vec<RpcSearchTrack>,
    pub albums: Vec<RpcSourceAlbumSummary>,
    pub artists: Vec<RpcSourceArtistSummary>,
    pub failures: Vec<RpcSourceFailure>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceSearchOutcome {
    Ready(RpcSourceSearchResult),
    Invalid(RpcFailure),
    NoSources,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAlbumSearchRequest {
    pub plugin_id: String,
    pub query: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceAlbumGetRequest {
    pub plugin_id: String,
    pub external_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourceAlbumSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_type: Option<ReleaseType>,
    pub external_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSourceAlbum {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_type: Option<ReleaseType>,
    pub external_id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
    pub tracks: Vec<RpcSearchTrack>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceAlbumSearchOutcome {
    Ready(Vec<RpcSourceAlbumSummary>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceAlbumGetOutcome {
    Ready(RpcSourceAlbum),
    Unavailable(RpcFailure),
}

/// A radio object owned by a source.
///
/// One shape covers a Pandora station token and a YouTube Music watch queue, which is the
/// point: a client renders a station without knowing which provider produced it. Provider
/// concepts that do not fit, such as Pandora's QuickMix flag, are deliberately absent until
/// the model grows to hold them.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStation {
    /// The source's own reference. Opaque to the core and to clients; only the owning plugin
    /// interprets it.
    pub external_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

/// What a station is started from. The kind must be one the source declared in `plugin.list`.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStationSeed {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<StationMode>,
    pub kind: StationSeedKind,
    /// The source's reference for the seed, as it appeared in a search result.
    pub external_id: String,
}

/// One bounded answer to "what comes next".
///
/// `cursor` and `exhausted` are not redundant. A source with continuations returns a cursor;
/// a source that simply issues a fresh playlist per call returns none and is not exhausted;
/// a station with nothing left is exhausted. All three are real provider behaviors.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStationBatch {
    pub tracks: Vec<RpcSearchTrack>,
    /// Opaque, expiring core-issued cursor for the next batch of this station.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub exhausted: bool,
}

/// Stations gathered from every live source, with per-source failures beside them.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcStationListResult {
    pub stations: Vec<RpcStation>,
    pub failures: Vec<RpcSourceFailure>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceStationSearchRequest {
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceStationCreateRequest {
    pub plugin_id: String,
    pub seed: RpcStationSeed,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceStationNextRequest {
    pub plugin_id: String,
    pub station_id: String,
    /// The cursor from the previous batch. Absent asks for the first batch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceStationListOutcome {
    Ready(RpcStationListResult),
    NoSources,
    Unavailable(RpcFailure),
}

/// `unsupportedSeed` is a capability boundary, not a fault. A source that cannot build a
/// station from this kind of seed said so in `plugin.list`, and answering with a failure
/// would put an error beside an honest refusal.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceStationCreateOutcome {
    Ready(RpcStation),
    UnsupportedSeed,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SourceStationNextOutcome {
    Ready(RpcStationBatch),
    UnknownStation,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcFidelity {
    pub lossless: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
}

/// Public candidate metadata. A local file path is intentionally absent: clients receive
/// same-origin `/stream/:trackId` URLs and never learn server filesystem layout.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMediaCandidate {
    pub id: String,
    pub track_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub fidelity: RpcFidelity,
}

#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcTransport {
    Stopped,
    Playing,
    Paused,
    Ended,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputBinding {
    pub plugin_id: String,
    pub target_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputRoom {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub address: String,
    pub location_url: String,
    pub coordinator: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputGroup {
    pub id: String,
    pub coordinator_id: String,
    pub coordinator_name: String,
    pub rooms: Vec<RpcOutputRoom>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputTopology {
    pub plugin_id: String,
    pub groups: Vec<RpcOutputGroup>,
    pub refreshed_at: f64,
    pub authoritative: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcRepeatMode {
    Off,
    All,
    One,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepeatSetCommand {
    pub mode: RpcRepeatMode,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShuffleSetCommand {
    pub enabled: bool,
}

// --- sleep timer (U44) ---
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepSetCommand {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_seconds: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSleepTimer {
    pub id: String,
    pub deadline: String,
    pub fade_seconds: u32,
}

#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopCommand {
    /// Only stop if this timer is still armed. Local and backstop Stops share a receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep_timer_id: Option<String>,
}
// --- end sleep timer ---

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep_timer: Option<Box<RpcSleepTimer>>,
    pub repeat: RpcRepeatMode,
    pub shuffle: bool,
    /// Occurrence ordinals in effective queue order. Ascending order restores the original
    /// queue, even when the same track occurs more than once. Absent implies 0..queue.len.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_order: Option<Vec<u32>>,
    pub id: String,
    pub name: String,
    pub host_device_id: String,
    pub queue: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_path: Option<String>,
    pub transport: RpcTransport,
    pub position_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    pub volume: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<RpcOutputBinding>,
    pub reachable: bool,
    pub revision: u32,
    pub updated_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCreateRequest {
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputTargetsListRequest {
    pub plugin_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputSessionCreateRequest {
    pub plugin_id: String,
    pub target_id: String,
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputGroupSetRequest {
    pub plugin_id: String,
    pub coordinator_id: String,
    pub member_ids: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionIdRequest {
    pub session_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueAddCommand {
    pub track_ids: Vec<String>,
    /// Effective-queue position for the first added track. Absent appends. An insert keeps
    /// the cursor on its occurrence, does not stop transport and is not reshuffled; the new
    /// occurrences follow the preceding occurrence in original order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueRemoveCommand {
    pub index: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CursorJumpCommand {
    pub index: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeekCommand {
    pub position_ms: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PositionReportCommand {
    pub position_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VolumeSetCommand {
    pub volume: u8,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcSessionCommand {
    // --- sleep timer (U44) ---
    #[serde(rename = "sleep.set")]
    SleepSet(SleepSetCommand),
    #[serde(rename = "sleep.cancel")]
    SleepCancel(EmptyRequest),
    #[serde(rename = "queue.add")]
    QueueAdd(QueueAddCommand),
    #[serde(rename = "queue.remove")]
    QueueRemove(QueueRemoveCommand),
    #[serde(rename = "queue.clear")]
    QueueClear(EmptyRequest),
    #[serde(rename = "repeat.set")]
    RepeatSet(RepeatSetCommand),
    #[serde(rename = "shuffle.set")]
    ShuffleSet(ShuffleSetCommand),
    #[serde(rename = "cursor.jump")]
    CursorJump(CursorJumpCommand),
    #[serde(rename = "transport.seek")]
    Seek(SeekCommand),
    #[serde(rename = "transport.play")]
    Play(EmptyRequest),
    #[serde(rename = "transport.pause")]
    Pause(EmptyRequest),
    #[serde(rename = "transport.stop")]
    Stop(StopCommand),
    #[serde(rename = "transport.trackEnded")]
    TrackEnded(EmptyRequest),
    #[serde(rename = "position.report")]
    PositionReport(PositionReportCommand),
    #[serde(rename = "volume.set")]
    VolumeSet(VolumeSetCommand),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCommandRequest {
    pub session_id: String,
    /// Idempotency key for a host command replayed from an offline outbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub command_id: Option<String>,
    pub command: RpcSessionCommand,
}

/// Sessions outlive their host's connection, so listing has to say which view is wanted.
/// The default is the console view: places you can actually send a command right now.
#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionListRequest {
    #[serde(default)]
    pub include_unreachable: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHandoffRequest {
    pub session_id: String,
    pub target_session_id: String,
}

/// A command routed to the device that hosts a session.
///
/// The core never applies a console command itself. The host owns transport truth, so it
/// applies the command and reports the result through `session.command.run`, which is what
/// fans the new state back out.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSessionDirective {
    /// Seek is fenced to the session revision observed when it was routed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    pub session_id: String,
    pub command: RpcSessionCommand,
    /// The device or token that asked. Present so a host can show who is driving it.
    pub issued_by: String,
    /// Unique per directive. A host that reconnects mid-delivery can discard a repeat
    /// rather than adding the same tracks to its queue twice.
    pub directive_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCommandSendOutcome {
    /// Delivered to the host. The resulting state arrives as a realtime event, not here:
    /// only the host can say what actually happened to its audio.
    Dispatched,
    UnknownSession,
    /// The host is not connected. The command is refused rather than queued, because a
    /// command applied minutes later is not what the person pressing the button meant.
    Unreachable,
    /// The host is connected but is not draining commands. Refused so a wedged renderer
    /// cannot turn a console into an unbounded write amplifier.
    Busy,
    /// The command reports what the host's audio actually did. Only the host may say that
    /// about itself, so it cannot be issued from a console.
    HostOnly,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionHandoffOutcome {
    Ready(Box<RpcSession>),
    UnknownSession,
    UnknownTarget,
    /// The source host is not connected, so it cannot be told to stop. Its audio may still
    /// be playing, and moving the queue anyway is how two rooms end up playing at once.
    SourceUnreachable,
    TargetUnreachable,
    /// The target already holds a queue. Refused rather than silently overwriting music
    /// somebody is listening to.
    TargetBusy,
    SameSession,
    /// Output sessions require speaker effects and are not moved by device handoff.
    OutputUnsupported,
    /// Federation only: the source session is hosted by another core. This core recorded
    /// the request durably and waits for that host's release; it never takes the queue
    /// on a timeout. Ask again to read the result. Never sent without federation.
    Pending,
    /// Federation only: the source host refused this request because the playback moved
    /// first (another handoff raised the session's epoch). Never sent without federation.
    Superseded,
    /// Federation only: the source session's host core was removed from the account, so
    /// it can never release. Continue from the view instead (`session.continue`).
    HostRemoved,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCreateOutcome {
    Ready(Box<RpcSession>),
    NotDevice,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionListOutcome {
    Ready(Vec<RpcSession>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionRetireOutcome {
    Retired,
    StopRequested,
    UnknownSession,
    Unreachable,
    Busy,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionStateOutcome {
    Ready(Box<RpcSession>),
    Unknown,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCommandOutcome {
    Applied(Box<RpcSession>),
    UnknownSession,
    NotHost,
    NotDevice,
    Rejected(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibrarySourceReference {
    pub plugin_id: String,
    pub external_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibraryTrackInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_number: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LibraryAlbumAddRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_context: Option<CaptureEntryContext>,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_reference: Option<LibrarySourceReference>,
    pub tracks: Vec<LibraryTrackInput>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcLibraryTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_number: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub revision: u32,
    /// Read when the album is read. A fidelity upgrade can change it without a new album
    /// revision, so a stored copy can be older than `/stream`.
    pub playable_format: RpcPlayableFormat,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcLibraryAlbum {
    pub tags: Vec<String>,
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_url: Option<String>,
    pub added_at: String,
    pub revision: u32,
    pub tracks: Vec<RpcLibraryTrack>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcAlbumCommand {
    #[serde(rename = "tags.set")]
    TagsSet(TagsSetCommand),
    #[serde(rename = "artwork.refresh")]
    ArtworkRefresh(EmptyRequest),
    #[serde(rename = "remove")]
    Remove(EmptyRequest),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlbumCommandRequest {
    pub album_id: String,
    pub command: RpcAlbumCommand,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AlbumAddOutcome {
    Ready(RpcLibraryAlbum),
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

// --- library.tracks.get (U40) ---
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TracksGetRequest {
    pub track_ids: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcTrackMetadata {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcTracksResult {
    pub tracks: Vec<RpcTrackMetadata>,
    pub misses: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum TracksGetOutcome {
    Ready(RpcTracksResult),
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

// --- library.albums.query (U41) ---
pub mod tag_expression {
    use super::*;

    #[typeshare]
    #[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
    #[serde(
        tag = "op",
        content = "value",
        rename_all = "camelCase",
        deny_unknown_fields
    )]
    pub enum RpcTagExpression {
        Tag(String),
        And(Vec<RpcTagExpression>),
        Or(Vec<RpcTagExpression>),
        Not(Box<RpcTagExpression>),
    }

    impl RpcTagExpression {
        /// Validate every branch before evaluation. A false predicate must never mask a bad operand.
        pub(crate) fn normalize(&mut self) -> Result<(), &'static str> {
            self.normalize_node(1, &mut 256)
        }

        fn normalize_node(
            &mut self,
            depth: u32,
            remaining: &mut usize,
        ) -> Result<(), &'static str> {
            if depth > 16 || *remaining == 0 {
                return Err("tag expression exceeds 16 levels or 256 nodes");
            }
            *remaining -= 1;
            match self {
                Self::Tag(label) => {
                    *label = normalize_tag(label).ok_or("invalid tag label")?;
                }
                Self::And(children) | Self::Or(children) => {
                    if children.is_empty() {
                        return Err("and/or needs at least one operand");
                    }
                    for child in children {
                        child.normalize_node(depth + 1, remaining)?;
                    }
                }
                Self::Not(child) => child.normalize_node(depth + 1, remaining)?,
            }
            Ok(())
        }

        pub(crate) fn matches(&self, tags: &[String]) -> bool {
            match self {
                Self::Tag(label) => tags.contains(label),
                Self::And(children) => children.iter().all(|child| child.matches(tags)),
                Self::Or(children) => children.iter().any(|child| child.matches(tags)),
                Self::Not(child) => !child.matches(tags),
            }
        }
    }

    pub(crate) fn normalize_tag(label: &str) -> Option<String> {
        let label = label.trim().to_lowercase();
        (!label.is_empty() && label.chars().count() <= 64 && !label.chars().any(char::is_control))
            .then_some(label)
    }

    // Keep expression errors in the authenticated operation's `invalid` outcome.
    // An empty disjunction is an invalid expression, never a match-all or match-none filter.
    pub(super) fn decode<'de, D: serde::Deserializer<'de>>(
        de: D,
    ) -> Result<RpcTagExpression, D::Error> {
        let value = serde_json::Value::deserialize(de)?;
        Ok(serde_json::from_value(value).unwrap_or_else(|_| RpcTagExpression::Or(vec![])))
    }
    pub(super) fn decode_optional<'de, D: serde::Deserializer<'de>>(
        de: D,
    ) -> Result<Option<RpcTagExpression>, D::Error> {
        decode(de).map(Some)
    }
}
use tag_expression::RpcTagExpression;

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RpcAlbumSort {
    Added,
    Artist,
    Title,
    LastPlayed,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlbumsQueryRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(default, deserialize_with = "tag_expression::decode_optional")]
    pub tag_expression: Option<RpcTagExpression>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<RpcAlbumSort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcAlbumPage {
    pub albums: Vec<RpcLibraryAlbum>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AlbumsQueryOutcome {
    Ready(RpcAlbumPage),
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

// --- Shelves (U43) ---
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcShelf {
    pub id: String,
    pub name: String,
    pub tag_expression: RpcTagExpression,
    pub sort: RpcAlbumSort,
    pub revision: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShelfSaveRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shelf_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    pub name: String,
    #[serde(deserialize_with = "tag_expression::decode")]
    pub tag_expression: RpcTagExpression,
    pub sort: RpcAlbumSort,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShelfRemoveRequest {
    pub shelf_id: String,
    pub expected_revision: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShelfAlbumsListRequest {
    pub shelf_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ShelfSaveOutcome {
    Ready(RpcShelf),
    Unknown,
    Invalid(RpcFailure),
    Conflict(u32),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ShelfRemoveOutcome {
    Removed,
    Unknown,
    Conflict(u32),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ShelvesListOutcome {
    Ready(Vec<RpcShelf>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ShelfAlbumsListOutcome {
    Ready(RpcAlbumPage),
    Unknown,
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AlbumListOutcome {
    Ready(Vec<RpcLibraryAlbum>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum AlbumCommandOutcome {
    Applied(RpcLibraryAlbum),
    Removed,
    Unknown,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BookmarkCommandRequest {
    pub track_id: String,
    pub command: RpcBookmarkCommand,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcBookmarkCommand {
    #[serde(rename = "add")]
    Add(EmptyRequest),
    #[serde(rename = "remove")]
    Remove(EmptyRequest),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcBookmark {
    pub id: String,
    pub track_id: String,
    pub created_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum BookmarkCommandOutcome {
    Added(RpcBookmark),
    Removed,
    Unknown,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum BookmarkListOutcome {
    Ready(Vec<RpcBookmark>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TagsSetCommand {
    pub tags: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaylistTracksAddRequest {
    pub playlist_id: String,
    pub track_ids: Vec<String>,
    pub command_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum PlaylistTracksAddOutcome {
    Applied(RpcPlaylist),
    UnknownPlaylist,
    Rejected(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlaylistCreateRequest {
    pub title: String,
    pub track_ids: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcPlaylist {
    pub id: String,
    pub title: String,
    pub track_ids: Vec<String>,
    pub revision: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum PlaylistCreateOutcome {
    Ready(RpcPlaylist),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum PlaylistListOutcome {
    Ready(Vec<RpcPlaylist>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CaptureContext {
    StationTrack,
    Search,
    Other,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptureEntryContext {
    pub origin: CaptureContext,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenStationSessionInput {
    pub id: String,
    pub device_id: String,
    pub source_plugin_id: String,
    pub station_id: String,
    pub session_id: String,
    pub started_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenCaptureInput {
    pub id: String,
    pub album_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    pub captured_at: String,
    pub entry_context: CaptureEntryContext,
}

// Existing v4 callers append track plays without a tag. All tagged input uses
// the journal row type directly; input and output cannot acquire different variants.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum ListenEventInput {
    Track(ListenTrackEventInput),
    Journal(JournalEvent),
}
#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenTrackEventInput {
    pub id: String,
    pub track_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_plugin_id: Option<String>,
    pub listened_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played_ms: Option<u32>,
    pub completed: bool,
    pub context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenEventsAppendRequest {
    #[typeshare(typescript(type = "(ListenTrackEventInput | JournalEvent)[]"))]
    pub events: Vec<ListenEventInput>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcListenAppendResult {
    pub accepted: u32,
    pub duplicates: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ListenAppendOutcome {
    Ready(RpcListenAppendResult),
    Invalid(RpcFailure),
    Conflict(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JournalListRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[typeshare(typescript(type = "JournalEvent[\"kind\"][]"))]
    pub kinds: Option<Vec<JournalKind>>,
}
#[typeshare]
#[derive(
    Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema, strum::EnumDiscriminants,
)]
#[strum_discriminants(
    name(JournalKind),
    derive(Deserialize, Serialize, JsonSchema),
    serde(rename_all = "camelCase")
)]
#[serde(tag = "kind", content = "event", rename_all = "camelCase")]
pub enum JournalEvent {
    TrackPlayed(ListenTrackEventInput),
    StationSession(ListenStationSessionInput),
    Capture(ListenCaptureInput),
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JournalPage {
    pub events: Vec<JournalEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum JournalListOutcome {
    Ready(JournalPage),
    Invalid(RpcFailure),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListenHistoryRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcListenEvent {
    pub id: String,
    pub track_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    pub device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_plugin_id: Option<String>,
    pub listened_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played_ms: Option<u32>,
    pub completed: bool,
    pub context: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_id: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum ListenHistoryOutcome {
    Ready(Vec<RpcListenEvent>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMatchItem {
    pub id: String,
    pub artist: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchingEvaluateRequest {
    pub left: RpcMatchItem,
    pub right: RpcMatchItem,
}

#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcMatchDecision {
    AutoMerge,
    Review,
    Reject,
    ManualMerge,
    ManualSplit,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMatchScore {
    pub overall: u16,
    pub artist: u16,
    pub title: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub coverage: u16,
    pub variant_conflict: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMatchResult {
    pub decision: RpcMatchDecision,
    pub score: RpcMatchScore,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum MatchingEvaluateOutcome {
    Ready(RpcMatchResult),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcOverrideDecision {
    Merge,
    Split,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchingOverrideSetRequest {
    pub left_id: String,
    pub right_id: String,
    pub decision: RpcOverrideDecision,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchingOverrideRemoveRequest {
    pub left_id: String,
    pub right_id: String,
}

/// Realtime fan-out topics.
///
/// A subscription is always scoped to the authenticated account, so a topic name can never
/// widen visibility beyond it. Each topic maps to the same scope its RPC read operations
/// require, so a token cannot watch what it may not read.
#[typeshare]
#[derive(
    Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "camelCase")]
pub enum RpcRealtimeTopic {
    Sessions,
    Library,
}

impl RpcRealtimeTopic {
    pub fn required_scope(self) -> &'static str {
        match self {
            RpcRealtimeTopic::Sessions => "session:read",
            RpcRealtimeTopic::Library => "library:read",
        }
    }
}

/// The first message on every socket.
///
/// Browsers cannot set an `Authorization` header when opening a WebSocket, and a query
/// string would copy the bearer token into proxy and server logs. An explicit hello frame
/// keeps the token in the message body, where the RPC transport already keeps it.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeHello {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_retirements: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_id: Option<String>,
    pub bearer_token: String,
    pub topics: Vec<RpcRealtimeTopic>,
    /// Opaque cursor from a previous `welcome` or `event`. Absent on a first connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_token: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeTopics {
    pub topics: Vec<RpcRealtimeTopic>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RealtimeClientMessage {
    #[serde(rename = "realtime.hello")]
    Hello(RealtimeHello),
    #[serde(rename = "realtime.subscribe")]
    Subscribe(RealtimeTopics),
    #[serde(rename = "realtime.unsubscribe")]
    Unsubscribe(RealtimeTopics),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeWelcome {
    pub account_id: String,
    pub contract_id: String,
    pub topics: Vec<RpcRealtimeTopic>,
    /// Opaque cursor to send on the next reconnect. Clients must not parse it.
    pub resume_token: String,
    /// True when a resume token was accepted and missed events were replayed below.
    pub resumed: bool,
    /// True when the requested resume point had already been evicted. The client must
    /// refetch state through RPC instead of trusting the replay to be complete.
    pub missed_events_dropped: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcRealtimeRemoval {
    pub id: String,
}

/// Published state. Every variant carries the whole record rather than a delta, so a
/// client that misses an event and refetches converges on the same value.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcRealtimeState {
    #[serde(rename = "session.retired")]
    SessionRetired(RpcRealtimeRemoval),
    #[serde(rename = "session.state")]
    SessionState(RpcSession),
    #[serde(rename = "library.album.state")]
    LibraryAlbumState(RpcLibraryAlbum),
    #[serde(rename = "library.album.removed")]
    LibraryAlbumRemoved(RpcRealtimeRemoval),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RealtimeEvent {
    pub topic: RpcRealtimeTopic,
    pub resume_token: String,
    pub state: RpcRealtimeState,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RealtimeServerMessage {
    #[serde(rename = "realtime.welcome")]
    Welcome(RealtimeWelcome),
    #[serde(rename = "realtime.event")]
    Event(RealtimeEvent),
    /// Acknowledges a subscribe or unsubscribe and carries the resulting topic set. A
    /// client can wait for this before assuming a subscription change has taken effect.
    #[serde(rename = "realtime.subscribed")]
    Subscribed(RealtimeTopics),
    /// A console asked this device to change one of its sessions.
    #[serde(rename = "realtime.command")]
    Command(RpcSessionDirective),
    /// Terminal. The socket closes immediately after this frame.
    #[serde(rename = "realtime.failure")]
    Failure(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcRequest {
    #[serde(rename = "system.status.get")]
    SystemStatusGet(EmptyRequest),
    #[serde(rename = "auth.device.claim")]
    AuthDeviceClaim(DeviceClaimRequest),
    #[serde(rename = "auth.device.pair")]
    AuthDevicePair(DevicePairRequest),
    #[serde(rename = "auth.pairing.create")]
    AuthPairingCreate(EmptyRequest),
    #[serde(rename = "auth.token.create")]
    AuthTokenCreate(ApiTokenCreateRequest),
    #[serde(rename = "auth.token.revoke")]
    AuthTokenRevoke(ApiTokenRevokeRequest),
    #[serde(rename = "listen.journal.list")]
    ListenJournalList(JournalListRequest),
    #[serde(rename = "account.settings.get")]
    AccountSettingsGet(EmptyRequest),
    #[serde(rename = "account.settings.set")]
    AccountSettingsSet(AccountSettingsSetRequest),
    #[serde(rename = "account.conflicts.list")]
    AccountConflictsList(EmptyRequest),
    #[serde(rename = "account.conflict.resolve")]
    AccountConflictResolve(super::contract_federation::ConflictResolveRequest),
    #[serde(rename = "library.albums.snapshot")]
    LibraryAlbumsSnapshot(EmptyRequest),
    #[serde(rename = "auth.device.continue")]
    AuthDeviceContinue(super::contract_federation::DeviceContinueRequest),
    #[serde(rename = "auth.device.revoke")]
    AuthDeviceRevoke(super::contract_federation::DeviceRevokeRequest),
    #[serde(rename = "session.retire")]
    SessionRetire(SessionIdRequest),
    #[serde(rename = "account.list")]
    AccountList(EmptyRequest),
    #[serde(rename = "account.create")]
    AccountCreate(AccountCreateRequest),
    #[serde(rename = "plugin.list")]
    PluginList(EmptyRequest),
    #[serde(rename = "output.targets.list")]
    OutputTargetsList(OutputTargetsListRequest),
    #[serde(rename = "output.session.create")]
    OutputSessionCreate(OutputSessionCreateRequest),
    #[serde(rename = "output.group.set")]
    OutputGroupSet(OutputGroupSetRequest),
    #[serde(rename = "session.create")]
    SessionCreate(SessionCreateRequest),
    #[serde(rename = "session.list")]
    SessionList(SessionListRequest),
    #[serde(rename = "session.state.get")]
    SessionStateGet(SessionIdRequest),
    #[serde(rename = "session.command.run")]
    SessionCommandRun(SessionCommandRequest),
    #[serde(rename = "session.command.send")]
    SessionCommandSend(SessionCommandRequest),
    #[serde(rename = "session.handoff")]
    SessionHandoff(SessionHandoffRequest),
    #[serde(rename = "session.handoff.cancel")]
    SessionHandoffCancel(SessionHandoffRequest),
    #[serde(rename = "session.continue")]
    SessionContinue(SessionContinueRequest),
    #[serde(rename = "session.peers.list")]
    SessionPeersList(EmptyRequest),
    #[serde(rename = "session.stranded.list")]
    SessionStrandedList(EmptyRequest),
    #[serde(rename = "session.stranded.continue")]
    SessionStrandedContinue(SessionStrandedContinueRequest),
    #[serde(rename = "source.search.suggest")]
    SourceSearchSuggest(SourceSuggestRequest),
    #[serde(rename = "source.artist.discography")]
    SourceArtistDiscography(SourceEntityPageRequest),
    #[serde(rename = "source.track.related")]
    SourceTrackRelated(SourceEntityPageRequest),
    #[serde(rename = "source.track.details")]
    SourceTrackDetails(TrackDetailsRequest),
    #[serde(rename = "source.track.credits")]
    SourceTrackCredits(SourceEntityRequest),
    #[serde(rename = "source.playlist.tracks")]
    SourcePlaylistTracks(SourceEntityPageRequest),
    #[serde(rename = "source.track.lyrics")]
    SourceTrackLyrics(SourceEntityRequest),
    #[serde(rename = "source.search.run")]
    SourceSearchRun(SourceSearchRequest),
    #[serde(rename = "library.album.add")]
    LibraryAlbumAdd(LibraryAlbumAddRequest),
    // --- library.tracks.get (U40) ---
    #[serde(rename = "library.tracks.get")]
    LibraryTracksGet(TracksGetRequest),
    // --- library.albums.query (U41) ---
    #[serde(rename = "library.albums.query")]
    LibraryAlbumsQuery(AlbumsQueryRequest),
    // --- Shelves (U43) ---
    #[serde(rename = "library.shelf.save")]
    LibraryShelfSave(ShelfSaveRequest),
    #[serde(rename = "library.shelf.remove")]
    LibraryShelfRemove(ShelfRemoveRequest),
    #[serde(rename = "library.shelves.list")]
    LibraryShelvesList(EmptyRequest),
    #[serde(rename = "library.shelf.albums.list")]
    LibraryShelfAlbumsList(ShelfAlbumsListRequest),
    #[serde(rename = "library.albums.list")]
    LibraryAlbumsList(EmptyRequest),
    #[serde(rename = "library.album.command.run")]
    LibraryAlbumCommandRun(AlbumCommandRequest),
    #[serde(rename = "library.bookmarks.list")]
    LibraryBookmarksList(EmptyRequest),
    #[serde(rename = "library.bookmark.command.run")]
    LibraryBookmarkCommandRun(BookmarkCommandRequest),
    #[serde(rename = "library.playlist.tracks.add")]
    LibraryPlaylistTracksAdd(PlaylistTracksAddRequest),
    #[serde(rename = "library.playlist.create")]
    LibraryPlaylistCreate(PlaylistCreateRequest),
    #[serde(rename = "library.playlists.list")]
    LibraryPlaylistsList(EmptyRequest),
    #[serde(rename = "listen.events.append")]
    ListenEventsAppend(ListenEventsAppendRequest),
    #[serde(rename = "listen.history.list")]
    ListenHistoryList(ListenHistoryRequest),
    #[serde(rename = "matching.evaluate")]
    MatchingEvaluate(MatchingEvaluateRequest),
    #[serde(rename = "matching.override.set")]
    MatchingOverrideSet(MatchingOverrideSetRequest),
    #[serde(rename = "matching.override.remove")]
    MatchingOverrideRemove(MatchingOverrideRemoveRequest),
    #[serde(rename = "plugin.config.set")]
    PluginConfigSet(PluginConfigSetRequest),
    #[serde(rename = "plugin.config.remove")]
    PluginConfigRemove(PluginConfigRemoveRequest),
    #[serde(rename = "source.album.search")]
    SourceAlbumSearch(SourceAlbumSearchRequest),
    #[serde(rename = "source.album.get")]
    SourceAlbumGet(SourceAlbumGetRequest),
    #[serde(rename = "source.station.search")]
    SourceStationSearch(SourceStationSearchRequest),
    #[serde(rename = "source.station.list")]
    SourceStationList(EmptyRequest),
    #[serde(rename = "source.station.create")]
    SourceStationCreate(SourceStationCreateRequest),
    #[serde(rename = "source.station.next")]
    SourceStationNext(SourceStationNextRequest),
}

/// A request that cannot enter operation dispatch. This is separate from an operation's
/// `unavailable` outcome: no operation exists yet to own the failure.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum RpcProtocolFailureOutcome {
    Rejected(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "outcome")]
pub enum RpcResponse {
    #[serde(rename = "system.status.get")]
    SystemStatusGet(SystemStatusOutcome),
    #[serde(rename = "auth.device.claim")]
    AuthDeviceClaim(DeviceClaimOutcome),
    #[serde(rename = "auth.device.pair")]
    AuthDevicePair(DevicePairOutcome),
    #[serde(rename = "auth.pairing.create")]
    AuthPairingCreate(PairingCreateOutcome),
    #[serde(rename = "auth.token.create")]
    AuthTokenCreate(ApiTokenCreateOutcome),
    #[serde(rename = "auth.token.revoke")]
    AuthTokenRevoke(CommandOutcome),
    #[serde(rename = "listen.journal.list")]
    ListenJournalList(JournalListOutcome),
    #[serde(rename = "account.settings.get")]
    AccountSettingsGet(AccountSettingsGetOutcome),
    #[serde(rename = "account.settings.set")]
    AccountSettingsSet(AccountSettingsSetOutcome),
    #[serde(rename = "account.conflicts.list")]
    AccountConflictsList(super::contract_federation::ConflictsListOutcome),
    #[serde(rename = "account.conflict.resolve")]
    AccountConflictResolve(super::contract_federation::ConflictResolveOutcome),
    #[serde(rename = "library.albums.snapshot")]
    LibraryAlbumsSnapshot(super::contract_federation::LibrarySnapshotOutcome),
    #[serde(rename = "auth.device.continue")]
    AuthDeviceContinue(super::contract_federation::DeviceContinueOutcome),
    #[serde(rename = "auth.device.revoke")]
    AuthDeviceRevoke(super::contract_federation::DeviceRevokeOutcome),
    #[serde(rename = "session.retire")]
    SessionRetire(SessionRetireOutcome),
    #[serde(rename = "account.list")]
    AccountList(AccountListOutcome),
    #[serde(rename = "account.create")]
    AccountCreate(AccountCreateOutcome),
    #[serde(rename = "plugin.list")]
    PluginList(PluginListOutcome),
    #[serde(rename = "output.targets.list")]
    OutputTargetsList(OutputTargetsListOutcome),
    #[serde(rename = "output.session.create")]
    OutputSessionCreate(OutputSessionCreateOutcome),
    #[serde(rename = "output.group.set")]
    OutputGroupSet(OutputGroupSetOutcome),
    #[serde(rename = "session.create")]
    SessionCreate(SessionCreateOutcome),
    #[serde(rename = "session.list")]
    SessionList(SessionListOutcome),
    #[serde(rename = "session.state.get")]
    SessionStateGet(SessionStateOutcome),
    #[serde(rename = "session.command.run")]
    SessionCommandRun(SessionCommandOutcome),
    #[serde(rename = "session.command.send")]
    SessionCommandSend(SessionCommandSendOutcome),
    #[serde(rename = "session.handoff")]
    SessionHandoff(SessionHandoffOutcome),
    #[serde(rename = "session.handoff.cancel")]
    SessionHandoffCancel(SessionHandoffCancelOutcome),
    #[serde(rename = "session.continue")]
    SessionContinue(SessionContinueOutcome),
    #[serde(rename = "session.peers.list")]
    SessionPeersList(SessionPeersListOutcome),
    #[serde(rename = "session.stranded.list")]
    SessionStrandedList(SessionStrandedListOutcome),
    #[serde(rename = "session.stranded.continue")]
    SessionStrandedContinue(SessionStrandedContinueOutcome),
    #[serde(rename = "source.search.suggest")]
    SourceSearchSuggest(SourceReadOutcome<SourcePage<String>>),
    #[serde(rename = "source.artist.discography")]
    SourceArtistDiscography(SourceReadOutcome<SourcePage<RpcSourceAlbumSummary>>),
    #[serde(rename = "source.track.related")]
    SourceTrackRelated(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.details")]
    SourceTrackDetails(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.credits")]
    SourceTrackCredits(SourceReadOutcome<Vec<TrackCredit>>),
    #[serde(rename = "source.playlist.tracks")]
    SourcePlaylistTracks(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.lyrics")]
    SourceTrackLyrics(SourceReadOutcome<LyricsResult>),
    #[serde(rename = "source.search.run")]
    SourceSearchRun(SourceSearchOutcome),
    #[serde(rename = "library.album.add")]
    LibraryAlbumAdd(AlbumAddOutcome),
    // --- library.tracks.get (U40) ---
    #[serde(rename = "library.tracks.get")]
    LibraryTracksGet(TracksGetOutcome),
    // --- library.albums.query (U41) ---
    #[serde(rename = "library.albums.query")]
    LibraryAlbumsQuery(AlbumsQueryOutcome),
    // --- Shelves (U43) ---
    #[serde(rename = "library.shelf.save")]
    LibraryShelfSave(ShelfSaveOutcome),
    #[serde(rename = "library.shelf.remove")]
    LibraryShelfRemove(ShelfRemoveOutcome),
    #[serde(rename = "library.shelves.list")]
    LibraryShelvesList(ShelvesListOutcome),
    #[serde(rename = "library.shelf.albums.list")]
    LibraryShelfAlbumsList(ShelfAlbumsListOutcome),
    #[serde(rename = "library.albums.list")]
    LibraryAlbumsList(AlbumListOutcome),
    #[serde(rename = "library.album.command.run")]
    LibraryAlbumCommandRun(AlbumCommandOutcome),
    #[serde(rename = "library.bookmarks.list")]
    LibraryBookmarksList(BookmarkListOutcome),
    #[serde(rename = "library.bookmark.command.run")]
    LibraryBookmarkCommandRun(BookmarkCommandOutcome),
    #[serde(rename = "library.playlist.tracks.add")]
    LibraryPlaylistTracksAdd(PlaylistTracksAddOutcome),
    #[serde(rename = "library.playlist.create")]
    LibraryPlaylistCreate(PlaylistCreateOutcome),
    #[serde(rename = "library.playlists.list")]
    LibraryPlaylistsList(PlaylistListOutcome),
    #[serde(rename = "listen.events.append")]
    ListenEventsAppend(ListenAppendOutcome),
    #[serde(rename = "listen.history.list")]
    ListenHistoryList(ListenHistoryOutcome),
    #[serde(rename = "matching.evaluate")]
    MatchingEvaluate(MatchingEvaluateOutcome),
    #[serde(rename = "matching.override.set")]
    MatchingOverrideSet(CommandOutcome),
    #[serde(rename = "matching.override.remove")]
    MatchingOverrideRemove(CommandOutcome),
    #[serde(rename = "plugin.config.set")]
    PluginConfigSet(CommandOutcome),
    #[serde(rename = "plugin.config.remove")]
    PluginConfigRemove(CommandOutcome),
    #[serde(rename = "source.album.search")]
    SourceAlbumSearch(SourceAlbumSearchOutcome),
    #[serde(rename = "source.album.get")]
    SourceAlbumGet(SourceAlbumGetOutcome),
    #[serde(rename = "source.station.search")]
    SourceStationSearch(SourceStationListOutcome),
    #[serde(rename = "source.station.list")]
    SourceStationList(SourceStationListOutcome),
    #[serde(rename = "source.station.create")]
    SourceStationCreate(SourceStationCreateOutcome),
    #[serde(rename = "source.station.next")]
    SourceStationNext(SourceStationNextOutcome),
    #[serde(rename = "rpc.failure")]
    Failure(RpcProtocolFailureOutcome),
}

impl RpcRequest {
    pub const KNOWN_TAGS: [&'static str; 67] = [
        "system.status.get",
        "auth.device.claim",
        "auth.device.pair",
        "auth.pairing.create",
        "auth.token.create",
        "auth.token.revoke",
        "listen.journal.list",
        "account.settings.get",
        "account.settings.set",
        "account.conflicts.list",
        "account.conflict.resolve",
        "library.albums.snapshot",
        "auth.device.continue",
        "auth.device.revoke",
        "session.retire",
        "account.list",
        "account.create",
        "plugin.list",
        "output.targets.list",
        "output.session.create",
        "output.group.set",
        "session.create",
        "session.list",
        "session.state.get",
        "session.command.run",
        "session.command.send",
        "session.handoff",
        "session.handoff.cancel",
        "session.continue",
        "session.peers.list",
        "session.stranded.list",
        "session.stranded.continue",
        "source.search.suggest",
        "source.artist.discography",
        "source.track.related",
        "source.track.details",
        "source.track.credits",
        "source.playlist.tracks",
        "source.track.lyrics",
        "source.search.run",
        "library.album.add",
        // --- library.tracks.get (U40) ---
        "library.tracks.get",
        // --- library.albums.query (U41) ---
        "library.albums.query",
        // --- Shelves (U43) ---
        "library.shelf.save",
        "library.shelf.remove",
        "library.shelves.list",
        "library.shelf.albums.list",
        "library.albums.list",
        "library.album.command.run",
        "library.bookmarks.list",
        "library.bookmark.command.run",
        "library.playlist.create",
        "library.playlists.list",
        "library.playlist.tracks.add",
        "listen.events.append",
        "listen.history.list",
        "matching.evaluate",
        "matching.override.set",
        "matching.override.remove",
        "plugin.config.set",
        "plugin.config.remove",
        "source.album.search",
        "source.album.get",
        "source.station.search",
        "source.station.list",
        "source.station.create",
        "source.station.next",
    ];

    /// The operation tag as it appears on the wire. Used for logging and authorization.
    pub fn tag(&self) -> &'static str {
        match self {
            RpcRequest::SystemStatusGet(_) => "system.status.get",
            RpcRequest::AuthDeviceClaim(_) => "auth.device.claim",
            RpcRequest::AuthDevicePair(_) => "auth.device.pair",
            RpcRequest::AuthPairingCreate(_) => "auth.pairing.create",
            RpcRequest::AuthTokenCreate(_) => "auth.token.create",
            RpcRequest::AuthTokenRevoke(_) => "auth.token.revoke",
            RpcRequest::ListenJournalList(_) => "listen.journal.list",
            RpcRequest::AccountSettingsGet(_) => "account.settings.get",
            RpcRequest::AccountSettingsSet(_) => "account.settings.set",
            RpcRequest::AccountConflictsList(_) => "account.conflicts.list",
            RpcRequest::AccountConflictResolve(_) => "account.conflict.resolve",
            RpcRequest::LibraryAlbumsSnapshot(_) => "library.albums.snapshot",
            RpcRequest::AuthDeviceContinue(_) => "auth.device.continue",
            RpcRequest::AuthDeviceRevoke(_) => "auth.device.revoke",
            RpcRequest::SessionRetire(_) => "session.retire",
            RpcRequest::AccountList(_) => "account.list",
            RpcRequest::AccountCreate(_) => "account.create",
            RpcRequest::PluginList(_) => "plugin.list",
            RpcRequest::OutputTargetsList(_) => "output.targets.list",
            RpcRequest::OutputSessionCreate(_) => "output.session.create",
            RpcRequest::OutputGroupSet(_) => "output.group.set",
            RpcRequest::SessionCreate(_) => "session.create",
            RpcRequest::SessionList(_) => "session.list",
            RpcRequest::SessionStateGet(_) => "session.state.get",
            RpcRequest::SessionCommandRun(_) => "session.command.run",
            RpcRequest::SessionCommandSend(_) => "session.command.send",
            RpcRequest::SessionHandoff(_) => "session.handoff",
            RpcRequest::SessionHandoffCancel(_) => "session.handoff.cancel",
            RpcRequest::SessionContinue(_) => "session.continue",
            RpcRequest::SessionPeersList(_) => "session.peers.list",
            RpcRequest::SessionStrandedList(_) => "session.stranded.list",
            RpcRequest::SessionStrandedContinue(_) => "session.stranded.continue",
            RpcRequest::SourceSearchSuggest(_) => "source.search.suggest",
            RpcRequest::SourceArtistDiscography(_) => "source.artist.discography",
            RpcRequest::SourceTrackRelated(_) => "source.track.related",
            RpcRequest::SourceTrackDetails(_) => "source.track.details",
            RpcRequest::SourceTrackCredits(_) => "source.track.credits",
            RpcRequest::SourcePlaylistTracks(_) => "source.playlist.tracks",
            RpcRequest::SourceTrackLyrics(_) => "source.track.lyrics",
            RpcRequest::SourceSearchRun(_) => "source.search.run",
            RpcRequest::LibraryAlbumAdd(_) => "library.album.add",
            // --- library.tracks.get (U40) ---
            RpcRequest::LibraryTracksGet(_) => "library.tracks.get",
            // --- library.albums.query (U41) ---
            RpcRequest::LibraryAlbumsQuery(_) => "library.albums.query",
            // --- Shelves (U43) ---
            RpcRequest::LibraryShelfSave(_) => "library.shelf.save",
            RpcRequest::LibraryShelfRemove(_) => "library.shelf.remove",
            RpcRequest::LibraryShelvesList(_) => "library.shelves.list",
            RpcRequest::LibraryShelfAlbumsList(_) => "library.shelf.albums.list",
            RpcRequest::LibraryAlbumsList(_) => "library.albums.list",
            RpcRequest::LibraryAlbumCommandRun(_) => "library.album.command.run",
            RpcRequest::LibraryBookmarksList(_) => "library.bookmarks.list",
            RpcRequest::LibraryBookmarkCommandRun(_) => "library.bookmark.command.run",
            RpcRequest::LibraryPlaylistTracksAdd(_) => "library.playlist.tracks.add",
            RpcRequest::LibraryPlaylistCreate(_) => "library.playlist.create",
            RpcRequest::LibraryPlaylistsList(_) => "library.playlists.list",
            RpcRequest::ListenEventsAppend(_) => "listen.events.append",
            RpcRequest::ListenHistoryList(_) => "listen.history.list",
            RpcRequest::MatchingEvaluate(_) => "matching.evaluate",
            RpcRequest::MatchingOverrideSet(_) => "matching.override.set",
            RpcRequest::MatchingOverrideRemove(_) => "matching.override.remove",
            RpcRequest::PluginConfigSet(_) => "plugin.config.set",
            RpcRequest::PluginConfigRemove(_) => "plugin.config.remove",
            RpcRequest::SourceAlbumSearch(_) => "source.album.search",
            RpcRequest::SourceAlbumGet(_) => "source.album.get",
            RpcRequest::SourceStationSearch(_) => "source.station.search",
            RpcRequest::SourceStationList(_) => "source.station.list",
            RpcRequest::SourceStationCreate(_) => "source.station.create",
            RpcRequest::SourceStationNext(_) => "source.station.next",
        }
    }

    pub fn is_known_tag(tag: &str) -> bool {
        Self::KNOWN_TAGS.contains(&tag)
    }

    pub fn is_public(&self) -> bool {
        matches!(
            self,
            RpcRequest::SystemStatusGet(_)
                | RpcRequest::AuthDeviceClaim(_)
                | RpcRequest::AuthDevicePair(_)
                | RpcRequest::AuthDeviceContinue(_)
        )
    }

    pub fn required_scope(&self) -> Option<&'static str> {
        match self {
            RpcRequest::SystemStatusGet(_)
            | RpcRequest::AuthDeviceClaim(_)
            | RpcRequest::AuthDevicePair(_) => None,
            RpcRequest::ListenJournalList(_) => Some("listen:read"),
            RpcRequest::AccountSettingsGet(_) => Some("account:read"),
            RpcRequest::AccountSettingsSet(_) => Some("account:admin"),
            RpcRequest::AccountConflictsList(_) => Some("account:read"),
            RpcRequest::AccountConflictResolve(_) => Some("account:admin"),
            RpcRequest::LibraryAlbumsSnapshot(_) => Some("library:read"),
            RpcRequest::AuthDeviceContinue(_) => None,
            RpcRequest::AuthDeviceRevoke(_) => Some("account:admin"),
            RpcRequest::SessionRetire(_) => Some("session:control"),
            RpcRequest::AccountList(_) | RpcRequest::PluginList(_) => Some("account:read"),
            RpcRequest::OutputTargetsList(_) => Some("session:read"),
            RpcRequest::SessionList(_)
            | RpcRequest::SessionStateGet(_)
            | RpcRequest::SessionPeersList(_)
            | RpcRequest::SessionStrandedList(_) => Some("session:read"),
            RpcRequest::OutputSessionCreate(_)
            | RpcRequest::OutputGroupSet(_)
            | RpcRequest::SessionCreate(_)
            | RpcRequest::SessionCommandRun(_)
            | RpcRequest::SessionCommandSend(_)
            | RpcRequest::SessionHandoff(_)
            | RpcRequest::SessionHandoffCancel(_)
            | RpcRequest::SessionContinue(_)
            | RpcRequest::SessionStrandedContinue(_) => Some("session:control"),
            RpcRequest::SourceSearchRun(_) => Some("source:read"),
            // --- library.tracks.get (U40) ---
            RpcRequest::LibraryTracksGet(_) => Some("library:read"),
            // --- library.albums.query (U41) ---
            RpcRequest::LibraryAlbumsQuery(_) => Some("library:read"),
            // --- Shelves (U43) ---
            RpcRequest::LibraryShelfSave(_) => Some("library:write"),
            RpcRequest::LibraryShelfRemove(_) => Some("library:write"),
            RpcRequest::LibraryShelvesList(_) => Some("library:read"),
            RpcRequest::LibraryShelfAlbumsList(_) => Some("library:read"),
            RpcRequest::LibraryAlbumsList(_)
            | RpcRequest::LibraryBookmarksList(_)
            | RpcRequest::LibraryPlaylistsList(_) => Some("library:read"),
            RpcRequest::LibraryAlbumAdd(_)
            | RpcRequest::LibraryAlbumCommandRun(_)
            | RpcRequest::LibraryBookmarkCommandRun(_)
            | RpcRequest::LibraryPlaylistTracksAdd(_)
            | RpcRequest::LibraryPlaylistCreate(_) => Some("library:write"),
            RpcRequest::ListenEventsAppend(_) => Some("listen:write"),
            RpcRequest::ListenHistoryList(_) => Some("listen:read"),
            RpcRequest::MatchingEvaluate(_) => Some("library:read"),
            RpcRequest::MatchingOverrideSet(_) | RpcRequest::MatchingOverrideRemove(_) => {
                Some("library:write")
            }
            RpcRequest::PluginConfigSet(_) | RpcRequest::PluginConfigRemove(_) => {
                Some("account:admin")
            }
            RpcRequest::SourceSearchSuggest(_)
            | RpcRequest::SourceArtistDiscography(_)
            | RpcRequest::SourceTrackRelated(_)
            | RpcRequest::SourceTrackDetails(_)
            | RpcRequest::SourceTrackCredits(_)
            | RpcRequest::SourcePlaylistTracks(_)
            | RpcRequest::SourceTrackLyrics(_)
            | RpcRequest::SourceAlbumSearch(_)
            | RpcRequest::SourceAlbumGet(_)
            | RpcRequest::SourceStationSearch(_)
            | RpcRequest::SourceStationList(_)
            | RpcRequest::SourceStationCreate(_)
            | RpcRequest::SourceStationNext(_) => Some("source:read"),
            RpcRequest::AuthPairingCreate(_)
            | RpcRequest::AuthTokenCreate(_)
            | RpcRequest::AuthTokenRevoke(_)
            | RpcRequest::AccountCreate(_) => Some("account:admin"),
        }
    }
}

impl RpcResponse {
    pub const KNOWN_OPERATION_TAGS: [&'static str; 67] = RpcRequest::KNOWN_TAGS;

    pub fn tag(&self) -> &'static str {
        match self {
            RpcResponse::SystemStatusGet(_) => "system.status.get",
            RpcResponse::AuthDeviceClaim(_) => "auth.device.claim",
            RpcResponse::AuthDevicePair(_) => "auth.device.pair",
            RpcResponse::AuthPairingCreate(_) => "auth.pairing.create",
            RpcResponse::AuthTokenCreate(_) => "auth.token.create",
            RpcResponse::AuthTokenRevoke(_) => "auth.token.revoke",
            RpcResponse::ListenJournalList(_) => "listen.journal.list",
            RpcResponse::AccountSettingsGet(_) => "account.settings.get",
            RpcResponse::AccountSettingsSet(_) => "account.settings.set",
            RpcResponse::AccountConflictsList(_) => "account.conflicts.list",
            RpcResponse::AccountConflictResolve(_) => "account.conflict.resolve",
            RpcResponse::LibraryAlbumsSnapshot(_) => "library.albums.snapshot",
            RpcResponse::AuthDeviceContinue(_) => "auth.device.continue",
            RpcResponse::AuthDeviceRevoke(_) => "auth.device.revoke",
            RpcResponse::SessionRetire(_) => "session.retire",
            RpcResponse::AccountList(_) => "account.list",
            RpcResponse::AccountCreate(_) => "account.create",
            RpcResponse::PluginList(_) => "plugin.list",
            RpcResponse::OutputTargetsList(_) => "output.targets.list",
            RpcResponse::OutputSessionCreate(_) => "output.session.create",
            RpcResponse::OutputGroupSet(_) => "output.group.set",
            RpcResponse::SessionCreate(_) => "session.create",
            RpcResponse::SessionList(_) => "session.list",
            RpcResponse::SessionStateGet(_) => "session.state.get",
            RpcResponse::SessionCommandRun(_) => "session.command.run",
            RpcResponse::SessionCommandSend(_) => "session.command.send",
            RpcResponse::SessionHandoff(_) => "session.handoff",
            RpcResponse::SessionHandoffCancel(_) => "session.handoff.cancel",
            RpcResponse::SessionContinue(_) => "session.continue",
            RpcResponse::SessionPeersList(_) => "session.peers.list",
            RpcResponse::SessionStrandedList(_) => "session.stranded.list",
            RpcResponse::SessionStrandedContinue(_) => "session.stranded.continue",
            RpcResponse::SourceSearchSuggest(_) => "source.search.suggest",
            RpcResponse::SourceArtistDiscography(_) => "source.artist.discography",
            RpcResponse::SourceTrackRelated(_) => "source.track.related",
            RpcResponse::SourceTrackDetails(_) => "source.track.details",
            RpcResponse::SourceTrackCredits(_) => "source.track.credits",
            RpcResponse::SourcePlaylistTracks(_) => "source.playlist.tracks",
            RpcResponse::SourceTrackLyrics(_) => "source.track.lyrics",
            RpcResponse::SourceSearchRun(_) => "source.search.run",
            RpcResponse::LibraryAlbumAdd(_) => "library.album.add",
            // --- library.tracks.get (U40) ---
            RpcResponse::LibraryTracksGet(_) => "library.tracks.get",
            // --- library.albums.query (U41) ---
            RpcResponse::LibraryAlbumsQuery(_) => "library.albums.query",
            // --- Shelves (U43) ---
            RpcResponse::LibraryShelfSave(_) => "library.shelf.save",
            RpcResponse::LibraryShelfRemove(_) => "library.shelf.remove",
            RpcResponse::LibraryShelvesList(_) => "library.shelves.list",
            RpcResponse::LibraryShelfAlbumsList(_) => "library.shelf.albums.list",
            RpcResponse::LibraryAlbumsList(_) => "library.albums.list",
            RpcResponse::LibraryAlbumCommandRun(_) => "library.album.command.run",
            RpcResponse::LibraryBookmarksList(_) => "library.bookmarks.list",
            RpcResponse::LibraryBookmarkCommandRun(_) => "library.bookmark.command.run",
            RpcResponse::LibraryPlaylistTracksAdd(_) => "library.playlist.tracks.add",
            RpcResponse::LibraryPlaylistCreate(_) => "library.playlist.create",
            RpcResponse::LibraryPlaylistsList(_) => "library.playlists.list",
            RpcResponse::ListenEventsAppend(_) => "listen.events.append",
            RpcResponse::ListenHistoryList(_) => "listen.history.list",
            RpcResponse::MatchingEvaluate(_) => "matching.evaluate",
            RpcResponse::MatchingOverrideSet(_) => "matching.override.set",
            RpcResponse::MatchingOverrideRemove(_) => "matching.override.remove",
            RpcResponse::PluginConfigSet(_) => "plugin.config.set",
            RpcResponse::PluginConfigRemove(_) => "plugin.config.remove",
            RpcResponse::SourceAlbumSearch(_) => "source.album.search",
            RpcResponse::SourceAlbumGet(_) => "source.album.get",
            RpcResponse::SourceStationSearch(_) => "source.station.search",
            RpcResponse::SourceStationList(_) => "source.station.list",
            RpcResponse::SourceStationCreate(_) => "source.station.create",
            RpcResponse::SourceStationNext(_) => "source.station.next",
            RpcResponse::Failure(_) => "rpc.failure",
        }
    }

    pub fn rejected(failure: RpcFailure) -> Self {
        RpcResponse::Failure(RpcProtocolFailureOutcome::Rejected(failure))
    }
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
