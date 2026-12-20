/// The in-memory worker engine, split out of `database.ts` without a change in behaviour.

import type { WorkerCollection, WorkerEngine } from "./contract"

/// In-memory engine.
///
/// Used by tests, and by any environment without IndexedDB. The database's own rules are
/// identical either way, which is what makes those tests meaningful.
export function createMemoryEngine(): WorkerEngine {
  return {
    meta: new MemoryCollection(),
    settings: new MemoryCollection(),
    albums: new MemoryCollection(),
    sessions: new MemoryCollection(),
    retiredSessions: new MemoryCollection(),
    offlinePins: new MemoryCollection(),
    offlineMedia: new MemoryCollection(),
    commandReceipts: new MemoryCollection(),
    outbox: new MemoryCollection(),
    // There is no persistence to coalesce. Like a failed multi-file durable batch,
    // a failed in-memory operation may leave a prefix for the caller to reconcile.
    batch: async function (operation) {
      return operation(this)
    },
    close: async () => undefined,
  }
}

class MemoryCollection<T extends { readonly id: string }> implements WorkerCollection<T> {
  private readonly rows = new Map<string, T>()

  async findById(id: string): Promise<T | undefined> {
    return this.rows.get(id)
  }

  async all(): Promise<readonly T[]> {
    return [...this.rows.values()]
  }

  async upsert(row: T): Promise<T> {
    this.rows.set(row.id, row)
    return row
  }

  async delete(id: string): Promise<boolean> {
    return this.rows.delete(id)
  }
}
