use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use pipewire_native::proxy::{device::Device as PwDevice, metadata::Metadata, node::Node};

use crate::{
    device::{CardId, NodeId, Role, Volume},
    route::Routes,
};

/// Bound proxies. Held apart from the published state: a
/// widget has no use for a proxy, and the state has to stay `Clone`.
#[derive(Clone, Default)]
pub struct Bound(Arc<Mutex<Tracked>>);

#[derive(Default)]
pub struct Tracked {
    pub nodes: HashMap<NodeId, TrackedNode>,
    pub cards: HashMap<CardId, Card>,
    pub metadata: Option<(u32, Metadata)>,
    /// The default devices that the session manager was asked for since the
    /// last check.
    pub chosen: Vec<(Role, String)>,
}

pub struct TrackedNode {
    /// The id that the registry announces the removal with.
    pub global: u32,
    pub node: Node,
    /// The volume as the server last reported it, which a refused change goes
    /// back to.
    pub confirmed: Volume,
    pub pending: Option<Volume>,
}

impl Tracked {
    pub fn remove_node(&mut self, global: u32) -> Option<(NodeId, TrackedNode)> {
        let id = *self.nodes.iter().find(|(_, node)| node.global == global)?.0;
        self.nodes.remove_entry(&id)
    }
}

/// One sound card and the ports that are active on it.
pub struct Card {
    pub device: PwDevice,
    pub routes: Routes,
}

impl Bound {
    pub fn lock(&self) -> MutexGuard<'_, Tracked> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops every proxy. The listeners of a proxy hold `Bound`, so the
    /// proxies would keep each other alive past the connection.
    pub fn clear(&self) {
        let proxies = std::mem::take(&mut *self.lock());
        drop(proxies);
    }
}
