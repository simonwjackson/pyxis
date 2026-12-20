//! The listen journal: appends, the journal page and listen history.

use super::*;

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
