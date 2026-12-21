import { describe, expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { deadline, redact, stats } from "./evidence"
import { coreAddress, cutScript, cutTable } from "./lab"
import { checkJournal, Ledger, playlistOrder } from "./ledger"

describe("the matrix ledger", () => {
  test("playlist order is creation tracks, then appends by position and command id", () => {
    expect(
      playlistOrder({
        created: ["t1", "t2"],
        appends: [
          { commandId: "z-cmd", position: 2, trackIds: ["t1", "t2", "t1"] },
          { commandId: "y-cmd", position: 2, trackIds: ["t3", "t3"] },
          { commandId: "a-late", position: 7, trackIds: ["t9"] },
        ],
      }),
    ).toEqual(["t1", "t2", "t3", "t3", "t1", "t2", "t1", "t9"])
  })

  test("an id acked twice with one payload is one event; with two it is a conflict", () => {
    const ledger = new Ledger()
    ledger.ackListen("s", "L1", { id: "L1", playedMs: 1 }, "b")
    ledger.ackListen("s", "L1", { playedMs: 1, id: "L1" }, "c")
    ledger.ackListen("s", "L2", { id: "L2", playedMs: 1 }, "b")
    ledger.ackListen("s", "L2", { id: "L2", playedMs: 2 }, "c")
    expect(ledger.journal("s")).toEqual(["L1", "L2"])
    expect([...(ledger.listenConflicts.get("s") ?? [])]).toEqual(["L2"])
    expect([...ledger.agreed("s").keys()]).toEqual(["L1"])
  })

  test("a journal check names missing, unexpected, repeated and changed events", () => {
    const ledger = new Ledger()
    ledger.ackListen("s", "L1", { id: "L1", playedMs: 1 }, "b")
    ledger.ackListen("s", "L2", { id: "L2", playedMs: 1 }, "b")
    const check = checkJournal(ledger, "s", [
      { id: "L1", payload: { id: "L1", playedMs: 9 } },
      { id: "X", payload: {} },
      { id: "X", payload: {} },
    ])
    expect(check).toMatchObject({
      missing: 1,
      unexpected: 1,
      repeated: 1,
      payloadMismatch: 1,
      ok: false,
    })
    expect(
      checkJournal(ledger, "s", [
        { id: "L1", payload: { playedMs: 1, id: "L1" } },
        { id: "L2", payload: { id: "L2", playedMs: 1 } },
      ]).ok,
    ).toBe(true)
  })
})

describe("the matrix evidence", () => {
  test("secrets are dropped and opaque tokens hashed; digests stay", () => {
    const digest = "a".repeat(64)
    const out = redact({
      bearerToken: "secret",
      nested: [{ ticket: "t", value: "Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFy" }],
      digest,
      short: "ok",
    }) as Record<string, unknown>
    expect(out.bearerToken).toBe("[redacted]")
    expect(JSON.stringify(out)).not.toContain("Zm9vYmFy")
    expect(out.digest).toBe(digest)
    expect(out.short).toBe("ok")
    expect(redact({ code: "123456" })).toEqual({ code: "[redacted]" })
    expect(redact({ code: "listen.invalid" })).toEqual({ code: "listen.invalid" })
    expect(redact("refused: c join --ticket eyJ2IjoxLCJh --label c")).toBe(
      "refused: c join --ticket [redacted] --label c",
    )
  })

  test("latency stats and the deadline report the worst case", () => {
    const samples = [5, 1, 3, 2500].map((ms) => ({ op: "x", ms, core: "b", phase: "p" }))
    expect(stats(samples)).toEqual([{ op: "x", count: 4, p50: 3, p95: 2500, max: 2500 }])
    expect(deadline(samples, 2000)).toMatchObject({ over: 1, ok: false, worst: { ms: 2500 } })
  })
})

describe("the matrix network", () => {
  test("cores get distinct bridge addresses", () => {
    expect([0, 1, 2].map(coreAddress)).toEqual(["10.77.0.10", "10.77.0.11", "10.77.0.12"])
  })

  test("the cut script parses with nft and drops both directions", () => {
    const script = cutScript(cutTable("10.77.0.11"), "10.77.0.11")
    expect(script).toContain("ip saddr 10.77.0.11 drop")
    expect(script).toContain("ip daddr 10.77.0.11 drop")
    const nft = Bun.which("nft")
    if (!nft) return
    // --check parses without a kernel table; it needs no privilege.
    const run = spawnSync(nft, ["--check", "-f", "-"], { input: script, encoding: "utf8" })
    expect(run.stderr).not.toContain("syntax error")
  })
})
