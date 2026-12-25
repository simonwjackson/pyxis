//! The request and response unions: every operation's tag, payload, outcome, public flag
//! and scope. Adding an operation adds one variant to each union and one tag to each list.

use super::*;

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcRequest {
    #[serde(rename = "system.status.get")]
    SystemStatusGet(EmptyRequest),
    #[serde(rename = "system.identity.prove")]
    SystemIdentityProve(IdentityProveRequest),
    #[serde(rename = "auth.device.claim")]
    AuthDeviceClaim(DeviceClaimRequest),
    #[serde(rename = "auth.device.pair")]
    AuthDevicePair(DevicePairRequest),
    #[serde(rename = "auth.pairing.create")]
    AuthPairingCreate(EmptyRequest),
    #[serde(rename = "auth.token.create")]
    AuthTokenCreate(ApiTokenCreateRequest),
    #[serde(rename = "auth.token.revoke")]
    AuthTokenRevoke(ApiTokenRevokeRequest),
    #[serde(rename = "listen.journal.list")]
    ListenJournalList(JournalListRequest),
    #[serde(rename = "account.settings.get")]
    AccountSettingsGet(EmptyRequest),
    #[serde(rename = "account.settings.set")]
    AccountSettingsSet(AccountSettingsSetRequest),
    #[serde(rename = "account.conflicts.list")]
    AccountConflictsList(EmptyRequest),
    #[serde(rename = "account.cores.list")]
    AccountCoresList(EmptyRequest),
    #[serde(rename = "account.conflict.resolve")]
    AccountConflictResolve(ConflictResolveRequest),
    #[serde(rename = "core.storage.get")]
    CoreStorageGet(EmptyRequest),
    #[serde(rename = "core.storage.set")]
    CoreStorageSet(CoreStorageSetRequest),
    #[serde(rename = "library.albums.snapshot")]
    LibraryAlbumsSnapshot(EmptyRequest),
    #[serde(rename = "auth.device.continue")]
    AuthDeviceContinue(DeviceContinueRequest),
    #[serde(rename = "auth.device.revoke")]
    AuthDeviceRevoke(DeviceRevokeRequest),
    #[serde(rename = "auth.device.rename")]
    AuthDeviceRename(DeviceRenameRequest),
    #[serde(rename = "session.retire")]
    SessionRetire(SessionIdRequest),
    #[serde(rename = "account.list")]
    AccountList(EmptyRequest),
    #[serde(rename = "account.create")]
    AccountCreate(AccountCreateRequest),
    #[serde(rename = "plugin.list")]
    PluginList(EmptyRequest),
    #[serde(rename = "output.targets.list")]
    OutputTargetsList(OutputTargetsListRequest),
    #[serde(rename = "output.session.create")]
    OutputSessionCreate(OutputSessionCreateRequest),
    #[serde(rename = "output.group.set")]
    OutputGroupSet(OutputGroupSetRequest),
    #[serde(rename = "session.create")]
    SessionCreate(SessionCreateRequest),
    #[serde(rename = "session.list")]
    SessionList(SessionListRequest),
    #[serde(rename = "session.state.get")]
    SessionStateGet(SessionIdRequest),
    #[serde(rename = "session.command.run")]
    SessionCommandRun(SessionCommandRequest),
    #[serde(rename = "session.command.send")]
    SessionCommandSend(SessionCommandRequest),
    #[serde(rename = "session.handoff")]
    SessionHandoff(SessionHandoffRequest),
    #[serde(rename = "session.handoff.cancel")]
    SessionHandoffCancel(SessionHandoffRequest),
    #[serde(rename = "session.continue")]
    SessionContinue(SessionContinueRequest),
    #[serde(rename = "session.peers.list")]
    SessionPeersList(EmptyRequest),
    #[serde(rename = "session.stranded.list")]
    SessionStrandedList(EmptyRequest),
    #[serde(rename = "session.stranded.continue")]
    SessionStrandedContinue(SessionStrandedContinueRequest),
    #[serde(rename = "source.search.suggest")]
    SourceSearchSuggest(SourceSuggestRequest),
    #[serde(rename = "source.artist.discography")]
    SourceArtistDiscography(SourceEntityPageRequest),
    #[serde(rename = "source.track.related")]
    SourceTrackRelated(SourceEntityPageRequest),
    #[serde(rename = "source.track.details")]
    SourceTrackDetails(TrackDetailsRequest),
    #[serde(rename = "source.track.credits")]
    SourceTrackCredits(SourceEntityRequest),
    #[serde(rename = "source.playlist.tracks")]
    SourcePlaylistTracks(SourceEntityPageRequest),
    #[serde(rename = "source.track.lyrics")]
    SourceTrackLyrics(SourceEntityRequest),
    #[serde(rename = "source.search.run")]
    SourceSearchRun(SourceSearchRequest),
    #[serde(rename = "library.album.add")]
    LibraryAlbumAdd(LibraryAlbumAddRequest),
    // --- library.tracks.get (U40) ---
    #[serde(rename = "library.tracks.get")]
    LibraryTracksGet(TracksGetRequest),
    // --- library.albums.query (U41) ---
    #[serde(rename = "library.albums.query")]
    LibraryAlbumsQuery(AlbumsQueryRequest),
    // --- Shelves (U43) ---
    #[serde(rename = "library.shelf.save")]
    LibraryShelfSave(ShelfSaveRequest),
    #[serde(rename = "library.shelf.remove")]
    LibraryShelfRemove(ShelfRemoveRequest),
    #[serde(rename = "library.shelves.list")]
    LibraryShelvesList(EmptyRequest),
    #[serde(rename = "library.shelf.albums.list")]
    LibraryShelfAlbumsList(ShelfAlbumsListRequest),
    #[serde(rename = "library.albums.list")]
    LibraryAlbumsList(EmptyRequest),
    #[serde(rename = "library.album.command.run")]
    LibraryAlbumCommandRun(AlbumCommandRequest),
    #[serde(rename = "library.bookmarks.list")]
    LibraryBookmarksList(EmptyRequest),
    #[serde(rename = "library.bookmark.command.run")]
    LibraryBookmarkCommandRun(BookmarkCommandRequest),
    #[serde(rename = "library.playlist.tracks.add")]
    LibraryPlaylistTracksAdd(PlaylistTracksAddRequest),
    #[serde(rename = "library.playlist.create")]
    LibraryPlaylistCreate(PlaylistCreateRequest),
    #[serde(rename = "library.playlists.list")]
    LibraryPlaylistsList(EmptyRequest),
    #[serde(rename = "listen.events.append")]
    ListenEventsAppend(ListenEventsAppendRequest),
    #[serde(rename = "listen.history.list")]
    ListenHistoryList(ListenHistoryRequest),
    #[serde(rename = "matching.evaluate")]
    MatchingEvaluate(MatchingEvaluateRequest),
    #[serde(rename = "matching.override.set")]
    MatchingOverrideSet(MatchingOverrideSetRequest),
    #[serde(rename = "matching.override.remove")]
    MatchingOverrideRemove(MatchingOverrideRemoveRequest),
    #[serde(rename = "plugin.config.set")]
    PluginConfigSet(PluginConfigSetRequest),
    #[serde(rename = "plugin.config.remove")]
    PluginConfigRemove(PluginConfigRemoveRequest),
    #[serde(rename = "source.album.search")]
    SourceAlbumSearch(SourceAlbumSearchRequest),
    #[serde(rename = "source.album.get")]
    SourceAlbumGet(SourceAlbumGetRequest),
    #[serde(rename = "source.station.search")]
    SourceStationSearch(SourceStationSearchRequest),
    #[serde(rename = "source.station.list")]
    SourceStationList(EmptyRequest),
    #[serde(rename = "source.station.create")]
    SourceStationCreate(SourceStationCreateRequest),
    #[serde(rename = "source.station.next")]
    SourceStationNext(SourceStationNextRequest),
}

/// A request that cannot enter operation dispatch. This is separate from an operation's
/// `unavailable` outcome: no operation exists yet to own the failure.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum RpcProtocolFailureOutcome {
    Rejected(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "outcome")]
pub enum RpcResponse {
    #[serde(rename = "system.status.get")]
    SystemStatusGet(SystemStatusOutcome),
    #[serde(rename = "system.identity.prove")]
    SystemIdentityProve(IdentityProveOutcome),
    #[serde(rename = "auth.device.claim")]
    AuthDeviceClaim(DeviceClaimOutcome),
    #[serde(rename = "auth.device.pair")]
    AuthDevicePair(DevicePairOutcome),
    #[serde(rename = "auth.pairing.create")]
    AuthPairingCreate(PairingCreateOutcome),
    #[serde(rename = "auth.token.create")]
    AuthTokenCreate(ApiTokenCreateOutcome),
    #[serde(rename = "auth.token.revoke")]
    AuthTokenRevoke(CommandOutcome),
    #[serde(rename = "listen.journal.list")]
    ListenJournalList(JournalListOutcome),
    #[serde(rename = "account.settings.get")]
    AccountSettingsGet(AccountSettingsGetOutcome),
    #[serde(rename = "account.settings.set")]
    AccountSettingsSet(AccountSettingsSetOutcome),
    #[serde(rename = "account.conflicts.list")]
    AccountConflictsList(ConflictsListOutcome),
    #[serde(rename = "account.cores.list")]
    AccountCoresList(AccountCoresListOutcome),
    #[serde(rename = "account.conflict.resolve")]
    AccountConflictResolve(ConflictResolveOutcome),
    #[serde(rename = "core.storage.get")]
    CoreStorageGet(CoreStorageOutcome),
    #[serde(rename = "core.storage.set")]
    CoreStorageSet(CoreStorageOutcome),
    #[serde(rename = "library.albums.snapshot")]
    LibraryAlbumsSnapshot(LibrarySnapshotOutcome),
    #[serde(rename = "auth.device.continue")]
    AuthDeviceContinue(DeviceContinueOutcome),
    #[serde(rename = "auth.device.revoke")]
    AuthDeviceRevoke(DeviceRevokeOutcome),
    #[serde(rename = "auth.device.rename")]
    AuthDeviceRename(DeviceRenameOutcome),
    #[serde(rename = "session.retire")]
    SessionRetire(SessionRetireOutcome),
    #[serde(rename = "account.list")]
    AccountList(AccountListOutcome),
    #[serde(rename = "account.create")]
    AccountCreate(AccountCreateOutcome),
    #[serde(rename = "plugin.list")]
    PluginList(PluginListOutcome),
    #[serde(rename = "output.targets.list")]
    OutputTargetsList(OutputTargetsListOutcome),
    #[serde(rename = "output.session.create")]
    OutputSessionCreate(OutputSessionCreateOutcome),
    #[serde(rename = "output.group.set")]
    OutputGroupSet(OutputGroupSetOutcome),
    #[serde(rename = "session.create")]
    SessionCreate(SessionCreateOutcome),
    #[serde(rename = "session.list")]
    SessionList(SessionListOutcome),
    #[serde(rename = "session.state.get")]
    SessionStateGet(SessionStateOutcome),
    #[serde(rename = "session.command.run")]
    SessionCommandRun(SessionCommandOutcome),
    #[serde(rename = "session.command.send")]
    SessionCommandSend(SessionCommandSendOutcome),
    #[serde(rename = "session.handoff")]
    SessionHandoff(SessionHandoffOutcome),
    #[serde(rename = "session.handoff.cancel")]
    SessionHandoffCancel(SessionHandoffCancelOutcome),
    #[serde(rename = "session.continue")]
    SessionContinue(SessionContinueOutcome),
    #[serde(rename = "session.peers.list")]
    SessionPeersList(SessionPeersListOutcome),
    #[serde(rename = "session.stranded.list")]
    SessionStrandedList(SessionStrandedListOutcome),
    #[serde(rename = "session.stranded.continue")]
    SessionStrandedContinue(SessionStrandedContinueOutcome),
    #[serde(rename = "source.search.suggest")]
    SourceSearchSuggest(SourceReadOutcome<SourcePage<String>>),
    #[serde(rename = "source.artist.discography")]
    SourceArtistDiscography(SourceReadOutcome<SourcePage<RpcSourceAlbumSummary>>),
    #[serde(rename = "source.track.related")]
    SourceTrackRelated(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.details")]
    SourceTrackDetails(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.credits")]
    SourceTrackCredits(SourceReadOutcome<Vec<TrackCredit>>),
    #[serde(rename = "source.playlist.tracks")]
    SourcePlaylistTracks(SourceReadOutcome<SourcePage<RpcSearchTrack>>),
    #[serde(rename = "source.track.lyrics")]
    SourceTrackLyrics(SourceReadOutcome<LyricsResult>),
    #[serde(rename = "source.search.run")]
    SourceSearchRun(SourceSearchOutcome),
    #[serde(rename = "library.album.add")]
    LibraryAlbumAdd(AlbumAddOutcome),
    // --- library.tracks.get (U40) ---
    #[serde(rename = "library.tracks.get")]
    LibraryTracksGet(TracksGetOutcome),
    // --- library.albums.query (U41) ---
    #[serde(rename = "library.albums.query")]
    LibraryAlbumsQuery(AlbumsQueryOutcome),
    // --- Shelves (U43) ---
    #[serde(rename = "library.shelf.save")]
    LibraryShelfSave(ShelfSaveOutcome),
    #[serde(rename = "library.shelf.remove")]
    LibraryShelfRemove(ShelfRemoveOutcome),
    #[serde(rename = "library.shelves.list")]
    LibraryShelvesList(ShelvesListOutcome),
    #[serde(rename = "library.shelf.albums.list")]
    LibraryShelfAlbumsList(ShelfAlbumsListOutcome),
    #[serde(rename = "library.albums.list")]
    LibraryAlbumsList(AlbumListOutcome),
    #[serde(rename = "library.album.command.run")]
    LibraryAlbumCommandRun(AlbumCommandOutcome),
    #[serde(rename = "library.bookmarks.list")]
    LibraryBookmarksList(BookmarkListOutcome),
    #[serde(rename = "library.bookmark.command.run")]
    LibraryBookmarkCommandRun(BookmarkCommandOutcome),
    #[serde(rename = "library.playlist.tracks.add")]
    LibraryPlaylistTracksAdd(PlaylistTracksAddOutcome),
    #[serde(rename = "library.playlist.create")]
    LibraryPlaylistCreate(PlaylistCreateOutcome),
    #[serde(rename = "library.playlists.list")]
    LibraryPlaylistsList(PlaylistListOutcome),
    #[serde(rename = "listen.events.append")]
    ListenEventsAppend(ListenAppendOutcome),
    #[serde(rename = "listen.history.list")]
    ListenHistoryList(ListenHistoryOutcome),
    #[serde(rename = "matching.evaluate")]
    MatchingEvaluate(MatchingEvaluateOutcome),
    #[serde(rename = "matching.override.set")]
    MatchingOverrideSet(CommandOutcome),
    #[serde(rename = "matching.override.remove")]
    MatchingOverrideRemove(CommandOutcome),
    #[serde(rename = "plugin.config.set")]
    PluginConfigSet(CommandOutcome),
    #[serde(rename = "plugin.config.remove")]
    PluginConfigRemove(CommandOutcome),
    #[serde(rename = "source.album.search")]
    SourceAlbumSearch(SourceAlbumSearchOutcome),
    #[serde(rename = "source.album.get")]
    SourceAlbumGet(SourceAlbumGetOutcome),
    #[serde(rename = "source.station.search")]
    SourceStationSearch(SourceStationListOutcome),
    #[serde(rename = "source.station.list")]
    SourceStationList(SourceStationListOutcome),
    #[serde(rename = "source.station.create")]
    SourceStationCreate(SourceStationCreateOutcome),
    #[serde(rename = "source.station.next")]
    SourceStationNext(SourceStationNextOutcome),
    #[serde(rename = "rpc.failure")]
    Failure(RpcProtocolFailureOutcome),
}

impl RpcRequest {
    pub const KNOWN_TAGS: [&'static str; 72] = [
        "system.status.get",
        "system.identity.prove",
        "auth.device.claim",
        "auth.device.pair",
        "auth.pairing.create",
        "auth.token.create",
        "auth.token.revoke",
        "listen.journal.list",
        "account.settings.get",
        "account.settings.set",
        "account.conflicts.list",
        "account.cores.list",
        "account.conflict.resolve",
        "core.storage.get",
        "core.storage.set",
        "library.albums.snapshot",
        "auth.device.continue",
        "auth.device.revoke",
        "auth.device.rename",
        "session.retire",
        "account.list",
        "account.create",
        "plugin.list",
        "output.targets.list",
        "output.session.create",
        "output.group.set",
        "session.create",
        "session.list",
        "session.state.get",
        "session.command.run",
        "session.command.send",
        "session.handoff",
        "session.handoff.cancel",
        "session.continue",
        "session.peers.list",
        "session.stranded.list",
        "session.stranded.continue",
        "source.search.suggest",
        "source.artist.discography",
        "source.track.related",
        "source.track.details",
        "source.track.credits",
        "source.playlist.tracks",
        "source.track.lyrics",
        "source.search.run",
        "library.album.add",
        // --- library.tracks.get (U40) ---
        "library.tracks.get",
        // --- library.albums.query (U41) ---
        "library.albums.query",
        // --- Shelves (U43) ---
        "library.shelf.save",
        "library.shelf.remove",
        "library.shelves.list",
        "library.shelf.albums.list",
        "library.albums.list",
        "library.album.command.run",
        "library.bookmarks.list",
        "library.bookmark.command.run",
        "library.playlist.create",
        "library.playlists.list",
        "library.playlist.tracks.add",
        "listen.events.append",
        "listen.history.list",
        "matching.evaluate",
        "matching.override.set",
        "matching.override.remove",
        "plugin.config.set",
        "plugin.config.remove",
        "source.album.search",
        "source.album.get",
        "source.station.search",
        "source.station.list",
        "source.station.create",
        "source.station.next",
    ];

    /// The operation tag as it appears on the wire. Used for logging and authorization.
    pub fn tag(&self) -> &'static str {
        match self {
            RpcRequest::SystemStatusGet(_) => "system.status.get",
            RpcRequest::SystemIdentityProve(_) => "system.identity.prove",
            RpcRequest::AuthDeviceClaim(_) => "auth.device.claim",
            RpcRequest::AuthDevicePair(_) => "auth.device.pair",
            RpcRequest::AuthPairingCreate(_) => "auth.pairing.create",
            RpcRequest::AuthTokenCreate(_) => "auth.token.create",
            RpcRequest::AuthTokenRevoke(_) => "auth.token.revoke",
            RpcRequest::ListenJournalList(_) => "listen.journal.list",
            RpcRequest::AccountSettingsGet(_) => "account.settings.get",
            RpcRequest::AccountSettingsSet(_) => "account.settings.set",
            RpcRequest::AccountConflictsList(_) => "account.conflicts.list",
            RpcRequest::AccountCoresList(_) => "account.cores.list",
            RpcRequest::AccountConflictResolve(_) => "account.conflict.resolve",
            RpcRequest::CoreStorageGet(_) => "core.storage.get",
            RpcRequest::CoreStorageSet(_) => "core.storage.set",
            RpcRequest::LibraryAlbumsSnapshot(_) => "library.albums.snapshot",
            RpcRequest::AuthDeviceContinue(_) => "auth.device.continue",
            RpcRequest::AuthDeviceRevoke(_) => "auth.device.revoke",
            RpcRequest::AuthDeviceRename(_) => "auth.device.rename",
            RpcRequest::SessionRetire(_) => "session.retire",
            RpcRequest::AccountList(_) => "account.list",
            RpcRequest::AccountCreate(_) => "account.create",
            RpcRequest::PluginList(_) => "plugin.list",
            RpcRequest::OutputTargetsList(_) => "output.targets.list",
            RpcRequest::OutputSessionCreate(_) => "output.session.create",
            RpcRequest::OutputGroupSet(_) => "output.group.set",
            RpcRequest::SessionCreate(_) => "session.create",
            RpcRequest::SessionList(_) => "session.list",
            RpcRequest::SessionStateGet(_) => "session.state.get",
            RpcRequest::SessionCommandRun(_) => "session.command.run",
            RpcRequest::SessionCommandSend(_) => "session.command.send",
            RpcRequest::SessionHandoff(_) => "session.handoff",
            RpcRequest::SessionHandoffCancel(_) => "session.handoff.cancel",
            RpcRequest::SessionContinue(_) => "session.continue",
            RpcRequest::SessionPeersList(_) => "session.peers.list",
            RpcRequest::SessionStrandedList(_) => "session.stranded.list",
            RpcRequest::SessionStrandedContinue(_) => "session.stranded.continue",
            RpcRequest::SourceSearchSuggest(_) => "source.search.suggest",
            RpcRequest::SourceArtistDiscography(_) => "source.artist.discography",
            RpcRequest::SourceTrackRelated(_) => "source.track.related",
            RpcRequest::SourceTrackDetails(_) => "source.track.details",
            RpcRequest::SourceTrackCredits(_) => "source.track.credits",
            RpcRequest::SourcePlaylistTracks(_) => "source.playlist.tracks",
            RpcRequest::SourceTrackLyrics(_) => "source.track.lyrics",
            RpcRequest::SourceSearchRun(_) => "source.search.run",
            RpcRequest::LibraryAlbumAdd(_) => "library.album.add",
            // --- library.tracks.get (U40) ---
            RpcRequest::LibraryTracksGet(_) => "library.tracks.get",
            // --- library.albums.query (U41) ---
            RpcRequest::LibraryAlbumsQuery(_) => "library.albums.query",
            // --- Shelves (U43) ---
            RpcRequest::LibraryShelfSave(_) => "library.shelf.save",
            RpcRequest::LibraryShelfRemove(_) => "library.shelf.remove",
            RpcRequest::LibraryShelvesList(_) => "library.shelves.list",
            RpcRequest::LibraryShelfAlbumsList(_) => "library.shelf.albums.list",
            RpcRequest::LibraryAlbumsList(_) => "library.albums.list",
            RpcRequest::LibraryAlbumCommandRun(_) => "library.album.command.run",
            RpcRequest::LibraryBookmarksList(_) => "library.bookmarks.list",
            RpcRequest::LibraryBookmarkCommandRun(_) => "library.bookmark.command.run",
            RpcRequest::LibraryPlaylistTracksAdd(_) => "library.playlist.tracks.add",
            RpcRequest::LibraryPlaylistCreate(_) => "library.playlist.create",
            RpcRequest::LibraryPlaylistsList(_) => "library.playlists.list",
            RpcRequest::ListenEventsAppend(_) => "listen.events.append",
            RpcRequest::ListenHistoryList(_) => "listen.history.list",
            RpcRequest::MatchingEvaluate(_) => "matching.evaluate",
            RpcRequest::MatchingOverrideSet(_) => "matching.override.set",
            RpcRequest::MatchingOverrideRemove(_) => "matching.override.remove",
            RpcRequest::PluginConfigSet(_) => "plugin.config.set",
            RpcRequest::PluginConfigRemove(_) => "plugin.config.remove",
            RpcRequest::SourceAlbumSearch(_) => "source.album.search",
            RpcRequest::SourceAlbumGet(_) => "source.album.get",
            RpcRequest::SourceStationSearch(_) => "source.station.search",
            RpcRequest::SourceStationList(_) => "source.station.list",
            RpcRequest::SourceStationCreate(_) => "source.station.create",
            RpcRequest::SourceStationNext(_) => "source.station.next",
        }
    }

    pub fn is_known_tag(tag: &str) -> bool {
        Self::KNOWN_TAGS.contains(&tag)
    }

    pub fn is_public(&self) -> bool {
        matches!(
            self,
            RpcRequest::SystemStatusGet(_)
                | RpcRequest::SystemIdentityProve(_)
                | RpcRequest::AuthDeviceClaim(_)
                | RpcRequest::AuthDevicePair(_)
                | RpcRequest::AuthDeviceContinue(_)
        )
    }

    pub fn required_scope(&self) -> Option<&'static str> {
        match self {
            RpcRequest::SystemStatusGet(_)
            | RpcRequest::SystemIdentityProve(_)
            | RpcRequest::AuthDeviceClaim(_)
            | RpcRequest::AuthDevicePair(_) => None,
            RpcRequest::ListenJournalList(_) => Some("listen:read"),
            RpcRequest::AccountSettingsGet(_) => Some("account:read"),
            RpcRequest::AccountSettingsSet(_) => Some("account:admin"),
            RpcRequest::AccountConflictsList(_) => Some("account:read"),
            RpcRequest::AccountCoresList(_) => Some("account:read"),
            RpcRequest::AccountConflictResolve(_) => Some("account:admin"),
            // The setting belongs to this core; any admin of an account federated here may
            // read or change it (D158).
            RpcRequest::CoreStorageGet(_) => Some("account:read"),
            RpcRequest::CoreStorageSet(_) => Some("account:admin"),
            RpcRequest::LibraryAlbumsSnapshot(_) => Some("library:read"),
            RpcRequest::AuthDeviceContinue(_) => None,
            RpcRequest::AuthDeviceRevoke(_) => Some("account:admin"),
            // Only a device may rename itself; an API token gets `notDevice`.
            RpcRequest::AuthDeviceRename(_) => Some("account:admin"),
            RpcRequest::SessionRetire(_) => Some("session:control"),
            RpcRequest::AccountList(_) | RpcRequest::PluginList(_) => Some("account:read"),
            RpcRequest::OutputTargetsList(_) => Some("session:read"),
            RpcRequest::SessionList(_)
            | RpcRequest::SessionStateGet(_)
            | RpcRequest::SessionPeersList(_)
            | RpcRequest::SessionStrandedList(_) => Some("session:read"),
            RpcRequest::OutputSessionCreate(_)
            | RpcRequest::OutputGroupSet(_)
            | RpcRequest::SessionCreate(_)
            | RpcRequest::SessionCommandRun(_)
            | RpcRequest::SessionCommandSend(_)
            | RpcRequest::SessionHandoff(_)
            | RpcRequest::SessionHandoffCancel(_)
            | RpcRequest::SessionContinue(_)
            | RpcRequest::SessionStrandedContinue(_) => Some("session:control"),
            RpcRequest::SourceSearchRun(_) => Some("source:read"),
            // --- library.tracks.get (U40) ---
            RpcRequest::LibraryTracksGet(_) => Some("library:read"),
            // --- library.albums.query (U41) ---
            RpcRequest::LibraryAlbumsQuery(_) => Some("library:read"),
            // --- Shelves (U43) ---
            RpcRequest::LibraryShelfSave(_) => Some("library:write"),
            RpcRequest::LibraryShelfRemove(_) => Some("library:write"),
            RpcRequest::LibraryShelvesList(_) => Some("library:read"),
            RpcRequest::LibraryShelfAlbumsList(_) => Some("library:read"),
            RpcRequest::LibraryAlbumsList(_)
            | RpcRequest::LibraryBookmarksList(_)
            | RpcRequest::LibraryPlaylistsList(_) => Some("library:read"),
            RpcRequest::LibraryAlbumAdd(_)
            | RpcRequest::LibraryAlbumCommandRun(_)
            | RpcRequest::LibraryBookmarkCommandRun(_)
            | RpcRequest::LibraryPlaylistTracksAdd(_)
            | RpcRequest::LibraryPlaylistCreate(_) => Some("library:write"),
            RpcRequest::ListenEventsAppend(_) => Some("listen:write"),
            RpcRequest::ListenHistoryList(_) => Some("listen:read"),
            RpcRequest::MatchingEvaluate(_) => Some("library:read"),
            RpcRequest::MatchingOverrideSet(_) | RpcRequest::MatchingOverrideRemove(_) => {
                Some("library:write")
            }
            RpcRequest::PluginConfigSet(_) | RpcRequest::PluginConfigRemove(_) => {
                Some("account:admin")
            }
            RpcRequest::SourceSearchSuggest(_)
            | RpcRequest::SourceArtistDiscography(_)
            | RpcRequest::SourceTrackRelated(_)
            | RpcRequest::SourceTrackDetails(_)
            | RpcRequest::SourceTrackCredits(_)
            | RpcRequest::SourcePlaylistTracks(_)
            | RpcRequest::SourceTrackLyrics(_)
            | RpcRequest::SourceAlbumSearch(_)
            | RpcRequest::SourceAlbumGet(_)
            | RpcRequest::SourceStationSearch(_)
            | RpcRequest::SourceStationList(_)
            | RpcRequest::SourceStationCreate(_)
            | RpcRequest::SourceStationNext(_) => Some("source:read"),
            RpcRequest::AuthPairingCreate(_)
            | RpcRequest::AuthTokenCreate(_)
            | RpcRequest::AuthTokenRevoke(_)
            | RpcRequest::AccountCreate(_) => Some("account:admin"),
        }
    }
}

impl RpcResponse {
    pub const KNOWN_OPERATION_TAGS: [&'static str; 72] = RpcRequest::KNOWN_TAGS;

    pub fn tag(&self) -> &'static str {
        match self {
            RpcResponse::SystemStatusGet(_) => "system.status.get",
            RpcResponse::SystemIdentityProve(_) => "system.identity.prove",
            RpcResponse::AuthDeviceClaim(_) => "auth.device.claim",
            RpcResponse::AuthDevicePair(_) => "auth.device.pair",
            RpcResponse::AuthPairingCreate(_) => "auth.pairing.create",
            RpcResponse::AuthTokenCreate(_) => "auth.token.create",
            RpcResponse::AuthTokenRevoke(_) => "auth.token.revoke",
            RpcResponse::ListenJournalList(_) => "listen.journal.list",
            RpcResponse::AccountSettingsGet(_) => "account.settings.get",
            RpcResponse::AccountSettingsSet(_) => "account.settings.set",
            RpcResponse::AccountConflictsList(_) => "account.conflicts.list",
            RpcResponse::AccountCoresList(_) => "account.cores.list",
            RpcResponse::AccountConflictResolve(_) => "account.conflict.resolve",
            RpcResponse::CoreStorageGet(_) => "core.storage.get",
            RpcResponse::CoreStorageSet(_) => "core.storage.set",
            RpcResponse::LibraryAlbumsSnapshot(_) => "library.albums.snapshot",
            RpcResponse::AuthDeviceContinue(_) => "auth.device.continue",
            RpcResponse::AuthDeviceRevoke(_) => "auth.device.revoke",
            RpcResponse::AuthDeviceRename(_) => "auth.device.rename",
            RpcResponse::SessionRetire(_) => "session.retire",
            RpcResponse::AccountList(_) => "account.list",
            RpcResponse::AccountCreate(_) => "account.create",
            RpcResponse::PluginList(_) => "plugin.list",
            RpcResponse::OutputTargetsList(_) => "output.targets.list",
            RpcResponse::OutputSessionCreate(_) => "output.session.create",
            RpcResponse::OutputGroupSet(_) => "output.group.set",
            RpcResponse::SessionCreate(_) => "session.create",
            RpcResponse::SessionList(_) => "session.list",
            RpcResponse::SessionStateGet(_) => "session.state.get",
            RpcResponse::SessionCommandRun(_) => "session.command.run",
            RpcResponse::SessionCommandSend(_) => "session.command.send",
            RpcResponse::SessionHandoff(_) => "session.handoff",
            RpcResponse::SessionHandoffCancel(_) => "session.handoff.cancel",
            RpcResponse::SessionContinue(_) => "session.continue",
            RpcResponse::SessionPeersList(_) => "session.peers.list",
            RpcResponse::SessionStrandedList(_) => "session.stranded.list",
            RpcResponse::SessionStrandedContinue(_) => "session.stranded.continue",
            RpcResponse::SourceSearchSuggest(_) => "source.search.suggest",
            RpcResponse::SourceArtistDiscography(_) => "source.artist.discography",
            RpcResponse::SourceTrackRelated(_) => "source.track.related",
            RpcResponse::SourceTrackDetails(_) => "source.track.details",
            RpcResponse::SourceTrackCredits(_) => "source.track.credits",
            RpcResponse::SourcePlaylistTracks(_) => "source.playlist.tracks",
            RpcResponse::SourceTrackLyrics(_) => "source.track.lyrics",
            RpcResponse::SourceSearchRun(_) => "source.search.run",
            RpcResponse::LibraryAlbumAdd(_) => "library.album.add",
            // --- library.tracks.get (U40) ---
            RpcResponse::LibraryTracksGet(_) => "library.tracks.get",
            // --- library.albums.query (U41) ---
            RpcResponse::LibraryAlbumsQuery(_) => "library.albums.query",
            // --- Shelves (U43) ---
            RpcResponse::LibraryShelfSave(_) => "library.shelf.save",
            RpcResponse::LibraryShelfRemove(_) => "library.shelf.remove",
            RpcResponse::LibraryShelvesList(_) => "library.shelves.list",
            RpcResponse::LibraryShelfAlbumsList(_) => "library.shelf.albums.list",
            RpcResponse::LibraryAlbumsList(_) => "library.albums.list",
            RpcResponse::LibraryAlbumCommandRun(_) => "library.album.command.run",
            RpcResponse::LibraryBookmarksList(_) => "library.bookmarks.list",
            RpcResponse::LibraryBookmarkCommandRun(_) => "library.bookmark.command.run",
            RpcResponse::LibraryPlaylistTracksAdd(_) => "library.playlist.tracks.add",
            RpcResponse::LibraryPlaylistCreate(_) => "library.playlist.create",
            RpcResponse::LibraryPlaylistsList(_) => "library.playlists.list",
            RpcResponse::ListenEventsAppend(_) => "listen.events.append",
            RpcResponse::ListenHistoryList(_) => "listen.history.list",
            RpcResponse::MatchingEvaluate(_) => "matching.evaluate",
            RpcResponse::MatchingOverrideSet(_) => "matching.override.set",
            RpcResponse::MatchingOverrideRemove(_) => "matching.override.remove",
            RpcResponse::PluginConfigSet(_) => "plugin.config.set",
            RpcResponse::PluginConfigRemove(_) => "plugin.config.remove",
            RpcResponse::SourceAlbumSearch(_) => "source.album.search",
            RpcResponse::SourceAlbumGet(_) => "source.album.get",
            RpcResponse::SourceStationSearch(_) => "source.station.search",
            RpcResponse::SourceStationList(_) => "source.station.list",
            RpcResponse::SourceStationCreate(_) => "source.station.create",
            RpcResponse::SourceStationNext(_) => "source.station.next",
            RpcResponse::Failure(_) => "rpc.failure",
        }
    }

    pub fn rejected(failure: RpcFailure) -> Self {
        RpcResponse::Failure(RpcProtocolFailureOutcome::Rejected(failure))
    }
}
