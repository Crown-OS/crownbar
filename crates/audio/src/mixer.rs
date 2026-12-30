use std::{path::PathBuf, sync::Arc};

use tokio::sync::watch;

use crate::{AudioState, CommandSender, ConnectError, publisher::Publisher, queue, server};

/// An app's end of the mixer. The mixer thread ends when every sender of
/// `commands` is dropped.
pub struct Mixer {
    /// The newest state. A slow reader misses intermediate states only.
    pub state: watch::Receiver<Arc<AudioState>>,
    pub commands: CommandSender,
}

#[derive(Debug, Default)]
pub struct MixerOptions {
    /// The socket of the server to use, in place of the session's own.
    pub remote: Option<PathBuf>,
}

/// Starts the mixer on a thread of its own: PipeWire's loop is not async, and
/// its lock blocks until the current iteration finishes.
pub fn start(options: MixerOptions) -> Mixer {
    let (state_sender, state) = watch::channel(Arc::new(AudioState::default()));
    let (commands, command_receiver) = queue::channel();
    let publish = Arc::new(Publisher::new(state_sender));
    let thread_publish = publish.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("crownos-audio".into())
        .spawn(move || server::run(&options, &thread_publish, command_receiver))
    {
        publish.unavailable(&ConnectError::Thread(error));
    }
    Mixer { state, commands }
}
