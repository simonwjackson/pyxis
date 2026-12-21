//! Every live connection to each peer, both directions, for the redial workaround.
//!
//! Cause, verified with iroh traces on 2026-12-20: iroh 1.4.1 keeps one `selected_path`
//! per remote node id, shared by all connections to it, and sends the handshake of every
//! new connection to that path only. When a peer restarts, its IPv6 socket gets a new
//! ephemeral port, but `selected_path` keeps the old one for as long as this core holds
//! any connection to that node id (iroh clears it only when the last one closes). The
//! restarted peer dials in at once (its rounds, its pairing), so a connection always
//! exists, and every dial from here goes to the dead port and times out, without end.
//!
//! Workaround, at the layer every dial goes through (`network::connect`): when a dial
//! times out, close every connection this core holds to that peer, incoming and outgoing.
//! iroh then clears the stale path, and the next dial tries every known address. A healthy
//! but slow peer loses its open rounds once; they repeat on the next interval.
//!
//! Handles are weak, so tracking never keeps a connection alive.

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex};

use iroh::endpoint::{Connection, WeakConnectionHandle};

use super::records::NodeId;

type Links = BTreeMap<(NodeId, NodeId), Vec<WeakConnectionHandle>>;

static LINKS: LazyLock<Mutex<Links>> = LazyLock::new(Default::default);

fn links() -> std::sync::MutexGuard<'static, Links> {
    LINKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Remember a connection of the endpoint `local`, dialled or accepted.
pub(crate) fn track(local: NodeId, connection: &Connection) {
    let mut links = links();
    let slot = links.entry((local, connection.remote_id())).or_default();
    slot.retain(|weak| weak.upgrade().is_some_and(|c| c.close_reason().is_none()));
    slot.push(connection.weak_handle());
}

/// Close every live connection between `local` and `peer`; returns how many.
pub(crate) fn close_all(local: NodeId, peer: NodeId, reason: &'static [u8]) -> usize {
    let held = links().remove(&(local, peer)).unwrap_or_default();
    let mut closed = 0;
    for connection in held.iter().filter_map(WeakConnectionHandle::upgrade) {
        if connection.close_reason().is_none() {
            connection.close(0u32.into(), reason);
            closed += 1;
        }
    }
    closed
}
