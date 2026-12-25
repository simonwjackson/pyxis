---
title: "Pyxis v2: account-scoped music service with plugin sources and offline clients"
type: feat
status: active
date: 2026-08-21
verify_command: "just verify"
---

# Pyxis v2: account-scoped music service with plugin sources and offline clients

## Summary

Rebuild Pyxis from nothing as a Rust core service that owns accounts, library, playback
sessions, matching, and sync, with every music provider moved out to a TypeScript plugin
that talks a documented wire protocol. Clients are offline-first and read through a
headless worker data plane. The visual interface is explicitly not built here.

---

## Session Resumption Protocol

This plan is executed across a long session that will compact many times. Conversation
history is not durable. This document is.

On resuming with no memory of prior turns:

1. Read this document top to bottom. It is self-contained.
2. Treat every entry in `Decision Log` as settled. Do not re-litigate. If a decision
   looks wrong, raise it with the user rather than quietly changing course.
3. Run `git log --oneline -20`. Landed commits are the only truth about progress.
4. Read `work.md` for the current milestone pointer.
5. Resume at the next unit in `Shipping Milestones` execution order whose commit does not
   exist. Execution order is the milestone table, not numeric U-ID order.

When implementation contradicts the plan, edit the plan in the same commit that
contradicts it, and note the change in the commit body. A stale plan is worse than no plan.

---

## Problem Frame

Pyxis v1 works but has three structural faults that cannot be fixed incrementally.

State ownership is inverted. Mutable singletons hold player and queue truth, and a
persistence layer tries to save and rehydrate them. Eight of the most recent commits on
`legacy` fix restore, recovery, or stale-state bugs. `ARCHITECTURE.md` on `legacy`
describes its own playback authority modules as "intentional transitional adapters".

Provider code is welded into the core. Pandora and YouTube Music are compiled in, so the
service cannot start without them, cannot be extended without a core change, and cannot
be extended by anyone else at all.

The browser is both remote control and audio sink. The server filters "non-owner audio
timing events" after the fact, and the client carries a 394-line reconciliation module
plus a volume command queue to paper over the ambiguity.

v2 targets a different identity: the core is an account-scoped music state machine, and
everything provider-shaped lives at the edge behind a plugin protocol.

---

## Requirements

- R1. Big-bang v1 replacement. No strangler pattern, no parallel operation, no shared code.
- R2. Zero v1 compatibility. No old data formats, id formats, wire shapes, or compat constants.
- R3. Multi-account. An account named `default` works with no setup on first boot.
- R4. Every source is a third-party plugin. The core runs and serves with zero plugins installed.
- R5. Console mode is first-class: a device can control another device's playback.
- R6. A session is a first-class object hosted by a device.
- R7. Offline support for library browsing, downloaded playback, queue edits, listen
  logging, settings, and bookmarks, with replay on reconnect.
- R8. Soulseek raises fidelity of library tracks in the background, is never visible in
  any client, and never uploads.
- R9. yt-dlp updates on a nightly timer.
- R10. The RPC API is designed for third-party clients, not only the first-party app. Not REST.
- R11. Rust core, TypeScript plugins.
- R12. Production runs on unzen through mountainous `serviceApps.pyxis`, following
  `service-apps-unzen`. Development uses `just dev`; this repository ships no systemd units.
- R13. Visual design is out of scope. Deliver the service, the protocol, the client data
  plane, and a deliberately ugly reference client.
- R14. Legacy data import is ephemeral tooling that is deleted once used.

---

## Scope Boundaries

- No visual design, layout, component library, styling, or interaction polish.
- No Android client. The v1 Android kiosk and its server-side media bridge are dropped entirely.
- No NixOS module in v1.
- No Soulseek uploading, sharing, or ratio management.
- No Soulseek playlist pre-fetching in v1. Library tracks only.
- No cross-device audio streaming. Console sends commands; the host device renders audio.
- No REST resource routes. Media bytes over plain HTTP are the only non-RPC surface.

### Deferred to Follow-Up Work

- **Open defects from the fault campaign (M21, generator 3).** Federation stays off by
  default (`PYXIS_FEDERATION` unset) until the campaign is clean. Each seed replays with
  `just fedsim-replay <seed>`, which prints the shrunk plan and every core's state. The
  campaign round of 2026-12-20 (D103–D108) fixed or explained the settings, tag-removal,
  session-view, collision and listen-limit-B groups; these remain:
  - Restore: closed by lanes (D120–D122) and per-start tag dots (D123). A core restored
    from an older disk no longer writes at positions its peers hold, and no longer
    reissues a tag dot. Over seeds 0–9999 and 30000–31999 (U81) seeds 537, 1597, 2046,
    6533, 7385, 30540 and 31330 pass; no `editSurvivesOrListed` failure is left. Seed 31367
    now counts the listen lost before readiness as limit C (D133). D137 covers
    missing and damaged copies (557, 7190, 31276).
  - Wrong answers after alias merges (generator 3). In 2061, members disagree on
    the id of album `ext-124`. Core 3 serves `tr-ext-124-1-c3` instead of the
    canonical `tr-ext-124-1-c0`. In 6262, core 0 serves `tr-ext-183-0-c0`
    instead of `tr-ext-183-0-c2`. Both serving cores have an empty track alias
    map and the matching bytes on disk. Seed 6262 timed out during shrinking
    after the full replay had reported its violation.
  - Playback only: in 6119 and 9288, core 0 returns 404 after provider failure.
    Its alias map points from `tr-ext-2-1-c0` to `tr-ext-2-1-c2` and from
    `tr-ext-144-0-c0` to `tr-ext-144-0-c3`, respectively. The ready rows still
    name the old ids. Both files match their recorded digests on disk. Neither
    these failures nor the two wrong answers show loss of a durable user record
    or the last copy of the bytes. Keep all four checks active.
  - Media placement (D110–D114) is not in the generator yet: capability, reserve and
    limit changes, pins and evictions draw no steps, so `permittedMediaReachesMembers`,
    `withdrawalReachesCopies` and `providerFailureServesLocalCopy` failures are not
    classified under placement.
  - A permitted copy never reaches one member after crashes and corrupted transfers
    (seeds 168, 531, 736, 891 under generator 2), with the origin and other holders alive.
  - A listen conflict whose only authorized head differs from the local payload is
    listed with no alternatives, so `account.conflict.resolve` cannot settle it.
  - Output sessions (limit E) are not simulated: they need an output plugin process.

- **A durable commit costs the size of the database (found from search, 2026-12-22).**
  - `NativeRuntime::mutate` (proseql-native) serializes every collection and replaces the
    whole `pyxis.yaml` durably on each commit. Registering 12 new tracks took one commit
    of 642-683 ms on aka on a copy of the real 11.1 MB database, 1,027-1,052 ms on a
    7.8 MB devcore copy, and 1.1-1.7 s of each new search on unzen. Every write in the
    core pays it, not only search.
  - Done now: listings register their tracks in memory and a writer thread commits them
    after the answer (`ensure_plugin_candidates_soon`). New-query search on the real-size
    copy went from 2.0-2.7 s to 1.5-2.1 s; a crash in the window loses only those
    candidates.
  - The systemic fix belongs in proseql-storage: an append-only change log beside the
    snapshot, folded into a new snapshot when the log passes a size (or on close), so a
    commit costs its own records plus one fsync. Cost: a log format, replay on open,
    compaction, and the rollback guarantee for older binaries that read only the snapshot
    (see `docs/artwork-cache.md`). Measure open time with a long log before landing.

- **Storage setting follow-ups (D158–D160, 2026-12-25).**
  - A player Settings row for `core.storage.get`/`set`, per core of the account.
  - A pull (`media-pull`, D114) answers how many versions the member pinned, not whether
    they fit there; the origin learns that only from the next readiness (`heldBack.stuck`).
  - A core with `holdsMedia` off never runs the settle step that drops `.verified` stream
    files, so they stay until the core holds media again. The reserve bounds them (D159);
    nothing removes them.
  - Held-back notes live in memory; a restart forgets them until the next pass.
  - Later steps Simon named (a171, a173): pins as "keep on this device" in the player, fill
    with what is played plus eviction, fetch the queue ahead, streaming from a peer in the
    player.

- **Plugin configuration follow-ups (D162, D163, 2026-12-25).**
  - No per-core opt-out: a configuration reaches every core that runs the plugin. A
    provider that allows one login at a time (Soulseek) would see two cores sign in with
    one account. Today only unzen and asama run plugins, and neither is known to run
    Soulseek; a per-core "do not use here" flag is the likely shape.
  - Concurrent edits on two cores are decided by their clocks; a core with a clock far
    ahead wins every concurrent edit until the others pass it.
  - The player has no Settings row to enter a plugin's configuration; `tools/configure-plugin`
    is still the way.

- **Media copy cost that grows with the library (found with D146, D147, 2026-12-22).**
  - Every store write rewrites the whole ProseQL file, and every real federation commit
    rewrites the whole `state.json`. Each published copy makes one of each, so a copy on a
    library with a 5.8 MB database and a 4.5 MB state file writes about 10 MB beside its
    own bytes. On aka, 400 copies of 1 MiB wrote 3.3 bytes per byte copied.
  - A mirror pass starts at most four transfers per interval, so files much smaller than
    the link moves in one interval copy at about two files per second at the default 2 s.
  - A holder answers a byte request only after its own placement check, which can wait
    `HELLO_TIMEOUT` (10 s) per peer, while the requester gives up after `FRAME_TIMEOUT`
    (10 s). D146 makes that check cheap; the two timeouts still overlap.
  - Playback (`LocalMediaStore::ready`) hashes the whole file and writes its row on every
    play.
  - One record a receiver refuses ends the whole sync round, so nothing else reaches that
    core: an album of more than `MAX_TRACKS` tracks stopped every record in the throughput
    harness (`tests/federation_media_throughput.rs`).

- **Lane compaction (D120).** Every start that writes adds one lane: one more entry in
  every summary (about 150 bytes of JSON per lane with its digest, so a 1 MiB hello frame
  holds about 7,000 lanes across all members of an account) and one more version-vector clock on
  every key that start writes (about 75 bytes per record; the bound is 4096 clocks per
  version). A key one core rewrites at every start, such as a long-lived output session
  summary or account settings, gathers one clock per start: a core restarted once a day
  reaches the bound after about eleven years, and its records of that key grow by about
  27 KiB a year. Nothing compacts yet. A future compaction could let a member that holds
  every record of a closed lane (a lane whose start has ended and whose last record every
  current member's summary covers) replace that lane's clock in new versions by a signed
  checkpoint, and drop fully covered lanes from summaries. Until then a record whose version passes 4096
  clocks is refused by every receiver, with the rest of its batch, and a hello past the
  frame bound ends the round;
  a core that restarts many times a day reaches both sooner.
- **Federation stage 1 limits (M17).** (The refused-listen evidence and the listen
  resolve are built in U71, D58.) The federation state file is rewritten whole per commit and logs are never
  compacted. Pairing and membership need shell access (D44); the public conflict RPC
  came in U71; `rpc/contract/` is a module directory since the stage 2 integration. Export rereads each bound account's whole journal once per
  interval (no store change feed yet). Peer summaries for `readiness` live in memory until
  the next state commit, so readiness after a restart reports unsent writes until one round
  has run. The redial stall after a restart (1 of 15 pairing runs) has its cause found and
  a workaround in M20; see "iroh redial stall" below.
- **Stage 2 library limits (M18).** After `rebindCore` the service worker streams from the
  surviving core's origin, which must allow the page's origin (D24 allowlist). Device facts live under the `library`
  domain name (`device/<id>`). `database.ts` is about 700 lines since the stage 2
  integration moved session command queuing into `session-commands.ts`. `an_admission_by_a_removed_member_is_never_accepted` timed out in some runs: root-caused
  and fixed in the stage 2 integration (D81).
- **Federation stage 3 limits (M19).** Console commands are not forwarded across cores: a
  command against a peer view answers `unreachable`, and a console uses the core that
  hosts the session. Why: forwarding needs a new authenticated request channel beside
  `sync.rs` with its own delivery semantics; a forwarded command is only meaningful while
  the host core is reachable, and a command that waits in a channel and applies minutes
  later is exactly what `session.command.send` refuses to do on one core. Its explicit
  failure meets the rule now; forwarding is future work with its own unit. A pending
  handoff never times out (only `session.handoff.cancel`, `session.continue` or the host's
  removal ends it). Push handoff (the source names a peer's session as target) is refused.
  Views of a removed host stay listed (marked `removed`); a `forget` operation is future
  work and only cosmetic: those views are marked removed and own nothing. Two cores
  that host one speaker after a partition stay a listed conflict until a person retires
  one; the conflict listing of the other core clears only when that key is projected
  again. `RpcSession` cannot tell a view from an unreachable local session (no host-core
  field in `pyxis-rpc-v4`); `session.peers.list` can. A command queued in a worker for a
  session retired while the worker missed the `session.retired` event stays queued with a
  visible reason; a durable retirement read on the core would let it settle. The session
  book is rewritten whole per transition and never compacted.
- **iroh redial stall (M20, cause found, worked around).** iroh 1.4.1 keeps one
  `selected_path` per remote node id and sends every new connection's handshake to it only;
  it clears it only when the last connection to that node id closes. A restarted peer gets
  a new IPv6 ephemeral port, and while any connection to its node id lives (a lingering one
  to the dead process until idle timeout, or the restarted peer's own dial-in, which never
  ends), every dial goes to the dead port. Seen in iroh traces (`sending datagram to
  selected path` to the old port for 180 s). Workaround in `federation/links.rs`: a dial that
  times out closes every connection to that peer, both directions, so iroh clears the path.
  `a_copy_resumes_soon_after_its_origin_restarts_mid_transfer`: 3 of 4 red before, 20 of 20
  green after, under a parallel release build. Upstream fix belongs in iroh (revalidate
  `selected_path` when its connection closes, or send Initials to all known paths).
- **Media mirror limits (M20).** Other limits: held and released records are never compacted; a manifest is exported for every
  permitted original whether or not its track is in the library; a copy waits for its
  track to reach this core's library before a listing shows it, but `/stream` serves it
  at once. Provider ranking versus local copies: settled by D88.
- **Stage 2 integration findings.** Found while merging library, sessions and media, both
  fixed: media of an aliased track (D82) and the worker's absence-inferred deletion of
  cached session rows (D83).
- **D5 holds per core only (M17).** "Append-only merges trivially" is true inside one core
  because the store refuses a second payload for an id. Across cores the same event id can
  carry two payloads; D48 adds the conflict rule.
- **MCP search cannot follow a page (M16 review note).** `clients/mcp/src/tools/library/catalog.ts`
  returns `pages` from `source.search.run`, but the tool's strict input accepts only `query` and
  `limit`, not `page` or `exactMatch`. RPC paging works; the MCP tool is not a continuation path.
- **Search continuation per kind (M16 review note).** `plugins/ytmusic/src/search.test.ts` tests a
  real upstream continuation for songs only. Albums and artists share the helper, but a handler
  that drops its own cursor in `plugins/ytmusic/src/index.ts` would not fail a test.
- **Station tracks cannot play on a Sonos output (found in the M16 Kids Desk check).** `queue.add`
  accepts a station track's core id, but `transport.play` on a Sonos session then fails with
  `output.invalidResponse`, "track … is missing". Library tracks play. Decide in M10 (continuous
  radio) whether queueing a station track captures it first or the output stream resolves source
  tracks. See `docs/operations/2026-11-25-m16-youtube-music-reach.md`.
- **Cross-origin test lint.** With aka's Nix-shell Clippy, `cross_origin.rs`'s `open_socket`
  triggers `result_large_err` (the `SocketError` is 136 bytes). Check the pinned toolchain
  before changing this test; it is unrelated to U64's output and paging paths.

- **Realtime revocation.** Pyxis checks a token when accepting `/realtime`, not while
  pumping events. Revocation blocks subsequent RPCs and reconnects, but not invalidations
  on an existing U49 stream. Immediate termination needs revocation on live core sockets.

- Output (Sonos) Play of non-library search/station candidates: `output_catalog` requires `library.get_track`.
  U47 returns the core error; playing a song must never add it to the library.
- **M14/M15 journal integration.** U48 on the M13 base can only read the latest 1000 plays.
  Its range and stats report possible truncation. Once integrated with U51/U52, use paged
  journal reads for deeper history and send entry context when capturing a station album.

- **Station operation docs (M13 review).** The exhaustive `docs/api/operations.md` table
  predates `source.station.{list,search,create,next}` and omits them. Document the existing
  station calls and check the table against `RpcRequest::KNOWN_TAGS` in a docs follow-up.

- **Fallow baseline at U50.** Twenty findings also present before the UI removal remain
  in the headless tree (including plugin exports, Nix-provided browser dependencies and
  the Avahi binary). They need separate triage, not exclusions in the removal gate.

- **Pyxamp browse after D25, 2026-11-24.**
  `~/code/github/simonwjackson/pyxamp/daemon/src/sources/pyxis/wire.rs:396` calls
  `library.groups.list` / `library.group.items.list`. Its Pyxis browse breaks until it
  moves to the external organizer or `library.albums.list` plus tags. No Pyxamp files
  are changed in this removal.
- **Pre-v4 offline intent, 2026-11-24.** Unknown persisted worker commands are retained
  with an update blocker, not silently discarded or translated. Drain obsolete intent
  with matching clients/service before upgrading. Live device outboxes were not inspected.

- **Token to device identity, 2026-10-25 (Pyxamp workflow 342063fb).** No call tells a bearer
  token which device it is. A desktop host that only holds a device token (Pyxamp) finds its own
  session by name and a host-only no-op probe (`volume.set` to the current volume), which bumps
  the revision once per start. A read such as `auth.whoami` returning the principal kind and
  device id would remove the probe.
- **Track lookup cost (U40).** Add account-scoped track-ID indexes for album links and candidates; even a single missing ID currently scans both collections under the library mutation lock.
- **Verification closure, 2026-10-16.** The maintenance and Console fixture changes are
  integrated on one verification branch. Expired listen-test dates, Rust wrapping and root
  JPEG typing are corrected. Thirty blocking Biome errors are repaired without disabling
  rules or excluding files. Eighteen existing warnings remain. All nine prototype pages retain
  their visible text, geometry and computed styles in eighteen fixed-clock browser comparisons.
  Twenty full Console runs passed 87 cases each: ten normal order and ten shuffled seeds under
  CPU and temporary-storage load. These are repeated observations, not distinct test additions.
  The original CPU-load cause and an earlier untraced intermediate missing-Kitchen failure
  remain unknown; no new unexplained failure appeared in the final campaign. Required checks
  and review must pass on the exact rebased SHA before a local fast-forward. No flake-free or
  deployment claim follows from this note. See
  `docs/operations/2026-10-16-verification-closure.md` for scope, controls and remaining risk.
- **Placement conflict evidence before journal persistence, 2026-10-01. Superseded by D25; historical evidence follows.** Local settlement
  now stages the complete verdict before projection, notices and dequeue. A failed first stage
  after a placement RPC retains intent but cannot guarantee the original conflict details on
  retry. Closing that window needs a durable pre-request decision or server receipts, outside
  this local-only correction. Command and listen retries retain their existing IDs. See
  `docs/operations/2026-10-01-local-sync-settlement.md`.
- **Shared renderer-confirmed commands, 2026-09-30.** The architecture review found that the
  product client records Playing before audio confirmation and deduplicates directives before
  completion. The reference client already confirms, persists, and rolls back through the
  worker's preview/receipt/revision contract. The user selected sharing this behavior between
  both clients. Failed remote commands will show errors on the playback host only in this
  change, by explicit user decision. The console receives resulting session state, not a
  correlated failure. If album queue replacement succeeds but Play fails, the new album stays
  selected and ready for retry. Successful queue changes are not rolled back. Pause during an
  unconfirmed Play cancels it locally and retains the prior Stopped or Paused state. It does not
  invent a Playing write or a successful Pause receipt; later redelivery remains retryable.
  The user selected this after both state machines were found to reject Pause before Playing.
  Both clients now use one non-React confirmation owner. It checks durable receipts and ownership,
  confirms renderer effects, commits expected revisions, and rolls back failed transitions.
  Submitted Play writes settle before separate cancellation corrections. Failed corrections keep
  audio paused and expose the error without automatic restart. Fresh Play explicitly retries.
  Native refusal, retry, error retention, deduplication, rollback, and loading cancellation pass.
  No wire, core, or worker-schema change is required. `13aa1d9` is deployed. Integrated tests pass:
  335 reference/worker and 274 player. Both services and local/tailnet health checks pass. Served
  shell, player, worker, manifest and service worker match the installed artifact. Phone acceptance
  and the inherited full-repository failures remain open.
  See `docs/operations/2026-10-01-renderer-confirmed-commands.md` for evidence and limits.
  This does not diagnose the phone's stream stall or Chrome suspension.
- **Album track-number carryover, 2026-09-22.** Physical phone tracing confirms local queue
  replacement returns cursor 0, then the core returns the previous cursor 6 with the new album.
  Session records omitted cleared fields into a merge-style database update. Session-only
  snapshot writes now remove those fields atomically with command receipts and handoff. Service
  and RPC negative controls fail before the fix and pass after it. `7b0aaf7` is deployed. The
  actual package binary passes isolated real-process testing and matches the running core.
  Phone retest is pending. See `docs/operations/2026-09-22-album-cursor.md`. Separate diagnostic playhead-reset
  and late-load defects remain open; they did not match the user's clarified track-number report.
- **Date-dependent listen RPC test, 2026-09-22.** `batch_append_replay_history_and_hot_are_public_contracts`
  uses August 21 fixtures with a 30-day hot-album window. It fails on unchanged main on September 22.
  Keep this separate from the session correction; full Rust results are 206 passed and 1 failed.
- **Phone screen-off playback and media controls, 2026-09-22.** A device trace captured normal
  track completion followed by a stalled next-stream request, then Chrome freezing without a
  new process exit. The cause of the stream stall remains open. A separate reproduced app bug
  cleared Media Session during sync failure while retained audio continued. The correction uses
  the renderer's existing `shownValue` selection in the app. Three regressions and a native
  Chromium red/green check cover it. `80ebbf4` is deployed; the shell, bundle and service worker
  match the installed artifact through local and tailnet origins. Phone revalidation is pending.
  Chrome's temporary power exemption was restored; transitions also succeeded without it. Notification
  settings were not changed. The later album-cursor investigation above captures the track-number
  carryover that was still unreproduced in this earlier pass. Stream-error
  reporting and retry of a failed selected source also remain open. See
  `docs/operations/2026-09-22-phone-media-controls.md`.
- **Phone player acceptance, 2026-09-22.** The product client bypassed the worker's session-event
  guards and did not sync local commands after playback actions. Outbox replay therefore rendered
  historical album choices. The correction uses the existing worker API, retains one selected
  session, and serializes album replacement. Browser regression fails on `c26554b` and passes with
  the correction. `16b16f5` is deployed and its served bytes are verified. Phone acceptance remains open. See
  `docs/operations/2026-09-22-phone-playback-replay.md` for tests and deployment status.
- **Current full-repository gate failures, 2026-09-22.** Pristine `c26554b` fails Rust formatting at
  `sessions/machine.rs:84` and root TypeScript checking at the player JPEG fixture import. Owned
  Biome diagnostics match the playback correction exactly. Keep these failures visible; player
  tests and typecheck are separate passing gates, not substitutes for `just verify`.
- **Deployment helper exits 141, 2026-09-22.** `tools/deploy-revision` failed before its first build
  message. The phone fix used a local script with JSON profile reads and rollback protection.
  Check the helper's early-exit profile pipeline separately; no helper change was included here.
- Verify ProseQL query-cache invalidation before reducing refresh-under-lock
  (`01M1VZZYSRGB8C8G4Y0WMS2MXS`). A real-WASM placement probe again found a persisted
  outbox row missing from a same-handle query. Production reopen boundaries remain required.
- NixOS module, replacing the `nix profile` install.
- Soulseek optimistic pre-fetch for Pandora and YouTube Music playlist tracks (R8 "eventually").
- Metadata enricher plugins (MusicBrainz, Discogs). The enricher capability class is
  designed in U7 but no enricher ships in v1. `VISION.md` marks Enrichment accordingly.
- Chromecast and AirPlay output plugins. The output capability class makes them possible.
- **M10, continuous radio.** M9 ships one explicit bounded batch per station. Endless play needs
  one refill owner per hosted session, bounded prefetch, batch idempotency, next-track
  advancement, and explicit failure and exhaustion states. A late batch must never append to the
  wrong account or seed, replace a user's queue, or restart playback after Stop. Clear, handoff,
  disconnect and account switch each need defined cancellation. Prefetch depth is bounded by a
  provider fact recorded in U30: a Pandora batch is perishable and process-bound. The session
  acknowledgement fix in `9c0efb7` was the stated precondition and has landed.
- **Two console tests fail under CPU load.** `retains a retired event during a delayed command
  acknowledgement` and `fences library event authority held at snapshot across connection failure`
  both pass in seven consecutive idle runs and fail reproducibly when `cargo test` runs beside
  them. The first burns a full 1016 ms before giving up, so it is waiting on a real timeout rather
  than a missing element. They are timing-sensitive, they predate the station work, and a suite
  that fails on a busy machine trains people to rerun instead of read.
  **2026-10-16 scheduling correction:** these test families now wait for fixture readiness and
  actual sync completion instead of polling callback installation for one second. Two real
  ReferenceApp/worker regressions inject 1250 ms of virtual worker scheduling. Old coordination
  fails both callback assertions; completion promises pass; restoring old coordination fails
  again. No timeout, retry, production or contract change was made. This proves a bounded-wait
  defect, not the historical Cargo-load cause: current main's original cases passed seven probes,
  including six beside a fresh Cargo build. All four target variants pass five loaded full-file
  runs (20/20), but historical causation remains unknown. App tests pass 337/337, player tests
  274/274. See `docs/operations/2026-10-16-console-fixture-scheduling.md` for controls and limits.
- **Another Console fixture fails under combined load, 2026-10-16.**
  `a same-revision disconnect removes a remote session without a full sync` failed once in five
  full-file runs with eight CPU burners, a temporary-storage writer and concurrent Cargo work.
  It failed at `getByText(/Kitchen/)`; the two scheduling-correction targets passed. Four runs
  passed all 86 cases. Follow-up controls now hold the public asynchronous welcome sequence before
  fixture event delivery. Original optional delivery fails the exact missing-Kitchen assertion in
  isolation; required connection readiness passes; restoring optional delivery fails again without
  fake timers or act warnings. All original assertions remain. The final combined app suite passes
  338/338 and two loaded Console runs pass 87/87. Five isolated and five adjacent traced probes
  did not reproduce timer/act leakage. The original load failure has no trace and is not classified
  as inherited or causally resolved. No broader load-stability claim is made. See the evidence
  document above for this distinction.
- **A dependency's test suite was being run as ours.** `clients/app/.cache/proseql` is a symlink
  into the Nix store, and the vitest config had no `exclude`, so 172 unresolvable ProseQL test
  files were collected on every run. Environment setup took 166 seconds. U33 excludes `.cache`,
  which brings it to 13 seconds. Check whether the same hole exists in other packages.
- **Typecheck every `.tsx` file, not only `.ts`.** The root `tsconfig.json` includes
  `clients/**/*.ts`, which excludes the entire React reference client and its tests. Found while
  building U30: three `RpcPlugin` fixtures in `clients/app/src/reference/Console.test.tsx` were
  missing a required contract field and `just typecheck` stayed green. Widening `include` is not
  a one-line change, because it turns the gate on for code that has never faced it, so it does
  not belong inside a feature unit.
- **One reference-client test still fails, down from four.** At `c45f0de` the client suite
  reported 4 failed / 263 passed, all in `clients/app/src/reference/Console.test.tsx` and all
  timing out near 1,006 ms. U33 found the cause for three of them: those tests rendered
  `ReferenceApp` with no `worker` prop, so the app called `spawnWorkerClient()`, which cannot
  start under vitest, and boot never completed. Passing a worker fixes them. The suite is now
  270 passed / 1 failed.
  The survivor is **"searches, queues, and loads audio through the reference binding"**. It
  reaches the queue path through `client.command` rather than the worker outbox, and that path
  does not complete under test. U33's own queue coverage goes through the worker outbox instead,
  which is how every other passing queue test in the file works. Fixing the survivor is a
  reference-client concern, not a station concern, and is left for its owner.
- **The browse space: charts, moods, genres and provider playlists.** Deliberately unnamed under
  D21 until it is built, so the guess does not reach the generated contract. It reuses the station
  contract's opaque-cursor and declared-support rules.
- **Weekly Mix. Superseded by D25: organization/mix policy moves outside Pyxis. Historical scope follows.** A first-class `VISION.md` feature that this plan does not build. It needs
  upstream recommendations, which now arrive through source plugins, so it cannot precede
  Phase 3. The generic station operations from U30 are the intended foundation: the mix is
  composed by Pyxis on top of provider answers, not requested from any one provider. The listen
  events and placement data it depends on are recorded from U8 and U9 onward, so deferring it
  loses no history. `VISION.md` carries a matching status note.
- Album-level neglect detection and time-travel history views. The append-only log in U9
  makes both pure projections, but neither is built in v1.
- Align reference handoff affordances and failure messages with the current contract
  (`01M1WMM0NJ8H3SKG58PTVMCA6N`). Output handoff is currently explicitly refused; implementing
  it is a separate behavior decision, not an automatic consequence of hiding a false affordance.
- Consolidate fail-closed browser diagnostics with request-level target guards, section-scoped
  selectors, and persistent profiles outside temporary cleanup (`01M1WNM11MH33SPVVGE5P1KJN6`).
  A failed unintended Sonos queue-clear request and a missing temporary-profile manifest are
  documented in `docs/operations/2026-09-06-m3-handoff-sonos-follow-up.md`.

---

## Decision Log

Settled. Do not re-open without the user asking.

| ID | Decision | Rationale |
|---|---|---|
| D1 | Rust core, TypeScript plugins | The plugin boundary is a wire protocol, not a language binding, so the two languages are independent choices. Rust gives native ProseQL crates, a single static binary, and systemd hardening. TypeScript keeps plugin authoring in the user's comfort zone and avoids porting Pandora and Sonos |
| D2 | Plugins are out-of-process subprocesses over stdio JSON | Crash isolation, language independence, and a protocol that third parties can implement |
| D3 | Sessions are first-class objects hosted by a device | Reconciles R6 with R7. A disconnected device runs its own session. A console attaches to a session it can see. Handoff between devices is explicit, never automatic |
| D4 | Sonos is an output plugin, not core | Outputs are a plugin capability class, which makes Chromecast and AirPlay possible later without core changes |
| D5 | The listen log is append-only events; history and hot albums are projections. **Hot albums superseded by D25; append/history stay.** | Append-only merges trivially across offline devices. Replay replaces the entire v1 restore-and-rehydrate bug class |
| D6 | Track identity and matching live in core; MBIDs are optional enrichment | R4 requires the core to work with zero plugins, so core identity cannot depend on a plugin-supplied id space |
| D7 | Realtime is WebSocket | Console mode needs low-latency bidirectional command and state flow. Revision polling alone cannot serve R5 |
| D8 | Media bytes never cross the plugin stdio boundary | Plugins return a URL plus headers, or a local file path. The core does all fetching and caching |
| D9 | No auth until a second account exists; the first device claims `default` | Satisfies R3 zero-friction boot. Cost: on a shared tailnet, the first caller wins |
| D10 | Soulseek never uploads | User decision. Cost: many peers refuse download-only clients, so expect long queues and a low hit rate. The plugin is designed to be patient, not fast |
| D11 | Legacy import is an external ephemeral tool emitting a re-acquisition manifest | Honors R2 and R14. The live manifest contains 386 v1 albums, which are re-resolved through plugins as if added by hand. Old source-ref bindings are discarded deliberately |
| D12 | Monorepo, separate flake output per plugin | Fast iteration while plugins still only speak the public protocol, which keeps the third-party contract honest |
| D13 | **Superseded by the user, 2026-11-24:** production runs on unzen through mountainous `serviceApps.pyxis`, following `service-apps-unzen`; development uses `just dev` | Remove the obsolete zao deploy scripts and packaged user units. Keep the `pyxis-ytdlp-update` binary for mountainous. Historical U25 installation steps below no longer apply |
| D14 | The Rust contract module is the protocol source of truth, with typeshare and schemars codegen | One definition produces TypeScript types and a JSON Schema. The schema is the runtime trust boundary, mirroring the reference projects |
| D15 | The core owns a local media store and local-file playback | Soulseek downloads are local files, so local playback is a core capability rather than a plugin concern |
| D16 | The client worker data plane is in scope; the UI above it is not | Offline correctness is a distributed-systems problem, not a design problem. The design model consumes a documented worker API |
| D17 | Server album removal wins over queued offline placement intent, with an explicit conflict report. **Placement paths superseded by D25.** | A placement cannot recreate a removed album. Keeping a stale copy wedges convergence; dropping the local change silently hides data loss |
| D18 | Track search asks the music catalog, and no general-video search remains | User decision, 2026-09-07: "i dont think i want this. not yet anyway". Catalog search returns real artist and album identity instead of uploader names. Cost: recordings that exist only as ordinary uploads, such as live sets and rare versions, stop being findable. Results must never mix catalog songs with general videos |
| D19 | Discovery search covers albums, artists and songs in one fan-out operation | User requirement, 2026-09-07. One search box asks once and shows three sections. Per-plugin partial failure already exists in the search result, so a source that answers only some kinds degrades honestly. Cost: one slow source delays every kind in that response |
| D20 | A `Station` is the one generic radio object, and every source maps its own mechanism onto it | User requirement, 2026-09-07: discovery and radio are a core concept, and YouTube Music and Pandora are only source plugins beneath it. A seed produces a station; a station yields bounded batches. Pandora station tokens and YouTube Music `RDAMVM` watch queues both fit that shape, so no provider needs its own operation, RPC or client surface. Cost: a provider concept that does not fit, such as Pandora thumbs or YouTube mood chips, stays unavailable until the generic model grows to hold it |
| D21 | `Discovery` keeps its existing meaning as a library placement, and the browse space stays unnamed until it is built. **Placement meaning superseded by D25.** | The placement model in `VISION.md` already owns the word, and `Station` is already the vision's word for a discovery engine. Naming a third concept before building it would put a guess into the generated contract and the client store, where renaming is expensive. Charts, moods and sections are not in M9, so the noun is not needed yet |
| D22 | A source declares its supported seed kinds in the handshake manifest, and the SDK refuses a declaration that its handlers do not back | User requirement, 2026-09-07: sources declare what they support so partial support degrades honestly. R10 needs a third-party client to adapt without probing every source. Declaring in the manifest keeps `plugin.list` the single place a client looks. The SDK check is what stops a declaration from drifting away from the implementation. Cost: adding a seed kind is a manifest change, not only a handler change |
| D23 | `queue.add` takes an optional effective `index` for "play next", and seek is bounded by the session's host-reported duration when the current track has no library record | Pyxamp workflow 342063fb, approved by its parent: a desktop host needs Winamp's "play next" and seek on station and search tracks. An insert is not reshuffled, keeps the cursor on its occurrence and does not stop transport; new occurrences follow the preceding occurrence in original order, so later ordinals shift up by the inserted count. The wire stays `pyxis-rpc-v3` because v3 was not deployed and the field is additive (absent appends). Cost: occurrence ordinals after an insert point change, so a client that keys rows on ordinals sees those rows as new |
| D24 | Browsers on another origin use Pyxis through an operator-configured exact-origin allowlist, never `*` | User decision, recorded as Vela ADR 0001 (`~/code/sandbox/vela/docs/adr/0001-call-services-directly-with-cors.md`), 2026-10-25: the car dashboard PWA calls Pyxis directly instead of through a proxy service. Bearer headers, not cookies, carry credentials, so credentialed CORS is never enabled. Browsers do not preflight WebSockets, so `/realtime` checks `Origin` on upgrade and accepts no-`Origin`, same-origin and allowlisted clients. Cost: each new browser client origin is an operator configuration change and a restart |

| D25 | Keep primitives; external tools own organization and processing policy over album tags and raw listen history | User decision, 2026-11-24. Remove placement, library groups, hot albums and the player's Stacks surface. Album tags, explicit album operations and listen append/history stay. Supersedes the placement parts of D17/D21 and U8/U21/U24, the hot part of D5/U9, and groups in U35 (tags remain). Preserve every stored placement once as an ordinary `placement:<name>` tag, merge existing tags and advance album revisions. Wire becomes `pyxis-rpc-v4`. Cost: clients using removed operations must change; external organization is not supplied by Pyxis. |
| D26 | The Pyxis MCP server is a separate TypeScript service that speaks only MCP `2026-07-28` and keeps no protocol state, and it reaches Pyxis only through the documented public RPC | User decision, 2026-11-24: latest spec only, stateless. TypeScript was the agent's choice, which the user accepted: the TypeScript SDK v2 is a Tier 1 SDK for `2026-07-28` while the Rust SDK is beta; `contracts/generated/pyxis.ts` already gives a typed RPC client; plugins and the SDK are already TypeScript; and a separate service is a real R10 third-party client that cannot reach core internals. The feature scope is the answer set recorded in the MCP grilling session (2026-11-24). Cost: one more service app to deploy, and older-spec MCP clients cannot connect. |
| D27 | MCP v1 serves the user's own agents over Streamable HTTP, with no volume ceiling, and confirmations that never block | User decisions, 2026-11-24 grilling. The code lives in this repo as `clients/mcp`. MRTR confirmations cover destructive actions, takeover and ambiguous targets; a client that cannot answer one proceeds without it. Core prerequisites join the work: `library.tracks.get`, explicit output takeover, live renderer volume, regrouping of output-owned rooms, server-side album filters and paging, and a core session sleep timer. The Sonos discovery fix on unzen (Avahi for `_sonos._tcp` mDNS; the speakers send no SSDP replies) happens in mountainous. Continuous radio (M10) follows MCP v1; v1 radio is batch-based. Matching scope is "wrong song" from now playing only. Fidelity stays invisible. Cost: without a ceiling or blocking confirmations, an agent can set any volume and run bulk writes unattended. |
| D28 | A `Shelf` is a named, account-owned saved album query over tags (AND, OR, NOT) with a sort order (added, artist, title, last played). It is a core primitive and amends D25 | User decision, 2026-11-24 grilling. RPC under `library.shelf.*` / `library.shelves.list`. A shelf filters on primitives only: no fixed buckets, no history filters, and no offline worker sync in v1. Cost: some organization returns to the core, and a shelf query language becomes contract that is expensive to change. |
| D29 | The MCP server forwards the client's Bearer Pyxis API token to Pyxis and holds no secrets; network placement is deployment config only | User decision, 2026-11-24: no coupling to the tailnet. The service binds a configurable host and port; on unzen it uses the service-app tsnet sidecar purely as transport. Pyxis scopes and revocation are the only access control. Cost: every agent needs its own `auth.token.create` token. |
| D30 | Output Play always takes over a renderer that plays a foreign stream; regrouping releases any output session that owned a moved room; the core sleep timer stops a session at a time or after N minutes, optionally fading first, and can be cancelled and read back | User decisions, 2026-11-24 grilling. Supersedes the `output.rendererOwnershipLost` refusal on Play and the `output.groupBusy` refusal. A released session is stopped and loses ownership of the room, with a realtime event. Fade steps volume down, stops, then restores the prior volume. MCP name resolution ignores unreachable sessions and asks through MRTR when several match; without MRTR it picks the most recently updated match. Status: `35585ee` already makes Play the takeover, reads live renderer volume, and narrows `groupBusy`; it still refuses a regroup that moves the caller's own session to another coordinator, so release-on-regroup remains to build. Cost: someone's radio on a speaker stops without warning when an agent presses Play. |
| D31 | The sleep timer covers every session. The core owns the deadline and fires it for output sessions; device clients also run the same timer locally | User decision, 2026-11-24 grilling. The core persists the deadline and fade on the session and publishes it in session state. An output session is stopped by the core. A device host receives the deadline through session state and stops itself at that time even when offline or asleep in the background, then reports Stop; the core also sends a Stop directive at the deadline as a backstop. Cost: timer logic in the core, the worker and both clients, and a host clock that differs from the core's can stop a little early or late. |
| D32 | VISION parity, 2026-11-24 grilling: VISION names shelves as the one stored view (D28). The journal gains date-range paged reads, station-session events and capture events (no location). Accounts gain a settings RPC whose first setting is a source priority order that breaks quality ties. Lean-back mode is verified and built if missing. The browse space is marked "not in the first release" in VISION | User decisions. Today `listen.history.list` takes only `limit`, only `trackPlayed` exists, and every candidate has `source_priority` 0, so VISION's tie-break rule had no effect. Cost: new listen event kinds and an account settings surface in the contract. |
| D33 | Drop all first-party UI for now: delete the player client, the reference client and the prototypes, keep the worker data plane. VISION configuration is env and flags plus account settings; the fidelity target and runtime log level are removed from VISION | User decisions, 2026-11-24 grilling. Supersedes the reference-client part of R13 and every UI unit's client surface. Cost: the phone loses its installed player, and renderer-side correctness work (confirmed playback, media session) leaves with the clients unless kept separately. |
| D34 | After the UI deletion, `clients/app` keeps `worker/`, `rpc/`, `pwa/` and `playback/confirmed-host.ts` as a headless host library. The package drops `PYXIS_WEB_ROOT`, so `/` answers 404, while the optional web-root flag stays in the core. Device-side sleep timers become a documented worker helper, and the core keeps the backstop Stop directive. `pyxis-prototypes.service` on zao is removed with `prototypes/` | User decisions, 2026-11-24 grilling. Narrows D31's device clause and U45. Cost: the phone's installed PWA stops loading after the next deploy, and `pwa/` stays without an app shell to install. |
| D35 | Lean-back is data, not UI: the worker offers "resume for this device" and "takeover candidates" with a handoff helper. Sessions gain `session.retire`, plus automatic retirement of unreachable device sessions whose last update was more than 30 days ago. Output sessions never expire. A one-time cleanup retires today's stale live sessions. M15 (U50–U56) carries D32–D35 and runs before M13 | User decisions, 2026-11-24 grilling. The resume rule moves out of the deleted player's `chooseLocalSession`. Cost: a device offline for more than 30 days loses its session and starts fresh. |
| D36 | Maximize YouTube Music reach after M14: port the three unported Raziel pieces (canonical OLAK album ids from `mprebToOlak`, the 429 rate limiter with exponential backoff, playlist search) and add playlist-seeded radio, artist radio, related tracks, and an artist discography read limited to albums and singles (no top songs) | User decisions, 2026-11-24 Raziel parity grilling. Raziel at `229045b` contained only search, album browse and an uncalled watch-next parser; everything beyond it is new work from documented endpoints. Cost: more dependence on an undocumented upstream API that can change without notice. |
| D37 | M16 scope: playlist radio seeds are an album (its OLAK playlist) or a YouTube Music playlist found through playlist search; Pyxis playlists cannot seed radio. The artist discography is a read-only catalog call; albums still enter only through explicit add. Moods, genres and charts are dropped, and browse stays "not in the first release" | User decisions, 2026-11-24. Cost: no radio from a Pyxis playlist, because its core track ids have no single upstream playlist. |
| D38 | M16 pulls in the prior-art checklist (`docs/research/2026-11-24-ytmusic-prior-art.md`), automix included. Radio: the `wAEB` and shuffle params, album, playlist and artist radio from server-issued ids, playlist and album shuffle, automix with the tuner setting, both continuation keys. Robustness: visitorData, retries with backoff, the full browser disguise, a date-based clientVersion. Paging and ids: canonical OLAK, the 2025 POST-body continuations, `music/get_queue`, and Pyxis-side cursors. Catalog: artist discography, related, credits, song details by id. Search: playlists, exact match, suggestions. Metadata: plain and synced lyrics (the `ANDROID_MUSIC` identity), high-resolution artwork, album type | User decisions, 2026-11-24 checklist. Dropped: curated mixes, the consent cookie, the version scrape, the layout canary, the HTML-scrape fallback, top songs, moods/charts, home, video search. Cost: M16 roughly doubles, and synced lyrics adds a second upstream identity that can break on its own. |
| D39 | Stateless wherever possible, as a project-wide principle. Short-lived server state uses sealed tokens, not server memory or database rows: paging cursors, output stream tokens. Stored state is for product data and one-time records, such as pairing codes. In M16, every paged source read uses sealed cursors (U63) and Sonos stream tokens become sealed (U64) | User decision, 2026-11-24. The user asked for a reason not to be stateless, and none held. Short-lived state forces restarts to drop work, and a sealed token checks the same fences without storage. Cost: cursors get longer (YouTube continuations can be kilobytes), and rotating `credentials.key` invalidates every outstanding token. |
| D40 | Automix is the next sealed cursor, never a chain inside the plugin. Lyrics, credits, related, suggestions and song details are source-neutral operations that sources declare under D22. Lyrics are one shape with optional per-line timestamps | User decisions, 2026-11-24. Follows D20: no provider-named contract. Cost: more contract surface, and a source that answers none of them shows empty sections. |
| D41 | Federation is per-account peer replication, opt-in by `PYXIS_FEDERATION`. Each core is usable alone; pairing adds a peer. No primary, no promotion, no failover. Local reads, writes, playback and startup never wait for a peer | User goal, 2026-12-20: turn the original server off for good and keep using the library on the remaining cores. Cost: every replicated domain needs explicit merge and conflict rules, built one domain at a time |
| D42 | A federated account is a random 32-byte id bound explicitly to one local account on each core. Local account ids and names never decide membership or routing | `accounts/mod.rs` auto-creates `default` with id `default` on every install, so two unrelated cores would otherwise collide. Cost: an operator names the local account on both ends |
| D43 | Each core has one durable iroh Ed25519 node key in `federation/node.key` (0600). It authenticates connections and signs records under a domain-separated tag | One identity for transport and authorship, as in Comics reader-node. Cost: losing the key file makes the core a new node that must pair again |
| D44 | Federation control is an operator-only Unix socket (`federation/control.sock`, 0600) and the `pyxis federation` CLI, not public RPC, in stage 1 | Keeps `pyxis-rpc-v4` and every existing client unchanged; `contract.rs` is already past the file-size limit, so new contract surface needs a split first. Cost: pairing needs shell access on both hosts; a third-party client cannot pair |
| D45 | Pairing: a single-use invite ticket that expires in 10 minutes and is bound to one local account; the joiner names its own local account; both derive a six-digit code from the secret and both node ids; `admit --code` on the inviter writes the admission. Any member may invite, admit and remove | No founder-only rights, so a new peer can pair through any survivor. A stolen ticket yields a code that does not match the joiner's screen. Cost: a person must compare six digits |
| D46 | Records are signed entries in a contiguous per-author log per federated account, with a per-key version vector. Sync exchanges per-author heads and sends only what the peer lacks; there are no acknowledgements, no wall clock, no global revision and no send cursor. Import is idempotent; projection runs after the durable commit and again at start | Follows Comics reader-node `records.rs`/`sync.rs`. A lost acknowledgement or restart only repeats work. Cost: logs are kept whole; compaction is future work |
| D47 | Membership is a replicated domain. An author's record at `seq s` is authorized by an admission with `since <= s` and no removal (not causally before it) with `until < s`; a concurrent removal wins. Records above `until` are stored as evidence and never projected by a core that knows the removal. Removal closes live streams | Revocation needs a rule that holds without clocks. Cost: a core that projected a write before it learned the removal keeps it (partition limit B) |
| D48 | The listen journal is the first replicated domain. Key: public event id. Value: canonical `JournalEvent` without ingest fields. Equal content is one event on every core; different content is a listed conflict; each core keeps the payload it committed first. Event ids used by another local account are not imported | Count each listen once and never drop a conflicting payload. Cost: two cores can show different payloads for one conflicted event until a person resolves it |
| D49 | `invite` and `join` require the account to have a device or API token first. A bound or joining account gets a durable marker, and `auth.device.claim` refuses auto-adoption for it even when federation is off | D9 lets any caller claim the only account; that must not expose a peer's history. Cost: a fresh core must claim a device before it joins |
| D50 | Federation state lives in a separate crash-safe file store (`federation/state.json`, atomic rename plus fsync), not in ProseQL. The ProseQL schema is unchanged | Federation off means no schema change and no behavior change. Cost: the file is rewritten per commit, and projection into ProseQL is a second, idempotent commit |
| D51 | Deletion is never inferred from absence. A peer snapshot, a missing record or an unreachable peer deletes nothing; a domain deletes through an explicit tombstone record | `applyRemoteAlbums` and the session `Removed` verdict show how a stale snapshot destroys rows. Cost: every deleting domain must define a tombstone |
| D52 | Network: iroh 1.4.1. Default preset N0 (relay and DNS discovery); `PYXIS_FEDERATION_RELAY=disabled` uses direct addresses only (LAN and tests). Both peers run bounded sync rounds every `PYXIS_FEDERATION_INTERVAL_MS` | Same stack as Comics. Cost: the N0 preset depends on n0 relays for NAT traversal; LAN-only cores need reachable direct addresses |
| D53 | Conflicts are settled only by an explicit resolve. `Domain::resolve` (default: refuse) turns a chosen alternative (`alternative_id`, BLAKE3 of the value) into a value the engine writes as a successor of every current head, refused when the heads changed since they were read. `conflicts` lists a key only while its projection reports a conflict, so a deterministic merge is not a conflict. An independent export is carried by any record of its key, so a superseded append is never re-exported; the engine projects every key it exports | Stage 2 needs one generic resolve path for library, listen, sessions and media. A resolution is an ordinary signed record, so it replicates and survives the core that wrote it. Cost: a trait method all three stage-2 workers share, and a person must choose; nothing resolves itself |
| D54 | A replicated register edit captures its basis in the same commit as the edit. Every register write commits a local-only `replicaPending` row (new value, the opaque versions of the basis it was made on, and the hashes of earlier values of the same unexported run); projection commits a `replicaBasis` row (projected value and the versions of every head it merged) with its rows. Export sends a pending value exactly as `Supersedes(captured basis)`. Projection never touches rows while a pending row exists; an own head with the pending value settles it, and an own head (author is this node) whose value is in the chain is folded into its basis. A `Supersedes` export is carried only by a head with the same value that covers its whole basis | A peer's head can arrive between a local commit and the export; resolving heads at export time would claim to supersede it and erase it. A peer that writes an identical value on another basis is still a peer head. Cost: two local-only collections, rows written even with federation off, and a spurious self-conflict after more than 64 unexported edits of one key |
| D55 | Album identity: the federated key of an album is derived from its upstream source reference (plugin id, external id), else from its normalized title, artist and year, the rule `find_existing` already applies on one core. Concurrent live values of one key merge into the smallest album id; every other album id is an alias, and each aliased track maps by position to the canonical track. Every core writes a `libraryRetired` row per removed or aliased id (with its successor); `get_track` follows it. A removal is a `Removed` value plus tombstone rows committed with the delete, never an absence | Two cores that add the same upstream album, offline or before pairing, must end with one album, and listens or playlists that name the other ids must still resolve. Cost: the losing core rewrites its album, link and candidate rows; an album without a source reference whose title is corrected becomes a new identity |
| D56 | Album tags are an add-wins observed-remove set with a compact causal context (dots are a per-core random origin and a counter), merged without a conflict. Other album facts merge from the canonical value and are a listed conflict when concurrent values disagree. A removal concurrent with an edit loses: the album stays on every core, the conflict is listed, and `resolve` can choose the removal | Concurrent tag edits must keep both; deleting what a peer edited unseen would lose that edit. Every core shows the same value. Cost: a remove can be undone by a concurrent edit until a person resolves it, and a concurrent artwork refresh and track fix on one album is a conflict even when the fields differ |
| D57 | The other account-shared rows are registers in the `library` domain: `playlist/<id>` (title, creation tracks and every append as a command with the track count its author saw; appends are a grow-only set by command id, ordered by (position, command id); a projected append writes the playlist command receipt, so a command replayed on another core applies once), `bookmark/<track id>` (add-wins, earliest creation time), `shelf/<id>`, `override/<pair hash>` and `settings/account` (plain registers: concurrent different values are a listed conflict, a live value beats a concurrent removal, the smallest live value is shown). One replica lock serves the library, settings and overrides. `feedback` and `stations` have no writer in the core today, so nothing replicates for them | Each row follows the account, keeps deliberate repeats, gives every core one order and keeps every concurrent edit visible. Cost: a playlist created before federation has no replicated receipts for its older commands, so replaying such a command on another core appends again; settings and shelves need a person after concurrent edits |
| D58 | A client listen that a core refuses with `listen.eventIdConflict` is first kept on that core as durable evidence (`listenConflicts`, one row per distinct payload) and exported as an independent record of its event id, so every member lists it; the refusal on the wire is unchanged. A resolution is a `{"resolved": event}` value that supersedes every head and never adds or removes a journal row: each core writes a `chosen` row and journal reads show it. Conflicts are public: `account.conflicts.list` (`account:read`) joins the engine's open conflicts for the caller's binding with the listen evidence the core alone holds; `account.conflict.resolve {domain, key, choice}` (`account:admin`) goes through `Engine::resolve` when the engine lists the key, else settles a local listen conflict. Additive operations keep `pyxis-rpc-v4`; their payload types live in `rpc/contract_federation.rs` and `contract.rs` only gains variants and tag lists. Post-removal records and equivocations stay on the operator socket | The client may drop a refused listen only when nothing is lost, a resolve must never change the count for the event id, and clients and third parties must settle conflicts without shell access (R10). Cost: a core whose committed payload was not chosen keeps it in its append-only journal and substitutes on read; more operations on the wire |
| D59 | Core retirement for a client. The worker deletes an album only on an explicit tombstone from `library.albums.snapshot` (every album plus every `libraryRetired` row and the federated account id); a pull that omits an album, or a core that predates the snapshot, removes nothing. Revisions are core-local: an equal revision with other content applies, and the first pull after a switch replaces differing content whatever its revision. A database is bound to one core and one federated account; `rebindCore` switches to a survivor of the same account and keeps albums, pins, offline media, receipts and every queued write (session commands stay queued; their settlement is D66). Device identity follows the account: device records (id, name, revocation, the cores that continued it, no token) replicate as `device/<id>` keys of the library domain; `auth.device.continue {code, deviceId}` with a pairing code issued on the survivor gives a local token for the same device id, once, only for an unrevoked replicated device of that account; `auth.device.revoke` revokes on every core. A refused listen leaves the worker queue only when `account.conflicts.list` shows its exact payload | Turning a core off for good must not make a person repair a client: queued listens drain unchanged (no device mismatch, no payload change) and count once even when the old core already committed and exported one. Cost: concurrent continuations of one device on two partitioned cores are a listed conflict (limit F); cross-origin streaming after a switch needs the survivor to allow the page's origin (D24); device keys live in the `library` domain name |
| D60 | A session has one host core for its whole life: the core that created it. Ownership is that fact plus a durable host epoch in the session book (`federation/sessions.json`, created only when federation runs), never socket reachability. Every federated session transition writes the book first (with a write-ahead intent) and ProseQL second; `Sessions::recover` finishes intents before the core serves. A host summary is a single-writer key exported with `Basis::OwnLatest`, which supersedes only this core's own latest records of the key | Handoff relied on `device_is_reachable` and one local batch; across cores there is no shared batch, and a socket says nothing about who owns a session. A separate file keeps the ProseQL schema unchanged when federation is off. Cost: two durable writes per transition, and a corrupt book stops the core rather than guessing |
| D61 | A session record on a peer is a read-only view. It lives only in the book, so no command, timer, expiry or output path on the viewing core touches it. `session.list` lists views with `includeUnreachable` and `reachable: false`; `session.command.send` answers `unreachable`, `session.command.run` `notHost`, `session.retire` `unreachable`. Commands are not forwarded across cores in stage 3 | A console command against a host that may be unreachable must fail explicitly and never apply locally. Cost: a console must use the core that hosts the session; the public `RpcSession` cannot tell a view from an unreachable local session |
| D62 | Cross-core handoff is pulled by the target. `session.handoff` with a peer view as source writes a content-addressed request naming the source epoch and answers `pending`; the source host decides once per request id: a release (carried playback with the sleep timer, epoch + 1) or a refusal (`superseded`, `sourceUnreachable`, `retired`, `unknownSession`, `outputUnsupported`); the target accepts idempotently. A local handoff on the host also raises the source epoch. A handoff whose target is a peer view is refused (`session.targetOnPeer`). `SessionHandoffOutcome` gains `pending` and `superseded`, sent only under federation | One release per epoch means two targets can never both win, and an idempotent accept means a lost reply, a repeat or a crash never moves a queue twice. Cost: a handoff across cores takes at least one round each way, and push from the source is not offered |
| D63 | A pending request never times out and is not cancelled in stage 3. A refusal is reported to a caller once; the next call is a new request (attempt + 1). A release into a busy or missing target waits in the book, is listed as a conflict, and the next `session.handoff` accepts it once the target is idle | A timeout cannot prove a release (limit A). Cost: a request to a host that never returns stays `pending` for ever, and a person who changes their mind hands the music back afterwards |
| D64 | Retirement and the 30-day expiry stay host-local. The host writes the tombstone before it deletes the row and exports it as the summary's last value; a peer drops its view only on that tombstone and publishes `session.retired` | Absence must never delete (D51). Cost: views of a host that is switched off for good stay listed on its peers |
| D65 | One host core per output target. `output.session.create` is refused (`session.outputHeldByPeer`) while a peer's view holds the same plugin and target. Two cores that host one speaker after a partition are listed as a conflict on both and neither is stopped automatically. Output sessions are never moved by handoff | The speaker is local hardware; stopping one session automatically can silence the music that is playing. Cost: during a partition two cores can drive one speaker (limit E) until a person retires one |
| D66 | The worker settles a queued session command as `Removed` only when the explicit retirement marker exists (from `session.retired`). A session absent from a list, or `unknownSession` from the core, defers that session's commands with a visible reason and lets other sessions' commands drain | A stale core's list, or another core's, proves nothing (D51). Cost: a command for a session retired while the worker missed the retirement event stays queued and visible until a person clears it |
| D67 | A host summary leaves out the live position (0 while playing, exact otherwise, D68), and a view carries a core-local revision | Position changes every second and would grow the never-compacted log; revisions are never compared across cores. Cost: a view shows queue, cursor and transport, not live position |
| D68 | A target may cancel its waiting takeover (`session.handoff.cancel`). The cancel is durable and exported; the target never accepts after it. A host that sees the cancel first refuses; a host that released first puts the playback back, paused and at a new epoch, into its own session when that session is still empty at the release epoch, else keeps it stranded and listed. `session.continue` creates a new session hosted by the calling device from a copy of a view's queue, cursor and position, and cancels the waiting takeovers of that view. Summaries carry position while not playing. A stranded queue is continued the same way (`session.stranded.continue`, U75b): settlement and new session in one durable write, a repeat with the same continue id returns that session, another is refused | When the host is gone for good, the user needs a way forward that is not repair, and a copy under a new id can never make a second host of the old session. Cost: a continued session starts the current track from the top when the host was playing, and a stranded return needs a person |
| D69 | Removal settles views. `Domain::membership` (stage 3 trait change) tells a domain which nodes durable membership removes, after every membership change and at start. Views of a removed core are marked `removed`; takeovers to or from it are refused `hostRemoved`; queued host commands against its sessions are rejected `session.hostRemoved`, and wait (`session.hostedElsewhere`, retryable) while it is a member. `session.peers.list` shows each view's host as `reachable`, `unreachable` or `removed`; reachability comes from recent sync hellos and only filters listings | Only durable evidence may settle anything; a timeout or a silent peer may be a host that still plays. Cost: a removed core that was in fact still playing keeps doing so, and the account no longer hears about it |
| D70 | Every media file and candidate records its provenance and a replication permission. Policy, in `media/provenance.rs` only: operator imports replicate; provider downloads, unknown (pre-D70) rows and provider streams stay local; mirror copies relay under their origin's proof. An operator changes one file with `pyxis federation media-permit`; taking back a grant marks the file withdrawn so the mirror signs a withdrawal. A file that may have been announced keeps a `released` row when its bytes go | Copy only what may be copied, and never copy v2 data of unknown origin by default. The authority doc already named operator imports as the user's own files. Cost: existing libraries copy nothing until the operator grants files; the media file and candidate schemas gain optional fields |
| D71 | A media manifest is the value of a `media` domain record authored by the origin: track, version (the origin's media file id), length, blake3 digest, format, fidelity, provenance kind and permission. The record signature binds them to the account and the origin. The whole signed record is the proof: a holder stores it with its copy and serves it unchanged, so a receiver verifies a copy while the origin is gone. Only the origin writes a manifest; a relay never re-signs | One signature scheme, already domain-separated, already relayed unchanged by sync. Comics `mirror/proof.rs` signs a separate proof only because its catalog is not a signed log. Cost: a proof is a whole record (about 1 KiB) per copy |
| D72 | Media keys are written once per author and never edited: `m/<version>/<track>` manifest and `w/<version>/<track>` withdrawal by the origin, `h/<file>` held and `x/<file>` released by each holder. Per (origin, track) the current version is the best non-withdrawn permitted manifest by fidelity, then version id; the others are stale. Two values on one manifest key are a conflict that nothing copies and `resolve` refuses (a resolver would author a manifest for bytes it never made) | Independent immutable keys need no head versions and no clock, and give every core the same answer. The ranking follows VISION quality first. Cost: a broken or hostile origin's conflicting manifests stay listed until it is removed |
| D73 | Media bytes travel on their own ALPN, `pyxis/federation/media/1`: one stream per `Request { account, key, offset }`, answered by `Offer { proof, offset, length }` and raw bytes, or `Refused`. The holder checks, per request, that the peer is a current member in its own view, that the key is a current offer and that it holds a ready file of that digest; a transfer in flight is registered as a live round, so a removal cuts it at once | A per-request check holds on an existing connection and a fresh one; the live-round registry already cancels sync on removal. Record values stay small and sync rounds stay bounded. Cost: one more ALPN and a byte path that never goes through plugin stdio (D8) |
| D74 | A partial file is named by its signed digest, never exceeds the manifest length and lives under `media/<account>/.mirror-partials/`; partials of unwanted versions are dropped and a new transfer must fit the partial budget. A pass resumes from the partial's length from any holder, checks length and blake3 after the last byte, then checks again that this core is a member and the offer is still current with the same proof, and only then publishes (rename, row, candidate). A wrong proof, overlong stream or wrong digest discards the partial and skips that holder for that version for 10 minutes. The replaced copy is released only after the new one is published | Resume is safe because the digest, not the holder, decides; a crash at any step is finished by the next pass. Cost: a corrupt holder costs one wasted transfer per version per 10 minutes |
| D75 | (Amended by D113: a member's verified copy is a remote candidate when this core has none.) A peer is never a playback candidate. A copy becomes a local candidate only by verified publication, so `media/candidates.rs`, listings (`rpc/dispatch/formats.rs`), the output path and `/stream` see one set of candidates and never wait for a peer. The quality-first ranking of provider candidates is unchanged and stays in `resolve_best` (question to Simon pending) | A manifest or a partial file must never look playable, and a peer that never answers must never delay playback. Cost: a better version on a peer plays only after it is copied |
| D76 | Readiness judges media as if this core were gone. A version counts as copied only while another current member has an unreleased held record for the digest its origin signed; this core never counts, as holder or as origin. Each library track that no other member holds is listed as `notCopied`, `excludedByPermission`, `providerOnly` or `missing` | A manifest on a peer, a partial file or a released copy keeps nothing playable. Main-agent review of the first draft. Cost: provider-only tracks always count, because another core's plugins are not evidence this core can read |
| D77 | A withdrawal by the origin makes every holder release its copy of that version; a stale copy is released once the current version is published on the same core. Releases are signed records, never inferred | Taking back a permission must reach copies already made, without inferring deletion from absence (D51). Cost: a holder that never hears the withdrawal keeps serving its copy (partition limit B) |
| D78 | Rows written before D70 are classified once, on open, from evidence already in the store, and the evidence is written beside each row: a local candidate (or an untouched row) by `media import-local` (`operator:zao-import-20261124`) is `operatorImport`; a local candidate by a Soulseek upgrade is `providerDownload`, with the track's completed `fidelityUpgradeJobs` row named when there is one; anything else stays `unknown` with evidence `none`. Candidates restate it in the same commit. Operators grant or withdraw by provenance kind in bulk, with a dry run, and readiness shows files and bytes per kind and permission | An existing library must copy without per-file grants, or retiring its core loses it (main-agent review). The store already names who wrote each candidate. Cost: a file imported by hand some other way stays unknown until granted; an import whose candidate was rewritten later loses its evidence |
| D79 | **Superseded by D89.** Soulseek (provider) downloads are never copied by default, and stage 2 has no switch to change that; only a per-file operator grant (D70) makes one copyable | User goal: Soulseek downloads copy only when policy permits, default no. A per-core switch would copy third-party peer-to-peer files to other cores with no person deciding per file. Cost: a core that holds only Soulseek upgrades leaves them behind when it is retired, and readiness says so |
| D80 | The pause file (`PYXIS_FEDERATION_PAUSE_FILE`, D60 test setting) pauses the media mirror too: while it exists no media pass starts, as no sync round starts, and incoming byte requests are refused with every other incoming connection | Found when the sessions and media branches were integrated: a paused core kept fetching bytes from its peers, so a partition made with the pause file was not one for media. Cost: none outside tests; a transfer already in its turn finishes that turn |
| D81 | Membership evidence a core sends (a joiner's bundle, a refused peer's removal proof) is every membership record it holds: its log's and the checked records it learned outside the log (`bootstrap`), through `Binding::membership_records` | A core that paired and lost its inviter before any sync round holds the inviter's records only from pairing; its log-only bundle could not prove the joiner's admission, so the joiner waited for ever (seen as `an_admission_by_a_removed_member_is_never_accepted` timing out, 10 of 32 parallel runs). Turning a core off for good must not stop the others from pairing. Cost: none; every record is signed and checked again by the receiver |
| D82 | One function maps an old album or track id to its canonical id: `db::aliases` (successors of `libraryRetired` rows), below the library and media. Alias projection points candidates and media files at the canonical track, also on a core that never held the old track. The media mirror reads every manifest, withdrawal and held record through the reading core's track aliases and never rewrites a signed record; a copy is published on the canonical track. Per (origin, version) the first manifest is the offer | After two cores merged one album, a permitted file imported for a losing track was copied under the old id: the copy never attached to the canonical track, the survivor could not play it and readiness called the track `missing` (`a_copy_of_an_aliased_track_plays_on_its_canonical_track_after_its_core_is_gone`). Cost: an origin re-announces such a version under the canonical track, one more manifest record per aliased file |
| D83 | The worker removes a cached session row that a successful list omits only when the bound core listed it before and hosts it; each row records the core that last listed it and whether that core showed it as a view (`session.peers.list`). Every other row (a view of another core's session, or a row learned from the core before `rebindCore`) stays until its `session.retired` marker. A core that predates the peers list hosts everything it lists; an unreadable peers list removes nothing that pull | A stale list or a survivor's list proved nothing (D51), yet `applyList` deleted every omitted row, so a rebind lost the cached sessions of the retired core while their commands stayed queued (`session-cache.test.ts`). Cost: one more RPC per session pull; a row of a session retired while the worker missed `session.retired` stays until a person clears it, as its commands do (D66) |
| D84 | A listing resolves a local file from its ready row and one stat (a regular file of the recorded length); it reads no media bytes and writes no row. Only serving (`/stream`, the output path to a speaker) and two repair decisions that act on one file (a fidelity upgrade attempt's current fidelity, `media import-local`'s current fidelity) verify the blake3 digest; serving also touches the access time and quarantines a changed file. Every other read resolves as a listing: track listings (library, source, catalog through `TrackFormats`) and the upgrader's eviction-retain pass over queued tracks. Readiness, the media plan, media status and the byte channel read rows only. Guard: `ten_listings_of_large_files_cost_less_than_one_serving_pass` | Found by the stage 2 migration trial on a copy of the real v2 data: since 484fac2 every listed track went through the serving check, so `library.albums.list` hashed all 1,766 files (53.7 GB) and wrote 3,832 access times, and did not answer within 300 s (the deployed e0b7d34 answers in under 1 s). Cost: a file whose bytes changed at the same length is listed with its format until `/stream` refuses and quarantines it |
| D85 | Readiness judges the tracks that a live album links (`albumTracks`), not every `tracks` row. Removing an album deletes its links and keeps its track rows (aliases and old listens resolve through them), so those rows are not library music | Found by the real-process matrix: after any album removal, a removed album's track without a copy held `excludedOrUnavailableTracks` at `ok: false` for good, so `readiness` never answered `ready: true` again. Cost: none known; the other reads of `tracks` are lookups by id |
| D86 | A round stores and projects each received batch in one blocking task, which runs to its end even when the round is dropped. A connection loss ends `sync::serve` and drops every round task on that connection (the `JoinSet`), and a failed push ends `exchange` | Found by the real-process matrix (`kill -9 around listen persistence`, 2 of 2 runs before, 3 of 3 passing after): when a peer died mid-round, the survivor had stored the peer's batch but the dropped task never projected it, and every later round found those records already held and projected nothing, so the survivor's journal lacked the peer's listens until its next restart. Cost: none; a crash between the two steps is still finished by the start-up projection. No loopback test reproduces the race; the matrix scenario is the reproducer |
| D87 | Serving resolves a requested track id through the alias tombstones (`db::aliases`) before it reads candidates: `/stream`, the output path, the fidelity upgrader and listings of a retired id play the canonical track. `resolve_id` compares a candidate with the canonical id | Found by the real-process matrix: after two cores merged one album (D55), a client that still named the retired track id (a cached queue, a playlist made before the merge) got `404` from `/stream` although the survivor held verified bytes for its canonical track; D82 moved the candidates, not the requests. Cost: one tombstone read per resolution, one tombstone list per listing |
| D88 | Quality first, the local copy on failure. `resolve_best` still ranks a higher-fidelity provider candidate above a verified local file. When `/stream` or the output path picks a provider candidate and its stream resolution or upstream fetch fails before the first upstream byte (plugin timeout, plugin error, network error), the same request serves the best verified local candidate of the track (`Media::fallback_local`, one rule for both paths) and names it in `x-pyxis-candidate-id`; an output ticket falls back only to a local file of its selected format. A failure after bytes started, or with no local candidate, returns the original failure. The wait is the existing plugin call timeout; no new timer | Simon's decision, 2026-12-20 (option b of the D75 question). Keeps VISION's quality-first rule and still plays what is on disk. Cost: offline, a track with a higher-quality provider candidate waits up to the plugin call timeout (30 s by default) before the local copy plays, and a listing's `atFetch` can name a different candidate than the bytes served. An upstream that accepts the connection and then never sends is bounded only by the byte client's limits, not by the plugin timeout |
| D89 | Soulseek (provider) downloads copy between the cores of one account by default: `default_replication` gives `providerDownload` the permission `replicate`. It supersedes D79. Soulseek itself still never uploads (D10); the copies travel only between members of the same account over the media mirror. Existing Soulseek rows already classified `providerDownload` (D78) become copyable without a grant. A per-file or bulk `media-permit --forbid` still keeps any file local. Readiness counts Soulseek files as permitted bytes that must be copied before a core is ready, no longer as files left behind | Simon's decision, 2026-12-20: he wants his Soulseek upgrades on every one of his cores, so retiring a core loses none of them. Cost: Soulseek-acquired files now leave the core that downloaded them, to every member core of that account, and use their disk; a core is not ready to retire until each of them is held elsewhere |
| D90 | Readiness has blockers and consequences. Blockers make `ready: false`: unsent writes, permitted bytes no other current member holds, unsettled sessions (one playing here, a release or request in flight) and conflicts with a record only this core holds. Consequences never block and are listed with counts and bytes: library tracks no other member can play by reason (`excludedByPermission`, `providerOnly`, `missing`, `notCopied`), files that may never be copied by origin (`soulseek` by name), paused sessions a peer continues from its view, and conflict listings that exist only here. `summary` says each in a sentence; `checks` stays, each marked `blocking` | Simon decides from readiness whether he may switch a core off. Before, every provider-only or missing track and every paused session with a queue made `ready: false`, so on his real library (3,832 tracks, 1,766 files, 1,554 of them Soulseek downloads) readiness could never answer yes, and the matrix had to work around it. Cost: a paused session's live device state (volume, fade) is not carried; its queue, cursor and position are |
| D91 | A projection that commits an album change publishes the realtime event a local write of that album publishes, to that local account's subscribers only: `library.album.state` for the canonical id, `library.album.removed` for a removal and for every local id a merge made an alias. Session views already published. Listens, playlists, settings, shelves and bookmarks publish nothing, as their local writes publish nothing | Found by the real-process matrix: a client subscribed on one core never heard an album another core added until its next pull. The library domain calls a `LibraryEvents` sink after its locks are released; `Federation::start` takes it with the session sink as `Events`. Cost: one album read and one format read per projected album change |
| D92 | A library row from before federation (no basis, no pending row) is held from projection only until this core's first export of it is one of its heads; then its key merges like any other and the projection writes its basis | Found by the migration trial: on a copy of the real library (370 albums written by the deployed v2 binary, which writes no replica rows) not one album ever got a basis row. Its key stayed held for good, so a peer's edit of such an album never reached the core that held it first, and every export rebuilt all 370 values from the candidates. The authority doc already said "held until then"; the code held forever. Cost: the first export of a large library projects every key once |
| D93 | The network loop only accepts connections; exports, join polls and round starts tick on their own task. `PYXIS_FEDERATION_EXPORT_DELAY_MS` (test setting) slows each export | Found by the migration trial: the first export of the real library ran for longer than a dial waits (5 s), and the loop awaited it before it accepted the next connection, so a peer's join timed out again and again. Cost: none |
| D94 | Readiness counts only current permitted versions as unreplicated bytes. A permitted version that a better version of the same (origin, track) supersedes is never copied (D72), so it is a consequence, `supersededVersions`, with files and bytes | Found by the real-data trial after a full sync: 1,758 of 1,766 files were copied, and the remaining 8 were superseded versions that no peer would ever fetch, so readiness stayed `false` for good. Cost: the older bytes stay on the retired core; the track plays from its better version |
| D110 | Media placement follows per-core capabilities, not cloning: access from anywhere, no home device. Each core configures `holdsMedia` (keep copies), `servesMedia` (serve verified copies to members) and `streamsFromPeers` (play from a member's copy when there is none here), all on by default (`PYXIS_FEDERATION_MEDIA_HOLDS`, `_SERVES`, `_STREAMS_FROM_PEERS`). They are local configuration, never a rule for another core; peers see them only as the node's own `c/<node>` record, the highest generation winning. A core with `holdsMedia` off copies nothing and keeps only what it originates; it releases a copy only when another member holds that version. Sources skip members that advertise they do not serve | Simon, 2026-12-20: copying everything everywhere can fill a device's disk; every core is a set of capabilities it opts into. Cost: a core that opts out of holding depends on its peers for everything it did not originate |
| D111 | Copies never take the last of the disk. Before each transfer the core reads free space with statvfs (`f_bavail`) on the media directory's filesystem and starts only when the remaining bytes plus a reserve fit: by default the larger of 10 GiB and 5 % of the filesystem (`PYXIS_FEDERATION_MEDIA_RESERVE_BYTES`, `_RESERVE_PERCENT`), with an optional hard limit on the bytes of copies (`_LIMIT_BYTES`). ENOSPC or EDQUOT during a write aborts the transfer, discards the partial and backs off; a copy is never torn | Overlay mounts report the filesystem beneath, compression and copy-on-write make free space approximate, and other programs share the disk, so the reserve is a margin and the write path is the guarantee. Cost: a core with less than 10 GiB free copies nothing until the reserve is configured lower |
| D112 | Space on a core goes, in order, to pinned versions (an album, artist, playlist or shelf this core pins; local per-core intent in `federation/media-pins.json`, never replicated), then the next tracks of sessions hosted here (`PYXIS_FEDERATION_MEDIA_PREFETCH_TRACKS`, default 5), then every other permitted version until the reserve. Only a pinned or prefetched version evicts: unpinned, unprefetched copies, least recently played first (`lastAccessedAt`, touched on every serve), never this core's own original and never a version no other member holds. A copy is released in two steps: the row says released and the release is signed in this core's log, then the bytes go. `media` lists each pin with whether it fits and the bytes it is short by | Simon, 2026-12-20. Pins are intent; filling never evicts to fill, so copies do not churn. Refusing to evict a sole copy keeps eviction from losing the last copy of an account's file. Cost: a pin can stay unmet while every other copy here is the last one anywhere, and "least recently played" is the local serve time, not the listen journal |
| D113 | A member's verified copy is a remote candidate, used only when this core has no verified local copy, so held music never waits on a peer. Against provider candidates it ranks by quality and joins the D88 chain: a better peer version goes before the provider, a worse one after the provider and the local fallback. `/stream`, the output path (a `peer:<origin>:<version>` candidate in the ticket) and listings (`atFetch` with that candidate) use one source, registered by federation on the media handle; offers come from local state only. Built: authenticated, verify before the first byte: the bytes come from a current member over the media channel into the version's partial, and are published (as a copy when this core holds media and has room) or kept as a verified stream file only when length and blake3 match the signed manifest; a mismatch discards them, rejects that holder and tries the next. `streamsFromPeers` off disables it. Amends D75 | Simon, 2026-12-20: play from a peer, but only without a local copy. Bao verified streaming would serve bytes as they arrive but needs an outboard tree per holder, which the channel does not carry. Cost: the first byte waits for the whole file from the peer, and a listing's `atFetch` peer candidate can fail when no serving member answers |
| D114 | With copies no longer everywhere, the D90 blocker `unreplicatedPermittedBytes` names every permitted file only this core holds (`files`: file, track, origin, version, bytes). The operator settles them per file or all at once, with a dry run: `media-pull --to <node>…` asks named current members that advertise `holdsMedia` to keep them (each pins the versions on itself and answers how many), and the blocker clears when their held records arrive; `media-accept` accepts the loss (kept in `federation/media-accepted.json`), which moves the files from the blocker to the consequence `acceptedLosses`; `--undo` takes it back | Simon, 2026-12-20: readiness must say what only this core holds and offer an explicit way out. Pulling pins on the target, so the copy survives its eviction rules. Cost: a pulled version can evict another unpinned copy on the target, which may then be only here; readiness then names that one |
| D95 | Wall time, randomness, ids and durable-write points go through one seam, `crate::ambient`: `now`, `instant` (local expiry and back-off hints), `fill`, `below`, `ulid`, and `durable(path)` before every durable write (ProseQL commit, federation state, session book, auto-claim marker, media import, mirror partial chunk and copy rename). With nothing installed every call is the system's. The federation fault campaign installs one seeded ambient per simulated core, on a thread or for one Tokio task; `ambient::blocking` carries it onto the blocking pool. A guard test fails when a covered module calls `Utc::now`, `Ulid::new`, `OsRng` or `SystemTime::now` directly | The campaign must run the shipping code, replay one seed exactly, skew one core's clock and stop a core between any two durable writes; a parallel model of the code would prove nothing about it. Cost: a thread-local lookup per clock read, id and durable write; ProseQL's own row timestamps stay on the system clock (data only, never ordered); a torn write inside one atomic file replace is not simulated |
| D96 | The peer protocols run over any stream. Sync, pairing and the media channel dial through a `federation::transport::Dialer` and speak over an `AsyncRead`/`AsyncWrite` pair; the serving ends (`sync::respond`, `pairing::answer_on`, `media::channel::respond`) take the authenticated peer id and the two halves. Production's dialer is iroh, which keeps the connection caches, the forget-a-silent-peer rule and the close after a pairing answer; the federation fault campaign's is an in-memory network with seeded faults | The campaign must cut, drop, duplicate, reorder and corrupt frames inside the real round, pairing and byte code, not a copy of it. Cost: three generic protocol entry points, and connection reuse lives in the adapter rather than the protocol |
| D97 | The federation fault campaign is a deterministic simulation inside the crate (`federation::simulation`, test-only) that drives the shipping `AppState`, `Engine`, domains, store, membership, session book and media mirror. Only time, randomness, transport and process lifecycle are replaced, through D95 and D96. An independent oracle records what was acknowledged and reads raw state (wire frames, journals, ProseQL rows, the session book file, media bytes hashed itself); it checks safety after every step and convergence after a final heal, and counts each documented weaker outcome (B, C, D, F, G) by name. `just fedsim` runs N seeds on bounded threads and writes a report; `just fedsim-replay` replays and shrinks one seed; fixed seeds and the shrunk reproducers of every defect found run in `test-rust` | The goal (stop any core for good, the others converge with no silent loss) is a claim about every interleaving of faults; real processes reach a few. The generator version goes into every report, so a seed names one run. Cost: output sessions (limit E) need an output plugin process and are not simulated; the TypeScript worker is not driven, only the RPC it calls |
| D98 | A removal's `until` is the highest seq of the removed core that the remover holds or that another current member reported holding in its last durable summary (`Binding::peer_heads`) | Found by the campaign (seed 107): a gone core's last bookmark reached one survivor; the survivor that removed it had not received it, so the removal cut it off on every core, also on the survivor where a client had acknowledged the same bookmark. Records a member already accepted while the core was a member stay. Cost: an operator should remove a gone core after one sync round between the survivors, so their summaries are current |
| D99 | A withdrawn original is never granted again: `media-permit --file` answers `withdrawn` and a bulk grant leaves it out. Offering the bytes again needs a fresh import, a new version | Found by the campaign (seed 92): publish, withdraw, grant; the core reported the file permitted while its signed withdrawal, which is never taken back (D72), kept every peer from copying it. Cost: a person who changes their mind imports the file again |
| D100 | **Superseded by D122** (the wait is removed; D120 lanes close limit G). After every start a core authors no data record for a binding (export, resolve) until one member it had at that start (and still has) has sent its summary, and until it holds as much of its own log as that member reported: it first takes back its own newer records. Local writes, reads and playback never wait; only their records do. Members admitted since the start never block, and membership changes (invite, admit, remove) never wait: a core left alone with gone members must still remove them | Found by the campaign (seed 83): a core restarted from an older copy of its disk wrote new records at log positions its peers already held with other content. The summaries still matched in length, so no core even listed an equivocation, and acknowledged listens were missing on both sides, silently. Waiting for every member closes it fully, but then survivors that restart stop replicating to each other while a gone member is not yet removed (it broke `three_cores_survive_the_introducer_and_a_fourth_pairs_through_a_survivor` and the limit B, D and F reproducers). Cost: limit G, a restored core that first hears a member which missed its newest records still forks |
| D101 | Only authorized records carry an exported value; a post-removal record carries nothing. No domain exports what its projector wrote: the listen domain exports only rows its own principals wrote, and a principal that re-sends a listen this core already holds from the projector vouches for it (a `vouched` row in `listenConflicts`, exported like evidence) | Found by the campaign (seed 46): a client's listen reached a core that was removed past its cut; the client sent it again to a current member, which acknowledged it as a duplicate and never exported it, because the removed core's post-removal record counted as carrying it, and its row was the projector's. A removed peer's write is still never re-authored: no projected value is ever exported. Cost: one more local row per vouched listen |
| D102 | Projecting a listen resolution on a core where another local account holds the event id keeps the key listed as a conflict; it never reads as settled while no row exists | Found by the campaign (seed 272): an id both accounts used was a listed collision on the cores holding both; after a person resolved the key, those cores reported it applied, dropped it from `conflicts`, and still held no row for the account. Cost: such a key stays listed for ever (no choice can import it), as the collision rule already said |
| D103 | `account.conflicts.list` lists every record a removed core wrote past its removal's cut that this core does not show: an entry for its domain and key with no alternatives and `postRemoval` records (author, seq, value; for a listen also event id, device and time), an additive optional field. A listen is listed when the journal lacks it; any other record when no authorized record of its key holds the same value. The operator's `conflicts` listing names each post-removal record's value and whether it is shown | Found by the campaign (generator 3): a core's write reached one survivor, the core went, and another survivor removed it below that write, so the write is cut on every member (limit B). For a listen (seeds 267, 2966, 3389, 4761, 9632) the survivor that never got it lacks it for good; for an album merge (seeds 147, 2044) every member settles on another album id and the gone core's manifest is never copied. Readiness counted it under `conflicts` and the operator socket listed it, but no public read showed what was cut. The campaign oracle accepts the limit only when this listing shows it (`a_cut_listen_is_listed_where_it_is_missing`, `a_cut_album_and_manifest_are_listed`). Cost: one journal read per post-removal listen per listing; a removed core that kept running lists every later record, `c/` advertisements and held records included |
| D104 | A pending register edit settles on any authorized head that carries it: the same value on a version that covers the edit's whole captured basis. The engine skips exporting exactly such an edit; one function, `domain::carries`, decides both | Found by the campaign (seed 677 under generator 3): two cores removed one album on the same basis, so their removals were byte-identical. The first record carried the second core's export, so the engine wrote none, while the library domain settled a pending row only on a head this core wrote: the second core's key stayed pending, its projection wrote nothing for good, and it never showed the album that the concurrent tag edit kept (D56), nor the conflict. Reproducer `a_removal_another_core_made_identically_settles`. Cost: none; a peer value that does not cover the basis still carries nothing and settles nothing |
| D105 | Only an authorized record carries an exported value, for every basis: an `OwnLatest` value (a session summary) is carried only by this core's own latest record when membership authorizes it | Found by the campaign (seed 2779 under generator 3): c0 removed c2; c2, not yet told, created a session; then c2 paired again with a fresh `since`. Its summary record was past the removal's cut and stayed unauthorized, yet it counted as carrying the summary, so c2 never wrote it again and no member ever had a view of a current member's session. D101 had made the rule for `Independent` and `Supersedes`; `OwnLatest` still read the raw log. Reproducers `an_own_latest_record_cut_by_a_removal_carries_nothing`, `a_repaired_core_writes_its_cut_session_again`. Cost: none; a removed core that is not paired again still writes nothing |
| D106 | A new playable file's media-file row and its local candidate are one durable commit (`CandidateRepository::add_file_with_local`), for an import and for a mirror copy. `add_local` alone only names a row an earlier binary left without a candidate | Found by the campaign (seeds 7167 and 13 under generator 3, once peer playback ran over the simulated network): a crash between the two commits of an import left a ready row that the mirror announced and peers listed `atFetch`, while the origin had no candidate, so it never played its own file and peer playback answered 502. Reproducer `an_import_crash_leaves_row_and_candidate_or_neither`; guard `a_local_candidate_is_added_alone_only_to_repair_an_old_row`. Cost: a row an older binary orphaned is repaired only when the mirror publishes that version again; an orphaned original stays unplayable on its origin until it is imported again |
| D107 | A sync hello carries the sender's signed membership records about itself and their authors' admissions (an optional field; older cores send none). A responder that holds the sender as a known node but not a member learns those records before it judges, so an admission another member wrote reaches it from the admitted core itself | Found by the campaign (seed 2259 under generator 3): c3 removed c1, c1 paired again through c0, and c0 went for good before any other member heard the admission. c1 was a member in its own view; c3 and c4 refused it at every round and sent only the removal, so neither side ever got the other's writes (c3's tag edit never reached c1). Reproducer `a_member_admitted_again_by_a_gone_core_shows_its_admission`. Cost: up to 64 signed records per hello; a node that membership never named is still refused without reading them |
| D108 | A listed album conflict that the album key alone would name (a collision with another local account's ids) names the album in its reason: title, artist, album id and key; a removal names the ids it removes. A match override's collision names its pair | Found by the campaign (seed 7190 under generator 3): c0, restored from a copy without an album of account P, added the same upstream album to account Q with the same track ids. c1, which holds both accounts, listed `album/<hash>: an album or track id is already used by another local account` with no alternatives: a person could not tell which album was missing. Reproducer `an_album_collision_names_the_album`. Cost: the reason carries this account's own album title; it still never names the other account |
| D120 | Each start of a core writes on a fresh log lane under the same node identity. A record carries its `lane`; `seq` counts per (author, lane), each lane contiguous from 1; summaries, `peer_heads` and membership `seen` name logs per lane; each (author, lane) counts on its own version-vector clock (lane zero on the author id, any other lane on an id derived from author and lane). A lane is a generation (one past the highest own lane the disk holds) and 32 random bits. Membership `since` and `until` become cuts: the lane-zero fields plus `sinceLanes` and `untilLanes`; a lane an admission does not name starts at 1, a lane a removal does not name stops at 0. A join reports the joiner's next seq per lane. Records, summaries and membership values written before lanes read as lane zero, unchanged byte for byte; a laned record signs under `pyxis/federation/v2/record`. Sync moves to ALPN `pyxis/federation/sync/2`: federation is off by default and no deployment runs with it on, so no running pair of cores is cut apart by the new protocol. Per (origin, version) the first manifest is the first by (lane, seq) | Limit G (campaign seed 589): a core restored from an older copy of its disk wrote at positions its peers held with other content, and D100's wait for one member could not prevent it when that member had missed the newest records. A fresh lane makes the collision impossible without waiting for anyone, and the forgotten records come back through ordinary sync. Comics `write_from` already allocates a distinct clock lane under the same author. Cost: one version-vector entry per start that writes a key, and one summary entry per start that writes anything (no compaction yet, see Deferred); the version bound rises from 256 to 4096 entries; cores of earlier builds and of this one do not sync with each other until all are upgraded; a fresh admission after a removal starts every lane it does not name at 1, so a lane a removed core wrote that neither it nor the admitter holds at pairing time is authorized again |
| D121 | A summary names, per log, the digest of its last record beside its seq. Where a peer's last record of a log differs from the record this core holds at that seq, this core sends its own record there and nothing above it. A receiver keeps the record its log holds and the other as evidence (64 forks per binding at most), stops taking that log for the batch, and lists the pair under `equivocations` with author, lane, seq and both records (domain, key, digest, value). Every round sends the fork pairs a core holds first, so every member lists them; a batch that adds nothing writes no state | Lanes stop restored disks from forking, but a cloned node key or a buggy writer can still put two records at one (author, lane, seq), and equal summary lengths hid that from every core (the shape of limit G). A fork must be kept and shown, never dropped or re-signed. Cost: 16 bytes of digest per log in every summary; up to 128 extra records in every round while forks are held; beyond 64 forks per binding further pairs are not kept; a forked log stops replicating between the two branches until a person removes the offending node |
| D122 | A start writes at once: D100's wait for one member's summary is removed, because a fresh lane (D120) never takes a position a peer holds. The records a restored disk forgot return through ordinary sync, and its new writes are concurrent with them. An `OwnLatest` export is carried only while this core's own latest records of the key are one record, so the next export supersedes two concurrent own heads together | The wait existed only to keep a restored core off positions its peers held, and it could not do that when the member it heard first was stale (limit G). With lanes it guards nothing, and it delayed every start's records by a round. Without it, a restored session host could hold two concurrent summaries of its own (the one it forgot, the one it writes now), listed as two claims for good because its current value was carried by one of them. Cost: a register edit made right after a restore can be concurrent with an edit it forgot and is merged or listed, where the wait sometimes fetched the forgotten edit first; a restored host writes one extra summary record |
| D123 | Tag dots (the add identities of an album's observed-remove tag set) use an origin per start: the stored replica origin plus a random id made at the first edit of each process (`Replica::edit_origin`). The stored origin stays for device continuations and for the first export of rows from before federation, whose value must not change between starts | Found by the campaign (seed 537, shrunk by the campaign worker): a core restored from a copy taken before a tag edit edited the album again. Its stored origin and counters came back with the disk, so it gave a new add the dot the forgotten edit had used, and every core read the new add as already removed: an acknowledged tag was lost everywhere. Same cause as limit G (a counter of a persisted identity restarts after a restore), in the library's own counter, which lanes do not cover. Cost: one more entry in an album's tag context per start that edits its tags (about 60 bytes) |
| D130 | Amends D54: only the running federation engine enables replica capture, per durable local account binding. No capture or origin writes while off or before binding. | An unbound account keeps the ordinary store path. First export reads existing rows (D92). Edits made while off after earlier federation have no captured basis; do not turn federation off to simulate a partition. |
| D131 | D59 requires the authenticated destination snapshot to match the stored federated account before rebind and each bound sync, including sessions. Missing proof refuses the operation. | Session-only sync of a federated account pays for a snapshot. Full sync reuses it. A worker must learn its binding before it can switch. |
| D132 | Send missing records on intact lanes before repeated mismatched tips within the round limit. Known fork pairs still travel separately (D121). | A mismatched tip never advances and could take the only slot forever. A continuous backlog can delay discovering a new fork. |
| D133 | Readiness checks acknowledgements outside rollback intervals, using the same `lost` predicate as listen convergence. For withdrawals it checks every acknowledgement and requires no surviving withdrawal record before counting `C.withdrawalErasedByRestore` (seed 2007). Convergence still counts a listen erased everywhere as `C.writeOnlyOnALostDisk`. | Seed 31367 shrinks to a listen **before** restore. Refusing retirement cannot recover a write already erased. A later acknowledgement still counts. |
| D134 | A bookmark add confirms the fact under this replica’s origin, even when the same bookmark already exists. It keeps the original creation time. | Seed 41397: a stale member projected an add that another member cut, then acknowledged a local add without capturing it. The confirming origin distinguishes the local fact from its projected basis. Cost: one extra field and a pending write on first confirmation. |
| D135 | Readiness asks current peers for their durable heads, start lane and verified permitted file digests on fresh authenticated streams. It counts no cached summary or unconfirmed holder. Reports name missing peers and confirmed epochs. | Seed 4324: a peer rolled back after its summary. Seed 3573: a holder lost its bytes after announcing them. Cost: retirement needs live peers and disk verification. Evidence cannot prevent a later disk loss. |
| D136 | Classify only old media rows without replication policy. Commit the file policy and candidate policies together, for individual and bulk grants and withdrawals. | Seeds 1, 1233, 40221: a restart mistook an explicitly granted unknown original for an old file and reset its grant. Seed 891: a crash between file and candidate writes withdrew a version despite an error response. Cost: one batch per changed file. |
| D137 | A manifest is not a holder. Playback and the mirror use unreleased current holders. A restored origin releases claims for missing rows and can fetch its own version as a mirror copy. A mirror verifies a copy on first use and after inode or change-time changes. Unwithdrawn copies with cut manifests still count at retirement. | Seeds 557, 7190, 31276, 9232: a restore or corruption left a false holder, or removal hid a local copy. Cost: one hash per changed mirror file and one more holder lookup. A removed origin cannot serve its last bytes. |
| D138 | Both transfer paths discard a bad partial but blame the last sender for a digest mismatch only when it sent the entire file. | Seed 6507 resumed at 23,354 of 79,346 bytes. A corrupt prefix caused a ten-minute rejection of the sole honest sender. Cost: a full retry before attributing a corrupt prefix. |
| D139 | A peer that refused a version or could not be reached is not a playback source during mirror backoff. The mirror retries it after backoff. | Seeds 2733, 3897, 4073, 7104 and 41371: stale holders on removed or gone peers produced a playable listing followed by 502. Cost: after recovery, the listing may wait for the backoff interval. |
| D140 | Refines D72: for a pass with live replies from every current peer and local verification, select the best held permitted version when nobody holds the preferred one. Report `older version in use` with both versions in media status and readiness. Recompute on each pass; never rewrite signed preferences or consider withdrawals. | Seeds 7698 and 9640: losing a newer file stranded the last older copy. Cost: a complete holder check before fallback. During the switch, release only against another confirmed holder, preferring origin then lowest id so mirrors cannot both release against each other. |
| D141 | On withdrawal also remove a mirror path with no file row. Derive the path from the withdrawn manifest, never from a track or an arbitrary filename. | Fresh seeds 50586 and 50605: a crash between rename and row commit left bytes on disk that the release scan could not see. The withdrawal was present on every surviving member. |
| D142 | Readiness, media-pull and media-accept use the same live holders. Only a confirmed replacement on another member of the same account for the same origin and track supersedes a local version at retirement. Eviction and opt-out also need live evidence and follow D140 custodian order for single versions. | A restored peer can still advertise bytes it lost. Cost: extra confirmation requests at eviction, opt-out and operator selection. A missing peer can leave a pin unmet or block retirement. |
| D143 | Finish signed releases and remove withdrawn copies even on cores that stopped holding media. Local playback, mirror verification, peer downloads and publication distinguish an I/O error from a completed hash mismatch. Retry unreadable files without releasing, quarantining or blaming the peer. | A transient read failure could destroy the last copy. A missing path can be filled again. Cost: an unreadable file can keep disk space and delay repair. Explicit withdrawals still remove copies. |
| D144 | Only a completed digest mismatch rules out a ready preferred file during version selection. Share one census for local and remote files. Confirmations separate `unreadable` digests from verified ones. Unknown bytes prevent fallback but never prove coverage or authorize deletion. Recheck placement after transfer before replacing an older copy. | A chmod 000 original lost its retirement blocker when a peer held only the older version. Cost: a read error can delay fallback, and replacement can require another round of requests. Replies without `unreadable` cannot prove a complete census and count as missing. |
| D145 | The 50 GiB provider-acquisition budget means provider downloads only. Acquisition eviction (`LocalMediaStore::evict`, run before each fidelity upgrade) counts and removes only Ready, unpinned, unretained `providerDownload` files, least recently played first; an evicted replicated download keeps its `released` row. `operatorImport` and `unknown` files are the user's own originals: they never count toward the budget, and no path removes their bytes (`MediaFileRecord::removable`, checked in `forget`, `delete`, `release` and `begin_release`; refused with `Irreplaceable`). Mirror copies stay outside the budget, under placement eviction (D112). Each eviction logs one line with the media file id, track id, provenance and bytes | Found 2026-12-21: eviction counted and removed every Ready, unpinned, non-mirror file, so a provider upgrade could delete operator imports, and with federation on an origin's replicated original with no holder check. Unzen sat at 49.97 GiB (43.37 GiB downloads, 6.59 GiB imports). A read-only audit of its database found 86 of the 298 files imported on 2026-11-25 gone (991,861,550 bytes); 77 of them, all lossy, still have the import's `retry` job and no local candidate. The log line makes a later audit independent of deleted rows. Cost: a Soulseek download may not be re-acquirable when its source peer is gone, so an evicted download can be lost for good; the user's imports can still fill the disk, since no budget limits them |
| D146 | A confirmation answer (`sync::confirmation::answer`) checks held files through the mirror's verification cache (`MediaMirror::intact`), as local version selection already did: a file is hashed again only when its inode, change time, length or recorded digest changed. Before, every answer read and hashed every held file. `media` status counts the bytes read for these checks as `transfers.hashedBytes`. Only single-file checks call `matches_digest` directly in `federation/` (a guard test lists them). | Found 2026-12-22: unzen to asama copied at about 525 KiB/s with both cores CPU-bound. A plan with any stale offer asks every peer for a confirmation at the start of each mirror pass, after each transfer, and before each served request, so each copied file made the peer re-read its whole library. On aka (24 files of 64 MiB, 4 stale versions) it cut throughput from 100–107 to 51–72 MB/s, cost the origin 19–29 CPU seconds instead of 4 for 1.5 GiB, and kept both cores busy 3–4 CPU seconds per 20 idle seconds; after the fix: 103–105 MB/s, 4.3 CPU seconds, 0.1 idle. On a library of tens of GB one answer would outlast the 10 s request timeout (inferred, not measured). Cost: bit rot that leaves the metadata unchanged is not seen until the file changes or the core restarts. |
| D147 | An export that the log already carries writes no federation state. The engine exports on every tick and on every wake; each save rewrites the whole `state.json` with an fsync, so a no-op commit per tick wrote the full state file every interval. | Found 2026-12-22 with D146: an idle receiver kept writing 1.2–2.5 MB per 20 s on a small test library, 0 after the fix. With the 4.5 MB state file on asama and a 2 s interval that is about 2 MB/s (inferred). Import already skipped a batch that adds nothing. Cost: none known; the commit still re-checks every export under the lock. |
| D148 | A paused core (D80) exchanges no record once the rounds it has in flight end. `sync::initiate` and `sync::respond` check the pause file again right after they register as live rounds, and federation `status` reports `liveRounds` (sync rounds and media transfers in flight). The test helper `Core::pause` returns only when that count is 0, so a test that pauses a core knows no record reaches it until it heals. | Found 2026-12-22: `three_cores_survive_the_introducer_and_a_fourth_pairs_through_a_survivor` appended one listen on b and then on c and expected both to accept it. On the slower aarch64 builder b's round reached c first and c accepted 0. A 600 ms gap between the two appends reproduced it every time; with c paused it passes, also with the gap. The pause file alone was not enough: a round that passed the connection's pause check before the file appeared could still deliver. Cost: a round that starts the moment a pause begins ends at once without syncing. |
| D149 | Only the main API listener is fatal: a core that cannot bind its API serves nobody, and systemd restarts it. Every optional listener (the LAN stream, the federation endpoint, the federation control socket) binds through `optional_listener::bind_with_retry`: a failed bind logs one warning (again only when the reason changes), records the reason in a `ListenerStatus` and retries with backoff (1 s doubling to 30 s) on its own task. The LAN stream rebinds when it stops serving. While it is down, `output.targets.list` and `output.group.set` keep listing the rooms and carry `streamUnavailable` with the reason, a play fails with the retryable `output.lanStreamUnavailable` and leaves the room reachable, and federation `status` reports `endpoint` (`unattempted`, `unbound` with the reason, or `bound`). The control socket starts before the endpoint, so `status` answers while the endpoint waits. One parser (`LanStream::from_base_url`) reads `PYXIS_LAN_BASE_URL` for both the listener and stream URLs. A guard test lists every file that binds a socket. | Found 2026-12-22 on unzen: DHCP gave the host 192.168.1.244 instead of .114, the LAN stream bind of `PYXIS_LAN_BASE_URL` failed, and `api::serve` returned the error, so the core exited and systemd restarted it 26 times; API, federation and library were down until the address came back by hand. The federation endpoint and control socket had the same cause in a milder form: one failed bind logged an error and left them down until the next restart. Cost: a core with a stale LAN address now runs without Sonos output instead of failing loudly; the warning, `streamUnavailable` and the play failure are the only signals. Shutdown used to stop at once with a LAN URL and drain without a limit without one; both now drain open API responses for at most 5 s. |
| D150 | Refines D149: no LAN address is configured. `PYXIS_LAN_STREAM_PORT=9000` binds the LAN stream on every IPv4 address (`0.0.0.0:9000`), and each output Play builds the stream URL from this host's source address on the route to that speaker: a UDP socket connected to the room's `address` from the latest topology reads its local address (`lan_stream::route_source`; no packet is sent). The lookup runs on every Play, so a new DHCP address needs no restart. The fixed `PYXIS_LAN_BASE_URL` still works; the port wins when both are set, with a warning. No route to the speaker fails the Play with the retryable `output.lanStreamUnavailable` and the reason. The host firewall keeps the port open on the LAN interface only. | Simon, 2026-12-23: unzen is reached only through Tailscale; only Sonos speakers, which cannot use Tailscale, need the LAN, and a hard-coded IP broke at the first DHCP change (D149). Cost: the listener also accepts on the tailnet and loopback unless the firewall closes the port there; it serves only token-bound `/stream/:trackId`. A host whose routing sends LAN traffic through another interface (for example Tailscale subnet routes that cover its own LAN) hands speakers that interface's address. A speaker that already holds an old URL keeps failing until the next Play. |
| D151 | A core advertises one API base URL: `PYXIS_API_URL` when it is an http(s) origin, else its bind address (an unspecified bind advertises `http://127.0.0.1:<port>`, which only a client on that host can use). An invalid `PYXIS_API_URL` logs a warning and advertises the bind address. Each core publishes `core/<its node id>` → `{"apiUrl"}` in a new replicated domain, `access`, which only that core may write. `account.cores.list` (`account:read`) answers this core first, then every current member with its label and URL; without federation it answers this core alone. No limit on the number of cores. unzen sets `PYXIS_API_URL=https://pyxis.hummingbird-lake.ts.net`; asama sets none and advertises loopback | Simon, 2026-12-23: "There should be no limit to the number of devices you can connect to." The player knew one address, unzen's, and died when unzen went off although asama's core held the whole library. A client must learn every core from any one it reaches. A setting, not discovery: only the operator knows which name a client can reach (tsnet sidecar, reverse proxy). A domain of its own, not a library key: a core that predates it stores unknown-domain records without validating them, while an unknown library key fails the batch and stops sync. Cost: a core that never sets `PYXIS_API_URL` and binds loopback is reachable only from its own host; a URL change shows on peers after one sync round |
| D152 | Device tokens are federated credentials. The token stays on the core that issued it; that core publishes its BLAKE3 hash as `device/<device id>/<its node id>` → `{"verifier"}` in `access` (only the named core may write the key). A device token that matches no local device row is accepted when a current member published a matching verifier and the device's replicated fact (D59) is present and unrevoked on this core; the principal is that device of the bound local account. Revocation on any core stops the token everywhere the fact arrives. A device without a local row renames through its replicated fact. `auth.device.continue` (D59) is unchanged | Before, a token worked only on its issuing core: the player could not use asama's core with the token unzen issued, and continuing a device worked once, so not for a third core. Trust model: a member core already holds every replicated record of the account and may invite, admit and remove members (D45), so accepting a member's device adds no new party; a hash cannot be turned into a token (256-bit random tokens); a removed member's verifiers stop counting at once (membership check), and a fact-less or revoked device fails closed. Not weakened: pairing, claim (D49), API tokens and pairing codes stay local. Cost: a compromised member can mint a device that every member accepts until a person revokes the device or removes the member; a token issued before this change works on peers only after its issuing core runs this version once and exports the verifier |
| D153 | A core never writes a record its own `validate` refuses: `Engine::export` checks every exported value and skips (with a warning) one that fails. On import, a signed record whose value this core refuses stops only its own log for that batch (the log stays contiguous; its later records wait), and every other log of the batch applies; a wrong account or a bad signature still refuses the whole batch. The bind-address URL is the canonical origin (`http://host:80` is `http://host`), and `PYXIS_API_URL` refuses an unspecified host (`0.0.0.0`, `::`) and more than 512 characters | Review of D151, 2026-12-23: a core bound to port 80, or with a `PYXIS_API_URL` over 512 characters, exported a `core/` record that every peer refused, and one refused record failed the whole batch on every round, valid records included. The same cause reaches every domain whose local export can disagree with a peer's check (a newer or older version, a bug), so the guard sits in the engine. Cost: a refused record stalls its author's log on that peer until the author changes; the warning is the only signal |
| D154 | Access follows membership and revocation everywhere. A core removed from an account (its own roster says it is not a member) accepts no peer device token through that binding and lists only itself in `account.cores.list`. `auth.device.revoke` on a federated account (guard marker) whose binding the engine has not opened yet answers a retryable `account.unavailable` (`FederationStarting`) and revokes nothing, since no fact could reach the peers. Every open realtime socket checks its bearer again every 5 s and closes with `auth.invalidToken` once it is invalid, also for a device revoked on a peer | Review of D152, 2026-12-23: a removed core kept serving peer tokens; a revoke before the engine opened deleted the local row with no replicated fact, so the token stayed valid on every other core for good; sockets were checked only at hello. Cost: a revoke in the first seconds after a start must be retried; one store read per socket every 5 s |
| D155 | A client sends its device token to a listed plain-http core (loopback or LAN) only after the core proves the node id the account listed for that URL. `system.identity.prove {nonce}` (public, no token) answers the node id and an Ed25519 signature by the node key (D43) over `pyxis/api/v1/identity`, a zero byte and exactly 32 nonce bytes (`Purpose::ApiIdentity`); the player makes a fresh random nonce per probe and checks the signature against the listed node id. A listed https URL gets the token (TLS names the host), and so does the core in use; a core no listing named, a plain-http core without a node id, and any failed proof get no token, only the pairing offer. A core without federation answers `unavailable` | Review of PD14, 2026-12-23: a core that binds the default advertises `http://127.0.0.1:4488`, so a player on another host sent the token in clear to whatever listened on its own port. "Only the core in use" would have closed that but stranded asama: its core lists only loopback, and the player there could never move to it without a pairing code nobody can make. The framed bytes start with `pyxis/api/`, never `pyxis/federation/` (records) and never 64 spaces (TLS 1.3 CertificateVerify, which iroh's handshake signs), so a proof never verifies as either. Cost: one public RPC, and ed25519-dalek in the player; a process that relays a real core's proofs is still a man in the middle on plain http, as http always is |
| D156 | Refines D154: `auth.device.revoke` waits (retryable `FederationStarting`) only while the engine is still opening. When federation is off or the engine failed to start, the revoke applies on this core and logs a warning that it does not reach the other cores | Review, 2026-12-23: with the peer check attached whenever federation was configured, a failed start made every revoke on a federated account fail for good while the local token kept working. Cost: such a revoke stays local until a person revokes again on a running federation |
| D157 | One function, `Client::authorized_at`, makes every player client that carries the token to a URL: the trust table decides (D155) and a plain-http core proves its listed node id first. Probes, failover and commands to a session another core hosts (`session_core`) all go through it; an unproven or unknown host core answers "The core that runs this session cannot be reached now." A guard test reads the player's sources and fails on any other copy of the token into a client. The core in use over plain http proves itself again on every probe (each start, each failover check); only a core in use without a listed node id (no federation) keeps the token without a proof. `auth.device.revoke` answers `revokedHereOnly` when the account is federated but federation is off or failed to start, so a client can tell the person that the other cores still accept the device (refines D156) | Review of D155, 2026-12-23: commands to a view went to its host core through a helper that carried the token and skipped the trust table, so a listed plain-http URL (or another core's loopback URL, which is this host's own port) got the token with no proof. Cost: one proof per probe of a plain-http core in use; a new revoke outcome that older clients do not know |
| D158 | Refines D111: each core owns one storage setting for copies, a byte limit (default: unlimited) and a free-space reserve on the filesystem of its media directory (default: the larger of 10 GiB and 5 % of that filesystem, unchanged). It is local intent in `federation/media-storage.json`, never replicated; per value the stored setting wins over the environment (`PYXIS_FEDERATION_MEDIA_LIMIT_BYTES`, `_RESERVE_BYTES`, `_RESERVE_PERCENT`), which wins over the default. A person changes it at runtime with `core.storage.set {limit?, reserve?}` (`account:admin`; `core.storage.get` with `account:read`) or `pyxis federation media-storage --limit <size|unlimited> --reserve <size|default>`; both answer the setting in force with its source, the filesystem as statvfs reports it, media, copy and partial bytes, the room left and the versions held back. Changing it never removes a copy; new copies wait until they fit. The RPC answers only to an account federated on that core | Simon, a173 (2026-12-20): "Storage limit should probably be unlimited by default. Or maybe something like a reserve on whatever the physical disk"; a171: each device has a hard limit in settings with a default. Before, the limit and reserve were environment only, so a person could not change them without a restart and a unit edit. Measured 2026-12-25 with statvfs on `/var/lib/pyxis/data/media`: asama ext4, 851.9 GiB, 464.8 GiB available, 51.3 GiB of media, environment limit 64 GiB: the default reserve is 42.6 GiB and leaves 422 GiB room; unzen bcachefs over three devices, 2133.6 GiB, 122.0 GiB available (95 % used), 51.6 GiB of media: the default reserve is 106.7 GiB and leaves 15.3 GiB room. `f_bavail` already leaves out each filesystem's own reserve (34.8 GiB of ext4 root blocks on asama, 1.9 GiB on unzen), so the reserve is a margin for other programs on top. The default is kept: it was settled (D111), it leaves the phone hundreds of GiB, and unzen originates almost all files, so it copies little. Cost: any admin of any account federated on a core can change that core's setting, which all its accounts share; unzen copies at most 15 GiB more under the default until its reserve is set lower |
| D159 | One check admits every federation media write (`federation/media/space.rs`). Before a pass fetches a version's bytes, before a peer stream (D113) fetches into a partial, and before a verified file is published as a copy, the writer asks the core's one `Ledger` for an `Admission`; `space::check` decides it against the limits in force, what media takes now (copies plus every partial and verified stream file, so a resumed or paused transfer counts) and the admissions still in flight. Only the ledger makes an admission; the byte channel's receiver (`fetch`) and `media_publish` take one, so no byte is written and no copy published past the check. A copy counts toward the limit and the reserve; a stream file keeps the reserve but not the limit, since it is not kept, and becomes a copy only through a `Keep` admission that the limit decides. A pinned or prefetched version may still evict to fit (D112). Guard: `every_media_write_in_federation_passes_the_storage_check` lists the files that open media files for writing or publish copies, checks both signatures and that no other file does the arithmetic | Before, the pass checked the reserve and the limit, but the limit counted only finished copies (a paused partial could pass it), a peer stream wrote its whole file into the partial with no check at all, and the pass and a peer stream decided apart, so two writers could pass the reserve together. Cost: an admission in flight counts its bytes again as they reach the disk, so a concurrent writer is refused early, never late; a crash-recovered copy that no longer fits stays on disk unpublished until it does |
| D160 | What the setting holds back is reported, never silent. The mirror notes each wanted version a check refused (by limit or by reserve) and drops the note when the version fits, is published or is no longer wanted. `media` and `core.storage.get` count them (`heldBack`: files, bytes, by limit, by reserve). Readiness lists this core's own as the consequence `heldBackHere` (other members hold them, so a switch-off loses none). Each confirmation reply carries the digests its core holds back (`heldBack`, absent from older peers and read as none), so a retiring core's `unreplicatedPermittedBytes` blocker names `heldBack` (only-here versions a member holds back, by member) and `stuck` (versions no confirmed member that holds media is free to copy), and the summary says they are lost unless a member makes room, a pull pins them on a member with room, or the loss is accepted | The readiness rule: blockers decide ready, consequences are listed. A version only the retiring core holds already blocks (D76, D114), but without this the operator could wait for a copy that a full member will never make. Cost: a note lives in memory, so a restart forgets it until the next pass; a member that has not tried a version yet, runs an older version or did not answer the confirmation counts as free, so `stuck` errs toward waiting |
| D161 | A held record and a durable write of the same id are ordered by when they were made, never by which commit lands last. `Store` takes one write lock across reading the held records a write commits or replaces, the commit, and their release: `commit_held` takes its snapshot under it, so a durable write or delete of a held id either released it before or waits, and every write, delete and held commit releases a held record only if it is still the one it read (`release_if`). A hold takes no lock, so a search never waits for a commit; a record held while a commit runs is newer and stays held for the next. A test that stops a core and opens its store again settles held candidates first, as `main` does at shutdown (`Media::settle_candidates`); guard: `stop_guard.rs` fails a test that opens a store again after a listing (search, station, track reads) without it | Found from a check-phase failure on the aarch64 builder, 2026-12-25 (ec18f37c): `rediscovery_replaces_the_persisted_label_including_removed_fields` dropped a core right after its second search answered and opened the store again while that search's commit was still waiting, so the new core read the first label ("Heroes", with album and duration). Only the test skipped the stop step; `main` settles for up to 10 s. Reading the writer path showed a product race with the same root: the writer took its snapshot outside any lock, so an album read (`source.album.get`, a durable write of the same candidate), a federation alias rewrite or a delete that committed between that snapshot and the commit was overwritten by the older search label, and a durable write released a record a newer search held meanwhile. Cost: a durable write waits for a held commit in flight (both already wait on the runtime, which commits one at a time); the store tests that prove the order wait up to 1 s each for a writer that the lock correctly blocks |
| D162 | An account's plugin configuration follows the account to every core of it, sealed. A new domain `plugins` holds `config/<plugin id>/<node id>` → `{"at","origin","sealed"?}`, written only by the named core with `OwnLatest`: the latest edit this core's vault holds for that plugin (Unix ms and the node that made it) and the configuration sealed to every current member (`federation/sealed.rs`: XChaCha20-Poly1305 under a content key wrapped per member by X25519 between a one-off key and the member's node key, read as its Montgomery form); no `sealed` is a removal. Sealing is deterministic (keys derived from the sealing node key, the edit and the plaintext), so an unchanged edit and membership write no record and a membership change writes one; `Domain::export` now receives the current members. Every core publishes what its vault holds, a learned edit included, so a core that joins gets the configuration from any member, also while the editor is off. Projection keeps the latest `(at, origin)`; a local edit is later than every edit held for that plugin. `plugin.config.remove` keeps a removal row that travels. Refines authority rule 5: the plugin configuration is the one secret that leaves a core, and only sealed | Simon, a418 ("Unzen and Asama should be running it") and a556 ("I thought we were building this as a federation"): every core of his account gives the same experience with no per-core setup. Verified 2026-12-25 with one device token: asama's `source.station.list` answered ready with no stations and `pandora.notConfigured`, unzen's 42 stations, all `pandora`; plugin rows lived in each core's `pluginCredentials` under that core's own `credentials.key` and no domain carried them. Sealed records, not plaintext in the log: `federation/state.json` is at rest on every member. Per-author keys, not one register: any member can re-seal for a new member without a conflict. Cost: a removed core keeps the configuration it held (change the provider password after removing a core you do not trust); concurrent edits on two cores are decided by their clocks; the node key now also decrypts, as age's `ssh-ed25519` recipients use one key for both; a Sonos `seedHosts` or Soulseek login set on one core applies on every core that runs the plugin |
| D163 | A list that gathers several sources answers what came back and one plain-words line per source that failed, and every client shows exactly that. In the core, a source whose manifest requires configuration and that has none for this account on this core is not called: stations and search report `plugin.notConfigured` with "<name> isn't set up on this core."; every other failed source call reports a message that names the source by its manifest name ("<name> did not answer in time.", "<name> could not answer: <the plugin's reason>"), not the supervisor's error string. In the player, `adapters::source_failures` and the Slint `SourceProblems` are the one way a list shows failures (search, Home's stations, the Stations page); a ready answer with failures and no stations is an empty list with those lines, never "The core refused this request"; the "nothing yet" text hides while a source failed. A guard test fails on a second copy | asama's Home read "Stations — From YouTube Music and Pandora: The core refused this request." for a ready answer whose only fault was Pandora's missing setup on that core. The cause was the stations branch mapping any failure with no stations to `Error::Rejected`; search already showed per-source lines but with the supervisor's text (`plugin 'pandora' rejected 'search': pandora.notConfigured: …`). Cost: a new failure code clients may not know (older ones read it as any failure); the plugin's own reason still shows as the plugin wrote it |

---

### Rust player decisions (2026-12-20 grilling)

The Slint player in `clients/player` reverses D33 for one native client. Numbered `PD` so they never collide with core `D` numbers on federation branches.

| ID | Decision | Rationale |
|---|---|---|
| PD1 | The first real release of the Rust player targets asama (aarch64 Linux phone, Denial shell) only | User decision. Desktop and Android come later. Cost: desktop layouts stay mock-up quality until then |
| PD2 | The player is both a session host that renders audio and a remote that controls other hosts, including Sonos | User decision. Cost: it needs a real audio engine before it can replace the phone's previous player |
| PD3 | Audio decodes with symphonia and plays through cpal | User decision over GStreamer and libmpv: pure Rust, small. Cost: no Opus decoder without libopus, and buffering, seeking and gapless playback are our code |
| PD4 | Online first: browsing and playback need a reachable core; offline pins and downloads come in the next release | User decision. Cost: no music on asama when unzen is unreachable until the second release |
| PD5 | Opus decodes through libopus from the first release, beside symphonia | User decision. Every YouTube Music format plays without asking the core to transcode or pick another. Cost: one C library in an otherwise pure-Rust audio path |
| PD6 | The player ships as a Flatpak (asama's install path) and as an AppImage for other people | User decision. Other people means the app can never assume Simon's core or tailnet. Cost: two packaging formats, sandbox permissions for PipeWire, D-Bus and the network, and aarch64 plus x86_64 builds |
| PD8 | The player has no built-in core address. On first launch the person types their core's address once, and the app stores it per device | User decision over local-network discovery and QR pairing. Works for any core, including over a tailnet. Cost: one typed address on every new device |
| PD9 | After reaching the core, the player claims a device at once while the core has one account (`auth.device.claim`); with several accounts it asks for a pairing code made on a signed-in device (`auth.device.pair`) | User decision. Matches D9's zero-setup rule. Cost: a second account on the core changes the first-run flow for everyone |
| PD10 | The Flatpak comes from a Flatpak repository published from the Pyxis GitHub project on GitHub Pages | User decision over Flathub and per-release bundles. Releases stay in Simon's hands, and `flatpak update` brings new versions. Cost: repository signing keys and the publishing workflow are ours to keep |
| PD11 | Flatpak and AppImage builds exist for aarch64 and x86_64 | User decision. aarch64 builds on fuji or yari, x86_64 on aka. Cost: every release builds and checks twice |
| PD12 | The player publishes MPRIS (`org.mpris.MediaPlayer2.<app-id>`) with Identity, DesktopEntry, metadata, cover art, position and play, pause, next, previous and seek; it reports Paused, never Stopped, while a queue exists | User decision. Denial shows MPRIS on its lock screen, shade, quick tile and top bar, and hides Stopped players (denial fork c4e534e, `mpris_playback_protocol.dart:28`). Cost: a D-Bus name permission in the Flatpak |
| PD13 | While a queue plays, the player holds a logind sleep block inhibitor through gaps between tracks and loading, and releases it on pause or stop | User decision. Denial already stays awake while sound plays; the inhibitor covers silence. No effect on asama today (suspend is disabled for its kernel). Cost: a logind permission in the Flatpak, and a bug that forgets to release it keeps the phone awake |
| PD7 | On launch the player opens this device's own session; sessions playing elsewhere show as one tap to control | User decision. The resume rule matches the worker's lean-back helpers (D35). Cost: music already playing on Sonos is one tap away, not the first screen |
| PD14 | The player uses any core of its account, with no limit on how many it knows. `device.json` keeps `cores` (url, label, node id, as `account.cores.list` names them, D151) beside `address`, the core used last; a file with only `address` keeps working and learns the list on first contact. Trial order: this host's core first (a loopback URL, plus `http://127.0.0.1:4488` even when none is listed), then the rest as the account listed them. On start, and when a request finds the core in use gone (no connection, or a gateway's 502 or 503; a 504 counts as a timeout), the player probes every core at once and uses the first that answers and accepts the device token; it refreshes the list from that core. The token goes only to cores the account listed: https URLs, the core in use, and plain-http URLs that prove their listed node id (D155); this host's unlisted default core is probed without it and can only be offered for pairing, and a typed address the account never listed signs in afresh (claim or pairing code) on a client pinned to it, so neither the token nor a code reaches another core. A request that never reached its core is sent once more to the new core; a timeout is not resent and switches only when the core no longer answers. Every `Client` clone shares the switch (library, playback, realtime, artwork, streams), so nothing restarts. Settings lists each core read-only, the one in use as "In use". When no core accepts the token but a listed core answers, the device asks for a pairing code on that core | Simon, 2026-12-23: "There should be no limit to the number of devices you can connect to." He was confused that federation exists yet the player died when one machine went off. A token check, not the address, decides which core counts: a stranger's core on this host's port refuses the token and is never used. Cost: the first request after a core dies waits for the probes (up to 5 s); a core reachable only through an address the account never listed is not tried; a pairing on a refusing core makes a new device id |
| PD15 | After a switch, this device's own session follows it. A session has one host core (D60), so on the new core the old one is a view. When this device's newest session is a view whose host core is not reachable and holds a queue, the player continues it there (`session.continue`, D68) and, if the track is still sounding, moves the new session to the audio's position. A view whose host is reachable is listed with the other sessions, and every command to a view goes to its host core directly with the same token (D152): cores do not forward commands (D61). A view whose host is unreachable or removed shows "Unavailable: <core> is unreachable" (or "left the account") and refuses taps; Sonos sessions hosted by unzen show this while unzen is off | The queue must survive a core going away mid-playback when the session is federated. What happens: playback continues from the local stream buffer, the next request fails over, the player continues its session on the surviving core with the queue, cursor and position of the last host summary that core holds (summaries sync every interval, 2 s by default; D67 leaves the live position out, so the player supplies it). Cost: an edit in the last interval before the core died can be missing; each switch leaves the older session on the core it left, superseded and hidden, until the 30-day expiry (D35); Sonos needs its host core reachable from the player, not only from this core |
| PD16 | A switch of core lasts while the core before it is down, not for good. A player away from the first core in its trial order (this host's core first, PD14) probes the cores before the one in use every 30 s and on every realtime reconnect, and goes back to the first that answers and accepts the token (D155 still decides what the token may reach). The realtime socket follows every switch of core, by a request or by this return: it closes on the old core and opens on the core in use, and the reconnect refreshes this device's session there. The session the player holds follows each switch like a stranded view (PD15), also when its host core answers: the player continues it on the core it switched to unless a newer session of this device is there; any other view whose host answers stays listed with the others | asama, 2026-12-25: a deploy restarted asama's core for about a second; the player switched to unzen and never came back. Its own session, hosted on asama, was a view on unzen whose host was reachable, so PD15 listed it with the others and the player had no session of its own: "Play phone's music here" refused on the device ("Choose music on this phone first.") and sent nothing to any core for over an hour. Cost: up to 30 s on the remote core after this host's core returns; one probe of each earlier core (status, identity proof, core list) every 30 s while away; each switch, out and back, leaves one superseded session copy on the core it left, until D35 expiry |

## Context & Research

### Verified findings from the v1 system

- v1 data lives at `/var/lib/pyxis/pyxis/db/` under a systemd `DynamicUser`, so reading it
  requires sudo. Contents: `albums.yaml` (386 live manifest entries), `album-tracks.yaml`,
  `album-source-refs.yaml`, `listen-log.jsonl` (107 events), plus ephemeral runtime state.
  Total 2.1 MB.
- **There are no recorded Pandora fixtures.** The v1 `.gitignore` excludes `fixtures/*.json`
  because they contain auth tokens, and the fixture directory does not exist on disk. v1's
  fixture-replay tests cannot be inherited. Fixtures must be re-recorded against a live
  account. This corrects an earlier assumption that recorded fixtures would de-risk the work.
- Sonos test captures **are** inheritable. The SOAP envelopes are inline string literals in
  v1 test sources (`git show legacy:server/sonos/soap.test.ts`), not external files.
- v1 already used a `client-mode-signing-key` for console identity, which is prior art for
  device tokens in U6.
- The NixOS wiring for v1 has already been removed from the `mountainous` repository.

### Reference architecture

Two sibling projects solve the same shape and should be read before implementing.

- `~/code/sandbox/ossicle` — offline-first listening library. Rust axum core linking
  `proseql-engine` and `proseql-native`; protocol owned by `services/ossicle/src/rpc/contract.rs`
  with typeshare and schemars codegen; PWA running ProseQL wasm inside a service worker over
  IndexedDB via `@proseql/browser/worker`; per-record revision plus deviceId sync with explicit
  conflict outcomes; a pure offline storage policy with pressure thresholds and LRU eviction.
- `~/code/sandbox/comics` — the same skeleton one generation earlier.

Patterns to lift directly: the contract generation script and its `--check` mode, the
worker/contract split that separates data plane from views, the offline policy module shape,
and the instance lock.

### External libraries

- `soulseek-ts` (jgchk) is a typed promise-based Node Soulseek client and is the intended
  base for U19. Quality and maintenance are **not yet audited**. `slsk-client` is stale.
- Rust-side Soulseek options were not fully surveyed (the search was rate-limited). Since
  D1 puts plugins in TypeScript, this does not block.

---

## High-Level Technical Design

> Directional guidance for review, not implementation specification.

```
  Clients                PWA (ugly reference client in v1)   third-party apps
                                    │
        RPC over HTTP (tagged unions) │ WebSocket (realtime) │ plain HTTP (media bytes)
                                    ▼
  ┌──────────────────────────── Core service (Rust) ────────────────────────────┐
  │  rpc/          contract, dispatch, transport                                 │
  │  accounts/     accounts, devices, pairing, tokens                            │
  │  sessions/     session objects, playback state machine, console routing      │
  │  library/      albums, tracks, tags, bookmarks, playlists              │
  │  listen/       append-only event log and raw history      │
  │  media/        candidates, fidelity policy, local media store                │
  │  matching/     cross-source recording identity                               │
  │  stream/       proxy and byte cache                                          │
  │  sync/         per-domain revisions, conflict outcomes                       │
  │  plugins/      subprocess supervision, handshake, capability registry        │
  └──────────────────────────────────┬──────────────────────────────────────────┘
                    plugin protocol over stdio (JSON, line-delimited)
     ┌──────────────┬─────────────────┼──────────────────┬──────────────────┐
     ▼              ▼                 ▼                  ▼                  ▼
  pandora        ytmusic            sonos             soulseek         (enrichers,
  source         source            output            provider          deferred)
```

### Capability classes

| Class | Contributes | v1 plugins |
|---|---|---|
| `source` | search, album, playlist, radio, stream resolution | pandora, ytmusic |
| `output` | playback target discovery, transport, volume | sonos |
| `provider` | background media acquisition, no UI presence | soulseek |
| `enricher` | metadata augmentation | none in v1 |

### Session and console model

A session is `{ id, accountId, hostDeviceId, queue, cursor, transport, positionMs, volume, outputRef }`.

- The host device owns transport truth for its session.
- A console sends a command addressed to a session id. The core routes it to the host
  device over WebSocket, the host applies it, then state fans out to subscribers.
- Sonos sessions are hosted by the core itself through the sonos output plugin, so they
  play with no browser present.
- An offline device keeps running its session locally. It is not console-visible while
  offline, and its listen events merge on reconnect.
- Handoff is an explicit command that moves queue and cursor to another device.

This is what removes the v1 ownership ambiguity: there is exactly one host per session,
and commands are addressed rather than broadcast.

### Sync domains

| Domain | Direction | Merge rule |
|---|---|---|
| listen events | client to server, batched | Append-only, ULID event ids, idempotent replay |
| album tags, bookmarks, feedback | two-way | Per-record revision plus deviceId, explicit conflict outcome |
| settings | two-way | Per-record revision, account and device scopes |
| sessions | host authoritative | Commands, not state merge |
| tracks, candidates, stations | server to client | Server wins, snapshot plus revision gate |
| credentials, media files, byte cache | server only | Never leaves the server |

---

## Output Structure

```
services/pyxis/              Rust core
  src/
    rpc/                     contract/, dispatch.rs, dispatch/, transport.rs
    accounts/  sessions/  library/  listen/  media/  matching/  stream/  sync/
    plugins/                 host.rs, protocol.rs, registry.rs, supervisor.rs
    db/                      schema.rs, store.rs
  generate-contracts.sh
services/pyxis-tsnet/        tailnet edge
contracts/generated/         pyxis.ts, pyxis.schema.json  (read-only artifacts)
packages/plugin-sdk/         TypeScript plugin SDK
plugins/
  pandora/  ytmusic/  sonos/  soulseek/
clients/app/
  src/worker/                store, sync, offline policy, download manager
  src/rpc/                   validated network client
  src/pwa/                   service worker, registration
  src/reference/             deliberately ugly reference views
tools/import-legacy/         ephemeral, deleted in U27
nix/                         packaging, systemd user units
```

---

## Shipping Milestones

Units below are listed in numeric order. **Execution order is the milestone order in this
table.** Ship at a milestone boundary and nowhere else.

A milestone ends with a product the user can run and form an opinion about. "The core
boots with zero plugins" is not a milestone, because nobody can validate it. Every
milestone below answers a question the user can only answer by using the thing.

| # | Ships | Units, in execution order | The question it answers |
|---|---|---|---|
| M1 | **A song plays.** Local dev shell, one plugin, ugly client | U1, U2, U3, U4, U6, U7, U15, U17, U11, U14, U12, U24 | Does the plugin architecture work end to end, and does audio come out? |
| M2 | **The library is back, installed on the tailnet** | U8, U9, U10, U16, U25, U27 | Are my 386 legacy albums accounted for, and does the placement model feel correct? |
| M3 | **Console control from a second device** | U5, U13 | Does console mode feel good, and is the session model right? |
| M4 | **It plays on the Sonos** | U18 | Does output-as-a-plugin hold up against real hardware? |
| M5 | **It works with no network** | U20, U21, U22, U23 | Does offline survive real use, or only tests? |
| M6 | **Audio quietly improves** | U19 | Does no-upload Soulseek actually upgrade anything? |
| M7 | **Someone else could build a client** | U26 | Can a third party integrate from documentation alone? |
| M8 | **Search finds albums, artists and songs** | U28, U29 | Does discovery return real catalog identity instead of general video results? |
| M9 | **A station plays, whatever the source is behind it** | U30, U31, U32, U33 | Is one generic station model honest against two very different providers? |
| M11 | **Pyxamp can browse and host Pyxis** | U34, U35, U36, U37, U38 | Can a source-neutral remote browse groups, seek, restore playback modes, and play next? |
| M12 | **Vela hosts a Pyxis session from its own origin** | U39 | Can a browser app on another origin claim a device, host a session and stream audio without a proxy? |
| M15 | **No UI, and the primitives match VISION** (built before M13) | U50, U51, U52, U53, U54, U55, U56 | Does Pyxis run cleanly as a service plus data plane, with a journal that answers time travel, honest source priority, lean-back as data and no stale sessions? |
| M13 | **The core has what an agent needs** | U40, U41, U42, U43, U44, U45 | Can every MCP tool be built on public RPC alone, with names, queries, shelves, regrouping and sleep timers that tell the truth? |
| M14 | **My agents drive Pyxis over MCP** | U46, U47, U48, U49 | Can my own agents play, queue, search, tag and run the speakers through a stateless `2026-07-28` MCP server? |
| M16 | **YouTube Music reaches further** (after M14, before M10) | U63, U57, U58, U59, U60, U61, U62, U64 | Do albums stay single, does the plugin back off politely, and can radio start from an album, a playlist or an artist? |
| M17 | **Peers keep the account when a core is switched off** (stage 1: listen journal) | U65, U66, U67, U68 | Can I pair three cores, stop the first for good, and still have every listen counted once on the others? |
| M18 | **The library follows the account to every core** (stage 2: library and client sync) | U69, U70, U71, U72 | Can I add, tag, remove and arrange albums and playlists on any core, see one library everywhere, read and settle every conflict, and switch my client to a surviving core without losing a listen or a pin? |
| M19 | **A session has one host, everywhere** (stage 3: sessions) | U73, U74, U75, U75a, U75b | Can I see every session from any core, hand playback from one core to another without it ever playing twice, and keep using a core while the other is cut off? |
| M20 | **Permitted media survives the core that made it** (stage 2: verified media mirror) | U76, U77, U78 | Can I stop the core that imported my files and still play verified copies on the others, while nothing that may not be copied ever leaves? |
| M21 | **Proven by a fault campaign** (stage 2: randomized failures on the shipping code) | U79, U80 | Does a seeded campaign over 10,000 runs, with crashes, partitions, stale disks and cores gone for good, find no silent loss, double count, leak or second host, and does every limit it shows have a counterexample? |

Notes on sequencing:

- **M1 is deliberately large.** A vertical slice through a plugin architecture touches the
  contract, the host, the SDK, a plugin, a session, and the byte path. There is no smaller
  first slice that proves anything. Every unit in M1 is load-bearing for playing one song.
- **YouTube Music comes before Pandora.** It is a thin yt-dlp wrapper with no crypto
  handshake, so it reaches a playing song fastest. Pandora's Blowfish work is a distraction
  at M1 and lands in M2, where the library import needs it anyway.
- **Packaging lands in M2, not at the end.** Console mode in M3 needs a real install on the
  tailnet to validate against a phone. M1 validates from a dev shell.
- **M6 is the honest cut line.** If the project needs to stop early, M6 and M5 are the two
  milestones that remove the most work while breaking the least.
- **M8 was added on 2026-09-07**, after the Raziel assessment in
  `docs/research/2026-09-07-raziel-youtube-music-opportunities.md`. It is the assessment's
  first slice widened by the user from songs alone to albums, artists and songs. Radio,
  playlists, moods and personalization stay out; they need queue refill and authentication
  work that this milestone does not build.
- **M9 was added on 2026-09-07**, when the user required that YouTube Music and Pandora
  discovery/radio be source abstractions under a generic Pyxis model rather than two provider
  features. It ships a station the user can pick and hear from either source. It deliberately
  stops at one explicit bounded batch. **Continuous refill is M10, not M9.** The research report
  calls refill the largest correctness slice, and it needs session queue advancement that does
  not exist yet. Shipping the generic contract against two unlike providers is what proves the
  abstraction; endless play is what proves the session work, and that is a separate question the
  user can only answer after the first one is true.
- **Pandora leads M9, not YouTube Music.** Pandora already implements station list, station
  search and station tracks inside its plugin with no public route to them, so mapping it onto
  the generic contract tests the abstraction against real provider behavior with the least new
  provider research. YouTube Music needs a watch-next request and continuations that no code in
  this repo has ever made.
- **M16 was added on 2026-11-24** from the Raziel parity grilling (D36, D37). It runs after M14
  and before M10, so continuous radio builds on every seed kind.
- **M15 was added on 2026-11-24** from the VISION parity grilling (D32–D35) and runs **before
  M13**. Deleting the UI first shrinks every later verify run and keeps M13 and M14 off client UI.
  MCP's history and session tools depend on U51 and U55.
- **M13 and M14 were added on 2026-11-24** from the MCP grilling session (D26–D31). The user
  chose core prerequisites first, then the MCP server, then continuous radio. **M10 now follows
  M14.** MCP v1 radio is batch-based. Play takeover, live renderer volume and the narrower
  `groupBusy` already landed in `35585ee`; Avahi discovery on unzen already landed in mountainous.

## Implementation Units


### U1. Repo skeleton, flake, dev shell, verify gate

**Goal:** A buildable empty repo with one command that gates everything downstream.

**Requirements:** R11, R12

**Dependencies:** None

**Files:**
- Create: `flake.nix`, `justfile`, `rust-toolchain.toml`, `package.json`, `services/pyxis/Cargo.toml`, `services/pyxis/src/main.rs`, `services/pyxis/src/lib.rs`

**Approach:**
- Flake dev shell provides rust toolchain, bun, and the ProseQL crates.
- Vendor ProseQL the same way ossicle does, via a pinned path dependency.
- `just verify` runs Rust tests, TypeScript typecheck, lint, and contract `--check`.
  It is empty-but-passing at this stage and grows with each unit.
- Core binds `127.0.0.1` by default. The tailnet edge is a separate process.

**Test scenarios:**
- Happy path: `just verify` exits zero on a clean checkout.
- Happy path: `nix build` produces a runnable binary that starts and exits cleanly.

**Verification:** `just verify` and `nix build` both succeed from a clean clone.

---

### U2. Protocol contract and codegen pipeline

**Goal:** One Rust definition generating TypeScript types and a JSON Schema.

**Requirements:** R10, R2

**Dependencies:** U1

**Files:**
- Create: `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/rpc/mod.rs`, `services/pyxis/generate-contracts.sh`, `contracts/generated/pyxis.ts`, `contracts/generated/pyxis.schema.json`, `contracts/README.md`

**Approach:**
- Requests and responses are tagged unions. Every operation returns an explicit outcome
  enum rather than throwing, following the ossicle `*Outcome` pattern.
- Naming is `entity.concept.action`, carried forward from v1 as the one deliberate
  continuity: it is good naming, not a compatibility surface.
- Start with a minimal slice: `system.status.get` and `account.list`. The contract grows
  per unit rather than being written up front.
- `--check` mode fails when committed artifacts drift from Rust.

**Test scenarios:**
- Happy path: generating twice produces byte-identical artifacts.
- Error path: editing `contracts/generated/pyxis.ts` by hand makes `--check` fail.
- Integration: a TypeScript file importing the generated types typechecks.

**Verification:** `services/pyxis/generate-contracts.sh --check` passes in `just verify`.

---

### U3. Storage layer and account-scoped data model

**Goal:** ProseQL-backed persistence where every domain record is account-scoped.

**Requirements:** R3, R2

**Dependencies:** U1

**Files:**
- Create: `services/pyxis/src/db/schema.rs`, `services/pyxis/src/db/store.rs`, `services/pyxis/src/db/mod.rs`

**Approach:**
- Collections: accounts, devices, sessions, albums, tracks, track_candidates, playlists,
  stations, bookmarks, feedback, listen_events, settings, plugin_credentials, media_files.
- Account id is part of every domain key. There is no global scope except the account list.
- Every syncable record carries `revision` and `updatedBy` (device id) from the start;
  retrofitting these later is far more expensive.
- State root is `$XDG_DATA_HOME/pyxis`, matching D13.

**Test scenarios:**
- Happy path: write and read back a record in each collection.
- Edge case: two accounts holding same-named albums do not collide.
- Edge case: reopening the store preserves all records.
- Error path: a corrupt store file surfaces a typed error instead of panicking.

**Verification:** Store round-trips every collection, and account isolation holds under test.

---


### U4. RPC transport and dispatch

**Goal:** One HTTP endpoint dispatching the tagged-union protocol.

**Requirements:** R10

**Dependencies:** U2, U3

**Files:**
- Create: `services/pyxis/src/rpc/dispatch.rs`, `services/pyxis/src/rpc/transport.rs`, `services/pyxis/src/api.rs`
- Modify: `services/pyxis/src/main.rs`

**Approach:**
- Single `POST /rpc` endpoint plus `GET /healthz`.
- Unknown request tags fail closed with a typed error rather than a generic 400.
- Uniform failure envelope across every operation.
- Instance lock so a second process cannot corrupt the store, lifted from ossicle.

**Test scenarios:**
- Happy path: `system.status.get` returns a well-formed response.
- Error path: an unknown tag returns the typed unknown-operation failure.
- Error path: a malformed body returns a typed parse failure, not a panic.
- Integration: a second process fails to start while the lock is held.

**Verification:** `/rpc` serves the U2 slice and `/healthz` returns 200.

---

### U5. Realtime channel

**Goal:** WebSocket transport carrying state fan-out and addressed commands.

**Requirements:** R5, R10

**Dependencies:** U4

**Files:**
- Create: `services/pyxis/src/rpc/realtime.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/api.rs`

**Approach:**
- Subscribe and unsubscribe by topic, scoped to the caller's account.
- Message shapes live in the same contract as RPC, so third parties get generated types
  for realtime too.
- Reconnect uses a resume token so a brief drop does not lose state.

**Test scenarios:**
- Happy path: a subscriber receives an event published on its topic.
- Edge case: an account only receives its own account's events.
- Error path: an unauthenticated socket is closed with a typed reason.
- Integration: reconnect with a resume token replays missed state.

**Verification:** Two clients on one account see each other's published state.

---

### U6. Accounts, devices, pairing, tokens

**Goal:** Multi-account identity with a zero-setup `default` account.

**Requirements:** R3, R10

**Dependencies:** U4

**Files:**
- Create: `services/pyxis/src/accounts/mod.rs`, `services/pyxis/src/accounts/tokens.rs`, `services/pyxis/src/accounts/pairing.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- On first boot with no accounts, `default` is created automatically.
- While exactly one account exists, an unpaired caller is auto-adopted into it and issued
  a device token. Once a second account exists, pairing becomes explicit (D9).
- Pairing codes are short-lived and issued by an already-paired device.
- API tokens for third-party clients are per-account, scoped, and revocable (R10).

**Test scenarios:**
- Happy path: first boot creates `default` and the first caller receives a device token.
- Happy path: an API token authenticates a non-browser client.
- Edge case: creating a second account stops auto-adoption for new devices.
- Edge case: existing device tokens keep working after a second account appears.
- Error path: an expired pairing code is rejected.
- Error path: a revoked token is rejected on the next call.

**Verification:** A fresh install serves an authenticated request with zero configuration.

---

### U7. Plugin host and capability registry

**Goal:** Supervise plugin subprocesses and route capability calls, with none installed being valid.

**Requirements:** R4, R11

**Dependencies:** U4

**Files:**
- Create: `services/pyxis/src/plugins/protocol.rs`, `services/pyxis/src/plugins/host.rs`, `services/pyxis/src/plugins/supervisor.rs`, `services/pyxis/src/plugins/registry.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- Discovery scans a plugins directory and `pyxis-plugin-*` on PATH, so `nix profile add`
  of a plugin makes it appear without a core change.
- Handshake declares name, version, protocol version, capability classes, and a config schema.
- Protocol version mismatch refuses the plugin with a typed reason rather than degrading.
- Supervisor restarts crashed plugins with backoff, and quarantines a plugin that crashes
  repeatedly instead of restart-looping.
- `plugin.list` exposes live plugins and capabilities so clients can adapt (R10).
- Capability calls have per-call timeouts. A hung plugin fails one call, not the core.

**Test scenarios:**
- Happy path: a plugin declaring `source` is registered and appears in `plugin.list`.
- Edge case: with zero plugins installed, the core starts and serves every non-source operation.
- Edge case: two plugins declaring the same capability are both callable and distinguishable.
- Error path: a plugin with a mismatched protocol version is refused with a typed reason.
- Error path: a plugin that exits mid-call fails that call and restarts.
- Error path: a plugin crashing repeatedly is quarantined rather than restart-looped.
- Error path: a plugin exceeding its call timeout returns a typed timeout.

**Verification:** The core boots, serves, and reports honestly with zero plugins present.

---


### U8. Library domain

**2026-11-24: Placement behavior and placement tests superseded by D25. Albums enter untagged.**

**Goal:** Albums, tracks, placements, bookmarks, and playlists as account-scoped records.

**Requirements:** R3, R7

**Dependencies:** U3, U6

**Files:**
- Create: `services/pyxis/src/library/mod.rs`, `services/pyxis/src/library/albums.rs`, `services/pyxis/src/library/placement.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- Placements are Discovery, Collection, Archive, Dismissed, carried from `VISION.md`.
- Albums enter only through an explicit add, from any surface.
- Album and track ids are internal and opaque. Plugin-supplied ids live in a separate
  candidate reference, never as primary identity (D6).

**Test scenarios:**
- Happy path: adding an album lands it in Discovery.
- Happy path: placement transitions persist and bump the record revision.
- Edge case: adding the same album twice does not duplicate it.
- Edge case: removing an album leaves its listen events intact.

**Verification:** Library operations round-trip and revisions increment correctly.

---

### U9. Listen log and projections

**2026-11-24: Hot-album projection/configuration/tests superseded by D25. Raw append/history remain.**

**Goal:** Append-only listen events with derived history and hot albums.

**Requirements:** R7

**Dependencies:** U8

**Files:**
- Create: `services/pyxis/src/listen/mod.rs`, `services/pyxis/src/listen/events.rs`, `services/pyxis/src/listen/projections.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- Events carry ULID ids so client-generated events replay idempotently (D5).
- Batch append mirrors ossicle's mark-played-many shape, since offline devices submit runs.
- Hot albums project from a configurable recent-listen window.
- Projections rebuild from the log, so a projection schema change needs no migration.

**Test scenarios:**
- Happy path: appending events updates history.
- Happy path: hot albums reflect the configured window and threshold.
- Edge case: replaying the same batch twice changes nothing.
- Edge case: out-of-order events by timestamp still project correctly.
- Integration: deleting and rebuilding projections reproduces identical output.

**Verification:** Idempotent replay holds under a property test.

---

### U10. Matching engine

**Goal:** Decide whether two media items are the same recording.

**Requirements:** R8, R4

**Dependencies:** U8

**Files:**
- Create: `services/pyxis/src/matching/mod.rs`, `services/pyxis/src/matching/score.rs`, `services/pyxis/src/matching/overrides.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- Pure scoring over artist, title, album, and duration with a tolerance band.
- Returns a confidence score plus a decision band, never a bare boolean, because U11 and
  U19 need to refuse ambiguous matches rather than guess.
- No plugin dependency, per D6.
- Manual overrides are persistent and always beat the scorer. `VISION.md` calls the ability
  to split a wrong merge critical, because automated matching will get it wrong. A split is
  a durable negative assertion ("these two are not the same recording"), so re-running the
  matcher can never silently re-merge them.
- Overrides sync like any other account record, so a correction made on one device holds
  everywhere.

**Test scenarios:**
- Happy path: identical metadata scores at the top of the range.
- Happy path: splitting a wrongly merged pair separates them and survives a re-run.
- Happy path: a manual merge of two items the scorer rejected holds.
- Edge case: remaster and live variants score below the auto-accept band.
- Edge case: featured-artist and punctuation differences still match.
- Edge case: a duration difference beyond tolerance drops the score below acceptance.
- Edge case: a split pair stays split after new candidates arrive for either side.
- Error path: missing duration degrades confidence rather than erroring.

**Verification:** A fixture table of real-world title variants classifies as expected, and
a manual split cannot be undone by the automatic matcher.

---

### U11. Media store, candidates, and fidelity resolution

**Goal:** Multiple playable candidates per track, with the best one chosen automatically.

**Requirements:** R8 (see D15 for local-file playback in core)

**Dependencies:** U10

**Files:**
- Create: `services/pyxis/src/media/mod.rs`, `services/pyxis/src/media/candidates.rs`, `services/pyxis/src/media/fidelity.rs`, `services/pyxis/src/media/store.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- A candidate is either a plugin-resolvable reference or a local file in the media store.
- Fidelity ranks lossless above lossy, then bitrate, then sample rate.
- Resolution picks the best available candidate at play time, so an upgrade takes effect
  without touching the library record.
- Local files carry checksums and a byte budget with LRU eviction.

**Test scenarios:**
- Happy path: adding a higher-fidelity candidate changes what resolution returns.
- Edge case: with no candidates, resolution returns a typed unavailable outcome.
- Edge case: a local candidate is preferred over a remote one at equal fidelity.
- Edge case: eviction removes the least recently used file and never the pinned one.
- Error path: a checksum mismatch quarantines the file instead of serving it.

**Verification:** Fidelity ordering and eviction hold under unit test.

---

### U12. Sessions and playback state machine

**Goal:** Device-hosted session objects with a single owner for transport truth.

**Requirements:** R5, R6, R7

**Dependencies:** U5, U8

**Files:**
- Create: `services/pyxis/src/sessions/mod.rs`, `services/pyxis/src/sessions/machine.rs`, `services/pyxis/src/sessions/queue.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`

**Approach:**
- Exactly one host device per session. Position reports from any other device are rejected
  by the protocol, which is what removes the v1 non-owner-timing bug class.
- Queue operations are session-scoped: add, remove, clear, shuffle, cursor jump.
- Transport states are explicit: Stopped, Playing, Paused, Ended.
- Stream URLs are resolved at play time and re-resolved on expiry, so there is no
  persisted-URL recovery subsystem.

**Test scenarios:**
- Happy path: transport transitions follow the state machine.
- Happy path: queue edits persist and survive a restart.
- Edge case: a position report from a non-host device is rejected.
- Edge case: a session whose host disconnects is marked unreachable, not destroyed.
- Error path: an expired stream URL triggers re-resolution rather than a failure.

**Verification:** Only the host device can move transport state.

---

### U13. Console control and handoff

**Goal:** One device drives another device's session.

**Requirements:** R5, R6

**Dependencies:** U12

**Files:**
- Create: `services/pyxis/src/sessions/console.rs`, `services/pyxis/src/sessions/handoff.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/rpc/realtime.rs`

**Approach:**
- `session.list` shows reachable sessions on the account.
- A console command is addressed to a session id and routed to the host over WebSocket.
  The host validates it against current local state, confirms renderer effects, then records
  it through `session.command.run`; only that durable report is fanned out.
- Handoff moves queue and cursor to a target device explicitly.
- Commands to an unreachable session return a typed outcome rather than queueing silently.

**Test scenarios:**
- Happy path: a console pause stops audio on the host device before Paused is published.
- Happy path: handoff moves queue and cursor and leaves the source session empty.
- Edge case: refused autoplay leaves the prior session state and no Play write.
- Edge case: a media failure after Play is corrected to Paused.
- Edge case: Pause cancels a stream request that is still loading.
- Edge case: two consoles driving one session both observe the same resulting state.
- Edge case: an offline host's session is absent from `session.list`.
- Error path: commanding an unreachable session returns a typed unreachable outcome.
- Integration: a Sonos session is controllable with no browser present.

**Verification:** A console device changes playback on a separate host device.

---

### U14. Stream proxy and byte cache

**Goal:** Serve audio bytes over plain HTTP with caching and range support.

**Requirements:** R7, R10

**Dependencies:** U11

**Files:**
- Create: `services/pyxis/src/stream/mod.rs`, `services/pyxis/src/stream/cache.rs`, `services/pyxis/src/stream/proxy.rs`
- Modify: `services/pyxis/src/api.rs`

**Approach:**
- `GET /stream/:trackId` resolves the best candidate (U11), then serves from the local
  media store or proxies the upstream URL supplied by a plugin (D8).
- Range requests are supported, which Sonos requires.
- Cache and fetch pipeline are separate modules. v1 tangled them into one 1328-line file.

**Test scenarios:**
- Happy path: a full-file request returns the correct bytes and content type.
- Happy path: a range request returns 206 with correct bounds.
- Edge case: two concurrent requests for one uncached track fetch upstream once.
- Edge case: a local candidate is served without any upstream call.
- Error path: an upstream failure returns a typed error, and no partial file is cached.

**Verification:** Range and concurrent-fetch behavior hold under integration test.

---


### U15. TypeScript plugin SDK

**Goal:** Writing a plugin is implementing a few typed functions.

**Requirements:** R4, R11, R10

**Dependencies:** U7

**Files:**
- Create: `packages/plugin-sdk/package.json`, `packages/plugin-sdk/src/index.ts`, `packages/plugin-sdk/src/protocol.ts`, `packages/plugin-sdk/src/capabilities.ts`, `packages/plugin-sdk/src/testing.ts`, `packages/plugin-sdk/README.md`

**Approach:**
- Types derive from `contracts/generated/pyxis.ts`, so the SDK cannot drift from the core.
- The SDK owns the stdio loop, framing, handshake, and error mapping. A plugin author
  writes capability functions and a manifest, nothing else.
- Ship a conformance harness so a plugin can be tested with no core running. This is what
  makes the third-party claim real rather than aspirational.

**Test scenarios:**
- Happy path: a minimal plugin built on the SDK completes a handshake.
- Edge case: a plugin declaring multiple capability classes registers all of them.
- Error path: a capability throwing returns a typed failure instead of killing the process.
- Error path: malformed input from the core is rejected without crashing.
- Integration: the conformance harness passes against a reference plugin.

**Verification:** A plugin authored only against the SDK runs under the real host.

---

### U16. Pandora plugin

**Goal:** Pandora search, albums, playlists, stations, and stream resolution as a plugin.

**Requirements:** R4, R8

**Dependencies:** U15

**Files:**
- Create: `plugins/pandora/package.json`, `plugins/pandora/src/index.ts`, `plugins/pandora/src/crypto.ts`, `plugins/pandora/src/api.ts`, `plugins/pandora/src/stations.ts`, `plugins/pandora/fixtures/.gitkeep`

**Approach:**
- Reimplement the Blowfish ECB handshake and syncTime offset against the SDK. This is
  third-party protocol knowledge, not v1 code reuse (R2).
- Stream URLs are returned as URL plus headers. Bytes stay with the core (D8).
- Radio stations are exposed through the source capability.
- **Fixtures must be re-recorded** against a live account. They are gitignored because
  they carry auth tokens. Record before writing replay tests, not after.

**Test scenarios:**
- Happy path: the partner-then-user login sequence produces a usable token.
- Happy path: a station playlist fetch returns canonical tracks.
- Edge case: a token expiring mid-session triggers re-auth transparently.
- Error path: invalid credentials return a typed auth failure.
- Error path: an upstream 5xx surfaces as a typed provider failure.

**Verification:** Replay tests pass against freshly recorded fixtures.

---

### U17. YouTube Music plugin and yt-dlp updater

**Goal:** YouTube Music as a plugin, with yt-dlp kept current nightly.

**Requirements:** R4, R9

**Dependencies:** U15

**Files:**
- Create: `plugins/ytmusic/package.json`, `plugins/ytmusic/src/index.ts`, `plugins/ytmusic/src/ytdlp.ts`, `plugins/ytmusic/src/api.ts`, `nix/plugin-ytmusic.nix`, `nix/units/pyxis-ytdlp-update.timer.nix`

**Approach:**
- yt-dlp stays a subprocess. The plugin resolves stream URLs and returns them (D8).
- The nightly timer ships with this plugin's package, not with the core, which is the
  first proof that a plugin can carry its own services (R9).
- A yt-dlp failure degrades this plugin only.

**Test scenarios:**
- Happy path: search returns canonical tracks.
- Happy path: stream resolution returns a playable URL with required headers.
- Edge case: a missing yt-dlp binary reports a typed unavailable state at handshake.
- Error path: a yt-dlp non-zero exit maps to a typed provider failure.
- Integration: the timer unit updates the binary and the plugin picks up the new version.

**Verification:** The timer runs on schedule under `systemctl --user`.

---

### U28. YouTube Music catalog song and artist search

**Goal:** The plugin answers song and artist queries from the music catalog, not from general
YouTube.

**Requirements:** R4

**Dependencies:** U17

**Files:**
- Modify: `plugins/ytmusic/src/internal-api.ts`, `plugins/ytmusic/src/index.ts`,
  `plugins/ytmusic/src/ytdlp.ts`, and their tests

**Approach:**
- The existing innertube request wrapper already serves album search. Song and artist search
  are two more `search` filters through the same wrapper, so no new transport is introduced.
- Only `MUSIC_VIDEO_TYPE_ATV` entries are songs. Ordinary music videos and user uploads carry
  other types and are rejected, which is what keeps D18 honest.
- Artist references must match `UC` plus 22 characters. An album or playlist reference in the
  same shelf is not an artist.
- yt-dlp keeps stream resolution and fetch. Its general search is deleted rather than left
  unused, because a dormant general-search path invites D18 being reopened by accident.
- Duration parsing is hardened here because song search depends on it: every component must be
  digits, and the result must fit the core's u32 millisecond field.

**Test scenarios:**
- Happy path: song search reads video id, title, artist, album, duration and artwork.
- Happy path: artist search reads channel reference, name and artwork.
- Edge case: a song without a linked artist page still reports its leading detail run.
- Edge case: repeated recordings collapse, and the requested limit is honored.
- Error path: non-catalog recordings and non-artist references produce no results.
- Error path: `:`, `1:`, `4:70`, `999999999:00` and `LIVE` omit duration instead of inventing one.

**Verification:** `bun test` in `plugins/ytmusic`, repo typecheck, Biome.

**Closes:** `01M1W0J02HD295KB4SCDV074MN`.

---

### U29. Three-kind source discovery through one operation

**Goal:** One search request returns albums, artists and songs from every live source.

**Requirements:** R4, R10

**Dependencies:** U28

**Files:**
- Modify: `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/source_catalog.rs`,
  `services/pyxis/src/rpc/dispatch.rs`, `clients/app/src/reference/*`, generated contracts

**Approach:**
- `source.search.run` gains albums and artists beside its existing tracks and per-plugin
  failures. `source.album.search` and `source.album.get` keep their plugin-scoped role in the
  library-add flow.
- A source that does not implement a kind is not a failure. The core records it as unsupported
  so a songs-only plugin does not produce an error on every query.
- Each kind is bounded by the request limit, so one talkative source cannot flood a result.
- Discovery still registers playable candidates only for songs, and never writes the library.

**Test scenarios:**
- Happy path: a source implementing all three kinds returns all three.
- Edge case: a source implementing only songs contributes songs and reports no failure.
- Edge case: each kind is truncated to the requested limit.
- Error path: one failing source does not remove another source's results.

**Verification:** `just verify`, plus `tools/verify-api-example-local`, which runs the published
worked example against a core built from the working tree instead of the deployed service.

**Acceptance status (2026-09-07): deployed, awaiting user confirmation.** `a63036e` is the
installed revision. `tools/verify-api-example` passes against the running service and returns
`David Bowie — "Heroes"` where it previously returned
`David Bowie - "Heroes" (Official Video) [HD]`. A read-only "Radiohead" query through the HTTPS
origin returned four artists, four albums and four catalog songs, with one expected
`pandora: plugin.search` failure from missing credentials. Evidence and limits are in
`docs/operations/2026-09-07-catalog-search-deployment.md`. The user has not used the search yet.

**Known gap:** the reference client lists source albums and artists but cannot act on them.
Adding a source album to the library needs a `library.album.add` affordance the reference
client has never had; the 370 imported albums came from the ephemeral import tool. Opening an
artist needs artist detail, which no source operation provides yet.

---

### U30. Generic station contract and declared seed kinds

**Goal:** The core owns one station model that any source can implement, and a source states which
seeds it accepts.

**Requirements:** R4, R10

**Dependencies:** U7, U29

**Files:**
- Create: `services/pyxis/src/stations.rs`
- Modify: `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/plugins/protocol.rs`,
  `services/pyxis/src/rpc/dispatch.rs`, `services/pyxis/src/lib.rs`,
  `packages/plugin-sdk/src/capabilities.ts`, `packages/plugin-sdk/src/protocol.ts`, generated
  contracts

**Approach:**
- The model is deliberately small: a **seed** is what you point at, a **station** is what a seed
  produces, and a station yields **bounded batches**. Four `source` operations express it:
  `station.search`, `station.list`, `station.create`, `station.next`.
- `station.next` takes an opaque cursor and returns bounded tracks plus the next cursor, or
  reports exhaustion. The cursor is opaque outside the plugin and is bound to account, source and
  station, so a cursor cannot be replayed against another account or station.
- `PluginManifest` gains a source feature block declaring accepted seed kinds. The SDK refuses a
  manifest that declares a seed kind or station operation its handler table does not implement,
  which is the same consistency rule already applied to capability classes.
- The fan-out mirrors `source_catalog::search`: per-source calls, per-source typed failures, each
  kind bounded by the requested limit, and `capability.unknownOperation` treated as a capability
  boundary rather than a fault, per D19.
- Stations register playable candidates for returned tracks only. Stations never write the
  library, and a station batch is not a library placement. `Discovery` in `RpcPlacement` keeps its
  existing placement meaning, per D21.
- Batches are perishable. Pandora's `stream.resolve` needs its own `station.tracks` call to have
  filled a process-local cache first, and re-resolves URLs older than 60 seconds. The core must
  therefore not persist a batch and assume it stays playable across a plugin restart. This bounds
  prefetch depth in the deferred M10 and is recorded here because it is a provider fact, not a design choice.

**Test scenarios:**
- Happy path: a source implementing all four operations answers all four.
- Happy path: a track seed produces a station, and the station returns a bounded first batch.
- Edge case: a source implementing only `station.list` and `station.next` contributes both and
  reports no failure.
- Edge case: with zero plugins installed, every station operation reports no sources instead of
  failing.
- Edge case: each batch is truncated to the requested limit.
- Error path: a cursor issued for one account or station is refused for another.
- Error path: one failing source does not remove another source's stations.
- Error path: a manifest declaring an unimplemented seed kind fails the SDK check.

**Verification:** `just verify`, including `contract-check` after regeneration.

---

### U31. Pandora stations through the generic contract

**Goal:** Pandora's existing station code becomes reachable as generic stations, with no
Pandora-specific public operation.

**Requirements:** R4

**Dependencies:** U30

**Files:**
- Modify: `plugins/pandora/src/index.ts`, `plugins/pandora/src/api.ts`,
  `plugins/pandora/src/stations.ts`, `plugins/pandora/src/types.ts`, and their tests

**Approach, corrected during implementation.** The original approach had `station.create` turn a
`music.search` seed into a Pandora station. Reading the API showed that `station.createStation`
**writes a new station to the user's Pandora account**. The research report requires account
mutations to stay out of the first read-only discovery release, and a musicToken is not reachable
through any public Pyxis operation today. So Pandora ships as the account-owned corner of the
model and creates nothing.

- `stations.list` becomes `station.list` and `station.tracks` becomes `station.next`. Both keep
  their existing upstream calls; only the shape and the operation name change.
- `station.search` filters the account's own stations by name inside the plugin. It issues no new
  upstream request and exposes no seeds.
- **Pandora declares no seed kinds and does not implement `station.create`.** That is the honest
  answer for a provider whose stations are all account-owned, and it is what the empty declaration
  in U30 exists to express.
- Pandora returns a fresh playlist per call and carries no continuation, so `station.next` reports
  no cursor and is never exhausted. The core already treats that as a real provider shape.
- The existing in-memory track cache stays. `station.next` must keep filling it, because
  `stream.resolve` still depends on it and losing that would break playback.
- `quickMix` leaves the public shape. It is a Pandora concept and D20 keeps provider concepts out
  until the generic model grows to hold them. Station artwork enters it, because every provider
  has artwork and the list call already requests it.

Pandora and YouTube Music now sit at opposite corners of the model: account-owned stations that
cannot be created, and derived stations that cannot be listed. A contract that serves both without
a provider branch is the real test of D20.

**Test scenarios:**
- Happy path: station list and a first batch return typed results with artwork.
- Happy path: a track from `station.next` resolves to a stream URL through the existing cache.
- Happy path: station search returns only the account's stations whose name matches.
- Edge case: a playlist item missing a token, title, artist or album is dropped, not invented.
- Edge case: `station.next` honors the requested limit.
- Edge case: a batch reports no cursor and is not exhausted, because Pandora always has more.
- Error path: `station.create` is absent, so the core records Pandora as unable to accept a seed.
- Error path: `stream.resolve` for a track no batch produced still reports `pandora.trackNotCached`.

**Verification:** `bun test` in `plugins/pandora`, plus `just test-pandora-fixtures`.

**Live-verified 2026-09-07.** The user supplied an account and `tools/configure-plugin` stored it
through the public `plugin.config.set`, which returned `succeeded`. `source.station.list` then
returned **37 real stations** with artwork and no failures, and `station.next` returned real
recommendations from two different stations. Every batch reported no cursor and `exhausted: false`,
which is exactly the shape U30 predicted for a provider that issues a fresh playlist per call.
`plugin.list` reports Pandora with an empty `stationSeedKinds`, so the honest "cannot create a
station" declaration is visible to clients.

---

### U32. YouTube Music stations through the generic contract

**Goal:** YouTube Music answers the same station operations using its watch-next queue.

**Requirements:** R4

**Dependencies:** U30

**Files:**
- Modify: `plugins/ytmusic/src/internal-api.ts`, `plugins/ytmusic/src/index.ts`, and their tests

**Approach:**
- A YouTube Music station is derived, not stored: a track seed yields the `RDAMVM<videoId>` radio
  queue. `station.create` therefore performs no upstream write, and `station.list` is unimplemented
  rather than faked, which is exactly the honest degradation D22 exists to allow.
- `station.next` issues the watch-next request and follows continuations. The recovered Raziel
  parser is the field-mapping reference, not the implementation: it returns empty arrays on
  unknown layouts, which would make a broken parse look like an exhausted station.
- A changed layout must be a typed failure distinct from an empty result. This is the specific
  hardening the research report requires before shipping recovered parser knowledge.
- Requests reuse the existing innertube wrapper and its rate limiting, and must fit inside the
  core's 30-second plugin call deadline. An unbounded fetch plus retry backoff does not.
- Only `MUSIC_VIDEO_TYPE_ATV` entries are songs, per D18. A radio queue that returns other types
  drops them rather than widening what search is allowed to return.

**Test scenarios:**
- Happy path: a track seed produces a station whose first batch reads ids, titles, artists,
  durations and artwork.
- Happy path: a continuation returns the next batch and a new cursor.
- Edge case: a queue that runs out reports exhaustion rather than an error.
- Edge case: non-catalog entries in a radio queue are dropped.
- Edge case: `station.list` is absent, and the core records it as unsupported with no failure.
- Error path: an unknown response layout fails with a typed code, not an empty batch.
- Error path: a malformed duration omits duration instead of inventing one, per U28.

**Verification:** `bun test` in `plugins/ytmusic`, repo typecheck, Biome.

**Live-verified 2026-09-07.** A real seed produced `RDAMVMsvwJTnZOaco`, and two consecutive pages
returned genuine recommendations with parsed durations and a working continuation: page one gave
Idioteque, Everything In Its Right Place and Hearing Damage; page two gave Jigsaw Falling Into
Place, End of Small Sanctuary and Where Is My Mind?. The earlier "implemented but unproven" note
is retired.

The live check earned its keep immediately. Continuations failed on the first real attempt because
a continued page returns `playlistPanelContinuation` at the top level rather than a nested
`playlistPanelRenderer`, so radio worked for exactly one page. `436becb` reads both shapes and adds
a fixture regression. The typed `ytmusic.unknownLayout` failure is what made this visible instead
of letting a continued batch look like a station that politely ran out.

---

### U33. One station surface in the reference client

**Goal:** The user picks a station from one list and hears it, without knowing which source served
it.

**Requirements:** R10, R13

**Dependencies:** U31, U32

**Files:**
- Modify: `clients/app/src/reference/*`, `clients/app/src/worker/*`, `clients/app/src/rpc/*`

**Approach:**
- One list, source label per row, no Pandora section and no YouTube Music section. This is the
  visible test of D20.
- Starting a station queues its first batch through the existing session queue commands. The
  client issues no Play by itself; fetching recommendations must never start playback.
- A source that reports no station support contributes nothing and shows no error, matching how
  the three-kind search already treats an unimplemented kind.
- Stations are server-to-client under the existing sync domain table. The client does not merge
  station state.
- Visual design stays out of scope under R13. This surface is deliberately ugly.

**Test scenarios:**
- Happy path: stations from two sources appear in one labelled list, and starting one adds its
  batch to the queue.
- Edge case: with no configured source, the surface reports no stations rather than an error.
- Edge case: a partial source failure still shows the working source's stations.
- Error path: a failed batch leaves the queue and transport untouched.

**Verification:** `just verify`, plus a read-only check against the deployed service.

---

### U18. Sonos output plugin

**Goal:** Sonos rooms as controllable playback targets.

**Requirements:** R4, R5

**Dependencies:** U15, U13

**Files:**
- Create: `plugins/sonos/package.json`, `plugins/sonos/src/index.ts`, `plugins/sonos/src/ssdp.ts`, `plugins/sonos/src/soap.ts`, `plugins/sonos/src/transport.ts`, `plugins/sonos/src/topology.ts`

**Approach:**
- Implements the `output` capability class: discover, transport, volume, grouping.
- SOAP envelopes and fault parsing carry over from v1 test sources, which hold them as
  inline literals and are therefore inheritable as test data.
- A Sonos session is hosted by the core, so it plays with no browser present (D4).
- Speakers fetch bytes from the core's LAN stream URL, which needs range support (U14).

**Test scenarios:**
- Happy path: discovery finds seeded speakers and reports topology.
- Happy path: transport commands change speaker state.
- Edge case: grouping and ungrouping rooms updates topology.
- Edge case: an unreachable speaker is dropped from the list without failing discovery.
- Error path: a UPnP fault maps to a typed error with its numeric code preserved.

**Verification:** A real speaker plays a library track under console control.

**Acceptance status (2026-08-24): M4 complete.** Fixture and integration coverage proves
discovery, authoritative topology, transport, group volume, grouping, candidate- and
format-bound LAN range streaming, core-hosted sessions, console control, background hardware
reconciliation, rollback, account/target ownership, and restart recovery. Real-network testing
added mDNS fallback for a LAN that suppresses SSDP, moved the media listener to firewall-allowed
port 9000, and made YouTube Music resolve M4A instead of Sonos-incompatible WebM/Opus. A direct
Living Room probe and the reference client both produced audible playback; the user confirmed it
works. Output queues can be cleared from the reference client.

**Follow-up (2026-09-06): Sonos reliability requires revalidation.** A new user report exposed
intermittent discovery/state-read failures and saved room entries disappearing with availability
changes. `6334018` retains known output entries as unavailable, disables their session controls,
and fences stale publication after connection failure. Reviewed tests and the exact deployed
read-only browser check pass; underlying Sonos connection failures remain unresolved and no
new physical playback acceptance is claimed. See
`docs/operations/2026-09-06-m4-output-visibility.md` for evidence and scope. The user subsequently
confirmed no blinking but disabled controls. `f95ed25` bounds a reproduced Avahi helper deadline
overrun and was deployed after the user-approved shared Avahi restart completed. The restart
restored fast discovery-service replies, but Kitchen's three-second position deadline still
rejected legitimate five-second replies. `c1d0e6e` adds a position-only deadline (default greater
of eight seconds and the existing request budget), preserving full-body waiting, genuine failure
outcomes and ownership checks. Twelve new regressions, independent review, 248 client/86 plugin
tests and scoped gates pass; the exact revision is deployed. A three-minute read-only watch found
both rooms reachable in 88/90 samples, with a brief two-room failure and recovery. Reliability
remains open; no physical playback was attempted or accepted. The user subsequently confirmed
**"Both rooms enabled"** after inspecting Kitchen and Living Room without playback. This closes
the disabled-controls retest, not physical command or continuous-availability acceptance. The
user explicitly prohibited Sonos playback in this investigation. See `docs/operations/2026-09-06-m4-discovery-deadline.md`
and `docs/operations/2026-09-07-m4-position-deadline.md` for deployment, retained failures and
verification exceptions.

**Follow-up (2026-11-24): honest takeover, live volume, narrower regroup refusal.** Kids Desk
testing on unzen found four gaps. Play is now the explicit takeover of a speaker another app
loaded, which the `output.rendererOwnershipLost` text already promised; other commands and
automatic paths still refuse. `transport.state` may report `volume`, and the background
refresh copies it into the session. `output.groupBusy` now refuses only when a regroup moves
one of the caller's sessions to another coordinator, or touches another account's session
group. On unzen only seed hosts worked. A packet capture on 2026-11-24 showed the speakers
(Sonos Connect 86.11, SYMFONISK 98.0) send no SSDP reply at all, to multicast or unicast
M-SEARCH, from unzen or zao; the firewall was not the cause. They do answer `_sonos._tcp`
mDNS, but Avahi was not running on unzen. The fix enables Avahi there and puts `avahi-browse`
on the pyxis unit's PATH, in mountainous; the plugin's existing mDNS fallback does the rest.

---

### U19. Soulseek fidelity plugin

**Goal:** Silently upgrade library-track audio quality. Never visible. Never uploads.

**Requirements:** R8

**Dependencies:** U15, U11, U10

**Files:**
- Create: `plugins/soulseek/package.json`, `plugins/soulseek/src/index.ts`, `plugins/soulseek/src/client.ts`, `plugins/soulseek/src/upgrade.ts`, `plugins/soulseek/src/policy.ts`

**Approach:**
- Implements the `provider` class only. It contributes no search, browse, or radio surface,
  so no client can render it (R8).
- Loop: pick a library track below the fidelity target, search, score candidates through
  the core matching engine (U10), download to temp, verify, then register as a new
  candidate (U11). Resolution does the rest.
- Auto-accept only above the matching auto-accept band. Ambiguous matches are discarded,
  never guessed.
- **No upload path exists in the code** (D10). Not a disabled flag: absent.
- Designed for patience. Long queue tolerance, retries across days, low expected hit rate,
  and a bounded concurrent-download budget.
- v1 scope is library tracks only. Playlist pre-fetch is deferred.

**Test scenarios:**
- Happy path: a lossless candidate for a 128kbps track is downloaded and registered.
- Happy path: after registration, resolution returns the upgraded candidate.
- Edge case: a below-threshold match is discarded and the track is not upgraded.
- Edge case: an equal-or-lower fidelity result is ignored.
- Edge case: a download interrupted mid-transfer leaves no partial candidate.
- Error path: peer refusal or queue timeout retries later rather than failing the loop.
- Integration: the plugin exposes no source capability, so no client surface can list it.

**Verification:** No upload code path exists, confirmed by inspection and by the absence
of any share configuration. Upgrades appear without any client-visible action.

**Implementation status (2026-08-24):** Fixture-complete, reviewed, packaged, and deployed in
`d6cf5fb` plus `9da7340`. The provider remains absent from every public plugin summary; the pinned
client advertises zero shares and bounds hostile peer frames/results. Persistent account jobs,
AutoMerge-only selection, exact byte binding, core-owned staging, ffprobe verification, strict
fidelity improvement, playback-safe formats, active-media retention, a 50 GiB budget, patient
retry, weekly reacquisition checks, and cooperative shutdown are covered by automated tests.
M6 product acceptance completed on 2026-08-24 with a live peer upgrade of A Static Lullaby's
“Withered”: 32,853,203 bytes, verified stereo FLAC, 239.347 seconds, 44.1 kHz, 1,098 kbps,
registered as the preferred lossless local candidate and served through an exact authenticated
HTTP range. Acceptance also exposed a durable `.partial` suffix inherited from staging;
`2840076` fixes future imports to use the probed format, and the accepted record was repaired to
`.flac`. Test credentials were removed after validation, leaving the provider idle without
removing the verified local candidate.

**Operational follow-up, 2026-09-07:** The user supplied a temporary account for ongoing use
and will rotate it later. Configuration succeeded through the public encrypted-config operation
for `default`. The scheduler resumed and started a fresh attempt without a restart. Keep the
credentials configured until rotation or a removal request. Two new automatic lossless FLAC
upgrades then completed, with ready files matching the stored byte counts and core completion logs.
An ambiguous match entered retry. Sustained throughput and physical playback were not tested. See
`docs/operations/2026-09-07-soulseek-background-enablement.md` for bounded verification.

---


### U20. Client store and worker schema

**Goal:** ProseQL wasm inside a worker over IndexedDB.

**Requirements:** R7, R13

**Dependencies:** U2

**Files:**
- Create: `clients/app/package.json`, `clients/app/src/worker/database.ts`, `clients/app/src/worker/contract.ts`, `clients/app/src/worker/client.ts`

**Approach:**
- Mirrors ossicle's `@proseql/browser/worker` setup.
- `worker/contract.ts` is the documented boundary the design model builds against (D16).
  Treat it as a public API and keep it free of view concerns.
- A schema version drives an explicit upgrade path, since a stale worker schema against a
  new contract is the most likely field failure.

**Test scenarios:**
- Happy path: records written in the worker read back after a page reload.
- Edge case: a schema version bump upgrades an existing database without data loss.
- Error path: a corrupt local database resets and re-syncs rather than wedging.

**Verification:** Worker persists across reloads and survives a schema bump.

---

### U21. Sync engine

**2026-11-24: Placement sync/conflict/settlement paths superseded by D25. Session/listen outboxes remain.**

**Goal:** Two-way sync with explicit conflict outcomes and an offline write queue.

**Requirements:** R7

**Dependencies:** U20, U9

**Files:**
- Create: `clients/app/src/worker/sync.ts`, `clients/app/src/worker/listen-sync.ts`, `clients/app/src/worker/conflict.ts`, `clients/app/src/worker/session-local.ts`, `clients/app/src/rpc/client.ts`
- Modify: `clients/app/src/reference/App.tsx`, `services/pyxis/src/rpc/contract.rs`, `services/pyxis/src/sessions/mod.rs`

**Approach:**
- Per-domain revision gates drive pulls. Writes queue locally and replay on reconnect.
- Merge rules follow the `Sync domains` table exactly.
- The service worker cannot depend on the page's validator bundle, so it re-validates the
  shapes it consumes by hand, exactly as ossicle does at the same boundary.
- Listen events batch on reconnect and are idempotent by public event id.
- Device-hosted session commands queue locally and replay with a separate monotonic outbox id
  plus a public `commandId`. Core receipts bind each command id to its content, so a lost
  response cannot duplicate `queue.add`.
- Realtime cursors persist only after the worker has stored the state they cover.
- Server album removal follows D17. Conflict and rejected-write notices persist locally.
- Placement verdicts read pending intent and replace the album within one account-fenced
  database operation. Network I/O stays outside the lock. Sync reports all writes remaining
  at its final locked outbox read, including writes queued during the pass.
- Session-command verdicts follow the same rule: still-queued commands for that session are
  read and replayed onto the server verdict within one account-fenced database operation.
  Replay stops at the first command the current state rejects, so an invalid later command
  cannot hide the command that just succeeded. Sync never calls `replaceSession` directly
  for a verdict, because a bare replace can be interleaved between the read and the write.
- Full album pulls batch durable writes under that same refreshed account lock. Commit
  albums before offline relationships. Retry repairs partially persisted relationships even
  when album revisions already match. Separate files are not crash-atomic together.
- Local settlement owns verdict application, notices, retry records and outbox removal for
  session commands, placements and listens. The user approved this scope on 2026-09-30.
  Network outcomes remain separate from storage failures. Preserve the outbox until local
  settlement completes, and recover partial writes through reopen and idempotent replay.

**Test scenarios:**
- Happy path: an offline placement change replays on reconnect.
- Happy path: offline listen events batch-submit and appear in server history.
- Edge case: replaying the same queued write twice produces one result.
- Edge case: a conflicting two-device edit resolves to the documented outcome and is reported.
- Edge case: a partially failed batch retries only the failed remainder.
- Edge case: removing an album elsewhere discards queued placement intent and reports it.
- Edge case: replaying one session `commandId` with different content is rejected.
- Edge case: a command queued during an acknowledgement stays visible and replays once.
- Error path: a malformed or uncertain server response stays retryable at the trust boundary.
- Integration: a full offline session of queue edits and listens reconciles correctly.

**Verification:** Property test proves offline replay is idempotent.

**Startup follow-up (2026-09-07):** `dcf702e` replaces 370 growing collection saves with one.
The deployed 370-album Chromium startup measured 2.542 seconds versus 82.857 seconds before;
warm reload retained identity and all albums. Real-WASM tests cover first/full replacement,
queued and newer records, durable completion, and retry after partial relationship-file writes.
Public contracts, schema 8, lock/account guards, and startup-only fallback remain unchanged.
See `docs/operations/2026-09-07-full-library-startup.md` for exact scope and verification limits.

---

### U22. Offline download manager

**Goal:** Pinned albums play with no network.

**Requirements:** R7

**Dependencies:** U21, U14

**Files:**
- Create: `clients/app/src/worker/downloads.ts`, `clients/app/src/worker/offline-cache.ts`, `clients/app/src/worker/offline-policy.ts`, `clients/app/src/worker/range.ts`
- Modify: `clients/app/src/worker/contract.ts`, `services/pyxis/src/stream/mod.rs`

**Approach:**
- Port ossicle's offline policy: free-space floor, pressure fraction, LRU eviction, and a
  retained set that is never evicted.
- Audio lands in bounded chunks in Cache Storage, keyed by the resolved candidate identity
  returned by the core. A fidelity upgrade publishes a new candidate mapping without
  interrupting an active lease on the old bytes.
- Durable pin generations, album revisions, account/device fences, ProseQL refresh under
  Web Locks, and candidate publication generations close cross-tab races.
- Cache/DB publication is recoverable in either crash order. Orphaned staging and old
  candidates receive a grace period before cleanup.
- Policy decisions stay pure and separately testable; the worker only executes them.

**Test scenarios:**
- Happy path: a pinned album downloads and plays with the network disabled.
- Edge case: storage pressure evicts least-recently-used items first.
- Edge case: the currently playing item is never evicted.
- Edge case: a fidelity upgrade invalidates the previously cached bytes.
- Error path: an interrupted download resumes or restarts cleanly with no partial entry.

**Verification:** Pinned content plays offline, and eviction order matches the policy tests.

---

### U23. Service worker, PWA shell, and typed RPC client

**Goal:** An installable offline shell exposing the documented worker API.

**Requirements:** R7, R13

**Dependencies:** U22

**Files:**
- Create: `clients/app/src/pwa/service-worker.ts`, `clients/app/src/pwa/register.ts`, `clients/app/src/pwa/offline-response.ts`, `clients/app/src/pwa/shell.ts`, `clients/app/public/manifest.webmanifest`, `clients/app/src/worker/README.md`, `contracts/validation.ts`
- Modify: `clients/app/vite.config.ts`, `clients/app/src/reference/api.ts`

**Approach:**
- No-store shell with an embedded build-specific immutable asset manifest. An old restarted
  worker can never adopt a newer deployment's cache identity.
- Offline media requests are candidate-leased and streamed chunk-by-chunk with byte-range
  backpressure. Service-worker stream credentials use a durable monotonic account-switch
  fence and exact transaction rollback.
- `clients/app/src/worker/README.md` documents the worker API for the design model. This
  is the formal handoff artifact for D16 and should be written as if for a stranger.
- The RPC client validates responses against the generated JSON Schema at the page boundary.

**Test scenarios:**
- Happy path: the app installs and boots with the network disabled.
- Edge case: a new deployment activates without orphaning the local database.
- Error path: a schema-invalid response is rejected and surfaced as a typed error.

**Verification:** The app cold-boots offline after one online visit.

---


### U24. Ugly reference client

**2026-11-24: Groups and placement controls superseded by D25; all other reference surfaces remain.**

**Goal:** Prove every protocol surface works, with zero design intent.

**Requirements:** R13, R10

**Dependencies:** U12, U14, U17 for M1. Later milestones extend the same client after U8,
U13, and U23 land.

**Files:**
- Create: `clients/app/src/reference/App.tsx`, `clients/app/src/reference/Library.tsx`, `clients/app/src/reference/Sessions.tsx`, `clients/app/src/reference/Console.tsx`, `clients/app/src/reference/Plugins.tsx`

**Approach:**
- Unstyled semantic HTML. No CSS beyond browser defaults. Deliberately ugly so nobody
  mistakes it for the real interface.
- At each milestone, exercise every capability shipped so far. M1 covers account claim,
  plugin status, source search, device-hosted session queue/transport, and audio. M2 adds
  library/placements/account switching, M3 adds console/handoff, and M5 adds offline pinning.
- Any shipped surface not reachable here is a surface the design model cannot build on.

**Test scenarios:**
- Integration: every product operation shipped in the current milestone is exercised by at
  least one view. Administrative RPCs remain API-only.
- Happy path (M3 extension): console control works between two browser tabs.
- Edge case: with zero plugins installed, the client renders and explains the absence.

**Verification:** A human can run the whole product through this client, ugly but complete.

---

### U25. Packaging and deployment

**Goal:** `nix profile add` installs the core, plugins, and units.

**Requirements:** R12, R9

**Dependencies:** U24, U17

**Files:**
- Create: `nix/package.nix`, `nix/plugins.nix`, `nix/units/pyxis.service.nix`, `nix/units/pyxis-tsnet.service.nix`, `services/pyxis-tsnet/`, `docs/install.md`
- Modify: `flake.nix`

**Approach:**
- Separate flake output per plugin (D12), so plugins install independently of the core.
- Core binds localhost. The tsnet edge is its own unit, matching ossicle.
- Keep the tailnet hostname `pyxis`, because changing the origin orphans installed PWA
  storage and offline downloads on every device.
- State at `$XDG_DATA_HOME/pyxis`. No `/var/lib` until the NixOS module lands.

**Test scenarios:**
- Happy path: `nix profile add` then `systemctl --user enable --now` yields a healthy service.
- Happy path: installing a plugin package makes it appear in `plugin.list` after restart.
- Edge case: removing a plugin package leaves the core healthy.
- Integration: `/healthz` returns 200 through the tailnet edge.

**Verification:** A from-scratch install serves the reference client over the tailnet.

---

### U26. Public API documentation

**Goal:** A third party can build a client without reading Rust.

**Requirements:** R10

**Dependencies:** U25

**Files:**
- Create: `docs/api/README.md`, `docs/api/operations.md`, `docs/api/realtime.md`, `docs/api/authentication.md`, `docs/api/plugin-protocol.md`

**Approach:**
- Document the transport, the tagged-union convention, failure envelopes, capability
  discovery, token issuance, and the realtime protocol.
- `plugin-protocol.md` is what makes "third-party plugins" true rather than a slogan.
- Include a worked example that authenticates and plays a track using only documented calls.

**Test scenarios:**
- Test expectation: none. Documentation unit, verified by the review below.

**Verification:** The worked example runs end to end against a live server, copied verbatim.

---

### U27. Ephemeral legacy import, then deletion

**Goal:** Account for the live 386-album manifest, then delete the tooling.

**Requirements:** R14, R2

**Dependencies:** U26

**Files:**
- Create then delete: `tools/import-legacy/`

**Approach:**
- Read `albums.yaml` from the v1 state directory with sudo, emit a flat manifest of artist
  and album title. Nothing else is imported. Source refs, track rows, and the 107 listen
  events are discarded deliberately (D11).
- Feed the manifest through the public API, resolving each album through plugins as if
  added by hand. This doubles as the strongest end-to-end test of the plugin layer.
- Report unresolved albums for manual handling. Expect roughly 10 to 30 of 386.
- The final commit of this unit deletes `tools/import-legacy/` entirely (R14).

**Test scenarios:**
- Happy path: the manifest parses and resolves against a live plugin set.
- Edge case: an unresolvable album is reported, not silently dropped.
- Edge case: re-running the import does not duplicate albums.

**Verification:** The library is repopulated, the unresolved list is reviewed, and
`tools/import-legacy/` no longer exists in the tree.

---

## Pyxamp support (approved workflow 8145e018)

These units extend this rewrite, not a new rewrite. D1–D22 remain settled. The user
approved simple playlists and replacing one-shot shuffle with reversible session modes.
M10 continuous radio remains deferred. No deployment or physical Sonos commands in this stage.
The parent owns one combined full verification; each unit runs focused checks.

### U34. Account-owned playlist append

**Goal:** `library.playlist.tracks.add` appends ordered duplicates with account-scoped,
content-bound durable command receipts and one atomic revision. Existing create/list remain.
No rename, delete or reorder. VISION records the approved album-centric playlist principle.
**Verification:** focused library RPC and persistence tests, contract drift, Rust static gates.

### U35. Dynamic groups and persisted album tags

**2026-11-24: Groups and cursor pages superseded by D25. Persisted album tags and tag sync remain.**

**Goal:** ordered opaque groups, typed account/group-fenced pages, truthful station failures;
album tags persist, revise and sync through `tags.set`. No enrichers or saved filters.
**Verification:** 28 focused Rust library/station tests; 136 selected client/worker tests,
including real-WASM tag reopen; contract drift, Clippy, typecheck and owned Biome.
First pages observe current membership; continuations retain an immutable snapshot.
Separate list/page requests can observe intervening edits. Station failure omits count
and carries source failures. Tags normalize trim/lowercase, sort/deduplicate, limit 64×64.

### U36. Renderer-confirmed absolute seek

**Goal:** host-owned seek with known duration, bounded position, durable receipts, browser
confirmation and core-hosted Sonos confirmation/rollback. No physical Sonos calls.
**Verification:** 20 Rust session/output/snapshot tests, 61 selected app/worker tests,
36 product binding tests, 25 Sonos controller/plugin tests pass. Root/product typecheck,
new reference TSX typecheck, contract drift, Clippy and owned Biome pass.
Seek directives carry an optional expected revision; the host checks it inside its ordered
lane before renderer effects. Browser seek waits for `seeked` and rolls back on failure.
The output adapter confirms owned-stream position (1000 ms tolerance for whole-second Sonos)
and attempts ownership-checked rollback. Unloaded browser tracks refuse seek rather than
inventing a native result. Product scrub now sends seek instead of position reports.

### U37. Reversible shuffle and repeat modes; wire v3

**Goal:** persistent off/all/one repeat and reversible shuffle preserving queue occurrences,
current occurrence and edits across replay/handoff. Remove `queue.shuffle` from the wire.
Use `pyxis-rpc-v3`; cached clients reject mismatches. Preserve pending old shuffle intent,
with explicit update/deployment handling. Existing current-v2 records default new modes,
without v1 compatibility. Both browser hosts and Sonos obey modes.
**Verification:** 68 focused Rust cases, 208 app/worker cases and 87 product cases pass;
contract generation/drift, library Clippy, Rust formatting, root/product/new-reference
TypeScript, owned Biome and changed-shell checks pass. Native Chromium confirms actual
seek-before-receipt, duplicate-order restoration and repeat-one at natural end with zero
forbidden network requests. An isolated real HTTP process exercises groups/tags, playlist
append/replay, seek and modes with zero plugins. No physical Sonos or live service mutation.

**Implementation facts:** `pyxis-rpc-v3` is wire-only. Authenticated RPC requires
`x-pyxis-contract`; realtime hello requires `contractId`. Cached old HTTP clients get a
retryable mismatch before obsolete commands decode. Old sockets cannot gain host authority.
Core snapshots publish original occurrence ordinals as `queueOrder`; clients retain them.
The core and worker share a session-seeded permutation and a golden wire vector. Repeat
natural-end effects are renderer-confirmed, including the core-hosted output adapter.
Current-v2 sessions default modes without changing queue/cursor/position; interrupted result
fingerprints apply equivalent defaults so an old optimistic add cannot duplicate on repair.
Seek reservations persist their original revision, so an unapplied retry cannot retarget a
newer session. Old one-shot shuffle outboxes stay unchanged and block session replay.
Deployment is blocked until matching v2 clients/service drain them on all devices. This stage
did not inspect live outboxes. See `docs/operations/2026-10-24-pyxamp-support-update.md`.
The old U30 reference to a future U34 prefetch unit now names deferred M10; U34 is the approved
playlist append unit. The parent owns one combined full verification after this boundary.

**Parent-gate repair, output controls.** The combined app gate on `6548f50` found an
older reachability assertion that treated every available output as seekable and inspected
only each button's own disabled attribute. The fixture now has one explicitly seekable
output and one without a loaded track/duration. The regression checks effective HTML
`:disabled` state, including mode/seek inputs inside disabled fieldsets, and retains the
no-command and stable-row assertions. Five capability cases also cover missing track,
missing/zero duration and unreachable hosts. Zero-duration seek is now disabled, matching
the host/core seek contract. Seven focused regression/control tests and related static checks pass.

**Parent-gate repair, pure validation boundary.** The unchanged architecture checker accepts
the base `a3be14a` transport and rejects the newly introduced import from the app's `rpc/`
state-edge namespace. The validator implementation is pure, so it now lives in the shared
`contracts/validation.ts` module with no transport/storage/worker/view dependencies. Both
clients import it directly; no alias, shim, gate exception or rule change was added. The root
package owns the existing pinned Ajv dependency, lock/closure metadata is regenerated, and
root typechecking explicitly covers all contract source files. Generated schemas remain
unchanged. A product transport regression confirms malformed session modes still reject.
Twenty-three selected app cases, twelve product transport cases, twelve architecture
meta-tests, both architecture audits, related typechecks and owned Biome pass. The parent
still owns the final combined gate, including the reference build not reached previously.

**Contract review round 1, output seek fence.** The parent confirmed full verification and
separate player gates at `a0b1e7b`. Review then found that prepared output receipts bypassed
the browser reservation fence. Output preparation now durably records its original revision
before renderer work and rejects stale or unfenced unapplied seeks. Commit rechecks the fence;
applied replays remain effect-free. Two actual RPC/plugin regressions fail before the fix
(the old seek reaches the new track), including after reopening the core store. They verify
no renderer seek or snapshot change on stale retry, successful fresh-ID seek and applied
replay across track changes and restart. Domain cases check unchanged-revision preparation,
stale confirmation and an interrupted unfenced receipt. Twenty focused Rust cases, related
compilation/Clippy, formatting and diff checks pass. The parent owns combined review-stage
gates after all fixes. No physical Sonos, live mutation, deployment or full verification here.

### U38. Insert after current, and seek on non-library tracks (D23)

**Goal:** `queue.add {trackIds, index?}` inserts at an effective queue position; absent
appends as before. The insert does not reshuffle, keeps the cursor on its occurrence, does not
stop transport and places the new occurrences after the preceding occurrence in original order
(`queue::insert`). The offline worker (`applySessionCommand`) mirrors it exactly. An index past
the end is rejected. `transport.seek` is accepted for a current track without a library record
when the session already holds a positive host-reported duration; with no duration it is still
refused. Contract ID stays `pyxis-rpc-v3` (additive, v3 undeployed). A d4d1b0aa core rejects
`index` at decode time (`request.invalidPayload`); Pyxamp reports that as "play next needs a
newer Pyxis", so deploying d4d1b0aa first stays safe.
**Verification:** `queue` unit case (insert during shuffle, restore, empty queue, bad index),
one RPC case in `session_modes_rpc` (insert while playing under shuffle, restore, rejected
index, seek refused without duration and accepted after `position.report` on a non-library
track, bound enforced), one worker case in `session-local.test.ts`; existing session, output,
snapshot and mode suites; contract generation `--check`, Clippy and formatting.


## Vela support (D24)

Vela is a car dashboard PWA on its own origin. It claims a device token, hosts its own
session over `/realtime`, and plays `/stream/:trackId` through a service worker that adds
the bearer header. The Vela-side work ships in the Vela repository.

### U39. Exact-origin browser allowlist for `/rpc`, `/stream` and `/realtime`

**Goal:** an allowlisted browser origin can call `/rpc`, read ranged `/stream/:trackId` and
open `/realtime`; an empty allowlist changes no HTTP response.

**Requirements:** R10

**Dependencies:** U4, U5, U14

**Files:**
- Create: `services/pyxis/src/origins.rs`, `services/pyxis/tests/cross_origin.rs`
- Modify: `services/pyxis/src/settings.rs`, `services/pyxis/src/main.rs`,
  `services/pyxis/src/api.rs`, `services/pyxis/src/rpc/realtime.rs`, `services/pyxis/src/lib.rs`,
  `docs/install.md`, `docs/api/authentication.md`, `docs/api/realtime.md`

**Approach:**
- Configuration follows `Settings`: `PYXIS_ALLOWED_ORIGINS` or `--allowed-origins`, a
  comma-separated list, empty by default. v2 has no config file; the v1-era
  `~/.config/pyxis/config.yaml` (`web.allowedHosts`) is not read and is not revived.
- Entries must be serialized origins exactly as browsers send them. `*`, paths and default
  ports fail startup with the corrected form. Matching is byte-exact.
- `/rpc` and `/stream/:trackId` answer preflight and add the exact origin, `Vary: origin`,
  allow `authorization, content-type, range, x-pyxis-contract` and expose `content-range,
  accept-ranges, content-length, x-pyxis-candidate-id`. `x-pyxis-contract` is required by
  every authenticated RPC, so it is allowed although the original brief did not list it.
  No `Access-Control-Allow-Credentials`: credentials are bearer headers.
- `/realtime` refuses a foreign `Origin` with 403 `realtime.originRefused` before upgrade.
  No `Origin` and same-origin (`Origin` authority equals `Host`) stay accepted, also with an
  empty allowlist. The tailnet edge's `httputil.NewSingleHostReverseProxy` and the Vite dev
  proxies do not rewrite `Host`, so existing same-origin clients keep matching.
- No contract change: the refusal reuses `RpcFailure` in the `realtime.failure` shape.

**Test scenarios:**
- Happy path: allowed-origin preflight and actual requests on `/rpc` and `/stream`.
- Happy path: a cross-origin `Range` request is still 206 with readable range headers.
- Edge case: an empty allowlist adds no CORS or `Vary` header.
- Edge case: realtime accepts allowed, same-origin and no-`Origin` clients.
- Error path: unknown and lookalike origins get no grant on HTTP and 403 on realtime.
- Error path: `*`, paths, default ports and non-HTTP schemes are refused at startup.

**Verification:** `just verify`. Not deployed; deployment adds the drop-in from
`docs/install.md` with Vela's real origin.
---

## UI removal and VISION parity (D32–D35)

M15 runs before M13. Each unit runs focused checks; the stage owner runs one `just verify` on
the combined result. Core changes are additive on `pyxis-rpc-v4` unless a unit says otherwise.

### U50. Delete the first-party UI

**Goal:** per D33 and D34, delete `clients/player`, `clients/app/src/reference`,
`clients/app/src/main.tsx` and `prototypes/`. Keep `worker/`, `rpc/`, `pwa/` and
`playback/confirmed-host.ts`. The nix package stops building the player and drops
`PYXIS_WEB_ROOT`. Remove the player and reference recipes from the `justfile`, Vite and Vitest
configs, and the verify tools that drive them (`tools/verify-player-*`, `tools/verify-pwa-build`).
Update the README, `docs/install.md`, `docs/design/player-plan.md` (mark it retired) and the
architecture checks. On zao, stop, disable and delete `pyxis-prototypes.service`.

**Dependencies:** D33, D34

**Test scenarios:** the worker, rpc, pwa and confirmed-host tests still pass alone; the core
serves 404 at `/` with no web root while `/healthz`, `/rpc` and `/stream` work; Fallow reports
no new dead code from the removal.

**Verification:** `just verify`; `nix build .#pyxis`. Deploying stops the phone's installed
player, so tell the user before the deploy.

### U51. History date ranges and paging

**Goal:** Keep `listen.history.list` unchanged on v4. Add `listen.journal.list` with
`from` (inclusive), `to` (exclusive), optional `kinds`, an opaque cursor and bounded page
size. Return newest first in `{events,nextCursor?}` with a tagged row per kind. This makes time travel answerable without downloading all
history.

**Dependencies:** U9

**Test scenarios:** range edges are inclusive and exclusive as documented; cursor stability under
concurrent appends; empty range; account fencing.

**Verification:** focused listen RPC tests with fixed dates (not wall-clock dates), contract drift.

### U52. Station-session and capture events

**Goal:** per D32, two new journal kinds. A `stationSession` records the station, its start and end,
and the hosting session. A `capture` records an album add with its entry context (station track,
search, or other) and is emitted by `library.album.add` when the caller supplies that context.
Both are append-only, merge like `trackPlayed`, and use the same tagged event model for
append and `listen.journal.list`. Track-only history stays unchanged. A token-authenticated
capture records no device identity. No location.

**Dependencies:** U9, U30, U51

**Test scenarios:** duplicate event ids; a station session left open by a crash; a capture
without context; offline replay through the worker outbox.

**Verification:** focused listen and library tests, worker replay tests, contract drift.

### U53. Account settings and source priority

**Goal:** per D32, `account.settings.get` and `account.settings.set` for behavioural settings, with
a revision. The first setting is a source priority order (a list of plugin ids). Candidate ranking
uses it to break ties between copies of equal quality, replacing the constant `source_priority`
of 0 (`media/candidates.rs`, `source_catalog.rs`). Local copies still win ties of equal quality.

**Dependencies:** U15, U19

**Test scenarios:** a tie is broken by the order; quality still beats priority; an unknown plugin id
is kept but ignored; revision conflict; account fencing.

**Verification:** focused media and RPC tests, contract drift.

### U54. Lean-back in the worker

**Goal:** per D35, the worker offers "resume for this device" (the device's own session with
queue, cursor and position, using the rule from the deleted `chooseLocalSession`: the sounding
session, else the most recently updated) and "takeover candidates" (other devices' active,
reachable sessions), with a helper that calls `session.handoff`. The host decides how to offer it.

**Dependencies:** U20, U55

**Test scenarios:** resume offline; no session for this device; candidates exclude retired and
unreachable sessions; handoff failure is surfaced, not swallowed.

**Verification:** focused worker tests.

### U55. Session retire and expiry

**Goal:** per D35, `session.retire` lets the owner or host retire a session. Retired sessions leave
`session.list`, even with `includeUnreachable`. Publish `session.retired` only on sockets
that opt in at hello; older subscribers use a full pull. The worker opts in and makes removal
win over delayed command acknowledgements. Renderer Stop uses ordinary topology preflight. The core
first sweeps one hour after startup, then hourly. It expires a device session when the host is
unreachable and `updatedAt` is strictly older than 30 days, regardless of transport or queue
contents. Output sessions and rows with a pending volume restore do not expire.

**Dependencies:** U5, U13

**Test scenarios:** retire by host, by owner, and by a stranger (refused); expiry boundary at 30 days
with a controlled clock; an output session never expires; retiring a playing session stops it first.

**Verification:** focused session tests, contract drift.

### U56. One-time cleanup on unzen

**Goal:** after U55 is deployed, back up `/var/lib/pyxis/data/db` and retire the stale sessions on
the live server (about 45, mostly "Reference browser"), keeping Sonos output sessions and any
session reachable at that moment. Record the before and after counts in `docs/operations/`.

**Dependencies:** U55 deployed

**Verification:** `session.list includeUnreachable` before and after; the backup path recorded.

## MCP support (D26–D31)

These units extend this rewrite. M13 builds core prerequisites; M14 builds the MCP server
in `clients/mcp`. The MCP server uses only documented public RPC, as an R10 third-party client.
Every core change is additive on `pyxis-rpc-v4` unless a unit says otherwise. Each unit runs
focused checks; the stage owner runs one `just verify` on the combined result.

### U40. `library.tracks.get`

**Goal:** a bounded read returns title, artist, album id, album title and duration for up to 200
core track ids, including station and search tracks registered as candidates. Unknown ids come
back as explicit misses. This closes the deferred "Track metadata by id" item.

**Dependencies:** U8, U10

**Test scenarios:** library track; registered station track; unknown id; another account's id
is a miss; the 200 limit is enforced.

**Verification:** focused library RPC tests, contract drift.

### U41. Album query and paging

**Goal:** `library.albums.query` filters albums by text (artist or title), artist, and a tag
expression (AND, OR, NOT), sorts by added, artist, title or last played, and pages with an opaque
cursor. `library.albums.list` stays. The tag-expression evaluator is shared with U43.

**Dependencies:** U8, U9, D28

**Test scenarios:** each sort; tag AND/OR/NOT and nesting; cursor stability across a concurrent
edit; empty result; invalid expression is `invalid`, not an empty page.

**Verification:** focused library tests including the expression evaluator, contract drift.

### U42. Release an output session on regroup

**Goal:** per D30, `output.group.set` no longer refuses a regroup that moves the caller's own
output session to another coordinator. The moved room's session is stopped, loses ownership of
the room and publishes a realtime update. Another account's session still refuses with
`groupBusy`.

**Dependencies:** U18, `35585ee`

**Test scenarios:** release of own session; other account still refused; rollback when the
plugin regroup fails; realtime event published once.

**Verification:** focused output tests against the Sonos plugin fixtures. No physical Sonos command
without the user present.

### U43. Shelves

**Goal:** per D28, `library.shelf.save` (create or replace by id), `library.shelf.remove`,
`library.shelves.list` and `library.shelf.albums.list` (paged, through U41). A shelf is a name, a
tag expression and a sort, owned by one account, with a revision. No offline worker sync in v1.

**Dependencies:** U41

**Test scenarios:** save, replace, remove; revision conflict; expression validation; listing
reflects later tag changes; account fencing.

**Verification:** focused library RPC tests, contract drift.

### U44. Core sleep timer

**Goal:** per D30 and D31, session commands `sleep.set` (an absolute time or N minutes, optional
fade seconds) and `sleep.cancel`, with the deadline in session state. The core fires output
sessions: fade steps volume down, stops, then restores the prior volume. For device sessions the
core sends a Stop directive at the deadline as a backstop. Deadlines survive a core restart.

**Dependencies:** U5, U13, U18

**Test scenarios:** fire on an output session with and without fade; cancel; replace; restart
with a pending deadline; deadline in the past is refused; backstop directive to a device host.

**Verification:** focused session tests with a controlled clock, contract drift.

### U45. Sleep timer helper in the worker

**Goal:** per D31 as narrowed by D34, the worker exposes the session's deadline and fade and a
helper that tells a host when to fade and stop, so a third-party host (Vela, Pyxamp) stops on
time while offline. The core's Stop directive stays the backstop. A later cancel or replaced
deadline wins. Document the host contract in `clients/app/src/worker/README.md` and
`docs/api/operations.md`.

**Browser execution boundary:** while the page is backgrounded the audio rendering clock can
apply a scheduled fade/cutoff without a JavaScript callback. A fully frozen page cannot pause
an HTML media element or write a worker receipt until it gets execution time; on wake the
host checks the absolute deadline before resuming playback and records Stop. When a browser
does not provide a running Web Audio graph, only media events, wall-clock timers and the
wake check are available; there is no offline system alarm API for a web client.

**Dependencies:** U44, U20. M13 landed before M15, so U45 also wires the helper into
`clients/player`; U50 deletes that wiring with the player.

**Test scenarios:** the helper fires offline; a cancel received before the deadline; a duplicate
Stop from the backstop is harmless; the fade schedule restores volume.

**Verification:** focused worker tests.

### U46. MCP server skeleton and deployment

**Goal:** `clients/mcp` on the TypeScript SDK v2, speaking only `2026-07-28`, stateless
Streamable HTTP on a configurable host and port. It implements `server/discover`, forwards the
client's Bearer Pyxis API token (D29), and calls Pyxis through the generated contract. It returns
Pyxis failures as MCP tool errors and exposes `system.status` as a tool. It is packaged as a flake
output and declared as a mountainous service app on unzen (loopback backend plus tsnet sidecar).

**Protocol clarification:** the published `2026-07-28` spec defines discovery, the mirrored
headers, `UnsupportedProtocolVersionError`, MRTR and `subscriptions/listen` as planned.
D29 is private Pyxis API-key authentication, not MCP's optional OAuth authorization profile
(which forbids passing an OAuth access token upstream). See `clients/mcp/README.md`.

**Dependencies:** D26, D29

**Test scenarios:** request without a token; revoked token; version mismatch returns
`UnsupportedProtocolVersionError`; `Mcp-Method` and `Mcp-Name` header mismatch; any request
succeeds with no prior call.

**Verification:** focused tests against a real in-process Pyxis core; `just verify`.

### U47. Playback, queue, session and Sonos tools

**Goal:** the round 1 and 2 picks for playback, queue, sessions and Sonos, including
"play this album", "play next", mute, the sleep timer (U44), takeover, rooms, room play and
volume, stop all, grouping (U42) and handoff. U47 owns every tool that starts playback,
including find and play, station play and starting a station from a track. Name resolution
follows D30. MRTR asks before destructive actions, takeover and ambiguous targets,
and proceeds when the client cannot answer
(D27). The queue read names every track through U40. There is no volume ceiling.

**Dependencies:** U40, U42, U44, U46

**Test scenarios:** each tool against a real core with the Sonos plugin fixtures; MRTR retry
with `inputResponses`; a client without MRTR proceeds; an ambiguous name picks the most recent
reachable match.

**Verification:** focused MCP tests, contract drift.

### U48. Library, search, station, history and organizer tools

**Goal:** library search, album detail, tags, albums by tag, recently added, paged listing,
artist view and artwork as image content. Writes: tags, album add, bookmarks, playlists and bulk
tags through MRTR. Search across sources, album search and an in-library flag. Stations: list
and capture the album of a station track. All playback starts belong to U47. History: recent,
by range, top, and neglected, computed in the MCP server. Organizer: snapshot, a tag plan with dry
run and apply, and shelves
(U43). "This is the wrong song" sets a match override. Nothing exposes fidelity upgrades.

**Dependencies:** U41, U43, U46

**Test scenarios:** a tag plan dry run equals what apply does; bulk tags go through MRTR;
stats against seeded history; search with zero plugins answers `noSources` honestly.

**Verification:** focused MCP tests.

### U49. Resources, subscriptions and prompts

**Goal:** resources for now playing, albums, tags, recent history, artwork, the library and
Sonos rooms, with deterministic ordering. Per the `2026-07-28` caching specification,
`ttlMs` and `cacheScope` belong on complete results (including `resources/read`), not on
resource descriptors. Use private scope for account data. `subscriptions/listen`
for now-playing changes, fed from Pyxis `/realtime`. Prompts: DJ and Rediscover. No Tasks
extension and no MCP Apps.

**Dependencies:** U46, U47, U48

**Test scenarios:** resource reads match the tools; a subscription receives one update per
session revision; the listen stream ends cleanly when the client disconnects.

**Verification:** focused MCP tests; deploy to unzen and drive Kids Desk from an agent with the
user present.

---

## YouTube Music reach (D36, D37)

M16 runs after M14 and before M10. All changes live in `plugins/ytmusic` unless a unit names a
contract change. Each unit adds fixture-replay tests; live calls only through read-only probes.

### U57. Canonical OLAK album ids

**Goal:** port Raziel's `mprebToOlak`: album search, album get and import resolve an `MPREb…`
browse id to its canonical `OLAK5uy_…` id through `microformat.urlCanonical` (or the header's
watch endpoint), so one album has one source id. A read-only check on unzen counts existing
albums that hold both forms; merging any found duplicates uses the existing matching override path
and is recorded in `docs/operations/`.

**Dependencies:** U16, U28

**Test scenarios:** an MPREb id resolves to OLAK; an OLAK id is unchanged; a missing canonical URL
keeps the requested id and logs it; search and get agree on the id.

**Verification:** focused plugin tests; the unzen duplicate count before and after.

### U58. Rate limiting and backoff

**Goal:** port Raziel's limiter: a token bucket shared by every request in the plugin process, and
exponential backoff with jitter on 429 and 5xx, bounded retries, then a retryable failure. Limits are
plugin config with defaults.

**Dependencies:** U17

**Test scenarios:** a burst is spread; 429 backs off and succeeds; retries exhaust into a retryable
error; concurrent callers share the bucket.

**Verification:** focused plugin tests with a controlled clock.

### U59. Playlist search

**Goal:** port Raziel's playlist filter token with a new parser, and add a `playlists` kind to
`source.search.run` (id, title, owner, track count, artwork). Sources that do not answer the kind
degrade under D19 and D22.

**Dependencies:** U28, U29

**Test scenarios:** the parser on fixtures; a source without the kind; limits per kind.

**Verification:** focused plugin and source RPC tests, contract drift.

### U60. Album, playlist and artist radio

**Goal:** new station seed kinds `album`, `playlist` and `artist`, declared in the manifest (D22).
Album and playlist seeds call the watch endpoint with the OLAK or playlist id in radio mode. An artist
seed reads the artist page for its radio reference (and shuffle reference when present) and follows
it. Batches reuse the existing watch-queue parser, continuations and D18 upload filtering.

**Prior art (2026-11-24 research, `docs/research/2026-11-24-ytmusic-prior-art.md`):** read artist
radio and shuffle ids from the artist header buttons. Never build `RDEM`/`RDAO` + channelId: ytmusicapi's
own example contradicts that. Send `params` `wAEB` for radio and the literal `wAEB8gECKAE%3D` for
shuffle. Accept both `nextRadioContinuationData` and `nextContinuationData`. Playlist and album browse
paging also needs the 2025 `continuationItemRenderer` POST-body form.

**Dependencies:** U30, U31, U57, U59

**Test scenarios:** each seed on fixtures; a continuation; an artist without a radio reference fails
honestly; an unsupported seed kind is refused by the SDK check.

**Verification:** focused plugin and station RPC tests, contract drift.

### U61. Related tracks and artist discography

**Goal:** two read-only catalog operations. Related tracks for a song come from the watch response's
related section. An artist discography lists the artist's albums and singles, never top songs, with
OLAK ids from U57. Neither adds anything to the library. MCP exposes both through its search and
artist tools.

**Dependencies:** U57, U28

**Test scenarios:** parsers on fixtures; an artist with only singles; a paged discography; related for
a track with no related section.

**Verification:** focused plugin and source RPC tests, contract drift.

### M16 scope additions (D38–D40)

These widen U57–U61; the base text above still holds where it does not conflict.

- **U57** also implements the 2025 `continuationItemRenderer` POST-body paging for playlists and
  albums, and parses both `playlistPanelVideoRenderer` shapes.
- **U58** also bootstraps `visitorData` (an empty `browse` → `responseContext.visitorData`), sends it
  as `X-Goog-Visitor-Id` and as `context.client.visitorData`, restores the full Firefox client and
  header set, and derives `clientVersion` from the UTC date. Retries honour `Retry-After`.
- **U59** also adds exact-match search (spelling correction off) and a source-neutral
  `source.search.suggest` operation.
- **U60** also adds playlist and album shuffle (`wAEB8gECKAE%3D`), sends `tunerSettingValue`, accepts
  both continuation keys, and returns the automix continuation as the next sealed cursor (D40). The
  plugin never chains batches itself.
- **U61** also returns album type (album, single, EP), adds source-neutral song details by id and
  credits, and uses `music/get_queue` for batch song details. U63 supplied the seal, not a playlist
  track-list RPC. U61 exposes U57’s playlist browse paging as `source.playlist.tracks` through the
  same read-only track registration and page boundary as related tracks.

### U62. Lyrics and artwork

**Goal:** a source-neutral `source.track.lyrics` operation returning one lyrics shape with optional
per-line timestamps (D40). The ytmusic plugin tries synced lyrics through an `ANDROID_MUSIC` context
and falls back to plain lyrics from the `MPLY` tab. Artwork URLs from Google image hosts are rewritten
to the largest size.

**Dependencies:** U61

**Test scenarios:** synced lyrics; plain fallback; no lyrics is an explicit miss, not an error; artwork
rewrite leaves non-Google URLs alone.

**Verification:** focused plugin and source RPC tests, contract drift.

### U63. Sealed stateless cursors (runs first in M16)

**Goal:** per D39, every paged source read (stations, search per kind, playlist tracks, discography,
related, suggestions) returns a core-issued cursor that seals the plugin's continuation together with
the account, plugin, query fingerprint and issue time. The core seals it with authenticated encryption,
using a key derived from `credentials.key`, and drops the in-memory `CursorStore` in `stations.rs`.
A cursor replayed for another account, plugin or query, or after its lifetime, is refused with the
existing `unknownStation` / `invalid` outcomes.

**Dependencies:** U30, D39

**Test scenarios:** a cursor survives a core restart; tampering is refused; a cross-account or
cross-query replay is refused; expiry; a multi-kilobyte plugin continuation round-trips.

**Verification:** focused station and source RPC tests, contract drift.

### U64. Stateless output stream tokens and leftover snapshots

**Goal:** per D39, Sonos stream tokens become sealed, track-bound tokens with an expiry, replacing the
process-local six-hour tokens, so a speaker keeps playing across a core restart. Remove any remaining
in-memory page snapshots found by a sweep. Group pages left with D25, but U41/U43 share an
in-memory album snapshot cache. Keep their immutable page values across edits by sealing the
compressed remaining albums in the cursor; refuse a query whose cursor exceeds the RPC body budget.

**Dependencies:** U18, U63

**Test scenarios:** a token survives a restart; a token for one track cannot fetch another; an expired
token is refused; no bearer reaches the speaker.

**Verification:** focused output and stream tests; a Kids Desk check with the user present.

## Federation (D41–D52)

Authority specification: `docs/architecture/federation-authority.md`. Stage 1 is M17;
stages 2–4 follow as their own milestones and must meet that document.

### U65. Baseline and authority specification

**Goal:** record the inherited `just verify` result at `484fac2` and specify, for every
collection, outbox kind, relevant RPC and file store, the writer, account key, replicated
fields, merge, deletion, conflict reading and recovery, with the partition limits and the
retirement readiness check.

**Verification:** document review; baseline log kept under `/tmp` on the worker host.

### U66. Federation core: identity, records, membership, domain interface

**Goal:** `services/pyxis/src/federation/` with configuration (opt-in), the durable node
key, the crash-safe state file, signed records with version vectors, membership
authorization by `since`/`until`, and the `Domain` trait.

**Test scenarios:** record signatures bind every field; equal-content independent heads
merge; covered versions are skipped; contiguous import is idempotent; equivocation is kept
as evidence; a removal concurrent with an admission wins; re-admission opens a new
interval; state survives a crash between write and rename.

### U67. Peers: iroh node, pairing, control socket, auto-claim guard

**Goal:** a background iroh endpoint that never blocks startup; invite, join, admit,
refuse and remove through the operator socket and `pyxis federation`; the auto-claim
marker; bounded rounds; live revocation.

**Test scenarios:** single use; expiry; wrong code; account without a principal refused;
claim refused for a bound account; federation off leaves no files and no endpoint.

### U68. Listen journal replication and real-process proof

**Goal:** the `listen` domain (export, validate, project, conflicts) and real-process tests.

**Test scenarios:** three cores pair over iroh with direct addresses; one listen accepted
on two peers counts once; the introducer stops and the others still sync after restarts;
a fourth pairs through a survivor; bidirectional replay; restart mid-sync on either side;
revocation (delayed removal against stale membership, forwarded writes, pending admission,
live stream); two isolated accounts with overlapping names and ids never leak; the
destroyed-disk limit with a readiness report.

### Federation stage 2: library and client sync (M18, D53–D59)

### U69. Album registers, identity, tombstones and the resolve hook

**Goal:** `Domain::resolve` and `Engine::resolve` (D53, its own commit first); the
`replica` basis capture (D54); the `library` domain with one register per album identity
(D55), add-wins tags and edit-wins removal (D56); `libraryRetired` tombstones and aliases.

**Test scenarios:** a peer edit that arrives between the local commit and the export
survives beside it; a peer's identical value stays a peer head; an own earlier edit is
folded; two cores add the same album offline and end with one album under the smaller id,
with aliased tracks still resolving; tags edited on both cores while apart converge with
no conflict; a removal concurrent with an edit keeps the album, lists the conflict, and a
resolve on either core removes it everywhere; a stale peer replaying everything cannot
undo a removal; an id held by another local account is refused, listed and never leaks.

**Verification:** `cargo test -p pyxis --lib` and `--test federation_library` on aka.

### U70. Playlists, bookmarks, shelves, settings and match overrides

**Goal:** every other account-shared row the authority table names as a register in the
`library` domain (D57), with the same basis capture as albums. Settings and overrides
share the library's replica lock.

**Test scenarios:** appends on both cores while apart keep a deliberate repeat and one
order on every core; a command replayed on the other core applies once; a bookmark added
while another core removes it stays; concurrent source priorities are one listed conflict
with one value on both cores until a resolve picks one.

**Verification:** `cargo test -p pyxis --lib`, `--test federation_library_rows`.

### U71. Public conflict read and resolve, listen conflict evidence

**Goal:** keep a refused client listen as evidence and replicate it (D58); a listen
resolve that never changes the count; `account.conflicts.list`,
`account.conflict.resolve` and `library.albums.snapshot` (D59).

**Test scenarios:** one core, federation off: a refused listen is kept, listed and
resolved, and the journal keeps one row with the chosen payload; two paired cores: a
client listen refused because a peer payload arrived first is listed through RPC on both
cores, resolved on the other core, and counted once everywhere; the stage-1 listen
conflict resolves through the control socket on both cores; the snapshot names a removed
album.

**Verification:** `--test conflict_rpc`, `--test federation_conflicts`, `--test
federation_sync`, `--test listen_rpc`, `just contract-check`.

### U72. Client worker: explicit tombstones and core retirement

**Goal:** the worker removes albums only on explicit tombstones and never compares
revisions across cores; a refused listen leaves the queue only on confirmed evidence;
device identity follows the account (`auth.device.continue`, `auth.device.revoke`); a
worker switches to a surviving core with every local fact and queued write intact (D59).
`database.ts` is split first (album rows, memory engine) in its own commit; 5fee8e9 (U75,
sessions) is carried so a rebind never settles a session command by absence.

**Test scenarios:** an omitted album stays and only a tombstone removes or merges one,
moving its pin and media; equal revision with other content applies, lower does not; a
core of another federated account changes nothing; a pre-snapshot core removes nothing; a
refused listen is dropped only when the core lists its payload; a rebind keeps albums,
pins, media and queued writes, accepts the survivor's lower revisions once, drains the
listen and leaves the session command queued; a device grant for another device is
refused; real cores: a device continues once and drains its listens exactly once, a
revoked device, a second continuation and another account's device are refused; the real
worker against two real cores switches after the first core is destroyed, drains L1 to L3
once (L2 already committed by the destroyed core) and keeps its album, pin and media.

**Verification:** `--test federation_devices`, `vitest run src` in `clients/app` (with
`target/debug/pyxis` built), `bun run typecheck`, `biome check .`.

### U72a. Survivor playback of provider tracks

**Goal:** a replicated track carries its upstream references (plugin id, external id; no
credential), captured from this core's plugin candidates at edit time and merged by
position. Projection registers a plugin candidate for every reference whose plugin is
installed on this core, through `Media::ensure_plugin_candidates`, also when the rows were
unchanged, so a plugin installed later plays them after the next projection. The ranking
is unchanged. A core without the plugin registers nothing and the track reports
`unavailable`.

**Test scenarios:** after the adding core is destroyed, a survivor with the same plugin
lists the track as playable and `/stream` serves its bytes; a survivor without it reports
`unavailable`; a restart (re-projection) leaves one candidate per reference.

**Verification:** `--test federation_playback`, `--test federation_library`, `--lib`.

### U72b. The PWA stream fence follows `rebindCore`

**Goal:** a rebind advances the service-worker stream epoch inside the same fenced
transaction as an account change and authorizes the survivor's credentials with its
origin, so online streaming works without a reload. `pwa/stream-fence.ts` holds the fence
logic the service worker runs; `client.ts` is split first (`stream-switch.ts`).

**Test scenarios:** at the page/service-worker seam with the real fence: after a rebind
the old credentials stop at the old epoch, the new ones hold the next epoch and the
survivor's origin, and a later settings write keeps the epoch; a fenced epoch never takes
an older authorization.

**Verification:** `vitest run src` in `clients/app`, `bun run typecheck`, `biome check .`.
### U73. Session ownership, read-only views, tombstones and fenced handoff

**Goal:** `Basis::OwnLatest` (its own commit first); the session book with host epochs,
tombstones, decisions, requests, views and write-ahead intents, finished by
`Sessions::recover` before serving (D60); the `sessions` domain with host-only authors;
peer views that no local path can act on (D61); target-pulled handoff with one release
per epoch and an idempotent accept (D62, D63); tombstone-first retirement and expiry
(D64); one host core per output target (D65); `pending` and `superseded` outcomes;
readiness counts unresolved sessions.

**Test scenarios:** another node's concurrent head survives an `OwnLatest` export and the
domain lists two claims; a view is never commanded, expired or removed by absence; only a
tombstone retires a view; double request, double release and double accept move nothing
twice; two targets at one epoch get one release and one refusal; a local handoff on the
host supersedes a waiting request; a host device that cannot be told to stop keeps its
queue; a crash after the durable release, after the durable accept, and between release
and accept each end with exactly one holder; late commands and a late sleep Stop from
the old host never revive the queue, and the sleep timer moves with it; a stale peer with
an old epoch is refused and its view never moves back; a release into a busy target waits
and is accepted once it is idle; a second core is refused a speaker a peer hosts, and two
hosts after a partition are a listed conflict.

**Verification:** `cargo test -p pyxis --lib` on aka.

### U74. Real-process session proof and the partition reproducer

**Goal:** `PYXIS_FEDERATION_PAUSE_FILE` (federation pauses without stopping the core) and
real-process tests over iroh for partition limit A and the handoff failure cases.

**Test scenarios:** a takeover from a host cut off by the pause file stays `pending` while
the other core creates and plays a local session, browses, adds and tags an album, and the
host keeps its queue; after the heal exactly one core holds it. Two cores take one session
during a partition: after the heal one wins and the other is answered `superseded`. A
target killed between release and accept accepts after restart. A stale peer rejoins with
an old host epoch and is refused.

**Verification:** `cargo test -p pyxis --test federation_sessions` on aka.

### U75. Client worker: removal only on an explicit retirement

**Goal:** `sync.ts` settles a session command as `Removed` only when the worker holds the
retirement marker; absence from a list or `unknownSession` defers that session's commands
with a visible reason, also during settlement recovery (D66).

**Test scenarios:** a list from a stale core that lacks a session keeps its queued
command; a resumed settlement against such a list keeps it; an explicit retirement
removes it; other sessions' commands still drain.

**Verification:** `bun test clients/app/src/worker` on aka.

### U75a. Ways forward from a host that is gone: cancel, continue, removal

**Goal:** `session.handoff.cancel` with a durable `cancel/<id>` record and a host that
returns a release made before it saw the cancel (D68); `session.continue` (a new local
session from a copy of a view, D68); `Domain::membership` and views settled only by
durable removal, with `hostRemoved` refusals and `session.hostRemoved` rejections of
queued host commands (D69); `session.peers.list` with each view's host state, and worker
takeover candidates that leave out views of unreachable or removed hosts. Contract
payloads in `rpc/contract_sessions.rs` (now `rpc/contract/peer_sessions.rs`); `contract.rs` gains only variants and tags.

**Test scenarios:** a cancel that reaches the host first is refused and nothing moves; a
release made before the cancel goes back into the source, once; a returned release into a
session that moved on stays listed; a cancel after the accept reports the target;
continuing copies queue, cursor and position into a new session and the host, back from a
partition, still owns its session with each id listed once; removal marks views, refuses
takeovers to and from the removed core, and survives later summaries; a removal that
reaches a stale peer late settles its view and its waiting takeover (real process); a
cancelled takeover during a partition never moves the queue (real process); queued host
commands wait for another core and are rejected once it is removed; takeover candidates
include another core's session only while its host answers.

**Verification:** `cargo test -p pyxis --lib`, `--test federation_sessions_settle`,
`bun run --cwd clients/app vitest run` on aka.

### U75b. Continue a stranded queue

**Goal:** a queue that a cancelled handoff returned into a session that had moved on is
usable through the same path as a view: `session.stranded.list` and
`session.stranded.continue` (payloads in `rpc/contract_sessions.rs`, now `rpc/contract/peer_sessions.rs`), and the worker's
`continueCandidates` lists it. The settlement and the new session are one durable book
write with a create intent (D68).

**Test scenarios:** a stranded queue continues into a new paused session hosted by the
calling device and settles; a repeat with the same continue id returns the same session;
another continue id is refused with the session the first made; a restart between the
settlement and the new session's creation finishes it once; the worker lists a held
queue as a continue candidate and continues it once. The conflicts listing drops a settled entry at once:
a cancel that settles a waiting release and a continue that settles a stranded queue both
leave `conflicts` without a restart (the listing projects listed keys again first).

**Verification:** `cargo test -p pyxis --lib`, `bun run --cwd clients/app vitest run` on aka.

## Federation media mirror (M20, D70–D79)

Authority: `docs/architecture/federation-authority.md`, "Media". Only files whose
provenance and permission allow it are copied; every copy is verifiable after its origin
is gone; playback reads only local state.

### U76. Provenance and replication permission

**Goal:** every media file and candidate states its provenance (`unknown`,
`operatorImport`, `providerDownload`, `providerStream`, `mirror`) and a replication
permission (`replicate`, `localOnly`). The policy lives in one function (D70, D79).
Rows from before D70 read as `unknown` and local only. A file that may have been
announced keeps a `released` row when its bytes go, so the mirror can sign that it is
gone. Mirror copies are published by a crash-safe, idempotent rename-then-row-then-
candidate order, are pinned, and stay outside the acquisition budget. An operator grant or
withdrawal is explicit per file.

**Test scenarios:** each provenance gets its policy permission; a legacy row reads as
unknown; plugin candidates are provider streams; grant and withdrawal; eviction keeps a
released row only for an announced file; a crash between rename and row is finished by a
retry; a copy that does not match its manifest is never published.

**Verification:** `tests/media_provenance.rs`, the media unit tests, and the existing media,
fidelity-upgrade, import, stream and playable-format tests.

### U77. Signed manifests, held evidence and media readiness

**Goal:** the `media` domain (D71, D72) exports manifests and held records for permitted
originals, withdrawals for taken-back grants, held and released records for copies; a
pure plan says what is offered, current, stale, forbidden, withdrawn, conflicting and
held; readiness gains `unreplicatedPermittedBytes` and `excludedOrUnavailableTracks`
(D76). Operator commands `pyxis federation media` and `media-permit`.

**Test scenarios:** exports per provenance and state, with no path in a value; canonical
validation; forbidden permission or provenance; stale and withdrawn versions; a withdrawal
by a non-origin; conflicting manifests; holders only while unreleased, current and a
member; retiring an origin whose only other copy is partial or released loses the track;
a mirror never counts itself; every unavailable reason; real processes announce only the
permitted file.

**Verification:** `federation::media` unit tests, `tests/federation_media.rs`, and the
stage-1 federation tests.

### U78. Verified transfers, resume, relay and playback agreement

**Goal:** the byte channel (D73), partial files and the mirror pass (D74): resume from a
partial after an interruption or a crash, check length, digest, membership and currency
before atomic publication, replace a copy only after its successor is published, release
copies of withdrawn versions (D77), and relay from any holder with the origin's proof while
the origin is gone. Playback sees only published copies (D75).

**Test scenarios:** offers judged against the origin's record (corrupt, re-signed, stale,
truncated length, wrong offset, refusal); a verified copy plays with byte ranges and relays
to a new core while its origin is gone; resume after a crash mid-transfer; a copy plays at
once while a better version never arrives, and is replaced after; a corrupt relay is
refused and the copy comes from the origin; colliding track ids in two accounts never
share bytes or ranges; a removed peer gets no bytes on a live or a fresh connection; an
origin is not ready while its only other copy is partial or released; a holder that has
not heard a removal still serves the removed peer (limit B).

**Verification:** `federation::media` unit tests; `tests/federation_media*.rs`, the stage-1
and library federation tests, and the media, stream and playable-format tests, on aka.

### U78a. Existing libraries copy without per-file grants

**Goal:** classify pre-D70 rows once on open from store evidence (D78), bulk grant and
withdrawal by provenance kind with a dry run, and readiness per provenance and permission.
The policy for `providerDownload` stays one arm of `default_replication` (Simon's open
question).

**Test scenarios:** a copy of a pre-D70 store with an operator import, a Soulseek download
with its job and an unknown row: each gets its kind, permission and evidence; candidates
restate it; two reopens change nothing; the original is untouched. A bulk grant lists its
changes in a dry run, applies them, and a bulk withdrawal marks them withdrawn.

**Verification:** `tests/media_provenance.rs`, `federation::media` unit tests on aka.

## Federation fault campaign (M21, D95–D102)

### U79. Seams for a deterministic simulation

**Goal:** time, randomness, ids and durable-write points through `crate::ambient` (D95);
the peer protocols over any stream through `federation::transport` (D96); a core's engine
opened, and an RPC answered, without the network (`Engine::open_core`,
`rpc::transport::answer`). No behaviour change.

**Verification:** the guard test in `ambient`, the lib tests and the federation
real-process suites on aka.

### U80. The campaign, its oracle and the defects it found

**Goal:** `federation::simulation` (D97): 3 to 5 real cores, two accounts with crossed
local names, a peer without the second account, seeded operations and faults, an oracle
checking safety after every step and convergence after the heal, shrinking and replay.
`just fedsim` runs N seeds on bounded threads; `just fedsim-replay` replays one. The
regression seeds and the shrunk reproducers run in `test-rust`. Defects found and fixed:
D98, D99, D100, D101, D102. Limit G documented, then closed by U81.

**Verification:** `just fedsim 0 10000 6` on aka; `cargo test -p pyxis --lib simulation`.

### U81. Per-start log lanes close limit G

**Goal:** every start of a core writes on a fresh lane of its own log (D120), so a core
restored from an older copy of its disk never writes at a position its peers hold with
other content, and every record of both starts replicates. Version vectors, summaries,
membership cuts, pairing and readiness work per lane; stores and membership values of
earlier builds read as lane zero.

**Test scenarios:** two starts from one disk copy never share a position and a peer holds
both records; a restored start's edit never supersedes what it forgot; a lane-zero record
keeps its JSON shape and signed bytes; a removal cuts the removed core's later lanes and
an admission authorizes the member's later lanes; a membership value from before lanes
reads as lane zero; a fork at one (author, lane, seq) is kept, listed and passed on by every member (D121). A start writes at once (D122): a restored host supersedes its two own summary heads with its next export. Two stores written by 1301830 open on this build, sync with each other and with a new core, and lose nothing (`a_store_from_before_lanes_opens_syncs_and_loses_nothing`, `tests/federation_upgrade.rs`, fixture `tests/fixtures/federation-store-1301830`). With real processes, a core restored from a copy of its running state directory, after a listen that reached one peer and a kill, keeps every record of both starts on every core (`a_restored_core_keeps_every_record_of_both_starts`, `tests/federation_restore.rs`; it times out on 1301830). The oracle's G allowance is gone, and the seed-589 plan
`restored_disk_hears_a_stale_member_first` passes without it (it fails on 1301830 once
the allowance is removed).

**Verification:** `cargo test -p pyxis --lib federation::` on aka; every
`tests/federation_*.rs` three times; the campaign over seeds 0–9999 and 30000–31999:
101 failing seeds against 107 on 4cc0ffd, G 0 against 21, `editSurvivesOrListed` 0
failing seeds against 5, `converged` 1 against 3.

**D142–D143 verification on aka (84457ded).** The four review tests failed on
2613389a and passed on this revision. Two more tests cover playback and publication
when the file is unreadable. Seeds 7698, 9640, 4324, 41397, 31367 and 31276 passed
`just fedsim-replay`. `just fedsim 50000 1000 5 fresh.json` reported 0 failures
in 1,000 seeds. Keep the generated report outside the lint inputs: the first run
of `just verify` flagged its missing final newline. The full rerun passed (exit 0).
The four old failures remain under Deferred to Follow-Up Work. Federation stays off
by default.

**D144 verification on aka (c10f15ae).** Before the fix, an unreadable original
with only an older version on its peer returned `ready: true` with zero blocked
bytes. The real-process test now names the preferred version as the sole blocker
and checks that its peer still wants it. All seven `review_` tests passed, as did
replays 7698, 9640, 4324, 41397, 31367 and 31276. `just fedsim 50000 1000 5 fresh.json`
reported zero failures. The full `just verify` returned exit 0.

### Later federation stages (not scheduled)

- **Library domain (stage 2).** Built in M18 (U69–U72).
- **Sessions domain (stage 3).** Built as M19 (U73–U75).
- **Media mirror (stage 4).** Built in M20 (U76–U78).
- **Client binding to core identity.** Built in U72 (D59).

## System-Wide Impact

- **Interaction graph:** The plugin host, session machine, and sync engine are the three
  hubs. A change to the plugin protocol touches the SDK and every plugin. A change to
  session state touches realtime, console, and the client worker.
- **Error propagation:** Plugin failures must degrade one capability, never the core (R4).
  Sync failures must never destroy local writes.
- **State lifecycle risks:** The client's queued offline writes are the only data that
  exists in one place. Losing them loses user work. Treat that queue as precious.
- **API surface parity:** Every operation must be reachable by a third-party client with a
  token, not only by the first-party app (R10).
- **Unchanged invariants:** `VISION.md` product principles carry forward. Principle 5 was
  amended on 2026-08-21 to separate library ownership (the service) from playback ownership
  (the device), and principles 6 through 9 were added for console mode, plugin sources,
  offline, and quiet fidelity upgrades. D25 supersedes the placement model; listening-history-is-truth,
  album-as-unit-of-art, and progressive disclosure are unchanged and binding.

---

## Risks & Mitigation

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Pandora fixtures must be re-recorded from scratch | Certain | Medium | Record early in U16, before writing replay tests. Fixtures stay gitignored |
| `soulseek-ts` is unmaintained or incomplete | Medium | Medium | Audit at the start of U19. The plugin boundary means replacing it touches one package |
| No-upload Soulseek yields a low hit rate | High | Low | Accepted by D10. Design for patience, not throughput. Never present it as reliable |
| Plugin protocol churn forces rewrites of every plugin | Medium | High | Version the handshake from U7. Refuse mismatches loudly rather than degrading |
| Offline conflict edge cases corrupt library state | Medium | High | Property tests in U21. Explicit conflict outcomes rather than silent last-writer-wins |
| The user cannot read the Rust core when it breaks | Certain | Medium | Accepted by D1. All expansion surface is TypeScript. Keep core logs structured and legible |
| Scope is large enough to stall before delivering value | Medium | High | Phase 0 through 2 produce a serving core with zero plugins. Each phase ends somewhere demonstrable |

---

## Open Questions

### Resolved During Planning

- Rust or TypeScript: both. Rust core, TypeScript plugins (D1).
- Client data plane ownership: in scope for this session (D16).
- Import: ephemeral external tool producing a re-acquisition manifest (D11).
- Console versus offline tension: device-hosted sessions resolve it (D3).
- Soulseek sharing: no uploads at all (D10).

### Deferred to Implementation

- Exact ProseQL collection shapes. Settle while writing U3 against the real crate API.
- Whether `session.list` needs pagination. Unknowable until device counts are real.
- Concrete matching thresholds in U10. Tune against a real fixture table, not by guessing.
- Whether the enricher capability class needs changes before a real enricher exists.
- Soulseek concurrency and retry budgets. Tune against observed peer behavior in U19.

---

## Sources & References

- v1 codebase: `git show legacy:<path>`, full history on the `legacy` branch
- Reference architecture: `~/code/sandbox/ossicle`, `~/code/sandbox/comics`
- Product principles: `VISION.md`
- Soulseek client candidate: `soulseek-ts` by jgchk
- v1 state directory inspected on 2026-08-21: `/var/lib/pyxis/pyxis/db/`
