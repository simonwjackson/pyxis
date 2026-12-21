/// Migration and rollback trials on disposable copies of a real Pyxis v2 state directory.
///
/// Usage (inside a loopback-only network namespace; `tools/federation-matrix/trial` sets
/// it up): bun run main.ts --source <snapshot> --work <dir> --next <pyxis> --deployed
/// <pyxis> --ffmpeg-dir <dir> --out <evidence.json>
///
/// Never writes to the snapshot. Every step makes its own reflinked copy under --work.
/// The evidence holds counts, digests and timings only.

import { rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { parseArgs } from "node:util"
import { sleep } from "../core"
import { assertIsolated, type Binaries, decodeSample, freshCopy, grant, trialCore } from "./copies"
import { inventory } from "./inventory"
import { readinessAfterSync } from "./readiness"
import { rollback } from "./rollback"
import { type Collections, diffStores, type StoreDiff, unexpected } from "./store"

const { values } = parseArgs({
  options: {
    source: { type: "string" },
    work: { type: "string" },
    next: { type: "string" },
    deployed: { type: "string" },
    "ffmpeg-dir": { type: "string" },
    out: { type: "string" },
    sample: { type: "string", default: "12" },
    keep: { type: "boolean", default: false },
    // Comma list of steps to run (deployed, migrate, kill9, readiness, rollback); all by default.
    only: { type: "string", default: "" },
  },
})

function need(name: keyof typeof values): string {
  const value = values[name]
  if (typeof value !== "string") throw new Error(`--${name} is required`)
  return value
}

const source = need("source")
const work = need("work")
const out = need("out")
const bins: Binaries = {
  next: need("next"),
  deployed: need("deployed"),
  ffmpegDir: need("ffmpeg-dir"),
}
const sample = Number(values.sample)

interface Compared {
  readonly diff: StoreDiff
  /// Diff entries outside what a migration may do.
  readonly unexpected: string[]
}

function compare(before: Collections, after: Collections): Compared {
  const diff = diffStores(before, after)
  return { diff, unexpected: unexpected(diff) }
}

const evidence: Record<string, unknown> = { startedAt: new Date().toISOString() }
const save = () => writeFileSync(out, `${JSON.stringify(evidence, null, 2)}\n`, { mode: 0o600 })
const log = (line: string) => console.log(`[trial ${new Date().toISOString()}] ${line}`)

evidence.isolation = { interfaces: assertIsolated(), routes: 0 }
log("preflight inventory of the snapshot (read only, blake3 of every media file)")
const pre = inventory(join(source, "data"), true)
const backup = inventory(join(source, "pyxis-backup-20261125T054306Z-pre-u56"), false)
evidence.preflight = pre.inventory
evidence.olderBackup = { facts: backup.inventory.facts }
save()

/// Open a copy with one binary, wait for RPC, stop cleanly; the inventory after it.
async function openOnce(
  name: string,
  binary: string,
  data: string,
  env: Record<string, string>,
  federation: boolean,
): Promise<{ readyMs: number; exit: number | null }> {
  const core = trialCore(name, binary, data, bins, env)
  core.start()
  const readyMs = await core.ready(120_000, federation)
  const exit = await core.stop()
  return { readyMs, exit }
}

const FED_ON = { PYXIS_FEDERATION: "on" }

async function deployedOpen(): Promise<Collections> {
  log("consistency: the deployed binary opens a copy")
  const data = freshCopy(source, work, "deployed-open")
  const opened = await openOnce("deployed-open", bins.deployed, data, {}, false)
  const after = inventory(data, false)
  evidence.deployedOpen = {
    ...opened,
    compared: compare(pre.store, after.store),
    facts: after.inventory.facts,
  }
  save()
  return after.store
}

async function migrate(
  name: string,
  env: Record<string, string>,
  federation: boolean,
  baseline: Collections,
) {
  log(`migrate ${name}`)
  const data = freshCopy(source, work, name)
  const first = await openOnce(name, bins.next, data, env, federation)
  const after = inventory(data, true)
  const reopened = []
  for (let n = 1; n <= 2; n += 1) {
    const again = await openOnce(`${name}-reopen${n}`, bins.next, data, env, federation)
    const now = inventory(data, false)
    reopened.push({ ...again, changedSinceFirstOpen: compare(after.store, now.store).diff })
  }
  const core = trialCore(`${name}-serve`, bins.next, data, bins, env)
  core.start()
  await core.ready(120_000, federation)
  const tokens = await grant(core)
  const plugins = await core.rpc("plugin.list", {}, tokens.device)
  const decoded = await decodeSample(
    core,
    tokens.device,
    after.store,
    sample,
    join(work, name, "scratch"),
  )
  await core.stop()
  const result = {
    first,
    compared: compare(pre.store, after.store),
    comparedWithDeployedOpen: compare(baseline, after.store),
    inventory: after.inventory,
    provenanceMatchesEvidence:
      JSON.stringify(pre.inventory.provenanceExpected) ===
      JSON.stringify({
        operatorImport: after.inventory.provenanceRecorded.operatorImport,
        providerDownload: after.inventory.provenanceRecorded.providerDownload,
        unknown: after.inventory.provenanceRecorded.unknown,
      }),
    reopened,
    plugins: {
      status: plugins.status,
      count: Array.isArray(plugins.value) ? plugins.value.length : null,
    },
    decoded,
  }
  evidence[name] = result
  save()
  return after
}

/// kill -9 at a point after start, then a clean retry; per point a fresh copy.
async function killPoints(points: number[]) {
  const results = []
  for (const delay of points) {
    log(`kill -9 after ${delay} ms`)
    const name = `kill9-${delay}ms`
    const data = freshCopy(source, work, name)
    const core = trialCore(name, bins.next, data, bins, FED_ON)
    core.start()
    await sleep(delay)
    await core.kill9()
    const atKill = inventory(data, false).inventory
    const retry = await openOnce(`${name}-retry`, bins.next, data, FED_ON, true)
    const twice = await openOnce(`${name}-retry2`, bins.next, data, FED_ON, true)
    const after = inventory(data, false)
    results.push({
      delayMs: delay,
      atKill: {
        unclassified: atKill.provenanceRecorded.unclassified,
        stageFiles: atKill.stageFiles,
      },
      retry,
      twice,
      compared: compare(pre.store, after.store),
      provenanceRecorded: after.inventory.provenanceRecorded,
      facts: after.inventory.facts,
      media: after.inventory.media,
    })
    if (!values.keep) rmSync(join(work, name), { recursive: true, force: true })
  }
  // One copy interrupted at every point in a row, then retried.
  log("kill -9 at every point on one copy")
  const data = freshCopy(source, work, "kill9-sequence")
  for (const delay of points) {
    const core = trialCore(`seq-${delay}`, bins.next, data, bins, FED_ON)
    core.start()
    await sleep(delay)
    await core.kill9()
  }
  const retry = await openOnce("kill9-sequence-retry", bins.next, data, FED_ON, true)
  const after = inventory(data, true)
  evidence.kill9 = {
    points: results,
    sequence: {
      retry,
      compared: compare(pre.store, after.store),
      provenanceRecorded: after.inventory.provenanceRecorded,
      media: after.inventory.media,
      facts: after.inventory.facts,
    },
  }
  save()
}

const only = new Set((values.only ?? "").split(",").filter(Boolean))
const wants = (step: string) => only.size === 0 || only.has(step)
const baseline = wants("deployed") || wants("migrate") ? await deployedOpen() : pre.store
if (wants("migrate")) await migrate("migrate-federation-off", {}, false, baseline)
if (wants("migrate")) await migrate("migrate-federation-on", FED_ON, true, baseline)
if (wants("kill9")) await killPoints([30, 150, 600, 1200, 1400, 1600, 1800, 2000, 2200, 2500])
if (wants("readiness"))
  evidence.readinessAfterSync = await readinessAfterSync({
    source,
    work,
    bins,
    log,
  })
save()
if (!values.keep) rmSync(join(work, "readiness-peer"), { recursive: true, force: true })
if (wants("rollback"))
  evidence.rollback = await rollback({ source, work, bins, pre: pre.store, log })
evidence.finishedAt = new Date().toISOString()
save()
if (!values.keep) {
  rmSync(work, { recursive: true, force: true })
  evidence.copiesDeleted = work
  save()
}
log(`evidence written to ${out}`)
