//! The iroh endpoint and the background loop (D52).
//!
//! The endpoint binds in the background. Every tick the loop exports local writes,
//! polls outgoing joins and starts one bounded sync round per (member, account) that has
//! none in flight. Incoming connections are served per ALPN. All work is bounded: at most
//! [`MAX_ROUNDS`] rounds, [`MAX_PAIRING`] pairing exchanges and [`MAX_INCOMING`]
//! connections at once, each with a timeout.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::{presets, Connection};
use iroh::{Endpoint, EndpointAddr, RelayMode};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::config::Relay;
use super::engine::Engine;
use super::records::{AccountKey, NodeId};

/// Version 2: summaries name logs per lane (D120). A core of an earlier build does not
/// speak it, so the two never misread each other's summaries.
pub const SYNC_ALPN: &[u8] = b"pyxis/federation/sync/2";
pub const PAIR_ALPN: &[u8] = b"pyxis/federation/pair/1";
const MAX_ROUNDS: usize = 16;
const MAX_PAIRING: usize = 16;
const MAX_INCOMING: usize = 64;
pub const ROUND_TIMEOUT: Duration = Duration::from_secs(120);
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(20);
pub const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

async fn bind(engine: &Engine) -> Result<Endpoint, String> {
    let builder = match engine.config.relay {
        Relay::N0 => Endpoint::builder(presets::N0),
        Relay::Disabled => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
    };
    builder
        .secret_key(engine.node.secret())
        .alpns(vec![
            SYNC_ALPN.to_vec(),
            PAIR_ALPN.to_vec(),
            super::media::channel::MEDIA_ALPN.to_vec(),
        ])
        .bind_addr(engine.config.bind)
        .map_err(|e| format!("federation bind address: {e}"))?
        .bind()
        .await
        .map_err(|e| format!("federation endpoint: {e}"))
}

/// This core's dialable address: id, direct addresses and, with N0, its relay.
pub fn own_addr(endpoint: &Endpoint) -> EndpointAddr {
    let mut addr = endpoint.addr();
    if addr.ip_addrs().next().is_none() {
        addr = addr.with_addrs(
            endpoint
                .bound_sockets()
                .into_iter()
                .filter(|s| !s.ip().is_unspecified())
                .map(iroh::TransportAddr::Ip),
        );
    }
    addr
}

pub fn direct_addrs(endpoint: &Endpoint) -> Vec<SocketAddr> {
    own_addr(endpoint).ip_addrs().copied().collect()
}

/// Dial a member: its stored direct addresses plus whatever discovery knows.
pub async fn dial(engine: &Engine, peer: NodeId, alpn: &[u8]) -> Result<Connection, String> {
    let endpoint = engine
        .endpoint
        .get()
        .ok_or("federation endpoint not bound")?;
    let addrs: BTreeSet<SocketAddr> = engine.read(|s| {
        let admitted = s
            .bindings
            .iter()
            .flat_map(|b| b.roster.members())
            .filter(|m| m.id == peer)
            .flat_map(|m| m.addrs);
        s.addresses
            .get(&peer)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .chain(admitted)
            .collect()
    });
    let target = EndpointAddr::new(peer).with_addrs(addrs.into_iter().map(iroh::TransportAddr::Ip));
    connect(endpoint, target, alpn).await
}

/// Every outgoing connection goes through here, so no dial can hold a round or a join
/// poll longer than [`DIAL_TIMEOUT`] when the peer is down. A dial that times out closes
/// every connection to that peer, so iroh forgets a path to a process that is gone (see
/// `links`): the next dial then reaches a restarted peer.
pub async fn connect(
    endpoint: &Endpoint,
    target: EndpointAddr,
    alpn: &[u8],
) -> Result<Connection, String> {
    let peer = target.id;
    match tokio::time::timeout(DIAL_TIMEOUT, endpoint.connect(target, alpn)).await {
        Ok(Ok(connection)) => {
            super::links::track(endpoint.id(), &connection);
            Ok(connection)
        }
        Ok(Err(error)) => Err(format!("dial: {error}")),
        Err(_) => {
            let closed = super::links::close_all(endpoint.id(), peer, b"redial");
            tracing::debug!(%peer, closed, "dial timed out; closed this peer's connections");
            Err("dial timed out".to_string())
        }
    }
}

pub async fn run(engine: Arc<Engine>, stop: CancellationToken) {
    // Its own task, started first: a control socket that fails to bind must not end the
    // sync loop, and `status` answers while the endpoint waits for its address.
    let control = tokio::spawn(super::control::serve(engine.clone(), stop.clone()));
    // Optional (D149): a port in use or an address not yet configured is retried.
    let Some(endpoint) = crate::optional_listener::bind_with_retry(
        &engine.endpoint_status,
        crate::optional_listener::Backoff::DEFAULT,
        &stop,
        || bind(&engine),
        |endpoint| format!("{:?}", own_addr(endpoint)),
    )
    .await
    else {
        control.abort();
        return;
    };
    let _ = engine.endpoint.set(endpoint.clone());
    // The media mirror passes run on their own task, so a slow transfer never delays a
    // sync round (M20).
    let mirror = tokio::spawn(super::media::transfer::run(engine.clone(), stop.clone()));
    // Exports and rounds tick on their own task: an export can take longer than a dial
    // waits (a large library's first export), and this loop must keep accepting (D93).
    let ticker = tokio::spawn(tick_loop(engine.clone(), stop.clone()));
    let incoming = Arc::new(Semaphore::new(MAX_INCOMING));
    let pairing = Arc::new(Semaphore::new(MAX_PAIRING));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            Some(_) = tasks.join_next() => {}
            accepted = endpoint.accept() => {
                let Some(incoming_connection) = accepted else { break };
                let Ok(permit) = incoming.clone().try_acquire_owned() else { continue };
                let engine = engine.clone();
                let pairing = pairing.clone();
                tasks.spawn(async move {
                    let _permit = permit;
                    let Ok(connection) = incoming_connection.await else { return };
                    if engine.paused() && connection.alpn() != PAIR_ALPN {
                        return connection.close(0u32.into(), b"paused");
                    }
                    super::links::track(engine.id(), &connection);
                    if connection.alpn() == PAIR_ALPN {
                        let Ok(_slot) = pairing.try_acquire_owned() else { return };
                        let _ = tokio::time::timeout(PAIR_TIMEOUT, super::pairing::serve(&engine, connection)).await;
                    } else if connection.alpn() == super::media::channel::MEDIA_ALPN {
                        super::media::channel::serve(engine, connection).await;
                    } else {
                        super::sync::serve(engine, connection).await;
                    }
                });
            }
        }
    }
    control.abort();
    mirror.abort();
    ticker.abort();
    endpoint.close().await;
}

/// Every interval, or when woken: export local writes, poll joins and start rounds.
async fn tick_loop(engine: Arc<Engine>, stop: CancellationToken) {
    let mut tick = tokio::time::interval(engine.config.interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut busy: BTreeSet<(NodeId, AccountKey)> = BTreeSet::new();
    let mut rounds: JoinSet<(NodeId, AccountKey)> = JoinSet::new();
    let mut joins: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            () = stop.cancelled() => break,
            Some(done) = rounds.join_next() => { if let Ok(key) = done { busy.remove(&key); } }
            Some(_) = joins.join_next() => {}
            _ = tick.tick() => {
                tick_once(&engine, &mut busy, &mut rounds, &mut joins).await;
            }
            () = engine.wake.notified() => {
                tick_once(&engine, &mut busy, &mut rounds, &mut joins).await;
            }
        }
    }
}

async fn tick_once(
    engine: &Arc<Engine>,
    busy: &mut BTreeSet<(NodeId, AccountKey)>,
    rounds: &mut JoinSet<(NodeId, AccountKey)>,
    joins: &mut JoinSet<()>,
) {
    let active = engine.active();
    for (account, _) in &active {
        let worker = engine.clone();
        let account = *account;
        let exported = crate::ambient::blocking(move || worker.export(&account)).await;
        if let Ok(Err(error)) = exported {
            tracing::warn!(%error, "federation export failed");
        }
    }
    if joins.is_empty() {
        let worker = engine.clone();
        joins.spawn(
            async move { super::pairing::poll_joins(&worker, &super::transport::Iroh).await },
        );
    }
    if engine.paused() {
        return;
    }
    let me = engine.id();
    for (account, _) in active {
        let members = engine.read(|s| {
            s.binding(&account)
                .map(|b| b.roster.members())
                .unwrap_or_default()
        });
        for member in members.into_iter().filter(|m| m.id != me) {
            let key = (member.id, account);
            if rounds.len() >= MAX_ROUNDS || !busy.insert(key) {
                continue;
            }
            let worker = engine.clone();
            rounds.spawn(async move {
                let _ = tokio::time::timeout(
                    ROUND_TIMEOUT,
                    super::sync::initiate(&worker, &super::transport::Iroh, member.id, account),
                )
                .await;
                key
            });
        }
    }
}
