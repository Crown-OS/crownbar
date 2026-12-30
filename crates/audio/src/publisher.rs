use std::sync::Arc;

use tokio::sync::watch;

use crate::{AudioState, CommandFailure, ConnectError};

/// The mixer thread's end of the published state.
pub struct Publisher(watch::Sender<Arc<AudioState>>);

impl Publisher {
    pub fn new(sender: watch::Sender<Arc<AudioState>>) -> Self {
        Self(sender)
    }

    /// Edits the published state in place. `change` returns whether it altered
    /// anything, so that a repeated `Props` event does not cost a repaint.
    pub fn edit(&self, change: impl FnOnce(&mut AudioState) -> bool) {
        self.0.send_if_modified(|held| change(Arc::make_mut(held)));
    }

    pub fn read(&self) -> Arc<AudioState> {
        self.0.borrow().clone()
    }

    pub fn unavailable(&self, reason: &ConnectError) {
        log::info!("audio unavailable: {reason}");
        self.0
            .send_replace(Arc::new(AudioState::unavailable(reason)));
    }

    pub fn failed(&self, failure: CommandFailure) {
        log::info!("audio command had no effect: {failure}");
        self.edit(|state| {
            state.failure = Some(failure);
            true
        });
    }
}
