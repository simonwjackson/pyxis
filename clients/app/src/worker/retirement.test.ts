// @vitest-environment node
/// Core retirement with the real worker against two real cores (U72, D59).
///
/// A phone's worker is bound to core A. A is switched off for good with listens still
/// queued, one of them already committed by A (its answer was lost). A person continues
/// the phone on core B; the worker switches to B, drains every listen exactly once, and
/// keeps its album and its pinned offline music.
import { afterAll, describe, expect, test } from "vitest"
import { createWorkerRpc } from "../rpc/client"
import type { WorkerOutboxEntry } from "./contract"
import { sync } from "./sync"
import { open } from "./testing/proseql-fixtures"
import { eventually, type Grant, HAVE_PYXIS, pair, RealCore } from "./testing/real-core"

const cores: RealCore[] = []
afterAll(() => {
  for (const core of cores) core.destroy()
})

function listen(
  id: string,
  deviceId: string,
): Extract<WorkerOutboxEntry, { kind: "listen.append" }>["event"] {
  return {
    id,
    trackId: "track-1",
    albumId: "album-1",
    deviceId,
    listenedAt: "2026-12-20T10:00:00Z",
    playedMs: 1000,
    completed: true,
    context: "album",
  }
}

async function journal(core: RealCore, token: string): Promise<string[]> {
  const page = await core.rpc("listen.journal.list", { limit: 100 }, token)
  const events = (page.value as { events: { event: { id: string } }[] }).events
  return events.map((entry) => entry.event.id).sort()
}

describe.skipIf(!HAVE_PYXIS)("a client whose core is retired", () => {
  test("continues on a surviving core, drains once and keeps its pinned music", async () => {
    const a = new RealCore("a")
    const b = new RealCore("b")
    cores.push(a, b)
    await Promise.all([a.start(), b.start()])
    const phone = await a.claim()
    const onB = await b.claim()
    await pair(a, b)

    // The worker, bound to A.
    const cells = new Map<string, string>()
    let worker = await open(cells, undefined, {}, 9)
    await worker.writeSettings({
      accountId: phone.account.id,
      accountName: phone.account.name,
      accountIsDefault: phone.account.isDefault,
      accountCreatedAt: phone.account.createdAt,
      deviceId: phone.device.id,
      deviceName: phone.device.name,
      bearerToken: phone.bearerToken,
    })
    const added = await a.rpc(
      "library.album.add",
      {
        title: "Geogaddi",
        artist: "Boards of Canada",
        year: 2002,
        sourceReference: { pluginId: "ytmusic", externalId: "OLAK-geogaddi" },
        tracks: [{ id: "track-1", title: "Music Is Math", artist: "Boards of Canada" }],
      },
      phone.bearerToken,
    )
    const albumId = (added.value as { id: string }).id
    const onA = () => createWorkerRpc({ origin: a.origin, token: phone.bearerToken })
    await sync(worker, onA())
    expect((await worker.albums()).map((row) => row.id)).toEqual([albumId])
    const pin = { id: albumId, albumId, pinnedAt: 1, generation: 1 }
    const medium = {
      id: "track-1",
      trackId: "track-1",
      albumIds: [albumId],
      candidateId: "candidate-1",
      candidateUrl: `${a.origin}/stream/track-1`,
      bytes: 1234,
      contentType: "audio/mpeg",
      cachedAt: 1,
    }
    await worker.putOfflinePin(pin)
    await worker.putOfflineMedium(medium)

    const [l1, l2, l3] = [
      "01KD0000000000000000000001",
      "01KD0000000000000000000002",
      "01KD0000000000000000000003",
    ]
    await worker.queueListen(listen(l1, phone.device.id))
    expect((await sync(worker, onA())).pushed).toBe(1)
    await worker.queueListen(listen(l2, phone.device.id))
    await worker.queueListen(listen(l3, phone.device.id))
    // A commits L2, but its answer never reaches the phone.
    const lost = await a.rpc(
      "listen.events.append",
      { events: [listen(l2, phone.device.id)] },
      phone.bearerToken,
    )
    expect(lost.status).toBe("ready")
    await eventually("B holds L1 and L2", async () => {
      const held = await journal(b, onB.bearerToken)
      return held.includes(l1) && held.includes(l2)
    })
    a.destroy()

    // A person issues a code on B; the phone continues as itself.
    let continued: { status: string; value: unknown } = {
      status: "unknownDevice",
      value: undefined,
    }
    await eventually("B continues the phone", async () => {
      const code = await b.rpc("auth.pairing.create", {}, onB.bearerToken)
      continued = await b.rpc("auth.device.continue", {
        code: (code.value as { code: string }).code,
        deviceId: phone.device.id,
      })
      return continued.status === "ready"
    })
    const grant = continued.value as Grant
    expect(grant.device.id).toBe(phone.device.id)
    await worker.rebindCore({
      origin: b.origin,
      bearerToken: grant.bearerToken,
      accountId: grant.account.id,
      accountName: grant.account.name,
      accountIsDefault: grant.account.isDefault,
      accountCreatedAt: grant.account.createdAt,
      deviceId: grant.device.id,
      deviceName: grant.device.name,
    })

    await worker.close()
    worker = await open(cells)
    const settings = await worker.settings()
    expect(settings).toMatchObject({
      coreOrigin: b.origin,
      federatedAccount: expect.stringMatching(/^[0-9a-f]{64}$/),
      albumBaseline: true,
    })
    expect(worker.report).toMatchObject({ reason: "migrated", fromVersion: 9, version: 10 })
    const onSurvivor = () =>
      createWorkerRpc({ origin: settings.coreOrigin ?? "", token: settings.bearerToken ?? "" })
    const drained = await sync(worker, onSurvivor())
    expect(drained.failure).toBeUndefined()
    expect(drained.pushed).toBe(2)
    expect(drained.dropped).toEqual([])
    expect(await worker.outbox()).toEqual([])
    expect(await journal(b, onB.bearerToken)).toEqual([l1, l2, l3])
    // Nothing left to send, nothing removed by the switch.
    expect((await sync(worker, onSurvivor())).pushed).toBe(0)
    expect(await journal(b, onB.bearerToken)).toEqual([l1, l2, l3])
    expect((await worker.albums()).map((row) => row.id)).toEqual([albumId])
    expect(await worker.offlinePin(albumId)).toEqual(pin)
    expect(await worker.offlineMedium("track-1")).toEqual(medium)
    await worker.close()
    worker = await open(cells)
    expect(await worker.settings()).toMatchObject({
      coreOrigin: b.origin,
      federatedAccount: settings.federatedAccount,
      albumBaseline: false,
    })
    await worker.close()
  }, 120_000)
})
