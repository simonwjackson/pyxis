/// Media files on disk against the store's `mediaFiles` rows, for the migration trials.
/// The digest is blake3, the one the store records in `checksum`.

import { spawnSync } from "node:child_process"
import { existsSync, readdirSync, statSync } from "node:fs"
import { join, relative } from "node:path"
import { type Collections, digest } from "./store"

export interface MediaFile {
  readonly bytes: number
  readonly blake3?: string
}

/// Every regular file under `<state>/media`, by path relative to it. With `hash`, its
/// blake3 too (b3sum, which hashes one large file on all cores).
export function scanMedia(stateDir: string, hash: boolean): Map<string, MediaFile> {
  const root = join(stateDir, "media")
  const files = new Map<string, MediaFile>()
  const walk = (dir: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) walk(path)
      else if (entry.isFile()) files.set(relative(root, path), { bytes: statSync(path).size })
    }
  }
  if (existsSync(root)) walk(root)
  if (!hash) return files
  const paths = [...files.keys()]
  for (let start = 0; start < paths.length; start += 64) {
    const batch = paths.slice(start, start + 64)
    const run = spawnSync("b3sum", ["--", ...batch], {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
    })
    if (run.status !== 0) throw new Error(`b3sum failed: ${run.stderr}`)
    for (const line of run.stdout.trim().split("\n")) {
      const space = line.indexOf("  ")
      const path = line.slice(space + 2)
      const file = files.get(path)
      if (file) files.set(path, { ...file, blake3: line.slice(0, space) })
    }
  }
  return files
}

export interface MediaSummary {
  readonly files: number
  readonly bytes: number
  /// sha256 over the sorted "path bytes blake3" lines; absent without hashing.
  readonly digest?: string
  /// Rows whose file is missing, by row status.
  readonly rowsWithoutFile: Record<string, number>
  /// Ready rows whose file length or blake3 differs from the row.
  readonly rowMismatch: number
  /// Files no row names.
  readonly filesWithoutRow: number
}

export function summarizeMedia(
  files: Map<string, MediaFile>,
  collections: Collections,
): MediaSummary {
  const paths = [...files.keys()].sort()
  let bytes = 0
  for (const file of files.values()) bytes += file.bytes
  const hashed = paths.every((path) => files.get(path)?.blake3 !== undefined)
  const named = new Set<string>()
  const rowsWithoutFile: Record<string, number> = {}
  let rowMismatch = 0
  for (const row of Object.values(collections.mediaFiles ?? {})) {
    const path = typeof row.path === "string" ? row.path : undefined
    if (path === undefined) continue
    named.add(path)
    const file = files.get(path)
    const status = String(row.status ?? "unknown")
    if (file === undefined) {
      rowsWithoutFile[status] = (rowsWithoutFile[status] ?? 0) + 1
      continue
    }
    if (status !== "ready") continue
    if (file.bytes !== row.bytes) rowMismatch += 1
    else if (file.blake3 !== undefined && file.blake3 !== row.checksum) rowMismatch += 1
  }
  const summary = {
    files: paths.length,
    bytes,
    rowsWithoutFile,
    rowMismatch,
    filesWithoutRow: paths.filter((path) => !named.has(path)).length,
  }
  if (!hashed) return summary
  return {
    ...summary,
    digest: digest(
      paths.map((path) => `${path} ${files.get(path)?.bytes} ${files.get(path)?.blake3}`),
    ),
  }
}
