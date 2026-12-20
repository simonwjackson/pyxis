/// A read-only view of a Pyxis v2 store (`db/pyxis.yaml`) for the migration trials.
///
/// The trial reads the file the core writes, never the core's own code, so an inventory
/// taken before an upgrade and one taken after it are compared by an independent reader.
/// Every value that leaves this module is a count or a digest: no id, name or title.

import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import { join } from "node:path"

export type Row = Record<string, unknown>
export type Collections = Record<string, Record<string, Row>>

/// Parse `db/pyxis.yaml`: one map per collection, keyed by row id, plus `_version`.
export function loadStore(stateDir: string): Collections {
  const text = readFileSync(join(stateDir, "db", "pyxis.yaml"), "utf8")
  return parseStore(text)
}

export function parseStore(text: string): Collections {
  const parsed = Bun.YAML.parse(text) as Record<string, Record<string, unknown> | null>
  const out: Collections = {}
  for (const [name, rows] of Object.entries(parsed ?? {})) {
    const table: Record<string, Row> = {}
    for (const [id, row] of Object.entries(rows ?? {})) {
      if (id === "_version") continue
      table[id] = row as Row
    }
    out[name] = table
  }
  return out
}

/// Canonical JSON: object keys sorted, so equal content gives equal bytes.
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

export function digest(parts: Iterable<string>): string {
  const hash = createHash("sha256")
  for (const part of parts) hash.update(`${part}\n`)
  return hash.digest("hex")
}

export interface CollectionSummary {
  readonly rows: number
  /// sha256 of the sorted row ids.
  readonly ids: string
  /// sha256 of every row's canonical JSON, in id order.
  readonly content: string
}

export function summarize(collections: Collections): Record<string, CollectionSummary> {
  const out: Record<string, CollectionSummary> = {}
  for (const name of Object.keys(collections).sort()) {
    const table = collections[name] ?? {}
    const ids = Object.keys(table).sort()
    out[name] = {
      rows: ids.length,
      ids: digest(ids),
      content: digest(ids.map((id) => canonical(table[id]))),
    }
  }
  return out
}

/// Facts the brief names, as counts and digests.
export interface Facts {
  readonly accounts: number
  readonly devices: number
  readonly albums: number
  readonly tracks: number
  readonly listens: number
  /// sha256 of the sorted listen event ids: the journal identity.
  readonly journalIds: string
  /// sha256 of every listen's canonical content minus ingest fields.
  readonly journalContent: string
  readonly sessions: number
  readonly settings: number
  readonly shelves: number
  readonly playlists: number
  readonly mediaRows: number
}

const INGEST_FIELDS = new Set(["revision", "updatedAt", "updatedBy"])

export function facts(collections: Collections): Facts {
  const count = (name: string) => Object.keys(collections[name] ?? {}).length
  const listens = collections.listenEvents ?? {}
  const ids = Object.keys(listens).sort()
  return {
    accounts: count("accounts"),
    devices: count("devices"),
    albums: count("albums"),
    tracks: count("tracks"),
    listens: ids.length,
    journalIds: digest(ids),
    journalContent: digest(
      ids.map((id) =>
        canonical(
          Object.fromEntries(
            Object.entries(listens[id] ?? {}).filter(([field]) => !INGEST_FIELDS.has(field)),
          ),
        ),
      ),
    ),
    sessions: count("sessions"),
    settings: count("settings"),
    shelves: count("shelves"),
    playlists: count("playlists"),
    mediaRows: count("mediaFiles"),
  }
}

/// How the rows of `before` fare in `after`, field by field. Only names and counts.
export interface StoreDiff {
  /// Rows of `before` that `after` lacks, per collection.
  readonly lost: Record<string, number>
  /// Rows only `after` has, per collection.
  readonly added: Record<string, number>
  /// `collection.field` -> rows whose value of a field `before` had changed.
  readonly changed: Record<string, number>
  /// `collection.field` -> rows that gained a field `before` lacked.
  readonly gained: Record<string, number>
}

export function diffStores(before: Collections, after: Collections): StoreDiff {
  const lost: Record<string, number> = {}
  const added: Record<string, number> = {}
  const changed: Record<string, number> = {}
  const gained: Record<string, number> = {}
  const bump = (map: Record<string, number>, key: string) => {
    map[key] = (map[key] ?? 0) + 1
  }
  const names = new Set([...Object.keys(before), ...Object.keys(after)])
  for (const name of [...names].sort()) {
    const old = before[name] ?? {}
    const now = after[name] ?? {}
    for (const [id, row] of Object.entries(old)) {
      const next = now[id]
      if (next === undefined) {
        bump(lost, name)
        continue
      }
      for (const [field, value] of Object.entries(row)) {
        if (canonical(value) !== canonical(next[field])) bump(changed, `${name}.${field}`)
      }
      for (const field of Object.keys(next)) {
        if (!(field in row)) bump(gained, `${name}.${field}`)
      }
    }
    for (const id of Object.keys(now)) {
      if (!(id in old)) bump(added, name)
    }
  }
  return { lost, added, changed, gained }
}

/// Changes an upgrade may make to existing rows: the one-time provenance classification
/// (U78a, D78) restates media rows and the candidates that name them.
export const MIGRATION_MAY_CHANGE: ReadonlySet<string> = new Set([
  "mediaFiles.revision",
  "mediaFiles.updatedAt",
  "mediaFiles.updatedBy",
  "mediaFiles.trackId",
  "trackCandidates.revision",
  "trackCandidates.updatedAt",
  "trackCandidates.updatedBy",
])

export const MIGRATION_MAY_GAIN: ReadonlySet<string> = new Set([
  "mediaFiles.provenance",
  "mediaFiles.provenanceDetail",
  "mediaFiles.provenanceEvidence",
  "mediaFiles.replication",
  "mediaFiles.trackId",
  "trackCandidates.provenance",
  "trackCandidates.provenanceDetail",
  "trackCandidates.replication",
])

/// The diff's entries outside what a migration may do. Empty means only allowed changes.
export function unexpected(diff: StoreDiff): string[] {
  const out: string[] = []
  for (const [name, n] of Object.entries(diff.lost)) out.push(`lost ${n} ${name}`)
  for (const [name, n] of Object.entries(diff.added)) out.push(`added ${n} ${name}`)
  for (const [key, n] of Object.entries(diff.changed)) {
    if (!MIGRATION_MAY_CHANGE.has(key)) out.push(`changed ${n} ${key}`)
  }
  for (const [key, n] of Object.entries(diff.gained)) {
    if (!MIGRATION_MAY_GAIN.has(key)) out.push(`gained ${n} ${key}`)
  }
  return out
}

export interface ProvenanceCounts {
  operatorImport: number
  providerDownload: number
  unknown: number
}

const OPERATOR_IMPORT_ACTOR = "operator:zao-import-20261124"
const PROVIDER_DOWNLOAD_ACTOR = "provider:soulseek"

/// What the store's own evidence says each unclassified media row is (D78), computed from
/// the pre-upgrade rows: a local candidate by `media import-local`, or an untouched row by
/// it, is an operator import; a local candidate by a Soulseek upgrade is a provider
/// download; anything else is unknown.
export function expectedProvenance(collections: Collections): ProvenanceCounts {
  const counts: ProvenanceCounts = { operatorImport: 0, providerDownload: 0, unknown: 0 }
  const byFile = new Map<string, string[]>()
  for (const candidate of Object.values(collections.trackCandidates ?? {})) {
    if (candidate.kind !== "local" || typeof candidate.mediaFileId !== "string") continue
    const actors = byFile.get(candidate.mediaFileId) ?? []
    actors.push(String(candidate.updatedBy ?? ""))
    byFile.set(candidate.mediaFileId, actors)
  }
  for (const [id, row] of Object.entries(collections.mediaFiles ?? {})) {
    if (row.provenance !== undefined || row.provenanceEvidence !== undefined) continue
    const actors = byFile.get(String(row.id ?? id)) ?? []
    if (actors.includes(OPERATOR_IMPORT_ACTOR)) counts.operatorImport += 1
    else if (row.revision === 1 && row.updatedBy === OPERATOR_IMPORT_ACTOR)
      counts.operatorImport += 1
    else if (actors.includes(PROVIDER_DOWNLOAD_ACTOR)) counts.providerDownload += 1
    else counts.unknown += 1
  }
  return counts
}

/// What the upgraded store recorded: media rows per provenance kind (absent is unknown).
export function recordedProvenance(collections: Collections): ProvenanceCounts & {
  readonly unclassified: number
} {
  const counts = { operatorImport: 0, providerDownload: 0, unknown: 0, unclassified: 0 }
  for (const row of Object.values(collections.mediaFiles ?? {})) {
    if (row.provenanceEvidence === undefined && row.provenance === undefined)
      counts.unclassified += 1
    if (row.provenance === "operatorImport") counts.operatorImport += 1
    else if (row.provenance === "providerDownload") counts.providerDownload += 1
    else counts.unknown += 1
  }
  return counts
}
