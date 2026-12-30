use std::{sync::Arc, time::Duration};

use pipewire_native::{
    context::Context,
    core::Core,
    keys,
    properties::Properties,
    proxy::{HasProxy, ProxyEvents, registry::Registry},
    some_closure,
    thread_loop::ThreadLoop,
};
use tokio::{
    runtime::Runtime,
    sync::Notify,
    time::{Instant, sleep_until},
};

use super::{apply::apply, confirm::revert_unconfirmed, tracked::Bound, watch::watch};
use crate::{
    AudioCommand, AudioState, ConnectError, MixerOptions, publisher::Publisher,
    queue::CommandReceiver,
};

/// How long the server and the session manager have to confirm a change.
const CONFIRMATION: Duration = Duration::from_secs(2);

pub enum Ended {
    Lost,
    AppGone,
}

enum Next {
    Batch(Vec<AudioCommand>),
    /// The last batch had enough time to be confirmed.
    Settled,
    Ended(Ended),
}

/// One connection to the server. A server restart, or any message the client
/// library cannot decode, ends it; [`run`](super::run) then opens a fresh one,
/// because the library never reconnects on its own and would leave the app
/// showing the devices of a dead connection.
pub struct Session {
    thread_loop: ThreadLoop,
    core: Core,
    _context: Context,
    _registry: Registry,
    tracked: Bound,
    lost: Arc<Notify>,
}

impl Session {
    pub fn open(options: &MixerOptions, publish: &Arc<Publisher>) -> Result<Self, ConnectError> {
        let mut client = Properties::new();
        if let Some(remote) = &options.remote {
            client.set(keys::REMOTE_NAME, remote.to_string_lossy().into_owned());
        }

        let thread_loop = ThreadLoop::new(&Properties::new()).ok_or(ConnectError::Loop)?;
        let context = Context::new(thread_loop.main_loop(), Properties::new())?;
        let core = context.connect(Some(client))?;
        let registry = core.registry()?;

        let lost = Arc::new(Notify::new());
        core.proxy().add_listener(ProxyEvents {
            error: some_closure!([^(lost)] _seq, _res, _message, {
                lost.notify_one();
            }),
            ..Default::default()
        });

        let tracked = Bound::default();
        publish.edit(|state| {
            *state = AudioState::connected();
            true
        });
        watch(&registry, &tracked, publish);
        thread_loop.run();

        Ok(Self {
            thread_loop,
            core,
            _context: context,
            _registry: registry,
            tracked,
            lost,
        })
    }

    pub fn serve(
        &self,
        commands: &mut CommandReceiver,
        waiter: &Runtime,
        publish: &Publisher,
    ) -> Ended {
        let mut settled_at = None;
        loop {
            let next = waiter.block_on(self.next(commands, settled_at));
            let _guard = self.thread_loop.lock();
            match next {
                Next::Batch(batch) => {
                    publish.edit(|state| state.failure.take().is_some());
                    for command in batch {
                        if let Err(failure) = apply(command, &self.tracked, publish) {
                            publish.failed(failure);
                        }
                    }
                    settled_at = Some(Instant::now() + CONFIRMATION);
                }
                Next::Settled => {
                    revert_unconfirmed(&self.tracked, publish);
                    settled_at = None;
                }
                Next::Ended(ended) => return ended,
            }
        }
    }

    async fn next(&self, commands: &mut CommandReceiver, settled_at: Option<Instant>) -> Next {
        let settled = async {
            match settled_at {
                Some(moment) => sleep_until(moment).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = self.lost.notified() => Next::Ended(Ended::Lost),
            batch = commands.next_batch() => {
                batch.map_or(Next::Ended(Ended::AppGone), Next::Batch)
            }
            () = settled => Next::Settled,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.thread_loop.quit();
        self.core.disconnect();
        self.tracked.clear();
    }
}
