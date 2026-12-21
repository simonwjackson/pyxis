use crate::core::{wire, Error};
use crate::{
    Album, Artist, Avail, Feed, FoundAlbum, FoundTrack, Listen, Load, Shelf, SourceFailure,
    Station, Track,
};
use chrono::{DateTime, NaiveDate};
use slint::{ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};

pub fn model<T: Clone + 'static>(rows: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows.into_iter().collect::<Vec<_>>()))
}

pub fn message(error: Error) -> &'static str {
    match error {
        Error::Session(text) => text,
        Error::Address => "Enter a host name or an HTTP or HTTPS address.",
        Error::Unreachable => "Check the address and your network connection.",
        Error::Timeout => "The core took too long to reply.",
        Error::AuthRequired => {
            "This device is no longer signed in. Forget the core and connect again."
        }
        Error::PairingRequired => "",
        Error::Rejected => "The core refused this request.",
        Error::InvalidCode => "That code is invalid. Check all six digits.",
        Error::ExpiredCode => "That code has expired. Create another code.",
        Error::Defect => "This address did not return a compatible Pyxis response.",
        Error::Storage => "Could not read or save the device settings.",
        Error::NoSources => "No music sources are connected.",
    }
}

pub fn feed(size: usize) -> Feed {
    Feed {
        state: if size == 0 { Load::Empty } else { Load::Ready },
        message: SharedString::default(),
    }
}

pub fn failed(error: Error) -> Feed {
    Feed {
        state: Load::Error,
        message: message(error).into(),
    }
}

pub fn clock(ms: Option<u32>) -> SharedString {
    let Some(ms) = ms else {
        return SharedString::default();
    };
    let secs = ms / 1000;
    format!("{}:{:02}", secs / 60, secs % 60).into()
}

pub fn album(value: &wire::Album) -> Album {
    let length = value
        .tracks
        .iter()
        .try_fold(0u64, |total, t| Some(total + u64::from(t.duration_ms?)));
    Album {
        id: value.id.as_str().into(),
        title: value.title.as_str().into(),
        artist: value.artist.as_str().into(),
        year: value.year.unwrap_or_default() as i32,
        tags: model(value.tags.iter().map(|s| s.as_str().into())),
        track_count: value.tracks.len() as i32,
        length: length
            .map(|ms| format!("{} min", ms / 60_000).into())
            .unwrap_or_default(),
        added: value.added_at.split('T').next().unwrap_or_default().into(),
        ..Default::default()
    }
}

pub fn availability(value: &Option<wire::Format>) -> (Avail, SharedString) {
    use wire::Format::*;
    // The first v4 builds did not report playableFormat. Resolve these tracks at fetch time.
    let Some(value) = value else {
        return (Avail::Fetch, SharedString::default());
    };
    match value {
        Known { format, fidelity } => {
            let mut label = format.to_uppercase();
            if let Some(rate) = fidelity.bitrate_kbps {
                label.push_str(&format!(" {rate} kbps"));
            } else if let Some(hz) = fidelity.sample_rate_hz {
                label.push_str(&format!(" {} kHz", hz as f64 / 1000.0));
            }
            (Avail::Local, label.into())
        }
        AtFetch {} => (Avail::Fetch, SharedString::default()),
        Unrecorded {} => (Avail::Local, "On core".into()),
        Unavailable => (Avail::Unavailable, "Unavailable".into()),
    }
}

pub fn tracks(value: &wire::Album) -> ModelRc<Track> {
    let mut elapsed = 0;
    model(value.tracks.iter().enumerate().map(|(i, t)| {
        let (avail, place) = availability(&t.playable_format);
        let secs = (t.duration_ms.unwrap_or_default() / 1000) as i32;
        let start = elapsed;
        elapsed += secs;
        Track {
            n: t.track_number.unwrap_or(i as u32 + 1) as i32,
            artist: if t.artist == value.artist {
                ""
            } else {
                &t.artist
            }
            .into(),
            title: t.title.as_str().into(),
            duration: clock(t.duration_ms),
            secs,
            start,
            avail,
            r#where: place,
            bookmarked: false,
        }
    }))
}

pub fn matches(expression: &wire::Expression, tags: &[String]) -> bool {
    use wire::Expression::*;
    match expression {
        Tag(t) => tags.contains(t),
        And(terms) => terms.iter().all(|term| matches(term, tags)),
        Or(terms) => terms.iter().any(|term| matches(term, tags)),
        Not(term) => !matches(term, tags),
    }
}

fn describe(expression: &wire::Expression) -> String {
    use wire::Expression::*;
    match expression {
        Tag(t) => t.clone(),
        And(terms) => format!(
            "({})",
            terms.iter().map(describe).collect::<Vec<_>>().join(" and ")
        ),
        Or(terms) => format!(
            "({})",
            terms.iter().map(describe).collect::<Vec<_>>().join(" or ")
        ),
        Not(term) => format!("not {}", describe(term)),
    }
}

pub fn shelf(s: &wire::Shelf, albums: &[wire::Album]) -> Shelf {
    Shelf {
        id: s.id.as_str().into(),
        name: s.name.as_str().into(),
        sort: s.sort.as_str().into(),
        query: describe(&s.tag_expression).into(),
        count: albums
            .iter()
            .filter(|a| matches(&s.tag_expression, &a.tags))
            .count() as i32,
    }
}

pub fn station(s: wire::Station) -> Station {
    Station {
        name: s.name.into(),
        source: s.source_plugin_id.into(),
        ..Default::default()
    }
}

pub fn listens(events: Vec<wire::Event>, albums: &[wire::Album], today: NaiveDate) -> Vec<Listen> {
    let by_id: HashMap<_, _> = albums.iter().map(|a| (&a.id, a)).collect();
    let by_track: HashMap<_, _> = albums
        .iter()
        .flat_map(|a| a.tracks.iter().map(move |t| (&t.id, (a, t))))
        .collect();
    let mut rows = events
        .into_iter()
        .filter_map(|wire::Event::TrackPlayed(e)| {
            let date = DateTime::parse_from_rfc3339(&e.listened_at).ok()?.to_utc();
            let track = by_track.get(&e.track_id);
            let a = e
                .album_id
                .as_ref()
                .and_then(|id| by_id.get(id).copied())
                .or_else(|| track.map(|t| t.0))?;
            let day = match (today - date.date_naive()).num_days() {
                0 => "Today".to_owned(),
                1 => "Yesterday".to_owned(),
                _ => date.format("%a %d").to_string(),
            };
            Some((
                date,
                Listen {
                    album: album(a),
                    day: day.into(),
                    note: track.map(|t| t.1.title.as_str()).unwrap_or_default().into(),
                },
            ))
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|(date, _)| std::cmp::Reverse(*date));
    rows.into_iter().take(20).map(|(_, row)| row).collect()
}

pub struct Results {
    pub albums: ModelRc<FoundAlbum>,
    pub artists: ModelRc<Artist>,
    pub songs: ModelRc<FoundTrack>,
    pub failures: ModelRc<SourceFailure>,
    pub feed: Feed,
}

pub fn results(value: wire::Search, library: &[wire::Album]) -> Results {
    let count = value.albums.len() + value.artists.len() + value.tracks.len();
    let mut seen = HashSet::new();
    Results {
        feed: feed(count),
        albums: model(value.albums.into_iter().map(|a| {
            let found = library.iter().find(|item| {
                item.title == a.title && item.artist == a.artist && item.year == a.year
            });
            FoundAlbum {
                source: a.source_plugin_id.into(),
                title: a.title.into(),
                artist: a.artist.into(),
                year: a.year.unwrap_or_default() as i32,
                kind: a.release_type.unwrap_or_default().into(),
                in_library: found.is_some(),
                id: found.map(|a| a.id.as_str()).unwrap_or_default().into(),
                ..Default::default()
            }
        })),
        artists: model(value.artists.into_iter().map(|a| Artist {
            source: a.source_plugin_id.into(),
            name: a.name.into(),
            ..Default::default()
        })),
        songs: model(value.tracks.into_iter().map(|t| {
            let (avail, place) = availability(&t.playable_format);
            FoundTrack {
                title: t.title.into(),
                artist: t.artist.into(),
                album: t.album.unwrap_or_default().into(),
                source: t.source_plugin_id.into(),
                duration: clock(t.duration_ms),
                avail,
                r#where: place,
                ..Default::default()
            }
        })),
        failures: model(
            value
                .failures
                .into_iter()
                .filter(|f| seen.insert(f.plugin_id.clone()))
                .map(|f| SourceFailure {
                    source: f.plugin_id.into(),
                    message: f.failure.message.into(),
                    retryable: f.failure.retryable,
                }),
        ),
    }
}

#[cfg(test)]
mod tests;
