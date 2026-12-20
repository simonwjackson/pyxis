//! Media mirror settings, read with the rest of the federation configuration.

use std::time::Duration;

use crate::settings::EnvSource;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaConfig {
    /// Bytes one pass may fetch per account before it pauses. Default 256 MiB.
    pub turn_bytes: u64,
    /// Bytes all unfinished transfers of one account may hold. Default 8 GiB.
    pub partial_budget: u64,
    /// Pause before each 64 KiB chunk this core serves. Default 0. Tests use it to hold a
    /// transfer open long enough to cut it; it is a real setting, not a test double.
    pub send_delay: Duration,
}

impl Default for MediaConfig {
    fn default() -> Self {
        MediaConfig {
            turn_bytes: 256 * 1024 * 1024,
            partial_budget: 8 * 1024 * 1024 * 1024,
            send_delay: Duration::ZERO,
        }
    }
}

impl MediaConfig {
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
        let defaults = MediaConfig::default();
        Ok(MediaConfig {
            turn_bytes: number("PYXIS_FEDERATION_MEDIA_TURN_BYTES")?
                .unwrap_or(defaults.turn_bytes)
                .max(4096),
            partial_budget: number("PYXIS_FEDERATION_MEDIA_PARTIAL_BYTES")?
                .unwrap_or(defaults.partial_budget),
            send_delay: number("PYXIS_FEDERATION_MEDIA_SEND_DELAY_MS")?
                .map_or(defaults.send_delay, Duration::from_millis),
        })
    }
}
