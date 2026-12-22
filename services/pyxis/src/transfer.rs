//! Core-owned temporary files for provider downloads and cached audio.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::time::Instant;
use ulid::Ulid;

pub(crate) struct StagingFile {
    path: PathBuf,
}

impl StagingFile {
    pub(crate) fn new(root: &Path) -> Result<Self, std::io::Error> {
        fs::create_dir_all(root)?;
        Ok(StagingFile {
            path: root.join(format!("{}.partial", Ulid::new())),
        })
    }

    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for StagingFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// A transfer can wait for a first byte, stop part way through, or trickle forever.
/// Only a new high-water mark extends the idle deadline, never the hard deadline.
#[derive(Clone, Copy)]
pub(crate) struct TransferLimits {
    pub idle: Duration,
    pub total: Duration,
}

impl TransferLimits {
    pub(crate) const DEFAULT: Self = Self {
        idle: Duration::from_secs(90),
        total: Duration::from_secs(30 * 60),
    };

    pub(crate) fn start(self) -> Progress {
        let now = Instant::now();
        Progress {
            idle: self.idle,
            stalled: now + self.idle,
            expires: now + self.total,
            bytes: 0,
        }
    }
}

pub(crate) struct Progress {
    idle: Duration,
    stalled: Instant,
    expires: Instant,
    bytes: u64,
}

impl Progress {
    pub(crate) fn observe(&mut self, bytes: u64) {
        if bytes > self.bytes {
            self.bytes = bytes;
            self.stalled = Instant::now() + self.idle;
        }
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.stalled.min(self.expires)
    }

    pub(crate) fn stalled(&self) -> bool {
        self.stalled < self.expires
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_growth_buys_more_time_and_never_past_total() {
        let start = Instant::now();
        let mut watch = TransferLimits::DEFAULT.start();
        tokio::time::advance(Duration::from_secs(60)).await;
        watch.observe(0);
        assert_eq!(watch.deadline(), start + Duration::from_secs(90));
        watch.observe(1);
        tokio::time::advance(Duration::from_secs(60)).await;
        watch.observe(1);
        assert_eq!(watch.deadline(), start + Duration::from_secs(150));
        for bytes in 2..30 {
            watch.observe(bytes);
            tokio::time::advance(Duration::from_secs(60)).await;
        }
        assert!(!watch.stalled());
        assert_eq!(watch.deadline(), Instant::now());
    }
}
