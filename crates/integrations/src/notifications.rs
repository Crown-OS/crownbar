//! The notification centre, over crownos-ipc.
//!
//! The one service with no reading to take: crownotify owns the state and the
//! bar mirrors it. Everything published here arrives as an event, so the pill
//! is never guessing — flipping Do Not Disturb from a keybinding moves the
//! bell exactly as clicking it does.
//!
//! crownotify may not be installed, may start after the bar, and may be
//! restarted under it, so the loop reconnects for as long as the bar is alive.
//! Commands issued while it is down are dropped rather than queued: a toggle
//! the user asked for a minute ago is not one they still want.

use std::{collections::VecDeque, sync::Arc, time::Instant};

use crownos_ipc::adapter::tokio::AsyncClient;
use crownotify::proto::{CenterVisibility, DoNotDisturbChanged, protocol};

use crate::{
    bus::{Backend, Commands, Publisher},
    reconnect::Backoff,
    status::Availability,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NotificationsState {
    pub availability: Availability,
    /// Changes even if the UI misses the offline snapshot between connections.
    pub connection: u64,
    /// Whether the notification centre is on screen.
    pub center_open: bool,
    /// Time of the bell click, or receipt time for an external opening.
    /// A close and reopen between two watch snapshots still changes this.
    pub opened_at: Option<Instant>,
    pub do_not_disturb: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum NotificationsCommand {
    ToggleCenter(Instant),
    CloseCenter,
    SetDoNotDisturb(bool),
    DismissAll,
}

pub type Channel = crate::bus::Channel<NotificationsState, NotificationsCommand>;

/// Per-panel state for reconciling the bar with crownotify.
pub struct Panel {
    opened: Instant,
    connection: Option<u64>,
}

impl Panel {
    pub fn open(channel: &Channel) -> Self {
        Self::open_at(channel, Instant::now())
    }

    fn open_at(channel: &Channel, clicked: Instant) -> Self {
        let state = channel.read();
        // The first snapshot may already include an opening published
        // after the click. This panel is about to close that opening.
        let mut panel = Self {
            opened: clicked.max(state.opened_at.unwrap_or(clicked)),
            connection: None,
        };
        panel.close_center_once(channel, &state);
        panel
    }

    /// Subscriptions don't replay visibility. Close once per connection even
    /// if the cached state is closed, unless a newer opening wins.
    pub fn should_close(&mut self, channel: &Channel) -> bool {
        let state = channel.read();
        if state.covers_panel(self.opened) {
            return true;
        }
        self.close_center_once(channel, &state);
        false
    }

    fn close_center_once(&mut self, channel: &Channel, state: &NotificationsState) {
        if state.availability.usable() && self.connection != Some(state.connection) {
            channel.send(NotificationsCommand::CloseCenter);
            self.connection = Some(state.connection);
        }
    }
}

impl NotificationsState {
    fn covers_panel(&self, panel_opened: Instant) -> bool {
        self.center_open && self.opened_at.is_some_and(|opened| opened > panel_opened)
    }
}

// Keep commands in socket order. A toggle (Some) always changes visibility.
// A close (None) may be silent, but even a seemingly redundant close can
// produce an event if the center was already open when we subscribed.
#[derive(Default)]
struct Pending(VecDeque<Option<Instant>>);

impl Pending {
    fn sent(&mut self, command: NotificationsCommand) {
        match command {
            NotificationsCommand::ToggleCenter(at) => self.0.push_back(Some(at)),
            NotificationsCommand::CloseCenter if self.0.back() != Some(&None) => {
                self.0.push_back(None);
            }
            _ => {}
        }
    }

    fn visibility(&mut self, state: &mut NotificationsState, open: bool) -> bool {
        if open && state.center_open {
            return false;
        }
        // An opening cannot be the response to a close. Skip that silent
        // close, preserving the timestamp of the toggle immediately after it.
        if open && self.0.front() == Some(&None) {
            self.0.pop_front();
        }
        let requested = self.0.pop_front().flatten();
        if state.center_open == open {
            return false;
        }
        state.center_open = open;
        if open {
            state.opened_at = Some(requested.unwrap_or_else(Instant::now));
        }
        true
    }
}

pub async fn run(backend: Backend<NotificationsState, NotificationsCommand>) {
    let Backend {
        publish,
        mut commands,
    } = backend;

    let mut backoff = Backoff::default();
    loop {
        let started = tokio::time::Instant::now();
        if let Some(client) = connect().await
            && !session(&publish, &mut commands, client).await
        {
            return;
        }
        backoff.reset_if_held(started);
        offline(&publish);
        if !backoff.wait_discarding(&mut commands).await {
            return;
        }
    }
}

/// Connect and subscribe. Both events or neither: a client that heard about
/// one half of the state would show the other half stale forever.
async fn connect() -> Option<AsyncClient> {
    let mut client = AsyncClient::new(protocol::Client::connect().ok()?.into_inner()).ok()?;
    client.subscribe::<CenterVisibility>().await.ok()?;
    client.subscribe::<DoNotDisturbChanged>().await.ok()?;
    Some(client)
}

/// Pump one connection until it breaks. Returns whether the bar is still there.
async fn session(
    publish: &Publisher<NotificationsState>,
    commands: &mut Commands<NotificationsCommand>,
    mut client: AsyncClient,
) -> bool {
    publish.edit(|state| {
        state.connection = state.connection.wrapping_add(1);
        state.availability = Availability::Ready;
        true
    });

    let mut pending = Pending::default();
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(command) => {
                    if send(&mut client, command).await.is_err() {
                        return true;
                    }
                    pending.sent(command);
                },
                None => return false,
            },
            // Awaiting one event type would starve the other, so the socket is
            // pumped and both queues drained — see `AsyncClient::pump`.
            pumped = client.pump() => {
                if pumped.is_err() {
                    return true;
                }
                drain(publish, &mut client, &mut pending);
            }
        }
    }
}

fn drain(publish: &Publisher<NotificationsState>, client: &mut AsyncClient, pending: &mut Pending) {
    let inbox = client.client_mut();
    while let Some(event) = inbox.next_event::<CenterVisibility>() {
        publish.edit(|state| pending.visibility(state, event.open));
    }
    while let Some(event) = inbox.next_event::<DoNotDisturbChanged>() {
        publish.edit(|state| {
            let changed = state.do_not_disturb != event.enabled;
            state.do_not_disturb = event.enabled;
            changed
        });
    }
}

async fn send(
    client: &mut AsyncClient,
    command: NotificationsCommand,
) -> Result<(), crownos_ipc::Error> {
    match command {
        NotificationsCommand::ToggleCenter(_) => {
            client
                .notify::<protocol::toggle_notification_center>(
                    &protocol::toggle_notification_center {},
                    Vec::new(),
                )
                .await
        }
        NotificationsCommand::CloseCenter => {
            client
                .notify::<protocol::close_notification_center>(
                    &protocol::close_notification_center {},
                    Vec::new(),
                )
                .await
        }
        NotificationsCommand::SetDoNotDisturb(enabled) => {
            client
                .notify::<protocol::set_do_not_disturb>(
                    &protocol::set_do_not_disturb { enabled },
                    Vec::new(),
                )
                .await
        }
        NotificationsCommand::DismissAll => {
            client
                .notify::<protocol::dismiss_all>(&protocol::dismiss_all {}, Vec::new())
                .await
        }
    }
}

/// crownotify is not answering. The pill leaves the bar rather than offering a
/// bell that rings nothing.
fn offline(publish: &Publisher<NotificationsState>) {
    publish.edit(|state| {
        let reason = Availability::Unavailable(Arc::from("crownotify is not running"));
        let changed = state.availability != reason;
        state.availability = reason;
        state.center_open = false;
        state.do_not_disturb = false;
        changed
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::{self, Wake};
    use std::time::Duration;

    #[test]
    fn panel_closes_center_even_without_an_initial_visibility_event() {
        for center_open in [false, true] {
            let state = NotificationsState {
                availability: Availability::Ready,
                center_open,
                ..Default::default()
            };
            let (mut backend, channel) = bus::connect(state, &Wake::default());
            let mut panel = Panel::open(&channel);
            assert!(matches!(
                backend.commands.try_recv(),
                Ok(NotificationsCommand::CloseCenter)
            ));
            assert!(!panel.should_close(&channel));
            assert!(backend.commands.try_recv().is_err());
        }
    }

    #[test]
    fn active_panel_closes_the_center_on_each_new_connection() {
        let (mut backend, channel) = bus::connect(NotificationsState::default(), &Wake::default());
        let mut panel = Panel::open(&channel);
        assert!(backend.commands.try_recv().is_err());
        for connection in 1..=2 {
            backend.publish.edit(|state| {
                state.availability = Availability::Ready;
                state.connection = connection;
                true
            });
            assert!(!panel.should_close(&channel));
            assert!(matches!(
                backend.commands.try_recv(),
                Ok(NotificationsCommand::CloseCenter)
            ));
            assert!(!panel.should_close(&channel));
            assert!(backend.commands.try_recv().is_err());
        }
    }

    #[test]
    fn opening_in_first_snapshot_cannot_dismiss_the_panel() {
        // Model a publication between the panel click and the first read.
        let click = Instant::now();
        let first = click + Duration::from_millis(1);
        let state = NotificationsState {
            availability: Availability::Ready,
            center_open: true,
            opened_at: Some(first),
            ..Default::default()
        };
        let (backend, channel) = bus::connect(state, &Wake::default());
        let mut panel = Panel::open_at(&channel, click);
        assert!(!panel.should_close(&channel));
        backend.publish.edit(|state| {
            state.opened_at = Some(first + Duration::from_millis(1));
            true
        });
        assert!(panel.should_close(&channel));
    }

    #[test]
    fn unexpected_close_preserves_later_bell_clicks() {
        let mut pending = Pending::default();
        let mut state = NotificationsState::default();
        let panel = Instant::now();
        let step = Duration::from_millis(1);
        // The daemon was already open at subscription. The first panel's
        // close produces a false event even though our mirror was closed.
        pending.sent(NotificationsCommand::CloseCenter);
        pending.sent(NotificationsCommand::ToggleCenter(panel - step));
        pending.sent(NotificationsCommand::CloseCenter);
        pending.sent(NotificationsCommand::ToggleCenter(panel + step));
        assert!(!pending.visibility(&mut state, false));
        assert!(pending.visibility(&mut state, true));
        assert_eq!(state.opened_at, Some(panel - step));
        assert!(!state.covers_panel(panel));
        assert!(pending.visibility(&mut state, false));
        assert!(pending.visibility(&mut state, true));
        assert_eq!(state.opened_at, Some(panel + step));
        assert!(state.covers_panel(panel));
    }

    #[test]
    fn silent_closes_do_not_consume_the_next_toggle() {
        let mut pending = Pending::default();
        let mut state = NotificationsState::default();
        let click = Instant::now();
        pending.sent(NotificationsCommand::CloseCenter);
        pending.sent(NotificationsCommand::CloseCenter);
        pending.sent(NotificationsCommand::ToggleCenter(click));
        assert!(pending.visibility(&mut state, true));
        assert_eq!(state.opened_at, Some(click));
    }

    #[test]
    fn delayed_toggle_does_not_dismiss_a_newer_panel() {
        let mut pending = Pending::default();
        let mut state = NotificationsState::default();
        let panel = Instant::now();
        let before = panel - Duration::from_millis(1);
        pending.sent(NotificationsCommand::ToggleCenter(before));
        pending.sent(NotificationsCommand::CloseCenter);
        assert!(pending.visibility(&mut state, true));
        assert!(!state.covers_panel(panel));
        assert!(pending.visibility(&mut state, false));
        assert!(!state.covers_panel(panel));
    }

    #[test]
    fn later_bell_click_wins_even_if_all_events_arrive_together() {
        let mut pending = Pending::default();
        let mut state = NotificationsState::default();
        let panel = Instant::now();
        let step = Duration::from_millis(1);
        pending.sent(NotificationsCommand::ToggleCenter(panel - step));
        pending.sent(NotificationsCommand::CloseCenter);
        pending.sent(NotificationsCommand::ToggleCenter(panel + step));
        for open in [true, false, true] {
            pending.visibility(&mut state, open);
        }
        assert!(state.covers_panel(panel));
    }

    #[test]
    fn only_a_new_external_opening_dismisses_the_panel() {
        let mut pending = Pending::default();
        let mut state = NotificationsState::default();
        let panel = Instant::now() - Duration::from_millis(1);
        assert!(pending.visibility(&mut state, true));
        assert!(state.covers_panel(panel));
        // Simulate an opening that predates the next panel.
        let second_panel = Instant::now() - Duration::from_millis(1);
        state.opened_at = Some(second_panel - Duration::from_millis(1));
        assert!(!pending.visibility(&mut state, true));
        assert!(!state.covers_panel(second_panel));
        pending.visibility(&mut state, false);
        pending.visibility(&mut state, true);
        assert!(state.covers_panel(second_panel));
    }
}
