//! Media mirror settings, read with the rest of the federation configuration.
//!
//! The three capabilities (D110) and the disk limits (D111) are this core's own
//! configuration. Peers see the capabilities only as an advertised fact (`c/<node>`); no
//! setting here is ever a rule for another core.

use std::time::Duration;

use crate::settings::EnvSource;

const GIB: u64 = 1024 * 1024 * 1024;

/// What this core does with media (D110). All on by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Keep copies of other cores' files. Off: copy nothing, keep only what it originates.
    pub holds_media: bool,
    /// Serve verified copies and originals to members.
    pub serves_media: bool,
    /// Play a track from a member's verified copy when this core has none (D113).
    pub streams_from_peers: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Capabilities {
            holds_media: true,
            serves_media: true,
            streams_from_peers: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaConfig {
    /// Bytes one pass may fetch per account before it pauses. Default 256 MiB.
    pub turn_bytes: u64,
    /// Bytes all unfinished transfers of one account may hold. Default 8 GiB.
    pub partial_budget: u64,
    /// Pause before each 64 KiB chunk this core serves. Default 0. Tests use it to hold a
    /// transfer open long enough to cut it; it is a real setting, not a test double.
    pub send_delay: Duration,
    pub capabilities: Capabilities,
    /// Free space always left on the media filesystem (D111). `None`: the larger of
    /// [`DEFAULT_RESERVE_FLOOR`] and `reserve_percent` of the filesystem.
    pub reserve_bytes: Option<u64>,
    pub reserve_percent: u64,
    /// Optional hard limit on the bytes of copies this core keeps. Default: none.
    pub limit_bytes: Option<u64>,
    /// Next tracks of each session hosted here to copy ahead (D112). Default 5.
    pub prefetch_tracks: usize,
}

pub const DEFAULT_RESERVE_FLOOR: u64 = 10 * GIB;

impl Default for MediaConfig {
    fn default() -> Self {
        MediaConfig {
            turn_bytes: 256 * 1024 * 1024,
            partial_budget: 8 * GIB,
            send_delay: Duration::ZERO,
            capabilities: Capabilities::default(),
            reserve_bytes: None,
            reserve_percent: 5,
            limit_bytes: None,
            prefetch_tracks: 5,
        }
    }
}

impl MediaConfig {
    /// The reserve for a filesystem of `total` bytes.
    pub fn reserve(&self, total: u64) -> u64 {
        self.reserve_bytes
            .unwrap_or_else(|| DEFAULT_RESERVE_FLOOR.max(total / 100 * self.reserve_percent))
    }

    pub fn from_env(env: &impl EnvSource) -> Result<Self, String> {
        let number = |name: &str| -> Result<Option<u64>, String> {
            env.get(name)
                .map(|value| {
                    value
                        .parse::<u64>()
                        .map_err(|_| format!("{name} '{value}' is not a number"))
                })
                .transpose()
        };
        let flag = |name: &str| -> Result<bool, String> {
            match env.get(name).as_deref().map(str::trim) {
                None | Some("") | Some("on") | Some("1") | Some("true") => Ok(true),
                Some("off") | Some("0") | Some("false") => Ok(false),
                Some(other) => Err(format!("{name} '{other}' must be on or off")),
            }
        };
        let defaults = MediaConfig::default();
        Ok(MediaConfig {
            turn_bytes: number("PYXIS_FEDERATION_MEDIA_TURN_BYTES")?
                .unwrap_or(defaults.turn_bytes)
                .max(4096),
            partial_budget: number("PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES")?
                .unwrap_or(defaults.partial_budget),
            send_delay: number("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS")?
                .map_or(defaults.send_delay, Duration::from_millis),
            capabilities: Capabilities {
                holds_media: flag("PYXIS_FEDERATION_MEDIA_HOLDS")?,
                serves_media: flag("PYXIS_FEDERATION_MEDIA_SERVES")?,
                streams_from_peers: flag("PYXIS_FEDERATION_MEDIA_STREAMS_FROM_PEERS")?,
            },
            reserve_bytes: number("PYXIS_FEDERATION_MEDIA_RESERVE_BYTES")?,
            reserve_percent: number("PYXIS_FEDERATION_MEDIA_RESERVE_PERCENT")?
                .unwrap_or(defaults.reserve_percent)
                .min(90),
            limit_bytes: number("PYXIS_FEDERATION_MEDIA_LIMIT_BYTES")?,
            prefetch_tracks: number("PYXIS_FEDERATION_MEDIA_PREFETCH_TRACKS")?
                .map_or(defaults.prefetch_tracks, |n| n.min(100) as usize),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reserve_is_the_larger_of_the_floor_and_the_percentage() {
        let config = MediaConfig::default();
        assert_eq!(config.reserve(20 * GIB), DEFAULT_RESERVE_FLOOR);
        assert_eq!(config.reserve(1000 * GIB), 50 * GIB);
        let fixed = MediaConfig {
            reserve_bytes: Some(1024),
            ..MediaConfig::default()
        };
        assert_eq!(fixed.reserve(1000 * GIB), 1024);
    }
}
