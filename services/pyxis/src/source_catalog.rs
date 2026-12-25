//! RPC-facing source search across third-party plugins.

use std::collections::HashSet;

use crate::rpc::contract::{RpcFailure, RpcSourcePlaylist, SourcePage, SourceReadOutcome};
use serde::Deserialize;

use crate::accounts::AuthContext;
use crate::media::{CandidateMetadata, Fidelity, Media, PluginCandidateInput};
use crate::plugin_credentials::{CredentialError, CredentialVault};
use crate::plugins::host::{PluginCallError, PluginHost};
use crate::plugins::registry::PluginStatus;
use crate::rpc::contract::{RpcSearchKind, RpcSearchPage};
use crate::source_cursors::SourceCursors;

const MAX_ALBUM_RESULTS: usize = 1_000;
const MAX_ARTIST_RESULTS: usize = 1_000;
const MAX_ALBUM_TRACKS: usize = 1_000;
const MAX_METADATA_CHARS: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTrack {
    pub id: String,
    /// The source's own reference for this recording, kept so a client can seed a station
    /// from it. The core's `id` is account-scoped and means nothing to the plugin.
    pub external_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_external_id: Option<String>,
    pub duration_ms: Option<u32>,
    pub track_number: Option<u32>,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchFailure {
    pub plugin_id: String,
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogAlbumSummary {
    pub release_type: Option<crate::rpc::contract::ReleaseType>,
    pub external_id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogAlbum {
    pub release_type: Option<crate::rpc::contract::ReleaseType>,
    pub external_id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<u32>,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
    pub tracks: Vec<SearchTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogArtistSummary {
    pub external_id: String,
    pub name: String,
    pub artwork_url: Option<String>,
    pub source_plugin_id: String,
}

#[derive(Debug)]
pub enum SearchOutcome {
    Ready {
        tracks: Vec<SearchTrack>,
        albums: Vec<CatalogAlbumSummary>,
        playlists: Vec<RpcSourcePlaylist>,
        artists: Vec<CatalogArtistSummary>,
        failures: Vec<SearchFailure>,
        pages: Vec<RpcSearchPage>,
    },
    InvalidCursor,
    NoSources,
}

#[derive(Debug, thiserror::Error)]
pub enum SourceCatalogError {
    #[error(transparent)]
    CursorSeal(#[from] crate::sealed_tokens::SealError),
    #[error(transparent)]
    Media(#[from] crate::media::MediaError),
    #[error(transparent)]
    Credentials(#[from] CredentialError),
    #[error(transparent)]
    Plugin(#[from] PluginCallError),
    #[error("source plugin returned invalid album data: {0}")]
    InvalidOutput(String),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginSearchOutput {
    cursor: Option<String>,
    tracks: Vec<PluginSearchTrack>,
}

pub(crate) enum ReadWindow<'a> {
    Page {
        cursor: Option<&'a str>,
        limit: Option<u32>,
    },
    Batch(u32),
}

fn decode_value<T: serde::de::DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T, SourceCatalogError> {
    serde_json::from_value(value).map_err(|e| SourceCatalogError::InvalidOutput(e.to_string()))
}

enum PluginSearchPage {
    Tracks(PluginSearchOutput),
    Albums(PluginAlbumSearchOutput),
    Artists(PluginArtistSearchOutput),
    Playlists {
        playlists: Vec<RpcSourcePlaylist>,
        cursor: Option<String>,
    },
}

/// One recording as a source plugin reports it.
///
/// Search results and station batches are the same wire shape on purpose: a track is a track
/// whatever surface produced it, and sharing the shape is what stops radio from growing its
/// own parallel notion of a recording.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PluginSearchTrack {
    #[serde(rename = "source")]
    _source: String,
    pub(crate) external_id: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: Option<String>,
    pub(crate) album_external_id: Option<String>,
    pub(crate) duration_ms: Option<u32>,
    pub(crate) artwork_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginArtistSearchOutput {
    cursor: Option<String>,
    artists: Vec<PluginArtistSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginArtistSummary {
    external_id: String,
    name: String,
    artwork_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginAlbumSearchOutput {
    cursor: Option<String>,
    albums: Vec<PluginAlbumSummary>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginAlbumSummary {
    pub release_type: Option<crate::rpc::contract::ReleaseType>,
    external_id: String,
    title: String,
    artist: String,
    year: Option<u32>,
    artwork_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginAlbum {
    pub release_type: Option<crate::rpc::contract::ReleaseType>,
    external_id: String,
    title: String,
    artist: String,
    year: Option<u32>,
    artwork_url: Option<String>,
    tracks: Vec<PluginAlbumTrack>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PluginAlbumTrack {
    external_id: String,
    title: String,
    artist: String,
    duration_ms: Option<u32>,
    track_number: u32,
}

#[derive(Clone)]
pub struct SourceCatalog {
    plugins: PluginHost,
    media: Media,
    credentials: CredentialVault,
    cursors: SourceCursors,
    /// The fresh search each caller (device or API token) has running, by principal id.
    running: std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Arc<std::sync::atomic::AtomicBool>>,
        >,
    >,
}

impl SourceCatalog {
    pub fn new(plugins: PluginHost, media: Media, credentials: CredentialVault) -> Self {
        SourceCatalog {
            plugins,
            media,
            cursors: credentials.source_cursors(),
            credentials,
            running: Default::default(),
        }
    }

    /// A new search from a caller replaces the one it still has running: a person who
    /// typed another letter no longer wants the older answer. The older search's `stop`
    /// is set, so it asks its sources for nothing more. Continuation pages never replace.
    fn replace_running(
        &self,
        principal: &str,
        stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut running = self.running.lock().expect("running searches poisoned");
        if let Some(older) = running.insert(principal.into(), stop.clone()) {
            if !std::sync::Arc::ptr_eq(&older, stop) {
                older.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn search(
        &self,
        auth: &AuthContext,
        query: &str,
        limit: u32,
        exact_match: bool,
        page: Option<&RpcSearchPage>,
        deadline: std::time::Duration,
        abandoned: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<SearchOutcome, SourceCatalogError> {
        let mut selectors = serde_json::json!({ "query": query });
        if exact_match {
            selectors["exactMatch"] = true.into();
        }
        let continuation = if let Some(page) = page {
            let scope = self.cursors.bind(
                &auth.account_id,
                &page.plugin_id,
                page.kind.operation(),
                &selectors,
            );
            let Some(continuation) = scope.open(&page.cursor) else {
                return Ok(SearchOutcome::InvalidCursor);
            };
            Some(continuation)
        } else {
            None
        };
        let sources: Vec<_> = self
            .plugins
            .list()
            .into_iter()
            .filter(|plugin| {
                page.is_none_or(|page| page.plugin_id == plugin.id)
                    && plugin.status == PluginStatus::Live
                    && plugin
                        .capabilities
                        .iter()
                        .any(|capability| capability == "source")
            })
            .collect();
        if sources.is_empty() {
            return Ok(SearchOutcome::NoSources);
        }

        // Each source answers on its own thread: a plugin process takes one call at a time,
        // so sources in series would add their times. Inside one source, kinds still run in
        // order; the deadline stops asking for more and names the kinds left unasked.
        if page.is_none() {
            self.replace_running(auth.principal_id(), &abandoned);
        }
        let deadline = std::time::Instant::now() + deadline;
        let (selectors, continuation, abandoned) =
            (&selectors, continuation.as_deref(), &abandoned);
        let answers = std::thread::scope(|scope| {
            let workers: Vec<_> = sources
                .iter()
                .map(|source| {
                    scope.spawn(move || {
                        self.search_source(
                            auth,
                            source,
                            selectors,
                            continuation,
                            limit,
                            page,
                            deadline,
                            abandoned,
                        )
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("source search worker panicked"))
                .collect::<Vec<_>>()
        });
        let mut found = SourceResults::default();
        for answer in answers {
            found.extend(answer?);
        }
        Ok(SearchOutcome::Ready {
            tracks: found.tracks,
            albums: found.albums,
            playlists: found.playlists,
            artists: found.artists,
            pages: found.pages,
            failures: found.failures,
        })
    }

    /// One source's part of a search: each kind it serves, in order, until the deadline.
    #[allow(clippy::too_many_arguments)]
    fn search_source(
        &self,
        auth: &AuthContext,
        source: &crate::plugins::registry::PluginInfo,
        selectors: &serde_json::Value,
        continuation: Option<&str>,
        limit: u32,
        page: Option<&RpcSearchPage>,
        deadline: std::time::Instant,
        abandoned: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<SourceResults, SourceCatalogError> {
        let mut found = SourceResults::default();
        let bound = limit as usize;
        let config = self
            .credentials
            .get(&auth.account_id, &source.id)?
            .map(serde_json::Value::from);
        if source.requires_config && config.is_none() {
            found.failures.push(not_configured(source));
            return Ok(found);
        }
        for kind in [
            RpcSearchKind::Tracks,
            RpcSearchKind::Albums,
            RpcSearchKind::Artists,
            RpcSearchKind::Playlists,
        ] {
            if page.is_some_and(|page| page.kind != kind) {
                continue;
            }
            let operation = kind.operation();
            if kind == RpcSearchKind::Playlists
                && !source.source_operations.iter().any(|op| op == operation)
            {
                continue;
            }
            // A newer search replaced this one, or its caller left: asking would only
            // delay the search the person waits for.
            if abandoned.load(std::sync::atomic::Ordering::SeqCst) {
                tracing::debug!(plugin = %source.id, ?kind, "search stopped before asking");
                found.failures.push(stopped_search(source, kind));
                continue;
            }
            if std::time::Instant::now() >= deadline {
                found.failures.push(late_search(source, kind));
                continue;
            }
            let mut input = selectors.clone();
            input["limit"] = limit.into();
            if let Some(cursor) = continuation {
                input["cursor"] = serde_json::json!(cursor);
            }
            let Some(output) = self.search_kind(
                auth,
                source,
                kind,
                input,
                config.clone(),
                abandoned,
                &mut found.failures,
            ) else {
                continue;
            };
            let next = match output {
                PluginSearchPage::Tracks(output) => {
                    let page = output.tracks.into_iter().take(bound).collect();
                    found.tracks.extend(register_source_tracks(
                        &self.media,
                        auth,
                        &source.id,
                        page,
                    )?);
                    output.cursor
                }
                PluginSearchPage::Albums(output) => {
                    if let Err(error) = validate_album_summaries(&output.albums) {
                        found.failures.push(invalid_search(&source.id, error));
                        continue;
                    }
                    found.albums.extend(
                        output
                            .albums
                            .into_iter()
                            .take(bound)
                            .map(|album| album.into_summary(&source.id)),
                    );
                    output.cursor
                }
                PluginSearchPage::Playlists {
                    playlists: items,
                    cursor,
                } => {
                    found.playlists.extend(items.into_iter().take(bound));
                    cursor
                }
                PluginSearchPage::Artists(output) => {
                    if let Err(error) = validate_artist_summaries(&output.artists) {
                        found.failures.push(invalid_search(&source.id, error));
                        continue;
                    }
                    found
                        .artists
                        .extend(output.artists.into_iter().take(bound).map(|artist| {
                            CatalogArtistSummary {
                                external_id: artist.external_id,
                                name: artist.name,
                                artwork_url: artist.artwork_url,
                                source_plugin_id: source.id.clone(),
                            }
                        }));
                    output.cursor
                }
            };
            let scope = self
                .cursors
                .bind(&auth.account_id, &source.id, operation, selectors);
            if let Some(cursor) = scope.seal(next)? {
                found.pages.push(RpcSearchPage {
                    plugin_id: source.id.clone(),
                    kind,
                    cursor,
                });
            }
        }
        Ok(found)
    }

    /// Asks one source for one kind of result. A source that does not implement the operation
    /// contributes nothing and reports nothing: refusing an unimplemented kind is a capability
    /// boundary, and calling it a failure would put an error beside every honest result.
    #[allow(clippy::too_many_arguments)]
    fn search_kind(
        &self,
        auth: &AuthContext,
        source: &crate::plugins::registry::PluginInfo,
        kind: RpcSearchKind,
        input: serde_json::Value,
        config: Option<serde_json::Value>,
        abandoned: &std::sync::Arc<std::sync::atomic::AtomicBool>,
        failures: &mut Vec<SearchFailure>,
    ) -> Option<PluginSearchPage> {
        let plugin_id = source.id.as_str();
        let output = match self.plugins.call_for_account_unless_abandoned(
            plugin_id,
            "source",
            kind.operation(),
            input,
            auth.account_id.as_str(),
            config,
            abandoned.clone(),
        ) {
            Ok(output) => output,
            Err(error) => {
                if !unimplemented_operation(&error) {
                    failures.push(call_failure(source, "plugin.search", error));
                }
                return None;
            }
        };
        if !output.is_object() {
            failures.push(invalid_search(plugin_id, "expected a search page object"));
            return None;
        }
        let decoded = match kind {
            RpcSearchKind::Playlists => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Page {
                    playlists: Vec<serde_json::Map<String, serde_json::Value>>,
                    cursor: Option<String>,
                }
                serde_json::from_value::<Page>(output).and_then(|page| {
                    let playlists = page
                        .playlists
                        .into_iter()
                        .map(|mut item| {
                            item.insert("sourcePluginId".into(), plugin_id.into());
                            serde_json::from_value(serde_json::Value::Object(item))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(PluginSearchPage::Playlists {
                        playlists,
                        cursor: page.cursor,
                    })
                })
            }
            RpcSearchKind::Tracks => serde_json::from_value(output).map(PluginSearchPage::Tracks),
            RpcSearchKind::Albums => serde_json::from_value(output).map(PluginSearchPage::Albums),
            RpcSearchKind::Artists => serde_json::from_value(output).map(PluginSearchPage::Artists),
        };
        match decoded {
            Ok(output) => Some(output),
            Err(error) => {
                failures.push(invalid_search(plugin_id, error));
                None
            }
        }
    }

    fn call_read<T>(
        &self,
        auth: &AuthContext,
        plugin: &str,
        op: &str,
        input: serde_json::Value,
        decode: impl FnOnce(serde_json::Value) -> Result<T, SourceCatalogError>,
    ) -> SourceReadOutcome<T> {
        if !self
            .plugins
            .list()
            .iter()
            .any(|p| p.id == plugin && p.source_operations.iter().any(|o| o == op))
        {
            return SourceReadOutcome::Unsupported;
        }
        let result = (|| {
            let config = self
                .credentials
                .get(&auth.account_id, plugin)?
                .map(serde_json::Value::from);
            decode(self.plugins.call_for_account(
                plugin,
                "source",
                op,
                input,
                auth.account_id.as_str(),
                config,
            )?)
        })();
        match result {
            Ok(value) => SourceReadOutcome::Ready(value),
            Err(error) => SourceReadOutcome::Unavailable(crate::rpc::dispatch::source_failure(
                "catalog", error,
            )),
        }
    }
    pub fn read<T: serde::de::DeserializeOwned>(
        &self,
        auth: &AuthContext,
        plugin: &str,
        op: &str,
        selectors: serde_json::Value,
    ) -> SourceReadOutcome<T> {
        self.call_read(auth, plugin, op, selectors, decode_value)
    }
    pub(crate) fn read_page<T: serde::de::DeserializeOwned>(
        &self,
        auth: &AuthContext,
        plugin: &str,
        op: &str,
        mut selectors: serde_json::Value,
        window: ReadWindow<'_>,
    ) -> SourceReadOutcome<SourcePage<T>> {
        let scope = self.cursors.bind(&auth.account_id, plugin, op, &selectors);
        let bound = match window {
            ReadWindow::Page { cursor, limit } => {
                if let Some(token) = cursor {
                    let Some(raw) = scope.open(token) else {
                        return SourceReadOutcome::Invalid(RpcFailure::permanent(
                            "source.invalidCursor",
                            "invalid source cursor",
                        ));
                    };
                    selectors["cursor"] = raw.into();
                }
                let bound = limit.unwrap_or(25).clamp(1, 100);
                selectors["limit"] = bound.into();
                bound
            }
            ReadWindow::Batch(bound) => bound,
        };
        self.call_read(auth, plugin, op, selectors, |output| {
            // serde accepts positional arrays for structs. Only named page fields and
            // object-shaped metadata rows are part of the source plugin protocol.
            if !output.is_object() {
                return Err(SourceCatalogError::InvalidOutput(
                    "expected a page object".into(),
                ));
            }
            // Unknown fields are refused: a misspelled `cursor` must not read as exhaustion.
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct PluginPage {
                items: Vec<serde_json::Value>,
                cursor: Option<String>,
            }
            let page: PluginPage = decode_value(output)?;
            let items = page
                .items
                .into_iter()
                .take(bound as usize)
                .map(|mut row| {
                    if op != "search.suggest" {
                        let object = row.as_object_mut().ok_or_else(|| {
                            SourceCatalogError::InvalidOutput("expected a metadata object".into())
                        })?;
                        if op == "artist.discography" {
                            object.insert("sourcePluginId".into(), plugin.into());
                        }
                    }
                    decode_value(row)
                })
                .collect::<Result<_, _>>()?;
            let cursor = match window {
                ReadWindow::Page { .. } => scope.seal(page.cursor)?,
                ReadWindow::Batch(_) => None,
            };
            Ok(SourcePage { items, cursor })
        })
    }
    pub(crate) fn track_read(
        &self,
        auth: &AuthContext,
        plugin: &str,
        op: &str,
        selectors: serde_json::Value,
        window: ReadWindow<'_>,
    ) -> SourceReadOutcome<SourcePage<crate::rpc::contract::RpcSearchTrack>> {
        match self.read_page::<PluginSearchTrack>(auth, plugin, op, selectors, window) {
            SourceReadOutcome::Ready(page) => {
                let items = register_source_tracks(&self.media, auth, plugin, page.items).and_then(
                    |tracks| {
                        let formats = crate::rpc::dispatch::TrackFormats::read(
                            &self.media,
                            &self.plugins,
                            &auth.account_id,
                            tracks.iter().map(|track| track.id.as_str()),
                        )?;
                        Ok(tracks
                            .into_iter()
                            .map(|track| crate::rpc::dispatch::rpc_search_track(track, &formats))
                            .collect::<Vec<_>>())
                    },
                );
                match items {
                    Ok(items) => SourceReadOutcome::Ready(SourcePage {
                        items,
                        cursor: page.cursor,
                    }),
                    Err(e) => SourceReadOutcome::Unavailable(crate::rpc::dispatch::source_failure(
                        "catalog", e,
                    )),
                }
            }
            SourceReadOutcome::Unsupported => SourceReadOutcome::Unsupported,
            SourceReadOutcome::Invalid(e) => SourceReadOutcome::Invalid(e),
            SourceReadOutcome::Unavailable(e) => SourceReadOutcome::Unavailable(e),
        }
    }
    pub fn search_albums(
        &self,
        auth: &AuthContext,
        plugin_id: &str,
        query: &str,
    ) -> Result<Vec<CatalogAlbumSummary>, SourceCatalogError> {
        let config = self
            .credentials
            .get(&auth.account_id, plugin_id)?
            .map(serde_json::Value::from);
        let value = self.plugins.call_for_account(
            plugin_id,
            "source",
            "album.search",
            serde_json::json!({ "query": query }),
            auth.account_id.as_str(),
            config,
        )?;
        let output: PluginAlbumSearchOutput = serde_json::from_value(value)
            .map_err(|error| SourceCatalogError::InvalidOutput(error.to_string()))?;
        validate_album_summaries(&output.albums)?;
        Ok(output
            .albums
            .into_iter()
            .map(|album| album.into_summary(plugin_id))
            .collect())
    }

    pub fn get_album(
        &self,
        auth: &AuthContext,
        plugin_id: &str,
        external_id: &str,
    ) -> Result<CatalogAlbum, SourceCatalogError> {
        let config = self
            .credentials
            .get(&auth.account_id, plugin_id)?
            .map(serde_json::Value::from);
        let value = self.plugins.call_for_account(
            plugin_id,
            "source",
            "album.get",
            serde_json::json!({ "externalId": external_id }),
            auth.account_id.as_str(),
            config,
        )?;
        let album: PluginAlbum = serde_json::from_value(value)
            .map_err(|error| SourceCatalogError::InvalidOutput(error.to_string()))?;
        validate_album(&album)?;
        self.media.ensure_plugin_candidates(
            &auth.account_id,
            album
                .tracks
                .iter()
                .map(|track| {
                    (
                        track_id(auth.account_id.as_str(), plugin_id, &track.external_id),
                        PluginCandidateInput {
                            plugin_id: plugin_id.into(),
                            external_id: track.external_id.clone(),
                            format: None,
                            fidelity: Fidelity {
                                lossless: false,
                                bitrate_kbps: None,
                                sample_rate_hz: None,
                            },
                        },
                        CandidateMetadata {
                            title: track.title.clone(),
                            artist: track.artist.clone(),
                            album_title: Some(album.title.clone()),
                            duration_ms: track.duration_ms,
                        },
                    )
                })
                .collect(),
            auth.principal_id(),
        )?;
        let tracks = album
            .tracks
            .into_iter()
            .map(|track| SearchTrack {
                id: track_id(auth.account_id.as_str(), plugin_id, &track.external_id),
                external_id: track.external_id,
                title: track.title,
                artist: track.artist,
                album: Some(album.title.clone()),
                album_external_id: Some(album.external_id.clone()),
                duration_ms: track.duration_ms,
                track_number: Some(track.track_number),
                artwork_url: album.artwork_url.clone(),
                source_plugin_id: plugin_id.into(),
            })
            .collect();
        Ok(CatalogAlbum {
            external_id: album.external_id,
            title: album.title,
            artist: album.artist,
            year: album.year,
            release_type: album.release_type,
            artwork_url: album.artwork_url,
            source_plugin_id: plugin_id.into(),
            tracks,
        })
    }
}

impl RpcSearchKind {
    fn operation(self) -> &'static str {
        match self {
            Self::Playlists => "playlist.search",
            Self::Tracks => "search",
            Self::Albums => "album.search",
            Self::Artists => "artist.search",
        }
    }
}

impl PluginAlbumSummary {
    fn into_summary(self, plugin_id: &str) -> CatalogAlbumSummary {
        CatalogAlbumSummary {
            external_id: self.external_id,
            title: self.title,
            artist: self.artist,
            year: self.year,
            release_type: self.release_type,
            artwork_url: self.artwork_url,
            source_plugin_id: plugin_id.into(),
        }
    }
}

/// What one source found for a search.
#[derive(Default)]
struct SourceResults {
    tracks: Vec<SearchTrack>,
    albums: Vec<CatalogAlbumSummary>,
    playlists: Vec<RpcSourcePlaylist>,
    artists: Vec<CatalogArtistSummary>,
    failures: Vec<SearchFailure>,
    pages: Vec<RpcSearchPage>,
}

impl SourceResults {
    fn extend(&mut self, other: SourceResults) {
        self.tracks.extend(other.tracks);
        self.albums.extend(other.albums);
        self.playlists.extend(other.playlists);
        self.artists.extend(other.artists);
        self.failures.extend(other.failures);
        self.pages.extend(other.pages);
    }
}

/// A kind the search deadline left unasked. Retryable: a later search may reach it.
fn late_search(
    source: &crate::plugins::registry::PluginInfo,
    kind: RpcSearchKind,
) -> SearchFailure {
    let what = kind_words(kind);
    SearchFailure {
        plugin_id: source.id.clone(),
        code: "source.searchDeadline".into(),
        message: format!("{} did not return {what} in time.", source.name),
        retryable: true,
    }
}

/// A kind left unasked because a newer search from the same caller replaced this one.
fn stopped_search(
    source: &crate::plugins::registry::PluginInfo,
    kind: RpcSearchKind,
) -> SearchFailure {
    SearchFailure {
        code: "source.searchReplaced".into(),
        message: format!(
            "A newer search replaced this one before {} was asked for {}.",
            source.name,
            kind_words(kind)
        ),
        ..late_search(source, kind)
    }
}

fn kind_words(kind: RpcSearchKind) -> &'static str {
    match kind {
        RpcSearchKind::Tracks => "songs",
        RpcSearchKind::Albums => "albums",
        RpcSearchKind::Artists => "artists",
        RpcSearchKind::Playlists => "playlists",
    }
}

fn invalid_search(plugin_id: &str, error: impl ToString) -> SearchFailure {
    SearchFailure {
        plugin_id: plugin_id.into(),
        code: "plugin.invalidSearch".into(),
        message: error.to_string(),
        retryable: false,
    }
}

fn validate_album_summaries(albums: &[PluginAlbumSummary]) -> Result<(), SourceCatalogError> {
    if albums.len() > MAX_ALBUM_RESULTS {
        return Err(SourceCatalogError::InvalidOutput(format!(
            "album search returned {} results; maximum is {MAX_ALBUM_RESULTS}",
            albums.len()
        )));
    }
    for album in albums {
        if !valid_text(&album.external_id)
            || !valid_text(&album.title)
            || !valid_text(&album.artist)
            || !valid_optional_text(&album.artwork_url)
        {
            return Err(SourceCatalogError::InvalidOutput(
                "album summaries require non-empty externalId, title, and artist".into(),
            ));
        }
    }
    Ok(())
}

fn validate_artist_summaries(artists: &[PluginArtistSummary]) -> Result<(), SourceCatalogError> {
    if artists.len() > MAX_ARTIST_RESULTS {
        return Err(SourceCatalogError::InvalidOutput(format!(
            "artist search returned {} results; maximum is {MAX_ARTIST_RESULTS}",
            artists.len()
        )));
    }
    for artist in artists {
        if !valid_text(&artist.external_id)
            || !valid_text(&artist.name)
            || !valid_optional_text(&artist.artwork_url)
        {
            return Err(SourceCatalogError::InvalidOutput(
                "artist summaries require non-empty externalId and name".into(),
            ));
        }
    }
    Ok(())
}

/// Makes source recordings playable and returns their core identities, in order.
///
/// Registering a candidate is not saving. A candidate says "this recording can be played from
/// this source". Source discovery and radio both need
/// the first and must never do the second.
pub(crate) fn register_source_tracks(
    media: &Media,
    auth: &AuthContext,
    plugin_id: &str,
    tracks: Vec<PluginSearchTrack>,
) -> Result<Vec<SearchTrack>, SourceCatalogError> {
    // One commit for the whole page, made after the answer: a commit rewrites the whole
    // database file, so its cost grows with the database (1.1-1.7 s of a new search on the
    // real core). The tracks play at once from the candidates held until it lands.
    let inputs = tracks
        .iter()
        .map(|track| {
            (
                track_id(auth.account_id.as_str(), plugin_id, &track.external_id),
                PluginCandidateInput {
                    plugin_id: plugin_id.into(),
                    external_id: track.external_id.clone(),
                    format: None,
                    fidelity: Fidelity {
                        lossless: false,
                        bitrate_kbps: None,
                        sample_rate_hz: None,
                    },
                },
                CandidateMetadata {
                    title: track.title.clone(),
                    artist: track.artist.clone(),
                    album_title: track.album.clone(),
                    duration_ms: track.duration_ms,
                },
            )
        })
        .collect::<Vec<_>>();
    let ids = inputs.iter().map(|(id, ..)| id.clone()).collect::<Vec<_>>();
    if !inputs.is_empty() {
        media.ensure_plugin_candidates_soon(&auth.account_id, inputs, auth.principal_id())?;
    }
    Ok(tracks
        .into_iter()
        .zip(ids)
        .map(|(track, id)| SearchTrack {
            id,
            external_id: track.external_id,
            title: track.title,
            artist: track.artist,
            album: track.album,
            album_external_id: track.album_external_id,
            duration_ms: track.duration_ms,
            track_number: None,
            artwork_url: track.artwork_url,
            source_plugin_id: plugin_id.into(),
        })
        .collect())
}

/// A plugin that does not implement an operation is stating a capability boundary, not
/// failing. Reporting it as a failure would put an error beside every honest result.
pub(crate) fn unimplemented_operation(error: &PluginCallError) -> bool {
    matches!(error, PluginCallError::Plugin { code, .. } if code == "capability.unknownOperation")
}

// A source can resolve a browse alias to its canonical album id.
fn validate_album(album: &PluginAlbum) -> Result<(), SourceCatalogError> {
    if !valid_text(&album.external_id)
        || !valid_text(&album.title)
        || !valid_text(&album.artist)
        || !valid_optional_text(&album.artwork_url)
        || album.tracks.is_empty()
    {
        return Err(SourceCatalogError::InvalidOutput(
            "album requires non-empty title, artist, and tracks".into(),
        ));
    }
    if album.tracks.len() > MAX_ALBUM_TRACKS {
        return Err(SourceCatalogError::InvalidOutput(format!(
            "album returned {} tracks; maximum is {MAX_ALBUM_TRACKS}",
            album.tracks.len()
        )));
    }
    let mut track_ids = HashSet::new();
    for track in &album.tracks {
        if !valid_text(&track.external_id)
            || !valid_text(&track.title)
            || !valid_text(&track.artist)
        {
            return Err(SourceCatalogError::InvalidOutput(
                "album tracks require non-empty externalId, title, and artist".into(),
            ));
        }
        if track.track_number == 0 {
            return Err(SourceCatalogError::InvalidOutput(
                "album trackNumber must be at least 1".into(),
            ));
        }
        if !track_ids.insert(&track.external_id) {
            return Err(SourceCatalogError::InvalidOutput(format!(
                "album contains duplicate track externalId '{}'",
                track.external_id
            )));
        }
    }
    Ok(())
}

pub(crate) fn valid_text(value: &str) -> bool {
    !value.trim().is_empty() && value.chars().count() <= MAX_METADATA_CHARS
}

pub(crate) fn valid_optional_text(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(valid_text)
}

pub(crate) fn track_id(account_id: &str, plugin_id: &str, external_id: &str) -> String {
    let digest = blake3::hash(format!("{account_id}\0{plugin_id}\0{external_id}").as_bytes())
        .to_hex()
        .to_string();
    digest[..26].to_string()
}

/// A source call that failed, as a list reports it beside what the other sources returned.
/// The message is plain words that name the source by its manifest name, so every client
/// can show it as it is (D163); the plugin's own words stay when it gave a reason.
pub(crate) fn call_failure(
    source: &crate::plugins::registry::PluginInfo,
    code: &str,
    error: PluginCallError,
) -> SearchFailure {
    let name = &source.name;
    let message = match &error {
        PluginCallError::Plugin { message, .. } => format!("{name} could not answer: {message}"),
        PluginCallError::Timeout { .. } => format!("{name} did not answer in time."),
        PluginCallError::Unavailable { .. } | PluginCallError::ProcessExited { .. } => {
            format!("{name} is not running on this core right now.")
        }
        PluginCallError::Protocol { .. } => {
            format!("{name} sent an answer this core cannot read.")
        }
        PluginCallError::CapabilityUnavailable { .. } => format!("{name} cannot do this."),
    };
    let retryable = matches!(
        error,
        PluginCallError::Unavailable { .. }
            | PluginCallError::ProcessExited { .. }
            | PluginCallError::Timeout { .. }
            | PluginCallError::Plugin {
                retryable: true,
                ..
            }
    );
    SearchFailure {
        plugin_id: source.id.clone(),
        code: code.into(),
        message,
        retryable,
    }
}

/// A source whose manifest requires configuration and that has none for this account on
/// this core. A list reports it in plain words, without asking the source, so a client can
/// say what is wrong rather than show the plugin's own refusal (D163).
pub(crate) fn not_configured(source: &crate::plugins::registry::PluginInfo) -> SearchFailure {
    SearchFailure {
        plugin_id: source.id.clone(),
        code: NOT_CONFIGURED.into(),
        message: format!("{} isn't set up on this core.", source.name),
        retryable: false,
    }
}

/// The failure code of [`not_configured`].
pub const NOT_CONFIGURED: &str = "plugin.notConfigured";
