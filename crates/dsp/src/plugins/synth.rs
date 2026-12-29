//! Subtractive Synth: 16-voice polyphonic, two PolyBLEP oscillators (or white/pink noise), resonant state-variable
//! low-pass (TPT form) with its own ADSR, amp ADSR, optional glide.

use crate::osc::{Osc, Waveform};
use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Smoother, frames_in, ms_to_samples, note_hz, sane_channels, sane_sr, sort_events};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

pub(crate) const MAX_EVENTS: usize = 512;
/// Time constant for a retriggered voice's change of velocity.
const VELOCITY_GLIDE_MS: f32 = 3.0;

#[derive(Debug, Clone, Copy)]
pub(crate) enum EventKind {
    On(u8, u8),
    Off(u8),
    AllOff,
    Sustain(bool),
    /// Pitch bend as a frequency ratio.
    Bend(f32),
    ResetControllers,
}

/// Pitch bend range, semitones each way.
const BEND_RANGE: f32 = 2.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Event {
    pub(crate) offset: usize,
    pub(crate) kind: EventKind,
}

/// Fixed-capacity event queue (never reallocates on the audio thread).
#[derive(Debug)]
pub(crate) struct EventQueue {
    ev: Vec<Event>,
}

impl EventQueue {
    pub(crate) fn new() -> Self {
        Self { ev: Vec::with_capacity(MAX_EVENTS) }
    }

    /// Queue an event for the next block. A full queue drops it, unless it ends notes (a note
    /// off, all notes off, the sustain pedal going up): a release takes the place of the last
    /// queued event that is not one, because a dropped release leaves a voice on for good while
    /// a dropped note-on or controller is only missed. Should the queue hold nothing but
    /// releases, the last one becomes All Notes Off, which covers the new one too.
    pub(crate) fn push(&mut self, offset: usize, kind: EventKind) {
        if self.ev.len() < MAX_EVENTS {
            self.ev.push(Event { offset, kind });
            return;
        }
        let releases = |k: &EventKind| matches!(k, EventKind::Off(_) | EventKind::AllOff | EventKind::Sustain(false));
        if !releases(&kind) {
            log::warn!("instrument event queue full; dropping event");
            return;
        }
        match self.ev.iter_mut().rev().find(|e| !releases(&e.kind)) {
            Some(e) => *e = Event { offset, kind },
            None => {
                if let Some(last) = self.ev.last_mut() {
                    last.kind = EventKind::AllOff;
                }
            }
        }
    }

    /// Moves the events of the next `frames` samples to `out`, in time order, and returns how many
    /// there are. Later ones wait for the next call, counted from its start. An empty block takes
    /// them all: they act at once.
    pub(crate) fn take(&mut self, frames: usize, out: &mut [Event; MAX_EVENTS]) -> usize {
        sort_events(&mut self.ev, |e| e.offset);
        let due = if frames == 0 { self.ev.len() } else { self.ev.partition_point(|e| e.offset < frames) };
        for (d, s) in out.iter_mut().zip(self.ev.drain(..due)) {
            *d = s;
        }
        for e in &mut self.ev {
            e.offset = e.offset.saturating_sub(frames);
        }
        due.min(MAX_EVENTS)
    }

    pub(crate) fn clear(&mut self) {
        self.ev.clear();
    }
}

/// Append new waves at the end: saved sessions store the index.
const WAVES: &[&str] = &["Saw", "Square", "Sine", "Triangle", "White Noise", "Pink Noise"];

fn wave(i: usize) -> Waveform {
    match i {
        1 => Waveform::Square,
        2 => Waveform::Sine,
        3 => Waveform::Triangle,
        4 => Waveform::WhiteNoise,
        5 => Waveform::PinkNoise,
        _ => Waveform::Saw,
    }
}

static SYNTH_PARAMS: [ParamInfo; 20] = [
    choice("osc1_wave", "Osc 1", WAVES, 0),
    choice("osc2_wave", "Osc 2", WAVES, 0),
    lin("osc2_semitones", "Osc 2 Pitch", -24.0, 24.0, 0.0, Unit::Semitones),
    lin("osc2_detune", "Osc 2 Detune", -100.0, 100.0, 7.0, Unit::Cents),
    lin("osc_mix", "Osc Mix", 0.0, 100.0, 50.0, Unit::Percent),
    log("cutoff", "Cutoff", 20.0, 20000.0, 2000.0, Unit::Hz),
    lin("resonance", "Resonance", 0.0, 100.0, 20.0, Unit::Percent),
    lin("filter_env_amount", "Filter Env", -100.0, 100.0, 30.0, Unit::Percent),
    log("amp_attack", "Amp Attack", 0.5, 5000.0, 5.0, Unit::Ms),
    log("amp_decay", "Amp Decay", 1.0, 5000.0, 200.0, Unit::Ms),
    lin("amp_sustain", "Amp Sustain", 0.0, 100.0, 70.0, Unit::Percent),
    log("amp_release", "Amp Release", 1.0, 10000.0, 300.0, Unit::Ms),
    log("filter_attack", "Filter Attack", 0.5, 5000.0, 5.0, Unit::Ms),
    log("filter_decay", "Filter Decay", 1.0, 5000.0, 300.0, Unit::Ms),
    lin("filter_sustain", "Filter Sustain", 0.0, 100.0, 30.0, Unit::Percent),
    log("filter_release", "Filter Release", 1.0, 10000.0, 300.0, Unit::Ms),
    lin("glide", "Glide", 0.0, 1000.0, 0.0, Unit::Ms),
    lin("velocity", "Velocity Sens", 0.0, 100.0, 70.0, Unit::Percent),
    lin("level", "Level", -48.0, 6.0, -6.0, Unit::Db),
    lin("body", "Body Resonance", 0.0, 100.0, 0.0, Unit::Percent),
];

/// Acoustic body resonances a plucked note can couple to (Hz): the air
/// resonance near 100 Hz and the top plate's first mode near 200 Hz.
const BODY_MODES: [f32; 2] = [100.0, 200.0];
/// How far from a body mode a note still couples, as a Gaussian width in
/// octaves (about two semitones).
const BODY_WIDTH_OCT: f32 = 1.0 / 6.0;
/// The coupled first stage fades with this time constant (ms) and ramps in
/// over BODY_ONSET_MS, so it never steps the level.
const BODY_DECAY_MS: f32 = 120.0;
const BODY_ONSET_MS: f32 = 2.0;

/// How strongly a note at `freq` couples to the body (0-1).
fn body_coupling(freq: f32) -> f32 {
    BODY_MODES
        .iter()
        .map(|mode| {
            let oct = (freq / mode).log2() / BODY_WIDTH_OCT;
            (-0.5 * oct * oct).exp()
        })
        .fold(0.0, f32::max)
}

pub static SYNTH_INFO: PluginInfo = PluginInfo {
    id: "subtractive_synth",
    name: "Subtractive Synth",
    short_name: "SubSynth",
    category: Category::Instrument,
    params: &SYNTH_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

const VOICES: usize = 16;
const SILENT: f32 = 1.0e-5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Stage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// Linear-attack, exponential decay/release ADSR. Times are "to -60 dB" for decay/release.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Adsr {
    pub(crate) stage: Stage,
    pub(crate) level: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AdsrRates {
    attack: f32,
    decay: f32,
    sustain: f32,
    release: f32,
}

impl AdsrRates {
    pub(crate) fn new(a_ms: f32, d_ms: f32, s: f32, r_ms: f32, sr: f32) -> Self {
        let exp60 = |ms: f32| (0.001f32.ln() / ms_to_samples(ms, sr).max(1.0)).exp();
        Self { attack: 1.0 / ms_to_samples(a_ms, sr).max(1.0), decay: exp60(d_ms), sustain: s.clamp(0.0, 1.0), release: exp60(r_ms) }
    }
}

impl Adsr {
    pub(crate) const fn new() -> Self {
        Self { stage: Stage::Idle, level: 0.0 }
    }

    pub(crate) fn gate_on(&mut self) {
        self.stage = Stage::Attack;
    }

    pub(crate) fn gate_off(&mut self) {
        if self.stage != Stage::Idle {
            self.stage = Stage::Release;
        }
    }

    #[inline]
    pub(crate) fn next(&mut self, r: &AdsrRates) -> f32 {
        match self.stage {
            Stage::Idle => self.level = 0.0,
            Stage::Attack => {
                self.level += r.attack;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level = r.sustain + (self.level - r.sustain) * r.decay;
                if (self.level - r.sustain).abs() < 1e-4 {
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => self.level = r.sustain,
            Stage::Release => {
                self.level *= r.release;
                if self.level < SILENT {
                    self.level = 0.0;
                    self.stage = Stage::Idle;
                }
            }
        }
        self.level
    }
}

/// Topology-preserving-transform state-variable low-pass.
#[derive(Debug, Clone, Copy, Default)]
struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// What [`Self::step`] needs for the filter gain `g` and the damping `k`.
    #[inline]
    fn coefs(g: f32, k: f32) -> [f32; 3] {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        [a1, a2, g * a2]
    }

    #[inline]
    fn step(&mut self, x: f32, [a1, a2, a3]: [f32; 3]) -> f32 {
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + a2 * v3;
        let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = crate::util::flush(2.0 * v1 - self.ic1);
        self.ic2 = crate::util::flush(2.0 * v2 - self.ic2);
        if v2.is_finite() {
            v2
        } else {
            *self = Svf::default();
            0.0
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Voice {
    note: u8,
    vel: f32,
    /// Where `vel` is heading: a retriggered, still-sounding voice glides to
    /// its new velocity instead of jumping, which would click.
    vel_target: f32,
    /// Extra gain from body coupling: a fast first stage of a two-stage
    /// decay on notes near a body resonance. `body_target` decays, `body`
    /// follows it smoothly.
    body: f32,
    body_target: f32,
    freq: f32,
    target: f32,
    osc1: Osc,
    osc2: Osc,
    amp: Adsr,
    filt: Adsr,
    svf: Svf,
    age: u64,
    held: bool,
    /// Released while the sustain pedal was down.
    sustained: bool,
}

impl Voice {
    fn new(seed: u32) -> Self {
        Self {
            note: 0,
            vel: 0.0,
            vel_target: 0.0,
            body: 0.0,
            body_target: 0.0,
            freq: 440.0,
            target: 440.0,
            osc1: Osc::new(seed),
            osc2: Osc::new(seed.wrapping_mul(7919)),
            amp: Adsr::new(),
            filt: Adsr::new(),
            svf: Svf::default(),
            age: 0,
            held: false,
            sustained: false,
        }
    }

    fn active(&self) -> bool {
        self.amp.stage != Stage::Idle
    }

    /// Adds the voice to `out` until it falls silent. One step at a time over the run, not one frame at a time
    /// through every step, so each step is a small loop.
    fn render(&mut self, tone: &Tone, amp_rates: &AdsrRates, filt_rates: &AdsrRates, cutoff: &[f32; RUN], out: &mut [f32]) {
        // The voice stops with its envelope, so that sets how far the other steps go.
        let mut amp = [0.0f32; RUN];
        let mut len = 0;
        if self.amp.stage == Stage::Sustain {
            // Until the note is let go, which is between runs.
            amp.fill(self.amp.next(amp_rates));
            len = out.len().min(RUN);
        } else {
            for (a, _) in amp.iter_mut().zip(out.iter()) {
                if !self.active() {
                    break;
                }
                *a = self.amp.next(amp_rates);
                len += 1;
            }
        }
        let mut freq = [self.target; RUN];
        if tone.glide_coef > 0.0 {
            glide(&mut self.freq, self.target, tone.glide_coef, freq.get_mut(..len).unwrap_or_default());
        } else {
            self.freq = self.target;
        }
        let inc1 = freq.map(|f| f * tone.bend / tone.sr);
        let inc2 = freq.map(|f| f * tone.bend * tone.ratio2 / tone.sr);
        let (mut raw, mut second) = ([0.0f32; RUN], [0.0f32; RUN]);
        self.osc1.fill(tone.wave1, inc1.get(..len).unwrap_or(&[]), &mut raw);
        self.osc2.fill(tone.wave2, inc2.get(..len).unwrap_or(&[]), &mut second);
        for (x, s2) in raw.iter_mut().zip(&second) {
            *x = *x * (1.0 - tone.mix) + s2 * tone.mix;
        }
        let mut g = [0.0f32; RUN];
        let nyq = tone.sr * 0.45;
        let mut last = None;
        for (g, cutoff) in g.iter_mut().zip(cutoff).take(len) {
            let at = (*cutoff, self.filt.next(filt_rates));
            // A held note's filter stands still, and the exponential and the tangent cost more than the rest of the voice.
            *g = match last {
                Some((before, g)) if before == at => g,
                _ => {
                    let fc = (cutoff * 2f32.powf(tone.env_oct * at.1)).clamp(20.0, nyq);
                    (std::f32::consts::PI * fc / tone.sr).tan()
                }
            };
            last = Some((at, *g));
        }
        let mut vel = [self.vel_target; RUN];
        if self.vel != self.vel_target {
            glide(&mut self.vel, self.vel_target, tone.vel_coef, vel.get_mut(..len).unwrap_or_default());
        }
        let mut body = [0.0f32; RUN];
        if self.body != 0.0 || self.body_target != 0.0 {
            let mut bt = self.body_target;
            let mut b = self.body;
            for o in body.iter_mut().take(len) {
                // Flushed so a held note never lingers in denormal arithmetic.
                bt = crate::util::flush(bt * tone.body_decay);
                b = crate::util::flush(bt + (b - bt) * tone.body_onset);
                *o = b;
            }
            self.body_target = bt;
            self.body = b;
        }
        let coefs = g.map(|g| Svf::coefs(g, tone.k));
        let mut svf = self.svf;
        for (x, c) in raw.iter_mut().zip(coefs).take(len) {
            *x = svf.step(*x, c);
        }
        self.svf = svf;
        for ((((y, x), a), vel), body) in out.iter_mut().zip(&raw).zip(&amp).zip(&vel).zip(&body).take(len) {
            *y += x * a * vel * (1.0 + body);
        }
    }
}

/// Fills `out` with the way from `cur` towards `target`, one step per sample.
fn glide(cur: &mut f32, target: f32, coef: f32, out: &mut [f32]) {
    let mut at = *cur;
    for o in out {
        at = target + (at - target) * coef;
        *o = at;
    }
    *cur = at;
}

/// Frames a voice renders at a time.
const RUN: usize = 64;

/// What every voice shares while it renders a run.
struct Tone {
    wave1: Waveform,
    wave2: Waveform,
    /// Oscillator 2's frequency over oscillator 1's.
    ratio2: f32,
    mix: f32,
    /// The filter's damping.
    k: f32,
    /// How many octaves the filter envelope opens the filter.
    env_oct: f32,
    bend: f32,
    glide_coef: f32,
    vel_coef: f32,
    body_decay: f32,
    body_onset: f32,
    sr: f32,
}

/// Polyphonic subtractive synthesizer.
pub struct SubtractiveSynth {
    p: Params,
    sr: f32,
    ch: usize,
    voices: [Voice; VOICES],
    events: EventQueue,
    amp_rates: AdsrRates,
    filt_rates: AdsrRates,
    glide_coef: f32,
    /// Per-sample coefficient for a velocity change on a sounding voice.
    vel_coef: f32,
    body_decay: f32,
    body_onset: f32,
    last_freq: Option<f32>,
    counter: u64,
    level: Smoother,
    cutoff: Smoother,
    sustain: bool,
    bend: f32,
}

impl Default for SubtractiveSynth {
    fn default() -> Self {
        Self::new()
    }
}

impl SubtractiveSynth {
    pub fn new() -> Self {
        let mut voices = [Voice::new(1); VOICES];
        for (i, v) in voices.iter_mut().enumerate() {
            *v = Voice::new(0x1000 + i as u32 * 31);
        }
        let mut s = Self {
            p: Params::new(&SYNTH_PARAMS),
            sr: 48_000.0,
            ch: 0,
            voices,
            events: EventQueue::new(),
            amp_rates: AdsrRates::default(),
            filt_rates: AdsrRates::default(),
            glide_coef: 0.0,
            vel_coef: 0.0,
            body_decay: 0.0,
            body_onset: 0.0,
            last_freq: None,
            counter: 0,
            level: Smoother::new(0.5),
            cutoff: Smoother::new(2000.0),
            sustain: false,
            bend: 1.0,
        };
        s.update();
        s
    }

    fn update(&mut self) {
        let sr = self.sr;
        let v = |i| self.p.v(i);
        self.amp_rates = AdsrRates::new(v(8), v(9), v(10) / 100.0, v(11), sr);
        self.filt_rates = AdsrRates::new(v(12), v(13), v(14) / 100.0, v(15), sr);
        let glide = v(16);
        self.glide_coef = if glide < 0.5 { 0.0 } else { crate::util::time_coef(glide / 3.0, sr) };
        self.vel_coef = crate::util::time_coef(VELOCITY_GLIDE_MS, sr);
        self.level.set(db_to_gain(v(18)));
        self.body_decay = crate::util::time_coef(BODY_DECAY_MS, sr);
        self.body_onset = crate::util::time_coef(BODY_ONSET_MS, sr);
        self.cutoff.set(v(5));
    }

    fn start_note(&mut self, note: u8, vel: u8) {
        if vel == 0 {
            self.stop_note(note);
            return;
        }
        self.counter += 1;
        let freq = note_hz(f32::from(note.min(127)));
        // Reuse a voice already playing this note, else a free one, else steal.
        let idx = self
            .voices
            .iter()
            .position(|v| v.active() && v.note == note)
            .or_else(|| self.voices.iter().position(|v| !v.active()))
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        let ka = (a.held, a.amp.level);
                        let kb = (b.held, b.amp.level);
                        ka.partial_cmp(&kb).unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);
        let sens = self.p.v(17) / 100.0;
        let glide = self.glide_coef > 0.0;
        let start = if glide { self.last_freq.unwrap_or(freq) } else { freq };
        let counter = self.counter;
        if let Some(v) = self.voices.get_mut(idx) {
            let was_active = v.active();
            v.note = note;
            v.vel_target = (1.0 - sens) + sens * f32::from(vel.min(127)) / 127.0;
            // A fresh voice starts at its velocity; a sounding one glides there.
            if !was_active {
                v.vel = v.vel_target;
            }
            // Each strike couples to the body anew (up to +6 dB at first).
            v.body_target = self.p.v(19) / 100.0 * body_coupling(freq);
            v.target = freq;
            v.freq = if was_active && glide { v.freq } else { start };
            if !was_active {
                v.osc1.reset();
                v.osc2.phase = 0.37;
                v.svf = Svf::default();
                // A short previous note can idle before its body gain decays;
                // that residual must not leak into the fresh strike.
                v.body = 0.0;
            }
            v.amp.gate_on();
            v.filt.gate_on();
            v.age = counter;
            v.held = true;
            v.sustained = false;
        }
        self.last_freq = Some(freq);
    }

    fn stop_note(&mut self, note: u8) {
        let sustain = self.sustain;
        for v in self.voices.iter_mut().filter(|v| v.held && v.note == note) {
            v.held = false;
            if sustain {
                v.sustained = true;
            } else {
                v.amp.gate_off();
                v.filt.gate_off();
            }
        }
    }

    fn set_sustain(&mut self, on: bool) {
        self.sustain = on;
        if !on {
            for v in self.voices.iter_mut().filter(|v| v.sustained) {
                v.sustained = false;
                v.amp.gate_off();
                v.filt.gate_off();
            }
        }
    }

    fn apply(&mut self, kind: EventKind) {
        match kind {
            EventKind::On(n, v) => self.start_note(n, v),
            EventKind::Off(n) => self.stop_note(n),
            EventKind::AllOff => {
                for v in &mut self.voices {
                    v.held = false;
                    v.sustained = false;
                    v.amp.gate_off();
                    v.filt.gate_off();
                }
            }
            EventKind::Sustain(on) => self.set_sustain(on),
            EventKind::Bend(ratio) => self.bend = ratio,
            EventKind::ResetControllers => {
                self.set_sustain(false);
                self.bend = 1.0;
            }
        }
    }

    /// Renders `out`, at most [`RUN`] frames with no event among them, before the output level.
    fn render_run(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        let mut cutoff = [0.0f32; RUN];
        for (c, _) in cutoff.iter_mut().zip(out.iter()) {
            *c = self.cutoff.next();
        }
        if !self.voices.iter().any(Voice::active) {
            return;
        }
        let tone = Tone {
            wave1: wave(self.p.choice(0)),
            wave2: wave(self.p.choice(1)),
            ratio2: 2f32.powf((self.p.v(2) + self.p.v(3) / 100.0) / 12.0),
            mix: self.p.v(4) / 100.0,
            k: 2.0 - 1.95 * (self.p.v(6) / 100.0),
            env_oct: self.p.v(7) / 100.0 * 6.0,
            bend: self.bend,
            glide_coef: self.glide_coef,
            vel_coef: self.vel_coef,
            body_decay: self.body_decay,
            body_onset: self.body_onset,
            sr: self.sr,
        };
        for v in self.voices.iter_mut().filter(|v| v.active()) {
            v.render(&tone, &self.amp_rates, &self.filt_rates, &cutoff, out);
        }
        out.iter_mut().for_each(|y| *y *= 0.3);
    }
}

impl Plugin for SubtractiveSynth {
    param_plumbing!(SYNTH_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.level.set_time(20.0, self.sr);
        self.cutoff.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        for (i, v) in self.voices.iter_mut().enumerate() {
            *v = Voice::new(0x1000 + i as u32 * 31);
        }
        self.events.clear();
        self.last_freq = None;
        self.level.snap();
        self.cutoff.snap();
        self.sustain = false;
        self.bend = 1.0;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut evs = [Event { offset: 0, kind: EventKind::AllOff }; MAX_EVENTS];
        let count = self.events.take(frames, &mut evs);
        let mut next = 0;
        let mut n = 0;
        while n < frames {
            while let Some(e) = evs.get(next).filter(|_| next < count) {
                if e.offset > n {
                    break;
                }
                let kind = e.kind;
                self.apply(kind);
                next += 1;
            }
            let until = evs.get(next).filter(|_| next < count).map_or(frames, |e| e.offset.min(frames));
            let mut run = [0.0f32; RUN];
            let len = until.saturating_sub(n).clamp(1, RUN);
            let Some(run) = run.get_mut(..len) else { break };
            self.render_run(run);
            for y in run.iter_mut() {
                *y *= self.level.next();
            }
            for b in io.iter_mut().take(ch) {
                if let Some(b) = b.get_mut(n..n + len) {
                    b.copy_from_slice(run);
                }
            }
            n += len;
        }
        // Events for an empty block take effect immediately.
        for e in evs.iter().take(count).skip(next) {
            self.apply(e.kind);
        }
    }

    fn tail_samples(&self) -> usize {
        ms_to_samples(self.p.v(11), self.sr) as usize
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.events.push(offset, EventKind::On(note, velocity));
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.events.push(offset, EventKind::Off(note));
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let [status, d1, d2] = msg;
        let kind = match (status & 0xF0, d1) {
            (0xB0, 64) => EventKind::Sustain(d2 >= 64),
            (0xB0, 120 | 123) => EventKind::AllOff,
            (0xB0, 121) => EventKind::ResetControllers,
            (0xE0, _) => {
                let v = (i32::from(d2 & 0x7F) << 7 | i32::from(d1 & 0x7F)) - 8192;
                EventKind::Bend(2f32.powf(v as f32 / 8192.0 * BEND_RANGE / 12.0))
            }
            _ => return,
        };
        self.events.push(offset, kind);
    }

    fn all_notes_off(&mut self) {
        self.events.push(0, EventKind::AllOff);
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn a_full_event_queue_still_takes_releases() {
        let mut q = EventQueue::new();
        for _ in 0..MAX_EVENTS {
            q.push(7, EventKind::Bend(1.0));
        }
        // Not a release: dropped. Releases: each takes the place of a queued bend.
        q.push(9, EventKind::On(60, 100));
        q.push(11, EventKind::Off(60));
        q.push(12, EventKind::Sustain(false));
        q.push(13, EventKind::AllOff);
        assert_eq!(q.ev.len(), MAX_EVENTS, "never grows on the audio thread");
        assert!(!q.ev.iter().any(|e| matches!(e.kind, EventKind::On(..))));
        let kept: Vec<usize> = q.ev.iter().filter(|e| !matches!(e.kind, EventKind::Bend(_))).map(|e| e.offset).collect();
        assert_eq!(kept.len(), 3);
        assert!([11, 12, 13].iter().all(|o| kept.contains(o)), "{kept:?}");
        // Nothing but releases queued: the new one is covered by an All Notes Off.
        let mut q = EventQueue::new();
        for n in 0..MAX_EVENTS {
            q.push(0, EventKind::Off((n % 100) as u8));
        }
        q.push(0, EventKind::Off(120));
        assert!(matches!(q.ev.last().map(|e| e.kind), Some(EventKind::AllOff)));
    }

    #[test]
    fn a_note_off_behind_a_flood_of_controllers_still_ends_the_note() {
        let mut synth = crate::create("subtractive_synth").unwrap();
        synth.prepare(48_000.0, 512, 2);
        let mut io = vec![vec![0.0f32; 512]; 2];
        synth.note_on(0, 60, 100);
        synth.process(&mut io, 512);
        assert!(io[0].iter().any(|x| x.abs() > 0.01));
        for _ in 0..MAX_EVENTS + 100 {
            synth.midi(0, [0xE0, 0, 64]);
        }
        synth.note_off(0, 60);
        for _ in 0..200 {
            io.iter_mut().for_each(|c| c.fill(0.0));
            synth.process(&mut io, 512);
        }
        assert!(io[0].iter().all(|x| x.abs() < 1e-4), "the voice was left on");
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;
    use crate::util::Rng;

    /// One frame as first written: every voice, every step.
    fn frame(synth: &mut SubtractiveSynth) -> f32 {
        let sr = synth.sr;
        let w1 = wave(synth.p.choice(0));
        let w2 = wave(synth.p.choice(1));
        let ratio2 = 2f32.powf((synth.p.v(2) + synth.p.v(3) / 100.0) / 12.0);
        let mix = synth.p.v(4) / 100.0;
        let k = 2.0 - 1.95 * (synth.p.v(6) / 100.0);
        let env_oct = synth.p.v(7) / 100.0 * 6.0;
        let cutoff = synth.cutoff.next();
        let nyq = sr * 0.45;
        let bend = synth.bend;
        let mut out = 0.0;
        for v in &mut synth.voices {
            if !v.active() {
                continue;
            }
            if synth.glide_coef > 0.0 {
                v.freq = v.target + (v.freq - v.target) * synth.glide_coef;
            } else {
                v.freq = v.target;
            }
            v.vel = v.vel_target + (v.vel - v.vel_target) * synth.vel_coef;
            v.body_target = crate::util::flush(v.body_target * synth.body_decay);
            v.body = crate::util::flush(v.body_target + (v.body - v.body_target) * synth.body_onset);
            let a = v.amp.next(&synth.amp_rates);
            let fe = v.filt.next(&synth.filt_rates);
            let s1 = v.osc1.next(w1, v.freq * bend / sr);
            let s2 = v.osc2.next(w2, v.freq * bend * ratio2 / sr);
            let raw = s1 * (1.0 - mix) + s2 * mix;
            let fc = (cutoff * 2f32.powf(env_oct * fe)).clamp(20.0, nyq);
            let g = (std::f32::consts::PI * fc / sr).tan();
            let y = v.svf.step(raw, Svf::coefs(g, k));
            out += y * a * v.vel * (1.0 + v.body);
        }
        out * 0.3
    }

    fn frame_by_frame(synth: &mut SubtractiveSynth, io: &mut [Vec<f32>], frames: usize) {
        let ch = synth.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut evs = [Event { offset: 0, kind: EventKind::AllOff }; MAX_EVENTS];
        let count = synth.events.take(frames, &mut evs);
        let mut next = 0;
        for n in 0..frames {
            while let Some(e) = evs.get(next).filter(|_| next < count) {
                if e.offset > n {
                    break;
                }
                let kind = e.kind;
                synth.apply(kind);
                next += 1;
            }
            let y = frame(synth) * synth.level.next();
            for b in io.iter_mut().take(ch) {
                if let Some(x) = b.get_mut(n) {
                    *x = y;
                }
            }
        }
        // Events for an empty block take effect immediately.
        for e in evs.iter().take(count).skip(next) {
            synth.apply(e.kind);
        }
    }

    #[test]
    fn rendering_in_runs_does_not_change_a_sample() {
        let mut rng = Rng::new(11);
        let mut any = move |below: usize| rng.next_u32() as usize % below;
        let (mut a, mut b) = (SubtractiveSynth::new(), SubtractiveSynth::new());
        for s in [&mut a, &mut b] {
            s.prepare(48_000.0, 512, 2);
            // Off by default, and the draw below may never turn it on.
            s.set_param("body", 100.0);
        }
        let mut loud = 0;
        for block in 0..4000 {
            let frames = [1, 16, 63, 64, 65, 256, 300, 512][any(8)];
            for _ in 0..any(4) {
                // Some past the end of the block.
                let (at, note) = (any(frames + 4), 36 + any(40) as u8);
                match any(8) {
                    0..=2 => [&mut a, &mut b].map(|s| s.note_on(at, note, 100)),
                    3 | 4 => [&mut a, &mut b].map(|s| s.note_off(at, note)),
                    5 => [&mut a, &mut b].map(|s| s.midi(at, [0xE0, 0, note])),
                    6 => [&mut a, &mut b].map(|s| s.midi(at, [0xB0, 64, note * 2])),
                    _ => [&mut a, &mut b].map(|s| s.midi(at, [0xB0, 123, 0])),
                };
            }
            if any(20) == 0 {
                let p = &SYNTH_PARAMS[any(SYNTH_PARAMS.len())];
                // The lower part of the range: envelopes there are short enough to end.
                let to =
                    if any(2) == 0 { p.default } else { p.min + (p.max - p.min) * any(100) as f32 / if p.unit == Unit::Ms { 1000.0 } else { 100.0 } };
                a.set_param(p.id, to);
                b.set_param(p.id, to);
            }
            let (mut x, mut y) = (vec![vec![0.0f32; frames]; 2], vec![vec![0.0f32; frames]; 2]);
            a.process(&mut x, frames);
            frame_by_frame(&mut b, &mut y, frames);
            assert_eq!(x, y, "block {block}");
            loud += usize::from(x[0].iter().any(|x| x.abs() > 0.01));
        }
        assert!(loud > 1000, "hardly a sound to compare: {loud} blocks");
    }
}
