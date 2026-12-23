//! Playback sessions on this core: state, commands, handoff and their outcomes.

use super::*;

#[typeshare]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcFidelity {
    pub lossless: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
}

/// Public candidate metadata. A local file path is intentionally absent: clients receive
/// same-origin `/stream/:trackId` URLs and never learn server filesystem layout.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcMediaCandidate {
    pub id: String,
    pub track_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    pub fidelity: RpcFidelity,
}

#[typeshare]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcTransport {
    Stopped,
    Playing,
    Paused,
    Ended,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputBinding {
    pub plugin_id: String,
    pub target_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputRoom {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub address: String,
    pub location_url: String,
    pub coordinator: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputGroup {
    pub id: String,
    pub coordinator_id: String,
    pub coordinator_name: String,
    pub rooms: Vec<RpcOutputRoom>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcOutputTopology {
    pub plugin_id: String,
    pub groups: Vec<RpcOutputGroup>,
    pub refreshed_at: f64,
    pub authoritative: bool,
    /// Why speakers cannot pull audio from this core now, for example the LAN stream
    /// cannot bind its address (D149). Absent while plays can stream. The rooms stay
    /// listed; a play fails with `output.lanStreamUnavailable` until it clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_unavailable: Option<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum RpcRepeatMode {
    Off,
    All,
    One,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RepeatSetCommand {
    pub mode: RpcRepeatMode,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShuffleSetCommand {
    pub enabled: bool,
}

// --- sleep timer (U44) ---
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SleepSetCommand {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fade_seconds: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSleepTimer {
    pub id: String,
    pub deadline: String,
    pub fade_seconds: u32,
}

#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StopCommand {
    /// Only stop if this timer is still armed. Local and backstop Stops share a receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep_timer_id: Option<String>,
}
// --- end sleep timer ---

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSession {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sleep_timer: Option<Box<RpcSleepTimer>>,
    pub repeat: RpcRepeatMode,
    pub shuffle: bool,
    /// Occurrence ordinals in effective queue order. Ascending order restores the original
    /// queue, even when the same track occurs more than once. Absent implies 0..queue.len.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_order: Option<Vec<u32>>,
    pub id: String,
    pub name: String,
    pub host_device_id: String,
    pub queue: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_path: Option<String>,
    pub transport: RpcTransport,
    pub position_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    pub volume: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<RpcOutputBinding>,
    pub reachable: bool,
    pub revision: u32,
    pub updated_at: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCreateRequest {
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputTargetsListRequest {
    pub plugin_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputSessionCreateRequest {
    pub plugin_id: String,
    pub target_id: String,
    pub name: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutputGroupSetRequest {
    pub plugin_id: String,
    pub coordinator_id: String,
    pub member_ids: Vec<String>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionIdRequest {
    pub session_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueAddCommand {
    pub track_ids: Vec<String>,
    /// Effective-queue position for the first added track. Absent appends. An insert keeps
    /// the cursor on its occurrence, does not stop transport and is not reshuffled; the new
    /// occurrences follow the preceding occurrence in original order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueueRemoveCommand {
    pub index: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CursorJumpCommand {
    pub index: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeekCommand {
    pub position_ms: u32,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PositionReportCommand {
    pub position_ms: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VolumeSetCommand {
    pub volume: u8,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "_tag", content = "payload")]
pub enum RpcSessionCommand {
    // --- sleep timer (U44) ---
    #[serde(rename = "sleep.set")]
    SleepSet(SleepSetCommand),
    #[serde(rename = "sleep.cancel")]
    SleepCancel(EmptyRequest),
    #[serde(rename = "queue.add")]
    QueueAdd(QueueAddCommand),
    #[serde(rename = "queue.remove")]
    QueueRemove(QueueRemoveCommand),
    #[serde(rename = "queue.clear")]
    QueueClear(EmptyRequest),
    #[serde(rename = "repeat.set")]
    RepeatSet(RepeatSetCommand),
    #[serde(rename = "shuffle.set")]
    ShuffleSet(ShuffleSetCommand),
    #[serde(rename = "cursor.jump")]
    CursorJump(CursorJumpCommand),
    #[serde(rename = "transport.seek")]
    Seek(SeekCommand),
    #[serde(rename = "transport.play")]
    Play(EmptyRequest),
    #[serde(rename = "transport.pause")]
    Pause(EmptyRequest),
    #[serde(rename = "transport.stop")]
    Stop(StopCommand),
    #[serde(rename = "transport.trackEnded")]
    TrackEnded(EmptyRequest),
    #[serde(rename = "position.report")]
    PositionReport(PositionReportCommand),
    #[serde(rename = "volume.set")]
    VolumeSet(VolumeSetCommand),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCommandRequest {
    pub session_id: String,
    /// Idempotency key for a host command replayed from an offline outbox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 128))]
    pub command_id: Option<String>,
    pub command: RpcSessionCommand,
}

/// Sessions outlive their host's connection, so listing has to say which view is wanted.
/// The default is the console view: places you can actually send a command right now.
#[typeshare]
#[derive(Clone, Debug, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionListRequest {
    #[serde(default)]
    pub include_unreachable: bool,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionHandoffRequest {
    pub session_id: String,
    pub target_session_id: String,
}

/// A command routed to the device that hosts a session.
///
/// The core never applies a console command itself. The host owns transport truth, so it
/// applies the command and reports the result through `session.command.run`, which is what
/// fans the new state back out.
#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RpcSessionDirective {
    /// Seek is fenced to the session revision observed when it was routed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<u32>,
    pub session_id: String,
    pub command: RpcSessionCommand,
    /// The device or token that asked. Present so a host can show who is driving it.
    pub issued_by: String,
    /// Unique per directive. A host that reconnects mid-delivery can discard a repeat
    /// rather than adding the same tracks to its queue twice.
    pub directive_id: String,
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCommandSendOutcome {
    /// Delivered to the host. The resulting state arrives as a realtime event, not here:
    /// only the host can say what actually happened to its audio.
    Dispatched,
    UnknownSession,
    /// The host is not connected. The command is refused rather than queued, because a
    /// command applied minutes later is not what the person pressing the button meant.
    Unreachable,
    /// The host is connected but is not draining commands. Refused so a wedged renderer
    /// cannot turn a console into an unbounded write amplifier.
    Busy,
    /// The command reports what the host's audio actually did. Only the host may say that
    /// about itself, so it cannot be issued from a console.
    HostOnly,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionHandoffOutcome {
    Ready(Box<RpcSession>),
    UnknownSession,
    UnknownTarget,
    /// The source host is not connected, so it cannot be told to stop. Its audio may still
    /// be playing, and moving the queue anyway is how two rooms end up playing at once.
    SourceUnreachable,
    TargetUnreachable,
    /// The target already holds a queue. Refused rather than silently overwriting music
    /// somebody is listening to.
    TargetBusy,
    SameSession,
    /// Output sessions require speaker effects and are not moved by device handoff.
    OutputUnsupported,
    /// Federation only: the source session is hosted by another core. This core recorded
    /// the request durably and waits for that host's release; it never takes the queue
    /// on a timeout. Ask again to read the result. Never sent without federation.
    Pending,
    /// Federation only: the source host refused this request because the playback moved
    /// first (another handoff raised the session's epoch). Never sent without federation.
    Superseded,
    /// Federation only: the source session's host core was removed from the account, so
    /// it can never release. Continue from the view instead (`session.continue`).
    HostRemoved,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCreateOutcome {
    Ready(Box<RpcSession>),
    NotDevice,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionListOutcome {
    Ready(Vec<RpcSession>),
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionRetireOutcome {
    Retired,
    StopRequested,
    UnknownSession,
    Unreachable,
    Busy,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionStateOutcome {
    Ready(Box<RpcSession>),
    Unknown,
    Unavailable(RpcFailure),
}

#[typeshare]
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(tag = "status", content = "value", rename_all = "camelCase")]
pub enum SessionCommandOutcome {
    Applied(Box<RpcSession>),
    UnknownSession,
    NotHost,
    NotDevice,
    Rejected(RpcFailure),
    Unavailable(RpcFailure),
}
