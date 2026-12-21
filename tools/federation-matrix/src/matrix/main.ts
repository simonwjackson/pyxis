/// The real-process federation matrix. Runs inside an unprivileged user and network
/// namespace that `tools/federation-matrix/run` creates; every core gets its own network
/// namespace on a bridge with no route out.
///
///   bun run main.ts --pyxis <bin> --ffmpeg-dir <dir> --root <dir> --out <evidence.json>
///     [--legacy-root <484fac2 checkout>] [--relays ip,ip] [--only setup,rounds,...]

import { mkdirSync } from "node:fs"
import { parseArgs } from "node:util"
import { legacyClient, workerRebind } from "./clients"
import { deadline, Evidence, stats } from "./evidence"
import { killAroundListens, killAroundTransfers, refusals, staleAndRevoked } from "./interrupt"
import { Lab } from "./lab"
import { Ledger } from "./ledger"
import type { Settings } from "./node"
import { absentRound } from "./round"
import { concurrentClaims, handoffKills, limitA } from "./sessions"
import { makeNodes, setup } from "./setup"
import { twinAlbum } from "./twin"
import { NAMES, type World } from "./world"

const { values } = parseArgs({
  options: {
    pyxis: { type: "string" },
    "ffmpeg-dir": { type: "string" },
    root: { type: "string" },
    out: { type: "string" },
    "legacy-root": { type: "string" },
    relays: { type: "string", default: "" },
    only: { type: "string", default: "" },
    "deadline-ms": { type: "string", default: "2000" },
    "interval-ms": { type: "string", default: "500" },
  },
})

function need(name: "pyxis" | "ffmpeg-dir" | "root" | "out"): string {
  const value = values[name]
  if (typeof value !== "string") throw new Error(`--${name} is required`)
  return value
}

const root = need("root")
mkdirSync(root, { recursive: true, mode: 0o700 })
const settings: Settings = {
  binary: need("pyxis"),
  ffmpegDir: need("ffmpeg-dir"),
  root,
  intervalMs: Number(values["interval-ms"]),
  relay: "disabled",
}
const only = new Set((values.only ?? "").split(",").filter(Boolean))
const wants = (part: string) => only.size === 0 || only.has(part)

const ev = new Evidence(need("out"))
const lab = await Lab.open(NAMES)
const world: World = {
  lab,
  nodes: makeNodes(lab, settings),
  ledger: new Ledger(),
  ev,
  samples: [],
  audio: new Map(),
  root,
  relays: (values.relays ?? "").split(",").filter(Boolean),
  deadlineMs: Number(values["deadline-ms"]),
  federated: new Map(),
}
ev.section("run", {
  startedAt: new Date().toISOString(),
  relayMode: settings.relay,
  intervalMs: settings.intervalMs,
  deadlineMs: world.deadlineMs,
  relaysProbed: world.relays.length,
})

/// Debugging: keep the cores up after a failure until the hold file is removed.
let held = false
async function holdIfFailed(): Promise<void> {
  const hold = process.env.MATRIX_HOLD_FILE
  if (held || !hold || ev.verdicts.every((v) => v.pass)) return
  held = true
  await Bun.write(hold, "remove this file to let the matrix go on\n")
  const until = Date.now() + 30 * 60_000
  while ((await Bun.file(hold).exists()) && Date.now() < until) await Bun.sleep(1_000)
}

async function step(name: string, body: () => Promise<unknown>) {
  if (!wants(name)) return
  const started = performance.now()
  try {
    await body()
  } catch (error) {
    ev.verdict(
      `${name} (aborted)`,
      { completed: false },
      { error: String(error), stack: (error as Error).stack },
    )
  }
  console.log(`[matrix] ${name} took ${Math.round((performance.now() - started) / 1000)} s`)
  await holdIfFailed()
}

try {
  await setup(world)
  await step("rounds", async () => {
    for (const absent of NAMES) await absentRound(world, absent)
  })
  await step("twin", () => twinAlbum(world))
  await step("sessions", async () => {
    await handoffKills(world)
    await concurrentClaims(world)
    await limitA(world)
  })
  await step("listens", () => killAroundListens(world))
  await step("transfers", () => killAroundTransfers(world))
  await step("refusals", () => refusals(world))
  await step("revocation", () => staleAndRevoked(world))
  await step("rebind", () => workerRebind(world))
  const legacy = values["legacy-root"]
  if (legacy) await step("legacy", () => legacyClient(world, settings, legacy))
} finally {
  const partition = world.samples.filter(
    (s) => s.phase.endsWith(":partition") || s.phase.startsWith("limitA"),
  )
  ev.section("latency", {
    partitionDeadline: deadline(partition, world.deadlineMs),
    partition: stats(partition),
    connected: stats(world.samples.filter((s) => s.phase === "setup")),
    all: deadline(world.samples, world.deadlineMs),
  })
  ev.section("finishedAt", new Date().toISOString())
  for (const node of Object.values(world.nodes)) await node.core.stop().catch(() => null)
  lab.close()
}
process.exit(ev.verdicts.every((v) => v.pass) ? 0 : 1)
