//! Open the requested page without blocking the bar.

use std::process::Child;

use crate::util::cmd;

/// Where in the settings app to land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPane {
    Sound,
    SoundInput,
    Bluetooth,
    Network,
    Display,
    Battery,
    DateTime,
}

impl SettingsPane {
    /// The pane's name, which is both the deep-link path and the argument
    /// crownsettings takes.
    fn slug(self) -> Option<&'static str> {
        Some(match self {
            Self::Sound => "sound",
            Self::SoundInput => "sound",
            Self::Bluetooth => "bluetooth",
            Self::Network => "network",
            Self::Display => "display",
            Self::Battery => "battery",
            Self::DateTime => return None,
        })
    }

    /// What to try when crownsettings is not installed. Ordered by how close
    /// each one gets to the pane that was asked for.
    fn fallbacks(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Self::Sound | Self::SoundInput => &[
                ("pavucontrol", &[]),
                ("pavucontrol-qt", &[]),
                ("helvum", &[]),
            ],
            Self::Bluetooth => &[("blueman-manager", &[]), ("overskride", &[])],
            Self::Network => &[("nm-connection-editor", &[]), ("iwgtk", &[])],
            Self::Display => &[("wdisplays", &[])],
            Self::Battery => &[],
            Self::DateTime => &[("gnome-control-center", &["datetime"])],
        }
    }
}

const SETTINGS: &str = "crownsettings";

/// Open `pane` from a thread of its own, which looks the application up,
/// starts it and reaps it once it exits: the `PATH` walk and the fork stay off
/// the frame, and no settings window is left behind as a zombie.
pub fn open(pane: SettingsPane) {
    let launcher = std::thread::Builder::new()
        .name("crownbar-launch".into())
        .spawn(move || match launch(pane) {
            Some(mut child) => {
                let _ = child.wait();
            }
            None => log::info!("no {pane:?} settings application installed"),
        });
    if let Err(error) = launcher {
        log::warn!("could not start the launcher thread: {error}");
    }
}

fn launch(pane: SettingsPane) -> Option<Child> {
    pane.slug()
        .and_then(|slug| cmd::spawn(SETTINGS, &[slug]))
        .or_else(|| cmd::launch_first(pane.fallbacks()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_routes_match_installed_settings_pages() {
        use SettingsPane::*;
        assert_eq!(SETTINGS, "crownsettings");
        for (pane, page) in [
            (Sound, "sound"),
            (SoundInput, "sound"),
            (Bluetooth, "bluetooth"),
            (Network, "network"),
            (Display, "display"),
            (Battery, "battery"),
        ] {
            assert_eq!(pane.slug(), Some(page));
        }
        assert_eq!(DateTime.slug(), None);
        assert!(!DateTime.fallbacks().is_empty());
    }
}
