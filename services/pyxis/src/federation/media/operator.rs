//! Operator commands of the media mirror: `media` (what this core holds, offers and wants)
//! and `media-permit` (grant or take back copy permission for one original, D70).

use serde_json::{json, Value};

use crate::db::store::AccountId;
use crate::federation::engine::{Engine, Fault};
use crate::media::MediaFileStatus;

const ACTOR: &str = "operator:federation";

impl Engine {
    fn media_binding(&self, local: &str) -> Result<crate::federation::records::AccountKey, Fault> {
        self.read(|s| s.binding_for_local(local).map(|b| b.account))
            .ok_or_else(|| format!("account '{local}' is not federated"))
    }

    pub(crate) fn media_status(
        &self,
        local: &str,
        evidence: &crate::federation::sync::confirmation::Evidence,
    ) -> Result<Value, Fault> {
        let account = self.media_binding(local)?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let files = mirror
            .media
            .held_files(&AccountId::new(local))
            .map_err(|e| e.to_string())?;
        let (mut plan, _) = self.media_plan(&account);
        evidence.select(self, &account, &mut plan);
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
                    "evidence": f.provenance_evidence,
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
            "fallback": plan.fallback,
            "wanted": wanted,
            "stale": plan.stale.len(),
            "forbidden": plan.forbidden.iter().collect::<Vec<_>>(),
            "withdrawn": plan.withdrawn.len(),
            "conflicts": plan.conflicts.iter().collect::<Vec<_>>(),
            // D110: what each member advertises, and this core's own configuration.
            "capabilities": plan.capabilities.iter().map(|(node, c)| (node.to_string(), json!(c))).collect::<serde_json::Map<_, _>>(),
            "own": {
                "holdsMedia": mirror.capabilities.holds_media,
                "servesMedia": mirror.capabilities.serves_media,
                "streamsFromPeers": mirror.capabilities.streams_from_peers,
            },
        });
        mirror.describe_transfers(&AccountId::new(local), &mut status);
        status["pins"] = self.media_pins_view(local, &plan);
        // D158: this core's storage setting, what media takes, and what the setting holds back.
        status["storage"] = json!(self.media_storage()?);
        Ok(status)
    }

    /// One file (`file`) or every original of one provenance kind (`provenance`).
    pub(crate) fn media_permit(
        &self,
        local: &str,
        file: Option<String>,
        provenance: Option<String>,
        permit: bool,
        dry_run: bool,
    ) -> Result<Value, Fault> {
        self.media_binding(local)?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let account = AccountId::new(local);
        let answer = match (file, provenance) {
            (Some(file), None) if !dry_run => {
                let replication = mirror
                    .media
                    .set_permission(&account, &file, permit, ACTOR)
                    .map_err(|e| e.to_string())?;
                json!({ "file": file, "replication": replication })
            }
            (None, Some(kind)) => {
                let changes = mirror
                    .media
                    .set_permission_by_kind(&account, &kind, permit, dry_run, ACTOR)
                    .map_err(|e| e.to_string())?;
                json!({
                    "provenance": kind,
                    "dryRun": dry_run,
                    "files": changes.len(),
                    "bytes": changes.iter().map(|c| c.bytes).sum::<u64>(),
                    "changes": changes,
                })
            }
            _ => return Err("name exactly one of file or provenance (dry run: provenance)".into()),
        };
        if !dry_run {
            self.wake.notify_one();
        }
        Ok(answer)
    }
}

impl Engine {
    /// Each pin of one account, what it selects, and the bytes its wanted versions were short
    /// by when last tried: a pin that does not fit says so (D112).
    fn media_pins_view(&self, local: &str, plan: &super::plan::Plan) -> Value {
        let Some(mirror) = self.mirror() else {
            return json!([]);
        };
        let targets = self.media_targets(local);
        let short = mirror.short_for(local);
        let me = self.id();
        let rows: Vec<Value> = targets
            .pins
            .iter()
            .map(|(pin, selected)| {
                let short_by: u64 = plan
                    .wanted(&me)
                    .filter(|o| {
                        selected.tracks.contains(&o.manifest.track)
                            || selected
                                .versions
                                .contains(&(o.origin.to_string(), o.manifest.version.clone()))
                    })
                    .filter_map(|o| short.get(&o.manifest.version))
                    .sum();
                json!({
                    "kind": pin.kind,
                    "id": pin.id,
                    "tracks": selected.tracks.len(),
                    "fits": short_by == 0,
                    "shortBytes": short_by,
                })
            })
            .collect();
        json!(rows)
    }

    /// Add or remove one pin of this core (D112).
    pub(crate) fn media_pin(
        &self,
        local: &str,
        kind: &str,
        id: &str,
        pinned: bool,
    ) -> Result<Value, Fault> {
        self.media_binding(local)?;
        let mirror = self.mirror().ok_or("the media mirror is not running")?;
        let kind = super::pins::PinKind::parse(kind)
            .ok_or("kind must be album, artist, playlist, shelf or version")?;
        let pin = super::pins::Pin {
            account: local.into(),
            kind,
            id: id.into(),
        };
        let changed = mirror
            .pins
            .set(pin, pinned)
            .map_err(|e| format!("pins: {e}"))?;
        self.wake.notify_one();
        Ok(json!({ "kind": kind, "id": id, "pinned": pinned, "changed": changed }))
    }
}
