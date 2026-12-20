//! Output-hosted (core-hosted) session commands. A speaker confirms a command before the
//! store commits it, so these run in two steps under the session mutation guard.

use super::apply::{apply_command, command_receipt_id, output_binding, validate_command_id};
use super::{
    machine, CommandReceiptRecord, MachineError, OutputBinding, OutputConfirmation,
    PreparedOutputCommand, Session, SessionCommand, SessionError, SessionRecord, Sessions,
    Transport,
};
use crate::accounts::AuthContext;
use crate::db::schema;
use crate::db::store::Store;

impl Sessions {
    pub fn release_outputs(
        &self,
        auth: &AuthContext,
        moved: &[(String, OutputBinding)],
    ) -> Result<Vec<Session>, SessionError> {
        if moved.is_empty() {
            return Ok(Vec::new());
        }
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let mut writes = Vec::new();
        let mut sessions = Vec::new();
        for (id, output) in moved {
            let mut record = self
                .store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, id)?
                .ok_or(SessionError::UnknownSession)?;
            if output_binding(&record).as_ref() != Some(output) {
                return Err(SessionError::NotOutput);
            }
            machine::stop(&mut record.transport, &mut record.position_ms);
            record.fading = false;
            record.pending_restore = None;
            record.output_ref = None;
            record.sleep_timer = None;
            record.stream_digest = None;
            record.host_device_id = format!("released:{id}");
            record.revision += 1;
            record.updated_by = auth.principal_id().into();
            record.updated_at = self.timestamp();
            writes.push(Store::session_snapshot(id, &record)?);
            sessions.push(self.session(record));
        }
        self.store.put_mixed_batch(&auth.account_id, &writes)?;
        Ok(sessions)
    }

    pub fn prepare_output_command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: &SessionCommand,
        command_id: &str,
        fingerprint: &str,
    ) -> Result<PreparedOutputCommand, SessionError> {
        validate_command_id(command_id)?;
        let actor = auth.principal_id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(record) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
        else {
            return Err(SessionError::UnknownSession);
        };
        let output = output_binding(&record).ok_or(SessionError::NotOutput)?;
        let receipt_id = command_receipt_id(session_id, command_id);
        match self.store.get::<CommandReceiptRecord>(
            schema::SESSION_COMMAND_RECEIPTS,
            &auth.account_id,
            &receipt_id,
        )? {
            Some(existing) if existing.fingerprint != fingerprint => {
                return Err(SessionError::CommandIdConflict)
            }
            Some(existing) if existing.applied => {
                return Ok(PreparedOutputCommand::Applied(Box::new(
                    self.session(record),
                )))
            }
            Some(existing)
                if matches!(command, SessionCommand::Seek { .. })
                    && existing.expected_revision != Some(record.revision) =>
            {
                return Err(MachineError::StaleSeek.into())
            }
            Some(_) => {}
            None => {
                let receipt = CommandReceiptRecord {
                    expected_revision: Some(record.revision),
                    id: receipt_id,
                    account_id: String::new(),
                    session_id: session_id.to_string(),
                    command_id: command_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                    applied: false,
                    revision: 1,
                    updated_by: actor.to_string(),
                    updated_at: self.timestamp(),
                };
                self.store.put(
                    schema::SESSION_COMMAND_RECEIPTS,
                    &auth.account_id,
                    &receipt.id,
                    &receipt,
                )?;
            }
        }
        let current = self.session(record.clone());
        let mut next = record;
        self.validate_seek(&auth.account_id, &mut next, command)?;
        apply_command(&mut next, command)?;
        next.revision += 1;
        next.updated_by = actor.to_string();
        next.updated_at = self.timestamp();
        Ok(PreparedOutputCommand::Ready {
            current: Box::new(current),
            next: Box::new(self.session(next)),
            output,
        })
    }

    pub fn commit_output_command(
        &self,
        auth: &AuthContext,
        session_id: &str,
        command: &SessionCommand,
        command_id: &str,
        fingerprint: &str,
        confirmation: OutputConfirmation,
    ) -> Result<Session, SessionError> {
        let actor = auth.principal_id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(mut record) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
        else {
            return Err(SessionError::UnknownSession);
        };
        if output_binding(&record).is_none() {
            return Err(SessionError::NotOutput);
        }
        let receipt_id = command_receipt_id(session_id, command_id);
        let Some(mut receipt) = self.store.get::<CommandReceiptRecord>(
            schema::SESSION_COMMAND_RECEIPTS,
            &auth.account_id,
            &receipt_id,
        )?
        else {
            return Err(SessionError::InvalidCommandId);
        };
        if receipt.fingerprint != fingerprint {
            return Err(SessionError::CommandIdConflict);
        }
        if receipt.applied {
            return Ok(self.session(record));
        }
        if matches!(command, SessionCommand::Seek { .. })
            && receipt.expected_revision != Some(record.revision)
        {
            return Err(MachineError::StaleSeek.into());
        }
        self.validate_seek(&auth.account_id, &mut record, command)?;
        apply_command(&mut record, command)?;
        if let Some(hash) = confirmation.stream_digest {
            record.stream_digest = Some(hash.to_hex().to_string());
        }
        if let Some(position_ms) = confirmation.position_ms {
            record.position_ms = position_ms;
        }
        if confirmation.duration_ms.is_some() {
            record.duration_ms = confirmation.duration_ms;
        }
        record.revision += 1;
        record.updated_by = actor.to_string();
        record.updated_at = self.timestamp();
        receipt.applied = true;
        receipt.revision += 1;
        receipt.updated_by = actor.to_string();
        receipt.updated_at = self.timestamp();
        self.store.put_mixed_batch(
            &auth.account_id,
            &[
                Store::session_snapshot(session_id.to_string(), &record)?,
                Store::write(
                    schema::SESSION_COMMAND_RECEIPTS,
                    receipt.id.clone(),
                    &receipt,
                )?,
            ],
        )?;
        Ok(self.session(record))
    }

    /// Renderer-only bookkeeping under the plugin lane. No visible state or revision changes.
    pub(crate) fn complete_restore(
        &self,
        auth: &AuthContext,
        id: &str,
    ) -> Result<(), SessionError> {
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let mut record = self
            .store
            .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, id)?
            .ok_or(SessionError::UnknownSession)?;
        record.pending_restore = None;
        self.store
            .put_session_snapshot(&auth.account_id, id, &record)?;
        Ok(())
    }

    /// Remember the live pre-fade volume before the first renderer write so that a
    /// restart halfway through a fade never mistakes the attenuated volume for its base.
    pub fn begin_fade(
        &self,
        auth: &AuthContext,
        session_id: &str,
        timer_id: &str,
        volume: Option<u8>,
    ) -> Result<Session, SessionError> {
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let mut record = self
            .store
            .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
            .ok_or(SessionError::UnknownSession)?;
        if record.output_ref.is_none()
            || record.sleep_timer.as_ref().is_none_or(|t| t.id != timer_id)
        {
            return Err(MachineError::StaleSleep.into());
        }
        if !record.fading {
            record.fading = true;
            record.volume = volume.filter(|v| *v <= 100).unwrap_or(record.volume);
            record.revision += 1;
            record.updated_by = auth.principal_id().to_string();
            record.updated_at = self.timestamp();
            self.store
                .put_session_snapshot(&auth.account_id, session_id, &record)?;
        }
        Ok(self.session(record))
    }

    pub fn reconcile_output_state(
        &self,
        auth: &AuthContext,
        session_id: &str,
        transport: Transport,
        position_ms: Option<u64>,
        duration_ms: Option<u64>,
        volume: Option<u8>,
    ) -> Result<Session, SessionError> {
        let actor = auth.principal_id();
        let _guard = self.mutation.lock().expect("session mutation poisoned");
        let Some(mut record) =
            self.store
                .get::<SessionRecord>(schema::SESSIONS, &auth.account_id, session_id)?
        else {
            return Err(SessionError::UnknownSession);
        };
        if output_binding(&record).is_none() {
            return Err(SessionError::NotOutput);
        }
        let next_position = position_ms.unwrap_or(record.position_ms);
        let next_duration = duration_ms.or(record.duration_ms);
        let next_volume = volume
            .filter(|volume| *volume <= 100)
            .unwrap_or(record.volume);
        if record.transport == transport
            && record.position_ms == next_position
            && record.duration_ms == next_duration
            && record.volume == next_volume
        {
            return Ok(self.session(record));
        }
        record.transport = transport;
        record.position_ms = next_position;
        record.duration_ms = next_duration;
        record.volume = next_volume;
        record.revision += 1;
        record.updated_by = actor.to_string();
        record.updated_at = self.timestamp();
        self.store
            .put_session_snapshot(&auth.account_id, session_id, &record)?;
        Ok(self.session(record))
    }
}
