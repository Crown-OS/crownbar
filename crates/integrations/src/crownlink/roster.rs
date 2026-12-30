//! Folding what crownlink says into the devices the bar shows.
//!
//! Pure, so every edge case is a unit test: the session feeds it listings and
//! events and does whatever it asks for next. Which devices are linked and what
//! they may show is crownlink's own [`Roster`] to say; this adds the calls and
//! the activities, which only events and reads carry.

use std::time::Instant;

use crownlink_linux::{
    client::{Gained, LinkId, Roster, Update},
    ipc::proto::{CallInfo, DeviceId, DeviceInfo, Event, Feature, LiveActivity},
};

use crate::crownlink::{PhoneDevice, PhoneState, activity, call};

/// What the session must fetch before the state is whole again.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Followup {
    Settled,
    /// Features that devices just began to share, with what no listing
    /// carries: the hotspot, the call and the activities.
    Read(Vec<Gained>),
    /// An event before this one was lost.
    Relist,
}

/// The bar's copy of crownlink's devices.
#[derive(Default)]
pub(super) struct Mirror {
    roster: Roster,
    pub(super) state: PhoneState,
}

impl PhoneState {
    pub fn device(&self, id: DeviceId) -> Option<&PhoneDevice> {
        self.devices.iter().find(|device| device.id == id)
    }
}

impl Mirror {
    /// Take `listing` as the whole truth about which devices are linked, and
    /// return what they began to share. A device missing from it, or listed
    /// but no longer connected, goes with its call and its streams.
    pub(super) fn seed(&mut self, listing: Vec<DeviceInfo>) -> Vec<Gained> {
        let changes = self.roster.adopt(listing);
        self.project();
        changes.gained
    }

    /// Everything the devices share, to read again when events may be lost.
    pub(super) fn everything_shared(&self) -> Vec<Gained> {
        self.roster.everything_shared().collect()
    }

    pub(super) fn shares(&self, id: DeviceId, feature: Feature) -> bool {
        self.roster.shared(id).contains(feature)
    }

    /// What reads found. crownlink answered after every event applied so far,
    /// so an answer replaces them; the events after it are still queued.
    pub(super) fn read_hotspot(&mut self, link: LinkId, enabled: Option<bool>) {
        if matches!(self.roster.set_hotspot(link, enabled), Update::Changed(_)) {
            self.project();
        }
    }

    pub(super) fn read_calls(&mut self, link: LinkId, listed: &[CallInfo], now: Instant) {
        if let Some(device) = self.answered(link, Feature::Calls) {
            call::settle(&mut device.call, listed, now);
        }
    }

    pub(super) fn read_activities(&mut self, link: LinkId, live: Vec<LiveActivity>) {
        if let Some(device) = self.answered(link, Feature::LiveActivities) {
            activity::follow(&mut device.activities, live);
        }
    }

    pub(super) fn apply(&mut self, event: Event, now: Instant) -> Followup {
        let followup = match self.roster.apply(&event) {
            Update::Unchanged => Followup::Settled,
            Update::Changed(changes) => {
                self.project();
                Followup::Read(changes.gained)
            }
            Update::Relist => return Followup::Relist,
        };
        match event {
            Event::CallStateChanged(event) => {
                if let Some(device) = self.sharing(event.id, Feature::Calls) {
                    call::follow(&mut device.call, &event.call, now);
                }
            }
            Event::LiveActivitiesChanged(event) => {
                if let Some(device) = self.sharing(event.id, Feature::LiveActivities) {
                    activity::follow(&mut device.activities, event.activities);
                }
            }
            Event::LocalRingChanged(event) => self.state.ringing_here = event.by,
            Event::FeatureFailed(event) => log::debug!(
                "crownlink: {:?} failed on {}: {}",
                event.feature,
                event.id,
                event.reason
            ),
            _ => {}
        }
        followup
    }

    /// The device an answer about `feature` is for, or `None` when what was
    /// asked under `link` is out of date.
    fn answered(&mut self, link: LinkId, feature: Feature) -> Option<&mut PhoneDevice> {
        self.roster
            .is_current(link, feature)
            .then(|| self.sharing(link.device(), feature))
            .flatten()
    }

    /// The device to show something of `feature` on, or `None` when it does
    /// not share it, whatever it sent.
    fn sharing(&mut self, id: DeviceId, feature: Feature) -> Option<&mut PhoneDevice> {
        self.roster
            .shared(id)
            .contains(feature)
            .then(|| self.state.devices.iter_mut().find(|device| device.id == id))
            .flatten()
    }

    /// The linked devices of the roster, by name, each keeping the call and
    /// the activities it still shares.
    fn project(&mut self) {
        let mut previous = std::mem::take(&mut self.state.devices);
        self.state.devices = self
            .roster
            .devices()
            .iter()
            .filter(|status| status.link().is_some())
            .map(
                |status| match previous.iter().position(|held| held.id == status.id()) {
                    Some(index) => {
                        let mut device = previous.swap_remove(index);
                        device.refresh(status);
                        device
                    }
                    None => PhoneDevice::new(status),
                },
            )
            .collect();
        self.state
            .devices
            .sort_by(|left, right| left.name.cmp(&right.name).then(left.id.cmp(&right.id)));
    }
}

/// For the tests of what draws the state, which hold no session.
#[cfg(test)]
impl PhoneState {
    pub(crate) fn seed(&mut self, listing: Vec<DeviceInfo>) -> Vec<Gained> {
        self.mirrored(|mirror| mirror.seed(listing))
    }

    pub(crate) fn apply(&mut self, event: Event, now: Instant) -> Followup {
        self.mirrored(|mirror| mirror.apply(event, now))
    }

    fn mirrored<T>(&mut self, step: impl FnOnce(&mut Mirror) -> T) -> T {
        let mut mirror = Mirror::default();
        mirror.roster.adopt(
            self.devices
                .iter()
                .map(|device| DeviceInfo {
                    id: device.id,
                    name: device.name.to_string(),
                    class: device.class,
                    trusted: true,
                    connected: true,
                    link: crownlink_linux::ipc::proto::LinkKind::Lan,
                    battery: device.battery,
                    features: device.allowed,
                    active: device.active,
                })
                .collect(),
        );
        for shared in mirror.everything_shared() {
            let held = self.device(shared.link.device());
            mirror
                .roster
                .set_hotspot(shared.link, held.and_then(|device| device.hotspot));
        }
        mirror.state = std::mem::take(self);
        let outcome = step(&mut mirror);
        *self = mirror.state;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use crownlink_linux::ipc::proto::{
        Battery, BatteryChanged, CallStateChanged, CallStatus, DeviceClass, DeviceConnected,
        DevicesChanged, FeatureChanged, FeatureFailed, FeatureState, HotspotChanged, LinkKind,
    };

    use super::*;
    use crate::crownlink::Stream;

    const PIXEL: DeviceId = DeviceId([1; 32]);
    const ONEPLUS: DeviceId = DeviceId([2; 32]);

    fn listed(id: DeviceId, name: &str, active: &[Feature]) -> DeviceInfo {
        DeviceInfo {
            id,
            name: name.to_owned(),
            class: DeviceClass::Phone,
            trusted: true,
            connected: true,
            link: LinkKind::Lan,
            battery: Some(Battery {
                percent: 80,
                charging: false,
            }),
            features: Feature::ALL.into_iter().collect(),
            active: active.iter().copied().collect(),
        }
    }

    fn call(id: &str, number: &str, status: CallStatus) -> CallInfo {
        CallInfo {
            call_id: id.to_owned(),
            number: number.to_owned(),
            contact_name: None,
            status,
            answered_unix_ms: None,
        }
    }

    fn call_event(id: DeviceId, call: CallInfo) -> Event {
        Event::CallStateChanged(CallStateChanged { id, call })
    }

    fn devices_of(gained: &[Gained]) -> Vec<DeviceId> {
        gained.iter().map(|gained| gained.link.device()).collect()
    }

    fn streams(state: &PhoneState, id: DeviceId) -> Vec<Stream> {
        state
            .device(id)
            .map(|device| device.streams().collect())
            .unwrap_or_default()
    }

    #[test]
    fn no_devices_is_an_empty_roster() {
        let mut state = PhoneState::default();
        assert!(state.seed(Vec::new()).is_empty());
        assert!(state.devices.is_empty());
    }

    #[test]
    fn every_device_is_tracked_on_its_own_in_a_stable_order() {
        let mut state = PhoneState::default();
        let arrived = state.seed(vec![
            listed(PIXEL, "Pixel 8", &[Feature::Camera]),
            listed(ONEPLUS, "OnePlus 11 5G", &[Feature::Mic, Feature::Mirror]),
        ]);
        assert_eq!(devices_of(&arrived), [PIXEL, ONEPLUS]);
        let names: Vec<_> = state.devices.iter().map(|d| &*d.name).collect();
        assert_eq!(names, ["OnePlus 11 5G", "Pixel 8"]);
        assert_eq!(streams(&state, PIXEL), [Stream::Camera]);
        assert_eq!(streams(&state, ONEPLUS), [Stream::Mic, Stream::Mirror]);

        let now = Instant::now();
        state.apply(
            Event::HotspotChanged(HotspotChanged {
                id: ONEPLUS,
                enabled: true,
            }),
            now,
        );
        state.apply(call_event(PIXEL, call("1", "123", CallStatus::Active)), now);
        let pixel = state.device(PIXEL).map(|d| (d.hotspot, d.call.is_some()));
        let oneplus = state.device(ONEPLUS).map(|d| (d.hotspot, d.call.is_some()));
        assert_eq!(pixel, Some((None, true)));
        assert_eq!(oneplus, Some((Some(true), false)));
    }

    #[test]
    fn a_device_that_goes_mid_call_takes_its_call_and_streams_with_it() {
        let now = Instant::now();
        let mut state = PhoneState::default();
        state.seed(vec![
            listed(PIXEL, "Pixel 8", &[Feature::Camera]),
            listed(ONEPLUS, "OnePlus", &[]),
        ]);
        state.apply(call_event(PIXEL, call("1", "123", CallStatus::Active)), now);
        let mut gone = listed(PIXEL, "Pixel 8", &[Feature::Camera]);
        gone.connected = false;
        let followup = state.apply(
            Event::DevicesChanged(DevicesChanged {
                devices: vec![gone, listed(ONEPLUS, "OnePlus", &[])],
            }),
            now,
        );
        assert_eq!(followup, Followup::Read(Vec::new()));
        assert!(state.device(PIXEL).is_none());
        assert!(state.device(ONEPLUS).is_some());

        state.apply(
            Event::DeviceConnected(DeviceConnected {
                id: ONEPLUS,
                name: "OnePlus".to_owned(),
                connected: false,
            }),
            now,
        );
        assert!(state.devices.is_empty());
    }

    #[test]
    fn a_device_listed_twice_is_one_device() {
        let mut state = PhoneState::default();
        let arrived = state.seed(vec![
            listed(PIXEL, "Pixel 8", &[]),
            listed(ONEPLUS, "OnePlus", &[]),
            listed(PIXEL, "Pixel 8 (renamed)", &[]),
        ]);
        assert_eq!(devices_of(&arrived), [PIXEL, ONEPLUS]);
        let ids: Vec<_> = state.devices.iter().map(|device| device.id).collect();
        assert_eq!(ids, [ONEPLUS, PIXEL]);
    }

    #[test]
    fn a_relisting_keeps_what_only_events_carry() {
        let now = Instant::now();
        let mut state = PhoneState::default();
        state.seed(vec![listed(PIXEL, "Pixel 8", &[])]);
        state.apply(call_event(PIXEL, call("1", "123", CallStatus::Active)), now);
        state.apply(
            Event::HotspotChanged(HotspotChanged {
                id: PIXEL,
                enabled: true,
            }),
            now,
        );
        let arrived = state.seed(vec![listed(PIXEL, "Pixel 8 Pro", &[Feature::Mic])]);
        assert!(arrived.is_empty());
        let pixel = state.device(PIXEL);
        assert_eq!(pixel.map(|d| &*d.name), Some("Pixel 8 Pro"));
        assert_eq!(pixel.and_then(|d| d.hotspot), Some(true));
        assert!(pixel.is_some_and(|d| d.call.is_some() && d.is_streaming(Stream::Mic)));
    }

    #[test]
    fn a_failed_feature_stops_even_if_its_state_change_is_lost() {
        let now = Instant::now();
        let mut state = PhoneState::default();
        state.seed(vec![listed(PIXEL, "Pixel 8", &[])]);
        state.apply(
            Event::FeatureChanged(FeatureChanged {
                id: PIXEL,
                feature: Feature::Monitor,
                state: FeatureState::Active,
            }),
            now,
        );
        assert_eq!(streams(&state, PIXEL), [Stream::Monitor]);
        state.apply(
            Event::FeatureFailed(FeatureFailed {
                id: PIXEL,
                feature: Feature::Monitor,
                reason: "the phone went to sleep".to_owned(),
            }),
            now,
        );
        assert!(streams(&state, PIXEL).is_empty());
    }

    #[test]
    fn events_about_unknown_devices_change_nothing_but_a_new_one_asks_for_a_listing() {
        let now = Instant::now();
        let mut state = PhoneState::default();
        state.seed(vec![listed(PIXEL, "Pixel 8", &[])]);
        let before = state.clone();
        state.apply(call_event(ONEPLUS, call("1", "1", CallStatus::Active)), now);
        state.apply(
            Event::BatteryChanged(BatteryChanged {
                id: ONEPLUS,
                percent: 5,
                charging: true,
            }),
            now,
        );
        assert_eq!(state, before);
        let followup = state.apply(
            Event::DeviceConnected(DeviceConnected {
                id: ONEPLUS,
                name: "OnePlus".to_owned(),
                connected: true,
            }),
            now,
        );
        assert_eq!(followup, Followup::Relist);
    }

    fn mirror_of(device: DeviceInfo) -> (Mirror, Option<LinkId>) {
        let mut mirror = Mirror::default();
        let link = mirror.seed(vec![device]).first().map(|gained| gained.link);
        (mirror, link)
    }

    #[test]
    fn a_read_repairs_what_a_lost_event_left_behind() {
        let now = Instant::now();
        let (mut mirror, link) = mirror_of(listed(PIXEL, "Pixel 8", &[]));
        mirror.apply(
            Event::HotspotChanged(HotspotChanged {
                id: PIXEL,
                enabled: true,
            }),
            now,
        );
        mirror.apply(call_event(PIXEL, call("a", "123", CallStatus::Active)), now);
        let Some(link) = link else {
            panic!("the device is linked");
        };

        mirror.read_hotspot(link, Some(false));
        mirror.read_calls(link, &[], now);
        let pixel = mirror.state.device(PIXEL);
        assert_eq!(pixel.and_then(|d| d.hotspot), Some(false));
        assert!(pixel.is_some_and(|d| d.call.is_none()));

        let listed = [
            call("r", "999", CallStatus::Ringing),
            call("b", "456", CallStatus::Active),
        ];
        mirror.read_calls(link, &listed, now);
        let pixel = mirror.state.device(PIXEL);
        assert_eq!(
            pixel.and_then(|d| d.call.as_ref()).map(|c| c.caller()),
            Some("456")
        );
    }

    #[test]
    fn a_revoked_feature_takes_its_controls_and_status_at_once() {
        let now = Instant::now();
        let (mut mirror, _) = mirror_of(listed(PIXEL, "Pixel 8", &[Feature::Camera]));
        mirror.apply(call_event(PIXEL, call("a", "123", CallStatus::Active)), now);
        for feature in [Feature::Camera, Feature::Calls, Feature::Battery] {
            mirror.apply(
                Event::FeatureChanged(FeatureChanged {
                    id: PIXEL,
                    feature,
                    state: FeatureState::Disabled,
                }),
                now,
            );
            assert!(!mirror.shares(PIXEL, feature));
        }
        mirror.apply(call_event(PIXEL, call("a", "123", CallStatus::Active)), now);
        let pixel = mirror.state.device(PIXEL);
        assert!(pixel.is_some_and(|d| {
            d.call.is_none()
                && d.battery.is_none()
                && !d.allows(Feature::Camera)
                && !d.is_streaming(Stream::Camera)
        }));
    }

    #[test]
    fn an_answer_from_before_a_revocation_is_not_shown_after_a_new_grant() {
        let now = Instant::now();
        let (mut mirror, link) = mirror_of(listed(PIXEL, "Pixel 8", &[]));
        let Some(link) = link else {
            panic!("the device is linked");
        };
        mirror.apply(
            Event::FeatureChanged(FeatureChanged {
                id: PIXEL,
                feature: Feature::Calls,
                state: FeatureState::Disabled,
            }),
            now,
        );
        let gained = mirror.seed(vec![listed(PIXEL, "Pixel 8", &[])]);
        let calls = [call("a", "123", CallStatus::Active)];
        let in_a_call =
            |mirror: &Mirror| mirror.state.device(PIXEL).is_some_and(|d| d.call.is_some());

        mirror.read_calls(link, &calls, now);
        assert!(!in_a_call(&mirror));
        for Gained { link, .. } in gained {
            mirror.read_calls(link, &calls, now);
        }
        assert!(in_a_call(&mirror));
    }

    #[test]
    fn an_untrusted_device_is_not_a_linked_one() {
        let mut nearby = listed(PIXEL, "Pixel 8", &[]);
        nearby.trusted = false;
        let (mirror, link) = mirror_of(nearby);
        assert!(link.is_none() && mirror.state.devices.is_empty());
    }
}
