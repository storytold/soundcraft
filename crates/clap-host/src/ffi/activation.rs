//! Activation of an instance that the audio thread plays while the main thread looks after it.
//!
//! CLAP activates and deactivates a plugin on the main thread, and a plugin's latency (or anything
//! else it asked `request_restart` for) only changes there. In realtime use the instance itself is
//! on the audio thread by then, so both sides take turns: whoever holds the [`Turn`] is the only
//! one calling the plugin's activation and processing functions. The audio thread only ever tries
//! for it and plays silence for a block it didn't get; the main thread waits a moment and leaves
//! the restart for its next `idle` when the plugin is still busy.

use super::host::HostState;
use super::instance::{PortInfo, audio_ports, plugin_latency};
use super::{Arc, AtomicBool, AtomicU32, ClapError, Mutex, Ordering, PoisonError, clap_plugin, clap_plugin_audio_ports, clap_plugin_latency};
use std::time::{Duration, Instant};

/// Least time between two restarts while a plugin plays, so one that asks at every move of a knob
/// isn't silenced over and over: the last one asked for still comes.
const RESTART_GAP: Duration = Duration::from_millis(250);
/// The gap doubles up to this for a plugin whose restarts change nothing (one that asks again from
/// inside every restart, say).
const LONGEST_GAP: Duration = Duration::from_secs(16);
/// How long the main thread waits for the audio thread to finish a block.
const TURN_WAIT: Duration = Duration::from_millis(5);

/// What the plugin was last activated with.
#[derive(Clone)]
pub(super) struct Setup {
    pub(super) sample_rate: f64,
    pub(super) max_frames: u32,
    pub(super) inputs: Vec<PortInfo>,
    pub(super) outputs: Vec<PortInfo>,
}

/// What a restart goes by.
#[derive(Default)]
struct Restarts {
    /// `None` while the owner has the plugin deactivated.
    setup: Option<Setup>,
    /// When the plugin was last restarted (or was too busy to be), and how long to leave it now.
    last: Option<(Instant, Duration)>,
}

#[derive(Default)]
pub(crate) struct Activation {
    /// Somebody has the [`Turn`].
    taken: AtomicBool,
    pub(super) active: AtomicBool,
    pub(super) processing: AtomicBool,
    /// `start_processing` refused. Sticky until a host reset or reactivation, so the processor is
    /// not called again in the meantime.
    pub(super) processing_failed: AtomicBool,
    /// The owner deactivated the plugin or a restart failed, until it is activated again. Unlike
    /// `active`, an ordinary restart leaves this alone.
    pub(super) off: AtomicBool,
    /// A `reset` that came during a restart: the next block does it.
    pub(super) reset_wanted: AtomicBool,
    /// The latency the plugin reported when it was last activated or last said it changed.
    pub(super) latency: AtomicU32,
    /// Only for the threads that activate; the audio thread never locks it. Never wait for the turn
    /// with it locked: the owner locks it during its turn.
    restarts: Mutex<Restarts>,
}

/// The right to call an instance's activation and processing functions, given back on drop.
pub(crate) struct Turn(Arc<HostState>);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.activation.taken.store(false, Ordering::Release);
    }
}

impl Turn {
    /// Never blocks: `None` while the other side has it.
    pub fn take(host: &Arc<HostState>) -> Option<Turn> {
        host.activation.taken.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed).ok().map(|_| Turn(Arc::clone(host)))
    }

    /// For the thread that owns the instance, outside audio processing.
    pub(super) fn wait(host: &Arc<HostState>) -> Turn {
        loop {
            if let Some(turn) = Turn::take(host) {
                return turn;
            }
            std::thread::yield_now();
        }
    }

    fn wait_a_moment(host: &Arc<HostState>) -> Option<Turn> {
        let until = Instant::now() + TURN_WAIT;
        loop {
            if let Some(turn) = Turn::take(host) {
                return Some(turn);
            }
            if Instant::now() >= until {
                return None;
            }
            std::thread::yield_now();
        }
    }

    /// Activates an inactive plugin.
    ///
    /// # Safety
    /// `plugin` is the live instance this turn's host state belongs to.
    pub(super) unsafe fn activate(&self, plugin: *const clap_plugin, sample_rate: f64, max_frames: u32) -> Result<(), ClapError> {
        // SAFETY: live instance (contract); its vtable struct is copied.
        let f = unsafe { *plugin }.activate.ok_or_else(|| ClapError::Process("plugin has no activate".into()))?;
        // SAFETY: valid, inactive instance; arguments are sane (checked by the caller).
        if !unsafe { f(plugin, sample_rate, 1, max_frames) } {
            return Err(ClapError::Process("activate failed".into()));
        }
        self.0.activation.active.store(true, Ordering::Relaxed);
        self.0.activation.processing_failed.store(false, Ordering::Relaxed);
        self.0.activation.off.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// Stops processing and deactivates (nothing to do for an inactive plugin).
    ///
    /// # Safety
    /// As for [`Turn::activate`].
    pub(super) unsafe fn deactivate(&self, plugin: *const clap_plugin) {
        // SAFETY: live instance (contract); its vtable struct is copied.
        let vt = unsafe { *plugin };
        let a = &self.0.activation;
        if a.processing.swap(false, Ordering::Relaxed)
            && let Some(f) = vt.stop_processing
        {
            // SAFETY: valid instance in the processing state; the turn makes this thread the only
            // one processing it.
            unsafe { f(plugin) };
        }
        if a.active.swap(false, Ordering::Relaxed)
            && let Some(f) = vt.deactivate
        {
            // SAFETY: valid, active instance that is not processing.
            unsafe { f(plugin) };
        }
    }
}

impl Activation {
    fn restarts(&self) -> std::sync::MutexGuard<'_, Restarts> {
        self.restarts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes what the owner activated the plugin with, to restart it the same way, or that it
    /// deactivated it. During the owner's turn.
    pub(super) fn note_setup(&self, setup: Option<Setup>) {
        self.restarts().setup = setup;
    }
}

/// Main-thread half of a latency change or a restart that a playing plugin asked for.
///
/// # Safety
/// Main thread; `plugin` is live for the whole call and `host` is its state; `ports` and `latency`
/// are its extensions or null.
pub(super) unsafe fn service_restart(
    plugin: *const clap_plugin,
    ports: *const clap_plugin_audio_ports,
    latency: *const clap_plugin_latency,
    host: &Arc<HostState>,
) {
    let a = &host.activation;
    if !host.restart.load(Ordering::Relaxed) {
        if a.active.load(Ordering::Relaxed) && host.latency_changed.swap(false, Ordering::Relaxed) {
            // SAFETY: live plugin and its extension (contract).
            a.latency.store(unsafe { plugin_latency(plugin, latency) }, Ordering::Relaxed);
        }
        return;
    }
    let (setup, last) = {
        let r = a.restarts();
        (r.setup.is_some(), r.last)
    };
    if !setup || last.is_some_and(|(at, gap)| at.elapsed() < gap) {
        return;
    }
    // One that has been quiet for a while since is not asking over and over.
    let gap = last.filter(|(at, gap)| at.elapsed() < *gap * 2).map_or(RESTART_GAP, |(_, gap)| gap);
    let Some(turn) = Turn::wait_a_moment(host) else {
        // Not at every frame: this thread draws the interface.
        a.restarts().last = Some((Instant::now(), gap));
        return;
    };
    let Some(setup) = a.restarts().setup.clone() else { return };
    // The audio thread's buffers were made for the ports the plugin had, so it can only go on with
    // the same ones.
    let same_ports = || {
        // SAFETY: live plugin and its extension (contract).
        let (inputs, outputs) = unsafe { (audio_ports(plugin, ports, true), audio_ports(plugin, ports, false)) };
        inputs.is_ok_and(|p| p == setup.inputs) && outputs.is_ok_and(|p| p == setup.outputs)
    };
    host.restart.store(false, Ordering::Relaxed);
    if !same_ports() {
        // Playing on as it was (or staying off, after a restart that failed).
        log::warn!("clap: a plugin asked for a restart with other audio ports than it was loaded with: it gets none until it is loaded again");
        a.restarts().last = Some((Instant::now(), LONGEST_GAP));
        return;
    }
    let before = a.latency.load(Ordering::Relaxed);
    // SAFETY: live plugin (contract), and this thread has the turn.
    unsafe { turn.deactivate(plugin) };
    let done = if same_ports() {
        // SAFETY: as above, and the plugin was just deactivated.
        match unsafe { turn.activate(plugin, setup.sample_rate, setup.max_frames) } {
            // It can still change them while it is activated.
            Ok(()) if !same_ports() => {
                // SAFETY: live plugin (contract), and this thread has the turn.
                unsafe { turn.deactivate(plugin) };
                Err(ClapError::Process("the plugin changed its audio ports".into()))
            }
            done => done,
        }
    } else {
        Err(ClapError::Process("the plugin changed its audio ports".into()))
    };
    let samples = match done {
        // SAFETY: live plugin and its extension (contract).
        Ok(()) => unsafe { plugin_latency(plugin, latency) },
        Err(e) => {
            a.off.store(true, Ordering::Relaxed);
            log::warn!("clap: restart: {e}; the plugin is off until a later restart works or it is loaded again");
            0
        }
    };
    host.latency_changed.store(false, Ordering::Relaxed);
    a.latency.store(samples, Ordering::Relaxed);
    let gap = if samples == before { (gap * 2).min(LONGEST_GAP) } else { RESTART_GAP };
    a.restarts().last = Some((Instant::now(), gap));
}
