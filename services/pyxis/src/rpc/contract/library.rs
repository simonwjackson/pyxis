//! The album library: albums, tracks, tags, shelves, bookmarks and playlists.

use super::*;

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
