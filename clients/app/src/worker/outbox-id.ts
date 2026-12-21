/// Outbox entry ids. One monotonic ULID factory for every kind of entry, so the outbox
/// sorts in the order the person acted even within one millisecond.

import { monotonicFactory } from "ulid"

export const nextOutboxId = monotonicFactory()
