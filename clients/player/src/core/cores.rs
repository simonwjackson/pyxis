//! The cores this device can use, and the one it uses now (PD14).
//!
//! Every clone of a [`super::Client`] shares one [`Cores`]: when a request finds the core
//! in use gone, the client picks another here, and every holder (library, playback,
//! realtime, artwork, streams) uses it from the next request on, without a restart.
//!
//! Order of trial, pure and tested: the core on this host first (a loopback URL, and
//! `http://127.0.0.1:4488` even when no core listed it), then the others as the account
//! listed them. A loopback URL another host advertised names this host's loopback, so it
//! is tried as this host's core; only a core of this account accepts the device token,
//! so a stranger's core on that port is refused, never used.
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use tokio::sync::watch;

/// Where a core of this account runs on the same host, when it runs with defaults.
pub const LOCAL_CORE: &str = "http://127.0.0.1:4488";

/// One core of the account, as `account.cores.list` named it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    /// The API origin, such as `https://pyxis.example` (no path).
    pub url: String,
    /// The label the core was admitted with; empty when only the address is known.
    #[serde(default)]
    pub label: String,
    /// Its federation node id, when the account is federated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
}

impl Known {
    pub fn address(url: &str) -> Self {
        Known {
            url: url.into(),
            label: String::new(),
            node_id: None,
        }
    }
    /// The label, else the host of the URL.
    pub fn name(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        Url::parse(&self.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .unwrap_or_else(|| self.url.clone())
    }
    pub fn loopback(&self) -> bool {
        is_loopback(&self.url)
    }
}

pub fn is_loopback(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        let host = u.host_str().unwrap_or_default().trim_matches(['[', ']']);
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// The origin of an address a person typed or a core listed: `http://` is assumed
/// without a scheme; a path, query, fragment or credentials are refused.
pub fn origin(address: &str) -> Option<String> {
    let address = address.trim();
    let address = if address.contains("://") {
        address.to_owned()
    } else {
        format!("http://{address}")
    };
    let url = Url::parse(&address).ok()?;
    let plain = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none();
    plain.then(|| url.origin().ascii_serialization())
}

/// The order in which to try `known`: loopback cores first, then the rest as listed.
/// `local` (this host's default core) is added when no listed core is on this host; it is
/// probed without the token (see `failover`). Duplicates are dropped.
pub fn trial_order(known: &[Known], local: &str) -> Vec<Known> {
    let mut out: Vec<Known> = known.iter().filter(|k| k.loopback()).cloned().collect();
    if out.is_empty() {
        out.push(Known::address(local));
    }
    out.extend(known.iter().filter(|k| !k.loopback()).cloned());
    let mut seen = std::collections::BTreeSet::new();
    out.retain(|k| seen.insert(k.url.clone()));
    out
}

/// Merge a fresh listing into what this device knew. The listing names every member, so
/// it replaces the known list; a core this device used that the listing lacks (a core
/// that predates `account.cores.list`, or one reached by a typed address) stays at the
/// end. Entries without a URL are skipped.
pub fn merge(known: &[Known], listed: Vec<Known>) -> Vec<Known> {
    let mut out: Vec<Known> = Vec::new();
    for k in listed {
        if !out.iter().any(|o| o.url == k.url) {
            out.push(k);
        }
    }
    for k in known {
        let named = k
            .node_id
            .as_ref()
            .is_some_and(|id| out.iter().any(|o| o.node_id.as_ref() == Some(id)));
        if !named && !out.iter().any(|o| o.url == k.url) {
            out.push(k.clone());
        }
    }
    out
}

/// What the device uses now, for the screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Current {
    pub url: String,
    pub known: Vec<Known>,
}

#[derive(Clone)]
pub struct Cores {
    state: Arc<RwLock<Current>>,
    changes: Arc<watch::Sender<Current>>,
    /// One switch at a time: requests that fail together probe once.
    pub(super) switching: Arc<tokio::sync::Mutex<()>>,
    /// This host's default core address: `LOCAL_CORE`, another port in tests.
    pub(super) local: String,
}

impl Cores {
    pub fn new(url: &str, known: Vec<Known>) -> Self {
        let mut known = known;
        if !known.iter().any(|k| k.url == url) {
            known.push(Known::address(url));
        }
        let current = Current {
            url: url.into(),
            known,
        };
        Cores {
            state: Arc::new(RwLock::new(current.clone())),
            changes: Arc::new(watch::channel(current).0),
            switching: Default::default(),
            local: LOCAL_CORE.into(),
        }
    }
    /// The same cores with another default address for this host's core.
    #[cfg(test)]
    pub fn with_local(mut self, url: &str) -> Self {
        self.local = url.into();
        self
    }
    pub fn current(&self) -> Current {
        self.state.read().unwrap().clone()
    }
    pub fn url(&self) -> String {
        self.state.read().unwrap().url.clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<Current> {
        self.changes.subscribe()
    }
    /// Use `url` from now on, and know `known` (already merged).
    pub(super) fn set(&self, url: &str, known: Vec<Known>) {
        let next = Current {
            url: url.into(),
            known,
        };
        let changed = {
            let mut state = self.state.write().unwrap();
            let changed = *state != next;
            *state = next.clone();
            changed
        };
        if changed {
            self.changes.send_replace(next);
        }
    }
    /// The URL of the core whose federation node id is `node`.
    pub fn url_of(&self, node: &str) -> Option<String> {
        let state = self.state.read().unwrap();
        state
            .known
            .iter()
            .find(|k| k.node_id.as_deref() == Some(node))
            .map(|k| k.url.clone())
    }
    /// The name of the core whose federation node id is `node`.
    pub fn name_of(&self, node: &str) -> Option<String> {
        let state = self.state.read().unwrap();
        state
            .known
            .iter()
            .find(|k| k.node_id.as_deref() == Some(node))
            .map(Known::name)
    }
}

#[cfg(test)]
#[path = "cores_tests.rs"]
mod tests;
