/// Session commands in the worker outbox: preview, queue, and the timer authority that
/// keeps an old Stop from consuming a newer sleep timer. `LocalWorkerDatabase` delegates
/// to these functions and keeps the session list and event projection.

import type { RpcSessionCommand } from "../../../../contracts/generated/pyxis"
import { canonicalJson } from "./canonical-json"
import {
  SESSION_CHANGED_DURING_CONFIRMATION,
  type SessionListing,
  type StoredWorkerSession,
  type WorkerEngine,
  type WorkerOutboxEntry,
  type WorkerSession,
  type WorkerSessionCommandPreview,
} from "./contract"
import { nextOutboxId } from "./outbox-id"
import { applySessionCommand, normalizeSessionModes } from "./session-local"
import type { SessionRows } from "./session-rows"

export type TimerAuthority = NonNullable<StoredWorkerSession["timerAuthority"]>
export function publicSession({
  timerAuthority: _private,
  listing: _listing,
  ...session
}: StoredWorkerSession): WorkerSession {
  return session
}
export function authority(session: WorkerSession): TimerAuthority {
  return {
    revision: session.revision,
    ...(session.sleepTimer ? { sleepTimer: session.sleepTimer } : {}),
  }
}
export function latestTimerAuthority(
  previous: TimerAuthority | undefined,
  session: WorkerSession,
): TimerAuthority {
  return previous && previous.revision > session.revision ? previous : authority(session)
}
export function withTimer(
  session: WorkerSession,
  timer: WorkerSession["sleepTimer"],
): WorkerSession {
  const { sleepTimer: _old, ...rest } = session
  return timer ? { ...rest, sleepTimer: timer } : rest
}

export type PendingSessionCommand = Extract<WorkerOutboxEntry, { kind: "session.command" }>
export function disarmedTimer(entry: PendingSessionCommand): string | undefined {
  return entry.command._tag === "transport.stop"
    ? (entry.command.payload.sleepTimerId ?? entry.clearedSleepTimerId)
    : undefined
}

// An outbox entry already passed validation when it was created. Replay playback intent,
// but never use an old Stop to consume a replacement timer (or stop its playback).
export function replayPending(
  session: WorkerSession,
  entry: PendingSessionCommand,
  now?: string,
): WorkerSession {
  const { command } = entry
  if (
    command._tag === "transport.stop" &&
    command.payload.sleepTimerId !== undefined &&
    command.payload.sleepTimerId !== session.sleepTimer?.id
  )
    return session
  const next = applySessionCommand(session, command, now)
  return command._tag === "transport.stop" &&
    session.sleepTimer &&
    disarmedTimer(entry) !== session.sleepTimer.id
    ? withTimer(next, session.sleepTimer)
    : next
}

/// Store one session row. Its listing (D83) is kept unless a new list gives one.
export async function storeSession(
  engine: WorkerEngine,
  session: WorkerSession,
  timerAuthority: TimerAuthority,
  listing?: SessionListing,
): Promise<WorkerSession> {
  const kept = listing ?? (await engine.sessions.findById(session.id))?.listing
  await engine.sessions.upsert({ ...session, timerAuthority, ...(kept ? { listing: kept } : {}) })
  return session
}

export async function previewSessionCommand(
  engine: WorkerEngine,
  current: WorkerSession | undefined,
  sessionId: string,
  command: RpcSessionCommand,
  commandId: string,
): Promise<WorkerSessionCommandPreview> {
  if (current === undefined) throw new Error("session is not in the local store")
  const commandIdLength = [...commandId].length
  if (commandIdLength === 0 || commandIdLength > 128) {
    throw new Error("command ID must contain 1 to 128 characters")
  }
  const fingerprint = canonicalJson(command)
  const receiptKey = `${sessionId}:${commandId}`
  const receipt = await engine.commandReceipts.findById(receiptKey)
  if (receipt !== undefined) {
    if (receipt.sessionId === sessionId && receipt.fingerprint === fingerprint) {
      return { session: current, replayed: true }
    }
    throw new Error(`command ID ${commandId} already belongs to a different session command`)
  }
  const outbox = await engine.outbox.all()
  const existing = outbox.find(
    (entry) =>
      entry.kind === "session.command" &&
      entry.sessionId === sessionId &&
      entry.commandId === commandId,
  )
  if (existing !== undefined) {
    if (
      existing.kind !== "session.command" ||
      existing.sessionId !== sessionId ||
      canonicalJson(existing.command) !== fingerprint
    ) {
      throw new Error(`command ID ${commandId} already belongs to a different session command`)
    }
    const resultIsStored = sessionResultMatches(existing.resultFingerprint, current)
    const supersededLocally = outbox.some(
      (entry) =>
        entry.kind === "session.command" && entry.sessionId === sessionId && entry.id > existing.id,
    )
    if (resultIsStored || supersededLocally) {
      return { session: current, replayed: true }
    }
  }
  // Validation is deliberately before renderer effects. A stale cursor or transport
  // command must fail without first stopping or starting real audio.
  applySessionCommand(current, command)
  return { session: current, replayed: false }
}

export async function queueLiveCommand(
  engine: WorkerEngine,
  rows: SessionRows,
  session: WorkerSession,
  command: RpcSessionCommand,
  commandId?: string,
  expectedRevision?: number,
): Promise<WorkerSession> {
  if (await rows.retired(session.id)) throw new Error("session is retired")
  const row = await engine.sessions.findById(session.id)
  const current = row ? normalizeSessionModes(publicSession(row)) : session
  const timerAuthority = row?.timerAuthority ?? authority(current)
  if (expectedRevision !== undefined && current.revision !== expectedRevision) {
    throw new Error(SESSION_CHANGED_DURING_CONFIRMATION)
  }
  const id = nextOutboxId()
  const idempotencyKey = commandId ?? id
  const commandIdLength = [...idempotencyKey].length
  if (commandIdLength === 0 || commandIdLength > 128) {
    throw new Error("command ID must contain 1 to 128 characters")
  }
  const fingerprint = canonicalJson(command)
  const receiptKey = `${session.id}:${idempotencyKey}`
  const receipt = await engine.commandReceipts.findById(receiptKey)
  if (receipt !== undefined) {
    if (receipt.sessionId === session.id && receipt.fingerprint === fingerprint) return current
    throw new Error(`command ID ${idempotencyKey} already belongs to a different session command`)
  }
  const outbox = await engine.outbox.all()
  const existing = outbox.find(
    (entry) =>
      entry.kind === "session.command" &&
      entry.sessionId === session.id &&
      entry.commandId === idempotencyKey,
  )
  if (existing !== undefined) {
    if (
      existing.kind === "session.command" &&
      existing.sessionId === session.id &&
      canonicalJson(existing.command) === fingerprint
    ) {
      const resultIsStored = sessionResultMatches(existing.resultFingerprint, current)
      const supersededLocally = outbox.some(
        (entry) =>
          entry.kind === "session.command" &&
          entry.sessionId === session.id &&
          entry.id > existing.id,
      )
      const legacyResultProbablyStored =
        existing.resultFingerprint === undefined && current.revision > existing.baseRevision
      const repaired =
        resultIsStored || supersededLocally || legacyResultProbablyStored
          ? current
          : replayPending(current, existing)
      const stored = await storeSession(engine, repaired, timerAuthority)
      await engine.commandReceipts.upsert({
        id: receiptKey,
        sessionId: session.id,
        fingerprint,
      })
      return stored
    }
    throw new Error(`command ID ${idempotencyKey} already belongs to a different session command`)
  }
  const updated = applySessionCommand(current, command)
  await engine.outbox.upsert({
    id,
    createdAt: new Date().toISOString(),
    attempts: 0,
    kind: "session.command",
    sessionId: session.id,
    commandId: idempotencyKey,
    baseRevision: current.revision,
    ...(command._tag === "transport.stop" && current.sleepTimer
      ? { clearedSleepTimerId: current.sleepTimer.id }
      : {}),
    resultFingerprint: canonicalJson(updated),
    command,
  })
  const stored = await storeSession(engine, updated, timerAuthority)
  await engine.commandReceipts.upsert({
    id: receiptKey,
    sessionId: session.id,
    fingerprint,
  })
  return stored
}

// Current-v2 receipts can be interrupted after the optimistic snapshot but before the
// durable receipt. New mode defaults must not make that exact snapshot look unapplied.
function sessionResultMatches(fingerprint: string | undefined, current: WorkerSession): boolean {
  if (fingerprint === undefined) return false
  if (fingerprint === canonicalJson(current)) return true
  const withDefaults = (value: unknown): unknown => {
    if (
      typeof value !== "object" ||
      value === null ||
      !("queue" in value) ||
      !Array.isArray(value.queue)
    )
      return value
    // A core timer update does not invalidate the persisted playback result.
    const { sleepTimer: _timer, ...playback } = { sleepTimer: undefined, ...value }
    return {
      ...playback,
      repeat: "repeat" in value ? value.repeat : "off",
      shuffle: "shuffle" in value ? value.shuffle : false,
      queueOrder: "queueOrder" in value ? value.queueOrder : value.queue.map((_, index) => index),
    }
  }
  try {
    const saved: unknown = JSON.parse(fingerprint)
    return canonicalJson(withDefaults(saved)) === canonicalJson(withDefaults(current))
  } catch {
    return false
  }
}
