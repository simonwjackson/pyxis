//! Library calls for real-process federation tests, through the public RPC with the
//! account's device token.

use serde_json::{json, Value};

use super::Core;

impl Core {
    pub fn device(&self, account: &str) -> String {
        self.devices
            .get(account)
            .unwrap_or_else(|| panic!("{} has no device for {account}", self.name))
            .clone()
    }

    pub async fn library(&self, account: &str, tag: &str, payload: Value) -> Value {
        self.rpc(
            json!({ "_tag": tag, "payload": payload }),
            Some(&self.device(account)),
        )
        .await
    }

    /// Add an album with one upstream source and the given track ids.
    pub async fn add_album(&self, account: &str, external: &str, tracks: &[&str]) -> Value {
        let tracks: Vec<Value> = tracks
            .iter()
            .enumerate()
            .map(|(index, id)| {
                json!({ "id": id, "title": format!("Track {index}"), "artist": "Artist", "durationMs": 1000, "trackNumber": index + 1 })
            })
            .collect();
        let added = self
            .library(
                account,
                "library.album.add",
                json!({
                    "title": format!("Album {external}"),
                    "artist": "Artist",
                    "year": 2002,
                    "sourceReference": { "pluginId": "ytmusic", "externalId": external },
                    "tracks": tracks,
                }),
            )
            .await;
        assert_eq!(added["outcome"]["status"], "ready", "{added}");
        added["outcome"]["value"].clone()
    }

    pub async fn albums(&self, account: &str) -> Vec<Value> {
        let listed = self
            .library(account, "library.albums.list", json!({}))
            .await;
        listed["outcome"]["value"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// `(id, successor)` of every tombstone in the account's `library.albums.snapshot`.
    /// An alias is converged on a core once its tombstone names the canonical id.
    pub async fn retired(&self, account: &str) -> Vec<(String, Option<String>)> {
        let snapshot = self
            .library(account, "library.albums.snapshot", json!({}))
            .await;
        snapshot["outcome"]["value"]["retired"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|r| {
                (
                    r["id"].as_str().unwrap_or_default().to_string(),
                    r["successor"].as_str().map(str::to_owned),
                )
            })
            .collect()
    }

    /// `(album id, sorted tags)` for every album of the account.
    pub async fn album_tags(&self, account: &str) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<(String, Vec<String>)> = self
            .albums(account)
            .await
            .iter()
            .map(|a| {
                let mut tags: Vec<String> = a["tags"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| t.as_str().unwrap().to_string())
                    .collect();
                tags.sort();
                (a["id"].as_str().unwrap().to_string(), tags)
            })
            .collect();
        out.sort();
        out
    }

    pub async fn album_command(&self, account: &str, album: &str, command: Value) -> Value {
        self.library(
            account,
            "library.album.command.run",
            json!({ "albumId": album, "command": command }),
        )
        .await
    }

    pub async fn set_tags(&self, account: &str, album: &str, tags: &[&str]) {
        let set = self
            .album_command(
                account,
                album,
                json!({ "_tag": "tags.set", "payload": { "tags": tags } }),
            )
            .await;
        assert_eq!(set["outcome"]["status"], "applied", "{set}");
    }

    pub async fn remove_album(&self, account: &str, album: &str) {
        let removed = self
            .album_command(account, album, json!({ "_tag": "remove", "payload": {} }))
            .await;
        assert_eq!(removed["outcome"]["status"], "removed", "{removed}");
    }

    /// Open conflicts of one domain, as the control socket lists them.
    pub async fn domain_conflicts(&self, account: &str, domain: &str) -> Vec<Value> {
        let listed = self
            .ok(json!({ "op": "conflicts", "account": account }))
            .await;
        listed["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .chain(listed["projection"].as_array().unwrap())
            .filter(|c| c["domain"] == domain)
            .cloned()
            .collect()
    }
}
