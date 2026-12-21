//! The media byte channel (D73): ALPN `pyxis/federation/media/1`, beside the record sync.
//!
//! One bidirectional stream per request:
//! 1. The receiver sends `Request { account, key, offset }` for a manifest key.
//! 2. The holder checks, for this request, that the authenticated peer is a current member
//!    of that account in its own view, that the key is a current offer, and that it holds
//!    a ready file for exactly that digest. Otherwise it answers `Refused` and sends no
//!    byte.
//! 3. It answers `Offer { proof, offset, length }`, where `proof` is the origin's signed
//!    manifest record, unchanged (D71), then the raw bytes from `offset` to the end.
//!
//! Revocation: every request checks membership again, so a removed peer gets nothing on
//! an existing connection or a fresh one, and a transfer in flight is registered as a live
//! round, which a removal cancels at once. Every wait is bounded.

use std::time::Duration;

use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::db::store::AccountId;
use crate::federation::engine::Engine;
use crate::federation::records::{AccountKey, NodeId, Record};
use crate::federation::sync::{authorized, Live};
use crate::federation::transport::StreamEnd;
use crate::federation::wire;
use crate::media::{HeldFile, MediaFileStatus, Provenance};

use super::own_offer;
use super::plan::Offer;

pub const MEDIA_ALPN: &[u8] = b"pyxis/federation/media/1";
pub const CHUNK: usize = 64 * 1024;
const STREAMS_PER_CONNECTION: usize = 4;
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(10);
/// A whole served transfer; a slower one is cut and resumed later.
const SERVE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "camelCase")]
pub enum Frame {
    Request {
        account: AccountKey,
        key: String,
        offset: u64,
    },
    Offer {
        proof: Record,
        offset: u64,
        length: u64,
    },
    Refused {
        reason: String,
    },
    /// A member asks this core to keep these versions (`<origin>/<version>`) before it
    /// retires (D114). Answered by `Pulled` or `Refused`.
    Pull {
        account: AccountKey,
        versions: Vec<String>,
    },
    Pulled {
        pinned: usize,
    },
}

/// Serve the media streams of one incoming connection.
pub async fn serve(engine: std::sync::Arc<Engine>, connection: Connection) {
    let peer = connection.remote_id();
    let streams = std::sync::Arc::new(tokio::sync::Semaphore::new(STREAMS_PER_CONNECTION));
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        let accepted = tokio::select! {
            accepted = connection.accept_bi() => accepted,
            Some(_) = tasks.join_next() => continue,
        };
        let Ok((send, recv)) = accepted else { break };
        let Ok(permit) = streams.clone().try_acquire_owned() else {
            continue;
        };
        let engine = engine.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let served = tokio::time::timeout(
                SERVE_TIMEOUT,
                respond(
                    &engine,
                    &crate::federation::transport::Iroh,
                    peer,
                    send,
                    recv,
                ),
            );
            if let Ok(Err(error)) = served.await {
                tracing::debug!(%peer, %error, "media request ended");
            }
        });
    }
}

/// The file this core holds for an offer, and the proof it serves with it.
fn held_for(engine: &Engine, local: &AccountId, offer: &Offer) -> Option<(HeldFile, Record)> {
    let files = engine.mirror()?.media.held_files(local).ok()?;
    let me = engine.id();
    let digest = &offer.manifest.digest;
    files.into_iter().find_map(|file| {
        if file.status != MediaFileStatus::Ready || file.checksum != *digest {
            return None;
        }
        if offer.origin == me && file.provenance.is_original() {
            return (own_offer(&file) && file.id == offer.manifest.version)
                .then(|| (file, offer.proof.clone()));
        }
        let Provenance::Mirror { origin } = &file.provenance else {
            return None;
        };
        if *origin != offer.origin.to_string()
            || file.mirror_version.as_deref() != Some(offer.manifest.version.as_str())
        {
            return None;
        }
        // The stored proof, unchanged. It must still be the origin's current record.
        let proof: Record = serde_json::from_str(file.mirror_proof.as_deref()?).ok()?;
        (proof == offer.proof).then_some((file, proof))
    })
}

/// Why this core will not serve a request, or what it serves.
fn decide(
    evidence: &crate::federation::sync::confirmation::Evidence,
    engine: &Engine,
    peer: &NodeId,
    account: &AccountKey,
    key: &str,
    offset: u64,
) -> Result<(HeldFile, Record), &'static str> {
    if !authorized(engine, account, peer) {
        return Err("notMember");
    }
    // A core that opted out of serving (D110) answers no member.
    if engine
        .mirror()
        .is_some_and(|m| !m.capabilities.serves_media)
    {
        return Err("notServing");
    }
    let local = engine
        .read(|s| s.binding(account).map(|b| b.local.clone()))
        .ok_or("unknownAccount")?;
    let (mut plan, _) = engine.media_plan(account);
    evidence.select(engine, account, &mut plan);
    let offer = plan
        .current
        .values()
        .find(|o| o.key == key)
        .ok_or("notCurrent")?;
    let (file, proof) = held_for(engine, &AccountId::new(local), offer).ok_or("notHeld")?;
    if offset > file.bytes {
        return Err("offset");
    }
    Ok((file, proof))
}

/// Answer one byte request on one stream from an authenticated peer.
pub(crate) async fn respond<S, R>(
    engine: &std::sync::Arc<Engine>,
    dialer: &impl crate::federation::transport::Dialer,
    peer: NodeId,
    mut send: S,
    mut recv: R,
) -> Result<(), String>
where
    S: AsyncWrite + StreamEnd + Unpin + Send,
    R: AsyncRead + Unpin + Send,
{
    let request = tokio::time::timeout(FRAME_TIMEOUT, wire::receive(&mut recv))
        .await
        .map_err(|_| "no request".to_string())?
        .map_err(|e| e.to_string())?;
    let (account, key, offset) = match request {
        Frame::Request {
            account,
            key,
            offset,
        } => (account, key, offset),
        Frame::Pull { account, versions } => {
            let worker = engine.clone();
            let answer = crate::ambient::blocking(move || {
                worker.media_accept_pull(&peer, &account, &versions)
            })
            .await
            .map_err(|e| e.to_string())?;
            let frame = match answer {
                Ok(pinned) => Frame::Pulled { pinned },
                Err(reason) => Frame::Refused {
                    reason: reason.into(),
                },
            };
            wire::send(&mut send, &frame)
                .await
                .map_err(|e| e.to_string())?;
            let _ = send.finish_stream();
            return Ok(());
        }
        _ => return Err("expected a request".into()),
    };
    let mirror = engine.mirror().ok_or("no media mirror")?.clone();
    let worker = engine.clone();
    if !authorized(engine, &account, &peer) {
        return Err("not a member".into());
    }
    let evidence = crate::federation::sync::confirmation::placement(engine, dialer, account).await;
    let decided = {
        let key = key.clone();
        crate::ambient::blocking(move || decide(&evidence, &worker, &peer, &account, &key, offset))
            .await
            .map_err(|e| e.to_string())?
    };
    let (file, proof) = match decided {
        Ok(found) => found,
        Err(reason) => {
            mirror.note_refused(reason);
            wire::send(
                &mut send,
                &Frame::Refused {
                    reason: reason.into(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
            let _ = send.finish_stream();
            return Ok(());
        }
    };
    let live = Live::register(engine, peer, account);
    let length = file.bytes;
    wire::send(
        &mut send,
        &Frame::Offer {
            proof,
            offset,
            length,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let delay = engine.config.media.send_delay;
    let copy = async {
        let mut source = tokio::fs::File::open(&file.absolute_path)
            .await
            .map_err(|e| e.to_string())?;
        source
            .seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| e.to_string())?;
        let mut left = length - offset;
        let mut buffer = vec![0u8; CHUNK];
        while left > 0 {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let want = (left as usize).min(CHUNK);
            let read = source
                .read(&mut buffer[..want])
                .await
                .map_err(|e| e.to_string())?;
            if read == 0 {
                return Err("the file is shorter than its row".to_string());
            }
            send.write_all(&buffer[..read])
                .await
                .map_err(|e| e.to_string())?;
            mirror.note_served(read as u64);
            left -= read as u64;
        }
        send.finish_stream()
    };
    tokio::select! {
        () = live.token.cancelled() => {
            mirror.note_refused("revokedMidTransfer");
            send.reset_stream();
            Err("peer lost membership".into())
        }
        result = copy => result,
    }
}
