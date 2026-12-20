/// Real `pyxis` processes for worker tests: distinct state directories and node keys,
/// paired over iroh with direct loopback addresses, driven through public RPC and the
/// `pyxis federation` CLI. Test support only; never imported by the worker.

import { type ChildProcess, execFile, spawn } from "node:child_process"
import { createSocket } from "node:dgram"
import { existsSync, mkdtempSync, rmSync } from "node:fs"
import { createServer } from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { RPC_CONTRACT_ID } from "../../../../../contracts/generated/pyxis"

const root = resolve(fileURLToPath(new URL(".", import.meta.url)), "../../../../..")
export const PYXIS_BIN = process.env.PYXIS_BIN ?? join(root, "target", "debug", "pyxis")
export const HAVE_PYXIS = existsSync(PYXIS_BIN)

async function freeTcp(): Promise<number> {
  return new Promise((done) => {
    const server = createServer()
    server.listen(0, "127.0.0.1", () => {
      const address = server.address()
      server.close(() => done(typeof address === "object" && address !== null ? address.port : 0))
    })
  })
}

async function freeUdp(): Promise<number> {
  return new Promise((done) => {
    const socket = createSocket("udp4")
    socket.bind(0, "127.0.0.1", () => {
      const port = socket.address().port
      socket.close(() => done(port))
    })
  })
}

export async function eventually(
  what: string,
  check: () => Promise<boolean>,
  ms = 45_000,
): Promise<void> {
  const deadline = Date.now() + ms
  while (!(await check().catch(() => false))) {
    if (Date.now() > deadline) throw new Error(`timed out waiting: ${what}`)
    await new Promise((wake) => setTimeout(wake, 100))
  }
}

export interface Grant {
  readonly account: { id: string; name: string; isDefault: boolean; createdAt: string }
  readonly device: { id: string; name: string }
  readonly bearerToken: string
}

export class RealCore {
  readonly dir = mkdtempSync(join(tmpdir(), "pyx-worker-"))
  private child: ChildProcess | undefined
  http = 0
  private udp = 0

  constructor(readonly name: string) {}

  get origin(): string {
    return `http://127.0.0.1:${this.http}`
  }

  async start(): Promise<void> {
    this.http = await freeTcp()
    this.udp = await freeUdp()
    this.child = spawn(PYXIS_BIN, ["--state-dir", this.dir, "--port", String(this.http)], {
      env: {
        ...process.env,
        PYXIS_LOG: "warn",
        PYXIS_FEDERATION: "on",
        PYXIS_FEDERATION_RELAY: "disabled",
        PYXIS_FEDERATION_BIND: `127.0.0.1:${this.udp}`,
        PYXIS_FEDERATION_INTERVAL_MS: "100",
      },
      stdio: "ignore",
    })
    await eventually(`${this.name} starts`, async () => {
      await this.rpc("system.status.get", {})
      const status = await this.federation("status")
      return Array.isArray((status as { addrs?: unknown }).addrs)
    })
  }

  /// SIGKILL and delete the state directory: the core is switched off for good.
  destroy(): void {
    this.child?.kill("SIGKILL")
    this.child = undefined
    rmSync(this.dir, { recursive: true, force: true })
  }

  async rpc(
    tag: string,
    payload: unknown,
    bearer?: string,
  ): Promise<{ status: string; value: unknown }> {
    const response = await fetch(`${this.origin}/rpc`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "x-pyxis-contract": RPC_CONTRACT_ID,
        ...(bearer === undefined ? {} : { authorization: `Bearer ${bearer}` }),
      },
      body: JSON.stringify({ _tag: tag, payload }),
    })
    const envelope = (await response.json()) as { outcome: { status: string; value: unknown } }
    return envelope.outcome
  }

  async federation(...args: string[]): Promise<unknown> {
    return new Promise((done, fail) => {
      execFile(PYXIS_BIN, ["federation", "--state-dir", this.dir, ...args], (error, stdout) => {
        if (error) fail(error)
        else done(JSON.parse(stdout))
      })
    })
  }

  async claim(): Promise<Grant> {
    const claimed = await this.rpc("auth.device.claim", { name: this.name })
    return claimed.value as Grant
  }
}

/// Invite on `host`, join from `joiner`, admit the code, wait until the joiner is bound.
export async function pair(host: RealCore, joiner: RealCore): Promise<void> {
  const invite = (await host.federation("invite", "--account", "default")) as { ticket: string }
  const joined = (await joiner.federation(
    "join",
    "--account",
    "default",
    "--ticket",
    invite.ticket,
    "--label",
    joiner.name,
  )) as { code: string }
  await host.federation("admit", "--account", "default", "--code", joined.code)
  await eventually("the joiner binds its account", async () => {
    const status = (await joiner.federation("join-status", "--account", "default")) as {
      phase: string
    }
    return status.phase === "joined"
  })
}
