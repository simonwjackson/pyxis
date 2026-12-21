//! Losses an operator accepted before retiring this core (D114).
//!
//! A permitted version that only this core holds blocks readiness. The operator either pulls
//! it to named cores or accepts its loss; an accepted version moves from the blockers to the
//! consequences. Acceptances are local to this core, kept in `federation/media-accepted.json`
//! per local account as `<origin>/<version>`, written with a temporary file and a rename.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FILE: &str = "media-accepted.json";

pub struct Accepted {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

impl Accepted {
    pub fn new(dir: &Path) -> Accepted {
        Accepted {
            path: dir.join(FILE),
            lock: std::sync::Mutex::new(()),
        }
    }

    fn load(&self) -> BTreeMap<String, BTreeSet<String>> {
        std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn list(&self, account: &str) -> BTreeSet<String> {
        self.load().remove(account).unwrap_or_default()
    }

    /// Accept (or, with `accept` false, take back) the loss of these versions.
    pub fn set(&self, account: &str, versions: &[String], accept: bool) -> std::io::Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.load();
        let entry = all.entry(account.to_string()).or_default();
        for version in versions {
            if accept {
                entry.insert(version.clone());
            } else {
                entry.remove(version);
            }
        }
        let dir = self.path.parent().expect("accepted file has a directory");
        std::fs::create_dir_all(dir)?;
        let temporary = dir.join(format!(".{FILE}.tmp"));
        std::fs::write(&temporary, serde_json::to_vec(&all)?)?;
        std::fs::File::open(&temporary)?.sync_all()?;
        std::fs::rename(&temporary, &self.path)?;
        std::fs::File::open(dir)?.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_acceptance_is_per_account_and_can_be_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let accepted = Accepted::new(dir.path());
        accepted
            .set("a", &["o/v1".into(), "o/v2".into()], true)
            .unwrap();
        assert_eq!(Accepted::new(dir.path()).list("a").len(), 2);
        assert!(accepted.list("b").is_empty());
        accepted.set("a", &["o/v1".into()], false).unwrap();
        assert_eq!(accepted.list("a"), ["o/v2".to_string()].into());
    }
}
