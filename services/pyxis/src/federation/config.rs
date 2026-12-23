//! Opt-in federation configuration from the environment.
//!
//! `PYXIS_FEDERATION` unset, empty, `0`, `off` or `false` means federation is off: the
//! core opens no endpoint and writes no federation file. Every other knob is read only
//! when it is on.

use std::net::SocketAddr;
use std::time::Duration;

use crate::settings::EnvSource;

/// How the iroh endpoint finds peers (D52).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relay {
    /// The n0 preset: relays and DNS address lookup.
    N0,
    /// Direct addresses only. For a LAN and for tests.
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationConfig {
    /// UDP address for the iroh endpoint. Default `0.0.0.0:0`.
    pub bind: SocketAddr,
    pub relay: Relay,
    /// Time between sync rounds and join polls. Default 2 s.
    pub interval: Duration,
    /// Most records one round sends in one direction. Default 512.
    pub round_limit: usize,
    /// Lifetime of an invite ticket and of a pending join. At most 10 minutes.
    pub invite_lifetime: Duration,
    /// Pause before each record a round sends. Default 0. Tests use it to hold a round
    /// open long enough to cut it; it is a real setting, not a test double.
    pub send_delay: Duration,
    /// Pause at the start of each export pass. Default 0. Tests use it to make the export
    /// as slow as a large library's first export (D93); it is a real setting.
    pub export_delay: Duration,
    /// Send every held record each round, ignoring the peer's summary. Default off. Tests
    /// use it to prove that import is idempotent under full replay.
    pub replay_all: bool,
    /// While this file exists the core starts no sync round or media pass and refuses
    /// incoming rounds and byte requests:
    /// federation pauses without stopping the core. Default unset. Tests use it to cut two
    /// running cores apart (partition limit A); it is a real setting, not a test double.
    pub pause_file: Option<std::path::PathBuf>,
    /// Media mirror settings (M20).
    pub media: super::media::config::MediaConfig,
    /// The API base URL this core advertises to the account (`Settings::api_url`, D151).
    /// Empty: nothing is advertised. The server sets it from its settings.
    pub api_url: String,
}

pub const MAX_INVITE_LIFETIME: Duration = Duration::from_secs(600);

impl FederationConfig {
    /// `Ok(None)` when federation is off. `Err` names the variable that is invalid.
    pub fn from_env(env: &impl EnvSource) -> Result<Option<Self>, String> {
        let enabled = env.get("PYXIS_FEDERATION").unwrap_or_default();
        if matches!(
            enabled.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "off" | "false"
        ) {
            return Ok(None);
        }
        let bind = match env.get("PYXIS_FEDERATION_BIND") {
            Some(value) => value
                .parse()
                .map_err(|_| format!("PYXIS_FEDERATION_BIND '{value}' is not host:port"))?,
            None => SocketAddr::from(([0, 0, 0, 0], 0)),
        };
        let relay = match env.get("PYXIS_FEDERATION_RELAY").as_deref() {
            None | Some("n0") => Relay::N0,
            Some("disabled") => Relay::Disabled,
            Some(other) => {
                return Err(format!(
                    "PYXIS_FEDERATION_RELAY '{other}' must be n0 or disabled"
                ))
            }
        };
        let millis = |name: &str, default: u64| -> Result<Duration, String> {
            match env.get(name) {
                Some(value) => value
                    .parse::<u64>()
                    .map(Duration::from_millis)
                    .map_err(|_| format!("{name} '{value}' is not a number of milliseconds")),
                None => Ok(Duration::from_millis(default)),
            }
        };
        let interval = millis("PYXIS_FEDERATION_INTERVAL_MS", 2000)?.max(Duration::from_millis(20));
        let send_delay = millis("PYXIS_FEDERATION_SEND_DELAY_MS", 0)?;
        let export_delay = millis("PYXIS_FEDERATION_EXPORT_DELAY_MS", 0)?;
        let invite_lifetime = match env.get("PYXIS_FEDERATION_INVITE_SECONDS") {
            Some(value) => Duration::from_secs(value.parse::<u64>().map_err(|_| {
                format!("PYXIS_FEDERATION_INVITE_SECONDS '{value}' is not a number")
            })?),
            None => MAX_INVITE_LIFETIME,
        }
        .clamp(Duration::from_secs(1), MAX_INVITE_LIFETIME);
        let round_limit = match env.get("PYXIS_FEDERATION_ROUND_LIMIT") {
            Some(value) => value
                .parse::<usize>()
                .map_err(|_| format!("PYXIS_FEDERATION_ROUND_LIMIT '{value}' is not a number"))?
                .clamp(1, 4096),
            None => 512,
        };
        let replay_all = env
            .get("PYXIS_FEDERATION_REPLAY_ALL")
            .is_some_and(|value| matches!(value.as_str(), "1" | "on" | "true"));
        let pause_file = env
            .get("PYXIS_FEDERATION_PAUSE_FILE")
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        Ok(Some(FederationConfig {
            bind,
            relay,
            interval,
            round_limit,
            invite_lifetime,
            send_delay,
            export_delay,
            replay_all,
            pause_file,
            media: super::media::config::MediaConfig::from_env(env)?,
            api_url: String::new(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Env(HashMap<&'static str, &'static str>);
    impl EnvSource for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).map(|value| value.to_string())
        }
    }

    #[test]
    fn federation_is_off_unless_asked_for() {
        for value in [None, Some(""), Some("0"), Some("off"), Some("FALSE")] {
            let env = Env(value.map(|v| ("PYXIS_FEDERATION", v)).into_iter().collect());
            assert_eq!(FederationConfig::from_env(&env), Ok(None));
        }
    }

    #[test]
    fn knobs_are_read_and_bounded() {
        let env = Env(HashMap::from([
            ("PYXIS_FEDERATION", "on"),
            ("PYXIS_FEDERATION_BIND", "127.0.0.1:7000"),
            ("PYXIS_FEDERATION_RELAY", "disabled"),
            ("PYXIS_FEDERATION_INTERVAL_MS", "5"),
            ("PYXIS_FEDERATION_INVITE_SECONDS", "9999"),
        ]));
        let config = FederationConfig::from_env(&env).unwrap().unwrap();
        assert_eq!(config.bind, "127.0.0.1:7000".parse().unwrap());
        assert_eq!(config.relay, Relay::Disabled);
        assert_eq!(config.interval, Duration::from_millis(20));
        assert_eq!(config.invite_lifetime, MAX_INVITE_LIFETIME);
        let bad = Env(HashMap::from([
            ("PYXIS_FEDERATION", "1"),
            ("PYXIS_FEDERATION_RELAY", "sometimes"),
        ]));
        assert!(FederationConfig::from_env(&bad).is_err());
    }
}
