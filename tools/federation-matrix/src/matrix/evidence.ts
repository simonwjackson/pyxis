/// The matrix evidence file: scenario verdicts, counts, latency and digests, redacted.

import { writeFileSync } from "node:fs"
import { sha256 } from "./ledger"

/// Keys whose values are secrets or one-time codes: never written.
const SECRET_KEYS = new Set([
  "bearerToken",
  "token",
  "ticket",
  "secret",
  "code",
  "authorization",
  "tokenHash",
])

/// Long opaque strings (tokens, sealed values) become a short stable digest, so the
/// evidence can still say "the same value" without carrying it. 64-digit lowercase hex
/// stays: blake3 and sha256 digests, node ids (public keys) and federated account ids.
const OPAQUE = /^[A-Za-z0-9_+=-]{32,}$/
const HEX64 = /^[0-9a-f]{64}$/

/// A failure `code` (`listen.invalid`) is evidence; a pairing code (digits) is a secret.
function secret(key: string, value: unknown): boolean {
  if (key === "code") return typeof value !== "string" || /^\d+$/.test(value)
  return SECRET_KEYS.has(key)
}

export function redact(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(redact)
  if (value !== null && typeof value === "object") {
    const out: Record<string, unknown> = {}
    for (const [key, inner] of Object.entries(value as Record<string, unknown>)) {
      out[key] = secret(key, inner) ? "[redacted]" : redact(inner)
    }
    return out
  }
  // A CLI error repeats its command line, ticket included.
  if (typeof value === "string" && value.includes("--ticket"))
    return value.replace(/(--ticket\s+)\S+/g, "$1[redacted]")
  if (typeof value === "string" && OPAQUE.test(value) && !HEX64.test(value))
    return `#${sha256(value).slice(0, 12)}`
  return value
}

export interface Sample {
  readonly op: string
  readonly ms: number
  readonly core: string
  readonly phase: string
}

export interface OpStats {
  readonly op: string
  readonly count: number
  readonly p50: number
  readonly p95: number
  readonly max: number
}

function quantile(sorted: number[], q: number): number {
  if (sorted.length === 0) return 0
  const index = Math.min(sorted.length - 1, Math.ceil(q * sorted.length) - 1)
  return Math.round((sorted[Math.max(0, index)] ?? 0) * 10) / 10
}

/// Per operation: count, median, 95th percentile and worst case, in ms.
export function stats(samples: Sample[]): OpStats[] {
  const byOp = new Map<string, number[]>()
  for (const sample of samples) {
    const list = byOp.get(sample.op) ?? []
    list.push(sample.ms)
    byOp.set(sample.op, list)
  }
  return [...byOp.entries()]
    .map(([op, list]) => {
      const sorted = [...list].sort((a, b) => a - b)
      return {
        op,
        count: sorted.length,
        p50: quantile(sorted, 0.5),
        p95: quantile(sorted, 0.95),
        max: quantile(sorted, 1),
      }
    })
    .sort((a, b) => (a.op < b.op ? -1 : 1))
}

export interface Deadline {
  readonly deadlineMs: number
  readonly samples: number
  readonly worst: { op: string; ms: number; core: string } | null
  readonly over: number
  readonly ok: boolean
}

export function deadline(samples: Sample[], deadlineMs: number): Deadline {
  let worst: Deadline["worst"] = null
  for (const s of samples) {
    if (worst === null || s.ms > worst.ms) worst = { op: s.op, ms: Math.round(s.ms), core: s.core }
  }
  const over = samples.filter((s) => s.ms > deadlineMs).length
  return { deadlineMs, samples: samples.length, worst, over, ok: over === 0 }
}

export interface Verdict {
  readonly scenario: string
  readonly pass: boolean
  readonly checks: Record<string, boolean>
  readonly detail: unknown
}

export class Evidence {
  readonly verdicts: Verdict[] = []
  readonly sections: Record<string, unknown> = {}
  constructor(readonly path: string) {}

  /// Record a scenario: it passes when every named check holds.
  verdict(scenario: string, checks: Record<string, boolean>, detail: unknown): Verdict {
    const pass = Object.values(checks).every(Boolean)
    const verdict = { scenario, pass, checks, detail }
    this.verdicts.push(verdict)
    console.log(`[matrix] ${pass ? "PASS" : "FAIL"} ${scenario}`)
    for (const [name, ok] of Object.entries(checks))
      if (!ok) console.log(`[matrix]   failed: ${name}`)
    this.save()
    return verdict
  }

  section(name: string, value: unknown): void {
    this.sections[name] = value
    this.save()
  }

  save(): void {
    const body = {
      pass: this.verdicts.every((v) => v.pass),
      verdicts: this.verdicts.map((v) => ({ scenario: v.scenario, pass: v.pass })),
      details: this.verdicts,
      ...this.sections,
    }
    writeFileSync(this.path, `${JSON.stringify(redact(body), null, 2)}\n`, { mode: 0o600 })
  }
}
