//! RELAY: sends the track to outboard hardware through the audio device's outputs and brings it back through its inputs,
//! as an insert.
//!
//! The mixer owns the device's channels: before each block it hands the plugin the inputs ([`HardwareIo::begin`]), and
//! after all strips have run it takes what the plugin sends ([`HardwareIo::add_sends`]). The round trip (converters, buffers
//! and the unit itself) is the plugin's latency, so delay compensation lines the return up with the other tracks. It is
//! measured by playing a burst of noise and finding it again in the return ([`Ping`]).

use crate::params::{Params, choice, lin, param_plumbing, toggle};
use crate::util::{DelayLine, Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain, gain_to_db};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// The plugin id.
pub const ID: &str = "relay";

/// Gains this low are silence.
const OFF_DB: f32 = -96.0;
/// The most device channels a route can name.
const CHANNELS: f32 = 1024.0;
/// The longest round trip, in samples.
pub const MAX_ROUND_TRIP: usize = 96_000;

static PARAMS: [ParamInfo; 8] = [
    whole("send_to", "Send to Output", CHANNELS),
    whole("return_from", "Return from Input", CHANNELS),
    choice("wiring", "Wiring", &["Track format", "Mono", "Mono to stereo"], 0),
    lin("send_gain", "Send Level", OFF_DB, 12.0, 0.0, Unit::Db),
    lin("return_gain", "Return Level", OFF_DB, 24.0, 0.0, Unit::Db),
    lin("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    toggle("invert", "Phase Invert", false),
    whole("latency", "Round Trip", MAX_ROUND_TRIP as f32),
];

/// A whole number from 0, set by hand or measured, not by automation.
const fn whole(id: &'static str, name: &'static str, max: f32) -> ParamInfo {
    let mut p = lin(id, name, 0.0, max, 0.0, Unit::None);
    p.automatable = false;
    p
}

pub static INFO: PluginInfo =
    PluginInfo { id: ID, name: "RELAY", short_name: "RELAY", category: Category::Other, params: &PARAMS, is_instrument: false, audiosuite: false };

/// How the channels of a track go out to the unit and come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wiring {
    /// One output and one input for each channel of the track.
    Track,
    /// One output and one input; what comes back goes to every channel.
    Mono,
    /// One output and two inputs, as for a mono-in reverb.
    MonoToStereo,
}

/// Where a RELAY insert goes, from its stored parameters: the first device channels (from 0), and how many of each for a
/// track of `channels`. `None` for a side that is not set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Route {
    pub send: Option<usize>,
    pub ret: Option<usize>,
    pub wiring: Wiring,
}

impl Route {
    /// `value` gives a stored parameter, if there is one.
    pub fn of(value: impl Fn(&str) -> Option<f32>) -> Route {
        let first = |id: &str| value(id).filter(|v| v.is_finite() && *v >= 1.0).map(|v| v.min(CHANNELS).round() as usize - 1);
        let wiring = match value("wiring").map_or(0, |v| v.round() as i32) {
            1 => Wiring::Mono,
            2 => Wiring::MonoToStereo,
            _ => Wiring::Track,
        };
        Route { send: first("send_to"), ret: first("return_from"), wiring }
    }

    pub fn send_width(&self, channels: usize) -> usize {
        if self.wiring == Wiring::Track { channels.max(1) } else { 1 }
    }

    pub fn return_width(&self, channels: usize) -> usize {
        match self.wiring {
            Wiring::Track => channels.max(1),
            Wiring::Mono => 1,
            Wiring::MonoToStereo => 2,
        }
    }

    /// How many outputs and inputs the device needs for it.
    pub fn needs(&self, channels: usize) -> (usize, usize) {
        let end = |first: Option<usize>, width: usize| first.map_or(0, |f| f.saturating_add(width));
        (end(self.send, self.send_width(channels)), end(self.ret, self.return_width(channels)))
    }
}

/// The device's channels as one instance uses them, for one block.
pub struct HardwareIo {
    route: Route,
    sends: Vec<Vec<f32>>,
    returns: Vec<Vec<f32>>,
    /// Frames of the block that `process` has done.
    at: usize,
    /// Frames of the block whose sends the mixer has not taken yet.
    waiting: usize,
    ping: Option<PingRun>,
}

struct PingRun {
    ping: Arc<Ping>,
    at: usize,
}

impl HardwareIo {
    /// Takes the device's inputs for the next block. A channel the device doesn't have is silent.
    pub fn begin(&mut self, input: &[Vec<f32>], frames: usize) {
        self.at = 0;
        let width = self.returns.len();
        let used = self.route.return_width(width).min(width);
        for (c, dst) in self.returns.iter_mut().enumerate() {
            let src = self.route.ret.filter(|_| c < used).and_then(|first| input.get(first.saturating_add(c)));
            match src.and_then(|s| s.get(..frames)).zip(dst.get_mut(..frames)) {
                Some((s, d)) => d.copy_from_slice(s),
                None => dst.iter_mut().take(frames).for_each(|x| *x = 0.0),
            }
        }
        for c in &mut self.sends {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        self.waiting = frames;
    }

    /// Adds what the last block sent to the device's outputs, once.
    pub fn add_sends(&mut self, outputs: &mut [Vec<f32>]) {
        let frames = std::mem::take(&mut self.waiting);
        let Some(first) = self.route.send.filter(|_| frames > 0) else { return };
        let width = self.route.send_width(self.sends.len());
        for (src, dst) in self.sends.iter().take(width).zip(outputs.iter_mut().skip(first)) {
            dst.iter_mut().zip(src).take(frames).for_each(|(d, s)| *d += s);
        }
    }

    /// Measures the round trip with `ping` from the next block on. The track is silent meanwhile.
    pub fn start(&mut self, ping: Arc<Ping>) {
        self.ping = Some(PingRun { ping, at: 0 });
    }

    fn reserve(&mut self, max_block: usize, channels: usize) {
        self.sends = vec![vec![0.0; max_block]; channels];
        // A mono unit's stereo return on a mono track needs both.
        self.returns = vec![vec![0.0; max_block]; channels.max(2)];
        (self.at, self.waiting) = (0, 0);
    }
}

/// A measurement of the round trip: a burst of noise to play and room for what comes back. The audio thread fills it
/// without a lock while the thread that asked for it watches.
pub struct Ping {
    burst: Box<[f32]>,
    /// Frames before the burst, in which what the unit still holds dies away.
    lead: usize,
    heard: Box<[AtomicU32]>,
    done: AtomicUsize,
    finished: AtomicBool,
}

/// What [`Ping::result`] found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundTrip {
    pub samples: usize,
    /// The return comes back upside down.
    pub inverted: bool,
    /// How much louder the return is than what was sent.
    pub gain_db: f32,
}

/// Frames of noise in a [`Ping`].
const BURST: usize = 2048;
const BURST_LEVEL: f32 = 0.125;

impl Ping {
    /// For a round trip of up to a second at `sample_rate`.
    pub fn new(sample_rate: f32) -> Arc<Ping> {
        let second = (sane_sr(sample_rate) as usize).min(MAX_ROUND_TRIP);
        // Noise of one level, + or - at each sample: all of it sounds, and only itself lines up with it.
        let mut x = 0x2545_f491_u32;
        let burst = (0..BURST)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if x & 0x8000 == 0 { BURST_LEVEL } else { -BURST_LEVEL }
            })
            .collect();
        let lead = second / 4;
        let room = lead + second + BURST;
        Arc::new(Ping {
            burst,
            lead,
            heard: (0..room).map(|_| AtomicU32::new(0)).collect(),
            done: AtomicUsize::new(0),
            finished: AtomicBool::new(false),
        })
    }

    /// Frames measured so far, and of how many.
    pub fn progress(&self) -> (usize, usize) {
        (self.done.load(Ordering::Relaxed), self.heard.len())
    }

    /// Whether the audio thread is through with it.
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn sent(&self, at: usize) -> f32 {
        at.checked_sub(self.lead).and_then(|i| self.burst.get(i)).copied().unwrap_or(0.0)
    }

    fn hear(&self, at: usize, x: f32) {
        if let Some(slot) = self.heard.get(at) {
            slot.store(x.to_bits(), Ordering::Relaxed);
        }
    }

    /// The round trip in what came back, or `None` when the burst isn't in it. Takes a while: not for the audio thread.
    pub fn result(&self) -> Option<RoundTrip> {
        let heard: Vec<f32> = self.heard.iter().skip(self.lead).map(|x| f32::from_bits(x.load(Ordering::Relaxed))).collect();
        let energy: f32 = self.burst.iter().map(|x| x * x).sum();
        let at = |lag: usize| -> f32 { heard.get(lag..).map_or(0.0, |h| h.iter().zip(&self.burst).map(|(a, b)| a * b).sum::<f32>() / energy) };
        let lags = heard.len().saturating_sub(BURST);
        let found: Vec<f32> = (0..lags).map(at).collect();
        let most = found.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let floor = (found.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>() / lags.max(1) as f64).sqrt() as f32;
        // Noise lines up with noise a little everywhere; the burst itself stands far out.
        if !most.is_finite() || most < 1e-4 || most < floor * 8.0 {
            return None;
        }
        // A reverb repeats the burst, sometimes louder: the first arrival counts. Converters ring a little before it.
        let first = found.iter().position(|x| x.abs() >= most * 0.5)?;
        let peak = |i: usize| found.get(i).map_or(0.0, |x| x.abs());
        let samples = (first..first + 8).fold(first, |best, i| if peak(i) > peak(best) { i } else { best });
        let level = found.get(samples).copied()?;
        Some(RoundTrip { samples, inverted: level < 0.0, gain_db: gain_to_db(level.abs()) })
    }
}

/// The highest samples of one playing RELAY since its window last looked, linear, for its first two channels: what goes to
/// the unit, what comes back at the return's level, and what goes on in the track.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Peaks {
    pub send: [f32; 2],
    pub ret: [f32; 2],
    pub out: [f32; 2],
    /// What the device's input took, before the return's level: at 1 the converter is over.
    pub input: f32,
}

/// One playing instance as its window sees it.
pub struct Live {
    track: AtomicU64,
    slot: AtomicUsize,
    /// Positive numbers are in the order of their bits, so that the highest is that of the bits.
    peaks: [AtomicU32; 7],
}

static PLAYING: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());

/// The RELAY playing in the insert `slot` of a track, if one is.
pub fn live(track: u64, slot: usize) -> Option<Arc<Live>> {
    let all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
    let here = |l: &Arc<Live>| l.track.load(Ordering::Relaxed) == track && l.slot.load(Ordering::Relaxed) == slot;
    all.iter().rev().filter_map(Weak::upgrade).find(here)
}

impl Live {
    fn new() -> Arc<Self> {
        Arc::new(Self { track: AtomicU64::new(u64::MAX), slot: AtomicUsize::new(0), peaks: std::array::from_fn(|_| AtomicU32::new(0)) })
    }

    fn register(self: &Arc<Self>) {
        let mut all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|l| l.strong_count() > 0);
        if !all.iter().any(|l| std::ptr::eq(l.as_ptr(), Arc::as_ptr(self))) {
            all.push(Arc::downgrade(self));
        }
    }

    fn put(&self, p: &Peaks) {
        let all = [p.send[0], p.send[1], p.ret[0], p.ret[1], p.out[0], p.out[1], p.input];
        for (to, v) in self.peaks.iter().zip(all) {
            to.fetch_max(v.max(0.0).to_bits(), Ordering::Relaxed);
        }
    }

    /// The peaks since the last call.
    pub fn take(&self) -> Peaks {
        let [a, b, c, d, e, f, input] = std::array::from_fn(|i| f32::from_bits(self.peaks[i].swap(0, Ordering::Relaxed)));
        Peaks { send: [a, b], ret: [c, d], out: [e, f], input }
    }
}

/// Raises `to` to the level of `x`, which may be no number.
fn raise(to: Option<&mut f32>, x: f32) {
    if let Some(to) = to {
        *to = to.max(x.abs());
    }
}

/// See the module.
pub struct Relay {
    p: Params,
    ch: usize,
    io: HardwareIo,
    dry: Vec<DelayLine>,
    send: Smoother,
    ret: Smoother,
    mix: Smoother,
    latency: usize,
    /// Offline there is no hardware: the track passes unchanged.
    offline: bool,
    live: Arc<Live>,
}

impl Default for Relay {
    fn default() -> Self {
        Self::new()
    }
}

fn level(db: f32) -> f32 {
    if db <= OFF_DB { 0.0 } else { db_to_gain(db) }
}

impl Relay {
    pub fn new() -> Self {
        let p = Params::new(&PARAMS);
        let io = HardwareIo { route: Route::of(|id| p.get(id)), sends: Vec::new(), returns: Vec::new(), at: 0, waiting: 0, ping: None };
        Relay {
            p,
            ch: 0,
            io,
            dry: Vec::new(),
            send: Smoother::new(1.0),
            ret: Smoother::new(1.0),
            mix: Smoother::new(1.0),
            latency: 0,
            offline: false,
            live: Live::new(),
        }
    }

    fn update(&mut self) {
        self.io.route = Route::of(|id| self.p.get(id));
        self.send.set(level(self.p.v(3)));
        self.ret.set(level(self.p.v(4)) * if self.p.on(6) { -1.0 } else { 1.0 });
        self.mix.set(self.p.v(5) / 100.0);
        // Without both ways there is nothing to wait for.
        let wired = self.io.route.send.is_some() && self.io.route.ret.is_some();
        self.latency = if wired && !self.offline { self.p.choice(7).min(MAX_ROUND_TRIP) } else { 0 };
    }
}

impl Plugin for Relay {
    param_plumbing!(INFO);

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.io.reserve(max_block, self.ch);
        self.dry = (0..self.ch)
            .map(|_| {
                let mut line = DelayLine::default();
                line.allocate(MAX_ROUND_TRIP);
                line
            })
            .collect();
        for s in [&mut self.send, &mut self.ret, &mut self.mix] {
            s.set_time(10.0, sr);
        }
        self.update();
        self.reset();
        if !self.offline {
            self.live.register();
        }
    }

    fn set_place(&mut self, track: u64, slot: usize) {
        self.live.track.store(track, Ordering::Relaxed);
        self.live.slot.store(slot, Ordering::Relaxed);
    }

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
        self.update();
    }

    fn reset(&mut self) {
        self.dry.iter_mut().for_each(DelayLine::clear);
        for s in [&mut self.send, &mut self.ret, &mut self.mix] {
            s.snap();
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let Route { send, ret, wiring } = self.io.route;
        if self.offline || ch == 0 {
            return;
        }
        let from = self.io.at;
        self.io.at = from.saturating_add(frames);
        if send.is_none() && ret.is_none() {
            return;
        }
        let mut ended = false;
        let mut peaks = Peaks::default();
        for n in 0..frames {
            let at = from + n;
            let (gs, gr, wet) = (self.send.next(), self.ret.next(), self.mix.next());
            let back = |returns: &[Vec<f32>], c: usize| returns.get(c).and_then(|r| r.get(at)).copied().filter(|x| x.is_finite()).unwrap_or(0.0);
            if let Some(run) = &mut self.io.ping {
                let x = run.ping.sent(run.at);
                self.io.sends.iter_mut().filter_map(|c| c.get_mut(at)).for_each(|s| *s = x);
                let width = self.io.route.return_width(ch);
                let heard = (0..width).map(|c| back(&self.io.returns, c)).sum::<f32>() / width as f32;
                run.ping.hear(run.at, heard);
                run.at += 1;
                run.ping.done.store(run.at, Ordering::Relaxed);
                ended |= run.at >= run.ping.heard.len();
                for (c, line) in io.iter_mut().zip(&mut self.dry).take(ch) {
                    if let Some(x) = c.get_mut(n) {
                        line.push(*x);
                        *x = 0.0;
                    }
                }
                continue;
            }
            // To the unit.
            if wiring == Wiring::Track {
                for (s, c) in self.io.sends.iter_mut().zip(io.iter()).take(ch) {
                    if let (Some(s), Some(x)) = (s.get_mut(at), c.get(n)) {
                        *s = x * gs;
                    }
                }
                for (c, s) in self.io.sends.iter().take(ch.min(2)).enumerate() {
                    raise(peaks.send.get_mut(c), s.get(at).copied().unwrap_or(0.0));
                }
            } else if let Some(s) = self.io.sends.first_mut().and_then(|s| s.get_mut(at)) {
                *s = io.iter().take(ch).filter_map(|c| c.get(n)).sum::<f32>() / ch as f32 * gs;
                peaks.send = [peaks.send[0].max(s.abs()); 2];
            }
            // And back, beside the track as it was a round trip ago.
            for (c, (buf, line)) in io.iter_mut().zip(&mut self.dry).take(ch).enumerate() {
                let Some(x) = buf.get_mut(n) else { continue };
                line.push(*x);
                let dry = if self.latency == 0 { *x } else { line.tap(self.latency + 1) };
                let returned = match wiring {
                    Wiring::Track => back(&self.io.returns, c),
                    Wiring::Mono => back(&self.io.returns, 0),
                    Wiring::MonoToStereo if ch == 1 => 0.5 * (back(&self.io.returns, 0) + back(&self.io.returns, 1)),
                    Wiring::MonoToStereo => back(&self.io.returns, c % 2),
                };
                *x = if ret.is_some() { dry * (1.0 - wet) + returned * gr * wet } else { dry };
                peaks.input = peaks.input.max(returned.abs());
                raise(peaks.ret.get_mut(c), returned * gr);
                raise(peaks.out.get_mut(c), *x);
            }
        }
        self.live.put(&peaks);
        if ended && let Some(run) = self.io.ping.take() {
            // Whoever asked for it waits for this and lets go of it after, so it isn't freed here.
            run.ping.finished.store(true, Ordering::Release);
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn latency_params(&self) -> &'static [&'static str] {
        &["send_to", "return_from", "latency"]
    }

    fn hardware(&mut self) -> Option<&mut HardwareIo> {
        Some(&mut self.io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The device and the unit: what is sent on output 3 (and 4) comes back `late` frames later on input 5 (and 6), at
    /// `gain`.
    struct Loop {
        late: usize,
        gain: f32,
        cable: Vec<std::collections::VecDeque<f32>>,
    }

    impl Loop {
        fn new(late: usize, gain: f32) -> Loop {
            Loop { late, gain, cable: vec![std::iter::repeat_n(0.0, late).collect(); 2] }
        }

        fn run(&mut self, r: &mut Relay, io: &mut [Vec<f32>], frames: usize) {
            assert!(self.late >= frames);
            let mut input = vec![vec![0.0; frames]; 8];
            for (cable, i) in self.cable.iter_mut().zip(input.iter_mut().skip(4)) {
                i.iter_mut().for_each(|x| *x = cable.pop_front().unwrap() * self.gain);
            }
            r.hardware().unwrap().begin(&input, frames);
            // In two calls, as where automation moves.
            let (mut a, mut b): (Vec<_>, Vec<_>) = io.iter().map(|c| (c[..frames / 3].to_vec(), c[frames / 3..frames].to_vec())).unzip();
            r.process(&mut a, frames / 3);
            r.process(&mut b, frames - frames / 3);
            for (c, (a, b)) in io.iter_mut().zip(a.iter().zip(&b)) {
                c[..frames].copy_from_slice(&[&a[..], &b[..]].concat());
            }
            let mut out = vec![vec![0.0; frames]; 8];
            r.hardware().unwrap().add_sends(&mut out);
            r.hardware().unwrap().add_sends(&mut out);
            for (cable, o) in self.cable.iter_mut().zip(&out[2..]) {
                cable.extend(o);
            }
        }
    }

    fn relay(ch: usize) -> Relay {
        let mut r = Relay::new();
        r.prepare(48_000.0, 256, ch);
        r.set_param("send_to", 3.0);
        r.set_param("return_from", 5.0);
        r
    }

    #[test]
    fn the_track_goes_out_and_comes_back_a_round_trip_later() {
        for mix in [100.0, 0.0, 50.0] {
            let mut r = relay(2);
            r.set_param("latency", 700.0);
            r.set_param("mix", mix);
            r.reset();
            let mut hw = Loop::new(700, 1.0);
            let sound = |c: usize, i: usize| ((i * (c + 3)) as f32 * 0.01).sin();
            let mut got = vec![Vec::new(); 2];
            for block in 0..12 {
                let mut io: Vec<Vec<f32>> = (0..2).map(|c| (0..256).map(|i| sound(c, block * 256 + i)).collect()).collect();
                hw.run(&mut r, &mut io, 256);
                got.iter_mut().zip(io).for_each(|(g, x)| g.extend(x));
            }
            assert_eq!(r.latency(), 700);
            for (c, g) in got.iter().enumerate() {
                for (i, x) in g.iter().enumerate().skip(700) {
                    assert!((x - sound(c, i - 700)).abs() < 1e-5, "mix {mix} channel {c} frame {i}: the unit and the track line up");
                }
            }
        }
    }

    #[test]
    fn its_window_sees_what_goes_out_what_comes_back_and_what_goes_on() {
        let mut r = relay(2);
        r.set_place(7, 3);
        for (id, v) in [("latency", 256.0), ("send_gain", -6.0), ("return_gain", 6.0), ("mix", 50.0)] {
            r.set_param(id, v);
        }
        r.reset();
        let seen = live(7, 3).expect("it plays");
        let mut hw = Loop::new(256, 0.25);
        for _ in 0..4 {
            let mut io = vec![vec![0.5; 256], vec![-0.25; 256]];
            hw.run(&mut r, &mut io, 256);
        }
        let _ = seen.take();
        let mut io = vec![vec![0.5; 256], vec![-0.25; 256]];
        hw.run(&mut r, &mut io, 256);
        let p = seen.take();
        let near = |a: f32, b: f32| assert!((a - b).abs() < 2e-3, "{a} {b}: {p:?}");
        near(p.send[0], 0.5 * db_to_gain(-6.0));
        near(p.send[1], 0.25 * db_to_gain(-6.0));
        near(p.input, 0.125 * db_to_gain(-6.0));
        near(p.ret[0], 0.125);
        near(p.out[0], 0.5 * 0.5 + 0.5 * 0.125);
        assert_eq!(seen.take(), Peaks::default(), "each look starts afresh");
        assert!(live(7, 2).is_none());
    }

    #[test]
    fn a_ping_finds_the_round_trip_the_phase_and_the_level() {
        for (late, gain) in [(256, 1.0), (1777, -0.25), (30_000, 0.05)] {
            let mut r = relay(1);
            let ping = Ping::new(48_000.0);
            r.hardware().unwrap().start(Arc::clone(&ping));
            let mut hw = Loop::new(late, gain);
            while !ping.finished() {
                let mut io = vec![vec![0.9; 256]];
                hw.run(&mut r, &mut io, 256);
                if !ping.finished() {
                    assert!(io[0].iter().all(|x| *x == 0.0), "the track is silent meanwhile");
                }
            }
            let found = ping.result().unwrap();
            assert_eq!((found.samples, found.inverted), (late, gain < 0.0));
            assert!((found.gain_db - gain_to_db(gain.abs())).abs() < 0.2, "{found:?}");
        }
    }

    #[test]
    fn a_ping_that_does_not_come_back_is_not_found() {
        let ping = Ping::new(48_000.0);
        assert_eq!(ping.result(), None);
        for i in 0..ping.heard.len() {
            ping.hear(i, ((i * i) as f32 * 0.37).sin() * 0.01);
        }
        assert_eq!(ping.result(), None, "hum and noise are no burst");
    }

    #[test]
    fn without_a_route_or_offline_the_track_passes_unchanged() {
        let mut r = Relay::new();
        r.prepare(48_000.0, 64, 2);
        r.set_param("latency", 500.0);
        assert_eq!(r.latency(), 0);
        let mut off = relay(2);
        off.set_offline(true);
        off.set_param("latency", 500.0);
        assert_eq!(off.latency(), 0);
        for r in [&mut r, &mut off] {
            let mut io = vec![vec![0.5; 64]; 2];
            r.hardware().unwrap().begin(&[], 64);
            r.process(&mut io, 64);
            assert!(io.iter().flatten().all(|x| *x == 0.5));
        }
    }

    #[test]
    fn a_mono_unit_takes_one_output_and_can_come_back_in_stereo() {
        let at = |wiring: f32| Route::of(|id| Some(if id == "wiring" { wiring } else { 3.0 }));
        assert_eq!(at(0.0).needs(2), (4, 4));
        assert_eq!(at(1.0).needs(2), (3, 3));
        assert_eq!(at(2.0).needs(1), (3, 4));
        let mut r = relay(2);
        r.set_param("wiring", 2.0);
        r.reset();
        let mut io = vec![vec![1.0; 8], vec![0.0; 8]];
        let input: Vec<Vec<f32>> = (0..6).map(|c| vec![c as f32; 8]).collect();
        r.hardware().unwrap().begin(&input, 8);
        r.process(&mut io, 8);
        assert_eq!((io[0][4], io[1][4]), (4.0, 5.0));
        let mut out = vec![vec![0.0; 8]; 4];
        r.hardware().unwrap().add_sends(&mut out);
        assert_eq!((out[2][3], out[3][3]), (0.5, 0.0));
    }
}
