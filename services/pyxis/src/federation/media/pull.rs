//! Settling what only this core holds before it retires (D114).
//!
//! Readiness lists each permitted version only this core holds as a blocker. The operator
//! settles each one of two ways, per file or in bulk, with a dry run first:
//!
//! - `media-pull --to <node>…`: ask named members to keep those versions. A member that is
//!   current and advertises `holdsMedia` pins each version on itself (a `version` pin, so it
//!   copies first and never evicts it) and answers how many it pinned. The blocker clears
//!   once its held record arrives here.
//! - `media-accept`: accept the loss. The version moves from the blockers to the
//!   consequences (`acceptedLosses`); `--undo` takes the acceptance back.

use serde_json::{json, Value};

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::federation::records::{AccountKey, NodeId};
use crate::federation::sync::{authorized, confirmation::Evidence};
use crate::federation::wire;

use super::channel::{Frame, FRAME_TIMEOUT};
use super::fetch::connection;
use super::pins::{Pin, PinKind};
use super::readiness::OnlyHere;

impl Engine {
    /// The permitted versions only this core holds, for one local account.
    pub(crate) fn media_only_here(
        &self,
        local: &str,
        evidence: &Evidence,
    ) -> Result<Vec<OnlyHere>, Fault> {
        let account = self
            .read(|s| s.binding_for_local(local).map(|b| b.account))
            .ok_or_else(|| format!("account '{local}' is not federated"))?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let local_id = AccountId::new(local);
        let files = mirror
            .media
            .held_files(&local_id)
            .map_err(|e| e.to_string())?;
        let plan = self.retirement_plan(&account, evidence);
        let assessment =
            super::readiness::assess(&self.id(), &plan, &files, &[], &Default::default());
        Ok(assessment.only_here)
    }

    /// The selected only-here versions: one file, or all of them.
    fn media_selection(
        &self,
        local: &str,
        file: Option<&str>,
        evidence: &Evidence,
    ) -> Result<Vec<OnlyHere>, Fault> {
        let all = self.media_only_here(local, evidence)?;
        match file {
            None => Ok(all),
            Some(file) => {
                let chosen: Vec<OnlyHere> = all.into_iter().filter(|o| o.file == file).collect();
                if chosen.is_empty() {
                    return Err(format!(
                        "'{file}' is not a permitted file only this core holds"
                    ));
                }
                Ok(chosen)
            }
        }
    }

    /// Accept (or take back) the loss of only-here versions; a dry run lists them only.
    pub(crate) fn media_accept(
        &self,
        local: &str,
        file: Option<&str>,
        evidence: &Evidence,
        accept: bool,
        dry_run: bool,
    ) -> Result<Value, Fault> {
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let chosen = if accept {
            self.media_selection(local, file, evidence)?
        } else {
            // Taking back needs no blocker: name accepted versions by file or take all back.
            let listed = mirror.accepted.list(local);
            listed
                .iter()
                .filter_map(|name| {
                    let (origin, version) = name.split_once('/')?;
                    Some(OnlyHere {
                        file: String::new(),
                        track: String::new(),
                        origin: origin.into(),
                        version: version.into(),
                        bytes: 0,
                        digest: String::new(),
                    })
                })
                .filter(|o| file.is_none_or(|f| f == o.version))
                .collect()
        };
        let names: Vec<String> = chosen.iter().map(OnlyHere::name).collect();
        if !dry_run {
            mirror
                .accepted
                .set(local, &names, accept)
                .map_err(|e| format!("accepted losses: {e}"))?;
        }
        Ok(json!({
            "dryRun": dry_run,
            "accept": accept,
            "files": chosen.len(),
            "bytes": chosen.iter().map(|o| o.bytes).sum::<u64>(),
            "versions": chosen,
        }))
    }

    /// Server side of a pull: a current member asks this core to keep versions.
    pub(crate) fn media_accept_pull(
        &self,
        peer: &NodeId,
        account: &AccountKey,
        versions: &[String],
    ) -> Result<usize, &'static str> {
        if !authorized(self, account, peer) {
            return Err("notMember");
        }
        let mirror = self.mirror().ok_or("noMirror")?;
        if !mirror.capabilities.holds_media {
            return Err("notHolding");
        }
        let local = self
            .read(|s| s.binding(account).map(|b| b.local.clone()))
            .ok_or("unknownAccount")?;
        let mut pinned = 0;
        for version in versions.iter().take(10_000) {
            if version.split_once('/').is_none() || version.len() > 200 {
                continue;
            }
            let pin = Pin {
                account: local.clone(),
                kind: PinKind::Version,
                id: version.clone(),
            };
            if mirror.pins.set(pin, true).is_ok() {
                pinned += 1;
            }
        }
        self.wake.notify_one();
        Ok(pinned)
    }

    /// Ask named members to keep the selected only-here versions (see the module comment).
    pub(crate) async fn media_pull(
        self: std::sync::Arc<Engine>,
        local: String,
        evidence: Evidence,
        to: Vec<String>,
        file: Option<String>,
        dry_run: bool,
    ) -> Result<Value, Fault> {
        let worker = self.clone();
        let owned = local.clone();
        let chosen = crate::ambient::blocking(move || {
            worker.media_selection(&owned, file.as_deref(), &evidence)
        })
        .await
        .map_err(|e| e.to_string())??;
        let account = self
            .read(|s| s.binding_for_local(&local).map(|b| b.account))
            .ok_or("not federated")?;
        let (plan, members) = self.media_plan(&account);
        let names: Vec<String> = chosen.iter().map(OnlyHere::name).collect();
        let mut answers = Vec::new();
        for target in to {
            let Ok(node) = target.parse::<NodeId>() else {
                answers.push(json!({ "node": target, "refused": "not a node id" }));
                continue;
            };
            let refused = if !members.contains(&node) || node == self.id() {
                Some("not another current member".to_string())
            } else if !plan.holds(&node) {
                Some("it advertises that it holds no media".to_string())
            } else if dry_run {
                None
            } else {
                match pull_from(&self, node, account, names.clone()).await {
                    Ok(pinned) => {
                        answers.push(json!({ "node": target, "pinned": pinned }));
                        continue;
                    }
                    Err(reason) => Some(reason),
                }
            };
            answers.push(match refused {
                Some(reason) => json!({ "node": target, "refused": reason }),
                None => json!({ "node": target, "wouldAsk": names.len() }),
            });
        }
        Ok(json!({
            "dryRun": dry_run,
            "files": chosen.len(),
            "bytes": chosen.iter().map(|o| o.bytes).sum::<u64>(),
            "versions": chosen,
            "targets": answers,
        }))
    }
}

async fn pull_from(
    engine: &Engine,
    node: NodeId,
    account: AccountKey,
    versions: Vec<String>,
) -> Result<usize, String> {
    let connection = connection(engine, node).await?;
    let mut pinned = 0;
    // Bounded frames: a long list goes in batches.
    for batch in versions.chunks(1000) {
        pinned += pull_batch(&connection, account, batch.to_vec()).await?;
    }
    Ok(pinned)
}

async fn pull_batch(
    connection: &iroh::endpoint::Connection,
    account: AccountKey,
    versions: Vec<String>,
) -> Result<usize, String> {
    let asked = tokio::time::timeout(FRAME_TIMEOUT, async {
        let (mut send, mut recv) = connection.open_bi().await.map_err(|e| e.to_string())?;
        wire::send(&mut send, &Frame::Pull { account, versions })
            .await
            .map_err(|e| e.to_string())?;
        let _ = send.finish();
        wire::receive::<_, Frame>(&mut recv)
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "the member did not answer".to_string())??;
    match asked {
        Frame::Pulled { pinned } => Ok(pinned),
        Frame::Refused { reason } => Err(reason),
        _ => Err("the member answered out of protocol".into()),
    }
}
