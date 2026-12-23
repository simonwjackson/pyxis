//! The LAN stream: `/stream/:trackId` on the address in `PYXIS_LAN_BASE_URL`, which
//! speakers on the LAN (Sonos) pull from.
//!
//! It is optional (D149). When the address is not on this host yet (DHCP gave the host
//! another address, or has not answered yet) or the port is taken, the core serves without
//! it and binds when it can. Until then output plays fail with the reason, and output
//! topologies carry it in `streamUnavailable`.

use std::future::IntoFuture;

use reqwest::Url;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::optional_listener::{bind_with_retry, Backoff, ListenerStatus};

#[derive(Clone, Debug)]
pub struct LanStream {
    url: Option<Url>,
    status: ListenerStatus,
}

impl LanStream {
    /// Accept only an absolute `http` URL with a host and no path, query or fragment: the
    /// core appends `/stream/:trackId` itself. Anything else turns the LAN stream off.
    pub fn from_base_url(base_url: Option<String>) -> Self {
        let url = base_url.and_then(|value| match Url::parse(&value) {
            Ok(url)
                if url.scheme() == "http"
                    && url.host_str().is_some()
                    && url.port_or_known_default().is_some()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none() =>
            {
                Some(url)
            }
            _ => {
                tracing::warn!(
                    value,
                    "PYXIS_LAN_BASE_URL is not an absolute LAN HTTP URL; outputs cannot play"
                );
                None
            }
        });
        LanStream {
            url,
            status: ListenerStatus::new("LAN stream"),
        }
    }

    /// The base URL speakers pull from, when configured.
    pub fn url(&self) -> Option<&Url> {
        self.url.as_ref()
    }

    pub fn status(&self) -> &ListenerStatus {
        &self.status
    }

    /// The `host:port` the stream binds, from the base URL.
    pub fn bind_address(&self) -> Option<String> {
        let url = self.url.as_ref()?;
        Some(format!(
            "{}:{}",
            url.host_str()?,
            url.port_or_known_default()?
        ))
    }

    /// Serve `router` on the base URL's address until `stop`, binding with backoff.
    /// Returns at once when no base URL is configured. Never fails: a lost listener binds
    /// again.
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
