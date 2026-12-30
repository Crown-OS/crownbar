//! The mixer against a real PipeWire server that belongs to the test. Run it
//! with `cargo test -p crownos-audio --test mixer -- --ignored`.

mod private_server;

use std::{error::Error, sync::Arc, time::Duration};

use crownos_audio::{
    AudioCommand, AudioState, Availability, CommandFailure, Device, Mixer, MixerOptions, start,
};
use private_server::PrivateServer;

const SPEAKERS: &str = "test-speakers";
const HEADPHONES: &str = "test-headphones";
const MICROPHONE: &str = "test-microphone";
/// Longer than two of the mixer's reconnect pauses.
const PATIENCE: Duration = Duration::from_secs(10);

type Outcome = Result<(), Box<dyn Error>>;

fn mixer(server: &PrivateServer) -> Mixer {
    start(MixerOptions {
        remote: Some(server.socket()),
    })
}

/// The first state from now on for which `reached` holds.
async fn until(
    mixer: &mut Mixer,
    what: &str,
    reached: impl Fn(&AudioState) -> bool,
) -> Result<Arc<AudioState>, Box<dyn Error>> {
    let state = tokio::time::timeout(PATIENCE, mixer.state.wait_for(|state| reached(state)))
        .await
        .map(|state| state.map(|state| state.clone()));
    match state {
        Ok(state) => Ok(state?),
        Err(_) => Err(format!("not reached: {what}\n{:#?}", mixer.state.borrow()).into()),
    }
}

/// Both defaults resolved and every volume reported.
async fn settled(mixer: &mut Mixer) -> Result<Arc<AudioState>, Box<dyn Error>> {
    until(mixer, "a settled mixer", |state| {
        state.availability == Availability::Ready
            && state.default_output().is_some()
            && state.default_input().is_some()
            && state
                .outputs
                .iter()
                .chain(&state.inputs)
                .all(|device| device.volume.level > 0.0)
    })
    .await
}

fn device<'state>(state: &'state AudioState, name: &str) -> Option<&'state Device> {
    state
        .outputs
        .iter()
        .chain(&state.inputs)
        .find(|device| device.name == name)
}

fn level_is(state: &AudioState, name: &str, level: f32) -> bool {
    device(state, name).is_some_and(|device| (device.volume.level - level).abs() < 0.005)
}

fn default_output(state: &AudioState) -> Option<&str> {
    state.default_output().map(|device| device.name.as_str())
}

/// What another mixer reads for this device, such as `Volume: 0.40 [MUTED]`.
fn read_elsewhere(server: &PrivateServer, name: &str) -> Result<String, Box<dyn Error>> {
    let id = server.global_id("Node", name)?;
    Ok(server
        .tool("wpctl", &["get-volume", &id])?
        .trim()
        .to_owned())
}

fn set_level(name: &str, level: f32) -> AudioCommand {
    AudioCommand::SetDeviceVolume {
        name: name.into(),
        level,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn volume_and_mute_go_both_ways() -> Outcome {
    let server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    let state = settled(&mut mixer).await?;
    assert_eq!(default_output(&state), Some(SPEAKERS));
    assert_eq!(state.outputs.len(), 2);
    assert_eq!(state.inputs.len(), 1, "a sink's monitor is not an input");

    for (name, level) in [(SPEAKERS, 0.4), (MICROPHONE, 0.7)] {
        mixer.commands.send(set_level(name, level))?;
        mixer.commands.send(AudioCommand::SetDeviceMuted {
            name: name.into(),
            muted: true,
        })?;
        until(&mut mixer, "the written level", |state| {
            level_is(state, name, level)
                && device(state, name).is_some_and(|device| device.volume.muted)
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            read_elsewhere(&server, name)?,
            format!("Volume: {level:.2} [MUTED]")
        );
    }

    let id = server.global_id("Node", HEADPHONES)?;
    server.tool("wpctl", &["set-volume", &id, "0.25"])?;
    server.tool("wpctl", &["set-mute", &id, "1"])?;
    until(&mut mixer, "a change made elsewhere", |state| {
        level_is(state, HEADPHONES, 0.25)
            && device(state, HEADPHONES).is_some_and(|device| device.volume.muted)
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn a_long_drag_ends_on_its_last_level() -> Outcome {
    let server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    settled(&mut mixer).await?;
    for step in 0..=20_000 {
        mixer
            .commands
            .send(set_level(SPEAKERS, 0.3 + (step % 100) as f32 / 200.0))?;
    }
    mixer.commands.send(set_level(SPEAKERS, 0.62))?;
    let started = std::time::Instant::now();
    until(&mut mixer, "the last level", |state| {
        level_is(state, SPEAKERS, 0.62)
    })
    .await?;
    eprintln!("20 000 levels settled in {:?}", started.elapsed());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(level_is(&mixer.state.borrow(), SPEAKERS, 0.62));
    assert_eq!(read_elsewhere(&server, SPEAKERS)?, "Volume: 0.62");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn a_chosen_default_is_what_the_session_manager_resolves() -> Outcome {
    let mut server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    settled(&mut mixer).await?;

    mixer
        .commands
        .send(AudioCommand::SetDefaultOutput(HEADPHONES.into()))?;
    let state = until(&mut mixer, "the chosen output", |state| {
        default_output(state) == Some(HEADPHONES)
    })
    .await?;
    assert_eq!(state.failure, None);
    let metadata = server.tool("pw-metadata", &["0", "default.configured.audio.sink"])?;
    assert!(metadata.contains(HEADPHONES), "{metadata}");

    mixer
        .commands
        .send(AudioCommand::SetDefaultOutput("unplugged".into()))?;
    until(
        &mut mixer,
        "a refusal to choose a device that is gone",
        |state| state.failure == Some(CommandFailure::TargetGone),
    )
    .await?;
    let metadata = server.tool("pw-metadata", &["0", "default.configured.audio.sink"])?;
    assert!(!metadata.contains("unplugged"), "{metadata}");

    server.stop_session_manager()?;
    until(
        &mut mixer,
        "no defaults without a session manager",
        |state| state.default_output().is_none() && state.default_input().is_none(),
    )
    .await?;
    mixer
        .commands
        .send(AudioCommand::SetDefaultOutput(SPEAKERS.into()))?;
    until(
        &mut mixer,
        "a report that nothing resolves defaults",
        |state| state.failure == Some(CommandFailure::NoSessionManager),
    )
    .await?;

    server.start_session_manager()?;
    until(
        &mut mixer,
        "defaults from the new session manager",
        |state| state.default_output().is_some() && state.default_input().is_some(),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn a_level_for_an_unplugged_device_reaches_no_other() -> Outcome {
    const DOCK: &str = "test-dock";
    const NEXT: &str = "test-next";
    let plug = |name: &str| {
        format!(
            "{{ factory.name=support.null-audio-sink node.name={name} node.description={name} \
             media.class=Audio/Sink object.linger=true audio.position=[FL FR] priority.session=2000 }}"
        )
    };
    let server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    settled(&mut mixer).await?;

    server.tool("pw-cli", &["create-node", "adapter", &plug(DOCK)])?;
    let state = until(&mut mixer, "a plugged-in device that takes over", |state| {
        default_output(state) == Some(DOCK) && level_is(state, DOCK, 1.0)
    })
    .await?;
    let dock = device(&state, DOCK).ok_or("no dock")?.id;
    let dock_global = server.global_id("Node", DOCK)?;

    server.tool("pw-cli", &["destroy", &dock_global])?;
    until(&mut mixer, "the earlier default again", |state| {
        device(state, DOCK).is_none() && default_output(state) == Some(SPEAKERS)
    })
    .await?;
    server.tool("pw-cli", &["create-node", "adapter", &plug(NEXT)])?;
    until(&mut mixer, "the next device", |state| {
        level_is(state, NEXT, 1.0)
    })
    .await?;
    assert_eq!(
        server.global_id("Node", NEXT)?,
        dock_global,
        "the next device takes over the global id, which this test is about"
    );

    for stale in [
        set_level(DOCK, 0.1),
        AudioCommand::SetNodeVolume {
            id: dock,
            level: 0.1,
        },
        AudioCommand::SetNodeMuted {
            id: dock,
            muted: true,
        },
    ] {
        mixer.commands.send(set_level(SPEAKERS, 1.0))?;
        until(&mut mixer, "the previous failure cleared", |state| {
            state.failure.is_none()
        })
        .await?;
        mixer.commands.send(stale)?;
        until(&mut mixer, "a report that the device is gone", |state| {
            state.failure == Some(CommandFailure::TargetGone)
        })
        .await?;
    }
    for name in [SPEAKERS, HEADPHONES, NEXT] {
        assert_eq!(read_elsewhere(&server, name)?, "Volume: 1.00", "{name}");
    }

    mixer.commands.send(set_level(SPEAKERS, 0.5))?;
    until(
        &mut mixer,
        "a later command that clears the report",
        |state| state.failure.is_none() && level_is(state, SPEAKERS, 0.5),
    )
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn a_refused_level_goes_back_to_the_real_one() -> Outcome {
    let server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    let state = settled(&mut mixer).await?;
    assert!(level_is(&state, SPEAKERS, 1.0));
    let speakers = server.global_id("Node", SPEAKERS)?;
    let process = std::env::current_exe()?;
    let client_name = process.file_name().unwrap_or_default().to_string_lossy();
    let client = server.global_id("Client", &client_name)?;
    let read_and_execute = "0500";
    server.tool(
        "pw-cli",
        &["permissions", &client, &speakers, read_and_execute],
    )?;
    tokio::time::sleep(Duration::from_millis(100)).await;

    mixer.commands.send(set_level(SPEAKERS, 0.2))?;
    let state = until(&mut mixer, "a refusal", |state| {
        matches!(state.failure, Some(CommandFailure::Refused(_)))
    })
    .await?;
    eprintln!("{:?}", state.failure);
    assert!(level_is(&state, SPEAKERS, 1.0), "{state:#?}");
    assert_eq!(state.availability, Availability::Ready);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn a_server_restart_reconnects_and_applies_nothing_old() -> Outcome {
    let mut server = PrivateServer::start()?;
    let mut mixer = mixer(&server);
    settled(&mut mixer).await?;

    server.stop()?;
    let state = until(&mut mixer, "the loss of the server", |state| {
        matches!(state.availability, Availability::Unavailable(_))
    })
    .await?;
    assert!(state.outputs.is_empty() && state.inputs.is_empty());
    mixer.commands.send(set_level(SPEAKERS, 0.1))?;
    mixer
        .commands
        .send(AudioCommand::SetDefaultOutput(HEADPHONES.into()))?;

    server.resume()?;
    let state = settled(&mut mixer).await?;
    assert_eq!(default_output(&state), Some(SPEAKERS));
    assert_eq!(state.failure, None);
    assert_eq!(read_elsewhere(&server, SPEAKERS)?, "Volume: 1.00");

    mixer.commands.send(set_level(SPEAKERS, 0.3))?;
    until(&mut mixer, "a command to the new server", |state| {
        level_is(state, SPEAKERS, 0.3)
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "starts a private PipeWire and WirePlumber"]
async fn named_actions_reach_a_second_mixer_and_reject_inputs() -> Outcome {
    use crownos_audio::{OutputError, OutputReply, OutputRequest};

    let server = PrivateServer::start()?;
    let mut settings = mixer(&server);
    settled(&mut settings).await?;
    let mut bar = mixer(&server);
    settled(&mut bar).await?;
    let name = HEADPHONES;
    assert_eq!(
        settings.request_output(OutputRequest::SetMuted {
            name: MICROPHONE,
            muted: true
        }),
        Err(OutputError::Missing)
    );
    assert_eq!(
        settings.request_output(OutputRequest::SetVolume { name, percent: 151 }),
        Err(OutputError::InvalidVolume)
    );
    assert_eq!(
        settings.request_output(OutputRequest::SetVolume { name, percent: 37 })?,
        OutputReply::Accepted
    );
    until(&mut bar, "volume at the other client", |state| {
        level_is(state, name, 0.37)
    })
    .await?;
    assert_eq!(
        bar.request_output(OutputRequest::SetMuted { name, muted: true })?,
        OutputReply::Accepted
    );
    until(&mut settings, "mute at the other client", |state| {
        device(state, name).is_some_and(|device| device.volume.muted)
    })
    .await?;
    assert!(matches!(
        settings.request_output(OutputRequest::Get { name })?,
        OutputReply::Reading(volume) if volume.muted && (volume.level - 0.37).abs() < 0.005
    ));
    assert_eq!(read_elsewhere(&server, name)?, "Volume: 0.37 [MUTED]");
    Ok(())
}
