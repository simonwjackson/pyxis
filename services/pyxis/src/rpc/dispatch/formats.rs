//! The playable format that track listings state.
//!
//! A listing asks the media module which candidate `/stream` would pick for each track, and
//! states that candidate's recorded format through the same media-type mapping `/stream`
//! uses. A remote candidate has no format until `/stream` resolves it, so it is `atFetch`.

use std::collections::BTreeMap;

use crate::db::store::AccountId;
use crate::media::{media_mime_type, Media, MediaError, ResolveOutcome, ResolvedLocation};
use crate::plugins::host::PluginHost;
use crate::rpc::contract::{RpcFidelity, RpcKnownFormat, RpcPlayableCandidate, RpcPlayableFormat};

/// The formats of one listing's tracks, read with one pass over the account's candidates.
pub(crate) struct TrackFormats(BTreeMap<String, RpcPlayableFormat>);

impl TrackFormats {
    pub(crate) fn read<'a>(
        media: &Media,
        plugins: &PluginHost,
        account: &AccountId,
        track_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, MediaError> {
        let outcomes = media.resolve_many(account, track_ids, &plugins.live_ids())?;
        // D113: a track nothing here plays may play from a member's verified copy. Its
        // bytes come at fetch, so the listing says `atFetch` and names the peer candidate;
        // the offers come from local state, never from a peer.
        let unplayable: Vec<String> = outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, ResolveOutcome::Unavailable))
            .map(|(track_id, _)| track_id.clone())
            .collect();
        let peers = if unplayable.is_empty() {
            BTreeMap::new()
        } else {
            media.peer_offers(account, &unplayable)
        };
        Ok(TrackFormats(
            outcomes
                .into_iter()
                .map(|(track_id, outcome)| {
                    let format = match peers.get(&track_id) {
                        Some(offer) => RpcPlayableFormat::AtFetch(RpcPlayableCandidate {
                            candidate_id: offer.id.clone(),
                        }),
                        None => playable_format(outcome),
                    };
                    (track_id, format)
                })
                .collect(),
        ))
    }

    /// The format of a track that `read` was given. `read` gives every requested id an entry,
    /// so the `Unavailable` default is reached only for an id that was never requested.
    pub(crate) fn of(&self, track_id: &str) -> RpcPlayableFormat {
        self.0
            .get(track_id)
            .cloned()
            .unwrap_or(RpcPlayableFormat::Unavailable)
    }
}

/// States what `/stream` serves for one resolution outcome. `/stream` sends a local
/// candidate's recorded format, and a remote candidate's format only after the plugin
/// resolves it, which is what each case below says.
pub(crate) fn playable_format(outcome: ResolveOutcome) -> RpcPlayableFormat {
    let candidate = match outcome {
        ResolveOutcome::Unavailable => return RpcPlayableFormat::Unavailable,
        ResolveOutcome::Ready(candidate) => candidate,
    };
    let candidate_id = candidate.id;
    match (candidate.location, candidate.format) {
        (ResolvedLocation::Plugin { .. }, _) => {
            RpcPlayableFormat::AtFetch(RpcPlayableCandidate { candidate_id })
        }
        (ResolvedLocation::Local { .. }, None) => {
            RpcPlayableFormat::Unrecorded(RpcPlayableCandidate { candidate_id })
        }
        (ResolvedLocation::Local { .. }, Some(format)) => {
            RpcPlayableFormat::Known(RpcKnownFormat {
                candidate_id,
                content_type: media_mime_type(Some(&format)).to_owned(),
                format,
                fidelity: RpcFidelity {
                    lossless: candidate.fidelity.lossless,
                    bitrate_kbps: candidate.fidelity.bitrate_kbps,
                    sample_rate_hz: candidate.fidelity.sample_rate_hz,
                },
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::media::{Fidelity, ResolvedCandidate};

    fn ready(
        location: ResolvedLocation,
        format: Option<&str>,
        fidelity: Fidelity,
    ) -> ResolveOutcome {
        ResolveOutcome::Ready(ResolvedCandidate {
            id: "candidate-1".into(),
            track_id: "track-1".into(),
            location,
            format: format.map(str::to_owned),
            fidelity,
        })
    }

    fn plugin(plugin_id: &str) -> ResolvedLocation {
        ResolvedLocation::Plugin {
            plugin_id: plugin_id.into(),
            external_id: "external-1".into(),
        }
    }

    fn local() -> ResolvedLocation {
        ResolvedLocation::Local {
            media_file_id: "file-1".into(),
            absolute_path: PathBuf::from("/media/file-1"),
        }
    }

    const NO_FIDELITY: Fidelity = Fidelity {
        lossless: false,
        bitrate_kbps: None,
        sample_rate_hz: None,
    };

    #[test]
    fn remote_candidates_state_their_format_at_fetch_even_with_a_stored_format() {
        let candidate = RpcPlayableCandidate {
            candidate_id: "candidate-1".into(),
        };
        assert_eq!(
            playable_format(ready(plugin("ytmusic"), None, NO_FIDELITY)),
            RpcPlayableFormat::AtFetch(candidate.clone())
        );
        // `/stream` prefers the plugin's resolved format over a stored one, so a stored
        // remote format is not a statement about the bytes.
        assert_eq!(
            playable_format(ready(plugin("pandora"), Some("mp3"), NO_FIDELITY)),
            RpcPlayableFormat::AtFetch(candidate)
        );
    }

    #[test]
    fn local_candidates_state_the_format_and_media_type_stream_sends() {
        let fidelity = Fidelity {
            lossless: true,
            bitrate_kbps: Some(900),
            sample_rate_hz: Some(44_100),
        };
        assert_eq!(
            playable_format(ready(local(), Some("flac"), fidelity)),
            RpcPlayableFormat::Known(RpcKnownFormat {
                candidate_id: "candidate-1".into(),
                format: "flac".into(),
                content_type: media_mime_type(Some("flac")).into(),
                fidelity: RpcFidelity {
                    lossless: true,
                    bitrate_kbps: Some(900),
                    sample_rate_hz: Some(44_100),
                },
            })
        );
        assert_eq!(
            playable_format(ready(local(), None, NO_FIDELITY)),
            RpcPlayableFormat::Unrecorded(RpcPlayableCandidate {
                candidate_id: "candidate-1".into(),
            })
        );
        assert_eq!(
            playable_format(ResolveOutcome::Unavailable),
            RpcPlayableFormat::Unavailable
        );
    }
}
