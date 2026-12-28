//! The guitar rig: amplifiers, pedals, cabinets and effects one after the other, played by the engine of
//! <https://github.com/webprofusion/soundshed-guitar> (AGPL-3.0, crate `soundcraft-guitar`).
//!
//! What is in the chain and how it is set is not in the plug-in's parameters, which are only the levels: it is a [`Rig`], kept
//! as the insert's state. [`live`] finds the rig that plays, to have it follow the session and to show what it hears.

pub mod catalog;
pub mod rig;
pub mod rigs;

use crate::params::{Params, lin, param_plumbing};
use crate::util::{frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};
use rig::Rig;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub const ID: &str = "guitar_rig";

static PARAMS: [ParamInfo; 2] = [lin("input", "Input", -24.0, 24.0, 0.0, Unit::Db), lin("output", "Output", -40.0, 24.0, 0.0, Unit::Db)];

pub static INFO: PluginInfo = PluginInfo {
    id: ID,
    name: "Orion Guitar",
    short_name: "Guitar",
    category: Category::Harmonic,
    params: &PARAMS,
    is_instrument: false,
    audiosuite: false,
};

/// Samples kept for the tuner: two periods of the lowest string of a bass, and room.
const HEARD: usize = 8192;
const NOWHERE: u64 = u64::MAX;

/// One playing rig as the rest of the app sees it.
pub struct Live {
    track: AtomicU64,
    slot: AtomicUsize,
    rate: AtomicU32,
    #[cfg(not(target_arch = "wasm32"))]
    remote: soundcraft_guitar::Remote,
    heard: Box<[AtomicU32]>,
    written: AtomicUsize,
}

static PLAYING: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());

/// The rig that plays in a track's insert `slot`, if one does.
pub fn live(track: u64, slot: usize) -> Option<Arc<Live>> {
    let all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
    let here = |l: &Arc<Live>| l.track.load(Ordering::Relaxed) == track && l.slot.load(Ordering::Relaxed) == slot;
    all.iter().rev().filter_map(Weak::upgrade).find(here)
}

impl Live {
    fn register(self: &Arc<Self>) {
        let mut all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|l| l.strong_count() > 0 && !std::ptr::eq(l.as_ptr(), Arc::as_ptr(self)));
        all.push(Arc::downgrade(self));
    }

    /// Has it play `rig`, an insert's state; without one, the rig a new insert has. Costs little when it already does.
    pub fn follow(&self, state: Option<&[u8]>) {
        #[cfg(not(target_arch = "wasm32"))]
        self.remote.ask(&Rig::of_state(state).text());
        #[cfg(target_arch = "wasm32")]
        let _ = Rig::of_state(state);
    }

    /// Whether the file of effect `id` is loaded, or it needs none; `None` before it is built.
    pub fn loaded(&self, id: u32) -> Option<bool> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let status: serde_json::Value = serde_json::from_str(&self.remote.status()?).ok()?;
            status.get("nodes")?.get(id.to_string())?.get("loaded")?.as_bool()
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = id;
            None
        }
    }

    /// The loudest sample that went in and came out in the last block.
    pub fn peaks(&self) -> [f32; 2] {
        #[cfg(not(target_arch = "wasm32"))]
        return self.remote.peaks().unwrap_or_default();
        #[cfg(target_arch = "wasm32")]
        [0.0; 2]
    }

    /// The last of what it was given, the oldest first, and its sample rate: for the tuner.
    pub fn heard(&self) -> (Vec<f32>, f32) {
        let at = self.written.load(Ordering::Relaxed);
        let x = (0..HEARD).map(|i| f32::from_bits(self.heard[(at + i) % HEARD].load(Ordering::Relaxed))).collect();
        (x, f32::from_bits(self.rate.load(Ordering::Relaxed)))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn hear(&self, x: &[f32]) {
        let mut at = self.written.load(Ordering::Relaxed);
        for v in x {
            self.heard[at % HEARD].store(v.to_bits(), Ordering::Relaxed);
            at = (at + 1) % HEARD;
        }
        self.written.store(at, Ordering::Relaxed);
    }
}

pub struct Guitar {
    p: Params,
    channels: usize,
    offline: bool,
    bpm: f64,
    #[cfg(not(target_arch = "wasm32"))]
    unit: Option<soundcraft_guitar::Rig>,
    live: Option<Arc<Live>>,
}

impl Default for Guitar {
    fn default() -> Self {
        Self::new()
    }
}

impl Guitar {
    pub fn new() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        let unit = soundcraft_guitar::Rig::new();
        #[cfg(not(target_arch = "wasm32"))]
        let live = unit.as_ref().map(|u| {
            Arc::new(Live {
                track: AtomicU64::new(NOWHERE),
                slot: AtomicUsize::new(0),
                rate: AtomicU32::new(48_000f32.to_bits()),
                remote: u.remote(),
                heard: (0..HEARD).map(|_| AtomicU32::new(0)).collect(),
                written: AtomicUsize::new(0),
            })
        });
        #[cfg(target_arch = "wasm32")]
        let live = None;
        let new = Self {
            p: Params::new(&PARAMS),
            channels: 0,
            offline: false,
            bpm: 120.0,
            #[cfg(not(target_arch = "wasm32"))]
            unit,
            live,
        };
        if let Some(live) = &new.live {
            live.follow(None);
        }
        new
    }

    #[allow(clippy::unused_self)]
    fn update(&mut self) {}
}

impl Plugin for Guitar {
    param_plumbing!(INFO);

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn set_place(&mut self, track: u64, slot: usize) {
        if let Some(live) = &self.live {
            live.track.store(track, Ordering::Relaxed);
            live.slot.store(slot, Ordering::Relaxed);
            live.register();
        }
    }

    /// The rig, as [`Rig::text`] writes it.
    fn load_state(&mut self, data: &[u8]) -> bool {
        let good = Rig::parse(data).is_some();
        if let (true, Some(live)) = (good, &self.live) {
            live.follow(Some(data));
        }
        good
    }

    fn set_transport(&mut self, transport: &crate::Transport) {
        self.bpm = transport.tempo;
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn latency(&self) -> usize {
        self.unit.as_ref().map_or(0, soundcraft_guitar::Rig::latency)
    }

    fn tail_samples(&self) -> usize {
        // The longest of its reverbs and echoes, or nearly.
        self.live.as_ref().map_or(0, |l| (f32::from_bits(l.rate.load(Ordering::Relaxed)) * 8.0) as usize)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.channels = sane_channels(channels);
        let sr = sane_sr(sample_rate);
        if let Some(live) = &self.live {
            live.rate.store(sr.to_bits(), Ordering::Relaxed);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(unit) = &mut self.unit {
            unit.prepare(f64::from(sr), self.offline);
        }
    }

    fn reset(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(unit) = &mut self.unit {
            unit.reset();
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.channels.min(io.len());
        if ch == 0 {
            return;
        }
        let frames = frames_in(io, frames, ch);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let gains = [db_to_gain(self.p.v(0)), db_to_gain(self.p.v(1))];
            let Some(unit) = &mut self.unit else { return };
            if let (false, Some(live), Some(x)) = (self.offline, &self.live, io.first()) {
                live.hear(&x[..frames]);
            }
            // A guitar has one sound or two: any channels beyond go past it.
            match &mut io[..ch] {
                [l] => unit.process(&mut l[..frames], None, self.bpm, gains),
                [l, r, ..] => unit.process(&mut l[..frames], Some(&mut r[..frames]), self.bpm, gains),
                [] => {}
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (frames, db_to_gain(0.0));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
