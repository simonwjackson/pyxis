/// The core a worker database is bound to, and the switch to a surviving core (D59).
///
/// A database is bound to one core at a time. Album revisions are that core's own and are
/// never compared with another core's. Switching to a surviving core of the same account
/// keeps everything local (albums, pins, offline media, receipts, every queued write) and
/// changes only the credentials, the default origin and the album baseline.

import { createWorkerRpc } from "../rpc/client"
import { applyRemoteAlbums } from "./album-rows"
import {
  SETTINGS_ROW_ID,
  type WorkerCoreGrant,
  type WorkerEngine,
  type WorkerLibrarySnapshot,
  type WorkerOutboxEntry,
  type WorkerSettings,
} from "./contract"

export const OTHER_ACCOUNT = "this core serves another federated account; nothing was applied"

export type Destination = (grant: WorkerCoreGrant) => Promise<WorkerLibrarySnapshot>

const destinationSnapshot: Destination = async (grant) => {
  const rpc = createWorkerRpc({ origin: grant.origin, token: grant.bearerToken })
  if (!rpc.librarySnapshot) throw new Error(OTHER_ACCOUNT)
  return rpc.librarySnapshot()
}

export function verifyBinding(expected: string, snapshot: WorkerLibrarySnapshot): void {
  if (!expected || expected !== snapshot.federatedAccount) throw new Error(OTHER_ACCOUNT)
}

/// Apply one pull from the bound core. The first pull after a switch replaces differing
/// content whatever its revision, then the baseline ends.
export async function applyLibrarySnapshot(
  engine: WorkerEngine,
  settings: WorkerSettings,
  snapshot: WorkerLibrarySnapshot,
  write: (patch: Omit<Partial<WorkerSettings>, "id">) => Promise<WorkerSettings>,
): Promise<number> {
  const remote = snapshot.federatedAccount
  if (settings.federatedAccount !== undefined) verifyBinding(settings.federatedAccount, snapshot)
  const count = await applyRemoteAlbums(
    engine,
    snapshot.albums,
    snapshot.retired,
    settings.albumBaseline === true,
  )
  if (
    settings.albumBaseline === true ||
    (remote !== undefined && settings.federatedAccount === undefined)
  ) {
    await write({
      ...(remote === undefined ? {} : { federatedAccount: remote }),
      albumBaseline: false,
    })
  }
  return count
}

function listenDevice(entry: WorkerOutboxEntry): string | undefined {
  if (entry.kind !== "listen.append") return undefined
  const event = entry.event
  return "kind" in event ? event.event.deviceId : event.deviceId
}

/// The new settings row for a switch. Session commands stay queued as they are: their
/// settlement decides what a peer's view of a retired host means, not the switch.
export async function rebindSettings(
  engine: WorkerEngine,
  current: WorkerSettings,
  grant: WorkerCoreGrant,
  destination: Destination = destinationSnapshot,
): Promise<WorkerSettings> {
  if (grant.deviceId !== undefined) {
    const foreign = (await engine.outbox.all())
      .map(listenDevice)
      .find((device) => device !== undefined && device !== grant.deviceId)
    if (foreign !== undefined) {
      throw new Error(
        `queued listens belong to device ${foreign}; continue as that device (auth.device.continue) or use an API token`,
      )
    }
  }
  if (!current.federatedAccount) throw new Error(OTHER_ACCOUNT)
  verifyBinding(current.federatedAccount, await destination(grant))
  // Cursors and list reservations name the old core and cannot cross the switch.
  const { resumeToken: _resume, sessionListToken: _list, bearerToken: _token, ...kept } = current
  const next: WorkerSettings = {
    ...kept,
    id: SETTINGS_ROW_ID,
    bearerToken: grant.bearerToken,
    accountId: grant.accountId,
    accountName: grant.accountName,
    accountIsDefault: grant.accountIsDefault,
    accountCreatedAt: grant.accountCreatedAt,
    ...(grant.deviceId === undefined ? {} : { deviceId: grant.deviceId }),
    ...(grant.deviceName === undefined ? {} : { deviceName: grant.deviceName }),
    coreOrigin: grant.origin,
    albumBaseline: true,
    ...(grant.streamEpoch === undefined ? {} : { streamEpoch: grant.streamEpoch }),
  }
  // ProseQL upsert patches optional fields: delete first so dropped cursors stay dropped.
  await engine.settings.delete(SETTINGS_ROW_ID)
  return engine.settings.upsert(next)
}
