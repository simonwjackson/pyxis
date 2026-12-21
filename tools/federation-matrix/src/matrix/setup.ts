/// Step 1: three independent installations, two accounts with overlapping names and ids,
/// one peer without a grant for the second account, real audio imported as
/// `operatorImport`, pairing over real iroh links, realtime, and readiness.

import { readFileSync } from "node:fs"
import { eventually } from "../core"
import type { Lab } from "./lab"
import { federatedId, Node, pair, type Settings } from "./node"
import { realtimeProbe } from "./realtime"
import {
  albumInput,
  collect,
  converged,
  eventId,
  listenEvent,
  NAMES,
  type Name,
  tones,
  track,
  type World,
} from "./world"

export function makeNodes(lab: Lab, settings: Settings): Record<Name, Node> {
  const nodes = {} as Record<Name, Node>
  for (const name of NAMES) nodes[name] = new Node(name, lab.ns(name), settings)
  return nodes
}

const ACCT1 = [
  track(1, "acct1", "Signal One", 4, 440),
  track(2, "acct1", "Signal Two", 5, 554),
  track(3, "acct1", "Signal Three", 6, 659),
]
const ACCT2 = [track(1, "acct2", "Signal One", 4, 330), track(2, "acct2", "Signal Two", 5, 392)]
/// C's own unpaired account: the same album name and the same track ids as acct2.
const LOCAL = [track(1, "acct2", "Signal One", 4, 247)]

export async function setup(world: World): Promise<void> {
  const { a, b, c } = world.nodes
  const boot = await Promise.all([a.boot(), b.boot(), c.boot()])
  for (const node of [a, b, c]) await node.claim("acct1")
  await a.createAccount("acct2", "laure")
  await b.createAccount("acct2", "laure")
  await c.createAccount("local", "laure")

  // Albums before federation: their first export is `Supersedes([])`.
  await a.must("acct1", "library.album.add", albumInput("Matrix One", "matrix-one", ACCT1))
  await a.must("acct2", "library.album.add", albumInput("Matrix One", "matrix-two", ACCT2))
  await c.must("local", "library.album.add", albumInput("Matrix One", "matrix-two", LOCAL))
  const imports = {
    a1: await a.importLocal("acct1", `${world.root}/audio/a1`, tones(world, "acct1", "a1", ACCT1)),
    a2: await a.importLocal("acct2", `${world.root}/audio/a2`, tones(world, "acct2", "a2", ACCT2)),
    cLocal: await c.importLocal(
      "local",
      `${world.root}/audio/c-local`,
      tones(world, "local", "c-local", LOCAL),
    ),
  }
  const playlist = (await a.must("acct1", "library.playlist.create", {
    title: "Matrix list",
    trackIds: ["m1-t1", "m1-t2"],
  })) as { id: string }
  world.ledger.createPlaylist("acct1", playlist.id, ["m1-t1", "m1-t2"])
  world.ev.section("playlist", { id: playlist.id })

  const pairing = {
    acct1B: await pair(a, b, "acct1"),
    acct1C: await pair(a, c, "acct1"),
    acct2B: await pair(a, b, "acct2"),
  }
  for (const scope of ["acct1", "acct2"]) {
    const id = await federatedId(a, scope)
    if (id) world.federated.set(scope, id)
  }

  // Listens with overlapping ids: acct2 on A and C's local account use the same ids
  // with different content. They must never meet.
  const shared = [eventId("OVL"), eventId("OVL")]
  for (const id of shared) {
    const e2 = listenEvent(id, "m2-t1", 11_000)
    const eLocal = listenEvent(id, "m2-t1", 22_000)
    if ((await a.append("acct2", [e2])).status === "ready")
      world.ledger.ackListen("acct2", id, e2, "a")
    if ((await c.append("local", [eLocal])).status === "ready")
      world.ledger.ackListen("local", id, eLocal, "c")
  }
  for (const node of [a, b, c]) {
    const id = eventId(`S${node.name}`)
    const e = listenEvent(id, "m1-t1", 30_000)
    if ((await node.append("acct1", [e])).status === "ready")
      world.ledger.ackListen("acct1", id, e, node.name)
  }
  await a.must(
    "acct1",
    "library.album.command.run",
    {
      albumId: await albumId(a, "acct1", "Matrix One"),
      command: { _tag: "tags.set", payload: { tags: ["seed"] } },
    },
    ["applied"],
  )

  const acct1 = await converged(world, "acct1")
  const acct2 = await converged(world, "acct2")
  const copies = await mirrorsDone(world)
  const realtime = await realtimeProbe(world)
  const isolation = await isolationCheck(world)
  collect(world, "setup")
  world.ev.verdict(
    "setup: three installations, two accounts, real links and audio",
    {
      threeDistinctNodes: new Set(await Promise.all([a.node(), b.node(), c.node()])).size === 3,
      importedOperatorFiles:
        (imports.a1 as { imported: number }).imported === 3 &&
        (imports.a2 as { imported: number }).imported === 2 &&
        (imports.cLocal as { imported: number }).imported === 1,
      paired: Object.values(pairing).every((p) => p.codeMatched),
      acct1Converged: acct1.digest !== "",
      acct2Converged: acct2.digest !== "",
      mirrorCopiesDecodeAndMatch: copies.ok,
      realtimeSessionViewArrives: realtime.sessionViewArrived,
      realtimePeerAlbumArrives: realtime.peerAlbumOnLibraryTopic,
      isolation: isolation.ok,
    },
    { bootMs: boot.map(Math.round), imports, acct1, acct2, copies, realtime, isolation },
  )
}

export async function albumId(node: Node, scope: string, title: string): Promise<string> {
  const albums = await node.albums(scope)
  const found = albums
    .filter((x) => x.title === title)
    .map((x) => String(x.id))
    .sort()[0]
  if (found === undefined) throw new Error(`${node.name} ${scope} has no album ${title}`)
  return found
}

/// Wait until every member serves every file of the scope's origin with its digest, and
/// decode each one. Returns per (core, track) the check.
export async function mirrorsDone(world: World, ms = 120_000) {
  const { a, b, c } = world.nodes
  const want: [Node, string, string][] = []
  for (const [key, made] of world.audio) {
    const [scope, trackId] = key.split("/") as [string, string]
    if (scope === "acct1")
      for (const n of [a, b, c]) if (n.core.running) want.push([n, scope, trackId])
    if (scope === "acct2")
      for (const n of [a, b]) if (n.core.running) want.push([n, scope, trackId])
    if (scope === "local" && c.core.running) want.push([c, scope, trackId])
    void made
  }
  const checks = []
  for (const [node, scope, trackId] of want) {
    const made = world.audio.get(`${scope}/${trackId}`)
    if (!made) continue
    await eventually(
      `${node.name} serves ${scope}/${trackId}`,
      async () => (await node.served(scope, trackId)) === made.blake3,
      ms,
    ).catch(() => undefined)
    const check = await node.play(scope, trackId, made.blake3)
    checks.push({ core: node.name, scope, track: trackId, ...check })
  }
  return { ok: checks.every((c) => c.digestMatched && c.decoded), checks }
}

/// C has no grant for acct2 and its unpaired `laure` never meets acct2.
export async function isolationCheck(world: World) {
  const { a, b, c } = world.nodes
  const acct2 = world.federated.get("acct2") ?? "missing"
  const cState = readFileSync(c.core.path("federation", "state.json"), "utf8")
  const cBindings = ((await c.status()).bindings as { account: string }[]).map((x) => x.account)
  const localJournal = (await c.journal("local")).map((e) => [e.event.id, e.event.playedMs])
  const acct2OnB = (await b.journal("acct2")).map((e) => [e.event.id, e.event.playedMs])
  const acct1Ids = new Set((await b.journal("acct1")).map((e) => e.event.id))
  const leaked = world.ledger.journal("acct2").filter((id) => acct1Ids.has(id)).length
  // C's acct1 grant cannot read a track that only acct2 and C's local account hold.
  const crossRead = await c.core.stream("m2-t1", c.id("acct1").device)
  const forgedOnA = await a.core.rpc("library.albums.list", {}, b.id("acct1").device)
  const ok =
    !cState.includes(acct2) &&
    !cBindings.includes(acct2) &&
    localJournal.every(([, ms]) => ms === 22_000) &&
    acct2OnB.every(([, ms]) => ms === 11_000) &&
    acct2OnB.length === world.ledger.journal("acct2").length &&
    leaked === 0 &&
    crossRead.status !== 200 &&
    forgedOnA.status !== "ready"
  return {
    ok,
    cHoldsAcct2Id: cState.includes(acct2),
    cBindings: cBindings.length,
    localJournal: localJournal.length,
    acct2OnB: acct2OnB.length,
    acct2IdsInAcct1: leaked,
    crossReadStatus: crossRead.status,
    otherCoresTokenOnA: forgedOnA.status,
  }
}
