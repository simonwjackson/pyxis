/// One real `pyxis` process: start, stop, SIGKILL, public RPC and the operator CLI.
/// Shared by the federation matrix and the migration trials.

import { type ChildProcess, execFile, spawn } from "node:child_process"
import { openSync } from "node:fs"
import { join } from "node:path"

export const CONTRACT_ID = "pyxis-rpc-v4"

export interface CoreOptions {
  readonly name: string
  readonly binary: string
  readonly stateDir: string
  readonly host: string
  /// The address the core binds, when it differs from the one the driver dials.
  readonly bindHost?: string
  readonly port: number
  /// A network namespace (a `/proc/<pid>/ns/net` path) the process runs in.
  readonly netns?: string
  /// A command the core runs under instead (e.g. `pasta ... --`), resolved on the
  /// driver's PATH.
  readonly wrap?: readonly string[]
  readonly env: Readonly<Record<string, string>>
  readonly log: string
}

export interface Outcome {
  readonly status: string
  readonly value: unknown
  readonly ms: number
}

export class Timeout extends Error {}

export class Core {
  private child: ChildProcess | undefined
  private exited: Promise<number | null> | undefined
  readonly options: CoreOptions
  /// The environment of the next start; `setEnv` changes it.
  readonly env: Record<string, string>
  /// Per-operation latency of every RPC this driver sent, in ms.
  readonly latency: { op: string; ms: number; core: string }[] = []

  constructor(options: CoreOptions) {
    this.options = options
    this.env = { ...options.env }
  }

  setEnv(key: string, value: string | undefined): void {
    if (value === undefined) delete this.env[key]
    else this.env[key] = value
  }

  get name(): string {
    return this.options.name
  }

  get origin(): string {
    return `http://${this.options.host}:${this.options.port}`
  }

  get running(): boolean {
    return this.child !== undefined
  }

  get pid(): number | undefined {
    return this.child?.pid
  }

  start(): void {
    if (this.child) throw new Error(`${this.name} already runs`)
    const o = this.options
    const args = [
      "--state-dir",
      o.stateDir,
      "--host",
      o.bindHost ?? o.host,
      "--port",
      String(o.port),
    ]
    const [command, argv] = o.wrap?.[0]
      ? [Bun.which(o.wrap[0]) ?? o.wrap[0], [...o.wrap.slice(1), o.binary, ...args]]
      : o.netns
        ? // The core's PATH holds only ffmpeg, so find nsenter on the driver's PATH.
          [Bun.which("nsenter") ?? "nsenter", [`--net=${o.netns}`, "--", o.binary, ...args]]
        : [o.binary, args]
    const out = openSync(o.log, "a")
    const child = spawn(command, argv, {
      env: { ...this.env },
      stdio: ["ignore", out, out],
      // A wrapper (pasta) does not pass signals on: give it a process group to signal.
      detached: o.wrap !== undefined,
    })
    this.child = child
    this.exited = new Promise((done) => child.once("exit", (code) => done(code)))
  }

  /// Wait until RPC answers and, when federation runs, the control socket answers.
  async ready(timeoutMs = 60_000, federation = true): Promise<number> {
    const started = performance.now()
    while (true) {
      if (!this.child) throw new Error(`${this.name} is not running`)
      try {
        await this.rpc("system.status.get", {}, undefined, 2_000)
        if (!federation) return performance.now() - started
        const status = (await this.control("status")) as { addrs?: unknown }
        if (Array.isArray(status.addrs)) return performance.now() - started
      } catch {
        // not yet
      }
      if (performance.now() - started > timeoutMs) throw new Timeout(`${this.name} did not start`)
      await sleep(50)
    }
  }

  private signal(child: ChildProcess, name: NodeJS.Signals): void {
    if (this.options.wrap && child.pid !== undefined) {
      try {
        process.kill(-child.pid, name)
        return
      } catch {
        // the group is gone; fall through to the child itself
      }
    }
    child.kill(name)
  }

  /// SIGTERM and wait: a clean stop.
  async stop(timeoutMs = 30_000): Promise<number | null> {
    const child = this.child
    if (!child) return null
    this.signal(child, "SIGTERM")
    const code = await Promise.race([this.exited, sleep(timeoutMs).then(() => "timeout" as const)])
    if (code === "timeout") {
      this.signal(child, "SIGKILL")
      await this.exited
    }
    this.child = undefined
    return code === "timeout" ? null : (code ?? null)
  }

  /// SIGKILL: no shutdown, as after a crash or a power cut.
  async kill9(): Promise<void> {
    const child = this.child
    if (!child) return
    this.signal(child, "SIGKILL")
    await this.exited
    this.child = undefined
  }

  async exitCode(): Promise<number | null> {
    const code = await this.exited
    this.child = undefined
    return code ?? null
  }

  async rpc(tag: string, payload: unknown, bearer?: string, timeoutMs = 20_000): Promise<Outcome> {
    const started = performance.now()
    const response = await fetch(`${this.origin}/rpc`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-pyxis-contract": CONTRACT_ID,
        ...(bearer === undefined ? {} : { authorization: `Bearer ${bearer}` }),
      },
      body: JSON.stringify({ _tag: tag, payload }),
      signal: AbortSignal.timeout(timeoutMs),
    })
    const envelope = (await response.json()) as { outcome?: { status: string; value: unknown } }
    const ms = performance.now() - started
    this.latency.push({ op: tag, ms, core: this.name })
    const outcome = envelope.outcome ?? { status: "noOutcome", value: envelope }
    return { status: outcome.status, value: outcome.value, ms }
  }

  /// `rpc`, and fail unless the outcome has one of the given statuses.
  async must(tag: string, payload: unknown, bearer?: string, ok = ["ready"]): Promise<unknown> {
    const outcome = await this.rpc(tag, payload, bearer)
    if (!ok.includes(outcome.status)) {
      throw new Error(`${this.name} ${tag}: ${outcome.status} ${JSON.stringify(outcome.value)}`)
    }
    return outcome.value
  }

  /// `GET /stream/<track>` with a bearer token; the body and timing.
  async stream(
    track: string,
    bearer: string,
  ): Promise<{ status: number; body: Uint8Array; ms: number }> {
    const started = performance.now()
    const response = await fetch(`${this.origin}/stream/${encodeURIComponent(track)}`, {
      headers: { authorization: `Bearer ${bearer}` },
      signal: AbortSignal.timeout(60_000),
    })
    const body = new Uint8Array(await response.arrayBuffer())
    const ms = performance.now() - started
    this.latency.push({ op: "GET /stream", ms, core: this.name })
    return { status: response.status, body, ms }
  }

  /// `pyxis federation --state-dir <dir> <args>`: the operator CLI, JSON out.
  control(...args: string[]): Promise<unknown> {
    const o = this.options
    return new Promise((done, fail) => {
      execFile(
        o.binary,
        ["federation", "--state-dir", o.stateDir, ...args],
        // `media` on a real library lists every file: far over the 1 MiB default.
        { env: { ...this.env }, timeout: 15_000, maxBuffer: 256 * 1024 * 1024 },
        (error, stdout, stderr) => {
          if (error)
            fail(new Error(`${this.name} federation ${args.join(" ")}: ${stderr || error.message}`))
          else done(JSON.parse(stdout))
        },
      )
    })
  }

  logPath(): string {
    return this.options.log
  }

  path(...parts: string[]): string {
    return join(this.options.stateDir, ...parts)
  }
}

export function sleep(ms: number): Promise<void> {
  return new Promise((wake) => setTimeout(wake, ms))
}

/// Poll `check` until it is true or `ms` passes; returns the time it took.
export async function eventually(
  what: string,
  check: () => Promise<boolean>,
  ms = 60_000,
): Promise<number> {
  const started = performance.now()
  while (!(await check().catch(() => false))) {
    if (performance.now() - started > ms) throw new Timeout(`timed out waiting: ${what}`)
    await sleep(100)
  }
  return performance.now() - started
}
