//! Daft Mug: a sampler of 16 pads, each with its own sample, envelope, four-band equalizer,
//! effects and reverb, and a limiter at the output.
//!
//! The engine of the Daft Mug plug-in (Oxy Gen Prod.) in Rust, by leave of its author: the same
//! parameters, the same arithmetic, the same sound. The samples are the session's: the host hands
//! them over with [`Plugin::set_pad`].
//!
//! A pad's reverb takes long to work out. In real time a thread of the instrument's own does it,
//! and frees what the audio thread is done with; offline it is done on the spot.

mod conv;
mod engine;
mod eq;
mod fx;
mod limiter;
mod live;
mod params;
mod rooms;
pub mod tools;

pub use eq::{EqBand, EqType, response_db};
pub use live::{Live, SPECTRUM, live};
pub use params::{BANDS, FIRST_NOTE, INFO, PADS, PlayMode, REVERBS, pad_of, pad_param, pad_params, whole};

use super::synth::{Event, EventKind, EventQueue, MAX_EVENTS};
use crate::params::Params;
use crate::util::{frames_in, sane_channels, sane_sr};
use crate::{ParamInfo, Plugin, PluginInfo, SampleSource, db_to_gain};
use conv::{Kernel, Reverb};
use engine::{Bin, Engine, Garbage, Hit, Sample};
use limiter::Limiter;
use params::{CEILING, LIMITER, MASTER, PARAMS, PadParams, REVERB, STEAL, Stealing, VOICES, VOICES_PER_PAD, index_of};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

/// The reverb that plays a response of one's own.
const CUSTOM: usize = 5;

/// The reverb a pad is to have.
#[derive(Clone)]
struct Wanted {
    kind: usize,
    response: Option<Sample>,
}

impl Wanted {
    fn same(&self, o: &Self) -> bool {
        self.kind == o.kind
            && match (&self.response, &o.response) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }

    /// Works it out.
    fn make(&self, sr: f64) -> Option<Box<Reverb>> {
        let kernel = match (self.kind, &self.response) {
            (0, _) | (CUSTOM, None) => None,
            (CUSTOM, Some(r)) => Kernel::new(r.as_ref(), sr),
            (kind, _) => Kernel::new(&rooms::response(kind, sr)?, sr),
        };
        kernel.map(|k| Box::new(Reverb::new(k)))
    }
}

/// Work for the instrument's thread.
enum Job {
    Reverb { pad: usize, turn: u32, wanted: Wanted, sr: f64 },
    Free(#[allow(dead_code)] Garbage),
}

/// A reverb that was worked out, for the request `turn` of a pad.
struct Done {
    pad: usize,
    turn: u32,
    reverb: Option<Box<Reverb>>,
}

/// The way to the instrument's thread, which ends with it.
struct Worker {
    jobs: SyncSender<Job>,
    done: Receiver<Done>,
}

impl Worker {
    /// `None` where there are no threads.
    fn start() -> Option<Self> {
        if cfg!(target_arch = "wasm32") {
            return None;
        }
        let (jobs, todo) = sync_channel::<Job>(256);
        let (send, done) = sync_channel::<Done>(64);
        let work = move || {
            for job in todo {
                if let Job::Reverb { pad, turn, wanted, sr } = job
                    && send.send(Done { pad, turn, reverb: wanted.make(sr) }).is_err()
                {
                    return;
                }
            }
        };
        std::thread::Builder::new().name("daft-mug".into()).spawn(work).ok().map(|_| Self { jobs, done })
    }
}

impl Bin for Option<Worker> {
    fn discard(&mut self, g: Garbage) {
        // Without a thread, or with a full queue, it is freed here.
        if let Some(w) = self {
            let _ = w.jobs.try_send(Job::Free(g));
        }
    }
}

/// The sampler.
pub struct DaftMug {
    p: Params,
    sr: f32,
    ch: usize,
    offline: bool,
    engine: Engine,
    pads: [PadParams; PADS],
    limiter: Limiter,
    master: f32,
    events: EventQueue,
    live: Arc<Live>,
    worker: Option<Worker>,
    responses: [Option<Sample>; PADS],
    asked: [Wanted; PADS],
    turns: [u32; PADS],
    /// Requests that found the queue full.
    late: bool,
}

impl Default for DaftMug {
    fn default() -> Self {
        Self::new()
    }
}

impl DaftMug {
    pub fn new() -> Self {
        let p = Params::new(&PARAMS);
        let pads = std::array::from_fn(|i| PadParams::read(p.all(), i));
        Self {
            engine: Engine::new(|i| PadParams::read(p.all(), i)),
            p,
            sr: 48_000.0,
            ch: 2,
            offline: false,
            pads,
            limiter: Limiter::new(),
            master: 1.0,
            events: EventQueue::new(),
            live: Live::new(),
            worker: None,
            responses: Default::default(),
            asked: std::array::from_fn(|_| Wanted { kind: 0, response: None }),
            turns: [0; PADS],
            late: false,
        }
    }

    fn update(&mut self, index: usize) {
        let pad = index / params::PER_PAD;
        if let Some(slot) = self.pads.get_mut(pad) {
            *slot = PadParams::read(self.p.all(), pad);
            if index % params::PER_PAD == REVERB {
                self.ask_reverb(pad);
            }
            return;
        }
        let whole = |i: usize| self.p.v(i).round().max(1.0) as usize;
        self.engine.most = whole(VOICES);
        self.engine.most_per_pad = whole(VOICES_PER_PAD);
        self.engine.stealing = match self.p.choice(STEAL) {
            1 => Stealing::Quietest,
            2 => Stealing::IgnoreNew,
            _ => Stealing::Oldest,
        };
    }

    /// Has the reverb a pad is to have worked out, when that is another one than before.
    fn ask_reverb(&mut self, pad: usize) {
        let kind = self.p.choice(pad * params::PER_PAD + REVERB);
        let response = self.responses.get(pad).cloned().flatten().filter(|_| kind == CUSTOM);
        let wanted = Wanted { kind, response };
        let (Some(asked), Some(turn)) = (self.asked.get_mut(pad), self.turns.get_mut(pad)) else { return };
        if asked.same(&wanted) {
            return;
        }
        let sr = f64::from(self.sr);
        *turn = turn.wrapping_add(1);
        if kind == 0 {
            *asked = wanted;
            self.engine.set_reverb(pad, None, &mut self.worker);
            return;
        }
        match &self.worker {
            Some(w) => {
                if w.jobs.try_send(Job::Reverb { pad, turn: *turn, wanted: wanted.clone(), sr }).is_ok() {
                    *asked = wanted;
                } else {
                    self.late = true;
                }
            }
            None => {
                self.engine.set_reverb(pad, wanted.make(sr), &mut self.worker);
                *asked = wanted;
            }
        }
    }

    /// Has every reverb worked out again.
    fn ask_all(&mut self) {
        for pad in 0..PADS {
            if let Some(a) = self.asked.get_mut(pad) {
                *a = Wanted { kind: 0, response: None };
            }
            self.ask_reverb(pad);
        }
    }

    /// Takes the reverbs that are ready.
    fn take_reverbs(&mut self) {
        while let Some(done) = self.worker.as_ref().and_then(|w| w.done.try_recv().ok()) {
            if self.turns.get(done.pad) == Some(&done.turn) {
                self.engine.set_reverb(done.pad, done.reverb, &mut self.worker);
            } else if let Some(r) = done.reverb {
                self.worker.discard(Garbage::Reverb(r));
            }
        }
        if std::mem::take(&mut self.late) {
            (0..PADS).for_each(|pad| self.ask_reverb(pad));
        }
    }

    /// The hits of this block, in order. A pad that learns takes a note for itself.
    fn hits(&mut self, frames: usize, out: &mut [Hit; MAX_EVENTS]) -> usize {
        let mut events = [Event { offset: 0, kind: EventKind::AllOff }; MAX_EVENTS];
        let count = self.events.take(frames, &mut events);
        let mut n = 0;
        for e in events.iter().take(count) {
            let hit = match e.kind {
                EventKind::On(note, velocity) if velocity > 0 => {
                    if self.live.learns(note) {
                        continue;
                    }
                    Hit { offset: e.offset, note: i32::from(note), velocity: Some(f32::from(velocity.min(127)) / 127.0) }
                }
                EventKind::On(note, _) | EventKind::Off(note) => Hit { offset: e.offset, note: i32::from(note), velocity: None },
                EventKind::AllOff => {
                    self.engine.silence();
                    continue;
                }
                EventKind::Sustain(_) | EventKind::Bend(_) | EventKind::ResetControllers => continue,
            };
            if let Some(o) = out.get_mut(n) {
                *o = hit;
                n += 1;
            }
        }
        n
    }
}

impl Plugin for DaftMug {
    fn info(&self) -> &'static PluginInfo {
        &INFO
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(index) = index_of(id) else { return false };
        self.p.set_at(index, value);
        self.update(index);
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        index_of(id).map(|i| self.p.v(i))
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
        if offline && self.worker.is_some() {
            // A render does not go on without the reverbs: from here on they are made on the spot.
            self.worker = None;
            self.ask_all();
        }
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let sr = sane_sr(sample_rate);
        let changed = sr != self.sr;
        self.sr = sr;
        self.ch = sane_channels(channels);
        if self.worker.is_none() && !self.offline {
            self.worker = Worker::start();
            self.live.register();
        }
        self.limiter.prepare(f64::from(sr));
        self.engine.prepare(f64::from(sr), max_block, &mut self.worker);
        if changed {
            self.ask_all();
        }
        self.reset();
    }

    fn reset(&mut self) {
        self.engine.reset(&mut self.worker);
        self.limiter.reset();
        self.events.clear();
        self.master = master_gain(self.p.v(MASTER));
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        for b in io.iter_mut().take(ch) {
            b.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        self.take_reverbs();
        for (pad, p) in self.pads.iter().enumerate() {
            self.engine.set_params(pad, self.live.heard(pad, *p));
        }
        let mut hits = [Hit { offset: 0, note: 0, velocity: None }; MAX_EVENTS];
        let count = self.hits(frames, &mut hits);
        let [l, r, ..] = io else { return };
        let (Some(l), Some(r)) = (l.get_mut(..frames), r.get_mut(..frames)) else { return };
        self.engine.process([&mut *l, &mut *r], &hits[..count], &self.live, &mut self.worker);
        let target = master_gain(self.p.v(MASTER));
        let step = (target - self.master) / frames.max(1) as f32;
        let mut gain = self.master;
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            *l *= gain;
            *r *= gain;
            gain += step;
        }
        self.master = target;
        let ceiling = self.p.on(LIMITER).then(|| db_to_gain(self.p.v(CEILING)));
        let least = self.limiter.process(l, r, ceiling);
        self.live.show_output([l, r], f64::from(self.sr), least);
    }

    fn latency(&self) -> usize {
        self.limiter.latency()
    }

    fn tail_samples(&self) -> usize {
        (self.engine.tail() + self.limiter.latency() as f64).min(1.0e9) as usize
    }

    fn gain_reduction_db(&self) -> f32 {
        20.0 * self.live.limiter_gain().max(1.0e-6).log10()
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.events.push(offset, EventKind::On(note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.events.push(offset, EventKind::Off(note));
    }

    fn all_notes_off(&mut self) {
        self.events.push(0, EventKind::AllOff);
    }

    fn set_track(&mut self, track: u64) {
        self.live.set_track(track);
    }

    fn set_pad(&mut self, pad: usize, sample: Option<Arc<dyn SampleSource>>) -> bool {
        self.engine.set_sample(pad, sample, &mut self.worker);
        pad < PADS
    }

    fn set_pad_response(&mut self, pad: usize, response: Option<Arc<dyn SampleSource>>) -> bool {
        let Some(slot) = self.responses.get_mut(pad) else { return false };
        if let Some(old) = std::mem::replace(slot, response) {
            self.worker.discard(Garbage::Sample(old));
        }
        self.ask_reverb(pad);
        true
    }
}

/// The volume at the output, nothing at its lowest.
fn master_gain(db: f32) -> f32 {
    if db <= -60.0 { 0.0 } else { db_to_gain(db) }
}

/// A band of a pad's equalizer as `value` has its parameters.
pub fn band_of(pad: usize, band: usize, value: impl Fn(&'static ParamInfo) -> f32) -> EqBand {
    let at = params::EQ + band.min(BANDS - 1) * params::PER_BAND;
    let v = |k: usize| pad_params(pad).get(at + k).map_or(0.0, &value);
    params::read_band(&v, 0)
}

#[cfg(test)]
mod tests;
