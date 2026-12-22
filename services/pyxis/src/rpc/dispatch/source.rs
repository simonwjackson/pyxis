//! Source reads through plugins: search, albums, artists, tracks, lyrics and stations.

use super::*;
use crate::rpc::contract::{
    SourceAlbumGetRequest, SourceAlbumSearchRequest, SourceEntityPageRequest, SourceEntityRequest,
    SourceSearchRequest, SourceStationCreateRequest, SourceStationNextRequest,
    SourceStationSearchRequest, SourceSuggestRequest, TrackDetailsRequest,
};

/// `source.artist.discography`.
pub(super) fn source_artist_discography(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceEntityPageRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceArtistDiscography(state.sources.read_page(
        &auth,
        &request.plugin_id,
        "artist.discography",
        serde_json::json!({"externalId":request.external_id}),
        crate::source_catalog::ReadWindow::Page {
            cursor: request.cursor.as_deref(),
            limit: request.limit,
        },
    ))
}

/// `source.playlist.tracks`.
pub(super) fn source_playlist_tracks(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceEntityPageRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourcePlaylistTracks(state.sources.track_read(
        &auth,
        &request.plugin_id,
        "playlist.tracks",
        serde_json::json!({"externalId":request.external_id}),
        crate::source_catalog::ReadWindow::Page {
            cursor: request.cursor.as_deref(),
            limit: request.limit,
        },
    ))
}

/// `source.track.related`.
pub(super) fn source_track_related(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceEntityPageRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceTrackRelated(state.sources.track_read(
        &auth,
        &request.plugin_id,
        "track.related",
        serde_json::json!({"externalId":request.external_id}),
        crate::source_catalog::ReadWindow::Page {
            cursor: request.cursor.as_deref(),
            limit: request.limit,
        },
    ))
}

/// `source.track.details`.
pub(super) fn source_track_details(
    state: &AppState,
    auth: Option<AuthContext>,
    request: TrackDetailsRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    if request.external_ids.is_empty()
        || request.external_ids.len() > 50
        || request
            .external_ids
            .iter()
            .any(|id| !crate::source_catalog::valid_text(id))
    {
        return RpcResponse::SourceTrackDetails(crate::rpc::contract::SourceReadOutcome::Invalid(
            RpcFailure::permanent("source.invalidIds", "expected 1 to 50 recording ids"),
        ));
    }
    RpcResponse::SourceTrackDetails(state.sources.track_read(
        &auth,
        &request.plugin_id,
        "track.details",
        serde_json::json!({"externalIds":request.external_ids}),
        crate::source_catalog::ReadWindow::Batch(request.external_ids.len() as u32),
    ))
}

/// `source.track.lyrics`.
pub(super) fn source_track_lyrics(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceEntityRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceTrackLyrics(state.sources.read(
        &auth,
        &request.plugin_id,
        "track.lyrics",
        serde_json::json!({"externalId":request.external_id}),
    ))
}

/// `source.track.credits`.
pub(super) fn source_track_credits(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceEntityRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceTrackCredits(state.sources.read(
        &auth,
        &request.plugin_id,
        "track.credits",
        serde_json::json!({"externalId":request.external_id}),
    ))
}

/// `source.search.suggest`.
pub(super) fn source_search_suggest(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceSuggestRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceSearchSuggest(state.sources.read_page(
        &auth,
        &request.plugin_id,
        "search.suggest",
        serde_json::json!({"query":request.query}),
        crate::source_catalog::ReadWindow::Page {
            cursor: request.cursor.as_deref(),
            limit: request.limit,
        },
    ))
}

/// `source.search.run`.
pub(super) fn source_search_run(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceSearchRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let query = request.query.trim();
    if query.is_empty() && request.page.is_none() {
        return RpcResponse::SourceSearchRun(SourceSearchOutcome::Unavailable(
            RpcFailure::permanent("source.invalidQuery", "search query cannot be empty"),
        ));
    }
    let limit = request.limit.unwrap_or(10).clamp(1, 50);
    let deadline = request.deadline_ms.unwrap_or(12_000).clamp(1_000, 60_000);
    match state
        .sources
        .search(
            &auth,
            query,
            limit,
            request.exact_match.unwrap_or(false),
            request.page.as_ref(),
            std::time::Duration::from_millis(deadline.into()),
            crate::rpc::abandon::current(),
        )
        .and_then(|outcome| {
            let ids = match &outcome {
                SearchOutcome::Ready { tracks, .. } => tracks.as_slice(),
                _ => &[],
            };
            let formats = search_track_formats(state, &auth, ids)?;
            Ok((outcome, formats))
        }) {
        Ok((SearchOutcome::InvalidCursor, _)) => {
            RpcResponse::SourceSearchRun(SourceSearchOutcome::Invalid(RpcFailure::permanent(
                "source.invalidCursor",
                "invalid search cursor",
            )))
        }
        Ok((SearchOutcome::NoSources, _)) => {
            RpcResponse::SourceSearchRun(SourceSearchOutcome::NoSources)
        }
        Ok((
            SearchOutcome::Ready {
                tracks,
                albums,
                artists,
                playlists,
                pages,
                failures,
            },
            formats,
        )) => RpcResponse::SourceSearchRun(SourceSearchOutcome::Ready(RpcSourceSearchResult {
            playlists,
            pages: (!pages.is_empty()).then_some(pages),
            tracks: tracks
                .into_iter()
                .map(|track| rpc_search_track(track, &formats))
                .collect(),
            albums: albums
                .into_iter()
                .map(|album| RpcSourceAlbumSummary {
                    external_id: album.external_id,
                    title: album.title,
                    artist: album.artist,
                    year: album.year,
                    release_type: album.release_type,
                    artwork_url: album.artwork_url,
                    source_plugin_id: album.source_plugin_id,
                })
                .collect(),
            artists: artists
                .into_iter()
                .map(|artist| RpcSourceArtistSummary {
                    external_id: artist.external_id,
                    name: artist.name,
                    artwork_url: artist.artwork_url,
                    source_plugin_id: artist.source_plugin_id,
                })
                .collect(),
            failures: failures.into_iter().map(rpc_source_failure).collect(),
        })),
        Err(error) => RpcResponse::SourceSearchRun(SourceSearchOutcome::Unavailable(
            RpcFailure::retryable("source.unavailable", error.to_string()),
        )),
    }
}

/// `source.album.search`.
pub(super) fn source_album_search(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceAlbumSearchRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .sources
        .search_albums(&auth, &request.plugin_id, &request.query)
    {
        Ok(albums) => RpcResponse::SourceAlbumSearch(SourceAlbumSearchOutcome::Ready(
            albums
                .into_iter()
                .map(|album| RpcSourceAlbumSummary {
                    external_id: album.external_id,
                    title: album.title,
                    artist: album.artist,
                    year: album.year,
                    release_type: album.release_type,
                    artwork_url: album.artwork_url,
                    source_plugin_id: album.source_plugin_id,
                })
                .collect(),
        )),
        Err(error) => RpcResponse::SourceAlbumSearch(SourceAlbumSearchOutcome::Unavailable(
            source_album_failure(error),
        )),
    }
}

/// `source.album.get`.
pub(super) fn source_album_get(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceAlbumGetRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .sources
        .get_album(&auth, &request.plugin_id, &request.external_id)
        .and_then(|album| {
            let formats = search_track_formats(state, &auth, &album.tracks)?;
            Ok((album, formats))
        }) {
        Ok((album, formats)) => {
            RpcResponse::SourceAlbumGet(SourceAlbumGetOutcome::Ready(RpcSourceAlbum {
                external_id: album.external_id,
                title: album.title,
                artist: album.artist,
                year: album.year,
                release_type: album.release_type,
                artwork_url: album.artwork_url,
                source_plugin_id: album.source_plugin_id,
                tracks: album
                    .tracks
                    .into_iter()
                    .map(|track| rpc_search_track(track, &formats))
                    .collect(),
            }))
        }
        Err(error) => RpcResponse::SourceAlbumGet(SourceAlbumGetOutcome::Unavailable(
            source_album_failure(error),
        )),
    }
}

/// `source.station.list`.
pub(super) fn source_station_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::SourceStationList(station_list_outcome(state.stations.list(&auth)))
}

/// `source.station.search`.
pub(super) fn source_station_search(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceStationSearchRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    let limit = request.limit.unwrap_or(20).clamp(1, 50);
    RpcResponse::SourceStationSearch(station_list_outcome(state.stations.search(
        &auth,
        &request.query,
        limit,
    )))
}

/// `source.station.create`.
pub(super) fn source_station_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceStationCreateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.stations.create(
        &auth,
        &request.plugin_id,
        request.seed.kind,
        &request.seed.external_id,
        request.seed.mode,
    ) {
        Ok(StationCreateOutcome::Ready(station)) => RpcResponse::SourceStationCreate(
            SourceStationCreateOutcome::Ready(rpc_station(station)),
        ),
        Ok(StationCreateOutcome::UnsupportedSeed) => {
            RpcResponse::SourceStationCreate(SourceStationCreateOutcome::UnsupportedSeed)
        }
        Err(error) => RpcResponse::SourceStationCreate(SourceStationCreateOutcome::Unavailable(
            source_station_failure(error),
        )),
    }
}

/// `source.station.next`.
pub(super) fn source_station_next(
    state: &AppState,
    auth: Option<AuthContext>,
    request: SourceStationNextRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state
        .stations
        .next(
            &auth,
            &request.plugin_id,
            &request.station_id,
            request.cursor.as_deref(),
            request.limit,
        )
        .and_then(|outcome| {
            let ids = match &outcome {
                StationNextOutcome::Ready(batch) => batch.tracks.as_slice(),
                StationNextOutcome::UnknownStation => &[],
            };
            let formats = search_track_formats(state, &auth, ids)?;
            Ok((outcome, formats))
        }) {
        Ok((StationNextOutcome::Ready(batch), formats)) => {
            RpcResponse::SourceStationNext(SourceStationNextOutcome::Ready(RpcStationBatch {
                tracks: batch
                    .tracks
                    .into_iter()
                    .map(|track| rpc_search_track(track, &formats))
                    .collect(),
                cursor: batch.cursor,
                exhausted: batch.exhausted,
            }))
        }
        Ok((StationNextOutcome::UnknownStation, _)) => {
            RpcResponse::SourceStationNext(SourceStationNextOutcome::UnknownStation)
        }
        Err(error) => RpcResponse::SourceStationNext(SourceStationNextOutcome::Unavailable(
            source_station_failure(error),
        )),
    }
}

pub(super) fn rpc_source_failure(
    failure: crate::source_catalog::SearchFailure,
) -> RpcSourceFailure {
    RpcSourceFailure {
        plugin_id: failure.plugin_id,
        failure: RpcFailure {
            code: failure.code,
            message: failure.message,
            retryable: failure.retryable,
        },
    }
}

pub(crate) fn rpc_station(station: crate::stations::Station) -> RpcStation {
    RpcStation {
        external_id: station.external_id,
        name: station.name,
        artwork_url: station.artwork_url,
        source_plugin_id: station.source_plugin_id,
    }
}

/// Reads the playable formats of source tracks that a source call just registered.
pub(super) fn search_track_formats(
    state: &AppState,
    auth: &AuthContext,
    tracks: &[crate::source_catalog::SearchTrack],
) -> Result<TrackFormats, crate::source_catalog::SourceCatalogError> {
    Ok(TrackFormats::read(
        &state.media,
        &state.plugins,
        &auth.account_id,
        tracks.iter().map(|track| track.id.as_str()),
    )?)
}

pub(crate) fn rpc_search_track(
    track: crate::source_catalog::SearchTrack,
    formats: &TrackFormats,
) -> RpcSearchTrack {
    RpcSearchTrack {
        playable_format: formats.of(&track.id),
        id: track.id,
        external_id: track.external_id,
        title: track.title,
        artist: track.artist,
        album: track.album,
        album_external_id: track.album_external_id,
        duration_ms: track.duration_ms,
        track_number: track.track_number,
        artwork_url: track.artwork_url,
        source_plugin_id: track.source_plugin_id,
    }
}

pub(super) fn station_list_outcome(
    result: Result<StationListOutcome, crate::source_catalog::SourceCatalogError>,
) -> SourceStationListOutcome {
    match result {
        Ok(StationListOutcome::NoSources) => SourceStationListOutcome::NoSources,
        Ok(StationListOutcome::Ready { stations, failures }) => {
            SourceStationListOutcome::Ready(RpcStationListResult {
                stations: stations.into_iter().map(rpc_station).collect(),
                failures: failures.into_iter().map(rpc_source_failure).collect(),
            })
        }
        Err(error) => SourceStationListOutcome::Unavailable(source_station_failure(error)),
    }
}

pub(super) fn source_album_failure(error: crate::source_catalog::SourceCatalogError) -> RpcFailure {
    source_failure("album", error)
}

pub(super) fn source_station_failure(
    error: crate::source_catalog::SourceCatalogError,
) -> RpcFailure {
    source_failure("station", error)
}

/// Builds a source failure code for one subject, so a station error never claims to be an
/// album error. A client routes on the code, and a wrong subject sends it to the wrong
/// recovery path.
pub(crate) fn source_failure(
    subject: &str,
    error: crate::source_catalog::SourceCatalogError,
) -> RpcFailure {
    use crate::db::store::StoreError;
    use crate::plugin_credentials::CredentialError;
    use crate::plugins::host::PluginCallError;
    use crate::source_catalog::SourceCatalogError;

    let unavailable = format!("source.{subject}Unavailable");
    let invalid_output = format!("source.{subject}InvalidOutput");
    let media_unavailable = format!("source.{subject}MediaUnavailable");
    let credentials_invalid = format!("source.{subject}CredentialsInvalid");
    let credentials_unavailable = format!("source.{subject}CredentialsUnavailable");

    match error {
        SourceCatalogError::Plugin(plugin_error) => match plugin_error {
            PluginCallError::Unavailable { ref reason, .. }
                if reason == "plugin is not installed" =>
            {
                RpcFailure::permanent(unavailable, plugin_error.to_string())
            }
            PluginCallError::Unavailable { .. }
            | PluginCallError::ProcessExited { .. }
            | PluginCallError::Timeout { .. }
            | PluginCallError::Plugin {
                retryable: true, ..
            } => RpcFailure::retryable(unavailable, plugin_error.to_string()),
            PluginCallError::CapabilityUnavailable { .. }
            | PluginCallError::Protocol { .. }
            | PluginCallError::Plugin {
                retryable: false, ..
            } => RpcFailure::permanent(unavailable, plugin_error.to_string()),
        },
        SourceCatalogError::CursorSeal(error) => {
            RpcFailure::permanent(unavailable, error.to_string())
        }
        SourceCatalogError::InvalidOutput(message) => {
            RpcFailure::permanent(invalid_output, message)
        }
        SourceCatalogError::Media(error) => {
            RpcFailure::retryable(media_unavailable, error.to_string())
        }
        SourceCatalogError::Credentials(error) => match error {
            CredentialError::Store(StoreError::Decode { .. } | StoreError::NotAnObject { .. }) => {
                RpcFailure::permanent(credentials_invalid, error.to_string())
            }
            CredentialError::Store(StoreError::Engine(_)) | CredentialError::Io(_) => {
                RpcFailure::retryable(credentials_unavailable, error.to_string())
            }
            CredentialError::InvalidKey
            | CredentialError::Encode(_)
            | CredentialError::Encrypt
            | CredentialError::Decrypt
            | CredentialError::InvalidEncoding => {
                RpcFailure::permanent(credentials_invalid, error.to_string())
            }
        },
    }
}
