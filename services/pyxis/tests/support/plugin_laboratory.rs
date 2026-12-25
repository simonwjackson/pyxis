//! Configurable real plugin process used by the host acceptance suite.
//!
//! It speaks the exact public protocol. Behavior comes from environment variables so the
//! same implementation can be healthy, mismatched, slow or crash-prone without separate
//! faux plugin types.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use pyxis::plugins::protocol::{
    PluginCallOutcome, PluginCapability, PluginFailure, PluginHandshakeOutcome, PluginManifest,
    PluginRequest, PluginRequestEnvelope, PluginResponse, PluginResponseEnvelope, PluginValue,
    SourceFeatures, StationSeedKind, PLUGIN_PROTOCOL_VERSION,
};

fn main() -> anyhow::Result<()> {
    let id = std::env::var("PYXIS_LAB_ID").unwrap_or_else(|_| "laboratory".into());
    let behavior = std::env::var("PYXIS_LAB_BEHAVIOR").unwrap_or_else(|_| "ready".into());
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    let mut stdout = io::stdout().lock();

    let handshake = next_request(&mut lines)?;
    let PluginRequest::Handshake(_) = handshake.request else {
        anyhow::bail!("first request was not a handshake");
    };
    let capability = std::env::var("PYXIS_LAB_CAPABILITY")
        .ok()
        .and_then(|value| PluginCapability::parse(&value))
        .unwrap_or(PluginCapability::Source);
    let reads: BTreeMap<String, PluginValue> =
        serde_json::from_str(&std::env::var("PYXIS_LAB_READS").unwrap_or_else(|_| "{}".into()))?;
    let manifest = PluginManifest {
        id: id.clone(),
        name: format!("Laboratory {id}"),
        version: "1.0.0".into(),
        protocol_version: if behavior == "mismatch" {
            PLUGIN_PROTOCOL_VERSION + 1
        } else {
            PLUGIN_PROTOCOL_VERSION
        },
        capabilities: vec![capability],
        // A required field makes the core report the source as not set up while the
        // account has no configuration on that core.
        config_schema: PluginValue::Object(
            std::env::var("PYXIS_LAB_REQUIRE_CONFIG")
                .map(|field| {
                    let required = PluginValue::Array(vec![PluginValue::String(field)]);
                    BTreeMap::from([("required".to_string(), required)])
                })
                .unwrap_or_default(),
        ),
        source: declared_seed_kinds()
            .or_else(|| (!reads.is_empty()).then(Vec::new))
            .map(|station_seed_kinds| SourceFeatures {
                station_seed_kinds,
                operations: reads.keys().cloned().collect(),
            }),
    };
    send(
        &mut stdout,
        PluginResponseEnvelope {
            id: handshake.id,
            response: PluginResponse::Handshake(PluginHandshakeOutcome::Ready(manifest)),
        },
    )?;

    if behavior == "mismatch" {
        return Ok(());
    }
    if behavior == "stop-reading" {
        std::thread::sleep(Duration::from_secs(4));
    }
    if behavior == "crash-after-handshake" {
        std::process::exit(23);
    }

    let mut stream_resolutions = 0_u32;
    let mut output_transport = "STOPPED".to_string();
    let mut output_stream_url: Option<String> = None;
    let mut output_position_ms = 12_000;
    let mut output_volume: Option<u64> = None;
    for line in lines {
        let envelope: PluginRequestEnvelope = serde_json::from_str(&line?)?;
        let PluginRequest::CapabilityCall(call) = envelope.request else {
            anyhow::bail!("received a second handshake");
        };

        match behavior.as_str() {
            "hang" => std::thread::sleep(Duration::from_secs(10)),
            "oversized" => {
                stdout.write_all(&vec![b'x'; 1024 * 1024 + 1])?;
                stdout.write_all(b"\n")?;
                stdout.flush()?;
                continue;
            }
            "crash-once" => {
                let marker = PathBuf::from(std::env::var("PYXIS_LAB_MARKER")?);
                if !marker.exists() {
                    std::fs::write(marker, b"crashed")?;
                    std::process::exit(24);
                }
            }
            _ => {}
        }

        if let Ok(path) = std::env::var("PYXIS_LAB_CALL_LOG") {
            let line = format!(
                "{}|{}\n",
                call.operation,
                serde_json::to_string(&call.input)?
            );
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?
                .write_all(line.as_bytes())?;
        }

        let config_value = match required_config(&call.config) {
            Ok(value) => value,
            Err(failure) => {
                let response =
                    PluginResponse::CapabilityCall(PluginCallOutcome::Unavailable(failure));
                send(
                    &mut stdout,
                    PluginResponseEnvelope {
                        id: envelope.id,
                        response,
                    },
                )?;
                continue;
            }
        };

        if let Some(result) = reads.get(&call.operation) {
            send(
                &mut stdout,
                PluginResponseEnvelope {
                    id: envelope.id,
                    response: PluginResponse::CapabilityCall(PluginCallOutcome::Ready(
                        result.clone(),
                    )),
                },
            )?;
            continue;
        }
        let mut value = BTreeMap::new();
        let group_result = (call.operation == "group.set")
            .then(|| std::env::var("PYXIS_LAB_GROUP_RESULT_FILE").ok())
            .flatten()
            .filter(|path| std::path::Path::new(path).exists());
        let topology_override = group_result
            .or_else(|| std::env::var("PYXIS_LAB_OUTPUT_TOPOLOGY_FILE").ok())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        if matches!(call.operation.as_str(), "discover" | "group.set")
            && capability == PluginCapability::Output
            && topology_override.is_some()
        {
            if let Some(PluginValue::Object(topology)) = topology_override.map(PluginValue::from) {
                value = topology;
            }
        } else if matches!(call.operation.as_str(), "discover" | "group.set")
            && capability == PluginCapability::Output
        {
            let mut room = BTreeMap::new();
            room.insert("id".into(), PluginValue::String("RINCON_TEST".into()));
            room.insert("name".into(), PluginValue::String("Test Room".into()));
            room.insert("address".into(), PluginValue::String("192.168.1.20".into()));
            room.insert(
                "locationUrl".into(),
                PluginValue::String("http://192.168.1.20:1400/xml/device_description.xml".into()),
            );
            room.insert("coordinator".into(), PluginValue::Bool(true));
            let mut group = BTreeMap::new();
            group.insert("id".into(), PluginValue::String("group-test".into()));
            group.insert(
                "coordinatorId".into(),
                PluginValue::String("RINCON_TEST".into()),
            );
            group.insert(
                "coordinatorName".into(),
                PluginValue::String("Test Room".into()),
            );
            group.insert(
                "rooms".into(),
                PluginValue::Array(vec![PluginValue::Object(room)]),
            );
            value.insert(
                "groups".into(),
                PluginValue::Array(vec![PluginValue::Object(group)]),
            );
            value.insert("refreshedAt".into(), PluginValue::Unsigned(1));
            value.insert("authoritative".into(), PluginValue::Bool(true));
        }
        if capability == PluginCapability::Output {
            if call.operation == "discover" {
                if let Some(gate) = std::env::var_os("PYXIS_LAB_DISCOVERY_GATE")
                    .filter(|p| std::path::Path::new(p).exists())
                {
                    let socket = std::os::unix::net::UnixStream::connect(gate)?;
                    std::io::Read::read_exact(&mut &socket, &mut [0u8])?;
                }
            }
            if call.operation == "transport.seek" {
                let seek_behavior = std::env::var("PYXIS_LAB_SEEK_BEHAVIOR_FILE")
                    .ok()
                    .and_then(|path| std::fs::read_to_string(path).ok())
                    .unwrap_or_default();
                if seek_behavior.trim() == "refused" {
                    send(
                        &mut stdout,
                        PluginResponseEnvelope {
                            id: envelope.id,
                            response: PluginResponse::CapabilityCall(
                                PluginCallOutcome::Unavailable(PluginFailure {
                                    code: "output.seekRefused".into(),
                                    message: "renderer refused seek".into(),
                                    retryable: false,
                                }),
                            ),
                        },
                    )?;
                    continue;
                }
                if seek_behavior.trim() != "ignored" {
                    if let PluginValue::Object(input) = &call.input {
                        if let Some(position) = input.get("positionMs") {
                            if let Some(position) =
                                serde_json::Value::from(position.clone()).as_u64()
                            {
                                output_position_ms = position;
                            }
                        }
                    }
                }
            }
            if call.operation == "transport.play" {
                if let Ok(path) = std::env::var("PYXIS_LAB_OUTPUT_STATE_FILE") {
                    std::fs::write(path, "")?;
                }
                if let Ok(path) = std::env::var("PYXIS_LAB_PLAY_POSITION_FILE") {
                    output_position_ms = std::fs::read_to_string(path)
                        .ok()
                        .and_then(|text| text.trim().parse().ok())
                        .unwrap_or(12_000);
                }
                if let PluginValue::Object(input) = &call.input {
                    if let Some(PluginValue::String(stream_url)) = input.get("streamUrl") {
                        output_stream_url = Some(stream_url.clone());
                    }
                }
            }
            if call.operation == "volume.set" {
                if let PluginValue::Object(input) = &call.input {
                    if let Some(volume) = input.get("volume") {
                        let requested = serde_json::Value::from(volume.clone()).as_u64();
                        if let Some(refused) = std::env::var_os("PYXIS_LAB_VOLUME_REFUSAL")
                            .and_then(|path| std::fs::read_to_string(path).ok())
                            .and_then(|s| s.trim().parse().ok())
                        {
                            if requested == Some(refused) {
                                send(
                                    &mut stdout,
                                    PluginResponseEnvelope {
                                        id: envelope.id,
                                        response: PluginResponse::CapabilityCall(
                                            PluginCallOutcome::Unavailable(PluginFailure {
                                                code: "output.volumeRefused".into(),
                                                message: "volume write refused".into(),
                                                retryable: true,
                                            }),
                                        ),
                                    },
                                )?;
                                continue;
                            }
                        }
                        output_volume = requested;
                    }
                }
            }
            output_transport = match call.operation.as_str() {
                "transport.play" => "PLAYING".into(),
                "transport.pause" => "PAUSED_PLAYBACK".into(),
                "transport.stop" => "STOPPED".into(),
                _ => output_transport,
            };
        }
        if call.operation == "stream.profile" && capability == PluginCapability::Output {
            value.insert(
                "preferredFormats".into(),
                PluginValue::Array(vec![PluginValue::String("mp3".into())]),
            );
        }
        if call.operation == "transport.state" && capability == PluginCapability::Output {
            if let Ok(path) = std::env::var("PYXIS_LAB_OUTPUT_STATE_FILE") {
                if let Some(state) = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                {
                    if let Some(transport) = state["state"].as_str() {
                        output_transport = transport.into();
                    }
                    if let Some(position) = state["positionMs"].as_u64() {
                        output_position_ms = position;
                    }
                    // Another app, or the speaker itself, changed what is loaded or how loud.
                    if let Some(stream_url) = state["streamUrl"].as_str() {
                        output_stream_url = Some(stream_url.into());
                    }
                    if let Some(volume) = state["volume"].as_u64() {
                        output_volume = Some(volume);
                    }
                }
            }
            if let Some(volume) = output_volume {
                value.insert("volume".into(), PluginValue::Unsigned(volume));
            }
            value.insert(
                "state".into(),
                PluginValue::String(output_transport.clone()),
            );
            value.insert(
                "positionMs".into(),
                PluginValue::Unsigned(output_position_ms),
            );
            value.insert("durationMs".into(), PluginValue::Unsigned(180_000));
            if let Some(stream_url) = &output_stream_url {
                value.insert("streamUrl".into(), PluginValue::String(stream_url.clone()));
            }
        }
        // A source plugin need not implement every search kind. Answering the way the SDK
        // answers a missing handler lets the core prove that an unimplemented kind is not
        // reported to clients as a provider failure.
        let unimplemented = match call.operation.as_str() {
            "playlist.search" => true,
            "artist.search" => std::env::var("PYXIS_LAB_ARTIST").is_err(),
            "album.search" => std::env::var("PYXIS_LAB_ALBUM").is_err(),
            // Station list is configured separately from the rest so a test can build the
            // shape of a source whose stations are derived from a seed and never listed.
            "station.list" => std::env::var("PYXIS_LAB_STATION_LIST").is_err(),
            "station.search" | "station.create" | "station.next" => {
                std::env::var("PYXIS_LAB_STATION").is_err()
            }
            _ => false,
        };
        if unimplemented {
            send(
                &mut stdout,
                PluginResponseEnvelope {
                    id: envelope.id,
                    response: PluginResponse::CapabilityCall(PluginCallOutcome::Unavailable(
                        PluginFailure {
                            code: "capability.unknownOperation".into(),
                            message: format!(
                                "capability 'source' does not implement '{}'",
                                call.operation
                            ),
                            retryable: false,
                        },
                    )),
                },
            )?;
            continue;
        }
        // A provider the test holds: each search kind says it was asked, then answers only
        // once the test opens that kind, so the test decides when each answer arrives.
        if call.operation.ends_with("search") {
            if let Ok(gate) = std::env::var("PYXIS_LAB_SEARCH_GATE") {
                let gate = std::path::Path::new(&gate);
                std::fs::write(gate.join(format!("{id}.{}.asked", call.operation)), b"")?;
                let open = gate.join(format!("{}.open", call.operation));
                while !open.exists() {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        let incoming_cursor = match &call.input {
            PluginValue::Object(input) => input.get("cursor"),
            _ => None,
        };
        // Only the exact continuation issued by this operation selects the second page.
        if matches!(
            call.operation.as_str(),
            "search" | "album.search" | "artist.search"
        ) {
            if let Ok(prefix) = std::env::var("PYXIS_LAB_CONTINUATION") {
                let continuation = PluginValue::String(format!("{prefix}:{}", call.operation));
                match incoming_cursor {
                    None => {
                        value.insert("cursor".into(), continuation);
                    }
                    Some(cursor) => assert_eq!(cursor, &continuation),
                }
            }
        }
        if call.operation == "search" {
            if let Ok(search) = std::env::var("PYXIS_LAB_SEARCH") {
                let fields: Vec<_> = search.split('|').collect();
                if matches!(fields.len(), 2 | 4) {
                    let duration_ms = fields
                        .get(3)
                        .map(|value| value.parse::<u64>())
                        .transpose()?;
                    let tracks = copies()
                        .into_iter()
                        .map(|copy| {
                            let mut track = BTreeMap::new();
                            track.insert("source".into(), PluginValue::String(id.clone()));
                            track.insert(
                                "externalId".into(),
                                PluginValue::String(format!("laboratory-track{copy}")),
                            );
                            track.insert("title".into(), PluginValue::String(fields[0].into()));
                            track.insert("artist".into(), PluginValue::String(fields[1].into()));
                            if let Some(album) = fields.get(2) {
                                track.insert("album".into(), PluginValue::String((*album).into()));
                            }
                            if let Some(duration_ms) = duration_ms {
                                track.insert(
                                    "durationMs".into(),
                                    PluginValue::Unsigned(duration_ms),
                                );
                            }
                            PluginValue::Object(track)
                        })
                        .collect();
                    value.insert("tracks".into(), PluginValue::Array(tracks));
                }
            }
        }
        if call.operation == "artist.search" {
            if let Ok(artist) = std::env::var("PYXIS_LAB_ARTIST") {
                let fields: Vec<_> = artist.split('|').collect();
                if fields.len() == 2 {
                    let artists = copies()
                        .into_iter()
                        .map(|copy| {
                            let mut summary = BTreeMap::new();
                            summary.insert(
                                "externalId".into(),
                                PluginValue::String(format!("{}{copy}", fields[0])),
                            );
                            summary.insert("name".into(), PluginValue::String(fields[1].into()));
                            PluginValue::Object(summary)
                        })
                        .collect();
                    value.insert("artists".into(), PluginValue::Array(artists));
                }
            }
        }
        if call.operation == "album.search" {
            if let Ok(album) = std::env::var("PYXIS_LAB_ALBUM") {
                let fields: Vec<_> = album.split('|').collect();
                if fields.len() == 3 {
                    let albums = copies()
                        .into_iter()
                        .map(|copy| {
                            let mut summary = BTreeMap::new();
                            summary.insert(
                                "externalId".into(),
                                PluginValue::String(format!("{}{copy}", fields[0])),
                            );
                            summary.insert("title".into(), PluginValue::String(fields[1].into()));
                            summary.insert("artist".into(), PluginValue::String(fields[2].into()));
                            PluginValue::Object(summary)
                        })
                        .collect();
                    value.insert("albums".into(), PluginValue::Array(albums));
                }
            }
        }
        if call.operation == "album.get" && behavior == "album-permanent" {
            send(
                &mut stdout,
                PluginResponseEnvelope {
                    id: envelope.id,
                    response: PluginResponse::CapabilityCall(PluginCallOutcome::Unavailable(
                        PluginFailure {
                            code: "album.permanent".into(),
                            message: "album cannot be loaded".into(),
                            retryable: false,
                        },
                    )),
                },
            )?;
            continue;
        }
        if call.operation == "album.get" {
            if let Ok(album) = std::env::var("PYXIS_LAB_ALBUM") {
                let fields: Vec<_> = album.split('|').collect();
                if fields.len() == 3 {
                    value.insert("externalId".into(), PluginValue::String(fields[0].into()));
                    value.insert("title".into(), PluginValue::String(fields[1].into()));
                    value.insert("artist".into(), PluginValue::String(fields[2].into()));
                    if let Ok(artwork_url) = std::env::var("PYXIS_LAB_ARTWORK_URL") {
                        value.insert("artworkUrl".into(), PluginValue::String(artwork_url));
                    }
                    let mut track = BTreeMap::new();
                    track.insert(
                        "externalId".into(),
                        PluginValue::String("album-track".into()),
                    );
                    track.insert("title".into(), PluginValue::String("Track One".into()));
                    track.insert("artist".into(), PluginValue::String(fields[2].into()));
                    track.insert("trackNumber".into(), PluginValue::Unsigned(1));
                    let tracks = if std::env::var("PYXIS_LAB_ALBUM_MODE").as_deref()
                        == Ok("duplicate-track")
                    {
                        vec![
                            PluginValue::Object(track.clone()),
                            PluginValue::Object(track),
                        ]
                    } else {
                        vec![PluginValue::Object(track)]
                    };
                    value.insert("tracks".into(), PluginValue::Array(tracks));
                }
            }
        }
        if call.operation.starts_with("station.") && behavior == "station-unavailable" {
            send(
                &mut stdout,
                PluginResponseEnvelope {
                    id: envelope.id,
                    response: PluginResponse::CapabilityCall(PluginCallOutcome::Unavailable(
                        PluginFailure {
                            code: "station.unavailable".into(),
                            message: "stations cannot be read".into(),
                            retryable: true,
                        },
                    )),
                },
            )?;
            continue;
        }
        if matches!(call.operation.as_str(), "station.list" | "station.search") {
            let configured = if call.operation == "station.list" {
                std::env::var("PYXIS_LAB_STATION_LIST").ok()
            } else {
                std::env::var("PYXIS_LAB_STATION").ok()
            };
            if let Some(station) = configured {
                let fields: Vec<_> = station.split('|').collect();
                if fields.len() == 2 {
                    let stations = copies()
                        .into_iter()
                        .map(|copy| {
                            let mut summary = BTreeMap::new();
                            summary.insert(
                                "externalId".into(),
                                PluginValue::String(format!("{}{copy}", fields[0])),
                            );
                            let name = match &config_value {
                                Some(by) => format!("{} for {by}", fields[1]),
                                None => fields[1].into(),
                            };
                            summary.insert("name".into(), PluginValue::String(name));
                            PluginValue::Object(summary)
                        })
                        .collect();
                    value.insert("stations".into(), PluginValue::Array(stations));
                }
            }
        }
        if call.operation == "station.create" {
            if let Ok(station) = std::env::var("PYXIS_LAB_STATION") {
                let fields: Vec<_> = station.split('|').collect();
                if fields.len() == 2 {
                    let mut summary = BTreeMap::new();
                    summary.insert("externalId".into(), PluginValue::String(fields[0].into()));
                    summary.insert("name".into(), PluginValue::String(fields[1].into()));
                    value.insert("station".into(), PluginValue::Object(summary));
                }
            }
        }
        if call.operation == "station.next" && std::env::var("PYXIS_LAB_STATION").is_ok() {
            let continuation = PluginValue::String(
                std::env::var("PYXIS_LAB_CONTINUATION")
                    .unwrap_or_else(|_| "laboratory-page-2".into()),
            );
            let tracks = copies()
                .into_iter()
                .map(|copy| {
                    let mut track = BTreeMap::new();
                    track.insert("source".into(), PluginValue::String(id.clone()));
                    track.insert(
                        "externalId".into(),
                        PluginValue::String(format!("station-track{copy}")),
                    );
                    track.insert("title".into(), PluginValue::String("Station Song".into()));
                    track.insert(
                        "artist".into(),
                        PluginValue::String("Station Artist".into()),
                    );
                    PluginValue::Object(track)
                })
                .collect();
            value.insert("tracks".into(), PluginValue::Array(tracks));
            // A first batch offers a continuation; continuing it exhausts the station. That is
            // enough to prove the core issues, binds and retires a cursor.
            match incoming_cursor {
                None => {
                    value.insert("cursor".into(), continuation);
                    value.insert("exhausted".into(), PluginValue::Bool(false));
                }
                Some(cursor) => {
                    assert_eq!(cursor, &continuation);
                    value.insert("exhausted".into(), PluginValue::Bool(true));
                }
            }
        }
        if call.operation == "stream.fetch" {
            if let (Ok(bytes), PluginValue::Object(input)) =
                (std::env::var("PYXIS_LAB_FETCH_BYTES"), &call.input)
            {
                if let Some(PluginValue::String(target_path)) = input.get("targetPath") {
                    std::fs::write(target_path, bytes.as_bytes())?;
                    value.insert("kind".into(), PluginValue::String("local".into()));
                    value.insert(
                        "targetPath".into(),
                        PluginValue::String(target_path.clone()),
                    );
                }
            }
        }
        if call.operation == "upgrade.search" && capability == PluginCapability::Provider {
            let input = std::env::var("PYXIS_LAB_UPGRADE_CANDIDATE").unwrap_or_default();
            let mut candidates = Vec::new();
            for candidate in input.lines() {
                let fields = candidate.split('|').collect::<Vec<_>>();
                if fields.len() == 12 {
                    let mut fidelity = BTreeMap::new();
                    fidelity.insert(
                        "lossless".into(),
                        PluginValue::Bool(fields[6].parse().unwrap_or(false)),
                    );
                    if let Ok(value) = fields[7].parse() {
                        fidelity.insert("bitrateKbps".into(), PluginValue::Unsigned(value));
                    }
                    if let Ok(value) = fields[8].parse() {
                        fidelity.insert("sampleRateHz".into(), PluginValue::Unsigned(value));
                    }
                    let mut result = BTreeMap::new();
                    result.insert("candidateRef".into(), PluginValue::String(fields[0].into()));
                    result.insert("artist".into(), PluginValue::String(fields[1].into()));
                    result.insert("title".into(), PluginValue::String(fields[2].into()));
                    if !fields[3].is_empty() {
                        result.insert("album".into(), PluginValue::String(fields[3].into()));
                    }
                    if let Ok(value) = fields[4].parse() {
                        result.insert("durationMs".into(), PluginValue::Unsigned(value));
                    }
                    result.insert("format".into(), PluginValue::String(fields[5].into()));
                    result.insert("advertisedFidelity".into(), PluginValue::Object(fidelity));
                    result.insert(
                        "sizeBytes".into(),
                        PluginValue::Unsigned(fields[9].parse().unwrap_or(0)),
                    );
                    result.insert(
                        "freeSlot".into(),
                        PluginValue::Bool(fields[10].parse().unwrap_or(false)),
                    );
                    result.insert(
                        "queueLength".into(),
                        PluginValue::Unsigned(fields[11].parse().unwrap_or(0)),
                    );
                    candidates.push(PluginValue::Object(result));
                }
            }
            value.insert("candidates".into(), PluginValue::Array(candidates));
        }
        if call.operation == "upgrade.download" && capability == PluginCapability::Provider {
            if let (Ok(bytes), PluginValue::Object(input)) =
                (std::env::var("PYXIS_LAB_UPGRADE_BYTES"), &call.input)
            {
                if let Some(PluginValue::String(path)) = input.get("destinationPath") {
                    if std::env::var("PYXIS_LAB_UPGRADE_CANDIDATE")
                        .is_ok_and(|s| s.starts_with("stall|"))
                    {
                        std::fs::write(path, b"")?;
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                    std::fs::write(path, bytes.as_bytes())?;
                    value.insert("destinationPath".into(), PluginValue::String(path.clone()));
                    value.insert("bytes".into(), PluginValue::Unsigned(bytes.len() as u64));
                }
            }
        }
        if call.operation == "stream.resolve" {
            if let Ok(first) = std::env::var("PYXIS_LAB_STREAM_URL") {
                let url = if stream_resolutions == 0 {
                    first
                } else {
                    std::env::var("PYXIS_LAB_STREAM_URL_SECOND").unwrap_or(first)
                };
                stream_resolutions += 1;
                value.insert("kind".into(), PluginValue::String("remote".into()));
                value.insert("url".into(), PluginValue::String(url));
                value.insert("headers".into(), PluginValue::Object(BTreeMap::new()));
                // ytmusic's yt-dlp shape by default; Pandora's fixed mp3 shape sets both knobs.
                let format =
                    std::env::var("PYXIS_LAB_STREAM_FORMAT").unwrap_or_else(|_| "webm/opus".into());
                value.insert("format".into(), PluginValue::String(format));
                if let Some(bitrate) = std::env::var("PYXIS_LAB_STREAM_BITRATE_KBPS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                {
                    value.insert("bitrateKbps".into(), PluginValue::Unsigned(bitrate));
                }
                value.insert("lossless".into(), PluginValue::Bool(false));
            }
        }
        if value.is_empty() {
            value.insert("pluginId".into(), PluginValue::String(id.clone()));
            value.insert("operation".into(), PluginValue::String(call.operation));
            value.insert("input".into(), call.input);
        }
        send(
            &mut stdout,
            PluginResponseEnvelope {
                id: envelope.id,
                response: PluginResponse::CapabilityCall(PluginCallOutcome::Ready(
                    PluginValue::Object(value),
                )),
            },
        )?;
    }

    Ok(())
}

/// Seed kinds this laboratory source declares. Absent leaves the manifest silent, which is how
/// a plugin that predates the declaration behaves.
/// A source that needs per-account configuration, as Pandora does: with
/// `PYXIS_LAB_REQUIRE_CONFIG=<field>`, every call fails until the account's configuration
/// holds that field. `Ok(Some(value))`: station names carry it, so a test can tell which
/// edit a core used.
fn required_config(config: &Option<PluginValue>) -> Result<Option<String>, PluginFailure> {
    let Ok(field) = std::env::var("PYXIS_LAB_REQUIRE_CONFIG") else {
        return Ok(None);
    };
    if let Some(PluginValue::Object(config)) = config {
        if let Some(PluginValue::String(value)) = config.get(&field) {
            if !value.is_empty() {
                return Ok(Some(value.clone()));
            }
        }
    }
    Err(PluginFailure {
        code: "laboratory.notConfigured".into(),
        message: format!("Laboratory requires {field} for this account"),
        retryable: false,
    })
}

fn declared_seed_kinds() -> Option<Vec<StationSeedKind>> {
    let declared = std::env::var("PYXIS_LAB_STATION_SEEDS").ok()?;
    Some(
        declared
            .split(',')
            .filter_map(|kind| match kind.trim() {
                "track" => Some(StationSeedKind::Track),
                "playlist" => Some(StationSeedKind::Playlist),
                "album" => Some(StationSeedKind::Album),
                "artist" => Some(StationSeedKind::Artist),
                _ => None,
            })
            .collect(),
    )
}

/// Distinct suffixes for repeated search results. One unsuffixed result keeps every existing
/// expectation intact; a configured count lets a test prove that the core bounds each kind.
fn copies() -> Vec<String> {
    let count = std::env::var("PYXIS_LAB_RESULT_COPIES")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    (0..count)
        .map(|index| {
            if index == 0 {
                String::new()
            } else {
                format!("-{index}")
            }
        })
        .collect()
}

fn next_request(
    lines: &mut impl Iterator<Item = io::Result<String>>,
) -> anyhow::Result<PluginRequestEnvelope> {
    let line = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("stdin closed before handshake"))??;
    Ok(serde_json::from_str(&line)?)
}

fn send(stdout: &mut impl Write, response: PluginResponseEnvelope) -> anyhow::Result<()> {
    serde_json::to_writer(&mut *stdout, &response)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}
