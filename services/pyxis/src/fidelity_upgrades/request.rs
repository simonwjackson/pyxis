//! Offline recovery. Make jobs due without contacting a provider or changing media.
use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{ensure, Result};
use serde_json::{json, Value};

use super::{job_is_due, UpgradeJobRecord, PROVIDER_ID};
use crate::db::schema::FIDELITY_UPGRADE_JOBS;
use crate::db::store::{AccountId, Store};
use crate::instance_lock::InstanceLock;
use crate::library::Library;
use crate::media::Media;

pub fn run(state: &Path, account: String, tracks: Vec<String>, dry_run: bool) -> Result<Value> {
    let _lock = InstanceLock::acquire_existing(state)?;
    let store = Store::open_existing(state)?;
    ensure!(
        store.get_account::<Value>(&account)?.is_some(),
        "unknown account"
    );
    let account = AccountId::new(account);
    let members: BTreeSet<_> = Library::open(store.clone())
        .list_albums(&account)?
        .into_iter()
        .flat_map(|album| album.tracks)
        .map(|track| track.id)
        .collect();
    let media = Media::inspect(store.clone());
    let now = crate::ambient::now();
    let mut writes = Vec::new();
    let mut jobs = Vec::new();
    for track in tracks.into_iter().collect::<BTreeSet<_>>() {
        ensure!(members.contains(&track), "track not in library: {track}");
        let id = format!("{PROVIDER_ID}:{track}");
        let before = store.get::<UpgradeJobRecord>(FIDELITY_UPGRADE_JOBS, &account, &id)?;
        let mut after = before.clone();
        let action = if media.best_local_fidelity(&account, &track)?.is_some() {
            "local"
        } else if before
            .as_ref()
            .is_some_and(|job| job.status == "attempting" && !job_is_due(Some(job), now))
        {
            "attempting"
        } else if before.is_some() && job_is_due(before.as_ref(), now) {
            "due"
        } else {
            let job = after.get_or_insert_with(|| UpgradeJobRecord::new(&account, &track, now));
            job.status = "pending".into();
            job.next_attempt_at = now.to_rfc3339();
            job.last_error_code = None;
            job.lease_until = None;
            job.revision += u64::from(before.is_some());
            job.updated_by = "operator:request-upgrade".into();
            job.updated_at = now.to_rfc3339();
            writes.push(Store::upgrade_snapshot(&id, job)?);
            "request"
        };
        jobs.push(json!({"trackId":track,"action":action,"before":before,"after":after}));
    }
    if !dry_run && !writes.is_empty() {
        store.put_mixed_batch(&account, &writes)?;
    }
    Ok(json!({"dryRun":dry_run,"changed":writes.len(),"jobs":jobs}))
}
