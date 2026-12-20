/// One pairing and sync pass in the default relay mode (n0), with no direct path between
/// the two cores: each runs in its own pasta network namespace that reaches the internet
/// but forwards no UDP in, and both namespaces carry copies of the host's addresses, so a
/// direct address one core announces never leads to the other.
///
///   bun run main.ts --pyxis <bin> --ffmpeg-dir <dir> --root <dir> --out <evidence.json>

import { mkdirSync, readFileSync, writeFileSync } from "node:fs"
import { join } from "node:path"
import { parseArgs } from "node:util"
import { Core, eventually } from "../core"
import { redact } from "../matrix/evidence"

const { values } = parseArgs({
  options: {
    pyxis: { type: "string" },
    "ffmpeg-dir": { type: "string" },
    root: { type: "string" },
    out: { type: "string" },
  },
})
const root = values.root ?? ""
const out = values.out ?? ""

/// The host's resolver is 127.0.0.53, which a pasta namespace cannot reach on its own
/// loopback. pasta forwards DNS sent to this address to the host's resolver, and each core
/// sees a resolv.conf that names it, bound over /etc/resolv.conf in a private mount
/// namespace.
const DNS = "169.254.53.53"

function core(name: string, port: number): Core {
  const dir = join(root, name)
  mkdirSync(join(dir, "state"), { recursive: true, mode: 0o700 })
  const resolv = join(dir, "resolv.conf")
  writeFileSync(resolv, `nameserver ${DNS}\n`)
  return new Core({
    name,
    binary: values.pyxis ?? "",
    stateDir: join(dir, "state"),
    host: "127.0.0.1",
    // pasta delivers forwarded connections to the namespace address, not its loopback.
    bindHost: "0.0.0.0",
    port,
    log: join(dir, "core.log"),
    // TCP in only for the driver's RPC port; no UDP in, no loopback forwarding.
    wrap: [
      "pasta",
      "--config-net",
      "-q",
      "-t",
      String(port),
      "-u",
      "none",
      "-T",
      "none",
      "-U",
      "none",
      "--dns-forward",
      DNS,
      "--",
      Bun.which("unshare") ?? "unshare",
      "--mount",
      "--",
      Bun.which("sh") ?? "sh",
      "-c",
      `${Bun.which("mount") ?? "mount"} --bind ${resolv} /etc/resolv.conf && exec "$0" "$@"`,
    ],
    env: {
      PATH: values["ffmpeg-dir"] ?? "",
      HOME: dir,
      PYXIS_LOG: "info,iroh=debug,noq_proto=info",
      PYXIS_FEDERATION: "on",
      PYXIS_FEDERATION_INTERVAL_MS: "1000",
    },
  })
}

async function claim(c: Core): Promise<{ device: string; api: string }> {
  const claimed = (await c.must("auth.device.claim", { name: c.name })) as { bearerToken: string }
  const token = (await c.must(
    "auth.token.create",
    { name: "relay", scopes: ["listen:read", "listen:write"] },
    claimed.bearerToken,
  )) as { bearerToken: string }
  return { device: claimed.bearerToken, api: token.bearerToken }
}

const x = core("relay-x", 18_611)
const y = core("relay-y", 18_612)
const result: Record<string, unknown> = { startedAt: new Date().toISOString() }
try {
  x.start()
  y.start()
  await Promise.all([x.ready(60_000), y.ready(60_000)])
  const [tx, ty] = [await claim(x), await claim(y)]
  const started = performance.now()
  const invite = (await x.control("invite", "--account", "default")) as { ticket: string }
  let joined = (await y.control("join", "--account", "default", "--ticket", invite.ticket)) as {
    code?: string
    phase?: string
  }
  result.joinFirstAnswer = joined.phase
  await eventually(
    "y's join shows a code",
    async () => {
      joined = (await y.control("join-status", "--account", "default")) as {
        code?: string
        phase?: string
      }
      return typeof joined.code === "string" && joined.code.length === 6
    },
    120_000,
  ).catch(() => undefined)
  result.joinPhase = joined.phase
  await x.control("admit", "--account", "default", "--code", joined.code ?? "")
  await eventually(
    "y joins over the relay",
    async () =>
      ((await y.control("join-status", "--account", "default")) as { phase: string }).phase ===
      "joined",
    120_000,
  )
  result.pairMs = Math.round(performance.now() - started)
  const id = "01KMRE7AY00000000000000001"
  const event = {
    id,
    trackId: "t1",
    deviceId: "relay-phone",
    listenedAt: "2026-12-20T12:00:00Z",
    playedMs: 1000,
    completed: true,
    context: "album",
  }
  const appended = await y.rpc("listen.events.append", { events: [event] }, ty.api)
  result.append = { status: appended.status, value: appended.value }
  const syncStarted = performance.now()
  const synced = await eventually(
    "x holds y's listen",
    async () => {
      const page = (await x.must("listen.journal.list", { limit: 10 }, tx.api)) as {
        events: { event: { id: string } }[]
      }
      return page.events.some((e) => e.event.id === id)
    },
    120_000,
  )
    .then(() => true)
    .catch(() => false)
  result.syncMs = Math.round(performance.now() - syncStarted)
  const added = await x.rpc(
    "library.album.add",
    {
      title: "Relay Album",
      artist: "Matrix Artist",
      tracks: [{ id: "relay-t1", title: "R", artist: "Matrix Artist" }],
    },
    tx.device,
  )
  const albumBack = await eventually(
    "y lists x's album",
    async () => {
      const albums = (await y.must("library.albums.list", {}, ty.device)) as { title: string }[]
      return albums.some((a) => a.title === "Relay Album")
    },
    120_000,
  )
    .then(() => true)
    .catch(() => false)
  const statuses = { x: await x.control("status"), y: await y.control("status") }
  // iroh logs every path it selects for a peer: a relay path or a direct IP path.
  const relayLines = (c: Core) => {
    const selected = readFileSync(c.logPath(), "utf8")
      // biome-ignore lint/suspicious/noControlCharactersInRegex: the log colours its fields
      .replace(/\x1b\[[0-9;]*m/g, "")
      .split("\n")
      .filter((l) => l.includes("path::selected"))
    return {
      relayPathsSelected: selected.filter((l) => l.includes("network_path=Relay(")).length,
      directPathsSelected: selected.filter((l) => !l.includes("network_path=Relay(")).length,
    }
  }
  result.checks = {
    paired: typeof result.pairMs === "number",
    listenSynced: appended.status === "ready" && synced,
    albumSynced: added.status === "ready" && albumBack,
  }
  result.addrs = {
    x: (statuses.x as { addrs: string[] }).addrs,
    y: (statuses.y as { addrs: string[] }).addrs,
  }
  result.paths = { x: relayLines(x), y: relayLines(y) }
  ;(result.checks as Record<string, boolean>).onlyRelayPaths = [x, y].every((c) => {
    const p = relayLines(c)
    return p.relayPathsSelected > 0 && p.directPathsSelected === 0
  })
} catch (error) {
  result.error = String(error)
} finally {
  await x.stop()
  await y.stop()
  result.finishedAt = new Date().toISOString()
  writeFileSync(out, `${JSON.stringify(redact(result), null, 2)}\n`, { mode: 0o600 })
  console.log(JSON.stringify(redact(result)))
}
process.exit(0)
