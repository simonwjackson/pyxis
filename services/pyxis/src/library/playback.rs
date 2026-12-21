//! Playback of replicated tracks on this core (U72a).
//!
//! A track's upstream references (plugin id, external id) replicate with its album; its
//! candidates do not, because they are derived from this core's plugins. When an album
//! value is projected, this core registers a plugin candidate for every reference whose
//! plugin is installed here, through the media module's candidate API, exactly as a local
//! source read does. Credentials never move: a plugin that is missing here yields no
//! candidate, and the track reports unavailable. Registering is idempotent.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use super::fact::{AlbumFact, SourceFact};
use super::{Library, LibraryError};
use crate::db::schema;
use crate::db::store::AccountId;
use crate::media::{CandidateMetadata, Fidelity, Media, PluginCandidateInput};
use crate::plugins::host::PluginHost;

/// What a core needs to make replicated tracks playable with its own plugins.
#[derive(Clone)]
pub struct Playback {
    pub media: Media,
    pub plugins: PluginHost,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandidateRow {
    track_id: String,
    #[serde(default)]
    plugin_id: Option<String>,
    #[serde(default)]
    external_id: Option<String>,
}

impl Library {
    /// Let projection register candidates for installed plugins.
    pub fn with_playback(mut self, media: Media, plugins: PluginHost) -> Self {
        self.playback = Some(Playback { media, plugins });
        self
    }

    /// The upstream references of every track this core can play from a plugin.
    pub(crate) fn plugin_sources(
        &self,
        account: &AccountId,
    ) -> Result<BTreeMap<String, Vec<SourceFact>>, LibraryError> {
        let mut out: BTreeMap<String, BTreeSet<SourceFact>> = BTreeMap::new();
        for row in self
            .store
            .list::<CandidateRow>(schema::TRACK_CANDIDATES, account)?
        {
            if let (Some(plugin_id), Some(external_id)) = (row.plugin_id, row.external_id) {
                out.entry(row.track_id).or_default().insert(SourceFact {
                    plugin_id,
                    external_id,
                });
            }
        }
        Ok(out
            .into_iter()
            .map(|(track, sources)| (track, sources.into_iter().take(16).collect()))
            .collect())
    }

    /// Register a candidate for each replicated reference whose plugin is installed here.
    /// Returns how many inputs were offered; the candidate API skips existing ones.
    pub fn ensure_replicated_candidates(
        &self,
        account: &AccountId,
        fact: &AlbumFact,
    ) -> Result<usize, LibraryError> {
        let Some(playback) = &self.playback else {
            return Ok(0);
        };
        let installed: BTreeSet<String> =
            playback.plugins.list().into_iter().map(|p| p.id).collect();
        let inputs: Vec<(String, PluginCandidateInput, CandidateMetadata)> = fact
            .tracks
            .iter()
            .flat_map(|track| {
                track
                    .sources
                    .iter()
                    .filter(|source| installed.contains(&source.plugin_id))
                    .map(move |source| (track, source))
            })
            .map(|(track, source)| {
                (
                    track.id.clone(),
                    PluginCandidateInput {
                        plugin_id: source.plugin_id.clone(),
                        external_id: source.external_id.clone(),
                        format: None,
                        fidelity: Fidelity {
                            lossless: false,
                            bitrate_kbps: None,
                            sample_rate_hz: None,
                        },
                    },
                    CandidateMetadata {
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        album_title: Some(fact.title.clone()),
                        duration_ms: track.duration_ms,
                    },
                )
            })
            .collect();
        let offered = inputs.len();
        if offered > 0 {
            playback
                .media
                .ensure_plugin_candidates(account, inputs, "federation")
                .map_err(|e| LibraryError::Corrupt(format!("candidate registration: {e}")))?;
        }
        Ok(offered)
    }
}
