/// The page's half of the service-worker stream fence: the account-switch transaction,
/// its tab-close recovery rows, and the messages that revoke, roll back and read the
/// fence. Split out of `client.ts` without a change in behaviour.

import type { WorkerSettings } from "./contract"
import { WorkerUnavailableError } from "./worker-unavailable"

export interface PendingStreamSwitch {
  readonly fromEpoch: number
  readonly transactionId: string
  readonly streamEpoch: number
  readonly accountId: string
  readonly deviceId: string
  readonly token: string
}

const PENDING_STREAM_SWITCH_PREFIX = "pyxis.pendingStreamSwitch."

function pendingKey(transactionId: string): string {
  return `${PENDING_STREAM_SWITCH_PREFIX}${transactionId}`
}

export function savePendingStreamSwitch(pending: PendingStreamSwitch): void {
  try {
    globalThis.localStorage?.setItem(pendingKey(pending.transactionId), JSON.stringify(pending))
  } catch {
    // The live transaction still carries the token; this only protects tab-close recovery.
  }
}

function decodePendingStreamSwitch(stored: string): PendingStreamSwitch | undefined {
  try {
    const value: unknown = JSON.parse(stored)
    if (
      typeof value === "object" &&
      value !== null &&
      "fromEpoch" in value &&
      Number.isSafeInteger(value.fromEpoch) &&
      "streamEpoch" in value &&
      Number.isSafeInteger(value.streamEpoch) &&
      "transactionId" in value &&
      typeof value.transactionId === "string" &&
      "accountId" in value &&
      typeof value.accountId === "string" &&
      "deviceId" in value &&
      typeof value.deviceId === "string" &&
      "token" in value &&
      typeof value.token === "string"
    ) {
      return {
        fromEpoch: Number(value.fromEpoch),
        streamEpoch: Number(value.streamEpoch),
        transactionId: value.transactionId,
        accountId: value.accountId,
        deviceId: value.deviceId,
        token: value.token,
      }
    }
  } catch {
    // Corrupt recovery rows are removed by the enumerator.
  }
  return undefined
}

export function pendingStreamSwitches(): readonly PendingStreamSwitch[] {
  const found: PendingStreamSwitch[] = []
  try {
    const storage = globalThis.localStorage
    if (storage === undefined) return found
    for (let index = storage.length - 1; index >= 0; index -= 1) {
      const key = storage.key(index)
      if (key === null || !key.startsWith(PENDING_STREAM_SWITCH_PREFIX)) continue
      const stored = storage.getItem(key)
      const pending = stored === null ? undefined : decodePendingStreamSwitch(stored)
      if (pending === undefined) storage.removeItem(key)
      else found.push(pending)
    }
  } catch {
    // Stream authorization remains fail-closed when recovery storage is unavailable.
  }
  return found
}

export function clearPendingStreamSwitch(transactionId: string): void {
  try {
    globalThis.localStorage?.removeItem(pendingKey(transactionId))
  } catch {
    // Nothing else depends on localStorage cleanup.
  }
}

export async function reconcilePendingStreamSwitch(settings: WorkerSettings): Promise<void> {
  const pending = pendingStreamSwitches()
  if (pending.length === 0) return
  const fence = await serviceWorkerStreamFence()
  for (const switchState of pending) {
    if ((settings.streamEpoch ?? 0) >= switchState.fromEpoch) {
      clearPendingStreamSwitch(switchState.transactionId)
      continue
    }
    if (
      fence.streamEpoch === switchState.fromEpoch &&
      fence.transactionId === switchState.transactionId
    ) {
      await rollbackServiceWorkerStreams(switchState)
      clearPendingStreamSwitch(switchState.transactionId)
      continue
    }
    if (
      fence.streamEpoch < switchState.fromEpoch ||
      fence.streamEpoch > switchState.fromEpoch ||
      fence.transactionId !== switchState.transactionId
    ) {
      // This transaction never owned the fence, or a newer transaction superseded it.
      clearPendingStreamSwitch(switchState.transactionId)
    }
  }
}

async function streamServiceWorker(): Promise<ServiceWorker | undefined> {
  const serviceWorkers = globalThis.navigator?.serviceWorker
  if (serviceWorkers === undefined) return undefined
  if (serviceWorkers.controller !== null) return serviceWorkers.controller
  try {
    const registration = await serviceWorkers.getRegistration("/")
    return registration?.active ?? registration?.waiting ?? undefined
  } catch {
    throw new Error("service worker registration could not be inspected")
  }
}

interface ServiceWorkerStreamFence {
  readonly streamEpoch: number
  readonly transactionId?: string
}

export async function serviceWorkerStreamFence(): Promise<ServiceWorkerStreamFence> {
  const controller = await streamServiceWorker()
  if (controller === undefined || typeof MessageChannel === "undefined") {
    return { streamEpoch: 0 }
  }
  const channel = new MessageChannel()
  return new Promise<ServiceWorkerStreamFence>((resolve, reject) => {
    const timeout = setTimeout(
      () => reject(new Error("service worker stream fence timed out")),
      1000,
    )
    channel.port1.onmessage = (event: MessageEvent<unknown>) => {
      clearTimeout(timeout)
      const value = event.data
      if (
        typeof value === "object" &&
        value !== null &&
        "streamEpoch" in value &&
        Number.isSafeInteger(value.streamEpoch)
      ) {
        resolve({
          streamEpoch: Number(value.streamEpoch),
          ...("transactionId" in value && typeof value.transactionId === "string"
            ? { transactionId: value.transactionId }
            : {}),
        })
      } else {
        reject(new Error("service worker stream fence is unavailable"))
      }
    }
    controller.postMessage({ _tag: "pyxis.stream.fence.read" }, [channel.port2])
  })
}

export async function revokeServiceWorkerStreams(
  streamEpoch: number,
  transactionId: string,
): Promise<void> {
  const controller = await streamServiceWorker()
  if (controller === undefined || typeof MessageChannel === "undefined") return
  const channel = new MessageChannel()
  const revoked = await new Promise<boolean>((resolve) => {
    const timeout = setTimeout(() => resolve(false), 1000)
    channel.port1.onmessage = (event: MessageEvent<unknown>) => {
      clearTimeout(timeout)
      const value = event.data
      resolve(
        typeof value === "object" && value !== null && "revoked" in value && value.revoked === true,
      )
    }
    controller.postMessage({ _tag: "pyxis.stream.revoke", streamEpoch, transactionId }, [
      channel.port2,
    ])
  })
  if (!revoked) throw new Error("service worker did not revoke the previous stream account")
}

export async function rollbackServiceWorkerStreams(message: {
  readonly fromEpoch: number
  readonly transactionId: string
  readonly streamEpoch: number
  readonly accountId: string
  readonly deviceId: string
  readonly token: string
}): Promise<void> {
  const controller = await streamServiceWorker()
  if (controller === undefined || typeof MessageChannel === "undefined") return
  const channel = new MessageChannel()
  const rolledBack = await new Promise<boolean>((resolve) => {
    const timeout = setTimeout(() => resolve(false), 1000)
    channel.port1.onmessage = (event: MessageEvent<unknown>) => {
      clearTimeout(timeout)
      const value = event.data
      resolve(
        typeof value === "object" &&
          value !== null &&
          "rolledBack" in value &&
          value.rolledBack === true,
      )
    }
    controller.postMessage({ _tag: "pyxis.stream.rollback", ...message }, [channel.port2])
  })
  if (!rolledBack) throw new Error("service worker did not restore the previous stream account")
}

/// Authorize stream credentials at an epoch, with the origin of the core that serves them.
/// The service worker refuses an epoch older than its fence.
export async function authorizeServiceWorkerStreams(message: {
  readonly token: string
  readonly accountId: string
  readonly deviceId: string
  readonly streamEpoch: number
  readonly origin?: string
}): Promise<void> {
  const controller = await streamServiceWorker()
  if (controller === undefined || typeof MessageChannel === "undefined") return
  const channel = new MessageChannel()
  const authorized = await new Promise<boolean>((resolve) => {
    const timeout = setTimeout(() => resolve(false), 1000)
    channel.port1.onmessage = (event: MessageEvent<unknown>) => {
      clearTimeout(timeout)
      const value = event.data
      resolve(
        typeof value === "object" &&
          value !== null &&
          "authorized" in value &&
          value.authorized === true,
      )
    }
    controller.postMessage({ _tag: "pyxis.stream.authorize", ...message }, [channel.port2])
  })
  if (!authorized) throw new Error("service worker did not authorize the new stream account")
}

/// The identity a page streams with: the account, device and token it booted with, and the
/// service-worker stream epoch it holds. `fencedWrite` updates it in place.
export interface StreamIdentity {
  accountId: string | undefined
  deviceId: string | undefined
  bearerToken: string | undefined
  streamEpoch: number
}

/// Switch the credentials the service worker streams with, fenced: revoke the current
/// epoch, write the new identity at the next epoch, roll back if the write fails.
export async function fencedWrite(
  active: StreamIdentity,
  changesAccount: boolean,
  epochHint: number | undefined,
  write: (nextEpoch: number) => Promise<WorkerSettings>,
): Promise<WorkerSettings> {
  if (changesAccount && pendingStreamSwitches().length > 0) {
    throw new Error("a previous account switch is unresolved; reload before retrying")
  }
  const serviceWorkerFence = changesAccount
    ? await serviceWorkerStreamFence()
    : { streamEpoch: active.streamEpoch }
  const nextEpoch = changesAccount
    ? Math.max(active.streamEpoch + 1, serviceWorkerFence.streamEpoch + 1, epochHint ?? 0, 1)
    : Math.max(active.streamEpoch, epochHint ?? 0)
  const previous = {
    accountId: active.accountId,
    deviceId: active.deviceId,
    token: active.bearerToken,
    streamEpoch: active.streamEpoch,
  }
  const transactionId = changesAccount ? crypto.randomUUID() : undefined
  let revoked = false
  if (changesAccount && transactionId !== undefined) {
    const pending =
      active.accountId !== undefined &&
      active.deviceId !== undefined &&
      active.bearerToken !== undefined
        ? {
            fromEpoch: nextEpoch,
            transactionId,
            streamEpoch: active.streamEpoch,
            accountId: active.accountId,
            deviceId: active.deviceId,
            token: active.bearerToken,
          }
        : undefined
    if (pending !== undefined) savePendingStreamSwitch(pending)
    try {
      await revokeServiceWorkerStreams(nextEpoch, transactionId)
      revoked = true
    } catch (cause) {
      if (pending !== undefined) {
        try {
          const fence = await serviceWorkerStreamFence()
          if (
            fence.streamEpoch === pending.fromEpoch &&
            fence.transactionId === pending.transactionId
          ) {
            await rollbackServiceWorkerStreams(pending)
          }
          // A different transaction owns the fence, or this revoke never landed.
          clearPendingStreamSwitch(pending.transactionId)
        } catch {
          // Preserve exact recovery ownership when the fence cannot be inspected.
        }
      }
      throw cause
    }
  }
  try {
    const settings = await write(nextEpoch)
    active.accountId = settings.accountId
    active.deviceId = settings.deviceId
    active.bearerToken = settings.bearerToken
    active.streamEpoch = settings.streamEpoch ?? nextEpoch
    if (transactionId !== undefined) clearPendingStreamSwitch(transactionId)
    return settings
  } catch (cause) {
    if (
      revoked &&
      !(cause instanceof WorkerUnavailableError) &&
      previous.accountId !== undefined &&
      previous.deviceId !== undefined &&
      previous.token !== undefined
    ) {
      await rollbackServiceWorkerStreams({
        fromEpoch: nextEpoch,
        transactionId: transactionId as string,
        streamEpoch: previous.streamEpoch,
        accountId: previous.accountId,
        deviceId: previous.deviceId,
        token: previous.token,
      })
        .then(() => clearPendingStreamSwitch(transactionId as string))
        .catch(() => undefined)
    }
    throw cause
  }
}
