/// One matrix installation: a real core in its own network namespace with its own key,
/// state directory, process and port, and the grants the driver holds on it.

import { spawnSync } from "node:child_process"
import { mkdirSync } from "node:fs"
import { join } from "node:path"
import { Core, eventually } from "../core"
import { blake3Bytes, type DecodeCheck, decode, type Made, writeManifest } from "./audio"
import type { Namespace } from "./lab"
import { canonical, sha256 } from "./ledger"

export const RPC_PORT = 4488
const LISTEN_KEYS = ["id", "trackId", "deviceId", "listenedAt", "playedMs", "completed", "context"]
export const UDP_PORT = 7000

export interface Identity {
  readonly local: string
  readonly device: string
  readonly deviceId: string
  readonly api: string
}

export interface JournalEntry {
  readonly kind: string
  readonly event: { readonly id: string } & Record<string, unknown>
}

export interface Settings {
  readonly binary: string
  readonly ffmpegDir: string
  readonly root: string
  readonly intervalMs: number
  readonly relay: string
}

export class Node {
  readonly core: Core
  /// Grants per scope: `acct1`, `acct2` (federated) or `local` (C's unpaired account).
  readonly ids = new Map<string, Identity>()
  readonly dir: string

  constructor(
    readonly name: string,
    readonly ns: Namespace,
    readonly settings: Settings,
    env: Record<string, string> = {},
  ) {
    this.dir = join(settings.root, name)
    mkdirSync(join(this.dir, "state"), { recursive: true, mode: 0o700 })
    this.core = new Core({
      name,
      binary: settings.binary,
      stateDir: join(this.dir, "state"),
      host: ns.address,
      port: RPC_PORT,
      netns: ns.path,
      log: join(this.dir, "core.log"),
      env: {
        PATH: settings.ffmpegDir,
        HOME: this.dir,
        PYXIS_LOG: process.env.MATRIX_CORE_LOG ?? "info",
        PYXIS_FEDERATION: "on",
        PYXIS_FEDERATION_RELAY: settings.relay,
        PYXIS_FEDERATION_BIND: `${ns.address}:${UDP_PORT}`,
        PYXIS_FEDERATION_INTERVAL_MS: String(settings.intervalMs),
        ...env,
      },
    })
  }

  async boot(): Promise<number> {
    this.core.start()
    return this.core.ready(60_000, this.core.env.PYXIS_FEDERATION !== "off")
  }

  async restart(): Promise<number> {
    await this.core.stop()
    return this.boot()
  }

  id(scope: string): Identity {
    const id = this.ids.get(scope)
    if (!id) throw new Error(`${this.name} has no grant for ${scope}`)
    return id
  }

  /// Claim the only account (`default`) as `acct1`.
  async claim(scope: string): Promise<Identity> {
    const claimed = (await this.core.must("auth.device.claim", {
      name: `${this.name}-device`,
    })) as {
      bearerToken: string
      device: { id: string }
      account: { id: string }
    }
    return this.keep(scope, claimed.account.id, claimed.bearerToken, claimed.device.id)
  }

  async createAccount(scope: string, name: string): Promise<Identity> {
    const any = [...this.ids.values()][0]
    if (!any) throw new Error("claim first")
    const created = (await this.core.must(
      "account.create",
      { name, deviceName: `${this.name}-device` },
      any.device,
    )) as { bearerToken: string; device: { id: string }; account: { id: string } }
    return this.keep(scope, created.account.id, created.bearerToken, created.device.id)
  }

  private async keep(
    scope: string,
    local: string,
    device: string,
    deviceId: string,
  ): Promise<Identity> {
    const token = (await this.core.must(
      "auth.token.create",
      { name: "matrix-listens", scopes: ["listen:read", "listen:write"] },
      device,
    )) as { bearerToken: string }
    const id = { local, device, deviceId, api: token.bearerToken }
    this.ids.set(scope, id)
    return id
  }

  rpc(scope: string, tag: string, payload: unknown) {
    return this.core.rpc(tag, payload, this.id(scope).device)
  }

  must(scope: string, tag: string, payload: unknown, ok?: string[]) {
    return this.core.must(tag, payload, this.id(scope).device, ok)
  }

  append(scope: string, events: unknown[]) {
    return this.core.rpc("listen.events.append", { events }, this.id(scope).api)
  }

  async journal(scope: string): Promise<JournalEntry[]> {
    const out: JournalEntry[] = []
    let cursor: string | undefined
    for (let page = 0; page < 1000; page += 1) {
      const value = (await this.core.must(
        "listen.journal.list",
        { limit: 500, ...(cursor === undefined ? {} : { cursor }) },
        this.id(scope).api,
      )) as { events: JournalEntry[]; nextCursor?: string }
      out.push(...value.events)
      if (!value.nextCursor) return out
      cursor = value.nextCursor
    }
    throw new Error("journal paging did not end")
  }

  /// The journal as the ledger compares it: id and the fields the driver sends.
  async ledgerJournal(scope: string): Promise<{ id: string; payload: unknown }[]> {
    return (await this.journal(scope)).map((e) => ({
      id: e.event.id,
      payload: Object.fromEntries(
        LISTEN_KEYS.filter((k) => k in e.event).map((k) => [k, e.event[k]]),
      ),
    }))
  }

  async members(scope: string): Promise<string[]> {
    const status = await this.status()
    const bindings =
      (status.bindings as { localAccount: string; members: { node: string }[] }[]) ?? []
    return (
      bindings.find((b) => b.localAccount === this.id(scope).local)?.members.map((m) => m.node) ??
      []
    )
  }

  async albums(scope: string): Promise<Record<string, unknown>[]> {
    return (await this.must(scope, "library.albums.list", {})) as Record<string, unknown>[]
  }

  async playlists(scope: string): Promise<{ id: string; title: string; trackIds: string[] }[]> {
    return (await this.must(scope, "library.playlists.list", {})) as {
      id: string
      title: string
      trackIds: string[]
    }[]
  }

  async conflicts(
    scope: string,
  ): Promise<{ domain: string; key: string; reason: string; alternatives: { id: string }[] }[]> {
    return (await this.must(scope, "account.conflicts.list", {})) as {
      domain: string
      key: string
      reason: string
      alternatives: { id: string }[]
    }[]
  }

  async snapshotRetired(scope: string): Promise<unknown[]> {
    const value = (await this.must(scope, "library.albums.snapshot", {})) as { retired?: unknown[] }
    return value.retired ?? []
  }

  async status(): Promise<Record<string, unknown>> {
    return (await this.core.control("status")) as Record<string, unknown>
  }

  async node(): Promise<string> {
    return String((await this.status()).node)
  }

  /// The replicated state of one scope as this core serves it, without core-local
  /// fields (revisions, playable formats): equal on two cores means converged.
  async state(scope: string): Promise<Record<string, unknown>> {
    const albums = (await this.albums(scope))
      .map((a) => ({
        id: a.id,
        title: a.title,
        artist: a.artist,
        year: a.year,
        addedAt: a.addedAt,
        tags: [...((a.tags as string[]) ?? [])].sort(),
        tracks: ((a.tracks as Record<string, unknown>[]) ?? []).map((t) => [
          t.id,
          t.title,
          t.trackNumber,
        ]),
      }))
      .sort((a, b) => (String(a.id) < String(b.id) ? -1 : 1))
    const playlists = (await this.playlists(scope))
      .map((p) => ({ id: p.id, title: p.title, trackIds: p.trackIds }))
      .sort((a, b) => (a.id < b.id ? -1 : 1))
    const open = await this.conflicts(scope)
    // A listen id with two payloads is limit D: each core keeps the payload it committed
    // first until a person resolves it. Converged means the same ids; compare the id only.
    const contested = new Set(open.filter((c) => c.domain === "listen").map((c) => c.key))
    const journal = (await this.journal(scope))
      .map((e) => (contested.has(e.event.id) ? canonical({ contested: e.event.id }) : canonical(e)))
      .sort()
    const settings = (await this.must(scope, "account.settings.get", {})) as {
      sourcePriority: string[]
    }
    const conflicts = open
      .map((c) => ({
        domain: c.domain,
        key: c.key,
        alternatives: c.alternatives.map((a) => a.id).sort(),
      }))
      .sort((a, b) => (`${a.domain}/${a.key}` < `${b.domain}/${b.key}` ? -1 : 1))
    // `retiredAt` is when this core wrote its tombstone: core-local, like a revision.
    const retired = (await this.snapshotRetired(scope))
      .map((r) => {
        const { retiredAt: _, ...fact } = r as Record<string, unknown>
        return canonical(fact)
      })
      .sort()
    return {
      albums,
      playlists,
      journal,
      sourcePriority: settings.sourcePriority,
      conflicts,
      retired,
    }
  }

  async digest(scope: string): Promise<string> {
    return sha256(canonical(await this.state(scope)))
  }

  /// Stream a track with the scope's device token and decode it.
  async play(scope: string, track: string, want: string): Promise<DecodeCheck> {
    const response = await this.core.stream(track, this.id(scope).device)
    return decode(response.body, want, join(this.dir, "scratch"), response.status, response.ms)
  }

  async served(scope: string, track: string): Promise<string | null> {
    const response = await this.core.stream(track, this.id(scope).device)
    return response.status === 200 ? blake3Bytes(response.body) : null
  }

  /// Import real files through `pyxis media import-local`, with the core stopped.
  async importLocal(scope: string, audioDir: string, made: Made[]): Promise<unknown> {
    const wasRunning = this.core.running
    if (wasRunning) await this.core.stop()
    const manifest = writeManifest(audioDir, this.id(scope).local, made)
    const run = spawnSync(
      this.settings.binary,
      ["media", "import-local", "--state-dir", this.core.options.stateDir, "--manifest", manifest],
      { encoding: "utf8", env: { PATH: this.settings.ffmpegDir, HOME: this.dir } },
    )
    if (run.status !== 0) throw new Error(`${this.name} import-local: ${run.stderr}`)
    if (wasRunning) await this.boot()
    return JSON.parse(run.stdout)
  }

  /// Rows of `pyxis federation media` for a scope.
  async media(scope: string): Promise<Record<string, unknown>[]> {
    const listed = (await this.core.control("media", "--account", this.id(scope).local)) as {
      files?: Record<string, unknown>[]
    }
    return listed.files ?? []
  }

  async readiness(scope: string): Promise<Record<string, unknown>> {
    return (await this.core.control("readiness", "--account", this.id(scope).local)) as Record<
      string,
      unknown
    >
  }
}

/// Pair `joiner` into the federated account `host` holds for `scope`.
export async function pair(
  host: Node,
  joiner: Node,
  scope: string,
): Promise<{ codeMatched: boolean }> {
  const hostLocal = host.id(scope).local
  const joinerLocal = joiner.id(scope).local
  const invite = (await host.core.control("invite", "--account", hostLocal)) as { ticket: string }
  const joined = (await joiner.core.control(
    "join",
    "--account",
    joinerLocal,
    "--ticket",
    invite.ticket,
    "--label",
    joiner.name,
  )) as { code: string; phase: string }
  await host.core.control("admit", "--account", hostLocal, "--code", joined.code)
  await eventually(`${joiner.name} binds ${scope}`, async () => {
    const status = (await joiner.core.control("join-status", "--account", joinerLocal)) as {
      phase: string
    }
    return status.phase === "joined"
  })
  return { codeMatched: joined.phase === "waiting" }
}

/// The federated account id bound to a local account, from `status`.
export async function federatedId(node: Node, scope: string): Promise<string | null> {
  const status = await node.status()
  const bindings =
    (status.bindings as { localAccount: string; account: string }[] | undefined) ?? []
  return bindings.find((b) => b.localAccount === node.id(scope).local)?.account ?? null
}
