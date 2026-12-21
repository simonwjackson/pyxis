//! Pairing and membership changes (D45).
//!
//! The inviter issues a single-use ticket bound to one local account. The joiner names
//! its own local account, dials the inviter and proves that it holds the ticket secret,
//! bound to both node ids. The inviter marks the invite used durably before it answers.
//! Both derive one six-digit code; the joiner shows it and a person confirms it on the
//! inviter with `admit`. Only then is an admission record written. The joiner then polls,
//! receives the signed membership records and binds its account.
//!
//! Nothing here infers a grant from an id, a name, an address or an earlier claim.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use base64::Engine as _;
use iroh::endpoint::Connection;
use iroh::EndpointAddr;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::schema;
use crate::db::store::AccountId;

use super::engine::{Engine, Fault};
use super::guard;
use super::membership::{self, DOMAIN as MEMBERSHIP};
use super::network::{PAIR_ALPN, PAIR_TIMEOUT};
use super::records::{heads, AccountKey, Basis, Cut, Lane, NodeId, Record};
use super::state::{now, Binding, Bytes, Invite, Join, JoinPhase, Pending, State};
use super::transport::{Dialer, Link, StreamEnd};
use super::wire;

#[derive(Serialize, Deserialize)]
struct Ticket {
    v: u8,
    account: AccountKey,
    host: EndpointAddr,
    invite: Bytes<16>,
    secret: Bytes<32>,
}

fn encode_ticket(ticket: &Ticket) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(serde_json::to_vec(ticket).expect("ticket"))
}

fn decode_ticket(text: &str) -> Result<Ticket, Fault> {
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text.trim())
        .map_err(|_| "the ticket is not valid")?;
    let ticket: Ticket = serde_json::from_slice(&bytes).map_err(|_| "the ticket is not valid")?;
    if ticket.v != 1 {
        return Err("the ticket version is not supported".into());
    }
    Ok(ticket)
}

fn keyed(
    secret: &Bytes<32>,
    tag: &[u8],
    host: &NodeId,
    joiner: &NodeId,
    invite: &Bytes<16>,
) -> [u8; 32] {
    let mut hash = blake3::Hasher::new_keyed(&secret.0);
    hash.update(tag);
    hash.update(host.as_bytes());
    hash.update(joiner.as_bytes());
    hash.update(&invite.0);
    *hash.finalize().as_bytes()
}

fn proof(secret: &Bytes<32>, host: &NodeId, joiner: &NodeId, invite: &Bytes<16>) -> Bytes<32> {
    Bytes(keyed(
        secret,
        b"pyxis/federation/v1/join\0",
        host,
        joiner,
        invite,
    ))
}

fn code(secret: &Bytes<32>, host: &NodeId, joiner: &NodeId, invite: &Bytes<16>) -> String {
    let hash = keyed(secret, b"pyxis/federation/v1/code\0", host, joiner, invite);
    format!(
        "{:06}",
        u32::from_be_bytes(hash[..4].try_into().expect("4 bytes")) % 1_000_000
    )
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum PairRequest {
    Join {
        invite: Bytes<16>,
        proof: Bytes<32>,
        label: String,
        next_seq: u64,
        /// Next seq per other lane of the joiner (D120). Absent from earlier builds.
        #[serde(default)]
        lanes: BTreeMap<Lane, u64>,
        addrs: Vec<SocketAddr>,
    },
    Poll {
        invite: Bytes<16>,
        proof: Bytes<32>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "camelCase")]
enum PairAnswer {
    Pending,
    Accepted {
        account: AccountKey,
        nonce: Bytes<32>,
        founder: NodeId,
        membership: Vec<Record>,
    },
    Refused,
    Expired,
    Unknown,
}

impl PairAnswer {
    fn name(&self) -> &'static str {
        match self {
            PairAnswer::Pending => "pending",
            PairAnswer::Accepted { .. } => "accepted",
            PairAnswer::Refused => "refused",
            PairAnswer::Expired => "expired",
            PairAnswer::Unknown => "unknown",
        }
    }
}

fn put_member(
    engine: &Engine,
    binding: &mut Binding,
    subject: &NodeId,
    value: membership::MemberValue,
) {
    let key = subject.to_string();
    let parents = heads(&binding.log.by_key(MEMBERSHIP, &key))
        .into_iter()
        .map(|r| r.version.clone())
        .collect();
    let account = binding.account;
    binding.log.write(
        &engine.writer,
        account,
        MEMBERSHIP,
        &key,
        value.encode(),
        &Basis::Supersedes(parents),
    );
    binding.refresh();
}

fn prune(binding: &mut Binding, now: u64) {
    binding
        .invites
        .retain(|i| i.expires_at > now || i.used_by.is_some() && i.expires_at + 3600 > now);
    binding.pending.retain(|p| p.expires_at + 3600 > now);
}

impl Engine {
    /// `invite` and `join` need an existing account with at least one principal (D49).
    fn require_principal(&self, local: &str) -> Result<(), Fault> {
        let account = AccountId::new(local);
        let exists = self
            .store
            .get_account::<Value>(local)
            .map_err(|e| e.to_string())?
            .is_some();
        if !exists {
            return Err(format!("account '{local}' does not exist on this core"));
        }
        let devices = self
            .store
            .list::<Value>(schema::DEVICES, &account)
            .map_err(|e| e.to_string())?;
        let tokens = self
            .store
            .list::<Value>(schema::API_TOKENS, &account)
            .map_err(|e| e.to_string())?;
        if devices.is_empty()
            && !tokens
                .iter()
                .any(|t| t.get("revokedAt").is_none_or(Value::is_null))
        {
            return Err(format!(
                "account '{local}' has no device or API token yet; claim a device first"
            ));
        }
        Ok(())
    }

    /// `own` is this core's dialable address and direct addresses (`Dialer::own`).
    pub(crate) fn invite(
        &self,
        own: Option<(EndpointAddr, Vec<SocketAddr>)>,
        local: &str,
    ) -> Result<Value, Fault> {
        self.require_principal(local)?;
        let (host, addrs) = own.ok_or("the federation network is still starting")?;
        guard::mark(&self.state_dir, local).map_err(|e| format!("auto-claim marker: {e}"))?;
        let lifetime = self.config.invite_lifetime.as_secs();
        let me = self.id();
        let (invite, account) = self.commit(|state: &mut State| {
            if state.binding_for_local(local).is_none() {
                let nonce = Bytes::<32>::random();
                let account = AccountKey::derive(&me, &nonce.0);
                let mut binding = Binding::new(local, account, nonce, me);
                let genesis = membership::admission(local, 1, addrs.clone(), &binding.log);
                put_member(self, &mut binding, &me, genesis);
                state.bindings.push(binding);
            }
            let binding = state.binding_for_local_mut(local).expect("binding exists");
            if !binding.roster.is_member(&me) {
                return Err(
                    "this core was removed from that account; join again through a member".into(),
                );
            }
            let now = now();
            prune(binding, now);
            let invite = Invite {
                id: Bytes::random(),
                secret: Bytes::random(),
                expires_at: now + lifetime,
                used_by: None,
            };
            binding.invites.push(invite.clone());
            Ok((invite, binding.account))
        })?;
        self.tell_membership(&account);
        let ticket = encode_ticket(&Ticket {
            v: 1,
            account,
            host,
            invite: invite.id,
            secret: invite.secret,
        });
        Ok(json!({ "ticket": ticket, "account": account.hex(), "expiresAt": invite.expires_at }))
    }

    pub(crate) async fn join(
        self: &Arc<Self>,
        dialer: &impl Dialer,
        local: &str,
        ticket: &str,
        label: &str,
    ) -> Result<Value, Fault> {
        let ticket = decode_ticket(ticket)?;
        if ticket.host.id == self.id() {
            return Err("a core cannot join itself".into());
        }
        let worker = self.clone();
        let (local_owned, label_owned) = (local.to_string(), label.to_string());
        crate::ambient::blocking(move || -> Result<(), Fault> {
            worker.require_principal(&local_owned)?;
            let me = worker.id();
            let bound = worker.read(|s| s.binding_for_local(&local_owned).map(|b| (b.account, b.roster.is_member(&me))));
            match bound {
                Some((_, true)) => return Err(format!("account '{local_owned}' is already federated")),
                Some((other, false)) if other != ticket.account => {
                    return Err(format!("account '{local_owned}' was federated with another account; it can only rejoin that one"))
                }
                _ => {}
            }
            guard::mark(&worker.state_dir, &local_owned).map_err(|e| format!("auto-claim marker: {e}"))?;
            let lifetime = worker.config.invite_lifetime.as_secs();
            worker.commit(|state| {
                state.joins.retain(|j| j.local != local_owned);
                state.joins.push(Join {
                    local: local_owned.clone(),
                    account: ticket.account,
                    host: ticket.host,
                    invite: ticket.invite,
                    secret: ticket.secret,
                    label: label_owned,
                    expires_at: now() + lifetime,
                    phase: JoinPhase::Asking,
                    code: None,
                });
                Ok(())
            })
        })
        .await
        .map_err(|e| e.to_string())??;
        let _ = tokio::time::timeout(PAIR_TIMEOUT, self.attempt(dialer, local)).await;
        Ok(self.join_status(local))
    }

    pub(crate) fn join_status(&self, local: &str) -> Value {
        let me = self.id();
        self.read(|s| {
            if let Some(binding) = s.binding_for_local(local).filter(|b| b.roster.is_member(&me)) {
                return json!({ "phase": "joined", "account": binding.account.hex() });
            }
            match s.joins.iter().find(|j| j.local == local) {
                Some(join) => json!({ "phase": join.phase, "code": join.code, "host": join.host.id.to_string() }),
                None => json!({ "phase": "none" }),
            }
        })
    }

    /// One exchange with the inviter for this core's outgoing join of `local`.
    async fn attempt(self: &Arc<Self>, dialer: &impl Dialer, local: &str) -> Result<(), Fault> {
        let _one = self.joining.lock().await;
        let Some(join) = self.read(|s| s.joins.iter().find(|j| j.local == local).cloned()) else {
            return Ok(());
        };
        if join.expires_at <= now() {
            return self.set_phase(local, JoinPhase::Expired, None);
        }
        let (_, own_addrs) = dialer
            .own(self)
            .ok_or("the federation network is still starting")?;
        let me = self.id();
        let host = join.host.id;
        let proof = proof(&join.secret, &host, &me, &join.invite);
        let request = if join.phase == JoinPhase::Asking {
            // Just past every record this core holds of its own, per lane: an admission
            // authorizes only what it writes from now on.
            let held = self.read(|s| {
                s.binding(&join.account)
                    .map(|b| b.log.lanes(&me))
                    .unwrap_or_default()
            });
            let next_seq = held.get(&Lane::ZERO).map_or(1, |n| n + 1);
            let lanes = held
                .into_iter()
                .filter(|(lane, _)| !lane.is_zero())
                .map(|(lane, n)| (lane, n + 1))
                .collect();
            PairRequest::Join {
                invite: join.invite,
                proof,
                label: join.label.clone(),
                next_seq,
                lanes,
                addrs: own_addrs,
            }
        } else {
            PairRequest::Poll {
                invite: join.invite,
                proof,
            }
        };
        tracing::debug!(%local, phase = ?join.phase, "federation join: dialing the inviter");
        let link = dialer.address(self, join.host.clone(), PAIR_ALPN).await?;
        tracing::debug!(%local, "federation join: connected");
        let (mut send, mut recv) = link.open().await?;
        wire::send(&mut send, &request)
            .await
            .map_err(|e| e.to_string())?;
        let _ = send.finish_stream();
        let answer: PairAnswer = wire::receive(&mut recv).await.map_err(|e| e.to_string())?;
        tracing::debug!(%local, answer = answer.name(), "federation join: answered");
        link.done();
        match answer {
            PairAnswer::Pending => self.set_phase(
                local,
                JoinPhase::Waiting,
                Some(code(&join.secret, &host, &me, &join.invite)),
            ),
            PairAnswer::Refused => self.set_phase(local, JoinPhase::Refused, None),
            PairAnswer::Expired | PairAnswer::Unknown => {
                self.set_phase(local, JoinPhase::Expired, None)
            }
            PairAnswer::Accepted {
                account,
                nonce,
                founder,
                membership,
            } => {
                if account != join.account {
                    return Err("the inviter answered for another account than its ticket".into());
                }
                let worker = self.clone();
                let local = local.to_string();
                let addrs: Vec<SocketAddr> = join.host.ip_addrs().copied().collect();
                crate::ambient::blocking(move || {
                    worker.bind_joined(&local, account, nonce, founder, membership, host, addrs)
                })
                .await
                .map_err(|e| e.to_string())?
            }
        }
    }

    fn set_phase(&self, local: &str, phase: JoinPhase, code: Option<String>) -> Result<(), Fault> {
        self.commit(|state| {
            if let Some(join) = state.joins.iter_mut().find(|j| j.local == local) {
                join.phase = phase;
                if code.is_some() {
                    join.code = code;
                }
            }
            Ok(())
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_joined(
        &self,
        local: &str,
        account: AccountKey,
        nonce: Bytes<32>,
        founder: NodeId,
        records: Vec<Record>,
        host: NodeId,
        host_addrs: Vec<SocketAddr>,
    ) -> Result<(), Fault> {
        if AccountKey::derive(&founder, &nonce.0) != account {
            return Err("the inviter sent an account that does not match its founder".into());
        }
        if records
            .iter()
            .any(|r| r.account != account || r.domain != MEMBERSHIP || r.check().is_err())
        {
            return Err("the inviter sent an invalid membership record".into());
        }
        let me = self.id();
        self.commit(|state| {
            if state
                .bindings
                .iter()
                .any(|b| b.local == local && b.account != account && b.roster.is_member(&me))
            {
                return Err(format!(
                    "account '{local}' is already bound to another federated account"
                ));
            }
            if state.binding(&account).is_some_and(|b| b.local != local) {
                return Err("that federated account is bound to another local account here".into());
            }
            if state.binding(&account).is_none() {
                state
                    .bindings
                    .push(Binding::new(local, account, nonce, founder));
            }
            let binding = state.binding_mut(&account).expect("binding exists");
            // The bundle holds membership records only, so it is not a contiguous log.
            // It counts for membership now; sync brings the full logs.
            binding.learn(records);
            if !binding.roster.is_member(&me) {
                return Err("the inviter's membership records do not admit this core".into());
            }
            state.joins.retain(|j| j.local != local);
            state.addresses.insert(host, host_addrs);
            Ok(())
        })?;
        self.tell_membership(&account);
        self.wake.notify_one();
        Ok(())
    }

    /// Ask every open join's inviter again. Called by the background loop.
    pub(crate) async fn poll(self: &Arc<Self>, dialer: &impl Dialer) {
        let open: Vec<String> = self.read(|s| {
            s.joins
                .iter()
                .filter(|j| matches!(j.phase, JoinPhase::Asking | JoinPhase::Waiting))
                .map(|j| j.local.clone())
                .collect()
        });
        for local in open {
            match tokio::time::timeout(PAIR_TIMEOUT, self.attempt(dialer, &local)).await {
                Ok(Err(error)) => tracing::debug!(%local, %error, "federation join attempt failed"),
                Err(_) => tracing::debug!(%local, "federation join attempt timed out"),
                Ok(Ok(())) => {}
            }
        }
    }

    pub(crate) fn admit(&self, local: &str, shown: &str, refuse: bool) -> Result<Value, Fault> {
        let me = self.id();
        let result = self.commit(|state| {
            let binding = state
                .binding_for_local_mut(local)
                .ok_or("that account is not federated")?;
            if !binding.roster.is_member(&me) {
                return Err("this core is no longer a member of that account".into());
            }
            let now = now();
            let index = binding
                .pending
                .iter()
                .position(|p| p.code == shown.trim() && !p.refused && p.expires_at > now)
                .ok_or("no live pending join shows that code")?;
            let pending = binding.pending[index].clone();
            if refuse {
                binding.pending[index].refused = true;
                return Ok((pending.peer, Vec::new()));
            }
            binding.pending.remove(index);
            let value = membership::admission(
                &pending.label,
                Cut {
                    zero: pending.since,
                    lanes: pending.since_lanes.clone(),
                },
                pending.addrs.clone(),
                &binding.log,
            );
            put_member(self, binding, &pending.peer, value);
            Ok((pending.peer, pending.addrs))
        })?;
        let (peer, addrs) = result;
        if !refuse {
            self.with_hints(|s| {
                s.addresses.insert(peer, addrs);
            });
            self.wake.notify_one();
        }
        Ok(json!({ "node": peer.to_string(), "admitted": !refuse }))
    }

    pub(crate) fn remove(&self, local: &str, node: &str) -> Result<Value, Fault> {
        let subject: NodeId = node.parse().map_err(|_| "that is not a node id")?;
        let me = self.id();
        if subject == me {
            return Err("a core cannot remove itself".into());
        }
        let account = self.commit(|state| {
            let binding = state
                .binding_for_local_mut(local)
                .ok_or("that account is not federated")?;
            if !binding.roster.is_member(&me) {
                return Err("this core is no longer a member of that account".into());
            }
            if !binding.roster.is_member(&subject) {
                return Err("that node is not a member".into());
            }
            // What other current members last said they hold of it counts too (D98).
            let mut reported = Cut::default();
            for (_, held) in binding
                .peer_heads
                .iter()
                .filter(|(peer, _)| **peer != subject && binding.roster.is_member(peer))
            {
                for (log, seq) in held.iter().filter(|(log, _)| log.author == subject) {
                    reported.raise(log.lane, *seq);
                }
            }
            let value = membership::removal(&subject, &binding.log, reported);
            put_member(self, binding, &subject, value);
            Ok(binding.account)
        })?;
        self.revoke_lost(&account);
        Ok(json!({ "node": subject.to_string(), "removed": true }))
    }

    /// Answer one pairing request on an incoming pairing connection.
    async fn answer(
        self: &Arc<Self>,
        joiner: NodeId,
        request: PairRequest,
    ) -> Result<PairAnswer, Fault> {
        let worker = self.clone();
        crate::ambient::blocking(move || worker.answer_blocking(joiner, request))
            .await
            .map_err(|e| e.to_string())?
    }

    fn answer_blocking(&self, joiner: NodeId, request: PairRequest) -> Result<PairAnswer, Fault> {
        let me = self.id();
        let lifetime = self.config.invite_lifetime.as_secs();
        let (invite_id, shown) = match &request {
            PairRequest::Join { invite, proof, .. } | PairRequest::Poll { invite, proof } => {
                (*invite, *proof)
            }
        };
        let found = self.read(|s| {
            s.bindings.iter().find_map(|b| {
                b.invites
                    .iter()
                    .find(|i| i.id == invite_id)
                    .map(|i| (b.account, i.clone()))
            })
        });
        let Some((account, invite)) = found else {
            return Ok(PairAnswer::Unknown);
        };
        if !constant_time_eq::constant_time_eq(
            &proof(&invite.secret, &me, &joiner, &invite.id).0,
            &shown.0,
        ) {
            return Ok(PairAnswer::Unknown);
        }
        if invite.used_by.is_some_and(|used| used != joiner) {
            return Ok(PairAnswer::Unknown);
        }
        if let PairRequest::Join {
            label,
            next_seq,
            lanes,
            addrs,
            ..
        } = request
        {
            if invite.used_by.is_none() {
                if invite.expires_at <= now() {
                    return Ok(PairAnswer::Expired);
                }
                self.commit(|state| {
                    let binding = state.binding_mut(&account).ok_or("binding vanished")?;
                    if !binding.roster.is_member(&me) {
                        return Err("this core is no longer a member".into());
                    }
                    let slot = binding
                        .invites
                        .iter_mut()
                        .find(|i| i.id == invite_id)
                        .ok_or("invite vanished")?;
                    if slot.used_by.is_some() {
                        return Err("invite already used".into());
                    }
                    slot.used_by = Some(joiner);
                    let mut since = membership::Roster::fresh_since(&binding.log, &joiner);
                    since.raise(Lane::ZERO, next_seq);
                    for (lane, next) in lanes.into_iter().take(4096) {
                        since.raise(lane, next);
                    }
                    binding.pending.push(Pending {
                        invite: invite_id,
                        peer: joiner,
                        label: label
                            .chars()
                            .filter(|c| !c.is_control())
                            .take(256)
                            .collect(),
                        since: since.zero,
                        since_lanes: since.lanes,
                        addrs: addrs.into_iter().take(16).collect(),
                        code: code(&invite.secret, &me, &joiner, &invite_id),
                        expires_at: now() + lifetime,
                        refused: false,
                    });
                    Ok(())
                })?;
                return Ok(PairAnswer::Pending);
            }
        }
        self.read(|s| {
            let binding = s.binding(&account).ok_or("binding vanished")?;
            if binding.roster.is_member(&joiner) {
                // The log may not hold the inviter's own records yet (learned at
                // pairing, before any round): the bundle carries them too.
                let membership = binding.membership_records();
                return Ok(PairAnswer::Accepted {
                    account,
                    nonce: binding.nonce,
                    founder: binding.founder,
                    membership,
                });
            }
            Ok(
                match binding
                    .pending
                    .iter()
                    .find(|p| p.invite == invite_id && p.peer == joiner)
                {
                    Some(p) if p.refused => PairAnswer::Refused,
                    Some(p) if p.expires_at > now() => PairAnswer::Pending,
                    _ => PairAnswer::Expired,
                },
            )
        })
    }
}

/// Serve one incoming pairing connection: one request, one answer.
pub async fn serve(engine: &Arc<Engine>, connection: Connection) {
    let joiner = connection.remote_id();
    let Ok((send, recv)) = connection.accept_bi().await else {
        return;
    };
    if answer_on(engine, joiner, send, recv).await {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), connection.closed()).await;
    }
}

/// Read one pairing request from an authenticated joiner and send its answer. True when
/// the answer was sent.
pub(crate) async fn answer_on<S, R>(
    engine: &Arc<Engine>,
    joiner: NodeId,
    mut send: S,
    mut recv: R,
) -> bool
where
    S: tokio::io::AsyncWrite + StreamEnd + Unpin + Send,
    R: tokio::io::AsyncRead + Unpin + Send,
{
    let Ok(request) = wire::receive::<_, PairRequest>(&mut recv).await else {
        return false;
    };
    let answer = match engine.answer(joiner, request).await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::debug!(%joiner, %error, "federation pairing request refused");
            PairAnswer::Unknown
        }
    };
    if wire::send(&mut send, &answer).await.is_ok() {
        let _ = send.finish_stream();
        return true;
    }
    false
}

pub(crate) async fn poll_joins(engine: &Arc<Engine>, dialer: &impl Dialer) {
    engine.poll(dialer).await;
}
