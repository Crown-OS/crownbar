use std::sync::Arc;

use crownlink_linux::{
    client::DeviceStatus,
    ipc::proto::{Battery, DeviceClass, DeviceId, Feature, FeatureSet},
};

use crate::crownlink::{PhoneActivity, PhoneCall, Stream};

/// One device linked to this computer right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneDevice {
    pub id: DeviceId,
    pub name: Arc<str>,
    pub class: DeviceClass,
    /// `None` until the device has reported it.
    pub battery: Option<Battery>,
    /// The device's own mobile hotspot; `None` until the device has said.
    pub hotspot: Option<bool>,
    /// What the user allows this device to do.
    pub allowed: FeatureSet,
    /// What is running with it right now.
    pub active: FeatureSet,
    /// An answered call on the device's phone line.
    pub call: Option<PhoneCall>,
    /// What is ongoing on the device, most important first.
    pub activities: Vec<PhoneActivity>,
}

impl PhoneDevice {
    pub(super) fn new(status: &DeviceStatus) -> Self {
        let info = status.info();
        Self {
            id: info.id,
            name: Arc::from(info.name.as_str()),
            class: info.class,
            battery: info.battery,
            hotspot: status.hotspot(),
            allowed: info.features,
            active: info.active,
            call: None,
            activities: Vec::new(),
        }
    }

    /// Everything crownlink says about the device now, keeping the call and
    /// the activities unless the device no longer shares them.
    pub(super) fn refresh(&mut self, status: &DeviceStatus) {
        let info = status.info();
        if *self.name != *info.name {
            self.name = Arc::from(info.name.as_str());
        }
        self.class = info.class;
        self.battery = info.battery;
        self.hotspot = status.hotspot();
        self.allowed = info.features;
        self.active = info.active;
        if !self.allows(Feature::Calls) {
            self.call = None;
        }
        if !self.allows(Feature::LiveActivities) {
            self.activities.clear();
        }
    }

    pub fn allows(&self, feature: Feature) -> bool {
        self.allowed.contains(feature)
    }

    pub fn is_streaming(&self, stream: Stream) -> bool {
        self.active.contains(stream.feature())
    }

    /// Everything streaming from the device, in [`Stream::ALL`] order.
    pub fn streams(&self) -> impl Iterator<Item = Stream> + '_ {
        Stream::ALL
            .into_iter()
            .filter(|stream| self.is_streaming(*stream))
    }
}
