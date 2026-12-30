//! Open the requested page without blocking the bar.

use std::process::Child;

use crownos_actions_core::settings::{OPEN_PAGE, Page};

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
    /// Check once when building the widget. Do not walk PATH on each frame.
    pub fn available(self) -> bool {
        (self.page().is_some() && cmd::exists(OPEN_PAGE.application))
            || self
                .fallbacks()
                .iter()
                .any(|(program, _)| cmd::exists(program))
    }

    fn page(self) -> Option<Page> {
        Some(match self {
            Self::Sound | Self::SoundInput => Page::Sound,
            Self::Bluetooth => Page::Bluetooth,
            Self::Network => Page::Network,
            Self::Display => Page::Display,
            Self::Battery => Page::Battery,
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

/// Open `pane` from a thread of its own, which looks the application up,
/// starts it and reaps it once it exits: the `PATH` walk and the fork stay off
/// the frame, and no settings window is left behind as a zombie.
pub fn open(pane: SettingsPane) {
    let launcher = std::thread::Builder::new()
        .name("crownbar-launch".into())
        .spawn(move || match launch(pane) {
            Some(mut child) => match child.wait() {
                Ok(status) if status.success() => {}
                Ok(status) => log::warn!("{pane:?} settings exited with {status}"),
                Err(error) => log::warn!("lost the result for {pane:?} settings: {error}"),
            },
            None => log::info!("no {pane:?} settings application installed"),
        });
    if let Err(error) = launcher {
        log::warn!("could not start the launcher thread: {error}");
    }
}

fn launch(pane: SettingsPane) -> Option<Child> {
    pane.page()
        .and_then(|page| cmd::spawn(OPEN_PAGE.application, &[page.slug()]))
        .or_else(|| cmd::launch_first(pane.fallbacks()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_routes_match_installed_settings_pages() {
        use SettingsPane::*;
        assert_eq!(OPEN_PAGE.application, "crownsettings");
        for (pane, page) in [
            (Sound, "sound"),
            (SoundInput, "sound"),
            (Bluetooth, "bluetooth"),
            (Network, "network"),
            (Display, "display"),
            (Battery, "battery"),
        ] {
            assert_eq!(pane.page().map(Page::slug), Some(page));
        }
        assert_eq!(DateTime.page(), None);
        assert!(!DateTime.fallbacks().is_empty());
    }
}
