//! Pins: what this core keeps no matter what (D112).
//!
//! A pin keeps an album, an artist, a playlist or a shelf on this core. It is local intent of
//! this core, never replicated and never a rule for another core. Pinned tracks copy first
//! and their copies are never evicted. A `version` pin keeps one exact version (origin and
//! version id); a member's pull (D114) leaves one.
//!
//! Pins live in `federation/media-pins.json`, written with a temporary file and a rename.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::store::AccountId;
use crate::library::Library;

const FILE: &str = "media-pins.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinKind {
    Album,
    Artist,
    Playlist,
    Shelf,
    /// `<origin node>/<version>`: one exact version, as a pull asks for it.
    Version,
}

impl PinKind {
    pub fn parse(text: &str) -> Option<PinKind> {
        match text {
            "album" => Some(PinKind::Album),
            "artist" => Some(PinKind::Artist),
            "playlist" => Some(PinKind::Playlist),
            "shelf" => Some(PinKind::Shelf),
            "version" => Some(PinKind::Version),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    /// The local account id.
    pub account: String,
    pub kind: PinKind,
    pub id: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    pins: BTreeSet<Pin>,
}

/// The pins file of one core.
pub struct Pins {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

/// What a pin selects now: its tracks, and exact versions for a version pin.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Selected {
    pub tracks: BTreeSet<String>,
    pub versions: BTreeSet<(String, String)>,
}

impl Pins {
    pub fn new(dir: &Path) -> Pins {
        Pins {
            path: dir.join(FILE),
            lock: std::sync::Mutex::new(()),
        }
    }

    fn load(&self) -> Stored {
        std::fs::read(&self.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, stored: &Stored) -> std::io::Result<()> {
        let dir = self.path.parent().expect("pins file has a directory");
        std::fs::create_dir_all(dir)?;
        let temporary = dir.join(format!(".{FILE}.tmp"));
        std::fs::write(&temporary, serde_json::to_vec(stored)?)?;
        std::fs::File::open(&temporary)?.sync_all()?;
        std::fs::rename(&temporary, &self.path)?;
        std::fs::File::open(dir)?.sync_all()
    }

    /// Add or remove one pin; returns whether anything changed.
    pub fn set(&self, pin: Pin, pinned: bool) -> std::io::Result<bool> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut stored = self.load();
        let changed = if pinned {
            stored.pins.insert(pin)
        } else {
            stored.pins.remove(&pin)
        };
        if changed {
            self.save(&stored)?;
        }
        Ok(changed)
    }

    pub fn list(&self, account: &str) -> Vec<Pin> {
        self.load()
            .pins
            .into_iter()
            .filter(|p| p.account == account)
            .collect()
    }
}

/// What one pin selects in this core's library now. An unknown album, playlist or shelf
/// selects nothing: a pin is intent and may name something not here yet.
pub fn select(library: &Library, pin: &Pin) -> Selected {
    let account = AccountId::new(&pin.account);
    let mut selected = Selected::default();
    match pin.kind {
        PinKind::Album => {
            if let Ok(Some(album)) = library.get_album(&account, &pin.id) {
                selected.tracks = album.tracks.into_iter().map(|t| t.id).collect();
            }
        }
        PinKind::Artist => {
            let name = pin.id.to_lowercase();
            for album in library.list_albums(&account).unwrap_or_default() {
                let whole = album.artist.to_lowercase() == name;
                selected.tracks.extend(
                    album
                        .tracks
                        .into_iter()
                        .filter(|t| whole || t.artist.to_lowercase() == name)
                        .map(|t| t.id),
                );
            }
        }
        PinKind::Playlist => {
            if let Some(playlist) = library
                .list_playlists(&account)
                .unwrap_or_default()
                .into_iter()
                .find(|p| p.id == pin.id)
            {
                selected.tracks = playlist.track_ids.into_iter().collect();
            }
        }
        PinKind::Shelf => {
            selected.tracks = library
                .shelf_track_ids(&account, &pin.id)
                .unwrap_or_default()
                .into_iter()
                .collect();
        }
        PinKind::Version => {
            if let Some((origin, version)) = pin.id.split_once('/') {
                selected.versions.insert((origin.into(), version.into()));
            }
        }
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_kept_per_account_and_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let pins = Pins::new(dir.path());
        let album = Pin {
            account: "a".into(),
            kind: PinKind::Album,
            id: "album-1".into(),
        };
        assert!(pins.set(album.clone(), true).unwrap());
        assert!(!pins.set(album.clone(), true).unwrap(), "already pinned");
        assert_eq!(Pins::new(dir.path()).list("a"), vec![album.clone()]);
        assert!(Pins::new(dir.path()).list("b").is_empty());
        assert!(pins.set(album, false).unwrap());
        assert!(pins.list("a").is_empty());
    }
}
