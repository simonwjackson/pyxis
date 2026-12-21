/// The page/service-worker seam after `rebindCore` (D59): the page client moves the real
/// service-worker stream fence to the next epoch, the retired core's credentials stop at
/// once, and the surviving core's credentials stream without a page reload.
import { afterEach, describe, expect, test } from "vitest"
import { type StreamCachesLike, StreamFence } from "../pwa/stream-fence"
import { createWorkerClient, type WorkerRequest, type WorkerResponse } from "./client"
import type { WorkerDatabase } from "./contract"
import { createMemoryEngine, openWorkerDatabase } from "./database"

/// Cache Storage held in memory: bodies are kept as text and re-read per match.
function memoryCaches(): StreamCachesLike {
  const stores = new Map<string, Map<string, string>>()
  return {
    open: async (name) => {
      const store = stores.get(name) ?? new Map<string, string>()
      stores.set(name, store)
      return {
        match: async (url) => {
          const body = store.get(url)
          return body === undefined ? undefined : new Response(body)
        },
        put: async (url, response) => {
          store.set(url, await response.text())
        },
      }
    },
  }
}

/// The worker side of the channel, answering with a real worker database.
class InProcessWorker {
  private readonly listeners: ((event: { data: WorkerResponse }) => void)[] = []

  constructor(private readonly database: WorkerDatabase) {}

  postMessage(request: WorkerRequest): void {
    void this.answer(request).then(
      (value) => this.emit({ id: request.id, outcome: { status: "ready", value } }),
      (cause: unknown) =>
        this.emit({ id: request.id, outcome: { status: "failed", message: String(cause) } }),
    )
  }

  private answer(request: WorkerRequest): Promise<unknown> {
    switch (request._tag) {
      case "worker.settings.read":
        return this.database.settings()
      case "worker.settings.write":
        return this.database.writeSettings(request.payload)
      case "worker.core.rebind":
        return this.database.rebindCore(request.payload)
      default:
        return Promise.reject(new Error(`unexpected ${request._tag}`))
    }
  }

  private emit(response: WorkerResponse): void {
    for (const listener of this.listeners) listener({ data: response })
  }

  addEventListener(type: string, listener: (event: never) => void): void {
    if (type === "message")
      this.listeners.push(listener as (event: { data: WorkerResponse }) => void)
  }
}

const STATE_URL = "http://page.invalid/__pyxis/stream-auth/current"
const original = Object.getOwnPropertyDescriptor(globalThis.navigator, "serviceWorker")

/// Route the page's service-worker messages to the real fence logic.
function installServiceWorker(fence: StreamFence): void {
  Object.defineProperty(globalThis.navigator, "serviceWorker", {
    configurable: true,
    value: {
      controller: {
        postMessage(message: unknown, ports: MessagePort[]) {
          void fence.handle(message).then((reply) => ports[0]?.postMessage(reply))
        },
      },
    },
  })
}

afterEach(() => {
  if (original === undefined) Reflect.deleteProperty(globalThis.navigator, "serviceWorker")
  else Object.defineProperty(globalThis.navigator, "serviceWorker", original)
})

function streamUrl(account: string, device: string, epoch: number): string {
  return `http://page.invalid/stream/track-1?pyxisAccount=${account}&pyxisDevice=${device}&pyxisEpoch=${epoch}`
}

describe("the stream fence follows rebindCore", () => {
  test("old credentials stop and the survivor's stream without a reload", async () => {
    const fence = new StreamFence(memoryCaches(), STATE_URL)
    installServiceWorker(fence)
    const database = await openWorkerDatabase({
      engine: createMemoryEngine(),
      destination: async () => ({ albums: [], retired: [], federatedAccount: "shared" }),
    })
    const client = createWorkerClient(new InProcessWorker(database))

    const bound = await client.writeSettings({
      accountId: "local-a",
      accountName: "default",
      accountIsDefault: true,
      accountCreatedAt: "2026-01-01",
      deviceId: "phone",
      deviceName: "phone",
      bearerToken: "pyx_dev_a",
    })
    await database.writeSettings({ federatedAccount: "shared" })
    const first = bound.streamEpoch ?? 0
    // Playback on core A authorizes its stream credentials at the current epoch.
    await fence.handle({
      _tag: "pyxis.stream.authorize",
      token: "pyx_dev_a",
      accountId: "local-a",
      deviceId: "phone",
      streamEpoch: first,
    })
    expect(await fence.credentialsFor(streamUrl("local-a", "phone", first))).toMatchObject({
      token: "pyx_dev_a",
    })

    const rebound = await client.rebindCore({
      origin: "http://survivor.invalid",
      bearerToken: "pyx_dev_b",
      accountId: "local-b",
      accountName: "default",
      accountIsDefault: true,
      accountCreatedAt: "2026-01-01",
      deviceId: "phone",
      deviceName: "phone",
    })
    const next = rebound.streamEpoch ?? 0
    expect(next).toBeGreaterThan(first)
    expect((await database.settings()).streamEpoch).toBe(next)
    // The retired core's credentials are fenced off at once.
    expect(await fence.credentialsFor(streamUrl("local-a", "phone", first))).toBeUndefined()
    // The survivor's credentials hold the new epoch and name its origin.
    expect(await fence.credentialsFor(streamUrl("local-b", "phone", next))).toEqual({
      token: "pyx_dev_b",
      accountId: "local-b",
      deviceId: "phone",
      streamEpoch: next,
      origin: "http://survivor.invalid",
    })
    // An ordinary settings write on the same page keeps the fence where it is.
    expect((await client.writeSettings({ deviceName: "phone" })).streamEpoch).toBe(next)
  })

  test("a fenced epoch never accepts the old core's credentials again", async () => {
    const fence = new StreamFence(memoryCaches(), STATE_URL)
    await fence.handle({ _tag: "pyxis.stream.revoke", streamEpoch: 3, transactionId: "t" })
    expect(
      await fence.handle({
        _tag: "pyxis.stream.authorize",
        token: "old",
        accountId: "a",
        deviceId: "d",
        streamEpoch: 2,
      }),
    ).toEqual({ authorized: false })
    expect(await fence.handle({ _tag: "pyxis.stream.fence.read" })).toEqual({
      streamEpoch: 3,
      transactionId: "t",
    })
  })
})
