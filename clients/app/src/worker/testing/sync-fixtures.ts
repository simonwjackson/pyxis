/// Fixtures for the worker sync tests (`sync*.test.ts`): albums, sessions, outbox writes,
/// an in-memory core and a seeded worker database. Test support only.

import {
  type ListenTrackEventInput,
  type RpcLibraryAlbum,
  RpcRepeatMode,
  type RpcSession,
  type RpcSessionCommand,
  RpcTransport,
} from "../../../../../contracts/generated/pyxis"
import { type ListenEventInput, listenEventId, RpcError, type WorkerRpc } from "../../rpc/client"
import type { WorkerAlbum, WorkerDatabase, WorkerOutboxEntry } from "../contract"
import { createMemoryEngine, openWorkerDatabase } from "../database"

export function album(id: string, revision: number): WorkerAlbum {
  return {
    id,
    title: "Heroes",
    artist: "David Bowie",
    tags: [],
    addedAt: "2026-01-01",
    revision,
    tracks: [],
  }
}

export function hostedSession(overrides: Partial<RpcSession> = {}): RpcSession {
  return {
    id: "session-1",
    name: "Browser",
    hostDeviceId: "device-1",
    repeat: RpcRepeatMode.Off,
    shuffle: false,
    queue: [],
    transport: RpcTransport.Stopped,
    positionMs: 0,
    volume: 100,
    reachable: true,
    revision: 1,
    updatedAt: "2026-01-01",
    ...overrides,
  }
}

export function sessionWrite(id: string, command: RpcSessionCommand): WorkerOutboxEntry {
  return {
    id,
    createdAt: "2026-06-01",
    attempts: 0,
    kind: "session.command",
    sessionId: "session-1",
    commandId: id,
    baseRevision: 1,
    command,
  }
}

export function listenWrite(id: string, trackId: string): WorkerOutboxEntry {
  const event: ListenTrackEventInput = {
    id,
    trackId,
    deviceId: "device-1",
    listenedAt: "2026-06-01T00:00:00Z",
    completed: true,
    context: "queue",
  }
  return { id, createdAt: "2026-06-01", attempts: 0, kind: "listen.append", event }
}

export interface InMemoryServer {
  rpc: WorkerRpc
  albums: Map<string, RpcLibraryAlbum>
  listens: Map<string, ListenEventInput>
  offline: boolean
  reject?: (events: readonly ListenEventInput[]) => string | undefined
  listenCalls: number
}

export function server(initial: RpcLibraryAlbum[] = []): InMemoryServer {
  const state: InMemoryServer = {
    albums: new Map(initial.map((entry) => [entry.id, entry])),
    listens: new Map(),
    offline: false,
    listenCalls: 0,
    rpc: undefined as unknown as WorkerRpc,
  }

  state.rpc = {
    async listAlbums() {
      if (state.offline) throw new RpcError("offline", true)
      return [...state.albums.values()]
    },
    async listSessions() {
      return []
    },
    async runSessionCommand() {
      return undefined
    },
    async appendListen(events) {
      if (state.offline) throw new RpcError("offline", true)
      state.listenCalls += 1
      const reason = state.reject?.(events)
      if (reason !== undefined) throw new RpcError(reason, false)
      let accepted = 0
      let duplicates = 0
      for (const event of events) {
        if (state.listens.has(listenEventId(event))) duplicates += 1
        else {
          state.listens.set(listenEventId(event), event)
          accepted += 1
        }
      }
      return { accepted, duplicates }
    },
  }
  return state
}

export async function database(
  entries: WorkerOutboxEntry[] = [],
  albums: WorkerAlbum[] = [],
  sessions: RpcSession[] = [],
): Promise<WorkerDatabase> {
  const store = await openWorkerDatabase({ engine: createMemoryEngine() })
  await store.writeSettings({ deviceId: "device-1" })
  for (const entry of albums) await store.putAlbum(entry)
  for (const entry of sessions) await store.putSession(entry)
  for (const entry of entries) await store.enqueue(entry)
  return store
}
