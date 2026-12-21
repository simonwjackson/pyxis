/// Album pulls and listen refusals for sync (D51, D58, D59). Session settlement lives in
/// `sync.ts` and is not touched here.

import { type ListenEventInput, listenEventId, RpcError, type WorkerRpc } from "../rpc/client"
import { canonicalJson } from "./canonical-json"
import type { WorkerLibrarySnapshot, WorkerSettlementAction } from "./contract"

/// Albums plus explicit tombstones. A core older than `library.albums.snapshot` answers
/// albums only; then nothing is removed, because absence proves nothing.
export async function pullLibrary(rpc: WorkerRpc): Promise<WorkerLibrarySnapshot> {
  if (rpc.librarySnapshot !== undefined) {
    try {
      return await rpc.librarySnapshot()
    } catch (cause) {
      if (!(cause instanceof RpcError && cause.code === "request.unknownOperation")) throw cause
    }
  }
  return { albums: await rpc.listAlbums(), retired: [] }
}

export const EVIDENCE_UNCONFIRMED =
  "the core refused this listen id with other content and did not confirm it kept this payload"

/// The journal shape of a queued listen, for comparison with a conflict alternative.
function journalShape(event: ListenEventInput): unknown {
  const shaped = "kind" in event ? event : { kind: "trackPlayed", event }
  // Absent and null optional fields mean the same payload.
  return JSON.parse(JSON.stringify(shaped, (_key, value) => (value === null ? undefined : value)))
}

/// A listen the core refused because it already holds the id with other content is
/// dropped from the queue only when the core lists this exact payload as conflict
/// evidence; otherwise it stays queued and visible. Every other refusal is final.
export async function listenRejection(
  rpc: WorkerRpc,
  event: ListenEventInput | undefined,
  rejection: { readonly reason: string; readonly code?: string },
): Promise<WorkerSettlementAction> {
  const rejected: WorkerSettlementAction = {
    _tag: "Settle",
    verdict: { _tag: "Rejected", reason: rejection.reason },
  }
  if (rejection.code !== "listen.eventIdConflict" || event === undefined) return rejected
  const wanted = canonicalJson(journalShape(event))
  let kept = false
  try {
    const conflicts = (await rpc.listConflicts?.()) ?? []
    kept = conflicts.some(
      (conflict) =>
        conflict.domain === "listen" &&
        conflict.key === listenEventId(event) &&
        conflict.alternatives.some(
          (alt) => canonicalJson(journalShape(alt.value as ListenEventInput)) === wanted,
        ),
    )
  } catch {
    kept = false
  }
  if (!kept) return { _tag: "Defer", cause: "storage", reason: EVIDENCE_UNCONFIRMED }
  return {
    _tag: "Settle",
    verdict: {
      _tag: "Rejected",
      reason: `${rejection.reason}; the core keeps this payload as conflict evidence (account.conflicts.list)`,
    },
  }
}
