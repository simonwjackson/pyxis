//! The engine's side of the storage setting (D158): what media takes on this core, the
//! admission every copy and peer stream file asks for, the versions the setting holds back,
//! and the storage report for `media`, readiness, `core.storage.get` and the CLI.

use serde::Serialize;

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::media::{MediaFileStatus, Provenance};

use super::config::DEFAULT_RESERVE_FLOOR;
use super::space::{disk, Admission, Bound, Disk, Short, Usage, Write};
use super::storage::{Change, InForce, LimitSetting, Source};

/// How many versions the setting holds back, and their bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeldBackCount {
    pub files: u64,
    /// The full length of those versions.
    pub bytes: u64,
    /// Files the byte limit holds back.
    pub by_limit: u64,
    /// Files the free-space reserve holds back.
    pub by_reserve: u64,
}

impl HeldBackCount {
    pub(crate) fn add(&mut self, bytes: u64, by: Bound) {
        self.files += 1;
        self.bytes += bytes;
        match by {
            Bound::Limit => self.by_limit += 1,
            Bound::Reserve => self.by_reserve += 1,
        }
    }
}

/// This core's storage for copies: its setting, the space it measured, and what waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageReport {
    /// The byte limit on copies in force; absent: unlimited.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_bytes: Option<u64>,
    pub limit_source: Source,
    /// The free space every copy leaves on the media filesystem.
    pub reserve_bytes: u64,
    pub reserve_source: Source,
    /// The default rule for the reserve: the larger of the floor and the percentage.
    pub reserve_floor_bytes: u64,
    pub reserve_percent: u64,
    /// The media filesystem, as statvfs reports it for the media directory.
    pub filesystem_bytes: u64,
    pub available_bytes: u64,
    /// Every ready media file of this core: originals and copies, every account.
    pub media_bytes: u64,
    /// Ready mirror copies: what the limit counts, with the partials.
    pub copy_bytes: u64,
    pub partial_bytes: u64,
    /// Bytes more copies may take now before the limit or the reserve stops them.
    pub room_bytes: u64,
    /// Permitted versions this core wants and the setting holds back, every account.
    pub held_back: HeldBackCount,
}

impl Engine {
    /// What media takes on this core, over every bound account: the filesystem of the media
    /// directory, ready copies and the mirror's partial files. Also the bytes of every ready
    /// file, for the report.
    fn media_usage_and_bytes(&self) -> Result<(Usage, u64), Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let root = mirror.media.media_root();
        let disk = disk(&root).map_err(|e| format!("free space of {}: {e}", root.display()))?;
        let mut usage = Usage {
            disk,
            ..Usage::default()
        };
        let mut all = 0;
        for (_, local) in self.active() {
            let local = AccountId::new(&local);
            for file in mirror
                .media
                .held_files(&local)
                .map_err(|e| e.to_string())?
                .iter()
                .filter(|f| f.status == MediaFileStatus::Ready)
            {
                all += file.bytes;
                if matches!(file.provenance, Provenance::Mirror { .. }) {
                    usage.copies += file.bytes;
                }
            }
            usage.partials += std::fs::read_dir(mirror.media.mirror_partials(&local))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| entry.metadata().ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum::<u64>();
        }
        Ok((usage, all))
    }

    /// What media takes on this core now (see [`Usage`]).
    pub(crate) fn media_usage(&self) -> Result<Usage, Fault> {
        Ok(self.media_usage_and_bytes()?.0)
    }

    /// The limits in force for the media filesystem `disk`, from this core's setting.
    pub(crate) fn media_in_force(&self, disk: Disk) -> InForce {
        let setting = self.mirror().map(|m| m.storage.get()).unwrap_or_default();
        setting.in_force(&self.config.media, disk.total)
    }

    /// Admit one write against `usage` (see `space::check`). The pass reads usage once per
    /// decision; every other writer calls [`Engine::media_admit`].
    pub(crate) fn media_admit_with(
        &self,
        usage: Usage,
        write: Write,
    ) -> Result<Result<Admission, Short>, Fault> {
        let mirror = self.mirror().ok_or("no media mirror")?;
        let limits = self.media_in_force(usage.disk).limits;
        Ok(mirror.ledger.admit(limits, usage, write))
    }

    /// Admit one write against what media takes now.
    pub(crate) fn media_admit(&self, write: Write) -> Result<Result<Admission, Short>, Fault> {
        let usage = self.media_usage()?;
        self.media_admit_with(usage, write)
    }

    /// This core's storage report (see [`StorageReport`]).
    pub(crate) fn media_storage(&self) -> Result<StorageReport, Fault> {
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let (usage, media_bytes) = self.media_usage_and_bytes()?;
        let in_force = self.media_in_force(usage.disk);
        let pending = mirror.ledger.pending();
        let by_disk = usage
            .disk
            .available
            .saturating_sub(in_force.limits.reserve + pending.disk);
        let by_limit = in_force.limits.limit.map_or(u64::MAX, |limit| {
            limit.saturating_sub(usage.copies + usage.partials + pending.kept)
        });
        Ok(StorageReport {
            limit_bytes: in_force.limits.limit,
            limit_source: in_force.limit_source,
            reserve_bytes: in_force.limits.reserve,
            reserve_source: in_force.reserve_source,
            reserve_floor_bytes: DEFAULT_RESERVE_FLOOR,
            reserve_percent: self.config.media.reserve_percent,
            filesystem_bytes: usage.disk.total,
            available_bytes: usage.disk.available,
            media_bytes,
            copy_bytes: usage.copies,
            partial_bytes: usage.partials,
            room_bytes: by_disk.min(by_limit),
            held_back: mirror.held_back_count(None),
        })
    }

    /// Change this core's setting and answer the new report. Copies already here stay; the
    /// next mirror pass copies what fits now.
    pub(crate) fn media_storage_set(&self, change: Change) -> Result<StorageReport, Fault> {
        if let Some(LimitSetting::Bytes(bytes)) = change.limit {
            if bytes > i64::MAX as u64 {
                return Err("the limit is too large".into());
            }
        }
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        mirror
            .storage
            .set(change)
            .map_err(|e| format!("media storage setting: {e}"))?;
        tracing::info!(setting = ?mirror.storage.get(), "media storage setting changed (D158)");
        self.wake.notify_one();
        self.media_storage()
    }
}
