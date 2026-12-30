//! The boundary between a service backend and the UI thread.
//!
//! A service is two halves joined by this module. The backend half owns a
//! [`Publisher`] and a command receiver and lives on the tokio runtime or on a
//! thread of its own; the bar holds a [`Channel`] and never blocks on it.
//!
//! Snapshots travel in a `watch`, so a slow reader only ever misses
//! intermediate states, never the newest one. A [`Wake`] carries no payload of
//! its own: what changed is already published, and the bar re-reads the
//! services it holds when it wakes.

use std::sync::Arc;

use tokio::sync::{mpsc, watch};

/// The one road from any service thread back onto the UI thread. Every bar
/// holds a [`Woken`] of its own, so one wake reaches all of them.
#[derive(Clone)]
pub struct Wake(Arc<watch::Sender<u64>>);

impl Default for Wake {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }
}

impl Wake {
    pub fn wake(&self) {
        self.0.send_modify(|count| *count = count.wrapping_add(1));
    }

    /// A receiver that resolves at every wake from now on.
    pub fn subscribe(&self) -> Woken {
        Woken(self.0.subscribe())
    }
}

/// One bar's end of a [`Wake`]. A wake that lands while nobody is waiting is
/// kept, so none is ever lost between two snapshots being read.
pub struct Woken(watch::Receiver<u64>);

impl Woken {
    /// Resolves at the next wake, or at once if one is already pending.
    pub async fn woken(&mut self) {
        if self.0.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// A backend's outbound half.
pub struct Publisher<S> {
    state: watch::Sender<Arc<S>>,
    wake: Wake,
}

impl<S: Clone> Publisher<S> {
    /// Edit the published snapshot in place and wake the bar if `change`
    /// reports that it altered anything. Returning `false` from a no-op keeps
    /// a chatty backend — PipeWire re-sends `Props` on every nudge — from
    /// costing a repaint.
    pub fn edit(&self, change: impl FnOnce(&mut S) -> bool) -> bool {
        let changed = self
            .state
            .send_if_modified(|held| change(Arc::make_mut(held)));
        if changed {
            self.wake.wake();
        }
        changed
    }

    /// The snapshot as last published, for a backend that needs to read its
    /// own state back rather than mirror it.
    pub fn read(&self) -> Arc<S> {
        self.state.borrow().clone()
    }
}

/// The receiving end of a service's command pipe.
pub type Commands<C> = mpsc::UnboundedReceiver<C>;

/// A backend's half of a service.
pub struct Backend<S, C> {
    pub publish: Publisher<S>,
    pub commands: Commands<C>,
}

/// The bar's half of a service.
pub struct Channel<S, C> {
    state: watch::Receiver<Arc<S>>,
    commands: mpsc::UnboundedSender<C>,
}

impl<S, C> Channel<S, C> {
    /// The newest snapshot. One atomic increment, so a widget may call this
    /// per frame.
    pub fn read(&self) -> Arc<S> {
        self.state.borrow().clone()
    }

    /// Queue a command. Never blocks; a closed pipe means the backend is gone,
    /// which the snapshot's availability already says.
    pub fn send(&self, command: C) {
        let _ = self.commands.send(command);
    }

    /// Both halves of the channel for another backend to follow: a watch on
    /// the snapshots and a pipe for commands.
    pub fn tap(&self) -> Tap<S, C>
    where
        C: Send + 'static,
    {
        let commands = self.commands.clone();
        Tap::new(self.state.clone(), move |command| {
            let _ = commands.send(command);
        })
    }

    /// A pipe of its own into the backend, for a sender that outlives any
    /// borrow of the services — a plugin view's event sink.
    pub fn sender(&self) -> mpsc::UnboundedSender<C> {
        self.commands.clone()
    }
}

/// A service as another backend sees it.
#[derive(Clone)]
pub struct Tap<S, C> {
    pub state: watch::Receiver<Arc<S>>,
    dispatch: Arc<dyn Fn(C) + Send + Sync>,
}

impl<S, C> Tap<S, C> {
    pub fn new(
        state: watch::Receiver<Arc<S>>,
        dispatch: impl Fn(C) + Send + Sync + 'static,
    ) -> Self {
        Self {
            state,
            dispatch: Arc::new(dispatch),
        }
    }

    pub fn read(&self) -> Arc<S> {
        self.state.borrow().clone()
    }

    pub fn send(&self, command: C) {
        (self.dispatch)(command);
    }
}

/// Wire up one service.
pub fn connect<S, C>(initial: S, wake: &Wake) -> (Backend<S, C>, Channel<S, C>) {
    let (state, rx) = watch::channel(Arc::new(initial));
    let (tx, commands) = mpsc::unbounded_channel();
    (
        Backend {
            publish: Publisher {
                state,
                wake: wake.clone(),
            },
            commands,
        },
        Channel {
            state: rx,
            commands: tx,
        },
    )
}
