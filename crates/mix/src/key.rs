//! Sidechain: what an insert listens to besides its own track, such as the kick that makes a compressor on the bass
//! duck. A source is another track or a bus.
//!
//! The strips of audio, instrument and MIDI tracks are rendered before any bus is mixed, so a key is made straight from
//! the strips that feed it: those are rendered in an earlier wave ([`waves`]). Auxes, folders and master faders come
//! after the busses and read them, and so does a track that listens to what an aux or a folder makes
//! ([`late_tracks`]): it is rendered among them.
//!
//! A sidechain hears its source whatever is soloed. What the solo silences and only a sidechain needs is rendered as a
//! ghost ([`Plan::ghosts`]): it plays into busses of its own, which only sidechains and other ghosts read.
//!
//! Every key is brought to the time of the sound its insert gets: what is early is delayed, and when the source itself
//! comes late (a plugin with latency on it), the listening strip waits, which counts as latency of its own.

use super::automation::{send_fader, send_ramp};
use super::pan::apply_matrix;
use super::strip::{BusBuf, DelayLine, Strip, strip_format};
use super::{MAX_CHANNELS, PanLaw, PanSpec, build_matrix, is_aux, is_live, send_automation, with_level};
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

/// Whether `name` is kept among an insert's parameters without being one of its plugin's: it belongs to this session, not
/// to a preset.
pub fn is_kept_param(name: &str) -> bool {
    is_key_param(name) || name.starts_with("relay.")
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
    pub(crate) may_wait: bool,
    /// How late the source is, as an index into the engine's targets ([`Plan`]).
    pub(crate) source_level: usize,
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
            source_level: 0,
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

    /// Frames `from..from + n` of this block's key.
    pub(crate) fn step(&mut self, from: usize, n: usize) -> &[Vec<f32>] {
        for (d, x) in self.scratch.iter_mut().zip(&self.buf) {
            if let (Some(d), Some(x)) = (d.get_mut(..n), x.get(from..from.saturating_add(n))) {
                d.copy_from_slice(x);
            }
        }
        &self.scratch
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
fn waves(s: &Session, late: &[bool]) -> Vec<u8> {
    let sources = |t: &Track| t.mixer.inserts.iter().flatten().filter_map(key_source).collect::<Vec<_>>();
    let mut needs: Vec<(usize, Vec<usize>)> = Vec::new();
    let early = |i: usize, t: &Track| is_live(t) && !is_aux(t) && !is_late(late, i);
    for (i, t) in s.tracks.iter().enumerate().filter(|(i, t)| early(*i, t)) {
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
pub(crate) fn sync(s: &Session, strips: &mut HashMap<TrackId, Strip>, plan: &Plan, max_block: usize) {
    for (i, t) in s.tracks.iter().enumerate() {
        let tapped = s.tracks.iter().flat_map(|o| o.mixer.inserts.iter().flatten()).any(|i| key_source(i) == Some(KeySource::Track(t.id)));
        let Some(strip) = strips.get_mut(&t.id) else { continue };
        strip.tapped = tapped;
        strip.keys.resize_with(t.mixer.inserts.len(), || None);
        let own = !is_aux(t) && t.kind != TrackKind::Master;
        let early = own && !is_late(&plan.late, i);
        if plan.any_late() && is_aux(t) && is_live(t) {
            // Room to wait for later ones: auxes don't always have to.
            strip.out_extra.reserve(strip.buf.len());
            strip.outbuf.resize_with(strip.buf.len(), || Vec::with_capacity(max_block));
        }
        for (key, ins) in strip.keys.iter_mut().zip(&t.mixer.inserts) {
            let Some(source) = ins.as_ref().and_then(|i| heard_source(s, t, i)) else {
                *key = None;
                continue;
            };
            if key.as_ref().is_none_or(|k| k.source != source) {
                *key = Some(Box::new(KeyIn::new(source, max_block)));
            }
            let Some(k) = key else { continue };
            k.may_wait = own;
            k.source_level = plan.level_of(s, source);
            if own {
                k.wait.reserve(strip.buf.len());
            }
            if !early {
                k.feeds.clear();
            } else {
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
                add_routed(s, t, st, busses, law, frames, &clock, scratch, level);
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
    s: &Session,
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
        apply_matrix(&st.buf, frames, dst, &matrix(st.buf.len(), super::pan_pair(t, super::pan_guide(s, t), st.buf.len(), at)), 1.0);
    }
    for (i, snd) in t.mixer.sends.iter().enumerate() {
        let Some(snd) = snd.as_ref().filter(|x| on(&x.target) && (x.pre_fader || !st.muted)) else { continue };
        let (tap, age) = if snd.pre_fader { (&st.pre, st.send_pre_age) } else { (&st.buf, st.send_post_age) };
        let clock = clock(age);
        let mute = send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0));
        if mute.is_none() && snd.mute {
            continue;
        }
        // The strip's own send takes the same ramp later in the block.
        let mut before = st.send_faders.get(i).copied().flatten();
        let ramp = send_ramp(&mut before, send_fader(t, i, clock, frames), frames);
        let (gain, moving) = super::send_gain(t, i, snd.level_db, ramp, clock, 0..frames);
        if gain <= 0.0 {
            continue;
        }
        let src = with_level(moving, clock, 0..frames, tap, level);
        let m = matrix(src.len(), if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] });
        match mute {
            Some(mute) => send_automation::apply_gated(src, 0..frames, dst, &m, gain, clock, mute),
            None => apply_matrix(src, frames, dst, &m, gain),
        }
    }
}

/// What the strips rendered after the busses can hear.
pub(crate) struct Heard<'a> {
    pub(crate) strips: &'a HashMap<TrackId, Strip>,
    pub(crate) busses: &'a HashMap<BusId, BusBuf>,
    /// What ghosts play into the busses.
    pub(crate) ghosts: &'a HashMap<BusId, BusBuf>,
    /// How late each level is ([`Plan`]).
    pub(crate) targets: &'a [usize],
}

/// Makes the keys of an aux, a folder, a master fader or a late track: the busses it listens to are mixed by then.
pub(crate) fn feed_late(s: &Session, strip: &mut Strip, heard: &Heard<'_>, frames: usize) {
    for key in strip.keys.iter_mut().flatten() {
        key.begin(s, frames);
        match key.source {
            KeySource::Bus(b) => {
                let mut age = SignalAge::Empty;
                for bus in [heard.busses.get(&b), heard.ghosts.get(&b)].into_iter().flatten().filter(|bus| bus.age != SignalAge::Empty) {
                    fold(&bus.buf, bus.fmt, frames, &mut key.buf);
                    age.include(bus.age);
                }
                key.age = match age {
                    SignalAge::Empty => 0,
                    SignalAge::Known(n) => n,
                    SignalAge::Mixed => heard.targets.get(key.source_level).and_then(|n| u64::try_from(*n).ok()).unwrap_or(0),
                };
            }
            KeySource::Track(id) => {
                if let (Some(t), Some(st)) = (s.track(id).filter(|t| is_live(t)), heard.strips.get(&id)) {
                    fold(&st.pre, strip_format(t, st.pre.len()), frames, &mut key.buf);
                    key.age = known(st.send_pre_age).unwrap_or(0);
                }
            }
        }
    }
}

fn is_late(late: &[bool], i: usize) -> bool {
    late.get(i).copied().unwrap_or(false)
}

/// The tracks that play into bus `b` by their output or a send.
fn plays_into(s: &Session, b: BusId) -> impl Iterator<Item = &Track> {
    let on = move |r: &Route| *r == Route::Bus(b);
    s.tracks.iter().filter(move |o| is_live(o) && (on(&o.mixer.output) || o.mixer.sends.iter().flatten().any(|x| on(&x.target))))
}

/// The tracks that make `source` as it is after the busses are mixed.
fn makers(s: &Session, source: KeySource) -> Vec<TrackId> {
    match source {
        KeySource::Track(id) => vec![id],
        KeySource::Bus(b) => plays_into(s, b).map(|t| t.id).collect(),
    }
}

fn heard_sources<'a>(s: &'a Session, t: &'a Track) -> impl Iterator<Item = KeySource> + 'a {
    t.mixer.inserts.iter().flatten().filter_map(move |i| heard_source(s, t, i))
}

/// Whether what makes `source`, followed all the way back, takes in `t`.
fn depends_on(s: &Session, source: KeySource, t: TrackId) -> bool {
    let mut open = makers(s, source);
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = open.pop() {
        if id == t {
            return true;
        }
        let Some(on) = s.track(id).filter(|_| seen.insert(id)) else { continue };
        open.extend(heard_sources(s, on).flat_map(|k| makers(s, k)));
        if let (true, Route::Bus(b)) = (is_aux(on), &on.mixer.input) {
            open.extend(plays_into(s, *b).map(|f| f.id));
        }
    }
    false
}

/// The audio, MIDI and instrument tracks rendered among the auxes, by their place in the session: what they listen to is
/// made by an aux or a folder. One whose own sound is part of that stays with the others and hears only the tracks in it.
pub(crate) fn late_tracks(s: &Session) -> Vec<bool> {
    let mut late = vec![false; s.tracks.len()];
    let mut listeners: Vec<(usize, Vec<usize>)> = Vec::new();
    for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| is_live(t) && !is_aux(t)) {
        let sources: Vec<KeySource> = heard_sources(s, t).collect();
        if !sources.is_empty() && !sources.iter().any(|k| depends_on(s, *k, t.id)) {
            listeners.push((i, sources.iter().flat_map(|k| makers(s, *k)).filter_map(|id| s.track_index(id)).collect()));
        }
    }
    let mut moved = true;
    while moved {
        moved = false;
        for (i, on) in &listeners {
            let after = on.iter().any(|f| is_late(&late, *f) || s.tracks.get(*f).is_some_and(|t| is_aux(t) && is_live(t)));
            if let Some(l) = late.get_mut(*i).filter(|l| after && !**l) {
                *l = true;
                moved = true;
            }
        }
    }
    // Auxes in a circle have no order that a track could be put into.
    if late.contains(&true) && !super::routing::has_order(s, &late) {
        late.fill(false);
    }
    late
}

/// In which order and how late everything is rendered. Strips of level 0 are rendered first, those of a level after
/// all they hear, and each level is brought to one time, that of the latest strip in it.
#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) waves: Vec<u8>,
    pub(crate) late: Vec<bool>,
    /// The level of each track, by its place in the session, and of the bus it reads.
    pub(crate) level: Vec<usize>,
    pub(crate) input: Vec<usize>,
    /// The level of what is on each bus; 0 for one not in it.
    pub(crate) busses: HashMap<BusId, usize>,
    /// The highest level: that of the main mix.
    pub(crate) main: usize,
    needs: Vec<Need>,
}

/// One track needs another for a sidechain, both by their place in the session.
struct Need {
    /// `usize::MAX` for a master fader, which no solo mutes.
    by: usize,
    on: usize,
    /// `by` listens to it with a sidechain; else it is an aux that reads the bus `on` plays into,
    key: bool,
    /// and by a pre-fader send, which goes on when the solo mutes `on`.
    pre: bool,
}

/// The order the tracks of `s` are rendered in, and the plan for it.
pub(crate) fn order(s: &Session) -> (Vec<usize>, Plan) {
    let mut order = super::processing_order(s);
    let plan = Plan::new(s, &order);
    if !plan.waves.is_empty() {
        let wave = |i: usize| plan.waves.get(i).copied().unwrap_or(0);
        order.sort_by_key(|&i| (s.tracks.get(i).is_some_and(|t| plan.is_second(i, t)), wave(i)));
    }
    (order, plan)
}

impl Plan {
    /// `order`: the tracks as they are rendered ([`super::processing_order`]).
    pub(crate) fn new(s: &Session, order: &[usize]) -> Plan {
        let late = late_tracks(s);
        let waves = waves(s, &late);
        let n = s.tracks.len();
        let mut plan = Plan { waves, late, level: vec![0; n], input: vec![0; n], ..Plan::default() };
        plan.needs = needs(s, &plan.late);
        if plan.any_late() {
            plan.set_levels(s, order);
        } else {
            // All auxes at one level.
            for (t, level) in s.tracks.iter().zip(&mut plan.level).filter(|(t, _)| is_aux(t)) {
                *level = 1;
                if let (true, Route::Bus(b)) = (is_live(t), &t.mixer.output) {
                    plan.busses.insert(*b, 1);
                }
            }
            plan.main = 1;
        }
        plan
    }

    fn set_levels(&mut self, s: &Session, order: &[usize]) {
        let bus = |level: &[usize], b: BusId| plays_into(s, b).filter_map(|f| level.get(s.track_index(f.id)?)).max().copied().unwrap_or(0);
        for &i in order {
            let Some(t) = s.tracks.get(i).filter(|t| is_aux(t) || is_late(&self.late, i)) else { continue };
            let input = if let (true, Route::Bus(b)) = (is_aux(t), &t.mixer.input) { bus(&self.level, *b) } else { 0 };
            let keys = heard_sources(s, t).map(|k| match k {
                KeySource::Bus(b) => bus(&self.level, b),
                KeySource::Track(id) => s.track_index(id).and_then(|i| self.level.get(i)).copied().unwrap_or(0),
            });
            let level = keys.max().unwrap_or(0).max(input).saturating_add(1);
            for (all, one) in [(&mut self.level, level), (&mut self.input, input)] {
                if let Some(x) = all.get_mut(i) {
                    *x = one;
                }
            }
        }
        self.busses = s.busses.iter().map(|b| (b.id, bus(&self.level, b.id))).collect();
        self.main = self.level.iter().max().copied().unwrap_or(0);
    }

    pub(crate) fn any_late(&self) -> bool {
        self.late.contains(&true)
    }

    /// Whether the track at `i` is rendered after the busses of others, as auxes are.
    pub(crate) fn is_second(&self, i: usize, t: &Track) -> bool {
        is_aux(t) || is_late(&self.late, i)
    }

    pub(crate) fn has_keys(&self) -> bool {
        !self.needs.is_empty()
    }

    pub(crate) fn bus_level(&self, b: BusId) -> usize {
        self.busses.get(&b).copied().unwrap_or(0)
    }

    fn level_of(&self, s: &Session, source: KeySource) -> usize {
        match source {
            KeySource::Bus(b) => self.bus_level(b),
            KeySource::Track(id) => s.track_index(id).and_then(|i| self.level.get(i)).copied().unwrap_or(0),
        }
    }

    /// Marks in `ghosts` the tracks that the solo silences and a sidechain that is heard needs, straight or through
    /// others. `muted` are those the solo mutes; `silent` gets them and the auxes that only they play into (a new aux is
    /// Solo Safe). An aux that others play into as well is heard, so it stays as it is. In a `stem` pre-fader sends are
    /// silenced too. Allocates only when the session got more tracks.
    pub(crate) fn ghosts(&self, muted: &[bool], stem: bool, silent: &mut Vec<bool>, ghosts: &mut Vec<bool>) {
        let is = |of: &[bool], i: usize| of.get(i).copied().unwrap_or(false);
        silent.clear();
        silent.extend_from_slice(muted);
        ghosts.clear();
        ghosts.resize(muted.len(), false);
        if self.needs.is_empty() || !muted.contains(&true) {
            return;
        }
        let mut moved = true;
        while moved {
            moved = false;
            for n in self.needs.iter().filter(|n| !n.key) {
                let heard = |x: &Need| !x.key && x.by == n.by && (!is(silent, x.on) || (x.pre && !stem && is(muted, x.on)));
                if !is(silent, n.by)
                    && !self.needs.iter().any(heard)
                    && let Some(x) = silent.get_mut(n.by)
                {
                    *x = true;
                    moved = true;
                }
            }
        }
        moved = true;
        while moved {
            moved = false;
            for n in &self.needs {
                if is(silent, n.on) && !is(ghosts, n.on) && (is(ghosts, n.by) || (n.key && !is(silent, n.by))) {
                    if let Some(g) = ghosts.get_mut(n.on) {
                        *g = true;
                    }
                    moved = true;
                }
            }
        }
    }
}

/// See [`Need`]. Empty without sidechains.
fn needs(s: &Session, late: &[bool]) -> Vec<Need> {
    let mut out = Vec::new();
    let place = |id: TrackId| s.track_index(id);
    for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| !t.inactive) {
        let early = is_live(t) && !is_aux(t) && !is_late(late, i);
        let by = if t.kind == TrackKind::Master { usize::MAX } else { i };
        for source in heard_sources(s, t) {
            let on: Vec<TrackId> = if early { feeders(s, t.id, source, &heard_busses(s, source)).map(|f| f.id).collect() } else { makers(s, source) };
            out.extend(on.into_iter().filter_map(place).map(|on| Need { by, on, key: true, pre: false }));
        }
    }
    if !out.is_empty() {
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| is_live(t) && is_aux(t)) {
            if let Route::Bus(b) = &t.mixer.input {
                let pre = |f: &Track| f.mixer.sends.iter().flatten().any(|x| x.pre_fader && x.target == Route::Bus(*b));
                out.extend(plays_into(s, *b).filter_map(|f| Some(Need { by: i, on: place(f.id)?, key: false, pre: pre(f) })));
            }
        }
    }
    out
}

/// Every track that `track` needs to sound as it does because of its sidechains, straight or through others, with the
/// busses it is heard through (none for a track that is listened to itself).
pub(crate) fn needed_for(s: &Session, track: TrackId) -> HashMap<TrackId, Vec<BusId>> {
    let needs = needs(s, &late_tracks(s));
    let mut out: HashMap<TrackId, Vec<BusId>> = HashMap::new();
    let mut open = vec![track];
    while let Some(id) = open.pop() {
        let Some(t) = s.track(id) else { continue };
        let mut busses: Vec<BusId> = heard_sources(s, t).flat_map(|k| if let KeySource::Bus(b) = k { vec![b] } else { heard_busses(s, k) }).collect();
        if let (true, true, Route::Bus(b)) = (id != track, is_aux(t), &t.mixer.input) {
            busses.push(*b);
        }
        busses.extend(heard_sources(s, t).flat_map(|k| heard_busses(s, k)));
        let on = needs.iter().filter(|n| s.track_index(id) == Some(n.by) && (n.key || id != track));
        for f in on.filter_map(|n| s.tracks.get(n.on)).filter(|f| f.id != track) {
            if !out.contains_key(&f.id) {
                open.push(f.id);
            }
            let through = out.entry(f.id).or_default();
            for b in &busses {
                if !through.contains(b) {
                    through.push(*b);
                }
            }
        }
    }
    out
}

/// Whether `t` listening to `source` would make tracks wait for one another in a circle.
pub fn makes_a_loop(s: &Session, t: &Track, source: KeySource) -> bool {
    let heard = |by: &Track, source: KeySource| -> Vec<TrackId> {
        if !is_aux(by) {
            return feeders(s, by.id, source, &heard_busses(s, source)).map(|f| f.id).collect();
        }
        match source {
            KeySource::Track(id) => vec![id],
            KeySource::Bus(b) => plays_into(s, b).map(|f| f.id).collect(),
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
            open.extend(plays_into(s, *b).map(|f| f.id));
        }
    }
    false
}

/// The auxes whose sound `t` can't hear in `source`, because its own sound is part of theirs: only an audio, MIDI or
/// instrument track, which hears just the tracks then.
pub fn unheard_auxes(s: &Session, t: &Track, source: KeySource) -> Vec<TrackId> {
    if is_aux(t) || t.kind == TrackKind::Master || !depends_on(s, source, t.id) {
        return Vec::new();
    }
    let busses = heard_busses(s, source);
    s.tracks.iter().filter(|o| o.kind == TrackKind::Aux && busses.iter().any(|b| plays_into(s, *b).any(|x| x.id == o.id))).map(|o| o.id).collect()
}
