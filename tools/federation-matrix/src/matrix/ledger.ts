/// The driver's own record of every operation a core acknowledged, kept apart from the
/// cores. Convergence is judged against it, never against another core's answer.

import { createHash } from "node:crypto"

export function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`
  if (value !== null && typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>)
      .filter(([, v]) => v !== undefined)
      .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonical(v)}`).join(",")}}`
  }
  return JSON.stringify(value ?? null)
}

export function sha256(text: string): string {
  return createHash("sha256").update(text).digest("hex")
}

/// One listen a core acknowledged (`accepted` or `duplicate`), with the payload it took.
export interface AckedListen {
  readonly id: string
  readonly payload: string
  readonly core: string
}

export interface PlaylistAppend {
  readonly commandId: string
  /// The track count its author saw before it (D57).
  readonly position: number
  readonly trackIds: string[]
}

export interface PlaylistLedger {
  readonly created: string[]
  readonly appends: PlaylistAppend[]
}

/// The order D57 promises on every core: creation tracks, then appends by (position,
/// command id), each append's tracks in order, repeats kept.
export function playlistOrder(playlist: PlaylistLedger): string[] {
  const appends = [...playlist.appends].sort((a, b) =>
    a.position !== b.position
      ? a.position - b.position
      : a.commandId < b.commandId
        ? -1
        : a.commandId > b.commandId
          ? 1
          : 0,
  )
  return [...playlist.created, ...appends.flatMap((append) => append.trackIds)]
}

/// Per scope (a federated account, or one core's local-only account), what was acked.
export class Ledger {
  private readonly listens = new Map<string, Map<string, AckedListen[]>>()
  readonly playlists = new Map<string, Map<string, PlaylistLedger>>()
  /// Listen ids a scope must list as a conflict (one id, two payloads).
  readonly listenConflicts = new Map<string, Set<string>>()

  ackListen(scope: string, id: string, payload: unknown, core: string): void {
    const byId = this.listens.get(scope) ?? new Map<string, AckedListen[]>()
    const acks = byId.get(id) ?? []
    const text = canonical(payload)
    acks.push({ id, payload: text, core })
    byId.set(id, acks)
    this.listens.set(scope, byId)
    if (new Set(acks.map((a) => a.payload)).size > 1) {
      const set = this.listenConflicts.get(scope) ?? new Set<string>()
      set.add(id)
      this.listenConflicts.set(scope, set)
    }
  }

  /// Every acked event id of a scope, each once, sorted.
  journal(scope: string): string[] {
    return [...(this.listens.get(scope)?.keys() ?? [])].sort()
  }

  /// The ids whose every ack carried one payload, with that payload.
  agreed(scope: string): Map<string, string> {
    const out = new Map<string, string>()
    for (const [id, acks] of this.listens.get(scope) ?? []) {
      const payloads = new Set(acks.map((a) => a.payload))
      const [only] = payloads
      if (payloads.size === 1 && only !== undefined) out.set(id, only)
    }
    return out
  }

  createPlaylist(scope: string, id: string, tracks: string[]): void {
    const map = this.playlists.get(scope) ?? new Map<string, PlaylistLedger>()
    map.set(id, { created: [...tracks], appends: [] })
    this.playlists.set(scope, map)
  }

  appendPlaylist(scope: string, id: string, append: PlaylistAppend): void {
    const playlist = this.playlists.get(scope)?.get(id)
    if (!playlist) throw new Error(`ledger has no playlist ${id}`)
    if (!playlist.appends.some((a) => a.commandId === append.commandId)) {
      playlist.appends.push({ ...append, trackIds: [...append.trackIds] })
    }
  }

  playlistOrder(scope: string, id: string): string[] {
    const playlist = this.playlists.get(scope)?.get(id)
    if (!playlist) throw new Error(`ledger has no playlist ${id}`)
    return playlistOrder(playlist)
  }
}

/// How a core's journal for a scope compares with the ledger.
export interface JournalCheck {
  readonly expected: number
  readonly held: number
  readonly missing: number
  readonly unexpected: number
  /// Ids the core lists more than once.
  readonly repeated: number
  /// Agreed ids whose payload on the core differs from the acked one.
  readonly payloadMismatch: number
  readonly ok: boolean
}

export function checkJournal(
  ledger: Ledger,
  scope: string,
  held: { id: string; payload: unknown }[],
): JournalCheck {
  const want = new Set(ledger.journal(scope))
  const counts = new Map<string, number>()
  for (const entry of held) counts.set(entry.id, (counts.get(entry.id) ?? 0) + 1)
  const agreed = ledger.agreed(scope)
  let payloadMismatch = 0
  for (const entry of held) {
    const payload = agreed.get(entry.id)
    if (payload !== undefined && payload !== canonical(entry.payload)) payloadMismatch += 1
  }
  const missing = [...want].filter((id) => !counts.has(id)).length
  const unexpected = [...counts.keys()].filter((id) => !want.has(id)).length
  const repeated = [...counts.values()].filter((n) => n > 1).length
  return {
    expected: want.size,
    held: held.length,
    missing,
    unexpected,
    repeated,
    payloadMismatch,
    ok: missing === 0 && unexpected === 0 && repeated === 0 && payloadMismatch === 0,
  }
}
