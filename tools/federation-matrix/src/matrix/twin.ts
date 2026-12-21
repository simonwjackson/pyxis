/// Two cores add the same upstream album while cut apart, each with its own files; the cut
/// heals and the album merges into the smallest id (D55). Then the core whose album id won
/// is stopped, and the survivor plays every canonical track from a verified local copy:
/// its own file re-pointed to the canonical track (D82) or a mirror copy of the winner's.

import { eventually } from "../core"
import { blake3Bytes } from "./audio"
import type { Node } from "./node"
import { albumInput, collect, converged, tones, track, type World } from "./world"

const SCOPE = "acct1"
const TITLE = "Twin Album"

export async function twinAlbum(world: World) {
  const { b, c } = world.nodes
  world.lab.cut("b", "c")
  world.lab.cut("a", "b")
  world.lab.cut("a", "c")
  const added: Record<string, { album: string; tracks: string[]; files: string[] }> = {}
  for (const [node, hz] of [
    [b, 700],
    [c, 760],
  ] as const) {
    const list = [1, 2, 3].map((n) => ({
      ...track(n, SCOPE, `Twin ${n}`, 3 + n, hz + n * 11),
      trackId: `twin-${node.name}-${n}`,
    }))
    const album = (await node.must(
      SCOPE,
      "library.album.add",
      albumInput(TITLE, "twin-album", list),
    )) as {
      id: string
    }
    const made = await node.importLocal(
      SCOPE,
      `${world.root}/audio/twin-${node.name}`,
      tones(world, SCOPE, `twin-${node.name}`, list),
    )
    void made
    added[node.name] = {
      album: album.id,
      tracks: list.map((t) => t.trackId),
      files: list.map((t) => world.audio.get(`${SCOPE}/${t.trackId}`)?.blake3 ?? ""),
    }
  }
  const whileCut = {
    b: (await b.albums(SCOPE)).filter((x) => x.title === TITLE).length,
    c: (await c.albums(SCOPE)).filter((x) => x.title === TITLE).length,
  }
  world.lab.heal("b", "c")
  world.lab.heal("a", "b")
  world.lab.heal("a", "c")
  const merged = await converged(world, SCOPE, 120_000)
  const bAdded = added.b
  const cAdded = added.c
  if (!bAdded || !cAdded) throw new Error("twin albums missing")
  const winnerName = bAdded.album < cAdded.album ? "b" : "c"
  const winner: Node = world.nodes[winnerName]
  const survivor: Node = winnerName === "b" ? c : b
  const won = winnerName === "b" ? bAdded : cAdded
  const lost = winnerName === "b" ? cAdded : bAdded
  // Wait until the survivor serves the winner's files on the canonical tracks, then stop
  // the winner.
  await eventually(
    "the survivor holds a copy of each winning track",
    async () => {
      for (const [index, trackId] of won.tracks.entries()) {
        const served = await survivor.served(SCOPE, trackId)
        if (served !== won.files[index] && served !== lost.files[index]) return false
      }
      return true
    },
    180_000,
  ).catch(() => undefined)
  await winner.core.stop()

  const listed = (await survivor.albums(SCOPE)).filter((x) => x.title === TITLE)
  const album = listed[0] as
    | {
        id: string
        tracks: { id: string; playableFormat: { kind?: string } & Record<string, unknown> }[]
      }
    | undefined
  const retired = await survivor.snapshotRetired(SCOPE)
  const plays = []
  for (const [index, entry] of (album?.tracks ?? []).entries()) {
    const response = await survivor.core.stream(entry.id, survivor.id(SCOPE).device)
    const digest = response.status === 200 ? blake3Bytes(response.body) : null
    const source =
      digest === won.files[index]
        ? "winner's file (mirror copy)"
        : digest === lost.files[index]
          ? "own file, re-pointed"
          : "none"
    const check = await survivor.play(SCOPE, entry.id, digest ?? "")
    plays.push({
      track: entry.id,
      status: response.status,
      source,
      decoded: check.decoded,
      ms: Math.round(response.ms),
    })
  }
  // An old (alias) id still plays through its canonical track.
  const oldId = lost.tracks[0] ?? ""
  const viaAlias = await survivor.core.stream(oldId, survivor.id(SCOPE).device)
  const rows = (await survivor.media(SCOPE)).filter((f) =>
    String(f.track ?? "").startsWith("twin-"),
  )
  await winner.boot()
  await converged(world, SCOPE, 120_000)
  collect(world, "twin")
  return world.ev.verdict(
    "same album added on two cut cores; winner stopped; survivor plays every track locally",
    {
      bothAddedWhileCut: whileCut.b === 1 && whileCut.c === 1,
      mergedIntoOneAlbum: listed.length === 1 && album?.id === won.album,
      aliasesRetired: lost.tracks.every((id) =>
        retired.some((r) => JSON.stringify(r).includes(id)),
      ),
      everyTrackServedFromVerifiedCopy:
        plays.length === 3 && plays.every((p) => p.status === 200 && p.source !== "none"),
      everyTrackDecodes: plays.every((p) => p.decoded),
      listingStatesLocalFormat: (album?.tracks ?? []).every((t) =>
        JSON.stringify(t.playableFormat).includes("known"),
      ),
      oldIdStillPlays: viaAlias.status === 200,
    },
    {
      winner: winnerName,
      merged,
      whileCut,
      plays,
      rows: rows.map((r) => ({ track: r.track, provenance: r.provenance, playable: r.playable })),
    },
  )
}
