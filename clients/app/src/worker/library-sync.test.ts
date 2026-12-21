/// Album pulls and core binding (U72): only explicit tombstones remove, revisions are
/// never compared across cores, a refused listen leaves the queue only when the core kept
/// it, and a switch to a surviving core keeps every local fact and every queued write.
import { describe, expect, test } from "vitest"
import {
  type RpcConflict,
  RpcRepeatMode,
  type RpcSession,
  RpcTransport,
} from "../../../../contracts/generated/pyxis"
import { RpcError, type WorkerRpc } from "../rpc/client"
import type {
  WorkerAlbum,
  WorkerCoreGrant,
  WorkerDatabase,
  WorkerLibrarySnapshot,
  WorkerOutboxEntry,
} from "./contract"
import { OTHER_ACCOUNT } from "./core-binding"
import { createMemoryEngine, openWorkerDatabase } from "./database"
import { EVIDENCE_UNCONFIRMED } from "./library-sync"
import { sync } from "./sync"

function album(
  id: string,
  revision: number,
  trackIds: string[] = [],
  title = "Heroes",
): WorkerAlbum {
  return {
    id,
    title,
    artist: "David Bowie",
    tags: [],
    addedAt: "2026-01-01",
    revision,
    tracks: trackIds.map((track) => ({
      id: track,
      title: track,
      artist: "David Bowie",
      revision: 1,
      playableFormat: { kind: "unknown" },
    })) as unknown as WorkerAlbum["tracks"],
  }
}

function listen(id: string, deviceId = "device-a"): WorkerOutboxEntry {
  return {
    id,
    createdAt: "2026-06-01",
    attempts: 0,
    kind: "listen.append",
    event: {
      id,
      trackId: "track-1",
      deviceId,
      listenedAt: "2026-06-01T00:00:00Z",
      completed: true,
      context: "queue",
    },
  }
}

const GRANT: WorkerCoreGrant = {
  origin: "http://survivor.invalid",
  bearerToken: "pyx_dev_survivor",
  accountId: "local-b",
  accountName: "default",
  accountIsDefault: true,
  accountCreatedAt: "2026-01-01",
  deviceId: "device-a",
  deviceName: "phone",
}

async function database(
  albums: WorkerAlbum[] = [],
  entries: WorkerOutboxEntry[] = [],
): Promise<WorkerDatabase> {
  const store = await openWorkerDatabase({
    engine: createMemoryEngine(),
    destination: async () => ({ albums: [], retired: [], federatedAccount: "shared" }),
  })
  await store.writeSettings({
    deviceId: "device-a",
    accountId: "local-a",
    bearerToken: "pyx_dev_a",
  })
  for (const entry of albums) await store.putAlbum(entry)
  for (const entry of entries) await store.enqueue(entry)
  return store
}

/// A core answering with one snapshot; listens are refused or accepted per `refuse`.
function core(
  snapshot: WorkerLibrarySnapshot,
  options: { refuse?: boolean; conflicts?: RpcConflict[]; sessions?: RpcSession[] } = {},
): WorkerRpc {
  return {
    librarySnapshot: async () => ({
      albums: [...snapshot.albums],
      retired: snapshot.retired.map((row) => ({ ...row, retiredAt: "2026-06-01" })),
      ...(snapshot.federatedAccount === undefined
        ? {}
        : { federatedAccount: snapshot.federatedAccount }),
    }),
    listConflicts: async () => options.conflicts ?? [],
    listAlbums: async () => [...snapshot.albums],
    listSessions: async () => options.sessions ?? [],
    runSessionCommand: async () => undefined,
    appendListen: async (events) => {
      if (options.refuse) {
        throw new RpcError(
          "listen event id was replayed with different content",
          false,
          "listen.eventIdConflict",
        )
      }
      return { accepted: events.length, duplicates: 0 }
    },
  }
}

describe("album pulls", () => {
  test("an omitted album stays and only a tombstone removes or merges one", async () => {
    const store = await database([
      album("kept", 1),
      album("gone", 1),
      album("merged", 1, ["t-old"]),
    ])
    await store.putOfflinePin({ id: "merged", albumId: "merged", pinnedAt: 1, generation: 2 })
    await store.putOfflineMedium({
      id: "t-old",
      trackId: "t-old",
      albumIds: ["merged"],
      candidateId: "c",
      candidateUrl: "/stream/t-old",
      bytes: 10,
      contentType: "audio/mpeg",
      cachedAt: 1,
    })
    const pulled = await store.applyLibrarySnapshot({
      albums: [album("canonical", 1, ["t-new"])],
      retired: [
        { id: "gone", kind: "album" },
        { id: "merged", kind: "album", successor: "canonical" },
        { id: "t-old", kind: "track", successor: "t-new" },
      ],
    })
    expect(pulled).toBe(3)
    expect((await store.albums()).map((a) => a.id).sort()).toEqual(["canonical", "kept"])
    expect(await store.offlinePin("canonical")).toMatchObject({
      albumId: "canonical",
      generation: 2,
    })
    expect((await store.offlinePin("canonical"))?.pinned).not.toBe(false)
    expect(await store.offlineMedium("t-new")).toMatchObject({
      trackId: "t-new",
      albumIds: ["canonical"],
    })
    expect(await store.offlineMedium("t-old")).toBeUndefined()
    // Tombstones repeat on every pull; applying them again changes nothing.
    expect(
      await store.applyLibrarySnapshot({
        albums: [album("canonical", 1, ["t-new"])],
        retired: [
          { id: "gone", kind: "album" },
          { id: "merged", kind: "album", successor: "canonical" },
        ],
      }),
    ).toBe(0)
  })

  test("an equal revision with other content applies; a lower revision does not", async () => {
    const store = await database([album("a", 2)])
    expect(await store.applyLibrarySnapshot({ albums: [album("a", 2)], retired: [] })).toBe(0)
    expect(
      await store.applyLibrarySnapshot({ albums: [album("a", 2, [], "Low")], retired: [] }),
    ).toBe(1)
    expect((await store.album("a"))?.title).toBe("Low")
    expect(
      await store.applyLibrarySnapshot({ albums: [album("a", 1, [], "Older")], retired: [] }),
    ).toBe(0)
    expect((await store.album("a"))?.title).toBe("Low")
  })

  test("a core of another federated account changes nothing", async () => {
    const store = await database([album("a", 1)])
    await store.applyLibrarySnapshot({
      albums: [album("a", 1)],
      retired: [],
      federatedAccount: "acct-1",
    })
    await expect(
      store.applyLibrarySnapshot({
        albums: [],
        retired: [{ id: "a", kind: "album" }],
        federatedAccount: "acct-2",
      }),
    ).rejects.toThrow(OTHER_ACCOUNT)
    expect(await store.album("a")).toBeDefined()
  })

  test("a core that predates the snapshot is read without removing anything", async () => {
    const store = await database([album("a", 1)])
    const rpc = core({ albums: [album("b", 1)], retired: [] })
    rpc.librarySnapshot = async () => {
      throw new RpcError("unknown RPC operation", false, "request.unknownOperation")
    }
    await sync(store, rpc)
    expect((await store.albums()).map((a) => a.id).sort()).toEqual(["a", "b"])
  })
})

describe("a refused listen", () => {
  test("leaves the queue only when the core lists this payload as evidence", async () => {
    const entry = listen("01KCZ8Q4N9W6X2V5R7T3Y1M0PA")
    const store = await database([], [entry])
    const unconfirmed = await sync(store, core({ albums: [], retired: [] }, { refuse: true }))
    expect(unconfirmed.failure).toContain(EVIDENCE_UNCONFIRMED)
    expect(await store.outbox()).toHaveLength(1)

    const event = entry.kind === "listen.append" ? entry.event : undefined
    const conflicts: RpcConflict[] = [
      {
        domain: "listen",
        key: entry.id,
        reason: "different content",
        alternatives: [{ id: "x", value: { kind: "trackPlayed", event } }],
      },
    ]
    const confirmed = await sync(
      store,
      core({ albums: [], retired: [] }, { refuse: true, conflicts }),
    )
    expect(confirmed.dropped).toHaveLength(1)
    expect(confirmed.dropped[0]?.reason).toContain("conflict evidence")
    expect(await store.outbox()).toEqual([])
  })
})

describe("switching to a surviving core", () => {
  test("keeps albums, pins, media, receipts and every queued write", async () => {
    const session: RpcSession = {
      id: "s-on-retired-core",
      name: "Phone",
      hostDeviceId: "device-a",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "2026-01-01",
    }
    const store = await database([album("a", 7, ["t1"])], [listen("01L1")])
    await store.putSession(session)
    await store.queueSessionCommand(
      session,
      { _tag: "queue.add", payload: { trackIds: ["t1"] } },
      "cmd-1",
    )
    await store.putOfflinePin({ id: "a", albumId: "a", pinnedAt: 1, generation: 1 })
    const before = {
      outbox: await store.outbox(),
      pin: await store.offlinePin("a"),
    }

    await store.writeSettings({ federatedAccount: "shared" })
    const settings = await store.rebindCore(GRANT)
    expect(settings).toMatchObject({
      accountId: "local-b",
      deviceId: "device-a",
      coreOrigin: GRANT.origin,
    })
    expect(await store.outbox()).toEqual(before.outbox)
    expect(await store.offlinePin("a")).toEqual(before.pin)

    // The survivor's first pull may carry a lower revision: it is another core's number.
    const report = await sync(
      store,
      core({
        albums: [album("a", 1, ["t1"], "Survivor")],
        retired: [],
        federatedAccount: "shared",
      }),
    )
    expect((await store.album("a"))?.title).toBe("Survivor")
    expect(await store.offlinePin("a")).toEqual(before.pin)
    expect((await store.settings()).albumBaseline).toBe(false)
    // The listen drained once; the command for a session on the retired core stays queued
    // and visible instead of being settled as Removed because the survivor lacks it.
    expect(report.pushed).toBe(1)
    const left = await store.outbox()
    expect(left).toHaveLength(1)
    expect(left[0]).toMatchObject({ kind: "session.command", commandId: "cmd-1" })
    expect(report.dropped).toEqual([])
  })

  test("refuses a device grant that is not the device of a queued listen", async () => {
    const store = await database([], [listen("01L1", "device-a")])
    await expect(store.rebindCore({ ...GRANT, deviceId: "device-b" })).rejects.toThrow(
      "continue as that device",
    )
    expect((await store.settings()).accountId).toBe("local-a")
    await expect(store.rebindCore(GRANT)).rejects.toThrow(OTHER_ACCOUNT)
    await store.writeSettings({ federatedAccount: "shared" })
    const { deviceId: _device, ...apiToken } = GRANT
    await expect(store.rebindCore(apiToken)).resolves.toMatchObject({ accountId: "local-b" })
  })
})
