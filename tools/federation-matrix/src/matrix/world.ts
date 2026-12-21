/// What every matrix scenario shares: the lab, the three installations, the ledger, the
/// evidence, the audio the driver made and the latency samples it took.

import { join } from "node:path"
import { eventually } from "../core"
import { type Made, makeTone, type Tone } from "./audio"
import type { Evidence, Sample } from "./evidence"
import type { Lab } from "./lab"
import type { Ledger } from "./ledger"
import type { Node } from "./node"

export type Name = "a" | "b" | "c"
export const NAMES: Name[] = ["a", "b", "c"]

/// Which installations hold a grant for each federated scope. C has no grant for acct2:
/// it holds an unrelated local account with the same name and overlapping ids (`local`).
export const MEMBERS: Record<string, Name[]> = { acct1: ["a", "b", "c"], acct2: ["a", "b"] }

export interface World {
  readonly lab: Lab
  readonly nodes: Record<Name, Node>
  readonly ledger: Ledger
  readonly ev: Evidence
  readonly samples: Sample[]
  /// Every file the driver made, by track id and scope.
  readonly audio: Map<string, Made>
  readonly root: string
  /// Relay addresses resolved outside the lab, for the cut proofs.
  readonly relays: string[]
  /// The per-operation deadline that proves no local operation waited for a peer.
  readonly deadlineMs: number
  /// Fed-account ids per scope, read from `status` after pairing.
  readonly federated: Map<string, string>
}

export function audioKey(scope: string, track: string): string {
  return `${scope}/${track}`
}

/// Make tones under the world's audio directory and remember them.
export function tones(world: World, scope: string, dir: string, list: Tone[]): Made[] {
  const made = list.map((tone) => makeTone(join(world.root, "audio", dir), tone))
  for (const m of made) world.audio.set(audioKey(scope, m.tone.trackId), m)
  return made
}

/// Move every latency sample the cores took since the last call into `phase`.
export function collect(world: World, phase: string): Sample[] {
  const out: Sample[] = []
  for (const node of Object.values(world.nodes)) {
    for (const s of node.core.latency.splice(0)) out.push({ ...s, phase })
  }
  world.samples.push(...out)
  return out
}

export function others(absent: Name): [Name, Name] {
  const [y, z] = NAMES.filter((n) => n !== absent)
  if (y === undefined || z === undefined) throw new Error("three installations")
  return [y, z]
}

/// The scope members that are running.
export function running(world: World, scope: string): Node[] {
  return (MEMBERS[scope] ?? []).map((n) => world.nodes[n]).filter((n) => n.core.running)
}

/// Wait until every running member serves one digest for the scope.
export async function converged(
  world: World,
  scope: string,
  ms = 90_000,
): Promise<{ ms: number; digest: string }> {
  let digest = ""
  const waited = await eventually(
    `${scope} converges`,
    async () => {
      const digests = await Promise.all(running(world, scope).map((n) => n.digest(scope)))
      digest = digests[0] ?? ""
      return new Set(digests).size === 1
    },
    ms,
  ).catch(async (error: Error) => {
    throw new Error(`${error.message}: ${await difference(world, scope)}`)
  })
  return { ms: Math.round(waited), digest }
}

/// Which parts of the replicated state differ between running members, by count only.
async function difference(world: World, scope: string): Promise<string> {
  const states = await Promise.all(
    running(world, scope).map(async (n) => [n.name, await n.state(scope)] as const),
  )
  const [first, ...rest] = states
  if (!first) return "no member runs"
  const out: string[] = []
  for (const [name, state] of rest) {
    for (const key of Object.keys(first[1])) {
      const a = first[1][key]
      const b = state[key]
      if (JSON.stringify(a) === JSON.stringify(b)) continue
      if (Array.isArray(a) && Array.isArray(b)) {
        const left = new Set(a.map((x) => JSON.stringify(x)))
        const right = new Set(b.map((x) => JSON.stringify(x)))
        const onlyLeft = [...left].filter((x) => !right.has(x)).map((x) => x.slice(0, 160))
        const onlyRight = [...right].filter((x) => !left.has(x)).map((x) => x.slice(0, 160))
        out.push(
          `${key}: ${first[0]} only ${JSON.stringify(onlyLeft)}; ${name} only ${JSON.stringify(onlyRight)}`,
        )
      } else out.push(`${key}: ${first[0]} ${JSON.stringify(a)} vs ${name} ${JSON.stringify(b)}`)
    }
  }
  return out.join(" | ")
}

export function track(n: number, scope: string, title: string, seconds: number, hz: number): Tone {
  return {
    trackId: `${scope === "acct1" ? "m1" : "m2"}-t${n}`,
    title,
    artist: "Matrix Artist",
    album: "Matrix One",
    seconds,
    hz,
  }
}

export function albumInput(title: string, external: string, list: Tone[]) {
  return {
    title,
    artist: "Matrix Artist",
    year: 2026,
    sourceReference: { pluginId: "matrix", externalId: external },
    tracks: list.map((t, index) => ({
      id: t.trackId,
      title: t.title,
      artist: t.artist,
      durationMs: t.seconds * 1000,
      trackNumber: index + 1,
    })),
  }
}

export function listenEvent(
  id: string,
  trackId: string,
  playedMs: number,
  device = "matrix-phone",
) {
  return {
    id,
    trackId,
    deviceId: device,
    listenedAt: "2026-12-20T12:00:00Z",
    playedMs,
    completed: true,
    context: "album",
  }
}

let counter = 0
/// A fresh ULID-shaped event id with a readable prefix of the round and core.
export function eventId(tag: string): string {
  counter += 1
  const body = `${tag}${counter}`.toUpperCase().replace(/[^0-9A-HJKMNP-TV-Z]/g, "0")
  return `01KM${body}`.padEnd(26, "0").slice(0, 26)
}
