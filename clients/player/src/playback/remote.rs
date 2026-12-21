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
