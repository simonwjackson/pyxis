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

#[derive(Deserialize)]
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub duration_ms: Option<u32>,
    pub track_number: Option<u32>,
    pub playable_format: Option<Format>,
}

#[derive(Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum Format {
    Known { format: String, fidelity: Fidelity },
    AtFetch {},
    Unrecorded {},
    Unavailable,
}

#[derive(Deserialize)]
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
pub(super) struct SearchRequest<'a> {
    pub query: &'a str,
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
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub source_plugin_id: String,
    pub release_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    pub name: String,
    pub source_plugin_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_ms: Option<u32>,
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
pub(super) struct Identity {
    pub name: Option<String>,
    pub id: String,
}
