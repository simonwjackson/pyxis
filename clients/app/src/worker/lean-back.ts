import * as Option from "effect/Option"
import {
  RpcPeerHost,
  type RpcPeerSession,
  type RpcSession,
  type RpcStrandedQueue,
  RpcTransport,
  type SessionContinueOutcome,
  type SessionHandoffOutcome,
  type SessionHandoffRequest,
  type SessionStrandedContinueOutcome,
} from "../../../../contracts/generated/pyxis"
import { RpcError } from "../rpc/client"
import type { createSupportRpc } from "../rpc/support"
import type { WorkerClient } from "./client"

/// Something this device can continue into a new local session: another core's session
/// whose host is unreachable or removed, or a queue held here after a cancelled handoff.
export type ContinueCandidate =
  | { readonly kind: "view"; readonly peer: RpcPeerSession }
  | { readonly kind: "stranded"; readonly stranded: RpcStrandedQueue }

export interface LeanBackClient {
  resumeForDevice(): Promise<Option.Option<RpcSession>>
  /// Sessions this device can take over now: other devices' active sessions on this core,
  /// and active sessions of other cores whose host core answered recently. A session whose
  /// host core is unreachable or removed is never a candidate (D69).
  takeoverCandidates(): Promise<readonly RpcSession[]>
  /// Sessions of other cores whose host core is unreachable or removed, and queues held
  /// here after a cancelled handoff. None can be taken over; `continueFrom` (a view) and
  /// `continueStranded` (a held queue) start a new local session with a copy.
  continueCandidates(): Promise<readonly ContinueCandidate[]>
  continueFrom(sessionId: string, name?: string): Promise<SessionContinueOutcome>
  /// Repeat with the same `continueId` after a lost reply; another id is refused once one
  /// succeeded.
  continueStranded(
    strandedId: string,
    continueId: string,
    name?: string,
  ): Promise<SessionStrandedContinueOutcome>
  handoff(request: SessionHandoffRequest): Promise<SessionHandoffOutcome>
}

function active(session: RpcSession): boolean {
  return session.transport === RpcTransport.Playing || session.transport === RpcTransport.Paused
}

function compareResumePriority(left: RpcSession, right: RpcSession): number {
  const playing =
    Number(right.transport === RpcTransport.Playing) -
    Number(left.transport === RpcTransport.Playing)
  if (playing !== 0) return playing
  if (left.updatedAt !== right.updatedAt) return left.updatedAt < right.updatedAt ? 1 : -1
  return left.id === right.id ? 0 : left.id < right.id ? 1 : -1
}

export function createLeanBackClient(
  worker: Pick<WorkerClient, "settings" | "sessions">,
  rpc?: ReturnType<typeof createSupportRpc>,
): LeanBackClient {
  // Loading the wire schema is not a prerequisite for an offline resume.
  const authenticatedRpc = async () => {
    const { deviceId, bearerToken } = await worker.settings()
    if (!deviceId || !bearerToken) throw new Error("a device grant is required for takeover")
    return {
      deviceId,
      bearerToken,
      call: rpc ?? (await import("../rpc/support")).createSupportRpc(),
    }
  }

  return {
    async resumeForDevice() {
      const { deviceId } = await worker.settings()
      if (!deviceId) return Option.none()
      const mine = (await worker.sessions()).filter((session) => session.hostDeviceId === deviceId)
      return Option.fromIterable(mine.sort(compareResumePriority))
    },
    async takeoverCandidates() {
      const { call, bearerToken, deviceId } = await authenticatedRpc()
      const { outcome } = await call<"session.list">(bearerToken, {
        _tag: "session.list",
        payload: {},
      })
      if (outcome.status !== "ready") {
        const { message, retryable, code } = outcome.value
        throw new RpcError(message, retryable, code)
      }
      const local = outcome.value.filter(
        (session) =>
          session.hostDeviceId !== deviceId &&
          session.output === undefined &&
          session.reachable &&
          active(session),
      )
      const remote = (await peerSessions(call, bearerToken))
        .filter((peer) => peer.host === RpcPeerHost.Reachable)
        .map((peer) => peer.session)
        .filter((session) => session.output === undefined && active(session))
      return [...local, ...remote]
    },
    async continueCandidates() {
      const { call, bearerToken } = await authenticatedRpc()
      const views: ContinueCandidate[] = (await peerSessions(call, bearerToken))
        .filter((peer) => peer.host !== RpcPeerHost.Reachable)
        .map((peer) => ({ kind: "view", peer }))
      const { outcome } = await call<"session.stranded.list">(bearerToken, {
        _tag: "session.stranded.list",
        payload: {},
      })
      if (outcome.status !== "ready") {
        const { message, retryable, code } = outcome.value
        throw new RpcError(message, retryable, code)
      }
      const held: ContinueCandidate[] = outcome.value.map((stranded) => ({
        kind: "stranded",
        stranded,
      }))
      return [...views, ...held]
    },
    async continueStranded(strandedId, continueId, name) {
      const { call, bearerToken } = await authenticatedRpc()
      const { outcome } = await call<"session.stranded.continue">(bearerToken, {
        _tag: "session.stranded.continue",
        payload: name === undefined ? { strandedId, continueId } : { strandedId, continueId, name },
      })
      return outcome
    },
    async continueFrom(sessionId, name) {
      const { call, bearerToken } = await authenticatedRpc()
      const { outcome } = await call<"session.continue">(bearerToken, {
        _tag: "session.continue",
        payload: name === undefined ? { sessionId } : { sessionId, name },
      })
      return outcome
    },
    async handoff(payload) {
      const { call, bearerToken } = await authenticatedRpc()
      const { outcome } = await call<"session.handoff">(bearerToken, {
        _tag: "session.handoff",
        payload,
      })
      return outcome
    },
  }
}

async function peerSessions(
  call: ReturnType<typeof createSupportRpc>,
  bearerToken: string,
): Promise<readonly RpcPeerSession[]> {
  const { outcome } = await call<"session.peers.list">(bearerToken, {
    _tag: "session.peers.list",
    payload: {},
  })
  if (outcome.status !== "ready") {
    const { message, retryable, code } = outcome.value
    throw new RpcError(message, retryable, code)
  }
  return outcome.value
}
