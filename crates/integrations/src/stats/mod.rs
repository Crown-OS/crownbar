//! What the machine is doing to itself: temperatures, clocks, load, memory.
//!
//! Discover sensors when the first panel opens. Suspend polling when it closes.

mod hwmon;
mod probe;

use std::{path::PathBuf, sync::Arc, time::Duration};

use tokio::{task, time};

use crate::{
    bus::{Backend, Publisher},
    status::{Availability, Interest},
};

/// While the panel is open, where the numbers are being watched.
const PANEL_POLL: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatsState {
    pub availability: Availability,
    /// "AMD Ryzen 7 7840HS", for the panel's heading.
    pub model: Option<Arc<str>>,
    pub cpu: Unit,
    pub gpu: Unit,
    /// Used and total system memory, in bytes.
    pub memory: Option<(u64, u64)>,
    /// Used and total video memory, in bytes.
    pub vram: Option<(u64, u64)>,
    /// Graphics power draw, in watts.
    pub watts: Option<f32>,
}

/// One processor's three readings. Each is absent on a machine — or a driver —
/// that does not publish it, and the panel simply leaves that row out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Unit {
    pub celsius: Option<f32>,
    pub mhz: Option<f32>,
    /// Utilisation ∈ [0, 1].
    pub load: Option<f32>,
}

impl Unit {
    pub fn is_empty(&self) -> bool {
        self.celsius.is_none() && self.mhz.is_none() && self.load.is_none()
    }
}

#[derive(Clone, Copy, Debug)]
pub enum StatsCommand {
    Interest(Interest),
}

pub type Channel = crate::bus::Channel<StatsState, StatsCommand>;

pub async fn run(backend: Backend<StatsState, StatsCommand>) {
    let Backend {
        publish,
        mut commands,
    } = backend;

    if !wait_for_panel(&mut commands).await {
        return;
    }
    let Ok(hardware) = task::spawn_blocking(Hardware::discover).await else {
        return;
    };
    let hardware = Arc::new(hardware);
    if hardware.is_barren() {
        publish.edit(|state| {
            state.availability =
                Availability::Unavailable(Arc::from("this machine publishes no sensors"));
            true
        });
        return;
    }

    let mut previous = None;

    loop {
        let sample = match task::spawn_blocking({
            let hardware = Arc::clone(&hardware);
            move || hardware.sample()
        })
        .await
        {
            Ok(sample) => sample,
            Err(_) => return,
        };
        apply(&publish, &hardware, sample, &mut previous);

        tokio::select! {
            command = commands.recv() => match command {
                Some(StatsCommand::Interest(Interest::Idle)) => {
                    if !wait_for_panel(&mut commands).await {
                        return;
                    }
                    previous = None;
                }
                Some(StatsCommand::Interest(Interest::Panel)) => {}
                None => return,
            },
            _ = time::sleep(PANEL_POLL) => {}
        }
    }
}

async fn wait_for_panel(commands: &mut crate::bus::Commands<StatsCommand>) -> bool {
    while let Some(StatsCommand::Interest(interest)) = commands.recv().await {
        if interest == Interest::Panel {
            return true;
        }
    }
    false
}

/// Where this machine's readings live. Resolved once.
#[derive(Debug, Default)]
struct Hardware {
    sensors: hwmon::Sensors,
    node: probe::GpuNode,
    cpu_clocks: Vec<PathBuf>,
    model: Option<Arc<str>>,
}

/// One pass over all of them.
struct Sample {
    cpu_celsius: Option<f32>,
    cpu_mhz: Option<f32>,
    ticks: Option<probe::CpuTicks>,
    gpu_celsius: Option<f32>,
    gpu_mhz: Option<f32>,
    gpu_load: Option<f32>,
    memory: Option<(u64, u64)>,
    vram: Option<(u64, u64)>,
    watts: Option<f32>,
}

impl Hardware {
    fn discover() -> Self {
        Self {
            sensors: hwmon::discover(),
            node: probe::GpuNode::discover(),
            cpu_clocks: probe::cpu_clock_files(),
            model: probe::cpu_model().map(Arc::from),
        }
    }

    /// Whether there is anything at all worth polling for.
    fn is_barren(&self) -> bool {
        self.sensors.cpu.is_none()
            && self.sensors.gpu.is_none()
            && probe::CpuTicks::read().is_none()
    }

    fn sample(&self) -> Sample {
        Sample {
            cpu_celsius: self.sensors.cpu.as_ref().and_then(hwmon::Sensor::celsius),
            cpu_mhz: probe::cpu_clock_mhz(&self.cpu_clocks),
            ticks: probe::CpuTicks::read(),
            gpu_celsius: self.sensors.gpu.as_ref().and_then(hwmon::Sensor::celsius),
            gpu_mhz: probe::gpu_clock_mhz(&self.sensors),
            gpu_load: self.node.load(),
            memory: probe::memory(),
            vram: self.node.vram(),
            watts: probe::gpu_watts(&self.sensors),
        }
    }
}

fn apply(
    publish: &Publisher<StatsState>,
    hardware: &Hardware,
    sample: Sample,
    previous: &mut Option<probe::CpuTicks>,
) {
    // Load is a rate, so it needs two samples. The first tick after start
    // reports everything else and leaves it absent.
    let load = match (sample.ticks, *previous) {
        (Some(now), Some(before)) => now.since(before),
        _ => None,
    };
    if let Some(ticks) = sample.ticks {
        *previous = Some(ticks);
    }
    publish.edit(|state| {
        let next = StatsState {
            availability: Availability::Ready,
            model: hardware.model.clone(),
            cpu: Unit {
                celsius: sample.cpu_celsius,
                mhz: sample.cpu_mhz,
                // Load barely moves between two ticks of an idle machine, and
                // a pill that rewrote itself for a tenth of a percent would
                // repaint the bar three times a second for nothing.
                load: load.map(round_load),
            },
            gpu: Unit {
                celsius: sample.gpu_celsius,
                mhz: sample.gpu_mhz,
                load: sample.gpu_load.map(round_load),
            },
            memory: sample.memory,
            vram: sample.vram,
            watts: sample.watts,
        };
        let changed = *state != next;
        *state = next;
        changed
    });
}

/// To the whole percent the panel prints, so a reading that only moved in the
/// noise does not count as a change.
fn round_load(load: f32) -> f32 {
    (load * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn idle_requests_do_not_start_sensor_discovery() {
        let (backend, channel) =
            crate::bus::connect(StatsState::default(), &crate::Wake::default());
        let state = channel.tap().state;
        channel.send(StatsCommand::Interest(Interest::Idle));
        drop(channel);
        run(backend).await;
        assert_eq!(state.borrow().availability, Availability::Starting);
    }
}
