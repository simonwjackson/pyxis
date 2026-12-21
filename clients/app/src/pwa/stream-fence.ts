/// The service worker's stream credential fence, independent of the worker global so the
/// page/service-worker seam can be tested with the real logic.
///
/// The fence is a monotonic epoch. A page that switches account, or rebinds to a
/// surviving core (D59), first revokes the current epoch, then authorizes credentials at
/// the next one. A `/stream` request names its account, device and epoch; only the
/// credentials authorized at the current epoch serve it. `origin` is the core those
/// credentials belong to: after a rebind the stream bytes come from the surviving core,
/// not from the origin that served the page.

import { STREAM_AUTH_CACHE, STREAM_FENCE_CACHE } from "../worker/offline-cache"

export interface StreamCacheLike {
  match(url: string): Promise<Response | undefined>
  put(url: string, response: Response): Promise<void>
}

export interface StreamCachesLike {
  open(name: string): Promise<StreamCacheLike>
}

export interface StreamCredentials {
  readonly token: string
  readonly accountId: string
  readonly deviceId: string
  readonly streamEpoch: number
  /// The core that serves this account's streams. Absent: the page origin.
  readonly origin?: string
}

interface StreamState {
  readonly streamEpoch: number
  readonly transactionId?: string
  readonly token?: string
  readonly accountId?: string
  readonly deviceId?: string
  readonly origin?: string
}

export type StreamReply = Record<string, unknown>

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

async function decode(response: Response | undefined): Promise<StreamState | undefined> {
  if (response === undefined) return undefined
  const value: unknown = await response.json()
  if (!isRecord(value) || !Number.isSafeInteger(value.streamEpoch)) {
    throw new Error("stream credential state is corrupt")
  }
  const text = (key: string) => (typeof value[key] === "string" ? { [key]: value[key] } : {})
  return {
    streamEpoch: Number(value.streamEpoch),
    ...text("transactionId"),
    ...text("token"),
    ...text("accountId"),
    ...text("deviceId"),
    ...text("origin"),
  } as StreamState
}

export class StreamFence {
  private state: StreamState | undefined

  constructor(
    private readonly caches: StreamCachesLike,
    private readonly stateUrl: string,
  ) {}

  private async load(): Promise<StreamState> {
    if (this.state !== undefined) return this.state
    const [fenceCache, authCache] = await Promise.all([
      this.caches.open(STREAM_FENCE_CACHE),
      this.caches.open(STREAM_AUTH_CACHE),
    ])
    const [fence, authorized] = await Promise.all([
      decode(await fenceCache.match(this.stateUrl)),
      decode(await authCache.match(this.stateUrl)),
    ])
    if (fence === undefined && authorized === undefined) {
      this.state = { streamEpoch: 0 }
    } else if (fence === undefined) {
      throw new Error("stream credential fence is missing")
    } else if (authorized !== undefined && authorized.streamEpoch === fence.streamEpoch) {
      this.state = authorized
    } else {
      this.state = fence
    }
    return this.state
  }

  private async save(state: StreamState): Promise<void> {
    const response = (value: StreamState) =>
      new Response(JSON.stringify(value), { headers: { "content-type": "application/json" } })
    const fence = {
      streamEpoch: state.streamEpoch,
      ...(state.transactionId === undefined ? {} : { transactionId: state.transactionId }),
    }
    await (await this.caches.open(STREAM_FENCE_CACHE)).put(this.stateUrl, response(fence))
    // Fence in memory as soon as the authoritative write lands. If the credential-cache
    // write fails, old credentials must not remain usable in this live worker.
    this.state = fence
    await (await this.caches.open(STREAM_AUTH_CACHE)).put(this.stateUrl, response(state))
    this.state = state
  }

  /// Credentials for a `/stream` URL that names the current account, device and epoch.
  async credentialsFor(requestUrl: string): Promise<StreamCredentials | undefined> {
    const url = new URL(requestUrl)
    const accountId = url.searchParams.get("pyxisAccount")
    const deviceId = url.searchParams.get("pyxisDevice")
    const streamEpoch = Number(url.searchParams.get("pyxisEpoch"))
    if (accountId === null || deviceId === null || !Number.isSafeInteger(streamEpoch)) {
      return undefined
    }
    const state = await this.load()
    if (
      state.streamEpoch !== streamEpoch ||
      state.token === undefined ||
      state.accountId !== accountId ||
      state.deviceId !== deviceId
    ) {
      return undefined
    }
    return {
      token: state.token,
      accountId,
      deviceId,
      streamEpoch,
      ...(state.origin === undefined ? {} : { origin: state.origin }),
    }
  }

  /// One page message. Unknown or malformed messages get `{ authorized: false }`.
  async handle(message: unknown): Promise<StreamReply> {
    if (!isRecord(message)) return { authorized: false }
    try {
      switch (message._tag) {
        case "pyxis.stream.fence.read":
          return this.read()
        case "pyxis.stream.revoke":
          return await this.revoke(message)
        case "pyxis.stream.rollback":
          return await this.rollback(message)
        case "pyxis.stream.authorize":
          return await this.authorize(message)
      }
    } catch {
      // Fail closed: the page refuses to guess, keeps its fallback, or reports the error.
    }
    return { authorized: false }
  }

  private async read(): Promise<StreamReply> {
    const current = await this.load()
    return {
      streamEpoch: current.streamEpoch,
      ...(current.transactionId === undefined ? {} : { transactionId: current.transactionId }),
    }
  }

  private async revoke(message: Record<string, unknown>): Promise<StreamReply> {
    if (!Number.isSafeInteger(message.streamEpoch) || typeof message.transactionId !== "string") {
      return { authorized: false }
    }
    const current = await this.load()
    const streamEpoch = Number(message.streamEpoch)
    if (streamEpoch > current.streamEpoch) {
      await this.save({ streamEpoch, transactionId: message.transactionId })
      return { revoked: true }
    }
    if (streamEpoch === current.streamEpoch && current.transactionId === message.transactionId) {
      return { revoked: true }
    }
    return { authorized: false }
  }

  private async rollback(message: Record<string, unknown>): Promise<StreamReply> {
    if (
      !Number.isSafeInteger(message.fromEpoch) ||
      !Number.isSafeInteger(message.streamEpoch) ||
      typeof message.transactionId !== "string" ||
      typeof message.token !== "string" ||
      typeof message.accountId !== "string" ||
      typeof message.deviceId !== "string"
    ) {
      return { authorized: false }
    }
    const current = await this.load()
    if (
      current.streamEpoch !== Number(message.fromEpoch) ||
      current.transactionId !== message.transactionId
    ) {
      return { authorized: false }
    }
    await this.save({
      streamEpoch: Number(message.streamEpoch),
      token: message.token,
      accountId: message.accountId,
      deviceId: message.deviceId,
      ...(typeof message.origin === "string" ? { origin: message.origin } : {}),
    })
    return { rolledBack: true }
  }

  private async authorize(message: Record<string, unknown>): Promise<StreamReply> {
    if (
      typeof message.token !== "string" ||
      typeof message.accountId !== "string" ||
      typeof message.deviceId !== "string" ||
      !Number.isSafeInteger(message.streamEpoch)
    ) {
      return { authorized: false }
    }
    const current = await this.load()
    const streamEpoch = Number(message.streamEpoch)
    if (streamEpoch < current.streamEpoch) return { authorized: false }
    await this.save({
      streamEpoch,
      token: message.token,
      accountId: message.accountId,
      deviceId: message.deviceId,
      ...(typeof message.origin === "string" ? { origin: message.origin } : {}),
    })
    return { authorized: true }
  }
}
