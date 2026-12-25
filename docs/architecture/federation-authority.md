# Federation authority

Status: stage 1 (M17) replicates the listen journal. Stage 2 (M18) adds the library
domain, albums first (U69). Stage 3 (M19) adds playback sessions: host summaries, read-only
views and handoff across cores (U73–U75). The media mirror (M20, U76–U78) copies permitted
media bytes. Every other domain is local-only until its own unit lands.
This document is the authority specification for every stage:
a later domain must fit the rules here or change this document in the same commit.

Decisions: D41–D59, D60–D69 (sessions), D70–D79 (media) and D120–D123 (restored disks) in
`work/items/active/20260821123211-pyxis-v2-rewrite/plan.md`.

## What federation is, and what it is not

Federation makes each Pyxis core a peer for one account. Each core is usable alone. Pairing
another core adds a peer for that account. There is no primary, no promotion step and no
hidden coordinator. When a core is switched off for good, the other peers keep the facts
they already hold and keep accepting new local writes.

Federation is not failover. No core takes over another core's role, sessions, plugins,
device credentials or byte cache. A client keeps talking to the core it is paired with. A peer
replicates facts that follow the account; everything else stays where it was made.

Rules that hold for every domain:

1. Local first. Local browsing, playback, RPC and startup never wait for a peer, a dial, a
   relay or the internet. Federation runs on background tasks. A network wait never holds
   the ProseQL store lock or the federation state lock.
2. Opt-in. With `PYXIS_FEDERATION` unset, the core opens no endpoint, writes no federation
   file and answers every existing RPC exactly as before. Stage 2 adds three operations
   (`account.conflicts.list`, `account.conflict.resolve`, `library.albums.snapshot`, D59)
   and keeps the contract id `pyxis-rpc-v4`; a client from 484fac2 never calls them.
3. Per account. A federated account is an explicit binding of one local account to one
   random 32-byte federated account id (D42). Membership, records, conflicts and
   authorization are per binding. A local account id or name never decides anything.
4. Absence proves nothing. A record that a peer does not send, a snapshot that omits a row,
   or a peer that is unreachable never deletes local data. Deletion is an explicit,
   signed tombstone record in the domain that owns the row (D51).
5. Nothing secret leaves the core in clear. Device and API tokens, pairing codes,
   `credentials.key`, sealed cursors and stream tokens, the node key and the byte cache
   are local-only. The account's plugin configuration is the one secret that travels:
   sealed to the node keys of the current members, so a record at rest or on the wire
   opens only on a member core (D162).
6. Authorize before disclosure. A core sends a summary, record, conflict or byte only to a
   peer that is a current member of that binding in its own view, over a connection
   authenticated by that peer's node key.

## Identities

| Identity | Where it lives | Scope | Replicated |
|---|---|---|---|
| Node id (Ed25519 public key, iroh `EndpointId`) | `federation/node.key` (secret, 0600) | one core | the public key only, inside membership records |
| Federated account id (32 random bytes) | `federation/state.json` binding | one federated account | yes, it names the binding on the wire |
| Local account id and name | `accounts` collection | one core | never; `default` on two cores are two unrelated accounts |
| Device id, API token id | `devices`, `apiTokens` | one core | never; a device id inside a listen event is opaque content |
| Public listen event id (client ULID) | `listenEvents.id` | one federated account | yes, it is the record key |

Two installs can both call their account `default` with id `default` (accounts/mod.rs:200
auto-creates it). That never links them. Only a completed pairing does.

## Local-only state

Never replicated, never sent to a peer, never copied when a core is retired.

| State | Location | Why it stays local |
|---|---|---|
| Accounts rows | `accounts` | Local labels. The binding carries the federated id |
| Device tokens and claim state | `devices` (token hashes) | A grant on one core is not a grant on another (rule 5). The device's id, name, revocation and continuations replicate (D59) |
| API tokens | `apiTokens` | As devices |
| Device pairing codes | in-memory `PairingRegistry` | One-time local secrets |
| Federation invites, pending joins, node key | `federation/state.json`, `federation/node.key` | Local secrets and local decisions |
| Plugin credentials at rest | `pluginCredentials` rows, `credentials.key` | Each core keeps its copy under its own key; the configuration itself follows the account sealed (`plugins`, D162) |
| Sealed cursors and stream tokens | derived from `credentials.key` | Bound to this core's key |
| Session command receipts | `sessionCommandReceipts` | Idempotency of commands this core applied |
| Playlist command receipts | `playlistCommandReceipts` | Idempotency of commands this core applied |
| Fidelity upgrade jobs | `fidelityUpgradeJobs` | Work queue of this core's provider plugins |
| Media file rows and bytes | `mediaFiles`, `media/` | Rows stay local. Bytes of a file whose provenance and permission allow it travel only through the media mirror (M20, below) |
| Track candidates | `trackCandidates` | Derived from this core's plugins and files; another core resolves its own. A mirror copy gets its own local candidate on the receiving core |
| Byte cache | `cache/streams/` | Cache, not truth |
| Artwork cache | `cache/album-artwork.json` | Cache, not truth |
| Plugin state and binaries | `plugins/`, plugin state dirs | Per-core installation |
| Device-scoped settings | `settings` rows with `scope = device` | Belong to one device on one core |
| Instance lock | `instance.lock` | Process ownership |
| Peer address book, last peer summaries | `federation/state.json` | Routing hints and readiness evidence only |

## Facts that follow the account

| Collection | Domain | Stage |
|---|---|---|
| `listenEvents` (`trackPlayed`, `stationSession`, `capture`) | `listen` | 1, built |
| `albums`, `albumTracks`, `albumSourceRefs`, `tracks`, `matchOverrides` | `library` | 2 |
| `shelves`, `playlists`, `bookmarks`, `feedback` | `library` | 2 |
| `settings` with `scope = account` | `settings` | 2 |
| `stations` | `library` | 2 |
| `sessions` (summaries, tombstones and handoff records; views on peers) | `sessions` | 3, built |
| permitted media bytes | `media` mirror | M20, built |
| which cores serve the account (API URL) and device token verifiers | `access` | built (D151, D152) |
| plugin configuration (`pluginCredentials`), sealed to the members | `plugins` | built (D162) |

## Authority per collection

Columns: allowed writer; the account key the row is scoped by; the fields that replicate;
the merge rule; the deletion rule; how a conflict is read; the recovery path.
"Binding" means the federated account id of the local account.

### Replicated now

**`listenEvents`** (schema.rs `listen_events`, append-only)
- Writer: a principal of the local account through `listen.events.append`; the library
  for `capture` (same commit as album add); the federation projector for imported records.
- Account key: binding plus public event id. The local `accountId` is set by the projector.
- Replicated fields: the canonical `JournalEvent` (kind and every content field:
  ids, device id, times, played ms, completed, context). Not replicated: `revision`,
  `updatedBy`, `updatedAt`, `accountId` (they name the ingesting core).
- Merge: a record per (author, event id) with an independent basis. Records with equal
  canonical content are one event. Each core counts it once.
- Deletion: none. The journal is append-only. A removed member's later records are kept
  as evidence and not projected; a projected row is never retracted (limit B). A core
  whose journal lacks such a listen lists it in `account.conflicts.list` with its
  post-removal records (D103).
- Conflict: two authorized records with one event id and different canonical content.
  `pyxis federation conflicts --account <id>` lists both payloads with their authors.
  Each core keeps the payload it committed first in `listenEvents`. Neither payload is
  counted twice and neither is dropped.
- Collision: an imported event id already used by another local account on this core is
  not imported (the store refuses cross-account ids). It is listed as a conflict without
  naming the other account, also after a person resolved the key elsewhere: no choice
  can import it here (D102).
- Evidence (D58): a client payload that `listen.events.append` refuses with
  `listen.eventIdConflict` is first kept in the local `listenConflicts` collection (one row
  per distinct payload), then the refusal is returned unchanged. Export sends each kept
  payload as an independent record of its event id, so every member lists it.
- Recovery (D58): `resolve` writes `{"resolved": <event>}` as a successor of every head.
  Projection never adds or removes a journal row: a core that holds the id writes a
  `chosen` row and journal reads show the chosen payload; a core that lacks it appends
  the chosen payload once. The count for the id stays one. Evidence rows stay, settled.
  Two concurrent resolutions with different choices are a listed conflict.

**`access`** (no collection: the engine holds the records, D151, D152)
- Writer: each core, for itself only (`authorize` refuses a key that names another
  core). Keys `core/<node id>` (`{"apiUrl"}`, the origin the core advertises:
  `PYXIS_API_URL`, else its bind address) and `device/<device id>/<node id>`
  (`{"verifier"}`, the BLAKE3 hash of the device token that core issued). Exported with
  `OwnLatest`, on every export pass.
- Merge: none needed; one writer per key. Readers take the authorized heads.
- Deletion: none. A revoked device keeps its verifier records; the library `device/<id>`
  fact (revocation wins, D59) makes every core refuse it.
- Use: `account.cores.list` joins `core/*` with membership. A device token that matches no
  local row is accepted when a current member published its verifier and the device fact
  is present and unrevoked here (`accounts::peers`). Fail closed otherwise.
- A domain of its own so a core that predates it stores the records without a validator
  and ignores them; new keys in `library` would stop its sync (unknown key).

**`plugins`** (collection `pluginCredentials`, D162)
- Writer: each core, for itself only. Key `config/<plugin id>/<node id>`; value
  `{"at", "origin", "sealed"?}`: the latest edit this core holds for that plugin (Unix
  milliseconds and the node that made it) and the configuration sealed to every current
  member (`federation/sealed.rs`: XChaCha20-Poly1305 under a content key wrapped per
  member by X25519 with the member's node key). No `sealed`: a removal. Exported with
  `OwnLatest`; sealing is deterministic, so an unchanged edit and membership write no
  record, and a membership change writes one.
- Every core publishes what its vault holds, an edit learned from a peer included, so a
  core that joins gets the configuration from any member that sees it as a member.
- Merge: the latest `(at, origin)` wins on every core. A local edit is later than every
  edit the core holds for that plugin, so a causal edit always wins; between concurrent
  edits the clock decides. No conflict is listed.
- Deletion: `plugin.config.remove` keeps a removal row, which travels like an edit.
- At rest: `federation/state.json` and every peer's log hold only sealed bytes; each
  vault row is encrypted under its core's `credentials.key`. A core removed from the
  account receives no later record (rule 6) and is no recipient of a later seal; it keeps
  the configuration it already held, so a person changes the provider password after
  removing a core they no longer trust.

### Local-only collections

| Collection | Writer | Account key | Rule |
|---|---|---|---|
| `accounts` | `Accounts::open`, `account.create` | none (unscoped) | Local. Binding names the federated id |
| `devices` | `auth.device.claim`, `auth.device.pair`, `auth.device.continue`, `account.create` | local account | Token hashes local; the device fact replicates as `device/<id>` (D59). Auto-claim guard (below) |
| `apiTokens` | `auth.token.create/revoke` | local account | Local |
| `mediaFiles` | media store, fidelity upgrades, `media import-local`, the media mirror | local account | Local rows with provenance and permission (D70); bytes only by the media mirror |
| `trackCandidates` | source reads, library projection (U72a), fidelity upgrades, the media mirror | local account | Local, with provenance, derived from local plugins; projection derives them from replicated track references; a plugin candidate is a provider stream and never copies |
| `fidelityUpgradeJobs` | fidelity upgrader | local account | Local |
| `sessionCommandReceipts` | sessions | local account | Local |
| `playlistCommandReceipts` | library playlists | local account | Local |
| `replicaPending`, `replicaBasis` | register edits and projection (D54) | local account | Local; the captured basis of an edit and the last projected value per key |
| `libraryRetired` | album removal, projection of removals and aliases | local account | Local rows that every core derives from replicated values |
| `listenConflicts` | `listen.events.append` refusals, resolutions (D58) | local account | Local evidence and chosen payloads; the evidence payloads are exported as listen records |

### Stage 2: library (M18, D53–D59)

**Register edits (D54).** Every replicated library row is a register: one key whose value
a local edit replaces. Capture starts only when the running engine has a durable binding for
the account (D130). With federation off or before binding, local edits write neither replica
collection. For a bound account a register edit commits, in the same ProseQL commit as its rows, a
local-only `replicaPending` row with the new value and the versions of the basis it was
made on. Projection commits a local-only `replicaBasis` row (the merged value and the
versions of every head it merged) with the rows it writes. Export sends each pending value
exactly as `Supersedes(captured basis)`; it never reads the current heads, because a peer's
head can arrive between the commit and the export. While a key has a pending row its
projection writes nothing. A head authored by this node with the pending value settles
the row; a head authored by this node whose value is an earlier value of the same
unexported run is folded into the basis. A peer's head is never folded, even with an
identical value, and an identical peer value does not carry this core's export unless it
covers the whole captured basis. When it does, the engine writes no record for the edit
and that peer head settles the pending row (D104): one rule, `domain::carries`, decides
both, so no edit waits for a record that will never be written. Lock order: library
mutation, then the replica lock.

**`albums`, `albumTracks`, `albumSourceRefs`, `tracks`** (domain `library`, keys `album/…`)
- Writer: a principal through `library.album.add` and `library.album.command.run`
  (tags, artwork refresh, remove); the projector for imports.
- Account key: binding plus the album identity (D55): BLAKE3 of the upstream source
  reference (plugin id, external id), else of the normalized title, artist and year. Two
  cores that add the same upstream album write the same key whatever local ids they chose.
- Replicated fields (`library::fact::AlbumValue`): `Live` with album id, title, artist, year,
  added-at, artwork URL, source reference (no credential), ordered tracks (id, title,
  artist, duration, track number), tags as an add-wins set, album aliases and track
  aliases; or `Removed` with every album id it removes. Not replicated: revisions,
  `updatedBy`, `updatedAt`, `accountId`, candidates, media files.
- Merge: concurrent live values keep the smallest album id; every other id is an alias and
  each aliased track maps by position to the canonical track; added-at is the earliest;
  tags merge as an observed-remove set (dots: an origin and a counter; the origin is the
  core's stored random origin plus an id of the start that wrote the edit, D123, so a disk
  restored from an older copy never gives out a dot again), so
  concurrent tag edits never conflict and an unseen add survives a removal. Other facts
  come from the canonical value. The merge is deterministic: every core shows the same.
- Deletion: `remove_album` commits, with its deletes, a `libraryRetired` tombstone per id
  and the `Removed` value. A removal concurrent with a live value loses (D56): the album
  stays everywhere and the key is a listed conflict. A peer that lacks the album proves
  nothing; a stale peer that replays an old live record cannot undo a removal
  (`a_stale_peer_replaying_an_old_album_cannot_undo_its_removal`).
- Playback (U72a): each track also carries its upstream references (plugin id, external
  id), taken from this core's plugin candidates when the edit is captured and merged by
  position. Projection registers a plugin candidate on this core for every reference whose
  plugin is installed here, through the media module's candidate API (idempotent; the
  ranking is unchanged). Credentials never move: without the plugin, no candidate, and the
  track reports `unavailable`.
- Aliases: the losing core deletes its old album and link rows, and every core points
  its track candidates and media files that name an old track id at the canonical track
  and writes a tombstone with the successor for every album and track alias. So a listen,
  playlist or queue that names an old id resolves through `get_track`. One function maps
  an old id to its canonical id, `db::aliases` (D82); the library, the media store and the
  media mirror all read through it.
- Conflict: live values that disagree on facts other than ids, added-at and tags, or a
  removal concurrent with an edit. The projected value is the canonical one. `resolve`
  with the removal's alternative removes the album; with a live alternative it keeps that
  value's facts and the merged tags and aliases.
- Collision: a value whose album or track id belongs to another local account on this
  core is not projected; the key is listed as a conflict without naming that account. The
  reason names this account's album by title, artist and id (D108): the key, a hash of
  the source reference, says nothing to a person. A match override's collision names its
  pair the same way.
- Recovery: re-adding a removed album is a new edit whose captured basis is the removal.

**`playlists`** (key `playlist/<id>`, D57)
- Writer: `library.playlist.create`, `library.playlist.tracks.add`; the projector.
- Value: title, the tracks it was created with, and each append as `{commandId, position,
  trackIds}`, where `position` is the track count its author saw before it.
- Merge: appends are a grow-only set by command id. Order: creation tracks, then appends by
  (position, command id), a linear extension of causal order that is equal on every core.
  Deliberate repeats (inside one append or across appends) are kept. One command id with
  different tracks is a listed conflict.
- Receipts: the projector writes a `playlistCommandReceipts` row for every append it did
  not apply itself, so a client that replays a command on another core gets the original
  answer and the tracks are appended once.
- Deletion: none (no playlist removal exists).

**`bookmarks`** (key `bookmark/<track id>`): present or absent. A present value wins over
a concurrent absent one; the earliest creation time is kept. No conflict.

**`shelves`** (`shelf/<id>`), **`matchOverrides`** (`override/<hash of the pair>`, the
value keeps the pair; removal is the decision `removed`), **`settings`** with
`scope = account` (`settings/account`, the source priority order): plain registers.
Concurrent different values are a listed conflict; a live value beats a concurrent
removal; every core shows the smallest live value until a person resolves. A projection
advances the local revision, so a client holding the old revision gets a conflict rather
than overwriting a peer's order. Settings and overrides share the library's replica lock.

**`feedback`, `stations`**: no writer exists in the core (`stations.rs` keeps no rows), so
nothing replicates. A later writer must add a register key here. A station or source ref
is playable only on a core that has the named plugin; elsewhere it is reported as
unavailable, never hidden.

First export: a row that existed before federation (no basis, no pending row) is exported
once as `Supersedes([])`; its key is held from projection until then. Limit: a playlist
created before federation has no replicated receipts for its older commands.

### Stage 3: sessions (built, M19: U73–U75)

**`sessions`** (domain `sessions`, `federation/session_domain.rs`; book
`federation/sessions.json`, `sessions/book.rs`)
- Writer: only the host. A session has one host core for its whole life: the core that
  created it (D3, D60). Ownership is that fact plus the session's host epoch, a counter in
  the session book that a release raises. Ownership is never inferred from a realtime
  socket: reachability only answers "can the host device be told to stop now".
- Keys and their only author (`authorize`):

  | Key | Value | Author |
  |---|---|---|
  | `session/<id>` | `Summary`: host, id, epoch, name, host device, output binding, queue, cursor, transport, repeat, shuffle; or the tombstone (`retired: true`) | the host named in it, `Basis::OwnLatest` |
  | `handoff/<request id>` | `HandoffRequest`: source host and session, the epoch the target saw, target host and session, attempt. The id is the hash of the value | the target core |
  | `release/<request id>` | `Release`: `released` with the carried playback (queue, order, cursor, position, transport, modes, sleep timer) and epoch + 1, or `refused` with a reason | the source host |
  | `accept/<request id>` | `Accept`: the target holds the playback | the target core |
  | `cancel/<request id>` | `Cancel`: the target gave the request up and never accepts it | the target core |

  The summary carries the position exactly while the session is not playing and 0 while
  it plays (a live position would make a record every second, D67). Not replicated:
  volume, receipts, fade state, stream digests, reachability.
- A peer record means a read-only view (D61). A view lives only in the book, never in
  ProseQL, so no command, sleep timer, expiry or output path on the viewing core can act
  on it. `session.list` with `includeUnreachable` lists views with `reachable: false`;
  `session.state.get` returns them. `session.command.send` against a view answers
  `unreachable` and applies nothing; `session.retire` answers `unreachable`.
  `session.command.run` against a view (a client rebound to this core with commands it
  queued while it hosted the session) answers `unavailable` with the retryable code
  `session.hostedElsewhere` while the host is a member, so the worker keeps them queued,
  and `rejected` with `session.hostRemoved` once the host's removal is durable.
  `session.peers.list` lists every view with its host core and how this core sees it:
  `reachable` (a sync round with it completed in the last 5 intervals, at least 2 s),
  `unreachable`, or `removed`. Reachability is shown and used to filter takeover
  candidates, never to decide ownership. Commands are not forwarded across cores in this
  stage (Deferred): a console uses the core that hosts the session.
- Merge: host-authoritative. A summary key has one writer, so two heads mean two cores
  claim one session; projection applies neither and lists the key (`Domain::resolve`
  accepts only the resolving core's own claim). A view never moves to a lower epoch.
- Handoff across cores (D62, D63), `sessions/remote.rs`, is pulled by the target:
  1. `session.handoff` on the target core with a view as source writes a request into
     the book and answers `pending`. A repeated call is the same request (lost reply,
     double request).
  2. The source host decides once per request id. At the named epoch, with the host
     device connected, it writes the release, the raised epoch and an intent to empty the
     session in one durable book write, then empties the session in ProseQL and tells the
     host device to stop. Otherwise it writes a refusal: `superseded` (the epoch moved,
     for example another target or a local handoff took it first), `sourceUnreachable`,
     `retired`, `unknownSession` or `outputUnsupported`.
  3. The target accepts a release that names it: one durable book write (state
     `accepted` and an intent to fill the target), then ProseQL. A busy or missing target
     keeps the release waiting and lists it; the next `session.handoff` accepts it once
     the target is idle. A refusal is answered once (`superseded`, `sourceUnreachable`,
     `unknownSession`), then the next call is a new request.
  A local handoff on the host raises the source epoch too. No step counts a timeout as a
  release; a request waits in `pending` until the host answers (limit A).
- Ways forward when the host is cut off or gone (D68, D69), `sessions/settle.rs`. None
  makes this core a host of the other core's session.
  - `session.handoff.cancel` cancels a waiting request durably (`cancelled`); this core
    never accepts that release afterwards and exports `cancel/<id>`. A host that sees the
    cancel before it decides refuses (`cancelled`). A host that released first puts the
    playback back into its own session, paused, at a new epoch, when that session is
    still empty at the release epoch; otherwise it keeps the playback in its book and lists
    it (stranded). A cancel after the accept answers `accepted` with the target.
  - A stranded queue is reachable through the same path: `session.stranded.list` shows
    it on the core that holds it, and `session.stranded.continue` (with a caller-chosen
    `continueId`) makes it a new session hosted by the calling device, paused. The
    settlement and the new session are one durable book write (an intent that start
    finishes), so the queue settles exactly once: a repeat with the same `continueId`
    returns that session, any other answers `alreadyContinued`.
  - `session.continue` creates a new session hosted by the calling device, seeded with a
    copy of the view's queue, cursor and position, paused. It cancels this core's waiting
    takeovers of that view. The view stays a view, and the old host keeps its session; when
    it returns, each core lists both sessions once.
  - Removal settles views. After every membership change and at start the engine calls
    `Domain::membership` with the nodes that durable membership records remove (stage 3
    trait change). Their views are marked `removed`; this core's waiting takeovers from
    them are refused (`hostRemoved`), a new one is refused at once, a host refuses a
    request from a removed target, and queued host commands against such a view are
    rejected (`session.hostRemoved`). A timeout or an unreachable peer never does any of
    this. A release that a removed host made before its removal is still accepted.
- Crashes: every transition writes the book first and ProseQL second. `Sessions::recover`
  runs before the core serves and applies each intent whose session still has the
  revision the intent names, so a crash between the two writes neither leaves a released
  queue playing nor loses an accepted one, and a replayed intent is a no-op. A session is
  never filled from anything but a durable release.
- Sleep timers move with the playback in a release: the timer was set for the music. A
  late `SleepStop` from the old host finds no timer and is refused as stale.
- Late commands from the old host device reach only the emptied source session, at its
  new epoch. They never reach the target and never restore the carried queue.
- Deletion: `session.retire` and the 30-day expiry stay host-local. The host writes the
  tombstone to the book before it deletes the row (an intent finishes the deletion after
  a crash) and exports it as the summary's last value. A peer drops its view only on that
  tombstone and publishes `session.retired`; absence, an empty export or a peer's expiry
  never removes a view (D64).
- Outputs (D65): an output session (Sonos) is hosted by the core whose plugin drives the
  speaker. `output.session.create` is refused with `session.outputHeldByPeer` while a
  peer's view holds the same plugin and target. A view of an output session is never
  driven here and never moved by handoff (`outputUnsupported`). Two cores that host one
  speaker after a partition are listed as a conflict on both (limit E).
- Recovery: a core switched off for good leaves its views on the peers read-only; their
  playback cannot be taken over, because the host never released it (limit A). The way
  forward needs no repair: cancel the waiting takeover, continue from the view, and
  remove the core (`pyxis federation remove`) so every peer settles its views and queued
  commands explicitly. `readiness` counts what a switch-off would lose (D90: a session
  playing here blocks; a paused one with a queue is a consequence, continued from a view).

### Media (M20, D70–D79)

Bytes replicate only through the media mirror, which checks per file that its provenance
and permission allow a copy. Bytes travel on their own federation channel, never through
plugin stdio (D8) and never inside a record value.

**Provenance and permission (U76, D70, D89).** Every `mediaFiles` row and every candidate
states where its bytes came from and whether a peer may receive a copy:

| Provenance | Written by | Default permission |
|---|---|---|
| `unknown` | rows from before D70 without evidence (see below) | local only; never copied by default |
| `operatorImport` | `media import-local` (the operator's own files) | replicate |
| `providerDownload` | fidelity upgrades (Soulseek) | replicate between the account's own cores (D89, superseding D79); Soulseek never uploads |
| `providerStream` | every plugin candidate | never: no bytes of ours exist |
| `mirror` | the media mirror | relay only, under the origin's signed manifest |

The policy is one function, `media::provenance::default_replication`; `providerDownload`
is one arm of it. Readiness counts a Soulseek file as permitted bytes to copy before the
core is ready. An operator grants or takes back (`--forbid`) permission per original file
(`pyxis federation media-permit --file`) or for every original of one kind
(`--provenance operatorImport|providerDownload|unknown`, with `--dry-run` listing the
files and bytes first); taking back a grant marks the file `withdrawn`. A withdrawal is
signed and never taken back, so a withdrawn original is never granted again: the single
grant answers `withdrawn` and the bulk grant leaves it out (D99). To offer the bytes
again, import the file again; it becomes a new version.

**Existing rows (U78a, D78).** On open, each row from before D70 is classified once from
evidence already in the store, written beside it as `provenanceEvidence`: a local
candidate (or an untouched row) written by `media import-local`
(`operator:zao-import-20261124`) makes it `operatorImport`; a local candidate written by a
Soulseek upgrade (`provider:soulseek`) makes it `providerDownload`, naming the track's
completed `fidelityUpgradeJobs` row when there is one; anything else stays `unknown` with
evidence `none`. The candidates restate it in the same commit, and a classified row is
never classified again. Readiness lists ready files and bytes per provenance kind and
permission (`unreplicatedPermittedBytes.byProvenance`). Never copied, whatever a permission says: provider
stream URLs and headers, the byte cache (`cache/streams/`), credentials, file paths,
sealed tokens and cursors, and artwork (no artwork is a media file). A file that may have
been announced (permission `replicate`, or withdrawn) keeps a `released` row when its
bytes go (eviction, replacement, withdrawal), so the mirror can sign that the copy is gone.
Mirror copies are pinned and outside the fidelity-upgrade budget.

**Records (U77, D71, D72).** Domain `media`. Every key is written once per author and
never edited, so every export is `Independent`.

| Key | Value | Author | Says |
|---|---|---|---|
| `m/<version>/<track>` | manifest: track, version, bytes, blake3 digest, format, fidelity, provenance kind, permission | the origin | "I offer this version" |
| `w/<version>/<track>` | withdrawal: track, version | the origin | "I no longer permit copies" |
| `h/<file>` | held: file, track, version, origin (absent for the origin's own), digest, bytes | each holder | "I published a verified copy" |
| `x/<file>` | released: file | each holder | "that copy is gone from me" |

- Writer: the media domain export, from `mediaFiles` rows (see `federation/media/mod.rs`).
- Account key: binding plus the key above. The version is the origin's media file id.
- Proof: the manifest record itself. Its signature binds account, key, author (the
  origin) and value. A holder stores the record JSON with its copy and serves it unchanged.
  A relay cannot re-sign it as the origin.
- Offer: a manifest whose only head is by its author, with permission `replicate` and a
  provenance kind an origin may own (`operatorImport`, `providerDownload`, `unknown`).
  Anything else is forbidden and nobody copies it.
- Aliases (D82): a manifest, withdrawal or held record keeps the track id its author
  signed. Each core reads that id through its own track aliases, so a file announced for
  a track that a merge retired is wanted, copied, published and counted by readiness for
  the canonical track; nobody re-signs anything. An origin that announces a version again
  under the canonical track adds a duplicate manifest; per (origin, version) the first
  manifest stays the offer and its proof.
- Current: per (origin, track), the best non-withdrawn offer by fidelity, then version id.
  Others are stale; a receiver refuses their bytes and replaces a stale copy once the
  current one is published.
- Holder: a current member with an unreleased held record whose digest matches the offer.
- Deletion: none inferred. A withdrawal by the origin makes holders drop their copies; an
  evicted, quarantined or replaced copy is released explicitly.
- Conflict: two values on one manifest key (two signed manifests for one version).
  Projection reports it, nothing copies it, and `resolve` refuses: a resolving core would
  author a manifest for bytes it never made. Removing the offending member ends it.
- Operator: `pyxis federation media --account` lists rows with provenance, permission and
  status, and what the mirror wants; `media-permit --account (--file | --provenance)
  [--forbid] [--dry-run]` grants or takes back permission for one original or one kind.

**Byte channel (U78, D73).** ALPN `pyxis/federation/media/1`, beside sync. One stream per
`Request { account, key, offset }`; the holder answers `Offer { proof, offset, length }`
and the raw bytes, or `Refused { reason }` and no byte. Per request the holder checks that
the authenticated peer is a current member of that account in its own view
(`notMember`), that the key is a current offer (`notCurrent`) and that it holds a ready
file of the signed digest (`notHeld`). The proof is the origin's record as the holder
stored it. A transfer in flight is a registered live round: a removal cancels it
(`revokedMidTransfer`). So a removed peer gets no byte on a live transfer, an existing
connection or a fresh one (`a_removed_peer_gets_no_bytes_on_a_live_or_a_fresh_connection`).

**Transfers (U78, D74, D77).** A pass runs every interval on its own task, per bound
account where this core is a member:

1. Settle: release copies of withdrawn versions and stale copies whose successor is
   published here; drop partials of versions nobody wants; list current offers this core
   lacks with their holders (origin first, then holders by held record).
2. Fetch, at most 4 offers and `PYXIS_FEDERATION_MEDIA_TURN_BYTES` per pass. The partial
   is `media/<account>/.mirror-partials/<digest>.partial`, never longer than the manifest,
   inside `PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES`. It resumes from its length from any
   holder. The offer frame must carry exactly the origin's record, a verifying signature,
   the manifest length and the asked offset. A refusal or an unreachable holder moves on.
3. Publish: length and blake3 must match the manifest; this core must still be a member
   and the offer still current with the same proof. Then rename, then the row and its candidate in one commit (U76, D106). A
   wrong digest or an overlong stream discards the partial and skips that holder for that
   version for 10 minutes. The copy a new version replaces is released only now.

A crash at any step is finished by the next pass. Peer choice and back-off are in-memory
hints and never order a fact.

**Placement (D110–D114).** The goal is access to the music from anywhere, not a backup or
a clone, and there is no home device: each core is a set of capabilities it opts into.

| Capability | Default | Off means |
|---|---|---|
| `holdsMedia` | on | copies nothing; keeps only what it originates; releases a copy only when another member holds it |
| `servesMedia` | on | refuses every media request (`notServing`); peers skip it as a source |
| `streamsFromPeers` | on | never plays from a member's copy |

The flags are local configuration (`PYXIS_FEDERATION_MEDIA_HOLDS`, `_SERVES`,
`_STREAMS_FROM_PEERS`). A peer sees them only as the node's own `c/<node>` record; only
that node may write it, and its highest generation is its current advertisement. It is a
fact about that core, never a rule for another.

Disk (D111). Before each transfer the core reads free space with statvfs (`f_bavail`) on
the media directory's own filesystem and starts only when the remaining bytes plus the
reserve fit: the larger of 10 GiB and 5 % of that filesystem by default, configurable, and
an optional hard limit on the bytes of copies. A version that does not fit is listed with
the bytes it is short by (`media` → `transfers.short`). ENOSPC or EDQUOT during a write
aborts the transfer, discards the partial file and backs off (`transfers.noSpace`); a copy
is never torn. Honest limits: an overlay or container mount reports the filesystem beneath
it; compression, reflinks and copy-on-write (bcachefs, btrfs) make free space approximate;
other programs write to the same disk at any time. The reserve is the margin; the ENOSPC
handling is the guarantee.

Storage setting (D158 to D160). The limit and the reserve are one setting per core, kept in
`federation/media-storage.json`; it wins over the environment below and changes at runtime
with `core.storage.set` or `pyxis federation media-storage --limit <size|unlimited>
--reserve <size|default>`. Every write of media bytes, a copy or a peer stream file, first
gets an admission from the one check (`federation/media/space.rs`), which counts copies,
partial files and writes in flight; a stream file keeps the reserve but not the limit.
Copies already present stay when the setting is lowered. What the setting holds back is
counted in `media` and `core.storage.get` (`heldBack`), listed by readiness as
`heldBackHere`, and sent in each confirmation reply, so a retiring core marks the versions
only it holds that no member with room will copy (`heldBack.stuck`).

Fill order and eviction (D112). Space goes first to versions a pin selects (an album,
artist, playlist or shelf pinned on this core with `pyxis federation media-pin`; local
intent in `federation/media-pins.json`, never replicated), then to the next tracks of the
sessions this core hosts, then to every other permitted version until the reserve. Only a
pinned or prefetched version evicts, and only unpinned, unprefetched mirror copies, least
recently played first; never this core's own original and never a version no other member
holds. A copy is released in two steps: its row says released and this core signs the
release, then its bytes go. `media` lists each pin with whether it fits.

Retiring a core when copies are not everywhere (D114). Readiness's blocker
`unreplicatedPermittedBytes` lists every permitted file only this core holds. Each is
settled explicitly, per file (`--file`) or all at once, with `--dry-run` first:
`pyxis federation media-pull --to <node>…` asks named current members that advertise
`holdsMedia` to keep the versions (each pins them on itself, so they copy first and are
never evicted there), and the blocker clears when their held records arrive;
`pyxis federation media-accept` accepts the loss, which moves the files from the blocker to
the consequence `acceptedLosses` (`--undo` takes it back). Accepted losses are local to the
retiring core.

**Streaming from a peer (D113).** When this core has no verified local copy of a track, a
member's verified copy is a remote candidate (`peer:<origin>:<version>`). It ranks below
any local copy, so held music never waits on a peer; against a provider candidate it ranks
by quality and joins the D88 chain (a better peer version before the provider, a worse one
after the provider and the local fallback). `/stream`, the output path and listings
(`atFetch`) use it. The bytes come from an authenticated current member into the version's
partial file and are served only after their length and blake3 match the signed manifest:
then they become a copy when this core holds media and has room, or stay a verified stream
file. A mismatch discards them, skips that holder and tries the next. Blake3 verified
streaming (bao) is not built: the first byte waits for the whole file.

**Playback (D75, amended by D113).** A peer is a playback candidate only as the paragraph above says. A copy is a local candidate only
after step 3, so candidate resolution, listings, the output path and `/stream` see the same
set, a manifest or a partial is never listed as playable, and a peer that never answers
delays nothing. A track with no playable candidate here is `unavailable`. The
quality-first rule that ranks provider candidates is unchanged (`resolve_best`); when the
chosen provider candidate fails before its first byte, `/stream` and the output path play
the best verified local candidate instead and name it in `x-pyxis-candidate-id` (D88).
A listing checks a local file by its ready row and one stat, and reads no media bytes;
only serving verifies the digest and quarantines a changed file (D84). Every resolution
maps a retired track id to its canonical id first, so a request that names an alias plays
the canonical track (D87).

## Realtime for peer changes (D91)

A change that projection commits is published as a local write of the same change is,
on the same topic and only to the subscribers of that local account. An album a peer
added, edited or merged into this core publishes `library.album.state` for its canonical
id; an album a peer removed, and every local id a merge made an alias, publishes
`library.album.removed`. Session views publish `session.state` and `session.retired`
(D61, D64). Listens, playlists, settings, shelves and bookmarks publish nothing, because
no local write of them publishes a realtime event either; a client reads them on its next
pull. A new event for them would be an addition to the realtime contract.

## Client outboxes and snapshots

The worker (`clients/app/src/worker`) has two outbox kinds:

| Kind | Server authority | Federation effect |
|---|---|---|
| `listen.append` | `listen.events.append` on the paired core | The core commits, then exports a record. The client never talks to a peer |
| `session.command` | `session.command.run` on the paired core, for a session it hosts or routes | Settled as `Removed` only on an explicit retirement (the `session.retired` marker), never because a session list or the core lacks it (D66). Against another core's session it waits (`session.hostedElsewhere`, that session only) until the host's removal rejects it (`session.hostRemoved`, D69) |

Evidence a federation stage must respect, and what stage 2 changed (D59):

- `sync.ts` pulls albums and sessions before it drains the outbox. Until U72,
  `applyRemoteAlbums` skipped rows whose revision was equal or lower and deleted local
  albums absent from the list. Since U72 the album pull is `library.albums.snapshot`:
  every album plus every `libraryRetired` tombstone and the federated account id. Only a
  tombstone removes an album; a tombstone with a successor moves its pin and its offline
  media to the canonical album and track. A pull that omits an album, or a core that
  predates the snapshot (`request.unknownOperation`, then `library.albums.list`), removes
  nothing. Until stage 3, `sync.ts` settled a session command as
  `Removed` when the session was absent from the list, also during settlement recovery,
  and the worker RPC read the core's `unknownSession` as a failure that dropped it. Since
  U75 only a retirement marker (from the explicit `session.retired` event, which a peer
  also publishes when it projects a host's tombstone) settles it as `Removed`; an absent or
  unknown session defers its own commands with a visible reason while other sessions'
  commands drain.
- Cached session rows (D83): a session list that omits a cached session removes it only
  when the row was listed by the core this database is bound to and that core hosts it
  (not a view in its `session.peers.list`). A row hosted elsewhere, or learned from the
  core this database was bound to before `rebindCore`, stays until its explicit
  `session.retired` marker. Views of a removed host stay listed by the core (D69), so no
  removal marker is needed. When the views cannot be read, the pull removes no row.
- Revisions are core-local and never compared across cores. A worker database is bound
  to one core (`coreOrigin`) and one federated account (`federatedAccount`, from the
  snapshot); a pull from a core of another federated account is refused and applies
  nothing. Within one core, an equal revision with other content applies (a playable
  format changes without a revision) and a lower revision is an older answer.
- Switching cores: `rebindCore(grant)` points the database at a surviving core of the
  same account. It keeps albums, pins, offline media, receipts and every queued write, and
  sets an album baseline: the first pull from the new core replaces differing content
  whatever its revision, then revisions compare again. Session commands stay queued; their
  settlement (D66) decides what a peer's view of a retired host means. A device grant whose
  id differs from the device of a queued listen is refused, because the survivor would
  refuse those listens with `listen.deviceMismatch`; an API-token grant is always allowed.
  The page client runs the switch through the same fenced stream transaction as an
  account change: it revokes the current service-worker stream epoch, writes the new
  identity at the next epoch, rolls back if the write fails, then authorizes the new
  credentials with the surviving core's origin. The retired core's stream URLs stop at
  once, and the service worker fetches `/stream` bytes from the survivor (which must allow
  the page's origin, D24) without a page reload. The fence logic lives in
  `pwa/stream-fence.ts`, so the seam is tested with the real code
  (`stream-rebind.test.ts`).
- Device identity follows the account (D59). Device records replicate as `device/<id>`
  keys of the `library` domain: name, revocation time and the replica origins of the
  cores that continued the device. Token hashes, pairing codes and claim state never
  leave the core. `auth.device.continue {code, deviceId}`, with a pairing code a person
  issued on the survivor through `auth.pairing.create`, gives a local token for the same
  device id; it is allowed once, and only for an unrevoked device of that account that
  the survivor holds. `auth.device.revoke` deletes the local token and replicates the
  revocation; a peer that projects it drops its own token for that device. So queued
  listens drain unchanged and count once, also when the retired core had already
  committed and exported one of them.
- A listen that a core rejects with `listen.eventIdConflict` (because a peer's payload
  for that id arrived first) is kept on that core as conflict evidence before the refusal
  (D58). The worker drops it from its queue only when `account.conflicts.list` shows its
  exact payload for that id; otherwise it stays queued with a visible reason.

## Relevant RPCs

| RPC | Authority | Federation |
|---|---|---|
| `listen.events.append` | local principal, own device events only | exported after commit |
| `listen.journal.list`, `listen.history.list` | local principal | reads local projection, never waits for peers |
| `auth.device.claim` | anyone while one account exists | refused for a bound or joining account (guard) |
| `auth.device.pair`, `auth.pairing.create`, `auth.token.*` | local | device tokens: verifier published in `access`, accepted by every member (D152); API tokens and pairing codes: local only |
| `auth.device.continue` | a pairing code issued on this core | local token for a replicated, unrevoked device of the account, once (D59) |
| `auth.device.revoke` | local principal (`account:admin`) | deletes the local token and replicates the revocation (D59) |
| `account.create`, `account.list`, `account.settings.*` | local | settings account scope in stage 2 |
| `account.cores.list` | local principal (`account:read`) | this core first, then every current member with the API URL it advertises (D151) |
| `account.conflicts.list`, `account.conflict.resolve` | local principal (`account:read`, `account:admin`) | read the engine's open conflicts for the caller's binding plus local listen evidence, and every write a removal cut that this core does not show (`postRemoval`, D103); resolve through `Engine::resolve` (D59) |
| `library.albums.snapshot` | local principal (`library:read`) | every album plus every `libraryRetired` tombstone; clients delete only what it names (D59) |
| `library.*` writes | local principal | register edits with captured basis (D54), exported after commit |
| `session.*` | host | stage 3: views read-only, handoff pulled by the target (D61, D62) |
| `output.*` | local | the speaker stays local; one host core per output target (D65) |
| `plugin.config.*` | local principal | the edit replicates sealed to the members in `plugins` (D162) |
| `source.*` | local plugins | never federates |

Federation control is not an RPC in this stage (D44). It is an operator socket at
`<state>/federation/control.sock` (mode 0600) and the `pyxis federation` CLI.

## Auto-claim guard

`claim_device` adopts the only account for any caller (accounts/mod.rs:200, D9). If that
account received a peer's history, any caller that reaches the core would read it. So:

1. `invite` and `join` refuse an account that has no device or API token yet. Claim a
   device first.
2. Before the first record can be accepted, the core writes a marker file
   `federation/bound/<hex account id>` and fsyncs it.
3. `claim_device` returns `pairingRequired` for an account with a marker, also when
   federation is later switched off. New devices then use `auth.pairing.create` from an
   existing device.

## The replication model

### Records

A record is `{ account, domain, key, version, author, lane, seq, value, signature }`.

- `account`: the federated account id.
- `domain`: a stable name (`membership`, `listen`, later `library`, ...). Never reused.
- `key`: up to 1 KiB of UTF-8 chosen by the domain.
- `version`: a per-key version vector (`BTreeMap<NodeId, u64>`, at most 4096 entries). It
  tells concurrent from causal. It is never compared with a clock. Each (author, lane)
  counts on its own clock: lane zero on the author's id, any other lane on an id derived
  from author and lane (`Lane::clock`).
- `author`: the node id. It decides authorization and every domain rule.
- `lane`, `seq` (D120): the log the record belongs to and its position there. Each start
  of a core opens a fresh lane: a new log of the same author, contiguous from 1. The high
  half of a lane is a generation (one past the highest lane the core holds of its own),
  so the lanes of one unbroken history sort in start order; the low half is random, so
  two starts from one copy of a disk never share a lane. A start that writes nothing adds
  no lane. Records written before lanes are lane zero: the field is absent in JSON and
  `state.json` keys a lane-zero log by the author id alone, exactly as before. A store
  written before lanes opens and syncs unchanged (`tests/federation_upgrade.rs` runs two
  stores written by 1301830 against each other and a new core).
- `value`: up to 256 KiB of canonical bytes chosen by the domain.
- `signature`: Ed25519 by the author over the domain-separated canonical encoding of all
  other fields: `pyxis/federation/v1/record` for lane zero (the bytes builds before lanes
  signed), `pyxis/federation/v2/record` with the lane for any other lane.

The forwarding peer is authenticated by the QUIC connection. The original author is
authenticated by the signature. A record keeps the same signature on every hop.

Why lanes: a core restored from an older copy of its disk cannot know the records it wrote
after the copy. Writing on in the same log, it took positions its peers already held with
other content, the summaries still matched in length, and no core ever sent the other its
record (limit G before D120). On a fresh lane its new records never collide with the ones
it forgot, and sync brings those back to it like any peer's records.

### Sync

Each round opens one stream per (peer, binding). The initiator's hello carries the signed
membership records about itself with their authors' admissions, and a responder that holds
the initiator removed learns them before it judges (D107): a core admitted again by a member
that then went is otherwise refused for ever by every member that missed the admission.
Each side first checks that the other is a current member (a refused peer gets only the signed membership records about itself and
their authors' admissions, so it learns its removal); then each sends a summary: for every
log (author and lane), the highest contiguous `seq` it holds durably. Each side then sends
the records above the other's summary, in `seq` order per log, then an end frame. The
protocol is `pyxis/federation/sync/2` since D120; a core of an earlier build speaks `/1`,
so the two refuse each other's connection instead of misreading a summary. Upgrade every
core of an account before it syncs again. The receiver
verifies, stores and fsyncs each batch, then projects it. There are no acknowledgements
and no send cursor: the next round starts again from durable summaries. A lost
acknowledgement, a dropped stream or a restart mid-round only repeats work. Import is
idempotent: a record at or below the held `seq` is skipped.

Forks (D121). Lanes keep a restored core from forking its log, but a cloned node key or
a buggy writer can still sign two different records at one `(author, lane, seq)`. Each
summary entry also carries the digest of the last record held on that log. Where a
peer's last record differs from the one this core holds at that seq, this core sends its
own record there and nothing above it, which would extend the peer's other branch. A
receiver keeps the record its log holds and the other one as evidence (up to 64 forks per
binding), takes nothing more from that log in that batch, and lists the pair under
`equivocations` in `conflicts`: author, lane, seq, and for both records the domain, key,
digest and value. Neither record is dropped, applied in place of the other or signed
again. Every round starts with the fork pairs a core holds, so a member that saw neither
side learns the fork too. A side that is ahead cannot judge the other's shorter tip; the
other side sees the difference and sends its record, and the pair then travels back. A
batch that adds nothing writes no state.

Rounds run every interval in both directions, are bounded in records and bytes, and run
on background tasks. QUIC flow control and bounded frames give backpressure.

A start never waits to write (D122, superseding D100's wait). It writes on a fresh lane
(D120), so its records never take a position a peer holds, and the records it forgot
(a disk restored from an older copy) come back through ordinary sync from any member
that holds them. Until they do, its new writes are concurrent with them: a domain merges
or lists them as it does any concurrent write, and a single-writer key (`OwnLatest`) is
carried only by one own head, so the next export supersedes both of its own heads.

### Membership

Membership is itself a domain. Key: member node id. Values:
`Admitted { label, since, addrs }` and `Removed { until }`.

- `since` and `until` are cuts, one seq per lane of the member (D120): the lane-zero
  fields of earlier builds, plus `sinceLanes` and `untilLanes` for the other lanes. A
  value written before lanes reads as a statement about lane zero.
- A record by author `a` on lane `l` at `seq s` is authorized when some admission of `a`
  has `since(l) <= s` and every removal of `a` that is not causally before that admission
  has `until(l) >= s`. A removal concurrent with an admission wins. A lane an admission
  does not name starts at 1, so a member's later starts are authorized; a lane a removal
  does not name stops at 0, so a removed core's later starts are cut off.
- `until` is, per lane, the highest `seq` of the removed author that the remover holds or
  that another current member reported holding in its last durable summary (D98). Records
  above it are stored (so logs stay contiguous) but not projected, and are listed by
  `conflicts`. Counting the reports keeps a gone core's last writes that reached one
  survivor, also when the survivor that removes it has not received them yet. Remove a
  gone core after a sync round between the survivors, so its summaries are current.
- Any member may invite, admit and remove (no founder rights). A removed core can return
  only through a fresh pairing; its new admission has a new `since`: past every seq of
  every lane that the joiner reports or the admitter holds of it. Its records below that
  `since` and past its removal stay unauthorized, and they carry nothing: what it still
  holds locally (a session it hosts, a pending edit) it writes again as new records (D105).
- Removal closes live streams of that peer for that binding at once.
- Authorization is re-evaluated whenever membership changes, so a record that arrived
  before its author's admission is projected once the admission arrives.

### Pairing

1. Inviter: `pyxis federation invite --account <id>`. Creates the binding if needed (with
   a self-admission at `seq 1`), writes the auto-claim marker and a single-use invite
   that expires in 10 minutes. Prints a ticket: the federated account id, the inviter's
   node address, the invite id and a 32-byte secret. Treat it as a secret until it is used.
2. Joiner: `pyxis federation join --account <id> --ticket <t>`. The joiner names its own
   local account explicitly; that is its confirmation. It writes the marker, dials the
   inviter and proves knowledge of the secret, bound to both node ids. The inviter marks
   the invite used before it answers. Both derive the same six-digit code; the joiner
   prints it.
3. Inviter: `pyxis federation admit --account <id> --code <six digits>`. A person compares
   the code shown on the joiner. Only then is the admission record written.
4. The joiner polls the inviter, receives the signed membership records (every one the
   inviter holds, also those it learned at its own pairing and has not synced yet, D81),
   checks that its admission is among them, and binds its account. Normal sync starts with
   every member.

A local account that was bound to another federated account can only rejoin that one.
One join attempt runs at a time per core, and every dial is bounded (5 s), so a core that
was down cannot hold a join or a round open.

Every dial (records, pairing, media) goes through `network::connect`. A dial that times
out closes every connection this core holds to that peer, in both directions
(`federation/links.rs`). Reason: iroh 1.4.1 sends a new connection's handshake only to the
one path it last selected for that node id, and keeps that path while any connection to
the node id lives; a restarted peer has a new IPv6 port, so without the close every dial
to it went to the dead port for as long as the peer kept a connection open to this core.

A matching id, name, address or earlier device claim never grants anything. A second use
of a ticket, an expired ticket, a wrong code or a refused request writes no membership.

## Domain interface (for the library, sessions and media workers)

Module `services/pyxis/src/federation/domain.rs`. A domain is one `Arc<dyn Domain>` in the
list that `Federation::start` (`federation/engine.rs`) builds; add yours there. The engine
owns records, signatures, membership, sync, authorization by membership, durable storage
and conflict listing. The domain owns the meaning of its keys and values.

```rust
pub trait Domain: Send + Sync + 'static {
    /// Stable wire name. Never reuse a name. `membership` is reserved.
    fn name(&self) -> &'static str;
    /// Local durable writes this core authored for one bound local account. Called once
    /// per interval; must be idempotent and read committed state and `members` (the
    /// current members, this core included; D162) only.
    fn export(&self, account: &AccountId, members: &[NodeId]) -> Result<Vec<Export>, DomainError>;
    /// Shape and size check for a value from any peer. Err: the whole batch is refused.
    fn validate(&self, key: &str, value: &[u8]) -> Result<(), DomainError>;
    /// A rule on top of membership, e.g. "only the session host". Default: allow.
    fn authorize(&self, _author: &NodeId, _key: &str, _value: &[u8]) -> bool { true }
    /// Apply the authorized heads of one key to local state, after they are durable.
    /// Idempotent; also runs at start and after every membership change.
    fn project(&self, account: &AccountId, key: &str, heads: &[Head]) -> Result<Projection, DomainError>;
    /// Many keys at once (one imported batch, at most 256). Override to commit them in
    /// one store write; default: `project` per key.
    fn project_batch(&self, account: &AccountId, items: &[(String, Vec<Head>)]) -> Vec<Result<Projection, DomainError>>;
    /// Settle an open conflict explicitly: turn the chosen alternative into the value the
    /// engine writes as a successor of every head. Default: refuse (stage 2, see below).
    fn resolve(&self, account: &AccountId, key: &str, heads: &[Head], choice: &str) -> Result<Vec<u8>, DomainError>;
    /// How a value reads in `conflicts`. Default: JSON if it parses, else text or size.
    /// Membership changed or the engine opened: the nodes with an effective, durable
    /// removal (stage 3 trait change, sessions). Default: nothing.
    fn membership(&self, account: &AccountId, removed: &[NodeId]);
    fn describe(&self, value: &[u8]) -> serde_json::Value;
}

/// The id of one alternative: hex of the first 16 bytes of BLAKE3(value).
pub fn alternative_id(value: &[u8]) -> String;

pub struct Export { pub key: String, pub value: Vec<u8>, pub basis: Basis }
pub enum Basis {
    /// Written without knowledge of other heads (an append, a listen).
    Independent,
    /// A successor of exactly these head versions (an edit of what was projected).
    Supersedes(Vec<Version>),
    /// A successor of this core's own latest records of the key, and of nothing else
    /// (stage 3 trait change, sessions). For a key with one writer.
    OwnLatest,
}
pub struct Head { pub author: NodeId, pub version: Version, pub value: Vec<u8> }
pub enum Projection { Applied, Unchanged, Conflict(String) }
```

Rules for a domain:

- Export is how a local write enters federation. The engine writes a new record only when
  the log does not already carry the exported value. An `Independent` value (an append) is
  carried by any authorized record of its key, so a value that a resolution superseded is
  never written again. A `Supersedes` value is carried by a current authorized head. A
  post-removal record carries nothing (D101): a local principal's write that a removed
  core also recorded past its removal is still this core's to export. A domain never
  exports what its projector wrote, so a removed peer's write is never re-authored: the
  listen domain exports only rows its own principals wrote, and a principal that sends a
  listen this core already holds from the projector vouches for it (a `vouched` row in
  `listenConflicts`, exported like evidence). After an export the engine projects every
  key it wrote, so a local write that is concurrent with a held head is merged or listed
  at once.
- Conflicts are what projection says. `conflicts` lists a key with different heads only
  while its latest projection returned `Projection::Conflict`. The listing reads current
  state: before it answers, the engine projects every listed key again, so a local write
  that settled one (a cancel, a continue, an accept on retry) drops it at once, with no new
  record and no restart. A domain that merges
  concurrent heads deterministically (an add-wins set) returns `Applied` or `Unchanged`
  and the key is not listed. Each listed head carries its `alternative_id`.
- Resolution (stage 2 trait change). `Engine::resolve(account, domain, key, choice)` reads
  the authorized heads, calls `Domain::resolve`, checks the result with `validate`, and
  writes it as `Supersedes(every head)` in one state commit that is refused when the heads
  changed since the read. Then it projects the key. The default hook refuses, so a
  domain without conflicts needs no code. `pyxis federation resolve --account --domain
  --key --choice` and the public conflict RPC (stage 2 library) call it.
- `OwnLatest` (stage 3 trait change, D60) is for a key that only one core writes, such as
  a session summary written by its host. `Log::write` resolves it to the heads among this
  core's own records of the key. A head by any other author is never superseded: it stays
  a concurrent head, and the domain sees two claims and goes through its conflict path.
  It is carried only by what this core wrote last, and only while that is one record
  (D122), so a value that returns to an earlier
  state is written again. It is not resolved at export time to every head: a head from
  another core can arrive between the local commit and the export, and the write would
  then claim to have seen it. Register edits (the library) must not use it; they capture
  their basis when they commit.
- A deletion is an `Export` whose value is the domain's tombstone. The engine never
  infers deletion.
- `project` must not block on the network and must not hold its own lock across calls.
  `Projection::Conflict` keeps the key in `conflicts` until a later pass returns
  `Applied` or `Unchanged`.
- A domain that needs bytes (media) adds a byte channel beside `sync.rs` with a
  per-request authorization; it never puts bytes into record values.
- Keys and values must be canonical: two cores that mean the same fact produce the same
  bytes. The listen domain serializes `JournalEvent` with its fixed field order and
  `validate` refuses any value that does not re-serialize to itself.
- Size limits: key 1 KiB, value 256 KiB, frame 1 MiB, round 512 records by default.

The listen domain (`federation/listen_domain.rs`, about 180 lines with its batch path) is
the worked example.

## Operating

| Setting | Default | Meaning |
|---|---|---|
| `PYXIS_FEDERATION` | off | `on` starts the engine. Off: no endpoint, no file, no socket |
| `PYXIS_FEDERATION_BIND` | `0.0.0.0:0` | UDP address of the iroh endpoint |
| `PYXIS_FEDERATION_RELAY` | `n0` | `disabled`: direct addresses only (LAN, tests) |
| `PYXIS_FEDERATION_INTERVAL_MS` | 2000 | Time between rounds and join polls |
| `PYXIS_FEDERATION_ROUND_LIMIT` | 512 | Records one round sends in one direction |
| `PYXIS_FEDERATION_INVITE_SECONDS` | 600 | Ticket and pending-join lifetime, at most 600 |
| `PYXIS_FEDERATION_SEND_DELAY_MS`, `PYXIS_FEDERATION_REPLAY_ALL` | 0, off | Test settings: slow a round, resend everything |
| `PYXIS_FEDERATION_EXPORT_DELAY_MS` | 0 | Test setting: pause at the start of each export pass, as slow as a large library's first export. Exports tick on their own task, so the network loop keeps accepting connections meanwhile (D93) |
| `PYXIS_FEDERATION_PAUSE_FILE` | unset | While this file exists the core starts no sync round or media pass and refuses incoming rounds and byte requests: federation pauses without stopping the core (D80). Tests use it to cut two running cores apart (limit A) |
| `PYXIS_FEDERATION_MEDIA_TURN_BYTES` | 268435456 | Bytes one media pass fetches per account before it pauses (at least 4096) |
| `PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES` | 8589934592 | Bytes all unfinished media transfers of one account may hold |
| `PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS` | 0 | Test setting: pause before each 64 KiB chunk this core serves |
| `PYXIS_FEDERATION_MEDIA_HOLDS`, `_SERVES`, `_STREAMS_FROM_PEERS` | on | This core's media capabilities (D110) |
| `PYXIS_FEDERATION_MEDIA_RESERVE_BYTES` | larger of 10 GiB and `_RESERVE_PERCENT` | Free space copies always leave on the media filesystem (D111) |
| `PYXIS_FEDERATION_MEDIA_RESERVE_PERCENT` | 5 | Percentage of the media filesystem kept free when no byte reserve is set |
| `PYXIS_FEDERATION_MEDIA_LIMIT_BYTES` | none | Hard limit on the bytes of copies this core keeps; the storage setting overrides it and the two reserve settings (D158) |

`pyxis federation --state-dir <dir> <command>` talks to the running core:
`status`, `invite --account`, `join --account --ticket [--label]`, `join-status --account`,
`admit --account --code`, `refuse --account --code`, `remove --account --node`,
`conflicts --account`, `readiness --account`, `media --account`,
`media-permit --account (--file <id> | --provenance <kind>) [--forbid] [--dry-run]`,
`media-storage [--limit <size|unlimited>] [--reserve <size|default>]` (this core's storage
setting, D158; no flags shows it). `--account` is always the local account id on that core.

## Partition limits

Each limit names the operation that must wait and the operations that keep working.

**A. Handoff from an unreachable host must wait.** Counterexample: cores X and Y, one
account. Session S plays on X. The network between X and Y fails. A person on Y asks to
take over S. Y cannot tell "X is down" from "X is still playing to a room". If Y takes
the queue, two hosts play one session. So the take-over waits for X's durable release
record: `session.handoff` on Y answers `pending` and keeps answering it, durably, until
X's release or refusal arrives; no timeout turns it into a release. Everything else on Y
still works: Y creates and plays its own sessions, browses and edits the library and
records listens; X keeps playing S. Reproduced by
`a_takeover_from_an_unreachable_host_waits_while_both_cores_keep_working`
(`services/pyxis/tests/federation_sessions.rs`): X and Y are cut apart with
`PYXIS_FEDERATION_PAUSE_FILE`; Y's request stays `pending` while Y creates a session,
adds an album, edits its tags and plays that album's track in its own session, and X
keeps S; after the heal Y
holds the queue and X is empty. If X never returns, S can never be taken over: its view
on Y stays read-only, and the way forward is to cancel, continue from the view and
remove X (`a_removal_that_reaches_a_stale_peer_late_settles_its_views`,
`continuing_from_a_cut_off_host_leaves_its_session_whole`,
`a_takeover_cancelled_while_the_host_is_cut_off_never_moves_the_queue` in
`federation_sessions_settle.rs`). Two targets that ask during the partition get one release and one
`superseded` (`two_cores_take_one_session_during_a_partition_and_exactly_one_wins`).

**B. A partitioned peer cannot learn a revocation, and delivered copies cannot be
retracted.** Counterexample, reproduced by
`a_stale_member_keeps_a_removed_peers_write_that_the_remover_rejects`
(`services/pyxis/tests/federation_revocation.rs`): A, B and C share an account. B and C
are stopped. A removes C with `until = n` and stops. C and B start; C, which cannot reach
A, records listen L at `n + 1`. B still sees C as a member, accepts L and projects it. A
starts; B and C learn the removal from A. Final state: B's journal keeps L and B lists it
as post-removal; A stores L as evidence but never projects it. Removal waits for nothing;
every core keeps recording its own listens throughout. The same test first shows a
forwarded write: C's listen reaches A through B alone, while A was down when C wrote it.
A removed member that admits a joiner without knowing it was removed is the same limit:
the joiner and its writes are accepted by that member and by nobody who knows the removal
(`an_admission_by_a_removed_member_is_never_accepted`).
The cut is visible where the write is missing (D103): `account.conflicts.list` names every
record a removed core wrote past its removal's `until` that this core does not show, as an
entry with `postRemoval` records (author, seq, the value; for a listen also its event id,
device and time) and no alternatives, and readiness counts it under `conflicts`. A listen
is listed when the journal lacks it; any other record when no authorized record of its key
holds the same value. The same happens when a removal cuts a write that another survivor
already held: a core's write reaches one survivor, the core goes, and a survivor that never
received it removes the core below it. For a listen (campaign seeds 267, 2966, 3389, 4761
and 9632 under `pyxis-fedsim-gen-3`; plan `a_cut_listen_is_listed_where_it_is_missing`)
that survivor lacks the listen. For an album merge (seed 147; plan
`a_cut_album_and_manifest_are_listed`) every member settles on the album id of a core
that stayed, and the gone core's media manifest is never copied, although a survivor holds
verified bytes of it. The removal is what must wait to keep such a write everywhere:
remove a gone core after a sync round between the survivors (D98).

**C. A write stored only on a destroyed disk is lost.** Counterexample, reproduced by
`a_write_on_a_destroyed_disk_is_lost_and_readiness_said_so`: A and B share an account.
B is stopped. A records listen L. A's state directory is deleted. B never receives L.
Before the deletion, `pyxis federation readiness` on A reported one unsent write. No
protocol can replicate a write to a peer that is not reachable before the disk is gone.

**B for bytes. A holder that has not heard a removal still serves the removed peer.**
Counterexample, reproduced by
`a_holder_that_has_not_heard_a_removal_still_serves_the_removed_peer`
(`tests/federation_media_revocation.rs`): A, B and C share an account and B holds a copy.
B and C stop; A removes C and stops. B and C start without A. B still sees C as a member
and serves it the copy; C plays it. When A returns, B learns the removal and refuses C from
then on, but the delivered copy cannot be taken back. Nothing waits; the remover cuts its
own transfers at once (`a_removed_peer_gets_no_bytes_on_a_live_or_a_fresh_connection`).

**C for bytes. Permitted bytes held only on a destroyed or retired core are lost.**
Readiness says so first: `an_origin_is_not_ready_while_its_only_other_copy_is_released_or_partial`
and `only_permitted_files_are_announced_and_readiness_counts_what_no_peer_holds` show the
origin reporting its bytes as unreplicated while its only other copy is a partial file, a
manifest or a released copy. Playback of every copy elsewhere never waits.

**Bounded provider wait (D88). Offline, a track whose best candidate is a provider stream
waits up to the plugin call timeout before its local copy plays.** Counterexample: a track
has a lossless provider candidate and a lossy local file; the core is offline, or the
plugin hangs. Quality first picks the provider; `/stream` waits for the plugin call
timeout (30 s by default), then serves the local file and names it in
`x-pyxis-candidate-id`. The wait is bounded and visible, never silent. Reproduced by
`a_provider_that_never_answers_falls_back_to_the_local_copy_within_its_timeout`
(`tests/stream_fallback.rs`). Tracks without a better provider candidate play the local
file at once; a failure after upstream bytes started is returned, not replaced.

**F. A device continued on two partitioned cores has two tokens.** Counterexample: cores
A, B and C; A is switched off for good; B and C cannot reach each other. A person
continues device X on B, and another person continues X on C. Neither core can know of the
other continuation, so both issue a token for X and both accept X's listens (each listen
still counts once: its id is the record key). When B and C meet, `device/X` lists two
continuations as a conflict; revoking X on either core removes both tokens. Only the
second continuation would have to wait, and nothing else does. Reproduced by
`two_partitioned_survivors_both_continue_a_device_and_list_it` (`federation_devices.rs`).

**D. A conflicting listen payload stays a conflict.** Two cores accept one event id with
different content while apart (`a_conflicting_listen_is_listed_on_both_cores_and_counted_once`
in `federation_sync.rs`). Each core keeps the payload it accepted first, counts the event
once, and lists both payloads with their authors under `conflicts`. Nothing waits; a
person resolves it later through `account.conflict.resolve` or `pyxis federation
resolve`, on any core, and the count stays one (D58).

**E. Two cores can host one speaker while partitioned.** Counterexample, reproduced by
`one_speaker_has_one_host_core_and_two_are_listed_not_settled_silently`
(`services/pyxis/src/sessions/remote_tests.rs`): A hosts an output session for a Sonos
speaker. C cannot see A's summary and creates its own output session for the same
speaker. After the heal both cores list the pair as a conflict. Neither is stopped
automatically, because stopping one may silence the music that is actually playing; a
person retires one. Without a partition the second core is refused
(`session.outputHeldByPeer`). Nothing else waits.

**G (closed by D120). A core restarted from an older copy of its disk once forked its
log.** Counterexample (campaign seed 589 under `pyxis-fedsim-gen-1`, kept as the plan
`restored_disk_hears_a_stale_member_first` in `federation/simulation/regressions.rs`):
cores A, B and C. A copy of A's disk is taken. A writes record r, which reaches C only.
A's disk is replaced by the copy and A restarts; it hears B first, which never received r.
A records listen L. Before lanes, L took r's position: C never got L, A and B never got r,
and no core listed the fork. Now A's restart opens a fresh lane, so L sits on it at seq 1;
C sends r back to A (A's summary of the old lane stops below r) and L reaches C. Every
record of both starts reaches every core and each listen counts once. Nothing waits.
`a_restored_core_keeps_every_record_of_both_starts` (`tests/federation_restore.rs`) runs
it with real processes: a copy of a running core's state directory, a listen that reaches
one peer, a kill, the restored copy started while only the stale peer is reachable, and a
new listen. It fails on 1301830 (the listens never meet) and passes with lanes. A fork that
only a cloned key or a buggy writer can make is kept and listed (D121).

## Readiness before retiring a core

`pyxis federation readiness --account <id>` separates what a switch-off would lose from
what it would cost (D90). `ready` is `true` exactly when `blockers` is empty. `consequences`
never block. `summary` says every blocker and every consequence in a sentence, so nothing
is silent. `checks` keeps every earlier check, each marked `blocking`.

Blockers (something only this core holds would be lost):

| Check | Meaning |
|---|---|
| `membership` | This core is not a current member, so nothing can be judged |
| `unsentWrites` | A record this core holds that no other current member confirms on a new stream for this check (D135), or a local write not exported yet |
| `unreplicatedPermittedBytes` | Judged as if this core were gone (D76): bytes and versions of every current permitted version on this core (its offered originals, its copies of current offers) that no other current member holds; a version a better one of the same (origin, track) supersedes is never copied and is a consequence instead (D94) by an unreleased held record plus fresh peer confirmation of the signed digest. This core never counts, as holder or origin; a manifest on a peer or a partial file proves nothing |
| `unsettledSessions` | A session playing here (the music would stop, and a summary carries no live position, D67), a release no target accepted yet, or this core's request still `pending` or released into a busy target (limit A) |
| `conflictsOnlyHere` | A listed conflict with a record that no other current member holds |

Consequences (nothing is lost from the account, but something changes):

| Field | Meaning |
|---|---|
| `tracks.<reason>` | Library tracks (those a live album links, D85) that no other member can play, by reason, with a count and this core's bytes of them: `excludedByPermission` (bytes here that may not be copied), `providerOnly` (only provider streams; another core plays them with its own plugin or not at all), `missing` (nothing playable anywhere), `notCopied` (a permitted copy not made yet; its bytes are also a blocker) |
| `filesStayingBehind.<origin>` | Ready files whose permission does not allow a copy, by origin, with files and bytes (`soulseek`, `unknown`, `operatorImport`, `mirror`). The permission is each file's own: the one policy (`media::provenance::default_replication`) sets it, an operator grant changes it; readiness never decides by kind. Permitted files are never here: until a peer holds them they are the `unreplicatedPermittedBytes` blocker |
| `supersededVersions` | Permitted versions on this core that a better version of the same (origin, track) supersedes (D72), with files and bytes: nobody copies them, and the track stays playable from the current version (D94) |
| `sessionsToContinueFromViews` | Paused or stopped sessions hosted here that hold a queue; every peer holds their summary and continues them with `session.continue` |
| `conflictsListedOnlyHere` | Projection-only listings (an id held by another local account) and equivocation evidence; the records stay on the peers |

The earlier `excludedOrUnavailableTracks`, `unresolvedSessions` and `conflicts` checks stay
in `checks`, with `blocking: false`.

The report is evidence, not a lock: a core may still be switched off, and limit C says
what is lost.

## Attribution

The record, version-vector and pairing designs follow `nodes/reader-node` in the Comics
repository (`~/code/sandbox/comics`, commit `1e29503e25163b96ce65947e5827b96a24df7255`,
files `records.rs`, `sync.rs`, `pairing.rs`, `state.rs`, `signing.rs`). That repository has
no license file; it is the same owner's project. No Comics code is imported and Pyxis builds
without that checkout. Comics' reading progress, global group membership and content
forwarding are deliberately not carried over: Pyxis membership is per account and records
carry only domain facts.

## Real-process matrix

`tools/federation-matrix/run` (`just federation-matrix`) runs three real cores, each in its
own network namespace on a bridge with no route out, inside an unprivileged user namespace.
Two accounts overlap in names and ids; one core has no grant for the second account. Each
core is stopped in turn while the other two are cut apart with nftables, edited, healed and
checked against the driver's own ledger of acknowledged operations; then kill -9, handoff,
revocation, refusal and client scenarios run. `tools/federation-matrix/relay` runs one
pairing and sync pass in the default n0 relay mode with no direct path, and
`tools/federation-matrix/trial` runs the migration and rollback trials on reflinked copies
of a real v2 snapshot. Each writes a redacted evidence file: counts, digests and timings.
