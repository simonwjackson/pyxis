/// One JSON text per value: object keys sorted at every depth, so equal content compares
/// equal whatever order the fields arrived in.
export function canonicalJson(value: unknown): string {
  const canonical = (input: unknown): unknown => {
    if (Array.isArray(input)) return input.map(canonical)
    if (typeof input !== "object" || input === null) return input
    return Object.fromEntries(
      Object.entries(input)
        .sort(([left], [right]) => left.localeCompare(right))
        .map(([key, entry]) => [key, canonical(entry)]),
    )
  }
  return JSON.stringify(canonical(value))
}
