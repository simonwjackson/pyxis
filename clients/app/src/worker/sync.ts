/// Pull before push, keep network calls outside local storage locks, and hand every
/// local outcome to the database's settlement operation.
import type { RpcLibraryAlbum, RpcSession } from "../../../../contracts/generated/pyxis"
import { RpcError, type WorkerRpc } from "../rpc/client"
import type {
  WorkerDatabase,
  WorkerLibrarySnapshot,
  WorkerOutboxEntry,
  WorkerOutboxVerdict,
  WorkerSettlementAction,
  WorkerSettlementResult,
} from "./contract"
import { verifyBinding } from "./core-binding"
import { listenRejection, pullLibrary } from "./library-sync"
import { submitListens } from "./listen-sync"
import { hasRetiredSessionIntent, RETIRED_SESSION_INTENT_BLOCKER } from "./retired-session-intent"

type RemoteAlbums = Map<string, RpcLibraryAlbum>
type RemoteSessions = Map<string, RpcSession>

export interface SyncReport {
  readonly pulled: number
  readonly pushed: number
  readonly dropped: readonly { readonly id: string; readonly reason: string }[]
  /// Includes work queued during this pass and domains excluded by scoped sync.
  readonly deferred: number
  readonly offline: boolean
  readonly authRequired: boolean
  /// Pull or local settlement failure. Queued intent stays intact.
  readonly failure?: string
  readonly pageFallbackRequired?: boolean
  readonly albumPullFailed?: boolean
  readonly sessionPullFailed?: boolean
}

export type SyncScope = "all" | "sessions"

export async function sync(
  database: WorkerDatabase,
  rpc: WorkerRpc,
  scope: SyncScope = "all",
): Promise<SyncReport> {
  // Verify before even reserving a session list. Full sync reuses the proof (D131).
  const expected = (await database.settings()).federatedAccount
  let verified: WorkerLibrarySnapshot | undefined
  if (expected !== undefined) {
    try {
      verified = await pullLibrary(rpc)
      verifyBinding(expected, verified)
    } catch (cause) {
      const error = rpcFailure(cause)
      return {
        pulled: 0,
        pushed: 0,
        dropped: [],
        deferred: (await database.outbox()).length,
        offline: error.retryable,
        authRequired: error.auth,
        albumPullFailed: scope === "all",
        sessionPullFailed: true,
        ...(error.retryable || error.auth ? {} : { failure: error.message }),
      }
    }
  }
  const skippedAlbums: DomainPull<RemoteAlbums> = { count: 0, offline: false, authRequired: false }
  const [albums, sessions] = await Promise.all([
    scope === "all" ? pullAlbums(database, rpc, verified) : skippedAlbums,
    pullSessions(database, rpc),
  ])
  const failure = [albums.failure, sessions.failure]
    .filter((value): value is string => value !== undefined)
    .join("; ")
  if (albums.authRequired || sessions.authRequired) {
    return {
      pulled: albums.count + sessions.count,
      pushed: 0,

      dropped: [],
      deferred: (await database.outbox()).length,
      offline: albums.offline || sessions.offline,
      authRequired: true,
      albumPullFailed: scope === "all" && albums.remote === undefined,
      sessionPullFailed: sessions.remote === undefined,
      ...(failure.length === 0 ? {} : { failure }),
    }
  }
  const push = await drain(database, rpc, sessions.remote, scope)
  const combinedFailure = [failure, push.failure].filter((value) => value).join("; ")
  return {
    ...push,
    pulled: albums.count + sessions.count,
    offline: push.offline || albums.offline || sessions.offline,
    albumPullFailed: scope === "all" && albums.remote === undefined,
    sessionPullFailed: sessions.remote === undefined,
    ...(combinedFailure.length === 0 ? {} : { failure: combinedFailure }),
  }
}

interface DomainPull<T> {
  readonly count: number
  readonly offline: boolean
  readonly authRequired: boolean
  readonly failure?: string
  readonly remote?: T
}

async function pullAlbums(
  database: WorkerDatabase,
  rpc: WorkerRpc,
  verified?: WorkerLibrarySnapshot,
): Promise<DomainPull<RemoteAlbums>> {
  let snapshot: WorkerLibrarySnapshot
  try {
    snapshot = verified ?? (await pullLibrary(rpc))
  } catch (cause) {
    return pullFailure(cause)
  }
  return {
    count: await database.applyLibrarySnapshot(snapshot),
    offline: false,
    authRequired: false,
    remote: new Map(snapshot.albums.map((row) => [row.id, row])),
  }
}

async function pullSessions(
  database: WorkerDatabase,
  rpc: WorkerRpc,
): Promise<DomainPull<RemoteSessions>> {
  const fence = await database.beginSessionList()
  let remote: readonly RpcSession[]
  try {
    remote = await rpc.listSessions()
  } catch (cause) {
    return pullFailure(cause)
  }
  const count = await database.applyRemoteSessions(remote, fence, await peerViews(rpc, remote))
  // Do not drain pending commands against a list we discarded.
  if (count === "superseded") return { count: 0, offline: false, authRequired: false }
  return {
    count,
    offline: false,
    authRequired: false,
    remote: new Map(remote.map((row) => [row.id, row])),
  }
}

/// The listed sessions the core shows as views of other cores (D83). A core from before
/// stage 3 answers `request.unknownOperation` and hosts every session it lists. When the
/// views cannot be read, every listed session counts as hosted elsewhere for this pull, so
/// the pull removes no cached row.
async function peerViews(
  rpc: WorkerRpc,
  listed: readonly RpcSession[],
): Promise<ReadonlySet<string>> {
  if (rpc.listPeerSessions === undefined) return new Set()
  try {
    return new Set((await rpc.listPeerSessions()).map((view) => view.session.id))
  } catch (cause) {
    if (rpcFailure(cause).code === "request.unknownOperation") return new Set()
    return new Set(listed.map((session) => session.id))
  }
}

function pullFailure<T>(cause: unknown): DomainPull<T> {
  const error = rpcFailure(cause)
  return {
    count: 0,
    offline: error.retryable,
    authRequired: error.auth,
    ...(error.retryable || error.auth ? {} : { failure: error.message }),
  }
}

async function drain(
  database: WorkerDatabase,
  rpc: WorkerRpc,
  sessions: RemoteSessions | undefined,
  scope: SyncScope,
): Promise<Omit<SyncReport, "pulled">> {
  const entries = (await database.outbox()).filter(
    (entry) => scope === "all" || entry.kind === "session.command",
  )
  const dropped: { id: string; reason: string }[] = []
  // Unknown persisted commands must not disappear during a wire update. Keep them
  // durable and report the blocker without interpreting obsolete command shapes.
  const failures: string[] = entries.some(
    (entry) => entry.kind !== "session.command" && entry.kind !== "listen.append",
  )
    ? [
        "unsupported queued write retained; use its matching client/service to drain before updating",
      ]
    : []
  let pushed = 0
  let offline = false
  let authRequired = false
  const collect = (id: string, result: WorkerSettlementResult): void => {
    if (result.outcome === "pushed") pushed += 1
    if (result.outcome === "dropped") dropped.push({ id, reason: result.reason })

    if (result.outcome === "deferred") {
      if (result.reason === "auth") authRequired = true
      if (result.reason === "network") offline = true
      if (result.failure !== undefined) failures.push(result.failure)
    }
  }

  // Sessions whose commands wait for proof of retirement. Their later commands wait too,
  // in order; other sessions' commands still drain.
  const waiting = new Set<string>()
  for (const entry of entries) {
    if (entry.kind !== "session.command" || authRequired) continue
    if (waiting.has(entry.sessionId)) continue
    let result: WorkerSettlementResult
    if (hasRetiredSessionIntent(entry)) {
      result = { outcome: "deferred", reason: "storage", failure: RETIRED_SESSION_INTENT_BLOCKER }
    } else if (entry.settlement !== undefined) {
      result = await settle(database, entry.id, await resumeAction(database, entry, sessions))
    } else if (sessions !== undefined) {
      result = await pushSessionCommand(database, rpc, entry, sessions)
    } else continue
    collect(entry.id, result)
    if (result.outcome === "deferred" && WAITING.has(result.failure ?? "")) {
      waiting.add(entry.sessionId)
      continue
    }
    if (result.outcome === "deferred") break
  }

  const listens = entries.filter(
    (entry): entry is Extract<WorkerOutboxEntry, { kind: "listen.append" }> =>
      entry.kind === "listen.append",
  )
  const pending: typeof listens = []
  if (!authRequired) {
    for (const entry of listens) {
      if (entry.settlement === undefined) pending.push(entry)
      else collect(entry.id, await settle(database, entry.id, { _tag: "Resume" }))
    }
  }
  if (pending.length > 0 && !authRequired) {
    const submission = await submitListens(
      rpc,
      pending.map((entry) => ({ id: entry.id, event: entry.event })),
    )
    for (const id of submission.accepted) {
      collect(
        id,
        await settle(database, id, { _tag: "Settle", verdict: { _tag: "ListenAccepted" } }),
      )
    }
    const queued = new Map(pending.map((entry) => [entry.id, entry.event]))
    for (const rejection of submission.rejected) {
      const action = await listenRejection(rpc, queued.get(rejection.id), rejection)
      collect(rejection.id, await settle(database, rejection.id, action))
    }
    for (const id of submission.deferred) {
      collect(
        id,
        await settle(database, id, {
          _tag: "Defer",
          cause: submission.authRequired ? "auth" : "network",
          reason: submission.authRequired
            ? "credentials were refused"
            : "listen submission deferred",
        }),
      )
    }
  }
  return {
    pushed,
    dropped,
    offline,
    authRequired,
    deferred: (await database.outbox()).length,
    ...(failures.length === 0 ? {} : { failure: [...new Set(failures)].join("; ") }),
  }
}

async function pushSessionCommand(
  database: WorkerDatabase,
  rpc: WorkerRpc,
  entry: Extract<WorkerOutboxEntry, { kind: "session.command" }>,
  sessions: RemoteSessions,
): Promise<WorkerSettlementResult> {
  const remote = sessions.get(entry.sessionId)
  if (remote === undefined) return settleAbsent(database, entry)
  try {
    // Repair interrupted local receipts before removing their only replay evidence.
    const local = (await database.session(entry.sessionId)) ?? remote
    await database.queueSessionCommand(local, entry.command, entry.commandId)
  } catch (cause) {
    return settle(database, entry.id, { _tag: "Defer", cause: "storage", reason: message(cause) })
  }
  let updated: RpcSession | undefined
  try {
    updated = await rpc.runSessionCommand(entry.sessionId, entry.command, entry.commandId)
  } catch (cause) {
    // Another core hosts the session (a client rebound to this core). The command waits
    // for that core; only its removal from the account rejects it (`session.hostRemoved`).
    if (rpcFailure(cause).code === HOSTED_ELSEWHERE_CODE) {
      return settle(database, entry.id, {
        _tag: "Defer",
        cause: "storage",
        reason: HOSTED_ELSEWHERE,
      })
    }
    return settle(
      database,
      entry.id,
      rejectedOrDeferred(cause, { _tag: "Session", session: remote }),
    )
  }
  if (updated === undefined) return settleAbsent(database, entry)
  sessions.set(updated.id, updated)
  return settle(database, entry.id, {
    _tag: "Settle",
    verdict: { _tag: "SessionAccepted", session: updated },
  })
}

/// A resumed verdict finishes with the latest list only as context. A session missing
/// from that list is `Removed` only with a retirement marker; otherwise the recorded
/// verdict stands on its own.
async function resumeAction(
  database: WorkerDatabase,
  entry: WorkerOutboxEntry,
  sessions: RemoteSessions | undefined,
): Promise<WorkerSettlementAction> {
  if (entry.kind !== "session.command") return { _tag: "Resume" }
  let retired: boolean
  try {
    retired = await database.sessionRetired(entry.sessionId)
  } catch (cause) {
    return { _tag: "Defer", cause: "storage", reason: message(cause) }
  }
  if (retired) return { _tag: "Resume", latest: { _tag: "Removed" } }
  const session = sessions?.get(entry.sessionId)
  return session === undefined
    ? { _tag: "Resume" }
    : { _tag: "Resume", latest: { _tag: "Session", session } }
}

/// The core did not list or did not know the session. A stale core, or another core,
/// proves nothing (D66): only the explicit retirement marker settles it as `Removed`.
export const UNCONFIRMED_REMOVAL =
  "the core does not list this session and no retirement was received; its commands stay queued"

/// The core lists the session as hosted by another core of the account.
export const HOSTED_ELSEWHERE =
  "another core hosts this session; its commands stay queued until that core answers or is removed from the account"
const HOSTED_ELSEWHERE_CODE = "session.hostedElsewhere"
/// Deferrals that hold one session's commands while other sessions drain.
const WAITING = new Set([UNCONFIRMED_REMOVAL, HOSTED_ELSEWHERE])

async function settleAbsent(
  database: WorkerDatabase,
  entry: Extract<WorkerOutboxEntry, { kind: "session.command" }>,
): Promise<WorkerSettlementResult> {
  let retired: boolean
  try {
    retired = await database.sessionRetired(entry.sessionId)
  } catch (cause) {
    return settle(database, entry.id, { _tag: "Defer", cause: "storage", reason: message(cause) })
  }
  if (retired) return settle(database, entry.id, { _tag: "Settle", verdict: { _tag: "Removed" } })
  return settle(database, entry.id, {
    _tag: "Defer",
    cause: "storage",
    reason: UNCONFIRMED_REMOVAL,
  })
}

function rejectedOrDeferred(
  cause: unknown,
  restore?: Extract<WorkerOutboxVerdict, { _tag: "Rejected" }>["restore"],
): WorkerSettlementAction {
  const error = rpcFailure(cause)
  if (error.auth || error.retryable) {
    return { _tag: "Defer", cause: error.auth ? "auth" : "network", reason: error.message }
  }
  return {
    _tag: "Settle",
    verdict: {
      _tag: "Rejected",
      reason: error.message,
      ...(restore === undefined ? {} : { restore }),
    },
  }
}

function rpcFailure(cause: unknown): RpcError {
  return cause instanceof RpcError ? cause : new RpcError(String(cause), false)
}

function message(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause)
}

async function settle(
  database: WorkerDatabase,
  id: string,
  action: WorkerSettlementAction,
): Promise<WorkerSettlementResult> {
  try {
    return await database.settleOutbox(id, action)
  } catch (cause) {
    // The account fence can reject before entering settlement. It must not become a
    // server refusal or permit writes against the account that replaced the caller's.
    return { outcome: "deferred", reason: "storage", failure: message(cause) }
  }
}
