/// Playback sessions across real cores: one host per session, an explicit handoff pulled
/// by the target, kill -9 around its acknowledgements, two targets claiming one session,
/// and limit A (a takeover from an unreachable host waits while everything else works).

import { eventually, sleep } from "../core"
import type { Node } from "./node"
import { Watch } from "./realtime"
import { collect, eventId, listenEvent, type World } from "./world"

const SCOPE = "acct1"

async function hostSession(
  host: Node,
  name: string,
  tracks: string[],
): Promise<{ id: string; socket: Watch }> {
  const socket = new Watch(host, SCOPE, ["sessions"])
  await socket.opened
  const created = (await host.must(SCOPE, "session.create", { name })) as { id: string }
  await host.must(
    SCOPE,
    "session.command.run",
    {
      sessionId: created.id,
      command: { _tag: "queue.add", payload: { trackIds: tracks } },
    },
    ["applied"],
  )
  await host.must(
    SCOPE,
    "session.command.run",
    {
      sessionId: created.id,
      command: { _tag: "transport.play", payload: {} },
    },
    ["applied"],
  )
  return { id: created.id, socket }
}

/// The scope's device on `node`, connected: a handoff target must be reachable on its core.
async function connected(node: Node): Promise<Watch> {
  const socket = new Watch(node, SCOPE, ["sessions"])
  await socket.opened
  return socket
}

async function queueOf(node: Node, session: string): Promise<string[] | null> {
  const listed = await node.rpc(SCOPE, "session.list", { includeUnreachable: true })
  const found = (listed.value as { id: string; queue: string[] }[] | undefined)?.find(
    (s) => s.id === session,
  )
  return found ? found.queue : null
}

async function handoff(node: Node, source: string, target: string): Promise<string> {
  const outcome = await node.rpc(SCOPE, "session.handoff", {
    sessionId: source,
    targetSessionId: target,
  })
  return outcome.status
}

/// Wait until a core lists another core's session as a view.
async function sees(node: Node, session: string) {
  await eventually(
    `${node.name} sees ${session}`,
    async () => (await queueOf(node, session)) !== null,
    60_000,
  )
}

/// Exactly one core holds the queue after the handoff settles.
async function settledOnce(
  source: Node,
  sourceId: string,
  target: Node,
  targetId: string,
  tracks: string[],
) {
  let state = { source: [] as string[] | null, target: [] as string[] | null }
  await eventually(
    "the handoff settles",
    async () => {
      const status = await handoff(target, sourceId, targetId)
      state = { source: await queueOf(source, sourceId), target: await queueOf(target, targetId) }
      return status !== "pending" && JSON.stringify(state.target) === JSON.stringify(tracks)
    },
    90_000,
  ).catch(() => undefined)
  const sourceEmpty = (state.source ?? []).length === 0
  const targetFull = JSON.stringify(state.target) === JSON.stringify(tracks)
  return { sourceEmpty, targetFull }
}

/// kill -9 the host or the target at points around the release and the accept.
export async function handoffKills(world: World) {
  const { b, c } = world.nodes
  const tracks = ["m1-t1", "m1-t2", "m1-t3"]
  const results = []
  for (const [victim, delay] of [
    ["host", 0],
    ["host", 150],
    ["host", 600],
    ["target", 0],
    ["target", 150],
    ["target", 600],
  ] as const) {
    const host = await hostSession(b, `kill ${victim} ${delay}`, tracks)
    let targetSocket = await connected(c)
    const target = (await c.must(SCOPE, "session.create", {
      name: `target ${victim} ${delay}`,
    })) as { id: string }
    await sees(c, host.id)
    const first = await handoff(c, host.id, target.id)
    await sleep(delay)
    const killed = victim === "host" ? b : c
    await killed.core.kill9()
    host.socket.close()
    targetSocket.close()
    await killed.boot()
    targetSocket = await connected(c)
    const socket = new Watch(b, SCOPE, ["sessions"])
    await socket.opened
    const settled = await settledOnce(b, host.id, c, target.id, tracks)
    socket.close()
    targetSocket.close()
    results.push({ victim, delayMs: delay, first, ...settled })
    await c.rpc(SCOPE, "session.retire", { sessionId: target.id })
    await b.rpc(SCOPE, "session.retire", { sessionId: host.id })
  }
  collect(world, "interrupt:handoff")
  return world.ev.verdict(
    "kill -9 around handoff acknowledgements: one host, never two",
    Object.fromEntries(
      results.map((r) => [`${r.victim}@${r.delayMs}ms`, r.sourceEmpty && r.targetFull]),
    ),
    results,
  )
}

/// Two targets ask for one session at once: one release, one `superseded`.
export async function concurrentClaims(world: World) {
  const { a, b, c } = world.nodes
  const tracks = ["m1-t2", "m1-t3"]
  const host = await hostSession(a, "contended", tracks)
  const targets = [await connected(b), await connected(c)]
  const tb = (await b.must(SCOPE, "session.create", { name: "claim b" })) as { id: string }
  const tc = (await c.must(SCOPE, "session.create", { name: "claim c" })) as { id: string }
  await Promise.all([sees(b, host.id), sees(c, host.id)])
  const [first, second] = await Promise.all([
    handoff(b, host.id, tb.id),
    handoff(c, host.id, tc.id),
  ])
  const finals: Record<string, string> = {}
  await eventually(
    "both claims are answered",
    async () => {
      finals.b = await handoff(b, host.id, tb.id)
      finals.c = await handoff(c, host.id, tc.id)
      return finals.b !== "pending" && finals.c !== "pending"
    },
    90_000,
  ).catch(() => undefined)
  const queues = {
    b: await queueOf(b, tb.id),
    c: await queueOf(c, tc.id),
    a: await queueOf(a, host.id),
  }
  const holders = [queues.b, queues.c].filter(
    (q) => JSON.stringify(q) === JSON.stringify(tracks),
  ).length
  host.socket.close()
  for (const t of targets) t.close()
  for (const [node, id] of [
    [a, host.id],
    [b, tb.id],
    [c, tc.id],
  ] as const)
    await node.rpc(SCOPE, "session.retire", { sessionId: id })
  collect(world, "interrupt:claims")
  return world.ev.verdict(
    "concurrent session claims: exactly one target wins",
    { exactlyOneHolder: holders === 1, hostEmptied: (queues.a ?? []).length === 0 },
    { first: [first, second], finals, holders },
  )
}

/// Limit A on real processes: C cannot reach the host B; C's takeover stays pending while
/// C creates, edits, records and plays; after the heal C holds the queue once.
export async function limitA(world: World) {
  const { b, c } = world.nodes
  const tracks = ["m1-t1", "m1-t3"]
  const host = await hostSession(b, "limit a", tracks)
  const targetSocket = await connected(c)
  const target = (await c.must(SCOPE, "session.create", { name: "limit a target" })) as {
    id: string
  }
  await sees(c, host.id)
  world.lab.cut("b", "c")
  world.lab.cut("a", "c")
  const pending: string[] = []
  const meanwhile: Record<string, string> = {}
  for (let n = 0; n < 5; n += 1) {
    pending.push(await handoff(c, host.id, target.id))
    await sleep(500)
  }
  const own = (await c.rpc(SCOPE, "session.create", { name: "own while waiting" })).status
  meanwhile.createSession = own
  const e = listenEvent(eventId("LA"), "m1-t1", 12_345)
  const appended = await c.append(SCOPE, [e])
  if (appended.status === "ready") world.ledger.ackListen(SCOPE, e.id, e, "c")
  meanwhile.listen = appended.status
  meanwhile.albums = (await c.rpc(SCOPE, "library.albums.list", {})).status
  const made = world.audio.get("acct1/m1-t2")
  const play = made ? await c.play(SCOPE, "m1-t2", made.blake3) : null
  meanwhile.play = play?.decoded ? "decoded" : "failed"
  const hostStill = await queueOf(b, host.id)
  const samples = collect(world, "limitA:waiting")
  world.lab.heal("b", "c")
  world.lab.heal("a", "c")
  const settled = await settledOnce(b, host.id, c, target.id, tracks)
  host.socket.close()
  targetSocket.close()
  await c.rpc(SCOPE, "session.retire", { sessionId: target.id })
  await b.rpc(SCOPE, "session.retire", { sessionId: host.id })
  return world.ev.verdict(
    "limit A: a takeover from an unreachable host waits; everything else works",
    {
      pendingWhileCut: pending.every((s) => s === "pending"),
      othersWork:
        meanwhile.createSession === "ready" &&
        meanwhile.listen === "ready" &&
        meanwhile.albums === "ready" &&
        meanwhile.play === "decoded",
      hostKeptPlaying: JSON.stringify(hostStill) === JSON.stringify(tracks),
      settledOnceAfterHeal: settled.sourceEmpty && settled.targetFull,
    },
    { pending, meanwhile, worstMs: Math.round(Math.max(...samples.map((s) => s.ms))), settled },
  )
}
