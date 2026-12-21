import {
  ACCOUNT_ID_HEADER,
  DEVICE_ID_HEADER,
  OFFLINE_MAP_CACHE,
  OFFLINE_MEDIA_CACHE,
  OFFLINE_STAGING_CACHE,
  readMapping,
  streamMappingUrl,
} from "../worker/offline-cache"
import { offlineStreamResponse } from "./offline-response"
import { isShellAsset, navigationShellResponse, SHELL_CACHE_PREFIX, shellCacheName } from "./shell"
import { type StreamCredentials, StreamFence } from "./stream-fence"

interface ExtendableEventLike extends Event {
  waitUntil(promise: Promise<unknown>): void
}

interface FetchEventLike extends ExtendableEventLike {
  readonly request: Request
  readonly clientId: string
  respondWith(response: Promise<Response> | Response): void
}

interface MessageEventLike extends ExtendableEventLike {
  readonly data: unknown
  readonly source: { readonly id?: string } | null
  readonly ports: readonly MessagePort[]
}

interface ServiceWorkerScopeLike {
  readonly location: Location
  readonly clients: { claim(): Promise<void> }
  skipWaiting(): Promise<void>
  addEventListener(
    type: "install" | "activate",
    listener: (event: ExtendableEventLike) => void,
  ): void
  addEventListener(type: "fetch", listener: (event: FetchEventLike) => void): void
  addEventListener(type: "message", listener: (event: MessageEventLike) => void): void
}

const worker = self as unknown as ServiceWorkerScopeLike
// Replaced in the built service-worker chunk by the Vite plugin. Binding the manifest to
// this source build prevents an old restarted worker from adopting a newer deployment's
// cache name and deleting the shell it actually installed.
const BUILT_ASSETS = JSON.parse("__PYXIS_ASSET_MANIFEST__") as readonly string[]
const SHELL_CACHE = shellCacheName(BUILT_ASSETS)
const SHELL_ASSETS = new Set(BUILT_ASSETS)
const STREAM_STATE_URL = new URL("/__pyxis/stream-auth/current", worker.location.origin).href
const streamFence = new StreamFence(
  {
    open: async (name) => {
      const cache = await caches.open(name)
      return {
        match: async (url) => (await cache.match(url)) ?? undefined,
        put: (url, response) => cache.put(url, response),
      }
    },
  },
  STREAM_STATE_URL,
)
let streamStateChain: Promise<void> = Promise.resolve()

async function install(): Promise<void> {
  const cache = await caches.open(SHELL_CACHE)
  await cache.addAll(BUILT_ASSETS)
  await worker.skipWaiting()
}

async function activate(): Promise<void> {
  for (const name of await caches.keys()) {
    if (name.startsWith(SHELL_CACHE_PREFIX) && name !== SHELL_CACHE) await caches.delete(name)
  }
  await worker.clients.claim()
}

async function cachedStream(request: Request): Promise<Response | undefined> {
  const [mapCache, mediaCache, stagingCache] = await Promise.all([
    caches.open(OFFLINE_MAP_CACHE),
    caches.open(OFFLINE_MEDIA_CACHE),
    caches.open(OFFLINE_STAGING_CACHE),
  ])
  return offlineStreamResponse(
    request,
    {
      match: async (key) => (await mapCache.match(key)) ?? undefined,
      put: async (key, response) => mapCache.put(key, response),
      delete: async (key) => mapCache.delete(key),
    },
    {
      match: async (key) => (await mediaCache.match(key)) ?? undefined,
      put: async (key, response) => mediaCache.put(key, response),
      delete: async (key) => mediaCache.delete(key),
    },
    {
      match: async (key) => (await stagingCache.match(key)) ?? undefined,
      put: async (key, response) => stagingCache.put(key, response),
      delete: async (key) => stagingCache.delete(key),
    },
  )
}

async function shellResponse(request: Request): Promise<Response> {
  // The update watcher explicitly asks for the deployed shell, not the cached one.
  if (request.cache === "no-store") return fetch(request)
  const url = new URL(request.url)
  if (request.mode === "navigate") {
    return navigationShellResponse(
      (signal) => fetch(request, { signal }),
      async () => {
        const cache = await caches.open(SHELL_CACHE)
        return (await cache.match("/")) ?? (await cache.match("/index.html")) ?? undefined
      },
    )
  }
  if (isShellAsset(url.pathname, SHELL_ASSETS)) {
    try {
      const cached = await (await caches.open(SHELL_CACHE)).match(request)
      if (cached !== undefined) return cached
    } catch {
      // An online page must keep working when only Cache Storage is unavailable.
    }
  }
  return fetch(request)
}

function streamRequest(
  request: Request,
  credentials: StreamCredentials,
  includeAuthorization: boolean,
): Request {
  const headers = new Headers(request.headers)
  headers.set(ACCOUNT_ID_HEADER, credentials.accountId)
  headers.set(DEVICE_ID_HEADER, credentials.deviceId)
  if (includeAuthorization) headers.set("authorization", `Bearer ${credentials.token}`)
  // Media-element requests are no-cors guarded. Construct a fresh request so Authorization
  // and cache identity headers are legal and the original Range survives. After a rebind
  // (D59) the network request goes to the surviving core named by the credentials.
  const url = new URL(request.url)
  const target =
    includeAuthorization && credentials.origin !== undefined
      ? new URL(url.pathname + url.search, credentials.origin)
      : url
  const sameOrigin = target.origin === worker.location.origin
  return new Request(target.href, {
    method: "GET",
    headers,
    mode: sameOrigin ? "same-origin" : "cors",
    credentials: sameOrigin ? "same-origin" : "omit",
    redirect: "follow",
  })
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null
}

worker.addEventListener("install", (event) => event.waitUntil(install()))
worker.addEventListener("activate", (event) => event.waitUntil(activate()))
worker.addEventListener("message", (event) => {
  const operation = streamStateChain.then(async () => {
    const message = event.data
    // Only a window client may move the fence.
    let reply: Record<string, unknown> =
      event.source?.id === undefined ? { authorized: false } : await streamFence.handle(message)
    if (
      reply.authorized === true &&
      isRecord(message) &&
      typeof message.trackId === "string" &&
      typeof message.accountId === "string" &&
      typeof message.deviceId === "string"
    ) {
      try {
        const mapping = await readMapping(
          (await (
            await caches.open(OFFLINE_MAP_CACHE)
          ).match(
            streamMappingUrl(
              worker.location.origin,
              message.accountId,
              message.deviceId,
              message.trackId,
            ),
          )) ?? undefined,
        )
        if (mapping !== undefined) reply = { authorized: true, ...mapping }
      } catch {
        // Online streaming still works without an offline candidate lease.
      }
    }
    event.ports[0]?.postMessage(reply)
  })
  streamStateChain = operation.catch(() => undefined)
  event.waitUntil(operation)
})
worker.addEventListener("fetch", (event) => {
  if (event.request.method !== "GET") return
  const url = new URL(event.request.url)
  if (url.origin !== worker.location.origin) return
  if (
    url.pathname.startsWith("/stream/") &&
    !event.request.headers.has("x-pyxis-offline-refresh")
  ) {
    event.respondWith(
      (async () => {
        const credentials = await streamFence.credentialsFor(event.request.url)
        const cacheRequest =
          credentials === undefined
            ? event.request
            : streamRequest(event.request, credentials, false)
        const networkRequest =
          credentials === undefined
            ? event.request
            : streamRequest(event.request, credentials, true)
        const cached =
          credentials === undefined
            ? undefined
            : await cachedStream(cacheRequest).catch(() => undefined)
        if (cached !== undefined) return cached
        if (url.searchParams.has("pyxisCandidate")) {
          // A leased playback URL must never splice a newly resolved encoding into later
          // range requests. The audio element reports the failure and the host corrects
          // public transport state to Paused.
          return new Response("leased offline candidate is unavailable", { status: 503 })
        }
        return fetch(networkRequest)
      })(),
    )
    return
  }
  event.respondWith(shellResponse(event.request))
})
