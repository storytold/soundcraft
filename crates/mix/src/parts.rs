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
use super::freeze;
use super::instances::{INSTRUMENT_SLOT, PreparedInstance, create_instance_for, is_third_party, made_outside};
use super::lfe::LfeFeeds;
use super::midi::sample_source;
use super::routing::{FolderSolo, Vcas, processing_order, structure_fingerprint};
use super::send_automation::SignalAge;
use super::settled::LiveValues;
use super::strip::{
    AheadLine, BusBuf, DelayLine, PluginSlot, SendLines, SlotRoom, Strip, TappedBus, output_channels, routed_outputs, strip_channels,
};
use super::{MAX_CHANNELS, MixEngine, Overlaps, SampleSource, StripMeter, main_channels, send_room};
use soundcraft_dsp::OutputBus;
use soundcraft_model::{Bus, BusId, Insert, Session, SourceAudio, Track, TrackId};
use std::collections::{BTreeMap, HashMap};
use std::ops::Bound;
use std::sync::Arc;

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
    /// Buffers for all outputs of an instrument that tracks have as their input, for each track where they change. Once
    /// placed: the ones they replaced.
    taps: Vec<(TrackId, Vec<TappedBus>)>,
    taps_placed: bool,
    larger: Option<Larger>,
    /// What each frozen track hears, see [`freeze::feeds`].
    frozen_feeds: Vec<(TrackId, Vec<TrackId>)>,
    old_feeds: Vec<Vec<TrackId>>,
    /// The main mix for another main format.
    main: Option<Vec<Vec<f32>>>,
    /// Rooms for the LFE low-pass where a track's sends have none yet.
    lfe: Vec<(TrackId, LfeFeeds)>,
    /// What the instruments play their new samples from.
    samples: Vec<(TrackId, Arc<SourceAudio>, Arc<dyn SampleSource>)>,
    old_samples: Vec<Arc<dyn SampleSource>>,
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
    vcas: Vcas,
    aux_fed: Vec<BusId>,
    main_outputs: Vec<usize>,
    aux_fed_outputs: Vec<usize>,
    overlaps: Overlaps,
    folder_solo: FolderSolo,
    /// The listen bus's lookup tables.
    listen_by_id: Vec<(TrackId, usize)>,
    listen_folders: Vec<(BusId, usize)>,
    listen_heard: Vec<TrackId>,
    listen_seen: Vec<bool>,
    listen_stack: Vec<usize>,
    listen_expanded: Vec<bool>,
    listen_back: [Vec<bool>; 2],
    listen_back_stack: Vec<usize>,
    on_main: Vec<Option<usize>>,
    listen_on_main: Vec<Option<usize>>,
}

/// Moves `map` into `larger` and swaps the two. Frees nothing, and allocates nothing when `larger` has the room.
pub fn swap_larger_map<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, larger: &mut HashMap<K, V>) {
    if larger.is_empty() && larger.capacity() > map.capacity() {
        larger.extend(map.drain());
        std::mem::swap(map, larger);
    }
}

pub(crate) fn swap_larger_vec<T>(v: &mut Vec<T>, larger: &mut Vec<T>) {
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

    /// The room made for the instance with these `values`: it knows what that one has.
    pub(crate) fn room(&mut self, t: TrackId, idx: usize, id: &str, values: Option<&Arc<LiveValues>>) -> Option<SlotRoom> {
        let same = |room: &SlotRoom| room.id == id && room.values.as_ref().map(Arc::as_ptr) == values.map(Arc::as_ptr);
        self.take(|p| &mut p.rooms, |(track, i, room)| (*track, *i) == (t, idx) && same(room)).map(|(_, _, room)| room)
    }

    pub(crate) fn strip(&mut self, t: TrackId) -> Option<(Strip, StripMeter)> {
        self.take(|p| &mut p.strips, |(track, ..)| *track == t).map(|(_, strip, meter)| (strip, meter))
    }

    pub(crate) fn sample(&mut self, t: TrackId, audio: &Arc<SourceAudio>) -> Option<Arc<dyn SampleSource>> {
        self.take(|p| &mut p.samples, |(track, a, _)| *track == t && Arc::ptr_eq(a, audio)).map(|(.., source)| source)
    }

    pub(crate) fn hand_back_sample(&mut self, source: Option<Arc<dyn SampleSource>>) {
        if let Some(source) = source {
            keep(&mut self.offers, source, |p| &mut p.old_samples);
        }
    }

    pub(crate) fn has_main(&self, ch: usize) -> bool {
        self.offers.iter().any(|p| p.main.as_ref().is_some_and(|m| m.len() == ch))
    }

    /// Swaps in a main mix of `ch` channels, when one was made ahead.
    pub(crate) fn main(&mut self, main: &mut Vec<Vec<f32>>, ch: usize) {
        if let Some(made) = self.offers.iter_mut().rev().filter_map(|p| p.main.as_mut()).find(|m| m.len() == ch) {
            std::mem::swap(main, made);
        }
    }

    /// Also in the strips made for tracks that went and came back.
    fn lfe_rooms(&mut self) -> impl Iterator<Item = (TrackId, &mut LfeFeeds)> {
        self.offers.iter_mut().rev().flat_map(|p| {
            let strips = p.strips.iter_mut().map(|(track, strip, _)| (*track, &mut strip.lfe));
            strips.chain(p.lfe.iter_mut().map(|(track, room)| (*track, room)))
        })
    }

    /// Room in `feeds` for the LFE low-pass on `sends` sends.
    pub(crate) fn lfe(&mut self, t: TrackId, feeds: &mut LfeFeeds, sends: usize, max_block: usize) {
        if feeds.has_room(sends) {
            return;
        }
        for (_, room) in self.lfe_rooms().filter(|(track, _)| *track == t) {
            feeds.move_to(room);
        }
        if !feeds.has_room(sends) {
            self.made_here();
            feeds.prepare(sends, max_block);
        }
    }

    /// Puts every room for the LFE low-pass in its place, also when it is off again by now: the maker counts on it.
    pub(crate) fn place_lfe(&mut self, strips: &mut HashMap<TrackId, Strip>) {
        for (track, room) in self.lfe_rooms() {
            if let Some(strip) = strips.get_mut(&track) {
                strip.lfe.move_to(room);
            }
        }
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

    /// Swaps in the buffers last offered for each instrument's outputs. An output that stays keeps its own.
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
                    if let Some(own) = strip.tapped.iter_mut().find(|own| own.bus == tap.bus && own.out.buf.len() == tap.out.buf.len()) {
                        std::mem::swap(own, tap);
                    }
                }
                std::mem::swap(&mut strip.tapped, offered);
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

    pub(crate) fn frozen_feeds(&mut self, t: TrackId) -> Option<Vec<TrackId>> {
        self.take(|p| &mut p.frozen_feeds, |(track, _)| *track == t).map(|(_, feeds)| feeds)
    }

    pub(crate) fn hand_back_feeds(&mut self, feeds: Vec<TrackId>) {
        keep(&mut self.offers, feeds, |p| &mut p.old_feeds);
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
            swap_larger_vec(&mut self.vcas.0, &mut l.vcas.0);
            swap_larger_vec(&mut self.aux_fed, &mut l.aux_fed);
            swap_larger_vec(&mut self.main_outputs, &mut l.main_outputs);
            swap_larger_vec(&mut self.aux_fed_outputs, &mut l.aux_fed_outputs);
            swap_larger_vec(&mut self.overlaps.spans, &mut l.overlaps.spans);
            swap_larger_vec(&mut self.overlaps.member, &mut l.overlaps.member);
            self.folder_solo.swap_larger(&mut l.folder_solo);
            swap_larger_vec(&mut self.listen.by_id, &mut l.listen_by_id);
            swap_larger_vec(&mut self.listen.folders, &mut l.listen_folders);
            swap_larger_vec(&mut self.listen.heard, &mut l.listen_heard);
            swap_larger_vec(&mut self.listen.walk.seen, &mut l.listen_seen);
            swap_larger_vec(&mut self.listen.walk.stack, &mut l.listen_stack);
            swap_larger_vec(&mut self.listen.walk.expanded, &mut l.listen_expanded);
            let [back_seen, back_expanded] = &mut l.listen_back;
            swap_larger_vec(&mut self.listen.walk_back.seen, back_seen);
            swap_larger_vec(&mut self.listen.walk_back.expanded, back_expanded);
            swap_larger_vec(&mut self.listen.walk_back.stack, &mut l.listen_back_stack);
            swap_larger_vec(&mut self.on_main, &mut l.on_main);
            swap_larger_vec(&mut self.listen_on_main, &mut l.listen_on_main);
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

    /// How many main mixes, strips, plugins, instrument outputs, sample sources, clip effects, buses, processing orders and rooms for the
    /// LFE low-pass this engine made itself (or, of clip effects, dropped), because no offer had them. In realtime use each is memory taken on the audio thread.
    pub fn parts_made_here(&self) -> usize {
        self.strips.values().fold(self.offered.made_here, |n, strip| n.wrapping_add(strip.clip_fx_made).wrapping_add(strip.taps_made))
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
    main: usize,
    /// How many sends each track has room for the LFE low-pass on.
    lfe: HashMap<TrackId, usize>,
    /// The audio each instrument's sample is, by its place: the engine holds it.
    samples: HashMap<TrackId, usize>,
    /// The outputs of each instrument that reports several.
    outputs: Vec<(TrackId, Vec<OutputBus>)>,
    /// The ones the engine has buffers for, with their channels.
    taps: HashMap<TrackId, Vec<(u8, usize)>>,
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

    /// The outputs of each instrument that reports several, in the order of the tracks.
    pub fn instrument_outs(&self) -> &[(TrackId, Vec<OutputBus>)] {
        &self.outputs
    }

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

    /// How many plugins the engine holds.
    pub fn plugins(&self) -> usize {
        self.slots.len()
    }

    /// The engine may not have taken the last parts' larger tables, rooms for the LFE low-pass and buffers for instrument
    /// outputs: the next ones bring them again.
    pub fn forget_room(&mut self) {
        self.room = Room::default();
        self.lfe.clear();
        self.taps.clear();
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
        let lfe = super::lfe_lowpass_hz(s) > 0.0;
        let needs_lfe = |had: &PartsMaker, t: &Track| lfe && !t.inactive && had.lfe.get(&t.id).is_none_or(|sends| *sends < t.mixer.sends.len());
        if same_engine
            && key == self.key
            && clip_fx == self.clip_fx
            && send_lines_stay
            && outputs == self.room.outputs
            && hosted.is_empty()
            && unload.is_empty()
            && !s.tracks.iter().any(|t| needs_lfe(self, t))
        {
            return None;
        }
        let fresh = PartsMaker::default();
        let had = if same_engine { self } else { &fresh };
        let mut now = PartsMaker { sample_rate, key, room: had.room, ..Default::default() };
        let (mut strips, mut slots, mut widths, mut frozen_feeds) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut new_clip_fx, mut send_lines) = (Vec::new(), Vec::new());
        let main_ch = main_channels(s);
        now.main = main_ch;
        let main = (had.main != main_ch).then(|| vec![vec![0.0; max_block]; main_ch]);
        let (mut new_lfe, mut samples, mut new_taps) = (Vec::new(), Vec::new(), Vec::new());
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            now.tracks.insert(t.id, ch);
            if freeze::frozen_audio(s, t, ch).is_some() {
                frozen_feeds.push((t.id, freeze::feeds(s, t.id)));
            }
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
            let made_lfe = needs_lfe(had, t).then(|| {
                let mut feeds = LfeFeeds::new();
                feeds.prepare(t.mixer.sends.len(), max_block);
                feeds
            });
            if let Some(sends) = made_lfe.as_ref().map(|f| f.sends.len()).or_else(|| had.lfe.get(&t.id).copied().filter(|_| had_ch.is_some())) {
                now.lfe.insert(t.id, sends);
            }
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
            let audio = t.instrument.as_ref().and_then(|i| i.sample).and_then(|id| s.pool.get(id));
            if let Some(audio) = audio {
                let place = Arc::as_ptr(audio) as usize;
                now.samples.insert(t.id, place);
                let same_plugin = had.slots.get(&(t.id, INSTRUMENT_SLOT)) == t.instrument.as_ref().map(|i| (i.plugin.clone(), ch.max(2))).as_ref();
                if had.samples.get(&t.id) != Some(&place) || !same_plugin {
                    samples.push((t.id, Arc::clone(audio), sample_source(audio)));
                }
            }
            if had_ch.is_none() {
                let mut strip = Strip::new();
                strip.make_room(ch, max_block);
                strip.plugins.resize_with(t.mixer.inserts.len(), || None);
                if let Some(feeds) = made_lfe {
                    strip.lfe = feeds;
                }
                strips.push((t.id, strip, StripMeter::with_channels(ch)));
            } else if let Some(feeds) = made_lfe {
                new_lfe.push((t.id, feeds));
            }
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(i, x)| Some((i, x.as_ref()?, ch)));
            for (idx, ins, ch) in inserts.chain(t.instrument.as_ref().map(|x| (INSTRUMENT_SLOT, x, ch.max(2)))) {
                let had_it = had.slots.get(&(t.id, idx)).is_some_and(|(id, c)| *id == ins.plugin && *c == ch);
                if !had_it
                    && built_in(idx, ins)
                    && let Some(made) = create_instance_for(&ins.plugin, None, sample_rate, max_block, ch, false)
                {
                    slots.push((t.id, idx, PluginSlot::new(ins, ch, made.plugin)));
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
        let mut order = Vec::new();
        processing_order(s, &mut order);
        let parts = Parts {
            key,
            order,
            strips,
            busses,
            slots,
            rooms: hosted
                .iter()
                .filter_map(|p| Some((p.track, p.slot, SlotRoom::new(insert_for(s, p)?, p.plugin.as_ref(), p.values.clone()))))
                .collect(),
            widths,
            clip_fx: new_clip_fx,
            clip_fx_placed: false,
            send_lines,
            taps: new_taps,
            taps_placed: false,
            larger,
            frozen_feeds,
            // Also the empty ones of the other tracks.
            old_feeds: Vec::with_capacity(now.tracks.len()),
            main,
            lfe: new_lfe,
            // An instrument can go, and another sample come for the same one.
            old_samples: Vec::with_capacity(had.samples.len().saturating_add(samples.len())),
            samples,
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

/// The insert or instrument of `s` that `p` was made for, when it is still there.
fn insert_for<'a>(s: &'a Session, p: &PreparedInstance) -> Option<&'a Insert> {
    let t = s.track(p.track)?;
    let ins = if p.slot == INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(p.slot)?.as_ref() };
    ins.filter(|ins| ins.plugin == p.id)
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
            vcas: Vcas(Vec::with_capacity(tracks)),
            // One per aux at most, also for an aux whose bus is gone.
            aux_fed: Vec::with_capacity(busses.max(tracks)),
            main_outputs: Vec::with_capacity(outputs),
            aux_fed_outputs: Vec::with_capacity(outputs),
            overlaps: Overlaps { spans: Vec::with_capacity(outputs), member: Vec::with_capacity(outputs) },
            folder_solo: FolderSolo::with_room(tracks),
            listen_by_id: Vec::with_capacity(tracks),
            listen_folders: Vec::with_capacity(tracks),
            listen_heard: Vec::with_capacity(tracks),
            listen_seen: Vec::with_capacity(tracks),
            listen_stack: Vec::with_capacity(tracks),
            listen_expanded: Vec::with_capacity(tracks),
            listen_back: [Vec::with_capacity(tracks), Vec::with_capacity(tracks)],
            listen_back_stack: Vec::with_capacity(tracks),
            on_main: Vec::with_capacity(tracks),
            listen_on_main: Vec::with_capacity(tracks),
        })
    }
}
