//! Fields consumed from contracts/generated/pyxis.schema.json (pyxis-rpc-v4).
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
pub(super) struct Empty {}

#[derive(Serialize)]
pub(super) struct Claim<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Grant {
    pub device: Identity,
    pub bearer_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Status {
    pub contract_id: String,
    #[cfg(test)]
    pub plugin_count: u32,
}

#[derive(Serialize)]
pub(super) struct Query<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<&'a str>,
    pub limit: u32,
}

#[derive(Deserialize)]
pub(super) struct Page {
    pub albums: Vec<Album>,
    pub cursor: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub tags: Vec<String>,
    pub tracks: Vec<Track>,
    pub year: Option<u32>,
    pub added_at: String,
    pub artwork_url: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<u32>,
    pub track_number: Option<u32>,
    pub playable_format: Option<Format>,
}

#[derive(Deserialize, Clone)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum Format {
    Known { format: String, fidelity: Fidelity },
    AtFetch {},
    Unrecorded {},
    Unavailable,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Fidelity {
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shelf {
    pub id: String,
    pub name: String,
    pub tag_expression: Expression,
    pub sort: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", content = "value", rename_all = "camelCase")]
pub enum Expression {
    Tag(String),
    And(Vec<Self>),
    Or(Vec<Self>),
    Not(Box<Self>),
}

#[derive(Serialize)]
pub(super) struct JournalRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<&'a str>,
    pub kinds: [&'static str; 1],
    pub limit: u32,
}

#[derive(Deserialize)]
pub(super) struct Journal {
    #[serde(rename = "nextCursor")]
    pub next_cursor: Option<String>,
    pub events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "event", rename_all = "camelCase")]
pub enum Event {
    TrackPlayed(Listen),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listen {
    pub track_id: String,
    pub album_id: Option<String>,
    pub listened_at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchRequest<'a> {
    pub query: &'a str,
    pub limit: u32,
    pub deadline_ms: u32,
}

#[derive(Serialize)]
pub(super) struct TextQuery<'a> {
    pub text: &'a str,
    pub limit: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Entity<'a> {
    pub plugin_id: &'a str,
    pub external_id: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PluginRequest<'a> {
    pub plugin_id: &'a str,
}

#[derive(Deserialize, Default)]
pub struct Search {
    pub albums: Vec<SearchAlbum>,
    pub artists: Vec<Artist>,
    pub tracks: Vec<Song>,
    pub failures: Vec<SourceFailure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchAlbum {
    pub external_id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub source_plugin_id: String,
    pub release_type: Option<String>,
    pub artwork_url: Option<String>,
}

/// RpcSourceAlbum: a provider album with its tracks, read without adding it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceAlbum {
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub artwork_url: Option<String>,
    pub tracks: Vec<Song>,
}

#[derive(Deserialize)]
pub(super) struct SourcePage<T> {
    pub items: Vec<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub external_id: String,
    pub name: String,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: Option<u32>,
    pub track_number: Option<u32>,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
    pub playable_format: Option<Format>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceFailure {
    pub plugin_id: String,
    pub failure: Failure,
}

#[derive(Deserialize)]
pub struct Failure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Deserialize, Default)]
pub struct Stations {
    pub stations: Vec<Station>,
    pub failures: Vec<SourceFailure>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    pub name: String,
    pub source_plugin_id: String,
}

#[derive(Deserialize)]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub capabilities: Vec<String>,
    pub status: String,
    pub configured: bool,
    pub reason: Option<String>,
}

#[derive(Deserialize)]
pub struct Account {
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSettings {
    pub revision: u32,
    pub source_priority: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SettingsSet<'a> {
    pub expected_revision: u32,
    pub source_priority: &'a [String],
}

#[derive(Serialize)]
pub(super) struct Rename<'a> {
    pub name: &'a str,
}

#[derive(Deserialize)]
pub struct RenamedDevice {
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingCode {
    pub code: String,
    pub expires_at: String,
}

#[derive(Deserialize)]
pub struct Topology {
    pub groups: Vec<OutputGroup>,
}

#[derive(Deserialize)]
pub struct OutputGroup {
    pub rooms: Vec<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
pub(super) struct Identity {
    pub name: Option<String>,
    pub id: String,
}
