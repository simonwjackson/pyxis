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

import { createWebStorageEngineStorageHost } from "@proseql/engine/browser"
import { beforeAll, describe, expect, test } from "vitest"
import { RpcRepeatMode, type RpcSession, RpcTransport } from "../../../../contracts/generated/pyxis"
import { openWorkerDatabase } from "./database"
import { createProseqlEngine } from "./proseql-engine"
import {
  album,
  engineWasm,
  open,
  sharedMedium,
  sharedTrack,
  signal,
  storageBackedBy,
} from "./testing/proseql-fixtures"

beforeAll(() => {
  engineWasm()
})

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
      wasm: engineWasm(),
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
})
