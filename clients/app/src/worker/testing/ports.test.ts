import { existsSync } from "node:fs"
import { describe, expect, test } from "vitest"
import { ephemeralFloor, holdPort, release } from "./ports"

describe("test core ports", () => {
  test("a held port sits below the ephemeral range and nobody else holds it", async () => {
    const first = await holdPort("udp")
    const second = await holdPort("udp")
    try {
      expect(first.port).toBeLessThan(ephemeralFloor())
      expect(second.port).not.toBe(first.port)
      expect(existsSync(first.lock)).toBe(true)
    } finally {
      release(first)
      release(second)
    }
    expect(existsSync(first.lock)).toBe(false)
  })
})
