//! The commands that wait for the mixer thread. A command takes the place of
//! the waiting one that it supersedes, so a burst of pointer events costs one
//! entry and never delays the newest level.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc::{self, error::TrySendError};

use crate::AudioCommand;

/// Commands for different targets that can wait at the same time.
const CAPACITY: usize = 64;

type Waiting = Arc<Mutex<Vec<AudioCommand>>>;

/// Why a command did not enter the queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the mixer has stopped")]
    Stopped,
    #[error("too many commands are waiting")]
    Full,
}

/// An app's end of the queue. The mixer ends when the last one is dropped.
#[derive(Clone, Debug)]
pub struct CommandSender {
    waiting: Waiting,
    /// Holds one message while there are commands to take.
    bell: mpsc::Sender<()>,
}

pub struct CommandReceiver {
    waiting: Waiting,
    bell: mpsc::Receiver<()>,
}

/// A queue without a mixer behind it, for an app's tests too.
pub fn channel() -> (CommandSender, CommandReceiver) {
    let waiting = Waiting::default();
    let (ring, bell) = mpsc::channel(1);
    (
        CommandSender {
            waiting: waiting.clone(),
            bell: ring,
        },
        CommandReceiver { waiting, bell },
    )
}

impl CommandSender {
    /// Never blocks. After an error the command has no effect.
    pub fn send(&self, command: AudioCommand) -> Result<(), SendError> {
        {
            let mut waiting = lock(&self.waiting);
            waiting.retain(|earlier| !command.supersedes(earlier));
            if waiting.len() >= CAPACITY {
                return Err(SendError::Full);
            }
            waiting.push(command);
        }
        match self.bell.try_send(()) {
            Ok(()) | Err(TrySendError::Full(())) => Ok(()),
            Err(TrySendError::Closed(())) => Err(SendError::Stopped),
        }
    }
}

impl CommandReceiver {
    /// Everything that waits, once there is anything. `None` when the app has
    /// dropped its last sender.
    pub async fn next_batch(&mut self) -> Option<Vec<AudioCommand>> {
        loop {
            self.bell.recv().await?;
            let batch = std::mem::take(&mut *lock(&self.waiting));
            if !batch.is_empty() {
                return Some(batch);
            }
        }
    }
}

fn lock(waiting: &Waiting) -> MutexGuard<'_, Vec<AudioCommand>> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AudioCommand::*;

    fn waiting(commands: impl IntoIterator<Item = AudioCommand>) -> Vec<AudioCommand> {
        let (sender, receiver) = channel();
        for command in commands {
            assert_eq!(sender.send(command), Ok(()));
        }
        std::mem::take(&mut *lock(&receiver.waiting))
    }

    #[tokio::test]
    async fn an_extra_wakeup_does_not_publish_an_empty_batch() {
        let (sender, mut receiver) = channel();
        assert!(sender.bell.try_send(()).is_ok());
        drop(sender);
        assert_eq!(receiver.next_batch().await, None);
    }

    #[test]
    fn a_drag_collapses_to_its_last_level() {
        let drag = (0..1000).flat_map(|step| {
            [
                SetNodeMuted {
                    id: 7,
                    muted: false,
                },
                SetNodeVolume {
                    id: 7,
                    level: step as f32 / 1000.0,
                },
            ]
        });
        assert_eq!(
            waiting(drag),
            [
                SetNodeMuted {
                    id: 7,
                    muted: false
                },
                SetNodeVolume {
                    id: 7,
                    level: 0.999
                }
            ]
        );
    }

    #[test]
    fn other_targets_and_kinds_are_kept() {
        let commands = [
            SetOutputVolume(0.4),
            SetInputVolume(0.4),
            SetOutputMuted(true),
            SetNodeVolume { id: 7, level: 0.4 },
            SetNodeVolume { id: 8, level: 0.4 },
            SetDeviceVolume {
                name: "speakers".into(),
                level: 0.4,
            },
            SetDeviceVolume {
                name: "headphones".into(),
                level: 0.4,
            },
        ];
        assert_eq!(waiting(commands.clone()), commands);
    }

    #[test]
    fn the_last_choice_of_a_default_device_wins() {
        assert_eq!(
            waiting([
                SetDefaultInput("yeti".into()),
                SetDefaultOutput("speakers".into()),
                SetDefaultInput("webcam".into()),
            ]),
            [
                SetDefaultOutput("speakers".into()),
                SetDefaultInput("webcam".into())
            ]
        );
    }

    #[test]
    fn a_full_queue_refuses_new_targets_and_keeps_the_newest_level_of_old_ones() {
        let (sender, receiver) = channel();
        for id in 0..CAPACITY as u64 {
            assert_eq!(sender.send(SetNodeVolume { id, level: 0.1 }), Ok(()));
        }
        assert_eq!(
            sender.send(SetNodeVolume {
                id: 900,
                level: 0.1
            }),
            Err(SendError::Full)
        );
        let newest = SetNodeVolume { id: 3, level: 0.9 };
        assert_eq!(sender.send(newest.clone()), Ok(()));
        let waiting = lock(&receiver.waiting);
        assert_eq!(waiting.len(), CAPACITY);
        assert_eq!(waiting.last(), Some(&newest));
    }

    #[test]
    fn a_stopped_mixer_refuses_commands() {
        let (sender, receiver) = channel();
        drop(receiver);
        assert_eq!(sender.send(SetInputMuted(true)), Err(SendError::Stopped));
    }

    #[tokio::test]
    async fn the_last_command_arrives_after_the_app_is_gone() {
        let (sender, mut receiver) = channel();
        assert_eq!(sender.send(SetInputMuted(true)), Ok(()));
        drop(sender);
        assert_eq!(receiver.next_batch().await, Some(vec![SetInputMuted(true)]));
        assert_eq!(receiver.next_batch().await, None);
    }
}
