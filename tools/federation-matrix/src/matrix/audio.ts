/// Real audio for the matrix: FLAC files made by ffmpeg, imported through the operator's
/// own `pyxis media import-local` path (provenance `operatorImport`), and decoded back
/// from `/stream` with ffmpeg.

import { spawnSync } from "node:child_process"
import { createHash } from "node:crypto"
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"

export interface Tone {
  readonly trackId: string
  readonly title: string
  readonly artist: string
  readonly album: string
  readonly seconds: number
  readonly hz: number
}

export interface Made {
  readonly tone: Tone
  readonly file: string
  readonly bytes: number
  readonly sha256: string
  readonly blake3: string
}

export function blake3(path: string): string {
  const run = spawnSync("b3sum", ["--no-names", path], { encoding: "utf8" })
  if (run.status !== 0) throw new Error(`b3sum ${path}: ${run.stderr}`)
  return run.stdout.trim()
}

export function blake3Bytes(bytes: Uint8Array): string {
  const run = spawnSync("b3sum", ["--no-names", "-"], { input: bytes, encoding: "utf8" })
  if (run.status !== 0) throw new Error(`b3sum: ${run.stderr}`)
  return run.stdout.trim()
}

/// Make one FLAC sine tone with tags, under `dir/files/`.
export function makeTone(dir: string, tone: Tone): Made {
  const files = join(dir, "files")
  mkdirSync(files, { recursive: true })
  const name = `${tone.trackId}.flac`
  const file = join(files, name)
  const made = spawnSync(
    "ffmpeg",
    [
      "-v",
      "error",
      "-nostdin",
      "-y",
      "-f",
      "lavfi",
      "-i",
      `sine=frequency=${tone.hz}:duration=${tone.seconds}:sample_rate=44100`,
      "-ac",
      "2",
      "-metadata",
      `title=${tone.title}`,
      "-metadata",
      `artist=${tone.artist}`,
      "-metadata",
      `album=${tone.album}`,
      "-c:a",
      "flac",
      file,
    ],
    { encoding: "utf8" },
  )
  if (made.status !== 0) throw new Error(`ffmpeg ${name}: ${made.stderr}`)
  const bytes = readFileSync(file)
  return {
    tone,
    file: name,
    bytes: bytes.length,
    sha256: createHash("sha256").update(bytes).digest("hex"),
    blake3: blake3(file),
  }
}

/// Write the `media import-local` manifest beside `files/`; returns its path.
export function writeManifest(dir: string, account: string, made: Made[]): string {
  const path = join(dir, "manifest.json")
  writeFileSync(
    path,
    JSON.stringify({
      accountId: account,
      entries: made.map((m) => ({
        trackId: m.tone.trackId,
        file: m.file,
        sha256: m.sha256,
        bytes: m.bytes,
      })),
    }),
  )
  return path
}

export interface DecodeCheck {
  readonly status: number
  readonly bytes: number
  readonly blake3: string
  readonly digestMatched: boolean
  readonly decoded: boolean
  readonly seconds: number | null
  readonly ms: number
}

/// Decode served bytes to the end with ffmpeg and read the duration with ffprobe.
export function decode(
  body: Uint8Array,
  want: string,
  scratch: string,
  status: number,
  ms: number,
): DecodeCheck {
  mkdirSync(scratch, { recursive: true })
  const file = join(scratch, `decode-${process.pid}-${Math.random().toString(36).slice(2)}`)
  writeFileSync(file, body)
  try {
    const hash = blake3(file)
    const run = spawnSync("ffmpeg", ["-v", "error", "-nostdin", "-i", file, "-f", "null", "-"], {
      encoding: "utf8",
    })
    const probe = spawnSync(
      "ffprobe",
      ["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1", file],
      { encoding: "utf8" },
    )
    const seconds = Number.parseFloat(probe.stdout.trim())
    return {
      status,
      bytes: body.length,
      blake3: hash,
      digestMatched: hash === want,
      decoded: status === 200 && run.status === 0 && run.stderr.trim() === "",
      seconds: Number.isFinite(seconds) ? Math.round(seconds * 100) / 100 : null,
      ms: Math.round(ms),
    }
  } finally {
    rmSync(file, { force: true })
  }
}
