//! What is on the bar and where: the three lists of `bar.ron`.
//!
//! A built-in is named by its own id; a plugin's widget by
//! `plugin:<plugin>/<widget>`. A built-in left out of every list is not built
//! at all, and a name nothing answers to is skipped with a warning — except
//! the screen-sharing indicator, which is a privacy guarantee rather than a
//! preference: left out, it goes at the end of the right slot.

use crownbar_config::BarSettings;

use crate::{
    BarWidget, WidgetRegistry, WidgetSlot, battery::BatteryWidget, bluetooth::BluetoothWidget,
    brightness::BrightnessWidget, caffeine::CaffeineWidget, clock::ClockWidget,
    layout::LayoutWidget, live::LiveChip, notifications::NotificationsWidget, remote::RemoteWidget,
    screencast::ScreencastWidget, volume::VolumeWidget, weather::WeatherWidget, wifi::WifiWidget,
};

/// The indicator every bar shows while something is being shared.
const ALWAYS: &str = "screencast";
/// The entry that stands for every live activity chip. While it is on the bar
/// its chips carry the screen-sharing indicator too.
const LIVE: &str = "live";

/// The entries of each slot, left-to-right.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arrangement {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
}

impl From<&BarSettings> for Arrangement {
    fn from(settings: &BarSettings) -> Self {
        Self {
            left: settings.left.clone(),
            center: settings.center.clone(),
            right: settings.right.clone(),
        }
    }
}

impl Arrangement {
    /// Every entry with its slot, in the order the bar registers them.
    pub fn entries(&self) -> impl Iterator<Item = (WidgetSlot, &str)> {
        in_slot(WidgetSlot::Left, &self.left)
            .chain(in_slot(WidgetSlot::Center, &self.center))
            .chain(in_slot(WidgetSlot::Right, &self.right))
    }
}

fn in_slot(slot: WidgetSlot, entries: &[String]) -> impl Iterator<Item = (WidgetSlot, &str)> {
    entries.iter().map(move |entry| (slot, entry.as_str()))
}

/// The built-in widget called `name`, on the bar of the output called `output`.
pub fn builtin(name: &str, output: Option<&str>) -> Option<Box<dyn BarWidget>> {
    let widget: Box<dyn BarWidget> = match name {
        "assistant" => Box::new(crate::assistant::AssistantWidget::new()),
        "clock" => Box::new(ClockWidget::new()),
        "layout" => Box::new(LayoutWidget::new(output)),
        "weather" => Box::new(WeatherWidget::new()),
        "caffeine" => Box::new(CaffeineWidget::new()),
        "volume" => Box::new(VolumeWidget::new()),
        "brightness" => Box::new(BrightnessWidget::new(output)),
        "bluetooth" => Box::new(BluetoothWidget::new()),
        "wifi" => Box::new(WifiWidget::new()),
        "battery" => Box::new(BatteryWidget::new()),
        "notifications" => Box::new(NotificationsWidget::new()),
        "screencast" => Box::new(ScreencastWidget::new()),
        _ => return None,
    };
    Some(widget)
}

fn widget(entry: &str, output: Option<&str>) -> Option<Box<dyn BarWidget>> {
    match BarSettings::plugin_entry(entry) {
        Some((plugin, widget)) => Some(Box::new(RemoteWidget::new(entry, plugin, widget))),
        None => builtin(entry, output),
    }
}

impl WidgetRegistry {
    /// Every widget `arrangement` names, in its slot, for the bar on the
    /// output called `output`.
    pub fn arranged(arrangement: &Arrangement, output: Option<&str>) -> Self {
        let mut registry = Self::new();
        let mut all_chips_fit = false;
        for (slot, entry) in arrangement.entries() {
            if entry == LIVE {
                all_chips_fit |=
                    registry.len() + crownbar_integrations::live::MAX_CHIPS < crate::MAX_WIDGETS;
                for chip in LiveChip::all() {
                    registry.register(Box::new(chip), slot);
                }
                continue;
            }
            match widget(entry, output) {
                Some(widget) => registry.register(widget, slot),
                None => log::warn!("bar.ron names `{entry}`, which is no widget"),
            }
        }
        if !registry.placed().any(|(_, widget)| widget.id() == ALWAYS) {
            if registry.len() == crate::MAX_WIDGETS {
                registry.widgets.pop();
                registry.slots.pop();
            }
            let indicator = if all_chips_fit {
                ScreencastWidget::fallback()
            } else {
                ScreencastWidget::new()
            };
            registry.register(Box::new(indicator), WidgetSlot::Right);
        }
        registry
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crownbar_integrations::live::MAX_CHIPS;

    fn layout(registry: &WidgetRegistry) -> Vec<(WidgetSlot, String)> {
        registry
            .placed()
            .map(|(slot, widget)| (slot, widget.id().to_owned()))
            .collect()
    }

    #[test]
    fn the_default_settings_are_the_stock_bar() {
        let registry = WidgetRegistry::arranged(&Arrangement::from(&BarSettings::default()), None);
        let placed = layout(&registry);
        let left = 1 + MAX_CHIPS;
        assert_eq!(placed[0], (WidgetSlot::Left, "clock".to_owned()));
        assert!(
            placed[1..left]
                .iter()
                .all(|(slot, id)| *slot == WidgetSlot::Left && id.starts_with("live-"))
        );
        let right: Vec<_> = placed[left..]
            .iter()
            .map(|(slot, id)| {
                assert_eq!(*slot, WidgetSlot::Right);
                id.as_str()
            })
            .collect();
        assert_eq!(
            right,
            [
                "layout",
                "weather",
                "caffeine",
                "volume",
                "brightness",
                "bluetooth",
                "wifi",
                "battery",
                "notifications",
                "screencast"
            ]
        );
    }

    #[test]
    fn built_ins_left_out_are_hidden_and_plugins_take_their_slot() {
        let arrangement = Arrangement {
            left: vec!["plugin:crown.example.cpu-graph/status".into()],
            center: vec!["clock".into(), "no-such-widget".into()],
            right: vec!["battery".into()],
        };
        let registry = WidgetRegistry::arranged(&arrangement, None);
        assert_eq!(
            layout(&registry),
            [
                (
                    WidgetSlot::Left,
                    "plugin:crown.example.cpu-graph/status".to_owned()
                ),
                (WidgetSlot::Center, "clock".to_owned()),
                (WidgetSlot::Right, "battery".to_owned()),
                (WidgetSlot::Right, "screencast".to_owned()),
            ]
        );
        let plugin = registry
            .widget(0)
            .and_then(|widget| widget.plugin_surface());
        assert!(plugin.is_none(), "no tree has arrived for the plugin yet");
    }

    #[test]
    fn live_chips_keep_an_explicit_sharing_indicator_in_its_slot() {
        let arrangement = Arrangement {
            left: vec![ALWAYS.into()],
            center: vec![LIVE.into()],
            right: vec!["clock".into()],
        };
        let registry = WidgetRegistry::arranged(&arrangement, Some("fixture"));
        let placed = layout(&registry);
        assert_eq!(placed.len(), MAX_CHIPS + 2);
        assert_eq!(placed[0], (WidgetSlot::Left, ALWAYS.to_owned()));
        assert_eq!(placed.iter().filter(|(_, name)| name == ALWAYS).count(), 1);
        assert!(
            placed[1..=MAX_CHIPS]
                .iter()
                .all(|(slot, _)| *slot == WidgetSlot::Center)
        );
        assert_eq!(
            placed.last(),
            Some(&(WidgetSlot::Right, "clock".to_owned()))
        );
    }

    #[test]
    fn every_built_in_answers_to_its_own_name() {
        for name in BarSettings::default()
            .left
            .iter()
            .chain(&BarSettings::default().right)
            .filter(|name| *name != LIVE)
        {
            let widget = builtin(name, None).map(|widget| widget.id().to_owned());
            assert_eq!(widget.as_deref(), Some(name.as_str()));
        }
    }

    #[test]
    fn a_bar_never_holds_more_widgets_than_its_mask() {
        let arrangement = Arrangement {
            right: vec!["clock".to_owned(); 80],
            ..Arrangement::default()
        };
        let registry = WidgetRegistry::arranged(&arrangement, None);
        assert_eq!(registry.len(), crate::MAX_WIDGETS);
        assert!(registry.placed().any(|(_, widget)| widget.id() == ALWAYS));
    }
}
