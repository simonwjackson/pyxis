use super::*;

const MIB: u64 = 1024 * 1024;

fn limits(limit: Option<u64>, reserve: u64) -> Limits {
    Limits { limit, reserve }
}

fn usage(available: u64, copies: u64, partials: u64) -> Usage {
    Usage {
        disk: Disk {
            available,
            total: 1000 * MIB,
        },
        copies,
        partials,
    }
}

#[test]
fn a_copy_fits_only_with_the_reserve_left_and_inside_the_limit() {
    let none = Pending::default();
    let roomy = usage(30 * MIB, 0, 0);
    let copy = |remaining| Write::Copy { remaining };
    assert_eq!(
        check(limits(None, 20 * MIB), roomy, none, copy(8 * MIB)),
        Ok(())
    );
    assert_eq!(
        check(limits(None, 20 * MIB), roomy, none, copy(12 * MIB)),
        Err(Short {
            bytes: 2 * MIB,
            by: Bound::Reserve
        })
    );
    // 6 MiB of copies and 1 MiB of partial already count toward a 10 MiB limit.
    assert_eq!(
        check(
            limits(Some(10 * MIB), 0),
            usage(30 * MIB, 6 * MIB, MIB),
            none,
            copy(4 * MIB)
        ),
        Err(Short {
            bytes: MIB,
            by: Bound::Limit
        })
    );
    assert_eq!(
        check(
            limits(Some(10 * MIB), 0),
            usage(30 * MIB, 6 * MIB, MIB),
            none,
            copy(3 * MIB)
        ),
        Ok(())
    );
}

#[test]
fn the_larger_shortfall_names_the_bound() {
    let short = check(
        limits(Some(MIB), 10 * MIB),
        usage(12 * MIB, 0, 0),
        Pending::default(),
        Write::Copy { remaining: 4 * MIB },
    );
    assert_eq!(
        short,
        Err(Short {
            bytes: 3 * MIB,
            by: Bound::Limit
        })
    );
}

#[test]
fn a_stream_file_keeps_the_reserve_but_not_the_limit() {
    let full = usage(30 * MIB, 10 * MIB, 0);
    let stream = Write::Stream { remaining: 4 * MIB };
    assert_eq!(
        check(limits(Some(10 * MIB), 0), full, Pending::default(), stream),
        Ok(())
    );
    assert_eq!(
        check(limits(None, 28 * MIB), full, Pending::default(), stream),
        Err(Short {
            bytes: 2 * MIB,
            by: Bound::Reserve
        })
    );
    // Publishing that stream file as a copy is a Keep: the limit decides.
    let streamed = usage(26 * MIB, 10 * MIB, 4 * MIB);
    assert!(check(
        limits(Some(10 * MIB), 0),
        streamed,
        Pending::default(),
        Write::Keep { uncounted: 0 }
    )
    .is_err());
    assert!(check(
        limits(Some(14 * MIB), 0),
        streamed,
        Pending::default(),
        Write::Keep { uncounted: 0 }
    )
    .is_ok());
}

#[test]
fn an_admission_holds_its_bytes_until_it_ends() {
    let ledger = Ledger::default();
    let roomy = usage(30 * MIB, 0, 0);
    let limit = limits(Some(10 * MIB), 0);
    let first = ledger
        .admit(limit, roomy, Write::Copy { remaining: 6 * MIB })
        .unwrap();
    assert!(first.keeps());
    // A concurrent writer sees the first write's bytes before they reach the disk.
    let second = ledger.admit(limit, roomy, Write::Copy { remaining: 6 * MIB });
    assert_eq!(second.unwrap_err().by, Bound::Limit);
    drop(first);
    assert_eq!(ledger.pending(), Pending::default());
    assert!(ledger
        .admit(limit, roomy, Write::Copy { remaining: 6 * MIB })
        .is_ok());
    let stream = ledger
        .admit(limit, roomy, Write::Stream { remaining: 6 * MIB })
        .unwrap();
    assert!(!stream.keeps(), "a stream admission never publishes a copy");
}

/// Copy files one by one as the mirror pass does, each write landing on the disk before the
/// next check: the copies stop at the limit, and at the reserve, and never pass either.
#[test]
fn copying_stops_at_the_limit_and_at_the_reserve() {
    fn fill(limits: Limits, mut usage: Usage, files: &[u64]) -> (u64, Vec<Short>) {
        let ledger = Ledger::default();
        let mut copied = 0;
        let mut held_back = Vec::new();
        for &bytes in files {
            match ledger.admit(limits, usage, Write::Copy { remaining: bytes }) {
                Ok(admission) => {
                    usage.copies += bytes;
                    usage.disk.available -= bytes;
                    copied += bytes;
                    drop(admission);
                }
                Err(short) => held_back.push(short),
            }
        }
        (copied, held_back)
    }
    let files = [8 * MIB, 8 * MIB, 8 * MIB, 8 * MIB, MIB];
    // A 20 MiB limit on a roomy disk: two large files, then the small one that still fits.
    let (copied, held) = fill(limits(Some(20 * MIB), 0), usage(500 * MIB, 0, 0), &files);
    assert_eq!(copied, 17 * MIB);
    assert_eq!(held.len(), 2);
    assert!(held.iter().all(|s| s.by == Bound::Limit));
    // 40 MiB free with a 20 MiB reserve and no limit: the same two and the small one.
    let (copied, held) = fill(limits(None, 20 * MIB), usage(40 * MIB, 0, 0), &files);
    assert_eq!(copied, 17 * MIB);
    assert!(40 * MIB - copied >= 20 * MIB, "the reserve stays free");
    assert!(held.iter().all(|s| s.by == Bound::Reserve));
    // Existing copies over a lowered limit stay; nothing new is copied.
    let (copied, held) = fill(
        limits(Some(10 * MIB), 0),
        usage(500 * MIB, 12 * MIB, 0),
        &files,
    );
    assert_eq!(copied, 0);
    assert_eq!(held.len(), files.len());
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
