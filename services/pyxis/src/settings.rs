//! Runtime settings and their resolution order.
//!
//! Resolution is defaults, then environment, then explicit arguments. There is no config
//! file in v1: every value here is either a safe default or an operational override, and
//! secrets belong to per-account plugin credentials in the store rather than to a file on
//! disk. Operators set overrides in a `systemctl --user` drop-in, as `docs/install.md`
//! shows.

use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;

use crate::origins::AllowedOrigins;

/// Loopback by default. The tailnet edge is a separate process, so the core never needs to
/// bind a routable address itself. Binding wider is an explicit operator choice.
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
pub const DEFAULT_PORT: u16 = 4488;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub host: IpAddr,
    pub port: u16,
    pub state_dir: PathBuf,
    pub web_root: Option<PathBuf>,
    /// Exact browser origins, besides the core's own, that may call `/rpc`, read
    /// `/stream/:trackId` and open `/realtime`. Empty by default.
    pub allowed_origins: AllowedOrigins,
    /// The API base URL this core advertises to its account's clients (`account.cores.list`):
    /// `PYXIS_API_URL` when it is a valid http(s) origin, else this core's own bind address,
    /// which only a client on this host can use when it is loopback.
    pub api_url: String,
    /// Why `PYXIS_API_URL` was not used, when it was set and invalid.
    pub api_url_warning: Option<String>,
}

impl Settings {
    /// Resolve settings from optional overrides, falling back to the environment and then
    /// to defaults.
    pub fn resolve(
        host: Option<IpAddr>,
        port: Option<u16>,
        state_dir: Option<PathBuf>,
        web_root: Option<PathBuf>,
        allowed_origins: Option<AllowedOrigins>,
        env: &impl EnvSource,
    ) -> Self {
        let host = host.unwrap_or(DEFAULT_HOST);
        let port = port.unwrap_or(DEFAULT_PORT);
        let (api_url, api_url_warning) = match env.get("PYXIS_API_URL") {
            Some(value) if !value.trim().is_empty() => match api_origin(&value) {
                Ok(origin) => (origin, None),
                Err(reason) => (bind_url(host, port), Some(reason)),
            },
            _ => (bind_url(host, port), None),
        };
        Settings {
            host,
            port,
            state_dir: state_dir.unwrap_or_else(|| default_state_dir(env)),
            web_root,
            allowed_origins: allowed_origins.unwrap_or_default(),
            api_url,
            api_url_warning,
        }
    }
}

/// The origin of an advertised API URL: http or https, no credentials, path, query or
/// fragment. Clients append `/rpc`, `/stream` and `/realtime` to it.
pub fn api_origin(value: &str) -> Result<String, String> {
    let invalid = |why: &str| format!("PYXIS_API_URL '{value}' {why}");
    let url = reqwest::Url::parse(value.trim()).map_err(|_| invalid("is not a URL"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("must use http or https"));
    }
    let unspecified = url
        .host_str()
        .map(|h| h.trim_matches(['[', ']']))
        .and_then(|h| h.parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_unspecified());
    if unspecified {
        return Err(invalid("names no host a client can reach (0.0.0.0 or ::)"));
    }
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid("must be an origin, such as https://pyxis.example"));
    }
    let origin = url.origin().ascii_serialization();
    if origin.len() > MAX_API_URL {
        return Err(invalid("is longer than 512 characters"));
    }
    Ok(origin)
}

/// The longest API URL a peer accepts (`federation::access_domain`).
pub const MAX_API_URL: usize = 512;

/// The URL of the bind address. An unspecified bind (all interfaces) advertises loopback:
/// the core cannot know which of its addresses a client can reach.
fn bind_url(host: IpAddr, port: u16) -> String {
    let url = match host {
        IpAddr::V4(v4) if v4.is_unspecified() => format!("http://127.0.0.1:{port}"),
        IpAddr::V6(v6) if v6.is_unspecified() => format!("http://[::1]:{port}"),
        IpAddr::V4(v4) => format!("http://{v4}:{port}"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}"),
    };
    // The canonical form peers check (`http://host:80` is `http://host`).
    api_origin(&url).unwrap_or(url)
}

/// Environment lookup, injectable so resolution stays testable without touching the real
/// process environment.
pub trait EnvSource {
    fn get(&self, key: &str) -> Option<String>;
}

pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn get(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }
}

/// `$XDG_DATA_HOME/pyxis`, falling back to `$HOME/.local/share/pyxis`.
///
/// v1 ran as a system service under `/var/lib/pyxis`. v2 installs per user via
/// `nix profile`, so state moves into the user's data directory.
pub fn default_state_dir(env: &impl EnvSource) -> PathBuf {
    if let Some(xdg) = env.get("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(xdg).join("pyxis");
    }

    let home = env.get("HOME").unwrap_or_else(|| ".".to_string());
    PathBuf::from(home).join(".local/share/pyxis")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapEnv(HashMap<String, String>);

    impl MapEnv {
        fn new(pairs: &[(&str, &str)]) -> Self {
            MapEnv(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            )
        }
    }

    impl EnvSource for MapEnv {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    #[test]
    fn defaults_to_loopback_so_the_core_is_never_exposed_accidentally() {
        let settings = Settings::resolve(
            None,
            None,
            None,
            None,
            None,
            &MapEnv::new(&[("HOME", "/home/x")]),
        );

        assert_eq!(settings.host, DEFAULT_HOST);
        assert_eq!(settings.port, DEFAULT_PORT);
        assert!(settings.allowed_origins.is_empty());
    }

    #[test]
    fn explicit_arguments_win_over_defaults() {
        let settings = Settings::resolve(
            Some(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0))),
            Some(9000),
            Some(PathBuf::from("/tmp/pyxis")),
            Some(PathBuf::from("/tmp/web")),
            Some("https://vela.example".parse().expect("origin")),
            &MapEnv::new(&[("HOME", "/home/x")]),
        );

        assert_eq!(settings.host, IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)));
        assert_eq!(settings.port, 9000);
        assert_eq!(settings.state_dir, PathBuf::from("/tmp/pyxis"));
        assert_eq!(settings.web_root, Some(PathBuf::from("/tmp/web")));
        assert!(settings.allowed_origins.contains("https://vela.example"));
    }

    #[test]
    fn the_advertised_api_url_is_the_configured_origin_else_the_bind_address() {
        let resolve = |host: Option<IpAddr>, env: &[(&str, &str)]| {
            Settings::resolve(host, Some(4488), None, None, None, &MapEnv::new(env))
        };
        let tailnet = resolve(
            None,
            &[("PYXIS_API_URL", "https://pyxis.hummingbird-lake.ts.net/")],
        );
        assert_eq!(tailnet.api_url, "https://pyxis.hummingbird-lake.ts.net");
        assert_eq!(tailnet.api_url_warning, None);

        let loopback = resolve(None, &[]);
        assert_eq!(loopback.api_url, "http://127.0.0.1:4488");
        let all = resolve(Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)), &[]);
        assert_eq!(all.api_url, "http://127.0.0.1:4488");
        let lan = resolve(Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5))), &[]);
        assert_eq!(lan.api_url, "http://192.168.1.5:4488");

        // Port 80 is the default of http: the canonical origin a peer checks drops it.
        let port80 = Settings::resolve(None, Some(80), None, None, None, &MapEnv::new(&[]));
        assert_eq!(port80.api_url, "http://127.0.0.1");
        assert_eq!(
            api_origin(&port80.api_url).as_deref(),
            Ok("http://127.0.0.1")
        );
        let long = format!("https://{}.example", "a".repeat(600));
        for bad in [
            "ftp://x",
            "https://x/rpc",
            "https://u:p@x",
            "not a url",
            "http://0.0.0.0:4488",
            "http://[::]:1",
            long.as_str(),
        ] {
            let settings = resolve(None, &[("PYXIS_API_URL", bad)]);
            assert_eq!(settings.api_url, "http://127.0.0.1:4488", "{bad}");
            assert!(settings.api_url_warning.is_some(), "{bad}");
        }
    }

    #[test]
    fn state_dir_prefers_xdg_data_home() {
        let env = MapEnv::new(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/x")]);

        assert_eq!(default_state_dir(&env), PathBuf::from("/data/pyxis"));
    }

    #[test]
    fn state_dir_falls_back_to_home_when_xdg_is_unset() {
        let env = MapEnv::new(&[("HOME", "/home/x")]);

        assert_eq!(
            default_state_dir(&env),
            PathBuf::from("/home/x/.local/share/pyxis")
        );
    }

    #[test]
    fn empty_xdg_data_home_is_treated_as_unset() {
        let env = MapEnv::new(&[("XDG_DATA_HOME", ""), ("HOME", "/home/x")]);

        assert_eq!(
            default_state_dir(&env),
            PathBuf::from("/home/x/.local/share/pyxis")
        );
    }
}
