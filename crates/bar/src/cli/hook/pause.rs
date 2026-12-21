//! Check the workspace before a tool call. A missing service is optional.
//! After connection, only an explicit Running reply releases the call.

use std::{thread, time::Duration};

use crownos_computer_use_protocol::{PauseState, computer_use::Client};

use super::verdict::Verdict;

/// The name the daemon logs the hook's requests under.
const CLIENT_NAME: &str = "crownbar hook";
/// The hook moves no cursor, so it gives no colour and no agent process.
const NO_COLOR: u32 = 0;
const NOT_AN_AGENT: u32 = 0;
const REPLY_TIMEOUT: Duration = Duration::from_millis(250);
const ASK_EVERY: Duration = Duration::from_secs(1);

pub fn wait(agent_pid: u32, on_pause: impl FnOnce()) -> Verdict {
    let mut client = match Client::connect() {
        Ok(client) => client,
        Err(crownos_ipc::Error::ServiceUnavailable { .. }) => return Verdict::Allow,
        Err(_) => return Verdict::Unavailable,
    };
    if client
        .hello(CLIENT_NAME.to_owned(), NO_COLOR, NOT_AN_AGENT)
        .is_err()
    {
        return Verdict::Unavailable;
    }
    wait_for_release(
        || {
            let pending = client.pause_state(agent_pid)?;
            client.wait(pending, Some(REPLY_TIMEOUT))
        },
        on_pause,
        || thread::sleep(ASK_EVERY),
    )
}

fn wait_for_release(
    mut query: impl FnMut() -> Result<PauseState, crownos_ipc::Error>,
    on_pause: impl FnOnce(),
    mut delay: impl FnMut(),
) -> Verdict {
    let mut on_pause = Some(on_pause);
    loop {
        let Ok(state) = query() else {
            return Verdict::Unavailable;
        };
        if let Some(verdict) = Verdict::of(state) {
            return verdict;
        }
        if let Some(report) = on_pause.take() {
            report();
        }
        delay();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_does_not_authorize_a_tool_call() {
        for pauses in 0..=2 {
            let mut replies = std::iter::repeat_n(PauseState::Paused, pauses);
            let mut reports = 0;
            let result = wait_for_release(
                || replies.next().ok_or(crownos_ipc::Error::Timeout),
                || reports += 1,
                || {},
            );
            assert_eq!(result, Verdict::Unavailable);
            assert_eq!(reports, usize::from(pauses > 0));
        }
    }

    #[test]
    fn a_hold_ends_on_resume_or_stop() {
        for (state, expected) in [
            (PauseState::Running, Verdict::Allow),
            (PauseState::Stopped, Verdict::Block),
        ] {
            let mut replies = [PauseState::Paused, state].into_iter();
            assert_eq!(
                wait_for_release(
                    || replies.next().ok_or(crownos_ipc::Error::Disconnected),
                    || {},
                    || {},
                ),
                expected
            );
        }
    }
}
