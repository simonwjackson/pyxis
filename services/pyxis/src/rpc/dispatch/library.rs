//! Library operations: albums, tracks, shelves, bookmarks and playlists.

use super::*;
use crate::rpc::contract::{
    AlbumCommandRequest, AlbumsQueryRequest, BookmarkCommandRequest, LibraryAlbumAddRequest,
    PlaylistCreateRequest, PlaylistTracksAddRequest, ShelfAlbumsListRequest, ShelfRemoveRequest,
    ShelfSaveRequest, TracksGetRequest,
};

/// `library.albums.snapshot`.
pub(super) fn library_albums_snapshot(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    match auth {
        Some(auth) => conflicts::snapshot(state, &auth),
        None => auth_required(),
    }
}

/// `library.album.add`.
pub(super) fn library_album_add(
    state: &AppState,
    auth: Option<AuthContext>,
    request: LibraryAlbumAddRequest,
) -> RpcResponse {
    {
        let Some(auth) = auth else {
            return auth_required();
        };
        let input = AlbumInput {
            title: request.title,
            artist: request.artist,
            year: request.year,
            artwork_url: request.artwork_url,
            source_reference: request.source_reference.map(|reference| SourceReference {
                plugin_id: reference.plugin_id,
                external_id: reference.external_id,
            }),
            tracks: request
                .tracks
                .into_iter()
                .map(|track| TrackInput {
                    id: track.id,
                    title: track.title,
                    artist: track.artist,
                    duration_ms: track.duration_ms,
                    track_number: track.track_number,
                })
                .collect(),
        };
        match state.library.add_album_with_context(
            &auth.account_id,
            input,
            auth.principal_id(),
            request.entry_context.map(|ctx| {
                (
                    ctx,
                    match &auth.principal {
                        Principal::Device { id } => Some(id.as_str()),
                        Principal::ApiToken { .. } => None,
                    },
                )
            }),
        ) {
            Ok(album) => match library_album(state, &auth, album) {
                Ok(album) => {
                    publish_album(state, &auth, &album);
                    RpcResponse::LibraryAlbumAdd(AlbumAddOutcome::Ready(album))
                }
                Err(failure) => RpcResponse::LibraryAlbumAdd(AlbumAddOutcome::Unavailable(failure)),
            },
            Err(LibraryError::InvalidAlbum) => {
                RpcResponse::LibraryAlbumAdd(AlbumAddOutcome::Invalid(RpcFailure::permanent(
                    "library.invalidAlbum",
                    "album title and artist are required",
                )))
            }
            Err(error) => {
                RpcResponse::LibraryAlbumAdd(AlbumAddOutcome::Unavailable(library_failure(error)))
            }
        }
    }
}

/// `library.tracks.get`.
pub(super) fn library_tracks_get(
    state: &AppState,
    auth: Option<AuthContext>,
    request: TracksGetRequest,
) -> RpcResponse {
    use crate::rpc::contract::TracksGetOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryTracksGet(
        match state
            .library
            .track_metadata(&auth.account_id, &request.track_ids)
        {
            Ok(result) => TracksGetOutcome::Ready(result),
            Err(LibraryError::TooManyTracks) => TracksGetOutcome::Invalid(RpcFailure::permanent(
                "library.tooManyTracks",
                "trackIds exceeds 200 entries",
            )),
            Err(error) => TracksGetOutcome::Unavailable(library_failure(error)),
        },
    )
}

/// `library.albums.query`.
pub(super) fn library_albums_query(
    state: &AppState,
    auth: Option<AuthContext>,
    request: AlbumsQueryRequest,
) -> RpcResponse {
    use crate::rpc::contract::AlbumsQueryOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryAlbumsQuery(
        match state
            .library
            .query_albums(&state.album_cursors, &auth.account_id, request)
        {
            Ok(page) => match library_album_page(state, &auth, page) {
                Ok(page) => AlbumsQueryOutcome::Ready(page),
                Err(failure) => AlbumsQueryOutcome::Unavailable(failure),
            },
            Err(LibraryError::InvalidQuery(message)) => {
                AlbumsQueryOutcome::Invalid(RpcFailure::permanent("library.invalidQuery", message))
            }
            Err(error) => AlbumsQueryOutcome::Unavailable(library_failure(error)),
        },
    )
}

/// `library.shelf.save`.
pub(super) fn library_shelf_save(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ShelfSaveRequest,
) -> RpcResponse {
    use crate::rpc::contract::ShelfSaveOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryShelfSave(
        match state
            .library
            .save_shelf(&auth.account_id, request, auth.principal_id())
        {
            Ok(shelf) => ShelfSaveOutcome::Ready(shelf),
            Err(LibraryError::InvalidShelf(message)) => {
                ShelfSaveOutcome::Invalid(RpcFailure::permanent("library.invalidShelf", message))
            }
            Err(LibraryError::UnknownShelf) => ShelfSaveOutcome::Unknown,
            Err(LibraryError::ShelfConflict(revision)) => ShelfSaveOutcome::Conflict(revision),
            Err(error) => ShelfSaveOutcome::Unavailable(library_failure(error)),
        },
    )
}

/// `library.shelf.remove`.
pub(super) fn library_shelf_remove(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ShelfRemoveRequest,
) -> RpcResponse {
    use crate::rpc::contract::ShelfRemoveOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryShelfRemove(
        match state.library.remove_shelf(
            &auth.account_id,
            &request.shelf_id,
            request.expected_revision,
        ) {
            Ok(()) => ShelfRemoveOutcome::Removed,
            Err(LibraryError::UnknownShelf) => ShelfRemoveOutcome::Unknown,
            Err(LibraryError::ShelfConflict(revision)) => ShelfRemoveOutcome::Conflict(revision),
            Err(error) => ShelfRemoveOutcome::Unavailable(library_failure(error)),
        },
    )
}

/// `library.shelves.list`.
pub(super) fn library_shelves_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    use crate::rpc::contract::ShelvesListOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryShelvesList(match state.library.list_shelves(&auth.account_id) {
        Ok(shelves) => ShelvesListOutcome::Ready(shelves),
        Err(error) => ShelvesListOutcome::Unavailable(library_failure(error)),
    })
}

/// `library.shelf.albums.list`.
pub(super) fn library_shelf_albums_list(
    state: &AppState,
    auth: Option<AuthContext>,
    request: ShelfAlbumsListRequest,
) -> RpcResponse {
    use crate::rpc::contract::ShelfAlbumsListOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    RpcResponse::LibraryShelfAlbumsList(
        match state
            .library
            .shelf_albums(&state.album_cursors, &auth.account_id, request)
        {
            Ok(page) => match library_album_page(state, &auth, page) {
                Ok(page) => ShelfAlbumsListOutcome::Ready(page),
                Err(failure) => ShelfAlbumsListOutcome::Unavailable(failure),
            },
            Err(LibraryError::InvalidQuery(message)) => ShelfAlbumsListOutcome::Invalid(
                RpcFailure::permanent("library.invalidQuery", message),
            ),
            Err(LibraryError::UnknownShelf) => ShelfAlbumsListOutcome::Unknown,
            Err(error) => ShelfAlbumsListOutcome::Unavailable(library_failure(error)),
        },
    )
}

/// `library.albums.list`.
pub(super) fn library_albums_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.library.list_albums(&auth.account_id) {
        Ok(albums) => RpcResponse::LibraryAlbumsList(match library_albums(state, &auth, albums) {
            Ok(albums) => AlbumListOutcome::Ready(albums),
            Err(failure) => AlbumListOutcome::Unavailable(failure),
        }),
        Err(error) => {
            RpcResponse::LibraryAlbumsList(AlbumListOutcome::Unavailable(library_failure(error)))
        }
    }
}

/// `library.album.command.run`.
pub(super) fn library_album_command_run(
    state: &AppState,
    auth: Option<AuthContext>,
    request: AlbumCommandRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match request.command {
        RpcAlbumCommand::TagsSet(command) => {
            let outcome = match state.library.set_tags(&auth.account_id, &request.album_id, command.tags, auth.principal_id()) {
                Ok(Some(album)) => applied_album(state, &auth, album),
                Ok(None) => AlbumCommandOutcome::Unknown,
                Err(LibraryError::InvalidTags) => AlbumCommandOutcome::Unavailable(RpcFailure::permanent("library.invalidTags", "tags must contain at most 64 nonempty labels of at most 64 characters without control characters")),
                Err(error) => AlbumCommandOutcome::Unavailable(library_failure(error)),
            };
            RpcResponse::LibraryAlbumCommandRun(outcome)
        }

        RpcAlbumCommand::ArtworkRefresh(_) => {
            let reference = match state
                .library
                .source_reference(&auth.account_id, &request.album_id)
            {
                Ok(Some(reference)) => reference,
                Ok(None) => {
                    return RpcResponse::LibraryAlbumCommandRun(AlbumCommandOutcome::Unknown);
                }
                Err(error) => {
                    return RpcResponse::LibraryAlbumCommandRun(AlbumCommandOutcome::Unavailable(
                        library_failure(error),
                    ));
                }
            };
            let source =
                match state
                    .sources
                    .get_album(&auth, &reference.plugin_id, &reference.external_id)
                {
                    Ok(source) => source,
                    Err(error) => {
                        return RpcResponse::LibraryAlbumCommandRun(
                            AlbumCommandOutcome::Unavailable(source_album_failure(error)),
                        );
                    }
                };
            let input = AlbumInput {
                title: source.title,
                artist: source.artist,
                year: source.year,
                artwork_url: source.artwork_url,
                source_reference: Some(reference),
                tracks: source
                    .tracks
                    .into_iter()
                    .map(|track| TrackInput {
                        id: Some(track.id),
                        title: track.title,
                        artist: track.artist,
                        duration_ms: track.duration_ms,
                        track_number: track.track_number,
                    })
                    .collect(),
            };
            match state.library.refresh_artwork(
                &auth.account_id,
                &request.album_id,
                input,
                auth.principal_id(),
            ) {
                Ok(Some(album)) => {
                    RpcResponse::LibraryAlbumCommandRun(applied_album(state, &auth, album))
                }
                Ok(None) => RpcResponse::LibraryAlbumCommandRun(AlbumCommandOutcome::Unknown),
                Err(error) => RpcResponse::LibraryAlbumCommandRun(
                    AlbumCommandOutcome::Unavailable(library_failure(error)),
                ),
            }
        }
        RpcAlbumCommand::Remove(_) => {
            match state
                .library
                .remove_album(&auth.account_id, &request.album_id)
            {
                Ok(true) => {
                    state.realtime.publish(
                        &auth.account_id,
                        RpcRealtimeTopic::Library,
                        RpcRealtimeState::LibraryAlbumRemoved(RpcRealtimeRemoval {
                            id: request.album_id.clone(),
                        }),
                    );
                    RpcResponse::LibraryAlbumCommandRun(AlbumCommandOutcome::Removed)
                }
                Ok(false) => RpcResponse::LibraryAlbumCommandRun(AlbumCommandOutcome::Unknown),
                Err(error) => RpcResponse::LibraryAlbumCommandRun(
                    AlbumCommandOutcome::Unavailable(library_failure(error)),
                ),
            }
        }
    }
}

/// `library.bookmarks.list`.
pub(super) fn library_bookmarks_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.library.list_bookmarks(&auth.account_id) {
        Ok(bookmarks) => RpcResponse::LibraryBookmarksList(BookmarkListOutcome::Ready(
            bookmarks.into_iter().map(rpc_bookmark).collect(),
        )),
        Err(error) => RpcResponse::LibraryBookmarksList(BookmarkListOutcome::Unavailable(
            library_failure(error),
        )),
    }
}

/// `library.bookmark.command.run`.
pub(super) fn library_bookmark_command_run(
    state: &AppState,
    auth: Option<AuthContext>,
    request: BookmarkCommandRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match request.command {
        RpcBookmarkCommand::Add(_) => match state.library.add_bookmark(
            &auth.account_id,
            &request.track_id,
            auth.principal_id(),
        ) {
            Ok(bookmark) => RpcResponse::LibraryBookmarkCommandRun(BookmarkCommandOutcome::Added(
                rpc_bookmark(bookmark),
            )),
            Err(error) => RpcResponse::LibraryBookmarkCommandRun(
                BookmarkCommandOutcome::Unavailable(library_failure(error)),
            ),
        },
        RpcBookmarkCommand::Remove(_) => {
            match state
                .library
                .remove_bookmark(&auth.account_id, &request.track_id)
            {
                Ok(true) => RpcResponse::LibraryBookmarkCommandRun(BookmarkCommandOutcome::Removed),
                Ok(false) => {
                    RpcResponse::LibraryBookmarkCommandRun(BookmarkCommandOutcome::Unknown)
                }
                Err(error) => RpcResponse::LibraryBookmarkCommandRun(
                    BookmarkCommandOutcome::Unavailable(library_failure(error)),
                ),
            }
        }
    }
}

/// `library.playlist.tracks.add`.
pub(super) fn library_playlist_tracks_add(
    state: &AppState,
    auth: Option<AuthContext>,
    request: PlaylistTracksAddRequest,
) -> RpcResponse {
    use crate::rpc::contract::PlaylistTracksAddOutcome;
    let Some(auth) = auth else {
        return auth_required();
    };
    let outcome = match state.library.add_playlist_tracks(
        &auth.account_id,
        &request.playlist_id,
        request.track_ids,
        &request.command_id,
        auth.principal_id(),
    ) {
        Ok(Some(playlist)) => PlaylistTracksAddOutcome::Applied(rpc_playlist(playlist)),
        Ok(None) => PlaylistTracksAddOutcome::UnknownPlaylist,
        Err(LibraryError::InvalidPlaylistCommand(message)) => PlaylistTracksAddOutcome::Rejected(
            RpcFailure::permanent("library.invalidPlaylistCommand", message),
        ),
        Err(LibraryError::PlaylistCommandConflict) => {
            PlaylistTracksAddOutcome::Rejected(RpcFailure::permanent(
                "library.commandIdConflict",
                "commandId was already used for different playlist content",
            ))
        }
        Err(error) => PlaylistTracksAddOutcome::Unavailable(library_failure(error)),
    };
    RpcResponse::LibraryPlaylistTracksAdd(outcome)
}

/// `library.playlist.create`.
pub(super) fn library_playlist_create(
    state: &AppState,
    auth: Option<AuthContext>,
    request: PlaylistCreateRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.library.create_playlist(
        &auth.account_id,
        PlaylistInput {
            title: request.title,
            track_ids: request.track_ids,
        },
        auth.principal_id(),
    ) {
        Ok(playlist) => {
            RpcResponse::LibraryPlaylistCreate(PlaylistCreateOutcome::Ready(rpc_playlist(playlist)))
        }
        Err(error) => RpcResponse::LibraryPlaylistCreate(PlaylistCreateOutcome::Unavailable(
            library_failure(error),
        )),
    }
}

/// `library.playlists.list`.
pub(super) fn library_playlists_list(
    state: &AppState,
    auth: Option<AuthContext>,
    _request: EmptyRequest,
) -> RpcResponse {
    let Some(auth) = auth else {
        return auth_required();
    };
    match state.library.list_playlists(&auth.account_id) {
        Ok(playlists) => RpcResponse::LibraryPlaylistsList(PlaylistListOutcome::Ready(
            playlists.into_iter().map(rpc_playlist).collect(),
        )),
        Err(error) => RpcResponse::LibraryPlaylistsList(PlaylistListOutcome::Unavailable(
            library_failure(error),
        )),
    }
}

/// Album changes that projection committed from a peer, published as a local write of
/// the same album publishes them, to the subscribers of that local account (D91).
pub struct RealtimeLibraryEvents(pub AppState);

impl crate::federation::library_domain::LibraryEvents for RealtimeLibraryEvents {
    fn album_changed(&self, account: &crate::db::store::AccountId, album_id: &str) {
        let state = &self.0;
        let album = match state.library.get_album(account, album_id) {
            Ok(Some(album)) => album,
            Ok(None) => return,
            Err(error) => return tracing::warn!(%album_id, %error, "projected album not published"),
        };
        match account_albums(state, account, vec![album]) {
            Ok(mut albums) => state.realtime.publish(
                account,
                RpcRealtimeTopic::Library,
                RpcRealtimeState::LibraryAlbumState(albums.remove(0)),
            ),
            Err(failure) => {
                tracing::warn!(%album_id, ?failure, "projected album not published")
            }
        }
    }

    fn album_removed(&self, account: &crate::db::store::AccountId, album_id: &str) {
        self.0.realtime.publish(
            account,
            RpcRealtimeTopic::Library,
            RpcRealtimeState::LibraryAlbumRemoved(RpcRealtimeRemoval {
                id: album_id.to_string(),
            }),
        );
    }
}

pub(super) fn publish_album(state: &AppState, auth: &AuthContext, album: &RpcLibraryAlbum) {
    state.realtime.publish(
        &auth.account_id,
        RpcRealtimeTopic::Library,
        RpcRealtimeState::LibraryAlbumState(album.clone()),
    );
}

/// Builds wire albums with every track's playable format, read in one pass.
///
/// A write has already happened when this runs after one. Album add, tag set and artwork
/// refresh are idempotent, so a retryable failure here is safe for a client to retry.
pub(super) fn library_albums(
    state: &AppState,
    auth: &AuthContext,
    albums: Vec<Album>,
) -> Result<Vec<RpcLibraryAlbum>, RpcFailure> {
    account_albums(state, &auth.account_id, albums)
}

fn account_albums(
    state: &AppState,
    account: &crate::db::store::AccountId,
    albums: Vec<Album>,
) -> Result<Vec<RpcLibraryAlbum>, RpcFailure> {
    let formats = TrackFormats::read(
        &state.media,
        &state.plugins,
        account,
        albums
            .iter()
            .flat_map(|album| album.tracks.iter().map(|track| track.id.as_str())),
    )
    .map_err(|error| RpcFailure::retryable("media.unavailable", error.to_string()))?;
    Ok(albums
        .into_iter()
        .map(|album| rpc_album(album, &formats))
        .collect())
}

pub(super) fn library_album(
    state: &AppState,
    auth: &AuthContext,
    album: Album,
) -> Result<RpcLibraryAlbum, RpcFailure> {
    let mut albums = library_albums(state, auth, vec![album])?;
    Ok(albums.remove(0))
}

pub(super) fn library_album_page(
    state: &AppState,
    auth: &AuthContext,
    page: crate::library::AlbumPage,
) -> Result<crate::rpc::contract::RpcAlbumPage, RpcFailure> {
    Ok(crate::rpc::contract::RpcAlbumPage {
        albums: library_albums(state, auth, page.albums)?,
        cursor: page.cursor,
    })
}

pub(super) fn applied_album(
    state: &AppState,
    auth: &AuthContext,
    album: Album,
) -> AlbumCommandOutcome {
    match library_album(state, auth, album) {
        Ok(album) => {
            publish_album(state, auth, &album);
            AlbumCommandOutcome::Applied(album)
        }
        Err(failure) => AlbumCommandOutcome::Unavailable(failure),
    }
}

pub(super) fn rpc_album(album: Album, formats: &TrackFormats) -> RpcLibraryAlbum {
    RpcLibraryAlbum {
        tags: album.tags,
        id: album.id,
        title: album.title,
        artist: album.artist,
        year: album.year,
        artwork_url: album.artwork_url,

        added_at: album.added_at,
        revision: u32::try_from(album.revision).unwrap_or(u32::MAX),
        tracks: album
            .tracks
            .into_iter()
            .map(|track| RpcLibraryTrack {
                playable_format: formats.of(&track.id),
                id: track.id,
                title: track.title,
                artist: track.artist,
                duration_ms: track.duration_ms,
                track_number: track.track_number,
                artwork_url: track.artwork_url,
                revision: u32::try_from(track.revision).unwrap_or(u32::MAX),
            })
            .collect(),
    }
}

pub(super) fn rpc_bookmark(bookmark: Bookmark) -> RpcBookmark {
    RpcBookmark {
        id: bookmark.id,
        track_id: bookmark.track_id,
        created_at: bookmark.created_at,
    }
}

pub(crate) fn rpc_playlist(playlist: Playlist) -> RpcPlaylist {
    RpcPlaylist {
        id: playlist.id,
        title: playlist.title,
        track_ids: playlist.track_ids,
        revision: u32::try_from(playlist.revision).unwrap_or(u32::MAX),
    }
}
