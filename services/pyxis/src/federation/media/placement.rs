//! Where copies may go on this core: disk space (D111).

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::media::{MediaFileStatus, Provenance};

use super::space::{disk, shortfall};

impl Engine {
    /// Bytes of copies this core keeps, over every bound account (the hard limit counts
    /// them all).
    pub(crate) fn media_copy_bytes(&self) -> Result<u64, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let mut total = 0;
        for (_, local) in self.active() {
            total += mirror
                .media
                .held_files(&AccountId::new(&local))
                .map_err(|e| e.to_string())?
                .iter()
                .filter(|f| {
                    f.status == MediaFileStatus::Ready
                        && matches!(f.provenance, Provenance::Mirror { .. })
                })
                .map(|f| f.bytes)
                .sum::<u64>();
        }
        Ok(total)
    }

    /// Bytes that must be freed before `need` more bytes may be written for a copy; 0 when
    /// they fit beside the reserve and inside the limit (D111).
    pub(crate) fn media_shortfall(&self, _local: &str, need: u64) -> Result<u64, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let root = mirror.media.media_root();
        let disk = disk(&root).map_err(|e| format!("free space of {}: {e}", root.display()))?;
        Ok(shortfall(
            &self.config.media,
            disk,
            self.media_copy_bytes()?,
            need,
        ))
    }
}
