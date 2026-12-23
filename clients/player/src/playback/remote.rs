use super::*;
use crate::core::session::Command;

pub(super) fn replace(len: usize, track_ids: Vec<String>, index: usize) -> Vec<Command> {
    let mut commands = Vec::new();
    if len > 0 {
        commands.push(Clear {});
    }
    commands.push(Add {
        track_ids,
        index: None,
    });
    commands.extend([Jump { index }, Play {}]);
    commands
}

pub(super) struct Transfer {
    target: String,
    selected: String,
    queue: Vec<String>,
    cursor: usize,
    position: u32,
}
pub(super) type Completion = Result<Option<Transfer>, Error>;

// Inserting at zero preserves effective order even on a shuffled output.
// An empty queue selects its first addition. No jump RPC is needed for it.
fn speaker_commands(len: usize, queue: &[String], cursor: usize) -> Result<Vec<Command>, Error> {
    if cursor >= queue.len() {
        return Err(Error::Session("Choose music on this phone first."));
    }
    let mut commands = replace(len, queue.to_vec(), cursor);
    for command in &mut commands {
        if let Add { index, .. } = command {
            *index = Some(0);
        }
    }
    if cursor == 0 {
        commands.retain(|c| !matches!(c, Jump { .. }));
    }
    Ok(commands)
}

impl<F: Fn(Update)> Host<F> {
    pub(super) fn play_on_speaker(&mut self, id: String) -> Result<(), Error> {
        let target = self
            .others
            .get(&id)
            .filter(|s| s.output.is_some())
            .ok_or(Error::Session("Select an available speaker."))?;
        self.copy_queue(id, target.queue.len())
    }

    fn copy_queue(&mut self, id: String, len: usize) -> Result<(), Error> {
        let cursor = self
            .session
            .cursor
            .ok_or(Error::Session("Choose music on this phone first."))?;
        let commands = speaker_commands(len, &self.session.queue, cursor)?;
        let copy = Transfer {
            target: id.clone(),
            selected: self.selected.clone(),
            queue: self.session.queue.clone(),
            cursor,
            position: self.position(),
        };
        self.dispatch(id, commands, Some(copy))
    }

    pub(super) fn dispatch(
        &mut self,
        id: String,
        commands: Vec<Command>,
        transfer: Option<Transfer>,
    ) -> Result<(), Error> {
        let s = self
            .others
            .get(&id)
            .ok_or(Error::Session("This session no longer exists."))?;
        if !s.unavailable.is_empty() {
            return Err(Error::Session(
                "The core that runs this session cannot be reached now.",
            ));
        }
        self.message(true, &format!("Sending to {}…", s.name));
        // Realtime may confirm the seek before the HTTP response arrives.
        if let [Seek { position_ms }] = commands.as_slice() {
            self.pending_seek = Some((id.clone(), s.revision, *position_ms));
        }
        // A view is controlled on the core that hosts it: cores do not forward commands
        // (D61), and the device token works on every core of the account (D152), only
        // where the trust table allows it (D155).
        let (client, host) = (self.client.clone(), s.host_core.clone());
        self.sends.spawn(async move {
            let rpc = match host {
                Some(node) => client.session_core(&node).await?,
                None => client,
            };
            for command in commands {
                // The core acknowledges output effects only after committing them.
                // Don't race the next command or retry an ambiguous timeout.
                rpc.send(&id, command).await?;
            }
            Ok(transfer)
        });
        Ok(())
    }

    pub(super) async fn finish_send(&mut self, result: Completion) {
        let result = match result {
            Ok(Some(copy)) => self.finish_copy(copy).await,
            Ok(None) => Ok(()),
            Err(e) => {
                self.pending_seek = None;
                Err(e)
            }
        };
        self.feedback(result);
    }

    async fn finish_copy(&mut self, copy: Transfer) -> Result<(), Error> {
        // Only pause once Play has succeeded. Never interrupt a new local queue
        // or take focus back after the user explicitly selected another device.
        let same = self.session.queue == copy.queue && self.session.cursor == Some(copy.cursor);
        let position_ms = if same { self.position() } else { copy.position };
        if same && self.selected == copy.selected {
            self.select(copy.target.clone()).await?;
        }
        // Ownership and a loaded stream are required for output Seek.
        if position_ms > 0 {
            self.dispatch(copy.target, vec![Seek { position_ms }], None)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
