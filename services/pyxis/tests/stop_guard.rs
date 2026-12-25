//! A search page, a track read or a station batch answers before its candidates are
//! durable; a writer commits them right after (D161). `main` settles them before the store
//! closes. A test that stops a core and opens its store again must do the same, or the new
//! core reads the labels from before the listing and the old one may still write under it.

use std::path::{Path, PathBuf};

/// The RPCs whose tracks are registered after the answer (`register_source_tracks`).
const LISTINGS: [&str; 5] = [
    "source.search.run",
    "source.station.",
    "source.playlist.tracks",
    "source.track.related",
    "source.track.details",
];
const REOPENS: [&str; 3] = ["Store::open(", "AppState::open", "open_existing("];

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// The offset of the first `needle` of `needles` in `text` at or after `from`.
fn first(text: &str, from: usize, needles: &[&str]) -> Option<usize> {
    needles
        .iter()
        .filter_map(|needle| text[from..].find(needle).map(|at| from + at))
        .min()
}

#[test]
fn a_test_that_opens_a_store_again_after_a_listing_settles_its_candidates_first() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut offenders = Vec::new();
    for file in files.iter().filter(|f| !f.ends_with("stop_guard.rs")) {
        let text = std::fs::read_to_string(file).unwrap();
        // One chunk per test: each starts at its attribute.
        for test in text.split("#[tokio::test").flat_map(|t| t.split("#[test]")) {
            let Some(listing) = first(test, 0, &LISTINGS) else {
                continue;
            };
            let Some(reopen) = first(test, listing, &REOPENS) else {
                continue;
            };
            if !test[listing..reopen].contains("settle_candidates") {
                let name = test
                    .split("fn ")
                    .nth(1)
                    .and_then(|rest| rest.split('(').next())
                    .unwrap_or("?");
                offenders.push(format!("{}: {name}", file.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "settle candidates (Media::settle_candidates) before opening the store again: {offenders:#?}"
    );
}
