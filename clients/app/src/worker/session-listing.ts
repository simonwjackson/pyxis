/// Where a cached session row was last listed, and whether that list can prove it gone.
///
/// A successful `session.list` that omits a session proves nothing by itself (D51): the
/// core may be stale, may hold only a view of another core's session, or may be another
/// core than the one this database learned the row from (after `rebindCore`). Only a list
/// from the core the row was learned from, about a session that core hosts, removes the
/// row; every other row waits for its explicit retirement marker (`session.retired`,
/// D66, D83). Pure: `LocalWorkerDatabase.applyList` applies it.

import type { SessionListing, StoredWorkerSession } from "./contract"

/// The core a database syncs with: its bound origin, or `""` for the page origin.
export function listingCore(coreOrigin: string | undefined): string {
  return coreOrigin ?? ""
}

/// The listing a list from `core` gives one of its sessions. `elsewhere`: the sessions
/// that core lists as views of other cores (`session.peers.list`).
export function listingOf(
  core: string,
  elsewhere: ReadonlySet<string>,
  sessionId: string,
): SessionListing {
  return { core, hosted: !elsewhere.has(sessionId) }
}

export function sameListing(left: SessionListing | undefined, right: SessionListing): boolean {
  return left?.core === right.core && left.hosted === right.hosted
}

/// Whether a list from `core` that omits `row` proves the session gone. A row stored
/// before listings existed was learned from the page origin, the only core then.
export function absenceProvesGone(row: StoredWorkerSession, core: string): boolean {
  const listing = row.listing ?? { core: "", hosted: true }
  return listing.core === core && listing.hosted
}
