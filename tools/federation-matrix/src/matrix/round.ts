/// One absent-core round (steps 2-4): check readiness and digests, give the absent core a
/// file only one survivor copies, stop it, cut the survivors apart, edit both, restore
/// only the survivors, check convergence against the ledger, restart them, take the new
/// copy from the mirror, bring the absent core back and settle the round's conflicts.

import { eventually } from "../core"
import { deadline, stats } from "./evidence"
import { proveCut, proveLink } from "./lab"
import { checkJournal } from "./ledger"
import { type Node, RPC_PORT } from "./node"
import { type PartitionResult, partitionEdits, prepareAlbums } from "./partition"
import { albumId, mirrorsDone } from "./setup"
import {
  albumInput,
  collect,
  converged,
  MEMBERS,
  NAMES,
  type Name,
  others,
  tones,
  track,
  type World,
} from "./world"

const FEDERATED = ["acct1", "acct2"]

interface ReadinessCheck {
  check: string
  ok: boolean
  byReason?: Record<string, number>
  count?: number
  tracks?: { track: string }[]
}

/// Ready, or held back only by tracks that have no bytes on any core (metadata the driver
/// added without audio): each is `missing`, and the driver made no file for it. Retiring
/// the core loses nothing then; the evidence keeps the full report.
function readyButMetadata(world: World, report: Record<string, unknown>): boolean {
  if (report.ready === true) return true
  const checks = (report.checks as ReadinessCheck[] | undefined) ?? []
  const audio = [...world.audio.keys()]
  return checks.every((c) => {
    if (c.ok) return true
    if (c.check !== "excludedOrUnavailableTracks") return false
    const onlyMissing = Object.keys(c.byReason ?? {}).every((r) => r === "missing")
    const noAudio = (c.tracks ?? []).every((t) => !audio.some((k) => k.endsWith(`/${t.track}`)))
    return onlyMissing && noAudio && (c.count ?? 0) <= 100
  })
}

/// Readiness of the core about to go, for every scope it holds, and digest equality.
async function beforeRemoval(world: World, absent: Node) {
  const out: Record<string, unknown> = {}
  let ok = true
  for (const scope of FEDERATED) {
    if (!absent.ids.has(scope)) continue
    let report: Record<string, unknown> = {}
    const ms = await eventually(
      `${absent.name} ${scope} ready`,
      async () => {
        report = await absent.readiness(scope)
        return readyButMetadata(world, report)
      },
      90_000,
    ).catch(() => null)
    const digest = await converged(world, scope).catch(() => null)
    out[scope] = {
      ready: report.ready,
      readyExceptMetadataOnlyTracks: readyButMetadata(world, report),
      readyAfterMs: ms && Math.round(ms),
      digest: digest?.digest ?? null,
    }
    ok = ok && readyButMetadata(world, report) && digest !== null
    if (report.ready !== true) out[`${scope}.checks`] = report.checks
  }
  return { ok, ...out }
}

/// Every check a converged pair must pass, read from each core on its own.
async function convergedChecks(
  world: World,
  nodes: Node[],
  edits: PartitionResult,
  plan: { playlist: string },
) {
  const checks: Record<string, boolean> = {}
  const detail: Record<string, unknown> = {}
  for (const node of nodes) {
    for (const scope of ["acct1", "acct2", "local"]) {
      if (!node.ids.has(scope)) continue
      const journal = checkJournal(world.ledger, scope, await node.ledgerJournal(scope))
      checks[`${node.name}.${scope}.journalExact`] = journal.ok
      detail[`${node.name}.${scope}.journal`] = journal
    }
    const conflicts = await node.conflicts("acct1")
    const keys = conflicts.map((c) => `${c.domain}/${c.key}`)
    checks[`${node.name}.listenConflictListed`] = keys.some((k) =>
      k.includes(edits.listenConflictId),
    )
    checks[`${node.name}.settingsConflictListed`] = keys.some((k) => k.includes("settings"))
    const albums = await node.albums("acct1")
    const titles = albums.map((a) => String(a.title))
    checks[`${node.name}.contestedAlbumKeptAndListed`] =
      titles.includes(edits.contestedTitle) &&
      conflicts.some((c) => c.domain === "library" && c.key.startsWith("album/"))
    checks[`${node.name}.removedAlbumGone`] = !titles.includes(edits.removedTitle)
    checks[`${node.name}.sharedAlbumMergedOnce`] =
      titles.filter((t) => t === edits.sharedTitle).length === 1
    const tagged = albums.find((a) => a.title === "Matrix One")
    checks[`${node.name}.tagsMerged`] =
      JSON.stringify([...((tagged?.tags as string[]) ?? [])].sort()) ===
      JSON.stringify(edits.expectTags)
    const playlist = (await node.playlists("acct1")).find((p) => p.id === plan.playlist)
    checks[`${node.name}.playlistOrder`] =
      JSON.stringify(playlist?.trackIds) ===
      JSON.stringify(world.ledger.playlistOrder("acct1", plan.playlist))
    detail[`${node.name}.conflicts`] = keys
  }
  for (const scope of FEDERATED) {
    const members = nodes.filter((n) => n.ids.has(scope))
    if (members.length < 2) continue
    const digests = await Promise.all(members.map((n) => n.digest(scope)))
    checks[`${scope}.digestsEqual`] = new Set(digests).size === 1
    detail[`${scope}.digest`] = digests[0]
  }
  const media = await mirrorsDone(world, 30_000)
  checks.mediaDigests = media.ok
  detail.media = media.checks.length
  return { checks, detail }
}

export async function absentRound(world: World, absentName: Name) {
  const round = `R${absentName.toUpperCase()}`
  const [yName, zName] = others(absentName)
  const x = world.nodes[absentName]
  const y = world.nodes[yName]
  const z = world.nodes[zName]
  const playlist = String((world.ev.sections.playlist as { id: string }).id)

  const say = (what: string) => console.log(`[matrix]   ${round}: ${what}`)
  say("prepare")
  // Albums this round removes and contests, everywhere before anything goes.
  const roles = await prepareAlbums(world, y, round)
  await converged(world, "acct1")
  const before = await beforeRemoval(world, x)

  // A file only Y copies: cut Z off, give X a new operator file, wait for Y's copy.
  world.lab.cut(zName, absentName)
  world.lab.cut(zName, yName)
  const pendingTrack = `${round}-pending`.toLowerCase()
  const pendingTone = {
    ...track(1, "acct1", `Pending ${round}`, 5, 500 + NAMES.indexOf(absentName) * 40),
    trackId: pendingTrack,
  }
  await x.must(
    "acct1",
    "library.album.add",
    albumInput(`Pending ${round}`, `pending-${round}`, [pendingTone]),
  )
  await x.importLocal(
    "acct1",
    `${world.root}/audio/${round}`,
    tones(world, "acct1", round, [pendingTone]),
  )
  const pending = world.audio.get(`acct1/${pendingTrack}`)
  const yCopyMs = await eventually(
    `${yName} copies the pending file`,
    async () => (await y.served("acct1", pendingTrack)) === pending?.blake3,
    120_000,
  )
  await x.core.stop()
  collect(world, `${round}:prepare`)

  say("partition")
  // A down; Y and Z cut apart. Prove it, then edit both.
  const cut = [
    proveCut(y.ns, z.ns, RPC_PORT, world.relays),
    proveCut(z.ns, y.ns, RPC_PORT, world.relays),
  ]
  const edits = await partitionEdits(world, { round, y, z, playlist, ...roles })
  const zHasPendingWhileCut = (await z.served("acct1", pendingTrack)) === pending?.blake3
  const partitionSamples = collect(world, `${round}:partition`)
  const bound = deadline(partitionSamples, world.deadlineMs)

  say("heal survivors")
  // Restore only Y and Z; X stays down.
  world.lab.heal(zName, yName)
  const linked = proveLink(y.ns, z.ns, RPC_PORT)
  const convergedPair = await converged(world, "acct1", 120_000)
  if (y.ids.has("acct2") && z.ids.has("acct2")) await converged(world, "acct2")
  const after = await convergedChecks(world, [y, z], edits, { playlist })
  collect(world, `${round}:heal`)

  say("restart survivors")
  await Promise.all([y.restart(), z.restart()])
  const restarted = await convergedChecks(world, [y, z], edits, { playlist })

  // A new authorized transfer from a mirror while the origin is down.
  const zCopyMs = await eventually(
    `${zName} copies from the mirror ${yName}`,
    async () => (await z.served("acct1", pendingTrack)) === pending?.blake3,
    120_000,
  ).catch(() => null)
  const zFile = (await z.media("acct1")).find(
    (f) => f.track === pendingTrack && f.playable === true,
  )
  const zPlay = pending ? await z.play("acct1", pendingTrack, pending.blake3) : null
  collect(world, `${round}:mirror`)

  say("rejoin")
  // X returns as a stale peer; everything converges; the round's conflicts are settled.
  await x.boot()
  world.lab.heal(zName, absentName)
  const all = await converged(world, "acct1", 120_000)
  const settled = await settleConflicts(world, y)
  const final = await converged(world, "acct1", 120_000)
  if (MEMBERS.acct2) await converged(world, "acct2")
  const journals = await Promise.all(
    NAMES.map(async (n) =>
      checkJournal(world.ledger, "acct1", await world.nodes[n].ledgerJournal("acct1")),
    ),
  )
  collect(world, `${round}:rejoin`)

  return world.ev.verdict(
    `round ${round}: ${absentName.toUpperCase()} absent, ${yName.toUpperCase()}|${zName.toUpperCase()} cut, then healed`,
    {
      readyBeforeRemoval: before.ok,
      cutProven: cut.every(
        (c) =>
          c.pingLost &&
          c.dialTimedOut &&
          c.defaultRoutes === 0 &&
          c.ipv6Addresses === 0 &&
          c.relays.every((r) => !r.reachable),
      ),
      partitionEditsAcked: edits.failures.length === 0,
      localPlaybackWhileCut: edits.decoded.every((d) => d.digestMatched && d.decoded),
      noLocalOpWaited: bound.ok,
      zLackedPendingWhileCut: !zHasPendingWhileCut,
      linkRestored: linked,
      ...Object.fromEntries(Object.entries(after.checks).map(([k, v]) => [`healed.${k}`, v])),
      ...Object.fromEntries(
        Object.entries(restarted.checks).map(([k, v]) => [`restarted.${k}`, v]),
      ),
      mirrorTransferWhileOriginDown:
        zCopyMs !== null && zFile?.provenance === "mirror" && zPlay?.decoded === true,
      conflictsSettled: settled.remaining === 0,
      allThreeJournalsExact: journals.every((j) => j.ok),
    },
    {
      before,
      yCopyMs: Math.round(yCopyMs),
      cut,
      edits,
      latency: { deadline: bound, ops: stats(partitionSamples) },
      convergedPair,
      after: after.detail,
      restarted: restarted.detail,
      zCopyMs: zCopyMs && Math.round(zCopyMs),
      zFile: zFile && { provenance: zFile.provenance, playable: zFile.playable },
      zPlay,
      rejoin: { all, final, settled },
      journals,
    },
  )
}

/// Resolve every open conflict of acct1 on one core, choosing the first alternative id,
/// then wait until no member lists any.
export async function settleConflicts(world: World, on: Node) {
  const resolved: string[] = []
  for (let pass = 0; pass < 5; pass += 1) {
    const open = (await on.conflicts("acct1")).filter((c) => c.alternatives.length > 0)
    if (open.length === 0) break
    for (const conflict of open) {
      const choice = [...conflict.alternatives.map((a) => a.id)].sort()[0]
      const result = await on.rpc("acct1", "account.conflict.resolve", {
        domain: conflict.domain,
        key: conflict.key,
        choice,
      })
      resolved.push(`${conflict.domain}:${result.status}`)
    }
    await converged(world, "acct1", 60_000).catch(() => undefined)
  }
  let remaining = 0
  await eventually(
    "no member lists a conflict",
    async () => {
      const counts = await Promise.all(
        (MEMBERS.acct1 ?? []).map(async (n) => (await world.nodes[n].conflicts("acct1")).length),
      )
      remaining = Math.max(...counts)
      return remaining === 0
    },
    60_000,
  ).catch(() => undefined)
  return { resolved, remaining }
}

export { albumId }
