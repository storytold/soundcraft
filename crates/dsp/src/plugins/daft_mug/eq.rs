//! A pad's equalizer: four bands of RBJ biquads, each static or following the level in its band.

use super::params::BANDS;
use std::f64::consts::PI;

/// What a band is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EqType {
    #[default]
    Bell,
    LowShelf,
    HighShelf,
    HighPass,
    LowPass,
}

impl EqType {
    /// The kind a choice parameter's value stands for.
    pub fn of(value: f32) -> Self {
        match value.round().max(0.0) as usize {
            1 => Self::LowShelf,
            2 => Self::HighShelf,
            3 => Self::HighPass,
            4 => Self::LowPass,
            _ => Self::Bell,
        }
    }
}

/// One band as it is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EqBand {
    pub on: bool,
    pub kind: EqType,
    pub freq: f32,
    pub gain_db: f32,
    pub q: f32,
    /// 0 off, 1 compress, 2 expand.
    pub dynamics: u8,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub knee_db: f32,
    pub range_db: f32,
}

impl Default for EqBand {
    fn default() -> Self {
        Self {
            on: true,
            kind: EqType::Bell,
            freq: 1000.0,
            gain_db: 0.0,
            q: 1.0,
            dynamics: 0,
            threshold_db: -24.0,
            ratio: 4.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            knee_db: 6.0,
            range_db: 12.0,
        }
    }
}

impl EqBand {
    /// Whether the band does nothing.
    fn neutral(&self) -> bool {
        !self.on || (!matches!(self.kind, EqType::HighPass | EqType::LowPass) && self.gain_db.abs() < 0.005)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct EqParams {
    pub on: bool,
    /// The band listened to alone. Not a setting: it is never saved.
    pub solo: Option<usize>,
    pub bands: [EqBand; BANDS],
}

/// How much of its gain a dynamic band applies at a level in it: 0 to 1, always 1 for a static one.
fn dynamic_amount(b: &EqBand, level_db: f32) -> f32 {
    if b.dynamics == 0 {
        return 1.0;
    }
    let knee = b.knee_db.max(0.0);
    let over = if b.dynamics == 1 { level_db - b.threshold_db } else { b.threshold_db - level_db };
    let soft = if knee < 1.0e-3 {
        over.max(0.0)
    } else if over <= -0.5 * knee {
        0.0
    } else if over >= 0.5 * knee {
        over
    } else {
        (over + 0.5 * knee) * (over + 0.5 * knee) / (2.0 * knee)
    };
    let x = soft * (1.0 - 1.0 / b.ratio.max(1.0));
    (x / b.range_db.max(0.1)).clamp(0.0, 1.0)
}

#[derive(Debug, Clone, Copy)]
struct Coeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

fn design(band: &EqBand, sr: f64) -> Coeffs {
    let f = f64::from(band.freq).clamp(10.0, sr * 0.45);
    let q = f64::from(band.q).clamp(0.05, 20.0);
    let w0 = 2.0 * PI * f / sr;
    let (sn, cs) = (w0.sin(), w0.cos());
    let alpha = sn / (2.0 * q);
    let a = 10f64.powf(f64::from(band.gain_db).clamp(-36.0, 36.0) / 40.0);
    let s = 2.0 * a.sqrt() * alpha;
    let (b0, b1, b2, a0, a1, a2) = match band.kind {
        EqType::Bell => (1.0 + alpha * a, -2.0 * cs, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cs, 1.0 - alpha / a),
        EqType::LowShelf => (
            a * ((a + 1.0) - (a - 1.0) * cs + s),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cs),
            a * ((a + 1.0) - (a - 1.0) * cs - s),
            (a + 1.0) + (a - 1.0) * cs + s,
            -2.0 * ((a - 1.0) + (a + 1.0) * cs),
            (a + 1.0) + (a - 1.0) * cs - s,
        ),
        EqType::HighShelf => (
            a * ((a + 1.0) + (a - 1.0) * cs + s),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cs),
            a * ((a + 1.0) + (a - 1.0) * cs - s),
            (a + 1.0) - (a - 1.0) * cs + s,
            2.0 * ((a - 1.0) - (a + 1.0) * cs),
            (a + 1.0) - (a - 1.0) * cs - s,
        ),
        EqType::HighPass => ((1.0 + cs) * 0.5, -(1.0 + cs), (1.0 + cs) * 0.5, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
        EqType::LowPass => ((1.0 - cs) * 0.5, 1.0 - cs, (1.0 - cs) * 0.5, 1.0 + alpha, -2.0 * cs, 1.0 - alpha),
    };
    Coeffs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
}

/// What the bands do to a level at `freq`, in dB, at a sample rate: the curve the window draws, dynamics at full.
pub fn response_db(bands: &[EqBand], freq: f32, sample_rate: f32) -> f32 {
    let sr = f64::from(sample_rate.max(8000.0));
    let w = 2.0 * PI * f64::from(freq).clamp(1.0, sr * 0.5) / sr;
    let (c1, s1, c2, s2) = (w.cos(), -w.sin(), (2.0 * w).cos(), -(2.0 * w).sin());
    let total: f64 = bands
        .iter()
        .filter(|b| !b.neutral())
        .map(|b| {
            let c = design(b, sr);
            let num = (c.b0 + c.b1 * c1 + c.b2 * c2).hypot(c.b1 * s1 + c.b2 * s2);
            let den = (1.0 + c.a1 * c1 + c.a2 * c2).hypot(c.a1 * s1 + c.a2 * s2);
            20.0 * (num / den.max(1.0e-12)).max(1.0e-9).log10()
        })
        .sum();
    total as f32
}

#[derive(Debug, Clone, Copy)]
struct Band {
    target: EqBand,
    kind: EqType,
    det: [f64; 2],
    env_db: f64,
    freq_log2: f64,
    gain_db: f64,
    q_log2: f64,
    /// 0 passes the sound by, 1 is the band in full.
    mix: f64,
    mix_target: f64,
    z: [[f64; 2]; 2],
    started: bool,
    ringing: bool,
}

impl Band {
    fn new() -> Self {
        Self {
            target: EqBand::default(),
            kind: EqType::Bell,
            det: [0.0; 2],
            env_db: -120.0,
            freq_log2: 10.0,
            gain_db: 0.0,
            q_log2: 0.0,
            mix: 0.0,
            mix_target: 0.0,
            z: [[0.0; 2]; 2],
            started: false,
            ringing: false,
        }
    }

    fn aim(&mut self, target: EqBand, on: bool) {
        self.target = target;
        let wanted = on && !target.neutral();
        self.mix_target = f64::from(u8::from(wanted));
        if !self.started {
            // Starts on the setting, with no glide from a default.
            self.kind = target.kind;
            self.freq_log2 = freq_log2(&target);
            self.gain_db = f64::from(target.gain_db * dynamic_amount(&target, -120.0));
            self.det = [0.0; 2];
            self.env_db = -120.0;
            self.q_log2 = q_log2(&target);
            self.started = true;
        }
        // Another kind cannot be reached by gliding: the band fades out, changes, and fades in.
        if self.kind != target.kind {
            if self.mix < 0.001 || self.mix_target == 0.0 {
                self.kind = target.kind;
                self.z = [[0.0; 2]; 2];
            } else {
                self.mix_target = 0.0;
            }
        }
    }

    /// The gain to reach, from the level in the band when it follows it.
    fn wanted_gain(&mut self, l: &[f32], r: &[f32], sr: f64) -> f64 {
        let t = self.target;
        if t.dynamics == 0 {
            return f64::from(t.gain_db);
        }
        if self.mix_target > 0.0 || self.mix > 0.0005 {
            let w0 = 2.0 * PI * f64::from(t.freq).clamp(20.0, sr * 0.45) / sr;
            let alpha = w0.sin() / (2.0 * f64::from(t.q).clamp(0.7, 10.0));
            let a0 = 1.0 + alpha;
            let (d0, d2, a1, a2) = (alpha / a0, -alpha / a0, -2.0 * w0.cos() / a0, (1.0 - alpha) / a0);
            let mut peak = 0f64;
            let [mut z1, mut z2] = self.det;
            for (l, r) in l.iter().zip(r) {
                let x = 0.5 * (f64::from(*l) + f64::from(*r));
                let y = d0 * x + z1;
                z1 = -a1 * y + z2;
                z2 = d2 * x - a2 * y;
                peak = peak.max(y.abs());
            }
            self.det = [z1, z2];
            let level = 20.0 * peak.max(1.0e-6).log10();
            let ms = f64::from(if level > self.env_db { t.attack_ms } else { t.release_ms });
            let k = 1.0 - (-(l.len() as f64) / (ms.max(0.05) * 0.001 * sr)).exp();
            self.env_db += (level - self.env_db) * k;
        }
        f64::from(t.gain_db) * f64::from(dynamic_amount(&t, self.env_db as f32))
    }

    fn process(&mut self, l: &mut [f32], r: &mut [f32], sr: f64, coef: f64) {
        let gain = self.wanted_gain(l, r, sr);
        glide(&mut self.freq_log2, freq_log2(&self.target), coef, 1.0e-5);
        glide(&mut self.gain_db, gain, coef, 1.0e-4);
        glide(&mut self.q_log2, q_log2(&self.target), coef, 1.0e-5);
        let from = self.mix;
        glide(&mut self.mix, self.mix_target, coef, 1.0e-4);
        if from <= 0.0 && self.mix <= 0.0 {
            if self.ringing {
                self.z = [[0.0; 2]; 2];
                self.ringing = false;
            }
            return;
        }
        let now =
            EqBand { kind: self.kind, freq: self.freq_log2.exp2() as f32, gain_db: self.gain_db as f32, q: self.q_log2.exp2() as f32, ..self.target };
        let c = design(&now, sr);
        self.ringing = true;
        let step = (self.mix - from) / l.len().max(1) as f64;
        for (x, z) in [l, r].into_iter().zip(&mut self.z) {
            let [mut s1, mut s2] = *z;
            let mut m = from;
            for x in x.iter_mut() {
                let input = f64::from(*x);
                let y = c.b0 * input + s1;
                s1 = c.b1 * input - c.a1 * y + s2;
                s2 = c.b2 * input - c.a2 * y;
                m += step;
                *x = (input + (y - input) * m) as f32;
            }
            *z = [settle(s1), settle(s2)];
        }
        if self.kind != self.target.kind && self.mix < 0.001 {
            self.kind = self.target.kind;
            self.z = [[0.0; 2]; 2];
            self.mix_target = f64::from(u8::from(!self.target.neutral()));
        }
    }
}

fn freq_log2(b: &EqBand) -> f64 {
    f64::from(b.freq).clamp(10.0, 24_000.0).log2()
}

fn q_log2(b: &EqBand) -> f64 {
    f64::from(b.q).clamp(0.05, 20.0).log2()
}

fn glide(value: &mut f64, target: f64, coef: f64, near: f64) {
    *value += (target - *value) * coef;
    if (target - *value).abs() < near {
        *value = target;
    }
}

/// A filter's memory without the vanishing values that are slow to work with.
fn settle(v: f64) -> f64 {
    if v.abs() < 1.0e-30 || !v.is_finite() { 0.0 } else { v }
}

/// Listening to one band alone: a band-pass of what goes into the equalizer.
#[derive(Debug, Clone, Copy)]
struct Solo {
    band: usize,
    mix: f64,
    target: f64,
    freq_log2: f64,
    q_log2: f64,
    z: [[f64; 2]; 2],
}

const SUB: usize = 32;

pub(super) struct PadEq {
    sr: f64,
    coef: f64,
    bands: [Band; BANDS],
    solo: Solo,
}

impl PadEq {
    pub(super) fn new() -> Self {
        let solo = Solo { band: 0, mix: 0.0, target: 0.0, freq_log2: 10.0, q_log2: 0.0, z: [[0.0; 2]; 2] };
        Self { sr: 48_000.0, coef: 0.2, bands: [Band::new(); BANDS], solo }
    }

    pub(super) fn prepare(&mut self, sr: f64) {
        self.sr = sr;
        self.coef = 1.0 - (-(SUB as f64) / (0.010 * sr)).exp();
        self.reset();
    }

    pub(super) fn reset(&mut self) {
        for b in &mut self.bands {
            b.started = false;
            b.mix = 0.0;
            b.z = [[0.0; 2]; 2];
            b.ringing = false;
            b.det = [0.0; 2];
            b.env_db = -120.0;
        }
        self.solo.mix = 0.0;
        self.solo.target = 0.0;
        self.solo.z = [[0.0; 2]; 2];
    }

    pub(super) fn set(&mut self, p: &EqParams) {
        for (b, target) in self.bands.iter_mut().zip(p.bands) {
            b.aim(target, p.on);
        }
        let Some((k, band)) = p.solo.and_then(|k| Some((k, p.bands.get(k)?))) else {
            self.solo.target = 0.0;
            return;
        };
        if self.solo.target == 0.0 && self.solo.mix <= 0.0 {
            self.solo.freq_log2 = freq_log2(band);
            self.solo.q_log2 = q_log2(band);
            self.solo.z = [[0.0; 2]; 2];
        }
        self.solo.band = k;
        self.solo.target = 1.0;
    }

    pub(super) fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        for (l, r) in l.chunks_mut(SUB).zip(r.chunks_mut(SUB)) {
            self.process_sub(l, r);
        }
    }

    fn process_sub(&mut self, l: &mut [f32], r: &mut [f32]) {
        let solo = self.solo.target > 0.0 || self.solo.mix > 0.0;
        let mut dry = [[0f32; SUB]; 2];
        if solo {
            for (dry, x) in dry.iter_mut().zip([&*l, &*r]) {
                dry.iter_mut().zip(x).for_each(|(d, x)| *d = *x);
            }
        }
        for b in &mut self.bands {
            b.process(l, r, self.sr, self.coef);
        }
        if solo {
            self.listen([l, r], &dry);
        }
    }

    fn listen(&mut self, out: [&mut [f32]; 2], dry: &[[f32; SUB]; 2]) {
        let Some(target) = self.bands.get(self.solo.band).map(|b| b.target) else { return };
        let s = &mut self.solo;
        s.freq_log2 += (freq_log2(&target) - s.freq_log2) * self.coef;
        s.q_log2 += (q_log2(&target) - s.q_log2) * self.coef;
        let from = s.mix;
        glide(&mut s.mix, s.target, self.coef, 1.0e-4);
        let step = (s.mix - from) / out[0].len().max(1) as f64;
        let w0 = 2.0 * PI * s.freq_log2.exp2().clamp(10.0, self.sr * 0.45) / self.sr;
        let alpha = w0.sin() / (2.0 * s.q_log2.exp2().clamp(0.7, 20.0));
        let a0 = 1.0 + alpha;
        let (b0, b2, a1, a2) = (alpha / a0, -alpha / a0, -2.0 * w0.cos() / a0, (1.0 - alpha) / a0);
        for ((out, dry), z) in out.into_iter().zip(dry).zip(&mut s.z) {
            let [mut s1, mut s2] = *z;
            let mut m = from;
            for (out, x) in out.iter_mut().zip(dry) {
                let x = f64::from(*x);
                let y = b0 * x + s1;
                s1 = -a1 * y + s2;
                s2 = b2 * x - a2 * y;
                m += step;
                *out = (f64::from(*out) * (1.0 - m) + y * m) as f32;
            }
            *z = [settle(s1), settle(s2)];
        }
    }
}
