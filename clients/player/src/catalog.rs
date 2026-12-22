//! Every album the player can queue: the library, plus provider albums and songs opened
//! from Search. Playback, MPRIS and the bar read track titles from here, so a provider
//! track plays and shows like a library one without being added to the library.
use crate::core::{wire::Album, SourceRef};
use std::sync::{Arc, RwLock};

/// Provider albums kept at most; the oldest goes first.
const FOUND_LIMIT: usize = 128;

#[derive(Clone, Default)]
pub struct Catalog {
    library: Arc<Vec<Album>>,
    found: Arc<RwLock<Vec<Album>>>,
    all: Arc<RwLock<Arc<Vec<Album>>>>,
}

impl Catalog {
    pub fn new(library: Arc<Vec<Album>>) -> Self {
        Self {
            all: Arc::new(RwLock::new(library.clone())),
            library,
            found: Default::default(),
        }
    }

    pub fn library(&self) -> &Arc<Vec<Album>> {
        &self.library
    }

    /// The library followed by the provider albums, as one snapshot.
    pub fn all(&self) -> Arc<Vec<Album>> {
        self.all.read().unwrap().clone()
    }

    /// Keep a provider album (its id is a SourceRef or a song's own id), replacing an
    /// older copy with the same id.
    pub fn remember(&self, album: Album) {
        let mut found = self.found.write().unwrap();
        found.retain(|a| a.id != album.id);
        found.push(album);
        if found.len() > FOUND_LIMIT {
            let excess = found.len() - FOUND_LIMIT;
            found.drain(..excess);
        }
        let all = self.library.iter().chain(found.iter()).cloned().collect();
        *self.all.write().unwrap() = Arc::new(all);
    }

    /// True for an album the core holds in the library, false for a provider album.
    pub fn in_library(album_id: &str) -> bool {
        SourceRef::decode(album_id).is_none() && !album_id.starts_with(SONG_PREFIX)
    }
}

/// The id of the one-track album that stands for a song played from Search.
pub const SONG_PREFIX: &str = "song:";

#[cfg(test)]
mod tests {
    use super::*;

    fn album(id: &str) -> Album {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "artist": "A", "tags": [], "tracks": [],
            "addedAt": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn remembered_albums_follow_the_library_and_replace_older_copies() {
        let catalog = Catalog::new(Arc::new(vec![album("lib")]));
        let shared = catalog.clone();
        shared.remember(album("source:yt:1"));
        shared.remember(album("source:yt:2"));
        shared.remember(album("source:yt:1"));
        let ids: Vec<_> = catalog.all().iter().map(|a| a.id.clone()).collect();
        assert_eq!(ids, ["lib", "source:yt:2", "source:yt:1"]);
        assert_eq!(catalog.library().len(), 1);
        for i in 0..FOUND_LIMIT + 5 {
            catalog.remember(album(&format!("song:{i}")));
        }
        assert_eq!(catalog.all().len(), 1 + FOUND_LIMIT);
        assert!(Catalog::in_library("lib"));
        assert!(!Catalog::in_library("source:yt:1") && !Catalog::in_library("song:x"));
    }
}
