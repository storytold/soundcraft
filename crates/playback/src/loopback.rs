//! Opt-in round-trip measurement on two already open streams. No new device,
//! routing change, take, session edit or adjustment to recording placement.
mod measure;

use crate::{Player, record::Recorder};
use measure::COUNT;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{
            AtomicBool, AtomicU8, AtomicU64, AtomicUsize,
            Ordering::{Acquire, Relaxed, Release},
        },
        mpsc::{Receiver, TryRecvError, channel},
    },
    time::{Duration, Instant},
};

/// Physical channel numbers are one-based. `period` is observed, even when the
/// driver doesn't report a buffer or the stream was opened at the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub system: String,
    pub id: String,
    pub rate: u32,
    pub channels: usize,
    pub channel: usize,
    pub opened: Option<u32>,
    pub running: Option<u32>,
    pub period: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub input: Endpoint,
    pub output: Endpoint,
}

/// Stored locally by the host on request. The median is a round-trip reading,
/// never an extra correction on top of the driver's compensation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub route: Route,
    pub samples: u32,
    pub readings: [u32; COUNT],
    pub spread: u32,
    pub correlation: f64,
    pub inverted: bool,
}

impl Route {
    fn check(&self) -> Result<(), &'static str> {
        for e in [&self.input, &self.output] {
            if e.id.is_empty() || e.system.is_empty() {
                return Err("The open streams need stable device IDs and audio systems.");
            }
            if !(1..=e.channels).contains(&e.channel) {
                return Err("Choose a channel on each open device.");
            }
            if !(16..=8192).contains(&e.period) {
                return Err("Wait for both streams to run with buffers of 16 to 8192 frames.");
            }
        }
        if self.input.rate != self.output.rate || !(44100..=192000).contains(&self.input.rate) {
            return Err("Loopback needs matching input and output rates between 44.1 and 192 kHz.");
        }
        Ok(())
    }
}

/// Read only. An active tuner can hold the input open without monitoring a track.
pub fn route(player: &Player, recorder: &Recorder, input: usize, output: usize) -> Result<Route, &'static str> {
    if player.silent || player.lost() || player.output_pending() || player.shared.probe.changed() || !player.shared.one_device.load(Acquire) {
        return Err("Choose and open an individual output device before measuring.");
    }
    let port = recorder.loopback_port()?;
    let (opened, running) = recorder.loopback_buffers();
    let pair = Route {
        input: Endpoint {
            system: recorder.audio_system.clone().unwrap_or_default(),
            id: crate::devices::own_id(&recorder.device_id),
            rate: recorder.sample_rate,
            channels: recorder.channels,
            channel: input,
            opened,
            running,
            period: port.period.load(Acquire),
        },
        output: Endpoint {
            system: player.audio_system.clone().unwrap_or_default(),
            id: crate::devices::own_id(&player.device_id),
            rate: player.device_rate,
            channels: usize::from(player.main_device_channels),
            channel: output,
            opened: player.device_buffer,
            running: player.device_buffer_running,
            period: player.shared.probe.period.load(Acquire),
        },
    };
    pair.check()?;
    Ok(pair)
}

const ACTIVE: u8 = 0;
const COMPLETE: u8 = 1;
const CHANGED: u8 = 2;
const BUSY: u8 = 3;
const CLIPPED: u8 = 4;
const TIMEOUT: u8 = 5;
const LIMIT: Duration = Duration::from_secs(3);

struct Run {
    route: Route,
    start: Instant,
    input_us: AtomicU64,
    status: AtomicU8,
    // Independent of the callback mutex. Either stream can report an error
    // while its callback owns the slot, even before the other stream starts.
    errors: [(Arc<AtomicU64>, u64); 2],
}

impl Run {
    fn stop(&self, reason: u8) {
        let _ = self.status.compare_exchange(ACTIVE, reason, Release, Relaxed);
    }

    fn state(&self) -> u8 {
        if self.errors.iter().any(|(count, initial)| count.load(Acquire) != *initial) { CHANGED } else { self.status.load(Acquire) }
    }

    fn elapsed(&self, at: Instant) -> Option<u64> {
        let elapsed = at.checked_duration_since(self.start)?;
        if elapsed >= LIMIT {
            self.stop(TIMEOUT);
            return None;
        }
        (self.state() == ACTIVE).then_some(elapsed.as_micros() as u64)
    }
}

/// Idle callbacks only publish their period and read a flag. The control thread
/// installs the preallocated job, takes it out and drops it. A callback never
/// waits for a lock or takes ownership of a buffer.
pub(crate) struct Port<T> {
    period: AtomicUsize,
    changed: AtomicBool,
    errors: Arc<AtomicU64>,
    active: AtomicBool,
    action: Mutex<Option<(Arc<Run>, T)>>,
}

impl<T> Default for Port<T> {
    fn default() -> Self {
        Self {
            period: AtomicUsize::new(0),
            changed: AtomicBool::new(false),
            errors: Arc::default(),
            active: AtomicBool::new(false),
            action: Mutex::new(None),
        }
    }
}

impl<T> Port<T> {
    pub(crate) fn changed(&self) -> bool {
        self.changed.load(Acquire)
    }

    pub(crate) fn interrupt(&self, device_changed: bool) {
        if device_changed {
            self.changed.store(true, Release);
        }
        self.errors.fetch_add(1, Release);
    }

    fn watch(&self) -> (Arc<AtomicU64>, u64) {
        (self.errors.clone(), self.errors.load(Acquire))
    }

    fn install(&self, run: &Arc<Run>, state: T) -> bool {
        let mut slot = self.action.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() || self.changed() || run.state() != ACTIVE {
            return false;
        }
        *slot = Some((run.clone(), state));
        self.active.store(true, Release);
        true
    }

    fn remove(&self, run: &Arc<Run>) -> Option<T> {
        let mut slot = self.action.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|(current, _)| Arc::ptr_eq(current, run)) {
            self.active.store(false, Release);
            return slot.take().map(|(_, state)| state);
        }
        None
    }

    fn visit(&self, at: Instant, frames: usize, f: impl FnOnce(&Run, &mut T, u64)) {
        self.period.store(frames, Release);
        if self.active.load(Acquire)
            && let Ok(mut slot) = self.action.try_lock()
            && let Some((run, state)) = slot.as_mut()
            && let Some(us) = run.elapsed(at)
        {
            if self.changed() {
                run.stop(CHANGED);
            } else {
                f(run, state, us);
            }
        }
    }
}

pub(crate) struct Captured {
    samples: Vec<f32>,
    times: Vec<Instant>,
    blocks: usize,
}

pub(crate) struct Emitted {
    codes: [Vec<f32>; COUNT],
    times: [Option<Instant>; COUNT],
    frame: usize,
    spacing: usize,
}

impl Port<Captured> {
    pub(crate) fn check_arm(&self) -> Result<(), String> {
        if self.active.load(Acquire) {
            return Err("Finish or cancel the loopback measurement before recording.".into());
        }
        Ok(())
    }

    pub(crate) fn receive<T>(&self, at: Instant, frames: usize, data: &[T], armed: bool)
    where
        T: cpal::SizedSample,
        f32: cpal::FromSample<T>,
    {
        use cpal::Sample;
        self.visit(at, frames, |run, rx, us| {
            let input = &run.route.input;
            if armed {
                return run.stop(BUSY);
            }
            if frames != input.period || data.len() != frames * input.channels {
                return run.stop(CHANGED);
            }
            if rx.times.len() == rx.blocks {
                return;
            }
            rx.times.push(at);
            for frame in data.chunks_exact(input.channels) {
                let x = f32::from_sample(frame[input.channel - 1]);
                if !x.is_finite() || x.abs() >= 0.995 {
                    return run.stop(CLIPPED);
                }
                rx.samples.push(x);
            }
            run.input_us.store(us + 1, Release);
            if rx.times.len() == rx.blocks {
                run.stop(COMPLETE);
            }
        });
    }
}

impl Port<Emitted> {
    pub(crate) fn send(&self, at: Instant, frames: usize, channels: usize, data: &mut [f32], idle: impl FnOnce() -> bool) {
        self.visit(at, frames, |run, tx, us| {
            let output = &run.route.output;
            if frames != output.period || channels < output.channels || data.len() != frames * channels {
                return run.stop(CHANGED);
            }
            if !idle() || data.iter().any(|&x| x != 0.0) {
                return run.stop(BUSY);
            }
            let Some(last) = run.input_us.load(Acquire).checked_sub(1) else { return };
            let stale = 100_000 + 2_000_000 * run.route.input.period as u64 / u64::from(run.route.input.rate);
            if us.saturating_sub(last) > stale {
                return run.stop(TIMEOUT);
            }
            let probe = tx.frame / tx.spacing;
            let offset = tx.frame % tx.spacing;
            if probe < COUNT && offset < tx.codes[probe].len() {
                if offset == 0 {
                    tx.times[probe] = Some(at);
                }
                for (frame, &sample) in data.chunks_exact_mut(channels).zip(&tx.codes[probe][offset..]) {
                    frame[output.channel - 1] = sample;
                }
            }
            tx.frame += frames;
        });
    }
}

type Reading = Result<Profile, &'static str>;

/// Dropping a trial withdraws both callback jobs. Neither callback owns a worker.
pub struct Trial {
    run: Arc<Run>,
    input: Arc<Port<Captured>>,
    output: Arc<Port<Emitted>>,
    worker: Option<Receiver<Reading>>,
}

impl Trial {
    /// Start only after the user has confirmed the exact cable route.
    pub fn start(player: &Player, recorder: &Recorder, confirmed: &Route) -> Result<Self, &'static str> {
        if cfg!(target_arch = "wasm32") {
            return Err("Loopback measurement requires the desktop app.");
        }
        let now = route(player, recorder, confirmed.input.channel, confirmed.output.channel)?;
        if &now != confirmed || player.is_playing() {
            return Err("Stop playback and confirm the current input and output.");
        }
        let input = recorder.loopback_port()?;
        Self::begin(now, input.clone(), player.shared.probe.clone(), Instant::now())
    }

    fn begin(route: Route, input: Arc<Port<Captured>>, output: Arc<Port<Emitted>>, start: Instant) -> Result<Self, &'static str> {
        route.check()?;
        let errors = [input.watch(), output.watch()];
        let rate = route.input.rate as usize;
        // Even with a full output period before the first signal and rounding up
        // both gaps by a period each, the last 400 ms return ends inside two seconds.
        let blocks = (rate * 2).div_ceil(route.input.period);
        let rx = Captured { samples: Vec::with_capacity(blocks * route.input.period), times: Vec::with_capacity(blocks), blocks };
        // The 50 ms margin accommodates the entire pulse (at most 508 samples).
        let spacing = (rate * (measure::MAX_RETURN_MS + 50)).div_ceil(1000).next_multiple_of(route.output.period);
        let tx = Emitted { codes: measure::codes(route.input.rate), times: [None; COUNT], frame: 0, spacing };
        let run = Arc::new(Run { route, start, input_us: AtomicU64::new(0), status: AtomicU8::new(ACTIVE), errors });
        if !input.install(&run, rx) || !output.install(&run, tx) {
            input.remove(&run);
            return Err("A measurement is active or a device changed.");
        }
        Ok(Self { run, input, output, worker: None })
    }

    pub fn route(&self) -> &Route {
        &self.run.route
    }

    /// Poll on the control thread. No input or a stalled output cannot keep a job alive.
    pub fn poll(&mut self) -> Option<Reading> {
        if self.input.changed() || self.output.changed() {
            return Some(Err("The loopback device changed. Reconnect before measuring."));
        }
        if self.run.state() == CHANGED {
            return Some(Err("The device, stream or buffer changed during measurement."));
        }
        if let Some(worker) = &self.worker {
            return match worker.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(Err("The measurement worker stopped.")),
            };
        }
        self.poll_at(Instant::now())
    }

    fn poll_at(&mut self, now: Instant) -> Option<Reading> {
        let _ = self.run.elapsed(now);
        match self.run.state() {
            ACTIVE => None,
            COMPLETE => {
                let (Some(rx), Some(tx)) = (self.input.remove(&self.run), self.output.remove(&self.run)) else {
                    return Some(Err("The loopback measurement was cancelled."));
                };
                let (send, receive) = channel();
                let route = self.run.route.clone();
                if std::thread::Builder::new()
                    .spawn(move || {
                        let _ = send.send(measure::analyze(route, rx, tx));
                    })
                    .is_err()
                {
                    return Some(Err("Could not start the measurement worker."));
                }
                self.worker = Some(receive);
                None
            }
            BUSY => Some(Err("Stop playback, recording and monitoring before measuring.")),
            CHANGED => Some(Err("The device, stream or buffer changed during measurement.")),
            CLIPPED => Some(Err("The input clipped. Reduce the return level and try again.")),
            _ => Some(Err("The loopback measurement timed out. Check both devices.")),
        }
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        self.run.stop(BUSY);
        self.output.remove(&self.run);
        self.input.remove(&self.run);
    }
}

#[cfg(test)]
mod tests;
