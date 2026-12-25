//! Disk space for copies (D111, D158): the one check every federation media write passes.
//!
//! Before any byte of a copy or a peer stream file is written, the writer asks the
//! [`Ledger`] for an [`Admission`]. The ledger runs [`check`], the only arithmetic that
//! decides whether a write fits, against this core's [`Limits`] (its own storage setting,
//! `storage.rs`), what its media uses now ([`Usage`]) and every admission still in flight.
//! An admission is a value only this module can make; the byte channel's receiver
//! (`fetch`) and publication (`Engine::media_publish`) take one, so no copy can be written
//! or published past the check. A guard test in `tests.rs` lists the files that write media
//! bytes.
//!
//! Free space is read with statvfs (`f_bavail`, through `fs2`) on the media directory's own
//! filesystem, so a bind mount or a subvolume resolves to the filesystem that holds the bytes.
//! Honest limits: an overlay or container mount reports the filesystem beneath it;
//! compression, reflinks and copy-on-write (bcachefs, btrfs) make free space approximate;
//! other programs write to the same disk at any time. The reserve is the margin. The
//! guarantee is the write path: ENOSPC or EDQUOT during a write aborts the transfer
//! cleanly, discards the partial file and backs off, and never leaves a torn copy.

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;

/// Linux `ENOSPC` and `EDQUOT`.
const ENOSPC: i32 = 28;
const EDQUOT: i32 = 122;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Disk {
    /// Bytes an unprivileged writer may still use (`f_bavail * f_frsize`).
    pub available: u64,
    pub total: u64,
}

pub fn disk(path: &Path) -> io::Result<Disk> {
    Ok(Disk {
        available: fs2::available_space(path)?,
        total: fs2::total_space(path)?,
    })
}

/// The limits in force on this core: its byte limit on copies (`None`: unlimited) and the
/// free space every write leaves on the media filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub limit: Option<u64>,
    pub reserve: u64,
}

/// What this core's media takes now, over every bound account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub disk: Disk,
    /// Bytes of ready mirror copies.
    pub copies: u64,
    /// Bytes of partial and verified stream files in the mirror's partial directories.
    pub partials: u64,
}

/// One write the mirror is about to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Write {
    /// The bytes still to come for a copy. They take disk now and count toward the limit:
    /// the partial already on disk is in [`Usage::partials`], so the copy's whole length is
    /// counted once.
    Copy { remaining: u64 },
    /// The bytes still to come for a stream file a peer serves for playback (D113). They
    /// take disk; the limit is about copies this core keeps, and a stream file is not kept
    /// unless it is published, which needs a [`Write::Keep`] admission.
    Stream { remaining: u64 },
    /// Bytes already on this filesystem that become a copy: a verified stream file, which
    /// [`Usage::partials`] already counts (`uncounted` 0), or a copy renamed into place
    /// whose row a crash lost (`uncounted` its length). No new disk.
    Keep { uncounted: u64 },
}

impl Write {
    /// Bytes this write adds to the disk, and to what the limit counts.
    fn bytes(self) -> (u64, u64) {
        match self {
            Write::Copy { remaining } => (remaining, remaining),
            Write::Stream { remaining } => (remaining, 0),
            Write::Keep { uncounted } => (0, uncounted),
        }
    }
}

/// Which bound a write would pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Bound {
    /// The byte limit on copies.
    Limit,
    /// The free space left on the media filesystem.
    Reserve,
}

/// A write that does not fit: the bytes to free before it would, and the bound that binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Short {
    pub bytes: u64,
    pub by: Bound,
}

/// Admitted bytes whose writes have not finished.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pending {
    pub disk: u64,
    pub kept: u64,
}

/// Whether `write` fits beside the writes already admitted (pure). It never passes the
/// reserve: the disk must keep `reserve` bytes free after this write and every pending one.
/// Copies never pass the limit: copies, partials, pending and this write together stay
/// inside it. A pending write's bytes can already show in `usage`, so a write in flight is
/// counted twice until it ends: the check refuses early, never late.
pub fn check(limits: Limits, usage: Usage, pending: Pending, write: Write) -> Result<(), Short> {
    let (disk_bytes, kept_bytes) = write.bytes();
    let by_reserve =
        (disk_bytes + pending.disk + limits.reserve).saturating_sub(usage.disk.available);
    let by_limit = match (write, limits.limit) {
        (Write::Stream { .. }, _) | (_, None) => 0,
        (_, Some(limit)) => {
            (usage.copies + usage.partials + pending.kept + kept_bytes).saturating_sub(limit)
        }
    };
    match (by_limit, by_reserve) {
        (0, 0) => Ok(()),
        (limit, reserve) if limit >= reserve => Err(Short {
            bytes: limit,
            by: Bound::Limit,
        }),
        (_, reserve) => Err(Short {
            bytes: reserve,
            by: Bound::Reserve,
        }),
    }
}

/// The writes admitted on this core and not finished yet. One per core: copies of every
/// account and peer streams share the disk and the limit.
#[derive(Debug, Default, Clone)]
pub struct Ledger {
    pending: Arc<Mutex<Pending>>,
}

impl Ledger {
    /// Admit `write` when it fits (see [`check`]). The admission holds its bytes in the
    /// ledger until it is dropped, so a concurrent writer sees them.
    pub fn admit(&self, limits: Limits, usage: Usage, write: Write) -> Result<Admission, Short> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        check(limits, usage, *pending, write)?;
        let (disk, kept) = write.bytes();
        pending.disk += disk;
        pending.kept += kept;
        Ok(Admission {
            pending: self.pending.clone(),
            write,
        })
    }

    /// Bytes admitted to writes in flight.
    pub fn pending(&self) -> Pending {
        *self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Proof that one write passed [`check`]. Only [`Ledger::admit`] makes one; its bytes leave
/// the ledger when it is dropped.
#[derive(Debug)]
pub struct Admission {
    pending: Arc<Mutex<Pending>>,
    write: Write,
}

impl Admission {
    pub fn write(&self) -> Write {
        self.write
    }

    /// Whether this admission lets its bytes become a copy (not a stream file's).
    pub fn keeps(&self) -> bool {
        !matches!(self.write, Write::Stream { .. })
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let (disk, kept) = self.write.bytes();
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.disk = pending.disk.saturating_sub(disk);
        pending.kept = pending.kept.saturating_sub(kept);
    }
}

/// A write that failed because the filesystem or the quota is full.
pub fn out_of_space(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(ENOSPC | EDQUOT))
}

#[cfg(test)]
#[path = "space_tests.rs"]
mod tests;
