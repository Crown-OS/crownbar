//! One connection to crownlink, from subscribing to the socket closing.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use crownlink_linux::{
    client::{Gained, Resync, calls_topic, decode_event, hotspot_topic},
    ipc::proto::{self, DeviceId, Feature, Topic},
};
use crownos_ipc::{Error, MethodMsg, Pending, adapter::tokio::AsyncClient};
use tokio::time::{sleep_until, timeout};

use crate::{
    bus::{Commands, Publisher},
    crownlink::{
        PhoneCommand, PhoneState, Stream,
        roster::{Followup, Mirror},
        stream::{CAMERA, MIRROR, MONITOR},
    },
    status::Availability,
};

/// How long crownlink may take to say what it already knows. One that takes
/// longer is stuck, and what the bar shows of it is no longer to be believed.
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) struct Session {
    client: AsyncClient,
    pub(super) mirror: Mirror,
    /// Commands sent and not yet answered. Their replies are only read to be
    /// retired, so a slow phone never holds up the loop. They go with the
    /// connection: one that may have worked is never sent again.
    unanswered: Vec<Pending<()>>,
    resync: Resync,
}

impl Session {
    /// Connect and subscribe to everything the state is made of. A client
    /// that missed one kind of event would show that part stale forever.
    /// `directory` overrides crownlink's socket directory.
    pub(super) async fn open(directory: Option<&Path>) -> Option<Self> {
        timeout(PATIENCE, Self::subscribe(directory)).await.ok()?
    }

    async fn subscribe(directory: Option<&Path>) -> Option<Self> {
        let mut client = match directory {
            Some(directory) => AsyncClient::connect_in(directory, proto::SERVICE),
            None => AsyncClient::connect(proto::SERVICE),
        }
        .ok()?;
        client.subscribe::<proto::DevicesChanged>().await.ok()?;
        client.subscribe::<proto::DeviceConnected>().await.ok()?;
        client.subscribe::<proto::CallStateChanged>().await.ok()?;
        client.subscribe::<proto::BatteryChanged>().await.ok()?;
        client.subscribe::<proto::HotspotChanged>().await.ok()?;
        client.subscribe::<proto::FeatureChanged>().await.ok()?;
        client.subscribe::<proto::FeatureFailed>().await.ok()?;
        client
            .subscribe::<proto::LiveActivitiesChanged>()
            .await
            .ok()?;
        client.subscribe::<proto::LocalRingChanged>().await.ok()?;
        let mut mirror = Mirror::default();
        mirror.state.availability = Availability::Ready;
        Some(Self {
            client,
            mirror,
            unanswered: Vec::new(),
            resync: Resync::default(),
        })
    }

    /// Serve until the connection breaks. Returns whether the bar is still
    /// there.
    pub(super) async fn run(
        mut self,
        publish: &Publisher<PhoneState>,
        commands: &mut Commands<PhoneCommand>,
    ) -> bool {
        if self.relist().await.is_err() || self.settle().await.is_err() {
            return true;
        }
        self.publish(publish);
        loop {
            let resync = self.resync.due();
            tokio::select! {
                command = commands.recv() => match command {
                    Some(command) => if self.send(command).is_err() {
                        return true;
                    },
                    None => return false,
                },
                pumped = self.client.pump() => if pumped.is_err() {
                    return true;
                },
                () = wait_until(resync) => if self.reread().await.is_err() {
                    return true;
                },
            }
            if self.settle().await.is_err() {
                return true;
            }
            self.retire_answered();
            self.publish(publish);
            if self.client.client().is_closed() {
                return true;
            }
        }
    }

    fn publish(&self, publish: &Publisher<PhoneState>) {
        publish.edit(|held| {
            let changed = *held != self.mirror.state;
            if changed {
                held.clone_from(&self.mirror.state);
            }
            changed
        });
    }

    /// Apply every queued event in the order crownlink sent them, fetching
    /// whatever one of them leaves unknown before the next is applied.
    async fn settle(&mut self) -> Result<(), Error> {
        while let Some(message) = self.client.client_mut().next_event_raw() {
            let now = Instant::now();
            self.resync.heard_event(now);
            let Some(event) = decode_event(&message) else {
                continue;
            };
            match self.mirror.apply(event, now) {
                Followup::Settled => {}
                Followup::Read(gained) => self.read(gained).await?,
                Followup::Relist => self.relist().await?,
            }
        }
        Ok(())
    }

    /// Events are not replayed and may be dropped, so the listing is the
    /// ground truth after every (re)connect.
    pub(super) async fn relist(&mut self) -> Result<(), Error> {
        let gained = self.list().await?;
        self.read(gained).await
    }

    /// Read everything again, in case an event was dropped without a trace.
    pub(super) async fn reread(&mut self) -> Result<(), Error> {
        self.resync.start();
        self.list().await?;
        self.read(self.mirror.everything_shared()).await
    }

    async fn list(&mut self) -> Result<Vec<Gained>, Error> {
        let listing = self.call(&proto::devices {}).await?;
        let gained = self.mirror.seed(listing);
        if let Some(by) = self.pull(&proto::local_ring {}).await? {
            self.mirror.state.ringing_here = by;
        }
        Ok(gained)
    }

    /// Read what no listing carries of the features in `gained`.
    async fn read(&mut self, gained: Vec<Gained>) -> Result<(), Error> {
        for Gained { link, features } in gained {
            let id = link.device();
            if features.contains(Feature::Hotspot)
                && let Some(document) = self.topic(id, Topic::Hotspot).await?
            {
                self.mirror
                    .read_hotspot(link, hotspot_topic(document.as_deref()));
            }
            if features.contains(Feature::Calls)
                && let Some(document) = self.topic(id, Topic::Calls).await?
            {
                let calls = calls_topic(document.as_deref());
                self.mirror.read_calls(link, &calls, Instant::now());
            }
            if features.contains(Feature::LiveActivities)
                && let Some(activities) = self.pull(&proto::live_activities { id }).await?
            {
                self.mirror.read_activities(link, activities);
            }
        }
        Ok(())
    }

    async fn call<M: MethodMsg<Args = M>>(&mut self, message: &M) -> Result<M::Reply, Error> {
        timeout(PATIENCE, self.client.call::<M>(message, Vec::new()))
            .await
            .unwrap_or(Err(Error::Timeout))
    }

    /// What a pull answers; `None` when crownlink refuses it — a device that
    /// left between the listing and the read, or a feature this crownlink
    /// does not serve — which is no reason to drop the connection.
    async fn pull<M: MethodMsg<Args = M>>(
        &mut self,
        message: &M,
    ) -> Result<Option<M::Reply>, Error> {
        match self.call(message).await {
            Err(Error::Remote(_)) => Ok(None),
            outcome => outcome.map(Some),
        }
    }

    async fn topic(
        &mut self,
        id: DeviceId,
        topic: Topic,
    ) -> Result<Option<Option<Vec<u8>>>, Error> {
        self.pull(&proto::state { id, topic }).await
    }

    /// Commands about a device that is no longer linked, or about a feature
    /// it no longer shares, are dropped here rather than refused by crownlink.
    fn send(&mut self, command: PhoneCommand) -> Result<(), Error> {
        let Some(id) = command.device() else {
            return self
                .client
                .client_mut()
                .notify::<proto::stop_local_ring>(&proto::stop_local_ring {}, Vec::new());
        };
        let shared = command
            .starts()
            .is_none_or(|feature| self.mirror.shares(id, feature));
        if self.mirror.state.device(id).is_none() || !shared {
            return Ok(());
        }
        match command {
            PhoneCommand::Start(_, Stream::Camera) => self.request(&proto::start_camera {
                id,
                options: CAMERA,
            }),
            PhoneCommand::Start(_, Stream::Mic) => self.request(&proto::start_mic { id }),
            PhoneCommand::Start(_, Stream::Mirror) => self.request(&proto::start_mirror {
                id,
                options: MIRROR,
            }),
            PhoneCommand::Start(_, Stream::Monitor) => self.request(&proto::start_monitor {
                id,
                options: MONITOR,
            }),
            PhoneCommand::Stop(_, stream) => self.request(&proto::stop {
                id,
                feature: stream.feature(),
            }),
            PhoneCommand::SetHotspot(_, enabled) => {
                self.request(&proto::set_hotspot { id, enabled })
            }
            PhoneCommand::HangUp(_) => {
                let call_id = self
                    .mirror
                    .state
                    .device(id)
                    .and_then(|device| device.call.as_ref())
                    .map(|call| call.id().to_owned());
                match call_id {
                    Some(call_id) => self.request(&proto::hangup_call { call_id }),
                    None => Ok(()),
                }
            }
            PhoneCommand::LiveAction(_, activity_id, action_id) => {
                self.request(&proto::live_activity_action {
                    id,
                    activity_id: activity_id.to_string(),
                    action_id: action_id.to_string(),
                })
            }
            PhoneCommand::RingDevice(_) => self.request(&proto::ring_device { id }),
            PhoneCommand::StopRinging(_) => self.request(&proto::stop_ringing { id }),
            PhoneCommand::ShareWifi(_, ssid) => self.request(&proto::share_wifi {
                id,
                ssid: ssid.to_string(),
            }),
            PhoneCommand::RequestWifi(_, ssid) => self.request(&proto::request_wifi {
                id,
                ssid: ssid.to_string(),
            }),
            PhoneCommand::StopLocalRing => Ok(()),
        }
    }

    fn request<M: MethodMsg<Args = M, Reply = ()>>(&mut self, message: &M) -> Result<(), Error> {
        let pending = self
            .client
            .client_mut()
            .start_request::<M>(message, Vec::new())?;
        self.unanswered.push(pending);
        Ok(())
    }

    fn retire_answered(&mut self) {
        let client = self.client.client_mut();
        self.unanswered
            .retain(|pending| match client.take(pending) {
                Ok(None) => true,
                Ok(Some(())) => false,
                Err(error) => {
                    log::debug!("crownlink did not carry out a command: {error}");
                    false
                }
            });
    }
}

async fn wait_until(due: Option<Instant>) {
    match due {
        Some(due) => sleep_until(due.into()).await,
        None => std::future::pending().await,
    }
}
