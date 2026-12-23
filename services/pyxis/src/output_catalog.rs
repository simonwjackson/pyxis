use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::accounts::AuthContext;
use crate::lan_stream::LanStream;
use crate::library::{Library, LibraryError};
use crate::media::{Media, MediaError};
use crate::plugin_credentials::{CredentialError, CredentialVault};
use crate::plugins::host::{PluginCallError, PluginHost};
use crate::sessions::{OutputBinding, Session, SessionCommand, Transport};
use crate::stream::{OutputStreamGrant, OutputStreamTokens};

#[derive(Debug, thiserror::Error)]
pub enum OutputError {
    #[error(transparent)]
    Plugin(#[from] PluginCallError),
    #[error(transparent)]
    Credentials(#[from] CredentialError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    StreamToken(#[from] crate::sealed_tokens::SealError),
    #[error("output plugin returned invalid data: {0}")]
    InvalidOutput(String),
    #[error("output target '{0}' does not exist")]
    UnknownTarget(String),
    #[error("output target is already owned by account '{0}'")]
    TargetInUse(String),
    #[error("the renderer is no longer playing this output session's stream")]
    RendererOwnershipLost,
    #[error("speaker seek failed and rollback failed: {0}")]
    RollbackFailed(String),
    #[error("PYXIS_LAN_STREAM_PORT (or PYXIS_LAN_BASE_URL) must be set before an output can play")]
    LanUrlRequired,
    /// The LAN stream is configured but not bound; the reason names the address.
    #[error("{0}")]
    LanStreamUnavailable(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputRoom {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub address: String,
    pub location_url: String,
    pub coordinator: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputGroup {
    pub id: String,
    pub coordinator_id: String,
    pub coordinator_name: String,
    pub rooms: Vec<OutputRoom>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputTopology {
    pub groups: Vec<OutputGroup>,
    pub refreshed_at: u64,
    pub authoritative: bool,
}

impl OutputTopology {
    pub fn target_ids(&self) -> impl Iterator<Item = String> + '_ {
        self.groups
            .iter()
            .flat_map(|group| group.rooms.iter().map(|room| room.id.clone()))
    }

    pub fn contains(&self, target_id: &str) -> bool {
        self.groups
            .iter()
            .any(|group| group.rooms.iter().any(|room| room.id == target_id))
    }

    pub fn coordinator_of(&self, room_id: &str) -> Option<&str> {
        self.groups
            .iter()
            .find(|group| group.rooms.iter().any(|room| room.id == room_id))
            .map(|group| group.coordinator_id.as_str())
    }

    /// The coordinator each room plays through after `group.set`, as the plugin protocol
    /// defines it: requested rooms join the coordinator; a room left behind in a group
    /// whose coordinator was requested becomes standalone; every other room keeps its
    /// group. Rooms missing from this topology are absent from the result.
    pub fn coordinators_after_group_set(
        &self,
        coordinator_id: &str,
        member_ids: &[String],
    ) -> HashMap<String, String> {
        let desired = member_ids
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(coordinator_id))
            .collect::<HashSet<_>>();
        self.groups
            .iter()
            .flat_map(|group| {
                let dissolved = desired.contains(group.coordinator_id.as_str());
                let desired = &desired;
                group.rooms.iter().map(move |room| {
                    let next = if desired.contains(room.id.as_str()) {
                        coordinator_id
                    } else if dissolved {
                        room.id.as_str()
                    } else {
                        group.coordinator_id.as_str()
                    };
                    (room.id.clone(), next.to_string())
                })
            })
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputEffect {
    pub physical: bool,
    pub commit_position_ms: Option<u64>,
    pub commit_duration_ms: Option<u64>,
    pub rollback_transport: Option<Transport>,
    pub rollback_position_ms: Option<u64>,
    pub rollback_duration_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputTransportState {
    pub state: String,
    #[serde(default)]
    pub position_ms: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub stream_url: Option<String>,
    /// The renderer's own volume, so a change made on the speaker or in another app
    /// reaches the session. Plugins that cannot read it omit it.
    #[serde(default)]
    pub volume: Option<u8>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OutputStreamProfile {
    preferred_formats: Vec<String>,
}

#[derive(Clone)]
pub struct OutputCatalog {
    plugins: PluginHost,
    credentials: CredentialVault,
    library: Library,
    media: Media,
    stream_tokens: OutputStreamTokens,
    lan_stream: LanStream,
    target_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    plugin_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    target_owners: Arc<Mutex<HashMap<String, String>>>,
    active_streams: Arc<Mutex<HashMap<String, (String, blake3::Hash)>>>,
    /// Each room's network address from the latest topology, per `target_key`: the LAN
    /// stream names this host's route to it in stream URLs (D150).
    target_addresses: Arc<Mutex<HashMap<String, String>>>,
}

impl OutputCatalog {
    pub fn new(
        plugins: PluginHost,
        credentials: CredentialVault,
        library: Library,
        media: Media,
        stream_tokens: OutputStreamTokens,
        lan_stream: LanStream,
    ) -> Self {
        OutputCatalog {
            plugins,
            credentials,
            library,
            media,
            stream_tokens,
            lan_stream,
            target_locks: Arc::new(Mutex::new(HashMap::new())),
            plugin_locks: Arc::new(Mutex::new(HashMap::new())),
            target_owners: Arc::new(Mutex::new(HashMap::new())),
            active_streams: Arc::new(Mutex::new(HashMap::new())),
            target_addresses: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// The LAN stream speakers pull from; `api::serve` binds it.
    pub fn lan_stream(&self) -> &LanStream {
        &self.lan_stream
    }

    pub fn serialize_plugin<T>(&self, plugin_id: &str, operation: impl FnOnce() -> T) -> T {
        let start = std::time::Instant::now();
        let lock = self
            .plugin_locks
            .lock()
            .expect("output plugin locks poisoned")
            .entry(plugin_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().expect("output plugin lock poisoned");
        let acquired = std::time::Instant::now();
        let result = operation();
        drop(_guard);
        tracing::debug!(
            plugin_id,
            wait_ms = acquired.duration_since(start).as_millis() as u64,
            held_ms = acquired.elapsed().as_millis() as u64,
            "output plugin lock"
        );
        result
    }

    pub fn serialize_target<T>(&self, output: &OutputBinding, operation: impl FnOnce() -> T) -> T {
        let key = target_key(output);
        let lock = self
            .target_locks
            .lock()
            .expect("output target locks poisoned")
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().expect("output target lock poisoned");
        operation()
    }

    pub fn restore_target_owners(
        &self,
        sessions: &[(crate::db::store::AccountId, Session)],
    ) -> Result<(), OutputError> {
        for (account_id, session) in sessions {
            if let Some(output) = &session.output {
                self.claim_target(account_id, output)?;
                if let Some(hash) = session
                    .stream_digest
                    .as_deref()
                    .and_then(|s| blake3::Hash::from_hex(s).ok())
                {
                    self.active_streams
                        .lock()
                        .expect("output active streams poisoned")
                        .insert(target_key(output), (session.id.clone(), hash));
                }
            }
        }
        Ok(())
    }

    pub fn claim_target(
        &self,
        account_id: &crate::db::store::AccountId,
        output: &OutputBinding,
    ) -> Result<bool, OutputError> {
        let key = target_key(output);
        let mut owners = self
            .target_owners
            .lock()
            .expect("output target owners poisoned");
        match owners.get(&key) {
            Some(owner) if owner != account_id.as_str() => {
                Err(OutputError::TargetInUse(owner.clone()))
            }
            Some(_) => Ok(false),
            None => {
                owners.insert(key, account_id.as_str().to_string());
                Ok(true)
            }
        }
    }

    pub fn release_target(&self, account_id: &crate::db::store::AccountId, output: &OutputBinding) {
        let key = target_key(output);
        let mut owners = self
            .target_owners
            .lock()
            .expect("output target owners poisoned");
        if owners
            .get(&key)
            .is_some_and(|owner| owner == account_id.as_str())
        {
            owners.remove(&key);
            self.active_streams
                .lock()
                .expect("output active streams poisoned")
                .remove(&key);
        }
    }

    pub fn stream_digest(&self, session_id: &str, output: &OutputBinding) -> Option<blake3::Hash> {
        self.active_streams
            .lock()
            .expect("output active streams poisoned")
            .get(&target_key(output))
            .filter(|(owner, _)| owner == session_id)
            .map(|(_, hash)| *hash)
    }

    pub fn stream_belongs_to(
        &self,
        session_id: &str,
        output: &OutputBinding,
        stream_url: Option<&str>,
    ) -> bool {
        let Some(stream_url) = stream_url else {
            return false;
        };
        self.active_streams
            .lock()
            .expect("output active streams poisoned")
            .get(&target_key(output))
            .is_some_and(|(owner, expected)| {
                owner == session_id && expected == &blake3::hash(stream_url.as_bytes())
            })
    }

    pub fn discover(
        &self,
        auth: &AuthContext,
        plugin_id: &str,
    ) -> Result<OutputTopology, OutputError> {
        let value = self.call(auth, plugin_id, "discover", json!({}))?;
        let topology: OutputTopology = serde_json::from_value(value)
            .map_err(|error| OutputError::InvalidOutput(error.to_string()))?;
        validate_topology(&topology)?;
        self.remember_addresses(plugin_id, &topology);
        Ok(topology)
    }

    fn remember_addresses(&self, plugin_id: &str, topology: &OutputTopology) {
        let mut addresses = self
            .target_addresses
            .lock()
            .expect("output target addresses poisoned");
        for room in topology.groups.iter().flat_map(|group| &group.rooms) {
            let output = OutputBinding {
                plugin_id: plugin_id.to_string(),
                target_id: room.id.clone(),
            };
            addresses.insert(target_key(&output), room.address.clone());
        }
    }

    /// The room's address from the latest topology, discovering once when none is known.
    fn target_address(
        &self,
        auth: &AuthContext,
        output: &OutputBinding,
    ) -> Result<Option<String>, OutputError> {
        let known = |catalog: &Self| {
            catalog
                .target_addresses
                .lock()
                .expect("output target addresses poisoned")
                .get(&target_key(output))
                .cloned()
        };
        if let Some(address) = known(self) {
            return Ok(Some(address));
        }
        self.discover(auth, &output.plugin_id)?;
        Ok(known(self))
    }

    pub fn set_group(
        &self,
        auth: &AuthContext,
        plugin_id: &str,
        coordinator_id: &str,
        member_ids: &[String],
    ) -> Result<OutputTopology, OutputError> {
        let value = self.call(
            auth,
            plugin_id,
            "group.set",
            json!({ "coordinatorId": coordinator_id, "memberIds": member_ids }),
        )?;
        let topology: OutputTopology = serde_json::from_value(value)
            .map_err(|error| OutputError::InvalidOutput(error.to_string()))?;
        validate_topology(&topology)?;
        self.remember_addresses(plugin_id, &topology);
        Ok(topology)
    }

    pub(crate) fn ensure_sleep_owner(
        &self,
        id: &str,
        output: &OutputBinding,
        state: &OutputTransportState,
    ) -> Result<(), OutputError> {
        // A stopped renderer can still have another app's URI loaded.
        if state.stream_url.is_some()
            && !self.stream_belongs_to(id, output, state.stream_url.as_deref())
        {
            return Err(OutputError::RendererOwnershipLost);
        }
        self.ensure_stream_owner(id, output, state)
    }

    pub fn fade_volume(
        &self,
        auth: &AuthContext,
        session_id: &str,
        output: &OutputBinding,
        volume: u8,
    ) -> Result<(), OutputError> {
        let state = self.state(auth, output)?;
        self.ensure_sleep_owner(session_id, output, &state)?;
        if state.volume != Some(volume) {
            self.set_volume(auth, output, volume)?;
        }
        Ok(())
    }

    pub fn state(
        &self,
        auth: &AuthContext,
        output: &OutputBinding,
    ) -> Result<OutputTransportState, OutputError> {
        let value = self.call(
            auth,
            &output.plugin_id,
            "transport.state",
            json!({ "targetId": output.target_id }),
        )?;
        serde_json::from_value(value).map_err(|error| OutputError::InvalidOutput(error.to_string()))
    }

    pub fn apply_effect(
        &self,
        auth: &AuthContext,
        session_id: &str,
        output: &OutputBinding,
        current: &Session,
        next: &Session,
        command: &SessionCommand,
    ) -> Result<OutputEffect, OutputError> {
        match command {
            SessionCommand::Seek { position_ms } => {
                let state = self.state(auth, output)?;
                self.ensure_stream_owner(session_id, output, &state)?;
                if !self.stream_belongs_to(session_id, output, state.stream_url.as_deref())
                    || state
                        .duration_ms
                        .is_none_or(|duration| duration == 0 || *position_ms > duration)
                    || state.position_ms.is_none()
                {
                    return Err(OutputError::InvalidOutput(
                        "seek requires this session's loaded stream and known duration/position"
                            .into(),
                    ));
                }
                let sought = self.seek_confirmed(auth, session_id, output, *position_ms);
                let confirmed = match sought {
                    Ok(confirmed) => confirmed,
                    Err(error) => {
                        if let Err(rollback) = self.seek_confirmed(
                            auth,
                            session_id,
                            output,
                            state.position_ms.expect("checked position"),
                        ) {
                            return Err(OutputError::RollbackFailed(format!(
                                "{error}; {rollback}"
                            )));
                        }
                        return Err(error);
                    }
                };
                Ok(OutputEffect {
                    physical: true,
                    commit_position_ms: confirmed.position_ms,
                    commit_duration_ms: confirmed.duration_ms,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                })
            }
            SessionCommand::Play => {
                // Play is the explicit takeover: the listener asked for this session's
                // queue on this target, so a stream another app started is replaced.
                // Every other command, and every automatic path, still refuses it.
                let state = self.state(auth, output)?;
                self.play_session(auth, session_id, output, next)?;
                Ok(OutputEffect {
                    physical: true,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                    ..OutputEffect::default()
                })
            }
            SessionCommand::Pause => {
                let state = self.state(auth, output)?;
                self.ensure_stream_owner(session_id, output, &state)?;
                self.call(
                    auth,
                    &output.plugin_id,
                    "transport.pause",
                    json!({ "targetId": output.target_id }),
                )?;
                Ok(OutputEffect {
                    physical: true,
                    commit_position_ms: state.position_ms,
                    commit_duration_ms: state.duration_ms,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                })
            }
            SessionCommand::Stop | SessionCommand::SleepStop(_) => {
                let state = self.state(auth, output)?;
                if matches!(command, SessionCommand::SleepStop(_)) {
                    self.ensure_sleep_owner(session_id, output, &state)?;
                } else {
                    self.ensure_stream_owner(session_id, output, &state)?;
                }
                self.stop(auth, output)?;

                Ok(OutputEffect {
                    physical: true,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                    ..OutputEffect::default()
                })
            }
            SessionCommand::VolumeSet { volume } => {
                let state = self.state(auth, output)?;
                self.ensure_stream_owner(session_id, output, &state)?;
                self.set_volume(auth, output, *volume)?;
                Ok(OutputEffect {
                    physical: true,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                    ..OutputEffect::default()
                })
            }
            SessionCommand::QueueRemove { .. }
            | SessionCommand::QueueClear
            | SessionCommand::CursorJump { .. }
                if current.transport != Transport::Stopped
                    && next.transport == Transport::Stopped =>
            {
                let state = self.state(auth, output)?;
                self.ensure_stream_owner(session_id, output, &state)?;
                self.stop(auth, output)?;
                Ok(OutputEffect {
                    physical: true,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                    ..OutputEffect::default()
                })
            }
            SessionCommand::SleepSet(_) | SessionCommand::SleepCancel => {
                // End any transient fade before replacing its deadline.
                if current.fading {
                    let state = self.state(auth, output)?;
                    // Disarming is core intent, not permission to change another stream.
                    if self.ensure_sleep_owner(session_id, output, &state).is_err() {
                        return Ok(OutputEffect::default());
                    }
                    self.set_volume(auth, output, current.volume)?;
                    return Ok(OutputEffect {
                        physical: true,
                        ..OutputEffect::default()
                    });
                }
                Ok(OutputEffect::default())
            }
            SessionCommand::QueueAdd { .. }
            | SessionCommand::QueueRemove { .. }
            | SessionCommand::QueueClear
            | SessionCommand::RepeatSet { .. }
            | SessionCommand::ShuffleSet { .. }
            | SessionCommand::CursorJump { .. } => Ok(OutputEffect::default()),
            SessionCommand::TrackEnded => {
                let state = self.state(auth, output)?;
                self.ensure_stream_owner(session_id, output, &state)?;
                if next.transport != Transport::Playing {
                    return Ok(OutputEffect::default());
                }
                let result = self
                    .play_session(auth, session_id, output, next)
                    .and_then(|()| {
                        let confirmed = self.state(auth, output)?;
                        if confirmed.state != "PLAYING"
                            || !self.stream_belongs_to(
                                session_id,
                                output,
                                confirmed.stream_url.as_deref(),
                            )
                            || confirmed.position_ms.is_none_or(|position| position > 2000)
                        {
                            return Err(OutputError::InvalidOutput(
                                "renderer did not confirm next/repeated track".into(),
                            ));
                        }
                        Ok(confirmed)
                    });
                let confirmed = match result {
                    Ok(confirmed) => confirmed,
                    Err(error) => {
                        let mut previous = current.clone();
                        previous.transport = output_transport(&state).unwrap_or(Transport::Stopped);
                        previous.position_ms = state.position_ms.unwrap_or(current.position_ms);
                        if let Err(rollback) =
                            self.restore_session(auth, session_id, output, &previous)
                        {
                            return Err(OutputError::RollbackFailed(format!(
                                "{error}; {rollback}"
                            )));
                        }
                        return Err(error);
                    }
                };
                Ok(OutputEffect {
                    physical: true,
                    commit_position_ms: confirmed.position_ms,
                    commit_duration_ms: confirmed.duration_ms,
                    rollback_transport: output_transport(&state),
                    rollback_position_ms: state.position_ms,
                    rollback_duration_ms: state.duration_ms,
                })
            }
            SessionCommand::PositionReport { .. } => Err(OutputError::InvalidOutput(
                "output sessions accept renderer reports only from the core".into(),
            )),
        }
    }

    fn seek_confirmed(
        &self,
        auth: &AuthContext,
        session_id: &str,
        output: &OutputBinding,
        position_ms: u64,
    ) -> Result<OutputTransportState, OutputError> {
        let before = self.state(auth, output)?;
        if !self.stream_belongs_to(session_id, output, before.stream_url.as_deref()) {
            return Err(OutputError::RendererOwnershipLost);
        }
        self.call(
            auth,
            &output.plugin_id,
            "transport.seek",
            json!({ "targetId": output.target_id, "positionMs": position_ms }),
        )?;
        let confirmed = self.state(auth, output)?;
        if !self.stream_belongs_to(session_id, output, confirmed.stream_url.as_deref())
            || confirmed
                .position_ms
                .is_none_or(|actual| actual.abs_diff(position_ms) > 1000)
        {
            return Err(OutputError::InvalidOutput(
                "renderer did not confirm requested seek".into(),
            ));
        }
        Ok(confirmed)
    }

    fn ensure_stream_owner(
        &self,
        session_id: &str,
        output: &OutputBinding,
        state: &OutputTransportState,
    ) -> Result<(), OutputError> {
        if !matches!(state.state.as_str(), "PLAYING" | "PAUSED_PLAYBACK")
            || self.stream_belongs_to(session_id, output, state.stream_url.as_deref())
        {
            Ok(())
        } else {
            Err(OutputError::RendererOwnershipLost)
        }
    }

    pub fn restore_session(
        &self,
        auth: &AuthContext,
        session_id: &str,
        output: &OutputBinding,
        session: &Session,
    ) -> Result<(), OutputError> {
        self.set_volume(auth, output, session.volume)?;
        match session.transport {
            Transport::Playing => self.play_session(auth, session_id, output, session),
            Transport::Paused => {
                self.play_session(auth, session_id, output, session)?;
                self.call(
                    auth,
                    &output.plugin_id,
                    "transport.pause",
                    json!({ "targetId": output.target_id }),
                )?;
                Ok(())
            }
            Transport::Stopped | Transport::Ended => self.stop(auth, output),
        }
    }

    fn play_session(
        &self,
        auth: &AuthContext,
        session_id: &str,
        output: &OutputBinding,
        session: &Session,
    ) -> Result<(), OutputError> {
        let track_id = session
            .current_track_id()
            .ok_or_else(|| OutputError::InvalidOutput("playing session has no track".into()))?;
        let track = self
            .library
            .get_track(&auth.account_id, track_id)?
            .ok_or_else(|| OutputError::InvalidOutput(format!("track '{track_id}' is missing")))?;
        let (candidate_id, resolved_format, profile) =
            self.output_candidate(auth, output, track_id)?;
        if !format_is_preferred(resolved_format.as_deref(), &profile.preferred_formats) {
            return Err(OutputError::InvalidOutput(format!(
                "track '{track_id}' has no format accepted by output '{}'",
                output.plugin_id
            )));
        }
        let speaker = self.target_address(auth, output)?;
        let stream_url = self.stream_url(
            speaker.as_deref(),
            &auth.account_id,
            track_id,
            &candidate_id,
            &profile.preferred_formats,
            resolved_format.as_deref(),
        )?;
        let mut metadata = serde_json::Map::from_iter([
            ("title".to_string(), Value::String(track.title)),
            ("artist".to_string(), Value::String(track.artist)),
            (
                "mimeType".to_string(),
                Value::String(
                    crate::media::media_mime_type(resolved_format.as_deref()).to_string(),
                ),
            ),
        ]);
        if let Some(artwork_url) = track.artwork_url {
            metadata.insert("artworkUrl".into(), Value::String(artwork_url));
        }
        self.call(
            auth,
            &output.plugin_id,
            "transport.play",
            json!({
                "targetId": output.target_id,
                "streamUrl": stream_url,
                "positionMs": session.position_ms,
                "metadata": metadata,
            }),
        )?;
        self.active_streams
            .lock()
            .expect("output active streams poisoned")
            .insert(
                target_key(output),
                (session_id.to_string(), blake3::hash(stream_url.as_bytes())),
            );
        Ok(())
    }

    fn set_volume(
        &self,
        auth: &AuthContext,
        output: &OutputBinding,
        volume: u8,
    ) -> Result<(), OutputError> {
        self.call(
            auth,
            &output.plugin_id,
            "volume.set",
            json!({ "targetId": output.target_id, "volume": volume }),
        )?;
        Ok(())
    }

    fn stop(&self, auth: &AuthContext, output: &OutputBinding) -> Result<(), OutputError> {
        self.call(
            auth,
            &output.plugin_id,
            "transport.stop",
            json!({ "targetId": output.target_id }),
        )?;
        Ok(())
    }

    /// The candidate an output plays, its format and the output's profile. Quality first;
    /// the local copy when the provider fails before its first byte (D88); a member's
    /// verified copy when this core has none: first when it is better than the provider,
    /// last otherwise (D113). The speaker then fetches it through `/stream`.
    fn output_candidate(
        &self,
        auth: &AuthContext,
        output: &OutputBinding,
        track_id: &str,
    ) -> Result<(String, Option<String>, OutputStreamProfile), OutputError> {
        let account = &auth.account_id;
        let candidate = self
            .media
            .resolve(account, track_id, &self.plugins.live_ids())?
            .ready();
        let peer = || {
            self.media
                .peer_offers(account, &[track_id.to_string()])
                .into_values()
                .next()
        };
        if candidate.is_none() && peer().is_none() {
            return Err(OutputError::InvalidOutput(format!(
                "track '{track_id}' has no available media candidate"
            )));
        }
        let profile: OutputStreamProfile = serde_json::from_value(self.call(
            auth,
            &output.plugin_id,
            "stream.profile",
            json!({ "targetId": output.target_id }),
        )?)
        .map_err(|error| OutputError::InvalidOutput(error.to_string()))?;
        let Some(candidate) = candidate else {
            let offer = peer().ok_or_else(|| {
                OutputError::InvalidOutput(format!(
                    "track '{track_id}' has no available media candidate"
                ))
            })?;
            return Ok((offer.id, offer.format, profile));
        };
        let local = || self.media.fallback_local(account, track_id, &candidate);
        if matches!(
            candidate.location,
            crate::media::ResolvedLocation::Plugin { .. }
        ) && local()?.is_none()
        {
            if let Some(offer) = peer().filter(|o| o.fidelity > candidate.fidelity) {
                return Ok((offer.id, offer.format, profile));
            }
        }
        match self.resolve_candidate_format(auth, &candidate, &profile.preferred_formats) {
            Ok(format) => Ok((candidate.id.clone(), format, profile)),
            Err(error) => match local()? {
                Some(local) => Ok((local.id, local.format, profile)),
                None => match peer() {
                    Some(offer) => Ok((offer.id, offer.format, profile)),
                    None => Err(error),
                },
            },
        }
    }

    fn resolve_candidate_format(
        &self,
        auth: &AuthContext,
        candidate: &crate::media::ResolvedCandidate,
        preferred_formats: &[String],
    ) -> Result<Option<String>, OutputError> {
        let crate::media::ResolvedLocation::Plugin {
            plugin_id,
            external_id,
        } = &candidate.location
        else {
            return Ok(candidate.format.clone());
        };
        let config = self
            .credentials
            .get(&auth.account_id, plugin_id)?
            .map(Value::from);
        let descriptor = self.plugins.call_for_account(
            plugin_id,
            "source",
            "stream.resolve",
            json!({ "trackId": external_id, "preferredFormats": preferred_formats }),
            auth.account_id.as_str(),
            config,
        )?;
        Ok(descriptor
            .get("format")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| candidate.format.clone()))
    }

    fn stream_url(
        &self,
        speaker: Option<&str>,
        account_id: &crate::db::store::AccountId,
        track_id: &str,
        candidate_id: &str,
        preferred_formats: &[String],
        selected_format: Option<&str>,
    ) -> Result<String, OutputError> {
        if let Some(reason) = self.lan_stream.status().unavailable_reason() {
            return Err(OutputError::LanStreamUnavailable(reason));
        }
        let mut url = self
            .lan_stream
            .base_for(speaker)
            .map_err(|error| match error {
                crate::lan_stream::LanBaseError::NotConfigured => OutputError::LanUrlRequired,
                other => OutputError::LanStreamUnavailable(other.to_string()),
            })?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|_| OutputError::LanUrlRequired)?;
            segments.pop_if_empty();
            segments.push("stream");
            segments.push(track_id);
        }
        let token = self.stream_tokens.mint(
            track_id,
            &OutputStreamGrant {
                account_id: account_id.as_str().into(),
                candidate_id: candidate_id.into(),
                preferred_formats: preferred_formats.into(),
                selected_format: selected_format.map(str::to_owned),
            },
            chrono::Utc::now().timestamp(),
        )?;
        url.query_pairs_mut().append_pair("outputToken", &token);
        Ok(url.to_string())
    }

    fn call(
        &self,
        auth: &AuthContext,
        plugin_id: &str,
        operation: &str,
        input: Value,
    ) -> Result<Value, OutputError> {
        let config = self
            .credentials
            .get(&auth.account_id, plugin_id)?
            .map(Value::from);
        let start = std::time::Instant::now();
        let result = self.plugins.call_for_account(
            plugin_id,
            "output",
            operation,
            input,
            auth.account_id.as_str(),
            config,
        );
        tracing::debug!(
            plugin_id,
            operation,
            elapsed_ms = start.elapsed().as_millis() as u64,
            success = result.is_ok(),
            "output plugin call"
        );
        Ok(result?)
    }
}

fn format_is_preferred(format: Option<&str>, preferred_formats: &[String]) -> bool {
    if preferred_formats.is_empty() {
        return true;
    }
    let Some(format) = format.map(str::to_ascii_lowercase) else {
        return false;
    };
    preferred_formats.iter().any(|preferred| {
        let preferred = preferred.to_ascii_lowercase();
        format == preferred || format.starts_with(&format!("{preferred}/"))
    })
}

fn output_transport(state: &OutputTransportState) -> Option<Transport> {
    match state.state.as_str() {
        "PLAYING" => Some(Transport::Playing),
        "PAUSED_PLAYBACK" => Some(Transport::Paused),
        "STOPPED" => Some(Transport::Stopped),
        _ => None,
    }
}

fn target_key(output: &OutputBinding) -> String {
    format!("{}\0{}", output.plugin_id, output.target_id)
}

fn validate_topology(topology: &OutputTopology) -> Result<(), OutputError> {
    let mut ids = HashSet::new();
    for group in &topology.groups {
        if group.id.trim().is_empty()
            || group.coordinator_id.trim().is_empty()
            || group.coordinator_name.trim().is_empty()
            || group.rooms.is_empty()
        {
            return Err(OutputError::InvalidOutput(
                "output groups require identity, coordinator, and rooms".into(),
            ));
        }
        let mut found_coordinator = false;
        for room in &group.rooms {
            if room.id.trim().is_empty()
                || room.name.trim().is_empty()
                || room.address.trim().is_empty()
                || room.location_url.trim().is_empty()
                || !ids.insert(room.id.clone())
            {
                return Err(OutputError::InvalidOutput(
                    "output rooms require unique identity and network metadata".into(),
                ));
            }
            if room.id == group.coordinator_id && room.coordinator {
                found_coordinator = true;
            }
        }
        if !found_coordinator {
            return Err(OutputError::InvalidOutput(
                "output group coordinator is not a coordinator room".into(),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topology(groups: &[(&str, &[&str])]) -> OutputTopology {
        OutputTopology {
            groups: groups
                .iter()
                .map(|(coordinator, members)| OutputGroup {
                    id: format!("group-{coordinator}"),
                    coordinator_id: coordinator.to_string(),
                    coordinator_name: coordinator.to_string(),
                    rooms: members
                        .iter()
                        .map(|id| OutputRoom {
                            id: id.to_string(),
                            name: id.to_string(),
                            model: None,
                            address: "192.168.1.20".into(),
                            location_url: "http://192.168.1.20:1400/x.xml".into(),
                            coordinator: id == coordinator,
                        })
                        .collect(),
                })
                .collect(),
            refreshed_at: 1,
            authoritative: true,
        }
    }

    fn after(topology: &OutputTopology, coordinator: &str, members: &[&str]) -> Vec<String> {
        let members = members.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let next = topology.coordinators_after_group_set(coordinator, &members);
        let mut pairs = next
            .into_iter()
            .map(|(room, coordinator)| format!("{room}>{coordinator}"))
            .collect::<Vec<_>>();
        pairs.sort();
        pairs
    }

    #[test]
    fn splitting_a_member_leaves_its_old_coordinator_in_place() {
        let current = topology(&[("K", &["K", "D", "L"])]);
        assert_eq!(after(&current, "D", &["D"]), ["D>D", "K>K", "L>K"]);
    }

    #[test]
    fn rooms_left_in_a_group_whose_coordinator_is_requested_become_standalone() {
        let current = topology(&[("K", &["K", "D"]), ("L", &["L", "B"])]);
        assert_eq!(
            after(&current, "K", &["K", "L"]),
            ["B>B", "D>D", "K>K", "L>K"]
        );
    }

    #[test]
    fn a_coordinator_pulled_from_another_group_leaves_that_group_unchanged() {
        let current = topology(&[("K", &["K", "D"])]);
        assert_eq!(after(&current, "D", &["D"]), ["D>D", "K>K"]);
        assert_eq!(current.coordinator_of("D"), Some("K"));
        assert_eq!(current.coordinator_of("missing"), None);
    }
}
