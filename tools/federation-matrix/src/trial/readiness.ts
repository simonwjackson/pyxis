/// Readiness on real data (D90): an upgraded copy pairs with an empty peer over loopback,
/// syncs everything it may, and must then answer `ready: true` while naming what stays
/// behind, the Soulseek downloads first among it.

import { mkdirSync } from "node:fs"
import { join } from "node:path"
import { eventually, sleep } from "../core"
import { type Binaries, freshCopy, trialCore } from "./copies"

const FED = (port: number): Record<string, string> => ({
  PYXIS_FEDERATION: "on",
  PYXIS_FEDERATION_RELAY: "disabled",
  PYXIS_FEDERATION_BIND: `127.0.0.1:${port}`,
  PYXIS_FEDERATION_INTERVAL_MS: "250",
  PYXIS_FEDERATION_MEDIA_TURN_BYTES: String(4 * 1024 ** 3),
})

interface Args {
  readonly source: string
  readonly work: string
  readonly bins: Binaries
  readonly expectedSoulseek: number
  readonly log: (line: string) => void
}

export async function readinessAfterSync({ source, work, bins, expectedSoulseek, log }: Args) {
  log("readiness: pair an upgraded copy with an empty peer and sync")
  const data = freshCopy(source, work, "readiness-copy")
  const peerData = join(work, "readiness-peer", "data")
  mkdirSync(peerData, { recursive: true, mode: 0o700 })
  const copy = trialCore("readiness-copy", bins.next, data, bins, FED(18_701))
  const peer = trialCore("readiness-peer", bins.next, peerData, bins, FED(18_702))
  copy.start()
  peer.start()
  try {
    await Promise.all([copy.ready(120_000, true), peer.ready(120_000, true)])
    const claimed = (await peer.must("auth.device.claim", { name: "readiness-peer" })) as {
      bearerToken: string
    }
    const started = performance.now()
    const invite = (await copy.control("invite", "--account", "default")) as { ticket: string }
    await peer.control("join", "--account", "default", "--ticket", invite.ticket)
    let code = ""
    await eventually("the peer's join shows a code", async () => {
      const status = (await peer.control("join-status", "--account", "default")) as {
        code?: string
      }
      code = status.code ?? ""
      return code.length === 6
    })
    await copy.control("admit", "--account", "default", "--code", code)
    await eventually(
      "the peer joins",
      async () =>
        ((await peer.control("join-status", "--account", "default")) as { phase: string }).phase ===
        "joined",
    )
    const pairedMs = Math.round(performance.now() - started)
    let report: Record<string, unknown> = {}
    const readyMs = await eventually(
      "the copy answers ready",
      async () => {
        report = (await copy.control("readiness", "--account", "default")) as Record<
          string,
          unknown
        >
        if (report.ready !== true) await sleep(2_000)
        return report.ready === true
      },
      40 * 60_000,
    )
      .then((ms) => Math.round(ms))
      .catch(() => null)
    const peerFiles =
      (
        (await peer.control("media", "--account", "default")) as {
          files?: { provenance: string; playable: boolean }[]
        }
      ).files ?? []
    const consequences = report.consequences as {
      filesStayingBehind?: Record<string, { files: number; bytes: number }>
      tracks?: Record<string, { count: number; bytes: number }>
    }
    const soulseek = consequences?.filesStayingBehind?.soulseek
    const albumsOnPeer = claimed
      ? (
          (await peer.rpc("library.albums.list", {}, claimed.bearerToken)).value as
            | unknown[]
            | undefined
        )?.length
      : null
    return {
      pairedMs,
      readyMs,
      ready: report.ready,
      blockers: report.blockers,
      consequences,
      summary: report.summary,
      soulseekStayingBehind: soulseek ?? null,
      soulseekMatchesEvidence: soulseek?.files === expectedSoulseek,
      peer: {
        mirrorCopies: peerFiles.filter((f) => f.provenance === "mirror" && f.playable).length,
        albums: albumsOnPeer,
      },
    }
  } finally {
    await copy.stop()
    await peer.stop()
  }
}
