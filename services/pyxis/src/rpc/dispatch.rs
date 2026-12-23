//! Operation dispatch.
//!
//! Transport parsing and authorization end before this module begins. A dispatcher
//! receives a valid request plus its account context and always returns the matching
//! operation tag. Domain failures become operation outcomes rather than framework errors.

mod conflicts;
mod cores;
mod devices;
mod formats;
mod peer_sessions;
pub use library::RealtimeLibraryEvents;
pub use peer_sessions::RealtimeSessionEvents;
mod account;
mod failures;
mod library;
mod listen;
mod matching;
mod output;
mod plugin;
mod session;
mod sleep;
mod source;
pub(crate) use formats::TrackFormats;
pub use sleep::SleepLane;
// Every operation module and the older helpers name their shared helpers through `super`.
use account::*;
pub(crate) use failures::session_failure;
use failures::*;
use library::*;
#[cfg(test)]
pub(crate) use output::reconcile_output_scan;
use output::*;
pub(crate) use output::{checked_output_command, reconcile_all_output_sessions};
use session::*;
pub(crate) use session::{directive, publish_session, rpc_session};
use source::*;
pub(crate) use source::{rpc_search_track, source_failure};

use super::contract::{JournalEvent, ListenEventInput};
use crate::accounts::{
    Account, AccountError, ApiTokenGrant, AuthContext, AuthGrant, ClaimOutcome, PairOutcome,
    Principal,
};
use crate::api::AppState;
use crate::library::{
    Album, AlbumInput, Bookmark, LibraryError, Playlist, PlaylistInput, SourceReference, TrackInput,
};
use crate::listen::ListenError;
use crate::matching::{Decision, MatchItem, OverrideDecision};
use crate::output_catalog::{OutputError, OutputTopology};
use crate::rpc::contract::{
    AccountCreateOutcome, AccountListOutcome, AlbumAddOutcome, AlbumCommandOutcome,
    AlbumListOutcome, ApiTokenCreateOutcome, BookmarkCommandOutcome, BookmarkListOutcome,
    CommandOutcome, DeviceClaimOutcome, DevicePairOutcome, EmptyRequest, ListenAppendOutcome,
    ListenHistoryOutcome, MatchingEvaluateOutcome, OutputGroupSetOutcome,
    OutputSessionCreateOutcome, OutputTargetsListOutcome, PairingCreateOutcome,
    PlaylistCreateOutcome, PlaylistListOutcome, PluginListOutcome, RealtimeServerMessage,
    RpcAccount, RpcAlbumCommand, RpcApiToken, RpcApiTokenGrant, RpcAuthGrant, RpcBookmark,
    RpcBookmarkCommand, RpcDevice, RpcFailure, RpcLibraryAlbum, RpcLibraryTrack,
    RpcListenAppendResult, RpcListenEvent, RpcMatchDecision, RpcMatchItem, RpcMatchResult,
    RpcMatchScore, RpcOutputBinding, RpcOutputGroup, RpcOutputRoom, RpcOutputTopology,
    RpcOverrideDecision, RpcPairingCode, RpcPlaylist, RpcPlugin, RpcRealtimeRemoval,
    RpcRealtimeState, RpcRealtimeTopic, RpcRequest, RpcResponse, RpcSearchTrack, RpcSession,
    RpcSessionCommand, RpcSessionDirective, RpcSourceAlbum, RpcSourceAlbumSummary,
    RpcSourceArtistSummary, RpcSourceFailure, RpcSourceSearchResult, RpcStation, RpcStationBatch,
    RpcStationListResult, RpcSystemStatus, RpcTransport, SessionCommandOutcome,
    SessionCommandRequest, SessionCommandSendOutcome, SessionCreateOutcome, SessionHandoffOutcome,
    SessionListOutcome, SessionStateOutcome, SourceAlbumGetOutcome, SourceAlbumSearchOutcome,
    SourceSearchOutcome, SourceStationCreateOutcome, SourceStationListOutcome,
    SourceStationNextOutcome, SystemStatusOutcome, CONTRACT_ID,
};
use crate::rpc::realtime::Delivery;
use crate::sessions::{
    console, OutputBinding, OutputConfirmation, PreparedOutputCommand, Session,
    SessionCommand as DomainSessionCommand, SessionError, Transport,
};
use crate::source_catalog::SearchOutcome;
use crate::stations::{StationCreateOutcome, StationListOutcome, StationNextOutcome};

pub fn dispatch(state: &AppState, request: RpcRequest, auth: Option<AuthContext>) -> RpcResponse {
    match request {
        RpcRequest::SystemStatusGet(request) => account::system_status_get(state, auth, request),
        RpcRequest::SystemIdentityProve(request) => cores::prove(state, request),
        RpcRequest::AuthDeviceClaim(request) => account::auth_device_claim(state, auth, request),
        RpcRequest::AuthDevicePair(request) => account::auth_device_pair(state, auth, request),
        RpcRequest::AuthPairingCreate(request) => {
            account::auth_pairing_create(state, auth, request)
        }
        RpcRequest::AuthTokenCreate(request) => account::auth_token_create(state, auth, request),
        RpcRequest::AuthTokenRevoke(request) => account::auth_token_revoke(state, auth, request),
        RpcRequest::AccountConflictsList(request) => {
            account::account_conflicts_list(state, auth, request)
        }
        RpcRequest::AccountCoresList(request) => cores::list(state, auth, request),
        RpcRequest::AccountConflictResolve(request) => {
            account::account_conflict_resolve(state, auth, request)
        }
        RpcRequest::LibraryAlbumsSnapshot(request) => {
            library::library_albums_snapshot(state, auth, request)
        }
        RpcRequest::AuthDeviceContinue(request) => {
            account::auth_device_continue(state, auth, request)
        }
        RpcRequest::AuthDeviceRevoke(request) => account::auth_device_revoke(state, auth, request),
        RpcRequest::AuthDeviceRename(request) => account::auth_device_rename(state, auth, request),
        RpcRequest::AccountSettingsGet(request) => {
            account::account_settings_get(state, auth, request)
        }
        RpcRequest::AccountSettingsSet(request) => {
            account::account_settings_set(state, auth, request)
        }
        RpcRequest::AccountList(request) => account::account_list(state, auth, request),
        RpcRequest::AccountCreate(request) => account::account_create(state, auth, request),
        RpcRequest::PluginList(request) => plugin::plugin_list(state, auth, request),
        RpcRequest::OutputTargetsList(request) => output::output_targets_list(state, auth, request),
        RpcRequest::OutputSessionCreate(request) => {
            output::output_session_create(state, auth, request)
        }
        RpcRequest::OutputGroupSet(request) => output::output_group_set(state, auth, request),
        RpcRequest::SessionCreate(request) => session::session_create(state, auth, request),
        RpcRequest::SessionRetire(request) => session::session_retire(state, auth, request),
        RpcRequest::SessionList(request) => session::session_list(state, auth, request),
        RpcRequest::SessionStateGet(request) => session::session_state_get(state, auth, request),
        RpcRequest::SessionCommandRun(request) => {
            session::session_command_run(state, auth, request)
        }
        RpcRequest::SessionCommandSend(request) => {
            session::session_command_send(state, auth, request)
        }
        RpcRequest::SessionHandoffCancel(request) => {
            session::session_handoff_cancel(state, auth, request)
        }
        RpcRequest::SessionContinue(request) => session::session_continue(state, auth, request),
        RpcRequest::SessionPeersList(request) => session::session_peers_list(state, auth, request),
        RpcRequest::SessionStrandedList(request) => {
            session::session_stranded_list(state, auth, request)
        }
        RpcRequest::SessionStrandedContinue(request) => {
            session::session_stranded_continue(state, auth, request)
        }
        RpcRequest::SessionHandoff(request) => session::session_handoff(state, auth, request),
        RpcRequest::SourceArtistDiscography(request) => {
            source::source_artist_discography(state, auth, request)
        }
        RpcRequest::SourcePlaylistTracks(request) => {
            source::source_playlist_tracks(state, auth, request)
        }
        RpcRequest::SourceTrackRelated(request) => {
            source::source_track_related(state, auth, request)
        }
        RpcRequest::SourceTrackDetails(request) => {
            source::source_track_details(state, auth, request)
        }
        RpcRequest::SourceTrackLyrics(request) => source::source_track_lyrics(state, auth, request),
        RpcRequest::SourceTrackCredits(request) => {
            source::source_track_credits(state, auth, request)
        }
        RpcRequest::SourceSearchSuggest(request) => {
            source::source_search_suggest(state, auth, request)
        }
        RpcRequest::SourceSearchRun(request) => source::source_search_run(state, auth, request),
        RpcRequest::LibraryAlbumAdd(request) => library::library_album_add(state, auth, request),
        // --- library.tracks.get (U40) ---
        RpcRequest::LibraryTracksGet(request) => library::library_tracks_get(state, auth, request),
        // --- library.albums.query (U41) ---
        RpcRequest::LibraryAlbumsQuery(request) => {
            library::library_albums_query(state, auth, request)
        }
        // --- Shelves (U43) ---
        RpcRequest::LibraryShelfSave(request) => library::library_shelf_save(state, auth, request),
        RpcRequest::LibraryShelfRemove(request) => {
            library::library_shelf_remove(state, auth, request)
        }
        RpcRequest::LibraryShelvesList(request) => {
            library::library_shelves_list(state, auth, request)
        }
        RpcRequest::LibraryShelfAlbumsList(request) => {
            library::library_shelf_albums_list(state, auth, request)
        }
        RpcRequest::LibraryAlbumsList(request) => {
            library::library_albums_list(state, auth, request)
        }
        RpcRequest::LibraryAlbumCommandRun(request) => {
            library::library_album_command_run(state, auth, request)
        }
        RpcRequest::LibraryBookmarksList(request) => {
            library::library_bookmarks_list(state, auth, request)
        }
        RpcRequest::LibraryBookmarkCommandRun(request) => {
            library::library_bookmark_command_run(state, auth, request)
        }
        RpcRequest::LibraryPlaylistTracksAdd(request) => {
            library::library_playlist_tracks_add(state, auth, request)
        }
        RpcRequest::LibraryPlaylistCreate(request) => {
            library::library_playlist_create(state, auth, request)
        }
        RpcRequest::LibraryPlaylistsList(request) => {
            library::library_playlists_list(state, auth, request)
        }
        RpcRequest::ListenEventsAppend(request) => {
            listen::listen_events_append(state, auth, request)
        }
        RpcRequest::ListenJournalList(request) => listen::listen_journal_list(state, auth, request),
        RpcRequest::ListenHistoryList(request) => listen::listen_history_list(state, auth, request),
        RpcRequest::MatchingEvaluate(request) => matching::matching_evaluate(state, auth, request),
        RpcRequest::MatchingOverrideSet(request) => {
            matching::matching_override_set(state, auth, request)
        }
        RpcRequest::MatchingOverrideRemove(request) => {
            matching::matching_override_remove(state, auth, request)
        }
        RpcRequest::PluginConfigSet(request) => plugin::plugin_config_set(state, auth, request),
        RpcRequest::PluginConfigRemove(request) => {
            plugin::plugin_config_remove(state, auth, request)
        }
        RpcRequest::SourceAlbumSearch(request) => source::source_album_search(state, auth, request),
        RpcRequest::SourceAlbumGet(request) => source::source_album_get(state, auth, request),
        RpcRequest::SourceStationList(request) => source::source_station_list(state, auth, request),
        RpcRequest::SourceStationSearch(request) => {
            source::source_station_search(state, auth, request)
        }
        RpcRequest::SourceStationCreate(request) => {
            source::source_station_create(state, auth, request)
        }
        RpcRequest::SourceStationNext(request) => source::source_station_next(state, auth, request),
    }
}
