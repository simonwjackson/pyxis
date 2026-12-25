use super::*;
use crate::Load;
use slint::Model;

fn answer(json: &str) -> wire::Stations {
    serde_json::from_str(json).unwrap()
}

const NOT_SET_UP: &str = r#"{"pluginId":"pandora","failure":{"code":"plugin.notConfigured",
    "message":"Pandora isn't set up on this core.","retryable":false}}"#;

#[test]
fn a_ready_answer_with_no_stations_and_a_failed_source_says_which_and_why() {
    let shown = stations(answer(&format!(
        r#"{{"stations":[],"failures":[{NOT_SET_UP}]}}"#
    )));
    assert_eq!(shown.feed.state, Load::Empty);
    assert!(
        shown.feed.message.is_empty(),
        "never a refusal of the request"
    );
    assert_eq!(shown.failures.row_count(), 1);
    let failure = shown.failures.row_data(0).unwrap();
    assert_eq!(failure.message, "Pandora isn't set up on this core.");
    assert_eq!(failure.source, "pandora");
    assert!(!failure.retryable);
}

#[test]
fn the_stations_that_came_back_show_beside_the_source_that_failed() {
    let shown = stations(answer(&format!(
        r#"{{"stations":[
            {{"name":"Drift Radio","sourcePluginId":"ytmusic"}},
            {{"name":"Calm Radio","sourcePluginId":"ytmusic"}}
        ],"failures":[{NOT_SET_UP},{NOT_SET_UP}]}}"#
    )));
    assert_eq!(shown.feed.state, Load::Ready);
    assert_eq!(shown.stations.row_count(), 2);
    assert_eq!(shown.failures.row_count(), 1, "one line per source");
}

/// Every list that gathers several sources shows its failures through `source_failures`
/// (Rust) and `SourceProblems` (Slint). A second copy of either fails here: it is where a
/// list once turned a partial answer into "The core refused this request".
#[test]
fn no_list_shows_source_failures_outside_the_shared_layer() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut copies = Vec::new();
    let mut walk = vec![root.join("src"), root.join("ui")];
    while let Some(dir) = walk.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                walk.push(path);
                continue;
            }
            if name.ends_with("_tests.rs") || name == "tests.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for line in text.lines().map(str::trim) {
                // A view row for a failed source; the wire type and declarations are not.
                let builds_row = line.contains("SourceFailure {")
                    && !line.contains("struct SourceFailure")
                    && !line.contains("wire::SourceFailure");
                let loops_failures = line.starts_with("for ")
                    && line.contains("failures")
                    && line.contains("Problem");
                let refuses_partial = line.contains("failures") && line.contains("Error::Rejected");
                if builds_row || loops_failures || refuses_partial {
                    copies.push(format!("{name}: {line}"));
                }
            }
        }
    }
    copies.sort();
    assert_eq!(
        copies,
        [
            "failures.rs: .map(|f| SourceFailure {",
            "feed.slint: for f in root.failures: Problem {",
        ],
        "show source failures through adapters::source_failures and SourceProblems"
    );
}
