//! The PipeWire connection.
//!
//! Runs on a thread of its own: `ThreadLoop::lock` blocks until the current
//! loop iteration finishes, so it must never be taken from the event loop or a
//! runtime worker. Registry and node callbacks land on the loop thread and
//! publish straight from there; commands arrive on this thread and take the
//! lock around each batch, a drag's run of levels collapsed to its last.

mod apply;
mod confirm;
mod session;
mod tracked;
mod watch;

use std::{sync::Arc, time::Duration};

use tokio::{
    runtime::{Builder, Runtime},
    time::{Instant, sleep},
};

use crate::{
    ConnectError, MixerOptions, publisher::Publisher, queue::CommandReceiver,
    utils::backoff::Backoff,
};
use session::{Ended, Session};

/// Serves the app until it drops its last command sender.
pub fn run(options: &MixerOptions, publish: &Arc<Publisher>, mut commands: CommandReceiver) {
    let waiter = match Builder::new_current_thread().enable_time().build() {
        Ok(waiter) => waiter,
        Err(error) => return publish.unavailable(&ConnectError::Thread(error)),
    };
    // Sets up the crate's global support libraries and logging. Every other
    // call in the crate, `ThreadLoop::new` included, assumes it has run.
    pipewire_native::init();

    let mut backoff = Backoff::default();
    loop {
        let started = Instant::now();
        let error = match Session::open(options, publish) {
            Ok(session) => match session.serve(&mut commands, &waiter, publish) {
                Ended::AppGone => return,
                Ended::Lost => ConnectError::Lost,
            },
            Err(error) => error,
        };
        publish.unavailable(&error);
        if !discard_during(backoff.after(started), &mut commands, &waiter) {
            return;
        }
    }
}

/// Waits out `pause` and discards what is asked for in the meantime: it was
/// meant for the devices of the lost server. Returns whether the app is still
/// there.
fn discard_during(pause: Duration, commands: &mut CommandReceiver, waiter: &Runtime) -> bool {
    waiter.block_on(async {
        let deadline = sleep(pause);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                batch = commands.next_batch() => if batch.is_none() {
                    return false;
                },
                () = &mut deadline => return true,
            }
        }
    })
}
