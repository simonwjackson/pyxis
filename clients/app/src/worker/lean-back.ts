import * as Option from "effect/Option"
import {
  RpcPeerHost,
  type RpcPeerSession,
  type RpcSession,
  RpcTransport,
  type SessionContinueOutcome,
  type SessionHandoffOutcome,
  type SessionHandoffRequest,
} from "../../../../contracts/generated/pyxis"
import { RpcError } from "../rpc/client"
import type { createSupportRpc } from "../rpc/support"
import type { WorkerClient } from "./client"

export interface LeanBackClient {
  resumeForDevice(): Promise<Option.Option<RpcSession>>
  /// Sessions this device can take over now: other devices' active sessions on this core,
  /// and active sessions of other cores whose host core answered recently. A session whose
  /// host core is unreachable or removed is never a candidate (D69).
  takeoverCandidates(): Promise<readonly RpcSession[]>
  /// Sessions of other cores whose host core is unreachable or removed. They cannot be
  /// taken over; `continueFrom` starts a new local session with a copy of one.
  continueCandidates(): Promise<readonly RpcPeerSession[]>
  continueFrom(sessionId: string, name?: string): Promise<SessionContinueOutcome>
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
      return (await peerSessions(call, bearerToken)).filter(
        (peer) => peer.host !== RpcPeerHost.Reachable,
      )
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
