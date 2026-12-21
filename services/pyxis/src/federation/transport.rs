//! The seam between the peer protocols (sync, pairing, media) and the network.
//!
//! A protocol dials through a [`Dialer`], opens a bidirectional stream on the [`Link`] it
//! gets, and speaks over any `AsyncRead`/`AsyncWrite` pair. The serving ends
//! (`sync::respond`, `pairing::answer_on`, `media::channel::respond`) take the
//! authenticated peer id and the two stream halves. So the same protocol code runs over
//! iroh in production ([`Iroh`]) and over the seeded in-memory network of the federation
//! fault campaign. Connection caching and the "forget a silent peer" rule belong to the
//! adapter, never to the protocol.

use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;

use iroh::endpoint::{Connection, SendStream};
use iroh::EndpointAddr;
use tokio::io::{AsyncRead, AsyncWrite};

use super::engine::Engine;
use super::records::NodeId;

/// How the sending half of a stream ends.
pub(crate) trait StreamEnd {
    /// No more bytes: the peer reads the end of the stream.
    fn finish_stream(&mut self) -> Result<(), String>;
    /// Abandon the stream: the peer reads an error, not an end.
    fn reset_stream(&mut self);
}

impl StreamEnd for SendStream {
    fn finish_stream(&mut self) -> Result<(), String> {
        self.finish().map_err(|e| e.to_string())
    }
    fn reset_stream(&mut self) {
        let _ = self.reset(0u32.into());
    }
}

/// One connection to one peer, on one ALPN.
pub(crate) trait Link: Send + Sync {
    type Send: AsyncWrite + StreamEnd + Unpin + Send + 'static;
    type Recv: AsyncRead + Unpin + Send + 'static;
    fn open(&self) -> impl Future<Output = Result<(Self::Send, Self::Recv), String>> + Send;
    /// The peer did not answer on this link: forget it, so the next dial starts afresh.
    fn silent(&self, engine: &Engine);
    /// The exchange on this link is over (a pairing request and its answer).
    fn done(&self) {}
}

/// Where connections come from.
pub(crate) trait Dialer: Send + Sync + 'static {
    type Link: Link;
    /// A member of some binding, through the addresses this core holds for it.
    fn member(
        &self,
        engine: &Arc<Engine>,
        peer: NodeId,
        alpn: &'static [u8],
    ) -> impl Future<Output = Result<Self::Link, String>> + Send;
    /// A node at a ticket's address (pairing).
    fn address(
        &self,
        engine: &Arc<Engine>,
        target: EndpointAddr,
        alpn: &'static [u8],
    ) -> impl Future<Output = Result<Self::Link, String>> + Send;
    /// This core's dialable address for a ticket, with its direct addresses.
    fn own(&self, engine: &Engine) -> Option<(EndpointAddr, Vec<SocketAddr>)>;
}

/// The production network: the engine's iroh endpoint.
pub(crate) struct Iroh;

pub(crate) struct IrohLink {
    connection: Connection,
    peer: NodeId,
    alpn: &'static [u8],
}

impl Link for IrohLink {
    type Send = SendStream;
    type Recv = iroh::endpoint::RecvStream;

    async fn open(&self) -> Result<(SendStream, iroh::endpoint::RecvStream), String> {
        self.connection.open_bi().await.map_err(|e| e.to_string())
    }

    fn silent(&self, engine: &Engine) {
        if self.alpn == super::network::SYNC_ALPN {
            super::sync::forget(engine, self.peer, &self.connection);
        } else if self.alpn == super::media::channel::MEDIA_ALPN {
            if let Some(mirror) = engine.mirror() {
                mirror.forget_connection(&self.peer, &self.connection);
            }
        }
    }

    fn done(&self) {
        if self.alpn == super::network::PAIR_ALPN {
            self.connection.close(0u32.into(), b"done");
        }
    }
}

impl Dialer for Iroh {
    type Link = IrohLink;

    async fn member(
        &self,
        engine: &Arc<Engine>,
        peer: NodeId,
        alpn: &'static [u8],
    ) -> Result<IrohLink, String> {
        let connection = if alpn == super::media::channel::MEDIA_ALPN {
            super::media::fetch::connection(engine, peer).await?
        } else {
            super::sync::connection(engine, peer).await?
        };
        Ok(IrohLink {
            connection,
            peer,
            alpn,
        })
    }

    async fn address(
        &self,
        engine: &Arc<Engine>,
        target: EndpointAddr,
        alpn: &'static [u8],
    ) -> Result<IrohLink, String> {
        let endpoint = engine
            .endpoint
            .get()
            .ok_or("the federation network is still starting")?;
        let peer = target.id;
        let connection = super::network::connect(endpoint, target, alpn).await?;
        Ok(IrohLink {
            connection,
            peer,
            alpn,
        })
    }

    fn own(&self, engine: &Engine) -> Option<(EndpointAddr, Vec<SocketAddr>)> {
        let endpoint = engine.endpoint.get()?;
        Some((
            super::network::own_addr(endpoint),
            super::network::direct_addrs(endpoint),
        ))
    }
}
