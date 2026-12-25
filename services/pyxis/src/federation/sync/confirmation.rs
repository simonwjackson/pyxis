//! Retirement evidence is scoped to one authenticated stream and one peer start.
//! Never persist it: a restore may discard records and files behind an unchanged node id.
use super::{
    authorized, wire, AccountKey, Arc, BTreeMap, Dialer, Engine, Frame, Link, LogId, NodeId,
    StreamEnd, HELLO_TIMEOUT, SYNC_ALPN,
};
use crate::db::store::AccountId;
use crate::federation::media::MediaMirror;
use crate::federation::records::Lane;
use crate::media::{HeldFile, MediaFileStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

#[derive(Serialize, Deserialize)]
pub(crate) struct Confirmation {
    account: AccountKey,
    challenge: u64,
    pub epoch: Lane,
    pub held: BTreeMap<LogId, u64>,
    pub digests: BTreeSet<String>,
    // Required: an older reply cannot distinguish read failures from absent files.
    unreadable: BTreeSet<String>,
    /// Digests of permitted versions this peer wants and its storage setting holds back
    /// (D158). A retiring core names the versions only it holds that no member with room
    /// will copy. Absent from an older peer's reply: read as nothing held back.
    #[serde(default)]
    pub held_back: BTreeSet<String>,
}

#[derive(Default)]
pub(crate) struct Evidence {
    pub current: BTreeMap<NodeId, Confirmation>,
    pub missing: Vec<String>,
}

/// The digests this core holds verified bytes for, and those it could not read. Every file goes
/// through the mirror's verification cache: a file is hashed again only when its inode or
/// change time moved, so a census costs a stat per file, not a read of every held byte.
fn census(mirror: &MediaMirror, files: Vec<HeldFile>) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut verified = BTreeSet::new();
    let mut unreadable = BTreeSet::new();
    for file in files.into_iter().filter(|f| {
        f.status == MediaFileStatus::Ready
            && f.playable
            && (crate::federation::media::own_offer(f)
                || matches!(f.provenance, crate::media::Provenance::Mirror { .. }))
    }) {
        match mirror.intact(&file) {
            Ok(true) => verified.insert(file.checksum),
            Ok(false) => continue,
            Err(_) => unreadable.insert(file.checksum),
        };
    }
    (verified, unreadable)
}

pub(super) async fn answer(
    engine: &Arc<Engine>,
    peer: NodeId,
    account: AccountKey,
    challenge: u64,
) -> Result<Confirmation, String> {
    if !authorized(engine, &account, &peer) {
        return Err("not a member".into());
    }
    let worker = engine.clone();
    let result = crate::ambient::blocking(move || {
        let (local, held) = worker
            .read(|s| {
                s.binding(&account)
                    .map(|b| (AccountId::new(&b.local), b.log.held()))
            })
            .ok_or("unknown account")?;
        let (digests, unreadable, held_back) = if let Some(mirror) = worker.mirror() {
            let files = mirror.media.held_files(&local).map_err(|e| e.to_string())?;
            let (digests, unreadable) = census(mirror, files);
            (
                digests,
                unreadable,
                mirror.held_back_digests(local.as_str()),
            )
        } else {
            Default::default()
        };
        Ok::<_, String>(Confirmation {
            account,
            challenge,
            epoch: worker.writer.lane(),
            held,
            digests,
            unreadable,
            held_back,
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    if !authorized(engine, &account, &peer) {
        return Err("membership changed".into());
    }
    Ok(result)
}

async fn ask(
    engine: &Arc<Engine>,
    dialer: &impl Dialer,
    peer: NodeId,
    account: AccountKey,
) -> Result<Confirmation, String> {
    let link = dialer.member(engine, peer, SYNC_ALPN).await?;
    let (mut send, mut recv) = link.open().await?;
    if !authorized(engine, &account, &peer) {
        return Err("not a member".into());
    }
    let challenge = engine.live_ids.fetch_add(1, Ordering::Relaxed);
    wire::send(&mut send, &Frame::Confirm { account, challenge })
        .await
        .map_err(|e| e.to_string())?;
    send.finish_stream()?;
    let reply: Confirmation = wire::receive(&mut recv).await.map_err(|e| e.to_string())?;
    if reply.account != account
        || reply.challenge != challenge
        || reply.epoch.is_zero()
        || !authorized(engine, &account, &peer)
    {
        return Err("invalid confirmation".into());
    }
    Ok(reply)
}

pub(crate) async fn gather(
    engine: &Arc<Engine>,
    dialer: &impl Dialer,
    account: AccountKey,
) -> Evidence {
    let peers = engine.read(|s| {
        s.binding(&account)
            .map(|b| b.roster.members())
            .unwrap_or_default()
    });
    let mut evidence = Evidence::default();
    for peer in peers
        .into_iter()
        .map(|m| m.id)
        .filter(|p| *p != engine.id())
    {
        if !engine.paused() {
            if let Ok(Ok(reply)) =
                tokio::time::timeout(HELLO_TIMEOUT, ask(engine, dialer, peer, account)).await
            {
                evidence.current.insert(peer, reply);
                continue;
            }
        }
        evidence.missing.push(peer.to_string());
    }
    evidence
}

impl Evidence {
    /// Even for a single version, two mirrors must not each rely on the other
    /// and both delete. Prefer the origin, then the lowest live member id.
    pub(crate) fn can_release(
        &self,
        plan: &crate::federation::media::plan::Plan,
        id: &(NodeId, String),
        me: NodeId,
    ) -> bool {
        plan.holders.get(id).is_some_and(|claims| {
            claims.iter().any(|(peer, h)| {
                (*peer != me && (*peer == id.0 || (me != id.0 && *peer < me)))
                    && self
                        .current
                        .get(peer)
                        .is_some_and(|reply| reply.digests.contains(&h.digest))
            })
        })
    }
    pub(crate) fn select(
        &self,
        engine: &Engine,
        account: &AccountKey,
        plan: &mut crate::federation::media::plan::Plan,
    ) {
        if plan.stale.is_empty() || !self.missing.is_empty() {
            return;
        }
        let mut live: BTreeMap<_, _> = self
            .current
            .iter()
            .map(|(peer, reply)| (*peer, reply.digests.clone()))
            .collect();
        let Some((local, members)) = engine.read(|s| {
            s.binding(account)
                .map(|b| (AccountId::new(&b.local), b.roster.members()))
        }) else {
            return;
        };
        let Some(mirror) = engine.mirror() else {
            return;
        };
        let Ok(files) = mirror.media.held_files(&local) else {
            return;
        };
        let (local, mut unreadable) = census(mirror, files);
        live.insert(engine.id(), local);
        if members.iter().all(|m| live.contains_key(&m.id)) {
            for reply in self.current.values() {
                unreadable.extend(reply.unreadable.iter().cloned());
            }
            plan.select_live(&live, &unreadable);
        }
    }
}

pub(crate) async fn placement(
    engine: &Arc<Engine>,
    dialer: &impl Dialer,
    account: AccountKey,
) -> Evidence {
    let worker = engine.clone();
    if crate::ambient::blocking(move || !worker.media_plan(&account).0.stale.is_empty())
        .await
        .unwrap_or(false)
    {
        gather(engine, dialer, account).await
    } else {
        Evidence::default()
    }
}

#[cfg(test)]
#[path = "confirmation_tests.rs"]
mod tests;
