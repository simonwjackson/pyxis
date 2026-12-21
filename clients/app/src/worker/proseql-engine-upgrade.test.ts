/// The real ProseQL engine: tags, session defaults and retired intent through a real reopen.

import { createWebStorageEngineStorageHost } from "@proseql/engine/browser"
import { beforeAll, expect, test } from "vitest"
import { RpcRepeatMode, type RpcSession, RpcTransport } from "../../../../contracts/generated/pyxis"
import { createProseqlEngine } from "./proseql-engine"
import { album, engineWasm, open, storageBackedBy } from "./testing/proseql-fixtures"

beforeAll(() => {
  engineWasm()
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
  expect(upgraded.report).toMatchObject({ reason: "migrated", fromVersion: 8, version: 10 })
  expect(await upgraded.outbox()).toEqual(pending)
  expect(await upgraded.session(playing.id)).toMatchObject({
    transport: RpcTransport.Playing,
    sleepTimer: armed.sleepTimer,
    volume: 80,
  })
  await upgraded.applySessionRetirement(playing.id)
  await upgraded.close()
  const handle = await createProseqlEngine({
    wasm: engineWasm(),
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
