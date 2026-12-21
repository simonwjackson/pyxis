//! Ports for test cores that no other process takes, also across a restart.
//!
//! A port found with `bind(":0")` comes from the kernel's ephemeral range and is free again
//! the moment the probe closes. Any process on the host can then take it: before the core
//! binds it, or while a killed core is down before its restart, which then fails with
//! "did not start". A held port is chosen below the ephemeral range, where the kernel
//! never hands out a port for `bind(":0")` or an outgoing connection, and an exclusive
//! lock file names it for as long as its `Core` lives, so another test process on the host
//! (another worker's run of the same harness) skips it. The lock is released by the
//! kernel when the process exits, so a crashed run leaves nothing to clean up.
//! The worker tests' `clients/app/src/worker/testing/real-core.ts` follows the same rule.

use std::fs::File;
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Tcp,
    Udp,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Tcp => "tcp",
            Kind::Udp => "udp",
        }
    }
}

/// A port this process holds until the value is dropped.
#[derive(Debug)]
pub struct HeldPort {
    pub port: u16,
    _lock: File,
}

/// The first port of the kernel's ephemeral range (32768 by default on Linux).
pub fn ephemeral_floor() -> u16 {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|range| range.split_whitespace().next()?.parse().ok())
        .unwrap_or(32768)
}

fn lock_dir() -> PathBuf {
    // One directory for every test process on the host, whatever its TMPDIR.
    let shared = PathBuf::from("/tmp/pyxis-test-ports");
    if std::fs::create_dir_all(&shared).is_ok() {
        return shared;
    }
    let local = std::env::temp_dir().join("pyxis-test-ports");
    std::fs::create_dir_all(&local).expect("create the port lock directory");
    local
}

/// Hold `port` when no other holder has it and nothing is bound to it now.
pub fn try_hold(kind: Kind, port: u16) -> Option<HeldPort> {
    let lock = File::create(lock_dir().join(format!("{}-{port}", kind.name()))).ok()?;
    lock.try_lock().ok()?;
    let free = match kind {
        Kind::Tcp => TcpListener::bind(("127.0.0.1", port)).is_ok(),
        Kind::Udp => UdpSocket::bind(("127.0.0.1", port)).is_ok(),
    };
    free.then_some(HeldPort { port, _lock: lock })
}

/// Hold a free port below the ephemeral range.
pub fn hold(kind: Kind) -> HeldPort {
    static TURN: AtomicU32 = AtomicU32::new(0);
    let top = ephemeral_floor();
    let bottom = (top / 2).max(1024);
    let span = u32::from(top - bottom);
    // Start somewhere different per process and per call, so parallel runs rarely meet.
    let seed = std::process::id()
        .wrapping_mul(2_654_435_761)
        .wrapping_add(TURN.fetch_add(7919, Ordering::Relaxed));
    (0..span)
        .map(|step| bottom + (seed.wrapping_add(step) % span) as u16)
        .find_map(|port| try_hold(kind, port))
        .unwrap_or_else(|| panic!("no free {} port in {bottom}..{top}", kind.name()))
}
