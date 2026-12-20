import { describe, expect, test } from "bun:test"
import {
  canonical,
  diffStores,
  expectedProvenance,
  facts,
  parseStore,
  recordedProvenance,
  unexpected,
} from "./store"

const yaml = `accounts:
  _version: 1
  default:
    id: default
    name: default
listenEvents:
  _version: 1
  L1:
    id: L1
    trackId: t1
    revision: 1
    updatedBy: device
mediaFiles:
  _version: 1
  m1:
    id: m1
    revision: 3
    updatedBy: system
  m2:
    id: m2
    revision: 1
    updatedBy: operator:zao-import-20261124
  m3:
    id: m3
    revision: 4
    updatedBy: system
  m4:
    id: m4
    revision: 2
    updatedBy: system
trackCandidates:
  _version: 1
  c1:
    id: c1
    kind: local
    mediaFileId: m1
    trackId: t1
    updatedBy: operator:zao-import-20261124
  c3:
    id: c3
    kind: local
    mediaFileId: m3
    trackId: t3
    updatedBy: provider:soulseek
  c4:
    id: c4
    kind: plugin
    mediaFileId: m4
    updatedBy: provider:soulseek
shelves: {}
`

describe("the trial's store reader", () => {
  test("parses collections and drops the version marker", () => {
    const store = parseStore(yaml)
    expect(Object.keys(store.accounts ?? {})).toEqual(["default"])
    expect(store.shelves).toEqual({})
    expect(facts(store).listens).toBe(1)
  })

  test("canonical JSON ignores key order", () => {
    expect(canonical({ b: 1, a: [{ d: 2, c: 3 }] })).toBe(canonical({ a: [{ c: 3, d: 2 }], b: 1 }))
  })

  test("classifies unclassified rows from the evidence, as D78 says", () => {
    // m1: candidate by import-local; m2: untouched row by import-local; m3: a Soulseek
    // candidate; m4: only a plugin candidate names it, which is no evidence.
    expect(expectedProvenance(parseStore(yaml))).toEqual({
      operatorImport: 2,
      providerDownload: 1,
      unknown: 1,
    })
  })

  test("a diff names lost rows, changed fields and fields an upgrade may add", () => {
    const before = parseStore(yaml)
    const after = structuredClone(before)
    delete after.listenEvents?.L1
    const m1 = after.mediaFiles?.m1
    if (m1) {
      m1.provenance = "operatorImport"
      m1.provenanceEvidence = "candidate"
      m1.revision = 4
    }
    const c1 = after.trackCandidates?.c1
    if (c1) c1.trackId = "moved"
    const diff = diffStores(before, after)
    expect(diff.lost).toEqual({ listenEvents: 1 })
    expect(diff.changed).toEqual({ "mediaFiles.revision": 1, "trackCandidates.trackId": 1 })
    expect(diff.gained).toEqual({ "mediaFiles.provenance": 1, "mediaFiles.provenanceEvidence": 1 })
    expect(unexpected(diff)).toEqual(["lost 1 listenEvents", "changed 1 trackCandidates.trackId"])
    expect(recordedProvenance(after)).toEqual({
      operatorImport: 1,
      providerDownload: 0,
      unknown: 3,
      unclassified: 3,
    })
  })
})

describe("the trial's readiness expectation", () => {
  test("counts ready files by the permission the store recorded, not by kind", async () => {
    const { permissions } = await import("./readiness")
    const store = parseStore(`mediaFiles:
  a: { id: a, status: ready, provenance: providerDownload, replication: replicate }
  b: { id: b, status: ready, provenance: providerDownload, replication: localOnly }
  c: { id: c, status: ready, provenance: operatorImport }
  d: { id: d, status: released, provenance: operatorImport, replication: replicate }
  e: { id: e, status: ready, provenance: operatorImport, replication: replicate, withdrawn: true }
`)
    expect(permissions(store)).toEqual({
      replicate: 1,
      localOnly: 3,
      replicateByKind: { providerDownload: 1 },
    })
  })
})
