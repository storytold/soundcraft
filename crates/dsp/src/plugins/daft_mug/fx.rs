//! A pad's effects: saturation and bitcrusher before its equalizer, chorus and delay after it.

use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SatMode {
    #[default]
    Off,
    Soft,
    Hard,
    Tube,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct FxParams {
    pub saturation: SatMode,
    pub drive_db: f32,
    pub out_db: f32,
    pub sat_mix: f32,
    pub crush_bits: f32,
    pub crush_rate: f32,
    pub crush_mix: f32,
    pub chorus_mix: f32,
    pub chorus_hz: f32,
    pub chorus_depth: f32,
    pub delay_mix: f32,
    pub delay_ms: f32,
    pub feedback: f32,
    pub ping_pong: bool,
}

impl Default for FxParams {
    fn default() -> Self {
        Self {
            saturation: SatMode::Off,
            drive_db: 6.0,
            out_db: 0.0,
            sat_mix: 1.0,
            crush_bits: 16.0,
            crush_rate: 1.0,
            crush_mix: 0.0,
            chorus_mix: 0.0,
            chorus_hz: 0.8,
            chorus_depth: 0.5,
            delay_mix: 0.0,
            delay_ms: 250.0,
            feedback: 0.35,
            ping_pong: false,
        }
    }
}

impl FxParams {
    /// How long the effects sound after the last of the sample, in seconds.
    pub(super) fn tail(&self) -> f32 {
        let mut t = 0f32;
        if self.delay_mix > 0.0 {
            let fb = self.feedback.clamp(0.0, 0.95);
            let repeats = if fb < 0.01 { 1.0 } else { (1.0 + 0.001f32.ln() / fb.ln()).min(60.0) };
            t = t.max((repeats * self.delay_ms * 0.001).min(60.0));
        }
        if self.chorus_mix > 0.0 { t.max(0.1) } else { t }
    }
}

const MAX_DELAY_SECS: f64 = 1.0;
const CHORUS_SECS: f64 = 0.05;
/// A mix this close to where it is going is there.
const NEAR: f64 = 1.0e-4;

fn gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A mix on its way to its setting.
fn approach(mix: &mut f64, target: f64, coef: f64) {
    *mix += (target - *mix) * coef;
    if (target - *mix).abs() < NEAR {
        *mix = target;
    }
}

/// A stereo delay line.
#[derive(Default)]
struct Line {
    l: Vec<f32>,
    r: Vec<f32>,
    pos: usize,
    dirty: bool,
}

impl Line {
    fn size(&mut self, frames: usize) {
        self.l = vec![0.0; frames];
        self.r = vec![0.0; frames];
        self.pos = 0;
        self.dirty = false;
    }

    fn clear(&mut self) {
        self.l.fill(0.0);
        self.r.fill(0.0);
        self.dirty = false;
    }

    /// The value `back` frames ago, between two when that is not whole.
    fn tap(line: &[f32], pos: usize, back: f64) -> f32 {
        let len = line.len();
        let mut at = pos as f64 - back;
        while at < 0.0 {
            at += len as f64;
        }
        let i = at as usize;
        let part = at - i as f64;
        let v = |i: usize| f64::from(line.get(i).copied().unwrap_or(0.0));
        (v(i) * (1.0 - part) + v((i + 1) % len.max(1)) * part) as f32
    }

    fn put(&mut self, l: f32, r: f32) {
        if let (Some(a), Some(b)) = (self.l.get_mut(self.pos), self.r.get_mut(self.pos)) {
            *a = l;
            *b = r;
        }
        self.dirty = true;
    }

    fn step(&mut self) {
        self.pos = (self.pos + 1) % self.l.len().max(1);
    }
}

pub(super) struct PadFx {
    sr: f64,
    coef: f64,
    target: FxParams,
    sat_mix: f64,
    crush_mix: f64,
    chorus_mix: f64,
    delay_mix: f64,
    delay: f64,
    drive: f64,
    out: f64,
    started: bool,
    held: [f64; 2],
    crush_phase: f64,
    chorus: Line,
    echo: Line,
    lfo: f64,
}

impl PadFx {
    pub(super) fn new() -> Self {
        Self {
            sr: 48_000.0,
            coef: 0.01,
            target: FxParams::default(),
            sat_mix: 0.0,
            crush_mix: 0.0,
            chorus_mix: 0.0,
            delay_mix: 0.0,
            delay: 0.0,
            drive: 1.0,
            out: 1.0,
            started: false,
            held: [0.0; 2],
            crush_phase: 0.0,
            chorus: Line::default(),
            echo: Line::default(),
            lfo: 0.0,
        }
    }

    pub(super) fn prepare(&mut self, sr: f64) {
        self.sr = sr;
        self.coef = 1.0 - (-1.0 / (0.010 * sr)).exp();
        self.echo.size((MAX_DELAY_SECS * sr) as usize + 8);
        self.chorus.size((CHORUS_SECS * sr) as usize + 8);
        self.reset();
    }

    pub(super) fn needs_reset(&self) -> bool {
        self.started || self.echo.dirty || self.chorus.dirty
    }

    pub(super) fn reset(&mut self) {
        // Clearing a second of delay takes a while: only when something is in it.
        for line in [&mut self.echo, &mut self.chorus] {
            if line.dirty {
                line.clear();
            }
            line.pos = 0;
        }
        self.lfo = 0.0;
        self.held = [0.0; 2];
        self.crush_phase = 0.0;
        self.sat_mix = 0.0;
        self.crush_mix = 0.0;
        self.chorus_mix = 0.0;
        self.delay_mix = 0.0;
        self.started = false;
    }

    pub(super) fn set(&mut self, p: &FxParams) {
        self.target = FxParams {
            drive_db: p.drive_db.clamp(0.0, 24.0),
            crush_bits: p.crush_bits.clamp(1.0, 16.0),
            crush_rate: p.crush_rate.clamp(1.0, 32.0),
            delay_ms: p.delay_ms.clamp(10.0, (MAX_DELAY_SECS * 1000.0) as f32),
            feedback: p.feedback.clamp(0.0, 0.95),
            ..*p
        };
        if !self.started {
            self.drive = gain(f64::from(self.target.drive_db));
            self.out = gain(f64::from(self.target.out_db));
            self.delay = f64::from(self.target.delay_ms) * 0.001 * self.sr;
            self.started = true;
        }
    }

    fn shape(mode: SatMode, x: f32) -> f32 {
        match mode {
            SatMode::Soft => x.tanh(),
            SatMode::Hard => (x * 1.5).clamp(-1.0, 1.0),
            SatMode::Tube => (x + 0.25).tanh() - 0.25f32.tanh(),
            SatMode::Off => x,
        }
    }

    /// Saturation, then bitcrusher.
    pub(super) fn before(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mode = self.target.saturation;
        let sat = if mode == SatMode::Off { 0.0 } else { f64::from(self.target.sat_mix) };
        let crush = f64::from(self.target.crush_mix);
        if sat <= 0.0 && self.sat_mix < NEAR && crush <= 0.0 && self.crush_mix < NEAR {
            self.sat_mix = 0.0;
            self.crush_mix = 0.0;
            return;
        }
        let (drive, out) = (gain(f64::from(self.target.drive_db)), gain(f64::from(self.target.out_db)));
        let levels = (f64::from(self.target.crush_bits) - 1.0).exp2();
        let step = 1.0 / f64::from(self.target.crush_rate);
        for (l, r) in l.iter_mut().zip(r) {
            approach(&mut self.sat_mix, sat, self.coef);
            approach(&mut self.crush_mix, crush, self.coef);
            self.drive += (drive - self.drive) * self.coef;
            self.out += (out - self.out) * self.coef;
            if self.sat_mix > NEAR {
                let (d, o, m) = (self.drive as f32, self.out as f32, self.sat_mix as f32);
                *l += (Self::shape(mode, *l * d) * o - *l) * m;
                *r += (Self::shape(mode, *r * d) * o - *r) * m;
            }
            if self.crush_mix > NEAR {
                self.crush_phase += step;
                if self.crush_phase >= 1.0 {
                    self.crush_phase -= 1.0;
                    self.held = [*l, *r].map(|x| (f64::from(x) * levels).round() / levels);
                }
                let m = self.crush_mix as f32;
                *l += (self.held[0] as f32 - *l) * m;
                *r += (self.held[1] as f32 - *r) * m;
            }
        }
    }

    /// Chorus, then delay.
    pub(super) fn after(&mut self, l: &mut [f32], r: &mut [f32]) {
        let (chorus, delay) = (f64::from(self.target.chorus_mix), f64::from(self.target.delay_mix));
        let chorus_on = chorus > 0.0 || self.chorus_mix > NEAR;
        let delay_on = delay > 0.0 || self.delay_mix > NEAR || self.echo.dirty;
        if !chorus_on && self.chorus.dirty {
            self.chorus.clear();
            self.chorus_mix = 0.0;
        }
        if chorus_on {
            self.chorus(l, r, chorus);
        }
        if delay_on {
            self.echo(l, r, delay);
        }
        if delay <= 0.0 && self.delay_mix < NEAR && self.echo.dirty {
            self.echo.clear();
            self.delay_mix = 0.0;
        }
    }

    fn chorus(&mut self, l: &mut [f32], r: &mut [f32], target: f64) {
        let step = f64::from(self.target.chorus_hz) / self.sr;
        let centre = 0.012 * self.sr;
        let depth = f64::from(self.target.chorus_depth) * 0.008 * self.sr;
        for (l, r) in l.iter_mut().zip(r) {
            approach(&mut self.chorus_mix, target, self.coef);
            self.chorus.put(*l, *r);
            self.lfo += step;
            if self.lfo >= 1.0 {
                self.lfo -= 1.0;
            }
            let turn = 2.0 * PI * self.lfo;
            let pos = self.chorus.pos;
            let wet_l = Line::tap(&self.chorus.l, pos, centre + turn.sin() * depth);
            let wet_r = Line::tap(&self.chorus.r, pos, centre + (turn + 0.5 * PI).sin() * depth);
            let m = self.chorus_mix as f32;
            *l = *l * (1.0 - 0.5 * m) + wet_l * m * 0.7;
            *r = *r * (1.0 - 0.5 * m) + wet_r * m * 0.7;
            self.chorus.step();
        }
    }

    fn echo(&mut self, l: &mut [f32], r: &mut [f32], target: f64) {
        let time = f64::from(self.target.delay_ms) * 0.001 * self.sr;
        let fb = self.target.feedback;
        for (l, r) in l.iter_mut().zip(r) {
            approach(&mut self.delay_mix, target, self.coef);
            // A slow glide, so a time that is automated does not crackle.
            self.delay += (time - self.delay) * (self.coef * 0.1);
            let pos = self.echo.pos;
            let tl = Line::tap(&self.echo.l, pos, self.delay);
            let tr = Line::tap(&self.echo.r, pos, self.delay);
            if self.target.ping_pong {
                self.echo.put(quiet(0.5 * (*l + *r) + tr * fb), quiet(tl * fb));
            } else {
                self.echo.put(quiet(*l + tl * fb), quiet(*r + tr * fb));
            }
            let m = self.delay_mix as f32;
            *l += tl * m;
            *r += tr * m;
            self.echo.step();
        }
    }
}

/// Repeats that have died away are silence, and a value that is no number is not kept going round.
fn quiet(x: f32) -> f32 {
    if x.abs() < 1.0e-20 || !x.is_finite() { 0.0 } else { x }
}
