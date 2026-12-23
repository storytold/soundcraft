//! IR Reverb: the track convolved with an impulse response loaded from an audio file (the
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
//! Loading a response and `prepare` allocate and transform; `process` allocates nothing.

use crate::params::{Params, lin};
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
/// A longer response is cut to this length.
pub const MAX_IMPULSE_SECONDS: f32 = 30.0;
/// The per-sample mix and gain of a stretch of a block are worked out for all channels at once.
const RAMP: usize = 256;

static PARAMS: [ParamInfo; 4] = [
    lin("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 0.0, Unit::Ms),
    lin("length", "Length", 1.0, 100.0, 100.0, Unit::Percent),
    lin("gain", "Reverb Gain", -24.0, 24.0, 0.0, Unit::Db),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "ir_reverb",
    name: "IR Reverb",
    short_name: "IR",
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
    /// The spectra of the partitions, `bins` each, scaled for the inverse transform: the first
    /// `size + 1` where the lane has one response, as the rest mirrors them, and all `2 * size`
    /// where it has two.
    kernel: Vec<Complex32>,
    bins: usize,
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

    fn clear(&mut self) {
        self.spectra.iter_mut().chain(&mut self.acc).for_each(|v| *v = Complex32::default());
        self.window.iter_mut().for_each(|v| *v = 0.0);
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
}

impl Output {
    fn clear(&mut self) {
        self.ring.iter_mut().chain(&mut self.pre).for_each(|v| *v = 0.0);
        (self.now, self.pre_at) = (0, 0);
    }

    /// Adds `sample` to what sounds at sample `due`.
    fn add(&mut self, due: usize, sample: f32) {
        if let Some(slot) = self.ring.get_mut(due % RING) {
            *slot += sample;
        }
    }

    /// The next sample, `delay` samples late.
    fn next(&mut self, delay: usize) -> f32 {
        let wet = self.ring.get_mut(self.now % RING).map_or(0.0, std::mem::take);
        self.now += 1;
        let len = self.pre.len().max(1);
        if let Some(slot) = self.pre.get_mut(self.pre_at) {
            *slot = wet;
        }
        let late = self.pre.get((self.pre_at + len - delay.min(len - 1)) % len).copied().unwrap_or(0.0);
        self.pre_at = (self.pre_at + 1) % len;
        late
    }
}

/// One channel's convolution with one channel of the response, or with the two that lead from its
/// side to the left and to the right.
struct Lane {
    /// The first [`BLOCK`] samples of each of its responses, last first.
    heads: Vec<Vec<f32>>,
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
            for (out, head) in outs.iter_mut().zip(&self.heads) {
                out.add(self.now, dot(recent, head));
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
}

impl Transform {
    /// For partitions of `size` samples.
    fn new(planner: &mut FftPlanner<f32>, size: usize) -> Self {
        let forward = planner.plan_fft_forward(2 * size);
        let inverse = planner.plan_fft_inverse(2 * size);
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        Self { forward, inverse, scratch: vec![Complex32::default(); scratch] }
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
    /// One of each for every channel of the track.
    lanes: Vec<Lane>,
    outputs: Vec<Output>,
    /// One for each of [`STAGES`].
    transforms: Vec<Transform>,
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
            lanes: Vec::new(),
            outputs: Vec::new(),
            transforms: STAGES.iter().map(|(size, ..)| Transform::new(&mut planner, *size)).collect(),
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

    /// The response at the session's rate, at most [`MAX_IMPULSE_SECONDS`] long, scaled so that the
    /// louder of its channels has an energy of 1: noise comes out as loud as it went in, whatever
    /// level the file was recorded at. In true stereo that is the louder side, with what reaches it
    /// from both.
    fn fitted(&self) -> Vec<Vec<f32>> {
        let (from, to) = (self.impulse_sr.round() as u32, self.sr.round() as u32);
        let mut taps = if from == to || self.impulse.is_empty() { self.impulse.clone() } else { crate::offline::resample(&self.impulse, from, to) };
        let most = (MAX_IMPULSE_SECONDS * self.sr) as usize;
        let energy = |c: &Vec<f32>| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        taps.iter_mut().for_each(|c| c.truncate(most));
        // Only a stereo track has the two sides that a true-stereo response tells apart. Any other
        // plays it as the stereo response it is to a sound in the middle.
        if let [ll, lr, rl, rr] = taps.as_slice()
            && self.ch != 2
        {
            taps = vec![sum(ll, rl), sum(lr, rr)];
        }
        let loudest = match taps.as_slice() {
            [ll, lr, rl, rr] => (energy(ll) + energy(rl)).max(energy(lr) + energy(rr)),
            _ => taps.iter().map(energy).fold(0.0, f64::max),
        };
        if loudest <= 0.0 || !loudest.is_finite() {
            return Vec::new();
        }
        // In double precision: the scale of a very quiet response is beyond what a single holds.
        let scale = 1.0 / loudest.sqrt();
        taps.iter_mut().flatten().for_each(|v| *v = (f64::from(*v) * scale) as f32);
        taps
    }

    /// Builds the lanes and outputs for the loaded response, the session's rate and the track's
    /// channels. Allocates and transforms: never called from `process`.
    fn rebuild(&mut self) {
        let taps = self.fitted();
        self.frames = taps.iter().map(Vec::len).max().unwrap_or(0);
        let pre = (MAX_PREDELAY_MS * 0.001 * self.sr) as usize + 1;
        let (mut lanes, mut outputs) = (Vec::new(), Vec::new());
        for c in 0..if taps.is_empty() { 0 } else { self.ch } {
            // A mono track plays a stereo response as the mean of its sides; other tracks give
            // each channel the response's channel of the same side, or in true stereo the two that
            // lead from it.
            let responses: Vec<Vec<f32>> = match taps.as_slice() {
                [left, right] if self.ch == 1 => vec![sum(left, right).iter().map(|v| 0.5 * v).collect()],
                [ll, lr, _, _] if c == 0 => vec![ll.clone(), lr.clone()],
                [_, _, rl, rr] => vec![rl.clone(), rr.clone()],
                _ => vec![taps.get(c % taps.len()).cloned().unwrap_or_default()],
            };
            let heads = responses.iter().map(|r| (0..BLOCK).rev().map(|k| tap(r, k)).collect()).collect();
            let stages = self.transforms.iter_mut().enumerate().filter_map(|(i, t)| stage(&responses, i, c, t)).collect();
            lanes.push(Lane { heads, history: vec![0.0; 2 * BLOCK], at: 0, block: vec![0.0; BLOCK], pos: 0, stages, now: 0 });
            outputs.push(Output { ring: vec![0.0; RING], now: 0, pre: vec![0.0; pre], pre_at: 0 });
        }
        (self.lanes, self.outputs) = (lanes, outputs);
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

/// Stage `index` of `responses` (one, or a second one that is played along with it) for channel
/// `lane`, or `None` when they end before it begins. Allocates and transforms.
fn stage(responses: &[Vec<f32>], index: usize, lane: usize, t: &mut Transform) -> Option<Stage> {
    let (size, start, _) = *STAGES.get(index)?;
    let phase = phase(index, lane);
    let end = STAGES.get(index + 1).map_or(usize::MAX, |next| next.1).min(responses.iter().map(Vec::len).max()?);
    if start >= end {
        return None;
    }
    let (first, second) = (responses.first()?, responses.get(1));
    let bins = if second.is_some() { 2 * size } else { size + 1 };
    let mut work = vec![Complex32::default(); 2 * size];
    let mut kernel = Vec::with_capacity((end - start).div_ceil(size) * bins);
    for from in (start..end).step_by(size) {
        work.iter_mut().for_each(|v| *v = Complex32::default());
        for (k, w) in work.iter_mut().take(size).enumerate() {
            *w = Complex32::new(tap(first, from + k), second.map_or(0.0, |r| tap(r, from + k)));
        }
        t.forward.process_with_scratch(&mut work, &mut t.scratch);
        kernel.extend(work.iter().take(bins).map(|v| *v / (2 * size) as f32));
    }
    work.iter_mut().for_each(|v| *v = Complex32::default());
    let spectra = vec![Complex32::default(); kernel.len() / bins * (size + 1)];
    Some(Stage {
        size,
        start,
        phase,
        kernel,
        bins,
        spectra,
        newest: 0,
        window: vec![0.0; 2 * size],
        fill: phase,
        acc: work,
        pending: false,
        done: 0,
        ticks: 0,
        due: 0,
    })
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
        self.outputs.iter_mut().for_each(Output::clear);
        self.mix.snap();
        self.gain.snap();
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
        let delay = self.pre_delay();
        let heard = self.heard();
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(RAMP);
            for slot in self.ramp.iter_mut().take(n) {
                *slot = (self.mix.next(), self.gain.next());
            }
            // Every lane first: in true stereo both of them add to both outputs.
            for (c, (lane, buf)) in self.lanes.iter_mut().zip(io.iter()).take(ch).enumerate() {
                let reached = if lane.heads.len() > 1 { 0..ch } else { c..c + 1 };
                let (Some(stretch), Some(outs)) = (buf.get(done..done + n), self.outputs.get_mut(reached)) else { continue };
                lane.hear(stretch, &mut self.transforms, outs, heard);
            }
            for (out, buf) in self.outputs.iter_mut().zip(io.iter_mut()).take(ch) {
                let Some(stretch) = buf.get_mut(done..done + n) else { continue };
                for (x, (mix, gain)) in stretch.iter_mut().zip(self.ramp) {
                    let dry = if x.is_finite() { *x } else { 0.0 };
                    *x = dry * (1.0 - mix) + out.next(delay) * gain * mix;
                }
            }
            done += n;
        }
    }

    fn tail_samples(&self) -> usize {
        if self.lanes.is_empty() { 0 } else { self.pre_delay() + self.played() }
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
            let responses = vec![sparse(24, len, &[0, len - 1]); count];
            let mut planner = FftPlanner::new();
            let mut busy = vec![0usize; 3 * period];
            let block = [0.0_f32; BLOCK];
            let mut outs: Vec<Output> = (0..count).map(|_| Output { ring: vec![0.0; RING], now: 0, pre: Vec::new(), pre_at: 0 }).collect();
            for (index, (size, ..)) in STAGES.iter().enumerate().skip(1) {
                let mut t = Transform::new(&mut planner, *size);
                for lane in 0..2 {
                    let Some(mut stage) = stage(&responses, index, lane, &mut t) else { continue };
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
