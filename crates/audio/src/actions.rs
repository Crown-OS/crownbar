//! Local audio actions on a mixer that the caller already owns.

pub use crownos_actions_core::desktop::OutputRequest;

use crate::{AudioCommand, MAX_LEVEL, Mixer, SendError, Volume};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutputReply {
    /// The current snapshot can include a pending change.
    Reading(Volume),
    /// The mixer queued the command. Watch the server for its result.
    Accepted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OutputError {
    #[error("the mixer is offline")]
    Offline,
    #[error("the requested output is unavailable")]
    Missing,
    #[error("the volume exceeds the mixer limit")]
    InvalidVolume,
    #[error(transparent)]
    Queue(#[from] SendError),
}

impl Mixer {
    /// Resolve the output once, before queueing. The command carries the
    /// node serial so a default change cannot redirect a pending request.
    pub fn request_output(&self, request: OutputRequest<'_>) -> Result<OutputReply, OutputError> {
        let state = self.state.borrow();
        if !state.availability.usable() {
            return Err(OutputError::Offline);
        }
        let name = match request {
            OutputRequest::Get { name }
            | OutputRequest::SetVolume { name, .. }
            | OutputRequest::SetMuted { name, .. } => name,
        };
        let mut matches = state.outputs.iter().filter(|output| output.name == name);
        let device = matches.next().ok_or(OutputError::Missing)?;
        if name.is_empty() || matches.next().is_some() {
            return Err(OutputError::Missing);
        }
        let id = device.id;
        let command = match request {
            OutputRequest::Get { .. } => return Ok(OutputReply::Reading(device.volume)),
            OutputRequest::SetVolume { percent, .. } => {
                let level = f32::from(percent) / 100.0;
                if level > MAX_LEVEL {
                    return Err(OutputError::InvalidVolume);
                }
                AudioCommand::SetNodeVolume { id, level }
            }
            OutputRequest::SetMuted { muted, .. } => AudioCommand::SetNodeMuted { id, muted },
        };
        self.commands.send(command)?;
        Ok(OutputReply::Accepted)
    }
}
