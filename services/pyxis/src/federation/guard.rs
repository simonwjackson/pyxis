//! The auto-claim marker (D49).
//!
//! `auth.device.claim` adopts the only account for any caller (D9). Once an account is
//! joining or bound to a federated account, that would hand a peer's history to whoever
//! asks first. The federation engine writes a marker file before it accepts any record
//! for the account; `Accounts::claim_device` reads it, also when federation is switched
//! off later. This module reads and writes files only and imports nothing above it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn marker(state_dir: &Path, account_id: &str) -> PathBuf {
    let name: String = account_id
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    state_dir.join("federation").join("bound").join(name)
}

/// True when the account was ever offered, joined or bound. An unreadable directory
/// counts as marked: refusing auto-adoption is the safe failure.
pub fn is_marked(state_dir: &Path, account_id: &str) -> bool {
    match fs::metadata(marker(state_dir, account_id)) {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// Write the marker durably. Idempotent.
pub fn mark(state_dir: &Path, account_id: &str) -> io::Result<()> {
    let path = marker(state_dir, account_id);
    let dir = path.parent().expect("marker has a parent");
    fs::create_dir_all(dir)?;
    if path.exists() {
        return Ok(());
    }
    crate::ambient::durable(&path)?;
    let file = fs::File::create(&path)?;
    file.sync_all()?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_is_per_account_and_durable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_marked(dir.path(), "default"));
        mark(dir.path(), "default").unwrap();
        mark(dir.path(), "default").unwrap();
        assert!(is_marked(dir.path(), "default"));
        assert!(!is_marked(dir.path(), "other"));
        // Ids are encoded, so no id can escape the marker directory.
        mark(dir.path(), "../x").unwrap();
        assert!(!dir.path().join("federation").join("x").exists());
    }
}
