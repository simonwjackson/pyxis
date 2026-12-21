/// An unchanged client built from 484fac2 against one core with federation off. The
/// worker modules are imported from that checkout (`CLIENT_ROOT`), so no line of the
/// client under test comes from this branch.
///
/// Input: CLIENT_ROOT and ORIGIN in the environment. Output: one JSON line on stdout.

interface Report {
  readonly pulled: number
  readonly pushed: number
  readonly dropped: readonly unknown[]
  readonly failure?: string
}
interface Db {
  writeSettings(patch: Record<string, unknown>): Promise<unknown>
  queueListen(event: Record<string, unknown>): Promise<void>
  albums(): Promise<readonly { id: string }[]>
  sessions(): Promise<readonly { id: string }[]>
  outbox(): Promise<readonly unknown[]>
}
interface DatabaseModule {
  openWorkerDatabase(options: { engine: unknown }): Promise<Db>
  createMemoryEngine(): unknown
}
interface SyncModule {
  sync(db: Db, rpc: unknown): Promise<Report>
}
interface RpcModule {
  createWorkerRpc(config: { origin: string; token: string }): unknown
}

const root = process.env.CLIENT_ROOT ?? ""
const coreOrigin = process.env.ORIGIN ?? ""
const worker = `${root}/clients/app/src`
const database = (await import(`${worker}/worker/database.ts`)) as DatabaseModule
const { sync } = (await import(`${worker}/worker/sync.ts`)) as SyncModule
const { createWorkerRpc } = (await import(`${worker}/rpc/client.ts`)) as RpcModule
const { RPC_CONTRACT_ID } = (await import(`${root}/contracts/generated/pyxis.ts`)) as {
  RPC_CONTRACT_ID: string
}

async function rpc(tag: string, payload: unknown, bearer?: string) {
  const response = await fetch(`${coreOrigin}/rpc`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-pyxis-contract": RPC_CONTRACT_ID,
      ...(bearer ? { authorization: `Bearer ${bearer}` } : {}),
    },
    body: JSON.stringify({ _tag: tag, payload }),
  })
  return ((await response.json()) as { outcome: { status: string; value: unknown } }).outcome
}

const claimed = await rpc("auth.device.claim", { name: "legacy phone" })
const grant = claimed.value as {
  bearerToken: string
  device: { id: string; name: string }
  account: { id: string; name: string; isDefault: boolean; createdAt: string }
}
const added = await rpc(
  "library.album.add",
  {
    title: "Legacy Album",
    artist: "Matrix Artist",
    tracks: [{ id: "legacy-t1", title: "Legacy One", artist: "Matrix Artist" }],
  },
  grant.bearerToken,
)
const session = await rpc("session.create", { name: "legacy session" }, grant.bearerToken)
const db = await database.openWorkerDatabase({ engine: database.createMemoryEngine() })
await db.writeSettings({
  accountId: grant.account.id,
  accountName: grant.account.name,
  accountIsDefault: grant.account.isDefault,
  accountCreatedAt: grant.account.createdAt,
  deviceId: grant.device.id,
  deviceName: grant.device.name,
  bearerToken: grant.bearerToken,
})
const client = () => createWorkerRpc({ origin: coreOrigin, token: grant.bearerToken })
const first = await sync(db, client())
const ids = [
  "01KMXEGACY0000000000000001",
  "01KMXEGACY0000000000000002",
  "01KMXEGACY0000000000000003",
]
for (const id of ids) {
  await db.queueListen({
    id,
    trackId: "legacy-t1",
    deviceId: grant.device.id,
    listenedAt: "2026-12-20T12:00:00Z",
    playedMs: 10_000,
    completed: true,
    context: "album",
  })
}
const pushed = await sync(db, client())
const again = await sync(db, client())
const journal = await rpc("listen.journal.list", { limit: 100 }, grant.bearerToken)
const held = (journal.value as { events: { event: { id: string } }[] }).events.map(
  (e) => e.event.id,
)
console.log(
  JSON.stringify({
    contract: RPC_CONTRACT_ID,
    claim: claimed.status,
    albumAdd: added.status,
    sessionCreate: session.status,
    firstSync: { pulled: first.pulled, failure: first.failure ?? null },
    albums: (await db.albums()).length,
    sessions: (await db.sessions()).length,
    pushed: pushed.pushed,
    dropped: pushed.dropped.length,
    secondPass: again.pushed,
    outbox: (await db.outbox()).length,
    journalEachOnce: ids.every((id) => held.filter((h) => h === id).length === 1),
  }),
)
process.exit(0)

export {}
