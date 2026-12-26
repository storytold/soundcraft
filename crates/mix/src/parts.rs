//! What the audio thread needs when a session's structure changes during playback (a track or a built-in plugin added,
//! another route), made ahead on the control thread.
//!
//! [`MixEngine::sync`] can make all of it itself, and offline it does. In realtime use that would take memory from the
//! system on the audio thread, and give it back there, which can wait for another thread. So the host keeps a
//! [`PartsMaker`] next to the engine and asks it for the [`Parts`] of each session it sends. The engine takes what it
//! needs out of them ([`MixEngine::offer`]) and puts what it no longer needs in, and the host drops them on its own
//! thread ([`MixEngine::take_offered`]).
//!
//! Parts are only an offer: what doesn't fit, or isn't there, `sync` makes as before.

use super::clips::{ClipFx, clip_fx_modules};
use super::instances::{INSTRUMENT_SLOT, PreparedInstance, create_instance_for, is_third_party, made_outside};
use super::routing::{processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::strip::{AheadLine, BusBuf, DelayLine, PluginSlot, SendLines, SlotRoom, Strip, strip_channels};
use super::{MAX_CHANNELS, MixEngine, Overlaps, StripMeter, main_channels, send_room};
use soundcraft_model::{Bus, BusId, Insert, Session, Track, TrackId};
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;

/// What [`MixEngine::ensure_synced`] tells one session structure from another by.
pub(crate) type StructureKey = (usize, usize, usize);

pub(crate) fn structure_key(s: &Session) -> StructureKey {
    (structure_fingerprint(s), s.tracks.len(), s.busses.len())
}

/// The most offers an engine keeps until it synchronizes. It refuses one more, and makes those parts itself.
pub const MAX_OFFERS: usize = 16;

/// An empty vector with the room [`MixEngine::take_offered`] swaps in.
pub fn offers() -> Vec<Parts> {
    Vec::with_capacity(MAX_OFFERS)
}

/// Parts for one session, and room for what they replace.
pub struct Parts {
    key: StructureKey,
    order: Vec<usize>,
    /// The new tracks' strips and meters, without plugins.
    strips: Vec<(TrackId, Strip, StripMeter)>,
    busses: Vec<(BusId, BusBuf)>,
    /// New built-in plugins.
    slots: Vec<(TrackId, usize, PluginSlot)>,
    /// Room for the slots of the plugins the host makes ([`PreparedInstance`]).
    rooms: Vec<(TrackId, usize, SlotRoom)>,
    /// Buffers for the tracks that get another number of channels, as strips with nothing else.
    widths: Vec<(TrackId, Strip)>,
    /// All clip effects of each track where they change, with the modules the engine doesn't have. Once placed: the
    /// ones they replaced.
    clip_fx: Vec<(TrackId, HashMap<u64, ClipFx>)>,
    clip_fx_placed: bool,
    /// A pair of delay lines for each send of the tracks where they change, with room where a send needs it
    /// ([`send_room`]) and had none. Once placed (the flag): the ones they replaced.
    send_lines: Vec<(TrackId, SendLines, bool)>,
    larger: Option<Larger>,
    old_strips: Vec<Strip>,
    old_meters: Vec<StripMeter>,
    old_busses: Vec<BusBuf>,
    old_rooms: Vec<SlotRoom>,
    old_names: Vec<String>,
}

/// Larger versions of the engine's own tables, empty. After the swap: the ones they replaced.
struct Larger {
    strips: HashMap<TrackId, Strip>,
    meters: HashMap<TrackId, StripMeter>,
    busses: HashMap<BusId, BusBuf>,
    adopt: HashMap<(TrackId, usize), PreparedInstance>,
    work: Vec<(usize, Strip)>,
    solo_muted: Vec<bool>,
    aux_fed: Vec<BusId>,
    main_outputs: Vec<usize>,
    aux_fed_outputs: Vec<usize>,
    overlaps: Overlaps,
    on_main: Vec<Option<usize>>,
}

/// Moves `map` into `larger` and swaps the two. Frees nothing, and allocates nothing when `larger` has the room.
pub fn swap_larger_map<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, larger: &mut HashMap<K, V>) {
    if larger.is_empty() && larger.capacity() > map.capacity() {
        larger.extend(map.drain());
        std::mem::swap(map, larger);
    }
}

fn swap_larger_vec<T>(v: &mut Vec<T>, larger: &mut Vec<T>) {
    if larger.is_empty() && larger.capacity() > v.capacity() {
        larger.append(v);
        std::mem::swap(v, larger);
    }
}

/// Keeps `x` for the control thread to drop when one of the offers has room for it.
fn keep<T>(offers: &mut [Parts], x: T, list: impl Fn(&mut Parts) -> &mut Vec<T>) {
    if let Some(old) = offers.iter_mut().map(list).find(|v| v.len() < v.capacity()) {
        old.push(x);
    }
}

/// The offers an engine holds until its next `sync`, the latest last.
#[derive(Default)]
pub(crate) struct Offered {
    offers: Vec<Parts>,
    /// The last offer was taken, so the clip effects are those of the session it was for.
    pub(crate) clip_fx_current: bool,
    /// How many parts the engine had to make itself.
    pub(crate) made_here: usize,
}

impl Offered {
    fn take<T>(&mut self, list: impl Fn(&mut Parts) -> &mut Vec<T>, fits: impl Fn(&T) -> bool) -> Option<T> {
        self.offers.iter_mut().rev().find_map(|p| {
            let v = list(p);
            v.iter().position(&fits).map(|i| v.swap_remove(i))
        })
    }

    pub(crate) fn made_here(&mut self) {
        self.made_here = self.made_here.wrapping_add(1);
    }

    pub(crate) fn slot(&mut self, t: TrackId, idx: usize, id: &str, ch: usize) -> Option<PluginSlot> {
        self.take(|p| &mut p.slots, |(track, i, slot)| (*track, *i, slot.ch) == (t, idx, ch) && slot.id == id).map(|(_, _, slot)| slot)
    }

    pub(crate) fn room(&mut self, t: TrackId, idx: usize, id: &str) -> Option<SlotRoom> {
        self.take(|p| &mut p.rooms, |(track, i, room)| (*track, *i) == (t, idx) && room.id == id).map(|(_, _, room)| room)
    }

    pub(crate) fn strip(&mut self, t: TrackId) -> Option<(Strip, StripMeter)> {
        self.take(|p| &mut p.strips, |(track, ..)| *track == t).map(|(_, strip, meter)| (strip, meter))
    }

    pub(crate) fn width(&mut self, t: TrackId, ch: usize) -> Option<Strip> {
        self.take(|p| &mut p.widths, |(track, strip)| *track == t && strip.buf.len() == ch).map(|(_, strip)| strip).or_else(|| {
            // The track went and came back at this width.
            let (_, strip, meter) = self.take(|p| &mut p.strips, |(track, strip, _)| *track == t && strip.buf.len() == ch)?;
            self.hand_back_meter(meter);
            Some(strip)
        })
    }

    /// Swaps in the clip effects last offered for each track. A clip goes on with the modules it has, also when it lost
    /// them and got them back in the offers since.
    pub(crate) fn place_clip_fx(&mut self, s: &Session, strips: &mut HashMap<TrackId, Strip>) {
        for at in (0..self.offers.len()).rev() {
            let (earlier, rest) = self.offers.split_at_mut(at);
            let Some((offer, later)) = rest.split_first_mut() else { continue };
            if std::mem::replace(&mut offer.clip_fx_placed, true) {
                break;
            }
            for (track, offered) in &mut offer.clip_fx {
                let Some(strip) = strips.get_mut(track) else { continue };
                if later.iter().any(|p| p.clip_fx.iter().any(|(t, _)| t == track)) {
                    continue;
                }
                for (clip, fx) in offered.iter_mut() {
                    let wanted = clip_fx_modules(s, *clip);
                    if let Some(own) = strip.clip_fx.get_mut(clip) {
                        fx.take_over(own, wanted);
                    }
                    for (t, map) in earlier.iter_mut().rev().filter(|p| !p.clip_fx_placed).flat_map(|p| &mut p.clip_fx) {
                        let (no_eq, no_comp) = fx.lacks();
                        if t == track
                            && let Some(other) = map.get_mut(clip)
                        {
                            fx.take_over(other, (wanted.0 && no_eq, wanted.1 && no_comp));
                        }
                    }
                }
                std::mem::swap(&mut strip.clip_fx, offered);
            }
        }
    }

    /// Gives the strip the lines last offered for its sends. A send goes on with the line it has.
    pub(crate) fn place_send_lines(&mut self, track: TrackId, ch: usize, strip: &mut Strip) {
        let mut placed = false;
        let offers = self.offers.iter_mut().rev().flat_map(|p| &mut p.send_lines);
        for (_, lines, used) in offers.filter(|(t, _, used)| *t == track && !*used) {
            *used = true;
            if !std::mem::replace(&mut placed, true) {
                strip.take_send_lines(lines, ch);
                continue;
            }
            // Room an earlier offer brought, which the last one left out.
            for (own, other) in strip.send_extra.iter_mut().zip(&mut lines.extra) {
                if own.has_room(ch) || !other.has_room(ch) {
                    continue;
                }
                if own.has_rings() {
                    own.move_to(other);
                } else {
                    std::mem::swap(own, other);
                }
            }
            for (own, other) in strip.send_kept.iter_mut().zip(&mut lines.kept) {
                if own.has_room(ch) || !other.has_room(ch) {
                    continue;
                }
                if own.has_rings() {
                    own.move_to(other);
                } else {
                    std::mem::swap(own, other);
                }
            }
        }
    }

    pub(crate) fn bus(&mut self, id: BusId) -> Option<BusBuf> {
        self.take(|p| &mut p.busses, |(bus, _)| *bus == id).map(|(_, buf)| buf)
    }

    /// Swaps in the processing order worked out for `key`. False when there is none.
    pub(crate) fn order(&mut self, key: StructureKey, order: &mut Vec<usize>) -> bool {
        let Some(p) = self.offers.iter_mut().rev().find(|p| p.key == key) else { return false };
        std::mem::swap(&mut p.order, order);
        // It holds the order it replaced now.
        p.key = (usize::MAX, usize::MAX, usize::MAX);
        true
    }

    /// Room for [`MAX_OFFERS`], once.
    pub(crate) fn reserve(&mut self) {
        self.offers.reserve(MAX_OFFERS);
    }

    pub(crate) fn hand_back_room(&mut self, room: SlotRoom) {
        keep(&mut self.offers, room, |p| &mut p.old_rooms);
    }

    pub(crate) fn hand_back_name(&mut self, name: String) {
        keep(&mut self.offers, name, |p| &mut p.old_names);
    }

    pub(crate) fn hand_back_strip(&mut self, strip: Strip) {
        keep(&mut self.offers, strip, |p| &mut p.old_strips);
    }

    pub(crate) fn hand_back_meter(&mut self, meter: StripMeter) {
        keep(&mut self.offers, meter, |p| &mut p.old_meters);
    }

    pub(crate) fn hand_back_bus(&mut self, bus: BusBuf) {
        keep(&mut self.offers, bus, |p| &mut p.old_busses);
    }
}

impl MixEngine {
    /// Parts for the session the next render plays. Gives them back when the engine holds [`MAX_OFFERS`] already.
    /// Allocates and frees nothing.
    pub fn offer(&mut self, mut parts: Parts) -> Option<Parts> {
        if self.offered.offers.len() >= self.offered.offers.capacity() {
            self.offered.clip_fx_current = false;
            return Some(parts);
        }
        if let Some(l) = &mut parts.larger {
            swap_larger_map(&mut self.strips, &mut l.strips);
            swap_larger_map(&mut self.meters, &mut l.meters);
            swap_larger_map(&mut self.busses, &mut l.busses);
            swap_larger_map(&mut self.adopt, &mut l.adopt);
            swap_larger_vec(&mut self.work, &mut l.work);
            swap_larger_vec(&mut self.solo_muted, &mut l.solo_muted);
            swap_larger_vec(&mut self.aux_fed, &mut l.aux_fed);
            swap_larger_vec(&mut self.main_outputs, &mut l.main_outputs);
            swap_larger_vec(&mut self.aux_fed_outputs, &mut l.aux_fed_outputs);
            swap_larger_vec(&mut self.overlaps.spans, &mut l.overlaps.spans);
            swap_larger_vec(&mut self.overlaps.member, &mut l.overlaps.member);
            swap_larger_vec(&mut self.on_main, &mut l.on_main);
        }
        self.offered.clip_fx_current = true;
        self.offered.offers.push(parts);
        None
    }

    /// Swaps the offers held, with everything they replaced, for the empty `room` ([`offers`]): call it after a sync,
    /// and drop them off the audio thread.
    pub fn take_offered(&mut self, room: &mut Vec<Parts>) {
        if room.is_empty() {
            std::mem::swap(&mut self.offered.offers, room);
        }
    }

    /// How many main mixes, strips, plugins, clip effects, buses and processing orders this engine made itself (or, of clip
    /// effects, dropped), because no offer had
    /// them. In realtime use each is memory taken on the audio thread.
    pub fn parts_made_here(&self) -> usize {
        self.strips.values().fold(self.offered.made_here, |n, strip| n.wrapping_add(strip.clip_fx_made))
    }
}

/// The control thread's side: what the engine holds once it has synchronized to the last session sent.
#[derive(Debug, Clone, Default)]
pub struct PartsMaker {
    sample_rate: f32,
    key: StructureKey,
    tracks: HashMap<TrackId, usize>,
    slots: HashMap<(TrackId, usize), (String, usize)>,
    busses: HashMap<BusId, usize>,
    clip_fx: ClipEffects,
    /// Which delay lines of each send of each track have room ([`send_room`]).
    send_lines: HashMap<TrackId, Vec<(bool, bool)>>,
    room: Room,
}

/// For each track the clips with effects, and whether each has an EQ and a compressor.
type ClipEffects = HashMap<TrackId, BTreeMap<u64, (bool, bool)>>;

fn clip_effects(s: &Session) -> ClipEffects {
    const PREFIX: &str = "clip_fx.";
    let mut modules: HashMap<u64, (bool, bool)> = HashMap::new();
    for (key, _) in s.edit.values.range::<str, _>((Bound::Included(PREFIX), Bound::Unbounded)).take_while(|(k, _)| k.starts_with(PREFIX)) {
        let Some((clip, param)) = key.strip_prefix(PREFIX).and_then(|k| k.split_once('.')) else { continue };
        // `clip_fx.bypass.<clip>` is no parameter.
        let Some(clip) = clip.parse::<u64>().ok().filter(|n| n.to_string() == clip) else { continue };
        let (eq, comp) = modules.entry(clip).or_default();
        *eq |= param.starts_with("eq.");
        *comp |= param.starts_with("comp.");
    }
    let mut out = ClipEffects::new();
    if !modules.is_empty() {
        for t in &s.tracks {
            let of_track: BTreeMap<_, _> = t.clips().iter().filter(|c| c.is_audio()).filter_map(|c| Some((c.id.0, *modules.get(&c.id.0)?))).collect();
            if !of_track.is_empty() {
                out.insert(t.id, of_track);
            }
        }
    }
    out
}

/// How many of each the engine's tables have room for.
#[derive(Debug, Clone, Copy, Default)]
struct Room {
    tracks: usize,
    busses: usize,
    slots: usize,
    outputs: usize,
}

impl Room {
    /// Room to replace `had` with when it is short of what is needed. Twice that: a table that is more than half full
    /// may grow when entries come and go.
    fn larger(had: usize, need: usize) -> usize {
        if need.saturating_mul(2) > had { need.saturating_mul(4).max(64) } else { had }
    }
}

/// For each send of the track, which of its delay lines need room ([`send_room`]).
fn waiting_sends(t: &Track) -> impl Iterator<Item = (bool, bool)> {
    t.mixer.sends.iter().map(|x| send_room(t, x))
}

impl PartsMaker {
    /// The channels of the track's strip.
    pub fn channels(&self, track: TrackId) -> usize {
        self.tracks.get(&track).copied().unwrap_or_default()
    }

    /// How many plugins the engine holds.
    pub fn plugins(&self) -> usize {
        self.slots.len()
    }

    /// The engine may not have taken the last parts' larger tables: the next ones bring them again.
    pub fn forget_room(&mut self) {
        self.room = Room::default();
    }

    /// What an engine at `sample_rate` and blocks of `max_block` needs to go on to `s`, with the plugins the host made
    /// for it, and this maker once `s` was sent. `None` when the structure and the clip effects stay the same, there are
    /// no such plugins, no send moved to a slot without room, and none is to be taken out of service ([`MixEngine::unload`]).
    pub fn parts(
        &self,
        s: &Session,
        sample_rate: f32,
        max_block: usize,
        hosted: &[PreparedInstance],
        unload: &[(TrackId, usize)],
    ) -> Option<(Parts, PartsMaker)> {
        let key = structure_key(s);
        let same_engine = self.sample_rate.to_bits() == sample_rate.to_bits();
        let clip_fx = clip_effects(s);
        let outputs = Room::larger(self.room.outputs, s.outputs.len());
        // The structure doesn't tell in which slot a send is.
        let send_lines_stay = s.tracks.iter().all(|t| self.send_lines.get(&t.id).is_some_and(|had| had.iter().copied().eq(waiting_sends(t))));
        if same_engine
            && key == self.key
            && clip_fx == self.clip_fx
            && send_lines_stay
            && outputs == self.room.outputs
            && hosted.is_empty()
            && unload.is_empty()
        {
            return None;
        }
        let fresh = PartsMaker::default();
        let had = if same_engine { self } else { &fresh };
        let mut now = PartsMaker { sample_rate, key, room: had.room, ..Default::default() };
        let (mut strips, mut slots, mut widths) = (Vec::new(), Vec::new(), Vec::new());
        let (mut new_clip_fx, mut send_lines) = (Vec::new(), Vec::new());
        let main_ch = main_channels(s);
        let lfe = super::lfe_lowpass_hz(s) > 0.0;
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            now.tracks.insert(t.id, ch);
            let had_ch = had.tracks.get(&t.id);
            if had_ch.is_some_and(|had| *had != ch) {
                let mut room = Strip::new();
                room.make_room(ch, max_block);
                widths.push((t.id, room));
            }
            let (fx, had_fx) = (clip_fx.get(&t.id), had.clip_fx.get(&t.id));
            // A new track may still be in the engine from before it was deleted, so it always sends its clip effects, none too.
            if fx != had_fx || had_ch.is_none() || (fx.is_some() && had_ch != Some(&ch)) {
                let had_modules = |clip: &u64| had_fx.filter(|_| had_ch == Some(&ch)).and_then(|had| had.get(clip)).copied().unwrap_or_default();
                let made = fx.into_iter().flatten().map(|(clip, (eq, comp))| {
                    let (had_eq, had_comp) = had_modules(clip);
                    (*clip, ClipFx::with_modules(sample_rate, ch, (*eq && !had_eq, *comp && !had_comp)))
                });
                new_clip_fx.push((t.id, made.collect()));
            }
            let waits: Vec<(bool, bool)> = waiting_sends(t).collect();
            let had_lines = had.send_lines.get(&t.id).filter(|_| had_ch == Some(&ch));
            // As with the clip effects, a new track always sends them.
            if had_lines != Some(&waits) {
                let mut lines = SendLines::default();
                for (i, (waits, keeps)) in waits.iter().enumerate() {
                    let (had_wait, had_kept) = had_lines.and_then(|had| had.get(i)).copied().unwrap_or_default();
                    let mut line = DelayLine::default();
                    if *waits && !had_wait {
                        line.reserve(ch);
                    }
                    let mut kept = AheadLine::default();
                    if *keeps && !had_kept {
                        kept.reserve(ch);
                    }
                    lines.extra.push(line);
                    lines.kept.push(kept);
                }
                send_lines.push((t.id, lines, false));
            }
            now.send_lines.insert(t.id, waits);
            if had_ch.is_none() {
                let mut strip = Strip::new();
                strip.make_room(ch, max_block);
                strip.plugins.resize_with(t.mixer.inserts.len(), || None);
                if lfe && !t.inactive {
                    strip.lfe.prepare(t.mixer.sends.len(), max_block);
                }
                strips.push((t.id, strip, StripMeter::with_channels(ch)));
            }
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?, ch)));
            for (idx, ins, ch) in inserts.chain(t.instrument.as_ref().map(|x| (INSTRUMENT_SLOT, x, ch.max(2)))) {
                let had_it = had.slots.get(&(t.id, idx)).is_some_and(|(id, c)| *id == ins.plugin && *c == ch);
                if !had_it
                    && built_in(idx, ins)
                    && let Some(made) = create_instance_for(&ins.plugin, None, sample_rate, max_block, ch, false)
                {
                    slots.push((t.id, idx, PluginSlot::new(ins.plugin.clone(), ch, made.plugin)));
                }
                now.slots.insert((t.id, idx), (ins.plugin.clone(), ch));
            }
        }
        for b in &s.busses {
            now.busses.insert(b.id, bus_channels(b));
        }
        let busses = s.busses.iter().filter(|b| had.busses.get(&b.id) != Some(&bus_channels(b))).map(|b| (b.id, new_bus(b, max_block))).collect();
        // Every slot can go in one change.
        let going = had.slots.len().saturating_add(now.slots.len());
        now.room = Room {
            tracks: Room::larger(had.room.tracks, now.tracks.len()),
            busses: Room::larger(had.room.busses, now.busses.len().saturating_add(had.busses.len())),
            slots: Room::larger(had.room.slots, now.slots.len()),
            outputs: Room::larger(had.room.outputs, s.outputs.len()),
        };
        now.clip_fx = clip_fx;
        let larger = Larger::new(had.room, now.room);
        let parts = Parts {
            key,
            order: processing_order(s),
            strips,
            busses,
            slots,
            rooms: hosted.iter().map(|p| (p.track, p.slot, SlotRoom::new(p.id.clone(), p.plugin.as_ref()))).collect(),
            widths,
            clip_fx: new_clip_fx,
            clip_fx_placed: false,
            send_lines,
            larger,
            old_strips: Vec::with_capacity(had.tracks.len()),
            old_meters: Vec::with_capacity(had.tracks.len()),
            old_busses: Vec::with_capacity(had.busses.len()),
            old_rooms: Vec::with_capacity(going),
            // One goes when its slot is taken over or out of service, one when it is placed.
            old_names: Vec::with_capacity(hosted.len().saturating_add(unload.len())),
        };
        Some((parts, now))
    }
}

/// Whether `sync` makes this insert's plugin itself in realtime use.
fn built_in(idx: usize, ins: &Insert) -> bool {
    !is_third_party(&ins.plugin) && (idx == INSTRUMENT_SLOT || !made_outside(ins))
}

pub(crate) fn bus_channels(b: &Bus) -> usize {
    b.format.channels().clamp(1, MAX_CHANNELS)
}

pub(crate) fn new_bus(b: &Bus, max_block: usize) -> BusBuf {
    BusBuf { fmt: b.format, buf: vec![vec![0.0; max_block]; bus_channels(b)], age: SignalAge::Empty, resting_age: SignalAge::Empty, fed: false }
}

impl Larger {
    /// The tables whose room grows from `had` to `room`; the others stay without any.
    fn new(had: Room, room: Room) -> Option<Self> {
        let grown = |had: usize, room: usize| if room > had { room } else { 0 };
        let (tracks, busses, slots) = (grown(had.tracks, room.tracks), grown(had.busses, room.busses), grown(had.slots, room.slots));
        let outputs = grown(had.outputs, room.outputs);
        (tracks > 0 || busses > 0 || slots > 0 || outputs > 0).then(|| Larger {
            strips: HashMap::with_capacity(tracks),
            meters: HashMap::with_capacity(tracks),
            busses: HashMap::with_capacity(busses),
            adopt: HashMap::with_capacity(slots),
            work: Vec::with_capacity(tracks),
            solo_muted: Vec::with_capacity(tracks),
            aux_fed: Vec::with_capacity(busses),
            main_outputs: Vec::with_capacity(outputs),
            aux_fed_outputs: Vec::with_capacity(outputs),
            overlaps: Overlaps { spans: Vec::with_capacity(outputs), member: Vec::with_capacity(outputs) },
            on_main: Vec::with_capacity(tracks),
        })
    }
}
