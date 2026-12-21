/// Album rows of the worker database and the offline pins and media that follow them.
/// `LocalWorkerDatabase` delegates to these functions.

import { canonicalJson } from "./canonical-json"
import type { WorkerAlbum, WorkerCollections, WorkerEngine } from "./contract"

/// A tombstone from the core: an album or track id that left, with its successor when a
/// merge replaced it (`library.albums.snapshot`, D59).
export interface RetiredId {
  readonly id: string
  readonly kind: string
  readonly successor?: string
}

/// Apply one successful pull. Absence proves nothing (D51): an album the pull omits stays.
/// Only an explicit tombstone removes an album or moves its pin to a successor.
/// `baseline`: the first pull from a core this database was just bound to; its revisions
/// are not comparable with the old core's, so its content replaces whatever differs.
export async function applyRemoteAlbums(
  engine: WorkerEngine,
  albums: readonly WorkerAlbum[],
  retired: readonly RetiredId[] = [],
  baseline = false,
): Promise<number> {
  const remoteIds = new Set(albums.map((album) => album.id))
  const tombstones = retired.filter((row) => !remoteIds.has(row.id))
  const applied = await engine.batch(async (engine) => {
    const changed: WorkerAlbum[] = []
    let count = 0
    for (const album of albums) {
      // Sequential reads keep duplicate-ID handling: a later older row cannot undo an
      // earlier newer one.
      const local = await engine.albums.findById(album.id)
      if (!replaces(local, album, baseline)) continue
      changed.push(await engine.albums.upsert(album))
      count += 1
    }
    for (const row of tombstones.filter((r) => r.kind === "album")) {
      if (await engine.albums.delete(row.id)) count += 1
    }
    return { count, changed }
  })
  // The outer worker Web Lock still spans both batches. Commit albums first: a rejected
  // album file must not unpin the old library. Separate relationship files can still fail
  // afterward, so repair retained truth on retries even when revisions are unchanged.
  // Pins and media of a merged id move to its successor before reconciliation, which
  // unpins what a removal left behind.
  await engine.batch(async (engine) => {
    for (const row of tombstones) {
      if (row.successor === undefined) continue
      if (row.kind === "track") await moveTrackMedia(engine, row.id, row.successor)
      if (row.kind === "album") await movePin(engine, row.id, row.successor)
    }
    for (const album of applied.changed) await reconcileOfflineAlbumTracks(engine, album)
    await reconcileOfflineAlbums(engine)
  })
  return applied.count
}

/// Revisions are core-local: one core never lowers its own, but it can change content
/// without raising it (a track's playable format). Equal revisions with different content
/// therefore take the remote content; a lower remote revision is an older answer.
function replaces(local: WorkerAlbum | undefined, remote: WorkerAlbum, baseline: boolean): boolean {
  if (local === undefined) return true
  if (canonicalJson(local) === canonicalJson(remote)) return false
  return baseline || remote.revision >= local.revision
}

/// A merged album keeps its offline intent under the id that replaced it.
async function movePin(engine: WorkerCollections, from: string, to: string): Promise<void> {
  const pin = await engine.offlinePins.findById(from)
  if (pin !== undefined && (await engine.offlinePins.findById(to)) === undefined) {
    await engine.offlinePins.upsert({ ...pin, id: to, albumId: to })
  }
  if (pin !== undefined) await engine.offlinePins.delete(from)
  for (const media of await engine.offlineMedia.all()) {
    if (!media.albumIds.includes(from)) continue
    const albumIds = [...new Set(media.albumIds.map((id) => (id === from ? to : id)))]
    await engine.offlineMedia.upsert({ ...media, albumIds })
  }
}

/// Cached bytes of a merged track stay playable under the canonical track id.
async function moveTrackMedia(
  engine: WorkerCollections,
  from: string,
  to: string,
): Promise<boolean> {
  const media = await engine.offlineMedia.findById(from)
  if (media === undefined) return false
  const existing = await engine.offlineMedia.findById(to)
  const albumIds = [...new Set([...(existing?.albumIds ?? []), ...media.albumIds])]
  await engine.offlineMedia.upsert({ ...(existing ?? media), id: to, trackId: to, albumIds })
  await engine.offlineMedia.delete(from)
  return true
}

export async function replaceAlbums(
  engine: WorkerEngine,
  albums: readonly WorkerAlbum[],
): Promise<void> {
  const incoming = new Map(albums.map((album) => [album.id, album]))
  const existing = await engine.albums.all()
  for (const album of existing) {
    if (!incoming.has(album.id)) await removeAlbum(engine, album.id)
  }
  for (const album of albums) await replaceAlbum(engine, album)
}

export async function reconcileOfflineAlbums(engine: WorkerCollections): Promise<void> {
  const [albums, pins, media] = await Promise.all([
    engine.albums.all(),
    engine.offlinePins.all(),
    engine.offlineMedia.all(),
  ])
  const tracksByAlbum = new Map(
    albums.map((album) => [album.id, new Set(album.tracks.map((track) => track.id))]),
  )
  for (const pin of pins) {
    if (tracksByAlbum.has(pin.albumId)) continue
    if (pin.pinned === false && pin.lastError === undefined) continue
    const { lastError: _lastError, ...withoutError } = pin
    await engine.offlinePins.upsert({
      ...withoutError,
      generation: pin.generation + (pin.pinned === false ? 0 : 1),
      pinned: false,
    })
  }
  for (const entry of media) {
    const albumIds = entry.albumIds.filter((id) => tracksByAlbum.get(id)?.has(entry.trackId))
    if (albumIds.length !== entry.albumIds.length) {
      await engine.offlineMedia.upsert({ ...entry, albumIds })
    }
  }
}

export async function reconcileOfflineAlbumTracks(
  engine: WorkerCollections,
  album: WorkerAlbum,
): Promise<void> {
  const trackIds = new Set(album.tracks.map((track) => track.id))
  for (const media of await engine.offlineMedia.all()) {
    if (!media.albumIds.includes(album.id) || trackIds.has(media.trackId)) continue
    await engine.offlineMedia.upsert({
      ...media,
      albumIds: media.albumIds.filter((albumId) => albumId !== album.id),
    })
  }
}

export async function putAlbum(engine: WorkerEngine, album: WorkerAlbum): Promise<WorkerAlbum> {
  const existing = await engine.albums.findById(album.id)
  // Local and remote writes arrive on independent channels with no ordering between
  // them, so the revision decides rather than arrival.
  if (existing !== undefined && existing.revision > album.revision) return existing
  const stored = await engine.albums.upsert(album)
  await reconcileOfflineAlbumTracks(engine, stored)
  return stored
}

export async function replaceAlbum(engine: WorkerEngine, album: WorkerAlbum): Promise<WorkerAlbum> {
  const stored = await engine.albums.upsert(album)
  await reconcileOfflineAlbumTracks(engine, stored)
  return stored
}

export async function removeAlbum(engine: WorkerCollections, id: string): Promise<boolean> {
  const removed = await engine.albums.delete(id)
  const pin = await engine.offlinePins.findById(id)
  if (pin !== undefined) {
    const { lastError: _lastError, ...withoutError } = pin
    await engine.offlinePins.upsert({
      ...withoutError,
      generation: pin.generation + 1,
      pinned: false,
    })
  }
  for (const media of await engine.offlineMedia.all()) {
    if (!media.albumIds.includes(id)) continue
    await engine.offlineMedia.upsert({
      ...media,
      albumIds: media.albumIds.filter((albumId) => albumId !== id),
    })
  }
  return removed
}
