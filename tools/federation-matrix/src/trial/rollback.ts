/// The rollback trial: upgrade a copy and write to it, keep those writes as a recovery
/// file, and test the deployed binary on that store. Then restore the pre-upgrade copy,
/// replay the writes twice under the deployed binary and upgrade the copy again.

import { writeFileSync } from "node:fs"
import { join } from "node:path"
import { type Core, sleep } from "../core"
import { type Binaries, freshCopy, grant, localTracks, trialCore } from "./copies"
import { inventory } from "./inventory"
import { type Collections, canonical, diffStores, digest, unexpected } from "./store"

const FED_ON = { PYXIS_FEDERATION: "on" }

interface Args {
  readonly source: string
  readonly work: string
  readonly bins: Binaries
  readonly pre: Collections
  readonly log: (line: string) => void
}

interface JournalEntry {
  readonly kind: string
  readonly event: { readonly id: string } & Record<string, unknown>
}

/// Every journal entry the core lists, through `listen.journal.list` pages.
export async function journal(core: Core, bearer: string): Promise<JournalEntry[]> {
  const out: JournalEntry[] = []
  let cursor: string | undefined
  for (let page = 0; page < 10_000; page += 1) {
    const value = (await core.must(
      "listen.journal.list",
      { limit: 500, ...(cursor === undefined ? {} : { cursor }) },
      bearer,
    )) as { events: JournalEntry[]; nextCursor?: string }
    out.push(...value.events)
    if (!value.nextCursor) return out
    cursor = value.nextCursor
  }
  throw new Error("journal paging did not end")
}

function ulid(n: number): string {
  // Fixed, valid ULIDs in the trial's own range: replay must keep them unchanged.
  return `01KDTR1A10000000000000${String(n).padStart(4, "0")}`
}

interface Writes {
  listens: JournalEntry[]
  album: { id: string; tags: string[] } | null
  playlist: { title: string; created: string[]; appended: string[]; commandId: string } | null
  outcomes: Record<string, string>
}

/// Post-upgrade writes on the upgraded copy, through the public RPC.
async function writeAfterUpgrade(core: Core, store: Collections): Promise<Writes> {
  const tokens = await grant(core)
  const tracks = [...localTracks(store).keys()].sort().slice(0, 3)
  const [t1 = "t1", t2 = "t2", t3 = "t3"] = tracks
  const listens = [t1, t2, t3, t1, t2].map((track, index) => ({
    id: ulid(index + 1),
    trackId: track,
    deviceId: "trial-rollback",
    listenedAt: `2026-12-20T12:0${index}:00Z`,
    playedMs: 60_000 + index,
    completed: true,
    context: "album",
  }))
  const outcomes: Record<string, string> = {}
  const appended = await core.rpc("listen.events.append", { events: listens }, tokens.api)
  outcomes.append = `${appended.status} ${JSON.stringify(appended.value)}`
  const again = await core.rpc("listen.events.append", { events: listens.slice(0, 2) }, tokens.api)
  outcomes.appendDuplicate = `${again.status} ${JSON.stringify(again.value)}`
  const albums = (await core.must("library.albums.list", {}, tokens.device)) as {
    id: string
    tags: string[]
  }[]
  const first = albums.map((a) => a.id).sort()[0]
  let album: Writes["album"] = null
  if (first !== undefined) {
    const tags = [...(albums.find((a) => a.id === first)?.tags ?? []), "trial-rollback"]
    const set = await core.rpc(
      "library.album.command.run",
      { albumId: first, command: { _tag: "tags.set", payload: { tags } } },
      tokens.device,
    )
    outcomes.tags = set.status
    album = { id: first, tags: [...tags].sort() }
  }
  const created = (await core.must(
    "library.playlist.create",
    { title: "trial rollback", trackIds: [t1] },
    tokens.device,
  )) as { id: string }
  const commandId = ulid(99)
  const added = await core.rpc(
    "library.playlist.tracks.add",
    { playlistId: created.id, trackIds: [t2, t2], commandId },
    tokens.device,
  )
  outcomes.playlistAdd = added.status
  const playlist = { title: "trial rollback", created: [t1], appended: [t2, t2], commandId }
  const held = await journal(core, tokens.api)
  const mine = new Set(listens.map((l) => l.id))
  return { listens: held.filter((e) => mine.has(e.event.id)), album, playlist, outcomes }
}

/// Replay the recovery file into a core, through the public RPC it already has.
async function replay(core: Core, writes: Writes, rounds: number) {
  const tokens = await grant(core)
  const appends = []
  for (let round = 0; round < rounds; round += 1) {
    const appended = await core.rpc("listen.events.append", { events: writes.listens }, tokens.api)
    appends.push({ status: appended.status, value: appended.value })
  }
  let tags: string | null = null
  if (writes.album) {
    const set = await core.rpc(
      "library.album.command.run",
      {
        albumId: writes.album.id,
        command: { _tag: "tags.set", payload: { tags: writes.album.tags } },
      },
      tokens.device,
    )
    tags = set.status
  }
  let playlist: { id: string; adds: string[]; trackIds: string[] } | null = null
  if (writes.playlist) {
    const created = (await core.must(
      "library.playlist.create",
      { title: writes.playlist.title, trackIds: writes.playlist.created },
      tokens.device,
    )) as { id: string }
    const adds: string[] = []
    let trackIds: string[] = []
    for (let round = 0; round < rounds; round += 1) {
      const added = await core.rpc(
        "library.playlist.tracks.add",
        {
          playlistId: created.id,
          trackIds: writes.playlist.appended,
          commandId: writes.playlist.commandId,
        },
        tokens.device,
      )
      adds.push(added.status)
      trackIds = (added.value as { trackIds?: string[] } | undefined)?.trackIds ?? trackIds
    }
    playlist = { id: created.id, adds, trackIds }
  }
  const held = await journal(core, tokens.api)
  const counts = new Map<string, number>()
  for (const entry of held) counts.set(entry.event.id, (counts.get(entry.event.id) ?? 0) + 1)
  const replayed = writes.listens.map((l) => counts.get(l.event.id) ?? 0)
  const sameContent = writes.listens.every((l) => {
    const now = held.find((e) => e.event.id === l.event.id)
    return now !== undefined && canonical(now) === canonical(l)
  })
  return {
    appends,
    tags,
    playlist,
    journalSize: held.length,
    replayedCounts: replayed,
    duplicateIdsInJournal: [...counts.values()].filter((n) => n > 1).length,
    replayedContentEqual: sameContent,
    deviceId: tokens.deviceId,
  }
}

const ids = (store: Collections, name: string) => new Set(Object.keys(store[name] ?? {}))
const added = (before: Collections, after: Collections, name: string) =>
  [...ids(after, name)].filter((id) => !ids(before, name).has(id))

/// No restore between binaries. Check the old binary can read the upgraded journal,
/// commit a playlist and serve it on a second start with the same device token.
async function inPlace(data: string, bins: Binaries, writes: Writes) {
  const deployed = trialCore("rollback-in-place", bins.deployed, data, bins)
  deployed.start()
  try {
    const readyMs = await deployed.ready(120_000, false)
    const tokens = await grant(deployed)
    const held = await journal(deployed, tokens.api)
    const kept = new Set(held.map(canonical))
    if (!writes.listens.length || !writes.listens.every((entry) => kept.has(canonical(entry)))) {
      throw new Error("in-place rollback lost upgraded listens")
    }
    const created = (await deployed.must(
      "library.playlist.create",
      { title: "in-place rollback", trackIds: writes.playlist?.created ?? [] },
      tokens.device,
    )) as { id: string }
    await deployed.stop()
    deployed.start()
    const reopenedMs = await deployed.ready(120_000, false)
    const lists = (await deployed.must("library.playlists.list", {}, tokens.device)) as {
      id: string
    }[]
    if (!lists.some((item) => item.id === created.id)) {
      throw new Error("in-place rollback lost its playlist on reopen")
    }
    return { readyMs, reopenedMs, listensKept: writes.listens.length, playlistKept: true }
  } finally {
    await deployed.stop()
  }
}

export async function rollback({ source, work, bins, pre, log }: Args) {
  log("rollback: upgrade a copy and write to it")
  const upgradedData = freshCopy(source, work, "rollback-upgraded")
  const upgraded = trialCore("rollback-upgraded", bins.next, upgradedData, bins, FED_ON)
  upgraded.start()
  await upgraded.ready(120_000, true)
  const node = ((await upgraded.control("status")) as { node: string }).node
  const writes = await writeAfterUpgrade(upgraded, pre)
  await upgraded.stop()
  const upgradedStore = inventory(upgradedData, false)
  // The recovery file: what changed after the upgrade, kept beside the upgraded copy.
  const recovery = join(work, "rollback-upgraded", "post-upgrade-writes.json")
  writeFileSync(recovery, JSON.stringify(writes, null, 2), { mode: 0o600 })

  log("rollback: deployed binary writes and reopens the upgraded copy in place")
  const inPlaceResult = await inPlace(upgradedData, bins, writes)

  log("rollback: restore the pre-upgrade copy under the deployed binary")
  const restoredData = freshCopy(source, work, "rollback-restored")
  const restored = trialCore("rollback-restored", bins.deployed, restoredData, bins)
  restored.start()
  const readyMs = await restored.ready(120_000, false)
  const replayed = await replay(restored, writes, 2)
  await restored.stop()
  const after = inventory(restoredData, false)

  log("rollback: upgrade the restored copy again")
  const again = trialCore("rollback-reupgrade", bins.next, restoredData, bins, FED_ON)
  again.start()
  await again.ready(120_000, true)
  const nodeAgain = ((await again.control("status")) as { node: string }).node
  await sleep(500)
  await again.stop()
  const reupgraded = inventory(restoredData, false)

  const preListens = Object.keys(pre.listenEvents ?? {}).length
  const newDevicesUpgraded = added(pre, upgradedStore.store, "devices")
  const newDevicesRestored = added(pre, after.store, "devices")
  const newPlaylistsUpgraded = added(pre, upgradedStore.store, "playlists")
  const newPlaylistsRestored = added(pre, after.store, "playlists")
  const shared = (a: string[], b: string[]) => a.filter((id) => b.includes(id)).length
  return {
    writes: {
      listens: writes.listens.length,
      outcomes: writes.outcomes,
      album: writes.album !== null,
      playlist: writes.playlist !== null,
    },
    inPlace: inPlaceResult,
    recoveryFile: recovery,
    deployedReadyMs: readyMs,
    replay: {
      ...replayed,
      playlist: replayed.playlist && {
        adds: replayed.playlist.adds,
        trackIds: replayed.playlist.trackIds.length,
      },
    },
    journal: {
      preflight: preListens,
      upgraded: upgradedStore.inventory.facts.listens,
      restoredAfterReplay: after.inventory.facts.listens,
      equalIdsUpgradedVsRestored:
        upgradedStore.inventory.facts.journalIds === after.inventory.facts.journalIds,
      equalContentUpgradedVsRestored:
        upgradedStore.inventory.facts.journalContent === after.inventory.facts.journalContent,
    },
    identity: {
      nodeUpgraded: digest([node]).slice(0, 16),
      nodeReupgraded: digest([nodeAgain]).slice(0, 16),
      nodeReused: node === nodeAgain,
      devicesSharedUpgradedVsRestored: shared(newDevicesUpgraded, newDevicesRestored),
      playlistsSharedUpgradedVsRestored: shared(newPlaylistsUpgraded, newPlaylistsRestored),
    },
    // Expected: the replayed rows and the two trial devices and tokens, nothing lost.
    restoredVsPreflight: diffStores(pre, after.store),
    reupgradedVsRestored: unexpected(diffStores(after.store, reupgraded.store)),
    reupgradedProvenance: reupgraded.inventory.provenanceRecorded,
  }
}
