//! Operator commands of the media mirror: `media` (what this core holds, offers and wants)
//! and `media-permit` (grant or take back copy permission for one original, D70).

use serde_json::{json, Value};

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::media::MediaFileStatus;

use super::plan::plan;

impl Engine {
    fn media_binding(&self, local: &str) -> Result<crate::federation::records::AccountKey, Fault> {
        self.read(|s| s.binding_for_local(local).map(|b| b.account))
            .ok_or_else(|| format!("account '{local}' is not federated"))
    }

    pub(crate) fn media_status(&self, local: &str) -> Result<Value, Fault> {
        let account = self.media_binding(local)?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let files = mirror
            .media
            .held_files(&AccountId::new(local))
            .map_err(|e| e.to_string())?;
        let (heads, members) = self.media_heads(&account);
        let plan = plan(&heads, &members);
        let me = self.id();
        let rows: Vec<Value> = files
            .iter()
            .map(|f| {
                json!({
                    "file": f.id,
                    "track": f.track_id,
                    "provenance": f.provenance.kind().unwrap_or("unknown"),
                    "origin": f.provenance.detail(),
                    "replication": f.replication,
                    "withdrawn": f.withdrawn,
                    "status": f.status,
                    "version": f.mirror_version,
                    "playable": f.playable && f.status == MediaFileStatus::Ready,
                    "bytes": f.bytes,
                })
            })
            .collect();
        let wanted: Vec<Value> = plan
            .wanted(&me)
            .map(|o| {
                json!({
                    "origin": o.origin.to_string(),
                    "track": o.manifest.track,
                    "version": o.manifest.version,
                    "bytes": o.manifest.bytes,
                    "holders": plan.holders.get(&(o.origin, o.manifest.version.clone()))
                        .map(|h| h.iter().map(|(n, _)| n.to_string()).collect::<Vec<_>>())
                        .unwrap_or_default(),
                })
            })
            .collect();
        let mut status = json!({
            "files": rows,
            "wanted": wanted,
            "stale": plan.stale.len(),
            "forbidden": plan.forbidden.iter().collect::<Vec<_>>(),
            "withdrawn": plan.withdrawn.len(),
            "conflicts": plan.conflicts.iter().collect::<Vec<_>>(),
        });
        mirror.describe_transfers(&AccountId::new(local), &mut status);
        Ok(status)
    }

    pub(crate) fn media_permit(
        &self,
        local: &str,
        file: &str,
        permit: bool,
    ) -> Result<Value, Fault> {
        self.media_binding(local)?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let replication = mirror
            .media
            .set_permission(&AccountId::new(local), file, permit, "operator:federation")
            .map_err(|e| e.to_string())?;
        self.wake.notify_one();
        Ok(json!({ "file": file, "replication": replication }))
    }
}
