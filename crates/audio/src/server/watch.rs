//! The registry, and every object the mixer binds from it. Anything else is
//! ignored without binding, so the client holds no proxies it never reads.

use std::sync::Arc;

use pipewire_native::{
    proxy::{
        HasProxy, ProxyEvents,
        device::{Device as PwDevice, DeviceEvents},
        metadata::{Metadata, MetadataEvents},
        node::{Node, NodeChangeMask, NodeEvents, NodeState},
        registry::{Registry, RegistryEvents},
    },
    some_closure, types,
};
use pipewire_native_spa::param::ParamType;

use super::{
    confirm::revert,
    tracked::{Bound, Card, TrackedNode},
};
use crate::{
    CommandFailure,
    device::{CardId, Device, NodeId, Role, Stream, Volume},
    props,
    publisher::Publisher,
    route::{self, Routes},
    utils::default_name,
};

/// The session-wide metadata object, the only place the default sink and
/// source are written.
const DEFAULT_METADATA: &str = "default";
const AUDIO_DEVICE: &str = "Audio/Device";
const DEFAULT_SINK_KEY: &str = "default.audio.sink";
const DEFAULT_SOURCE_KEY: &str = "default.audio.source";

pub fn watch(registry: &Registry, tracked: &Bound, publish: &Arc<Publisher>) {
    registry.add_listener(RegistryEvents {
        global: some_closure!([registry ^(tracked, publish)] global, _permissions, type_, version, properties, {
            match type_ {
                types::interface::NODE => {
                    let Some(role) = Role::classify(properties) else { return };
                    let Ok(bound) = registry.bind(global, type_, version) else { return };
                    let Some(node) = bound.downcast::<Node>() else { return };
                    let id = properties.get_u64("object.serial").unwrap_or(global.into());
                    follow_node(&node, id, tracked, publish);
                    tracked.lock().nodes.insert(id, TrackedNode { global, node, confirmed: Volume::default(), pending: None });
                    let properties = properties.clone();
                    publish.edit(|state| {
                        match role {
                            Role::Output => state.outputs.push(Device::from_props(id, &properties, role)),
                            Role::Input => state.inputs.push(Device::from_props(id, &properties, role)),
                            Role::PlaybackStream => state.playback.push(Stream::from_props(id, &properties)),
                            Role::RecordStream => state.recording.push(Stream::from_props(id, &properties)),
                            Role::Camera => state.cameras.push(Stream::from_props(id, &properties)),
                        }
                        state.resolve();
                        true
                    });
                }
                types::interface::DEVICE if properties.get("media.class") == Some(AUDIO_DEVICE) => {
                    let Ok(bound) = registry.bind(global, type_, version) else { return };
                    let Some(device) = bound.downcast::<PwDevice>() else { return };
                    follow_routes(&device, global, tracked, publish);
                    tracked.lock().cards.insert(global, Card { device, routes: Routes::default() });
                }
                types::interface::METADATA if properties.get("metadata.name") == Some(DEFAULT_METADATA) => {
                    let Ok(bound) = registry.bind(global, type_, version) else { return };
                    let Some(metadata) = bound.downcast::<Metadata>() else { return };
                    follow_defaults(&metadata, publish);
                    tracked.lock().metadata = Some((global, metadata));
                }
                _ => {}
            }
        }),
        global_remove: some_closure!([^(tracked, publish)] global, {
            let mut guard = tracked.lock();
            let node = guard.remove_node(global);
            let card = guard.cards.remove(&global);
            let metadata = guard.metadata.take_if(|(metadata, _)| *metadata == global);
            drop(guard);
            publish.edit(|state| {
                let node_left = node.as_ref().is_some_and(|(id, _)| state.remove(*id));
                let defaults_left = metadata.is_some()
                    && (state.set_default(Role::Output, None) | state.set_default(Role::Input, None));
                node_left || defaults_left
            });
            drop(card);
        }),
    });
}

/// Follow one node's volume and mute. `subscribe_params` is what makes this
/// push rather than poll — the server re-sends `Props` on every change,
/// including ones made by other applications.
fn follow_node(node: &Node, id: NodeId, tracked: &Bound, publish: &Arc<Publisher>) {
    node.add_listener(NodeEvents {
        // The registry global carries only a summary of a node's properties;
        // the full set — the card's icon, bus and ALSA keys, which is what
        // classification needs — arrives here.
        info: some_closure!([^(publish)] info, {
            // `info` also arrives for a bare state or params change, carrying
            // no properties at all. Taking those as the node's property set
            // would blank its name — and a device whose name no longer matches
            // `default.audio.sink` stops being the default.
            let properties = info
                .mask
                .contains(NodeChangeMask::PROPS)
                .then(|| info.props.clone());
            let active = info.state == NodeState::Running;
            publish.edit(|state| state.describe(id, properties.as_ref(), active));
        }),
        param: some_closure!([^(tracked, publish)] _seq, param, _index, _next, pod, {
            if param != ParamType::Props {
                return;
            }
            let update = props::decode(pod);
            let mut guard = tracked.lock();
            let Some(node) = guard.nodes.get_mut(&id) else { return };
            update.apply(&mut node.confirmed);
            let confirmed = node.confirmed;
            if node.pending == Some(confirmed) {
                node.pending = None;
            }
            drop(guard);
            publish.edit(|state| state.set_volume(id, confirmed));
        }),
    });
    node.proxy().add_listener(ProxyEvents {
        error: some_closure!([^(tracked, publish)] _seq, _res, message, {
            let confirmed = tracked.lock().nodes.get_mut(&id).and_then(|node| node.pending.take().map(|_| node.confirmed));
            if let Some(confirmed) = confirmed {
                revert(publish, &[(id, confirmed)], CommandFailure::Refused(message.into()));
            }
        }),
        ..Default::default()
    });
    if let Err(error) = node.subscribe_params(&[ParamType::Props]) {
        log::info!("could not follow volume on node {id}: {error}");
    }
}

/// Follow a card's routes. A route carries the volume stage the rest of the
/// desktop reads and writes, so this is what keeps every mixer and the
/// machine's volume keys showing the same number.
fn follow_routes(device: &PwDevice, card: CardId, tracked: &Bound, publish: &Arc<Publisher>) {
    device.add_listener(DeviceEvents {
        info: None,
        param: some_closure!([^(tracked)] _seq, param, _index, _next, pod, {
            if param != ParamType::Route {
                return;
            }
            let Some(port) = route::decode(pod) else { return };
            if let Some(card) = tracked.lock().cards.get_mut(&card) {
                card.routes.follow(port);
            }
        }),
    });
    device.proxy().add_listener(ProxyEvents {
        error: some_closure!([^(tracked, publish)] _seq, _res, message, {
            let state = publish.read();
            let mut guard = tracked.lock();
            let nodes: Vec<_> = state
                .devices()
                .filter(|(device, _)| device.card == Some(card))
                .filter_map(|(device, _)| {
                    let node = guard.nodes.get_mut(&device.id)?;
                    node.pending.take()?;
                    Some((device.id, node.confirmed))
                })
                .collect();
            drop(guard);
            revert(publish, &nodes, CommandFailure::Refused(message.into()));
        }),
        ..Default::default()
    });
    if let Err(error) = device.subscribe_params(&[ParamType::Route]) {
        log::info!("could not follow routes on card {card}: {error}");
    }
}

fn follow_defaults(metadata: &Metadata, publish: &Arc<Publisher>) {
    metadata.add_listener(MetadataEvents {
        property: some_closure!([^(publish)] subject, key, _type, value, {
            // Subject 0 is the session itself; per-node metadata is something
            // else entirely and must not be read as a default.
            if subject != 0 {
                return;
            }
            let role = match key {
                Some(DEFAULT_SINK_KEY) => Role::Output,
                Some(DEFAULT_SOURCE_KEY) => Role::Input,
                _ => return,
            };
            let name = value.and_then(default_name::decode);
            publish.edit(|state| state.set_default(role, name));
        }),
    });
    metadata.proxy().add_listener(ProxyEvents {
        error: some_closure!([^(publish)] _seq, _res, message, {
            publish.failed(CommandFailure::Refused(message.into()));
        }),
        ..Default::default()
    });
}
