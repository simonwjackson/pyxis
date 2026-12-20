//! Wall time, randomness and durable-write points: one seam for a deterministic run.
//!
//! Core code reads the wall clock and the monotonic clock, draws random bytes, makes ids
//! and reaches each durable write through here. With nothing installed, every call is the system's (`Utc::now`,
//! `OsRng`, `Ulid::new`) and every write proceeds, so production behaves as before.
//!
//! The federation fault campaign installs one [`Ambient`] per simulated core, on the
//! calling thread ([`with`]) or for one Tokio task ([`scope`]); [`blocking`] carries it
//! onto the blocking pool. One seed then replays exactly, one core's clock can be skewed,
//! and a core can stop before any durable write (a crash at that point). This module
//! imports nothing from the crate, so every layer may use it.

use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};

/// Where one core's time, randomness and durability come from.
pub trait Ambient: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
    /// The monotonic clock, for local expiry and back-off hints.
    fn instant(&self) -> Instant;
    fn fill(&self, bytes: &mut [u8]);
    /// Called before a durable write under `path`. `Err`: the process stopped first, and
    /// the write must not happen.
    fn durable(&self, path: &Path) -> io::Result<()>;
}

thread_local! {
    static THREAD: RefCell<Option<Arc<dyn Ambient>>> = const { RefCell::new(None) };
}

tokio::task_local! {
    static TASK: Arc<dyn Ambient>;
}

fn current() -> Option<Arc<dyn Ambient>> {
    THREAD
        .with(|slot| slot.borrow().clone())
        .or_else(|| TASK.try_with(Arc::clone).ok())
}

/// The wall clock.
pub fn now() -> DateTime<Utc> {
    current().map_or_else(Utc::now, |ambient| ambient.now())
}

/// The monotonic clock.
pub fn instant() -> Instant {
    current().map_or_else(Instant::now, |ambient| ambient.instant())
}

/// Whole seconds since the Unix epoch.
pub fn unix_seconds() -> u64 {
    u64::try_from(now().timestamp()).unwrap_or_default()
}

/// Cryptographically random bytes.
pub fn fill(bytes: &mut [u8]) {
    match current() {
        Some(ambient) => ambient.fill(bytes),
        None => rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, bytes),
    }
}

/// A uniform number below `bound` (which must be above zero).
pub fn below(bound: u32) -> u32 {
    let zone = u32::MAX - u32::MAX % bound;
    loop {
        let mut bytes = [0u8; 4];
        fill(&mut bytes);
        let value = u32::from_le_bytes(bytes);
        if value < zone {
            return value % bound;
        }
    }
}

/// A new ULID from this clock and this randomness.
pub fn ulid() -> ulid::Ulid {
    if current().is_none() {
        return ulid::Ulid::new();
    }
    let mut bytes = [0u8; 16];
    fill(&mut bytes);
    let millis = u64::try_from(now().timestamp_millis()).unwrap_or_default();
    ulid::Ulid::from_parts(millis, u128::from_le_bytes(bytes))
}

/// Call before every durable write under `path`. `Err` means the process stopped first.
pub fn durable(path: &Path) -> io::Result<()> {
    current().map_or(Ok(()), |ambient| ambient.durable(path))
}

/// Run `f` on this thread with `ambient` installed.
pub fn with<R>(ambient: Arc<dyn Ambient>, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Arc<dyn Ambient>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let previous = self.0.take();
            THREAD.with(|slot| *slot.borrow_mut() = previous);
        }
    }
    let previous = THREAD.with(|slot| slot.borrow_mut().replace(ambient));
    let _restore = Restore(previous);
    f()
}

/// Run one future with `ambient` installed for its whole life.
pub async fn scope<F: Future>(ambient: Arc<dyn Ambient>, future: F) -> F::Output {
    TASK.scope(ambient, future).await
}

/// `tokio::task::spawn_blocking` that keeps the caller's ambient on the blocking thread.
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, tokio::task::JoinError> {
    let ambient = current();
    tokio::task::spawn_blocking(move || match ambient {
        Some(ambient) => with(ambient, f),
        None => f(),
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Counting {
        at: DateTime<Utc>,
        drawn: AtomicU64,
    }

    impl Ambient for Counting {
        fn now(&self) -> DateTime<Utc> {
            self.at
        }
        fn instant(&self) -> Instant {
            Instant::now()
        }
        fn fill(&self, bytes: &mut [u8]) {
            let n = self.drawn.fetch_add(1, Ordering::Relaxed);
            bytes.iter_mut().for_each(|b| *b = n as u8);
        }
        fn durable(&self, _path: &Path) -> io::Result<()> {
            Err(io::Error::other("stopped"))
        }
    }

    fn counting() -> Arc<dyn Ambient> {
        Arc::new(Counting {
            at: DateTime::from_timestamp(1_000, 0).unwrap(),
            drawn: AtomicU64::new(7),
        })
    }

    #[test]
    fn without_an_ambient_every_call_is_the_systems() {
        assert!(durable(Path::new("/x")).is_ok());
        assert!((now() - Utc::now()).num_seconds().abs() < 5);
        assert_ne!(ulid(), ulid());
    }

    #[test]
    fn an_installed_ambient_decides_time_randomness_and_writes_on_this_thread_only() {
        let seen = with(counting(), || {
            let mut bytes = [0u8; 2];
            fill(&mut bytes);
            (unix_seconds(), bytes, durable(Path::new("/x")).is_err())
        });
        assert_eq!(seen, (1_000, [7, 7], true));
        assert!(durable(Path::new("/x")).is_ok(), "restored after the scope");
    }

    /// Every module a simulated core runs reads time, randomness and ids through here.
    /// A direct call would escape the seeded replay of the federation fault campaign.
    #[test]
    fn simulated_modules_take_time_randomness_and_ids_from_here_only() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let covered = [
            "accounts",
            "db",
            "federation",
            "library",
            "listen",
            "matching",
            "media",
            "replica.rs",
            "rpc/dispatch",
            "sessions",
        ];
        let banned = [
            "Utc::now()",
            "Ulid::new()",
            "OsRng",
            "SystemTime::now",
            "thread_rng",
            "Instant::now()",
            ".elapsed()",
        ];
        // Real time is the point here: a subprocess timeout, and the CLI waiting for the
        // control socket of a starting core.
        let exempt = ["media/probe.rs", "federation/control.rs"];
        // The campaign harness itself (test-only) times its own runs.
        let harness = "federation/simulation/";
        let mut found = Vec::new();
        let mut stack: Vec<std::path::PathBuf> = covered.iter().map(|c| root.join(c)).collect();
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            let name = path.to_string_lossy().into_owned();
            if !name.ends_with(".rs")
                || name.contains("tests")
                || name.contains("test_")
                || exempt.iter().any(|e| name.ends_with(e))
                || name.contains(harness)
            {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Test modules at the end of a file may use the system directly.
            let body = text.split("#[cfg(test)]").next().unwrap_or_default();
            for word in banned {
                if body.contains(word) {
                    found.push(format!("{name}: {word}"));
                }
            }
        }
        assert!(found.is_empty(), "use crate::ambient instead: {found:#?}");
    }

    #[tokio::test]
    async fn a_task_scope_reaches_the_blocking_pool() {
        let seconds = scope(counting(), async { blocking(unix_seconds).await.unwrap() }).await;
        assert_eq!(seconds, 1_000);
        assert!(blocking(|| durable(Path::new("/x"))).await.unwrap().is_ok());
    }
}
