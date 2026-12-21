/// Readiness on real data (D90): an upgraded copy pairs with an empty peer over loopback,
/// syncs everything it may, and must then answer `ready: true` while naming what stays
/// behind, the Soulseek downloads first among it.

import { mkdirSync } from "node:fs"
import { join } from "node:path"
import { eventually, sleep } from "../core"
import { type Binaries, freshCopy, trialCore } from "./copies"
import { type Collections, loadStore } from "./store"

const FED = (port: number): Record<string, string> => ({
  PYXIS_LOG: process.env.TRIAL_CORE_LOG ?? "info",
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

  readonly log: (line: string) => void
}

export async function readinessAfterSync({ source, work, bins, log }: Args) {
  log("readiness: pair an upgraded copy with an empty peer and sync")
  const data = freshCopy(source, work, "readiness-copy")
  const peerData = join(work, "readiness-peer", "data")
  mkdirSync(peerData, { recursive: true, mode: 0o700 })
  const copy = trialCore("readiness-copy", bins.next, data, bins, FED(18_701))
  // TRIAL_PEER_ENV (JSON) sets the peer's own media placement, e.g. a small disk (D110–D114).
  const peerEnv = JSON.parse(process.env.TRIAL_PEER_ENV ?? "{}") as Record<string, string>
  const peer = trialCore("readiness-peer", bins.next, peerData, bins, {
    ...FED(18_702),
    ...peerEnv,
  })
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
      Number(process.env.TRIAL_READY_TIMEOUT_MS ?? 40 * 60_000),
    )
      .then((ms) => Math.round(ms))
      .catch(() => null)
    const peerStatus = (await peer.control("media", "--account", "default")) as {
      files?: { provenance: string; playable: boolean; bytes?: number }[]
      transfers?: { short?: Record<string, number>; noSpace?: number; evicted?: number }
    }
    const peerFiles = peerStatus.files ?? []
    const consequences = report.consequences as {
      filesStayingBehind?: Record<string, { files: number; bytes: number }>
      tracks?: Record<string, { count: number; bytes: number }>
    }
    // What the policy decided for each file, as the upgraded store recorded it: never
    // a kind assumed here. Permitted files must be on the peer; the rest stay behind.
    const permission = permissions(loadStore(data))
    const staying = Object.values(consequences?.filesStayingBehind ?? {}).reduce(
      (n, f) => n + f.files,
      0,
    )
    const superseded = (consequences as { supersededVersions?: { files: number } })
      ?.supersededVersions
    const reasons = Object.entries(consequences?.tracks ?? {})
      .filter(([, r]) => r.count > 0)
      .map(([name]) => name)
      .sort()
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
      permission,
      checks: {
        ready: report.ready === true,
        // Every permitted file is copied, except older versions a better version of the
        // same track supersedes (D94), which readiness lists instead.
        peerHoldsEveryPermittedFile:
          peerFiles.filter((f) => f.provenance === "mirror" && f.playable).length +
            (superseded?.files ?? 0) ===
          permission.replicate,
        localOnlyFilesListedAsStaying: staying === permission.localOnly,
        // Soulseek downloads the policy permits are copies the peer holds, never a
        // consequence: they count in the peer's copies above and are not listed as staying.
        permittedSoulseekCountedAsCopied:
          (permission.replicateByKind.providerDownload ?? 0) === 0 ||
          consequences?.filesStayingBehind?.soulseek === undefined,
        onlyUnavoidableReasons: reasons.every(
          (r) =>
            r === "providerOnly" ||
            r === "missing" ||
            (r === "excludedByPermission" && permission.localOnly > 0),
        ),
      },
      reasons,
      peer: {
        mirrorCopies: peerFiles.filter((f) => f.provenance === "mirror" && f.playable).length,
        mirrorBytes: peerFiles
          .filter((f) => f.provenance === "mirror" && f.playable)
          .reduce((n, f) => n + (f.bytes ?? 0), 0),
        // D111: versions that did not fit the peer's disk, and full-disk aborts.
        versionsShort: Object.keys(peerStatus.transfers?.short ?? {}).length,
        noSpace: peerStatus.transfers?.noSpace ?? 0,
        evicted: peerStatus.transfers?.evicted ?? 0,
        albums: albumsOnPeer,
      },
    }
  } finally {
    await copy.stop()
    await peer.stop()
  }
}

/// Ready media rows by recorded permission (`replication`; absent reads as local only).
export interface Permissions {
  replicate: number
  localOnly: number
  /// Ready files that may be copied, per provenance kind (absent kind: unknown).
  replicateByKind: Record<string, number>
}

export function permissions(store: Collections): Permissions {
  const out: Permissions = { replicate: 0, localOnly: 0, replicateByKind: {} }
  for (const row of Object.values(store.mediaFiles ?? {})) {
    if (row.status !== "ready") continue
    if (row.replication === "replicate" && row.withdrawn !== true) {
      out.replicate += 1
      const kind = String(row.provenance ?? "unknown")
      out.replicateByKind[kind] = (out.replicateByKind[kind] ?? 0) + 1
    } else out.localOnly += 1
  }
  return out
}
