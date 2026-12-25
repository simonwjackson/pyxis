//! One request on the byte channel, from the receiving side (D73, D74).
//!
//! The partial file of a version is named by its signed digest, so a resumed transfer
//! continues the same bytes whichever member serves them. A partial never grows past the
//! manifest's length: a holder that sends more is corrupt, and the partial is discarded.
//! A stream that ends early leaves the partial for the next pass. Whether the bytes are
//! the origin's is decided only by the digest check after the last byte (`transfer.rs`).

use std::path::Path;

use iroh::endpoint::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::federation::engine::Engine;
use crate::federation::records::{AccountKey, NodeId};
use crate::federation::sync::Live;
use crate::federation::transport::{Dialer, Link, StreamEnd};
use crate::federation::wire;

use super::channel::{Frame, CHUNK, FRAME_TIMEOUT, MEDIA_ALPN};
use super::plan::Offer;
use super::space::{out_of_space, Admission};

/// How one request ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// Every byte of the manifest's length is in the partial; `got` arrived now.
    Complete { got: u64, source: Option<NodeId> },
    /// Some bytes arrived; the budget ended or the stream stopped early.
    Paused { got: u64 },
    /// The holder refused; nothing was written.
    Refused(String),
    /// The holder broke the protocol or sent a proof or length that is not the origin's.
    /// The partial is discarded and this holder is not asked again for this version.
    Rejected(&'static str),
    /// The filesystem or the quota filled during the write (D111). The partial is discarded:
    /// never a torn file.
    NoSpace,
}

/// Why an offer frame does not vouch for the version we asked for (pure).
pub fn judge(expected: &Offer, frame: &Frame, asked: u64) -> Result<(), &'static str> {
    let Frame::Offer {
        proof,
        offset,
        length,
    } = frame
    else {
        return Err("notAnOffer");
    };
    if proof.check().is_err() {
        return Err("proofSignature");
    }
    if *proof != expected.proof {
        // A relay that changed or re-signed the origin's record, or a different version.
        return Err("proofMismatch");
    }
    if *length != expected.manifest.bytes {
        return Err("length");
    }
    if *offset != asked {
        return Err("offset");
    }
    Ok(())
}

pub(crate) async fn connection(engine: &Engine, peer: NodeId) -> Result<Connection, String> {
    let mirror = engine.mirror().ok_or("no media mirror")?;
    if let Some(cached) = mirror.cached_connection(&peer) {
        return Ok(cached);
    }
    let connection = crate::federation::network::dial(engine, peer, MEDIA_ALPN).await?;
    mirror.cache_connection(peer, connection.clone());
    Ok(connection)
}

/// Ask `peer` for the bytes of `offer` from the partial's length, at most `budget` bytes.
/// `admission` proves the storage setting admitted this write (D158). The partial never
/// grows past the manifest's length, so the file never takes more disk than the admission
/// counted, whichever holder fills it and however often it is resumed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch<D: Dialer>(
    engine: &std::sync::Arc<Engine>,
    dialer: &D,
    peer: NodeId,
    account: AccountKey,
    offer: &Offer,
    partial: &Path,
    budget: u64,
    admission: &Admission,
) -> Result<Fetched, String> {
    tracing::trace!(write = ?admission.write(), "admitted media write");
    let total = offer.manifest.bytes;
    let mut have = tokio::fs::metadata(partial).await.map_or(0, |m| m.len());
    if have > total {
        tokio::fs::remove_file(partial)
            .await
            .map_err(|e| e.to_string())?;
        have = 0;
    }
    let link = dialer.member(engine, peer, MEDIA_ALPN).await?;
    let live = Live::register(engine, peer, account);
    let opened = tokio::time::timeout(FRAME_TIMEOUT, async {
        let (mut send, mut recv) = link.open().await?;
        let request = Frame::Request {
            account,
            key: offer.key.clone(),
            offset: have,
        };
        wire::send(&mut send, &request)
            .await
            .map_err(|e| e.to_string())?;
        let _ = send.finish_stream();
        let answer: Frame = wire::receive(&mut recv).await.map_err(|e| e.to_string())?;
        Ok::<_, String>((recv, answer))
    })
    .await;
    let (mut recv, answer) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(error)) => {
            link.silent(engine);
            return Err(error);
        }
        Err(_) => {
            link.silent(engine);
            return Err("holder did not answer".into());
        }
    };
    if let Frame::Refused { reason } = answer {
        return Ok(Fetched::Refused(reason));
    }
    if let Err(reason) = judge(offer, &answer, have) {
        let _ = tokio::fs::remove_file(partial).await;
        return Ok(Fetched::Rejected(reason));
    }
    if have > 0 {
        if let Some(mirror) = engine.mirror() {
            mirror.note_resumed(have);
        }
    }
    let mut file = match tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(partial)
        .await
    {
        Ok(file) => file,
        Err(error) if out_of_space(&error) => return Ok(Fetched::NoSpace),
        Err(error) => return Err(error.to_string()),
    };
    let mut got = 0u64;
    let mut buffer = vec![0u8; CHUNK];
    let outcome = loop {
        let left = total - have - got;
        if left == 0 {
            // One more byte from the holder means its file is not the manifest's length.
            let extra = tokio::select! {
                () = live.token.cancelled() => break Fetched::Paused { got },
                read = tokio::time::timeout(
                    FRAME_TIMEOUT,
                    AsyncReadExt::read(&mut recv, &mut buffer[..1]),
                ) => match read {
                    Ok(read) => read.map_err(|e| e.to_string())?,
                    // A holder that stays silent after the last byte sent nothing more.
                    Err(_) => 0,
                },
            };
            if extra > 0 {
                break Fetched::Rejected("overlong");
            }
            // Only blame a holder for a bad digest if it sent the whole file.
            // A resumed prefix could have been damaged locally or sent by another peer.
            break Fetched::Complete {
                got,
                source: (got == total).then_some(peer),
            };
        }
        if got >= budget {
            break Fetched::Paused { got };
        }
        let want = (left.min(budget - got) as usize).min(CHUNK);
        let read = tokio::select! {
            () = live.token.cancelled() => break Fetched::Paused { got },
            read = tokio::time::timeout(FRAME_TIMEOUT, AsyncReadExt::read(&mut recv, &mut buffer[..want])) => read,
        };
        match read {
            Ok(Ok(0)) | Err(_) | Ok(Err(_)) => break Fetched::Paused { got },
            Ok(Ok(read)) => {
                crate::ambient::durable(partial).map_err(|e| e.to_string())?;
                if let Err(error) = file.write_all(&buffer[..read]).await {
                    if out_of_space(&error) {
                        break Fetched::NoSpace;
                    }
                    return Err(error.to_string());
                }
                got += read as u64;
            }
        }
    };
    // A write the kernel accepted late can still report a full disk here.
    let outcome = match file.sync_all().await {
        Ok(()) => outcome,
        Err(error) if out_of_space(&error) => Fetched::NoSpace,
        Err(error) => return Err(error.to_string()),
    };
    drop(file);
    if matches!(outcome, Fetched::Rejected(_) | Fetched::NoSpace) {
        let _ = tokio::fs::remove_file(partial).await;
    }
    Ok(outcome)
}
