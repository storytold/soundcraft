//! Captured Amp: plays a recorded amp or pedal from a `.nam` file, the open format of Neural Amp Modeler.
//!
//! Such a file holds a small neural network that was trained to answer as the recorded gear does. The network runs in
//! the `nam-rs` crate; what is here is what a host has to do around it: levels, and a conversion to the sample rate the
//! file was recorded at and back, since the network only sounds right at that rate.
//!
//! The gear's own knobs stand where they stood when it was recorded. Bass, Mid and Treble shape the sound after it, and
//! change nothing in the middle.
//!
//! The file itself is the plugin's state, so a session holds its amps and plays them without the files.

use crate::biquad::{Biquad, Coeffs, FilterType};
use crate::params::{Params, lin, param_plumbing, toggle};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};
use nam_rs::{Model, ModelConfig, NamModel};

static PARAMS: [ParamInfo; 6] = [
    lin("input", "Input", -24.0, 36.0, 0.0, Unit::Db),
    lin("bass", "Bass", 0.0, 10.0, 5.0, Unit::None),
    lin("mid", "Mid", 0.0, 10.0, 5.0, Unit::None),
    lin("treble", "Treble", 0.0, 10.0, 5.0, Unit::None),
    lin("output", "Output", -36.0, 12.0, 0.0, Unit::Db),
    toggle("match_level", "Match Level", true),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "captured_amp",
    name: "Captured Amp",
    short_name: "Capt",
    category: Category::Harmonic,
    params: &PARAMS,
    is_instrument: false,
    // An offline render makes its own instance, which has no file to play.
    audiosuite: false,
};

/// The largest file that is read: the biggest networks people share are a few megabytes.
pub const MAX_FILE_BYTES: usize = 32 << 20;

/// The level in dB that Match Level brings every file to that says how loud it is, and the most it adds or takes.
const MATCHED_DB: f32 = -18.0;
const MOST_DB: f32 = 30.0;

/// The most that goes in or comes out.
const MOST: f32 = 64.0;

/// Samples between two steps of the tone filters after their knobs.
const TONE_STEP: usize = 16;

/// How many samples go through the amp at a time.
const CHUNK: usize = 256;

/// The sample rates a file may be for.
const RATES: std::ops::RangeInclusive<f64> = 8_000.0..=384_000.0;

/// The sample rate of a file that doesn't say.
const USUAL_RATE: f64 = 48_000.0;

/// The zero crossings on each side of the conversion's low-pass, counted at the lower of its two rates.
const CROSSINGS: f64 = 16.0;
/// The steps between two samples that the low-pass is worked out for. What lies between them is interpolated.
const PHASES: usize = 512;

/// A file that can be played.
pub struct Capture {
    file: NamModel,
    rate: f64,
    /// How loud the file says it is, in dB. Asking the file for it allocates, so that is done once.
    loudness: Option<f32>,
}

/// The sample rate that `file` says it is for, or that a file inside it says. -1 stands for one that isn't known.
fn stated_rate(file: &NamModel) -> Option<f64> {
    file.sample_rate.filter(|rate| *rate != -1.0).or_else(|| match &file.config {
        ModelConfig::Slimmable(c) => c.submodels.iter().find_map(|m| stated_rate(&m.model)),
        ModelConfig::Sequential(c) => c.models.iter().find_map(stated_rate),
        _ => None,
    })
}

impl Capture {
    /// Reads a `.nam` file, or says why it can't be played.
    pub fn read(data: &[u8]) -> Result<Self, String> {
        if data.len() > MAX_FILE_BYTES {
            return Err(format!("larger than {} MB", MAX_FILE_BYTES >> 20));
        }
        let file = NamModel::from_slice(data).map_err(|e| e.to_string())?;
        let rate = stated_rate(&file).unwrap_or(USUAL_RATE);
        if !RATES.contains(&rate) {
            return Err(format!("made for a sample rate of {rate} Hz"));
        }
        Model::from_nam(&file).map_err(|e| e.to_string())?;
        let loudness = file.loudness().filter(|db| db.is_finite());
        Ok(Self { file, rate, loudness })
    }
}

/// The low-pass between two sample rates, read between its input's samples.
struct Kernel {
    /// Input samples on each side of the place that is read.
    half: usize,
    /// `PHASES + 1` rows of `2 * half` taps, from the newest sample to the oldest.
    taps: Vec<f32>,
}

impl Kernel {
    fn new(from: f64, to: f64) -> Self {
        let cut = (to / from).min(1.0);
        let half = (CROSSINGS / cut).ceil();
        let row = |phase: usize| {
            let part = phase as f64 / PHASES as f64;
            let weight = |i: usize| {
                let d = i as f64 - half + 1.0 - part;
                let x = std::f64::consts::PI * 0.94 * cut * d;
                let sinc = if x == 0.0 { 1.0 } else { x.sin() / x };
                sinc * crate::offline::bessel_i0(8.0 * (1.0 - (d / half).powi(2)).max(0.0).sqrt())
            };
            let row: Vec<f64> = (0..2 * half as usize).map(weight).collect();
            let sum: f64 = row.iter().sum();
            row.into_iter().map(move |t| (t / sum) as f32)
        };
        Self { half: half as usize, taps: (0..=PHASES).flat_map(row).collect() }
    }

    /// The signal `age` samples before the newest of `past`, which are the newest first. `age` is at least `half`.
    fn read(&self, past: &[f32], age: f64) -> f32 {
        let width = 2 * self.half;
        let from = (age.max(0.0) as usize + 1).saturating_sub(self.half);
        let step = age.max(0.0).fract() * PHASES as f64;
        let (phase, part) = (step as usize, step.fract() as f32);
        let (Some(past), Some(a), Some(b)) = (
            past.get(from..from + width),
            self.taps.get(phase * width..(phase + 1) * width),
            self.taps.get((phase + 1) * width..(phase + 2) * width),
        ) else {
            return 0.0;
        };
        let (mut low, mut high) = (0.0, 0.0);
        for ((x, a), b) in past.iter().zip(a).zip(b) {
            low += x * a;
            high += x * b;
        }
        low + (high - low) * part
    }
}

/// The latest samples in one run, however far they have come: each is written twice.
struct Past {
    buf: Vec<f32>,
    at: usize,
}

impl Past {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; 2 * len.max(1)], at: 0 }
    }

    fn push(&mut self, x: f32) {
        let len = self.buf.len() / 2;
        self.at = self.at.checked_sub(1).unwrap_or(len - 1);
        for i in [self.at, self.at + len] {
            if let Some(slot) = self.buf.get_mut(i) {
                *slot = x;
            }
        }
    }

    /// The newest first.
    fn latest(&self) -> &[f32] {
        self.buf.get(self.at..self.at + self.buf.len() / 2).unwrap_or(&[])
    }
}

/// The conversion between the session's rate and the file's, the same for every channel.
struct Rates {
    up: Kernel,
    down: Kernel,
    /// The file's samples for each of the session's.
    ratio: f64,
    /// Session samples the way there and back takes.
    latency: usize,
}

impl Rates {
    fn new(session: f64, file: f64) -> Self {
        let (up, down) = (Kernel::new(session, file), Kernel::new(file, session));
        let ratio = file / session;
        let latency = (up.half as f64 + (down.half as f64 + 1.0) / ratio).ceil() as usize + 1;
        Self { up, down, ratio, latency }
    }
}

/// One channel's network, and its samples on the way there and back.
struct Channel {
    model: Model,
    there: Past,
    back: Past,
    /// How far ahead of the newest session sample the next of the file's samples lies, in session samples. It is made
    /// once the session has gone `up.half` samples past it.
    due: f64,
    /// The slow drift that is taken off: some networks give a steady offset.
    offset: f32,
    tone: [Biquad; 3],
}

impl Channel {
    fn new(model: Model, rates: Option<&Rates>) -> Self {
        let len = |k: &Kernel, ratio: f64| 2 * k.half + 4 + 4 * ratio.ceil() as usize;
        Self {
            model,
            there: Past::new(rates.map_or(1, |r| len(&r.up, 1.0))),
            back: Past::new(rates.map_or(1, |r| len(&r.down, r.ratio))),
            due: 0.0,
            offset: 0.0,
            tone: std::array::from_fn(|_| Biquad::new(Coeffs::IDENTITY)),
        }
    }

    fn reset(&mut self) {
        self.model.reset();
        self.there.buf.fill(0.0);
        self.back.buf.fill(0.0);
        (self.due, self.offset) = (0.0, 0.0);
        self.tone.iter_mut().for_each(Biquad::reset);
    }

    /// Plays `io` through the network. `room` holds the file's samples of one chunk.
    fn play(&mut self, io: &mut [f32], rates: Option<&Rates>, room: &mut Vec<f32>) {
        let Some(r) = rates else {
            self.model.process_buffer(io);
            return;
        };
        let (step, wait) = (1.0 / r.ratio, -(r.up.half as f64));
        room.clear();
        let begin = self.due;
        for x in io.iter() {
            self.there.push(*x);
            self.due -= 1.0;
            while self.due <= wait && room.len() < room.capacity() {
                room.push(r.up.read(self.there.latest(), -self.due));
                self.due += step;
            }
        }
        self.model.process_buffer(room);
        // The same steps again, now that the network has answered: each sample goes out as it would alone.
        self.due = begin;
        let mut made = room.iter();
        for x in io {
            self.due -= 1.0;
            while self.due <= wait {
                let Some(y) = made.next() else { break };
                self.back.push(*y);
                self.due += step;
            }
            *x = r.down.read(self.back.latest(), (self.due + r.latency as f64) * r.ratio - 1.0);
        }
    }
}

/// See the module.
pub struct CapturedAmp {
    p: Params,
    sr: f32,
    ch: usize,
    file: Option<Capture>,
    rates: Option<Rates>,
    channels: Vec<Channel>,
    room: Vec<f32>,
    input: Smoother,
    output: Smoother,
    /// Bass, Mid and Treble.
    knobs: [Smoother; 3],
    /// What the offset follows the signal by for each sample.
    drift: f32,
}

impl Default for CapturedAmp {
    fn default() -> Self {
        Self::new()
    }
}

impl CapturedAmp {
    pub fn new() -> Self {
        Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            ch: 0,
            file: None,
            rates: None,
            channels: Vec::new(),
            room: Vec::new(),
            input: Smoother::new(1.0),
            output: Smoother::new(1.0),
            knobs: std::array::from_fn(|_| Smoother::new(5.0)),
            drift: 0.0,
        }
    }

    fn update(&mut self) {
        let loudness = self.file.as_ref().and_then(|f| f.loudness);
        let matched = if self.p.on(5) { loudness.map_or(0.0, |db| (MATCHED_DB - db).clamp(-MOST_DB, MOST_DB)) } else { 0.0 };
        self.input.set(db_to_gain(self.p.v(0)));
        self.output.set(db_to_gain(self.p.v(4) + matched));
        for (i, k) in self.knobs.iter_mut().enumerate() {
            k.set(self.p.v(1 + i));
        }
    }

    /// Sets the tone filters from their knobs, which stand flat in the middle.
    fn set_tone(&mut self) {
        let [bass, mid, treble] = self.knobs.each_ref().map(|k| k.value() - 5.0);
        let bands = [
            (FilterType::LowShelf, 120.0, 0.7, 2.4 * bass),
            (FilterType::Peak, 650.0, 0.7, 2.0 * mid),
            (FilterType::HighShelf, 2_200.0, 0.7, 2.4 * treble),
        ];
        for c in &mut self.channels {
            for (f, (kind, hz, q, db)) in c.tone.iter_mut().zip(bands) {
                f.set(kind, hz, q, db, self.sr);
            }
        }
    }

    /// Makes a network for each channel. Allocates: never called from `process`.
    fn rebuild(&mut self) {
        self.channels.clear();
        let Some(Capture { file, rate: own, .. }) = &self.file else { return };
        let (session, own) = (f64::from(self.sr), *own);
        self.rates = ((session - own).abs() > 0.5).then(|| Rates::new(session, own));
        self.room = Vec::with_capacity(self.rates.as_ref().map_or(0, |r| (CHUNK as f64 * r.ratio).ceil() as usize + 2));
        // The file was tried when it was read.
        let models = (0..self.ch).map_while(|_| Model::from_nam(file).ok());
        self.channels = models.map(|m| Channel::new(m, self.rates.as_ref())).collect();
    }
}

impl Plugin for CapturedAmp {
    param_plumbing!(INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.drift = 1.0 - (-std::f32::consts::TAU * 5.0 / self.sr).exp();
        self.input.set_time(20.0, self.sr);
        self.output.set_time(20.0, self.sr);
        self.knobs.iter_mut().for_each(|k| k.set_time(20.0, self.sr));
        self.rebuild();
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.channels.iter_mut().for_each(Channel::reset);
        self.input.snap();
        self.output.snap();
        self.knobs.iter_mut().for_each(Smoother::snap);
        self.set_tone();
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let Ok(file) = Capture::read(data) else { return false };
        self.file = Some(file);
        self.rebuild();
        self.update();
        self.set_tone();
        true
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        // Without a file there is no amp: the track passes as it is.
        let ch = self.channels.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let mut from = 0;
        while ch > 0 && from < frames {
            let to = frames.min(from + CHUNK);
            for n in from..to {
                let gain = self.input.next();
                for x in io.iter_mut().take(ch).filter_map(|b| b.get_mut(n)) {
                    *x = if x.is_finite() { (*x * gain).clamp(-MOST, MOST) } else { 0.0 };
                }
            }
            for (buf, c) in io.iter_mut().zip(&mut self.channels) {
                if let Some(part) = buf.get_mut(from..to) {
                    c.play(part, self.rates.as_ref(), &mut self.room);
                }
            }
            for n in from..to {
                if (n - from) % TONE_STEP == 0 && self.knobs.iter().any(Smoother::settling) {
                    self.knobs.iter_mut().for_each(|k| {
                        k.advance(TONE_STEP.min(to - n));
                    });
                    self.set_tone();
                }
                let gain = self.output.next();
                for (buf, c) in io.iter_mut().zip(&mut self.channels) {
                    let Some(x) = buf.get_mut(n) else { continue };
                    let y = if x.is_finite() { x.clamp(-MOST, MOST) } else { 0.0 };
                    c.offset += (y - c.offset) * self.drift;
                    *x = c.tone.iter_mut().fold(y - c.offset, |y, f| f.process_sample(y)) * gain;
                }
            }
            from = to;
        }
    }

    fn latency(&self) -> usize {
        if self.channels.is_empty() { 0 } else { self.rates.as_ref().map_or(0, |r| r.latency) }
    }

    /// The network hears a stretch of what came before, and the offset settles in a few of its time constants.
    fn tail_samples(&self) -> usize {
        let Some(c) = self.channels.first() else { return 0 };
        let heard = c.model.receptive_field() as f64 / self.rates.as_ref().map_or(1.0, |r| r.ratio);
        self.latency() + heard as usize + (0.2 * self.sr) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file for `rate` whose network only passes the signal on at `gain`.
    fn wire(rate: f64, gain: f32) -> Vec<u8> {
        format!(
            r#"{{"version":"0.5.4","architecture":"Linear","config":{{"receptive_field":1,"bias":false}},"weights":[{gain}],"sample_rate":{rate}}}"#
        )
        .into_bytes()
    }

    fn amp(file: &[u8], sr: f32) -> CapturedAmp {
        let mut amp = CapturedAmp::new();
        assert!(amp.load_state(file));
        amp.prepare(sr, 512, 1);
        amp
    }

    fn run(amp: &mut CapturedAmp, x: &[f32], block: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for part in x.chunks(block) {
            let mut io = [part.to_vec()];
            amp.process(&mut io, part.len());
            out.extend_from_slice(&io[0]);
        }
        out
    }

    /// A file for another sample rate plays in time and in tune: the signal comes back as it was, as late as reported.
    #[test]
    fn a_file_for_another_rate_plays_in_time_and_in_tune() {
        for (session, file) in [(44_100.0, 48_000.0), (96_000.0, 48_000.0), (48_000.0, 44_100.0), (48_000.0, 96_000.0), (48_000.0, 48_000.0)] {
            let tone = |n: f32| (std::f32::consts::TAU * 1_000.0 * n / session).sin() * 0.5;
            let x: Vec<f32> = (0..40_000).map(|n| tone(n as f32)).collect();
            let mut amp = amp(&wire(f64::from(file), 1.0), session);
            let late = amp.latency();
            assert_eq!(late > 0, session != file);
            for block in [1_000, 7] {
                amp.reset();
                let y = run(&mut amp, &x, block);
                let worst = (30_000..40_000).map(|n| (y[n] - x[n - late]).abs()).fold(0.0, f32::max);
                assert!(worst < 0.01, "{session} Hz, file {file} Hz, blocks of {block}: off by {worst}");
            }
        }
    }

    /// A file that doesn't know its rate is for 48 kHz, unless one inside it says another.
    #[test]
    fn a_file_without_a_rate_goes_by_what_is_inside_it() {
        let container = |own: &str, inner: f64| {
            let inner = String::from_utf8_lossy(&wire(inner, 1.0)).into_owned();
            format!(
                r#"{{"version":"0.7.0","architecture":"SlimmableContainer","config":{{"submodels":[{{"max_value":1.0,"model":{inner}}}]}},"weights":[]{own}}}"#
            )
        };
        for own in ["", r#","sample_rate":-1"#] {
            assert_eq!(amp(container(own, 96_000.0).as_bytes(), 96_000.0).latency(), 0);
            assert!(amp(container(own, 96_000.0).as_bytes(), 48_000.0).latency() > 0);
            assert_eq!(amp(container(own, -1.0).as_bytes(), 48_000.0).latency(), 0);
        }
        assert_eq!(amp(&wire(-1.0, 1.0), 48_000.0).latency(), 0);
    }

    /// Each tone knob turns its own part of the sound up and down.
    #[test]
    fn the_tone_knobs_turn_their_part_of_the_sound() {
        let bands = [("bass", 60.0), ("mid", 650.0), ("treble", 6_000.0)];
        let level = |knob: &str, value: f32, hz: f32| {
            let mut amp = amp(&wire(48_000.0, 1.0), 48_000.0);
            assert!(amp.set_param(knob, value));
            let x: Vec<f32> = (0..24_000).map(|n| (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin() * 0.1).collect();
            run(&mut amp, &x, 512)[12_000..].iter().fold(0.0f32, |m, y| m.max(y.abs()))
        };
        for (knob, own) in bands {
            for (_, hz) in bands {
                let (down, flat, up) = (level(knob, 0.0, hz), level(knob, 5.0, hz), level(knob, 10.0, hz));
                assert!((flat - 0.1).abs() < 0.001, "{knob} in the middle at {hz} Hz: {flat}");
                let range = up / down;
                assert!(if hz == own { range > 6.0 } else { range < 3.0 }, "{knob} at {hz} Hz: {down} to {up}");
            }
        }
    }

    #[test]
    fn what_is_no_capture_is_refused_and_the_amp_plays_on() {
        let mut amp = amp(&wire(48_000.0, 0.5), 48_000.0);
        let x = vec![0.25; 64];
        let before = run(&mut amp, &x, 64);
        for bad in [&b""[..], b"{}", b"not a capture", &wire(0.0, 1.0), &wire(1e300, 1.0)] {
            assert!(!amp.load_state(bad), "{}", String::from_utf8_lossy(bad));
        }
        amp.reset();
        assert_eq!(run(&mut amp, &x, 64), before);
    }
}
