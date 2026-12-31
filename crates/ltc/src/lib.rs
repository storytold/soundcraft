//! Linear Timecode (SMPTE 12M) as an audio signal.
//!
//! LTC is a biphase-mark signal of 80 bits per frame. This crate is a pure codec: it turns
//! timecode into samples and samples back into timecode. It has no device, thread or file
//! dependency, allocates nothing while encoding or decoding, and never panics on hostile input.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use soundcraft_time::{FrameRate, SampleRate, Timecode};

/// Bits in one LTC frame.
pub const BITS_PER_FRAME: usize = 80;
/// The 16-bit sync word at the end of a forward frame, transmitted least significant bit first.
/// SMPTE 12M bits 64..79 are `0011 1111 1111 1101`, which is `0xBFFC` in that bit order.
pub const SYNC_WORD: u16 = 0xBFFC;
/// The sync word as it appears at the start of a frame played backwards.
pub const SYNC_WORD_REVERSE: u16 = SYNC_WORD.reverse_bits();

/// The timecode rates LTC supports.
pub const SUPPORTED_RATES: [FrameRate; 6] =
    [FrameRate::Fps23_976, FrameRate::Fps24, FrameRate::Fps25, FrameRate::Fps29_97, FrameRate::Fps29_97Drop, FrameRate::Fps30];

/// Default output level, in dBFS.
pub const DEFAULT_LEVEL_DB: f32 = -20.0;

const HIGH_PASS_HZ: f32 = 10.0;
const ENVELOPE_RELEASE_SECS: f32 = 0.5;
const MIN_THRESHOLD: f32 = 1e-5;
const HALF_GAIN: f64 = 0.05;
const SILENCE_RESET_SECS: f64 = 0.05;
const LOCK_TIMEOUT_FRAMES: f64 = 3.0;

/// Whether a frame was played forward or backward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Forward,
    Reverse,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::Reverse => "reverse",
        }
    }
}

/// One decoded frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub timecode: Timecode,
    pub rate: FrameRate,
    pub direction: Direction,
    /// Sample index of the first bit of the frame in playback order.
    pub sample: u64,
    pub parity_ok: bool,
    /// Peak envelope at the end of the frame, linear.
    pub level: f32,
    /// Measured frames per second, or the hint's rate before the first interval.
    pub measured_fps: f64,
}

/// Decoder state for diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub locked: bool,
    pub signal: bool,
    pub level: f32,
    pub rate: Option<FrameRate>,
    pub measured_fps: Option<f64>,
    pub direction: Option<Direction>,
    pub last: Option<Timecode>,
    pub frames: u64,
    pub errors: u64,
    pub parity_errors: u64,
}

/// A codec error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    UnsupportedRate(FrameRate),
    InvalidTimecode,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedRate(rate) => write!(f, "LTC does not support {} fps", rate.label()),
            Self::InvalidTimecode => f.write_str("invalid LTC timecode"),
        }
    }
}

impl std::error::Error for Error {}

/// Whether `rate` is one of the rates this codec handles.
pub fn is_supported(rate: FrameRate) -> bool {
    SUPPORTED_RATES.contains(&rate)
}

/// Check that a timecode label can be written at `rate`.
pub fn validate_timecode(tc: Timecode, rate: FrameRate) -> Result<(), Error> {
    if tc.negative
        || !(0..24).contains(&tc.hours)
        || !(0..60).contains(&tc.minutes)
        || !(0..60).contains(&tc.seconds)
        || !(0..rate.nominal().max(1)).contains(&tc.frames)
    {
        return Err(Error::InvalidTimecode);
    }
    if rate.is_drop() && tc.minutes % 10 != 0 && tc.seconds == 0 && tc.frames < 2 {
        return Err(Error::InvalidTimecode);
    }
    Ok(())
}

fn fps_of(rate: FrameRate) -> f64 {
    let (n, d) = rate.rational();
    n as f64 / d as f64
}

fn db_to_amplitude(db: f32) -> f32 {
    let db = if db.is_finite() { db.clamp(-60.0, 0.0) } else { DEFAULT_LEVEL_DB };
    10f32.powf(db / 20.0)
}

/// A streaming LTC encoder.
pub struct Encoder {
    sample_rate: f64,
    rate: FrameRate,
    amplitude: f32,
    bits: [bool; BITS_PER_FRAME],
    frame: i64,
    bit: usize,
    second_half: bool,
    level: bool,
    remaining: f64,
    samples_per_half: f64,
    started: bool,
}

impl Encoder {
    /// A new encoder for `rate` at `sample_rate` and `level_db` (clamped to −60..0 dBFS).
    pub fn new(sample_rate: SampleRate, rate: FrameRate, level_db: f32) -> Result<Self, Error> {
        if !is_supported(rate) {
            return Err(Error::UnsupportedRate(rate));
        }
        let fps = fps_of(rate);
        let samples_per_half = sample_rate.as_f64() / (fps * (BITS_PER_FRAME as f64 * 2.0));
        let mut encoder = Self {
            sample_rate: sample_rate.as_f64(),
            rate,
            amplitude: db_to_amplitude(level_db),
            bits: [false; BITS_PER_FRAME],
            frame: 0,
            bit: 0,
            second_half: false,
            level: false,
            remaining: 0.0,
            samples_per_half,
            started: false,
        };
        encoder.start(Timecode { negative: false, hours: 0, minutes: 0, seconds: 0, frames: 0 })?;
        Ok(encoder)
    }

    /// Start at `timecode` on the next sample. Invalid labels are refused.
    pub fn start(&mut self, timecode: Timecode) -> Result<(), Error> {
        validate_timecode(timecode, self.rate)?;
        self.frame = timecode.to_frames(self.rate);
        self.bits = build_frame(timecode, self.rate);
        self.bit = 0;
        self.second_half = false;
        self.level = false;
        self.remaining = 0.0;
        self.started = false;
        Ok(())
    }

    /// Set the output level in dBFS, clamped to −60..0.
    pub fn set_level_db(&mut self, db: f32) {
        self.amplitude = db_to_amplitude(db);
    }

    /// Samples in one frame at the encoder's sample rate.
    pub fn frame_samples(&self) -> f64 {
        self.samples_per_half * (BITS_PER_FRAME as f64 * 2.0)
    }

    /// The sample rate the encoder writes at.
    pub fn sample_rate(&self) -> f64 {
        self.sample_rate
    }

    /// The rate the encoder writes.
    pub fn rate(&self) -> FrameRate {
        self.rate
    }

    /// Fill `out` with the next samples. The stream is continuous across calls.
    pub fn fill(&mut self, out: &mut [f32]) {
        for sample in out {
            if !self.started {
                self.level = !self.level;
                self.started = true;
                self.remaining += self.samples_per_half;
            } else if self.remaining <= 0.0 {
                self.advance();
            }
            *sample = if self.level { self.amplitude } else { -self.amplitude };
            self.remaining -= 1.0;
        }
    }

    fn advance(&mut self) {
        if !self.second_half {
            self.second_half = true;
            if self.bits.get(self.bit).copied().unwrap_or(false) {
                self.level = !self.level;
            }
        } else {
            self.second_half = false;
            self.bit += 1;
            if self.bit >= BITS_PER_FRAME {
                self.bit = 0;
                self.frame = self.frame.saturating_add(1);
                let timecode = Timecode::from_frames(self.frame, self.rate);
                self.bits = build_frame(timecode, self.rate);
            }
            self.level = !self.level;
        }
        self.remaining += self.samples_per_half;
    }
}

fn put_bcd(bits: &mut [bool], offset: usize, width: usize, value: usize) {
    for i in 0..width {
        if let Some(bit) = bits.get_mut(offset.saturating_add(i)) {
            *bit = (value >> i) & 1 != 0;
        }
    }
}

fn parity_index(rate: FrameRate) -> usize {
    if rate == FrameRate::Fps25 { 59 } else { 27 }
}

fn build_frame(tc: Timecode, rate: FrameRate) -> [bool; BITS_PER_FRAME] {
    let mut bits = [false; BITS_PER_FRAME];
    let nominal = rate.nominal().max(1) as usize;
    let frames = tc.frames.rem_euclid(nominal as i64) as usize;
    let seconds = tc.seconds.rem_euclid(60) as usize;
    let minutes = tc.minutes.rem_euclid(60) as usize;
    let hours = tc.hours.rem_euclid(24) as usize;

    put_bcd(&mut bits, 0, 4, frames % 10);
    put_bcd(&mut bits, 8, 2, frames / 10);
    bits[10] = rate.is_drop();
    put_bcd(&mut bits, 16, 4, seconds % 10);
    put_bcd(&mut bits, 24, 3, seconds / 10);
    put_bcd(&mut bits, 32, 4, minutes % 10);
    put_bcd(&mut bits, 40, 3, minutes / 10);
    put_bcd(&mut bits, 48, 4, hours % 10);
    put_bcd(&mut bits, 56, 2, hours / 10);

    for i in 0..16 {
        bits[64 + i] = (SYNC_WORD >> i) & 1 != 0;
    }

    let parity = parity_index(rate);
    let zeros = bits.iter().enumerate().filter(|(i, bit)| *i != parity && !**bit).count();
    bits[parity] = zeros % 2 == 0;
    bits
}

/// A streaming LTC decoder.
pub struct Decoder {
    sample_rate: f64,
    hint: FrameRate,
    speed: f64,
    nominal_half: f64,
    half: f64,
    hp_coeff: f32,
    env_decay: f32,
    hp_in: f32,
    hp_out: f32,
    envelope: f32,
    high: bool,
    last_edge: Option<u64>,
    expect_mid: bool,
    bits: [bool; BITS_PER_FRAME],
    times: [u64; BITS_PER_FRAME],
    len: usize,
    total: u64,
    last_frame_start: Option<u64>,
    last_frame_at: Option<u64>,
    interval_ema: Option<f64>,
    measured_fps: f64,
    silence: u64,
    status: Status,
}

impl Decoder {
    /// A decoder for `hint` at `sample_rate`. Unsupported hints fall back to 30 fps.
    pub fn new(sample_rate: SampleRate, hint: FrameRate) -> Self {
        let hint = if is_supported(hint) { hint } else { FrameRate::Fps30 };
        let fs = sample_rate.as_f64();
        let nominal_half = fs / (fps_of(hint) * (BITS_PER_FRAME as f64 * 2.0));
        let hp_coeff = (-2.0 * std::f32::consts::PI * HIGH_PASS_HZ / fs as f32).exp();
        let env_decay = (-1.0 / (fs as f32 * ENVELOPE_RELEASE_SECS)).exp();
        Self {
            sample_rate: fs,
            hint,
            speed: 1.0,
            nominal_half,
            half: nominal_half,
            hp_coeff,
            env_decay,
            hp_in: 0.0,
            hp_out: 0.0,
            envelope: 0.0,
            high: false,
            last_edge: None,
            expect_mid: false,
            bits: [false; BITS_PER_FRAME],
            times: [0; BITS_PER_FRAME],
            len: 0,
            total: 0,
            last_frame_start: None,
            last_frame_at: None,
            interval_ema: None,
            measured_fps: fps_of(hint),
            silence: 0,
            status: Status::default(),
        }
    }

    /// Reset for a new stream or sample rate.
    pub fn reset(&mut self, sample_rate: SampleRate, hint: FrameRate) {
        *self = Self::new(sample_rate, hint);
    }

    /// The playback speed the decoder expects: 1.0 normal, 2.0 double speed, 0.5 half speed.
    /// Clamped to 0.25..4.0.
    pub fn set_speed(&mut self, speed: f64) {
        let speed = if speed.is_finite() { speed.clamp(0.25, 4.0) } else { 1.0 };
        self.speed = speed;
        self.half = self.nominal_half / speed;
        self.last_edge = None;
        self.expect_mid = false;
        self.len = 0;
        self.last_frame_start = None;
        self.last_frame_at = None;
        self.interval_ema = None;
        self.measured_fps = fps_of(self.hint);
        self.status.locked = false;
        self.status.measured_fps = None;
    }

    /// The playback speed the decoder expects.
    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// Decode `samples`, calling `on_frame` for every complete frame.
    pub fn push(&mut self, samples: &[f32], mut on_frame: impl FnMut(Frame)) {
        for &raw in samples {
            let x = if raw.is_finite() { raw } else { 0.0 };
            let hp = x - self.hp_in + self.hp_coeff * self.hp_out;
            self.hp_in = x;
            self.hp_out = hp;
            let magnitude = hp.abs();
            if magnitude > self.envelope {
                self.envelope = magnitude;
            } else {
                self.envelope *= self.env_decay;
            }
            self.status.level = self.envelope;
            let threshold = (self.envelope * 0.25).max(MIN_THRESHOLD);
            if magnitude < threshold {
                self.silence = self.silence.saturating_add(1);
                if self.silence as f64 > self.sample_rate * SILENCE_RESET_SECS {
                    // The gap is not a frame interval: time the next frames from the resumed stream.
                    self.status.signal = false;
                    self.status.locked = false;
                    self.high = false;
                    self.last_edge = None;
                    self.expect_mid = false;
                    self.len = 0;
                    self.last_frame_start = None;
                    self.last_frame_at = None;
                    self.interval_ema = None;
                    self.measured_fps = fps_of(self.hint);
                    self.status.measured_fps = None;
                }
            } else {
                self.status.signal = true;
                self.silence = 0;
                if !self.high && hp > threshold {
                    self.high = true;
                    self.edge(self.total, &mut on_frame);
                } else if self.high && hp < -threshold {
                    self.high = false;
                    self.edge(self.total, &mut on_frame);
                }
            }
            self.total = self.total.saturating_add(1);
            if self.status.locked
                && let Some(last_frame) = self.last_frame_at
            {
                let limit = self.half * (BITS_PER_FRAME as f64 * 2.0) * LOCK_TIMEOUT_FRAMES;
                if self.total.saturating_sub(last_frame) as f64 > limit {
                    self.status.locked = false;
                }
            }
        }
    }

    /// The decoder's current state.
    pub fn status(&self) -> Status {
        self.status
    }

    fn edge(&mut self, now: u64, on_frame: &mut impl FnMut(Frame)) {
        let Some(last) = self.last_edge else {
            self.last_edge = Some(now);
            return;
        };
        self.last_edge = Some(now);
        if now <= last {
            return;
        }
        let dt = (now - last) as f64;
        if dt < self.half * 0.25 {
            self.status.errors = self.status.errors.saturating_add(1);
            return;
        }
        let short = dt <= self.half * 1.45;
        let long = dt <= self.half * 2.45;
        if !short && !long {
            self.status.errors = self.status.errors.saturating_add(1);
            self.expect_mid = false;
            self.len = 0;
            return;
        }
        let target = if short { dt } else { dt / 2.0 };
        self.half += HALF_GAIN * (target - self.half);
        self.half = self.half.clamp(self.nominal_half * 0.1, self.nominal_half * 4.0);

        if self.expect_mid {
            if short {
                self.expect_mid = false;
            } else {
                self.status.errors = self.status.errors.saturating_add(1);
                self.expect_mid = false;
            }
            return;
        }
        if short {
            self.push_bit(true, last, on_frame);
            self.expect_mid = true;
        } else {
            self.push_bit(false, last, on_frame);
        }
    }

    fn push_bit(&mut self, bit: bool, start: u64, on_frame: &mut impl FnMut(Frame)) {
        if self.len < BITS_PER_FRAME {
            if let (Some(v), Some(t)) = (self.bits.get_mut(self.len), self.times.get_mut(self.len)) {
                *v = bit;
                *t = start;
            }
            self.len += 1;
        } else {
            self.bits.copy_within(1..BITS_PER_FRAME, 0);
            self.times.copy_within(1..BITS_PER_FRAME, 0);
            if let (Some(v), Some(t)) = (self.bits.get_mut(BITS_PER_FRAME - 1), self.times.get_mut(BITS_PER_FRAME - 1)) {
                *v = bit;
                *t = start;
            }
        }
        self.check_frame(on_frame);
    }

    fn check_frame(&mut self, on_frame: &mut impl FnMut(Frame)) {
        if self.len < BITS_PER_FRAME {
            return;
        }
        let forward = bits_to_u16(&self.bits[64..BITS_PER_FRAME]) == SYNC_WORD;
        let reverse = !forward && bits_to_u16(&self.bits[0..16]) == SYNC_WORD_REVERSE;
        if !forward && !reverse {
            return;
        }
        let direction = if forward { Direction::Forward } else { Direction::Reverse };
        let mut frame_bits = [false; BITS_PER_FRAME];
        if forward {
            frame_bits.copy_from_slice(&self.bits);
        } else {
            for (i, bit) in self.bits.iter().enumerate() {
                if let Some(v) = frame_bits.get_mut(BITS_PER_FRAME - 1 - i) {
                    *v = *bit;
                }
            }
        }
        let mut data = [false; 64];
        data.copy_from_slice(&frame_bits[..64]);
        let Some(timecode) = parse_timecode(&data) else {
            self.status.errors = self.status.errors.saturating_add(1);
            self.len = 0;
            return;
        };
        let drop = data[10];
        let start = self.times[0];
        let rate = self.frame_rate(drop, start);
        if !timecode_fits_rate(timecode, rate, drop) {
            self.status.errors = self.status.errors.saturating_add(1);
            self.len = 0;
            return;
        }
        let parity_ok = parity_ok(&frame_bits, rate);
        if !parity_ok {
            self.status.parity_errors = self.status.parity_errors.saturating_add(1);
        }
        self.status.locked = true;
        self.last_frame_at = Some(self.total);
        self.status.rate = Some(rate);
        self.status.direction = Some(direction);
        self.status.last = Some(timecode);
        self.status.frames = self.status.frames.saturating_add(1);
        on_frame(Frame { timecode, rate, direction, sample: start, parity_ok, level: self.envelope, measured_fps: self.measured_fps });
        self.len = 0;
    }

    fn frame_rate(&mut self, drop: bool, start: u64) -> FrameRate {
        if let Some(previous) = self.last_frame_start {
            let interval = start.abs_diff(previous) as f64;
            // A gap of more than one frame means a frame was lost (a dropout, a bit error): it is
            // not a frame period, and averaging it in would pull the rate down towards a pull-down rate.
            let one_frame = self.half * (BITS_PER_FRAME as f64 * 2.0);
            if interval > 0.0 && interval < one_frame * 1.5 {
                // The file holds the source played at `speed`, so measure the source rate.
                let fps = self.sample_rate / interval / self.speed;
                self.interval_ema = Some(match self.interval_ema {
                    Some(value) => value + 0.2 * (fps - value),
                    None => fps,
                });
                if let Some(value) = self.interval_ema {
                    self.measured_fps = value;
                    self.status.measured_fps = Some(value);
                }
            }
        } else {
            // The first frame has no previous start, so use its own duration. This also settles
            // the rate immediately after a silence reset, before a second frame arrives.
            // A `1` bit is pushed at its midpoint, so its frame ends half a bit after the last edge.
            let mut duration = self.total.saturating_sub(start) as f64;
            if self.bits[BITS_PER_FRAME - 1] {
                duration += self.half;
            }
            if duration > 0.0 {
                let fps = self.sample_rate / duration / self.speed;
                self.interval_ema = Some(fps);
                self.measured_fps = fps;
                self.status.measured_fps = Some(fps);
            }
        }
        self.last_frame_start = Some(start);
        nearest_rate(self.measured_fps, self.hint, drop)
    }
}

fn nearest_rate(measured: f64, hint: FrameRate, drop: bool) -> FrameRate {
    let mut best = hint;
    let mut best_error = f64::INFINITY;
    for rate in [FrameRate::Fps23_976, FrameRate::Fps24, FrameRate::Fps25, FrameRate::Fps29_97, FrameRate::Fps30] {
        let fps = fps_of(rate);
        let error = ((measured - fps) / fps).abs();
        if error < best_error {
            best_error = error;
            best = rate;
        }
    }
    let mut numeric = if best_error > 0.002 { hint } else { best };
    // Pull-down siblings differ by only 0.1%; keep the hint unless the measurement clearly
    // prefers another rate.
    if best_error <= 0.002 {
        let hint_error = ((measured - fps_of(hint)) / fps_of(hint)).abs();
        if hint_error <= best_error + 0.0005 {
            numeric = hint;
        }
    }
    match (numeric, drop) {
        (FrameRate::Fps29_97 | FrameRate::Fps29_97Drop | FrameRate::Fps30, true) => FrameRate::Fps29_97Drop,
        (FrameRate::Fps29_97Drop, false) => FrameRate::Fps29_97,
        _ => numeric,
    }
}

fn bits_to_u16(bits: &[bool]) -> u16 {
    let mut value = 0u16;
    for (i, bit) in bits.iter().enumerate().take(16) {
        if *bit {
            value |= 1u16 << i;
        }
    }
    value
}

fn bcd(bits: &[bool; 64], offset: usize, width: usize) -> i64 {
    let mut value = 0i64;
    for i in 0..width {
        if bits.get(offset.saturating_add(i)).copied().unwrap_or(false) {
            value |= 1i64 << i;
        }
    }
    value
}

fn parse_timecode(data: &[bool; 64]) -> Option<Timecode> {
    let frame_units = bcd(data, 0, 4);
    let frame_tens = bcd(data, 8, 2);
    if !(0..=9).contains(&frame_units) || !(0..=2).contains(&frame_tens) {
        return None;
    }
    let frames = frame_units + 10 * frame_tens;
    let second_units = bcd(data, 16, 4);
    let second_tens = bcd(data, 24, 3);
    if !(0..=9).contains(&second_units) || !(0..=5).contains(&second_tens) {
        return None;
    }
    let seconds = second_units + 10 * second_tens;
    let minute_units = bcd(data, 32, 4);
    let minute_tens = bcd(data, 40, 3);
    if !(0..=9).contains(&minute_units) || !(0..=5).contains(&minute_tens) {
        return None;
    }
    let minutes = minute_units + 10 * minute_tens;
    let hour_units = bcd(data, 48, 4);
    let hour_tens = bcd(data, 56, 2);
    if !(0..=9).contains(&hour_units) || !(0..=2).contains(&hour_tens) {
        return None;
    }
    let hours = hour_units + 10 * hour_tens;
    if seconds >= 60 || minutes >= 60 || hours >= 24 {
        return None;
    }
    Some(Timecode { negative: false, hours, minutes, seconds, frames })
}

fn timecode_fits_rate(timecode: Timecode, rate: FrameRate, drop: bool) -> bool {
    if timecode.frames >= rate.nominal().max(1) {
        return false;
    }
    if drop && timecode.minutes % 10 != 0 && timecode.seconds == 0 && timecode.frames < 2 {
        return false;
    }
    true
}

#[cfg(test)]
fn decode_timecode(data: &[bool; 64], hint: FrameRate) -> Option<Timecode> {
    let timecode = parse_timecode(data)?;
    timecode_fits_rate(timecode, hint, data[10]).then_some(timecode)
}

fn parity_ok(frame: &[bool; BITS_PER_FRAME], hint: FrameRate) -> bool {
    let parity = parity_index(hint);
    let zeros = frame.iter().enumerate().filter(|(i, bit)| *i != parity && !**bit).count();
    let expected = zeros % 2 == 0;
    frame.get(parity).copied().unwrap_or(false) == expected
}

#[cfg(test)]
mod tests;
