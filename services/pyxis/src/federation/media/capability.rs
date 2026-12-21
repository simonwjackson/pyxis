//! This core's advertised media capabilities (D110).
//!
//! The flags are local configuration. They reach peers only as this node's own `c/<node>`
//! record, a fact about this core. The generation rises by one whenever the flags differ
//! from the ones last advertised, so returning to earlier flags is a new value that no older
//! record carries. It is kept in `federation/media-capabilities.json`, written with a
//! temporary file and a rename.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::config::Capabilities;
use super::values::Capability;
use crate::federation::records::NodeId;

const FILE: &str = "media-capabilities.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    holds_media: bool,
    serves_media: bool,
    streams_from_peers: bool,
    generation: u64,
}

/// The generation for `flags`: the stored one when the flags are unchanged, else one more,
/// saved before it is used. A lost file starts again at 1, so peers keep the last advertisement
/// they saw until the generation passes it: a stale fact, never a rule.
pub fn generation(dir: &Path, flags: Capabilities) -> u64 {
    let path = dir.join(FILE);
    let stored: Option<Stored> = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let same = stored.is_some_and(|s| {
        s.holds_media == flags.holds_media
            && s.serves_media == flags.serves_media
            && s.streams_from_peers == flags.streams_from_peers
    });
    if let (true, Some(stored)) = (same, stored) {
        return stored.generation;
    }
    let next = Stored {
        holds_media: flags.holds_media,
        serves_media: flags.serves_media,
        streams_from_peers: flags.streams_from_peers,
        generation: stored.map_or(1, |s| s.generation + 1),
    };
    let saved = std::fs::create_dir_all(dir).and_then(|()| {
        let temporary = dir.join(format!(".{FILE}.tmp"));
        std::fs::write(
            &temporary,
            serde_json::to_vec(&next).expect("flags serialize"),
        )?;
        std::fs::File::open(&temporary)?.sync_all()?;
        std::fs::rename(&temporary, &path)
    });
    if let Err(error) = saved {
        tracing::warn!(%error, "media capabilities not saved; advertising them anyway");
    }
    next.generation
}

pub fn advertised(me: NodeId, flags: Capabilities, generation: u64) -> Capability {
    Capability {
        node: me.to_string(),
        generation,
        holds_media: flags.holds_media,
        serves_media: flags.serves_media,
        streams_from_peers: flags.streams_from_peers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_generation_rises_only_when_the_flags_change() {
        let dir = tempfile::tempdir().unwrap();
        let on = Capabilities::default();
        let off = Capabilities {
            holds_media: false,
            ..on
        };
        assert_eq!(generation(dir.path(), on), 1);
        assert_eq!(generation(dir.path(), on), 1);
        assert_eq!(generation(dir.path(), off), 2);
        assert_eq!(
            generation(dir.path(), on),
            3,
            "back to the old flags is new"
        );
    }
}
