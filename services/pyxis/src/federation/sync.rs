//! One sync round per (peer, account) on one bidirectional QUIC stream (D46).
//!
//! 1. The initiator, which only dials members, sends `Hello` with its held summary.
//! 2. The responder checks that the authenticated peer is a current member. If not, it
//!    sends `Denied` with the signed membership records about that peer, so a removed
//!    core learns its removal, and nothing else.
//! 3. Each side sends the records above the other's summary, per author in seq order,
//!    then `End`. The receiver stores and fsyncs each batch, then projects it.
//!
//! No acknowledgement and no send cursor: the next round starts again from durable
//! summaries, so a lost answer or a restart mid-round only repeats work. A local
//! revocation cancels the round at once.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::engine::Engine;
use super::membership::DOMAIN as MEMBERSHIP;
use super::network::{self, direct_addrs, ROUND_TIMEOUT, SYNC_ALPN};
use super::records::{AccountKey, NodeId, Record};
use super::transport::{Dialer, Link, StreamEnd};
use super::wire;

const BATCH: usize = 64;
const STREAMS_PER_CONNECTION: usize = 8;
const HELLO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) fn forget(engine: &Engine, peer: NodeId, connection: &Connection) {
    let mut cached = engine.connections.lock().expect("connections poisoned");
    if cached
        .get(&peer)
        .is_some_and(|c| c.stable_id() == connection.stable_id())
    {
        cached.remove(&peer);
    }
    connection.close(0u32.into(), b"silent");
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "camelCase")]
enum Frame {
    Hello {
        account: AccountKey,
        held: BTreeMap<NodeId, u64>,
        addrs: Vec<SocketAddr>,
        /// The sender's signed membership records about itself, with their authors'
        /// admissions (D107): a core that admitted the sender again, then went, may be the
        /// only other holder of that admission.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        evidence: Vec<Record>,
    },
    Denied {
        evidence: Vec<Record>,
    },
    Record {
        record: Record,
    },
    End,
}

/// A registered live round (or media transfer); dropping it unregisters. Revocation cancels
/// its token.
pub(crate) struct Live<'a> {
    engine: &'a Engine,
    key: (NodeId, AccountKey),
    id: u64,
    pub(crate) token: CancellationToken,
}

impl<'a> Live<'a> {
    pub(crate) fn register(engine: &'a Engine, peer: NodeId, account: AccountKey) -> Self {
        let id = engine.live_ids.fetch_add(1, Ordering::Relaxed);
        let token = CancellationToken::new();
        engine
            .live
            .lock()
            .expect("live rounds poisoned")
            .entry((peer, account))
            .or_default()
            .push((id, token.clone()));
        Live {
            engine,
            key: (peer, account),
            id,
            token,
        }
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        let mut live = self.engine.live.lock().expect("live rounds poisoned");
        if let Some(tokens) = live.get_mut(&self.key) {
            tokens.retain(|(id, _)| *id != self.id);
            if tokens.is_empty() {
                live.remove(&self.key);
            }
        }
    }
}

pub(crate) fn authorized(engine: &Engine, account: &AccountKey, peer: &NodeId) -> bool {
    let me = engine.id();
    engine.read(|s| {
        s.binding(account)
            .is_some_and(|b| b.roster.is_member(&me) && b.roster.is_member(peer))
    })
}

fn hello(engine: &Engine, account: AccountKey) -> Frame {
    let me = engine.id();
    let (held, evidence) = engine.read(|s| {
        s.binding(&account)
            .map(|b| (b.log.held(), b.membership_evidence(&me)))
            .unwrap_or_default()
    });
    let addrs = engine.endpoint.get().map(direct_addrs).unwrap_or_default();
    Frame::Hello {
        account,
        held,
        addrs,
        evidence,
    }
}

/// Signed membership records of `account` from a peer, checked, at most 64.
fn checked_evidence(account: &AccountKey, records: Vec<Record>) -> Vec<Record> {
    records
        .into_iter()
        .filter(|r| r.domain == MEMBERSHIP && r.account == *account && r.check().is_ok())
        .take(64)
        .collect()
}

/// Peer hints stay in memory and reach disk with the next commit.
fn note_peer(
    engine: &Engine,
    account: &AccountKey,
    peer: NodeId,
    held: &BTreeMap<NodeId, u64>,
    addrs: Vec<SocketAddr>,
) {
    // A completed hello: the peer counts as reachable for a few intervals. Session
    // listings show it; nothing decides ownership from it (D69).
    if let Some(sessions) = engine.sessions.get() {
        let window = (engine.config.interval * 5).max(std::time::Duration::from_secs(2));
        sessions.note_contact(&peer.to_string(), crate::ambient::instant() + window);
    }
    engine.note_own_log(
        *account,
        peer,
        held.get(&engine.id()).copied().unwrap_or_default(),
    );
    engine.with_hints(|state| {
        if !addrs.is_empty() {
            state
                .addresses
                .insert(peer, addrs.into_iter().take(16).collect());
        }
        if let Some(binding) = state.binding_mut(account) {
            binding.peer_heads.insert(peer, held.clone());
        }
    });
}

pub(crate) async fn connection(engine: &Engine, peer: NodeId) -> Result<Connection, String> {
    let cached = engine
        .connections
        .lock()
        .expect("connections poisoned")
        .get(&peer)
        .filter(|c| c.close_reason().is_none())
        .cloned();
    if let Some(connection) = cached {
        return Ok(connection);
    }
    let connection = network::dial(engine, peer, SYNC_ALPN).await?;
    engine
        .connections
        .lock()
        .expect("connections poisoned")
        .insert(peer, connection.clone());
    Ok(connection)
}

pub(crate) async fn initiate<D: Dialer>(
    engine: &Arc<Engine>,
    dialer: &D,
    peer: NodeId,
    account: AccountKey,
) -> Result<(), String> {
    if !authorized(engine, &account, &peer) {
        return Ok(());
    }
    let link = dialer.member(engine, peer, SYNC_ALPN).await?;
    let live = Live::register(engine, peer, account);
    // A cached connection to a peer that restarted can look open until QUIC idles it
    // out. A silent Hello drops it, so the next round dials afresh.
    let opened = tokio::time::timeout(HELLO_TIMEOUT, async {
        let (mut send, mut recv) = link.open().await?;
        wire::send(&mut send, &hello(engine, account))
            .await
            .map_err(|e| e.to_string())?;
        let answer: Frame = wire::receive(&mut recv).await.map_err(|e| e.to_string())?;
        Ok::<_, String>((send, recv, answer))
    })
    .await;
    let (send, recv, answer) = match opened {
        Ok(Ok(opened)) => opened,
        failed => {
            link.silent(engine);
            return Err(match failed {
                Ok(Err(error)) => error,
                _ => "peer did not answer hello".into(),
            });
        }
    };
    match answer {
        Frame::Hello {
            account: answered,
            held,
            addrs,
            ..
        } if answered == account => {
            note_peer(engine, &account, peer, &held, addrs);
            exchange(engine, peer, account, held, send, recv, &live.token).await
        }
        Frame::Denied { evidence } => {
            let evidence = checked_evidence(&account, evidence);
            if evidence.is_empty() {
                return Ok(());
            }
            let worker = engine.clone();
            crate::ambient::blocking(move || worker.learn(&account, evidence))
                .await
                .map_err(|e| e.to_string())?
        }
        _ => Err("peer answered out of protocol".into()),
    }
}

/// Serve the streams of one incoming connection.
pub async fn serve(engine: Arc<Engine>, connection: Connection) {
    let peer = connection.remote_id();
    let streams = Arc::new(Semaphore::new(STREAMS_PER_CONNECTION));
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = connection.accept_bi() => accepted,
            Some(_) = tasks.join_next() => continue,
        };
        let Ok((send, recv)) = accepted else { break };
        if engine.paused() {
            // Paused: close the connection, so the peer sees this core as unreachable.
            connection.close(0u32.into(), b"paused");
            break;
        }
        let Ok(permit) = streams.clone().try_acquire_owned() else {
            continue;
        };
        let engine = engine.clone();
        tasks.spawn(async move {
            let _permit = permit;
            if let Ok(Err(error)) =
                tokio::time::timeout(ROUND_TIMEOUT, respond(&engine, peer, send, recv)).await
            {
                tracing::debug!(%peer, %error, "federation round ended");
            }
        });
    }
}

/// Answer one round on one stream from an authenticated peer.
pub(crate) async fn respond<S, R>(
    engine: &Arc<Engine>,
    peer: NodeId,
    mut send: S,
    mut recv: R,
) -> Result<(), String>
where
    S: AsyncWrite + StreamEnd + Unpin + Send,
    R: AsyncRead + Unpin + Send,
{
    let Frame::Hello {
        account,
        held,
        addrs,
        evidence,
    } = wire::receive(&mut recv).await.map_err(|e| e.to_string())?
    else {
        return Err("expected hello".into());
    };
    // A peer this core holds removed may have been admitted again by a member that is
    // gone: learn the admission it shows, signed by that member, before refusing (D107).
    let known = engine.read(|s| {
        s.binding(&account)
            .is_some_and(|b| b.roster.is_known(&peer))
    });
    if known && !evidence.is_empty() && !authorized(engine, &account, &peer) {
        let evidence = checked_evidence(&account, evidence);
        if !evidence.is_empty() {
            let worker = engine.clone();
            crate::ambient::blocking(move || worker.learn(&account, evidence))
                .await
                .map_err(|e| e.to_string())??;
        }
    }
    if !authorized(engine, &account, &peer) {
        // Only to a node that membership names: its own records, and the admissions of
        // their authors, so it can check a removal by a member it never met.
        let evidence: Vec<Record> = engine.read(|s| {
            let Some(binding) = s
                .binding(&account)
                .filter(|b| b.roster.is_member(&engine.id()))
            else {
                return Vec::new();
            };
            binding.membership_evidence(&peer)
        });
        wire::send(&mut send, &Frame::Denied { evidence })
            .await
            .map_err(|e| e.to_string())?;
        let _ = send.finish_stream();
        return Ok(());
    }
    let live = Live::register(engine, peer, account);
    note_peer(engine, &account, peer, &held, addrs);
    wire::send(&mut send, &hello(engine, account))
        .await
        .map_err(|e| e.to_string())?;
    exchange(engine, peer, account, held, send, recv, &live.token).await
}

async fn exchange<S, R>(
    engine: &Arc<Engine>,
    peer: NodeId,
    account: AccountKey,
    their_held: BTreeMap<NodeId, u64>,
    mut send: S,
    mut recv: R,
    revoked: &CancellationToken,
) -> Result<(), String>
where
    S: AsyncWrite + StreamEnd + Unpin + Send,
    R: AsyncRead + Unpin + Send,
{
    let push = async {
        let have = if engine.config.replay_all {
            BTreeMap::new()
        } else {
            their_held
        };
        let limit = engine.config.round_limit;
        let records = engine.read(|s| {
            s.binding(&account)
                .map(|b| b.log.above(&have, limit))
                .unwrap_or_default()
        });
        for record in records {
            if !engine.config.send_delay.is_zero() {
                tokio::time::sleep(engine.config.send_delay).await;
            }
            wire::send(&mut send, &Frame::Record { record })
                .await
                .map_err(|e| e.to_string())?;
        }
        wire::send(&mut send, &Frame::End)
            .await
            .map_err(|e| e.to_string())?;
        send.finish_stream()
    };
    let pull = async {
        let mut batch = Vec::new();
        loop {
            match wire::receive(&mut recv).await.map_err(|e| e.to_string())? {
                Frame::Record { record } => {
                    batch.push(record);
                    if batch.len() >= BATCH {
                        commit_batch(engine, peer, account, std::mem::take(&mut batch)).await?;
                    }
                }
                Frame::End => return commit_batch(engine, peer, account, batch).await,
                _ => return Err("peer sent a frame out of protocol".to_string()),
            }
        }
    };
    tokio::select! {
        () = revoked.cancelled() => Err("peer lost membership".into()),
        result = async { tokio::try_join!(push, pull) } => result.map(|_| ()),
    }
}

/// Store, then project. The sender must still be a member at commit time.
async fn commit_batch(
    engine: &Arc<Engine>,
    peer: NodeId,
    account: AccountKey,
    batch: Vec<Record>,
) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    if !authorized(engine, &account, &peer) {
        return Err("peer lost membership".into());
    }
    let worker = engine.clone();
    // Import and projection are one blocking task, which runs to its end even when this
    // round is dropped while it waits (its push failed, a revocation, the round timeout).
    // Split in two, a dropped round left stored records unprojected until a restart: every
    // later round finds them already held and projects nothing (D86).
    crate::ambient::blocking(move || {
        let imported = worker.import(&account, batch)?;
        if !imported.keys.is_empty() {
            worker.project(&account, &imported.keys);
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| e.to_string())?
}
