/// The four changed storage modules in testing/09bc032 are from
/// 09bc032c29676083278e34a65bc49f4013be4fa7, with import paths and order adjusted only.
/// Test the previous reader itself, not the current reader with a version override.
import { createWebStorageEngineStorageHost } from "@proseql/engine/browser"
import { expect, test } from "vitest"
import { RpcRepeatMode, RpcTransport } from "../../../../contracts/generated/pyxis"
import { openWorkerDatabase as openPrevious } from "./testing/09bc032/database"
import { createProseqlEngine as previousEngine } from "./testing/09bc032/proseql-engine"
import { engineWasm, open, storageBackedBy } from "./testing/proseql-fixtures"

test("09bc032 reopens bound settings and both queued write kinds without a reset", async () => {
  const cells = new Map<string, string>()
  const current = await open(cells)
  const binding = {
    coreOrigin: "https://survivor.invalid",
    federatedAccount: "a".repeat(64),
    albumBaseline: true,
  }
  const identity = { deviceId: "phone", bearerToken: "token", accountId: "local" }
  await current.writeSettings({ ...identity, ...binding })
  await current.queueListen({
    id: "listen",
    trackId: "track",
    deviceId: "phone",
    listenedAt: "2026-12-20T10:00:00Z",
    completed: true,
    context: "queue",
  })
  const session = {
    id: "session",
    name: "Browser",
    hostDeviceId: "phone",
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
  await current.putSession(session)
  const queued = await current.queueSessionCommand(
    session,
    { _tag: "queue.add", payload: { trackIds: ["track"] } },
    "command",
  )
  const pending = await current.outbox()
  expect(pending.map((row) => row.kind).sort()).toEqual(["listen.append", "session.command"])
  expect(await current.settings()).toMatchObject(binding)
  await current.close()
  const before = new Map(cells)
  const previous = await openPrevious(
    await previousEngine({
      wasm: engineWasm(),
      storageHost: createWebStorageEngineStorageHost({
        storage: storageBackedBy(cells),
        keyPrefix: "pyxis-test:",
      }),
    }),
  )
  expect(previous.report).toMatchObject({ reason: "opened", version: 9 })
  expect(await previous.settings()).toMatchObject(identity)
  expect(await previous.session(session.id)).toEqual(queued)
  expect(await previous.outbox()).toEqual(pending)
  await previous.close()
  expect(cells).toEqual(before)
  const again = await open(cells)
  expect(await again.settings()).toMatchObject(binding)
  expect(await again.outbox()).toEqual(pending)
  await again.close()
})
