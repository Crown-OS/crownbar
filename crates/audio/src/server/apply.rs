use super::tracked::Bound;
use crate::{
    AudioCommand, AudioState, CommandFailure,
    device::{Device, NodeId, Role},
    props::{self, PropsUpdate},
    publisher::Publisher,
    route,
    utils::default_name,
};

/// What a default-device choice is written to. The session manager resolves
/// it into the effective key, falls back while the chosen device is absent and
/// returns to it when it comes back; writing the effective key directly is
/// overwritten at its next rescan.
const CONFIGURED_SINK_KEY: &str = "default.configured.audio.sink";
const CONFIGURED_SOURCE_KEY: &str = "default.configured.audio.source";
const JSON: &str = "Spa:String:JSON";

type Applied = Result<(), CommandFailure>;

/// Writes one command to the server. The caller holds the loop lock.
pub fn apply(command: AudioCommand, tracked: &Bound, publish: &Publisher) -> Applied {
    let state = publish.read();
    let default_output = || state.default_output().map(|device| device.id);
    let default_input = || state.default_input().map(|device| device.id);
    let named = |name: &str| state.device_named(name).map(|(device, _)| device.id);
    let (id, change) = match command {
        AudioCommand::SetOutputVolume(level) => (default_output(), PropsUpdate::gain(level)),
        AudioCommand::SetOutputMuted(muted) => (default_output(), PropsUpdate::mute(muted)),
        AudioCommand::SetInputVolume(level) => (default_input(), PropsUpdate::gain(level)),
        AudioCommand::SetInputMuted(muted) => (default_input(), PropsUpdate::mute(muted)),
        AudioCommand::SetNodeVolume { id, level } => (Some(id), PropsUpdate::gain(level)),
        AudioCommand::SetNodeMuted { id, muted } => (Some(id), PropsUpdate::mute(muted)),
        AudioCommand::SetDeviceVolume { name, level } => (named(&name), PropsUpdate::gain(level)),
        AudioCommand::SetDeviceMuted { name, muted } => (named(&name), PropsUpdate::mute(muted)),
        AudioCommand::SetDefaultOutput(name) => {
            return choose_default(tracked, &state.outputs, Role::Output, name);
        }
        AudioCommand::SetDefaultInput(name) => {
            return choose_default(tracked, &state.inputs, Role::Input, name);
        }
    };
    let (id, before) = id
        .and_then(|id| Some((id, state.volume(id)?)))
        .ok_or(CommandFailure::TargetGone)?;

    write(tracked, &state, id, change)?;

    // Show it before the server confirms it. The server echoes the change
    // back a moment later; `confirm` puts the old value back if it does not.
    let mut volume = before;
    change.apply(&mut volume);
    if let Some(node) = tracked.lock().nodes.get_mut(&id) {
        node.pending = Some(volume);
    }
    publish.edit(|state| state.set_volume(id, volume));
    Ok(())
}

/// A node with a card port is written through the route. A Bluetooth sink and
/// an application stream have none, and their own `Props` is the only stage.
fn write(tracked: &Bound, state: &AudioState, id: NodeId, change: PropsUpdate) -> Applied {
    let guard = tracked.lock();
    let route = state.device(id).and_then(|(device, role)| {
        let card = guard.cards.get(&device.card?)?;
        let port = card
            .routes
            .active(device.card_port?, role == Role::Output)?;
        Some((&card.device, port))
    });
    let written = match route {
        Some((card, port)) => route::set(card, port, change),
        None => {
            let node = guard.nodes.get(&id).ok_or(CommandFailure::TargetGone)?;
            props::set(&node.node, change)
        }
    };
    written.map_err(refused)
}

fn choose_default(tracked: &Bound, devices: &[Device], role: Role, name: String) -> Applied {
    if !devices.iter().any(|device| device.name == name) {
        return Err(CommandFailure::TargetGone);
    }
    let key = match role {
        Role::Output => CONFIGURED_SINK_KEY,
        _ => CONFIGURED_SOURCE_KEY,
    };
    let mut guard = tracked.lock();
    let (_, metadata) = guard
        .metadata
        .as_ref()
        .ok_or(CommandFailure::NoSessionManager)?;
    metadata
        .set_property(0, Some(key), Some(JSON), Some(&default_name::encode(&name)))
        .map_err(refused)?;
    guard.chosen.retain(|(chosen, _)| *chosen != role);
    guard.chosen.push((role, name));
    Ok(())
}

fn refused(error: std::io::Error) -> CommandFailure {
    CommandFailure::Refused(error.to_string().into())
}
