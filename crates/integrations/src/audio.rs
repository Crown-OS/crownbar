//! Audio devices, volume and streams, from the mixer that Settings uses too.

pub use crownos_audio::*;

use tokio::runtime::Handle;

use crate::bus::{self, Wake};

pub type Channel = bus::Tap<AudioState, AudioCommand>;

/// Starts the mixer and wakes the bar at every change of its state.
pub fn start(wake: &Wake, runtime: &Handle) -> Channel {
    let mixer = crownos_audio::start(MixerOptions::default());
    let mut changes = mixer.state.clone();
    let wake = wake.clone();
    runtime.spawn(async move {
        while changes.changed().await.is_ok() {
            wake.wake();
        }
    });
    Channel::new(mixer.state, move |command| {
        if let Err(error) = mixer.commands.send(command) {
            log::warn!("audio command dropped: {error}");
        }
    })
}
