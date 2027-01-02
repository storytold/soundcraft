//! Delay and modulation effects: Mod Delay, Chorus, Flanger, Phaser, Ring Modulator.

use crate::params::{Params, choice, lin, log, param_plumbing, toggle};
use crate::util::{DelayLine, GONE, Lfo, Rng, Smoother, Switch, flush, frames_in, is_silent, ms_to_samples, sane_channels, sane_sr, time_coef};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Transport, Unit, db_to_gain};

/// Per-channel LFO phase offset for stereo movement (channel 1 is offset by `spread` cycles).
#[inline]
fn channel_phase(phase: f32, c: usize, spread: f32) -> f32 {
    let p = phase + if c % 2 == 1 { spread } else { 0.0 };
    if p >= 1.0 { p - 1.0 } else { p }
}

// ---------------------------------------------------------------------------------------------

const MAX_DELAY_MS: f32 = 2000.0;
/// The longest a note can last: a whole note at 48 bpm. A longer one plays at half its length, or a
/// quarter, so its repeats stay on the beat.
const MAX_NOTE_MS: f64 = 5000.0;
const MIN_DELAY_MS: f32 = 1.0;
const MOD_DELAY_DEPTH_MS: f32 = 5.0;
/// How long the right side's modulation takes to fall back in step when the sides are linked again.
const RELINK_MS: f32 = 100.0;

const DELAY_NOTES: &[&str] = &["None", "Whole", "Half", "Quarter", "Eighth", "Sixteenth"];
const DELAY_NOTE_TYPES: &[&str] = &["Straight", "Triplet", "Dotted"];
const DELAY_METERS: &[&str] = &["2/2", "3/2", "2/4", "3/4", "4/4", "5/4", "6/4", "7/4", "3/8", "5/8", "6/8", "7/8", "9/8", "12/8", "5/16", "7/16"];
/// The lower number of each of `DELAY_METERS`.
const DELAY_METER_UNITS: [u32; 16] = [2, 2, 4, 4, 4, 4, 4, 4, 8, 8, 8, 8, 8, 8, 16, 16];

// The first six came first and keep their ids: while the sides are linked, they are both sides'.
static DELAY_PARAMS: [ParamInfo; 26] = [
    log("time", "Time", MIN_DELAY_MS, MAX_DELAY_MS, 250.0, Unit::Ms),
    lin("feedback", "Feedback", -99.0, 99.0, 30.0, Unit::Percent),
    lin("mix", "Mix", 0.0, 100.0, 30.0, Unit::Percent),
    log("mod_rate", "Mod Rate", 0.01, 10.0, 0.5, Unit::Hz),
    lin("mod_depth", "Mod Depth", 0.0, 100.0, 0.0, Unit::Percent),
    log("lpf", "LPF", 500.0, 20000.0, 12000.0, Unit::Hz),
    choice("note", "Note", DELAY_NOTES, 0),
    choice("note_type", "Note Type", DELAY_NOTE_TYPES, 0),
    lin("groove", "Groove", -100.0, 100.0, 0.0, Unit::Percent),
    toggle("link", "Link", true),
    toggle("sync", "Sync", false),
    lin("tempo", "Tempo", 30.0, 300.0, 120.0, Unit::None),
    choice("meter", "Meter", DELAY_METERS, 4),
    log("right_time", "Right Time", MIN_DELAY_MS, MAX_DELAY_MS, 250.0, Unit::Ms),
    lin("right_feedback", "Right Feedback", -99.0, 99.0, 30.0, Unit::Percent),
    lin("right_mix", "Right Mix", 0.0, 100.0, 30.0, Unit::Percent),
    log("right_mod_rate", "Right Mod Rate", 0.01, 10.0, 0.5, Unit::Hz),
    lin("right_mod_depth", "Right Mod Depth", 0.0, 100.0, 0.0, Unit::Percent),
    log("right_lpf", "Right LPF", 500.0, 20000.0, 12000.0, Unit::Hz),
    choice("right_note", "Right Note", DELAY_NOTES, 0),
    choice("right_note_type", "Right Note Type", DELAY_NOTE_TYPES, 0),
    lin("right_groove", "Right Groove", -100.0, 100.0, 0.0, Unit::Percent),
    toggle("polarity_left", "Invert Left", false),
    toggle("polarity_right", "Invert Right", false),
    lin("gain_left", "Left Gain", -24.0, 12.0, 0.0, Unit::Db),
    lin("gain_right", "Right Gain", -24.0, 12.0, 0.0, Unit::Db),
];
const DELAY_LINK: usize = 9;
const DELAY_SYNC: usize = 10;
const DELAY_TEMPO: usize = 11;
const DELAY_METER: usize = 12;
const DELAY_POLARITY: usize = 22;
const DELAY_GAIN: usize = 24;
/// How many settings each side has of its own, and where each side's start in the table, in the same order.
const DELAY_SIDE_PARAMS: usize = 9;
const DELAY_SIDES: [usize; 2] = [0, 13];

pub static DELAY_INFO: PluginInfo = PluginInfo {
    id: "mod_delay",
    name: "Mod Delay",
    short_name: "ModDly",
    category: Category::Delay,
    params: &DELAY_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// The delay times Mod Delay plays, left and right, in milliseconds, for the settings `value` reads
/// from its table and the song's tempo (quarter notes per minute) and lower meter number.
fn delay_times(value: impl Fn(usize) -> f32, tempo: f64, unit: u32) -> [f32; 2] {
    let choice = |i: usize| value(i).max(0.0).round() as usize;
    // Without a tempo from a song (a file processed on its own), Sync has nothing to follow.
    let synced = value(DELAY_SYNC) >= 0.5 && tempo.is_finite() && tempo > 0.0;
    let (tempo, unit) =
        if synced { (tempo, unit) } else { (f64::from(value(DELAY_TEMPO)), DELAY_METER_UNITS.get(choice(DELAY_METER)).copied().unwrap_or(4)) };
    let beat = if unit == 0 { 1.0 } else { 4.0 / f64::from(unit) };
    let linked = value(DELAY_LINK) >= 0.5;
    DELAY_SIDES.map(|side| {
        let side = if linked { DELAY_SIDES[0] } else { side };
        let straight = match choice(side + 6) {
            1 => 4.0,
            2 => 2.0,
            3 => 1.0,
            4 => 0.5,
            5 => 0.25,
            _ => return value(side),
        };
        let note = straight
            * match choice(side + 7) {
                1 => 2.0 / 3.0,
                2 => 1.5,
                _ => 1.0,
            };
        let ms_per_quarter = 60_000.0 / tempo.max(1.0);
        let mut note_ms = note * ms_per_quarter;
        let mut scale = 1.0;
        while note_ms > MAX_NOTE_MS {
            note_ms *= 0.5;
            scale *= 0.5;
        }
        // Groove moves the repeat by up to a quarter of a beat either way, scaled with the note.
        let groove_ms = f64::from(value(side + 8)) / 100.0 * beat / 4.0 * ms_per_quarter * scale;
        ((note_ms + groove_ms) as f32).clamp(MIN_DELAY_MS, MAX_NOTE_MS as f32)
    })
}

/// The delay times Mod Delay plays, left and right, in milliseconds: a note's length where one is
/// chosen, otherwise Time. `tempo` is the song's, in quarter notes per minute, and `denominator` the
/// lower number of its meter; they count while Sync is on. Settings missing from `params` take their defaults.
pub fn mod_delay_times(params: &[(&str, f32)], tempo: f64, denominator: u32) -> [f32; 2] {
    let value =
        |i: usize| DELAY_PARAMS.get(i).map_or(0.0, |info| params.iter().find(|(id, _)| *id == info.id).map_or(info.default, |(_, v)| info.clamp(*v)));
    delay_times(value, tempo, denominator)
}

/// Matching left and right parameter definitions for a built-in plugin with linkable sides
/// (Mod Delay). Empty for other plugins.
fn side_param_pairs(plugin: &str) -> impl Iterator<Item = (&'static ParamInfo, &'static ParamInfo)> {
    let (left, right, len) = if plugin == DELAY_INFO.id { (DELAY_SIDES[0], DELAY_SIDES[1], DELAY_SIDE_PARAMS) } else { (0, 0, 0) };
    DELAY_PARAMS.iter().skip(left).take(len).zip(DELAY_PARAMS.iter().skip(right).take(len))
}

/// Matching `(left_id, right_id)` parameter pairs for a built-in plugin with linkable sides
/// (Mod Delay). Empty for other plugins.
pub fn linked_side_pairs(plugin: &str) -> impl Iterator<Item = (&'static str, &'static str)> {
    side_param_pairs(plugin).map(|(left, right)| (left.id, right.id))
}

/// What else changes when the settings `set` are stored in the built-in plugin `plugin`, which holds
/// `held` until then: Mod Delay's Link moves the other side along, and gives both sides the left one's
/// settings when it is switched on or off, so switching it off changes nothing you hear. A Reverb's type or size brings
/// its starting knobs.
pub fn linked_sides(plugin: &str, set: &[(String, f32)], held: impl Fn(&str) -> Option<f32>) -> Vec<(String, f32)> {
    if plugin == super::multi_reverb::INFO.id {
        return super::multi_reverb::starting_knobs(set, held);
    }
    if plugin != DELAY_INFO.id {
        return Vec::new();
    }
    let new = |id: &str| set.iter().rev().find(|(k, _)| k == id).map(|(_, v)| *v);
    let was = held("link").unwrap_or(1.0) >= 0.5;
    let linked = new("link").map_or(was, |v| v >= 0.5);
    let mut also = Vec::new();
    if !was && !linked {
        return also;
    }
    for (left, right) in side_param_pairs(plugin) {
        let stored = held(left.id).unwrap_or(left.default);
        match (linked, new(left.id), new(right.id)) {
            (true, Some(v), _) => also.push((right.id.to_string(), v)),
            (true, None, Some(v)) if was => also.push((left.id.to_string(), v)),
            (true, None, None) if was => {}
            (true, None, _) => also.push((right.id.to_string(), stored)),
            (false, v, None) => also.push((right.id.to_string(), v.unwrap_or(stored))),
            (false, _, Some(_)) => {}
        }
    }
    also
}

/// One side of Mod Delay: its settings, smoothed.
#[derive(Clone, Copy)]
struct DelaySide {
    time: Smoother,
    fb: Smoother,
    mix: Smoother,
    depth: Smoother,
    /// 1, or -1 with the input's polarity inverted; it goes through 0 on its way, so a change doesn't click.
    polarity: Smoother,
    gain: Smoother,
    /// Modulation in cycles per second.
    rate: f32,
    lp_coef: f32,
}

impl DelaySide {
    fn new() -> Self {
        Self {
            time: Smoother::new(250.0),
            fb: Smoother::new(0.0),
            mix: Smoother::new(0.0),
            depth: Smoother::new(0.0),
            polarity: Smoother::new(1.0),
            gain: Smoother::new(1.0),
            rate: 0.0,
            lp_coef: 0.0,
        }
    }

    fn snap(&mut self) {
        for s in [&mut self.time, &mut self.fb, &mut self.mix, &mut self.depth, &mut self.polarity, &mut self.gain] {
            s.snap();
        }
    }

    fn is_still(&self) -> bool {
        [&self.time, &self.fb, &self.mix, &self.depth, &self.polarity, &self.gain].into_iter().all(|s| s.is_still())
    }
}

/// Feedback delay with modulation and a low-pass in the feedback path, for each side on its own or
/// both together (Link). A side's delay is a time, or a note at the song's tempo (Sync) or its own.
///
/// The second channel is the right side. Every other channel, also a mono track's only one and those
/// past the second of a wider track, is the left side.
pub struct ModDelay {
    p: Params,
    sr: f32,
    lines: Vec<DelayLine>,
    lp: Vec<f32>,
    lfo: Lfo,
    /// How far the right side's modulation is ahead of the left side's, in cycles (-0.5 to 0.5).
    drift: f64,
    sides: [DelaySide; 2],
    /// The song's tempo and lower meter number, for Sync. No tempo (0) until the host gives one.
    song: (f64, u32),
    /// Nothing has played since the last reset, so a note's time starts at its length at the tempo
    /// there, and doesn't glide to it.
    fresh: bool,
    /// Frames in a row in which only silence came in and nothing that can be heard went round.
    quiet: usize,
}

impl Default for ModDelay {
    fn default() -> Self {
        Self::new()
    }
}

impl ModDelay {
    pub fn new() -> Self {
        let mut d = Self {
            p: Params::new(&DELAY_PARAMS),
            sr: 48_000.0,
            lines: Vec::new(),
            lp: Vec::new(),
            lfo: Lfo::new(),
            drift: 0.0,
            sides: [DelaySide::new(); 2],
            song: (0.0, 4),
            fresh: true,
            quiet: 0,
        };
        d.update();
        d
    }

    /// Where the settings side `n` plays with start in the table.
    fn side_params(&self, n: usize) -> usize {
        if n == 1 && !self.p.on(DELAY_LINK) { DELAY_SIDES[1] } else { DELAY_SIDES[0] }
    }

    fn times(&self) -> [f32; 2] {
        delay_times(|i| self.p.v(i), self.song.0, self.song.1)
    }

    fn update_times(&mut self) {
        let times = self.times();
        for (side, ms) in self.sides.iter_mut().zip(times) {
            side.time.set(ms);
        }
    }

    fn update(&mut self) {
        self.update_times();
        let from = [self.side_params(0), self.side_params(1)];
        for (n, (side, at)) in self.sides.iter_mut().zip(from).enumerate() {
            side.fb.set(self.p.v(at + 1) / 100.0);
            side.mix.set(self.p.v(at + 2) / 100.0);
            side.rate = self.p.v(at + 3);
            side.depth.set(self.p.v(at + 4) / 100.0 * MOD_DELAY_DEPTH_MS);
            side.lp_coef = (-std::f32::consts::TAU * self.p.v(at + 5) / self.sr).exp();
            side.polarity.set(if self.p.on(DELAY_POLARITY + n) { -1.0 } else { 1.0 });
            side.gain.set(db_to_gain(self.p.v(DELAY_GAIN + n)));
        }
    }

    /// On the first non-empty block after a reset, snap any side following a note to its target time.
    fn snap_fresh_notes(&mut self, frames: usize) {
        if frames > 0 && std::mem::take(&mut self.fresh) {
            let has_note = [0, 1].map(|n| self.p.choice(self.side_params(n) + 6) > 0);
            for (side, note) in self.sides.iter_mut().zip(has_note) {
                if note {
                    side.time.snap();
                }
            }
        }
    }

    #[inline]
    fn tick_drift(&mut self, linked: bool, apart: f64, back: f64) {
        if !linked {
            self.drift += apart;
            self.drift -= self.drift.round();
        } else if self.drift != 0.0 {
            self.drift *= back;
            if self.drift.abs() < 1.0e-6 {
                self.drift = 0.0;
            }
        }
    }

    /// Whether the echoes have ended and no setting is on its way: silence then only moves the modulation.
    fn at_rest(&self) -> bool {
        self.quiet >= self.lines.iter().map(DelayLine::room).max().unwrap_or(0) && self.sides.iter().all(DelaySide::is_still)
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        self.snap_fresh_notes(frames);
        let linked = self.p.on(DELAY_LINK);
        let [left_rate, right_rate] = self.sides.map(|s| s.rate);
        let inc = left_rate / self.sr;
        let apart = f64::from(right_rate - left_rate) / f64::from(self.sr);
        let back = f64::from(time_coef(RELINK_MS, self.sr));
        for n in 0..frames {
            let phase = self.lfo.tick(inc);
            self.tick_drift(linked, apart, back);
            let right_phase = if self.drift == 0.0 { phase } else { (f64::from(phase) + self.drift).rem_euclid(1.0) as f32 };
            let now = self
                .sides
                .each_mut()
                .map(|s| (s.time.next(), s.fb.next(), s.mix.next(), s.depth.next(), s.polarity.next(), s.gain.next(), s.lp_coef));
            for c in 0..ch {
                let (Some(buf), Some(line), Some(lp)) = (io.get_mut(c), self.lines.get_mut(c), self.lp.get_mut(c)) else { continue };
                let Some(x) = buf.get_mut(n) else { continue };
                let [left, right] = now;
                let ((t, fb, m, depth, polarity, gain, a), phase) = if c == 1 { (right, right_phase) } else { (left, phase) };
                let dry = if x.is_finite() { *x * polarity } else { 0.0 };
                // Without depth there is no sine to work out: most delays stand still.
                let modv = if depth == 0.0 { 0.0 } else { depth * 0.5 * (1.0 + Lfo::sin_at(channel_phase(phase, c, 0.25))) };
                let d = ms_to_samples(t + modv, self.sr);
                let y = line.read_cubic(d);
                *lp = flush(y + (*lp - y) * a);
                line.push(flush(dry + fb * *lp));
                *x = (dry * (1.0 - m) + *lp * m) * gain;
            }
        }
    }
}

impl Plugin for ModDelay {
    param_plumbing!(DELAY_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        let max = ms_to_samples(MAX_NOTE_MS as f32 + 2.0 * MOD_DELAY_DEPTH_MS, self.sr) as usize + 8;
        self.lines = (0..sane_channels(channels))
            .map(|_| {
                let mut d = DelayLine::default();
                d.allocate(max);
                d
            })
            .collect();
        self.lp = vec![0.0; self.lines.len()];
        for side in &mut self.sides {
            side.time.set_time(120.0, self.sr);
            for s in [&mut side.fb, &mut side.mix, &mut side.depth, &mut side.polarity, &mut side.gain] {
                s.set_time(20.0, self.sr);
            }
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.lp.iter_mut().for_each(|v| *v = 0.0);
        self.lfo.reset();
        self.drift = 0.0;
        self.sides.iter_mut().for_each(DelaySide::snap);
        self.fresh = true;
        self.quiet = usize::MAX;
    }

    fn set_transport(&mut self, transport: &Transport) {
        let song = (transport.tempo, transport.denominator);
        if song != self.song {
            self.song = song;
            self.update_times();
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let silent = is_silent(io, frames, ch);
        let frames = frames_in(io, frames, ch);
        self.snap_fresh_notes(frames);
        if silent && self.at_rest() {
            // Silence stays silent, but the modulation goes on for the sound after it.
            let linked = self.p.on(DELAY_LINK);
            let [left_rate, right_rate] = self.sides.map(|s| s.rate);
            let inc = left_rate / self.sr;
            let apart = f64::from(right_rate - left_rate) / f64::from(self.sr);
            let back = f64::from(time_coef(RELINK_MS, self.sr));
            for _ in 0..frames {
                self.lfo.tick(inc);
                self.tick_drift(linked, apart, back);
            }
            return;
        }
        self.render(io, frames);
        let quiet = silent && self.lines.iter().all(|l| l.pushed_nothing(frames)) && self.lp.iter().all(|v| v.abs() < GONE);
        self.quiet = if quiet { self.quiet.saturating_add(frames) } else { 0 };
    }

    fn tail_samples(&self) -> usize {
        // Time for feedback to fall by 60 dB, on the side where that takes longer.
        let heard = if self.lines.len() == 1 { 1 } else { 2 };
        let tail = |(n, ms): (usize, f32)| {
            let fb = (self.p.v(self.side_params(n) + 1).abs() / 100.0).clamp(0.0, 0.99);
            let repeats = if fb < 1e-3 { 1.0 } else { (-60.0 / (20.0 * fb.log10())).min(500.0) + 1.0 };
            ms_to_samples(ms * repeats, self.sr) as usize
        };
        self.times().into_iter().enumerate().take(heard).map(tail).max().unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------------------------

static CHORUS_PARAMS: [ParamInfo; 6] = [
    log("rate", "Rate", 0.05, 5.0, 0.8, Unit::Hz),
    lin("depth", "Depth", 0.0, 100.0, 50.0, Unit::Percent),
    lin("delay", "Delay", 5.0, 30.0, 12.0, Unit::Ms),
    lin("feedback", "Feedback", 0.0, 90.0, 0.0, Unit::Percent),
    lin("mix", "Mix", 0.0, 100.0, 50.0, Unit::Percent),
    lin("spread", "Spread", 0.0, 100.0, 100.0, Unit::Percent),
];

pub static CHORUS_INFO: PluginInfo = PluginInfo {
    id: "chorus",
    name: "Chorus",
    short_name: "Chorus",
    category: Category::Modulation,
    params: &CHORUS_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

static FLANGER_PARAMS: [ParamInfo; 5] = [
    log("rate", "Rate", 0.02, 5.0, 0.25, Unit::Hz),
    lin("depth", "Depth", 0.0, 100.0, 70.0, Unit::Percent),
    lin("delay", "Delay", 0.1, 10.0, 2.0, Unit::Ms),
    lin("feedback", "Feedback", -95.0, 95.0, 50.0, Unit::Percent),
    lin("mix", "Mix", 0.0, 100.0, 50.0, Unit::Percent),
];

pub static FLANGER_INFO: PluginInfo = PluginInfo {
    id: "flanger",
    name: "Flanger",
    short_name: "Flanger",
    category: Category::Modulation,
    params: &FLANGER_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

#[derive(Clone, Copy, PartialEq)]
enum ModKind {
    Chorus,
    Flanger,
}

/// Modulated short delay used by both Chorus and Flanger.
pub struct ModFx {
    kind: ModKind,
    p: Params,
    sr: f32,
    lines: Vec<DelayLine>,
    fbs: Vec<f32>,
    lfo: Lfo,
    delay: Smoother,
    depth: Smoother,
    fb: Smoother,
    mix: Smoother,
    spread: Smoother,
    /// Nothing has played since the last reset, so the spread starts where it is set.
    fresh: bool,
    /// Frames in a row in which only silence came in and nothing that can be heard went round.
    quiet: usize,
}

impl ModFx {
    pub fn chorus() -> Self {
        Self::build(ModKind::Chorus)
    }

    pub fn flanger() -> Self {
        Self::build(ModKind::Flanger)
    }

    fn build(kind: ModKind) -> Self {
        let info = if kind == ModKind::Chorus { &CHORUS_INFO } else { &FLANGER_INFO };
        let mut m = Self {
            kind,
            p: Params::new(info.params),
            sr: 48_000.0,
            lines: Vec::new(),
            fbs: Vec::new(),
            lfo: Lfo::new(),
            delay: Smoother::new(0.0),
            depth: Smoother::new(0.0),
            fb: Smoother::new(0.0),
            mix: Smoother::new(0.0),
            spread: Smoother::new(0.25),
            fresh: true,
            quiet: 0,
        };
        m.update();
        m
    }

    fn update(&mut self) {
        self.delay.set(self.p.v(2));
        self.depth.set(self.p.v(1) / 100.0);
        self.fb.set(self.p.v(3) / 100.0);
        self.mix.set(self.p.v(4) / 100.0);
        if self.kind == ModKind::Chorus {
            self.spread.set(0.25 * self.p.v(5) / 100.0);
        }
    }

    /// Whether the echoes have ended and no setting is on its way: silence then only moves the sweep.
    fn at_rest(&self) -> bool {
        !self.fresh
            && self.quiet >= self.lines.iter().map(DelayLine::room).max().unwrap_or(0)
            && [&self.delay, &self.depth, &self.fb, &self.mix, &self.spread].into_iter().all(|s| s.is_still())
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let inc = self.p.v(0) / self.sr;
        if frames > 0 && std::mem::take(&mut self.fresh) {
            self.spread.snap();
        }
        for n in 0..frames {
            let spread = self.spread.next();
            let phase = self.lfo.tick(inc);
            let base = self.delay.next();
            let depth = self.depth.next();
            let fb = self.fb.next();
            let m = self.mix.next();
            for c in 0..ch {
                let (Some(buf), Some(line), Some(fbs)) = (io.get_mut(c), self.lines.get_mut(c), self.fbs.get_mut(c)) else { continue };
                let Some(x) = buf.get_mut(n) else { continue };
                let dry = if x.is_finite() { *x } else { 0.0 };
                let s = Lfo::sin_at(channel_phase(phase, c, spread));
                let ms = match self.kind {
                    // Up to ±6 ms of sweep around the base delay.
                    ModKind::Chorus => base + depth * 6.0 * 0.5 * (1.0 + s),
                    // Sweep from (1 - depth)·delay up to delay.
                    ModKind::Flanger => (base * (1.0 - depth * 0.5 * (1.0 - s))).max(0.05),
                };
                line.push(flush(dry + fb * *fbs));
                let y = line.read_cubic(ms_to_samples(ms, self.sr).max(2.0));
                *fbs = flush(y);
                *x = dry * (1.0 - m) + y * m;
            }
        }
    }
}

impl Plugin for ModFx {
    fn info(&self) -> &'static PluginInfo {
        if self.kind == ModKind::Chorus { &CHORUS_INFO } else { &FLANGER_INFO }
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if self.p.set(id, value).is_some() {
            self.update();
            true
        } else {
            false
        }
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        let max = ms_to_samples(45.0, self.sr) as usize + 8;
        self.lines = (0..sane_channels(channels))
            .map(|_| {
                let mut d = DelayLine::default();
                d.allocate(max);
                d
            })
            .collect();
        self.fbs = vec![0.0; self.lines.len()];
        for s in [&mut self.delay, &mut self.depth, &mut self.fb, &mut self.mix, &mut self.spread] {
            s.set_time(30.0, self.sr);
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.fbs.iter_mut().for_each(|v| *v = 0.0);
        self.lfo.reset();
        for s in [&mut self.delay, &mut self.depth, &mut self.fb, &mut self.mix] {
            s.snap();
        }
        self.fresh = true;
        self.quiet = usize::MAX;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let silent = is_silent(io, frames, ch);
        let frames = frames_in(io, frames, ch);
        if silent && self.at_rest() {
            // Silence stays silent, but the sweep goes on for the sound after it.
            let inc = self.p.v(0) / self.sr;
            (0..frames).for_each(|_| {
                self.lfo.tick(inc);
            });
            return;
        }
        self.render(io, frames);
        let quiet = silent && self.lines.iter().all(|l| l.pushed_nothing(frames)) && self.fbs.iter().all(|v| v.abs() < GONE);
        self.quiet = if quiet { self.quiet.saturating_add(frames) } else { 0 };
    }

    fn tail_samples(&self) -> usize {
        // Time for feedback to fall by 60 dB at the longest delay of the sweep, as for the delay
        // above; never shorter than the 200 ms this used to report.
        let longest = match self.kind {
            ModKind::Chorus => self.p.v(2) + self.p.v(1) / 100.0 * 6.0,
            ModKind::Flanger => self.p.v(2),
        };
        let fb = (self.p.v(3).abs() / 100.0).clamp(0.0, 0.99);
        let repeats = if fb < 1e-3 { 1.0 } else { (-60.0 / (20.0 * fb.log10())).min(500.0) + 1.0 };
        ms_to_samples((longest * repeats).max(200.0), self.sr) as usize
    }
}

// ---------------------------------------------------------------------------------------------

const STAGE_CHOICES: &[&str] = &["2", "4", "6", "8", "12"];
const STAGE_COUNTS: [usize; 5] = [2, 4, 6, 8, 12];
const MAX_STAGES: usize = 12;

static PHASER_PARAMS: [ParamInfo; 6] = [
    log("rate", "Rate", 0.02, 5.0, 0.5, Unit::Hz),
    lin("depth", "Depth", 0.0, 100.0, 70.0, Unit::Percent),
    choice("stages", "Stages", STAGE_CHOICES, 2),
    lin("feedback", "Feedback", -95.0, 95.0, 40.0, Unit::Percent),
    log("center", "Center", 100.0, 4000.0, 800.0, Unit::Hz),
    lin("mix", "Mix", 0.0, 100.0, 50.0, Unit::Percent),
];

pub static PHASER_INFO: PluginInfo = PluginInfo {
    id: "phaser",
    name: "Phaser",
    short_name: "Phaser",
    category: Category::Modulation,
    params: &PHASER_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// Cascade of modulated first-order allpasses with feedback.
pub struct Phaser {
    p: Params,
    sr: f32,
    ch: usize,
    z: Vec<[f32; MAX_STAGES]>,
    fbs: Vec<f32>,
    lfo: Lfo,
    depth: Smoother,
    fb: Smoother,
    center: Smoother,
    mix: Smoother,
    stages: Switch,
    /// The last block was silent and left nothing that can be heard.
    quiet: bool,
}

impl Default for Phaser {
    fn default() -> Self {
        Self::new()
    }
}

impl Phaser {
    pub fn new() -> Self {
        let mut p = Self {
            p: Params::new(&PHASER_PARAMS),
            sr: 48_000.0,
            ch: 0,
            z: Vec::new(),
            fbs: Vec::new(),
            lfo: Lfo::new(),
            depth: Smoother::new(0.0),
            fb: Smoother::new(0.0),
            center: Smoother::new(800.0),
            mix: Smoother::new(0.0),
            stages: Switch::new(),
            quiet: false,
        };
        p.update();
        p
    }

    fn update(&mut self) {
        self.depth.set(self.p.v(1) / 100.0);
        self.fb.set(self.p.v(3) / 100.0);
        self.center.set(self.p.v(4));
        self.mix.set(self.p.v(5) / 100.0);
    }

    fn wanted_stages(&self) -> usize {
        STAGE_COUNTS.get(self.p.choice(2)).copied().unwrap_or(6)
    }

    /// Whether nothing rings and no setting is on its way: silence then only moves the sweep.
    fn at_rest(&self) -> bool {
        self.quiet
            && self.stages.fade_left(self.wanted_stages()) == 0
            && [&self.depth, &self.fb, &self.center, &self.mix].into_iter().all(|s| s.is_still())
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let inc = self.p.v(0) / self.sr;
        let stages = self.wanted_stages();
        let nyq = self.sr * 0.45;
        for n in 0..frames {
            if self.stages.follow(stages) {
                // The stages that join in hold old sound.
                self.z.iter_mut().flat_map(|z| z.iter_mut().skip(self.stages.from)).for_each(|zi| *zi = 0.0);
            }
            let switch = self.stages;
            let phase = self.lfo.tick(inc);
            let depth = self.depth.next();
            let fb = self.fb.next();
            let center = self.center.next();
            let m = self.mix.next();
            for c in 0..ch {
                let (Some(buf), Some(z), Some(fbs)) = (io.get_mut(c), self.z.get_mut(c), self.fbs.get_mut(c)) else { continue };
                let Some(x) = buf.get_mut(n) else { continue };
                let dry = if x.is_finite() { *x } else { 0.0 };
                let s = Lfo::sin_at(channel_phase(phase, c, 0.25));
                let f = (center * 2f32.powf(2.0 * depth * s)).clamp(20.0, nyq);
                let t = (std::f32::consts::PI * f / self.sr).tan();
                let a = (t - 1.0) / (t + 1.0);
                let mut y = dry + fb * *fbs;
                let mut leaving = y;
                for (k, zi) in z.iter_mut().take(switch.from.max(switch.to)).enumerate() {
                    if k == switch.from.min(switch.to) {
                        leaving = y;
                    }
                    let out = a * y + *zi;
                    *zi = flush(y - a * out);
                    y = out;
                }
                if switch.fading() {
                    // `leaving` is the sound after the shorter chain, `y` after the longer one.
                    y = if switch.from < switch.to { switch.mix(leaving, y) } else { switch.mix(y, leaving) };
                }
                *fbs = flush(y);
                *x = dry * (1.0 - m) + y * m;
            }
        }
    }
}

impl Plugin for Phaser {
    param_plumbing!(PHASER_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.z = vec![[0.0; MAX_STAGES]; self.ch];
        self.fbs = vec![0.0; self.ch];
        self.stages.prepare(self.sr);
        for s in [&mut self.depth, &mut self.fb, &mut self.center, &mut self.mix] {
            s.set_time(30.0, self.sr);
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.z.iter_mut().for_each(|z| *z = [0.0; MAX_STAGES]);
        self.stages.reset();
        self.fbs.iter_mut().for_each(|v| *v = 0.0);
        self.lfo.reset();
        for s in [&mut self.depth, &mut self.fb, &mut self.center, &mut self.mix] {
            s.snap();
        }
        // The next block picks the number of stages.
        self.quiet = false;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let silent = is_silent(io, frames, ch);
        if silent && self.at_rest() {
            // Silence stays silent, but the sweep goes on for the sound after it.
            let inc = self.p.v(0) / self.sr;
            (0..frames_in(io, frames, ch)).for_each(|_| {
                self.lfo.tick(inc);
            });
            return;
        }
        self.render(io, frames);
        // The stages that left keep what they held, unheard.
        let stages = self.stages.from.max(self.stages.to);
        self.quiet = silent && self.z.iter().flat_map(|z| z.iter().take(stages)).chain(&self.fbs).all(|v| v.abs() < GONE);
    }

    fn tail_samples(&self) -> usize {
        ms_to_samples(100.0, self.sr) as usize
    }
}

// ---------------------------------------------------------------------------------------------

const RING_EFFECTS: &[&str] = &["Ring", "Frequency Mod", "Resonator +", "Resonator -"];
const RING_SOURCES: &[&str] = &["LFO", "Envelope", "Sample & Hold"];
const RING_MIN_HZ: f32 = 20.0;
/// Octaves the frequency moves at full modulation depth.
const RING_MOD_OCTAVES: f32 = 2.0;
/// Peak delay swing of Frequency Mod.
const RING_FM_SWING_MS: f32 = 1.0;
/// Sample-and-hold noise seed (the same sequence after every reset).
const RING_SEED: u32 = 0x5EED_1234;

static RING_PARAMS: [ParamInfo; 7] = [
    choice("effect", "Effect", RING_EFFECTS, 0),
    log("frequency", "Frequency", RING_MIN_HZ, 5000.0, 440.0, Unit::Hz),
    lin("resonance", "Resonance", 0.0, 95.0, 50.0, Unit::Percent),
    choice("mod_source", "Mod Source", RING_SOURCES, 0),
    log("mod_rate", "Mod Rate", 0.05, 20.0, 1.0, Unit::Hz),
    lin("mod_depth", "Mod Depth", 0.0, 100.0, 0.0, Unit::Percent),
    lin("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
];

pub static RING_INFO: PluginInfo = PluginInfo {
    id: "ring_mod",
    name: "Ring Modulator",
    short_name: "RingMod",
    category: Category::Modulation,
    params: &RING_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// Ring modulation, frequency modulation and positive or negative comb resonators, with the
/// frequency moved by an LFO, an envelope follower or a sample-and-hold source.
///
/// - Ring multiplies the input by a sine carrier at the frequency.
/// - Frequency Mod reads the input through a delay that the carrier swings by ±1 ms.
/// - Resonator + and Resonator - feed the output back after one period of the frequency, with
///   a positive or a negative sign. The output is scaled by `1 - resonance`, so the peak gain at
///   resonance is unity.
///
/// At 100 % depth the modulation moves the frequency by up to two octaves either way. The
/// envelope follower moves it up only.
pub struct RingMod {
    p: Params,
    sr: f32,
    lines: Vec<DelayLine>,
    lfo: Lfo,
    rng: Rng,
    carrier: f32,
    env: f32,
    env_attack: f32,
    env_release: f32,
    held: f32,
    hold_left: usize,
    effect: Switch,
    /// Always the input alone, so the next effect starts on what came before it and not on silence,
    /// and never on the edge where an effect's own feedback gave way to the input.
    spare: Vec<DelayLine>,
    /// The delay lines of the effect a switch is leaving, until the fade ends.
    leaving: Vec<DelayLine>,
    freq: Smoother,
    res: Smoother,
    depth: Smoother,
    mix: Smoother,
}

impl Default for RingMod {
    fn default() -> Self {
        Self::new()
    }
}

impl RingMod {
    pub fn new() -> Self {
        let mut r = Self {
            p: Params::new(&RING_PARAMS),
            sr: 48_000.0,
            lines: Vec::new(),
            lfo: Lfo::new(),
            rng: Rng::new(RING_SEED),
            carrier: 0.0,
            env: 0.0,
            env_attack: 0.0,
            env_release: 0.0,
            held: 0.0,
            hold_left: 0,
            effect: Switch::new(),
            spare: Vec::new(),
            leaving: Vec::new(),
            freq: Smoother::new(440.0),
            res: Smoother::new(0.0),
            depth: Smoother::new(0.0),
            mix: Smoother::new(1.0),
        };
        r.update();
        r
    }

    fn update(&mut self) {
        self.freq.set(self.p.v(1));
        self.res.set(self.p.v(2) / 100.0);
        self.depth.set(self.p.v(5) / 100.0);
        self.mix.set(self.p.v(6) / 100.0);
    }

    /// Samples in one period of the lowest frequency the modulation can reach.
    fn longest_period(&self) -> f32 {
        self.sr / (self.p.v(1) * 2f32.powf(-RING_MOD_OCTAVES * self.p.v(5) / 100.0)).max(1.0)
    }
}

impl Plugin for RingMod {
    param_plumbing!(RING_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        let comb = self.sr / (RING_MIN_HZ * 2f32.powf(-RING_MOD_OCTAVES));
        let max = comb.max(ms_to_samples(2.0 * RING_FM_SWING_MS, self.sr)) as usize + 8;
        self.lines = (0..sane_channels(channels))
            .map(|_| {
                let mut d = DelayLine::default();
                d.allocate(max);
                d
            })
            .collect();
        self.spare = self.lines.clone();
        self.leaving = self.lines.clone();
        self.effect.prepare(self.sr);
        self.env_attack = time_coef(5.0, self.sr);
        self.env_release = time_coef(100.0, self.sr);
        for s in [&mut self.freq, &mut self.res, &mut self.depth, &mut self.mix] {
            s.set_time(20.0, self.sr);
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.lines.iter_mut().chain(&mut self.spare).chain(&mut self.leaving).for_each(DelayLine::clear);
        self.lfo.reset();
        self.rng = Rng::new(RING_SEED);
        self.carrier = 0.0;
        self.env = 0.0;
        self.held = 0.0;
        self.hold_left = 0;
        self.effect.reset();
        for s in [&mut self.freq, &mut self.res, &mut self.depth, &mut self.mix] {
            s.snap();
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let effect = self.p.choice(0);
        let source = self.p.choice(3);
        let rate = self.p.v(4);
        let inc = rate / self.sr;
        let hold = ((self.sr / rate.max(0.05)) as usize).max(1);
        let nyq = self.sr * 0.45;
        let swing = ms_to_samples(RING_FM_SWING_MS, self.sr);
        for n in 0..frames {
            if self.effect.follow(effect) {
                // The effect that was playing fades out on its own lines; the new one starts on the input.
                std::mem::swap(&mut self.lines, &mut self.leaving);
                for (line, spare) in self.lines.iter_mut().zip(&self.spare) {
                    line.copy_from(spare);
                }
            }
            let switch = self.effect;
            let level = io.iter().take(ch).filter_map(|b| b.get(n)).filter(|x| x.is_finite()).fold(0.0f32, |m, x| m.max(x.abs()));
            let k = if level > self.env { self.env_attack } else { self.env_release };
            self.env = flush(level + (self.env - level) * k);
            let lfo = Lfo::sin_at(self.lfo.tick(inc));
            let m = match source {
                1 => self.env.min(1.0),
                2 => {
                    if self.hold_left == 0 {
                        self.held = self.rng.bipolar();
                        self.hold_left = hold;
                    }
                    self.hold_left -= 1;
                    self.held
                }
                _ => lfo,
            };
            let f = (self.freq.next() * 2f32.powf(RING_MOD_OCTAVES * self.depth.next() * m)).clamp(1.0, nyq);
            let fb = self.res.next();
            let mix = self.mix.next();
            self.carrier += f / self.sr;
            if self.carrier >= 1.0 {
                self.carrier -= 1.0;
            }
            let carrier = Lfo::sin_at(self.carrier);
            let period = self.sr / f;
            // `rise` lets a resonator's feedback come in with the fade: all at once, it would step a period later.
            let play = |effect: usize, rise: f32, dry: f32, line: &mut DelayLine| match effect {
                1 => {
                    line.push(dry);
                    line.read_cubic(2.0 + swing * (1.0 + carrier))
                }
                2 | 3 => {
                    let sign = if effect == 2 { 1.0 } else { -1.0 };
                    let y = flush(dry + sign * fb * rise * line.read_cubic(period));
                    line.push(y);
                    y * (1.0 - fb)
                }
                _ => dry * carrier,
            };
            for c in 0..ch {
                let (Some(buf), Some(line), Some(spare), Some(leaving)) =
                    (io.get_mut(c), self.lines.get_mut(c), self.spare.get_mut(c), self.leaving.get_mut(c))
                else {
                    continue;
                };
                let Some(x) = buf.get_mut(n) else { continue };
                let dry = if x.is_finite() { *x } else { 0.0 };
                let mut wet = play(switch.to, switch.level, dry, line);
                if switch.fading() {
                    wet = switch.mix(play(switch.from, 1.0, dry, leaving), wet);
                }
                spare.push(dry);
                *x = dry * (1.0 - mix) + wet * mix;
            }
        }
    }

    fn tail_samples(&self) -> usize {
        let effect = self.p.choice(0);
        let tail = match effect {
            1 => ms_to_samples(2.0 * RING_FM_SWING_MS, self.sr) as usize + 4,
            2 | 3 => {
                // Time for the feedback to fall by 60 dB at the longest period the modulation reaches.
                let fb = (self.p.v(2) / 100.0).clamp(0.0, 0.99);
                let repeats = if fb < 1e-3 { 1.0 } else { (-60.0 / (20.0 * fb.log10())).min(500.0) + 1.0 };
                (self.longest_period() * repeats) as usize
            }
            _ => 0,
        };
        // The effect being left still sounds until its fade is over, and a second change waits for
        // the first fade and then fades on its own.
        tail.saturating_add(self.effect.fade_left(effect))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::rest_tests::rests_once_the_tail_has_ended;

    #[test]
    fn a_chorus_or_flanger_resting_on_silence_does_not_change_the_sound() {
        for new in [ModFx::chorus, ModFx::flanger] {
            rests_once_the_tail_has_ended(new, ModFx::render, ModFx::at_rest, &[]);
        }
    }

    #[test]
    fn a_delay_resting_after_its_echoes_does_not_change_the_sound() {
        let short = [("time", 20.0), ("feedback", 30.0), ("note", 0.0), ("right_time", 20.0), ("right_feedback", 30.0), ("right_note", 0.0)];
        rests_once_the_tail_has_ended(ModDelay::new, ModDelay::render, ModDelay::at_rest, &short);
    }

    #[test]
    fn a_phaser_resting_on_silence_does_not_change_the_sound() {
        rests_once_the_tail_has_ended(Phaser::new, Phaser::render, Phaser::at_rest, &[]);
    }

    #[test]
    fn a_phaser_rests_after_a_change_to_fewer_stages() {
        let mut p = Phaser::new();
        p.prepare(48_000.0, 256, 1);
        p.set_param("stages", STAGE_COUNTS.len() as f32 - 1.0);
        let play = |p: &mut Phaser, level: f32, blocks: usize| {
            for block in 0..blocks {
                let mut io = vec![(0..256).map(|n| level * ((block * 256 + n) as f32 * 0.05).sin()).collect()];
                p.process(&mut io, 256);
            }
        };
        play(&mut p, 0.8, 50);
        p.set_param("stages", 0.0);
        play(&mut p, 0.8, 50);
        assert!(p.z[0][MAX_STAGES - 1].abs() > GONE, "a stage that left holds something");
        play(&mut p, 0.0, 2_000);
        assert!(p.at_rest());
    }

    /// Without depth the sine is left out: the sound is that of a depth too small to matter.
    #[test]
    fn a_delay_without_depth_sounds_as_with_the_least_depth() {
        let (mut a, mut b) = (ModDelay::new(), ModDelay::new());
        for d in [&mut a, &mut b] {
            d.prepare(48_000.0, 256, 2);
            d.set_param("time", 20.0);
        }
        for side in &mut b.sides {
            side.depth = Smoother::new(1.0e-30);
        }
        for k in 0..200usize {
            let mut x: Vec<Vec<f32>> =
                (0..2).map(|c| (0..256).map(|n| ((k * 256 + n) as f32 * (0.03 + 0.1 * c as f32)).sin() * 0.5).collect()).collect();
            let mut y = x.clone();
            a.process(&mut x, 256);
            b.process(&mut y, 256);
            assert_eq!(x, y, "block {k}");
        }
    }
}
