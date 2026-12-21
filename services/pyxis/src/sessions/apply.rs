//! Applying one command to a stored session record, and the small helpers every command
//! path shares.

use super::{
    machine, queue, MachineError, OutputBinding, QueueError, Repeat, SessionCommand, SessionError,
    SessionRecord, Transport,
};
use crate::accounts::{AuthContext, Principal};

pub(super) fn apply_command(
    record: &mut SessionRecord,
    command: &SessionCommand,
) -> Result<(), SessionError> {
    // Current rewrite records predate modes. Their existing effective queue is original order.
    if record.queue_order.is_empty() && !record.queue.is_empty() {
        record.queue_order = (0..record.queue.len() as u32).collect();
    }
    queue::validate_order(&record.queue, &record.queue_order)?;
    match command {
        SessionCommand::QueueAdd {
            track_ids,
            index: Some(index),
        } => queue::insert(
            &mut record.queue,
            &mut record.queue_order,
            &mut record.cursor,
            *index,
            track_ids.clone(),
        )?,
        SessionCommand::QueueAdd {
            track_ids,
            index: None,
        } => append_to_queue(record, track_ids)?,
        SessionCommand::QueueRemove { index } => {
            let removed_current = queue::remove(&mut record.queue, &mut record.cursor, *index)?;
            record.queue_order.remove(*index);
            if removed_current {
                machine::stop(&mut record.transport, &mut record.position_ms);
                record.duration_ms = None;
            }
        }
        SessionCommand::QueueClear => {
            queue::clear(&mut record.queue, &mut record.cursor);
            record.queue_order.clear();
            machine::stop(&mut record.transport, &mut record.position_ms);
            record.duration_ms = None;
        }
        SessionCommand::RepeatSet { mode } => record.repeat = *mode,
        SessionCommand::ShuffleSet { enabled } => {
            if record.shuffle != *enabled {
                queue::reorder(
                    &mut record.queue,
                    &mut record.queue_order,
                    &mut record.cursor,
                    *enabled,
                    queue::seed(&record.id),
                )?;
                record.shuffle = *enabled;
            }
        }
        SessionCommand::CursorJump { index } => {
            queue::jump(&record.queue, &mut record.cursor, *index)?;
            machine::stop(&mut record.transport, &mut record.position_ms);
            record.duration_ms = None;
        }
        SessionCommand::Seek { position_ms } => {
            if record
                .cursor
                .and_then(|cursor| record.queue.get(cursor))
                .is_none()
                || record
                    .duration_ms
                    .is_none_or(|duration| duration == 0 || *position_ms > duration)
            {
                return Err(machine::MachineError::InvalidSeek.into());
            }
            record.position_ms = *position_ms;
        }
        SessionCommand::Play => machine::play(
            &mut record.transport,
            &mut record.position_ms,
            record.queue.is_empty(),
        )?,
        SessionCommand::Pause => machine::pause(&mut record.transport)?,
        SessionCommand::SleepSet(timer) => {
            record.sleep_timer = Some(timer.clone()?);
            record.fading = false;
        }
        SessionCommand::SleepCancel => {
            record.sleep_timer = None;
            record.fading = false;
        }
        SessionCommand::SleepStop(id)
            if record
                .sleep_timer
                .as_ref()
                .is_none_or(|timer| timer.id != *id) =>
        {
            return Err(MachineError::StaleSleep.into())
        }
        SessionCommand::SleepStop(_) | SessionCommand::Stop => {
            if record.fading {
                record.pending_restore = Some(record.volume);
            }
            record.fading = false;
            record.sleep_timer = None;
            machine::stop(&mut record.transport, &mut record.position_ms);
        }
        SessionCommand::TrackEnded => end_track(record)?,
        SessionCommand::PositionReport {
            position_ms,
            duration_ms,
        } => {
            record.position_ms = *position_ms;
            if duration_ms.is_some() {
                record.duration_ms = *duration_ms;
            }
        }
        SessionCommand::VolumeSet { volume } => {
            machine::set_volume(&mut record.volume, *volume)?;
            record.pending_restore = None;
        }
    }
    Ok(())
}

/// Append tracks after the last one in original order; a shuffled queue reshuffles.
fn append_to_queue(record: &mut SessionRecord, track_ids: &[String]) -> Result<(), SessionError> {
    let start = record
        .queue_order
        .iter()
        .max()
        .map_or(Some(0), |id| id.checked_add(1))
        .ok_or(QueueError::InvalidOrder)?;
    let end = start
        .checked_add(u32::try_from(track_ids.len()).map_err(|_| QueueError::InvalidOrder)?)
        .ok_or(QueueError::InvalidOrder)?;
    record.queue_order.extend(start..end);
    queue::add(&mut record.queue, &mut record.cursor, track_ids.to_vec());
    if record.shuffle {
        queue::reorder(
            &mut record.queue,
            &mut record.queue_order,
            &mut record.cursor,
            true,
            queue::seed(&record.id),
        )?;
    }
    Ok(())
}

/// The current track ended: repeat it, advance, wrap a repeated queue, or stop.
fn end_track(record: &mut SessionRecord) -> Result<(), SessionError> {
    if record.repeat == Repeat::One {
        if record.transport != Transport::Playing {
            return Err(machine::MachineError::InvalidTransition {
                action: "end track",
                transport: record.transport,
            }
            .into());
        }
        record.position_ms = 0;
    } else if machine::track_ended(
        &mut record.transport,
        &mut record.position_ms,
        &mut record.cursor,
        record.queue.len(),
    )? == machine::TrackEnd::Advanced
    {
        record.duration_ms = None;
    } else if record.repeat == Repeat::All && !record.queue.is_empty() {
        record.cursor = Some(0);
        record.transport = Transport::Playing;
        record.duration_ms = None;
    }
    Ok(())
}

pub(super) fn output_binding(record: &SessionRecord) -> Option<OutputBinding> {
    record
        .output_ref
        .as_deref()
        .and_then(|value| serde_json::from_str(value).ok())
}

pub(super) fn validate_command_id(command_id: &str) -> Result<(), SessionError> {
    if command_id.is_empty() || command_id.chars().count() > 128 {
        return Err(SessionError::InvalidCommandId);
    }
    Ok(())
}

pub(super) fn command_receipt_id(session_id: &str, command_id: &str) -> String {
    format!("{session_id}:{command_id}")
}

pub(super) fn device_id(auth: &AuthContext) -> Result<&str, SessionError> {
    match &auth.principal {
        Principal::Device { id } => Ok(id),
        Principal::ApiToken { .. } => Err(SessionError::NotDevice),
    }
}
