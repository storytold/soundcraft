//! The voices and the 16 pad buses: voices → pad bus → saturation → bitcrusher → equalizer →
//! chorus → delay → reverb → volume and pan → output.

use super::conv::Reverb;
use super::eq::PadEq;
use super::fx::PadFx;
use super::live::Live;
use super::params::{PADS, PadParams, PlayMode, Stealing};
use crate::SampleSource;
use std::sync::Arc;

pub(super) const VOICES: usize = 32;
const PER_PAD_MOST: usize = 8;
/// How fast a voice that is cut fades out, in seconds.
const CHOKE_SECS: f32 = 0.004;
const SMOOTH_SECS: f32 = 0.008;
/// A pad's effects run on this long after its last voice.
const TAIL_SECS: f32 = 0.5;

pub(super) type Sample = Arc<dyn SampleSource>;

/// What must not be freed on the audio thread.
pub(super) enum Garbage {
    Sample(#[allow(dead_code)] Sample),
    Reverb(#[allow(dead_code)] Box<Reverb>),
}

/// Takes things that are no longer used to where they can be freed.
pub(super) trait Bin {
    fn discard(&mut self, g: Garbage);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Attack,
    Decay,
    Sustain,
    Release,
}

struct Voice {
    /// What it plays: `None` for a voice that is free.
    sample: Option<Sample>,
    pad: usize,
    note: i32,
    position: f64,
    first: usize,
    end: usize,
    reverse: bool,
    rate: f64,
    fade_in: f32,
    fade_out: f32,
    velocity: f32,
    ratio: f64,
    key_ratio: f64,
    looping: bool,
    looped: bool,
    loop_start: f64,
    loop_fade: f64,
    mode: PlayMode,
    stage: Stage,
    level: f32,
    attack: f32,
    decay: f32,
    sustain: f32,
    release_secs: f32,
    release: f32,
    age: u64,
}

impl Voice {
    fn free() -> Self {
        Self {
            sample: None,
            pad: 0,
            note: -1,
            position: 0.0,
            first: 0,
            end: 0,
            reverse: false,
            rate: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            velocity: 1.0,
            ratio: 1.0,
            key_ratio: 1.0,
            looping: false,
            looped: false,
            loop_start: 0.0,
            loop_fade: 0.0,
            mode: PlayMode::OneShot,
            stage: Stage::Attack,
            level: 0.0,
            attack: 1.0,
            decay: 1.0,
            sustain: 1.0,
            release_secs: 0.015,
            release: 0.0,
            age: 0,
        }
    }

    fn active(&self) -> bool {
        self.sample.is_some()
    }

    /// Sounding and not on its way out.
    fn held(&self) -> bool {
        self.active() && self.stage != Stage::Release
    }

    fn length(&self) -> f64 {
        self.end.saturating_sub(self.first) as f64
    }

    fn let_go(&mut self, secs: f32, sr: f64) {
        self.stage = Stage::Release;
        self.release = self.level.max(0.0001) / (secs * sr as f32).max(1.0);
    }

    fn stop(&mut self, bin: &mut dyn Bin) {
        if let Some(s) = self.sample.take() {
            bin.discard(Garbage::Sample(s));
        }
    }

    /// One step of the envelope; `false` when the voice is over.
    fn envelope(&mut self) -> bool {
        match self.stage {
            Stage::Attack => {
                self.level += self.attack;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = if self.sustain < 1.0 { Stage::Decay } else { Stage::Sustain };
                }
            }
            Stage::Decay => {
                self.level -= self.decay;
                if self.level <= self.sustain {
                    self.level = self.sustain;
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain => {}
            Stage::Release => {
                self.level -= self.release;
                return self.level > 0.0;
            }
        }
        true
    }

    /// The sample at a place in the region, forwards or backwards.
    fn read(&self, l: &[f32], r: &[f32], at: f64) -> (f32, f32) {
        let (first, last) = (self.first as f64, self.end.saturating_sub(1) as f64);
        let at = if self.reverse { last - at } else { first + at }.clamp(first, last);
        let i = at as usize;
        let k = if i + 1 < self.end { i + 1 } else { i };
        let part = (at - i as f64) as f32;
        let v = |c: &[f32]| {
            let (a, b) = (c.get(i).copied().unwrap_or(0.0), c.get(k).copied().unwrap_or(0.0));
            let x = a + (b - a) * part;
            if x.is_finite() { x } else { 0.0 }
        };
        (v(l), v(r))
    }

    /// The fades at the ends of the region, which go with the sample and not with the key.
    fn fade(&self, length: f64) -> f32 {
        let mut fade = 1f32;
        if self.fade_in > 0.0 && !self.looped {
            fade = fade.min((self.position / f64::from(self.fade_in)) as f32);
        }
        if self.fade_out > 0.0 {
            fade = fade.min(((length - self.position) / f64::from(self.fade_out)) as f32);
        }
        fade.max(0.0)
    }

    /// Adds the voice to its pad's bus; `false` when it is over.
    fn render(&mut self, out: (&mut [f32], &mut [f32]), ratio: f64, smooth: f64) -> bool {
        let Some(sample) = self.sample.clone() else { return false };
        let l = sample.channel(0).unwrap_or_default();
        let r = sample.channel(1).unwrap_or(l);
        let length = self.length();
        for (out_l, out_r) in out.0.iter_mut().zip(out.1) {
            if !self.envelope() || (self.position >= length && !self.looping) {
                return false;
            }
            self.ratio += (ratio - self.ratio) * smooth;
            let (mut a, mut b) = self.read(l, r, self.position);
            let seam = length - self.loop_fade;
            if self.looping && self.loop_fade > 1.0 && self.position >= seam {
                let t = ((self.position - seam) / self.loop_fade) as f32;
                let (c, d) = self.read(l, r, self.loop_start + (self.position - seam));
                a = a * (1.0 - t) + c * t;
                b = b * (1.0 - t) + d * t;
            }
            let amp = self.level * self.fade(length) * self.velocity;
            *out_l += a * amp;
            *out_r += b * amp;
            self.position += self.ratio * self.key_ratio * self.rate;
            if self.looping && self.position >= length {
                // The seam has already played the first frames of the loop.
                self.position = self.loop_start + self.loop_fade + (self.position - length);
                if self.position >= length {
                    self.position = self.loop_start;
                }
                self.looped = true;
            }
        }
        true
    }
}

/// A key pressed or let go within a block.
#[derive(Debug, Clone, Copy)]
pub(super) struct Hit {
    pub offset: usize,
    pub note: i32,
    /// 0 to 1, or `None` for a key let go.
    pub velocity: Option<f32>,
}

struct Pad {
    params: PadParams,
    sample: Option<Sample>,
    l: Vec<f32>,
    r: Vec<f32>,
    eq: PadEq,
    fx: PadFx,
    reverb: Option<Box<Reverb>>,
    wet: f32,
    target: [f32; 2],
    ratio: f64,
    gain: [f32; 2],
    /// Frames its effects still run for.
    tail: usize,
    struck: bool,
}

impl Pad {
    fn idle(&self) -> bool {
        !self.struck && self.tail == 0
    }

    /// Takes its volume, pan and pitch from the settings.
    fn aim(&mut self) {
        let p = &self.params;
        let gain = if p.gain_db <= -60.0 { 0.0 } else { 10f32.powf(p.gain_db * 0.05) };
        let angle = (p.pan.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
        self.target = [gain * (std::f32::consts::SQRT_2 * angle.cos()).min(1.0), gain * (std::f32::consts::SQRT_2 * angle.sin()).min(1.0)];
        self.ratio = (f64::from(p.pitch) / 12.0).exp2();
    }

    /// The reverb, beside the dry sound.
    fn reverberate(&mut self, n: usize, scratch: &mut [Vec<f32>; 2], smooth: f32) {
        let Some(reverb) = self.reverb.as_mut() else { return };
        let target = self.params.reverb_wet;
        if target <= 0.0 && self.wet <= 1.0e-4 {
            if reverb.dirty() {
                reverb.reset();
                self.wet = 0.0;
            }
            return;
        }
        let [wl, wr] = scratch;
        reverb.process([&self.l[..n], &self.r[..n]], [&mut wl[..n], &mut wr[..n]]);
        let mut m = self.wet;
        for (i, (l, r)) in self.l[..n].iter_mut().zip(&mut self.r[..n]).enumerate() {
            m += (target - m) * smooth;
            *l += wl[i] * m;
            *r += wr[i] * m;
        }
        self.wet = if (target - m).abs() < 1.0e-4 { target } else { m };
    }
}

pub(super) struct Engine {
    sr: f64,
    smooth: f32,
    capacity: usize,
    voices: Vec<Voice>,
    pads: Vec<Pad>,
    scratch: [Vec<f32>; 2],
    pub most: usize,
    pub most_per_pad: usize,
    pub stealing: Stealing,
    age: u64,
}

impl Engine {
    pub(super) fn new(params: impl Fn(usize) -> PadParams) -> Self {
        let pads = (0..PADS)
            .map(|i| Pad {
                params: params(i),
                sample: None,
                l: Vec::new(),
                r: Vec::new(),
                eq: PadEq::new(),
                fx: PadFx::new(),
                reverb: None,
                wet: 0.0,
                target: [1.0; 2],
                ratio: 1.0,
                gain: [1.0; 2],
                tail: 0,
                struck: false,
            })
            .collect();
        Self {
            sr: 48_000.0,
            smooth: 0.01,
            capacity: 0,
            voices: (0..VOICES).map(|_| Voice::free()).collect(),
            pads,
            scratch: [Vec::new(), Vec::new()],
            most: VOICES,
            most_per_pad: PER_PAD_MOST,
            stealing: Stealing::Oldest,
            age: 0,
        }
    }

    pub(super) fn prepare(&mut self, sr: f64, max_block: usize, bin: &mut dyn Bin) {
        self.sr = sr;
        self.smooth = 1.0 - (-1.0 / (SMOOTH_SECS * sr as f32)).exp();
        self.capacity = max_block.max(64);
        for p in &mut self.pads {
            p.l = vec![0.0; self.capacity];
            p.r = vec![0.0; self.capacity];
            p.eq.prepare(sr);
            p.fx.prepare(sr);
        }
        self.scratch = [vec![0.0; self.capacity], vec![0.0; self.capacity]];
        self.reset(bin);
    }

    pub(super) fn reset(&mut self, bin: &mut dyn Bin) {
        for v in &mut self.voices {
            v.stop(bin);
        }
        for p in &mut self.pads {
            if p.struck {
                p.l.fill(0.0);
                p.r.fill(0.0);
            }
            p.eq.reset();
            p.fx.reset();
            if let Some(r) = p.reverb.as_mut().filter(|r| r.dirty()) {
                r.reset();
            }
            p.wet = 0.0;
            p.tail = 0;
            p.struck = false;
        }
    }

    pub(super) fn set_params(&mut self, pad: usize, params: PadParams) {
        if let Some(p) = self.pads.get_mut(pad) {
            p.params = params;
        }
    }

    /// Another sample for a pad. What already sounds goes on with the one it has.
    pub(super) fn set_sample(&mut self, pad: usize, sample: Option<Sample>, bin: &mut dyn Bin) {
        if let Some(p) = self.pads.get_mut(pad)
            && let Some(old) = std::mem::replace(&mut p.sample, sample)
        {
            bin.discard(Garbage::Sample(old));
        }
    }

    pub(super) fn set_reverb(&mut self, pad: usize, reverb: Option<Box<Reverb>>, bin: &mut dyn Bin) {
        if let Some(p) = self.pads.get_mut(pad) {
            p.wet = 0.0;
            if let Some(old) = std::mem::replace(&mut p.reverb, reverb) {
                bin.discard(Garbage::Reverb(old));
            }
        }
    }

    /// Fades out everything that sounds.
    pub(super) fn silence(&mut self) {
        for v in self.voices.iter_mut().filter(|v| v.held()) {
            v.let_go(CHOKE_SECS, self.sr);
        }
    }

    /// The longest a hit can last with its effects, in frames.
    pub(super) fn tail(&self) -> f64 {
        let of = |p: &Pad| {
            let Some(s) = p.sample.as_deref() else { return 0.0 };
            let rate = f64::from(s.sample_rate()).max(1.0) / self.sr;
            let play = if p.params.mode == PlayMode::Loop { 0.0 } else { s.frames() as f64 / rate / (f64::from(p.params.pitch) / 12.0).exp2() };
            let reverb = p.reverb.as_ref().filter(|_| p.params.reverb_wet > 0.0).map_or(0, |r| r.tail());
            play + f64::from(p.params.release + p.params.fx.tail()) * self.sr + reverb as f64
        };
        self.pads.iter().map(of).fold(0.0, f64::max)
    }

    fn strike(&mut self, note: i32, velocity: f32, bin: &mut dyn Bin) {
        let mut taken = false;
        for pad in 0..PADS {
            let Some((own, chromatic, loaded)) = self.pads.get(pad).map(|p| (p.params.note, p.params.chromatic, p.sample.is_some())) else {
                continue;
            };
            if own == note {
                self.start(pad, note, velocity, 0, bin);
                taken |= loaded && !chromatic;
            }
        }
        if taken {
            return;
        }
        // The keys no pad has are those of the chromatic pads, at the pitch of the key.
        for pad in 0..PADS {
            if let Some(own) = self.pads.get(pad).filter(|p| p.params.chromatic && p.params.note != note).map(|p| p.params.note) {
                self.start(pad, note, velocity, note - own, bin);
            }
        }
    }

    fn release(&mut self, note: i32) {
        for v in self.voices.iter_mut().filter(|v| v.held() && v.note == note && matches!(v.mode, PlayMode::Gate | PlayMode::Loop)) {
            v.let_go(v.release_secs, self.sr);
        }
    }

    /// How loud a voice is, to find the quietest.
    fn loudness(&self, v: &Voice) -> f32 {
        let gain = self.pads.get(v.pad).map_or(0.0, |p| p.target[0].max(p.target[1]));
        v.level * v.velocity * gain
    }

    /// The voice of `among` to cut for another.
    fn victim(&self, among: impl Fn(&Voice) -> bool, stealing: Stealing) -> Option<usize> {
        let of = self.voices.iter().enumerate().filter(|(_, v)| v.held() && among(v));
        match stealing {
            Stealing::IgnoreNew => None,
            Stealing::Oldest => of.min_by_key(|(_, v)| v.age).map(|(i, _)| i),
            Stealing::Quietest => of.min_by(|(_, a), (_, b)| self.loudness(a).total_cmp(&self.loudness(b))).map(|(i, _)| i),
        }
    }

    /// A free voice for `pad`, making room by its limits. `None` when the hit is not to sound.
    fn allocate(&mut self, pad: usize, bin: &mut dyn Bin) -> Option<usize> {
        let mut sounding = self.voices.iter().filter(|v| v.held()).count();
        if self.voices.iter().filter(|v| v.held() && v.pad == pad).count() >= self.most_per_pad {
            let of_pad = if self.stealing == Stealing::IgnoreNew { Stealing::IgnoreNew } else { Stealing::Oldest };
            let i = self.victim(|v| v.pad == pad, of_pad)?;
            self.voices[i].let_go(CHOKE_SECS, self.sr);
            sounding -= 1;
        }
        if sounding >= self.most {
            let i = self.victim(|_| true, self.stealing)?;
            self.voices[i].let_go(CHOKE_SECS, self.sr);
        }
        if let Some(i) = self.voices.iter().position(|v| !v.active()) {
            return Some(i);
        }
        // Every voice sounds or fades: the oldest that fades is cut at once, else the oldest.
        let i = self.voices.iter().enumerate().min_by_key(|(_, v)| (v.stage != Stage::Release, v.age)).map(|(i, _)| i)?;
        self.voices[i].stop(bin);
        Some(i)
    }

    fn start(&mut self, pad: usize, note: i32, velocity: f32, semitones: i32, bin: &mut dyn Bin) {
        let Some((p, sample)) = self.pads.get(pad).and_then(|p| Some((p.params, Arc::clone(p.sample.as_ref()?)))) else { return };
        let frames = sample.frames();
        if frames == 0 || sample.num_channels() == 0 {
            return;
        }
        for i in 0..self.voices.len() {
            let v = &self.voices[i];
            let cut = if v.pad == pad {
                matches!(p.mode, PlayMode::Retrigger | PlayMode::Loop)
            } else {
                p.choke > 0 && self.pads.get(v.pad).is_some_and(|o| o.params.choke == p.choke)
            };
            if cut && v.held() {
                self.voices[i].let_go(CHOKE_SECS, self.sr);
            }
        }
        let Some(i) = self.allocate(pad, bin) else { return };
        let (from, to) = (p.start.min(p.end).clamp(0.0, 1.0), p.start.max(p.end).clamp(0.0, 1.0));
        let first = ((from * frames as f32).floor() as usize).min(frames - 1);
        let end = ((to * frames as f32).ceil() as usize).max(first + 1).min(frames);
        let sens = p.velocity.clamp(0.0, 1.0);
        let force = velocity.clamp(0.0, 1.0).powf(p.velocity_curve.clamp(-1.0, 1.0).exp2());
        let rate = f64::from(sample.sample_rate());
        let rate = if rate.is_finite() && rate > 0.0 { rate } else { self.sr };
        let sr = self.sr as f32;
        let sustain = p.sustain.clamp(0.0, 1.0);
        self.age += 1;
        let mut v = Voice {
            sample: Some(sample),
            pad,
            note,
            first,
            end,
            reverse: p.reverse,
            rate: rate / self.sr,
            fade_in: p.fade_in.max(0.0) * rate as f32,
            fade_out: p.fade_out.max(0.0) * rate as f32,
            velocity: (1.0 - sens) + sens * force,
            ratio: self.pads.get(pad).map_or(1.0, |p| p.ratio),
            key_ratio: (f64::from(semitones.clamp(-96, 96)) / 12.0).exp2(),
            mode: p.mode,
            attack: 1.0 / (p.attack.max(p.declick) * sr).max(1.0),
            sustain,
            decay: (1.0 - sustain) / (p.decay.max(0.001) * sr).max(1.0),
            release_secs: p.release.max(0.001),
            age: self.age,
            ..Voice::free()
        };
        if p.mode == PlayMode::Loop {
            let length = v.length();
            v.looping = true;
            v.loop_start = f64::from(p.loop_start.clamp(0.0, 0.95)) * length;
            v.loop_fade = (f64::from(p.loop_fade.max(0.0)) * rate).min((length - v.loop_start) * 0.5);
            v.fade_out = 0.0;
        }
        self.voices[i] = v;
        if let Some(p) = self.pads.get_mut(pad) {
            p.struck = true;
        }
    }

    fn render(&mut self, from: usize, to: usize, bin: &mut dyn Bin) {
        let smooth = f64::from(self.smooth);
        for v in self.voices.iter_mut().filter(|v| v.active()) {
            let Some(pad) = self.pads.get_mut(v.pad) else { continue };
            pad.struck = true;
            if !v.render((&mut pad.l[from..to], &mut pad.r[from..to]), pad.ratio, smooth) {
                v.stop(bin);
            }
        }
    }

    /// Renders one block, `out` being at first silent. `hits` are in order of time.
    pub(super) fn process(&mut self, out: [&mut [f32]; 2], hits: &[Hit], live: &Live, bin: &mut dyn Bin) {
        let [l, r] = out;
        let frames = l.len().min(r.len());
        for p in &mut self.pads {
            p.aim();
        }
        let (mut base, mut next) = (0, 0);
        while base < frames {
            let n = self.capacity.min(frames - base);
            let last = base + n >= frames;
            let due = hits[next..].iter().take_while(|h| last || h.offset < base + n).count();
            self.chunk([&mut l[base..base + n], &mut r[base..base + n]], (&hits[next..next + due], base), live, bin);
            next += due;
            base += n;
        }
        self.show(live);
    }

    fn chunk(&mut self, out: [&mut [f32]; 2], (hits, base): (&[Hit], usize), live: &Live, bin: &mut dyn Bin) {
        let n = out[0].len();
        // A pad at rest is where its settings are, so the next hit does not glide in.
        for p in self.pads.iter_mut().filter(|p| p.idle()) {
            p.gain = p.target;
            p.eq.reset();
            if p.fx.needs_reset() {
                p.fx.reset();
            }
            if let Some(r) = p.reverb.as_mut().filter(|r| r.dirty()) {
                r.reset();
                p.wet = 0.0;
            }
        }
        let mut pos = 0;
        for h in hits {
            let at = h.offset.saturating_sub(base).min(n);
            if at > pos {
                self.render(pos, at, bin);
                pos = at;
            }
            match h.velocity {
                Some(v) => self.strike(h.note, v, bin),
                None => self.release(h.note),
            }
        }
        if pos < n {
            self.render(pos, n, bin);
        }
        self.mix(out, live);
    }

    fn mix(&mut self, out: [&mut [f32]; 2], live: &Live) {
        let [out_l, out_r] = out;
        let n = out_l.len();
        let smooth = self.smooth;
        for (i, p) in self.pads.iter_mut().enumerate() {
            let reverb = p.reverb.as_ref().filter(|_| p.params.reverb_wet > 0.0).map_or(0.0, |r| r.tail() as f32 / self.sr as f32);
            if p.struck {
                p.tail = (TAIL_SECS.max(p.params.fx.tail()).max(reverb) * self.sr as f32) as usize;
            } else {
                p.tail = p.tail.saturating_sub(n);
            }
            if p.idle() {
                continue;
            }
            p.fx.set(&p.params.fx);
            p.fx.before(&mut p.l[..n], &mut p.r[..n]);
            p.eq.set(&p.params.eq);
            p.eq.process(&mut p.l[..n], &mut p.r[..n]);
            live.analyse(i, &p.l[..n], &p.r[..n]);
            p.fx.after(&mut p.l[..n], &mut p.r[..n]);
            p.reverberate(n, &mut self.scratch, smooth);
            let ([tl, tr], [mut gl, mut gr]) = (p.target, p.gain);
            for (((l, r), a), b) in out_l.iter_mut().zip(out_r.iter_mut()).zip(&mut p.l[..n]).zip(&mut p.r[..n]) {
                gl += (tl - gl) * smooth;
                gr += (tr - gr) * smooth;
                *l += *a * gl;
                *r += *b * gr;
                *a = 0.0;
                *b = 0.0;
            }
            p.gain = [gl, gr];
            p.struck = false;
        }
    }

    /// What the window shows: how many voices each pad has, and where its latest one is.
    fn show(&self, live: &Live) {
        let mut shown = [(0u32, 0u64, -1f32); PADS];
        for v in &self.voices {
            let (Some(s), Some((count, newest, place))) = (v.sample.as_deref(), shown.get_mut(v.pad)) else { continue };
            *count += 1;
            if v.age >= *newest {
                *newest = v.age;
                let at = if v.reverse { v.end as f64 - 1.0 - v.position } else { v.first as f64 + v.position };
                *place = (at / s.frames().max(1) as f64).clamp(0.0, 1.0) as f32;
            }
        }
        for (pad, (count, _, place)) in shown.into_iter().enumerate() {
            live.show_pad(pad, count, place);
        }
    }
}
