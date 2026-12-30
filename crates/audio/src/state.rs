use std::sync::Arc;

use pipewire_native::properties::Properties;

use crate::{
    CommandFailure,
    device::{Device, NodeId, Role, Stream, Volume},
};

/// Whether there is a PipeWire server behind the state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Availability {
    /// The first connection attempt is still in progress.
    #[default]
    Starting,
    Ready,
    /// The mixer connects again on its own.
    Unavailable(Arc<str>),
}

impl Availability {
    pub fn usable(&self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioState {
    pub availability: Availability,
    /// Why the last command had no effect, until the next command.
    pub failure: Option<CommandFailure>,
    /// Default first, then by route priority, then description.
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    /// Applications currently playing.
    pub playback: Vec<Stream>,
    /// Applications currently holding the microphone.
    pub recording: Vec<Stream>,
    /// Cameras PipeWire drives; `active` while one is streaming.
    pub cameras: Vec<Stream>,
    /// `node.name` of the session default, as the server resolved it.
    default_output: Option<String>,
    default_input: Option<String>,
}

impl AudioState {
    /// The volume of any device or stream.
    pub fn volume(&self, id: NodeId) -> Option<Volume> {
        let devices = self
            .outputs
            .iter()
            .chain(&self.inputs)
            .map(|d| (d.id, d.volume));
        let streams = self
            .playback
            .iter()
            .chain(&self.recording)
            .map(|s| (s.id, s.volume));
        devices
            .chain(streams)
            .find_map(|(node, volume)| (node == id).then_some(volume))
    }

    /// Fold the default-device names into the per-device flags and put both
    /// lists in the order a panel draws them.
    pub(crate) fn resolve(&mut self) {
        for (devices, default) in [
            (&mut self.outputs, &self.default_output),
            (&mut self.inputs, &self.default_input),
        ] {
            for device in devices.iter_mut() {
                device.default = default.as_deref() == Some(device.name.as_str());
            }
            devices.sort_by(|a, b| {
                b.default
                    .cmp(&a.default)
                    .then(b.priority.cmp(&a.priority))
                    .then_with(|| a.description.cmp(&b.description))
            });
        }
    }

    pub(crate) fn set_default(&mut self, role: Role, name: Option<String>) -> bool {
        let slot = match role {
            Role::Output => &mut self.default_output,
            _ => &mut self.default_input,
        };
        if *slot == name {
            return false;
        }
        *slot = name;
        self.resolve();
        true
    }

    pub(crate) fn set_volume(&mut self, id: NodeId, volume: Volume) -> bool {
        let devices = self
            .outputs
            .iter_mut()
            .chain(self.inputs.iter_mut())
            .map(|d| (d.id, &mut d.volume));
        let streams = self
            .playback
            .iter_mut()
            .chain(self.recording.iter_mut())
            .map(|s| (s.id, &mut s.volume));
        devices
            .chain(streams)
            .find(|(node, _)| *node == id)
            .is_some_and(|(_, held)| std::mem::replace(held, volume) != volume)
    }

    /// The device with this `node.name`, and which list it is in.
    pub(crate) fn device_named(&self, name: &str) -> Option<(&Device, Role)> {
        self.devices().find(|(device, _)| device.name == name)
    }

    /// The device with this id, and which list it is in.
    pub(crate) fn device(&self, id: NodeId) -> Option<(&Device, Role)> {
        self.devices().find(|(device, _)| device.id == id)
    }

    pub(crate) fn devices(&self) -> impl Iterator<Item = (&Device, Role)> {
        let outputs = self.outputs.iter().map(|device| (device, Role::Output));
        outputs.chain(self.inputs.iter().map(|device| (device, Role::Input)))
    }

    /// Apply a node's full property set, and for a stream whether it is
    /// actually moving audio.
    pub(crate) fn describe(
        &mut self,
        id: NodeId,
        properties: Option<&Properties>,
        active: bool,
    ) -> bool {
        let outputs = self.outputs.len();
        if let Some((index, device)) = self
            .outputs
            .iter_mut()
            .chain(self.inputs.iter_mut())
            .enumerate()
            .find(|(_, d)| d.id == id)
        {
            let role = if index < outputs {
                Role::Output
            } else {
                Role::Input
            };
            let changed = properties
                .map(|properties| device.describe(properties, role))
                .unwrap_or(false);
            if changed {
                self.resolve();
            }
            return changed;
        }
        if properties.is_some_and(Stream::is_level_meter) {
            return self.remove(id);
        }
        self.playback
            .iter_mut()
            .chain(self.recording.iter_mut())
            .chain(self.cameras.iter_mut())
            .find(|s| s.id == id)
            .map(|stream| {
                let mut changed = properties
                    .map(|properties| stream.describe(properties))
                    .unwrap_or(false);
                changed |= stream.active != active;
                stream.active = active;
                changed
            })
            .unwrap_or(false)
    }

    pub(crate) fn remove(&mut self, id: NodeId) -> bool {
        let before = self.node_count();
        self.outputs.retain(|d| d.id != id);
        self.inputs.retain(|d| d.id != id);
        self.playback.retain(|s| s.id != id);
        self.recording.retain(|s| s.id != id);
        self.cameras.retain(|s| s.id != id);
        before != self.node_count()
    }

    fn node_count(&self) -> usize {
        self.outputs.len()
            + self.inputs.len()
            + self.playback.len()
            + self.recording.len()
            + self.cameras.len()
    }

    /// The state of a new connection, before the registry announces anything.
    pub(crate) fn connected() -> Self {
        Self {
            availability: Availability::Ready,
            ..Default::default()
        }
    }

    pub(crate) fn unavailable(reason: impl ToString) -> Self {
        Self {
            availability: Availability::Unavailable(reason.to_string().into()),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: NodeId, name: &str, priority: i32) -> Device {
        let mut properties = Properties::new();
        properties.set("node.name", name.into());
        properties.set("priority.session", priority.to_string());
        Device::from_props(id, &properties, Role::Output)
    }

    fn two_outputs() -> AudioState {
        let mut state = AudioState {
            outputs: vec![device(1, "hdmi", 10), device(2, "speakers", 20)],
            ..AudioState::default()
        };
        state.resolve();
        state
    }

    #[test]
    fn a_default_that_is_unplugged_leaves_none_until_the_next_one() {
        let mut state = two_outputs();
        assert!(state.set_default(Role::Output, Some("hdmi".into())));
        assert_eq!(state.outputs[0].name, "hdmi", "the default leads");

        assert!(state.remove(1));
        assert_eq!(state.default_output(), None);
        assert_eq!(state.output_volume(), Volume::default());

        assert!(state.set_default(Role::Output, Some("speakers".into())));
        assert_eq!(state.default_output().map(|device| device.id), Some(2));
        assert!(!state.set_default(Role::Output, Some("speakers".into())));
    }

    #[test]
    fn a_volume_reaches_only_the_node_it_names() {
        let mut state = two_outputs();
        let volume = Volume {
            level: 0.4,
            muted: true,
        };
        assert!(state.set_volume(2, volume));
        assert!(!state.set_volume(2, volume), "nothing changed");
        assert!(!state.set_volume(3, volume), "no such node");
        assert_eq!(state.volume(2), Some(volume));
        assert_eq!(state.volume(1), Some(Volume::default()));
    }

    #[test]
    fn a_device_is_found_by_name_with_its_side() {
        let mut state = two_outputs();
        state.inputs.push(device(5, "yeti", 0));
        let found = |name| {
            state
                .device_named(name)
                .map(|(device, role)| (device.id, role))
        };
        assert_eq!(found("hdmi"), Some((1, Role::Output)));
        assert_eq!(found("yeti"), Some((5, Role::Input)));
        assert_eq!(found("gone"), None);
    }
}
