//! Convolution Reverb: the track convolved with an impulse response loaded from an audio file (the
//! recorded sound of a room, a plate, a spring).
//!
//! The response's first [`BLOCK`] samples are convolved directly, sample by sample, so the reverb
//! adds no latency. The rest is cut into partitions whose spectra are worked out once, when the
//! response is loaded (partitioned convolution, overlap-save), in four stages ([`STAGES`]): short
//! partitions for what follows the head, longer ones further into the response, the longest for
//! its far end. A stage transforms each block of its input once and multiplies it with every one
//! of its partitions, so a longer partition costs less for each sample of the response it covers.
//!
//! A long partition cannot answer at once: its block must be complete first. So a stage of long
//! partitions begins two of its blocks into the response, which leaves it a whole block of time
//! for the work of each block. That work is spread over the short blocks in between, a few
//! partitions at each, so no moment carries all of it. The stages' blocks are out of step with
//! each other, and from channel to channel, for the same reason.
//!
//! A true-stereo response has four channels: what a sound on the left gives on the left (LL) and on
//! the right (LR), then the same for a sound on the right (RL, RR). On a stereo track each channel
//! is convolved with the two responses of its side at once, as the real and the imaginary part of
//! one, so there are twice the multiplications but no more transforms than for a stereo response.
//!
//! Each of five bands of the response can ring shorter or longer than it was recorded, and louder
//! or quieter ([`bands`]). While these controls move, the partitions are made anew one after the
//! other between the short blocks, a little at a time ([`ConvolutionReverb::renew`]).
//!
//! Loading a response and `prepare` allocate and transform; `process` allocates nothing.

pub mod bands;

use self::bands::{BANDS, Ringing, Shape, Split};
use crate::params::{Params, lin, log, toggle};
use crate::util::{Smoother, Svf, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::f32::consts::SQRT_2;
use std::sync::Arc;

/// Samples convolved directly, and the length of the shortest partitions.
const BLOCK: usize = 64;
/// The stages: how long the partitions of each are, where in the response its partitions begin
/// (the stage before it covers the response up to there), and how far into a block its count of
/// samples begins on the first channel. But for the first, which answers within the block, a
/// stage begins two of its blocks in. The counts differ from stage to stage, and from channel to
/// channel by a quarter of a block, so that on a mono or stereo track no two of the long
/// transforms fall in one short block (see [`phase`]). Beyond two channels some do.
const STAGES: [(usize, usize, usize); 4] = [(BLOCK, BLOCK, 0), (512, 1024, 0), (4096, 8192, 3968), (16_384, 32_768, 16_128)];
/// What the stages give is added here, each sample where it is due. Longer than the furthest a
/// stage writes ahead (the start of the last stage), and a power of two.
const RING: usize = 65_536;
/// Length below 100 % fades the response out over this much of it, or over one partition where
/// partitions are longer.
const FADE: usize = 4096;
const MAX_PREDELAY_MS: f32 = 250.0;
/// Another pre-delay is reached with a crossfade of this many samples.
const XFADE: usize = 256;
/// A longer response is cut to this length.
pub const MAX_IMPULSE_SECONDS: f32 = 30.0;
/// In a session at a higher rate a response plays as loud as it does at this one.
const LEVEL_RATE: f32 = 48_000.0;
/// What moves from sample to sample is worked out for a stretch of a block, for all channels at once.
const RAMP: usize = 256;
/// While a cut moves, its filter is made again after this many samples.
const CUT_STEP: usize = 32;
/// At these ends of their ranges Low Cut and High Cut are off.
const NO_LOW_CUT: f32 = 20.0;
const NO_HIGH_CUT: f32 = 20_000.0;

/// How much of the response, in samples, is made anew in each short block while the bands' controls
/// move: a short response follows within a few blocks, the longest one within a second or so.
const RENEW: usize = 4096;
/// Decay goes this far, in percent of how long the band rings by itself, which is in the middle.
const DECAY: (f32, f32) = (10.0, 190.0);
/// Level goes this far up and down, in dB.
const LEVEL: f32 = 12.0;
/// The first of the bands' parameters, and how many each band has: on, decay, level.
const FIRST_BAND: usize = 6;
const PER_BAND: usize = 3;

static PARAMS: [ParamInfo; FIRST_BAND + PER_BAND * BANDS] = [
    lin("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 0.0, Unit::Ms),
    lin("length", "Length", 1.0, 100.0, 100.0, Unit::Percent),
    lin("gain", "Reverb Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("low_cut", "Low Cut", NO_LOW_CUT, 1000.0, NO_LOW_CUT, Unit::Hz),
    log("high_cut", "High Cut", 1000.0, NO_HIGH_CUT, NO_HIGH_CUT, Unit::Hz),
    toggle("lf_on", "Low On", true),
    lin("lf_decay", "Low Decay", DECAY.0, DECAY.1, 100.0, Unit::Percent),
    lin("lf_level", "Low Level", -LEVEL, LEVEL, 0.0, Unit::Db),
    toggle("lmf_on", "Low Mid On", true),
    lin("lmf_decay", "Low Mid Decay", DECAY.0, DECAY.1, 100.0, Unit::Percent),
    lin("lmf_level", "Low Mid Level", -LEVEL, LEVEL, 0.0, Unit::Db),
    toggle("mf_on", "Mid On", true),
    lin("mf_decay", "Mid Decay", DECAY.0, DECAY.1, 100.0, Unit::Percent),
    lin("mf_level", "Mid Level", -LEVEL, LEVEL, 0.0, Unit::Db),
    toggle("hmf_on", "High Mid On", true),
    lin("hmf_decay", "High Mid Decay", DECAY.0, DECAY.1, 100.0, Unit::Percent),
    lin("hmf_level", "High Mid Level", -LEVEL, LEVEL, 0.0, Unit::Db),
    toggle("hf_on", "High On", true),
    lin("hf_decay", "High Decay", DECAY.0, DECAY.1, 100.0, Unit::Percent),
    lin("hf_level", "High Level", -LEVEL, LEVEL, 0.0, Unit::Db),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "ir_reverb",
    name: "Convolution Reverb",
    short_name: "Conv",
    category: Category::Reverb,
    params: &PARAMS,
    is_instrument: false,
    // An offline render makes its own instance, which has no response to play.
    audiosuite: false,
};

/// A lane's first response is the real part of what it convolves with, its second the imaginary part.
const PARTS: [fn(&mut Complex32) -> &mut f32; 2] = [|v| &mut v.re, |v| &mut v.im];

/// The partitions of one length of one lane.
struct Stage {
    /// The length of a partition, and of a block of input.
    size: usize,
    /// Where in the response the first partition begins.
    start: usize,
    /// How far into a block the count of samples begins.
    phase: usize,
    /// The spectra of the partitions, `bins` each, scaled for the inverse transform: the first
    /// `size + 1` where the lane has one response, as the rest mirrors them, and all `2 * size`
    /// where it has two.
    kernel: Vec<Complex32>,
    bins: usize,
    /// Those that the bands' controls made anew, and which of them no block has played yet. The first that does
    /// fades from the old one to the new one: a jump would click.
    next: Vec<Complex32>,
    renewed: Vec<bool>,
    /// What the new ones add to the block in hand, when there are any.
    change: Vec<Complex32>,
    changes: bool,
    /// The spectra of the last blocks of input, `size + 1` bins each, one for each partition;
    /// `newest` was written last.
    spectra: Vec<Complex32>,
    newest: usize,
    /// The block before this one and this one so far.
    window: Vec<f32>,
    fill: usize,
    /// The sum of the block in hand, partition by partition, then its inverse transform.
    acc: Vec<Complex32>,
    /// A block is in hand: `done` of its steps are taken, after `ticks` short blocks, and its
    /// output begins at sample `due`.
    pending: bool,
    done: usize,
    ticks: usize,
    due: usize,
}

impl Stage {
    fn parts(&self) -> usize {
        self.kernel.len() / self.bins
    }

    /// Where partition `j` ends in the response.
    fn end(&self, j: usize) -> usize {
        self.start + (j + 1) * self.size
    }

    /// How loud partition `j` plays when the response is cut at `heard`: all of it, none of it,
    /// or a step of the fade towards the cut.
    fn level(&self, j: usize, heard: usize) -> f32 {
        if heard == usize::MAX {
            return 1.0;
        }
        let left = heard.saturating_sub(self.start + j * self.size);
        (left as f32 / FADE.max(self.size) as f32).min(1.0)
    }

    /// Works out the spectrum of partition `j` of the lane's responses, as `shape` has them, for the next block. Doesn't
    /// allocate.
    fn renew(&mut self, j: usize, splits: &[Arc<Split>], shape: &Shape, t: &mut Transform) {
        // (The last partition ends with the response: the next stage begins on a partition's edge)
        let (size, bins) = (self.size, self.bins);
        t.work.iter_mut().for_each(|v| *v = Complex32::default());
        let part = t.work.get_mut(..size).unwrap_or_default();
        for (split, of) in splits.iter().zip(PARTS) {
            split.shaped(self.start + j * size, shape, part, of);
        }
        t.forward.process_with_scratch(&mut t.work, &mut t.scratch);
        for (k, v) in self.next.iter_mut().skip(j * bins).take(bins).zip(&t.work) {
            *k = *v / (2 * size) as f32;
        }
        if let Some(renewed) = self.renewed.get_mut(j) {
            *renewed = true;
        }
    }

    /// Plays what was made anew from here on, without a fade.
    fn settle(&mut self) {
        let bins = self.bins;
        for ((kernel, next), renewed) in self.kernel.chunks_mut(bins).zip(self.next.chunks(bins)).zip(&mut self.renewed) {
            if std::mem::take(renewed) {
                kernel.copy_from_slice(next);
            }
        }
    }

    /// Partition `j`, which was made anew, into the sum as it was, and what is new about it beside the sum.
    fn change(&mut self, j: usize, input: usize, level: f32) {
        let (bins, size) = (self.bins, self.size);
        if !std::mem::replace(&mut self.changes, true) {
            self.change.iter_mut().for_each(|v| *v = Complex32::default());
        }
        let Some(x) = self.spectra.get(input..input + size + 1) else { return };
        // (With two responses, the other half too, where the input's spectrum mirrors the first)
        let x = x.iter().copied().chain(x.iter().skip(1).rev().skip(1).map(Complex32::conj));
        let kernel = self.kernel.iter_mut().skip(j * bins).take(bins).zip(self.next.iter().skip(j * bins));
        let sums = self.acc.iter_mut().zip(&mut self.change);
        for (((acc, change), x), (kernel, next)) in sums.zip(x).zip(kernel) {
            *acc += x * *kernel * level;
            *change += x * (*next - *kernel) * level;
            *kernel = *next;
        }
    }

    /// Fades in what is new in the block in hand. Over the half of the block that is heard, half a period of a cosine
    /// rises from 0 to 1. To multiply by it is to add each bin's neighbours to it, so it needs no transform of its own.
    fn fade_in(&mut self) {
        let (bins, all) = (self.bins, 2 * self.size);
        // One response: its output is real, so a bin that was not summed mirrors one that was.
        let bin = |k: usize| {
            let at = |k: usize| self.change.get(k).copied().unwrap_or_default();
            if k < bins { at(k) } else { at(all - k).conj() }
        };
        for (k, acc) in self.acc.iter_mut().enumerate().take(bins) {
            *acc += bin(k) * 0.5 + (bin((k + all - 1) % all) + bin((k + 1) % all)) * 0.25;
        }
        self.changes = false;
    }

    fn clear(&mut self) {
        self.spectra.iter_mut().chain(&mut self.acc).for_each(|v| *v = Complex32::default());
        self.window.iter_mut().for_each(|v| *v = 0.0);
        self.settle();
        self.changes = false;
        (self.newest, self.fill, self.pending, self.done, self.ticks, self.due) = (0, self.phase, false, 0, 0, 0);
    }

    /// Takes the short block that just ended. When that completes a block of this stage, its
    /// spectrum is kept and its sum begun; `now` is the sample that comes next.
    fn take(&mut self, block: &[f32], t: &mut Transform, outs: &mut [Output], heard: usize, now: usize) {
        let at = self.size + self.fill;
        if let Some(slot) = self.window.get_mut(at..at + block.len()) {
            slot.copy_from_slice(block);
        }
        self.fill += block.len();
        if self.fill < self.size {
            return;
        }
        // The block before this one is always summed by now; were it not, it is finished here.
        while self.pending {
            self.step(t, outs, heard);
        }
        for (w, x) in self.acc.iter_mut().zip(&self.window) {
            *w = Complex32::new(*x, 0.0);
        }
        t.forward.process_with_scratch(&mut self.acc, &mut t.scratch);
        let (parts, half) = (self.parts(), self.size + 1);
        self.newest = (self.newest + 1) % parts.max(1);
        let slot = self.newest * half;
        if let (Some(kept), Some(spectrum)) = (self.spectra.get_mut(slot..slot + half), self.acc.get(..half)) {
            kept.copy_from_slice(spectrum);
        }
        self.acc.iter_mut().for_each(|v| *v = Complex32::default());
        self.window.copy_within(self.size.., 0);
        (self.fill, self.pending, self.done, self.ticks) = (0, true, 0, 0);
        self.due = now + self.start - self.size;
    }

    /// A short block has ended: takes this stage's share of the steps of the block in hand, so
    /// that the last is taken one short block before the output is due.
    fn advance(&mut self, t: &mut Transform, outs: &mut [Output], heard: usize) {
        if !self.pending {
            return;
        }
        self.ticks += 1;
        let target = steps_by(self.parts(), self.size / BLOCK, self.ticks);
        while self.pending && self.done < target {
            self.step(t, outs, heard);
        }
    }

    /// One step of the block in hand: one partition into the sum, or, after the last of them, the
    /// inverse transform, whose second half is added where it is due: what the lane's first
    /// response gives is its real part, what the second gives its imaginary part.
    fn step(&mut self, t: &mut Transform, outs: &mut [Output], heard: usize) {
        let (parts, bins, half, j) = (self.parts(), self.bins, self.size + 1, self.done);
        self.done += 1;
        if j < parts {
            let level = self.level(j, heard);
            let input = ((self.newest + parts - j) % parts) * half;
            if let Some(renewed) = self.renewed.get_mut(j)
                && std::mem::take(renewed)
            {
                self.change(j, input, level);
                return;
            }
            let (Some(x), Some(h)) = (self.spectra.get(input..input + half), self.kernel.get(j * bins..(j + 1) * bins)) else { return };
            if level > 0.0 {
                let ((low, high), (h_low, h_high)) = (self.acc.split_at_mut(half), h.split_at(half));
                for ((acc, x), h) in low.iter_mut().zip(x).zip(h_low) {
                    *acc += *x * *h * level;
                }
                // Two responses: the other half too, where the input's spectrum mirrors the first.
                for ((acc, x), h) in high.iter_mut().rev().zip(x.iter().skip(1)).zip(h_high.iter().rev()) {
                    *acc += x.conj() * *h * level;
                }
            }
            return;
        }
        if self.changes {
            self.fade_in();
        }
        // One response: its output is real, so the other half mirrors the one that was summed.
        if bins == half {
            let (kept, mirror) = self.acc.split_at_mut(half);
            for (v, k) in mirror.iter_mut().rev().zip(kept.iter().skip(1)) {
                *v = k.conj();
            }
        }
        t.inverse.process_with_scratch(&mut self.acc, &mut t.scratch);
        for (m, v) in self.acc.iter().skip(self.size).enumerate() {
            for (out, sample) in outs.iter_mut().zip([v.re, v.im]) {
                out.add(self.due + m, sample);
            }
        }
        self.pending = false;
    }
}

/// How many steps of a stage's block (its `parts` partitions, then the inverse transform) are
/// taken by the `tick`th short block since the stage took the block, counting the one that
/// completed it; a block of the stage spans `slots` short blocks. The partitions are spread over
/// all of them. The inverse is always in the last, however few partitions the response gives the
/// stage: [`phase`] keeps the stages' long transforms apart by where they fall, so where they
/// fall must not depend on the response.
fn steps_by(parts: usize, slots: usize, tick: usize) -> usize {
    if tick >= slots { parts + 1 } else { (parts * tick).div_ceil(slots.max(1)).min(parts) }
}

/// What one channel of the track gets from the lanes: the reverb, before Mix and Reverb Gain.
struct Output {
    /// Each sample where it is due; `now` is the sample that comes next.
    ring: Vec<f32>,
    now: usize,
    pre: Vec<f32>,
    pre_at: usize,
    /// Low Cut and High Cut.
    cuts: [Svf; 2],
}

impl Output {
    fn clear(&mut self) {
        self.ring.iter_mut().chain(&mut self.pre).for_each(|v| *v = 0.0);
        self.cuts = Default::default();
        (self.now, self.pre_at) = (0, 0);
    }

    /// Adds `sample` to what sounds at sample `due`.
    fn add(&mut self, due: usize, sample: f32) {
        if let Some(slot) = self.ring.get_mut(due % RING) {
            *slot += sample;
        }
    }

    /// Takes the next sample into the pre-delay.
    fn push(&mut self) {
        let wet = self.ring.get_mut(self.now % RING).map_or(0.0, std::mem::take);
        self.now += 1;
        self.pre_at = (self.pre_at + 1) % self.pre.len().max(1);
        if let Some(slot) = self.pre.get_mut(self.pre_at) {
            *slot = wet;
        }
    }

    /// The reverb as it was `delay` samples before the one taken last.
    fn late(&self, delay: usize) -> f32 {
        let len = self.pre.len().max(1);
        self.pre.get((self.pre_at + len - delay.min(len - 1)) % len).copied().unwrap_or(0.0)
    }
}

/// The pre-delay that sounds, in whole samples. It moves to another one with a crossfade: a jump
/// would click, and a glide would bend the pitch of the reverb.
#[derive(Default)]
struct PreDelay {
    /// `None` until something plays: a reverb starts at its pre-delay, whenever that was set.
    now: Option<usize>,
    /// Where the crossfade under way leads, and how many samples of it are left.
    next: usize,
    left: usize,
}

impl PreDelay {
    /// Heads for `wanted`. A crossfade under way ends first: leading it elsewhere would click.
    fn aim(&mut self, wanted: usize) {
        let now = *self.now.get_or_insert(wanted);
        if self.left == 0 && now != wanted {
            (self.next, self.left) = (wanted, XFADE);
        }
    }

    /// The longest pre-delay that sounds now.
    fn longest(&self) -> usize {
        self.now.unwrap_or(0).max(if self.left > 0 { self.next } else { 0 })
    }

    /// `n` samples have played, no more than were left of a crossfade under way.
    fn advance(&mut self, n: usize) {
        if self.left > 0 {
            self.left = self.left.saturating_sub(n);
            if self.left == 0 {
                self.now = Some(self.next);
            }
        }
    }
}

/// Low Cut and High Cut (12 dB per octave), which the reverb passes and the dry track doesn't.
struct Cuts {
    /// The logarithm of their corners in Hz, on the way to where they are set, in even steps of pitch.
    corners: [Smoother; 2],
    /// How much of each is heard: 0 when it is off, else 1. It comes in and goes out with a crossfade.
    amounts: [Smoother; 2],
    sr: f32,
}

impl Cuts {
    fn new() -> Self {
        Self { corners: [NO_LOW_CUT, NO_HIGH_CUT].map(|hz| Smoother::new(hz.ln())), amounts: [Smoother::new(0.0); 2], sr: 48_000.0 }
    }

    fn prepare(&mut self, sr: f32) {
        self.sr = sr;
        self.corners.iter_mut().chain(&mut self.amounts).for_each(|s| s.set_time(30.0, sr));
    }

    fn aim(&mut self, low: f32, high: f32) {
        for (s, v) in self.corners.iter_mut().zip([low, high]) {
            s.set(v.ln());
        }
        for (s, on) in self.amounts.iter_mut().zip([low > NO_LOW_CUT, high < NO_HIGH_CUT]) {
            s.set(if on { 1.0 } else { 0.0 });
        }
    }

    fn snap(&mut self) {
        self.corners.iter_mut().chain(&mut self.amounts).for_each(Smoother::snap);
    }

    /// Ends each way whose next step, of `n` samples, would round to nothing, just short of where it leads: it would stay
    /// there for good.
    fn settle(&mut self, n: usize) {
        self.corners.iter_mut().filter(|s| s.is_still_for(n)).for_each(Smoother::snap);
        self.amounts.iter_mut().filter(|s| s.is_still()).for_each(Smoother::snap);
    }

    fn moving(&self) -> bool {
        self.corners.iter().any(Smoother::settling)
    }

    /// Whether either is heard, or on its way in or out.
    fn heard(&self) -> bool {
        self.amounts.iter().any(|s| s.settling() || s.value() > 0.0)
    }

    /// The corners of the filters for the next `n` samples, as [`Svf`] takes them.
    fn advance(&mut self, n: usize) -> [f32; 2] {
        let sr = self.sr;
        self.corners.each_mut().map(|corner| Self::coef(corner.advance(n), sr))
    }

    /// A corner, given as the logarithm of its frequency, as [`Svf`] takes it.
    fn coef(corner: f32, sr: f32) -> f32 {
        (std::f32::consts::PI * (corner.exp() / sr).min(0.49)).tan()
    }

    /// How many samples a cut goes on after the reverb has ended, until it is 80 dB down. It rings longest with its
    /// corner near 0 Hz or near half the sample rate, so on the way from one corner to another at one of the two.
    fn tail(&self) -> usize {
        // The filter's poles are at `(1 + p) / (1 - p)`, where `p` is `g` at 135 degrees.
        let ring = |g: f32| 10_000.0_f32.ln() / (SQRT_2 * g / (1.0 + g * g)).atanh();
        let longest = |s: &Smoother| ring(Self::coef(s.value(), self.sr)).max(ring(Self::coef(s.target(), self.sr)));
        let rings = self.corners.iter().zip(&self.amounts).filter(|(_, amount)| amount.settling() || amount.value() > 0.0);
        rings.map(|(corner, _)| longest(corner).ceil() as usize).sum()
    }
}

/// How the reverb is mixed at one sample.
#[derive(Clone, Copy, Default)]
struct Blend {
    mix: f32,
    gain: f32,
    /// How much of Low Cut and of High Cut is heard.
    cuts: [f32; 2],
}

/// One channel's convolution with one channel of the response, or with the two that lead from its
/// side to the left and to the right.
struct Lane {
    /// Its responses, for when the bands' controls move.
    splits: Vec<Arc<Split>>,
    /// The first [`BLOCK`] samples of each of its responses, last first.
    heads: Vec<Vec<f32>>,
    /// Those they fade to, and how many samples of the fade are left.
    next_heads: Vec<Vec<f32>>,
    head_left: usize,
    /// The last [`BLOCK`] input samples, written twice so that they are always one slice.
    history: Vec<f32>,
    at: usize,
    /// The short block so far.
    block: Vec<f32>,
    pos: usize,
    stages: Vec<Stage>,
    /// The sample that comes next.
    now: usize,
}

impl Lane {
    fn clear(&mut self) {
        self.history.iter_mut().chain(&mut self.block).for_each(|v| *v = 0.0);
        self.stages.iter_mut().for_each(Stage::clear);
        (self.at, self.pos, self.now) = (0, 0, 0);
        self.settle();
    }

    /// Plays what was made anew from here on, without a fade.
    fn settle(&mut self) {
        if std::mem::take(&mut self.head_left) > 0 {
            self.end_fade();
        }
        self.stages.iter_mut().for_each(Stage::settle);
    }

    fn end_fade(&mut self) {
        for (head, next) in self.heads.iter_mut().zip(&self.next_heads) {
            head.copy_from_slice(next);
        }
    }

    /// Works out the heads as `shape` has them, and fades to them from what plays now. Doesn't allocate.
    fn renew_heads(&mut self, shape: &Shape) {
        let old = self.head_left as f32 / XFADE as f32;
        for ((split, head), next) in self.splits.iter().zip(&mut self.heads).zip(&mut self.next_heads) {
            let mut new = [Complex32::default(); BLOCK];
            split.shaped(0, shape, &mut new, PARTS[0]);
            for ((now, next), new) in head.iter_mut().zip(next).zip(new.iter().rev()) {
                if self.head_left > 0 {
                    *now = *now * old + *next * (1.0 - old);
                }
                *next = new.re;
            }
        }
        self.head_left = XFADE;
    }

    /// Takes the next samples of the lane's channel, and adds what each of its responses makes of
    /// them to the output of the same place in `outs`.
    fn hear(&mut self, input: &[f32], transforms: &mut [Transform], outs: &mut [Output], heard: usize) {
        for x in input {
            let dry = if x.is_finite() { *x } else { 0.0 };
            // The newest BLOCK samples, oldest first, against the head, last tap first.
            for at in [self.at, self.at + BLOCK] {
                if let Some(slot) = self.history.get_mut(at) {
                    *slot = dry;
                }
            }
            self.at = (self.at + 1) % BLOCK;
            let recent = self.history.get(self.at..self.at + BLOCK).unwrap_or_default();
            if self.head_left == 0 {
                for (out, head) in outs.iter_mut().zip(&self.heads) {
                    out.add(self.now, dot(recent, head));
                }
            } else {
                self.head_left -= 1;
                let old = self.head_left as f32 / XFADE as f32;
                for (out, (head, next)) in outs.iter_mut().zip(self.heads.iter().zip(&self.next_heads)) {
                    out.add(self.now, dot(recent, head) * old + dot(recent, next) * (1.0 - old));
                }
                if self.head_left == 0 {
                    self.end_fade();
                }
            }
            self.now += 1;
            if let Some(slot) = self.block.get_mut(self.pos) {
                *slot = dry;
            }
            self.pos += 1;
            if self.pos == BLOCK {
                self.tick(transforms, outs, heard);
            }
        }
    }

    /// The short block is full: every stage takes it and does its share of work.
    fn tick(&mut self, transforms: &mut [Transform], outs: &mut [Output], heard: usize) {
        for (stage, t) in self.stages.iter_mut().zip(transforms) {
            stage.take(&self.block, t, outs, heard, self.now);
            stage.advance(t, outs, heard);
        }
        self.pos = 0;
    }
}

/// The transforms of one stage and what they work in, shared by the lanes.
struct Transform {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex32>,
    /// A partition of the response being transformed.
    work: Vec<Complex32>,
}

impl Transform {
    /// For partitions of `size` samples.
    fn new(planner: &mut FftPlanner<f32>, size: usize) -> Self {
        let forward = planner.plan_fft_forward(2 * size);
        let inverse = planner.plan_fft_inverse(2 * size);
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        Self { forward, inverse, scratch: vec![Complex32::default(); scratch], work: vec![Complex32::default(); 2 * size] }
    }
}

/// `a` and `b` multiplied sample by sample and summed, eight sums side by side.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0.0_f32; 8];
    let ((a8, a_rest), (b8, b_rest)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, h) in a8.iter().zip(b8) {
        for ((sum, x), h) in sums.iter_mut().zip(x).zip(h) {
            *sum += x * h;
        }
    }
    sums.iter().sum::<f32>() + a_rest.iter().zip(b_rest).map(|(x, h)| x * h).sum::<f32>()
}

pub struct ConvolutionReverb {
    p: Params,
    sr: f32,
    ch: usize,
    /// The loaded response as its file has it (one, two or, in true stereo, four channels) and its
    /// sample rate.
    impulse: Vec<Vec<f32>>,
    impulse_sr: f32,
    /// The response's length at the session's rate, as it is played.
    frames: usize,
    /// How long the response's bands ring.
    ringing: Ringing,
    /// What the bands' controls make of the response.
    shape: Shape,
    /// The partition to make anew next (see [`ConvolutionReverb::renew`]), how many are left, and
    /// for how many samples of response the short blocks so far have allowed.
    renewing: (usize, usize, usize),
    offline: bool,
    /// Nothing has played since the last reset.
    fresh: bool,
    /// One of each for every channel of the track.
    lanes: Vec<Lane>,
    outputs: Vec<Output>,
    /// One for each of [`STAGES`].
    transforms: Vec<Transform>,
    pre: PreDelay,
    mix: Smoother,
    gain: Smoother,
    cuts: Cuts,
    ramp: [Blend; RAMP],
}

impl Default for ConvolutionReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl ConvolutionReverb {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let mut r = Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            ch: 0,
            impulse: Vec::new(),
            impulse_sr: 48_000.0,
            frames: 0,
            ringing: Ringing::default(),
            shape: Shape::default(),
            renewing: (0, 0, 0),
            offline: false,
            fresh: true,
            lanes: Vec::new(),
            outputs: Vec::new(),
            transforms: STAGES.iter().map(|(size, ..)| Transform::new(&mut planner, *size)).collect(),
            pre: PreDelay::default(),
            mix: Smoother::new(0.0),
            gain: Smoother::new(1.0),
            cuts: Cuts::new(),
            ramp: [Blend::default(); RAMP],
        };
        r.update();
        r.mix.snap();
        r.gain.snap();
        r.cuts.snap();
        r
    }

    fn update(&mut self) {
        self.mix.set(self.p.v(0) / 100.0);
        self.gain.set(db_to_gain(self.p.v(3)));
        self.cuts.aim(self.p.v(4), self.p.v(5));
        let shape = self.shaped();
        if shape != self.shape {
            self.shape = shape;
            self.renewing.1 = self.partitions();
        }
    }

    /// What the bands' controls make of the response that is loaded. A band that is off is left as
    /// it was recorded.
    fn shaped(&self) -> Shape {
        let mut shape = Shape::default();
        for b in 0..BANDS {
            let first = FIRST_BAND + b * PER_BAND;
            if self.p.on(first) {
                shape.set(b, db_to_gain(self.p.v(first + 2)), self.p.v(first + 1) / 100.0, &self.ringing, self.sr);
            }
        }
        shape
    }

    /// How many partitions all lanes have, counting the heads of each.
    fn partitions(&self) -> usize {
        self.lanes.iter().map(|l| 1 + l.stages.iter().map(Stage::parts).sum::<usize>()).sum()
    }

    /// `blocks` short blocks have played: makes the partitions anew that are due, in turn, with the
    /// controls as they are now. Moving one starts the count over but not the turn, so all follow
    /// while a control keeps moving, and all have the last setting when it stops. A partition waits
    /// for a moment in which no stage has a long transform of its own.
    fn renew(&mut self, blocks: usize) {
        if self.renewing.1 == 0 {
            return;
        }
        // (What waited for its moment is not made up for in one go)
        let longest = STAGES.iter().map(|s| s.0).max().unwrap_or(BLOCK);
        self.renewing.2 = (self.renewing.2 + blocks * RENEW).min(longest.max(blocks * RENEW));
        let near = blocks * BLOCK;
        if self.lanes.iter().flat_map(|l| &l.stages).any(|s| s.size > RENEW / 2 && (s.fill < near || s.fill + near >= s.size)) {
            return;
        }
        while self.renewing.1 > 0 {
            let cost = self.cost(self.renewing.0);
            if cost > self.renewing.2 {
                return;
            }
            self.renewing.2 -= cost;
            self.renew_one();
        }
        self.renewing.2 = 0;
    }

    /// Makes all of them anew at once, and plays them from here on: not for the audio thread.
    fn renew_all(&mut self) {
        while self.renewing.1 > 0 {
            self.renew_one();
        }
        self.lanes.iter_mut().for_each(Lane::settle);
        self.renewing.2 = 0;
    }

    /// How long partition `n` is.
    fn cost(&self, n: usize) -> usize {
        self.find(n).map_or(0, |(lane, at)| at.map_or(BLOCK, |(s, _)| self.lanes.get(lane).and_then(|l| l.stages.get(s)).map_or(0, |s| s.size)))
    }

    /// The lane of partition `n`, and its stage and place there; `None` in place of these for the head.
    fn find(&self, mut n: usize) -> Option<(usize, Option<(usize, usize)>)> {
        for (l, lane) in self.lanes.iter().enumerate() {
            if n == 0 {
                return Some((l, None));
            }
            n -= 1;
            for (s, stage) in lane.stages.iter().enumerate() {
                if n < stage.parts() {
                    return Some((l, Some((s, n))));
                }
                n -= stage.parts();
            }
        }
        None
    }

    fn renew_one(&mut self) {
        let (n, left, _) = self.renewing;
        (self.renewing.0, self.renewing.1) = ((n + 1) % self.partitions().max(1), left.saturating_sub(1));
        let Some((lane, at)) = self.find(n) else { return };
        let Some(lane) = self.lanes.get_mut(lane) else { return };
        let Some((s, j)) = at else {
            lane.renew_heads(&self.shape);
            return;
        };
        if let (Some(stage), Some(t)) = (lane.stages.get_mut(s), self.transforms.get_mut(s)) {
            stage.renew(j, &lane.splits, &self.shape, t);
        }
    }

    fn pre_delay(&self) -> usize {
        (self.p.v(1) * 0.001 * self.sr) as usize
    }

    /// How much of the response Length lets through, in samples: `usize::MAX` for all of it.
    fn heard(&self) -> usize {
        if self.p.v(2) >= 100.0 { usize::MAX } else { (self.frames as f32 * self.p.v(2) / 100.0) as usize }
    }

    /// Where the response as it is played ends: the end of the last partition that sounds. The
    /// head always sounds.
    fn played(&self) -> usize {
        let heard = self.heard();
        let stages = self.lanes.first().map_or(&[][..], |l| l.stages.as_slice());
        let ends = stages.iter().flat_map(|s| (0..s.parts()).filter(move |j| s.level(*j, heard) > 0.0).map(move |j| s.end(j)));
        self.frames.min(ends.max().unwrap_or(0).max(BLOCK))
    }

    /// The response at `rate`, at most [`MAX_IMPULSE_SECONDS`] long, as loud as its file has it.
    fn at_rate(&self, rate: f32) -> Vec<Vec<f32>> {
        let (from, to) = (self.impulse_sr.round() as u32, rate.round() as u32);
        let mut taps =
            if from == to || self.impulse.is_empty() { self.impulse.clone() } else { crate::offline::resample_response(&self.impulse, from, to) };
        taps.iter_mut().for_each(|c| c.truncate((MAX_IMPULSE_SECONDS * rate) as usize));
        // Only a stereo track has the two sides that a true-stereo response tells apart. Any other
        // plays it as the stereo response it is to a sound in the middle.
        if let [ll, lr, rl, rr] = taps.as_slice()
            && self.ch != 2
        {
            taps = vec![sum(ll, rl), sum(lr, rr)];
        }
        taps
    }

    /// The response at the session's rate, scaled so that the louder of its channels has an energy
    /// of 1: noise comes out as loud as it went in, whatever level the file was recorded at. In true
    /// stereo that is the louder side, with what reaches it from both.
    ///
    /// At twice the rate the same response has twice the samples, so with an energy of 1 it would
    /// play what people hear 3 dB louder. Above [`LEVEL_RATE`] it is scaled to the level it has
    /// there instead, but never to an energy above 1: a response with hardly anything below 24 kHz
    /// would be raised without limit.
    fn fitted(&self) -> Vec<Vec<f32>> {
        let energy = |c: &Vec<f32>| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        let loudest = |taps: &[Vec<f32>]| match taps {
            [ll, lr, rl, rr] => (energy(ll) + energy(rl)).max(energy(lr) + energy(rr)),
            _ => taps.iter().map(energy).fold(0.0, f64::max),
        };
        let mut taps = self.at_rate(self.sr);
        let all = loudest(&taps);
        // A true-stereo response whose sides cancel each other in the middle is silent there, but it is a response.
        if all <= 0.0 && taps.len() < self.impulse.len() && loudest(&self.impulse) > 0.0 {
            return taps;
        }
        if all <= 0.0 || !all.is_finite() {
            return Vec::new();
        }
        // In double precision: the scale of a very quiet response is beyond what a single holds.
        let mut scale = 1.0 / all.sqrt();
        if self.sr > LEVEL_RATE {
            let audible = loudest(&self.at_rate(LEVEL_RATE));
            scale = scale.min(f64::from(LEVEL_RATE) / f64::from(self.sr) / audible.sqrt());
        }
        taps.iter_mut().flatten().for_each(|v| *v = (f64::from(*v) * scale) as f32);
        taps
    }

    /// Builds the lanes and outputs for the loaded response, the session's rate and the track's
    /// channels. Allocates and transforms: never called from `process`.
    fn rebuild(&mut self) {
        let mut taps = self.fitted();
        self.frames = taps.iter().map(Vec::len).max().unwrap_or(0);
        self.ringing = bands::analyse(&taps.iter().map(Vec::as_slice).collect::<Vec<_>>(), self.sr);
        self.shape = self.shaped();
        // A mono track plays a stereo response as the mean of its sides; other tracks give each
        // channel the response's channel of the same side, or in true stereo the two that lead from it.
        if let ([left, right], 1) = (taps.as_slice(), self.ch) {
            taps = vec![sum(left, right).iter().map(|v| 0.5 * v).collect()];
        }
        let true_stereo = taps.len() == 4;
        let mut splits: Vec<Arc<Split>> = Vec::new();
        while self.ch > 0 && !taps.is_empty() {
            let rest = taps.split_off(taps.len().min(2));
            splits.extend(Split::new(std::mem::replace(&mut taps, rest), self.sr).into_iter().map(Arc::new));
        }
        let pre = (MAX_PREDELAY_MS * 0.001 * self.sr) as usize + 1;
        let (mut lanes, mut outputs) = (Vec::new(), Vec::new());
        for c in 0..if splits.is_empty() { 0 } else { self.ch } {
            let of_lane = if true_stereo { splits.iter().skip(2 * c).take(2) } else { splits.iter().skip(c % splits.len()).take(1) };
            let splits: Vec<Arc<Split>> = of_lane.cloned().collect();
            let heads = vec![vec![0.0; BLOCK]; splits.len()];
            let stages = self.transforms.iter_mut().enumerate().filter_map(|(i, t)| stage(&splits, &self.shape, i, c, t)).collect();
            let mut lane = Lane {
                splits,
                next_heads: heads.clone(),
                heads,
                head_left: 0,
                history: vec![0.0; 2 * BLOCK],
                at: 0,
                block: vec![0.0; BLOCK],
                pos: 0,
                stages,
                now: 0,
            };
            lane.renew_heads(&self.shape);
            lane.settle();
            lanes.push(lane);
            outputs.push(Output { ring: vec![0.0; RING], now: 0, pre: vec![0.0; pre], pre_at: 0, cuts: Default::default() });
        }
        (self.lanes, self.outputs) = (lanes, outputs);
        self.renewing = (0, 0, 0);
        self.pre = PreDelay::default();
    }
}

fn tap(response: &[f32], k: usize) -> f32 {
    response.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// `a` and `b` added sample by sample, as long as the longer.
fn sum(a: &[f32], b: &[f32]) -> Vec<f32> {
    (0..a.len().max(b.len())).map(|k| tap(a, k) + tap(b, k)).collect()
}

/// How far into one of its blocks stage `index` begins counting samples on channel `lane`, in
/// whole short blocks. A stage transforms forward in the short block that completes one of its
/// blocks and back in the one before that (the last of the steps `advance` spreads), so two
/// stages keep clear of each other when those two short blocks of the one are never those of the
/// other. The table's counts and the quarter block between channels do that for two channels.
fn phase(index: usize, lane: usize) -> usize {
    let (size, _, first) = STAGES.get(index).copied().unwrap_or((BLOCK, BLOCK, 0));
    (first + lane * (size / 4)) % size / BLOCK * BLOCK
}

/// Stage `index` for channel `lane` of a response, or of a second one that is played along with it, as `shape` has them, or
/// `None` when they end before it begins. Allocates and transforms.
fn stage(splits: &[Arc<Split>], shape: &Shape, index: usize, lane: usize, t: &mut Transform) -> Option<Stage> {
    let (size, start, _) = *STAGES.get(index)?;
    let phase = phase(index, lane);
    let end = STAGES.get(index + 1).map_or(usize::MAX, |next| next.1).min(splits.iter().map(|s| s.whole.len()).max()?);
    let parts = end.checked_sub(start).filter(|covered| *covered > 0)?.div_ceil(size);
    let bins = if splits.len() > 1 { 2 * size } else { size + 1 };
    let kernel = vec![Complex32::default(); parts * bins];
    let mut stage = Stage {
        size,
        start,
        phase,
        next: kernel.clone(),
        kernel,
        bins,
        renewed: vec![false; parts],
        change: vec![Complex32::default(); bins],
        changes: false,
        spectra: vec![Complex32::default(); parts * (size + 1)],
        newest: 0,
        window: vec![0.0; 2 * size],
        fill: phase,
        acc: vec![Complex32::default(); 2 * size],
        pending: false,
        done: 0,
        ticks: 0,
        due: 0,
    };
    (0..parts).for_each(|j| stage.renew(j, splits, shape, t));
    stage.settle();
    Some(stage)
}

impl Plugin for ConvolutionReverb {
    fn info(&self) -> &'static PluginInfo {
        &INFO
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
        self.ch = sane_channels(channels);
        self.mix.set_time(30.0, self.sr);
        self.gain.set_time(30.0, self.sr);
        self.cuts.prepare(self.sr);
        self.update();
        self.rebuild();
        self.reset();
    }

    fn reset(&mut self) {
        self.lanes.iter_mut().for_each(Lane::clear);
        self.outputs.iter_mut().for_each(Output::clear);
        self.pre = PreDelay::default();
        self.fresh = true;
        self.mix.snap();
        self.gain.snap();
        self.cuts.snap();
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn load_impulse(&mut self, impulse: Option<&dyn SampleSource>) -> bool {
        // Four channels are true stereo; of any other number, the first two are played.
        let played = impulse.map_or(0, |s| if s.num_channels() == 4 { 4 } else { s.num_channels().min(2) });
        self.impulse = impulse.map_or_else(Vec::new, |s| (0..played).filter_map(|c| s.channel(c).map(<[f32]>::to_vec)).collect());
        let rate = impulse.map_or(self.sr, |s| s.sample_rate());
        self.impulse_sr = if rate.is_finite() && rate >= 1.0 { rate.min(1_536_000.0) } else { self.sr };
        self.rebuild();
        true
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len()).min(self.lanes.len());
        // Without a response there is no reverb to mix in: the track passes as it is.
        if ch == 0 {
            return;
        }
        let frames = frames_in(io, frames, ch);
        // A render takes the time to start with its settings.
        if std::mem::take(&mut self.fresh) && self.offline {
            self.renew_all();
        }
        let wanted = self.pre_delay();
        let heard = self.heard();
        let mut done = 0;
        while done < frames {
            self.pre.aim(wanted);
            let PreDelay { now, next, left } = self.pre;
            let delay = now.unwrap_or(wanted);
            let step = if self.cuts.moving() { CUT_STEP } else { RAMP };
            let n = (frames - done).min(step).min(if left > 0 { left } else { RAMP });
            self.cuts.settle(n);
            let cut = self.cuts.heard();
            let corners = self.cuts.advance(n);
            for slot in self.ramp.iter_mut().take(n) {
                *slot = Blend { mix: self.mix.next(), gain: self.gain.next(), cuts: self.cuts.amounts.each_mut().map(Smoother::next) };
            }
            // Every lane first: in true stereo both of them add to both outputs.
            for (c, (lane, buf)) in self.lanes.iter_mut().zip(io.iter()).take(ch).enumerate() {
                let reached = if lane.heads.len() > 1 { 0..ch } else { c..c + 1 };
                let (Some(stretch), Some(outs)) = (buf.get(done..done + n), self.outputs.get_mut(reached)) else { continue };
                lane.hear(stretch, &mut self.transforms, outs, heard);
            }
            for (out, buf) in self.outputs.iter_mut().zip(io.iter_mut()).take(ch) {
                let Some(stretch) = buf.get_mut(done..done + n) else { continue };
                if !cut {
                    out.cuts = Default::default();
                }
                for (i, (x, Blend { mix, gain, cuts })) in stretch.iter_mut().zip(self.ramp).enumerate() {
                    let dry = if x.is_finite() { *x } else { 0.0 };
                    out.push();
                    let mut wet = out.late(delay);
                    if left > 0 {
                        let t = 1.0 - (left - i) as f32 / XFADE as f32;
                        wet = wet * (1.0 - t) + out.late(next) * t;
                    }
                    if cut {
                        let ([low, high], [low_corner, high_corner]) = (&mut out.cuts, corners);
                        wet += (low.highpass(wet, low_corner, SQRT_2) - wet) * cuts[0];
                        wet += (high.lowpass(wet, high_corner, SQRT_2) - wet) * cuts[1];
                    }
                    *x = dry * (1.0 - mix) + wet * gain * mix;
                }
            }
            self.pre.advance(n);
            done += n;
            let pos = self.lanes.first().map_or(0, |l| l.pos);
            self.renew((n + BLOCK - 1 - pos) / BLOCK);
        }
    }

    fn tail_samples(&self) -> usize {
        // While the pre-delay moves, the ones on the way still sound.
        if self.lanes.is_empty() { 0 } else { self.pre_delay().max(self.pre.longest()) + self.played() + self.cuts.tail() }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::SampleBuffer;
    use crate::util::Rng;

    fn noise(seed: u32, len: usize) -> Vec<f32> {
        let mut rng = Rng::new(seed);
        (0..len).map(|_| rng.bipolar()).collect()
    }

    /// A reverb on a track of `channels`, all wet, playing `impulse` (recorded at `rate`).
    fn reverb(impulse: Vec<Vec<f32>>, rate: f32, channels: usize) -> ConvolutionReverb {
        let mut r = ConvolutionReverb::new();
        r.set_param("mix", 100.0);
        r.load_impulse(Some(&SampleBuffer { sample_rate: rate, channels: impulse }));
        r.prepare(48_000.0, 512, channels);
        r
    }

    /// `input` through `r`, handed over `block` frames at a time.
    fn run(r: &mut ConvolutionReverb, input: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
        let mut out: Vec<Vec<f32>> = input.iter().map(|_| Vec::new()).collect();
        let len = input[0].len();
        let mut at = 0;
        while at < len {
            let n = block.min(len - at);
            let mut io: Vec<Vec<f32>> = input.iter().map(|c| c[at..at + n].to_vec()).collect();
            r.process(&mut io, n);
            out.iter_mut().zip(io).for_each(|(o, b)| o.extend(b));
            at += n;
        }
        out
    }

    /// What convolving `x` with `h` gives, worked out the slow way, as long as `x`.
    fn slow(x: &[f32], h: &[f32]) -> Vec<f32> {
        (0..x.len()).map(|n| (0..h.len().min(n + 1)).map(|k| f64::from(h[k]) * f64::from(x[n - k])).sum::<f64>() as f32).collect()
    }

    fn scaled(h: &[f32]) -> Vec<f32> {
        let energy: f64 = h.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
        h.iter().map(|v| (f64::from(*v) / energy.sqrt()) as f32).collect()
    }

    fn close(a: &[f32], b: &[f32], tolerance: f32) {
        assert_eq!(a.len(), b.len());
        let worst = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < tolerance, "worst difference {worst}");
    }

    #[test]
    fn a_single_click_at_any_place_in_the_response_delays_the_track_by_that_much_and_no_more() {
        let x = noise(1, 6000);
        // In the directly convolved head, on its edge, in the first partitions, on later edges and beyond.
        for delay in [0, 1, 63, 64, 65, 127, 128, 511, 512, 513, 1023, 1024, 1025, 1536, 3000] {
            let mut h = vec![0.0; delay + 1];
            h[delay] = 0.5;
            let mut r = reverb(vec![h], 48_000.0, 1);
            let y = run(&mut r, std::slice::from_ref(&x), 512).remove(0);
            let mut want = vec![0.0; delay.min(x.len())];
            want.extend(&x[..x.len() - delay]);
            close(&y, &want, 1e-4);
        }
    }

    #[test]
    fn the_output_is_the_convolution_whatever_the_size_of_the_blocks_it_is_asked_for_in() {
        let x = noise(2, 9000);
        let h: Vec<f32> = noise(3, 2900).iter().enumerate().map(|(i, v)| v * (-(i as f32) / 600.0).exp()).collect();
        let want = slow(&x, &scaled(&h));
        for block in [1, 64, 300, 512, 777, 4096] {
            let mut r = reverb(vec![h.clone()], 48_000.0, 1);
            close(&run(&mut r, std::slice::from_ref(&x), block).remove(0), &want, 2e-3);
        }
    }

    #[test]
    fn a_stereo_response_plays_each_side_on_its_own_side_and_its_mean_on_a_mono_track() {
        let (l, r) = (noise(4, 1500), noise(5, 1500));
        let x = vec![noise(6, 4000), noise(7, 4000)];
        // The louder side has an energy of 1 after loading; both sides keep their balance.
        let energy = |c: &[f32]| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        let scale = (1.0 / energy(&l).max(energy(&r)).sqrt()) as f32;
        let side = |c: &[f32]| c.iter().map(|v| v * scale).collect::<Vec<f32>>();
        let mut stereo = reverb(vec![l.clone(), r.clone()], 48_000.0, 2);
        let y = run(&mut stereo, &x, 512);
        close(&y[0], &slow(&x[0], &side(&l)), 2e-3);
        close(&y[1], &slow(&x[1], &side(&r)), 2e-3);
        // A mono response on a stereo track is the same room on both sides.
        let mut mono_response = reverb(vec![l.clone()], 48_000.0, 2);
        let y = run(&mut mono_response, &x, 512);
        close(&y[1], &slow(&x[1], &scaled(&l)), 2e-3);
        let mut mono_track = reverb(vec![l.clone(), r.clone()], 48_000.0, 1);
        let mean: Vec<f32> = side(&l).iter().zip(side(&r)).map(|(a, b)| 0.5 * (a + b)).collect();
        close(&run(&mut mono_track, &x[..1], 512)[0], &slow(&x[0], &mean), 2e-3);
    }

    /// A true-stereo response that reaches into every stage, its four channels all different, and
    /// the scale that brings its louder side to an energy of 1.
    fn hall() -> (Vec<Vec<f32>>, f32) {
        let hall: Vec<Vec<f32>> = (0..4).map(|c| sparse(30 + c, 50_000, &[c as usize, 70, 900, 1500, 9000, 33_000, 49_999 - c as usize])).collect();
        let energy = |c: usize| hall[c].iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        let louder = (energy(0) + energy(2)).max(energy(1) + energy(3));
        (hall, (1.0 / louder.sqrt()) as f32)
    }

    #[test]
    fn in_true_stereo_each_side_is_heard_on_both_through_its_own_two_responses() {
        let (h, scale) = hall();
        let of = |c: usize| h[c].iter().map(|v| v * scale).collect::<Vec<f32>>();
        // A single sample on one side gives its two responses, and nothing of the other side's.
        let one: Vec<f32> = (0..50_000).map(|n| if n == 0 { 1.0 } else { 0.0 }).collect();
        for block in [64, 777] {
            for side in 0..2 {
                let mut x = vec![vec![0.0; 50_000]; 2];
                x[side].clone_from(&one);
                let y = run(&mut reverb(h.clone(), 48_000.0, 2), &x, block);
                close(&y[0], &of(2 * side), 1e-6);
                close(&y[1], &of(2 * side + 1), 1e-6);
            }
        }
        // Both sides at once add up.
        let x = vec![noise(34, 60_000), noise(35, 60_000)];
        let y = run(&mut reverb(h.clone(), 48_000.0, 2), &x, 512);
        for (side, y) in y.iter().enumerate() {
            let (left, right) = (slow_sparse(&x[0], &of(side)), slow_sparse(&x[1], &of(side + 2)));
            close(y, &left.iter().zip(&right).map(|(l, r)| l + r).collect::<Vec<f32>>(), 2e-3);
        }
    }

    /// What crosses over is cut like the rest: the filters come after the two sides are added up.
    #[test]
    fn in_true_stereo_the_cuts_filter_what_reaches_each_side_from_both() {
        let (h, _) = hall();
        // A sound on the left alone: the right channel has only what crosses over.
        let x = vec![noise(38, 60_000), vec![0.0; 60_000]];
        let open = run(&mut reverb(h.clone(), 48_000.0, 2), &x, 512);
        let mut r = reverb(h, 48_000.0, 2);
        r.set_param("low_cut", 300.0);
        r.set_param("high_cut", 4000.0);
        r.reset();
        let coef = |hz: f32| Cuts::coef(hz.ln(), 48_000.0);
        for (got, open) in run(&mut r, &x, 512).iter().zip(&open) {
            let (mut low, mut high) = (Svf::default(), Svf::default());
            let want: Vec<f32> = open.iter().map(|v| high.lowpass(low.highpass(*v, coef(300.0), SQRT_2), coef(4000.0), SQRT_2)).collect();
            close(got, &want, 1e-4);
            assert!(level(got, open) < -3.0, "the cuts take something away");
        }
    }

    #[test]
    fn a_true_stereo_response_is_as_loud_as_a_stereo_one() {
        let x = vec![noise(36, 40_000), noise(37, 40_000)];
        let h: Vec<Vec<f32>> = (0..4).map(|c| noise(40 + c, 3000)).collect();
        // A room that keeps the sides apart is the stereo response of its two direct channels.
        let silent = vec![0.0; 3000];
        let apart = run(&mut reverb(vec![h[0].clone(), silent.clone(), silent, h[3].clone()], 48_000.0, 2), &x, 512);
        let stereo = run(&mut reverb(vec![h[0].clone(), h[3].clone()], 48_000.0, 2), &x, 512);
        close(&apart[0], &stereo[0], 1e-4);
        close(&apart[1], &stereo[1], 1e-4);
        // One that joins them gives each side as much, from both.
        let joined = run(&mut reverb(h, 48_000.0, 2), &x, 512);
        let level = |y: &[Vec<f32>]| 10.0 * y.iter().flat_map(|c| &c[3000..]).map(|v| v * v).sum::<f32>().log10();
        assert!((level(&joined) - level(&stereo)).abs() < 1.0, "{} dB against {} dB", level(&joined), level(&stereo));
    }

    /// One channel has no sides, and beyond two the reverb does not know which speaker a channel is.
    #[test]
    fn a_mono_or_surround_track_plays_a_true_stereo_response_folded_to_stereo() {
        let (h, _) = hall();
        let middle = vec![sum(&h[0], &h[2]), sum(&h[1], &h[3])];
        for channels in [1, 6] {
            let x: Vec<Vec<f32>> = (0..channels).map(|c| noise(50 + c as u32, 60_000)).collect();
            let y = run(&mut reverb(h.clone(), 48_000.0, channels), &x, 512);
            assert_eq!(y, run(&mut reverb(middle.clone(), 48_000.0, channels), &x, 512), "{channels} channels");
            // Sides that cancel each other are heard as silence, not as the dry track.
            let minus = |side: &[f32]| side.iter().map(|v| -v).collect::<Vec<_>>();
            let apart = vec![h[0].clone(), h[1].clone(), minus(&h[0]), minus(&h[1])];
            let y = run(&mut reverb(apart, 48_000.0, channels), &x, 512);
            assert!(y.iter().flatten().all(|v| *v == 0.0), "{channels} channels");
        }
    }

    #[test]
    fn without_a_response_the_track_passes_as_it_is() {
        let x = noise(8, 2000);
        let mut r = ConvolutionReverb::new();
        r.prepare(48_000.0, 512, 1);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
        assert_eq!(r.tail_samples(), 0);
        // Silence is no response either, and a response can be taken away again.
        let mut r = reverb(vec![vec![0.0; 1000]], 48_000.0, 1);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
        let mut r = reverb(vec![noise(9, 1000)], 48_000.0, 1);
        r.load_impulse(None);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
    }

    #[test]
    fn a_response_recorded_at_another_rate_keeps_its_timing() {
        // A click a tenth of a second into a 96 kHz response is a tenth of a second at 48 kHz too.
        let mut h = vec![0.0; 19_200];
        h[9600] = 1.0;
        let mut r = reverb(vec![h], 96_000.0, 1);
        let mut x = vec![0.0; 9000];
        x[0] = 1.0;
        let y = run(&mut r, &[x], 512).remove(0);
        let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!((4795..=4805).contains(&peak), "{peak}");
        assert!((9590..=9610).contains(&r.tail_samples()), "{}", r.tail_samples());
    }

    #[test]
    fn a_response_is_as_loud_in_a_session_at_a_higher_rate() {
        // A tenth of a second of a room in stereo, the right side quieter, recorded at `rate`.
        let side = |seed: u32, rate: f32, level: f32| -> Vec<f32> {
            let (mut low, steps) = (0.0, noise(seed, (0.1 * rate) as usize));
            let mut fall = |i: usize, v: &f32| {
                low += 0.2 * (v - low);
                level * low * (-(i as f32) / (0.02 * rate)).exp()
            };
            steps.iter().enumerate().map(|(i, v)| fall(i, v)).collect()
        };
        // How loud a tone comes out on each channel once the whole response sounds, in dB.
        let level = |impulse: &[Vec<f32>], rate: f32, channels: usize, session: f32| -> Vec<f32> {
            let mut r = reverb(impulse.to_vec(), rate, channels);
            r.prepare(session, 512, channels);
            let tone: Vec<f32> = (0..(0.15 * session) as usize).map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / session).sin()).collect();
            let from = (0.11 * session) as usize;
            let rms = |c: &Vec<f32>| (c[from..].iter().map(|v| v * v).sum::<f32>() / (c.len() - from) as f32).sqrt();
            run(&mut r, &vec![tone; channels], 512).iter().map(|c| crate::gain_to_db(rms(c))).collect()
        };
        for rate in [48_000.0, 96_000.0] {
            let stereo = [side(30, rate, 0.2), side(31, rate, 0.1)];
            for (impulse, channels) in [(&stereo[..1], 1), (&stereo[..], 1), (&stereo[..], 2)] {
                let want = level(impulse, rate, channels, 48_000.0);
                for session in [88_200.0, 96_000.0, 192_000.0] {
                    let got = level(impulse, rate, channels, session);
                    let same = got.iter().zip(&want).all(|(a, b)| (a - b).abs() < 0.5);
                    assert!(same, "a {rate} Hz response on {channels} channels: {got:?} dB at {session} Hz, {want:?} at 48 kHz");
                }
            }
        }
    }

    /// Half of a sample's wave at another rate comes before it. A response that opens with its direct sound, as a trimmed
    /// one does, keeps that half: its direct sound and its echo stay as loud against each other.
    #[test]
    fn a_response_that_opens_with_its_direct_sound_is_as_loud_at_every_rate() {
        // An echo 10 ms after the direct sound: against each other at 1 kHz with this sign, and together with the other.
        for echo in [-0.3, 0.3] {
            for rate in [44_100.0, 48_000.0, 96_000.0] {
                let mut impulse = vec![0.0; (0.1 * rate) as usize];
                impulse[0] = 1.0;
                impulse[(0.01 * rate) as usize] = echo;
                let level = |session: f32, hz: f32| {
                    let mut r = reverb(vec![impulse.clone()], rate, 1);
                    r.prepare(session, 512, 1);
                    let tone: Vec<f32> = (0..(0.2 * session) as usize).map(|i| (std::f32::consts::TAU * hz * i as f32 / session).sin()).collect();
                    let y = run(&mut r, &[tone], 512).remove(0);
                    let steady = &y[(0.1 * session) as usize..];
                    crate::gain_to_db((2.0 * steady.iter().map(|v| v * v).sum::<f32>() / steady.len() as f32).sqrt())
                };
                for hz in [100.0, 1000.0, 5000.0] {
                    let want = crate::gain_to_db((1.0 + echo) / (1.0 + echo * echo).sqrt());
                    for session in [44_100.0, 48_000.0, 88_200.0, 96_000.0, 192_000.0] {
                        let got = level(session, hz);
                        assert!((got - want).abs() < 0.5, "echo {echo} at {rate} Hz in a session at {session} Hz: {got} dB at {hz} Hz, not {want}");
                    }
                }
            }
        }
    }

    /// Nearly all of it is above what a session at 48 kHz can hold: brought to the level it has
    /// there, it would come out hundreds of times too loud.
    #[test]
    fn a_response_of_ultrasound_is_not_raised_above_the_track() {
        let whistle = (0..9600).map(|i| (std::f32::consts::TAU * 40_000.0 * i as f32 / 96_000.0).sin()).collect();
        let mut r = reverb(vec![whistle], 96_000.0, 1);
        r.prepare(96_000.0, 512, 1);
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        let x = noise(32, 48_000);
        let y = run(&mut r, std::slice::from_ref(&x), 512).remove(0);
        assert!(rms(&y) < 2.0 * rms(&x), "{} from {}", rms(&y), rms(&x));
    }

    #[test]
    fn mix_gain_pre_delay_and_length_shape_the_reverb() {
        let x = noise(10, 12_000);
        let mut click = vec![0.0; 1];
        click[0] = 1.0;
        // Half dry, half the response 6 dB up, 10 ms late.
        let mut r = reverb(vec![click], 48_000.0, 1);
        r.set_param("mix", 50.0);
        r.set_param("gain", 6.0);
        r.set_param("pre_delay", 10.0);
        r.reset();
        let y = run(&mut r, std::slice::from_ref(&x), 512).remove(0);
        let up = db_to_gain(6.0);
        let want: Vec<f32> = (0..x.len()).map(|n| 0.5 * x[n] + if n >= 480 { 0.5 * up * x[n - 480] } else { 0.0 }).collect();
        close(&y, &want, 1e-4);
        assert_eq!(r.tail_samples(), 480 + 1);

        // A response of steady noise, cut to a quarter: nothing sounds after that quarter.
        let h = noise(11, 8 * 4096);
        let mut r = reverb(vec![h], 48_000.0, 1);
        r.set_param("length", 25.0);
        let mut x = vec![0.0; 3 * 4096 + 512];
        x[0] = 1.0;
        let y = run(&mut r, &[x], 512).remove(0);
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        assert!(rms(&y[..4096]) > 1e-3, "the part that is kept sounds");
        assert_eq!(rms(&y[2 * 4096 + 512..]), 0.0, "the part that is cut does not");
        assert!(r.tail_samples() <= 2 * 4096 + 512, "{}", r.tail_samples());
    }

    fn tone(hz: f32, len: usize) -> Vec<f32> {
        (0..len).map(|i| 0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).collect()
    }

    /// The level of `y` against that of `x`, in dB.
    fn level(y: &[f32], x: &[f32]) -> f32 {
        let power = |s: &[f32]| s.iter().map(|v| v * v).sum::<f32>();
        10.0 * (power(y) / power(x)).log10()
    }

    #[test]
    fn low_cut_and_high_cut_filter_the_reverb_and_leave_the_dry_track() {
        // The response is one click, a tenth of a second late: what comes back is the tone itself.
        let mut click = vec![0.0; 4801];
        click[4800] = 1.0;
        for (hz, low, high, want) in [
            (100.0, 400.0, 20_000.0, -24.1),
            (400.0, 400.0, 20_000.0, -3.0),
            (4000.0, 400.0, 20_000.0, 0.0),
            (8000.0, 20.0, 2000.0, -25.7),
            (2000.0, 20.0, 2000.0, -3.0),
            (200.0, 20.0, 2000.0, 0.0),
            (1000.0, 1000.0, 1000.0, -6.0),
        ] {
            let x = tone(hz, 48_000);
            let mut r = reverb(vec![click.clone(); 2], 48_000.0, 2);
            r.set_param("low_cut", low);
            r.set_param("high_cut", high);
            r.reset();
            for y in run(&mut r, &[x.clone(), x.clone()], 512) {
                let got = level(&y[24_000..], &x[24_000..]);
                assert!((got - want).abs() < 0.3, "{hz} Hz through {low} to {high} Hz: {got} dB, not {want}");
            }
            // At Mix 0 % there is only the dry track, which no cut touches.
            r.set_param("mix", 0.0);
            r.reset();
            assert_eq!(run(&mut r, &[x.clone(), x.clone()], 512)[0], x);
        }
    }

    /// A session from before there were cuts plays the same bits.
    #[test]
    fn cuts_at_the_ends_of_their_ranges_are_off() {
        let (x, h) = (noise(30, 20_000), noise(31, 3000));
        let mut plain = reverb(vec![h.clone()], 48_000.0, 1);
        let want = run(&mut plain, std::slice::from_ref(&x), 512);
        let mut r = reverb(vec![h], 48_000.0, 1);
        // On and off again while it plays: once the crossfade is over nothing of them is left.
        for (low, high) in [(500.0, 2000.0), (20.0, 20_000.0)] {
            r.set_param("low_cut", low);
            r.set_param("high_cut", high);
            run(&mut r, &[noise(32, 48_000)], 512);
        }
        assert_eq!(r.tail_samples(), plain.tail_samples());
        r.reset();
        assert_eq!(run(&mut r, &[x], 512), want);
    }

    #[test]
    fn a_cut_that_moves_does_not_click() {
        let steepest = |x: &[f32]| x.windows(2).fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        let x = tone(300.0, 96_000);
        for (id, from, to) in [
            ("low_cut", 20.0, 1000.0),
            ("low_cut", 1000.0, 20.0),
            ("low_cut", 100.0, 800.0),
            ("high_cut", 20_000.0, 1000.0),
            ("high_cut", 1000.0, 20_000.0),
        ] {
            // In one go, and a little at every block for a second.
            for (steps, block) in [(1, 512), (94, 512), (750, 64)] {
                let mut r = reverb(vec![vec![1.0]], 48_000.0, 1);
                r.set_param(id, from);
                r.reset();
                let mut y = Vec::new();
                for (i, x) in x.chunks(block).enumerate() {
                    let moved = (i as f32 - 24_000.0 / block as f32).clamp(0.0, steps as f32) / steps as f32;
                    r.set_param(id, from + (to - from) * moved);
                    y.extend(run(&mut r, &[x.to_vec()], block).remove(0));
                }
                let (moves, still) = (steepest(&y), steepest(&x));
                assert!(moves < 1.2 * still, "{id} from {from} to {to} in {steps} steps: {moves} in a tone that moves by {still}");
            }
        }
    }

    #[test]
    fn a_cut_that_was_moved_ends_where_it_was_set() {
        // Also when the host asks for a few samples at a time.
        for (sr, block) in [(48_000.0, 512), (192_000.0, 512), (48_000.0, 1), (192_000.0, 16)] {
            let second = sr as usize;
            let mut r = reverb(vec![vec![1.0]], sr, 1);
            r.prepare(sr, 512, 1);
            for (id, value) in [("high_cut", 2000.0), ("low_cut", 500.0), ("high_cut", 20_000.0), ("low_cut", 20.0)] {
                r.set_param(id, value);
                run(&mut r, &[noise(39, second)], block);
                run(&mut r, &[vec![0.0; second]], block);
                assert!(!r.cuts.moving(), "{id} at {value} Hz, session at {sr} Hz in blocks of {block}");
                let got = run(&mut r, &[noise(33, 9000)], 512).remove(0);
                // The same settings from the start.
                r.reset();
                close(&got, &run(&mut r, &[noise(33, 9000)], 512).remove(0), 1e-6);
            }
        }
    }

    #[test]
    fn the_tail_covers_the_ring_of_the_cuts() {
        // Near half the sample rate a digital filter rings longer, and the last corner lies above it.
        for (sr, low, high) in [
            (48_000.0, 25.0, 20_000.0),
            (48_000.0, 200.0, 1000.0),
            (48_000.0, 20.0, 1000.0),
            (48_000.0, 20.0, 19_000.0),
            (44_100.0, 20.0, 19_900.0),
            (22_050.0, 20.0, 19_000.0),
        ] {
            let mut r = reverb(vec![vec![1.0]], sr, 1);
            r.prepare(sr, 512, 1);
            r.set_param("low_cut", low);
            r.set_param("high_cut", high);
            r.reset();
            run(&mut r, &[vec![1.0; 4800]], 512);
            let tail = r.tail_samples();
            let after = run(&mut r, &[vec![0.0; 24_000]], 512).remove(0);
            let left = after[tail..].iter().fold(0.0_f32, |m, v| m.max(v.abs()));
            assert!(left < 3e-4, "{low} to {high} Hz at {sr} Hz: {left} after a tail of {tail}");
        }
    }

    /// A second of a room: noise that rings `decay` seconds in all bands, then silence for the rest.
    fn room(seed: u32, decay: f32) -> Vec<f32> {
        let fall = |i: usize| (-(1000.0_f32.ln()) * i as f32 / 48_000.0 / decay).exp();
        noise(seed, 48_000).iter().enumerate().map(|(i, v)| v * fall(i)).collect()
    }

    /// What a reverb plays for a click.
    fn click(r: &mut ConvolutionReverb) -> Vec<f32> {
        let mut x = vec![0.0; 48_000];
        x[0] = 1.0;
        r.reset();
        run(r, &[x], 512).remove(0)
    }

    #[test]
    fn a_band_rings_as_long_as_its_decay_says_and_the_others_as_before() {
        let h = room(40, 0.5);
        // Measured in the middle of each band: at its edges the neighbours are heard too.
        let rings = |y: &[f32]| -> Vec<f32> {
            let all = bands::analyse(&[y], 48_000.0);
            let middle = all.lines.iter().skip(bands::LINES_PER_BAND / 2).step_by(bands::LINES_PER_BAND);
            middle.map(|l| bands::ring_time(&l.iter().map(|db| 10.0_f32.powf(db / 10.0)).collect::<Vec<_>>(), all.step).unwrap().0).collect()
        };
        let before = rings(&h);
        assert!(before.iter().all(|t| (0.42..0.58).contains(t)), "{before:?}");
        for (percent, band) in [(50.0, 3), (50.0, 0), (150.0, 2), (30.0, 4)] {
            let mut r = ConvolutionReverb::new();
            r.set_param("mix", 100.0);
            r.set_param(["lf_decay", "lmf_decay", "mf_decay", "hmf_decay", "hf_decay"][band], percent);
            r.load_impulse(Some(&SampleBuffer { sample_rate: 48_000.0, channels: vec![h.clone()] }));
            r.prepare(48_000.0, 512, 1);
            let after = rings(&click(&mut r));
            for (b, (now, then)) in after.iter().zip(&before).enumerate() {
                let want = if b == band { then * percent / 100.0 } else { *then };
                assert!((now / want - 1.0).abs() < 0.25, "band {b} with band {band} at {percent} %: {now} s, not {want}");
            }
        }
    }

    #[test]
    fn noise_that_a_recording_was_faded_out_over_counts_as_its_end() {
        let fade = 60_000;
        let hiss = noise(49, 96_000);
        let quieter = |i: usize| 0.002 * (1.0 - i.saturating_sub(fade) as f32 / 36_000.0);
        let mut h = room(40, 0.5);
        h.resize(hiss.len(), 0.0);
        h.iter_mut().zip(&hiss).enumerate().for_each(|(i, (v, hiss))| *v += hiss * quieter(i));
        let all = bands::analyse(&[&h], 48_000.0);
        // Longer raises a band until its end: past it, only the hiss would grow.
        assert!(all.end.iter().all(|end| *end < fade as f32 / 48_000.0), "{:?}", all.end);
        assert!(all.decay.iter().all(|t| (0.4..0.65).contains(t)), "{:?}", all.decay);
    }

    #[test]
    fn a_short_room_is_not_said_to_end_while_it_still_rings() {
        for seed in 100..140 {
            let h: Vec<f32> = room(seed, 0.3).into_iter().take(17_000).collect();
            let all = bands::analyse(&[&h], 48_000.0);
            // It falls by 45 dB in 0.225 s, and there is no noise under it.
            assert!(all.end.iter().all(|end| *end > 0.225), "{seed}: {:?}", all.end);
        }
    }

    #[test]
    fn a_gap_before_the_room_is_no_part_of_its_decay() {
        let gap = 2400;
        let h = [vec![0.0; gap], room(50, 0.6)].concat();
        let mut r = reverb(vec![h], 48_000.0, 1);
        let first = |y: &[f32]| y[gap..gap + 240].iter().map(|v| v * v).sum::<f32>();
        let recorded = first(&click(&mut r));
        for id in ["lf_decay", "lmf_decay", "mf_decay", "hmf_decay", "hf_decay"] {
            r.set_param(id, 10.0);
        }
        run(&mut r, &[vec![0.0; 48_000]], 512);
        let now = first(&click(&mut r));
        assert!((0.5..1.1).contains(&(now / recorded)), "{now} of {recorded}");
    }

    #[test]
    fn a_level_holds_for_a_direct_sound_at_the_very_start() {
        for (id, hz) in [("lmf_level", 300.0_f32), ("mf_level", 1225.0), ("hmf_level", 3870.0)] {
            let mut h = vec![0.0; 9600];
            h[0] = 1.0;
            let mut r = reverb(vec![h], 48_000.0, 1);
            r.set_param(id, -12.0);
            run(&mut r, &[vec![0.0; 48_000]], 512);
            let turn = std::f32::consts::TAU * hz / 48_000.0;
            let part = |f: fn(f32) -> f32, y: &[f32]| y.iter().enumerate().map(|(i, v)| v * f(turn * i as f32)).sum::<f32>();
            let y = click(&mut r);
            let db = 20.0 * part(f32::cos, &y[..9600]).hypot(part(f32::sin, &y[..9600])).log10();
            assert!((-13.0..-11.0).contains(&db), "{id}: {db} dB at {hz} Hz");
        }
    }

    #[test]
    fn a_band_plays_the_same_wherever_in_a_long_response_it_sounds() {
        // The response is split a stretch at a time: a sound where two meet has to come out like any other.
        let of = |at: usize| {
            let mut h = vec![0.0; 60_000];
            h[at] = 1.0;
            let mut r = reverb(vec![h], 48_000.0, 1);
            r.set_param("lmf_level", -12.0);
            run(&mut r, &[vec![0.0; 144_000]], 512);
            click(&mut r)[at - 4000..at + 4000].to_vec()
        };
        let middle = of(10_000);
        for at in (12_000..43_000).step_by(1900) {
            close(&of(at), &middle, 1e-3);
        }
    }

    #[test]
    fn a_band_that_moves_does_not_click() {
        let turn = std::f32::consts::TAU * 100.0 / 48_000.0;
        let tone: Vec<f32> = (0..144_000).map(|i| 0.25 * (turn * i as f32).sin()).collect();
        // What is left of a stretch when the tone is taken away.
        let rest = |y: &[f32]| y.windows(3).map(|w| (w[2] - 2.0 * turn.cos() * w[1] + w[0]).abs()).fold(0.0, f32::max);
        for (id, value) in [("lf_level", -12.0), ("lf_decay", 10.0)] {
            let mut r = reverb(vec![room(51, 0.8)], 48_000.0, 1);
            let before = run(&mut r, &[tone[..96_000].to_vec()], 160).remove(0);
            r.set_param(id, value);
            let after = run(&mut r, &[tone[96_000..].to_vec()], 160).remove(0);
            let (before, after) = (rest(&before[72_000..]), rest(&after));
            assert!(after < 4.0 * before, "{id}: {after}, and {before} while nothing moves");
        }
    }

    #[test]
    fn a_band_moved_while_it_plays_ends_up_as_one_that_was_set_before() {
        let h = vec![[room(41, 0.4), room(42, 0.6)].concat(), [room(43, 0.7), room(44, 0.4)].concat()];
        let settings = [("lf_decay", 40.0), ("mf_decay", 160.0), ("hf_level", -9.0), ("lmf_level", 6.0), ("lmf_on", 0.0)];
        let mut set_before = ConvolutionReverb::new();
        for (id, value) in [("mix", 100.0)].iter().chain(&settings) {
            set_before.set_param(id, *value);
        }
        set_before.load_impulse(Some(&SampleBuffer { sample_rate: 48_000.0, channels: h.clone() }));
        set_before.prepare(48_000.0, 512, 2);
        let mut moved = reverb(h.clone(), 48_000.0, 2);
        let mut untouched = reverb(h, 48_000.0, 2);
        for (id, value) in settings {
            moved.set_param(id, value);
            run(&mut moved, &[noise(45, 700), noise(46, 700)], 64);
        }
        run(&mut moved, &[noise(47, 48_000), noise(48, 48_000)], 64);
        assert_eq!(moved.renewing.1, 0, "all of it follows within a second");
        assert_eq!(click(&mut moved), click(&mut set_before));
        assert_ne!(click(&mut moved), click(&mut untouched));
        // Back where they were, the response plays exactly as it was recorded.
        for (id, _) in settings {
            moved.set_param(id, INFO.params.iter().find(|p| p.id == id).unwrap().default);
        }
        run(&mut moved, &[noise(47, 48_000), noise(48, 48_000)], 512);
        assert_eq!(click(&mut moved), click(&mut untouched));
    }

    /// Settings that arrive after the response, as a bounce sends them, are there from its first sample.
    #[test]
    fn a_render_starts_with_its_settings() {
        let mut live = reverb(vec![room(49, 0.5)], 48_000.0, 1);
        live.set_offline(true);
        live.set_param("mf_level", -12.0);
        live.reset();
        let first = click(&mut live);
        assert_eq!(first, click(&mut live));
    }

    #[test]
    fn a_pre_delay_that_moves_does_not_click() {
        let tone: Vec<f32> = (0..96_000).map(|i| 0.5 * (std::f32::consts::TAU * 220.0 * i as f32 / 48_000.0).sin()).collect();
        let steepest = |x: &[f32]| x.windows(2).fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        // In one go to where the tone is half a wave further on, and a little at every block for a second.
        for (step, block) in [(102.27, 512), (0.14, 64), (1.1, 512), (2.2, 1024)] {
            let mut r = reverb(vec![vec![1.0]], 48_000.0, 1);
            let (mut y, mut ms) = (Vec::new(), 0.0_f32);
            for (i, x) in tone.chunks(block).enumerate() {
                if i * block >= 24_000 {
                    ms = (ms + step).min(102.27);
                }
                r.set_param("pre_delay", ms);
                y.extend(run(&mut r, &[x.to_vec()], block).remove(0));
            }
            assert!(steepest(&y) < 2.0 * steepest(&tone), "steps of {step} ms: {} in a tone that moves by {}", steepest(&y), steepest(&tone));
            let late = (ms * 48.0) as usize;
            close(&y[84_000..], &tone[84_000 - late..96_000 - late], 1e-4);
        }
    }

    /// Whichever way the pre-delay moves, and wherever its crossfades are, nothing sounds after the tail.
    #[test]
    fn the_tail_covers_a_pre_delay_that_moves() {
        for steps in [&[10.0, 0.0][..], &[0.0, 10.0], &[0.0, 10.0, 0.0]] {
            for wait in [1, 100, 255, 256, 257] {
                let mut r = reverb(vec![vec![1.0]], 48_000.0, 1);
                r.set_param("pre_delay", steps[0]);
                run(&mut r, &[vec![1.0; 1024]], 512);
                for ms in &steps[1..] {
                    r.set_param("pre_delay", *ms);
                    run(&mut r, &[vec![1.0; wait]], 512);
                }
                let tail = r.tail_samples();
                let after = run(&mut r, &[vec![0.0; 4096]], 512).remove(0);
                let last = after.iter().rposition(|v| *v != 0.0).map_or(0, |at| at + 1);
                assert!(last <= tail, "{steps:?} ms, {wait} samples each: heard for {last}, tail {tail}");
            }
        }
    }

    /// The mixer sends the settings after the reset: a bounce that starts with a sound has its reverb where it belongs.
    #[test]
    fn a_pre_delay_set_before_anything_plays_is_there_at_once() {
        let mut r = reverb(vec![vec![1.0]], 48_000.0, 1);
        let mut x = vec![0.0; 1000];
        x[0] = 1.0;
        run(&mut r, std::slice::from_ref(&x), 512);
        r.reset();
        r.set_param("pre_delay", 10.0);
        let mut want = vec![0.0; 1000];
        want[480] = 1.0;
        close(&run(&mut r, &[x], 512).remove(0), &want, 1e-4);
    }

    #[test]
    fn a_response_longer_than_the_limit_is_cut_to_it() {
        let mut r = ConvolutionReverb::new();
        r.load_impulse(Some(&SampleBuffer { sample_rate: 8000.0, channels: vec![vec![0.01; 8000 * 40]] }));
        r.prepare(8000.0, 512, 1);
        assert_eq!(r.tail_samples(), 8000 * MAX_IMPULSE_SECONDS as usize);
    }

    /// A response of a few taps scattered over `len` samples, and what it does to `x`.
    fn sparse(seed: u32, len: usize, taps: &[usize]) -> Vec<f32> {
        let mut rng = Rng::new(seed);
        let mut h = vec![0.0; len];
        for at in taps {
            h[*at] = rng.bipolar();
        }
        h
    }

    fn slow_sparse(x: &[f32], h: &[f32]) -> Vec<f32> {
        let taps: Vec<(usize, f64)> = h.iter().enumerate().filter(|(_, v)| **v != 0.0).map(|(k, v)| (k, f64::from(*v))).collect();
        (0..x.len()).map(|n| taps.iter().filter(|(k, _)| *k <= n).map(|(k, v)| v * f64::from(x[n - k])).sum::<f64>() as f32).collect()
    }

    #[test]
    fn a_long_response_is_the_same_convolution_through_every_stage_and_on_their_edges() {
        // On both sides of where each stage begins, on partition edges within them, and deep in the last.
        let taps =
            [0, 63, 64, 300, 1023, 1024, 4000, 8191, 8192, 8193, 12_287, 12_288, 32_767, 32_768, 32_769, 49_151, 49_152, 49_153, 65_536, 140_000];
        let h = sparse(20, 150_000, &taps);
        let x = noise(21, 200_000);
        let want = slow_sparse(&x, &scaled(&h));
        for block in [64, 512, 777, 4096] {
            let mut r = reverb(vec![h.clone()], 48_000.0, 1);
            assert_eq!(r.tail_samples(), 150_000);
            close(&run(&mut r, std::slice::from_ref(&x), block).remove(0), &want, 2e-3);
        }
    }

    /// On two channels no short block holds a long transform of two stages, or of one stage on
    /// both channels, through the whole period after which the stages' blocks line up again. That
    /// goes for true stereo too, where a channel has two responses.
    /// The stages are run as the plugin runs them and their transforms counted where they
    /// happen, for responses that give the stages few partitions and many.
    #[test]
    fn no_two_long_transforms_fall_in_one_short_block_on_two_channels() {
        let period = STAGES[3].0 / BLOCK;
        for (len, count) in [9000, 12_288, 40_000, 49_152, 150_000, 400_000].into_iter().flat_map(|len| [(len, 1), (len, 2)]) {
            let splits: Vec<Arc<Split>> = Split::new(vec![sparse(24, len, &[0, len - 1]); count], 48_000.0).into_iter().map(Arc::new).collect();
            let mut planner = FftPlanner::new();
            let mut busy = vec![0usize; 3 * period];
            let block = [0.0_f32; BLOCK];
            let mut outs: Vec<Output> =
                (0..count).map(|_| Output { ring: vec![0.0; RING], now: 0, pre: Vec::new(), pre_at: 0, cuts: Default::default() }).collect();
            for (index, (size, ..)) in STAGES.iter().enumerate().skip(1) {
                let mut t = Transform::new(&mut planner, *size);
                for lane in 0..2 {
                    let Some(mut stage) = stage(&splits, &Shape::default(), index, lane, &mut t) else { continue };
                    stage.clear();
                    for (tick, count) in busy.iter_mut().enumerate() {
                        let forward = stage.fill + BLOCK >= stage.size;
                        stage.take(&block, &mut t, &mut outs, usize::MAX, tick * BLOCK);
                        let pending = stage.pending;
                        stage.advance(&mut t, &mut outs, usize::MAX);
                        *count += usize::from(forward) + usize::from(pending && !stage.pending);
                    }
                }
            }
            assert_eq!(busy.iter().copied().max(), Some(1), "{count} responses of {len} samples: {busy:?}");
        }
    }

    /// The inverse transform of a stage's block is in the last short block of the next, whatever
    /// the number of partitions, and the count of steps taken never goes back.
    #[test]
    fn the_inverse_transform_falls_in_the_same_short_block_for_any_response() {
        for (size, ..) in STAGES.iter().skip(1) {
            let slots = size / BLOCK;
            for parts in 1..=200 {
                let first_whole = (1..=slots).find(|tick| steps_by(parts, slots, *tick) == parts + 1);
                assert_eq!(first_whole, Some(slots), "{parts} partitions of {size}");
                assert!(steps_by(parts, slots, slots - 1) <= parts, "not before the last");
                assert!((1..slots).all(|tick| steps_by(parts, slots, tick) >= steps_by(parts, slots, tick - 1)));
            }
        }
    }

    /// A response so quiet that the scale to bring it to unit energy is beyond single precision
    /// still plays: at full mix the track comes out as it went in.
    #[test]
    fn a_very_quiet_response_is_brought_to_level() {
        let mut r = reverb(vec![vec![f32::from_bits(0x200)]], 48_000.0, 1);
        let mut io = vec![vec![0.5_f32; 64]];
        for _ in 0..200 {
            io[0].fill(0.5);
            r.process(&mut io, 64);
        }
        assert!((io[0][63] - 0.5).abs() < 1e-3, "{}", io[0][63]);
    }

    #[test]
    fn reset_in_the_middle_of_a_long_response_leaves_nothing_of_what_came_before() {
        let h = sparse(22, 120_000, &[0, 600, 9000, 30_000, 70_000, 110_000]);
        let x = noise(23, 130_000);
        let mut fresh = reverb(vec![h.clone()], 48_000.0, 1);
        let want = run(&mut fresh, std::slice::from_ref(&x), 512).remove(0);
        // Stop where the long stages have blocks in hand, then start again.
        let mut r = reverb(vec![h], 48_000.0, 1);
        let _ = run(&mut r, &[noise(24, 77_777)], 512);
        r.reset();
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512).remove(0), want);
    }

    #[test]
    fn length_cuts_a_long_response_in_its_long_partitions_too() {
        // Steady noise for 4 s; at 50 % nothing sounds after the partition the cut falls in.
        let h = noise(25, 192_000);
        let mut r = reverb(vec![h], 48_000.0, 1);
        r.set_param("length", 50.0);
        let played = r.tail_samples();
        assert!((96_000..=96_000 + 16_384).contains(&played), "{played}");
        let mut x = vec![0.0; 192_000];
        x[0] = 1.0;
        let y = run(&mut r, &[x], 512).remove(0);
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        assert!(rms(&y[60_000..90_000]) > 1e-4, "the part that is kept sounds");
        // Nothing but the rounding of the transforms, 160 dB and more below the response.
        assert!(rms(&y[played..]) < 1e-8, "the part that is cut does not: {}", rms(&y[played..]));
    }
}
