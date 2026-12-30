use std::sync::Arc;

/// Why the mixer has no connection to the PipeWire server.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("could not start the mixer thread: {0}")]
    Thread(#[source] std::io::Error),
    #[error("could not create a PipeWire loop")]
    Loop,
    #[error("could not connect to PipeWire: {0}")]
    Connect(#[from] std::io::Error),
    #[error("lost the PipeWire connection")]
    Lost,
}

/// Why the last command had no effect.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandFailure {
    #[error("the device or stream is no longer there")]
    TargetGone,
    /// The session manager owns the default devices, and it is not running.
    #[error("no session manager is running")]
    NoSessionManager,
    #[error("PipeWire refused the change: {0}")]
    Refused(Arc<str>),
    /// No error came back, and no confirmation either.
    #[error("the change did not take effect")]
    NotConfirmed,
}
