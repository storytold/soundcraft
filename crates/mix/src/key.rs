//! Sidechain: what an insert listens to besides its own track, such as the kick that makes a compressor on the bass
//! duck. A source is another track or a bus.
//!
//! The strips of audio, instrument and MIDI tracks are rendered before any bus is mixed, so a key is made straight from
//! the strips that feed it: those are rendered in an earlier wave ([`waves`]). Auxes, folders and master faders come
//! after the busses and read them.
//!
//! Every key is brought to the time of the sound its insert gets: what is early is delayed, and when the source itself
//! comes late (a plugin with latency on it), the listening strip waits, which counts as latency of its own.

use super::strip::{BusBuf, DelayLine, Strip, strip_format};
use super::{MAX_CHANNELS, PanLaw, PanSpec, apply_matrix, build_matrix, is_aux, is_live, send_automation, with_level};
use crate::send_automation::SignalAge;
use soundcraft_model::{AutoParam, BusId, ChannelFormat, Insert, Route, Session, Track, TrackId, TrackKind};
use std::collections::HashMap;

/// Channels of a key: every source is folded to stereo.
const KEY_CHANNELS: usize = 2;

/// Where the source is kept, among the insert's parameters: a copied or moved insert takes it along, and it is part of
/// Undo and the session file. No plugin has a parameter of such a name (hosted ones are numbers).
const TRACK_KEY: &str = "sidechain.track";
const BUS_KEY: &str = "sidechain.bus";

/// Ids are stored as `f32`, which holds whole numbers up to here.
const MAX_ID: u64 = 1 << 24;

/// The most strips in a row that listen to one another. Strips in a circle all end up in the last wave, where none of
/// them hears the others.
const MAX_WAVES: u8 = 16;

/// What an insert's sidechain listens to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeySource {
    /// A track after its inserts, before its fader, mute and solo: a muted track still triggers. For an audio, MIDI or
    /// instrument track listening to an aux or a folder, what plays into that one.
    Track(TrackId),
    Bus(BusId),
}

/// The sidechain source of an insert.
pub fn key_source(ins: &Insert) -> Option<KeySource> {
    let id = |key: &str| ins.params.get(key).filter(|v| v.is_finite() && **v >= 0.0).map(|v| *v as u64);
    id(TRACK_KEY).map(|t| KeySource::Track(TrackId(t))).or_else(|| id(BUS_KEY).map(|b| KeySource::Bus(BusId(b))))
}

/// Whether `name` is where [`key_source`] is kept rather than a parameter of the plugin.
pub fn is_key_param(name: &str) -> bool {
    name == TRACK_KEY || name == BUS_KEY
}

/// Sets the sidechain source of an insert. False, and nothing changed, for an id too large to store.
pub fn set_key_source(ins: &mut Insert, source: Option<KeySource>) -> bool {
    let (name, id) = match source {
        Some(KeySource::Track(t)) => (TRACK_KEY, t.0),
        Some(KeySource::Bus(b)) => (BUS_KEY, b.0),
        None => ("", 0),
    };
    if id > MAX_ID {
        return false;
    }
    ins.params.retain(|k, _| !is_key_param(k));
    if source.is_some() {
        ins.params.insert(name.to_owned(), id as f32);
    }
    true
}

/// Whether a plugin has a sidechain input: the built-in compressor and gate, and the hosted plugins with one.
pub fn takes_key(plugin: &str) -> bool {
    matches!(plugin, "compressor" | "expander_gate")
        || soundcraft_vst3_host::has_key_input(plugin)
        || soundcraft_clap_host::has_key_input(plugin)
        || soundcraft_au_host::has_key_input(plugin)
}

/// Whether `t` may listen to `source`: not to itself, nor to a track that passes no sound of its own.
pub fn can_listen(s: &Session, t: &Track, source: KeySource) -> bool {
    match source {
        KeySource::Track(id) => id != t.id && s.track(id).is_some_and(|o| !matches!(o.kind, TrackKind::Master | TrackKind::Vca)),
        KeySource::Bus(id) => s.bus(id).is_some(),
    }
}

/// The sidechain source `ins` on `t` listens to, if it is one it can hear.
pub(crate) fn heard_source(s: &Session, t: &Track, ins: &Insert) -> Option<KeySource> {
    key_source(ins).filter(|k| can_listen(s, t, *k))
}

/// The key of one insert.
pub(crate) struct KeyIn {
    source: KeySource,
    /// The busses whose feeders make the key, for a strip rendered before the busses are mixed.
    busses: Vec<BusId>,
    feeds: Vec<Feed>,
    /// This block of the key.
    pub(crate) buf: Vec<Vec<f32>>,
    /// How late the key is, as [`SignalAge`] counts.
    age: u64,
    /// Bring the key and the insert's sound together (Delay Compensation is on).
    align: bool,
    /// The strip may wait for a late key.
    may_wait: bool,
    delay: DelayLine,
    wait: DelayLine,
    scratch: Vec<Vec<f32>>,
    level: Vec<Vec<f32>>,
}

/// A track that plays into the key, brought to the time of the latest of them.
struct Feed {
    track: TrackId,
    line: DelayLine,
}

impl KeyIn {
    fn new(source: KeySource, max_block: usize) -> KeyIn {
        let room = |ch: usize| vec![vec![0.0; max_block]; ch];
        let (mut delay, wait) = (DelayLine::default(), DelayLine::default());
        delay.reserve(KEY_CHANNELS);
        KeyIn {
            source,
            busses: Vec::new(),
            feeds: Vec::new(),
            buf: room(KEY_CHANNELS),
            age: 0,
            align: true,
            may_wait: false,
            delay,
            wait,
            scratch: room(KEY_CHANNELS),
            level: room(MAX_CHANNELS),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.delay.clear();
        self.wait.clear();
        self.feeds.iter_mut().for_each(|f| f.line.clear());
    }

    /// Brings the key and the sound in `io`, which is `age` late, together. Returns by how much `io` was delayed.
    pub(crate) fn meet(&mut self, io: &mut [Vec<f32>], age: SignalAge, frames: usize) -> usize {
        let SignalAge::Known(here) = age else { return 0 };
        if !self.align {
            return 0;
        }
        let gap = |a: u64, b: u64| usize::try_from(a.saturating_sub(b)).unwrap_or(0);
        let wait = if self.may_wait { gap(self.age, here) } else { 0 };
        self.wait.set(wait, io.len());
        self.wait.process(io, frames);
        self.delay.set(gap(here, self.age), KEY_CHANNELS);
        self.delay.process(&mut self.buf, frames);
        wait
    }

    fn begin(&mut self, s: &Session, frames: usize) {
        self.age = 0;
        self.align = s.edit.delay_compensation;
        zero(&mut self.buf, frames);
    }
}

fn zero(buf: &mut [Vec<f32>], frames: usize) {
    buf.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.0));
}

fn known(age: SignalAge) -> Option<u64> {
    if let SignalAge::Known(n) = age { Some(n) } else { None }
}

/// `src` in stereo, added to `dst`. A mono source plays at its own level on both sides.
fn fold(src: &[Vec<f32>], fmt: ChannelFormat, frames: usize, dst: &mut [Vec<f32>]) {
    let m = if src.len() == 1 {
        let mut m = [[0.0; MAX_CHANNELS]; MAX_CHANNELS];
        (m[0][0], m[0][1]) = (1.0, 1.0);
        m
    } else {
        build_matrix(fmt, src.len(), ChannelFormat::Stereo, KEY_CHANNELS, &PanSpec { stereo: [-1.0, 1.0], surround: None }, PanLaw::Minus3)
    };
    apply_matrix(src, frames, dst, &m, 1.0);
}

/// The busses an early strip hears for `source`: the bus, and those of the folders that play into it.
fn heard_busses(s: &Session, source: KeySource) -> Vec<BusId> {
    let mut out: Vec<BusId> = match source {
        KeySource::Bus(b) => vec![b],
        KeySource::Track(t) => match s.track(t).filter(|t| is_aux(t)).map(|t| &t.mixer.input) {
            Some(Route::Bus(b)) => vec![*b],
            _ => Vec::new(),
        },
    };
    let mut next = 0;
    while let Some(&bus) = out.get(next) {
        next += 1;
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Folder && !t.inactive && t.mixer.output == Route::Bus(bus)) {
            if let Route::Bus(inner) = &t.mixer.input
                && !out.contains(inner)
            {
                out.push(*inner);
            }
        }
    }
    out
}

/// The early strips that make the key `source` for track `listener`.
fn feeders<'a>(s: &'a Session, listener: TrackId, source: KeySource, busses: &'a [BusId]) -> impl Iterator<Item = &'a Track> {
    let on = |r: &Route| matches!(r, Route::Bus(b) if busses.contains(b));
    s.tracks.iter().filter(move |t| {
        let named = source == KeySource::Track(t.id) || on(&t.mixer.output) || t.mixer.sends.iter().flatten().any(|x| on(&x.target));
        named && t.id != listener && is_live(t) && !is_aux(t)
    })
}

/// The wave each track's strip is rendered in, by its place in the session: after everything its sidechains listen to.
/// Empty when no insert has a sidechain.
pub(crate) fn waves(s: &Session) -> Vec<u8> {
    let sources = |t: &Track| t.mixer.inserts.iter().flatten().filter_map(key_source).collect::<Vec<_>>();
    let mut needs: Vec<(usize, Vec<usize>)> = Vec::new();
    for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| is_live(t) && !is_aux(t)) {
        let mut on = Vec::new();
        for source in sources(t) {
            let busses = heard_busses(s, source);
            on.extend(feeders(s, t.id, source, &busses).filter_map(|f| s.tracks.iter().position(|x| x.id == f.id)));
        }
        if !on.is_empty() {
            needs.push((i, on));
        }
    }
    if needs.is_empty() {
        return Vec::new();
    }
    let mut waves = vec![0u8; s.tracks.len()];
    for _ in 0..=MAX_WAVES {
        let mut moved = false;
        for (i, on) in &needs {
            let after = on.iter().filter_map(|f| waves.get(*f)).max().copied().unwrap_or(0).saturating_add(1).min(MAX_WAVES);
            if let Some(w) = waves.get_mut(*i).filter(|w| **w < after) {
                *w = after;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    waves
}

/// Gives each strip the keys its track's inserts ask for. For when the session's structure changed: it allocates.
pub(crate) fn sync(s: &Session, strips: &mut HashMap<TrackId, Strip>, max_block: usize) {
    for t in &s.tracks {
        let tapped = s.tracks.iter().flat_map(|o| o.mixer.inserts.iter().flatten()).any(|i| key_source(i) == Some(KeySource::Track(t.id)));
        let Some(strip) = strips.get_mut(&t.id) else { continue };
        strip.tapped = tapped;
        strip.keys.resize_with(t.mixer.inserts.len(), || None);
        let early = !is_aux(t) && t.kind != TrackKind::Master;
        for (key, ins) in strip.keys.iter_mut().zip(&t.mixer.inserts) {
            let Some(source) = ins.as_ref().and_then(|i| heard_source(s, t, i)) else {
                *key = None;
                continue;
            };
            if key.as_ref().is_none_or(|k| k.source != source) {
                *key = Some(Box::new(KeyIn::new(source, max_block)));
            }
            let Some(k) = key else { continue };
            k.may_wait = early;
            if early {
                k.wait.reserve(strip.buf.len());
                k.busses = heard_busses(s, source);
                let old = std::mem::take(&mut k.feeds);
                let mut old: HashMap<TrackId, Feed> = old.into_iter().map(|f| (f.track, f)).collect();
                let fresh = |track: TrackId| {
                    let mut line = DelayLine::default();
                    line.reserve(KEY_CHANNELS);
                    Feed { track, line }
                };
                k.feeds = feeders(s, t.id, source, &k.busses).map(|f| old.remove(&f.id).unwrap_or_else(|| fresh(f.id))).collect();
            }
        }
    }
}

/// Makes the keys of an early strip from the strips rendered in the waves before it.
pub(crate) fn feed_early(s: &Session, strip: &mut Strip, done: &[(usize, Strip)], law: PanLaw, frames: usize, clock: impl Fn(SignalAge) -> Clock) {
    let find = |id: TrackId| done.iter().find_map(|(i, st)| s.tracks.get(*i).filter(|t| t.id == id).map(|t| (t, st)));
    for key in strip.keys.iter_mut().flatten() {
        key.begin(s, frames);
        let KeyIn { source, busses, feeds, buf, age, align, scratch, level, .. } = &mut **key;
        *age = feeds.iter().filter_map(|f| known(find(f.track)?.1.send_pre_age)).max().unwrap_or(0);
        for feed in feeds.iter_mut() {
            let Some((t, st)) = find(feed.track) else { continue };
            zero(scratch, frames);
            if *source == KeySource::Track(t.id) {
                fold(&st.pre, strip_format(t, st.pre.len()), frames, scratch);
            } else {
                add_routed(t, st, busses, law, frames, &clock, scratch, level);
            }
            let late = if *align { age.saturating_sub(known(st.send_pre_age).unwrap_or(0)) } else { 0 };
            feed.line.set(usize::try_from(late).unwrap_or(0), KEY_CHANNELS);
            feed.line.process(scratch, frames);
            for (d, x) in buf.iter_mut().zip(scratch.iter()) {
                d.iter_mut().zip(x).take(frames).for_each(|(d, x)| *d += x);
            }
        }
    }
}

pub(crate) type Clock = send_automation::Clock;

/// What `t` plays into `busses`, by its output and its sends, in stereo.
#[allow(clippy::too_many_arguments)]
fn add_routed(
    t: &Track,
    st: &Strip,
    busses: &[BusId],
    law: PanLaw,
    frames: usize,
    clock: &impl Fn(SignalAge) -> Clock,
    dst: &mut [Vec<f32>],
    level: &mut [Vec<f32>],
) {
    let on = |r: &Route| matches!(r, Route::Bus(b) if busses.contains(b));
    let fmt = strip_format(t, st.buf.len());
    let matrix = |n: usize, stereo: [f32; 2]| build_matrix(fmt, n, ChannelFormat::Stereo, KEY_CHANNELS, &PanSpec { stereo, surround: None }, law);
    if on(&t.mixer.output) {
        // (a muted strip's sound is silent here already)
        let at = clock(st.send_post_age).at(0);
        apply_matrix(&st.buf, frames, dst, &matrix(st.buf.len(), super::pan_pair(t, st.buf.len(), at)), 1.0);
    }
    for (i, snd) in t.mixer.sends.iter().enumerate() {
        let Some(snd) = snd.as_ref().filter(|x| on(&x.target) && (x.pre_fader || !st.muted)) else { continue };
        let (tap, age) = if snd.pre_fader { (&st.pre, st.send_pre_age) } else { (&st.buf, st.send_post_age) };
        let clock = clock(age);
        let mute = send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0));
        if mute.is_none() && snd.mute {
            continue;
        }
        let (gain, moving) = super::send_gain(t, i, snd.level_db, clock, frames);
        if gain <= 0.0 {
            continue;
        }
        let src = with_level(moving, clock, frames, tap, level);
        let m = matrix(src.len(), if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] });
        match mute {
            Some(mute) => send_automation::apply_gated(src, frames, dst, &m, gain, clock, mute),
            None => apply_matrix(src, frames, dst, &m, gain),
        }
    }
}

/// Makes the keys of an aux, a folder or a master fader: the busses are mixed by then.
pub(crate) fn feed_late(s: &Session, strip: &mut Strip, strips: &HashMap<TrackId, Strip>, busses: &HashMap<BusId, BusBuf>, frames: usize) {
    for key in strip.keys.iter_mut().flatten() {
        key.begin(s, frames);
        match key.source {
            KeySource::Bus(b) => {
                if let Some(bus) = busses.get(&b) {
                    fold(&bus.buf, bus.fmt, frames, &mut key.buf);
                    key.age = known(bus.age).unwrap_or(0);
                }
            }
            KeySource::Track(id) => {
                if let (Some(t), Some(st)) = (s.track(id).filter(|t| is_live(t)), strips.get(&id)) {
                    fold(&st.pre, strip_format(t, st.pre.len()), frames, &mut key.buf);
                    key.age = known(st.send_pre_age).unwrap_or(0);
                }
            }
        }
    }
}

/// Every track that `track` needs to sound as it does because of its sidechains, straight or through one another, with
/// the busses it is heard through (none for a track that is listened to itself).
pub(crate) fn needed_for(s: &Session, track: TrackId) -> HashMap<TrackId, Vec<BusId>> {
    let mut out: HashMap<TrackId, Vec<BusId>> = HashMap::new();
    let mut open = vec![track];
    while let Some(id) = open.pop() {
        let Some(t) = s.track(id) else { continue };
        for source in t.mixer.inserts.iter().flatten().filter_map(key_source) {
            let busses = heard_busses(s, source);
            for f in feeders(s, id, source, &busses).filter(|f| f.id != track) {
                if !out.contains_key(&f.id) {
                    open.push(f.id);
                }
                let through = out.entry(f.id).or_default();
                through.extend(busses.iter().filter(|b| !through.contains(b)).copied().collect::<Vec<_>>());
            }
        }
    }
    out
}

/// For a stem of `track`, made from `s` with `track` soloed in `solo`: the busses its sidechains listen to keep what the
/// other tracks play into them, on busses of their own that nothing else hears.
pub fn keep_keys(s: &Session, solo: &mut Session, track: TrackId) {
    let needed = needed_for(s, track);
    let mut own: HashMap<BusId, BusId> = HashMap::new();
    for bus in needed.values().flatten() {
        if !own.contains_key(bus) {
            let id = BusId(solo.alloc());
            own.insert(*bus, id);
            solo.busses.push(soundcraft_model::Bus { id, name: format!("sidechain {}", id.0), format: ChannelFormat::Stereo });
        }
    }
    if own.is_empty() {
        return;
    }
    let moved = |r: &Route| if let Route::Bus(b) = r { own.get(b).map(|b| Route::Bus(*b)) } else { None };
    for t in solo.tracks.iter_mut() {
        if let (Some(_), Some(was)) = (needed.get(&t.id), s.track(t.id)) {
            t.mixer.solo_safe = true;
            t.mixer.output = moved(&was.mixer.output).unwrap_or(Route::None);
            t.mixer.sends.clone_from(&was.mixer.sends);
            for slot in &mut t.mixer.sends {
                *slot = slot.take().and_then(|x| Some(soundcraft_model::SendSlot { target: moved(&x.target)?, ..x }));
            }
        }
        if t.id == track || needed.contains_key(&t.id) {
            for ins in t.mixer.inserts.iter_mut().flatten() {
                if let Some(KeySource::Bus(b)) = key_source(ins) {
                    set_key_source(ins, own.get(&b).map(|b| KeySource::Bus(*b)));
                }
            }
        }
    }
}

/// Whether `t` listening to `source` would make tracks wait for one another in a circle.
pub fn makes_a_loop(s: &Session, t: &Track, source: KeySource) -> bool {
    let plays_into = |b: BusId| {
        let on = move |r: &Route| *r == Route::Bus(b);
        s.tracks.iter().filter(move |o| is_live(o) && (on(&o.mixer.output) || o.mixer.sends.iter().flatten().any(|x| on(&x.target))))
    };
    let heard = |by: &Track, source: KeySource| -> Vec<TrackId> {
        if !is_aux(by) {
            return feeders(s, by.id, source, &heard_busses(s, source)).map(|f| f.id).collect();
        }
        match source {
            KeySource::Track(id) => vec![id],
            KeySource::Bus(b) => plays_into(b).map(|f| f.id).collect(),
        }
    };
    let mut open = heard(t, source);
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = open.pop() {
        if id == t.id {
            return true;
        }
        let Some(on) = s.track(id).filter(|_| seen.insert(id)) else { continue };
        open.extend(on.mixer.inserts.iter().flatten().filter_map(|i| heard_source(s, on, i)).flat_map(|k| heard(on, k)));
        if let (true, Route::Bus(b)) = (is_aux(on), &on.mixer.input) {
            open.extend(plays_into(*b).map(|f| f.id));
        }
    }
    false
}

/// The auxes whose sound `t` can't hear in `source`: they are mixed after the audio, MIDI and instrument tracks.
pub fn unheard_auxes(s: &Session, t: &Track, source: KeySource) -> Vec<TrackId> {
    if is_aux(t) || t.kind == TrackKind::Master {
        return Vec::new();
    }
    let busses = heard_busses(s, source);
    let on = |r: &Route| matches!(r, Route::Bus(b) if busses.contains(b));
    let late = |o: &&Track| o.kind == TrackKind::Aux && is_live(o) && (on(&o.mixer.output) || o.mixer.sends.iter().flatten().any(|x| on(&x.target)));
    s.tracks.iter().filter(late).map(|o| o.id).collect()
}
