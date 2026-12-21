//! The seeded in-memory network: the campaign's adapter for `federation::transport`.
//!
//! A dial reaches a peer only when both ends are up and no partition cuts the pair. Each
//! opened stream runs the peer's real serving code (`sync::respond`, `pairing::answer_on`,
//! `media::channel::respond`) as a Tokio task inside that peer's ambient. Every frame (and,
//! after a media offer, every raw chunk) passes one fault plan per direction: cut (the
//! stream resets there), drop, duplicate, swap with the next unit, or corrupt one byte.
//! Before a unit is delivered the oracle's wire watch sees it, so a disclosure to a node
//! without the account's grant is caught on the wire, independent of the code under test.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use iroh::EndpointAddr;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

use crate::federation::engine::Engine;
use crate::federation::network::{PAIR_ALPN, SYNC_ALPN};
use crate::federation::records::NodeId;
use crate::federation::transport::{Dialer, Link, StreamEnd};

use super::ambient::SimAmbient;

/// Faults for one direction of one stream, by unit index.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DirFaults {
    pub cut_at: Option<usize>,
    pub drop: BTreeSet<usize>,
    pub dup: BTreeSet<usize>,
    pub swap: BTreeSet<usize>,
    pub corrupt: BTreeSet<usize>,
}

/// Faults for the next stream opened between two nodes (either direction of dial).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct StreamFaults {
    /// From the dialing core to the serving core.
    pub request: DirFaults,
    /// From the serving core back (a dropped reply is a cut here at 0).
    pub reply: DirFaults,
}

/// What the wire watch decides about one delivered unit: `Some(reason)` is a disclosure.
pub(super) type Watch =
    Arc<dyn Fn(&NodeId, &NodeId, &[u8], Option<&Engine>) -> Option<String> + Send + Sync>;

struct Peer {
    engine: Option<Arc<Engine>>,
    ambient: Arc<SimAmbient>,
}

#[derive(Default)]
pub(super) struct Counters {
    pub units: u64,
    pub cut: u64,
    pub dropped: u64,
    pub duplicated: u64,
    pub swapped: u64,
    pub corrupted: u64,
    pub refused_dials: u64,
}

struct NetState {
    peers: BTreeMap<NodeId, Peer>,
    cut: BTreeSet<(NodeId, NodeId)>,
    planned: BTreeMap<(NodeId, NodeId), VecDeque<StreamFaults>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    disclosures: Vec<String>,
    watch: Option<Watch>,
    counters: Counters,
}

#[derive(Clone)]
pub(super) struct Net(Arc<Mutex<NetState>>);

fn pair(a: NodeId, b: NodeId) -> (NodeId, NodeId) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

impl Net {
    pub(super) fn new() -> Net {
        Net(Arc::new(Mutex::new(NetState {
            peers: BTreeMap::new(),
            cut: BTreeSet::new(),
            planned: BTreeMap::new(),
            tasks: Vec::new(),
            disclosures: Vec::new(),
            watch: None,
            counters: Counters::default(),
        })))
    }

    fn with<R>(&self, f: impl FnOnce(&mut NetState) -> R) -> R {
        f(&mut self.0.lock().expect("net poisoned"))
    }

    pub(super) fn set_watch(&self, watch: Watch) {
        self.with(|s| s.watch = Some(watch));
    }

    pub(super) fn register(&self, node: NodeId, ambient: Arc<SimAmbient>) {
        self.with(|s| {
            s.peers.insert(
                node,
                Peer {
                    engine: None,
                    ambient,
                },
            )
        });
    }

    /// The core's engine while it is up; `None` while it is down or gone.
    pub(super) fn set_engine(&self, node: NodeId, engine: Option<Arc<Engine>>) {
        self.with(|s| {
            if let Some(peer) = s.peers.get_mut(&node) {
                peer.engine = engine;
            }
        });
    }

    pub(super) fn partition(&self, a: NodeId, b: NodeId, cut: bool) {
        self.with(|s| {
            if cut {
                s.cut.insert(pair(a, b));
            } else {
                s.cut.remove(&pair(a, b));
            }
        });
    }

    pub(super) fn heal_all(&self) {
        self.with(|s| s.cut.clear());
    }

    pub(super) fn is_cut(&self, a: NodeId, b: NodeId) -> bool {
        self.with(|s| s.cut.contains(&pair(a, b)))
    }

    /// Faults for the next stream `from` opens to `to`.
    pub(super) fn plan(&self, from: NodeId, to: NodeId, faults: StreamFaults) {
        self.with(|s| s.planned.entry((from, to)).or_default().push_back(faults));
    }

    pub(super) fn clear_plans(&self) {
        self.with(|s| s.planned.clear());
    }

    pub(super) fn take_disclosures(&self) -> Vec<String> {
        self.with(|s| std::mem::take(&mut s.disclosures))
    }

    pub(super) fn counters<R>(&self, f: impl FnOnce(&Counters) -> R) -> R {
        self.with(|s| f(&s.counters))
    }

    /// Wait for every serving task that a step started.
    pub(super) async fn settle(&self) {
        loop {
            let tasks = self.with(|s| std::mem::take(&mut s.tasks));
            if tasks.is_empty() {
                return;
            }
            for task in tasks {
                let _ = task.await;
            }
        }
    }

    fn reachable(&self, from: NodeId, to: NodeId) -> Option<(Arc<Engine>, Arc<SimAmbient>)> {
        self.with(|s| {
            let up = |n: &NodeId| {
                s.peers
                    .get(n)
                    .filter(|p| !p.ambient.dead())
                    .and_then(|p| p.engine.clone().map(|e| (e, p.ambient.clone())))
            };
            if s.cut.contains(&pair(from, to)) || up(&from).is_none() {
                s.counters.refused_dials += 1;
                return None;
            }
            let found = up(&to);
            if found.is_none() {
                s.counters.refused_dials += 1;
            }
            found
        })
    }

    fn ambient(&self, node: &NodeId) -> Option<Arc<SimAmbient>> {
        self.with(|s| s.peers.get(node).map(|p| p.ambient.clone()))
    }
}

/// One core's dialer onto the simulated network.
pub(super) struct SimDialer {
    pub net: Net,
    pub me: NodeId,
}

pub(super) struct SimLink {
    net: Net,
    from: NodeId,
    to: NodeId,
    alpn: &'static [u8],
}

impl Dialer for SimDialer {
    type Link = SimLink;

    async fn member(
        &self,
        _engine: &Arc<Engine>,
        peer: NodeId,
        alpn: &'static [u8],
    ) -> Result<SimLink, String> {
        self.net
            .reachable(self.me, peer)
            .ok_or_else(|| "unreachable".to_string())?;
        Ok(SimLink {
            net: self.net.clone(),
            from: self.me,
            to: peer,
            alpn,
        })
    }

    async fn address(
        &self,
        engine: &Arc<Engine>,
        target: EndpointAddr,
        alpn: &'static [u8],
    ) -> Result<SimLink, String> {
        self.member(engine, target.id, alpn).await
    }

    fn own(&self, _engine: &Engine) -> Option<(EndpointAddr, Vec<SocketAddr>)> {
        Some((EndpointAddr::new(self.me), Vec::new()))
    }
}

impl Link for SimLink {
    type Send = SimSend;
    type Recv = SimRecv;
    fn open(&self) -> impl std::future::Future<Output = Result<(SimSend, SimRecv), String>> + Send {
        std::future::ready(self.open_sync())
    }
    fn silent(&self, _engine: &Engine) {}
}

impl SimLink {
    fn open_sync(&self) -> Result<(SimSend, SimRecv), String> {
        let (server, server_ambient) = self
            .net
            .reachable(self.from, self.to)
            .ok_or_else(|| "unreachable".to_string())?;
        let client_ambient = self.net.ambient(&self.from).ok_or("unknown node")?;
        let faults = self.net.with(|s| {
            s.planned
                .get_mut(&(self.from, self.to))
                .and_then(VecDeque::pop_front)
                .unwrap_or_default()
        });
        let (up_tx, up_rx) = mpsc::unbounded_channel();
        let (down_tx, down_rx) = mpsc::unbounded_channel();
        let media = self.alpn != SYNC_ALPN && self.alpn != PAIR_ALPN;
        let client_send = SimSend::new(
            self.net.clone(),
            (self.from, self.to),
            client_ambient,
            up_tx,
            faults.request,
            None,
        );
        let server_send = SimSend::new(
            self.net.clone(),
            (self.to, self.from),
            server_ambient.clone(),
            down_tx,
            faults.reply,
            media.then_some(1),
        );
        let (peer, alpn) = (self.from, self.alpn);
        let server_dialer = SimDialer {
            net: self.net.clone(),
            me: self.to,
        };
        let serving = crate::ambient::scope(server_ambient, async move {
            let recv = SimRecv::new(up_rx);
            if alpn == SYNC_ALPN {
                let _ = crate::federation::sync::respond(&server, peer, server_send, recv).await;
            } else if alpn == PAIR_ALPN {
                crate::federation::pairing::answer_on(&server, peer, server_send, recv).await;
            } else {
                let _ = crate::federation::media::channel::respond(
                    &server,
                    &server_dialer,
                    peer,
                    server_send,
                    recv,
                )
                .await;
            }
        });
        let task = tokio::spawn(serving);
        self.net.with(|s| s.tasks.push(task));
        Ok((client_send, SimRecv::new(down_rx)))
    }
}

enum Chunk {
    Bytes(Vec<u8>),
    End,
    Reset,
}

pub(super) struct SimSend {
    net: Net,
    route: (NodeId, NodeId),
    ambient: Arc<SimAmbient>,
    tx: mpsc::UnboundedSender<Chunk>,
    faults: DirFaults,
    /// Units framed by length before raw chunks start (a media offer, then bytes).
    raw_after: Option<usize>,
    pending: Vec<u8>,
    units: usize,
    held: Option<Vec<u8>>,
    broken: bool,
}

impl SimSend {
    fn new(
        net: Net,
        route: (NodeId, NodeId),
        ambient: Arc<SimAmbient>,
        tx: mpsc::UnboundedSender<Chunk>,
        faults: DirFaults,
        raw_after: Option<usize>,
    ) -> SimSend {
        SimSend {
            net,
            route,
            ambient,
            tx,
            faults,
            raw_after,
            pending: Vec::new(),
            units: 0,
            held: None,
            broken: false,
        }
    }

    fn framed(&self) -> bool {
        self.raw_after.is_none_or(|n| self.units < n)
    }

    fn drain(&mut self) {
        loop {
            if self.broken {
                self.pending.clear();
                return;
            }
            if self.framed() {
                if self.pending.len() < 4 {
                    return;
                }
                let length = u32::from_be_bytes(self.pending[..4].try_into().expect("4")) as usize;
                if self.pending.len() < 4 + length {
                    return;
                }
                let unit: Vec<u8> = self.pending.drain(..4 + length).collect();
                self.deliver(unit);
            } else {
                if self.pending.is_empty() {
                    return;
                }
                let unit = std::mem::take(&mut self.pending);
                self.deliver(unit);
            }
        }
    }

    fn send(&mut self, unit: Vec<u8>) {
        let (from, to) = self.route;
        let (found, sender) = self.net.with(|s| {
            s.counters.units += 1;
            (
                s.watch.clone(),
                s.peers.get(&from).and_then(|p| p.engine.clone()),
            )
        });
        if let Some(reason) = found.and_then(|watch| watch(&from, &to, &unit, sender.as_deref())) {
            self.net.with(|s| s.disclosures.push(reason));
        }
        let _ = self.tx.send(Chunk::Bytes(unit));
    }

    fn break_stream(&mut self) {
        self.broken = true;
        let _ = self.tx.send(Chunk::Reset);
    }

    fn deliver(&mut self, mut unit: Vec<u8>) {
        let index = self.units;
        self.units += 1;
        if self.ambient.dead() {
            return self.break_stream();
        }
        if self.faults.cut_at == Some(index) {
            self.net.with(|s| s.counters.cut += 1);
            return self.break_stream();
        }
        if self.faults.drop.contains(&index) {
            self.net.with(|s| s.counters.dropped += 1);
            return;
        }
        if self.faults.corrupt.contains(&index) && !unit.is_empty() {
            let at = if self.framed() || unit.len() <= 4 {
                unit.len() / 2
            } else {
                4 + (unit.len() - 4) / 2
            };
            unit[at] ^= 0x5a;
            self.net.with(|s| s.counters.corrupted += 1);
        }
        if self.faults.swap.contains(&index) && self.held.is_none() {
            self.net.with(|s| s.counters.swapped += 1);
            self.held = Some(unit);
            return;
        }
        let dup = self.faults.dup.contains(&index);
        if dup {
            self.net.with(|s| s.counters.duplicated += 1);
            self.send(unit.clone());
        }
        self.send(unit);
        if let Some(held) = self.held.take() {
            self.send(held);
        }
    }
}

impl AsyncWrite for SimSend {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.broken {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.pending.extend_from_slice(buf);
        self.drain();
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(self.finish_stream().map_err(io::Error::other))
    }
}

impl StreamEnd for SimSend {
    fn finish_stream(&mut self) -> Result<(), String> {
        if self.broken {
            return Err("stream reset".into());
        }
        if !self.framed() && !self.pending.is_empty() {
            let unit = std::mem::take(&mut self.pending);
            self.deliver(unit);
        }
        if let Some(held) = self.held.take() {
            self.send(held);
        }
        if !self.broken {
            let _ = self.tx.send(Chunk::End);
        }
        Ok(())
    }

    fn reset_stream(&mut self) {
        self.break_stream();
    }
}

pub(super) struct SimRecv {
    rx: mpsc::UnboundedReceiver<Chunk>,
    buf: Vec<u8>,
    pos: usize,
    ended: bool,
}

impl SimRecv {
    fn new(rx: mpsc::UnboundedReceiver<Chunk>) -> SimRecv {
        SimRecv {
            rx,
            buf: Vec::new(),
            pos: 0,
            ended: false,
        }
    }
}

impl AsyncRead for SimRecv {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            if self.pos < self.buf.len() {
                let n = out.remaining().min(self.buf.len() - self.pos);
                let start = self.pos;
                out.put_slice(&self.buf[start..start + n]);
                self.pos += n;
                return Poll::Ready(Ok(()));
            }
            if self.ended {
                return Poll::Ready(Ok(()));
            }
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(Chunk::Bytes(bytes))) => {
                    self.buf = bytes;
                    self.pos = 0;
                }
                Poll::Ready(Some(Chunk::End)) => self.ended = true,
                Poll::Ready(Some(Chunk::Reset)) | Poll::Ready(None) => {
                    return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()))
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
