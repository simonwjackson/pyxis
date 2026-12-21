/// The matrix network: one network namespace per core, all on one bridge in the lab
/// namespace, no default route anywhere and no interface to the outside. A cut between two
/// cores is an nftables table in each core's namespace that drops every packet to and from
/// the other. The driver runs in the lab namespace (inside an unprivileged user namespace)
/// and reaches each core over the bridge.

import { type ChildProcess, spawn, spawnSync } from "node:child_process"

export const BRIDGE = "br0"
export const LAB_ADDRESS = "10.77.0.1"

/// The address of the core at `index` (0-based) on the bridge.
export function coreAddress(index: number): string {
  return `10.77.0.${10 + index}`
}

/// The nftables script that drops all traffic between this namespace and `peer`.
export function cutScript(table: string, peer: string): string {
  return [
    `table inet ${table} {`,
    "  chain input {",
    "    type filter hook input priority -10; policy accept;",
    `    ip saddr ${peer} drop`,
    "  }",
    "  chain output {",
    "    type filter hook output priority -10; policy accept;",
    `    ip daddr ${peer} drop`,
    "  }",
    "}",
    "",
  ].join("\n")
}

export function cutTable(peer: string): string {
  return `cut_${peer.replaceAll(".", "_")}`
}

export interface Run {
  readonly status: number | null
  readonly stdout: string
  readonly stderr: string
  readonly ms: number
}

export function run(command: string, args: string[], input?: string): Run {
  const started = performance.now()
  const result = spawnSync(command, args, { encoding: "utf8", input, timeout: 30_000 })
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
    ms: performance.now() - started,
  }
}

function must(command: string, args: string[], input?: string): string {
  const result = run(command, args, input)
  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")}: ${result.status} ${result.stderr}`)
  }
  return result.stdout
}

/// One core's network namespace, held open by a sleeping process.
export class Namespace {
  private readonly holder: ChildProcess
  constructor(
    readonly name: string,
    readonly address: string,
  ) {
    this.holder = spawn("unshare", ["--net", "--", "sleep", "infinity"], { stdio: "ignore" })
  }

  get path(): string {
    return `/proc/${this.holder.pid}/ns/net`
  }

  get pid(): number {
    const pid = this.holder.pid
    if (pid === undefined) throw new Error(`${this.name}: holder did not start`)
    return pid
  }

  /// Run a command inside this namespace.
  exec(command: string, args: string[], input?: string): Run {
    return run("nsenter", [`--net=${this.path}`, "--", command, ...args], input)
  }

  mustExec(command: string, args: string[], input?: string): string {
    return must("nsenter", [`--net=${this.path}`, "--", command, ...args], input)
  }

  close(): void {
    this.holder.kill("SIGKILL")
  }
}

export class Lab {
  readonly namespaces = new Map<string, Namespace>()

  /// Bring up the bridge in the lab namespace and one namespace per core name.
  static async open(names: string[]): Promise<Lab> {
    const lab = new Lab()
    must("ip", ["link", "set", "lo", "up"])
    must("ip", ["link", "add", BRIDGE, "type", "bridge"])
    must("ip", ["addr", "add", `${LAB_ADDRESS}/24`, "dev", BRIDGE])
    must("ip", ["link", "set", BRIDGE, "up"])
    for (const [index, name] of names.entries()) await lab.add(name, coreAddress(index))
    return lab
  }

  async add(name: string, address: string): Promise<Namespace> {
    const ns = new Namespace(name, address)
    // The holder must have entered its namespace before a link moves into it.
    for (let tries = 0; tries < 100; tries += 1) {
      const mine = run("readlink", ["/proc/self/ns/net"]).stdout.trim()
      const its = run("readlink", [ns.path]).stdout.trim()
      if (its !== "" && its !== mine) break
      await new Promise((wake) => setTimeout(wake, 20))
    }
    // IPv4 only: the cut is written for IPv4, so no IPv6 (link-local or other) may exist.
    ns.mustExec("sh", [
      "-c",
      "echo 1 > /proc/sys/net/ipv6/conf/default/disable_ipv6 && echo 1 > /proc/sys/net/ipv6/conf/all/disable_ipv6",
    ])
    const host = `v-${name}`
    must("ip", [
      "link",
      "add",
      host,
      "type",
      "veth",
      "peer",
      "name",
      "eth0",
      "netns",
      String(ns.pid),
    ])
    must("ip", ["link", "set", host, "master", BRIDGE, "up"])
    ns.mustExec("ip", ["link", "set", "lo", "up"])
    ns.mustExec("ip", ["addr", "add", `${address}/24`, "dev", "eth0"])
    ns.mustExec("ip", ["link", "set", "eth0", "up"])
    this.namespaces.set(name, ns)
    return ns
  }

  ns(name: string): Namespace {
    const ns = this.namespaces.get(name)
    if (!ns) throw new Error(`no namespace ${name}`)
    return ns
  }

  /// Drop every packet between `a` and `b`, in both namespaces.
  cut(a: string, b: string): void {
    const [x, y] = [this.ns(a), this.ns(b)]
    x.mustExec("nft", ["-f", "-"], cutScript(cutTable(y.address), y.address))
    y.mustExec("nft", ["-f", "-"], cutScript(cutTable(x.address), x.address))
  }

  heal(a: string, b: string): void {
    const [x, y] = [this.ns(a), this.ns(b)]
    x.exec("nft", ["delete", "table", "inet", cutTable(y.address)])
    y.exec("nft", ["delete", "table", "inet", cutTable(x.address)])
  }

  close(): void {
    for (const ns of this.namespaces.values()) ns.close()
  }
}

export interface CutProof {
  readonly from: string
  readonly to: string
  /// ICMP to the peer: every probe lost.
  readonly pingLost: boolean
  /// A TCP dial to the peer's RPC port: cut off by the deadline, not refused.
  readonly dialTimedOut: boolean
  readonly dialMs: number
  /// The namespace has no default route, IPv4 or IPv6.
  readonly defaultRoutes: number
  /// IPv6 addresses in the namespace (must be none).
  readonly ipv6Addresses: number
  /// Per relay address: the dial failed at once (no route) or by timeout.
  readonly relays: { address: string; reachable: boolean; detail: string }[]
}

/// Show that `from` cannot reach `to`, and reaches no relay.
export function proveCut(from: Namespace, to: Namespace, port: number, relays: string[]): CutProof {
  const ping = from.exec("ping", ["-c", "2", "-W", "1", "-n", to.address])
  const dial = from.exec("timeout", ["3", "bash", "-c", `exec 3<>/dev/tcp/${to.address}/${port}`])
  const routes =
    from.exec("ip", ["-4", "route", "show", "default"]).stdout.trim().split("\n").filter(Boolean)
      .length +
    from.exec("ip", ["-6", "route", "show", "default"]).stdout.trim().split("\n").filter(Boolean)
      .length
  return {
    from: from.name,
    to: to.name,
    ipv6Addresses: from.exec("ip", ["-6", "-o", "addr"]).stdout.trim().split("\n").filter(Boolean)
      .length,
    pingLost: ping.status !== 0,
    dialTimedOut: dial.status === 124,
    dialMs: Math.round(dial.ms),
    defaultRoutes: routes,
    relays: relays.map((address) => {
      const probe = from.exec("timeout", ["3", "bash", "-c", `exec 3<>/dev/tcp/${address}/443`])
      return {
        address,
        reachable: probe.status === 0,
        detail: probe.status === 124 ? "timeout" : (probe.stderr.trim().split("\n").pop() ?? ""),
      }
    }),
  }
}

/// Show that `from` reaches `to` again: a TCP dial to its RPC port connects.
export function proveLink(from: Namespace, to: Namespace, port: number): boolean {
  return (
    from.exec("timeout", ["3", "bash", "-c", `exec 3<>/dev/tcp/${to.address}/${port}`]).status === 0
  )
}
