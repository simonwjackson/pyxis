import { RpcRepeatMode } from "../../../../contracts/generated/pyxis"
/// The adapter, against the real engine.
///
/// This is the test that was missing. Every other worker test runs on the in-memory fake,
/// which happily agreed with three wrong assumptions: that a missing row resolves rather
/// than rejects, that a delete of nothing is harmless, and that upsert takes a row. The
/// real engine disagrees on all three, so the entire local database silently fell back to
/// an ephemeral store on a real device.
///
/// IndexedDB is not available outside a browser, but the engine is. Swapping in a storage
/// host over an in-memory `Storage` exercises the same code path this client runs.

import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { workerWasmUrl } from "@proseql/browser/worker"
import { createWebStorageEngineStorageHost } from "@proseql/engine/browser"
import { beforeAll, describe, expect, test } from "vitest"
import { type RpcSession, RpcTransport } from "../../../../contracts/generated/pyxis"
import type { WorkerAlbum } from "./contract"
import { openWorkerDatabase } from "./database"
import { createProseqlEngine } from "./proseql-engine"

let wasm: WebAssembly.Module

beforeAll(() => {
  wasm = new WebAssembly.Module(readFileSync(fileURLToPath(workerWasmUrl)))
})

/// One in-memory `Storage`, shared across engine instances, so a second open sees what the
/// first one wrote. That is what "survives a reload" means.
function storageBackedBy(cells: Map<string, string>, writes?: string[]): Storage {
  return {
    get length() {
      return cells.size
    },
    key: (index: number) => [...cells.keys()][index] ?? null,
    getItem: (key: string) => cells.get(key) ?? null,
    setItem: (key: string, value: string) => {
      writes?.push(key)
      cells.set(key, String(value))
    },
    removeItem: (key: string) => {
      cells.delete(key)
    },
    clear: () => cells.clear(),
  } as unknown as Storage
}

interface PersistenceBehavior {
  readonly beforeWrite?: (path: string) => Promise<void>
  readonly afterWrite?: (path: string) => void
}

async function open(
  cells: Map<string, string>,
  writes?: string[],
  behavior: PersistenceBehavior = {},
  version?: number,
) {
  const host = createWebStorageEngineStorageHost({
    storage: storageBackedBy(cells, writes),
    keyPrefix: "pyxis-test:",
  })
  const handle = await createProseqlEngine({
    wasm,
    storageHost: {
      ...host,
      async write(path: string, data: string) {
        await behavior.beforeWrite?.(path)
        await host.write(path, data)
        behavior.afterWrite?.(path)
      },
    },
  })
  return openWorkerDatabase({
    engine: handle.engine,
    clear: handle.clear,
    ...(version === undefined ? {} : { version }),
  })
}

function album(id: string, revision = 1, title = "Heroes"): WorkerAlbum {
  return {
    id,
    title,
    artist: "David Bowie",
    tags: [],
    addedAt: "now",
    revision,
    tracks: [],
  }
}

function signal() {
  let resolve = () => {}
  const promise = new Promise<void>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

const sharedTrack = {
  id: "track-1",
  title: "Track",
  artist: "Artist",
  revision: 1,
  playableFormat: { status: "unavailable" as const },
}

function sharedMedium(albumIds: readonly string[]) {
  return {
    id: sharedTrack.id,
    trackId: sharedTrack.id,
    albumIds,
    candidateId: "candidate-1",
    candidateUrl: "https://pyxis.test/candidate-1",
    bytes: 100,
    contentType: "audio/flac",
    cachedAt: 1,
  }
}

describe("the real ProseQL engine", () => {
  test.each([
    ["stage", "outbox.json", 1, "before"],
    ["projection", "sessions.json", 1, "before"],
    ["notice", "settings.json", 1, "before"],
    ["dequeue", "outbox.json", 2, "before"],
    ["stage", "outbox.json", 1, "after"],
    ["projection", "sessions.json", 1, "after"],
    ["notice", "settings.json", 1, "after"],
    ["dequeue", "outbox.json", 2, "after"],
  ] as const)(
    "settlement recovers a failed %s write through reopen (%s, %s, %s)",
    async (_step, file, occurrence, timing) => {
      const cells = new Map<string, string>()
      const original = await open(cells)
      await original.writeSettings({ accountId: "first", deviceId: "device-1" })
      const remote: RpcSession = {
        id: "session-1",
        name: "Browser",
        hostDeviceId: "device-1",
        repeat: RpcRepeatMode.Off,
        shuffle: false,
        queue: [],
        transport: RpcTransport.Stopped,
        positionMs: 0,
        volume: 100,
        reachable: true,
        revision: 1,
        updatedAt: "2026-09-30",
      }
      await original.putSession(remote)
      await original.queueSessionCommand(
        remote,
        { _tag: "queue.add", payload: { trackIds: ["track-1"] } },
        "command-1",
      )
      await original.close()
      // Production refreshes under the lock. Same-handle queries can miss an inserted row.
      const seeded = await open(cells)
      const [entry] = await seeded.outbox()
      if (entry === undefined) throw new Error("missing queued command")
      await seeded.close()
      let writes = 0
      const failWrite = (path: string) => {
        if (path.endsWith(file) && ++writes === occurrence)
          throw new Error(`configured ${_step} failure`)
      }
      const failing = await open(cells, undefined, {
        beforeWrite: async (path) => {
          if (timing === "before") failWrite(path)
        },
        afterWrite: (path) => {
          if (timing === "after") failWrite(path)
        },
      })

      expect(
        await failing.settleOutbox(entry.id, {
          _tag: "Settle",
          verdict: {
            _tag: "Rejected",
            reason: "server refused command",
            restore: { _tag: "Session", session: remote },
          },
        }),
      ).toMatchObject({ outcome: "deferred", reason: "storage" })
      // A failed persistence lane can also reject close. Production refresh discards that
      // handle and opens the durable files, rather than trusting its in-memory projection.
      await failing.close().catch(() => undefined)

      const reopened = await open(cells)
      const alreadyFinished = _step === "dequeue" && timing === "after"
      expect(await reopened.outbox()).toHaveLength(alreadyFinished ? 0 : 1)
      // If the first durable write failed, there is no saved verdict. Sync asks the server
      // again using the original command ID; later failures resume the saved reply instead.
      expect(
        await reopened.settleOutbox(
          entry.id,
          _step === "stage" && timing === "before"
            ? {
                _tag: "Settle",
                verdict: {
                  _tag: "Rejected",
                  reason: "server refused command",
                  restore: { _tag: "Session", session: remote },
                },
              }
            : { _tag: "Resume" },
        ),
      ).toMatchObject(
        alreadyFinished
          ? { outcome: "absent" }
          : { outcome: "dropped", reason: "server refused command" },
      )
      await reopened.close()
      const finished = await open(cells)
      expect(await finished.session(remote.id)).toEqual(remote)
      expect(await finished.outbox()).toEqual([])
      expect((await finished.settings()).syncNotices).toEqual([
        {
          id: `dropped:${entry.id}`,
          kind: "dropped",
          writeId: entry.id,
          reason: "server refused command",
        },
      ])
      expect(await finished.settleOutbox(entry.id, { _tag: "Resume" })).toEqual({
        outcome: "absent",
      })
      await finished.close()
    },
  )

  test("receipts persisted before a failed projection survive reopen and prevent redelivery duplication", async () => {
    const cells = new Map<string, string>()
    const handle = await createProseqlEngine({
      wasm,
      storageHost: createWebStorageEngineStorageHost({
        storage: storageBackedBy(cells),
        keyPrefix: "pyxis-test:",
      }),
    })
    const initial = await openWorkerDatabase({ engine: handle.engine, clear: handle.clear })
    const remote: RpcSession = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "old-time",
    }
    await initial.putSession(remote)
    const first = await initial.queueSessionCommand(
      remote,
      { _tag: "queue.add", payload: { trackIds: ["first"] } },
      "first-command",
    )
    const second = { _tag: "queue.add" as const, payload: { trackIds: ["second"] } }
    await initial.queueSessionCommand(first, second, "second-command")
    await handle.engine.commandReceipts.delete("session-1:second-command")
    await initial.close()
    const seeded = await open(cells)
    const [entry] = await seeded.outbox()
    if (entry === undefined) throw new Error("missing first command")
    await seeded.close()
    let fail = true
    const failing = await open(cells, undefined, {
      beforeWrite: async (path) => {
        if (path.endsWith("sessions.json") && fail) {
          fail = false
          throw new Error("configured projection failure")
        }
      },
    })
    expect(
      await failing.settleOutbox(entry.id, {
        _tag: "Settle",
        verdict: {
          _tag: "SessionAccepted",
          session: { ...remote, queue: ["first"], revision: 2, updatedAt: "server-time" },
        },
      }),
    ).toMatchObject({ outcome: "deferred", reason: "storage" })
    await failing.close().catch(() => undefined)

    const reopened = await open(cells)
    expect(await reopened.previewSessionCommand(remote.id, second, "second-command")).toMatchObject(
      { replayed: true },
    )
    const current = await reopened.session(remote.id)
    if (current === undefined) throw new Error("missing session")
    expect((await reopened.queueSessionCommand(current, second, "second-command")).queue).toEqual([
      "first",
      "second",
    ])
    expect(await reopened.settleOutbox(entry.id, { _tag: "Resume" })).toMatchObject({
      outcome: "pushed",
    })
    await reopened.close()
    const finished = await open(cells)
    expect((await finished.session(remote.id))?.queue).toEqual(["first", "second"])
    expect(await finished.outbox()).toMatchObject([{ commandId: "second-command" }])
    await finished.close()
  })

  test("a fresh library snapshot writes albums once and survives reopen", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    const identity = await first.settings()
    await first.close()
    const writes: string[] = []
    const database = await open(cells, writes)
    const albums = Array.from({ length: 370 }, (_, index) => album(`album-${index}`))

    expect(await database.applyRemoteAlbums(albums)).toBe(370)
    expect(writes.filter((key) => key.endsWith("albums.json"))).toHaveLength(1)
    await database.close()
    const reopened = await open(cells, writes)
    expect(new Map((await reopened.albums()).map((row) => [row.id, row]))).toEqual(
      new Map(albums.map((row) => [row.id, row])),
    )
    expect(await reopened.settings()).toEqual(identity)
    writes.length = 0
    expect(await reopened.applyRemoteAlbums(albums)).toBe(0)
    expect(writes).toEqual([])
    const refreshed = albums.map((row) => ({ ...row, revision: 2, title: "Refreshed" }))
    expect(await reopened.applyRemoteAlbums(refreshed)).toBe(370)
    expect(writes.filter((key) => key.endsWith("albums.json"))).toHaveLength(1)
    await reopened.close()
    const final = await open(cells)
    expect(new Map((await final.albums()).map((row) => [row.id, row]))).toEqual(
      new Map(refreshed.map((row) => [row.id, row])),
    )
    await final.close()
  }, 30_000)

  test("a snapshot does not acknowledge before its durable write completes", async () => {
    const cells = new Map<string, string>()
    const writing = signal()
    const release = signal()
    const database = await open(cells, [], {
      beforeWrite: async (path) => {
        if (!path.endsWith("albums.json")) return
        writing.resolve()
        await release.promise
      },
    })
    let acknowledged = false
    const pending = database.applyRemoteAlbums([album("album-1"), album("album-2")]).then(() => {
      acknowledged = true
    })
    try {
      await writing.promise
      expect(acknowledged).toBe(false)
      expect([...cells.keys()].some((key) => key.endsWith("albums.json"))).toBe(false)
    } finally {
      release.resolve()
    }
    await pending
    await database.close()
    const reopened = await open(cells)
    expect(await reopened.albums()).toHaveLength(2)
    await reopened.close()
  })

  test("a snapshot waits for offline relationship persistence too", async () => {
    const cells = new Map<string, string>()
    const initial = await open(cells)
    const retained = { ...album("album-1"), tracks: [sharedTrack] }
    await initial.putAlbum(retained)
    await initial.putOfflineMedium(sharedMedium([retained.id]))
    await initial.close()
    const writing = signal()
    const release = signal()
    const database = await open(cells, [], {
      beforeWrite: async (path) => {
        if (!path.endsWith("offline-media.json")) return
        writing.resolve()
        await release.promise
      },
    })
    let acknowledged = false
    const pending = database
      .applyRemoteAlbums([{ ...retained, revision: 2, tracks: [] }])
      .then(() => {
        acknowledged = true
      })
    try {
      await writing.promise
      expect(acknowledged).toBe(false)
    } finally {
      release.resolve()
    }
    await pending
    await database.close()
    const reopened = await open(cells)
    expect(await reopened.offlineMedium(sharedTrack.id)).toEqual(sharedMedium([]))
    await reopened.close()
  })

  test("a rejected album snapshot leaves pins and media unchanged", async () => {
    const cells = new Map<string, string>()
    const initial = await open(cells)
    const removed = { ...album("removed"), tracks: [sharedTrack] }
    const pin = { id: removed.id, albumId: removed.id, pinnedAt: 1, generation: 4 }
    const media = sharedMedium([removed.id])
    await initial.putAlbum(removed)
    await initial.putOfflinePin(pin)
    await initial.putOfflineMedium(media)
    await initial.queueListen({
      id: "01M00000000000000000000000",
      trackId: sharedTrack.id,
      deviceId: "device-1",
      completed: true,
      context: "library",
      listenedAt: "2026-09-07T00:00:00Z",
    })
    await initial.close()
    const interrupted = await open(cells, [], {
      beforeWrite: async (path) => {
        if (path.endsWith("albums.json")) throw new Error("album write rejected")
      },
    })
    const pending = await interrupted.outbox()
    expect(pending).toHaveLength(1)
    await expect(
      interrupted.applyRemoteAlbums([], [{ id: removed.id, kind: "album" }]),
    ).rejects.toThrow("album write rejected")
    await expect(interrupted.putAlbum(album("later"))).rejects.toThrow("quarantined")
    await interrupted.close().catch(() => undefined)
    const final = await open(cells)
    expect(await final.album(removed.id)).toEqual(removed)
    expect(await final.offlinePin(removed.id)).toEqual(pin)
    expect(await final.offlineMedium(sharedTrack.id)).toEqual(media)
    expect(await final.outbox()).toEqual(pending)
    await final.close()
  })

  test.each([
    { name: "media", failedFiles: ["offline-media.json"] },
    { name: "pins", failedFiles: ["offline-pins.json"] },
    { name: "media and pins", failedFiles: ["offline-media.json", "offline-pins.json"] },
  ])("snapshot retry repairs $name after albums already committed", async ({ failedFiles }) => {
    const cells = new Map<string, string>()
    const initial = await open(cells)
    const changed = { ...album("changed"), tracks: [sharedTrack] }
    const removed = { ...album("removed"), tracks: [sharedTrack] }
    const shared = { ...album("shared"), tracks: [sharedTrack] }
    await initial.putAlbum(changed)
    await initial.putAlbum(removed)
    await initial.putAlbum(shared)
    await initial.putOfflinePin({
      id: removed.id,
      albumId: removed.id,
      pinnedAt: 1,
      generation: 4,
      lastError: "old failure",
    })
    await initial.putOfflineMedium(sharedMedium([changed.id, removed.id, shared.id]))
    await initial.close()

    const albumsCommitted = signal()
    const interrupted = await open(cells, [], {
      beforeWrite: async (path) => {
        if (!failedFiles.some((file) => path.endsWith(file))) return
        await albumsCommitted.promise
        throw new Error("interrupted relationship write")
      },
      afterWrite: (path) => {
        if (path.endsWith("albums.json")) albumsCommitted.resolve()
      },
    })
    const snapshot = [{ ...changed, revision: 2, tracks: [] }, shared]
    const retired = [{ id: removed.id, kind: "album" }]
    await expect(interrupted.applyRemoteAlbums(snapshot, retired)).rejects.toThrow(
      "interrupted relationship write",
    )
    await interrupted.close().catch(() => undefined)
    const retry = await open(cells)
    expect(await retry.album(changed.id)).toEqual(snapshot[0])
    expect(await retry.album(removed.id)).toBeUndefined()
    expect(await retry.applyRemoteAlbums(snapshot, retired)).toBe(0)
    await retry.close()
    const final = await open(cells)
    expect(await final.offlineMedium(sharedTrack.id)).toEqual(sharedMedium([shared.id]))
    expect(await final.offlinePin(removed.id)).toEqual({
      id: removed.id,
      albumId: removed.id,
      pinnedAt: 1,
      generation: 5,
      pinned: false,
    })
    await final.applyRemoteAlbums(snapshot, retired)
    expect((await final.offlinePin(removed.id))?.generation).toBe(5)
    await final.close()
  })

  test("opens cleanly rather than falling back to a store that keeps nothing", async () => {
    const database = await open(new Map())

    expect(database.report.reason).toBe("created")
    // The symptom on a real device: an ephemeral fallback reporting `reset`.
    expect(database.report.ephemeral).toBeUndefined()
  })

  test("read-only reopens never rewrite persisted collections", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    await first.writeSettings({ bearerToken: "token", deviceId: "device-1" })
    await first.putAlbum(album("album-1"))
    const session = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "now",
    }
    await first.putSession(session)
    const queued = await first.queueSessionCommand(
      session,
      { _tag: "queue.add", payload: { trackIds: ["track-1"] } },
      "one",
    )
    await first.putOfflinePin({ id: "album-1", albumId: "album-1", pinnedAt: 1, generation: 1 })
    await first.putOfflineMedium({
      id: "track-1",
      trackId: "track-1",
      albumIds: ["album-1"],
      candidateId: "candidate-1",
      candidateUrl: "https://pyxis.test/candidate-1",
      bytes: 100,
      contentType: "audio/webm",
      cachedAt: 1,
    })
    await first.close()
    const before = new Map(cells)
    const writes: string[] = []
    for (let round = 0; round < 3; round += 1) {
      const reopened = await open(cells, writes)
      expect(reopened.report).toMatchObject({ reason: "opened", version: 9 })
      expect(await reopened.session("session-1")).toEqual(queued)
      expect(await reopened.albums()).toEqual([album("album-1")])
      expect((await reopened.settings()).deviceId).toBe("device-1")
      expect(await reopened.outbox()).toHaveLength(1)
      expect(await reopened.offlinePins()).toHaveLength(1)
      expect(await reopened.offlineMedia()).toHaveLength(1)
      expect(
        (
          await reopened.previewSessionCommand(
            session.id,
            { _tag: "queue.add", payload: { trackIds: ["track-1"] } },
            "one",
          )
        ).replayed,
      ).toBe(true)
      await reopened.close()
    }
    expect(writes).toEqual([])
    expect(cells).toEqual(before)
  })

  test("command verdicts preserve later queued commands through a real engine reopen", async () => {
    const cells = new Map<string, string>()
    const snapshot = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [] as string[],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "now",
    }
    const first = await open(cells)
    await first.writeSettings({ deviceId: "device-1" })
    await first.putSession(snapshot)
    await first.queueSessionCommand(
      snapshot,
      { _tag: "queue.add", payload: { trackIds: ["first"] } },
      "first-command",
    )
    await first.close()

    // Match production's refreshed handle for each public database operation. ProseQL can
    // retain a prior empty query result on the handle that enqueued the first write.
    const second = await open(cells)
    const [entry] = await second.outbox()
    const current = await second.session(snapshot.id)
    if (entry === undefined || current === undefined) throw new Error("missing command")
    await second.queueSessionCommand(
      current,
      { _tag: "queue.add", payload: { trackIds: ["second"] } },
      "second-command",
    )
    await second.close()

    const reopened = await open(cells)
    // The server acknowledged only the first command. The second is still queued.
    await reopened.applySessionVerdict({ ...snapshot, queue: ["first"], revision: 2 }, entry.id)
    await reopened.dequeue(entry.id)
    await reopened.close()

    const final = await open(cells)
    expect(final.report.ephemeral).toBeUndefined()
    expect((await final.session(snapshot.id))?.queue).toEqual(["first", "second"])
    expect(await final.outbox()).toMatchObject([
      { kind: "session.command", commandId: "second-command" },
    ])
    await final.close()
  })

  test("a session mutation does not rewrite unrelated collections on reopen", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    await first.putAlbum(album("album-1"))
    const session = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "now",
    }
    await first.putSession(session)
    await first.close()
    const before = new Map(cells)
    const writes: string[] = []
    const reopened = await open(cells, writes)
    const changed = { ...session, volume: 50, revision: 2 }
    expect(await reopened.applyRemoteSession(changed)).toEqual({
      status: "applied",
      session: changed,
    })
    await reopened.close()
    expect(writes).toHaveLength(1)
    expect(writes[0]).toMatch(/sessions\.json$/)
    for (const [key, value] of before)
      if (!key.endsWith("sessions.json")) expect(cells.get(key)).toBe(value)
    const final = await open(cells)
    expect(await final.session(session.id)).toEqual(changed)
    expect(await final.album("album-1")).toEqual(album("album-1"))
    await final.close()
  })

  test("readable storage stays durable when a later mutation is rejected", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    await first.putAlbum(album("album-1"))
    await first.close()
    const before = new Map(cells)
    const storage = storageBackedBy(cells)
    storage.setItem = () => {
      throw new Error("quota exhausted")
    }
    const handle = await createProseqlEngine({
      wasm,
      storageHost: createWebStorageEngineStorageHost({ storage, keyPrefix: "pyxis-test:" }),
    })
    const reopened = await openWorkerDatabase({ engine: handle.engine, clear: handle.clear })
    expect(reopened.report).toMatchObject({ reason: "opened" })
    expect(reopened.report.ephemeral).toBeUndefined()
    expect(await reopened.album("album-1")).toEqual(album("album-1"))
    await expect(reopened.putAlbum(album("album-1", 2, "changed"))).rejects.toThrow(
      "quota exhausted",
    )
    await reopened.close().catch(() => undefined)
    expect(cells).toEqual(before)
    const final = await open(cells)
    expect(await final.album("album-1")).toEqual(album("album-1"))
    await final.close()
  })

  test("a missing row is an answer, not a failure", async () => {
    const database = await open(new Map())

    expect(await database.album("never-stored")).toBeUndefined()
    expect(await database.removeAlbum("never-stored")).toBe(false)
  })

  test("keeps albums, settings, and queued writes across a reopen", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    const { deviceId } = await first.settings()
    await first.writeSettings({ bearerToken: "token" })
    await first.putAlbum(album("album-1", 1, "Low"))
    await first.putOfflinePin({ id: "album-1", albumId: "album-1", pinnedAt: 1, generation: 1 })
    await first.putOfflineMedium({
      id: "track-1",
      trackId: "track-1",
      albumIds: ["album-1"],
      candidateId: "candidate-1",
      candidateUrl: "https://pyxis.test/__pyxis/offline/default/candidate-1",
      bytes: 100,
      contentType: "audio/webm",
      cachedAt: 1,
    })
    await first.enqueue({
      id: "01A",
      createdAt: "2026-06-01",
      attempts: 0,
      kind: "listen.append",
      event: {
        id: "event-1",
        trackId: "track-1",
        deviceId: "device-1",
        listenedAt: "2026-06-01",
        completed: true,
        context: "queue",
      },
    })
    await first.close()

    const reopened = await open(cells)

    expect(reopened.report.reason).toBe("opened")
    expect(reopened.report.ephemeral).toBeUndefined()
    expect((await reopened.settings()).deviceId).toBe(deviceId)
    expect((await reopened.settings()).bearerToken).toBe("token")
    expect((await reopened.albums()).map((entry) => entry.title)).toEqual(["Low"])
    expect(await reopened.offlinePins()).toHaveLength(1)
    expect(await reopened.offlineMedia()).toMatchObject([
      { trackId: "track-1", albumIds: ["album-1"], candidateId: "candidate-1" },
    ])
    expect(await reopened.outbox()).toHaveLength(1)
  })

  test("an account switch removes old optional settings instead of patching them through", async () => {
    const database = await open(new Map())
    await database.writeSettings({
      accountId: "account-1",
      bearerToken: "token-1",
      resumeToken: "resume-1",
      syncNotices: [
        {
          id: "notice-1",
          kind: "dropped",
          writeId: "write-1",
          reason: "rejected",
        },
      ],
    })

    await database.writeSettings({
      accountId: "account-2",
      accountName: "Second",
      accountIsDefault: false,
      accountCreatedAt: "now",
      bearerToken: "token-2",
      deviceId: "device-2",
      deviceName: "Browser",
    })

    expect(await database.settings()).toMatchObject({
      accountId: "account-2",
      bearerToken: "token-2",
    })
    expect((await database.settings()).resumeToken).toBeUndefined()
    expect((await database.settings()).syncNotices).toBeUndefined()
  })

  test("updates a row in place rather than duplicating it", async () => {
    const database = await open(new Map())
    await database.putAlbum(album("album-1", 1))

    await database.putAlbum(album("album-1", 2, "Renamed"))

    const stored = await database.albums()
    expect(stored).toHaveLength(1)
    expect(stored[0]?.title).toBe("Renamed")
  })

  test("a cleared session removes its former cursor and current track across reopen", async () => {
    const cells = new Map<string, string>()
    const database = await open(cells)
    const session = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "now",
      queue: ["track-1"],
      cursor: 0,
      currentTrackId: "track-1",
    }
    await database.putSession(session)
    const { cursor: _cursor, currentTrackId: _currentTrackId, ...cleared } = session
    await database.putSession({ ...cleared, queue: [], revision: 2 })
    expect((await database.session(session.id))?.currentTrackId).toBeUndefined()
    expect((await database.session(session.id))?.cursor).toBeUndefined()
    await database.close()
    const reopened = await open(cells)
    expect((await reopened.session(session.id))?.currentTrackId).toBeUndefined()
    expect((await reopened.session(session.id))?.cursor).toBeUndefined()
    expect((await reopened.session(session.id))?.queue).toEqual([])
  })

  test("a same-revision pull repairs obsolete optional session fields", async () => {
    const cells = new Map<string, string>()
    const database = await open(cells)
    const snapshot = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 2,
      updatedAt: "now",
      queue: [],
    }
    // Simulate an earlier deep-merged snapshot, then reopen as the production lock does.
    await database.putSession({ ...snapshot, cursor: 0, currentTrackId: "track-1" })
    await database.close()
    const reopened = await open(cells)
    expect(await reopened.sessions()).toEqual([
      { ...snapshot, cursor: 0, currentTrackId: "track-1" },
    ])
    expect(await reopened.applyRemoteSessions([snapshot], await reopened.beginSessionList())).toBe(
      1,
    )
    expect(await reopened.session(snapshot.id)).toEqual(snapshot)
    expect(await reopened.applyRemoteSessions([snapshot], await reopened.beginSessionList())).toBe(
      0,
    )
  })

  test("a complete offline pin snapshot removes an omitted error", async () => {
    const cells = new Map<string, string>()
    const database = await open(cells)
    const pin = { id: "album-1", albumId: "album-1", pinnedAt: 1, generation: 1 }
    await database.putOfflinePin({ ...pin, lastError: "interrupted download" })
    await database.putOfflinePin({ ...pin, generation: 2 })
    await database.close()
    const reopened = await open(cells)
    expect(await reopened.offlinePin(pin.id)).toEqual({ ...pin, generation: 2 })
  })

  test("a single session event preserves durable queued intent across worker reopens", async () => {
    const cells = new Map<string, string>()
    const first = await open(cells)
    const snapshot = {
      id: "session-1",
      name: "Browser",
      hostDeviceId: "device-1",
      repeat: RpcRepeatMode.Off,
      shuffle: false,
      queue: [],
      transport: RpcTransport.Stopped,
      positionMs: 0,
      volume: 100,
      reachable: true,
      revision: 1,
      updatedAt: "now",
    }
    await first.putSession(snapshot)
    const optimistic = await first.queueSessionCommand(
      snapshot,
      { _tag: "queue.add", payload: { trackIds: ["local-track"] } },
      "local-command",
    )
    await first.close()
    const reopened = await open(cells)
    const remote = { ...snapshot, revision: 3 }
    expect(await reopened.applyRemoteSession(remote)).toEqual({ status: "queued" })
    expect(await reopened.session(snapshot.id)).toEqual(optimistic)
    const pending = await reopened.outbox()
    expect(pending).toHaveLength(1)
    for (const entry of pending) await reopened.dequeue(entry.id)
    await reopened.close()
    const reconciled = await open(cells)
    expect(await reconciled.applyRemoteSession(remote)).toEqual({
      status: "applied",
      session: remote,
    })
    await reconciled.close()
    const final = await open(cells)
    expect(await final.session(snapshot.id)).toEqual(remote)
  })

  test("removes what it says it removed", async () => {
    const database = await open(new Map())
    await database.putAlbum(album("album-1"))

    expect(await database.removeAlbum("album-1")).toBe(true)
    expect(await database.albums()).toHaveLength(0)
    expect(await database.album("album-1")).toBeUndefined()
  })
})

test("tags survive a real persisted album snapshot and reopen", async () => {
  const cells = new Map<string, string>()
  const first = await open(cells)
  const tagged = { ...album("tagged"), tags: ["favorite"] }
  await first.putAlbum(tagged)
  await first.applyRemoteAlbums([{ ...tagged, revision: 2 }])
  await first.close()
  const reopened = await open(cells)
  expect((await reopened.albums())[0]?.tags).toEqual(["favorite"])
  await reopened.close()
})

test("current-v2 session defaults and retired pending intent survive real-WASM reopen", async () => {
  const cells = new Map<string, string>()
  const first = await open(cells)
  const existing = JSON.parse(
    JSON.stringify({
      id: "v2-session",
      name: "Existing",
      hostDeviceId: "device-1",
      queue: ["a", "a", "b"],
      cursor: 1,
      currentTrackId: "a",
      transport: "paused",
      positionMs: 42000,
      volume: 50,
      revision: 7,
      updatedAt: "now",
      reachable: false,
    }),
  )
  await first.putSession(existing)
  const pending = JSON.parse(
    JSON.stringify({
      id: "old",
      commandId: "old",
      createdAt: "now",
      attempts: 0,
      kind: "session.command",
      sessionId: "v2-session",
      baseRevision: 7,
      command: { _tag: "queue.shuffle", payload: {} },
    }),
  )
  await first.enqueue(pending)
  await first.close()
  const reopened = await open(cells)
  expect(await reopened.session("v2-session")).toMatchObject({
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: ["a", "a", "b"],
    cursor: 1,
    positionMs: 42000,
  })
  expect(await reopened.outbox()).toEqual([pending])
  await reopened.close()
})

test("current-v2 interrupted receipts do not duplicate queue additions after defaults and reopen", async () => {
  const cells = new Map<string, string>()
  const first = await open(cells)
  const raw = JSON.parse(
    JSON.stringify({
      id: "v2-add",
      name: "Existing",
      hostDeviceId: "device-1",
      queue: ["a", "b"],
      cursor: 0,
      currentTrackId: "a",
      streamPath: "/stream/a",
      transport: "stopped",
      positionMs: 0,
      volume: 50,
      revision: 2,
      updatedAt: "now",
      reachable: false,
    }),
  )
  const command = { _tag: "queue.add", payload: { trackIds: ["b"] } } as const
  await first.putSession(raw)
  await first.enqueue({
    id: "interrupted-add",
    commandId: "interrupted-add",
    createdAt: "now",
    attempts: 0,
    kind: "session.command",
    sessionId: "v2-add",
    baseRevision: 1,
    resultFingerprint: JSON.stringify(
      raw,
      Object.keys(raw).sort((left, right) => left.localeCompare(right)),
    ),
    command: { ...command, payload: { trackIds: [...command.payload.trackIds] } },
  })
  await first.close()
  const reopened = await open(cells)
  const intent = { _tag: "queue.add", payload: { trackIds: ["b"] } } as const
  const publicCommand = { ...intent, payload: { trackIds: [...intent.payload.trackIds] } }
  expect(
    (await reopened.previewSessionCommand("v2-add", publicCommand, "interrupted-add")).replayed,
  ).toBe(true)
  const current = await reopened.session("v2-add")
  if (current === undefined) throw new Error("session missing")
  const repaired = await reopened.queueSessionCommand(current, publicCommand, "interrupted-add")
  expect(repaired.queue).toEqual(["a", "b"])
  await reopened.close()
})

test("a durable sleep replacement and cancellation fence an old backstop after worker reopen", async () => {
  const cells = new Map<string, string>()
  const session: RpcSession = {
    id: "bedroom",
    name: "Bedroom",
    hostDeviceId: "device-1",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: ["track"],
    cursor: 0,
    transport: RpcTransport.Playing,
    positionMs: 0,
    volume: 70,
    reachable: true,
    revision: 3,
    updatedAt: "2026-11-24T11:00:00Z",
  }
  const original = { id: "old", deadline: "2026-11-24T11:30:00Z", fadeSeconds: 10 }
  const replacement = { ...original, id: "later", deadline: "2026-11-24T12:00:00Z" }
  const first = await open(cells)
  await first.applyRemoteSession({ ...session, sleepTimer: original })
  await first.queueSessionCommand(
    session,
    { _tag: "queue.add", payload: { trackIds: ["queued"] } },
    "append",
  )
  await first.close()
  const pulling = await open(cells)
  await pulling.applyRemoteSessions(
    [{ ...session, sleepTimer: replacement, revision: 5 }],
    await pulling.beginSessionList(),
  )
  // An event and command acknowledgement in flight before the replacement cannot undo it.
  await pulling.applyRemoteSession({ ...session, sleepTimer: original, revision: 4 })
  await pulling.close()
  const second = await open(cells)
  expect((await second.session(session.id))?.sleepTimer).toEqual(replacement)
  await expect(
    second.previewSessionCommand(
      session.id,
      { _tag: "transport.stop", payload: { sleepTimerId: original.id } },
      "sleep:old",
    ),
  ).rejects.toThrow("sleep timer no longer armed")
  expect((await second.session(session.id))?.queue).toEqual(["track", "queued"])
  const cancel = await second.applyRemoteSession({ ...session, revision: 6 })
  expect(cancel.status).toBe("queued")
  const [entry] = await second.outbox()
  if (!entry) throw new Error("missing append")
  await second.applySessionVerdict(
    { ...session, sleepTimer: original, revision: 4, queue: ["track", "queued"] },
    entry.id,
  )
  await second.dequeue(entry.id)
  await second.close()
  const final = await open(cells)
  expect(await final.session(session.id)).not.toHaveProperty("sleepTimer")
  expect((await final.session(session.id))?.transport).toBe(RpcTransport.Playing)
  await final.close()
})

test("retirement survives a worker restart before the Stop verdict arrives", async () => {
  const cells = new Map<string, string>()
  const first = await open(cells)
  const playing: RpcSession = {
    id: "desk",
    name: "Desk",
    hostDeviceId: "host",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: ["song"],
    cursor: 0,
    transport: RpcTransport.Playing,
    positionMs: 0,
    volume: 100,
    reachable: true,
    revision: 1,
    updatedAt: "2026-01-01T12:00:00Z",
  }
  await first.putSession(playing)
  await first.queueSessionCommand(
    playing,
    { _tag: "transport.stop", payload: {} },
    "stop-directive",
  )
  await first.applySessionRetirement(playing.id)
  await first.close()
  const second = await open(cells)
  const [entry] = await second.outbox()
  if (!entry) throw new Error("expected durable Stop command")
  expect(await second.sessions()).toEqual([])
  expect(
    await second.settleOutbox(entry.id, {
      _tag: "Settle",
      verdict: {
        _tag: "SessionAccepted",
        session: { ...playing, revision: 2, transport: RpcTransport.Stopped },
      },
    }),
  ).toMatchObject({ outcome: "pushed" })
  await second.close()
  const offline = await open(cells)
  expect(await offline.applyRemoteSessions([playing], await offline.beginSessionList())).toBe(0)
  expect(await offline.sessions()).toEqual([])
  expect(await offline.outbox()).toEqual([])
  await offline.close()
})

test("a schema 8 reopen upgrades without losing pending writes and stores no marker in playable sessions", async () => {
  const cells = new Map<string, string>()
  const v8 = await open(cells, undefined, {}, 8)
  const playing: RpcSession = {
    id: "desk",
    name: "Desk",
    hostDeviceId: "host",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: ["song"],
    cursor: 0,
    transport: RpcTransport.Playing,
    positionMs: 0,
    volume: 100,
    reachable: true,
    revision: 1,
    updatedAt: "2026-01-01T12:00:00Z",
  }
  const armed = {
    ...playing,
    sleepTimer: { id: "timer", deadline: "2099-07-03T00:00:10Z", fadeSeconds: 5 },
  }
  await v8.putSession(armed)
  await v8.queueSessionCommand(
    armed,
    { _tag: "volume.set", payload: { volume: 80 } },
    "pending-volume",
  )
  await v8.queueListen({
    id: "01M0K000000000000000000001",
    trackId: "song",
    deviceId: "host",
    listenedAt: playing.updatedAt,
    completed: true,
    context: "queue",
  })
  await v8.close()
  const seeded = await open(cells, undefined, {}, 8)
  const pending = await seeded.outbox()
  expect(pending).toHaveLength(2)
  await seeded.close()
  const upgraded = await open(cells)
  expect(upgraded.report).toMatchObject({ reason: "migrated", fromVersion: 8, version: 9 })
  expect(await upgraded.outbox()).toEqual(pending)
  expect(await upgraded.session(playing.id)).toMatchObject({
    transport: RpcTransport.Playing,
    sleepTimer: armed.sleepTimer,
    volume: 80,
  })
  await upgraded.applySessionRetirement(playing.id)
  await upgraded.close()
  const handle = await createProseqlEngine({
    wasm,
    storageHost: createWebStorageEngineStorageHost({
      storage: storageBackedBy(cells),
      keyPrefix: "pyxis-test:",
    }),
  })
  expect(await handle.engine.sessions.all()).toEqual([])
  expect(await handle.engine.retiredSessions.all()).toEqual([{ id: "desk" }])
  await handle.engine.close()
  const reopened = await open(cells)
  expect(await reopened.applyRemoteSessions([playing], await reopened.beginSessionList())).toBe(0)
  expect(await reopened.sessions()).toEqual([])
  expect(await reopened.outbox()).toEqual(pending)
  await reopened.close()
})

test("a list fence survives refresh and protects a same-revision presence event", async () => {
  const cells = new Map<string, string>()
  const first = await open(cells)
  const snapshot: RpcSession = {
    id: "desk",
    name: "Desk",
    hostDeviceId: "host",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: [],
    transport: RpcTransport.Stopped,
    positionMs: 0,
    volume: 100,
    reachable: false,
    revision: 1,
    updatedAt: "2026-01-01T12:00:00Z",
  }
  await first.putSession(snapshot)
  const token = await first.beginSessionList()
  await first.close()
  const socket = await open(cells)
  const reachable = { ...snapshot, reachable: true }
  expect(await socket.applyRemoteSession(reachable)).toMatchObject({ status: "applied" })
  await socket.close()
  const response = await open(cells)
  expect(await response.applyRemoteSessions([snapshot], token)).toBe("superseded")
  expect(await response.session(snapshot.id)).toMatchObject(reachable)
  await response.close()
})
