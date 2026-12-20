//! Seeded operation and fault generators.
//!
//! One seed gives one world shape (3 to 5 cores) and one sequence of steps. A step names
//! cores, accounts, clients and earlier objects by small indices that the world resolves
//! against what exists when the step runs, so a step stays meaningful when the minimizer
//! deletes the steps before it. [`GENERATOR`] goes into every report and every replay:
//! a change to anything here that changes the sequence for a seed must bump it.

use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

use super::net::{DirFaults, StreamFaults};

pub(crate) const GENERATOR: &str = "pyxis-fedsim-gen-3";

/// What a listen step sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ListenKind {
    /// A new event id.
    Distinct,
    /// An event id this client sent before, same payload (a retry).
    Duplicate,
    /// An event id this client sent before, another payload.
    SameIdOtherPayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SessionCmd {
    QueueAdd,
    Play,
    Pause,
    Next,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Step {
    // --- operations ---
    Listen {
        client: u8,
        kind: ListenKind,
    },
    AlbumAdd {
        core: u8,
        account: u8,
        external: u8,
    },
    AlbumTags {
        core: u8,
        account: u8,
        album: u8,
        add: bool,
    },
    AlbumRemove {
        core: u8,
        account: u8,
        album: u8,
    },
    PlaylistCreate {
        core: u8,
        account: u8,
    },
    PlaylistAppend {
        core: u8,
        account: u8,
        playlist: u8,
        repeat: bool,
    },
    /// Replay an earlier append (same command id) on another core.
    PlaylistReplay {
        core: u8,
        account: u8,
        append: u8,
    },
    Bookmark {
        core: u8,
        account: u8,
        track: u8,
        add: bool,
    },
    Settings {
        core: u8,
        account: u8,
    },
    DeviceContinue {
        client: u8,
        core: u8,
    },
    DeviceRevoke {
        core: u8,
        client: u8,
    },
    Rebind {
        client: u8,
        core: u8,
    },
    SessionCreate {
        client: u8,
    },
    SessionCommand {
        client: u8,
        session: u8,
        command: SessionCmd,
    },
    Handoff {
        client: u8,
        source: u8,
        target: u8,
    },
    HandoffCancel {
        client: u8,
        source: u8,
        target: u8,
    },
    SessionContinue {
        client: u8,
        view: u8,
    },
    StrandedContinue {
        client: u8,
    },
    SessionRetire {
        client: u8,
        session: u8,
    },
    SleepTimer {
        client: u8,
        session: u8,
    },
    MediaPublish {
        core: u8,
        account: u8,
        track: u8,
    },
    MediaWithdraw {
        core: u8,
        account: u8,
        file: u8,
    },
    MediaGrant {
        core: u8,
        account: u8,
        file: u8,
    },
    Remove {
        core: u8,
        account: u8,
        target: u8,
    },
    Repair {
        core: u8,
        account: u8,
    },
    Resolve {
        core: u8,
        account: u8,
        pick: u8,
    },
    Readiness {
        core: u8,
        account: u8,
    },
    /// The operator retires a core: switch it off for good once readiness says ready.
    RetireCore {
        core: u8,
    },
    // --- scheduling: what the network loop and the mirror would run ---
    Round {
        from: u8,
        to: u8,
    },
    Gossip,
    MediaPass {
        core: u8,
    },
    // --- faults ---
    Partition {
        a: u8,
        b: u8,
    },
    Heal {
        a: u8,
        b: u8,
    },
    HealAll,
    FaultyRound {
        from: u8,
        to: u8,
        faults: Box<StreamFaults>,
    },
    FaultyMedia {
        core: u8,
        faults: Box<StreamFaults>,
    },
    Skew {
        core: u8,
        millis: i64,
    },
    Advance {
        millis: i64,
    },
    /// Arm a crash at the `after`-th durable write of the next steps.
    Crash {
        core: u8,
        after: u8,
    },
    CrashNow {
        core: u8,
    },
    Reopen {
        core: u8,
    },
    Snapshot {
        core: u8,
    },
    RestoreStale {
        core: u8,
    },
    CorruptPartial {
        core: u8,
    },
    CorruptHolder {
        core: u8,
    },
    /// Switched off for good at a random point, without asking readiness (limit C).
    Destroy {
        core: u8,
    },
    /// Two cores add one upstream album while apart, each imports a file for its own
    /// track, they meet and merge (D55, D82); then one of them may be retired (1, 2) or
    /// destroyed (3).
    AliasMerge {
        a: u8,
        b: u8,
        account: u8,
        retire: u8,
    },
    /// A provider candidate outranks the local copy of a track and fails before its first
    /// byte (its plugin is not running); `/stream` must serve the verified local copy (D88).
    ProviderFails {
        core: u8,
        account: u8,
        track: u8,
    },
}

impl Step {
    /// The coverage name of this step.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Step::Listen {
                kind: ListenKind::Distinct,
                ..
            } => "listen.distinct",
            Step::Listen {
                kind: ListenKind::Duplicate,
                ..
            } => "listen.duplicate",
            Step::Listen {
                kind: ListenKind::SameIdOtherPayload,
                ..
            } => "listen.samePayloadId",
            Step::AlbumAdd { .. } => "album.add",
            Step::AlbumTags { .. } => "album.tags",
            Step::AlbumRemove { .. } => "album.remove",
            Step::PlaylistCreate { .. } => "playlist.create",
            Step::PlaylistAppend { .. } => "playlist.append",
            Step::PlaylistReplay { .. } => "playlist.replay",
            Step::Bookmark { .. } => "bookmark",
            Step::Settings { .. } => "settings",
            Step::DeviceContinue { .. } => "device.continue",
            Step::DeviceRevoke { .. } => "device.revoke",
            Step::Rebind { .. } => "client.rebind",
            Step::SessionCreate { .. } => "session.create",
            Step::SessionCommand { .. } => "session.command",
            Step::Handoff { .. } => "session.handoff",
            Step::HandoffCancel { .. } => "session.cancel",
            Step::SessionContinue { .. } => "session.continue",
            Step::StrandedContinue { .. } => "session.strandedContinue",
            Step::SessionRetire { .. } => "session.retire",
            Step::SleepTimer { .. } => "session.sleep",
            Step::MediaPublish { .. } => "media.publish",
            Step::MediaWithdraw { .. } => "media.withdraw",
            Step::MediaGrant { .. } => "media.grant",
            Step::Remove { .. } => "membership.remove",
            Step::Repair { .. } => "membership.pair",
            Step::Resolve { .. } => "conflict.resolve",
            Step::Readiness { .. } => "readiness",
            Step::RetireCore { .. } => "core.retire",
            Step::Round { .. } => "sched.round",
            Step::Gossip => "sched.gossip",
            Step::MediaPass { .. } => "sched.mediaPass",
            Step::Partition { .. } => "fault.partition",
            Step::Heal { .. } => "fault.heal",
            Step::HealAll => "fault.healAll",
            Step::FaultyRound { faults, .. } => fault_name(faults, "round"),
            Step::FaultyMedia { faults, .. } => fault_name(faults, "media"),
            Step::Skew { .. } => "fault.clockSkew",
            Step::Advance { .. } => "sched.advance",
            Step::Crash { .. } => "fault.crashAtWrite",
            Step::CrashNow { .. } => "fault.crashNow",
            Step::Reopen { .. } => "fault.reopen",
            Step::Snapshot { .. } => "fault.snapshot",
            Step::RestoreStale { .. } => "fault.staleRejoin",
            Step::CorruptPartial { .. } => "fault.corruptPartial",
            Step::CorruptHolder { .. } => "fault.corruptHolder",
            Step::Destroy { .. } => "fault.destroyForGood",
            Step::AliasMerge { .. } => "album.aliasMerge",
            Step::ProviderFails { .. } => "fault.providerFailsBeforeFirstByte",
        }
    }
}

fn fault_name(faults: &StreamFaults, on: &str) -> &'static str {
    let any = |f: fn(&DirFaults) -> bool| f(&faults.request) || f(&faults.reply);
    match on {
        "round" if faults.reply.cut_at == Some(0) => "fault.droppedReply",
        "round" if any(|d| d.cut_at.is_some()) => "fault.cutRound",
        "round" if any(|d| !d.drop.is_empty()) => "fault.droppedMessage",
        "round" if any(|d| !d.dup.is_empty()) => "fault.duplicatedMessage",
        "round" if any(|d| !d.swap.is_empty()) => "fault.reordered",
        "round" => "fault.corruptFrame",
        _ if any(|d| d.cut_at.is_some()) => "fault.interruptedTransfer",
        _ if any(|d| !d.corrupt.is_empty()) => "fault.corruptTransfer",
        _ if any(|d| !d.drop.is_empty()) => "fault.droppedChunk",
        _ => "fault.mediaOther",
    }
}

/// The world shape and step sequence of one seed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Plan {
    pub seed: u64,
    pub generator: String,
    pub cores: u8,
    pub steps: Vec<Step>,
}

fn dir_faults(rng: &mut StdRng) -> DirFaults {
    let mut faults = DirFaults::default();
    // Most rounds carry a hello, a few records and an end: faults land on those.
    let at = rng.gen_range(0..4usize);
    match rng.gen_range(0..5) {
        0 => faults.cut_at = Some(at),
        1 => {
            faults.drop.insert(at);
        }
        2 => {
            faults.dup.insert(at);
        }
        3 => {
            faults.swap.insert(at);
        }
        _ => {
            faults.corrupt.insert(at);
        }
    }
    faults
}

fn stream_faults(rng: &mut StdRng) -> StreamFaults {
    match rng.gen_range(0..4) {
        0 => StreamFaults {
            request: DirFaults::default(),
            reply: DirFaults {
                cut_at: Some(0),
                ..DirFaults::default()
            },
        },
        1 => StreamFaults {
            request: dir_faults(rng),
            reply: DirFaults::default(),
        },
        _ => StreamFaults {
            request: DirFaults::default(),
            reply: dir_faults(rng),
        },
    }
}

fn media_faults(rng: &mut StdRng) -> StreamFaults {
    let mut reply = DirFaults::default();
    // Unit 0 is the offer frame; later units are byte chunks.
    let at = rng.gen_range(0..4usize);
    match rng.gen_range(0..3) {
        0 => reply.cut_at = Some(at),
        1 => {
            reply.corrupt.insert(at.max(1));
        }
        _ => {
            reply.drop.insert(at.max(1));
        }
    }
    StreamFaults {
        request: DirFaults::default(),
        reply,
    }
}

/// One step, drawn with weights that keep most of a run ordinary traffic.
fn step(rng: &mut StdRng, cores: u8) -> Step {
    let core = |rng: &mut StdRng| rng.gen_range(0..cores);
    let small = |rng: &mut StdRng| rng.gen_range(0..8u8);
    let account = |rng: &mut StdRng| rng.gen_range(0..2u8);
    let roll = rng.gen_range(0..1000u32);
    match roll {
        0..=109 => Step::Listen {
            client: small(rng),
            kind: match rng.gen_range(0..10) {
                0..=5 => ListenKind::Distinct,
                6..=7 => ListenKind::Duplicate,
                _ => ListenKind::SameIdOtherPayload,
            },
        },
        110..=159 => Step::AlbumAdd {
            core: core(rng),
            account: account(rng),
            external: rng.gen_range(0..6),
        },
        160..=194 => Step::AlbumTags {
            core: core(rng),
            account: account(rng),
            album: small(rng),
            add: rng.gen_bool(0.7),
        },
        195..=209 => Step::AlbumRemove {
            core: core(rng),
            account: account(rng),
            album: small(rng),
        },
        210..=219 => Step::PlaylistCreate {
            core: core(rng),
            account: account(rng),
        },
        220..=244 => Step::PlaylistAppend {
            core: core(rng),
            account: account(rng),
            playlist: small(rng),
            repeat: rng.gen_bool(0.4),
        },
        245..=254 => Step::PlaylistReplay {
            core: core(rng),
            account: account(rng),
            append: small(rng),
        },
        255..=269 => Step::Bookmark {
            core: core(rng),
            account: account(rng),
            track: small(rng),
            add: rng.gen_bool(0.6),
        },
        270..=279 => Step::Settings {
            core: core(rng),
            account: account(rng),
        },
        280..=289 => Step::DeviceContinue {
            client: small(rng),
            core: core(rng),
        },
        290..=294 => Step::DeviceRevoke {
            core: core(rng),
            client: small(rng),
        },
        295..=304 => Step::Rebind {
            client: small(rng),
            core: core(rng),
        },
        305..=319 => Step::SessionCreate { client: small(rng) },
        320..=359 => Step::SessionCommand {
            client: small(rng),
            session: small(rng),
            command: match rng.gen_range(0..4) {
                0 => SessionCmd::QueueAdd,
                1 => SessionCmd::Play,
                2 => SessionCmd::Pause,
                _ => SessionCmd::Next,
            },
        },
        360..=379 => Step::Handoff {
            client: small(rng),
            source: small(rng),
            target: small(rng),
        },
        380..=387 => Step::HandoffCancel {
            client: small(rng),
            source: small(rng),
            target: small(rng),
        },
        388..=395 => Step::SessionContinue {
            client: small(rng),
            view: small(rng),
        },
        396..=399 => Step::StrandedContinue { client: small(rng) },
        400..=407 => Step::SessionRetire {
            client: small(rng),
            session: small(rng),
        },
        408..=414 => Step::SleepTimer {
            client: small(rng),
            session: small(rng),
        },
        415..=434 => Step::MediaPublish {
            core: core(rng),
            account: account(rng),
            track: small(rng),
        },
        435..=442 => Step::MediaWithdraw {
            core: core(rng),
            account: account(rng),
            file: small(rng),
        },
        443..=449 => Step::MediaGrant {
            core: core(rng),
            account: account(rng),
            file: small(rng),
        },
        450..=455 => Step::Remove {
            core: core(rng),
            account: account(rng),
            target: core(rng),
        },
        456..=459 => Step::Repair {
            core: core(rng),
            account: account(rng),
        },
        460..=469 => Step::Resolve {
            core: core(rng),
            account: account(rng),
            pick: small(rng),
        },
        470..=484 => Step::Readiness {
            core: core(rng),
            account: account(rng),
        },
        485..=487 => Step::RetireCore { core: core(rng) },
        _ => schedule_or_fault(rng, cores, roll),
    }
}

/// A scheduling step or a fault, for the upper part of the roll.
fn schedule_or_fault(rng: &mut StdRng, cores: u8, roll: u32) -> Step {
    let core = |rng: &mut StdRng| rng.gen_range(0..cores);
    let account = |rng: &mut StdRng| rng.gen_range(0..2u8);
    match roll {
        488..=629 => Step::Round {
            from: core(rng),
            to: core(rng),
        },
        630..=669 => Step::Gossip,
        670..=709 => Step::MediaPass { core: core(rng) },
        710..=744 => Step::Partition {
            a: core(rng),
            b: core(rng),
        },
        745..=769 => Step::Heal {
            a: core(rng),
            b: core(rng),
        },
        770..=779 => Step::HealAll,
        780..=829 => Step::FaultyRound {
            from: core(rng),
            to: core(rng),
            faults: Box::new(stream_faults(rng)),
        },
        830..=849 => Step::FaultyMedia {
            core: core(rng),
            faults: Box::new(media_faults(rng)),
        },
        850..=859 => Step::Skew {
            core: core(rng),
            millis: rng.gen_range(-86_400_000..86_400_000),
        },
        860..=874 => Step::Advance {
            millis: rng.gen_range(1_000..3_600_000),
        },
        875..=904 => Step::Crash {
            core: core(rng),
            after: rng.gen_range(0..12),
        },
        905..=914 => Step::CrashNow { core: core(rng) },
        915..=949 => Step::Reopen { core: core(rng) },
        950..=959 => Step::Snapshot { core: core(rng) },
        960..=965 => Step::RestoreStale { core: core(rng) },
        966..=975 => Step::CorruptPartial { core: core(rng) },
        976..=981 => Step::CorruptHolder { core: core(rng) },
        988..=991 => Step::ProviderFails {
            core: core(rng),
            account: account(rng),
            track: rng.gen_range(0..8),
        },
        982..=987 => Step::AliasMerge {
            a: core(rng),
            b: core(rng),
            account: account(rng),
            retire: rng.gen_range(0..4),
        },
        _ => Step::Destroy { core: core(rng) },
    }
}

/// The plan of one seed.
pub(crate) fn plan(seed: u64) -> Plan {
    let mut rng = StdRng::seed_from_u64(seed);
    let cores = rng.gen_range(3..=5u8);
    let length = rng.gen_range(60..=160usize);
    let steps = (0..length).map(|_| step(&mut rng, cores)).collect();
    Plan {
        seed,
        generator: GENERATOR.to_string(),
        cores,
        steps,
    }
}
