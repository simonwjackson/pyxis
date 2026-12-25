//! This core's storage setting for copies (D158).
//!
//! Each core owns one setting: a byte limit on the copies it keeps (default: unlimited) and
//! a free-space reserve on the filesystem that holds its media directory (default: the
//! larger of 10 GiB and 5 % of that filesystem, D111). It is local intent of this core,
//! never replicated and never a rule for another core; a person changes it with
//! `core.storage.set` or `pyxis federation media-storage`, and it survives a restart in
//! `federation/media-storage.json`, written with a temporary file and a rename.
//!
//! Precedence, per value: the stored setting, else the environment
//! (`PYXIS_FEDERATION_MEDIA_LIMIT_BYTES`, `_RESERVE_BYTES`, `_RESERVE_PERCENT`), else the
//! default. Changing the setting never removes a copy: copies already here stay, and only
//! new copies wait until they fit.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::config::MediaConfig;
use super::space::Limits;

const FILE: &str = "media-storage.json";

/// The byte limit a person set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum LimitSetting {
    Unlimited,
    Bytes(u64),
}

/// The reserve a person asks for: back to the default, or a number of bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum ReserveSetting {
    Default,
    Bytes(u64),
}

impl Change {
    pub fn new(limit: Option<LimitSetting>, reserve: Option<ReserveSetting>) -> Change {
        Change {
            limit,
            reserve_bytes: reserve.map(|reserve| match reserve {
                ReserveSetting::Default => None,
                ReserveSetting::Bytes(bytes) => Some(bytes),
            }),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.limit.is_none() && self.reserve_bytes.is_none()
    }
}

/// A size as an operator types it: bytes, or a number with K, M, G or T (powers of 1024).
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let (number, unit) = match text.char_indices().find(|(_, c)| c.is_ascii_alphabetic()) {
        Some((at, _)) => (&text[..at], text[at..].trim_end_matches(['B', 'b', 'i'])),
        None => (text, ""),
    };
    let shift = match unit.to_ascii_uppercase().as_str() {
        "" => 0,
        "K" => 10,
        "M" => 20,
        "G" => 30,
        "T" => 40,
        _ => {
            return Err(format!(
                "'{text}' is not a size: use bytes or a number with K, M, G or T"
            ))
        }
    };
    let value: u64 = number
        .trim()
        .parse()
        .map_err(|_| format!("'{text}' is not a size: use bytes or a number with K, M, G or T"))?;
    value
        .checked_mul(1u64 << shift)
        .filter(|bytes| *bytes <= i64::MAX as u64)
        .ok_or_else(|| format!("'{text}' is too large"))
}

/// The stored setting. `None` leaves a value to the environment or the default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Setting {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<LimitSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve_bytes: Option<u64>,
}

/// One change to the setting; `None` leaves that value as it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Change {
    pub limit: Option<LimitSetting>,
    /// `Some(None)`: back to the environment or the default.
    pub reserve_bytes: Option<Option<u64>>,
}

/// Where a value in force came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Setting,
    Environment,
    Default,
}

/// The limits in force and where each came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InForce {
    pub limits: Limits,
    pub limit_source: Source,
    pub reserve_source: Source,
}

impl Setting {
    /// The limits in force for a media filesystem of `total` bytes.
    pub fn in_force(&self, config: &MediaConfig, total: u64) -> InForce {
        let (limit, limit_source) = match (self.limit, config.limit_bytes) {
            (Some(LimitSetting::Unlimited), _) => (None, Source::Setting),
            (Some(LimitSetting::Bytes(bytes)), _) => (Some(bytes), Source::Setting),
            (None, Some(bytes)) => (Some(bytes), Source::Environment),
            (None, None) => (None, Source::Default),
        };
        let (reserve, reserve_source) = match (self.reserve_bytes, config.reserve_bytes) {
            (Some(bytes), _) => (bytes, Source::Setting),
            (None, Some(bytes)) => (bytes, Source::Environment),
            // The rule: the larger of the floor and the percentage, which the environment
            // may change (`_RESERVE_PERCENT`).
            (None, None) => (config.reserve(total), Source::Default),
        };
        InForce {
            limits: Limits { limit, reserve },
            limit_source,
            reserve_source,
        }
    }

    fn apply(mut self, change: Change) -> Setting {
        if let Some(limit) = change.limit {
            self.limit = Some(limit);
        }
        if let Some(reserve) = change.reserve_bytes {
            self.reserve_bytes = reserve;
        }
        self
    }
}

/// The storage setting file of one core.
pub struct Storage {
    path: PathBuf,
    current: std::sync::Mutex<Setting>,
}

impl Storage {
    /// Read the setting kept in `dir`. A missing file is the empty setting; an unreadable
    /// one is too, with a warning, so a damaged file never stops the core (it falls back to
    /// the environment and the defaults, which never fill the disk past the reserve).
    pub fn new(dir: &Path) -> Storage {
        let path = dir.join(FILE);
        let current = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(%error, path = %path.display(), "media storage setting unreadable; using the environment and defaults");
                Setting::default()
            }),
            Err(_) => Setting::default(),
        };
        Storage {
            path,
            current: std::sync::Mutex::new(current),
        }
    }

    pub fn get(&self) -> Setting {
        *self.current.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Apply `change`, save it, and answer the new setting. Nothing changes when the save
    /// fails.
    pub fn set(&self, change: Change) -> std::io::Result<Setting> {
        let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let next = current.apply(change);
        let dir = self.path.parent().expect("storage file has a directory");
        std::fs::create_dir_all(dir)?;
        let temporary = dir.join(format!(".{FILE}.tmp"));
        std::fs::write(&temporary, serde_json::to_vec(&next)?)?;
        std::fs::File::open(&temporary)?.sync_all()?;
        std::fs::rename(&temporary, &self.path)?;
        std::fs::File::open(dir)?.sync_all()?;
        *current = next;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn the_defaults_are_unlimited_with_the_larger_of_10_gib_and_5_percent_reserved() {
        let config = MediaConfig::default();
        let small = Setting::default().in_force(&config, 100 * GIB);
        assert_eq!(small.limits.limit, None);
        assert_eq!(small.limits.reserve, 10 * GIB);
        assert_eq!(
            (small.limit_source, small.reserve_source),
            (Source::Default, Source::Default)
        );
        let large = Setting::default().in_force(&config, 2000 * GIB);
        assert_eq!(large.limits.reserve, 100 * GIB);
    }

    #[test]
    fn the_setting_wins_over_the_environment_and_unlimited_is_a_setting() {
        let config = MediaConfig {
            limit_bytes: Some(64 * GIB),
            reserve_bytes: Some(GIB),
            ..MediaConfig::default()
        };
        let from_env = Setting::default().in_force(&config, 900 * GIB);
        assert_eq!(from_env.limits.limit, Some(64 * GIB));
        assert_eq!(from_env.limit_source, Source::Environment);
        assert_eq!(from_env.reserve_source, Source::Environment);
        let set = Setting {
            limit: Some(LimitSetting::Unlimited),
            reserve_bytes: Some(2 * GIB),
        }
        .in_force(&config, 900 * GIB);
        assert_eq!(
            set.limits,
            Limits {
                limit: None,
                reserve: 2 * GIB
            }
        );
        assert_eq!(
            (set.limit_source, set.reserve_source),
            (Source::Setting, Source::Setting)
        );
    }

    #[test]
    fn a_change_is_kept_across_a_restart_and_the_reserve_can_go_back_to_its_default() {
        let dir = tempfile::tempdir().unwrap();
        let storage = Storage::new(dir.path());
        assert_eq!(storage.get(), Setting::default());
        storage
            .set(Change {
                limit: Some(LimitSetting::Bytes(5 * GIB)),
                reserve_bytes: Some(Some(GIB)),
            })
            .unwrap();
        let again = Storage::new(dir.path());
        assert_eq!(again.get().limit, Some(LimitSetting::Bytes(5 * GIB)));
        assert_eq!(again.get().reserve_bytes, Some(GIB));
        // Changing only the reserve leaves the limit.
        let after = again
            .set(Change {
                limit: None,
                reserve_bytes: Some(None),
            })
            .unwrap();
        assert_eq!(after.limit, Some(LimitSetting::Bytes(5 * GIB)));
        assert_eq!(after.reserve_bytes, None);
    }

    #[test]
    fn sizes_read_as_an_operator_types_them() {
        assert_eq!(parse_size("1048576"), Ok(1024 * 1024));
        assert_eq!(parse_size("64G"), Ok(64 * GIB));
        assert_eq!(parse_size("64GiB"), Ok(64 * GIB));
        assert_eq!(parse_size("10 g"), Ok(10 * GIB));
        assert_eq!(parse_size("0"), Ok(0));
        assert!(parse_size("lots").is_err());
        assert!(parse_size("5P").is_err());
        assert!(parse_size("99999999999T").is_err());
    }

    #[test]
    fn a_damaged_setting_file_falls_back_to_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        assert_eq!(Storage::new(dir.path()).get(), Setting::default());
    }
}
