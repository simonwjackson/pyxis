/// The worker's cached session rows: a list proves a session gone only for a session the
/// listing core itself hosts, and only when this database learned the row from that core.
/// A session hosted elsewhere, or learned from a core this database was bound to before,
/// stays until its explicit retirement marker (D51, D66, D83).
import { describe, expect, test } from "vitest"
import {
  RpcPeerHost,
  type RpcPeerSession,
  RpcRepeatMode,
  type RpcSession,
  RpcTransport,
} from "../../../../contracts/generated/pyxis"
import type { WorkerRpc } from "../rpc/client"
import type { WorkerCoreGrant } from "./contract"
import { createMemoryEngine, openWorkerDatabase } from "./database"
import { sync } from "./sync"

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

/// A core that lists `listed`, of which `views` are peer views hosted by another core.
function core(state: { listed: RpcSession[]; views: RpcSession[] }): WorkerRpc {
  return {
    librarySnapshot: async () => ({ albums: [], retired: [], federatedAccount: "shared" }),
    listAlbums: async () => [],
    listSessions: async () => state.listed,
    listPeerSessions: async (): Promise<readonly RpcPeerSession[]> =>
      state.views.map((view) => ({
        session: view,
        hostCore: "core-x",
        host: RpcPeerHost.Reachable,
      })),
    runSessionCommand: async () => undefined,
    appendListen: async () => ({ accepted: 0, duplicates: 0 }),
  }
}

async function cached(): Promise<Awaited<ReturnType<typeof openWorkerDatabase>>> {
  const store = await openWorkerDatabase({
    engine: createMemoryEngine(),
    destination: async () => ({ albums: [], retired: [], federatedAccount: "shared" }),
  })
  await store.writeSettings({
    federatedAccount: "shared",
    deviceId: "device-1",
    bearerToken: "token-a",
    accountId: "acct",
  })
  return store
}

const survivor: WorkerCoreGrant = {
  origin: "https://core-b.test",
  bearerToken: "token-b",
  accountId: "acct",
  accountName: "default",
  accountIsDefault: true,
  accountCreatedAt: "2026-01-01",
}

describe("cached session rows", () => {
  test("a stale list keeps a session another core hosts and drops one its core hosted", async () => {
    const store = await cached()
    const view = session("view", { reachable: false, hostDeviceId: "device-x" })
    const state = { listed: [session("own"), view], views: [view] }
    await sync(store, core(state))
    expect((await store.sessions()).map((s) => s.id).sort()).toEqual(["own", "view"])

    // The bound core now omits both: its own session ended, and its view of the other
    // core's session is stale or gone. Only the first proves anything.
    state.listed = []
    state.views = []
    await sync(store, core(state))

    expect((await store.sessions()).map((s) => s.id)).toEqual(["view"])
    // The retirement marker is what removes a session hosted elsewhere.
    await store.applySessionRetirement("view")
    expect(await store.sessions()).toEqual([])
  })

  test("after a rebind the survivor's list removes no row learned from the old core", async () => {
    const store = await cached()
    await sync(store, core({ listed: [session("on-a")], views: [] }))
    await store.rebindCore(survivor)

    const report = await sync(store, core({ listed: [session("on-b")], views: [] }))

    expect(report.sessionPullFailed).toBe(false)
    expect((await store.sessions()).map((s) => s.id).sort()).toEqual(["on-a", "on-b"])
    await store.applySessionRetirement("on-a")
    expect((await store.sessions()).map((s) => s.id)).toEqual(["on-b"])
  })

  test("a session the bound core hosts and lists after a rebind is again its to drop", async () => {
    const store = await cached()
    await store.rebindCore(survivor)
    await sync(store, core({ listed: [session("on-b")], views: [] }))

    await sync(store, core({ listed: [], views: [] }))

    expect(await store.sessions()).toEqual([])
  })
})
