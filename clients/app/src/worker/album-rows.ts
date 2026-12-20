/// Album rows of the worker database and the offline pins and media that follow them.
///
/// Split out of `database.ts` without a change in behaviour; `LocalWorkerDatabase`
/// delegates to these functions.

import type { WorkerAlbum, WorkerCollections, WorkerEngine } from "./contract"

export async function applyRemoteAlbums(
  engine: WorkerEngine,
  albums: readonly WorkerAlbum[],
): Promise<number> {
  const applied = await engine.batch(async (engine) => {
    const existing = await engine.albums.all()
    const localById = new Map(existing.map((album) => [album.id, album]))
    const remoteIds = new Set(albums.map((album) => album.id))
    const changed: WorkerAlbum[] = []
    let count = 0

    for (const album of albums) {
      const local = localById.get(album.id)
      if (local !== undefined && album.revision <= local.revision) continue
      // Preserve sequential duplicate-ID handling: a later older row cannot undo an
      // earlier newer row, while equal-revision duplicates keep their original order.
      const current = await engine.albums.findById(album.id)
      changed.push(
        current !== undefined && current.revision > album.revision
          ? current
          : await engine.albums.upsert(album),
      )
      count += 1
    }
    for (const local of existing) {
      if (remoteIds.has(local.id)) continue
      await engine.albums.delete(local.id)
      count += 1
    }
    return { count, changed }
  })
  // The outer worker Web Lock still spans both batches. Commit albums first: a rejected
  // album file must not unpin the old library. Separate relationship files can still fail
  // afterward, so repair retained truth on retries even when revisions are unchanged.
  await engine.batch(async (engine) => {
    for (const album of applied.changed) await reconcileOfflineAlbumTracks(engine, album)
    await reconcileOfflineAlbums(engine)
  })
  return applied.count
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
