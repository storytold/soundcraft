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

use super::instances::{INSTRUMENT_SLOT, PreparedInstance, create_instance_for, is_third_party, made_outside};
use super::routing::{processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::strip::{BusBuf, PluginSlot, SlotRoom, Strip, TappedBus, output_channels, routed_outputs, strip_channels};
use super::{MAX_CHANNELS, MixEngine, StripMeter, main_channels};
use soundcraft_dsp::OutputBus;
use soundcraft_model::{Bus, BusId, Insert, Session, Track, TrackId};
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
    /// Buffers for all routed outputs of an instrument, for each track where they change. Once placed: the ones they
    /// replaced.
    taps: Vec<(TrackId, Vec<TappedBus>)>,
    taps_placed: bool,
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

    /// Swaps in the buffers last offered for each instrument's routed outputs. An output that stays routed keeps its own.
    pub(crate) fn place_taps(&mut self, strips: &mut HashMap<TrackId, Strip>) {
        for at in (0..self.offers.len()).rev() {
            let Some((offer, later)) = self.offers.get_mut(at..).and_then(|x| x.split_first_mut()) else { continue };
            if std::mem::replace(&mut offer.taps_placed, true) {
                break;
            }
            for (track, offered) in &mut offer.taps {
                let Some(strip) = strips.get_mut(track) else { continue };
                if later.iter().any(|p| p.taps.iter().any(|(t, _)| t == track)) {
                    continue;
                }
                for tap in offered.iter_mut() {
                    if let Some(own) = strip.tapped.iter_mut().find(|own| own.bus == tap.bus && own.buf.len() == tap.buf.len()) {
                        std::mem::swap(own, tap);
                    }
                }
                std::mem::swap(&mut strip.tapped, offered);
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

    /// How many strips, plugins, instrument outputs, buses and processing orders this engine made itself since it was
    /// made, because no offer had them. In realtime use each is memory taken on the audio thread.
    pub fn parts_made_here(&self) -> usize {
        self.strips.values().fold(self.offered.made_here, |n, strip| n.wrapping_add(strip.taps_made))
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
    /// The outputs of each instrument that reports several.
    outputs: Vec<(TrackId, Vec<OutputBus>)>,
    /// The routed ones the engine has buffers for, with their channels.
    taps: HashMap<TrackId, Vec<(u8, usize)>>,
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

    /// The outputs of each instrument that reports several, in the order of the tracks.
    pub fn instrument_outs(&self) -> &[(TrackId, Vec<OutputBus>)] {
        &self.outputs
    }

    /// How many plugins the engine holds.
    pub fn plugins(&self) -> usize {
        self.slots.len()
    }

    /// The engine may not have taken the last parts' larger tables and buffers for instrument outputs: the next ones
    /// bring them again.
    pub fn forget_room(&mut self) {
        self.room = Room::default();
        self.taps.clear();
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
        let mut new_taps = Vec::new();
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            now.tracks.insert(t.id, ch);
            let had_ch = had.tracks.get(&t.id);
            let outputs = had.outputs_of(t, hosted, unload);
            let mut taps: Vec<(u8, usize)> =
                routed_outputs(s, t.id).filter_map(|bus| Some((bus, output_channels(outputs.get(usize::from(bus))?)))).collect();
            taps.sort_unstable();
            taps.dedup();
            // A strip that is new to the engine has none, whatever the track had before.
            if had.taps.get(&t.id).filter(|_| had_ch.is_some()).map_or(&[][..], Vec::as_slice) != taps {
                new_taps.push((t.id, taps.iter().map(|&(bus, ch)| TappedBus::new(bus, ch, max_block)).collect()));
            }
            if !taps.is_empty() {
                now.taps.insert(t.id, taps);
            }
            if !outputs.is_empty() {
                now.outputs.push((t.id, outputs.to_vec()));
            }
            if had_ch.is_none() {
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
        };
        let larger = Larger::new(had.room, now.room);
        let parts = Parts {
            key,
            order: processing_order(s),
            strips,
            busses,
            slots,
            rooms: hosted.iter().map(|p| (p.track, p.slot, SlotRoom::new(p.id.clone(), p.plugin.as_ref()))).collect(),
            taps: new_taps,
            taps_placed: false,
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

impl PartsMaker {
    /// The outputs `t`'s instrument reports: the instance that comes with this session, or else the one the engine has.
    fn outputs_of<'a>(&'a self, t: &Track, hosted: &'a [PreparedInstance], unload: &[(TrackId, usize)]) -> &'a [OutputBus] {
        let Some(want) = &t.instrument else { return &[] };
        let at = (t.id, INSTRUMENT_SLOT);
        if let Some(new) = hosted.iter().find(|p| (p.track, p.slot) == at && p.id == want.plugin) {
            return new.plugin.output_buses();
        }
        if unload.contains(&at) || self.slots.get(&at).is_none_or(|(id, _)| *id != want.plugin) {
            return &[];
        }
        self.outputs.iter().find(|(track, _)| *track == t.id).map_or(&[], |(_, outputs)| outputs)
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
    BusBuf { fmt: b.format, buf: vec![vec![0.0; max_block]; bus_channels(b)], age: SignalAge::Empty }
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
        })
    }
}
