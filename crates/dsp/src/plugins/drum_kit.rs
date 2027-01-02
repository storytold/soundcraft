//! Drum Kit: 16 pads, each a synthesized drum voice with its own envelopes, filter, choke group,
//! level and pan.
//!
//! Author @s0lidr0ck. Ported, with changes, from the drum machine they offered from their own
//! repository (s0lidr0ck/FreeDAWm at 63d967bd), under MIT OR Apache-2.0. This first part is the
//! synthesized instrument only: no samples, no effects and no extra outputs.
//!
//! * **Notes.** Each pad plays on its General MIDI drum note (`NOTES`); a few neighbouring notes
//!   play the same pad (`ALIASES`). Hits are one-shot: note-off does nothing.
//! * **Voices** (kick, snare, clap, tom, closed and open hat, cymbal, rim, cowbell, shaker), shaped
//!   by Tone and Snappy.
//! * **Shaping** per hit: amp envelope (attack, hold, decay), velocity sensitivity, a pitch
//!   envelope, and a low-, high- or band-pass filter with its own envelope.
//! * **Choke.** A hit fades the other pads of its choke group within a few milliseconds (the
//!   closed hat cuts the open one).
//! * **Output.** Each pad's level and equal-power pan into one stereo output.
//!
//! Pad settings are read when a pad is hit, so a change applies from the next hit; the kit's
//! Level applies at once. Each hit's noise comes from a seeded generator that `reset` rewinds, so
//! renders repeat.
//!
//! Audio thread: no allocation, no locks, no panics. 64 voices, stolen oldest-first.

use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_4, TAU};

use super::synth::{Event, EventKind, EventQueue, MAX_EVENTS};
use crate::biquad::{Biquad, FilterType};
use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Rng, Smoother, flush, frames_in, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

/// Pads in the kit.
const PADS: usize = 16;
/// The note of each pad, `p1` to `p16`.
const NOTES: [u8; PADS] = [36, 37, 38, 39, 42, 44, 46, 41, 47, 50, 49, 51, 54, 56, 70, 75];
/// Further notes and the pad note each one plays.
const ALIASES: [(u8, u8); 7] = [(35, 36), (40, 38), (43, 41), (45, 47), (48, 47), (57, 49), (59, 51)];
const VOICES: usize = 64;
/// Envelopes below this are silent.
const OFF: f32 = 1.0e-4;
/// [`OFF`] in dB below full scale.
const OFF_DB: f32 = 80.0;
/// A choked voice falls by 60 dB over this long.
const CHOKE_MS: f32 = 4.0;
/// All Notes Off: every voice falls by 60 dB over this long.
const ALL_OFF_MS: f32 = 30.0;
/// Time constant of the fade of a stolen voice's last output.
const DECLICK_MS: f32 = 1.5;

/// The synthesized voices.
const VOICE_NAMES: [&str; 10] = ["Kick", "Snare", "Clap", "Tom", "Closed hat", "Open hat", "Cymbal", "Rim", "Cowbell", "Shaker"];
const FILTERS: [&str; 4] = ["Off", "Low-pass", "High-pass", "Band-pass"];
const CHOKES: [&str; 9] = ["Off", "1", "2", "3", "4", "5", "6", "7", "8"];

/// Inharmonic partials (Hz) of the metallic voices.
const METAL: [f32; 6] = [263.0, 400.0, 421.0, 474.0, 587.0, 845.0];

// A pad parameter's offset within the pad's block (`pad * K + offset`).
const VOICE: usize = 0;
const TONE: usize = 1;
const SNAPPY: usize = 2;
const TUNE: usize = 3;
const ATTACK: usize = 4;
const HOLD: usize = 5;
const DECAY: usize = 6;
const VELOCITY: usize = 7;
const PITCH_AMOUNT: usize = 8;
const PITCH_DECAY: usize = 9;
const FILTER: usize = 10;
const CUTOFF: usize = 11;
const RESONANCE: usize = 12;
const FILTER_ENV: usize = 13;
const FILTER_DECAY: usize = 14;
const CHOKE: usize = 15;
const LEVEL: usize = 16;
const PAN: usize = 17;
/// Parameters per pad.
const K: usize = 18;
/// The kit's level, after the pads.
const KIT_LEVEL: usize = PADS * K;

/// The parameter table: every pad's block (`p1_…` to `p16_…`, its defaults given per pad), then
/// the kit's level.
macro_rules! kit_table {
    ($( ($n:literal, $voice:literal, $tune:literal, $decay:literal, $choke:literal, $pan:literal) ),*) => {
        [
            $(
                choice(concat!("p", $n, "_voice"), concat!("Pad ", $n, " Voice"), &VOICE_NAMES, $voice),
                lin(concat!("p", $n, "_tone"), concat!("Pad ", $n, " Tone"), 0.0, 100.0, 50.0, Unit::Percent),
                lin(concat!("p", $n, "_snappy"), concat!("Pad ", $n, " Snappy"), 0.0, 100.0, 60.0, Unit::Percent),
                lin(concat!("p", $n, "_tune"), concat!("Pad ", $n, " Tune"), -24.0, 24.0, $tune, Unit::Semitones),
                lin(concat!("p", $n, "_attack"), concat!("Pad ", $n, " Attack"), 0.0, 200.0, 0.0, Unit::Ms),
                lin(concat!("p", $n, "_hold"), concat!("Pad ", $n, " Hold"), 0.0, 500.0, 0.0, Unit::Ms),
                log(concat!("p", $n, "_decay"), concat!("Pad ", $n, " Decay"), 10.0, 5000.0, $decay, Unit::Ms),
                lin(concat!("p", $n, "_velocity"), concat!("Pad ", $n, " Velocity"), 0.0, 100.0, 75.0, Unit::Percent),
                lin(concat!("p", $n, "_pitch_amount"), concat!("Pad ", $n, " Pitch Env"), -24.0, 24.0, 0.0, Unit::Semitones),
                log(concat!("p", $n, "_pitch_decay"), concat!("Pad ", $n, " Pitch Decay"), 1.0, 2000.0, 60.0, Unit::Ms),
                choice(concat!("p", $n, "_filter"), concat!("Pad ", $n, " Filter"), &FILTERS, 0),
                log(concat!("p", $n, "_cutoff"), concat!("Pad ", $n, " Cutoff"), 20.0, 20000.0, 20000.0, Unit::Hz),
                lin(concat!("p", $n, "_resonance"), concat!("Pad ", $n, " Resonance"), 0.0, 100.0, 0.0, Unit::Percent),
                lin(concat!("p", $n, "_filter_env"), concat!("Pad ", $n, " Filter Env"), -4.0, 4.0, 0.0, Unit::None),
                log(concat!("p", $n, "_filter_decay"), concat!("Pad ", $n, " Filter Decay"), 1.0, 2000.0, 120.0, Unit::Ms),
                choice(concat!("p", $n, "_choke"), concat!("Pad ", $n, " Choke"), &CHOKES, $choke),
                lin(concat!("p", $n, "_level"), concat!("Pad ", $n, " Level"), -48.0, 6.0, 0.0, Unit::Db),
                lin(concat!("p", $n, "_pan"), concat!("Pad ", $n, " Pan"), -100.0, 100.0, $pan, Unit::None),
            )*
            lin("level", "Level", -48.0, 6.0, -6.0, Unit::Db),
        ]
    };
}

/// The default kit, the hats in choke group 1. (pad, voice, tune, decay ms, choke, pan)
static KIT_PARAMS: [ParamInfo; PADS * K + 1] = kit_table![
    ("1", 0, 0.0, 450.0, 0, 0.0),
    ("2", 7, 0.0, 60.0, 0, -10.0),
    ("3", 1, 0.0, 220.0, 0, 0.0),
    ("4", 2, 0.0, 300.0, 0, 5.0),
    ("5", 4, 0.0, 70.0, 1, 15.0),
    ("6", 4, -2.0, 90.0, 1, 15.0),
    ("7", 5, 0.0, 700.0, 1, 15.0),
    ("8", 3, -5.0, 500.0, 0, -25.0),
    ("9", 3, 0.0, 450.0, 0, 0.0),
    ("10", 3, 5.0, 400.0, 0, 25.0),
    ("11", 6, 0.0, 1800.0, 0, -20.0),
    ("12", 6, -5.0, 1400.0, 0, 20.0),
    ("13", 9, 4.0, 250.0, 0, 30.0),
    ("14", 8, 0.0, 300.0, 0, -15.0),
    ("15", 9, 0.0, 150.0, 0, -30.0),
    ("16", 7, 7.0, 80.0, 0, 10.0)
];

pub static DRUM_KIT_INFO: PluginInfo = PluginInfo {
    id: "drum_kit",
    name: "Drum Kit",
    short_name: "Drum Kit",
    category: Category::Instrument,
    params: &KIT_PARAMS,
    is_instrument: true,
    audiosuite: false,
};

/// The pad `note` plays, if any.
fn pad_for(note: u8) -> Option<usize> {
    let note = ALIASES.iter().find(|(from, _)| *from == note).map_or(note, |(_, to)| *to);
    NOTES.iter().position(|n| *n == note)
}

/// Coefficient that decays by 60 dB over `ms`.
fn decay60(ms: f32, sr: f32) -> f32 {
    (0.001f32.ln() / ms_to_samples(ms, sr).max(1.0)).exp()
}

#[derive(Clone, Copy)]
struct Voice {
    active: bool,
    /// What the voice added to the left and right output on its last frame: a stolen voice fades
    /// from there instead of stopping dead.
    last: [f32; 2],
    pad: usize,
    /// The choke group it was hit in (0: none).
    choke: usize,
    age: u64,
    t: u32,
    gain: f32,
    pan_l: f32,
    pan_r: f32,
    // amp envelope
    attack: u32,
    hold: u32,
    env: f32,
    decay: f32,
    /// A choke's or All Notes Off's fade, apart from `env` so that it also works during the
    /// attack; `release` is its factor per frame (1: not released).
    fade: f32,
    release: f32,
    // pitch and filter envelopes
    pitch_amount: f32,
    pitch_env: f32,
    pitch_coef: f32,
    pitch_ratio: f32,
    filter: usize,
    cutoff: f32,
    q: f32,
    filter_env_amount: f32,
    filter_env: f32,
    filter_coef: f32,
    filt: Biquad,
    // synth part
    synth: usize,
    tone: f32,
    snappy: f32,
    freq: f32,
    phase: f32,
    phase2: f32,
    sweep: f32,
    sweep_coef: f32,
    noise: f32,
    noise_coef: f32,
    metal: [f32; 6],
    sf1: Biquad,
    sf2: Biquad,
    rng: Rng,
    /// The noise's level: see [`Voice::white`].
    noise_gain: f32,
}

impl Voice {
    fn new(seed: u32) -> Voice {
        Voice {
            active: false,
            last: [0.0; 2],
            pad: 0,
            choke: 0,
            age: 0,
            t: 0,
            gain: 0.0,
            pan_l: 0.0,
            pan_r: 0.0,
            attack: 0,
            hold: 0,
            env: 0.0,
            decay: 0.0,
            fade: 1.0,
            release: 1.0,
            pitch_amount: 0.0,
            pitch_env: 0.0,
            pitch_coef: 0.0,
            pitch_ratio: 1.0,
            filter: 0,
            cutoff: 20_000.0,
            q: 0.7,
            filter_env_amount: 0.0,
            filter_env: 0.0,
            filter_coef: 0.0,
            filt: Biquad::default(),
            synth: 0,
            tone: 0.5,
            snappy: 0.5,
            freq: 100.0,
            phase: 0.0,
            phase2: 0.0,
            sweep: 0.0,
            sweep_coef: 0.0,
            noise: 0.0,
            noise_coef: 0.0,
            metal: [0.0; 6],
            sf1: Biquad::default(),
            sf2: Biquad::default(),
            rng: Rng::new(seed),
            noise_gain: 1.0,
        }
    }

    /// White noise, equally loud at every sample rate: a higher rate spreads the same energy over
    /// more frequencies, so less of it would be heard.
    #[inline]
    fn white(&mut self) -> f32 {
        self.rng.bipolar() * self.noise_gain
    }
}

/// The voice pool as a fresh or reset kit has it.
fn idle_voices() -> [Voice; VOICES] {
    let mut seed = 0x5EED_0000u32;
    std::array::from_fn(|_| {
        let voice = Voice::new(seed);
        seed = seed.wrapping_add(7919);
        voice
    })
}

/// The Drum Kit instrument.
pub struct DrumKit {
    p: Params,
    sr: f32,
    ch: usize,
    voices: [Voice; VOICES],
    /// Stolen voices' sound fading out (see `Voice::last`), and the fade's per-frame factor.
    declick: [f32; 2],
    declick_coef: f32,
    events: EventQueue,
    /// Hits so far, for the voices' ages.
    counter: u64,
    level: Smoother,
}

impl Default for DrumKit {
    fn default() -> Self {
        Self::new()
    }
}

impl DrumKit {
    pub fn new() -> DrumKit {
        let mut kit = DrumKit {
            p: Params::new(&KIT_PARAMS),
            sr: 48_000.0,
            ch: 2,
            voices: idle_voices(),
            declick: [0.0; 2],
            declick_coef: 0.0,
            events: EventQueue::new(),
            counter: 0,
            level: Smoother::new(0.5),
        };
        kit.update();
        kit
    }

    fn update(&mut self) {
        self.level.set(db_to_gain(self.p.v(KIT_LEVEL)));
    }

    #[inline]
    fn pad_value(&self, pad: usize, k: usize) -> f32 {
        self.p.v(pad * K + k)
    }

    #[inline]
    fn pad_choice(&self, pad: usize, k: usize) -> usize {
        self.p.choice(pad * K + k)
    }

    fn trigger(&mut self, note: u8, velocity: u8) {
        let Some(pad) = pad_for(note) else { return };
        if velocity == 0 {
            return;
        }
        let sr = self.sr;
        let group = self.pad_choice(pad, CHOKE);
        if group > 0 {
            let fast = decay60(CHOKE_MS, sr);
            for v in self.voices.iter_mut().filter(|v| v.active && v.pad != pad && v.choke == group) {
                v.release = v.release.min(fast);
            }
        }
        let sensitivity = self.pad_value(pad, VELOCITY) / 100.0;
        let velocity = f32::from(velocity.min(127)) / 127.0;
        let gain = db_to_gain(self.pad_value(pad, LEVEL)) * (1.0 - sensitivity + sensitivity * velocity);
        let angle = (self.pad_value(pad, PAN) / 100.0 + 1.0) * FRAC_PI_4;
        let ratio = 2f32.powf(self.pad_value(pad, TUNE) / 12.0);
        let synth = self.pad_choice(pad, VOICE);
        let tone = self.pad_value(pad, TONE) / 100.0;
        let snappy = self.pad_value(pad, SNAPPY) / 100.0;
        let attack = ms_to_samples(self.pad_value(pad, ATTACK), sr) as u32;
        let hold = ms_to_samples(self.pad_value(pad, HOLD), sr) as u32;
        let decay = decay60(self.pad_value(pad, DECAY), sr);
        let pitch_amount = self.pad_value(pad, PITCH_AMOUNT);
        let pitch_coef = decay60(self.pad_value(pad, PITCH_DECAY), sr);
        let filter = self.pad_choice(pad, FILTER);
        let cutoff = self.pad_value(pad, CUTOFF);
        let resonance = self.pad_value(pad, RESONANCE) / 100.0;
        let filter_env_amount = self.pad_value(pad, FILTER_ENV);
        let filter_coef = decay60(self.pad_value(pad, FILTER_DECAY), sr);
        self.counter += 1;
        let age = self.counter;
        let index = self
            .voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| self.voices.iter().enumerate().min_by_key(|(_, v)| v.age).map(|(i, _)| i))
            .unwrap_or(0);
        let Some(v) = self.voices.get_mut(index) else { return };
        if v.active {
            for (d, last) in self.declick.iter_mut().zip(v.last) {
                *d += last;
            }
        }
        let seed = v.rng.next_u32();
        *v = Voice::new(seed);
        v.active = true;
        v.pad = pad;
        v.choke = group;
        v.age = age;
        v.gain = gain;
        v.pan_l = angle.cos();
        v.pan_r = angle.sin();
        v.attack = attack;
        v.hold = hold;
        v.env = if attack == 0 { 1.0 } else { 0.0 };
        v.decay = decay;
        v.pitch_amount = pitch_amount;
        v.pitch_env = 1.0;
        v.pitch_coef = pitch_coef;
        v.pitch_ratio = 2f32.powf(pitch_amount / 12.0);
        v.filter = filter;
        v.cutoff = cutoff;
        v.q = 0.7 + resonance * 9.0;
        v.filter_env_amount = filter_env_amount;
        v.filter_env = 1.0;
        v.filter_coef = filter_coef;
        v.synth = synth;
        v.tone = tone;
        v.snappy = snappy;
        init_synth(v, ratio, sr);
        if v.filter > 0 {
            set_filter(v, sr);
        }
    }

    fn release_all(&mut self) {
        let fade = decay60(ALL_OFF_MS, self.sr);
        for v in self.voices.iter_mut().filter(|v| v.active) {
            v.release = v.release.min(fade);
        }
    }

    fn apply(&mut self, kind: EventKind) {
        match kind {
            EventKind::On(note, velocity) => self.trigger(note, velocity),
            EventKind::AllOff => self.release_all(),
            EventKind::Off(_) | EventKind::Sustain(_) | EventKind::Bend(_) | EventKind::ResetControllers => {}
        }
    }

    /// The next frame: (left, right), before the kit's level.
    #[inline]
    fn render(&mut self) -> (f32, f32) {
        let sr = self.sr;
        let (mut left, mut right) = (0.0, 0.0);
        for v in self.voices.iter_mut().filter(|v| v.active) {
            // Amp envelope: attack, hold, then the decay; a choke's fade on top.
            if v.t < v.attack {
                v.env = (v.t + 1) as f32 / v.attack as f32;
            } else if v.t >= v.attack.saturating_add(v.hold) {
                v.env *= v.decay;
            }
            v.fade *= v.release;
            // Pitch envelope (a ratio that decays back to 1) and filter envelope.
            v.pitch_env = flush(v.pitch_env * v.pitch_coef);
            let pitch = if v.pitch_amount == 0.0 { 1.0 } else { 1.0 + (v.pitch_ratio - 1.0) * v.pitch_env };
            v.filter_env = flush(v.filter_env * v.filter_coef);
            let mut y = synth_sample(v, pitch, sr);
            if v.filter > 0 {
                if v.filter_env_amount != 0.0 && v.t.is_multiple_of(32) {
                    set_filter(v, sr);
                }
                y = v.filt.process_sample(y);
            }
            let y = y * v.env * v.fade * v.gain;
            v.t = v.t.saturating_add(1);
            let decayed = v.t > v.attack && v.env < OFF;
            if !y.is_finite() || decayed || v.fade < OFF {
                v.active = false;
                continue;
            }
            v.last = [y * v.pan_l, y * v.pan_r];
            left += v.last[0];
            right += v.last[1];
        }
        let [fading_l, fading_r] = self.declick;
        for x in &mut self.declick {
            *x = if x.abs() < 1.0e-7 { 0.0 } else { *x * self.declick_coef };
        }
        (left + fading_l, right + fading_r)
    }
}

/// Sets up `v`'s synth part, pitched by `ratio`.
fn init_synth(v: &mut Voice, ratio: f32, sr: f32) {
    let (tone, snappy) = (v.tone, v.snappy);
    v.sweep = 1.0;
    v.noise = 1.0;
    v.noise_gain = (sr / 48_000.0).sqrt();
    let bp = |f: f32, q: f32| Biquad::design(FilterType::BandPass, f, q, 0.0, sr);
    let hp = |f: f32| Biquad::design(FilterType::HighPass, f, 0.7, 0.0, sr);
    let lp = |f: f32| Biquad::design(FilterType::LowPass, f, 0.7, 0.0, sr);
    match v.synth {
        0 => {
            // Kick: a falling sine, a click shaped by Tone.
            v.freq = 50.0 * ratio;
            v.sweep_coef = decay60(60.0 + 120.0 * tone, sr);
            v.noise_coef = decay60(5.0, sr);
            v.sf1 = lp(2000.0 + 6000.0 * tone);
        }
        1 => {
            // Snare: a short body and a noise rattle; Snappy sets the rattle, Tone its brightness.
            v.freq = 185.0 * ratio;
            v.sweep_coef = decay60(30.0, sr);
            v.noise_coef = decay60(120.0 + 200.0 * snappy, sr);
            v.sf1 = hp(1200.0);
            v.sf2 = lp(3500.0 + 8000.0 * tone);
        }
        2 => {
            v.noise_coef = decay60(180.0 + 200.0 * snappy, sr);
            v.sweep_coef = decay60(20.0, sr);
            v.freq = ratio;
            tune_noise(v, 1.0, sr);
        }
        3 => {
            v.freq = 110.0 * ratio;
            v.sweep_coef = decay60(150.0, sr);
            v.noise_coef = decay60(8.0, sr);
            v.sf1 = lp(3000.0 + 3000.0 * tone);
        }
        4..=6 => {
            // Hats and cymbal: a metallic square bank and noise; Tone sets the high-pass.
            v.freq = ratio;
            for (i, m) in v.metal.iter_mut().enumerate() {
                *m = i as f32 * 0.13;
            }
            let cut = if v.synth == 6 { 3500.0 } else { 5500.0 } + 4000.0 * tone;
            v.sf1 = hp(cut);
            v.sf2 = hp(cut);
            v.noise_coef = 1.0;
        }
        7 => {
            // Rim: a short high sine knock and a click.
            v.freq = 820.0 * ratio;
            v.sweep_coef = decay60(8.0, sr);
            v.noise_coef = decay60(4.0, sr);
            v.sf1 = bp(1700.0 + 1500.0 * tone, 2.0);
        }
        8 => {
            // Cowbell: two square partials through a band-pass.
            v.freq = 540.0 * ratio;
            v.sf1 = bp(2400.0 + 1200.0 * tone, 1.2);
            v.noise_coef = 1.0;
        }
        _ => {
            // Shaker: bright noise with a soft start.
            v.freq = ratio;
            tune_noise(v, 1.0, sr);
            v.noise_coef = decay60(40.0 + 80.0 * snappy, sr);
        }
    }
}

/// Pitches the clap's and the shaker's noise by its filters, half as far in octaves as a tone.
fn tune_noise(v: &mut Voice, pitch: f32, sr: f32) {
    let shift = (v.freq * pitch).sqrt();
    if v.synth == 2 {
        v.sf1.set(FilterType::BandPass, (900.0 + 600.0 * v.tone) * shift, 1.4, 0.0, sr);
    } else {
        v.sf1.set(FilterType::HighPass, (5000.0 + 4000.0 * v.tone) * shift, 0.7, 0.0, sr);
        v.sf2.set(FilterType::LowPass, 14_000.0 * shift, 0.7, 0.0, sr);
    }
}

/// The synth part's next sample (before the amp envelope).
#[inline]
fn synth_sample(v: &mut Voice, pitch: f32, sr: f32) -> f32 {
    let nyquist = sr * 0.45;
    let advance = |phase: &mut f32, f: f32| {
        *phase += (f * pitch).min(nyquist) / sr;
        *phase -= phase.floor();
    };
    if matches!(v.synth, 2 | 9) && v.pitch_amount != 0.0 && v.t.is_multiple_of(32) {
        tune_noise(v, pitch, sr);
    }
    let white = if v.synth == 8 { 0.0 } else { v.white() };
    match v.synth {
        0 | 3 => {
            v.sweep = flush(v.sweep * v.sweep_coef);
            let f = v.freq * (1.0 + if v.synth == 0 { 2.4 } else { 0.6 } * v.sweep);
            advance(&mut v.phase, f);
            let body = (v.phase * TAU).sin();
            let click = v.sf1.process_sample(white) * v.noise * if v.synth == 0 { 0.2 + 0.6 * v.tone } else { 0.15 };
            v.noise = flush(v.noise * v.noise_coef);
            body + click
        }
        1 => {
            v.sweep = flush(v.sweep * v.sweep_coef);
            advance(&mut v.phase, v.freq * (1.0 + 0.4 * v.sweep));
            let body = (v.phase * TAU).sin() * (0.8 - 0.4 * v.snappy);
            let rattle = v.sf2.process_sample(v.sf1.process_sample(white)) * v.noise * (0.4 + v.snappy);
            v.noise = flush(v.noise * v.noise_coef);
            body + rattle
        }
        2 => {
            // Three quick bursts, then the tail.
            let gap = (sr * 0.011) as u32;
            let burst = if v.t < gap.saturating_mul(3) && v.t.is_multiple_of(gap.max(1)) { 1.0 } else { 0.0 };
            v.sweep = flush(v.sweep * v.sweep_coef) + burst;
            let env = v.sweep.min(1.0).max(if v.t >= gap.saturating_mul(2) { v.noise * 0.6 } else { 0.0 });
            if v.t >= gap.saturating_mul(2) {
                v.noise = flush(v.noise * v.noise_coef);
            }
            v.sf1.process_sample(white) * env * 1.8
        }
        4..=6 => {
            let scale = if v.synth == 6 { 1.0 } else { 1.9 } * v.freq;
            let mut metal = 0.0;
            for (m, f) in v.metal.iter_mut().zip(METAL) {
                *m += (f * scale * pitch).min(nyquist) / sr;
                *m -= m.floor();
                metal += if *m < 0.5 { 1.0 } else { -1.0 };
            }
            let raw = metal / 6.0 * (1.0 - v.snappy * 0.5) + white * v.snappy * 0.6;
            v.sf2.process_sample(v.sf1.process_sample(raw))
        }
        7 => {
            v.sweep = flush(v.sweep * v.sweep_coef);
            advance(&mut v.phase, v.freq);
            let knock = (v.phase * TAU).sin() * (0.5 + 0.5 * v.sweep);
            let click = v.sf1.process_sample(white) * v.noise;
            v.noise = flush(v.noise * v.noise_coef);
            knock * 0.8 + click
        }
        8 => {
            advance(&mut v.phase, v.freq);
            advance(&mut v.phase2, v.freq * 1.48);
            let square = |p: f32| if p < 0.5 { 1.0 } else { -1.0 };
            v.sf1.process_sample((square(v.phase) + square(v.phase2)) * 0.5) * 1.5
        }
        _ => {
            let onset = (v.t as f32 / (sr * 0.006)).min(1.0);
            let y = v.sf2.process_sample(v.sf1.process_sample(white)) * (onset * (0.3 + 0.7 * v.noise));
            v.noise = flush(v.noise * v.noise_coef);
            y
        }
    }
}

/// Sets `v`'s filter from its cutoff and filter envelope.
fn set_filter(v: &mut Voice, sr: f32) {
    let kind = match v.filter {
        1 => FilterType::LowPass,
        2 => FilterType::HighPass,
        _ => FilterType::BandPass,
    };
    let f = (v.cutoff * 2f32.powf(v.filter_env_amount * v.filter_env)).clamp(20.0, sr * 0.45);
    // New coefficients, the filter's state kept (a sweep, not a click).
    v.filt.set(kind, f, v.q, 0.0, sr);
}

impl Plugin for DrumKit {
    param_plumbing!(DRUM_KIT_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.declick_coef = (-1.0 / ms_to_samples(DECLICK_MS, self.sr).max(1.0)).exp();
        self.level.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.voices = idle_voices();
        self.counter = 0;
        self.declick = [0.0; 2];
        self.events.clear();
        self.level.snap();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut evs = [Event { offset: 0, kind: EventKind::AllOff }; MAX_EVENTS];
        let count = self.events.take(frames, &mut evs);
        let mut next = 0;
        for n in 0..frames {
            while let Some(e) = evs.get(next).filter(|_| next < count) {
                if e.offset > n {
                    break;
                }
                let kind = e.kind;
                self.apply(kind);
                next += 1;
            }
            let (left, right) = self.render();
            let level = self.level.next();
            let (left, right) = (left * level, right * level);
            // A single channel takes both sides; past the second the kit is silent.
            for (c, b) in io.iter_mut().take(ch).enumerate() {
                if let Some(x) = b.get_mut(n) {
                    *x = match c {
                        0 if ch == 1 => (left + right) * FRAC_1_SQRT_2,
                        0 => left,
                        1 => right,
                        _ => 0.0,
                    };
                }
            }
        }
        // Events for an empty block take effect immediately.
        for e in evs.iter().take(count).skip(next) {
            self.apply(e.kind);
        }
    }

    fn tail_samples(&self) -> usize {
        // The longest a hit rings: its attack and hold, then its decay (a time to -60 dB) on to
        // the -80 dB where a voice stops.
        let longest = (0..PADS)
            .map(|pad| self.pad_value(pad, ATTACK) + self.pad_value(pad, HOLD) + self.pad_value(pad, DECAY) * (OFF_DB / 60.0))
            .fold(0.0, f32::max);
        ms_to_samples(longest + 50.0, self.sr) as usize
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.events.push(offset, EventKind::On(note, velocity));
    }

    fn all_notes_off(&mut self) {
        self.events.push(0, EventKind::AllOff);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn kit(channels: usize, params: &[(&str, f32)]) -> DrumKit {
        let mut kit = DrumKit::new();
        for (id, value) in params {
            assert!(kit.set_param(id, *value), "{id}");
        }
        kit.prepare(SR, 512, channels);
        kit
    }

    /// `len` frames of `kit` in blocks of `block`, with `hits` as (frame, note).
    fn render(kit: &mut DrumKit, channels: usize, hits: &[(usize, u8)], len: usize, block: usize) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::with_capacity(len); channels];
        let mut start = 0;
        while start < len {
            let n = block.min(len - start);
            for &(at, note) in hits {
                if (start..start + n).contains(&at) {
                    kit.note_on(at - start, note, 110);
                }
            }
            let mut io = vec![vec![0.5; n]; channels];
            kit.process(&mut io, n);
            for (o, b) in out.iter_mut().zip(io) {
                o.extend(b);
            }
            start += n;
        }
        out
    }

    fn peak(x: &[f32]) -> f32 {
        x.iter().fold(0.0, |m, v| m.max(v.abs()))
    }

    fn silent(x: &[Vec<f32>]) -> bool {
        x.iter().all(|c| c.iter().all(|v| *v == 0.0))
    }

    #[test]
    fn every_pad_sounds_and_ends_within_the_tail() {
        for note in NOTES {
            let mut k = kit(2, &[]);
            let tail = k.tail_samples();
            let out = render(&mut k, 2, &[(0, note)], tail + 512, 512);
            assert!(out.iter().all(|c| peak(c) > 0.001), "note {note} is silent");
            assert!(out.iter().all(|c| peak(&c[tail..]) == 0.0), "note {note} rings past the tail");
        }
    }

    #[test]
    fn neighbouring_notes_play_their_pad_and_others_nothing() {
        for (alias, note) in ALIASES {
            let a = render(&mut kit(2, &[]), 2, &[(0, alias)], 4800, 512);
            assert!(!silent(&a), "note {alias}");
            assert_eq!(a, render(&mut kit(2, &[]), 2, &[(0, note)], 4800, 512), "note {alias}");
        }
        // The rows the Step Sequencer offers for an empty clip.
        for note in [36, 38, 39, 41, 42, 45, 46, 49] {
            assert!(!silent(&render(&mut kit(2, &[]), 2, &[(0, note)], 4800, 512)), "note {note}");
        }
        assert!(silent(&render(&mut kit(2, &[]), 2, &[(0, 60), (10, 0), (20, 127)], 4800, 512)));
    }

    #[test]
    fn no_notes_make_exact_silence() {
        assert!(silent(&render(&mut kit(2, &[]), 2, &[], 4800, 512)));
    }

    #[test]
    fn the_closed_hat_chokes_the_open_one_also_during_its_attack() {
        // A closed hat that is over almost at once, so that what is left later is the open one.
        let short = ("p5_decay", 10.0);
        for attack in [0.0, 200.0] {
            let open = [("p7_attack", attack), short];
            let hits = [(0, 46), (2400, 42)];
            let cut = render(&mut kit(2, &open), 2, &hits, 9600, 512);
            assert!(peak(&cut[0][..2400]) > 0.0);
            assert!(peak(&cut[0][4800..]) == 0.0, "attack {attack}: the open hat rings on");
            let apart = render(&mut kit(2, &[open[0], short, ("p7_choke", 2.0)]), 2, &hits, 9600, 512);
            assert!(peak(&apart[0][4800..]) > 0.001, "attack {attack}: another group was choked");
        }
    }

    #[test]
    fn a_new_choke_group_applies_from_the_next_hit() {
        for (before, after, choked) in [(1.0, 2.0, true), (2.0, 1.0, false)] {
            let mut k = kit(2, &[("p7_choke", before), ("p5_decay", 10.0)]);
            render(&mut k, 2, &[(0, 46)], 2400, 512);
            assert!(k.set_param("p7_choke", after));
            let out = render(&mut k, 2, &[(0, 42)], 7200, 512);
            assert_eq!(peak(&out[0][2400..]) == 0.0, choked, "group {before}, then {after}");
        }
    }

    #[test]
    fn tune_and_pitch_env_change_every_voice() {
        for (voice, name) in VOICE_NAMES.iter().enumerate() {
            let play = |id, value| render(&mut kit(2, &[("p1_voice", voice as f32), (id, value)]), 2, &[(0, 36)], 4800, 512);
            for id in ["p1_tune", "p1_pitch_amount"] {
                let (down, flat, up) = (play(id, -24.0), play(id, 0.0), play(id, 24.0));
                assert!(down != flat && up != flat && down != up, "{name} ignores {id}");
                assert!(peak(&down[0]) > 0.001 && peak(&up[0]) > 0.001, "{name} is silent at an end of {id}");
            }
        }
    }

    #[test]
    fn a_choke_leaves_pads_outside_the_group_alone() {
        let short = [("p5_decay", 10.0)];
        let both = render(&mut kit(2, &short), 2, &[(0, 36), (2400, 42)], 9600, 512);
        let alone = render(&mut kit(2, &short), 2, &[(0, 36)], 9600, 512);
        assert_eq!(both[0][4800..], alone[0][4800..]);
        assert!(peak(&alone[0][4800..]) > 0.001);
    }

    #[test]
    fn renders_repeat_across_instances_resets_and_block_sizes() {
        let hits: Vec<(usize, u8)> = NOTES.iter().enumerate().map(|(i, note)| (i * 701, *note)).collect();
        let mut first = kit(2, &[("p1_filter", 1.0), ("p1_filter_env", 2.0), ("p1_cutoff", 400.0)]);
        let mut second = kit(2, &[("p1_filter", 1.0), ("p1_filter_env", 2.0), ("p1_cutoff", 400.0)]);
        let a = render(&mut first, 2, &hits, 24_000, 512);
        assert_eq!(a, render(&mut second, 2, &hits, 24_000, 64), "another instance, smaller blocks");
        first.reset();
        assert_eq!(a, render(&mut first, 2, &hits, 24_000, 512), "after reset");
    }

    #[test]
    fn extreme_settings_stay_finite_on_every_pad() {
        let hits: Vec<(usize, u8)> = NOTES.iter().enumerate().map(|(i, note)| (i * 97, *note)).collect();
        for sr in [1000.0, SR, 192_000.0] {
            for top in [false, true] {
                for voice in 0..VOICE_NAMES.len() {
                    let mut k = DrumKit::new();
                    for p in DRUM_KIT_INFO.params {
                        assert!(k.set_param(p.id, if top { p.max } else { p.min }));
                    }
                    for pad in 1..=PADS {
                        k.set_param(&format!("p{pad}_voice"), voice as f32);
                        // Every filter type, and no choke, so that every pad goes on sounding.
                        k.set_param(&format!("p{pad}_filter"), (pad % FILTERS.len()) as f32);
                        k.set_param(&format!("p{pad}_choke"), 0.0);
                    }
                    k.prepare(sr, 512, 2);
                    let out = render(&mut k, 2, &hits, 4800, 512);
                    assert!(out.iter().flatten().all(|v| v.is_finite()), "{sr} Hz, max {top}, voice {voice}");
                }
            }
        }
    }

    #[test]
    fn noise_is_as_loud_at_every_sample_rate() {
        let energy = |sr: f32, voice: f32| {
            let mut k = kit(2, &[("p1_voice", voice), ("p1_snappy", 100.0), ("p1_decay", 5000.0)]);
            k.prepare(sr, 512, 2);
            let frames = (sr * 0.2) as usize;
            let mut band = Biquad::design(FilterType::BandPass, 8000.0, 1.0, 0.0, sr);
            render(&mut k, 2, &[(0, 36)], frames, 512)[0].iter().map(|x| band.process_sample(*x).powi(2)).sum::<f32>() / sr
        };
        // Clap, hats, cymbal and shaker, in the octave around 8 kHz.
        for voice in [2.0, 4.0, 5.0, 6.0, 9.0] {
            let ratio = energy(192_000.0, voice) / energy(SR, voice);
            assert!((0.5..2.0).contains(&ratio), "voice {voice}: {ratio}");
        }
    }

    #[test]
    fn a_pad_panned_hard_left_leaves_the_right_silent() {
        let out = render(&mut kit(2, &[("p1_pan", -100.0)]), 2, &[(0, 36)], 4800, 512);
        assert!(peak(&out[0]) > 0.01);
        assert!(peak(&out[1]) == 0.0);
    }

    #[test]
    fn a_mono_output_takes_both_sides_and_further_channels_stay_silent() {
        let hits = [(0, 42), (100, 41)];
        let stereo = render(&mut kit(2, &[]), 2, &hits, 4800, 512);
        let mono = render(&mut kit(1, &[]), 1, &hits, 4800, 512);
        for ((m, l), r) in mono[0].iter().zip(&stereo[0]).zip(&stereo[1]) {
            assert!((m - (l + r) * FRAC_1_SQRT_2).abs() < 1e-6);
        }
        let wide = render(&mut kit(4, &[]), 4, &hits, 4800, 512);
        assert_eq!(wide[..2], stereo[..]);
        assert!(silent(&wide[2..]));
    }

    #[test]
    fn a_stolen_voice_fades_instead_of_clicking() {
        // A long kick on the left only, then hits of a pad on the right only to take every voice.
        let params = [("p1_pan", -100.0), ("p1_decay", 5000.0), ("p2_pan", 100.0), ("p2_decay", 5000.0)];
        let kick = render(&mut kit(2, &params), 2, &[(0, 36)], 9600, 512);
        let loudest = (4800..9600).max_by(|a, b| kick[0][*a].abs().total_cmp(&kick[0][*b].abs())).unwrap();
        let steal = loudest + 1;
        let mut hits = vec![(0, 36)];
        hits.extend((1..VOICES).map(|_| (2400, 37)));
        hits.push((steal, 37));
        let out = render(&mut kit(2, &params), 2, &hits, steal + 64, 512);
        let before = out[0][steal - 1];
        assert!(before.abs() > 0.05, "the kick is audible: {before}");
        assert!((out[0][steal] - before).abs() < 0.1 * before.abs(), "{before} then {}", out[0][steal]);
        assert!(out[0][steal + 63].abs() < 0.6 * before.abs(), "the stolen voice goes on");
    }

    #[test]
    fn all_notes_off_ends_the_ringing() {
        let mut k = kit(2, &[]);
        let before = render(&mut k, 2, &[(0, 49)], 4800, 512);
        assert!(peak(&before[0][2400..]) > 0.001);
        k.all_notes_off();
        let after = render(&mut k, 2, &[], 4800, 512);
        assert!(peak(&after[0][2400..]) == 0.0);
    }
}
