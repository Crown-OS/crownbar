//! The mixer that every CrownOS app shares: audio devices, volume, mute, the
//! default devices and the application streams, over PipeWire.
//!
//! It is driven by events. The registry announces devices and streams as they
//! appear, and each node pushes its own `Props` when its volume or mute
//! changes. Nothing here polls. This crate has no UI and opens no audio
//! stream; microphone capture is in CrownUI's `audio` crate.
//!
//! [`start`] returns a [`Mixer`]: a `watch` on the newest [`AudioState`], and
//! a bounded queue for [`AudioCommand`]s. The PipeWire server can restart at any time.
//! The state then reads [`Availability::Unavailable`] until the mixer has
//! connected again, and commands sent in the meantime are discarded.
//!
//! A change is on show at once. If PipeWire refuses it, or does not confirm it
//! in time, the state goes back to what PipeWire last reported and
//! [`AudioState::failure`] says why.

mod actions;
mod command;
mod device;
mod error;
mod input;
mod mixer;
mod output;
mod props;
mod publisher;
mod queue;
mod route;
mod server;
mod state;
mod utils;

pub use actions::{OutputError, OutputReply, OutputRequest};
pub use command::AudioCommand;
pub use device::{Device, DeviceKind, MAX_LEVEL, NodeId, Role, Stream, Volume};
pub use error::{CommandFailure, ConnectError};
pub use mixer::{Mixer, MixerOptions, start};
pub use queue::{CommandReceiver, CommandSender, SendError, channel as command_channel};
pub use state::{AudioState, Availability};
