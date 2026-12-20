//! The seeded ambient of one simulated core: its clock, its randomness and its life.
//!
//! The clock is the world's virtual time plus this core's skew. Randomness is one `StdRng`
//! stream per core, seeded from the run seed and the core's index, so one seed always
//! draws the same ids, nonces and codes. A crash is armed with a countdown of durable
//! writes: the write that reaches zero fails, the core is dead from then on, and every
//! later write fails too, so nothing a dead core still computes in memory reaches disk.

use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};

use crate::ambient::Ambient;

/// The world's virtual time in milliseconds since the epoch; every core reads it.
#[derive(Clone)]
pub(super) struct Clock(Arc<AtomicI64>, std::time::Instant);

const START: i64 = 1_797_724_800_000;

impl Clock {
    pub(super) fn new() -> Clock {
        // 2026-12-20T00:00:00Z.
        Clock(Arc::new(AtomicI64::new(START)), std::time::Instant::now())
    }
    pub(super) fn advance(&self, millis: i64) {
        self.0.fetch_add(millis, Ordering::SeqCst);
    }
    pub(super) fn millis(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
    /// The monotonic clock: a fixed origin plus the virtual time that passed.
    pub(super) fn instant(&self) -> std::time::Instant {
        self.1 + std::time::Duration::from_millis((self.millis() - START).max(0) as u64)
    }
}

pub(super) struct SimAmbient {
    clock: Clock,
    skew: AtomicI64,
    rng: Mutex<StdRng>,
    /// Durable writes left before the armed crash; negative: none armed.
    countdown: AtomicI64,
    dead: AtomicBool,
    /// Durable writes this core made, for coverage.
    pub(super) writes: AtomicI64,
}

impl SimAmbient {
    pub(super) fn new(clock: Clock, seed: u64, core: usize) -> Arc<SimAmbient> {
        Arc::new(SimAmbient {
            clock,
            skew: AtomicI64::new(0),
            rng: Mutex::new(StdRng::seed_from_u64(
                seed ^ (0x9e37_79b9_7f4a_7c15u64.wrapping_mul(core as u64 + 1)),
            )),
            countdown: AtomicI64::new(-1),
            dead: AtomicBool::new(false),
            writes: AtomicI64::new(0),
        })
    }

    pub(super) fn set_skew(&self, millis: i64) {
        self.skew.store(millis, Ordering::SeqCst);
    }

    /// The `after`-th durable write from now fails and kills the core (0: the next one).
    /// Nothing armed any more; a dead core stays dead until it is reopened.
    pub(super) fn disarm(&self) {
        self.countdown.store(-1, Ordering::SeqCst);
    }

    pub(super) fn arm_crash(&self, after: u32) {
        self.countdown.store(i64::from(after), Ordering::SeqCst);
    }

    pub(super) fn dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    /// Stop now, before any further write (a crash between steps, or a switch-off).
    pub(super) fn kill(&self) {
        self.dead.store(true, Ordering::SeqCst);
    }

    /// A new process on the same disk: alive, nothing armed.
    pub(super) fn revive(&self) {
        self.countdown.store(-1, Ordering::SeqCst);
        self.dead.store(false, Ordering::SeqCst);
    }

    pub(super) fn draw(&self) -> u64 {
        self.rng.lock().expect("rng poisoned").next_u64()
    }
}

impl Ambient for SimAmbient {
    fn now(&self) -> DateTime<Utc> {
        let millis = self.clock.millis() + self.skew.load(Ordering::SeqCst);
        DateTime::from_timestamp_millis(millis).unwrap_or_default()
    }

    fn instant(&self) -> std::time::Instant {
        self.clock.instant()
    }

    fn fill(&self, bytes: &mut [u8]) {
        self.rng.lock().expect("rng poisoned").fill_bytes(bytes);
    }

    fn durable(&self, _path: &Path) -> io::Result<()> {
        if self.dead() {
            return Err(io::Error::other("simulated crash: the process is gone"));
        }
        let left = self.countdown.load(Ordering::SeqCst);
        if left == 0 {
            self.countdown.store(-1, Ordering::SeqCst);
            self.kill();
            return Err(io::Error::other("simulated crash before this write"));
        }
        if left > 0 {
            self.countdown.store(left - 1, Ordering::SeqCst);
        }
        self.writes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}
