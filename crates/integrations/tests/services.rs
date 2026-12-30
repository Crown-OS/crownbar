//! The service layer against whatever daemons this machine is running.
//!
//! This is its own test binary because starting [`Services`] starts a tokio
//! runtime and a PipeWire thread, and within the binary it is one `#[test]`
//! because cargo runs test *functions* on parallel threads — two runtimes
//! racing for the same sockets proves nothing.
//!
//! Where a daemon is absent the corresponding check reports and moves on: the
//! point is to catch a service that connects and then reads the wrong thing,
//! which is the failure a unit test cannot see.

use std::{thread::sleep, time::Duration};

use crownbar_integrations::{Availability, Services, Wake, audio};

/// How long to let a service settle before believing its snapshot.
const SETTLE: Duration = Duration::from_millis(2500);
/// A Wi-Fi sweep is seconds of radio time, not milliseconds.
const SCAN: Duration = Duration::from_secs(6);

#[test]
fn the_services_describe_this_machine() {
    let services = Services::start(Wake::default()).expect("services start");
    sleep(SETTLE);

    audio_finds_its_devices(&services);
    the_power_daemon_offers_profiles(&services);
    the_battery_reads_or_says_why(&services);
    the_notification_centre_answers_or_says_why(&services);
    the_weather_arrives_or_says_why(&services);
}

/// The one service that leaves the machine, so the one that can fail for
/// reasons nothing here can fix. As with crownotify the check is that it
/// settled on an answer; what it must never do is sit in `Starting`.
fn the_weather_arrives_or_says_why(services: &Services) {
    let weather = services.weather.read();
    assert_ne!(
        weather.availability,
        Availability::Starting,
        "the weather service never finished its first refresh"
    );
    match weather.current {
        Some(current) => {
            eprintln!(
                "weather in {}: {:?} {:.0}C, feels {:.0}C, {}% humidity, wind {:.0}km/h, night {}",
                weather.place.as_deref().unwrap_or("?"),
                current.condition,
                current.celsius,
                current.feels_like,
                current.humidity,
                current.wind_kph,
                current.night
            );
            assert!(
                (-90.0..=60.0).contains(&current.celsius),
                "{}C is not a temperature anywhere on Earth, so the field is \
                 probably being read in the wrong unit",
                current.celsius
            );
            assert!(
                !weather.outlook.is_empty(),
                "a current reading arrived with no daily forecast beside it"
            );
            for day in &weather.outlook {
                eprintln!(
                    "  {} {:?} {:.0}/{:.0}",
                    day.day, day.condition, day.high, day.low
                );
                assert!(day.high >= day.low, "{}'s high is below its low", day.day);
            }
        }
        None => eprintln!("weather unavailable: {:?}", weather.availability),
    }
}

/// crownotify is a separate daemon and may well not be running, so the check
/// is that the service settled on an answer either way. What it must never do
/// is sit in `Starting`: that would mean the reconnect loop never ran, and the
/// pill would stay off the bar even once crownotify came up.
fn the_notification_centre_answers_or_says_why(services: &Services) {
    let notifications = services.notifications.read();
    assert_ne!(
        notifications.availability,
        Availability::Starting,
        "the notification service never finished its first connection attempt"
    );
    match &notifications.availability {
        Availability::Ready => eprintln!(
            "crownotify: centre {}, do not disturb {}",
            if notifications.center_open {
                "open"
            } else {
                "closed"
            },
            notifications.do_not_disturb
        ),
        other => eprintln!("crownotify unavailable: {other:?}"),
    }
}

fn audio_finds_its_devices(services: &Services) {
    let audio = services.audio.read();
    match &audio.availability {
        audio::Availability::Ready => {
            assert!(
                !audio.outputs.is_empty(),
                "pipewire answered but listed no output devices, so either the \
                 media.class filter or the registry walk is wrong"
            );
            for device in &audio.outputs {
                assert!(
                    !device.name.is_empty(),
                    "an output has no `node.name`, which is the key a \
                     default-device write quotes"
                );
                assert!(
                    (0.0..=1.5).contains(&device.volume.level),
                    "{} reports a level of {}, which is outside the slider's \
                     range — the gain is probably not being cube-rooted",
                    device.description,
                    device.volume.level
                );
            }
            for device in &audio.outputs {
                eprintln!(
                    "output {}{} {:?} level {:.2}{}",
                    device.description,
                    if device.default { " (default)" } else { "" },
                    device.kind,
                    device.volume.level,
                    if device.volume.muted { " muted" } else { "" }
                );
            }
            for device in &audio.inputs {
                eprintln!("input  {} {:?}", device.description, device.kind);
            }
            eprintln!("playing: {:?}", audio.microphone_users());
            assert!(
                audio.default_output().is_some(),
                "no output is marked default, so the `default.audio.sink` \
                 metadata was not matched against any `node.name`"
            );
        }
        other => eprintln!("skipping audio: {other:?}"),
    }
}

fn the_power_daemon_offers_profiles(services: &Services) {
    let power = services.power.read();
    match &power.availability {
        Availability::Ready => {
            assert!(
                !power.profiles.supported.is_empty(),
                "power-profiles-daemon answered but advertised no profiles"
            );
            assert!(
                power.profiles.active.is_some(),
                "no active profile, so `ActiveProfile` did not map onto a \
                 known profile id"
            );
            eprintln!("profiles {:?}", power.profiles);
            assert!(
                power.failure.is_none(),
                "a failure is recorded before any command was sent"
            );
        }
        other => eprintln!("skipping power profiles: {other:?}"),
    }
}

fn the_battery_reads_or_says_why(services: &Services) {
    let battery = services.battery.read();
    match (&battery.availability, battery.charge) {
        (Availability::Ready, Some(charge)) => {
            assert!(
                (0.0..=1.0).contains(&charge.level),
                "charge level {} is outside [0, 1]",
                charge.level
            );
            eprintln!("charge {:?}  {}", charge, charge.summary());
            assert!(
                charge.percent() <= 100,
                "charge percent {} is over 100",
                charge.percent()
            );
        }
        (Availability::Ready, None) => {
            panic!("the battery service is ready but has no reading")
        }
        (other, _) => eprintln!("skipping battery: {other:?}"),
    }
}

/// Writing volume touches the machine's actual output, so this is opt-in:
/// `cargo test --test services -- --ignored`. It is the only check that the
/// SPA pod a `Props` write is built from is one the server accepts — every
/// other assertion here would pass against a read-only client.
#[test]
#[ignore = "changes the machine's volume"]
fn a_volume_write_comes_back() {
    use crownbar_integrations::audio::AudioCommand;

    let services = Services::start(Wake::default()).expect("services start");
    sleep(SETTLE);

    let before = services.audio.read().output_volume();
    if !services.audio.read().availability.usable() {
        eprintln!("no pipewire; skipping");
        return;
    }

    // Far enough from the starting point that a no-op write cannot pass.
    let target = if before.level > 0.5 { 0.3 } else { 0.7 };
    services.audio.send(AudioCommand::SetOutputVolume(target));
    sleep(Duration::from_millis(600));

    let after = services.audio.read().output_volume();
    services
        .audio
        .send(AudioCommand::SetOutputVolume(before.level));
    sleep(Duration::from_millis(400));

    assert!(
        (after.level - target).abs() < 0.02,
        "asked for {target} and the server reported back {}, so either the \
         `channelVolumes` pod was rejected or the cube law is not symmetric",
        after.level
    );
}

/// Bluetooth and Wi-Fi share a shape: both have a kernel-level radio answer
/// that must be right with no daemon, and a daemon-level device list on top.
#[test]
fn the_radios_agree_with_the_kernel() {
    use crownbar_integrations::{bluetooth::RadioState, network::Radio, rfkill};

    let services = Services::start(Wake::default()).expect("services start");
    sleep(SETTLE);

    let bluetooth = services.bluetooth.read();
    let kernel = rfkill::block(rfkill::BLUETOOTH);
    eprintln!(
        "bluetooth {:?} rfkill={kernel:?} adapter={:?} paired={}",
        bluetooth.radio,
        bluetooth.adapter,
        bluetooth.paired.len()
    );
    assert_eq!(
        kernel.present(),
        bluetooth.radio != RadioState::Unknown,
        "the service and rfkill disagree about whether a bluetooth radio exists"
    );
    assert!(
        kernel.present() || !bluetooth.availability.usable(),
        "there is no bluetooth radio, yet the service offers itself as usable"
    );
    if kernel == rfkill::Block::Hard {
        assert_eq!(
            bluetooth.radio,
            RadioState::HardBlocked,
            "rfkill reports a hardware block, so the toggle must be drawn inert"
        );
    }
    for device in &bluetooth.paired {
        assert!(
            !device.name.is_empty(),
            "a paired device has no name, so its row would be blank"
        );
        assert!(device.paired, "an unpaired device reached the paired list");
    }

    let network = services.network.read();
    eprintln!(
        "wifi {:?} joined={:?} known={} others={} quality={:.2}",
        network.radio,
        network.connected.as_ref().map(|j| &j.ssid),
        network.known.len(),
        network.others.len(),
        network.quality()
    );
    assert!(
        (0.0..=1.0).contains(&network.quality()),
        "link quality {} is outside [0, 1]",
        network.quality()
    );
    for entry in network.known.iter().chain(network.others.iter()) {
        assert!(!entry.ssid.is_empty(), "a network row has no SSID");
        assert!(
            (0.0..=1.0).contains(&entry.strength),
            "{} reports a strength of {}, which is not a fraction",
            entry.ssid,
            entry.strength
        );
    }
    assert!(
        network.others.len() <= crownbar_integrations::network::MAX_OTHER,
        "the stranger list was not capped"
    );
    assert!(
        network
            .connected
            .as_ref()
            .is_none_or(|joined| !network.known.iter().any(|n| n.ssid == joined.ssid)),
        "the joined network is also listed under Known Network, so it would \
         appear twice in the panel"
    );

    // Scanning only runs while a panel is up, so an idle service listing no
    // networks is correct. Opening one has to produce some.
    if network.radio == Radio::On {
        drop(network);
        services
            .network
            .send(crownbar_integrations::network::NetworkCommand::Interest(
                crownbar_integrations::Interest::Panel,
            ));
        sleep(SCAN);
        let network = services.network.read();
        eprintln!(
            "after scan: known={} others={}",
            network.known.len(),
            network.others.len()
        );
        assert!(
            network.connected.is_some() || !network.others.is_empty(),
            "a scan finished and found nothing at all, so either the scan was \
             never started or the listing is being filtered away"
        );
    }
}

#[test]
fn brightness_lists_what_the_compositor_controls() {
    let services = Services::start(Wake::default()).expect("services start");
    sleep(SETTLE);

    let brightness = services.brightness.read();
    eprintln!("brightness {:?}", brightness.availability);
    for display in &brightness.displays {
        eprintln!(
            "  {} ({}) {:?} level {:.2}",
            display.label,
            display.id.as_str(),
            display.control,
            display.level
        );
    }
    if !brightness.availability.usable() {
        eprintln!("skipping brightness: the compositor does not control it");
        return;
    }
    for display in &brightness.displays {
        assert!(
            (0.0..=1.0).contains(&display.level),
            "{} reports a level of {}, which is not a fraction",
            display.label,
            display.level
        );
    }
}

/// The night light is two keys of `display.ron`. It writes them only into a
/// scratch config directory, never into the user's own.
#[test]
fn the_night_light_writes_and_follows_display_ron() {
    use crownbar_integrations::nightlight::NightLightCommand;
    use crownos_config::schema::Display;

    if std::env::var_os(crownos_config::CONFIG_DIR_ENV).is_none() {
        eprintln!("skipping the night light: no scratch CROWN_CONFIG_DIR");
        return;
    }
    let path = crownos_config::path_for(Display::SECTION);
    if let Some(config_dir) = path.parent() {
        std::fs::create_dir_all(config_dir).expect("scratch config directory created");
    }
    let write_externally = |text: &str| std::fs::write(&path, text).expect("display.ron written");
    let settle = || sleep(Duration::from_millis(500));

    write_externally("(night_light: true, night_light_warmth: 30.0)");
    let services = Services::start(Wake::default()).expect("services start");
    settle();
    let state = services.nightlight.read();
    assert!(
        state.active,
        "the night light did not read the file at start"
    );
    assert!((state.warmth - 0.3).abs() < 1e-6);

    services
        .nightlight
        .send(NightLightCommand::SetActive(false));
    settle();
    let written: Display =
        crownos_config::load_strict(Display::SECTION).expect("display.ron parses");
    assert!(
        !written.night_light,
        "turning the night light off wrote nothing"
    );
    assert_eq!(
        written.night_light_warmth, 30.0,
        "the warmth moved on its own"
    );

    write_externally("(night_light: true, night_light_warmth: 30.0)");
    settle();
    assert!(
        services.nightlight.read().active,
        "an edit by another program that repeats an earlier one was not followed"
    );
}

/// Caffeine is the one service the event loop has to finish: it holds its
/// intent, but only `App` can turn that into a Wayland object. Without a
/// compositor connection there is no `App`, so this checks the half that runs
/// on the runtime — the toggle and the expiry timer.
#[test]
fn caffeine_holds_and_releases_its_intent() {
    use crownbar_integrations::caffeine::CaffeineCommand;
    use std::time::Duration;

    let services = Services::start(Wake::default()).expect("services start");
    sleep(Duration::from_millis(300));

    assert!(
        !services.caffeine.read().active,
        "caffeine starts held, so the machine would never sleep"
    );

    services.caffeine.send(CaffeineCommand::Toggle);
    sleep(Duration::from_millis(200));
    let state = services.caffeine.read();
    assert!(state.active, "toggle did not take");
    assert!(
        state.until.is_none(),
        "an untimed toggle set a deadline, so it would release on its own"
    );

    services.caffeine.send(CaffeineCommand::Toggle);
    sleep(Duration::from_millis(200));
    assert!(!services.caffeine.read().active, "toggle did not release");

    // A timed hold has to release itself; that timer is the only thing in this
    // service that changes state without being asked.
    services
        .caffeine
        .send(CaffeineCommand::SetActiveFor(Duration::from_millis(600)));
    sleep(Duration::from_millis(200));
    let state = services.caffeine.read();
    assert!(
        state.active && state.until.is_some(),
        "timed hold did not take"
    );
    assert!(
        state.remaining().is_some_and(|left| left.as_millis() > 0),
        "a timed hold reports no time left the moment it starts"
    );

    sleep(Duration::from_millis(900));
    let state = services.caffeine.read();
    assert!(
        !state.active && state.until.is_none(),
        "the timed hold never expired, so the machine would stay awake forever"
    );
}
