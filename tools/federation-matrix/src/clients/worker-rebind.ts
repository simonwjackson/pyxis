/// The current worker against real cores: bound to core A, A is destroyed with listens
/// still queued (one already committed by A, its answer lost); a person continues the
/// phone on survivor B; the worker rebinds to B and drains each listen exactly once.
///
/// Input: one JSON argument (see `Input`). Output: one JSON line on stdout.

import { rmSync } from "node:fs"
import { createWorkerRpc } from "../../../../clients/app/src/rpc/client"
import { createMemoryEngine, openWorkerDatabase } from "../../../../clients/app/src/worker/database"
import { sync } from "../../../../clients/app/src/worker/sync"

interface Input {
  readonly a: { origin: string; device: string; deviceId: string; pid: number; stateDir: string }
  readonly b: { origin: string; device: string }
  readonly c: { origin: string; api: string }
  readonly account: { id: string; name: string; isDefault: boolean; createdAt: string }
  readonly ids: string[]
}

const input = JSON.parse(process.argv[2] ?? "{}") as Input

async function rpc(origin: string, tag: string, payload: unknown, bearer?: string) {
  const response = await fetch(`${origin}/rpc`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-pyxis-contract": "pyxis-rpc-v4",
      ...(bearer ? { authorization: `Bearer ${bearer}` } : {}),
    },
    body: JSON.stringify({ _tag: tag, payload }),
  })
  return ((await response.json()) as { outcome: { status: string; value: unknown } }).outcome
}

function listen(id: string) {
  return {
    id,
    trackId: "m1-t1",
    deviceId: input.a.deviceId,
    listenedAt: "2026-12-20T12:00:00Z",
    playedMs: 31_000,
    completed: true,
    context: "album",
  }
}

async function journal(origin: string, bearer: string): Promise<string[]> {
  const page = await rpc(origin, "listen.journal.list", { limit: 1000 }, bearer)
  return (page.value as { events: { event: { id: string } }[] }).events.map((e) => e.event.id)
}

async function waitFor(check: () => Promise<boolean>, ms: number): Promise<boolean> {
  const deadline = Date.now() + ms
  while (Date.now() < deadline) {
    if (await check().catch(() => false)) return true
    await new Promise((wake) => setTimeout(wake, 200))
  }
  return false
}

const [l1, l2, l3] = input.ids as [string, string, string]
const worker = await openWorkerDatabase({ engine: createMemoryEngine() })
await worker.writeSettings({
  accountId: input.account.id,
  accountName: input.account.name,
  accountIsDefault: input.account.isDefault,
  accountCreatedAt: input.account.createdAt,
  deviceId: input.a.deviceId,
  deviceName: "a-device",
  bearerToken: input.a.device,
})
const onA = () => createWorkerRpc({ origin: input.a.origin, token: input.a.device })
const firstPull = await sync(worker, onA())
const albumsBefore = (await worker.albums()).length
await worker.queueListen(listen(l1))
const pushedToA = (await sync(worker, onA())).pushed
await worker.queueListen(listen(l2))
await worker.queueListen(listen(l3))
// A commits L2, but its answer never reaches the phone.
const lost = await rpc(
  input.a.origin,
  "listen.events.append",
  { events: [listen(l2)] },
  input.a.device,
)
const replicated = await waitFor(async () => {
  const held = await journal(input.c.origin, input.c.api)
  return held.includes(l1) && held.includes(l2)
}, 60_000)
// A is destroyed: SIGKILL and its state directory deleted.
process.kill(input.a.pid, "SIGKILL")
await new Promise((wake) => setTimeout(wake, 500))
rmSync(input.a.stateDir, { recursive: true, force: true })

interface Grant {
  bearerToken: string
  device: { id: string; name: string }
  account: Input["account"]
}
const continuation: { grant?: Grant } = {}
await waitFor(async () => {
  const code = await rpc(input.b.origin, "auth.pairing.create", {}, input.b.device)
  const continued = await rpc(input.b.origin, "auth.device.continue", {
    code: (code.value as { code: string }).code,
    deviceId: input.a.deviceId,
  })
  if (continued.status === "ready") continuation.grant = continued.value as Grant
  return continuation.grant !== undefined
}, 60_000)
const g = continuation.grant
if (!g) throw new Error("B did not continue the device")
const settings = await worker.rebindCore({
  origin: input.b.origin,
  bearerToken: g.bearerToken,
  accountId: g.account.id,
  accountName: g.account.name,
  accountIsDefault: g.account.isDefault,
  accountCreatedAt: g.account.createdAt,
  deviceId: g.device.id,
  deviceName: g.device.name,
})
const onB = () =>
  createWorkerRpc({ origin: settings.coreOrigin ?? "", token: settings.bearerToken ?? "" })
const drained = await sync(worker, onB())
const again = await sync(worker, onB())
const onBJournal = await journal(input.b.origin, g.bearerToken)
const cHolds = await waitFor(async () => {
  const held = await journal(input.c.origin, input.c.api)
  return [l1, l2, l3].every((id) => held.filter((h) => h === id).length === 1)
}, 60_000)
const count = (ids: string[], id: string) => ids.filter((h) => h === id).length
console.log(
  JSON.stringify({
    firstPull: firstPull.pulled,
    albumsBefore,
    pushedToA,
    lostCommit: lost.status,
    replicatedBeforeDestroy: replicated,
    sameDevice: g.device.id === input.a.deviceId,
    drained: {
      pushed: drained.pushed,
      dropped: drained.dropped.length,
      failure: drained.failure ?? null,
    },
    secondPass: again.pushed,
    outboxEmpty: (await worker.outbox()).length === 0,
    albumsAfter: (await worker.albums()).length,
    onB: [l1, l2, l3].map((id) => count(onBJournal, id)),
    cHoldsEachOnce: cHolds,
    federatedAccountKept: /^[0-9a-f]{64}$/.test((await worker.settings()).federatedAccount ?? ""),
  }),
)
process.exit(0)
