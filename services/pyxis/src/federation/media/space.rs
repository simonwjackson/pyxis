//! Disk space for copies (D111).
//!
//! Free space is read with statvfs (`f_bavail`, through `fs2`) on the media directory's own
//! filesystem, before every transfer: a transfer starts only when its remaining bytes plus
//! the reserve fit, and, with a hard limit set, when the copies stay inside it.
//!
//! Honest limits: an overlay or container mount reports the filesystem beneath it;
//! compression, reflinks and copy-on-write (bcachefs, btrfs) make free space approximate;
//! other programs write to the same disk at any time. The reserve is the margin. The
//! guarantee is the write path: ENOSPC or EDQUOT during a write aborts the transfer
//! cleanly, discards the partial file and backs off, and never leaves a torn copy.

use std::io;
use std::path::Path;

use super::config::MediaConfig;

/// Linux `ENOSPC` and `EDQUOT`.
const ENOSPC: i32 = 28;
const EDQUOT: i32 = 122;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// How many bytes must be freed before `need` more bytes may be written; 0 when they fit.
/// `copies` is what this core's copies already use, for the hard limit.
pub fn shortfall(config: &MediaConfig, disk: Disk, copies: u64, need: u64) -> u64 {
    let reserve = config.reserve(disk.total);
    let by_disk = (need + reserve).saturating_sub(disk.available);
    let by_limit = config
        .limit_bytes
        .map_or(0, |limit| (copies + need).saturating_sub(limit));
    by_disk.max(by_limit)
}

/// A write that failed because the filesystem or the quota is full.
pub fn out_of_space(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(ENOSPC | EDQUOT))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn config(reserve: u64, limit: Option<u64>) -> MediaConfig {
        MediaConfig {
            reserve_bytes: Some(reserve),
            limit_bytes: limit,
            ..MediaConfig::default()
        }
    }

    #[test]
    fn a_transfer_fits_only_with_the_reserve_left_and_inside_the_limit() {
        let disk = Disk {
            available: 30 * MIB,
            total: 32 * MIB,
        };
        assert_eq!(shortfall(&config(20 * MIB, None), disk, 0, 8 * MIB), 0);
        assert_eq!(
            shortfall(&config(20 * MIB, None), disk, 0, 12 * MIB),
            2 * MIB
        );
        assert_eq!(
            shortfall(&config(0, Some(10 * MIB)), disk, 6 * MIB, 8 * MIB),
            4 * MIB
        );
    }

    #[test]
    fn only_a_full_disk_or_quota_counts_as_out_of_space() {
        assert!(out_of_space(&io::Error::from_raw_os_error(ENOSPC)));
        assert!(out_of_space(&io::Error::from_raw_os_error(EDQUOT)));
        assert!(!out_of_space(&io::Error::from_raw_os_error(5)));
    }

    #[test]
    fn free_space_is_read_from_the_directory_s_own_filesystem() {
        let dir = tempfile::tempdir().unwrap();
        let read = disk(dir.path()).unwrap();
        assert!(read.total > 0 && read.available <= read.total);
    }
}
