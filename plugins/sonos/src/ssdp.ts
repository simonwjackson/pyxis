import dgram from "node:dgram"

const SSDP_ADDRESS = "239.255.255.250"
const SSDP_PORT = 1900
const SEARCH_TARGET = "urn:schemas-upnp-org:device:ZonePlayer:1"

export interface SsdpDiscovery {
  discover(timeoutMs: number, hasSeeds?: boolean): Promise<readonly string[]>
}

export type MdnsBrowser = (timeoutMs: number) => Promise<string>

// Share only LAN address hints. Each operation still checks device identities and
// asks a speaker for current group membership before choosing the coordinator.
export function backgroundDiscovery(source: SsdpDiscovery): SsdpDiscovery {
  let known: readonly string[] = []
  let refresh: Promise<readonly string[]> | undefined
  return {
    async discover(timeoutMs, hasSeeds) {
      refresh ??= source
        .discover(timeoutMs)
        .then((locations) => {
          if (locations.length > 0) known = locations
          return known
        })
        .catch(() => known)
        .finally(() => {
          refresh = undefined
        })
      return hasSeeds || known.length > 0 ? known : refresh
    },
  }
}

export function createSsdpDiscovery(browseMdns: MdnsBrowser = browseAvahi): SsdpDiscovery {
  return {
    async discover(timeoutMs) {
      const [ssdp, mdns] = await Promise.all([
        discoverSsdpLocations(timeoutMs),
        discoverMdnsLocations(timeoutMs, browseMdns),
      ])
      return [...new Set([...ssdp, ...mdns])].sort()
    },
  }
}

async function discoverSsdpLocations(timeoutMs: number): Promise<readonly string[]> {
  return new Promise((resolve) => {
    const locations = new Set<string>()
    const socket = dgram.createSocket({ type: "udp4", reuseAddr: true })
    let settled = false
    const finish = () => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      try {
        socket.close()
      } catch {
        // Socket errors can race the timeout.
      }
      resolve([...locations].sort())
    }
    const timer = setTimeout(finish, timeoutMs)

    socket.on("message", (message) => {
      const location = locationFromSsdp(message.toString("utf8"))
      if (location !== undefined) locations.add(location)
    })
    socket.on("error", finish)
    socket.bind(0, "0.0.0.0", () => {
      if (settled) return
      const payload = Buffer.from(
        [
          "M-SEARCH * HTTP/1.1",
          `HOST: ${SSDP_ADDRESS}:${SSDP_PORT}`,
          'MAN: "ssdp:discover"',
          "MX: 2",
          `ST: ${SEARCH_TARGET}`,
          "",
          "",
        ].join("\r\n"),
      )
      try {
        socket.send(payload, SSDP_PORT, SSDP_ADDRESS)
        socket.send(payload, SSDP_PORT, SSDP_ADDRESS)
      } catch {
        finish()
      }
    })
  })
}

export async function discoverMdnsLocations(
  timeoutMs: number,
  browse: MdnsBrowser = browseAvahi,
): Promise<readonly string[]> {
  try {
    return locationsFromAvahi(await browse(timeoutMs))
  } catch {
    return []
  }
}

export function locationsFromAvahi(output: string): readonly string[] {
  const locations = new Set<string>()
  for (const line of output.split("\n")) {
    const fields = line.split(";")
    if (fields[0] !== "=" || fields[2] !== "IPv4" || fields[4] !== "_sonos._tcp") continue
    const location = seedLocation(fields[7] ?? "")
    if (location !== undefined) locations.add(location)
  }
  return [...locations].sort()
}

export async function browseAvahi(
  timeoutMs: number,
  spawn: () => Pick<
    Bun.Subprocess<"ignore", "pipe", "ignore">,
    "stdout" | "exited" | "kill"
  > = () =>
    Bun.spawn(["avahi-browse", "--resolve", "--terminate", "--parsable", "_sonos._tcp"], {
      stdout: "pipe",
      stderr: "ignore",
    }),
): Promise<string> {
  const process = spawn()
  let expired = false
  const timer = setTimeout(() => {
    expired = true
    // Avahi can outlive SIGTERM by tens of seconds. This read-only helper owns no
    // durable work: force its deadline so stdout/exit cannot hold the plugin call open.
    process.kill("SIGKILL")
  }, timeoutMs)
  try {
    const output = await new Response(process.stdout).text()
    await process.exited
    // A hard stop can interrupt a record halfway through an otherwise valid IPv4 address.
    return expired ? output.slice(0, output.lastIndexOf("\n") + 1) : output
  } finally {
    clearTimeout(timer)
  }
}

export function locationFromSsdp(message: string): string | undefined {
  const match = message.match(/^LOCATION:\s*(.+)$/imu)
  return match?.[1] === undefined ? undefined : sonosLocation(match[1].trim())?.href
}

export function seedLocation(host: string): string | undefined {
  const candidate = host.includes("://") ? host : `http://${host}:1400/xml/device_description.xml`
  return sonosLocation(candidate)?.href
}

export function sonosLocation(value: string): URL | undefined {
  let url: URL
  try {
    url = new URL(value)
  } catch {
    return undefined
  }
  if (
    url.protocol !== "http:" ||
    url.username.length > 0 ||
    url.password.length > 0 ||
    url.port !== "1400" ||
    !privateIpv4(url.hostname)
  ) {
    return undefined
  }
  return url
}

function privateIpv4(hostname: string): boolean {
  const parts = hostname.split(".").map((part) => Number.parseInt(part, 10))
  if (
    parts.length !== 4 ||
    parts.some(
      (part, index) =>
        !Number.isInteger(part) ||
        part < 0 ||
        part > 255 ||
        String(part) !== hostname.split(".")[index],
    )
  ) {
    return false
  }
  const [a, b] = parts as [number, number, number, number]
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168)
}
