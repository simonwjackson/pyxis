/// The preflight and post-upgrade inventory of one state directory: store facts, every
/// collection's ids and content digests, media files with blake3, and provenance counts.

import { existsSync, readdirSync, statSync } from "node:fs"
import { join } from "node:path"
import { type MediaSummary, scanMedia, summarizeMedia } from "./media"
import {
  type CollectionSummary,
  type Collections,
  expectedProvenance,
  type Facts,
  facts,
  loadStore,
  type ProvenanceCounts,
  recordedProvenance,
  summarize,
} from "./store"

export interface Inventory {
  readonly facts: Facts
  readonly collections: Record<string, CollectionSummary>
  readonly media: MediaSummary
  /// What the store's evidence says unclassified rows are (D78).
  readonly provenanceExpected: ProvenanceCounts
  /// What the rows record now.
  readonly provenanceRecorded: ReturnType<typeof recordedProvenance>
  /// Files under `federation/`, with their modes: present only after a federated open.
  readonly federation: Record<string, string>
  /// ProseQL stage files left beside the store (an interrupted write leaves one).
  readonly stageFiles: number
}

export function inventory(
  stateDir: string,
  hashMedia: boolean,
): { inventory: Inventory; store: Collections } {
  const store = loadStore(stateDir)
  const media = summarizeMedia(scanMedia(stateDir, hashMedia), store)
  const federation: Record<string, string> = {}
  const dir = join(stateDir, "federation")
  if (existsSync(dir)) {
    for (const name of readdirSync(dir).sort()) {
      federation[name] = (statSync(join(dir, name)).mode & 0o777).toString(8)
    }
  }
  const stageFiles = readdirSync(join(stateDir, "db")).filter((name) =>
    name.includes(".proseql-stage-"),
  ).length
  return {
    store,
    inventory: {
      facts: facts(store),
      collections: summarize(store),
      media,
      provenanceExpected: expectedProvenance(store),
      provenanceRecorded: recordedProvenance(store),
      federation,
      stageFiles,
    },
  }
}
