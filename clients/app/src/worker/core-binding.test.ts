import { expect, test } from "vitest"
import type { WorkerCoreGrant } from "./contract"
import { OTHER_ACCOUNT } from "./core-binding"
import { createMemoryEngine, openWorkerDatabase } from "./database"
import { sync } from "./sync"
import { album } from "./testing/proseql-fixtures"

const grant: WorkerCoreGrant = {
  origin: "https://other.invalid",
  bearerToken: "other-token",
  accountId: "default",
  accountName: "default",
  accountIsDefault: true,
  accountCreatedAt: "now",
}

test.each(["different", undefined])(
  "a rebind and both sync scopes refuse account %s before touching local state or syncing",
  async (id) => {
    const snapshot = async () => ({
      albums: [],
      retired: [],
      ...(id === undefined ? {} : { federatedAccount: id }),
    })
    const store = await openWorkerDatabase({ engine: createMemoryEngine(), destination: snapshot })
    const before = await store.writeSettings({
      accountId: "default",
      bearerToken: "original-token",
      resumeToken: "cursor",
      federatedAccount: "original",
    })
    await store.putAlbum(album("held"))
    await store.queueListen({
      id: "listen",
      trackId: "track",
      deviceId: "phone",
      listenedAt: "now",
      completed: true,
      context: "queue",
    })
    const queued = await store.outbox()
    await expect(store.rebindCore(grant)).rejects.toThrow(OTHER_ACCOUNT)
    const calls: string[] = []
    const forbidden = async () => {
      calls.push("unexpected sync")
      throw new Error("unexpected sync")
    }
    for (const scope of ["sessions", "all"] as const) {
      const result = await sync(
        store,
        {
          librarySnapshot: snapshot,
          listSessions: forbidden,
          listAlbums: forbidden,
          appendListen: forbidden,
          runSessionCommand: forbidden,
        },
        scope,
      )
      expect(result.failure).toContain(OTHER_ACCOUNT)
    }
    expect(calls).toEqual([])
    expect(await store.settings()).toEqual(before)
    expect(await store.outbox()).toEqual(queued)
    expect(await store.albums()).toEqual([album("held")])
  },
)
