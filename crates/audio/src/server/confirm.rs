//! Changes that are on show but that PipeWire has not confirmed.

use super::tracked::Bound;
use crate::{
    CommandFailure,
    device::{NodeId, Role, Volume},
    publisher::Publisher,
};

/// Puts back what the server last reported for `nodes`. An error that belongs
/// to none of the changes on show changes nothing.
pub fn revert(publish: &Publisher, nodes: &[(NodeId, Volume)], failure: CommandFailure) {
    publish.edit(|state| {
        let mut reverted = !nodes.is_empty();
        for (id, confirmed) in nodes {
            reverted |= state.set_volume(*id, *confirmed);
        }
        if reverted {
            log::info!("audio change put back: {failure}");
            state.failure = Some(failure);
        }
        reverted
    });
}

/// Called when the server had enough time to confirm every change. The caller
/// holds the loop lock.
pub fn revert_unconfirmed(tracked: &Bound, publish: &Publisher) {
    let mut guard = tracked.lock();
    let chosen = std::mem::take(&mut guard.chosen);
    let confirmed: Vec<_> = guard
        .nodes
        .iter_mut()
        .filter_map(|(id, node)| node.pending.take().map(|_| (*id, node.confirmed)))
        .collect();
    drop(guard);

    revert(publish, &confirmed, CommandFailure::NotConfirmed);
    let state = publish.read();
    let ignored = chosen.iter().any(|(role, name)| {
        let default = match role {
            Role::Output => state.default_output(),
            _ => state.default_input(),
        };
        default.is_none_or(|device| device.name != *name)
    });
    if ignored {
        publish.failed(CommandFailure::NotConfirmed);
    }
}
