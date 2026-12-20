import { RPC_CONTRACT_ID } from "../../../../contracts/generated/pyxis"
/// RPC for the worker.
///
/// The worker cannot share the page's validators, so it re-checks every shape it consumes
/// by hand. That is not duplication for its own sake: this code runs against whatever the
/// network returns, including a captive portal's HTML login page, and it has to reject
/// that rather than store it as a library.

import type {
  ListenEventsAppendRequest,
  RpcConflict,
  RpcLibraryAlbum,
  RpcLibrarySnapshot,
  RpcPeerSession,
  RpcSession,
  RpcSessionCommand,
} from "../../../../contracts/generated/pyxis"

export type ListenEventInput = ListenEventsAppendRequest["events"][number]

export function listenEventId(input: ListenEventInput): string {
  return "kind" in input ? input.event.id : input.id
}

export class RpcError extends Error {
  constructor(
    message: string,
    /// Whether the caller should keep the write queued and try again later. Transport
    /// failures are retryable. A rejected payload never becomes valid by repeating it.
    readonly retryable: boolean,
    readonly code?: string,
    /// The credentials are the problem, not the request. Retrying changes nothing until
    /// they are fixed, but the write must survive: nobody loses their library edits
    /// because a token expired.
    readonly auth: boolean = false,
  ) {
    super(message)
    this.name = "RpcError"
  }
}

export interface WorkerRpc {
  listAlbums(): Promise<readonly RpcLibraryAlbum[]>
  /// Albums plus explicit tombstones (`library.albums.snapshot`). Throws an RpcError with
  /// code `request.unknownOperation` on a core that predates it.
  librarySnapshot?(): Promise<RpcLibrarySnapshot>
  /// Open conflicts of the account (`account.conflicts.list`).
  listConflicts?(): Promise<readonly RpcConflict[]>
  listSessions(): Promise<readonly RpcSession[]>
  /// Views of other cores' sessions (`session.peers.list`). Throws an RpcError with code
  /// `request.unknownOperation` on a core that predates it.
  listPeerSessions?(): Promise<readonly RpcPeerSession[]>
  runSessionCommand(
    sessionId: string,
    command: RpcSessionCommand,
    commandId: string,
  ): Promise<RpcSession | undefined>
  appendListen(
    events: readonly ListenEventInput[],
  ): Promise<{ accepted: number; duplicates: number }>
}

export interface WorkerRpcConfig {
  readonly origin?: string
  readonly token: string
  readonly fetch?: typeof fetch
  readonly timeoutMs?: number
}

/// One RPC round trip: POST the envelope, refuse what is not ours (HTTP errors, a
/// captive portal's page, a malformed envelope, a protocol rejection), return the envelope.
async function rpcCall(
  request: typeof fetch,
  origin: string,
  token: string,
  timeoutMs: number,
  body: unknown,
): Promise<Record<string, unknown>> {
  let response: Response
  const controller = new AbortController()
  const timeout = setTimeout(() => controller.abort(), timeoutMs)
  try {
    response = await request(`${origin}/rpc`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-pyxis-contract": RPC_CONTRACT_ID,
        authorization: `Bearer ${token}`,
      },
      body: JSON.stringify(body),
      signal: controller.signal,
    })
  } catch (cause) {
    throw new RpcError(
      controller.signal.aborted
        ? `network request timed out after ${timeoutMs}ms`
        : cause instanceof Error
          ? cause.message
          : "network request failed",
      true,
    )
  } finally {
    clearTimeout(timeout)
  }

  // A proxy or captive portal answers with a status and a body that is not ours.
  if (!response.ok) {
    // 408 and 429 are the intermediary asking for patience, not a verdict on the
    // request. Treating them as permanent would throw away queued writes whenever a
    // proxy rate-limits a reconnect, which is exactly when the queue is longest.
    const transient = response.status >= 500 || response.status === 408 || response.status === 429
    const auth = response.status === 401 || response.status === 403
    throw new RpcError(`server returned HTTP ${response.status}`, transient, undefined, auth)
  }

  let parsed: unknown
  try {
    parsed = await response.json()
  } catch {
    throw new RpcError("server response was not JSON", true)
  }
  if (!isRecord(parsed) || typeof parsed._tag !== "string" || !isRecord(parsed.outcome)) {
    throw new RpcError("server response was not an RPC envelope", true)
  }
  if (parsed._tag === "rpc.failure") {
    const failure = isRecord(parsed.outcome.value) ? parsed.outcome.value : {}
    const code = typeof failure.code === "string" ? failure.code : undefined
    throw new RpcError(
      typeof failure.message === "string" ? failure.message : "request was rejected",
      failure.retryable === true,
      code,
      code === "auth.invalidToken" || code === "auth.required",
    )
  }
  return parsed
}

/// The outcome of an envelope for `tag`, refused when the envelope answers another operation.
function outcomeOf(
  envelope: Record<string, unknown>,
  tag: string,
): { status: string; value: unknown } {
  if (envelope._tag !== tag) {
    throw new RpcError(`server answered '${String(envelope._tag)}' for '${tag}'`, true)
  }
  const outcome = envelope.outcome as Record<string, unknown>
  if (typeof outcome.status !== "string") {
    throw new RpcError("outcome carried no status", true)
  }
  return { status: outcome.status, value: outcome.value }
}

export function createWorkerRpc(config: WorkerRpcConfig): WorkerRpc {
  const request = config.fetch ?? globalThis.fetch
  const origin = config.origin ?? ""
  const timeoutMs = config.timeoutMs ?? 15_000

  const call = (body: unknown): Promise<Record<string, unknown>> =>
    rpcCall(request, origin, config.token, timeoutMs, body)

  return {
    async librarySnapshot() {
      const envelope = await call({ _tag: "library.albums.snapshot", payload: {} })
      const outcome = outcomeOf(envelope, "library.albums.snapshot")
      if (outcome.status !== "ready") throw failure(outcome, "library snapshot")
      const value = outcome.value
      if (!isRecord(value) || !Array.isArray(value.albums) || !Array.isArray(value.retired)) {
        throw new RpcError("library snapshot was not albums plus tombstones", true)
      }
      for (const row of value.retired) {
        if (!isRecord(row) || typeof row.id !== "string" || typeof row.kind !== "string") {
          throw new RpcError("library tombstone was missing its id or kind", true)
        }
      }
      return { ...(value as unknown as RpcLibrarySnapshot), albums: value.albums.map(album) }
    },

    async listConflicts() {
      const envelope = await call({ _tag: "account.conflicts.list", payload: {} })
      const outcome = outcomeOf(envelope, "account.conflicts.list")
      if (outcome.status !== "ready") throw failure(outcome, "conflict list")
      if (!Array.isArray(outcome.value)) throw new RpcError("conflict list was not an array", true)
      return outcome.value as RpcConflict[]
    },

    async listAlbums() {
      const envelope = await call({ _tag: "library.albums.list", payload: {} })
      const outcome = outcomeOf(envelope, "library.albums.list")
      if (outcome.status !== "ready") throw failure(outcome, "library album list")
      if (!Array.isArray(outcome.value)) {
        throw new RpcError("album list was not an array", true)
      }
      return outcome.value.map(album)
    },

    async listSessions() {
      const envelope = await call({
        _tag: "session.list",
        payload: { includeUnreachable: true },
      })
      const outcome = outcomeOf(envelope, "session.list")
      if (outcome.status !== "ready") throw failure(outcome, "session list")
      if (!Array.isArray(outcome.value)) {
        throw new RpcError("session list was not an array", true)
      }
      return outcome.value.map(session)
    },

    async listPeerSessions() {
      const envelope = await call({ _tag: "session.peers.list", payload: {} })
      const outcome = outcomeOf(envelope, "session.peers.list")
      if (outcome.status !== "ready") throw failure(outcome, "peer session list")
      if (!Array.isArray(outcome.value)) {
        throw new RpcError("peer session list was not an array", true)
      }
      return outcome.value.map((view) => {
        if (!isRecord(view) || typeof view.hostCore !== "string") {
          throw new RpcError("peer session was missing its host core", true)
        }
        return { ...(view as unknown as RpcPeerSession), session: session(view.session) }
      })
    },

    async runSessionCommand(sessionId, command, commandId) {
      const envelope = await call({
        _tag: "session.command.run",
        payload: { sessionId, commandId, command },
      })
      const outcome = outcomeOf(envelope, "session.command.run")
      // The core does not know the session. That is not proof of retirement (D66).
      if (outcome.status === "unknownSession") return undefined
      if (outcome.status !== "applied") throw failure(outcome, "session command")
      return session(outcome.value)
    },

    async appendListen(events) {
      const envelope = await call({
        _tag: "listen.events.append",
        payload: { events },
      })
      const outcome = outcomeOf(envelope, "listen.events.append")
      if (outcome.status !== "ready") throw failure(outcome, "listen append")
      if (!isRecord(outcome.value)) throw new RpcError("listen result was not an object", true)
      const { accepted, duplicates } = outcome.value
      if (
        typeof accepted !== "number" ||
        typeof duplicates !== "number" ||
        !Number.isInteger(accepted) ||
        !Number.isInteger(duplicates) ||
        accepted < 0 ||
        duplicates < 0 ||
        accepted + duplicates !== events.length
      ) {
        // The server did not prove which events landed. Retrying idempotently is safer than
        // deleting history based on an impossible acknowledgement.
        throw new RpcError("listen result counts did not account for the submitted batch", true)
      }
      return { accepted, duplicates }
    },
  }
}

function failure(outcome: { status: string; value: unknown }, what: string): RpcError {
  const value = isRecord(outcome.value) ? outcome.value : {}
  return new RpcError(
    typeof value.message === "string" ? value.message : `${what} was ${outcome.status}`,
    // Only the server may say a failure is worth repeating.
    value.retryable === true,
    typeof value.code === "string" ? value.code : outcome.status,
  )
}

/// Validate the fields sync actually depends on, and pass the rest through.
///
/// Checking every field would duplicate the contract and rot. Checking none would let a
/// wrong shape reach storage. These four are the ones merge rules read.
function album(value: unknown): RpcLibraryAlbum {
  if (
    !isRecord(value) ||
    typeof value.id !== "string" ||
    typeof value.revision !== "number" ||
    !Array.isArray(value.tags) ||
    !value.tags.every((tag) => typeof tag === "string")
  ) {
    throw new RpcError("album was missing its identity, tags, or revision", true)
  }
  return value as unknown as RpcLibraryAlbum
}

function session(value: unknown): RpcSession {
  if (
    !isRecord(value) ||
    typeof value.id !== "string" ||
    typeof value.name !== "string" ||
    typeof value.hostDeviceId !== "string" ||
    !Array.isArray(value.queue) ||
    !value.queue.every((trackId) => typeof trackId === "string") ||
    typeof value.transport !== "string" ||
    !["off", "all", "one"].includes(String(value.repeat)) ||
    typeof value.shuffle !== "boolean" ||
    (value.queueOrder !== undefined &&
      (!Array.isArray(value.queueOrder) ||
        value.queueOrder.length !== value.queue.length ||
        !value.queueOrder.every((id) => Number.isSafeInteger(id) && id >= 0 && id <= 0xffff_ffff) ||
        new Set(value.queueOrder).size !== value.queueOrder.length)) ||
    (value.shuffle && value.queueOrder === undefined) ||
    typeof value.positionMs !== "number" ||
    typeof value.volume !== "number" ||
    typeof value.reachable !== "boolean" ||
    typeof value.revision !== "number" ||
    typeof value.updatedAt !== "string"
  ) {
    throw new RpcError("session was missing its identity, queue, or revision", true)
  }
  return value as unknown as RpcSession
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}
