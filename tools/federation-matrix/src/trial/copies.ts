/// Disposable copies of the production snapshot, the cores that open them, and the checks
/// that run against a served copy: stream decoding and the isolation guard.

import { spawnSync } from "node:child_process"
import { chmodSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { Core } from "../core"
import type { Collections } from "./store"

export interface Binaries {
  /// The federation build under test.
  readonly next: string
  /// The deployed build (rollback target).
  readonly deployed: string
  /// Directory holding ffmpeg and ffprobe, and nothing named `pyxis-plugin-*`.
  readonly ffmpegDir: string
}

/// The trial runs only inside a network namespace that has nothing but loopback.
export function assertIsolated(): string[] {
  // /proc/net follows the caller's network namespace; /sys/class/net shows the host's
  // until sysfs is mounted again.
  const interfaces = readFileSync("/proc/net/dev", "utf8")
    .trim()
    .split("\n")
    .slice(2)
    .map((line) => line.split(":")[0]?.trim() ?? "")
    .sort()
  if (interfaces.join(",") !== "lo") {
    throw new Error(`trial must run with loopback only; interfaces: ${interfaces.join(",")}`)
  }
  const routes = readFileSync("/proc/net/route", "utf8").trim().split("\n").slice(1)
  if (routes.length > 0) throw new Error("trial namespace has IPv4 routes")
  return interfaces
}

/// A copy of `<source>/data` at `<work>/<name>/data`: reflinked media and db, mode 0700.
export function freshCopy(source: string, work: string, name: string): string {
  const root = join(work, name)
  rmSync(root, { recursive: true, force: true })
  mkdirSync(root, { recursive: true, mode: 0o700 })
  chmodSync(root, 0o700)
  const run = spawnSync("cp", ["-a", "--reflink=always", join(source, "data"), join(root, "data")])
  if (run.status !== 0) throw new Error(`reflink copy failed: ${run.stderr}`)
  chmodSync(join(root, "data"), 0o700)
  return join(root, "data")
}

let nextPort = 18_400

export function trialCore(
  name: string,
  binary: string,
  stateDir: string,
  bins: Binaries,
  env: Record<string, string> = {},
): Core {
  nextPort += 1
  return new Core({
    name,
    binary,
    stateDir,
    host: "127.0.0.1",
    port: nextPort,
    log: join(dirname(stateDir), `${name}.log`),
    env: {
      // Zero plugins: PATH holds only ffmpeg, the state dir has no plugins/ directory.
      PATH: bins.ffmpegDir,
      HOME: dirname(stateDir),
      PYXIS_LOG: "info",
      ...env,
    },
  })
}

/// Claim a device in the copy's only account and make an API token for listens.
export async function grant(
  core: Core,
): Promise<{ device: string; deviceId: string; api: string; account: string }> {
  const claimed = (await core.must("auth.device.claim", { name: "migration-trial" })) as {
    bearerToken: string
    device: { id: string }
    account: { id: string }
  }
  const token = (await core.must(
    "auth.token.create",
    { name: "trial-replay", scopes: ["listen:read", "listen:write"] },
    claimed.bearerToken,
  )) as { bearerToken: string }
  return {
    device: claimed.bearerToken,
    deviceId: claimed.device.id,
    api: token.bearerToken,
    account: claimed.account.id,
  }
}

export interface Decoded {
  readonly sampled: number
  readonly served: number
  readonly digestMatched: number
  readonly decoded: number
  readonly failures: string[]
  readonly worstMs: number
}

/// Tracks that have a ready local file, by track id, with the files' blake3 digests.
export function localTracks(store: Collections): Map<string, Set<string>> {
  const files = store.mediaFiles ?? {}
  const out = new Map<string, Set<string>>()
  for (const candidate of Object.values(store.trackCandidates ?? {})) {
    if (candidate.kind !== "local" || typeof candidate.mediaFileId !== "string") continue
    const file = files[candidate.mediaFileId]
    if (file?.status !== "ready" || typeof candidate.trackId !== "string") continue
    const set = out.get(candidate.trackId) ?? new Set<string>()
    set.add(String(file.checksum))
    out.set(candidate.trackId, set)
  }
  return out
}

/// Stream an evenly spread sample of local tracks, check the bytes are one of the track's
/// files and that ffmpeg decodes them to the end.
export async function decodeSample(
  core: Core,
  bearer: string,
  store: Collections,
  sample: number,
  scratch: string,
): Promise<Decoded> {
  const tracks = [...localTracks(store).entries()].sort(([a], [b]) => (a < b ? -1 : 1))
  const step = Math.max(1, Math.floor(tracks.length / sample))
  const picked = tracks.filter((_, index) => index % step === 0).slice(0, sample)
  const failures: string[] = []
  let served = 0
  let digestMatched = 0
  let decoded = 0
  let worstMs = 0
  mkdirSync(scratch, { recursive: true, mode: 0o700 })
  for (const [index, [track, digests]] of picked.entries()) {
    const response = await core.stream(track, bearer)
    worstMs = Math.max(worstMs, response.ms)
    if (response.status !== 200) {
      failures.push(`sample ${index}: HTTP ${response.status}`)
      continue
    }
    served += 1
    const file = join(scratch, `sample-${index}`)
    writeFileSync(file, response.body, { mode: 0o600 })
    const hash = spawnSync("b3sum", ["--no-names", file], { encoding: "utf8" }).stdout.trim()
    if (digests.has(hash)) digestMatched += 1
    else failures.push(`sample ${index}: served bytes match none of the track's files`)
    const decode = spawnSync("ffmpeg", ["-v", "error", "-nostdin", "-i", file, "-f", "null", "-"], {
      encoding: "utf8",
    })
    if (decode.status === 0 && decode.stderr.trim() === "") decoded += 1
    else failures.push(`sample ${index}: ffmpeg ${decode.status} ${decode.stderr.slice(0, 200)}`)
    rmSync(file)
  }
  return { sampled: picked.length, served, digestMatched, decoded, failures, worstMs }
}
