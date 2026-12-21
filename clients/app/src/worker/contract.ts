/// The worker boundary.
///
/// This file is the documented API a client UI builds against. Treat it as public: it must
/// stay free of view concerns, and it must not leak how storage happens underneath.
///
/// The split exists because offline correctness is a distributed-systems problem rather
/// than a design problem. Everything that has to be right whether or not the network is
/// there lives below this line. Everything above it renders.

import type {
  RpcLibraryAlbum,
  RpcSession,
  RpcSessionCommand,
} from "../../../../contracts/generated/pyxis"
import type { ListenEventInput } from "../rpc/client"

/// Bumped whenever the stored shape changes. An existing database at a lower version is
/// migrated in order. A database at a higher version belongs to a newer build, which this
/// one cannot understand, so it is reset rather than guessed at.
/// Keep optional binding fields at v9. The previous worker clears even unsent writes
/// when it sees a higher version, but ignores extra settings fields on a v9 reopen.
export const WORKER_SCHEMA_VERSION = 9

export const WORKER_DATABASE_NAME = "pyxis-worker"

/// One row, so the version is readable without decoding anything else.
export const SCHEMA_ROW_ID = "schema"

/// One row. A device has exactly one identity and one set of credentials.
export const SETTINGS_ROW_ID = "device"

export const SESSION_CHANGED_DURING_CONFIRMATION =
  "session changed while command was being confirmed"

export interface WorkerCommandReceipt {
  readonly id: string
  readonly sessionId: string
  readonly fingerprint: string
}

export interface WorkerSchemaRow {
  readonly id: string
  readonly version: number
}

/// Device-local state.
///
/// The bearer token lives here because a PWA has to survive a reload without asking the
/// person to pair again. It is device-local storage on a device they already unlocked, and
/// it is exactly as sensitive as the session it represents. It is never synced.
export type WorkerSyncNotice = {
  readonly id: string
  readonly kind: "dropped"
  readonly writeId: string
  readonly reason: string
}

export interface WorkerSettings {
  readonly id: string
  readonly deviceId?: string
  readonly accountId?: string
  readonly accountName?: string
  readonly accountIsDefault?: boolean
  readonly accountCreatedAt?: string
  readonly deviceName?: string
  readonly bearerToken?: string
  /// Opaque realtime cursor. Persisted so a reload resumes instead of refetching.
  readonly resumeToken?: string
  /// Opaque list reservation. Invalidated by a sessions event or a newer list.
  readonly sessionListToken?: string
  /// Durable user-visible outcomes. Bounded to the newest 100 notices.
  readonly syncNotices?: readonly WorkerSyncNotice[]
  /// Cross-tab sequence reserved before candidate re-resolution. Higher generations win
  /// publication when downloads overlap.
  readonly offlineResolutionGeneration?: number
  /// Monotonic account-switch fence shared with the service worker's stream credentials.
  readonly streamEpoch?: number
  /// The core this database syncs with by default, set by `rebindCore`. Unset: the page origin.
  readonly coreOrigin?: string
  /// The federated account the bound core serves (from `library.albums.snapshot`). A pull
  /// from a core that names another one is refused, so a switch never crosses accounts.
  readonly federatedAccount?: string
  /// Set by `rebindCore` until the first pull from the new core: its album revisions are
  /// not comparable with the old core's.
  readonly albumBaseline?: boolean
}

export type WorkerAlbum = RpcLibraryAlbum & { readonly id: string }

/// One successful album pull: every album the core holds and every id it retired.
export interface WorkerLibrarySnapshot {
  readonly albums: readonly WorkerAlbum[]
  readonly retired: readonly {
    readonly id: string
    readonly kind: string
    readonly successor?: string
  }[]
  readonly federatedAccount?: string
}

/// The grant of a surviving core of the same account (D59). `deviceId` is present for a
/// device grant (`auth.device.continue` keeps the old id) and absent for an API token.
export interface WorkerCoreGrant {
  readonly origin: string
  readonly bearerToken: string
  readonly accountId: string
  readonly accountName: string
  readonly accountIsDefault: boolean
  readonly accountCreatedAt: string
  readonly deviceId?: string
  readonly deviceName?: string
  /// Set by the page client: the stream fence epoch the switch moved to.
  readonly streamEpoch?: number
}
export type WorkerSession = RpcSession & { readonly id: string }

/// The core a cached session row was last listed by, and whether that core hosts it
/// (`session-listing.ts`). Private to the worker store.
export interface SessionListing {
  readonly core: string
  readonly hosted: boolean
}

/** Private to the worker store. Optimistic playback revisions cannot order core timer updates. */
export type StoredWorkerSession = WorkerSession & {
  readonly timerAuthority?: Pick<WorkerSession, "revision" | "sleepTimer">
  readonly listing?: SessionListing
}

export type WorkerSessionEventResult =
  | { readonly status: "retired" }
  | { readonly status: "applied"; readonly session: WorkerSession }
  | { readonly status: "queued"; readonly timerProjection?: WorkerSession }

export interface WorkerSessionCommandPreview {
  readonly session: WorkerSession
  /// True when this command ID was already durably accepted locally. A caller must not
  /// repeat renderer side effects for it.
  readonly replayed: boolean
}

export interface OfflinePin {
  readonly id: string
  readonly albumId: string
  readonly pinnedAt: number
  /// Durable cross-tab identity. Unpin then repin creates a new generation.
  readonly generation: number
  /// False is a durable tombstone so an unpin then repin cannot reuse an old generation.
  readonly pinned?: boolean
  readonly lastError?: string
}

/// One complete, byte-verified cached track. A row is published only after Cache Storage
/// contains the whole candidate response and its stream mapping.
export interface OfflineMedia {
  readonly id: string
  readonly trackId: string
  /// A shared track can be retained by several pinned albums.
  readonly albumIds: readonly string[]
  readonly candidateId: string
  readonly candidateUrl: string
  /// Cache containing candidateUrl. Missing means the legacy media cache.
  readonly cacheName?: string
  readonly bytes: number
  readonly contentType: string
  readonly cachedAt: number
  readonly resolutionGeneration?: number
  readonly openedAt?: number
}

export type OfflineAlbumState = "not-pinned" | "downloading" | "ready" | "failed"

export interface OfflineAlbumStatus {
  readonly albumId: string
  readonly state: OfflineAlbumState
  readonly totalTracks: number
  readonly readyTracks: number
  readonly bytes: number
  readonly error?: string
}

export interface OfflineOverview {
  readonly available: boolean
  readonly albums: readonly OfflineAlbumStatus[]
  readonly totalBytes: number
}

/// A write made locally that the server has not accepted yet.
///
/// Queued writes are the only data on a device that exists nowhere else, so they are the
/// one thing sync may never drop silently.
export type WorkerOutboxEntry = {
  /// Monotonic local ULID. Sorts in creation order and never trusts a public ID to do so.
  readonly id: string
  readonly createdAt: string
  readonly attempts: number
  readonly lastError?: string
  /// A server verdict saved before local projection, notice and dequeue. Resume it after
  /// partial persistence instead of reconstructing an outcome from changed server state.
  readonly settlement?: WorkerOutboxVerdict
} & (
  | {
      readonly kind: "listen.append"
      readonly event: ListenEventInput
    }
  | {
      readonly kind: "session.command"
      readonly sessionId: string
      /// Idempotency key sent to the core. Separate from the monotonic local queue key.
      readonly commandId: string
      readonly baseRevision: number
      /// Exact optimistic result written after this outbox entry. Lets recovery distinguish
      /// an applied command from an unrelated later revision when receipt creation was
      /// interrupted.
      readonly resultFingerprint?: string
      /// Timer visible to an ordinary Stop. A later timer is independent of that Stop.
      readonly clearedSleepTimerId?: string
      readonly command: RpcSessionCommand
    }
)

export type WorkerSettlementSnapshot =
  | { readonly _tag: "Session"; readonly session: WorkerSession }
  | { readonly _tag: "Removed" }

export type WorkerOutboxVerdict =
  | { readonly _tag: "SessionAccepted"; readonly session: WorkerSession }
  | { readonly _tag: "ListenAccepted" }
  | { readonly _tag: "Removed" }
  | {
      readonly _tag: "Rejected"
      readonly reason: string
      readonly restore?: Exclude<WorkerSettlementSnapshot, { _tag: "Removed" }>
    }

export type WorkerSettlementAction =
  | { readonly _tag: "Settle"; readonly verdict: WorkerOutboxVerdict }
  | { readonly _tag: "Resume"; readonly latest?: WorkerSettlementSnapshot }
  | {
      readonly _tag: "Defer"
      readonly reason: string
      readonly cause: "network" | "auth" | "storage"
    }

export type WorkerSettlementResult =
  | { readonly outcome: "pushed" | "absent" }
  | {
      readonly outcome: "dropped"
      readonly reason: string
      readonly notice: Extract<WorkerSyncNotice, { kind: "dropped" }>
    }
  | {
      readonly outcome: "deferred"
      readonly reason: "network" | "auth" | "storage"
      readonly failure?: string
    }

/// Why a freshly opened database has no data.
export type WorkerOpenReason =
  /// First run on this device.
  | "created"
  /// Existing data was readable and is intact.
  | "opened"
  /// Existing data was migrated forward from an older schema version.
  | "migrated"
  /// Existing data was unreadable or from a newer build, and was discarded. The caller
  /// must refetch everything rather than trusting what is here.
  | "reset"

export interface WorkerOpenReport {
  readonly reason: WorkerOpenReason
  readonly fromVersion?: number
  readonly version: number
  /// True when this store keeps nothing after the page closes. Set by environments with no
  /// worker or no IndexedDB, where the alternative would be refusing to run at all. A
  /// client must not promise offline support while this is true.
  readonly ephemeral?: boolean
}

/// What a UI may ask of local storage.
///
/// Every method resolves against local data and never touches the network. Sync is a
/// separate concern layered on top, so a component reading this can be certain it will not
/// block on a request.
export interface WorkerDatabase {
  readonly report: WorkerOpenReport
  settings(): Promise<WorkerSettings>
  writeSettings(patch: Omit<Partial<WorkerSettings>, "id">): Promise<WorkerSettings>
  albums(): Promise<readonly WorkerAlbum[]>
  album(id: string): Promise<WorkerAlbum | undefined>
  /// Apply one successful pull. An album the pull omits stays: only an explicit tombstone
  /// in `retired` removes it (D51). Returns the number of rows inserted, updated, or removed.
  applyRemoteAlbums(
    albums: readonly WorkerAlbum[],
    retired?: WorkerLibrarySnapshot["retired"],
  ): Promise<number>
  /// Apply a `library.albums.snapshot` pull under the federated-account fence.
  applyLibrarySnapshot(snapshot: WorkerLibrarySnapshot): Promise<number>
  /// Point this database at a surviving core of the same account. Keeps albums, pins,
  /// offline media, receipts and every queued write; refuses a device grant whose id
  /// differs from the device of a queued listen.
  rebindCore(grant: WorkerCoreGrant): Promise<WorkerSettings>
  /// Replace the whole local library. Used after a full refetch.
  replaceAlbums(albums: readonly WorkerAlbum[]): Promise<void>
  /// Insert or update one album, keeping the higher revision.
  putAlbum(album: WorkerAlbum): Promise<WorkerAlbum>
  /// Store a server verdict even when it rolls back optimistic local state.
  replaceAlbum(album: WorkerAlbum): Promise<WorkerAlbum>
  removeAlbum(id: string): Promise<boolean>
  sessions(): Promise<readonly WorkerSession[]>
  session(id: string): Promise<WorkerSession | undefined>
  /// Reserve before issuing session.list. Pass its token back under the refreshed lock.
  beginSessionList(): Promise<string>
  /// A superseded pull is not a basis for either cache updates or outbox replay.
  /// `hostedElsewhere`: the listed sessions the core shows as views of other cores. A row
  /// the list omits goes only when this core listed it before and hosts it (D83).
  applyRemoteSessions(
    sessions: readonly WorkerSession[],
    fence: string,
    hostedElsewhere?: ReadonlySet<string>,
  ): Promise<number | "superseded">
  /// Apply one realtime snapshot under the caller's account-fenced lock. Preserve queued
  /// host intent and newer local revisions; never remove unrelated sessions or read albums.
  /// A queued result did not apply the event: retain it and retry after synchronization
  /// before acknowledging its cursor. Otherwise a late acknowledgement could hide it.
  applyRemoteSession(session: WorkerSession): Promise<WorkerSessionEventResult>
  putSession(session: WorkerSession): Promise<WorkerSession>
  /// Store a server verdict even when it rolls back an optimistic local revision.
  /// Do not use this to settle a command acknowledgement. A bare replace can be interleaved
  /// between reading pending commands and writing, which hides a command that is still
  /// queued. Use `applySessionVerdict` instead.
  replaceSession(session: WorkerSession): Promise<WorkerSession>
  /// Apply a command verdict and replay still-queued commands for the same session in one
  /// account-fenced operation. Exclude the settled write without removing any outbox entry.
  /// Stop replaying at the first command the current state rejects, so one invalid later
  /// command cannot hide the earlier command that just succeeded.
  applySessionVerdict(session: WorkerSession, writeId: string): Promise<WorkerSession | undefined>
  /// Only a confirmed retirement may make a durable marker. List absence is eviction.
  applySessionRetirement(id: string): Promise<boolean>
  /// Whether a confirmed retirement marker exists: the only proof that a session is gone.
  sessionRetired(id: string): Promise<boolean>
  removeSession(id: string): Promise<boolean>
  offlinePins(): Promise<readonly OfflinePin[]>
  offlinePin(id: string): Promise<OfflinePin | undefined>
  putOfflinePin(pin: OfflinePin): Promise<OfflinePin>
  removeOfflinePin(id: string): Promise<boolean>
  offlineMedia(): Promise<readonly OfflineMedia[]>
  offlineMedium(trackId: string): Promise<OfflineMedia | undefined>
  putOfflineMedium(media: OfflineMedia): Promise<OfflineMedia>
  removeOfflineMedium(trackId: string): Promise<boolean>
  touchOfflineMedium(trackId: string, openedAt?: number): Promise<OfflineMedia | undefined>
  /// Validate against the latest local session and detect an idempotent replay before a
  /// host performs renderer side effects.
  previewSessionCommand(
    sessionId: string,
    command: RpcSessionCommand,
    commandId: string,
  ): Promise<WorkerSessionCommandPreview>
  /// Apply a session command immediately and preserve it for idempotent replay.
  queueSessionCommand(
    session: WorkerSession,
    command: RpcSessionCommand,
    commandId?: string,
    expectedRevision?: number,
  ): Promise<WorkerSession>
  /// Preserve one completed listen for idempotent replay.
  queueListen(event: ListenEventInput): Promise<void>
  /// Queued writes in creation order.
  outbox(): Promise<readonly WorkerOutboxEntry[]>
  enqueue(entry: WorkerOutboxEntry): Promise<WorkerOutboxEntry>
  /// Record a failed attempt so a poison entry becomes visible instead of retrying
  /// silently forever.
  recordAttempt(id: string, error: string): Promise<void>
  dequeue(id: string): Promise<boolean>
  /// Finish one write under the refreshed account lock. Save recovery evidence first,
  /// then projection and notice, and dequeue last. Storage uncertainty stays retryable.
  settleOutbox(id: string, action: WorkerSettlementAction): Promise<WorkerSettlementResult>
  close(): Promise<void>
}

/// The storage primitives the database is built from.
///
/// Narrow on purpose. A ProseQL engine satisfies it, and so does an in-memory fake, which
/// is what keeps the database's own logic testable without a browser.
export interface WorkerCollection<T extends { readonly id: string }> {
  findById(id: string): Promise<T | undefined>
  all(): Promise<readonly T[]>
  upsert(row: T): Promise<T>
  delete(id: string): Promise<boolean>
}

export interface WorkerCollections {
  readonly meta: WorkerCollection<WorkerSchemaRow>
  readonly settings: WorkerCollection<WorkerSettings>
  readonly albums: WorkerCollection<WorkerAlbum>
  readonly sessions: WorkerCollection<StoredWorkerSession>
  readonly retiredSessions: WorkerCollection<{ readonly id: string }>
  readonly offlinePins: WorkerCollection<OfflinePin>
  readonly offlineMedia: WorkerCollection<OfflineMedia>
  readonly commandReceipts: WorkerCollection<WorkerCommandReceipt>
  readonly outbox: WorkerCollection<WorkerOutboxEntry>
}

export interface WorkerEngine extends WorkerCollections {
  /// Group writes and acknowledge only after persistence completes. Files are not
  /// crash-atomic together; after failure, reopen and retry from the durable state.
  batch<T>(operation: (collections: WorkerCollections) => Promise<T>): Promise<T>
  close(): Promise<void>
}

/// Applied in ascending order to move a database from one version to the next.
export type WorkerMigration = (engine: WorkerEngine) => Promise<void>

/// Keyed by the version being migrated *to*.
export type WorkerMigrations = Readonly<Record<number, WorkerMigration>>

export const WORKER_MIGRATIONS: WorkerMigrations = {
  /// Version 2 added the outbox. A collection with no rows needs no data moved, so this
  /// step exists to say that explicitly. A missing entry would reset the database and
  /// throw away exactly the queued writes the outbox is for.
  2: async () => undefined,
  /// Version 3 persists the full account grant so a reload reuses its device token instead
  /// of claiming a new device. The new settings fields are optional, so old rows need no
  /// rewrite.
  3: async () => undefined,
  /// Version 4 adds device-hosted session snapshots and their offline command outbox.
  4: async () => undefined,
  /// Version 5 persists conflict and rejected-write notices across reloads.
  5: async () => undefined,
  /// Version 6 keeps directive IDs after their outbox entries drain.
  6: async () => undefined,
  /// Version 7 fingerprints optimistic session results. Existing outbox rows remain valid;
  /// their missing fingerprint is conservatively re-confirmed rather than guessed applied.
  7: async () => undefined,
  /// Version 8 adds pinned-album intent and complete offline-media records.
  8: async () => undefined,
  // Version 8 snapshots and pending outbox entries stay valid. Pre-release inline
  // markers did not distinguish a missing list row from confirmed retirement:
  // evict those ambiguous rows instead of promoting them to permanent markers.
  9: async (engine) => {
    for (const row of await engine.sessions.all())
      if ("retired" in row && row.retired === true) await engine.sessions.delete(row.id)
  },
}
