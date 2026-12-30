use crate::device::NodeId;

#[derive(Clone, Debug, PartialEq)]
pub enum AudioCommand {
    /// Whichever output is the default when the command is applied.
    /// Perceptual level ∈ [0, [`MAX_LEVEL`](crate::MAX_LEVEL)].
    SetOutputVolume(f32),
    SetOutputMuted(bool),
    SetInputVolume(f32),
    SetInputMuted(bool),
    /// Any device or stream by id, for a full mixer panel.
    SetNodeVolume {
        id: NodeId,
        level: f32,
    },
    SetNodeMuted {
        id: NodeId,
        muted: bool,
    },
    /// One device by `node.name`, which also finds it after a replug.
    SetDeviceVolume {
        name: String,
        level: f32,
    },
    SetDeviceMuted {
        name: String,
        muted: bool,
    },
    /// By `node.name`: global ids are not stable across a server restart, and
    /// the name is what the session manager persists.
    SetDefaultOutput(String),
    SetDefaultInput(String),
}

impl AudioCommand {
    /// Whether this makes `earlier` moot when both wait to be applied: a drag
    /// sends a level per pointer event, and only the newest is worth writing.
    pub(crate) fn supersedes(&self, earlier: &Self) -> bool {
        use AudioCommand::*;
        match (self, earlier) {
            (SetOutputVolume(_), SetOutputVolume(_))
            | (SetOutputMuted(_), SetOutputMuted(_))
            | (SetInputVolume(_), SetInputVolume(_))
            | (SetInputMuted(_), SetInputMuted(_))
            | (SetDefaultOutput(_), SetDefaultOutput(_))
            | (SetDefaultInput(_), SetDefaultInput(_)) => true,
            (SetNodeVolume { id, .. }, SetNodeVolume { id: before, .. })
            | (SetNodeMuted { id, .. }, SetNodeMuted { id: before, .. }) => id == before,
            (SetDeviceVolume { name, .. }, SetDeviceVolume { name: before, .. })
            | (SetDeviceMuted { name, .. }, SetDeviceMuted { name: before, .. }) => name == before,
            _ => false,
        }
    }
}
