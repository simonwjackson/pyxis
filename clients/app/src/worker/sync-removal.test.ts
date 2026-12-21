/// A queued session command is settled as `Removed` only on an explicit retirement
/// (D66). A list from a stale core, or from another core, and `unknownSession` from the
/// core prove nothing: the command stays queued with a visible reason.
import { describe, expect, test, vi } from "vitest"
import {
  RpcRepeatMode,
  type RpcSession,
  type RpcSessionCommand,
  RpcTransport,
} from "../../../../contracts/generated/pyxis"
import { createWorkerRpc, RpcError, type WorkerRpc } from "../rpc/client"
import type { WorkerDatabase, WorkerOutboxEntry } from "./contract"
import { createMemoryEngine, openWorkerDatabase } from "./database"
import { HOSTED_ELSEWHERE, sync, UNCONFIRMED_REMOVAL } from "./sync"

function session(id: string, overrides: Partial<RpcSession> = {}): RpcSession {
  return {
    id,
    name: id,
    hostDeviceId: "device-1",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: [],
    transport: RpcTransport.Stopped,
    positionMs: 0,
    volume: 100,
    reachable: true,
    revision: 1,
    updatedAt: "2026-01-01",
    ...overrides,
  }
}

const ADD: RpcSessionCommand = { _tag: "queue.add", payload: { trackIds: ["track-1"] } }

function write(id: string, sessionId: string): WorkerOutboxEntry {
  return {
    id,
    createdAt: "2026-06-01",
    attempts: 0,
    kind: "session.command",
    sessionId,
    commandId: id,
    baseRevision: 1,
    command: ADD,
  }
}

async function database(
  sessions: RpcSession[],
  entries: WorkerOutboxEntry[],
): Promise<WorkerDatabase> {
  const store = await openWorkerDatabase({ engine: createMemoryEngine() })
  await store.writeSettings({ deviceId: "device-1" })
  for (const entry of sessions) await store.putSession(entry)
  for (const entry of entries) await store.enqueue(entry)
  return store
}

/// A core that lists `listed` and applies a command to any session it lists.
function core(listed: RpcSession[], known = listed.map((s) => s.id)) {
  const runSessionCommand = vi.fn(async (sessionId: string) => {
    const found = listed.find((s) => s.id === sessionId)
    if (!known.includes(sessionId) || found === undefined) return undefined
    return { ...found, queue: ["track-1"], revision: found.revision + 1 }
  })
  const rpc: WorkerRpc = {
    listAlbums: async () => [],
    listSessions: async () => listed,
    runSessionCommand,
    appendListen: async () => ({ accepted: 0, duplicates: 0 }),
  }
  return { rpc, runSessionCommand }
}

describe("session command removal needs an explicit retirement", () => {
  test("a stale core's list that lacks the session keeps the queued command", async () => {
    const store = await database([session("s1")], [write("01A", "s1")])
    const { rpc, runSessionCommand } = core([])

    const report = await sync(store, rpc)

    expect(report.dropped).toEqual([])
    expect(report.failure).toContain(UNCONFIRMED_REMOVAL)
    expect(runSessionCommand).not.toHaveBeenCalled()
    expect(await store.outbox()).toMatchObject([
      { id: "01A", attempts: 1, lastError: UNCONFIRMED_REMOVAL },
    ])
  })

  test("other sessions still drain while one waits, and the waiting one keeps its order", async () => {
    const store = await database(
      [session("s1"), session("s2")],
      [write("01A", "s1"), write("01B", "s2"), write("01C", "s1")],
    )
    const { rpc, runSessionCommand } = core([session("s2")])

    const report = await sync(store, rpc)

    expect(report.pushed).toBe(1)
    expect(runSessionCommand).toHaveBeenCalledTimes(1)
    expect(runSessionCommand.mock.calls[0]?.[0]).toBe("s2")
    expect((await store.outbox()).map((e) => e.id)).toEqual(["01A", "01C"])
  })

  test("unknownSession from the core keeps the command", async () => {
    const store = await database([session("s1")], [write("01A", "s1")])
    const { rpc } = core([session("s1")], [])

    const report = await sync(store, rpc)

    expect(report.dropped).toEqual([])
    expect((await store.outbox()).map((e) => e.id)).toEqual(["01A"])
  })

  test("a resumed settlement against a list without the session keeps its verdict", async () => {
    const accepted = session("s1", { queue: ["track-1"], revision: 2 })
    const store = await database(
      [session("s1")],
      [{ ...write("01A", "s1"), settlement: { _tag: "SessionAccepted", session: accepted } }],
    )
    const { rpc } = core([])

    const report = await sync(store, rpc)

    expect(report.dropped).toEqual([])
    expect(await store.outbox()).toEqual([])
    expect(await store.session("s1")).toMatchObject({ queue: ["track-1"], revision: 2 })
  })

  test("an explicit retirement removes the command", async () => {
    const store = await database([session("s1")], [write("01A", "s1")])
    await store.applySessionRetirement("s1")
    const { rpc } = core([])

    const report = await sync(store, rpc)

    expect(report.dropped).toEqual([{ id: "01A", reason: "session no longer exists" }])
    expect(await store.outbox()).toEqual([])
  })

  test("a command for a session another core hosts waits until that core is removed", async () => {
    const store = await database(
      [session("s1"), session("s2")],
      [write("01A", "s1"), write("01B", "s2")],
    )
    const { rpc } = core([session("s1"), session("s2")])
    let removed = false
    const run = rpc.runSessionCommand
    rpc.runSessionCommand = async (sessionId, command, commandId) => {
      if (sessionId !== "s1") return run(sessionId, command, commandId)
      if (removed)
        throw new RpcError(
          "the core that hosts this session was removed",
          false,
          "session.hostRemoved",
        )
      throw new RpcError("core x hosts this session", true, "session.hostedElsewhere")
    }

    const waiting = await sync(store, rpc)
    expect(waiting.offline).toBe(false)
    expect(waiting.pushed).toBe(1)
    expect(waiting.failure).toContain(HOSTED_ELSEWHERE)
    expect((await store.outbox()).map((e) => e.id)).toEqual(["01A"])

    removed = true
    const settled = await sync(store, rpc)
    expect(settled.dropped).toEqual([
      { id: "01A", reason: "the core that hosts this session was removed" },
    ])
    expect(await store.outbox()).toEqual([])
  })

  test("the worker RPC reads unknownSession as an unknown session, not a failure", async () => {
    const request = vi.fn(
      async () =>
        new Response(
          JSON.stringify({ _tag: "session.command.run", outcome: { status: "unknownSession" } }),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
    )
    const rpc = createWorkerRpc({ token: "token", fetch: request as unknown as typeof fetch })

    expect(await rpc.runSessionCommand("s1", ADD, "01A")).toBeUndefined()
  })
})
