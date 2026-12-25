//! Key inputs (sidechain): an insert whose detector listens to a bus instead of its own track.

use super::pan::itu_stereo_fold;
use super::send_automation::SignalAge;
use super::strip::{Block, DelayLine, Strip, apply_params};
use super::{BusId, ChannelFormat, MAX_CHANNELS, Route, Session, Track, TrackId, TrackKind, reads_bus};
use soundcraft_model::{Bus, Insert, SendSlot};
use std::collections::HashMap;

/// Whether an insert of the track takes its key from a bus (a plugin with a key input, and not on
/// a master fader).
pub(crate) fn keyed(t: &Track) -> bool {
    key_reads(t).next().is_some()
}

/// Whether the strip reads busses while it processes: auxes and folders (their input) and keyed
/// tracks. They run after the strips that fill those busses.
pub(crate) fn reads_busses(t: &Track) -> bool {
    reads_bus(t) || keyed(t)
}

/// The busses a strip reads: an aux's input and its inserts' key inputs.
pub(crate) fn bus_reads(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    let input = match &t.mixer.input {
        Route::Bus(b) if reads_bus(t) => Some(*b),
        _ => None,
    };
    input.into_iter().chain(key_reads(t))
}

/// The busses a strip's inserts read as key inputs.
pub(crate) fn key_reads(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    let has_keys = !matches!(t.kind, TrackKind::Master | TrackKind::Vca);
    t.mixer.inserts.iter().flatten().filter(move |_| has_keys).filter_map(key_of)
}

/// The bus an insert's key input listens to. Whether a hosted plugin has a key input is not asked
/// here, on the audio thread: one that has none (or is missing) hears nothing of it, though its bus
/// is still timed as a key.
pub(crate) fn key_of(ins: &soundcraft_model::Insert) -> Option<BusId> {
    ins.key.filter(|_| super::is_third_party(&ins.plugin) || soundcraft_dsp::takes_key(&ins.plugin))
}

/// Whether a plugin, built in or hosted, has a key input. Creates a hosted plugin once to find out,
/// so it is for the main thread.
pub fn takes_key(id: &str) -> bool {
    soundcraft_dsp::takes_key(id) || soundcraft_clap_host::takes_key(id) || soundcraft_vst3_host::takes_key(id)
}

/// The bus an insert of `t` listens to in the mix. A master fader's inserts have none: nothing plays after it to
/// listen for.
pub(crate) fn key_bus<'a>(s: &'a Session, t: &Track, ins: &Insert) -> Option<&'a Bus> {
    key_of(ins).filter(|_| t.kind != TrackKind::Master).and_then(|b| s.bus(b))
}

/// The busses a strip writes: its output and its sends.
pub(crate) fn bus_writes(t: &Track) -> impl Iterator<Item = BusId> + '_ {
    std::iter::once(&t.mixer.output)
        .chain(t.mixer.sends.iter().flatten().map(|send| &send.target))
        .filter_map(|route| if let Route::Bus(bus) = route { Some(*bus) } else { None })
}

/// Every bus that leads to a key input, straight or through auxes and keyed
/// tracks. The mix times those by what feeds them ([`super::strip::BusBuf::arrival`]), not by the
/// slowest track: a keyed track waits for its key, so the slowest track may well be a keyed one.
/// Written into `up`, which allocates nothing when it has room for every bus of the session.
pub(crate) fn upstream_busses(s: &Session, up: &mut Vec<BusId>) {
    busses_upstream_of(s, |_| true, up);
}

/// Every bus that leads to a key input of the `keyed` tracks.
fn busses_upstream_of(s: &Session, keyed: impl Fn(&Track) -> bool, up: &mut Vec<BusId>) {
    up.clear();
    let add = |up: &mut Vec<BusId>, b: BusId| {
        if !up.contains(&b) && s.bus(b).is_some() {
            up.push(b);
        }
    };
    s.tracks.iter().filter(|t| keyed(t)).flat_map(key_reads).for_each(|b| add(up, b));
    let mut next = 0;
    while let Some(&b) = up.get(next) {
        s.tracks.iter().filter(|t| bus_writes(t).any(|w| w == b)).flat_map(bus_reads).for_each(|r| add(up, r));
        next += 1;
    }
}

/// The key input of one insert while it plays: the bus it listens to, and the delays that bring
/// the key and the track's own signal to the plugin at the same time.
pub(crate) struct KeyInput {
    pub(crate) bus: BusId,
    format: ChannelFormat,
    /// Whether the insert's plugin is a hosted one.
    hosted: bool,
    buf: Vec<Vec<f32>>,
    /// The left and right gains of the bus's channels, for a surround key folded down to stereo.
    fold: Vec<(f32, f32)>,
    /// Holds the key back while the track's own signal is the later one.
    key: DelayLine,
    /// Holds the track's own signal back while the key is the later one.
    own: DelayLine,
}

impl KeyInput {
    /// A key input listening to `bus`, for an insert with `channels`. A `hosted` plugin's key port is mono or stereo,
    /// so it gets a surround bus folded down. Allocates.
    pub(crate) fn new(bus: &Bus, max_block: usize, channels: usize, hosted: bool) -> Self {
        let speakers = bus.format.speakers();
        let fold: Vec<_> = if hosted && speakers.len() > 2 { speakers.iter().map(|&s| itu_stereo_fold(s)).collect() } else { Vec::new() };
        let n = if fold.is_empty() { bus.format.channels().clamp(1, MAX_CHANNELS) } else { 2 };
        let mut k = KeyInput {
            bus: bus.id,
            format: bus.format,
            hosted,
            buf: vec![vec![0.0; max_block]; n],
            fold,
            key: DelayLine::default(),
            own: DelayLine::default(),
        };
        k.key.reserve(n);
        k.own.reserve(channels);
        k
    }

    /// Whether it can listen to `bus` for an insert with `channels`.
    pub(crate) fn fits(&self, bus: &Bus, max_block: usize, channels: usize, hosted: bool) -> bool {
        (self.bus, self.format, self.hosted) == (bus.id, bus.format, hosted)
            && self.buf.iter().all(|c| c.len() == max_block)
            && self.own.bufs.len() == channels
    }

    /// Takes in the block of the key bus and holds back whichever of it and `io` is early.
    pub(crate) fn line_up(&mut self, bus: &[Vec<f32>], io: &mut [Vec<f32>], frames: usize) -> &[Vec<f32>] {
        for (c, d) in self.buf.iter_mut().enumerate() {
            let Some(d) = d.get_mut(..frames) else { continue };
            if self.fold.is_empty() {
                if let Some(s) = bus.get(c).and_then(|s| s.get(..frames)) {
                    d.copy_from_slice(s);
                }
                continue;
            }
            d.fill(0.0);
            for (s, &(left, right)) in bus.iter().zip(&self.fold) {
                let gain = if c == 0 { left } else { right };
                d.iter_mut().zip(s).for_each(|(d, s)| *d += gain * s);
            }
        }
        self.key.process(&mut self.buf, frames);
        self.own.process(io, frames);
        &self.buf
    }

    /// Samples the track's own signal is held back.
    pub(crate) fn wait(&self) -> usize {
        self.own.len
    }

    fn set(&mut self, key: usize, own: usize, channels: usize) {
        let n = self.buf.len();
        self.key.set(key, n);
        self.own.set(own, channels);
    }

    /// Forget what the lines hold (no allocation).
    pub(crate) fn clear(&mut self) {
        self.key.clear();
        self.own.clear();
    }
}

/// What a strip that leads to a key input keeps for its sends: their busses run on different clocks.
#[derive(Default)]
pub(crate) struct KeySends {
    /// What each send waits on top of the strip's own delay. Empty for a strip that leads to no key input.
    pub(crate) lines: Vec<DelayLine>,
}

impl KeySends {
    /// For a strip with `channels`: a line for each send, with room where the send is in use. Allocates.
    pub(crate) fn new(sends: &[Option<SendSlot>], channels: usize) -> Self {
        let mut lines: Vec<DelayLine> = Vec::new();
        lines.resize_with(sends.len(), DelayLine::default);
        lines.iter_mut().zip(sends).filter(|(_, x)| x.is_some()).for_each(|(line, _)| line.reserve(channels));
        KeySends { lines }
    }

    /// Whether every send in use has room for `channels`.
    pub(crate) fn fits(&self, sends: &[Option<SendSlot>], channels: usize) -> bool {
        self.lines.len() == sends.len() && self.lines.iter().zip(sends).all(|(line, x)| x.is_none() || line.bufs.len() == channels)
    }

    /// Goes on with what `old` holds, line by line where it has the same room.
    pub(crate) fn take_over(&mut self, old: &mut Self) {
        for (new, old) in self.lines.iter_mut().zip(&mut old.lines) {
            if !old.bufs.is_empty() && old.bufs.len() == new.bufs.len() {
                std::mem::swap(new, old);
            }
        }
    }
}

/// Reads the latency of a strip that has not played its block yet, and sets the delays of its key
/// inputs. `start` is when its input arrives (0 for a track that plays its own clips) and
/// `arrival` when a key bus does; the latency is counted from `start` and includes what the strip
/// waits for its keys. `age` is how late the sound at its input is: each insert's automation is read
/// at the time of the sound that reaches it, after the wait for its key. Without `arrival` nothing is
/// lined up (delay compensation is off).
pub(crate) fn note_latency(t: &Track, strip: &mut Strip, blk: Block, age: SignalAge, start: usize, arrival: Option<&dyn Fn(BusId) -> usize>) {
    let channels = strip.buf.len();
    let own = strip.instrument.as_ref().filter(|i| !i.failed).map_or(0, |i| i.plugin.latency());
    let mut now = start.saturating_add(own);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed {
            continue;
        }
        if let Some(k) = &mut slot.key {
            let at = arrival.map_or(now, |arrival| arrival(k.bus));
            k.set(now.saturating_sub(at), at.saturating_sub(now), channels);
            now = now.max(at);
        }
        apply_params(slot, ins, t, i, blk.clock(age.delayed(now.saturating_sub(start))).at(0));
        now = now.saturating_add(slot.plugin.latency());
    }
    strip.latency = now.saturating_sub(start).min(super::strip::MAX_LATENCY);
}

/// True when keying an insert on `track` from `bus` would make a feedback loop: `bus` already
/// carries the track's own signal, directly or through auxes and other keyed tracks.
pub fn key_feeds_back(s: &Session, track: TrackId, bus: BusId) -> bool {
    let Some(t) = s.track(track) else { return false };
    let mut reached: Vec<BusId> = bus_writes(t).collect();
    let mut next = 0;
    while let Some(&b) = reached.get(next) {
        if b == bus {
            return true;
        }
        for w in s.tracks.iter().filter(|r| bus_reads(r).any(|x| x == b)).flat_map(bus_writes) {
            if !reached.contains(&w) {
                reached.push(w);
            }
        }
        next += 1;
    }
    false
}

/// The first key input that feeds back, as (keyed track, key bus): a routing change that makes
/// a key bus carry the keyed track's own signal shows up here.
pub fn key_loop(s: &Session) -> Option<(TrackId, BusId)> {
    s.tracks.iter().find_map(|t| key_reads(t).find(|b| key_feeds_back(s, t.id, *b)).map(|b| (t.id, b)))
}

/// Readies what feeds the key inputs of `heard` for a render of those tracks alone: it keeps
/// playing whatever is soloed, but only into private copies of the busses that lead to those keys,
/// which nothing audible reads. A `heard` track that feeds one of the keys does so through a copy
/// of itself. Returns the tracks that play for the keys; every other track is the caller's to
/// silence. Without this a keyed gate would render silence.
pub fn keep_key_feeders(s: &mut Session, heard: &[TrackId]) -> Vec<TrackId> {
    let mut busses = Vec::new();
    busses_upstream_of(s, |t| heard.contains(&t.id), &mut busses);
    let mut private: HashMap<BusId, BusId> = HashMap::new();
    for b in busses {
        let Some(mut copy) = s.bus(b).cloned() else { continue };
        copy.id = BusId(s.alloc());
        private.insert(b, copy.id);
        s.busses.push(copy);
    }
    let feeds = |t: &Track| !matches!(t.kind, TrackKind::Master | TrackKind::Vca) && bus_writes(t).any(|b| private.contains_key(&b));
    let mut copies: Vec<Track> = s.tracks.iter().filter(|t| heard.contains(&t.id) && feeds(t)).cloned().collect();
    for t in &mut copies {
        t.id = TrackId(s.alloc());
    }
    let mut feeders: Vec<TrackId> = s.tracks.iter().filter(|t| !heard.contains(&t.id) && feeds(t)).map(|t| t.id).collect();
    feeders.extend(copies.iter().map(|t| t.id));
    s.tracks.extend(copies);
    for t in s.tracks.iter_mut().filter(|t| heard.contains(&t.id) || feeders.contains(&t.id)) {
        for key in t.mixer.inserts.iter_mut().flatten().filter_map(|i| i.key.as_mut()) {
            *key = private.get(key).copied().unwrap_or(*key);
        }
    }
    let moved = |r: &Route| if let Route::Bus(b) = r { private.get(b).map(|b| Route::Bus(*b)) } else { None };
    for t in s.tracks.iter_mut().filter(|t| feeders.contains(&t.id)) {
        t.mixer.solo = false;
        t.mixer.solo_safe = true;
        if let Some(input) = moved(&t.mixer.input) {
            t.mixer.input = input;
        }
        t.mixer.output = moved(&t.mixer.output).unwrap_or(Route::None);
        for slot in &mut t.mixer.sends {
            *slot = slot.take().and_then(|x| Some(SendSlot { target: moved(&x.target)?, ..x }));
        }
    }
    feeders
}
