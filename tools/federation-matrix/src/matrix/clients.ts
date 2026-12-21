/// Step 6: an unchanged 484fac2 client against one core with federation off, and the
/// current worker rebinding to a survivor when its core is destroyed.

import { spawnSync } from "node:child_process"
import { join } from "node:path"
import { Node, type Settings } from "./node"
import { eventId, type World } from "./world"

const here = import.meta.dir

function script(name: string, args: string[], env: Record<string, string>) {
  const run = spawnSync("bun", ["run", join(here, "..", "clients", name), ...args], {
    encoding: "utf8",
    env: { ...process.env, ...env },
    timeout: 300_000,
  })
  const last = run.stdout.trim().split("\n").pop() ?? ""
  try {
    return { ok: run.status === 0, report: JSON.parse(last) as Record<string, unknown>, stderr: "" }
  } catch {
    return {
      ok: false,
      report: {} as Record<string, unknown>,
      stderr: `${run.status} ${run.stderr.slice(-800)}`,
    }
  }
}

export async function legacyClient(world: World, settings: Settings, legacyRoot: string) {
  const ns = await world.lab.add("s", "10.77.0.20")
  const single = new Node("s", ns, settings, { PYXIS_FEDERATION: "off" })
  await single.boot()
  const run = script("legacy-client.ts", [], {
    CLIENT_ROOT: legacyRoot,
    ORIGIN: single.core.origin,
  })
  const noFederationFiles = !(await Bun.file(single.core.path("federation", "node.key")).exists())
  await single.core.stop()
  const r = run.report
  return world.ev.verdict(
    "an unchanged 484fac2 client works against one core with federation off",
    {
      ran: run.ok,
      claimed: r.claim === "ready",
      albumAdded: r.albumAdd === "ready",
      pulledAlbum: r.albums === 1,
      sessionListed: Number(r.sessions) >= 1,
      pushedThree: r.pushed === 3 && r.dropped === 0,
      drainedOnce: r.secondPass === 0 && r.outbox === 0 && r.journalEachOnce === true,
      noFederationFiles,
    },
    { report: r, stderr: run.stderr },
  )
}

export async function workerRebind(world: World) {
  const { a, b } = world.nodes
  const account = (await a.must("acct1", "account.list", {})) as {
    id: string
    name: string
    isDefault: boolean
    createdAt: string
  }[]
  const mine = account.find((x) => x.id === a.id("acct1").local)
  const ids = [eventId("WR"), eventId("WR"), eventId("WR")]
  const input = {
    a: {
      origin: a.core.origin,
      device: a.id("acct1").device,
      deviceId: a.id("acct1").deviceId,
      pid: a.core.pid,
      stateDir: a.core.options.stateDir,
    },
    b: { origin: b.core.origin, device: b.id("acct1").device },
    // C is removed by now (revocation scenario); B is the survivor and the check.
    c: { origin: b.core.origin, api: b.id("acct1").api },
    account: mine,
    ids,
  }
  const run = script("worker-rebind.ts", [JSON.stringify(input)], {})
  await a.core.exitCode().catch(() => null)
  for (const id of ids) {
    world.ledger.ackListen(
      "acct1",
      id,
      {
        id,
        trackId: "m1-t1",
        deviceId: a.id("acct1").deviceId,
        listenedAt: "2026-12-20T12:00:00Z",
        playedMs: 31_000,
        completed: true,
        context: "album",
      },
      "worker",
    )
  }
  const r = run.report
  const onB = r.onB as number[] | undefined
  return world.ev.verdict(
    "the current worker rebinds to a survivor when its core is destroyed and drains once",
    {
      ran: run.ok,
      replicatedBeforeDestroy: r.replicatedBeforeDestroy === true,
      sameDeviceContinued: r.sameDevice === true,
      drainedWithoutDrops:
        (r.drained as { dropped: number; failure: string | null } | undefined)?.dropped === 0,
      nothingLeft: r.secondPass === 0 && r.outboxEmpty === true,
      eachOnceOnSurvivor: Array.isArray(onB) && onB.every((n) => n === 1),
      eachOnceByApiRead: r.cHoldsEachOnce === true,
      keptAlbums: r.albumsAfter === r.albumsBefore,
    },
    { report: r, stderr: run.stderr },
  )
}
