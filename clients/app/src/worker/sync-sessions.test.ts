/// Session-scoped synchronization: pulls, outbox drains and retirement against a session
/// feed. The other sync tests are in `sync.test.ts`.

import { Option } from "effect"
import { describe, expect, expectTypeOf, test, vi } from "vitest"
import { RpcRealtimeTopic, RpcTransport } from "../../../../contracts/generated/pyxis"
import { RpcError, type WorkerRpc } from "../rpc/client"
import type { StoredWorkerSession, WorkerOutboxEntry } from "./contract"
import { createMemoryEngine, openWorkerDatabase } from "./database"
import { type WorkerSessionFeed, workerSessionFeed } from "./session-feed"
import { applySessionCommand } from "./session-local"
import { SessionRows } from "./session-rows"
import { sync } from "./sync"
import { database, hostedSession, listenWrite, server, sessionWrite } from "./testing/sync-fixtures"

describe("session-scoped synchronization", () => {
  test.each(["offline", "auth", "malformed"])(
    "a failed %s pull preserves commands without pushing blind",
    async (failure) => {
      const database = await openWorkerDatabase({ engine: createMemoryEngine() })
      const original = await database.putSession(hostedSession())
      await database.queueSessionCommand(
        original,
        { _tag: "queue.add", payload: { trackIds: ["track-1"] } },
        "command-1",
      )
      const before = await database.outbox()
      const listAlbums = vi.fn(async () => [])
      const runSessionCommand = vi.fn(async () => original)
      const rpc: WorkerRpc = {
        listAlbums,
        listSessions: async () => {
          throw new RpcError(failure, failure === "offline", undefined, failure === "auth")
        },
        runSessionCommand,
        appendListen: async () => ({ accepted: 0, duplicates: 0 }),
      }
      const report = await sync(database, rpc, "sessions")
      expect(listAlbums).not.toHaveBeenCalled()
      expect(runSessionCommand).not.toHaveBeenCalled()
      expect(await database.outbox()).toEqual(before)
      expect(report).toMatchObject({
        deferred: 1,
        sessionPullFailed: true,
        offline: failure === "offline",
        authRequired: failure === "auth",
      })
    },
  )
})

test("retired current-v2 shuffle outbox intent survives sync without network replay or dequeue", async () => {
  const pending: WorkerOutboxEntry = JSON.parse(
    JSON.stringify({
      ...sessionWrite("old-shuffle", { _tag: "transport.play", payload: {} }),
      command: { _tag: "queue.shuffle", payload: {} },
    }),
  )
  const initial = hostedSession({ queue: ["a", "b"], cursor: 0, currentTrackId: "a" })
  const store = await database([pending], [], [initial])
  let calls = 0
  const rpc: WorkerRpc = {
    listAlbums: async () => [],
    listSessions: async () => [initial],
    runSessionCommand: async () => {
      calls += 1
      return initial
    },
    appendListen: async () => ({ accepted: 0, duplicates: 0 }),
  }
  const result = await sync(store, rpc)
  expect(result.deferred).toBe(1)
  expect(result.dropped).toEqual([])
  expect(result.failure).toContain("matching v2 client and service")
  expect(calls).toBe(0)
  expect(await store.outbox()).toEqual([pending])
})

test("offline mode replay retains the confirmed occurrence order and restores the original queue", async () => {
  let remote = hostedSession({
    queue: ["a", "b", "a", "c", "d"],
    cursor: 2,
    currentTrackId: "a",
    positionMs: 42000,
  })
  const store = await database([], [], [remote])
  const local = await store.queueSessionCommand(
    remote,
    { _tag: "shuffle.set", payload: { enabled: true } },
    "shuffle-1",
  )
  const rpc: WorkerRpc = {
    listAlbums: async () => [],
    listSessions: async () => [remote],
    runSessionCommand: async (_id, command) => {
      remote = applySessionCommand(remote, command)
      return remote
    },
    appendListen: async () => ({ accepted: 0, duplicates: 0 }),
  }
  await sync(store, rpc)
  expect(remote.queue).toEqual(local.queue)
  expect(remote.queueOrder).toEqual(local.queueOrder)
  expect(await store.outbox()).toEqual([])
  await store.queueSessionCommand(
    remote,
    { _tag: "shuffle.set", payload: { enabled: false } },
    "shuffle-2",
  )
  await sync(store, rpc)
  expect(remote).toMatchObject({
    queue: ["a", "b", "a", "c", "d"],
    cursor: 2,
    positionMs: 42000,
    shuffle: false,
  })
})

describe("retirement wins over the confirming stop acknowledgement", () => {
  test.each(["event first", "ack first"])("%s, including after disconnect", async (order) => {
    const db = await database([])
    const initial = hostedSession({ transport: RpcTransport.Playing, queue: ["song"], cursor: 0 })
    await db.putSession(initial)
    await db.queueSessionCommand(initial, { _tag: "transport.stop", payload: {} }, "stop-directive")
    const feed = workerSessionFeed({
      applySessionRetirement: (id) => db.applySessionRetirement(id),
      applySessionEvent: (row) => db.applyRemoteSession(row),
    })
    expect(feed.hello("token").payload).toMatchObject({ sessionRetirements: true })
    const remove = () =>
      feed.apply({
        topic: RpcRealtimeTopic.Sessions,
        resumeToken: "1",
        state: { _tag: "session.retired", payload: { id: initial.id } },
      })
    const remote = server()
    remote.rpc.listSessions = async () => [initial]
    remote.rpc.runSessionCommand = async () => {
      if (order === "event first") await remove()
      return { ...initial, transport: RpcTransport.Stopped, revision: 2 }
    }
    expect((await sync(db, remote.rpc)).pushed).toBe(1)
    if (order === "ack first") await remove()
    remote.rpc.listSessions = async () => {
      throw new RpcError("disconnected", true)
    }
    expect((await sync(db, remote.rpc, "sessions")).offline).toBe(true)
    expect(await db.sessions()).toEqual([])
    expect(await db.session(initial.id)).toBeUndefined()
    expect(await db.outbox()).toEqual([])
  })
})

test("a creation event received during a delayed empty list stays visible", async () => {
  const db = await database([])
  const live = hostedSession()
  const remote = server().rpc
  remote.listSessions = async () => {
    // The server has taken its empty snapshot. Deliver the subsequent creation
    // on the other channel before allowing the older list to reach the worker.
    expect((await db.applyRemoteSession(live)).status).toBe("applied")
    return []
  }
  await sync(db, remote, "sessions")
  expect(await db.session(live.id)).toMatchObject(live)
  remote.listSessions = async () => [live]
  await sync(db, remote, "sessions")
  expect(await db.sessions()).toHaveLength(1)
})

test("a later list or event restores a session evicted by a completed list", async () => {
  const db = await database([]),
    live = hostedSession()
  await db.putSession(live)
  await db.applyRemoteSessions([], await db.beginSessionList())
  expect(await db.sessions()).toEqual([])
  await db.applyRemoteSessions([live], await db.beginSessionList())
  expect(await db.session(live.id)).toMatchObject(live)
  await db.applyRemoteSessions([], await db.beginSessionList())
  expect(await db.sessions()).toEqual([])
  expect((await db.applyRemoteSession(live)).status).toBe("applied")
})

test("a command against a retired id leaves existing outbox writes untouched", async () => {
  const db = await database([listenWrite("saved", "song")]),
    live = hostedSession()
  await db.putSession(live)
  await db.applySessionRetirement(live.id)
  const before = await db.outbox()
  await expect(
    db.queueSessionCommand(live, { _tag: "queue.add", payload: { trackIds: ["track"] } }, "late"),
  ).rejects.toThrow(/retired/)
  expect(await db.outbox()).toEqual(before)
})

test("the typed session feed selects Some for live state and None after retirement", async () => {
  const engine = createMemoryEngine(),
    rows = new SessionRows(engine),
    db = await openWorkerDatabase({ engine })
  const live = hostedSession(),
    feed = workerSessionFeed({
      applySessionRetirement: (id) => db.applySessionRetirement(id),
      applySessionEvent: (e) => db.applyRemoteSession(e),
    })
  expectTypeOf(feed).toEqualTypeOf<WorkerSessionFeed>()
  expectTypeOf(rows.get(live.id)).toEqualTypeOf<Promise<Option.Option<StoredWorkerSession>>>()
  expect(Option.isNone(await rows.get(live.id))).toBe(true)
  const envelope = { topic: RpcRealtimeTopic.Sessions, resumeToken: "1" }
  expect(
    await feed.apply({ ...envelope, state: { _tag: "session.state", payload: live } }),
  ).toMatchObject({ status: "applied" })
  expect(Option.getOrThrow(await rows.get(live.id))).toMatchObject(live)
  expect(
    await feed.apply({ ...envelope, state: { _tag: "session.retired", payload: { id: live.id } } }),
  ).toEqual({ status: "retired" })
  expect(Option.isNone(await rows.get(live.id))).toBe(true)
})
