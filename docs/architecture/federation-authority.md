# Federation authority

Status: stage 1 (M17) replicates the listen journal. Stage 2 (M18) adds the library
domain, albums first (U69), and the media mirror (M20, U76–U78). Every other domain is
local-only until its own unit lands.
This document is the authority specification for every stage:
a later domain must fit the rules here or change this document in the same commit.

Decisions: D41âD59 in `work/items/active/20260821123211-pyxis-v2-rewrite/plan.md`.

## What federation is, and what it is not

Federation makes each Pyxis core a peer for one account. Each core is usable alone. Pairing
another core adds a peer for that account. There is no primary, no promotion step and no
hidden coordinator. When a core is switched off for good, the other peers keep the facts
they already hold and keep accepting new local writes.

Federation is not failover. No core takes over another core's role, sessions, plugins,
credentials or byte cache. A client keeps talking to the core it is paired with. A peer
replicates facts that follow the account; everything else stays where it was made.

Rules that hold for every domain:

1. Local first. Local browsing, playback, RPC and startup never wait for a peer, a dial, a
   relay or the internet. Federation runs on background tasks. A network wait never holds
   the ProseQL store lock or the federation state lock.
2. Opt-in. With `PYXIS_FEDERATION` unset, the core opens no endpoint, writes no federation
   file and answers every RPC exactly as before. The public RPC contract is unchanged in
   this stage (`pyxis-rpc-v4`).
3. Per account. A federated account is an explicit binding of one local account to one
   random 32-byte federated account id (D42). Membership, records, conflicts and
   authorization are per binding. A local account id or name never decides anything.
4. Absence proves nothing. A record that a peer does not send, a snapshot that omits a row,
   or a peer that is unreachable never deletes local data. Deletion is an explicit,
   signed tombstone record in the domain that owns the row (D51).
5. Nothing secret leaves the core. Device and API tokens, pairing codes, plugin
   credentials, `credentials.key`, sealed cursors and stream tokens, the node key and the
   byte cache are local-only.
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
| Devices (principals, token hashes) | `devices` | A grant on one core is not a grant on another (rule 5) |
| API tokens | `apiTokens` | As devices |
| Device pairing codes | in-memory `PairingRegistry` | One-time local secrets |
| Federation invites, pending joins, node key | `federation/state.json`, `federation/node.key` | Local secrets and local decisions |
| Plugin credentials | `pluginCredentials`, `credentials.key` | Provider credentials are never copied (goal) |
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
| `sessions` (summary and handoff only) | `sessions` | 3 |
| permitted media bytes | `media` mirror | M20, built |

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
  as evidence and not projected; a projected row is never retracted (limit B).
- Conflict: two authorized records with one event id and different canonical content.
  `pyxis federation conflicts --account <id>` lists both payloads with their authors.
  Each core keeps the payload it committed first in `listenEvents`. Neither payload is
  counted twice and neither is dropped.
- Collision: an imported event id already used by another local account on this core is
  not imported (the store refuses cross-account ids). It is listed as a conflict without
  naming the other account.
- Recovery: none needed for duplicates. A conflict needs a person; a resolution record is
  future work (stage 2 adds the generic resolve operation).

### Local-only collections

| Collection | Writer | Account key | Rule |
|---|---|---|---|
| `accounts` | `Accounts::open`, `account.create` | none (unscoped) | Local. Binding names the federated id |
| `devices` | `auth.device.claim`, `auth.device.pair`, `account.create` | local account | Local. Auto-claim guard (below) |
| `apiTokens` | `auth.token.create/revoke` | local account | Local |
| `pluginCredentials` | `plugin.config.set/remove` | local account | Local, sealed by `credentials.key` |
| `mediaFiles` | media store, fidelity upgrades, `media import-local`, the media mirror | local account | Local rows with provenance and permission (D70); bytes only by the media mirror |
| `trackCandidates` | library add, fidelity upgrades, the media mirror | local account | Local, with provenance; a plugin candidate is a provider stream and never copies |
| `fidelityUpgradeJobs` | fidelity upgrader | local account | Local |
| `sessionCommandReceipts` | sessions | local account | Local |
| `playlistCommandReceipts` | library playlists | local account | Local |
| `replicaPending`, `replicaBasis` | register edits and projection (D54) | local account | Local; the captured basis of an edit and the last projected value per key |
| `libraryRetired` | album removal, projection of removals and aliases | local account | Local rows that every core derives from replicated values |

### Stage 2: library (M18, D53âD59)

**Register edits (D54).** Every replicated library row is a register: one key whose value
a local edit replaces. A register edit commits, in the same ProseQL commit as its rows, a
local-only `replicaPending` row with the new value and the versions of the basis it was
made on. Projection commits a local-only `replicaBasis` row (the merged value and the
versions of every head it merged) with the rows it writes. Export sends each pending value
exactly as `Supersedes(captured basis)`; it never reads the current heads, because a peer's
head can arrive between the commit and the export. While a key has a pending row its
projection writes nothing. A head authored by this node with the pending value settles
the row; a head authored by this node whose value is an earlier value of the same
unexported run is folded into the basis. A peer's head is never folded, even with an
identical value, and an identical peer value does not carry this core's export unless it
covers the whole captured basis. Lock order: library mutation, then the replica lock.

**`albums`, `albumTracks`, `albumSourceRefs`, `tracks`** (domain `library`, keys `album/â¦`)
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
  tags merge as an observed-remove set (dots: a per-core random origin and a counter), so
  concurrent tag edits never conflict and an unseen add survives a removal. Other facts
  come from the canonical value. The merge is deterministic: every core shows the same.
- Deletion: `remove_album` commits, with its deletes, a `libraryRetired` tombstone per id
  and the `Removed` value. A removal concurrent with a live value loses (D56): the album
  stays everywhere and the key is a listed conflict. A peer that lacks the album proves
  nothing; a stale peer that replays an old live record cannot undo a removal
  (`a_stale_peer_replaying_an_old_album_cannot_undo_its_removal`).
- Aliases: the losing core deletes its old album and link rows, points its track
  candidates at the canonical tracks and writes a tombstone with the successor for every
  album and track alias. Every core writes the alias tombstones, so a listen, playlist or
  queue that names an old id resolves through `get_track`.
- Conflict: live values that disagree on facts other than ids, added-at and tags, or a
  removal concurrent with an edit. The projected value is the canonical one. `resolve`
  with the removal's alternative removes the album; with a live alternative it keeps that
  value's facts and the merged tags and aliases.
- Collision: a value whose album or track id belongs to another local account on this
  core is not projected; the key is listed as a conflict without naming that account.
- Recovery: re-adding a removed album is a new edit whose captured basis is the removal.

**`shelves`, `playlists`, `bookmarks`, `feedback`, `stations`, `matchOverrides`,
`settings` (account scope)** follow the same register rule. A station or source ref is
playable only on a core that has the named plugin; elsewhere it is reported as
unavailable, never hidden.

### Stage 3: sessions (not built)

**`sessions`**
- Writer: only the host. A session is hosted by one device on one core (D3). Under
  federation the authority is the pair (host core node id, session id). Another core may
  show a read-only summary.
- Replicated fields: name, host core, queue, cursor, transport, position, repeat, shuffle
  and a monotonic host lease counter. Not replicated: output refs, sleep timer internals,
  receipts.
- Merge: host-authoritative. A record about a session is valid only when its author is
  the host core named by the current lease. Other cores never merge state into it.
- Handoff: today `handoff` (sessions/mod.rs:925) checks local socket reachability and
  rewrites both sessions in one local mixed batch. Across cores this becomes two steps:
  the source host commits a durable release record (queue moves out, lease counter +1),
  then the target host commits an acquire record that names that release. Until the
  target sees the release, the handoff waits (limit A).
- Deletion: `session.retire` and 30-day expiry stay host-local. A peer never infers a
  retired session from absence.
- Conflict: two acquire records for one release are a conflict; the earlier host keeps
  playing; the conflict is listed.

### Media (M20, D70âD79)

Bytes replicate only through the media mirror, which checks per file that its provenance
and permission allow a copy. Bytes travel on their own federation channel, never through
plugin stdio (D8) and never inside a record value.

**Provenance and permission (U76, D70, D79).** Every `mediaFiles` row and every candidate
states where its bytes came from and whether a peer may receive a copy:

| Provenance | Written by | Default permission |
|---|---|---|
| `unknown` | rows from before D70 without evidence (see below) | local only; never copied by default |
| `operatorImport` | `media import-local` (the operator's own files) | replicate |
| `providerDownload` | fidelity upgrades (Soulseek) | local only (D79); no switch |
| `providerStream` | every plugin candidate | never: no bytes of ours exist |
| `mirror` | the media mirror | relay only, under the origin's signed manifest |

The policy is one function, `media::provenance::default_replication`; `providerDownload`
is one arm of it. An operator grants or takes back permission per original file
(`pyxis federation media-permit --file`) or for every original of one kind
(`--provenance operatorImport|providerDownload|unknown`, with `--dry-run` listing the
files and bytes first); taking back a grant marks the file `withdrawn`.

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
   and the offer still current with the same proof. Then rename, row, candidate (U76). A
   wrong digest or an overlong stream discards the partial and skips that holder for that
   version for 10 minutes. The copy a new version replaces is released only now.

A crash at any step is finished by the next pass. Peer choice and back-off are in-memory
hints and never order a fact.

**Playback (D75).** A peer is never a playback candidate. A copy is a local candidate only
after step 3, so candidate resolution, listings, the output path and `/stream` see the same
set, a manifest or a partial is never listed as playable, and a peer that never answers
delays nothing. A track with no playable candidate here is `unavailable`. The
quality-first rule that ranks provider candidates is unchanged (`resolve_best`).

## Client outboxes and snapshots

The worker (`clients/app/src/worker`) has two outbox kinds:

| Kind | Server authority | Federation effect |
|---|---|---|
| `listen.append` | `listen.events.append` on the paired core | The core commits, then exports a record. The client never talks to a peer |
| `session.command` | `session.command.run` on the paired core, for a session it hosts or routes | Unchanged; sessions are not federated in stage 1 |

Evidence a federation stage must respect:

- `sync.ts` pulls albums and sessions before it drains the outbox. `database.ts:345`
  `applyRemoteAlbums` skips rows whose revision is equal or lower and deletes local albums
  absent from the snapshot. `sync.ts` settles a session command as `Removed` when the
  session is absent from the list.
- Therefore a successful snapshot from a core that is merely stale (a peer that has not
  received the album or session yet) would delete client rows. Rule: a worker database is
  bound to one core. The worker database name is one constant per browser origin
  (`proseql-engine.ts:156`), so two cores at two origins already get two databases. A
  client that changes the core it talks to must open a new database; it must never apply
  one core's snapshot over another core's rows. Album revisions are core-local and must
  never be compared across cores.
- A listen that a core rejects with `listen.eventIdConflict` (because a peer's payload
  for that id arrived first) is reported to the client and dropped from its queue
  (`listen-sync.ts`). That conflict is explicit, but the client payload is not kept on
  the server. Follow-up: keep it as conflict evidence (plan Deferred).

## Relevant RPCs

| RPC | Authority | Federation |
|---|---|---|
| `listen.events.append` | local principal, own device events only | exported after commit |
| `listen.journal.list`, `listen.history.list` | local principal | reads local projection, never waits for peers |
| `auth.device.claim` | anyone while one account exists | refused for a bound or joining account (guard) |
| `auth.device.pair`, `auth.pairing.create`, `auth.token.*` | local | local only |
| `account.create`, `account.list`, `account.settings.*` | local | settings account scope in stage 2 |
| `library.*` writes | local principal | stage 2 |
| `session.*`, `output.*` | host / local | stage 3; outputs never federate |
| `plugin.config.*` | local | never federates |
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

A record is `{ account, domain, key, version, author, seq, value, signature }`.

- `account`: the federated account id.
- `domain`: a stable name (`membership`, `listen`, later `library`, ...). Never reused.
- `key`: up to 1 KiB of UTF-8 chosen by the domain.
- `version`: a per-key version vector (`BTreeMap<NodeId, u64>`). It tells concurrent from
  causal. It is never compared with a clock.
- `author`, `seq`: the author's node id and its position in the author's own log for
  this account. Every author log is contiguous from 1.
- `value`: up to 256 KiB of canonical bytes chosen by the domain.
- `signature`: Ed25519 by the author over the domain-separated canonical encoding of all
  other fields (`pyxis/federation/v1/record`).

The forwarding peer is authenticated by the QUIC connection. The original author is
authenticated by the signature. A record keeps the same signature on every hop.

### Sync

Each round opens one stream per (peer, binding). Each side first checks that the other is
a current member (a refused peer gets only the signed membership records about itself and
their authors' admissions, so it learns its removal); then each sends a summary: for every
author, the highest contiguous `seq` it holds durably. Each side then sends the records
above the other's summary, in `seq` order per author, then an end frame. The receiver
verifies, stores and fsyncs each batch, then projects it. There are no acknowledgements
and no send cursor: the next round starts again from durable summaries. A lost
acknowledgement, a dropped stream or a restart mid-round only repeats work. Import is
idempotent: a record at or below the held `seq` is skipped; a different record at a held
`(author, seq)` is equivocation and is kept as evidence, not applied.

Rounds run every interval in both directions, are bounded in records and bytes, and run
on background tasks. QUIC flow control and bounded frames give backpressure.

### Membership

Membership is itself a domain. Key: member node id. Values:
`Admitted { label, since, addrs }` and `Removed { until }`.

- A record by author `a` at `seq s` is authorized when some admission of `a` has
  `since <= s` and every removal of `a` that is not causally before that admission has
  `until >= s`. A removal concurrent with an admission wins.
- `until` is the remover's held `seq` for the removed author. Records above it are stored
  (so logs stay contiguous) but not projected, and are listed by `conflicts`.
- Any member may invite, admit and remove (no founder rights). A removed core can return
  only through a fresh pairing; its new admission has a new `since`.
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
4. The joiner polls the inviter, receives the signed membership records, checks that its
   admission is among them, and binds its account. Normal sync starts with every member.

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
    /// per interval; must be idempotent and read committed state only.
    fn export(&self, account: &AccountId) -> Result<Vec<Export>, DomainError>;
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
}
pub struct Head { pub author: NodeId, pub version: Version, pub value: Vec<u8> }
pub enum Projection { Applied, Unchanged, Conflict(String) }
```

Rules for a domain:

- Export is how a local write enters federation. The engine writes a new record only when
  the log does not already carry the exported value. An `Independent` value (an append) is
  carried by any record of its key, so a value that a resolution superseded is never
  written again. A `Supersedes` value is carried by a current authorized head. A value in
  a stored post-removal record is always carried. So a value the projector wrote is never
  exported again as a local write, and a removed peer's write cannot be laundered by
  re-authoring it. After an export the engine projects every key it wrote, so a local
  write that is concurrent with a held head is merged or listed at once.
- Conflicts are what projection says. `conflicts` lists a key with different heads only
  while its latest projection returned `Projection::Conflict`. A domain that merges
  concurrent heads deterministically (an add-wins set) returns `Applied` or `Unchanged`
  and the key is not listed. Each listed head carries its `alternative_id`.
- Resolution (stage 2 trait change). `Engine::resolve(account, domain, key, choice)` reads
  the authorized heads, calls `Domain::resolve`, checks the result with `validate`, and
  writes it as `Supersedes(every head)` in one state commit that is refused when the heads
  changed since the read. Then it projects the key. The default hook refuses, so a
  domain without conflicts needs no code. `pyxis federation resolve --account --domain
  --key --choice` and the public conflict RPC (stage 2 library) call it.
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
| `PYXIS_FEDERATION_MEDIA_TURN_BYTES` | 268435456 | Bytes one media pass fetches per account before it pauses (at least 4096) |
| `PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES` | 8589934592 | Bytes all unfinished media transfers of one account may hold |
| `PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS` | 0 | Test setting: pause before each 64 KiB chunk this core serves |

`pyxis federation --state-dir <dir> <command>` talks to the running core:
`status`, `invite --account`, `join --account --ticket [--label]`, `join-status --account`,
`admit --account --code`, `refuse --account --code`, `remove --account --node`,
`conflicts --account`, `readiness --account`, `media --account`,
`media-permit --account (--file <id> | --provenance <kind>) [--forbid] [--dry-run]`.
`--account` is always the local account id
on that core.

## Partition limits

Each limit names the operation that must wait and the operations that keep working.

**A. Handoff from an unreachable host must wait.** Counterexample: cores X and Y, one
account. Session S plays on X. The network between X and Y fails. A person on Y asks to
take over S. Y cannot tell "X is down" from "X is still playing to a room". If Y takes
the queue, two hosts play one session. So the take-over waits for X's durable release
record. Everything else on Y still works: Y browses, plays its own sessions and records
listens; X keeps playing S. (Stage 3. Today `handoff` already refuses an unreachable
source with `SourceUnreachable`.)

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

**D. A conflicting listen payload stays a conflict.** Two cores accept one event id with
different content while apart (`a_conflicting_listen_is_listed_on_both_cores_and_counted_once`
in `federation_sync.rs`). Each core keeps the payload it accepted first, counts the event
once, and lists both payloads with their authors under `conflicts`. Nothing waits; a
person resolves it later (no resolve operation exists yet).

## Readiness before retiring a core

`pyxis federation readiness --account <id>` answers `ready: true` only when all hold:

| Check | Stage 1 meaning |
|---|---|
| Unsent writes | Every record this core holds is covered by the last durable summary of at least one other current member, and every local listen is exported |
| Unreplicated permitted bytes | Judged as if this core were gone (D76): bytes and versions of every permitted version on this core (its offered originals, its copies of current offers) that no other current member holds by an unreleased held record for the signed digest. This core never counts, as holder or origin; a manifest on a peer or a partial file proves nothing |
| Excluded or unavailable tracks | Each library track that no other member holds a copy of, by reason: `notCopied`, `excludedByPermission`, `providerOnly`, `missing`; counts and the first 100 track ids |
| Unresolved sessions | Count of sessions hosted on this core for the account; sessions are not federated: any session is not ready |
| Conflicts | Count of open conflicts and post-removal records; any is not ready |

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
