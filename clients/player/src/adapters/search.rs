//! Search results and provider albums, adapted into the view models of types.slint.
use super::{album, availability, clock, feed, model};
use crate::catalog::SONG_PREFIX;
use crate::core::{wire, SourceRef};
use crate::{Album, Artist, Feed, FoundAlbum, FoundTrack, SourceFailure};
use slint::ModelRc;
use std::collections::HashSet;

pub struct Results {
    pub albums: ModelRc<FoundAlbum>,
    pub artists: ModelRc<Artist>,
    pub songs: ModelRc<FoundTrack>,
    pub failures: ModelRc<SourceFailure>,
    pub feed: Feed,
    /// The provider songs by id, for `play-search-song`.
    pub found: Vec<wire::Song>,
    /// The cover of each row that has one, to load after the rows show.
    pub art: Vec<Art>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Album,
    Artist,
    Song,
}

/// One row's artwork reference (core-relative or a provider's HTTPS URL).
#[derive(Debug, PartialEq, Eq)]
pub struct Art {
    pub row: Row,
    pub index: usize,
    /// The row's id, so a cover finds its row after the rows were rebuilt.
    pub id: String,
    pub reference: String,
}

fn art(row: Row, index: usize, reference: &Option<String>) -> Option<Art> {
    Some(Art {
        row,
        index,
        id: String::new(),
        reference: reference.clone()?,
    })
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The library album a provider album stands for, matched by title and artist.
fn held<'a>(library: &'a [wire::Album], title: &str, artist: &str) -> Option<&'a wire::Album> {
    library
        .iter()
        .find(|a| same(&a.title, title) && same(&a.artist, artist))
}

fn library_card(a: &wire::Album) -> FoundAlbum {
    FoundAlbum {
        id: a.id.as_str().into(),
        title: a.title.as_str().into(),
        artist: a.artist.as_str().into(),
        year: a.year.unwrap_or_default() as i32,
        in_library: true,
        ..Default::default()
    }
}

/// One search: library albums first (`hits`), then provider albums that the library does
/// not hold. A provider album that is in the library opens the library copy.
pub fn results(hits: Vec<wire::Album>, provider: wire::Search, library: &[wire::Album]) -> Results {
    let mut ids: HashSet<String> = hits.iter().map(|a| a.id.clone()).collect();
    let mut covers: Vec<Art> = Vec::new();
    let mut albums: Vec<FoundAlbum> = Vec::new();
    for own in &hits {
        covers.extend(art(Row::Album, albums.len(), &own.artwork_url));
        albums.push(library_card(own));
    }
    for a in provider.albums {
        if let Some(own) = held(library, &a.title, &a.artist) {
            if ids.insert(own.id.clone()) {
                covers.extend(art(Row::Album, albums.len(), &own.artwork_url));
                albums.push(library_card(own));
            }
            continue;
        }
        covers.extend(art(Row::Album, albums.len(), &a.artwork_url));
        albums.push(FoundAlbum {
            id: SourceRef::new(&a.source_plugin_id, &a.external_id)
                .encode()
                .into(),
            title: a.title.into(),
            artist: a.artist.into(),
            year: a.year.unwrap_or_default() as i32,
            kind: a.release_type.unwrap_or_default().into(),
            source: a.source_plugin_id.into(),
            ..Default::default()
        });
    }
    let artists: Vec<Artist> = provider
        .artists
        .into_iter()
        .enumerate()
        .map(|(i, a)| {
            covers.extend(art(Row::Artist, i, &a.artwork_url));
            a
        })
        .map(|a| Artist {
            id: SourceRef::new(&a.source_plugin_id, &a.external_id)
                .encode()
                .into(),
            source: a.source_plugin_id.into(),
            name: a.name.into(),
            ..Default::default()
        })
        .collect();
    let songs: Vec<FoundTrack> = provider.tracks.iter().map(found_track).collect();
    for (i, t) in provider.tracks.iter().enumerate() {
        covers.extend(art(Row::Song, i, &t.artwork_url));
    }
    for cover in &mut covers {
        cover.id = match cover.row {
            Row::Album => albums[cover.index].id.to_string(),
            Row::Artist => artists[cover.index].id.to_string(),
            Row::Song => songs[cover.index].id.to_string(),
        };
    }
    let mut seen = HashSet::new();
    Results {
        feed: feed(albums.len() + artists.len() + songs.len()),
        albums: model(albums),
        artists: model(artists),
        songs: model(songs),
        failures: model(
            provider
                .failures
                .into_iter()
                .filter(|f| seen.insert(f.plugin_id.clone()))
                .map(|f| SourceFailure {
                    source: f.plugin_id.into(),
                    message: f.failure.message.into(),
                    retryable: f.failure.retryable,
                }),
        ),
        found: provider.tracks,
        art: covers,
    }
}

fn found_track(t: &wire::Song) -> FoundTrack {
    let (avail, place) = availability(&t.playable_format);
    FoundTrack {
        id: t.id.as_str().into(),
        title: t.title.as_str().into(),
        artist: t.artist.as_str().into(),
        album: t.album.clone().unwrap_or_default().into(),
        source: t.source_plugin_id.as_str().into(),
        duration: clock(t.duration_ms),
        avail,
        r#where: place,
        ..Default::default()
    }
}

fn track(song: wire::Song) -> wire::Track {
    wire::Track {
        id: song.id,
        title: song.title,
        artist: song.artist,
        duration_ms: song.duration_ms,
        track_number: song.track_number,
        playable_format: song.playable_format,
    }
}

/// A provider album read with `source.album.get`, as an album the player can open and
/// queue by its tracks' ids. Its id stays the opaque SourceRef the UI opened it with.
pub fn source_album(id: &str, value: wire::SourceAlbum) -> wire::Album {
    wire::Album {
        id: id.into(),
        title: value.title,
        artist: value.artist,
        tags: vec![],
        year: value.year,
        added_at: String::new(),
        artwork_url: value.artwork_url,
        tracks: value.tracks.into_iter().map(track).collect(),
    }
}

/// The one-track album that stands for a song played from Search.
pub fn song_album(song: wire::Song) -> wire::Album {
    wire::Album {
        id: format!("{SONG_PREFIX}{}", song.id),
        title: song.album.clone().unwrap_or_else(|| song.title.clone()),
        artist: song.artist.clone(),
        tags: vec![],
        year: None,
        added_at: String::new(),
        artwork_url: song.artwork_url.clone(),
        tracks: vec![track(song)],
    }
}

/// An artist page: the library's albums by that name, then the provider's albums that the
/// library does not hold, each opening by its SourceRef.
pub fn discography(
    shown: impl Iterator<Item = Album>,
    provider: Vec<wire::SearchAlbum>,
    library: &[wire::Album],
) -> Vec<Album> {
    let mut rows: Vec<Album> = shown.collect();
    let mut ids: HashSet<String> = rows.iter().map(|a| a.id.to_string()).collect();
    for a in provider {
        if let Some(own) = held(library, &a.title, &a.artist) {
            if ids.insert(own.id.clone()) {
                rows.push(album(own));
            }
            continue;
        }
        rows.push(Album {
            id: SourceRef::new(&a.source_plugin_id, &a.external_id)
                .encode()
                .into(),
            title: a.title.into(),
            artist: a.artist.into(),
            year: a.year.unwrap_or_default() as i32,
            ..Default::default()
        });
    }
    rows
}

#[cfg(test)]
mod tests;
