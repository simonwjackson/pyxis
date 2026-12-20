/// Edits made on two survivors while the third core is down and the two are cut apart at
/// packet level: tags, album add and remove, playlist appends with repeats, settings,
/// duplicate, distinct and conflicting listens, conflicts and deletions; then browsing and
/// local decoding. Every acknowledged write goes into the ledger.

import type { Node } from "./node"
import { albumId } from "./setup"
import { albumInput, eventId, listenEvent, MEMBERS, track, type World } from "./world"

export interface RoundPlan {
  readonly round: string
  readonly y: Node
  readonly z: Node
  readonly playlist: string
  /// Album ids made before the cut, by role.
  readonly removable: string
  readonly contested: string
  readonly tagged: string
}

export interface PartitionResult {
  readonly expectTags: string[]
  readonly sharedTitle: string
  readonly removedTitle: string
  readonly contestedTitle: string
  readonly listenConflictId: string
  readonly duplicateId: string
  readonly settings: Record<string, string>
  readonly browse: Record<string, number>
  readonly decoded: { core: string; track: string; digestMatched: boolean; decoded: boolean }[]
  readonly failures: string[]
}

async function listens(world: World, node: Node, scope: string, tag: string, failures: string[]) {
  const events = [0, 1, 2].map((n) => listenEvent(eventId(`${tag}${n}`), "m1-t2", 40_000 + n))
  const first = await node.append(scope, events)
  if (first.status === "ready")
    for (const e of events) world.ledger.ackListen(scope, e.id, e, node.name)
  else failures.push(`${node.name} ${scope} append ${first.status}`)
  // The same events again on the same core: duplicates, counted once.
  const again = await node.append(scope, events)
  const dup = again.value as { duplicates?: number }
  if (again.status !== "ready" || dup.duplicates !== events.length)
    failures.push(
      `${node.name} ${scope} duplicate resubmit ${again.status} ${JSON.stringify(again.value)}`,
    )
}

export async function partitionEdits(world: World, plan: RoundPlan): Promise<PartitionResult> {
  const { y, z, round } = plan
  const failures: string[] = []
  const scope = "acct1"

  // Listens: distinct on each, one shared duplicate, one id with two payloads (limit D).
  await listens(world, y, scope, `${round}Y`, failures)
  await listens(world, z, scope, `${round}Z`, failures)
  const duplicateId = eventId(`${round}D`)
  const conflictId = eventId(`${round}C`)
  for (const [node, played] of [
    [y, 51_000],
    [z, 52_000],
  ] as const) {
    const same = listenEvent(duplicateId, "m1-t3", 50_000)
    const differ = listenEvent(conflictId, "m1-t3", played)
    const result = await node.append(scope, [same, differ])
    if (result.status === "ready") {
      world.ledger.ackListen(scope, same.id, same, node.name)
      world.ledger.ackListen(scope, differ.id, differ, node.name)
    } else failures.push(`${node.name} shared listens ${result.status}`)
  }
  // The second federated account, on whichever survivors hold it; C's local account.
  for (const node of [y, z]) {
    if (MEMBERS.acct2?.includes(node.name as "a" | "b"))
      await listens(world, node, "acct2", `${round}${node.name}2`, failures)
    if (node.ids.has("local"))
      await listens(world, node, "local", `${round}${node.name}L`, failures)
  }

  // Tags: both replace the set; the observed-remove merge keeps both adds.
  const yTag = `${round}-y`.toLowerCase()
  const zTag = `${round}-z`.toLowerCase()
  for (const [node, tag] of [
    [y, yTag],
    [z, zTag],
  ] as const) {
    const set = await node.rpc(scope, "library.album.command.run", {
      albumId: plan.tagged,
      command: { _tag: "tags.set", payload: { tags: ["jazz", tag] } },
    })
    if (set.status !== "applied") failures.push(`${node.name} tags ${set.status}`)
  }

  // Albums: one new on each, one the same upstream album on both (an alias merge).
  const sharedTitle = `Shared ${round}`
  for (const node of [y, z]) {
    const own = [track(1, scope, `Own ${round} ${node.name}`, 3, 300)].map((t) => ({
      ...t,
      trackId: `${round}-${node.name}-own`.toLowerCase(),
    }))
    const shared = [track(1, scope, sharedTitle, 3, 310)].map((t) => ({
      ...t,
      trackId: `${round}-${node.name}-shared`.toLowerCase(),
    }))
    for (const [title, external, list] of [
      [`Own ${round} ${node.name}`, `own-${round}-${node.name}`, own],
      [sharedTitle, `shared-${round}`, shared],
    ] as const) {
      const added = await node.rpc(scope, "library.album.add", albumInput(title, external, list))
      if (added.status !== "ready") failures.push(`${node.name} add ${title} ${added.status}`)
    }
  }
  // A deletion on Y; a removal on Y concurrent with an edit on Z (a listed conflict).
  for (const album of [plan.removable, plan.contested]) {
    const removed = await y.rpc(scope, "library.album.command.run", {
      albumId: album,
      command: { _tag: "remove", payload: {} },
    })
    if (removed.status !== "removed") failures.push(`y remove ${removed.status}`)
  }
  const edit = await z.rpc(scope, "library.album.command.run", {
    albumId: plan.contested,
    command: { _tag: "tags.set", payload: { tags: [`${round}-kept`.toLowerCase()] } },
  })
  if (edit.status !== "applied") failures.push(`z contested edit ${edit.status}`)

  // Playlist appends with repeats, concurrent: both saw the same length.
  for (const [node, tracks, command] of [
    [y, ["m1-t3", "m1-t3"], `${round}-y-append`],
    [z, ["m1-t1", "m1-t2", "m1-t1"], `${round}-z-append`],
  ] as const) {
    const added = await node.rpc(scope, "library.playlist.tracks.add", {
      playlistId: plan.playlist,
      trackIds: tracks,
      commandId: command,
    })
    if (added.status === "applied") {
      const after = (added.value as { trackIds: string[] }).trackIds.length
      world.ledger.appendPlaylist(scope, plan.playlist, {
        commandId: command,
        position: after - tracks.length,
        trackIds: [...tracks],
      })
    } else failures.push(`${node.name} playlist ${added.status}`)
  }

  // Settings: concurrent different source orders (a listed conflict).
  const settings: Record<string, string> = {}
  for (const [node, order] of [
    [y, [`${round}-first`, `${round}-second`]],
    [z, [`${round}-second`, `${round}-first`]],
  ] as const) {
    const current = (await node.must(scope, "account.settings.get", {})) as { revision: number }
    const set = await node.rpc(scope, "account.settings.set", {
      expectedRevision: current.revision,
      sourcePriority: order,
    })
    settings[node.name] = set.status
    if (set.status !== "ready") failures.push(`${node.name} settings ${set.status}`)
  }

  // Browse and play locally on both, while cut off.
  const browse: Record<string, number> = {}
  const decoded: PartitionResult["decoded"] = []
  for (const node of [y, z]) {
    browse[`${node.name}.albums`] = (await node.albums(scope)).length
    browse[`${node.name}.journal`] = (await node.journal(scope)).length
    browse[`${node.name}.playlists`] = (await node.playlists(scope)).length
    const tracks = await node.must(scope, "library.tracks.get", {
      trackIds: ["m1-t1", "m1-t2", "m1-t3"],
    })
    browse[`${node.name}.tracks`] = (tracks as { tracks: unknown[] }).tracks.length
    const sessions = await node.rpc(scope, "session.list", { includeUnreachable: true })
    browse[`${node.name}.sessions`] = Array.isArray(sessions.value) ? sessions.value.length : -1
    for (const trackId of ["m1-t1", "m1-t2", "m1-t3"]) {
      const made = world.audio.get(`acct1/${trackId}`)
      if (!made) continue
      const check = await node.play(scope, trackId, made.blake3)
      decoded.push({
        core: node.name,
        track: trackId,
        digestMatched: check.digestMatched,
        decoded: check.decoded,
      })
    }
  }
  return {
    expectTags: ["jazz", yTag, zTag].sort(),
    sharedTitle,
    removedTitle: `Removable ${round}`,
    contestedTitle: `Contested ${round}`,
    listenConflictId: conflictId,
    duplicateId,
    settings,
    browse,
    decoded,
    failures,
  }
}

/// Albums a round removes and contests, made before the cut on a running member.
export async function prepareAlbums(_world: World, on: Node, round: string) {
  const scope = "acct1"
  const ids: string[] = []
  for (const role of ["Removable", "Contested"]) {
    const list = [track(1, scope, `${role} ${round}`, 3, 320)].map((t) => ({
      ...t,
      trackId: `${round}-${role}`.toLowerCase(),
    }))
    await on.must(
      scope,
      "library.album.add",
      albumInput(`${role} ${round}`, `${role}-${round}`, list),
    )
    ids.push(await albumId(on, scope, `${role} ${round}`))
  }
  return {
    removable: ids[0] ?? "",
    contested: ids[1] ?? "",
    tagged: await albumId(on, scope, "Matrix One"),
  }
}
