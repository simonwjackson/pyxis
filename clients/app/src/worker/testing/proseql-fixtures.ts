/// The real ProseQL engine over an in-memory `Storage`, for the engine adapter tests
/// (`proseql-engine*.test.ts`). Test support only.

import { readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import { workerWasmUrl } from "@proseql/browser/worker"
import { createWebStorageEngineStorageHost } from "@proseql/engine/browser"
import type { WorkerAlbum } from "../contract"
import { openWorkerDatabase } from "../database"
import { createProseqlEngine } from "../proseql-engine"

let wasm: WebAssembly.Module | undefined

/// The compiled engine module, compiled once per test file. Call it from `beforeAll`.
export function engineWasm(): WebAssembly.Module {
  wasm ??= new WebAssembly.Module(readFileSync(fileURLToPath(workerWasmUrl)))
  return wasm
}

/// One in-memory `Storage`, shared across engine instances, so a second open sees what the
/// first one wrote. That is what "survives a reload" means.
export function storageBackedBy(cells: Map<string, string>, writes?: string[]): Storage {
  return {
    get length() {
      return cells.size
    },
    key: (index: number) => [...cells.keys()][index] ?? null,
    getItem: (key: string) => cells.get(key) ?? null,
    setItem: (key: string, value: string) => {
      writes?.push(key)
      cells.set(key, String(value))
    },
    removeItem: (key: string) => {
      cells.delete(key)
    },
    clear: () => cells.clear(),
  } as unknown as Storage
}

export interface PersistenceBehavior {
  readonly beforeWrite?: (path: string) => Promise<void>
  readonly afterWrite?: (path: string) => void
}

export async function open(
  cells: Map<string, string>,
  writes?: string[],
  behavior: PersistenceBehavior = {},
  version?: number,
) {
  const host = createWebStorageEngineStorageHost({
    storage: storageBackedBy(cells, writes),
    keyPrefix: "pyxis-test:",
  })
  const handle = await createProseqlEngine({
    wasm: engineWasm(),
    storageHost: {
      ...host,
      async write(path: string, data: string) {
        await behavior.beforeWrite?.(path)
        await host.write(path, data)
        behavior.afterWrite?.(path)
      },
    },
  })
  return openWorkerDatabase({
    engine: handle.engine,
    clear: handle.clear,
    ...(version === undefined ? {} : { version }),
  })
}

export function album(id: string, revision = 1, title = "Heroes"): WorkerAlbum {
  return {
    id,
    title,
    artist: "David Bowie",
    tags: [],
    addedAt: "now",
    revision,
    tracks: [],
  }
}

export function signal() {
  let resolve = () => {}
  const promise = new Promise<void>((done) => {
    resolve = done
  })
  return { promise, resolve }
}

export const sharedTrack = {
  id: "track-1",
  title: "Track",
  artist: "Artist",
  revision: 1,
  playableFormat: { status: "unavailable" as const },
}

export function sharedMedium(albumIds: readonly string[]) {
  return {
    id: sharedTrack.id,
    trackId: sharedTrack.id,
    albumIds,
    candidateId: "candidate-1",
    candidateUrl: "https://pyxis.test/candidate-1",
    bytes: 100,
    contentType: "audio/flac",
    cachedAt: 1,
  }
}
