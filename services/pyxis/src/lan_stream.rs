//! The LAN stream: `/stream/:trackId` for speakers on the LAN (Sonos), which cannot reach
//! the core over Tailscale.
//!
//! Two ways to configure it (D150):
//! - `PYXIS_LAN_STREAM_PORT=9000`: bind every IPv4 address at that port. Each stream URL
//!   handed to a speaker names this host's source address on the route to that speaker,
//!   looked up at that moment, so a new DHCP address needs no restart and no setting.
//! - `PYXIS_LAN_BASE_URL=http://192.168.1.2:9000`: the older fixed address, still read.
//!   The port setting wins when both are set.
//!
//! It is optional (D149). When the address is not on this host yet or the port is taken,
//! the core serves without it and binds when it can. Until then output plays fail with the
//! reason, and output topologies carry it in `streamUnavailable`.

use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;

use reqwest::Url;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::optional_listener::{bind_with_retry, Backoff, ListenerStatus};

/// This host's source address for packets to a speaker.
pub type Route = Arc<dyn Fn(IpAddr) -> std::io::Result<IpAddr> + Send + Sync>;

#[derive(Clone)]
enum Base {
    Off,
    Fixed(Url),
    Auto { port: u16, route: Route },
}

/// Why no stream URL can be made for a speaker.
#[derive(Debug, thiserror::Error)]
pub enum LanBaseError {
    #[error("no LAN stream is configured")]
    NotConfigured,
    #[error("speaker address '{0}' is not an IPv4 address and does not resolve to one")]
    SpeakerAddress(String),
    #[error("no route from this host to speaker {0}: {1}")]
    NoRoute(IpAddr, std::io::Error),
}

#[derive(Clone)]
pub struct LanStream {
    base: Base,
    status: ListenerStatus,
}

impl std::fmt::Debug for LanStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let base = match &self.base {
            Base::Off => "off".to_string(),
            Base::Fixed(url) => url.to_string(),
            Base::Auto { port, .. } => format!("auto, port {port}"),
        };
        f.debug_struct("LanStream")
            .field("base", &base)
            .field("status", &self.status.state())
            .finish()
    }
}

/// The kernel's source address for a datagram to `speaker`: a UDP socket connected to it
/// reads its local address. Connecting a UDP socket sends no packet.
pub fn route_source(speaker: IpAddr) -> std::io::Result<IpAddr> {
    let unspecified: IpAddr = match speaker {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind(SocketAddr::new(unspecified, 0))?;
    // Port 9 (discard); any port works, nothing is sent.
    socket.connect(SocketAddr::new(speaker, 9))?;
    Ok(socket.local_addr()?.ip())
}

impl LanStream {
    /// Read the two settings (D150). An invalid value turns the LAN stream off with a
    /// warning: the core still serves.
    pub fn from_env(base_url: Option<String>, port: Option<String>) -> Self {
        let Some(port) = port.filter(|p| !p.trim().is_empty()) else {
            return Self::from_base_url(base_url);
        };
        match port.trim().parse::<u16>() {
            Ok(port) if port != 0 => {
                if base_url.is_some() {
                    tracing::warn!(
                        "PYXIS_LAN_BASE_URL is ignored: PYXIS_LAN_STREAM_PORT is set, so stream URLs follow the route to each speaker"
                    );
                }
                Self::auto(port)
            }
            _ => {
                tracing::warn!(
                    value = port,
                    "PYXIS_LAN_STREAM_PORT is not a port; outputs cannot play"
                );
                Self::with_base(Base::Off)
            }
        }
    }

    /// Bind every IPv4 address at `port`; stream URLs use the kernel's route to each speaker.
    pub fn auto(port: u16) -> Self {
        Self::with_base(Base::Auto {
            port,
            route: Arc::new(route_source),
        })
    }

    /// Replace the route lookup of an `auto` stream; tests simulate a changed address.
    pub fn with_route(mut self, route: Route) -> Self {
        if let Base::Auto { route: current, .. } = &mut self.base {
            *current = route;
        }
        self
    }

    /// Accept only an absolute `http` URL with a host and no path, query or fragment: the
    /// core appends `/stream/:trackId` itself. Anything else turns the LAN stream off.
    pub fn from_base_url(base_url: Option<String>) -> Self {
        let base = match base_url {
            None => Base::Off,
            Some(value) => match Url::parse(&value) {
                Ok(url)
                    if url.scheme() == "http"
                        && url.host_str().is_some()
                        && url.port_or_known_default().is_some()
                        && url.path() == "/"
                        && url.query().is_none()
                        && url.fragment().is_none() =>
                {
                    Base::Fixed(url)
                }
                _ => {
                    tracing::warn!(
                        value,
                        "PYXIS_LAN_BASE_URL is not an absolute LAN HTTP URL; outputs cannot play"
                    );
                    Base::Off
                }
            },
        };
        Self::with_base(base)
    }

    fn with_base(base: Base) -> Self {
        LanStream {
            base,
            status: ListenerStatus::new("LAN stream"),
        }
    }

    pub fn status(&self) -> &ListenerStatus {
        &self.status
    }

    /// The base URL a speaker at `speaker` (an IP address or host name from discovery)
    /// pulls from. A fixed base ignores the speaker; an `auto` base names this host's
    /// source address on the route to it now.
    pub fn base_for(&self, speaker: Option<&str>) -> Result<Url, LanBaseError> {
        match &self.base {
            Base::Off => Err(LanBaseError::NotConfigured),
            Base::Fixed(url) => Ok(url.clone()),
            Base::Auto { port, route } => {
                let speaker = speaker.unwrap_or_default();
                let ip = speaker_ip(speaker)
                    .ok_or_else(|| LanBaseError::SpeakerAddress(speaker.to_string()))?;
                let source = route(ip).map_err(|error| LanBaseError::NoRoute(ip, error))?;
                let url = format!("http://{}/", SocketAddr::new(source, *port));
                Ok(Url::parse(&url).expect("an IP and a port make a URL"))
            }
        }
    }

    /// The `host:port` the stream binds.
    pub fn bind_address(&self) -> Option<String> {
        match &self.base {
            Base::Off => None,
            Base::Fixed(url) => Some(format!(
                "{}:{}",
                url.host_str()?,
                url.port_or_known_default()?
            )),
            Base::Auto { port, .. } => Some(format!("0.0.0.0:{port}")),
        }
    }

    /// Serve `router` until `stop`, binding with backoff. Returns at once when no LAN
    /// stream is configured. Never fails: a lost listener binds again.
    pub async fn serve(self, router: axum::Router, stop: CancellationToken) {
        self.serve_with(router, stop, Backoff::DEFAULT).await;
    }

    pub async fn serve_with(self, router: axum::Router, stop: CancellationToken, backoff: Backoff) {
        let Some(address) = self.bind_address() else {
            return;
        };
        loop {
            let bind = || async {
                TcpListener::bind(address.as_str())
                    .await
                    .map_err(|error| format!("{address}: {error}"))
            };
            let local = |listener: &TcpListener| {
                listener
                    .local_addr()
                    .map_or_else(|_| address.clone(), |a| a.to_string())
            };
            let Some(listener) = bind_with_retry(&self.status, backoff, &stop, bind, local).await
            else {
                return;
            };
            // No graceful drain: a speaker can pull one track for minutes, and the core
            // stops at once as it did before D149.
            let served = tokio::select! {
                () = stop.cancelled() => return,
                served = axum::serve(listener, router.clone()).into_future() => served,
            };
            match served {
                Ok(()) => self.status.lost(format!("{address}: listener closed")),
                Err(error) => self.status.lost(format!("{address}: {error}")),
            }
        }
    }
}

/// An IPv4 literal, or the first IPv4 address a host name resolves to. The listener binds
/// IPv4 only, so an IPv6 route would hand the speaker a URL nothing answers.
fn speaker_ip(speaker: &str) -> Option<IpAddr> {
    if let Ok(ip) = speaker.parse::<Ipv4Addr>() {
        return Some(ip.into());
    }
    if speaker.is_empty() || speaker.parse::<IpAddr>().is_ok() || speaker.starts_with('[') {
        return None;
    }
    (speaker, 0)
        .to_socket_addrs()
        .ok()?
        .map(|a| a.ip())
        .find(IpAddr::is_ipv4)
}

#[cfg(test)]
#[path = "lan_stream_tests.rs"]
mod tests;
