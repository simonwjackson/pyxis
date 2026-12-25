//! Sources that failed, shown beside what the other sources returned. One place for every
//! list that gathers several sources (stations, search): a list that came back with
//! failures shows its rows and one line per failed source, never a refusal of the whole
//! request (D163).
use super::{feed, model};
use crate::core::wire;
use crate::{Feed, SourceFailure, Station};
use slint::ModelRc;
use std::collections::HashSet;

/// Each failed source once, in the words the core wrote for it ("Pandora isn't set up on
/// this core.").
pub fn source_failures(failures: Vec<wire::SourceFailure>) -> ModelRc<SourceFailure> {
    let mut seen = HashSet::new();
    model(
        failures
            .into_iter()
            .filter(|f| seen.insert(f.plugin_id.clone()))
            .map(|f| SourceFailure {
                source: f.plugin_id.into(),
                message: f.failure.message.into(),
                retryable: f.failure.retryable,
            }),
    )
}

/// The stations list as the screens show it: the stations that came back, the feed for
/// them (empty when none did) and a line per source that failed.
pub struct Stations {
    pub feed: Feed,
    pub stations: ModelRc<Station>,
    pub failures: ModelRc<SourceFailure>,
}

pub fn stations(answer: wire::Stations) -> Stations {
    Stations {
        feed: feed(answer.stations.len()),
        stations: model(answer.stations.into_iter().map(super::station)),
        failures: source_failures(answer.failures),
    }
}

#[cfg(test)]
#[path = "failures_tests.rs"]
mod tests;
