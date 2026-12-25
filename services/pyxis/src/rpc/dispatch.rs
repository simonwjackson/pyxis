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
mod storage;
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
        RpcRequest::SystemStatusGet(r) => account::system_status_get(state, auth, r),
        RpcRequest::SystemIdentityProve(r) => cores::prove(state, r),
        RpcRequest::AuthDeviceClaim(r) => account::auth_device_claim(state, auth, r),
        RpcRequest::AuthDevicePair(r) => account::auth_device_pair(state, auth, r),
        RpcRequest::AuthPairingCreate(r) => account::auth_pairing_create(state, auth, r),
        RpcRequest::AuthTokenCreate(r) => account::auth_token_create(state, auth, r),
        RpcRequest::AuthTokenRevoke(r) => account::auth_token_revoke(state, auth, r),
        RpcRequest::AccountConflictsList(r) => account::account_conflicts_list(state, auth, r),
        RpcRequest::AccountCoresList(r) => cores::list(state, auth, r),
        RpcRequest::CoreStorageGet(r) => storage::get(state, auth, r),
        RpcRequest::CoreStorageSet(r) => storage::set(state, auth, r),
        RpcRequest::AccountConflictResolve(r) => account::account_conflict_resolve(state, auth, r),
        RpcRequest::LibraryAlbumsSnapshot(r) => library::library_albums_snapshot(state, auth, r),
        RpcRequest::AuthDeviceContinue(r) => account::auth_device_continue(state, auth, r),
        RpcRequest::AuthDeviceRevoke(r) => account::auth_device_revoke(state, auth, r),
        RpcRequest::AuthDeviceRename(r) => account::auth_device_rename(state, auth, r),
        RpcRequest::AccountSettingsGet(r) => account::account_settings_get(state, auth, r),
        RpcRequest::AccountSettingsSet(r) => account::account_settings_set(state, auth, r),
        RpcRequest::AccountList(r) => account::account_list(state, auth, r),
        RpcRequest::AccountCreate(r) => account::account_create(state, auth, r),
        RpcRequest::PluginList(r) => plugin::plugin_list(state, auth, r),
        RpcRequest::OutputTargetsList(r) => output::output_targets_list(state, auth, r),
        RpcRequest::OutputSessionCreate(r) => output::output_session_create(state, auth, r),
        RpcRequest::OutputGroupSet(r) => output::output_group_set(state, auth, r),
        RpcRequest::SessionCreate(r) => session::session_create(state, auth, r),
        RpcRequest::SessionRetire(r) => session::session_retire(state, auth, r),
        RpcRequest::SessionList(r) => session::session_list(state, auth, r),
        RpcRequest::SessionStateGet(r) => session::session_state_get(state, auth, r),
        RpcRequest::SessionCommandRun(r) => session::session_command_run(state, auth, r),
        RpcRequest::SessionCommandSend(r) => session::session_command_send(state, auth, r),
        RpcRequest::SessionHandoffCancel(r) => session::session_handoff_cancel(state, auth, r),
        RpcRequest::SessionContinue(r) => session::session_continue(state, auth, r),
        RpcRequest::SessionPeersList(r) => session::session_peers_list(state, auth, r),
        RpcRequest::SessionStrandedList(r) => session::session_stranded_list(state, auth, r),
        RpcRequest::SessionStrandedContinue(r) => {
            session::session_stranded_continue(state, auth, r)
        }
        RpcRequest::SessionHandoff(r) => session::session_handoff(state, auth, r),
        RpcRequest::SourceArtistDiscography(r) => source::source_artist_discography(state, auth, r),
        RpcRequest::SourcePlaylistTracks(r) => source::source_playlist_tracks(state, auth, r),
        RpcRequest::SourceTrackRelated(r) => source::source_track_related(state, auth, r),
        RpcRequest::SourceTrackDetails(r) => source::source_track_details(state, auth, r),
        RpcRequest::SourceTrackLyrics(r) => source::source_track_lyrics(state, auth, r),
        RpcRequest::SourceTrackCredits(r) => source::source_track_credits(state, auth, r),
        RpcRequest::SourceSearchSuggest(r) => source::source_search_suggest(state, auth, r),
        RpcRequest::SourceSearchRun(r) => source::source_search_run(state, auth, r),
        RpcRequest::LibraryAlbumAdd(r) => library::library_album_add(state, auth, r),
        // --- library.tracks.get (U40) ---
        RpcRequest::LibraryTracksGet(r) => library::library_tracks_get(state, auth, r),
        // --- library.albums.query (U41) ---
        RpcRequest::LibraryAlbumsQuery(r) => library::library_albums_query(state, auth, r),
        // --- Shelves (U43) ---
        RpcRequest::LibraryShelfSave(r) => library::library_shelf_save(state, auth, r),
        RpcRequest::LibraryShelfRemove(r) => library::library_shelf_remove(state, auth, r),
        RpcRequest::LibraryShelvesList(r) => library::library_shelves_list(state, auth, r),
        RpcRequest::LibraryShelfAlbumsList(r) => library::library_shelf_albums_list(state, auth, r),
        RpcRequest::LibraryAlbumsList(r) => library::library_albums_list(state, auth, r),
        RpcRequest::LibraryAlbumCommandRun(r) => library::library_album_command_run(state, auth, r),
        RpcRequest::LibraryBookmarksList(r) => library::library_bookmarks_list(state, auth, r),
        RpcRequest::LibraryBookmarkCommandRun(r) => {
            library::library_bookmark_command_run(state, auth, r)
        }
        RpcRequest::LibraryPlaylistTracksAdd(r) => {
            library::library_playlist_tracks_add(state, auth, r)
        }
        RpcRequest::LibraryPlaylistCreate(r) => library::library_playlist_create(state, auth, r),
        RpcRequest::LibraryPlaylistsList(r) => library::library_playlists_list(state, auth, r),
        RpcRequest::ListenEventsAppend(r) => listen::listen_events_append(state, auth, r),
        RpcRequest::ListenJournalList(r) => listen::listen_journal_list(state, auth, r),
        RpcRequest::ListenHistoryList(r) => listen::listen_history_list(state, auth, r),
        RpcRequest::MatchingEvaluate(r) => matching::matching_evaluate(state, auth, r),
        RpcRequest::MatchingOverrideSet(r) => matching::matching_override_set(state, auth, r),
        RpcRequest::MatchingOverrideRemove(r) => matching::matching_override_remove(state, auth, r),
        RpcRequest::PluginConfigSet(r) => plugin::plugin_config_set(state, auth, r),
        RpcRequest::PluginConfigRemove(r) => plugin::plugin_config_remove(state, auth, r),
        RpcRequest::SourceAlbumSearch(r) => source::source_album_search(state, auth, r),
        RpcRequest::SourceAlbumGet(r) => source::source_album_get(state, auth, r),
        RpcRequest::SourceStationList(r) => source::source_station_list(state, auth, r),
        RpcRequest::SourceStationSearch(r) => source::source_station_search(state, auth, r),
        RpcRequest::SourceStationCreate(r) => source::source_station_create(state, auth, r),
        RpcRequest::SourceStationNext(r) => source::source_station_next(state, auth, r),
    }
}
