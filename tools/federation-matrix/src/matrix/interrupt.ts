/// Step 5 against real processes: kill -9 around listen persistence and around media
/// transfer and publication, a stale peer that rejoins before and after a revocation,
/// access after the revocation, refused pairings and a wrong-account request.

import { existsSync, readdirSync } from "node:fs"
import { eventually, sleep } from "../core"
import { checkJournal } from "./ledger"
import { federatedId, type Node } from "./node"
import { albumId } from "./setup"
import {
  albumInput,
  collect,
  converged,
  eventId,
  listenEvent,
  tones,
  track,
  type World,
} from "./world"

const SCOPE = "acct1"

/// Appends that a core acknowledged survive a SIGKILL that lands right after them; an
/// append in flight at the kill is either kept once or absent, never twice.
export async function killAroundListens(world: World) {
  const { b } = world.nodes
  const iterations = []
  for (let n = 0; n < 6; n += 1) {
    const acked: string[] = []
    for (let k = 0; k <= n % 3; k += 1) {
      const e = listenEvent(eventId(`K${n}A${k}`), "m1-t1", 1_000 + k)
      const r = await b.append(SCOPE, [e])
      if (r.status === "ready") {
        world.ledger.ackListen(SCOPE, e.id, e, "b")
        acked.push(e.id)
      }
    }
    const inflight = listenEvent(eventId(`K${n}F`), "m1-t1", 2_000)
    const sent = b.append(SCOPE, [inflight]).catch(() => null)
    await sleep(n * 3)
    await b.core.kill9()
    const answer = await sent
    await b.boot()
    const held = (await b.journal(SCOPE)).map((e) => e.event.id)
    const kept = held.filter((id) => id === inflight.id).length
    // A kept in-flight event is an acknowledged fact from now on.
    if (kept === 1 || answer?.status === "ready")
      world.ledger.ackListen(SCOPE, inflight.id, inflight, "b")
    iterations.push({
      acked: acked.length,
      ackedKept: acked.every((id) => held.includes(id)),
      inflightAnswer: answer?.status ?? "connection lost",
      inflightKept: kept,
    })
  }
  await converged(world, SCOPE, 120_000)
  const journals = await Promise.all(
    [world.nodes.a, world.nodes.b, world.nodes.c].map(async (node) =>
      checkJournal(world.ledger, SCOPE, await node.ledgerJournal(SCOPE)),
    ),
  )
  collect(world, "interrupt:listens")
  return world.ev.verdict(
    "kill -9 around listen persistence",
    {
      ackedSurvive: iterations.every((i) => i.ackedKept),
      inflightAtMostOnce: iterations.every((i) => i.inflightKept <= 1),
      everyCoreHoldsEachOnce: journals.every(
        (j) => j.missing === 0 && j.repeated === 0 && j.unexpected === 0,
      ),
    },
    { iterations, journals: journals.map(({ payloadMismatch: _, ...rest }) => rest) },
  )
}

function partials(node: Node): number {
  const root = node.core.path("media")
  let count = 0
  const walk = (dir: string) => {
    if (!existsSync(dir)) return
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.isDirectory()) walk(`${dir}/${entry.name}`)
      else if (entry.name.endsWith(".partial")) count += 1
    }
  }
  walk(root)
  return count
}

/// A slow transfer A -> B interrupted by kill -9 of the receiver at several points and
/// of the origin once; the copy that is finally published has the origin's digest.
export async function killAroundTransfers(world: World) {
  const { a, b, c } = world.nodes
  const tone = { ...track(1, SCOPE, "Long Signal", 90, 523), trackId: "long-t1" }
  // C stays away so that only B fetches, from A alone.
  world.lab.cut("c", "a")
  world.lab.cut("c", "b")
  await a.must(SCOPE, "library.album.add", albumInput("Long Signal", "long-signal", [tone]))
  a.core.setEnv("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", "150")
  await a.importLocal(SCOPE, `${world.root}/audio/long`, tones(world, SCOPE, "long", [tone]))
  const made = world.audio.get(`${SCOPE}/long-t1`)
  const kills: { at: string; partials: number }[] = []
  for (const at of [800, 1_500, 2_500]) {
    await sleep(at)
    await b.core.kill9()
    kills.push({ at: `receiver@${at}ms`, partials: partials(b) })
    await b.boot()
  }
  await sleep(1_000)
  await a.core.kill9()
  kills.push({ at: "origin", partials: partials(b) })
  await a.boot()
  // Around publication: kill the receiver as soon as its copy is served.
  const servedMs = await eventually(
    "B publishes the copy",
    async () => (await b.served(SCOPE, "long-t1")) === made?.blake3,
    180_000,
  )
  await b.core.kill9()
  await b.boot()
  const afterRestart = await b.served(SCOPE, "long-t1")
  const rows = (await b.media(SCOPE)).filter((f) => f.track === "long-t1")
  const play = made ? await b.play(SCOPE, "long-t1", made.blake3) : null
  a.core.setEnv("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS", undefined)
  await a.restart()
  world.lab.heal("c", "a")
  world.lab.heal("c", "b")
  const cCopy = await eventually(
    "C copies it after the heal",
    async () => (await c.served(SCOPE, "long-t1")) === made?.blake3,
    180_000,
  )
    .then(() => true)
    .catch(() => false)
  collect(world, "interrupt:transfer")
  return world.ev.verdict(
    "kill -9 around media transfer and publication",
    {
      publishedWithOriginDigest: afterRestart === made?.blake3,
      oneReadyCopy: rows.filter((r) => r.status === "ready").length === 1,
      noPartialLeft: partials(b) === 0,
      decodes: play?.decoded === true,
      laterPeerCopies: cCopy,
    },
    {
      bytes: made?.bytes,
      kills,
      servedAfterMs: Math.round(servedMs),
      rows: rows.map((r) => ({ provenance: r.provenance, status: r.status })),
    },
  )
}

/// C stops; A and B write; C rejoins and catches up. Then C stops again, A removes it,
/// C rejoins stale: its new write reaches nobody, it learns its removal, and a file A
/// imports afterwards never reaches it while B copies it.
export async function staleAndRevoked(world: World) {
  const { a, b, c } = world.nodes
  await c.core.stop()
  const before = listenEvent(eventId("STB"), "m1-t2", 7_000)
  if ((await b.append(SCOPE, [before])).status === "ready")
    world.ledger.ackListen(SCOPE, before.id, before, "b")
  await c.boot()
  const caughtUp = await eventually(
    "stale C catches up",
    async () => (await c.journal(SCOPE)).some((e) => e.event.id === before.id),
    60_000,
  )
    .then(() => true)
    .catch(() => false)

  const cNode = await c.node()
  await c.core.stop()
  await a.core.control("remove", "--account", a.id(SCOPE).local, "--node", cNode)
  await eventually(
    "B learns C's removal",
    async () => !(await b.members(SCOPE)).includes(cNode),
    60_000,
  ).catch(() => undefined)
  await c.boot()
  const stale = listenEvent(eventId("STR"), "m1-t2", 8_000)
  const staleAppend = await c.append(SCOPE, [stale])
  const learned = await eventually(
    "C learns its removal",
    async () => {
      const status = await c.status()
      const binding = (status.bindings as { localAccount: string; member: boolean }[]).find(
        (x) => x.localAccount === c.id(SCOPE).local,
      )
      return binding?.member === false
    },
    60_000,
  )
    .then(() => true)
    .catch(() => false)
  // Fresh connections after the revocation: a new permitted file reaches B, never C.
  const tone = { ...track(1, SCOPE, "After Revocation", 4, 610), trackId: "revoked-t1" }
  await a.must(
    SCOPE,
    "library.album.add",
    albumInput("After Revocation", "after-revocation", [tone]),
  )
  await a.importLocal(SCOPE, `${world.root}/audio/revoked`, tones(world, SCOPE, "revoked", [tone]))
  const made = world.audio.get(`${SCOPE}/revoked-t1`)
  await eventually(
    "B copies the new file",
    async () => (await b.served(SCOPE, "revoked-t1")) === made?.blake3,
    120_000,
  )
  await sleep(5_000)
  const cGotFile = (await c.served(SCOPE, "revoked-t1")) !== null
  const cGotAlbum = (await c.albums(SCOPE)).some((x) => x.title === "After Revocation")
  const staleOnA = (await a.journal(SCOPE)).some((e) => e.event.id === stale.id)
  const staleOnB = (await b.journal(SCOPE)).some((e) => e.event.id === stale.id)
  // C keeps working alone: its own write is local.
  const cOwn = (await c.journal(SCOPE)).some((e) => e.event.id === stale.id)
  collect(world, "interrupt:revocation")
  return world.ev.verdict(
    "a stale peer rejoins before and after a revocation",
    {
      caughtUpBeforeRevocation: caughtUp,
      staleWriteAcceptedLocally: staleAppend.status === "ready" && cOwn,
      staleWriteReachesNobody: !staleOnA && !staleOnB,
      removedPeerLearnsRemoval: learned,
      noBytesOnFreshConnection: !cGotFile,
      noRecordsAfterRevocation: !cGotAlbum,
    },
    { removed: cNode, staleAppend: staleAppend.status },
  )
}

/// Pairing refusals and a wrong-account request, on real processes.
export async function refusals(world: World) {
  const { a, c } = world.nodes
  const acct2 = a.id("acct2").local
  const invite = (await a.core.control("invite", "--account", acct2)) as { ticket: string }
  // C's `default` is bound to acct1's federated account: it may only rejoin that one.
  const wrongAccount = await c.core
    .control("join", "--account", c.id(SCOPE).local, "--ticket", invite.ticket)
    .then((v) => JSON.stringify(v))
    .catch((e: Error) => `refused: ${e.message.slice(0, 120)}`)
  // C's unpaired `laure` joins, A admits with a wrong code: no membership is written.
  const joined: { code?: string; phase?: string } = await c.core
    .control("join", "--account", c.id("local").local, "--ticket", invite.ticket)
    .then((v) => v as { code?: string; phase?: string })
    .catch((e: Error) => ({ phase: `refused: ${e.message.slice(0, 120)}` }))
  const wrongCode = String((Number(joined.code ?? "0") + 1) % 1_000_000).padStart(6, "0")
  const admitted = await a.core
    .control("admit", "--account", acct2, "--code", wrongCode)
    .then(() => "admitted")
    .catch(() => "refused")
  // The person refuses the join. A retry from the same joiner is the same pending join,
  // so only after a refusal does reusing the ticket count as a second use.
  const refused = await a.core
    .control("refuse", "--account", acct2, "--code", joined.code ?? "")
    .then(() => "refused")
    .catch((e: Error) => `failed: ${e.message.slice(0, 80)}`)
  // The CLI answers at once (`asking`); the inviter's answer comes later. A used ticket
  // must end refused, and no membership may appear.
  const second = await c.core
    .control("join", "--account", c.id("local").local, "--ticket", invite.ticket)
    .then((v) => String((v as { phase?: string }).phase))
    .catch((e: Error) => `refused: ${e.message.slice(0, 80)}`)
  let secondPhase = second
  await eventually(
    "the reused ticket is answered",
    async () => {
      const status = (await c.core.control("join-status", "--account", c.id("local").local)) as {
        phase?: string
      }
      secondPhase = String(status.phase)
      return secondPhase !== "asking"
    },
    30_000,
  ).catch(() => undefined)
  const cBound = await federatedId(c, "local")
  const aMembers = await a.members("acct2")
  // A request with a token another core issued, and one with a token of the other account.
  const foreign = await a.core.rpc(
    "listen.journal.list",
    { limit: 10 },
    world.nodes.b.id("acct2").api,
  )
  const garbage = await a.core.rpc("library.albums.list", {}, "not-a-token")
  const otherAccount = await a.core.rpc("library.albums.list", {}, a.id("acct2").device)
  const otherIds = (otherAccount.value as { id: string }[]).map((x) => x.id)
  const acct1Album = await albumId(a, SCOPE, "Matrix One")
  return world.ev.verdict(
    "forged and wrong-account requests are refused",
    {
      wrongLocalAccountRefused: wrongAccount.startsWith("refused"),
      wrongCodeWritesNoMembership: admitted === "refused" && aMembers.length === 2,
      ticketSingleUse:
        secondPhase !== "joined" && secondPhase !== "waiting" && aMembers.length === 2,
      unpairedAccountStaysUnbound: cBound === null,
      foreignTokenRefused: foreign.status !== "ready",
      garbageTokenRefused: garbage.status !== "ready",
      otherAccountSeesOnlyItsOwn: !otherIds.includes(acct1Album),
    },
    {
      wrongAccount,
      joinPhase: joined.phase,
      admitted,
      refused,
      second,
      secondPhase,
      foreign: foreign.status,
      garbage: garbage.status,
    },
  )
}
