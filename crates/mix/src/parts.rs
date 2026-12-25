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

use super::instances::{INSTRUMENT_SLOT, PreparedInstance, Setup, create_instance_for, is_third_party, made_outside};
use super::key_input::{KeyInput, KeySends, bus_writes, key_bus, upstream_busses};
use super::routing::{processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::strip::{BusBuf, PluginSlot, SlotRoom, Strip, strip_channels};
use super::{MAX_CHANNELS, MixEngine, StripMeter, main_channels};
use soundcraft_model::{Bus, BusId, ChannelFormat, Insert, Session, TrackId};
use std::collections::HashMap;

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
    /// The key inputs of inserts that listen to a bus from now on.
    keys: Vec<(TrackId, usize, KeyInput)>,
    /// What the strips that lead to a key input from now on keep for their sends.
    key_sends: Vec<(TrackId, KeySends)>,
    larger: Option<Larger>,
    old_strips: Vec<Strip>,
    old_meters: Vec<StripMeter>,
    old_busses: Vec<BusBuf>,
    old_rooms: Vec<SlotRoom>,
    old_names: Vec<String>,
    old_keys: Vec<KeyInput>,
    old_key_sends: Vec<KeySends>,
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
    to_keys: Vec<BusId>,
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

    pub(crate) fn key(&mut self, t: TrackId, idx: usize, fits: impl Fn(&KeyInput) -> bool) -> Option<KeyInput> {
        self.take(|p| &mut p.keys, |(track, i, key)| (*track, *i) == (t, idx) && fits(key)).map(|(_, _, key)| key)
    }

    pub(crate) fn key_sends(&mut self, t: TrackId, fits: impl Fn(&KeySends) -> bool) -> Option<KeySends> {
        self.take(|p| &mut p.key_sends, |(track, sends)| *track == t && fits(sends)).map(|(_, sends)| sends)
    }

    pub(crate) fn hand_back_key(&mut self, key: KeyInput) {
        keep(&mut self.offers, key, |p| &mut p.old_keys);
    }

    pub(crate) fn hand_back_key_sends(&mut self, sends: KeySends) {
        keep(&mut self.offers, sends, |p| &mut p.old_key_sends);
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
            swap_larger_vec(&mut self.to_keys, &mut l.to_keys);
        }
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

    /// How many strips, plugins, buses and processing orders this engine made itself since it was made, because no offer
    /// had them. In realtime use each is memory taken on the audio thread.
    pub fn parts_made_here(&self) -> usize {
        self.offered.made_here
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
    /// The bus of each key input, with its format, the insert's channels, and whether its plugin is a hosted one.
    keys: HashMap<(TrackId, usize), (BusId, ChannelFormat, usize, bool)>,
    /// The strips that lead to a key input, with their channels and which of their sends are in use.
    key_sends: HashMap<TrackId, (usize, Vec<bool>)>,
    room: Room,
}

/// How many of each the engine's tables have room for.
#[derive(Debug, Clone, Copy, Default)]
struct Room {
    tracks: usize,
    busses: usize,
    slots: usize,
}

impl Room {
    /// Room to replace `had` with when it is short of what is needed. Twice that: a table that is more than half full
    /// may grow when entries come and go.
    fn larger(had: usize, need: usize) -> usize {
        if need.saturating_mul(2) > had { need.saturating_mul(4).max(64) } else { had }
    }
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
    /// for it, and this maker once `s` was sent. `None` when the structure stays the same, there are no such plugins,
    /// and none is to be taken out of service ([`MixEngine::unload`]).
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
        if same_engine && key == self.key && hosted.is_empty() && unload.is_empty() {
            return None;
        }
        let fresh = PartsMaker::default();
        let had = if same_engine { self } else { &fresh };
        let mut now = PartsMaker { sample_rate, key, room: had.room, ..Default::default() };
        let (mut strips, mut slots) = (Vec::new(), Vec::new());
        let main_ch = main_channels(s);
        let lfe = super::lfe_lowpass_hz(s) > 0.0;
        let (mut keys, mut key_sends) = (Vec::new(), Vec::new());
        let mut to_keys = Vec::new();
        upstream_busses(s, &mut to_keys);
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            now.tracks.insert(t.id, ch);
            if !had.tracks.contains_key(&t.id) {
                let mut strip = Strip::new();
                strip.make_room(ch, max_block);
                strip.plugins.resize_with(t.mixer.inserts.len(), || None);
                if lfe && !t.inactive {
                    strip.lfe.prepare(t.mixer.sends.len(), max_block);
                }
                strips.push((t.id, strip, StripMeter { peaks: vec![0.0; ch], ..Default::default() }));
            }
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?, ch)));
            for (idx, ins, ch) in inserts.chain(t.instrument.as_ref().map(|x| (INSTRUMENT_SLOT, x, ch.max(2)))) {
                let had_it = had.slots.get(&(t.id, idx)).is_some_and(|(id, c)| *id == ins.plugin && *c == ch);
                if !had_it
                    && built_in(idx, ins)
                    && let Some(made) = create_instance_for(&ins.plugin, None, sample_rate, max_block, ch, Setup::default())
                {
                    slots.push((t.id, idx, PluginSlot::new(ins.plugin.clone(), ch, made.plugin)));
                }
                now.slots.insert((t.id, idx), (ins.plugin.clone(), ch));
                if let Some(b) = key_bus(s, t, ins).filter(|_| idx != INSTRUMENT_SLOT) {
                    let third = is_third_party(&ins.plugin);
                    let key = (b.id, b.format, ch, third);
                    // A plugin the host made may be the first the slot gets.
                    if had.keys.get(&(t.id, idx)) != Some(&key) || hosted.iter().any(|p| (p.track, p.slot) == (t.id, idx)) {
                        keys.push((t.id, idx, KeyInput::new(b, max_block, ch, third)));
                    }
                    now.keys.insert((t.id, idx), key);
                }
            }
            if bus_writes(t).any(|b| to_keys.contains(&b)) {
                let sends = (ch, t.mixer.sends.iter().map(Option::is_some).collect());
                if had.key_sends.get(&t.id) != Some(&sends) {
                    key_sends.push((t.id, KeySends::new(&t.mixer.sends, ch)));
                }
                now.key_sends.insert(t.id, sends);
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
        };
        let larger = Larger::new(had.room, now.room);
        let parts = Parts {
            key,
            order: processing_order(s),
            strips,
            busses,
            slots,
            rooms: hosted.iter().map(|p| (p.track, p.slot, SlotRoom::new(p.id.clone(), p.plugin.as_ref()))).collect(),
            old_keys: Vec::with_capacity(had.keys.len().saturating_add(keys.len())),
            old_key_sends: Vec::with_capacity(had.key_sends.len().saturating_add(key_sends.len())),
            keys,
            key_sends,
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
    BusBuf { fmt: b.format, buf: vec![vec![0.0; max_block]; bus_channels(b)], feeds_key: false, arrival: 0, age: SignalAge::Empty }
}

impl Larger {
    /// The tables whose room grows from `had` to `room`; the others stay without any.
    fn new(had: Room, room: Room) -> Option<Self> {
        let grown = |had: usize, room: usize| if room > had { room } else { 0 };
        let (tracks, busses, slots) = (grown(had.tracks, room.tracks), grown(had.busses, room.busses), grown(had.slots, room.slots));
        (tracks > 0 || busses > 0 || slots > 0).then(|| Larger {
            strips: HashMap::with_capacity(tracks),
            meters: HashMap::with_capacity(tracks),
            busses: HashMap::with_capacity(busses),
            adopt: HashMap::with_capacity(slots),
            work: Vec::with_capacity(tracks),
            solo_muted: Vec::with_capacity(tracks),
            aux_fed: Vec::with_capacity(busses),
            to_keys: Vec::with_capacity(busses),
        })
    }
}
