//! Source reads: search, albums, artists, tracks, lyrics, stations and playable formats.

use super::*;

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
    /// How long the caller waits, in milliseconds (1000 to 60000; default 12000). Each
    /// source answers on its own; once the deadline passes, a source is asked for no more
    /// kinds and each kind it did not reach appears in `failures` as a retryable
    /// `source.searchDeadline`. A kind already asked finishes, so the answer can come one
    /// plugin call after the deadline.
    ///
    /// A search without `page` replaces the search its caller (device or API token) still
    /// has running: the older one asks for no more kinds, and each it did not reach is a
    /// retryable `source.searchReplaced`. A caller that wants two searches at once uses two
    /// tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u32>,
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
