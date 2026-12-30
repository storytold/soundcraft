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
//! Each of five bands of the response can ring shorter or longer than it was recorded, and louder
//! or quieter ([`bands`]). While these controls move, the partitions are made anew one after the
//! other between the short blocks, a little at a time ([`ConvolutionReverb::renew`]).
//!
//! Loading a response and `prepare` allocate and transform; `process` allocates nothing.

pub mod bands;

use self::bands::{BANDS, Ringing, Shape, Split};
use crate::params::{Params, lin, toggle};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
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
/// The per-sample mix and gain of a stretch of a block are worked out for all channels at once.
const RAMP: usize = 256;

/// How much of the response, in samples, is made anew in each short block while the bands' controls
/// move: a short response follows within a few blocks, the longest one within a second or so.
const RENEW: usize = 4096;
/// Decay goes this far, in percent of how long the band rings by itself, which is in the middle.
const DECAY: (f32, f32) = (10.0, 190.0);
/// Level goes this far up and down, in dB.
const LEVEL: f32 = 12.0;
/// The first of the bands' parameters, and how many each band has: on, decay, level.
const FIRST_BAND: usize = 4;
const PER_BAND: usize = 3;

static PARAMS: [ParamInfo; FIRST_BAND + PER_BAND * BANDS] = [
    lin("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 0.0, Unit::Ms),
    lin("length", "Length", 1.0, 100.0, 100.0, Unit::Percent),
    lin("gain", "Reverb Gain", -24.0, 24.0, 0.0, Unit::Db),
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

/// The partitions of one length of one lane.
struct Stage {
    /// The length of a partition, and of a block of input.
    size: usize,
    /// Where in the response the first partition begins.
    start: usize,
    /// How far into a block the count of samples begins.
    phase: usize,
    /// The spectra of the partitions, `size + 1` bins each, scaled for the inverse transform.
    kernel: Vec<Complex32>,
    /// Those that the bands' controls made anew, and which of them no block has played yet. The first that does
    /// fades from the old one to the new one: a jump would click.
    next: Vec<Complex32>,
    renewed: Vec<bool>,
    /// What the new ones add to the block in hand, when there are any.
    change: Vec<Complex32>,
    changes: bool,
    /// The spectra of the last blocks of input, one for each partition; `newest` was written last.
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
    fn bins(&self) -> usize {
        self.size + 1
    }

    fn parts(&self) -> usize {
        self.kernel.len() / self.bins()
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

    /// Works out the spectrum of partition `j` of `split`, as `shape` has it, for the next block. Doesn't allocate.
    fn renew(&mut self, j: usize, split: &Split, shape: &Shape, t: &mut Transform) {
        // (The last partition ends with the response: the next stage begins on a partition's edge)
        let (size, bins) = (self.size, self.bins());
        let (part, rest) = t.work.split_at_mut(size);
        split.shaped(self.start + j * size, shape, part);
        rest.iter_mut().for_each(|v| *v = Complex32::default());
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
        let bins = self.bins();
        for ((kernel, next), renewed) in self.kernel.chunks_mut(bins).zip(self.next.chunks(bins)).zip(&mut self.renewed) {
            if std::mem::take(renewed) {
                kernel.copy_from_slice(next);
            }
        }
    }

    /// Partition `j`, which was made anew, into the sum as it was, and what is new about it beside the sum.
    fn change(&mut self, j: usize, input: usize, level: f32) {
        let bins = self.bins();
        if !std::mem::replace(&mut self.changes, true) {
            self.change.iter_mut().for_each(|v| *v = Complex32::default());
        }
        let kernel = self.kernel.iter_mut().skip(j * bins).take(bins).zip(self.next.iter().skip(j * bins));
        let sums = self.acc.iter_mut().zip(&mut self.change);
        for (((acc, change), x), (kernel, next)) in sums.zip(self.spectra.iter().skip(input)).zip(kernel) {
            *acc += *x * *kernel * level;
            *change += *x * (*next - *kernel) * level;
            *kernel = *next;
        }
    }

    /// Fades in what is new in the block in hand. Over the half of the block that is heard, half a period of a cosine
    /// rises from 0 to 1. To multiply by it is to add each bin's neighbours to it, so it needs no transform of its own.
    fn fade_in(&mut self) {
        let bin = |k: usize| self.change.get(k).copied().unwrap_or_default();
        for (k, acc) in self.acc.iter_mut().enumerate().take(self.size + 1) {
            let below = if k == 0 { bin(1).conj() } else { bin(k - 1) };
            let above = if k == self.size { bin(k - 1).conj() } else { bin(k + 1) };
            *acc += bin(k) * 0.5 + (below + above) * 0.25;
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
    fn take(&mut self, block: &[f32], t: &mut Transform, ring: &mut [f32], heard: usize, now: usize) {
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
            self.step(t, ring, heard);
        }
        for (w, x) in self.acc.iter_mut().zip(&self.window) {
            *w = Complex32::new(*x, 0.0);
        }
        t.forward.process_with_scratch(&mut self.acc, &mut t.scratch);
        let (parts, bins) = (self.parts(), self.bins());
        self.newest = (self.newest + 1) % parts.max(1);
        let slot = self.newest * bins;
        if let (Some(kept), Some(spectrum)) = (self.spectra.get_mut(slot..slot + bins), self.acc.get(..bins)) {
            kept.copy_from_slice(spectrum);
        }
        self.acc.iter_mut().for_each(|v| *v = Complex32::default());
        self.window.copy_within(self.size.., 0);
        (self.fill, self.pending, self.done, self.ticks) = (0, true, 0, 0);
        self.due = now + self.start - self.size;
    }

    /// A short block has ended: takes this stage's share of the steps of the block in hand, so
    /// that the last is taken one short block before the output is due.
    fn advance(&mut self, t: &mut Transform, ring: &mut [f32], heard: usize) {
        if !self.pending {
            return;
        }
        self.ticks += 1;
        let target = steps_by(self.parts(), self.size / BLOCK, self.ticks);
        while self.pending && self.done < target {
            self.step(t, ring, heard);
        }
    }

    /// One step of the block in hand: one partition into the sum, or, after the last of them, the
    /// inverse transform, whose second half is added where it is due.
    fn step(&mut self, t: &mut Transform, ring: &mut [f32], heard: usize) {
        let (parts, bins, j) = (self.parts(), self.bins(), self.done);
        self.done += 1;
        if j < parts {
            let level = self.level(j, heard);
            let input = ((self.newest + parts - j) % parts) * bins;
            if let Some(renewed) = self.renewed.get_mut(j)
                && std::mem::take(renewed)
            {
                self.change(j, input, level);
                return;
            }
            let (Some(x), Some(h)) = (self.spectra.get(input..input + bins), self.kernel.get(j * bins..(j + 1) * bins)) else { return };
            if level > 0.0 {
                for ((acc, x), h) in self.acc.iter_mut().zip(x).zip(h) {
                    *acc += *x * *h * level;
                }
            }
            return;
        }
        if self.changes {
            self.fade_in();
        }
        // The other half of a real signal's spectrum mirrors the half that was kept.
        let (kept, mirror) = self.acc.split_at_mut(bins);
        for (v, k) in mirror.iter_mut().rev().zip(kept.iter().skip(1)) {
            *v = k.conj();
        }
        t.inverse.process_with_scratch(&mut self.acc, &mut t.scratch);
        for (m, v) in self.acc.iter().skip(self.size).enumerate() {
            if let Some(slot) = ring.get_mut((self.due + m) % RING) {
                *slot += v.re;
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

/// One channel's convolution with one channel of the response.
#[derive(Default)]
struct Lane {
    /// The response, for when the bands' controls move.
    split: Arc<Split>,
    /// The response's first [`BLOCK`] samples, last first.
    head: Vec<f32>,
    /// The one it fades to, and how many samples of the fade are left.
    next_head: Vec<f32>,
    head_left: usize,
    /// The last [`BLOCK`] input samples, written twice so that they are always one slice.
    history: Vec<f32>,
    at: usize,
    /// The short block so far.
    block: Vec<f32>,
    pos: usize,
    stages: Vec<Stage>,
    /// What the stages give, each sample where it is due; `now` is the sample that comes next.
    ring: Vec<f32>,
    now: usize,
    pre: Vec<f32>,
    pre_at: usize,
}

impl Lane {
    fn clear(&mut self) {
        for buf in [&mut self.history, &mut self.block, &mut self.ring, &mut self.pre] {
            buf.iter_mut().for_each(|v| *v = 0.0);
        }
        self.stages.iter_mut().for_each(Stage::clear);
        (self.at, self.pos, self.now, self.pre_at) = (0, 0, 0, 0);
        self.settle();
    }

    /// Plays what was made anew from here on, without a fade.
    fn settle(&mut self) {
        if std::mem::take(&mut self.head_left) > 0 {
            self.head.copy_from_slice(&self.next_head);
        }
        self.stages.iter_mut().for_each(Stage::settle);
    }

    /// Works out the head as `shape` has it, and fades to it from what plays now. Doesn't allocate.
    fn renew_head(&mut self, shape: &Shape) {
        let mut head = [Complex32::default(); BLOCK];
        self.split.shaped(0, shape, &mut head);
        let old = self.head_left as f32 / XFADE as f32;
        for ((now, next), new) in self.head.iter_mut().zip(&mut self.next_head).zip(head.iter().rev()) {
            if self.head_left > 0 {
                *now = *now * old + *next * (1.0 - old);
            }
            *next = new.re;
        }
        self.head_left = XFADE;
    }

    /// The newest samples against the head.
    fn first(&mut self) -> f32 {
        let recent = self.history.get(self.at..self.at + BLOCK).unwrap_or_default();
        let wet = dot(recent, &self.head);
        if self.head_left == 0 {
            return wet;
        }
        let new = dot(recent, &self.next_head);
        self.head_left -= 1;
        if self.head_left == 0 {
            self.head.copy_from_slice(&self.next_head);
        }
        let old = self.head_left as f32 / XFADE as f32;
        wet * old + new * (1.0 - old)
    }

    /// Takes the reverb's next sample into the pre-delay.
    fn push(&mut self, wet: f32) {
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

    /// The short block is full: every stage takes it and does its share of work.
    fn tick(&mut self, transforms: &mut [Transform], heard: usize) {
        for (stage, t) in self.stages.iter_mut().zip(transforms) {
            stage.take(&self.block, t, &mut self.ring, heard, self.now);
            stage.advance(t, &mut self.ring, heard);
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
    /// The loaded response as its file has it (one or two channels) and its sample rate.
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
    lanes: Vec<Lane>,
    /// One for each of [`STAGES`].
    transforms: Vec<Transform>,
    pre: PreDelay,
    mix: Smoother,
    gain: Smoother,
    ramp: [(f32, f32); RAMP],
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
            transforms: STAGES.iter().map(|(size, ..)| Transform::new(&mut planner, *size)).collect(),
            pre: PreDelay::default(),
            mix: Smoother::new(0.0),
            gain: Smoother::new(1.0),
            ramp: [(0.0, 0.0); RAMP],
        };
        r.update();
        r.mix.snap();
        r.gain.snap();
        r
    }

    fn update(&mut self) {
        self.mix.set(self.p.v(0) / 100.0);
        self.gain.set(db_to_gain(self.p.v(3)));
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

    /// How many partitions all lanes have, counting the head of each.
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
            lane.renew_head(&self.shape);
            return;
        };
        if let (Some(stage), Some(t)) = (lane.stages.get_mut(s), self.transforms.get_mut(s)) {
            stage.renew(j, &lane.split, &self.shape, t);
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
        taps
    }

    /// The response at the session's rate, scaled so that the louder of its channels has an energy
    /// of 1: noise comes out as loud as it went in, whatever level the file was recorded at.
    ///
    /// At twice the rate the same response has twice the samples, so with an energy of 1 it would
    /// play what people hear 3 dB louder. Above [`LEVEL_RATE`] it is scaled to the level it has
    /// there instead, but never to an energy above 1: a response with hardly anything below 24 kHz
    /// would be raised without limit.
    fn fitted(&self) -> Vec<Vec<f32>> {
        let energy = |c: &Vec<f32>| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        let loudest = |taps: &[Vec<f32>]| taps.iter().map(energy).fold(0.0, f64::max);
        let mut taps = self.at_rate(self.sr);
        let all = loudest(&taps);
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

    /// Builds the lanes for the loaded response, the session's rate and the track's channels.
    /// Allocates and transforms: never called from `process`.
    fn rebuild(&mut self) {
        let mut taps = self.fitted();
        self.frames = taps.iter().map(Vec::len).max().unwrap_or(0);
        self.ringing = bands::analyse(&taps.iter().map(Vec::as_slice).collect::<Vec<_>>(), self.sr);
        self.shape = self.shaped();
        // A mono track plays a stereo response as the mean of its sides; other tracks give
        // each channel the response's channel of the same side.
        if let ([left, right], 1) = (taps.as_slice(), self.ch) {
            taps = vec![(0..left.len().max(right.len())).map(|i| 0.5 * (tap(left, i) + tap(right, i))).collect()];
        }
        let splits: Vec<Arc<Split>> =
            if self.ch == 0 || taps.is_empty() { Vec::new() } else { Split::new(taps, self.sr).into_iter().map(Arc::new).collect() };
        let pre = (MAX_PREDELAY_MS * 0.001 * self.sr) as usize + 1;
        let mut lanes = Vec::new();
        for c in 0..if splits.is_empty() { 0 } else { self.ch } {
            let split = splits.get(c % splits.len()).cloned().unwrap_or_default();
            let stages = self.transforms.iter_mut().enumerate().filter_map(|(i, t)| stage(&split, &self.shape, i, c, t)).collect();
            let mut lane = Lane {
                split,
                head: vec![0.0; BLOCK],
                next_head: vec![0.0; BLOCK],
                history: vec![0.0; 2 * BLOCK],
                block: vec![0.0; BLOCK],
                stages,
                ring: vec![0.0; RING],
                pre: vec![0.0; pre],
                ..Lane::default()
            };
            lane.renew_head(&self.shape);
            lane.settle();
            lanes.push(lane);
        }
        self.lanes = lanes;
        self.renewing = (0, 0, 0);
        self.pre = PreDelay::default();
    }
}

fn tap(response: &[f32], k: usize) -> f32 {
    response.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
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

/// Stage `index` of `response` for channel `lane`, or `None` when the response ends before it begins. Allocates and
/// transforms.
fn stage(split: &Split, shape: &Shape, index: usize, lane: usize, t: &mut Transform) -> Option<Stage> {
    let (size, start, _) = *STAGES.get(index)?;
    let phase = phase(index, lane);
    let end = STAGES.get(index + 1).map_or(usize::MAX, |next| next.1).min(split.whole.len());
    let parts = end.checked_sub(start).filter(|covered| *covered > 0)?.div_ceil(size);
    let kernel = vec![Complex32::default(); parts * (size + 1)];
    let spectra = vec![Complex32::default(); kernel.len()];
    let mut stage = Stage {
        size,
        start,
        phase,
        next: kernel.clone(),
        renewed: vec![false; parts],
        change: vec![Complex32::default(); size + 1],
        changes: false,
        kernel,
        spectra,
        newest: 0,
        window: vec![0.0; 2 * size],
        fill: phase,
        acc: vec![Complex32::default(); 2 * size],
        pending: false,
        done: 0,
        ticks: 0,
        due: 0,
    };
    (0..parts).for_each(|j| stage.renew(j, split, shape, t));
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
        self.update();
        self.rebuild();
        self.reset();
    }

    fn reset(&mut self) {
        self.lanes.iter_mut().for_each(Lane::clear);
        self.pre = PreDelay::default();
        self.fresh = true;
        self.mix.snap();
        self.gain.snap();
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn load_impulse(&mut self, impulse: Option<&dyn SampleSource>) -> bool {
        self.impulse = impulse.map_or_else(Vec::new, |s| (0..s.num_channels().min(2)).filter_map(|c| s.channel(c).map(<[f32]>::to_vec)).collect());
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
            let n = (frames - done).min(RAMP).min(if left > 0 { left } else { RAMP });
            for slot in self.ramp.iter_mut().take(n) {
                *slot = (self.mix.next(), self.gain.next());
            }
            for (lane, buf) in self.lanes.iter_mut().zip(io.iter_mut()).take(ch) {
                let Some(stretch) = buf.get_mut(done..done + n) else { continue };
                for (i, (x, (mix, gain))) in stretch.iter_mut().zip(self.ramp).enumerate() {
                    let dry = if x.is_finite() { *x } else { 0.0 };
                    // The newest BLOCK samples, oldest first, against the head, last tap first.
                    for at in [lane.at, lane.at + BLOCK] {
                        if let Some(slot) = lane.history.get_mut(at) {
                            *slot = dry;
                        }
                    }
                    lane.at = (lane.at + 1) % BLOCK;
                    let mut wet = lane.first();
                    if let Some(due) = lane.ring.get_mut(lane.now % RING) {
                        wet += std::mem::take(due);
                    }
                    lane.now += 1;
                    if let Some(slot) = lane.block.get_mut(lane.pos) {
                        *slot = dry;
                    }
                    lane.pos += 1;
                    if lane.pos == BLOCK {
                        lane.tick(&mut self.transforms, heard);
                    }
                    lane.push(wet);
                    let mut wet = lane.late(delay);
                    if left > 0 {
                        let t = 1.0 - (left - i) as f32 / XFADE as f32;
                        wet = wet * (1.0 - t) + lane.late(next) * t;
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
        if self.lanes.is_empty() { 0 } else { self.pre_delay().max(self.pre.longest()) + self.played() }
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
    /// both channels, through the whole period after which the stages' blocks line up again.
    /// The stages are run as the plugin runs them and their transforms counted where they
    /// happen, for responses that give the stages few partitions and many.
    #[test]
    fn no_two_long_transforms_fall_in_one_short_block_on_two_channels() {
        let period = STAGES[3].0 / BLOCK;
        for len in [9000, 12_288, 40_000, 49_152, 150_000, 400_000] {
            let split = Split::new(vec![sparse(24, len, &[0, len - 1])], 48_000.0).remove(0);
            let mut planner = FftPlanner::new();
            let mut busy = vec![0usize; 3 * period];
            let block = [0.0_f32; BLOCK];
            let mut ring = vec![0.0_f32; RING];
            for (index, (size, ..)) in STAGES.iter().enumerate().skip(1) {
                let mut t = Transform::new(&mut planner, *size);
                for lane in 0..2 {
                    let Some(mut stage) = stage(&split, &Shape::default(), index, lane, &mut t) else { continue };
                    stage.clear();
                    for (tick, count) in busy.iter_mut().enumerate() {
                        let forward = stage.fill + BLOCK >= stage.size;
                        stage.take(&block, &mut t, &mut ring, usize::MAX, tick * BLOCK);
                        let pending = stage.pending;
                        stage.advance(&mut t, &mut ring, usize::MAX);
                        *count += usize::from(forward) + usize::from(pending && !stage.pending);
                    }
                }
            }
            assert_eq!(busy.iter().copied().max(), Some(1), "a response of {len} samples: {busy:?}");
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
