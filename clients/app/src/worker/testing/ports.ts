/// Ports for real test cores that no other process takes before the core binds them.
///
/// A port found by listening on port 0 comes from the kernel's ephemeral range and is free
/// again the moment the probe closes, so any process on the host can take it before the
/// core binds it ("did not start"). A held port is chosen below the ephemeral range, where
/// the kernel never hands out a port for port 0 or an outgoing connection, and a lock file
/// with this process id names it until `release`, so another run of this harness skips it.
/// A lock whose process is gone is taken over. The Rust harness,
/// `services/pyxis/tests/federation_support/ports.rs`, follows the same rule.
/// Test support only.

import { createSocket } from "node:dgram"
import { closeSync, mkdirSync, openSync, readFileSync, unlinkSync, writeSync } from "node:fs"
import { createServer } from "node:net"
import { join } from "node:path"

export type PortKind = "tcp" | "udp"

export interface HeldPort {
  readonly kind: PortKind
  readonly port: number
  readonly lock: string
}

const LOCKS = "/tmp/pyxis-test-ports"
let turn = 0

/// The first port of the kernel's ephemeral range (32768 by default on Linux).
export function ephemeralFloor(): number {
  try {
    const low = Number(
      readFileSync("/proc/sys/net/ipv4/ip_local_port_range", "utf8").split(/\s+/)[0],
    )
    return Number.isInteger(low) && low > 2048 ? low : 32768
  } catch {
    return 32768
  }
}

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (cause) {
    return (cause as NodeJS.ErrnoException).code === "EPERM"
  }
}

function lockPort(path: string): boolean {
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const fd = openSync(path, "wx")
      writeSync(fd, String(process.pid))
      closeSync(fd)
      return true
    } catch {
      let owner = Number.NaN
      try {
        owner = Number(readFileSync(path, "utf8"))
      } catch {
        // Released between the open and the read: try again.
      }
      if (Number.isInteger(owner) && owner > 0 && alive(owner)) return false
      try {
        unlinkSync(path)
      } catch {
        return false
      }
    }
  }
  return false
}

async function bindable(kind: PortKind, port: number): Promise<boolean> {
  return new Promise((done) => {
    if (kind === "tcp") {
      const server = createServer()
      server.once("error", () => done(false))
      server.listen(port, "127.0.0.1", () => server.close(() => done(true)))
    } else {
      const socket = createSocket("udp4")
      socket.once("error", () => {
        socket.close()
        done(false)
      })
      socket.bind(port, "127.0.0.1", () => socket.close(() => done(true)))
    }
  })
}

/// Hold a free port below the ephemeral range until `release`.
export async function holdPort(kind: PortKind): Promise<HeldPort> {
  mkdirSync(LOCKS, { recursive: true })
  const top = ephemeralFloor()
  const bottom = Math.max(1024, Math.floor(top / 2))
  const span = top - bottom
  turn += 7919
  const seed = (process.pid * 2654435761 + turn) % span
  for (let step = 0; step < span; step++) {
    const port = bottom + ((seed + step) % span)
    const lock = join(LOCKS, `${kind}-${port}.pid`)
    if (!lockPort(lock)) continue
    if (await bindable(kind, port)) return { kind, port, lock }
    release({ kind, port, lock })
  }
  throw new Error(`no free ${kind} port in ${bottom}..${top}`)
}

export function release(held: HeldPort): void {
  try {
    unlinkSync(held.lock)
  } catch {
    // Already gone.
  }
}
