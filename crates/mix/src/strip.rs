use super::automation::{FaderEnd, Level, SendEnd, apply_gain, fader_ramp, transport_at, trim_level, volume_level};
use super::clips::{ClipFx, clip_fx_params, render_clip, within_lookahead};
use super::instances::{INSTRUMENT_SLOT, PluginFailures, PreparedInstance, create_instance_for, has_state, is_third_party, made_outside};
use super::live_midi::{AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_TAIL_SECS, Audition, LiveMidi, LiveNotes, MidiPorts, midi_thru};
use super::meter::{InsertLevels, InsertReadings, insert_peaks};
use super::midi::{
    Chase, ChaseEvent, ClipNotes, chase_controllers, chase_scratch, midi_offset, release_moved, rtp_delay, schedule_notes, tell_clip_notes,
};
use super::pan::{PanSpec, apply_matrix_span, build_matrix};
use super::param_steps::{run_plugin, step_at};
use super::parts::Offered;
use super::routing::{active_vca, reads_bus};
use super::send_automation::{Clock, SignalAge};
use super::settled::LiveValues;
use super::{
    AutoParam, BusId, ChannelFormat, MAX_CHANNELS, PanLaw, Plugin, Range, Route, SampleSource, Samples, Session, SourceAudio, Track, TrackId,
    TrackKind, Transport, db_to_gain,
};
use soundcraft_dsp::ParamAdmission;
use soundcraft_model::{AutomationLane, INSERT_SLOTS, INSTRUMENT_AUTO_SLOT, SEND_SLOTS};
use std::collections::HashMap;
use std::sync::Arc;

/// A bus: its format and one buffer per channel.
pub(crate) struct BusBuf {
    pub(crate) fmt: ChannelFormat,
    pub(crate) buf: Vec<Vec<f32>>,
    /// Age shared by the routed contributions in this block, or Mixed when they differ.
    pub(crate) age: SignalAge,
    /// The same for the Auxes that nothing goes into ([`Strip::resting`]). It counts while nothing else goes into the bus.
    pub(crate) resting_age: SignalAge,
    /// Whether any of them lets sound in: a send that its mute lane holds shut doesn't.
    pub(crate) fed: bool,
}

impl BusBuf {
    /// The buffers, their format and the notes on how late their sound is, borrowed apart.
    pub(crate) fn parts(&mut self) -> (&mut [Vec<f32>], ChannelFormat, BusAge<'_>) {
        let age = BusAge { age: &mut self.age, resting_age: &mut self.resting_age, fed: &mut self.fed };
        (self.buf.as_mut_slice(), self.fmt, age)
    }
}

/// [`BusBuf`]'s notes on how late its sound is.
pub(crate) struct BusAge<'a> {
    age: &'a mut SignalAge,
    resting_age: &'a mut SignalAge,
    fed: &'a mut bool,
}

impl BusAge<'_> {
    /// Takes note of how late the sound is that a strip, `resting` or not, puts on the bus, or would if it were `open`.
    pub(crate) fn include(&mut self, age: SignalAge, resting: bool, open: bool) {
        let ages = if resting { &mut self.resting_age } else { &mut self.age };
        ages.include(age);
        *self.fed |= open;
    }
}

impl BusBuf {
    /// Write frames `span` of the bus over what `out` holds there, as a track of `format` hears them.
    pub(crate) fn write_to(&self, out: &mut [Vec<f32>], format: ChannelFormat, span: std::ops::Range<usize>) {
        let (ns, nd) = (self.buf.len(), out.len());
        // A mono bus feeds both sides of a stereo track.
        let duplicate = ns == 1 && nd == 2;
        let unity = ((self.fmt == format && ns == nd) || duplicate) && nd <= MAX_CHANNELS;
        for (i, output) in out.iter_mut().enumerate() {
            let end = span.end.min(output.len());
            let Some(output) = output.get_mut(span.start..end) else { continue };
            // A unity mapping writes the whole span at once. Adding positive zero
            // preserves the signed-zero behavior of the matrix accumulator.
            let input = self.buf.get(if duplicate { 0 } else { i }).filter(|_| unity).and_then(|b| b.get(span.start..)).unwrap_or_default();
            let (head, tail) = output.split_at_mut(output.len().min(input.len()));
            for (y, x) in head.iter_mut().zip(input) {
                *y = 0.0 + *x;
            }
            tail.fill(0.0);
        }
        if !unity {
            let stereo = if ns == 1 { [0.0, 0.0] } else { [-1.0, 1.0] };
            let m = build_matrix(self.fmt, ns, format, nd, &PanSpec { stereo, surround: None }, PanLaw::Minus3);
            apply_matrix_span(&self.buf, span, out, &m, 1.0);
        }
    }
}

/// What the tracks of a block can have as their input: the busses and, once those have rendered, the outputs of the
/// instruments.
#[derive(Clone, Copy)]
pub(crate) struct Feeds<'a> {
    pub(crate) busses: &'a HashMap<BusId, BusBuf>,
    /// The strips that are done. `None` while the instruments still render.
    pub(crate) strips: Option<&'a HashMap<TrackId, Strip>>,
}

impl<'a> Feeds<'a> {
    /// What the input `route` holds in this block.
    pub(crate) fn get(self, route: &Route) -> Option<&'a BusBuf> {
        match route {
            Route::Bus(b) => self.busses.get(b),
            Route::Instrument { track, bus } => self.strips?.get(track)?.tap(*bus).map(|tap| &tap.out),
            _ => None,
        }
    }
}

/// An output of an instrument that a track has as its input. It is a bus that the instrument fills in every block.
pub(crate) struct TappedBus {
    pub(crate) bus: u8,
    pub(crate) out: BusBuf,
    /// Its wait for the slowest track, without the path plan: the tracks that read it wait as for a bus.
    pub(crate) align: DelayLine,
    /// The instrument's own delay. The track's inserts don't add to it.
    pub(crate) latency: usize,
    /// How late `out` is by the delay compensation: what [`MixEngine::bus_latency`] is for a bus.
    pub(crate) late: usize,
}

impl TappedBus {
    /// Silent, with room for blocks of `max_block` frames and for the delays below [`DELAY_ROOM`].
    pub(crate) fn new(bus: u8, channels: usize, max_block: usize) -> Self {
        let mut align = DelayLine::default();
        align.reserve(channels);
        let buf = vec![vec![0.0; max_block]; channels];
        let out = BusBuf { fmt: ChannelFormat::for_channels(channels), buf, age: SignalAge::Empty, resting_age: SignalAge::Empty, fed: false };
        TappedBus { bus, out, align, latency: 0, late: 0 }
    }

    /// Lines the block up: it is `late` frames late from here on.
    pub(crate) fn wait(&mut self, late: usize, frames: usize) {
        let wait = late.saturating_sub(self.latency);
        self.late = late;
        self.align.set(wait, self.out.buf.len());
        self.align.process(&mut self.out.buf, frames);
        self.out.age = self.out.age.delayed(self.align.len);
    }
}

/// The most outputs of an instrument a route can name.
const OUTPUTS: usize = u8::MAX as usize + 1;

/// One unstored parameter an automation lane is driving.
///
/// `param` is an index into `plugin.info().params` (those ids are `'static`, so restoring does
/// not keep the session's `String`); it is the hold's identity, so a lane removed and added again
/// for the same parameter keeps the hold, and a lane on another parameter never takes it over.
/// `last` is the lane target
/// last sent, so a steady lane does not write again. `settled` is the value the plugin reported
/// after that write: a host may clamp or round, and an editor edit is a move away from that
/// settled value, not away from the raw lane target. The value to give back when the lane lets go
/// is the parameter's [`Own`].
pub(crate) struct LaneHold {
    param: usize,
    pub(crate) last: f32,
    pub(crate) settled: f32,
}

/// A parameter's value from before the host first wrote it, by a stored value or by a lane.
/// Nothing in the session stores it.
#[derive(Debug, Clone, Copy, Default)]
enum Own {
    /// The host has not written the parameter: the plugin still has its own value.
    #[default]
    Untouched,
    /// The plugin did not report it then. Kept, so a value the host wrote is never read later and
    /// taken for the plugin's own; nothing is given back.
    Unknown,
    /// Sent back once neither a stored value nor a lane drives the parameter.
    Value(f32),
}

/// What the slot keeps for each of the plugin's parameters.
#[derive(Debug, Clone, Copy, Default)]
struct ParamState {
    own: Own,
    /// Where in `PluginSlot::holds` this parameter's hold is.
    hold: Option<usize>,
    /// Only while `apply_params` collects the lanes: this parameter's first lane is in.
    has_lane: bool,
    /// The stored value the state the plugin was made from holds, until the plugin is sent another.
    in_state: Option<f32>,
    /// What the plugin made of the last value a lane sent over the stored one (third-party plugins).
    /// When it reports another, an edit in its own window moved it off the lane.
    settled: Option<f32>,
    /// The last value the plugin was given for this parameter, restored or chosen; none before any.
    given: Option<f32>,
    /// The host has chosen a value for it: an automated one, or a stored one that changed after the
    /// plugin had one. Until then the plugin has only been given the session's stored value, which
    /// it may skip when it is its own untouched default (`Plugin::admit_restored_param`).
    chosen: bool,
}

/// Stands in `PluginSlot::applied` for a stored key the plugin has no parameter for.
const UNLISTED: usize = usize::MAX;

/// Absolute and relative tolerance for "the plugin already has the lane's value". A plugin that
/// quantizes can sit a hair off what automation sent; an editor move is far larger.
const PARAM_MATCH_TOLERANCE: f32 = 1.0e-6;

pub(crate) struct PluginSlot {
    pub(crate) id: String,
    /// Channel count the plugin was prepared for.
    pub(crate) ch: usize,
    pub(crate) plugin: Box<dyn Plugin>,
    /// The parameter (an index into the plugin's, or [`UNLISTED`]) and the value last pushed for
    /// each stored key, in the insert's parameter-map order. Reserved when the slot is made (see
    /// [`SlotRoom::new`]).
    applied: Vec<(usize, f32)>,
    /// One per parameter of the plugin, by index, made with the slot.
    params: Box<[ParamState]>,
    /// Tells the control thread which stored values the plugin has played with.
    values: Option<Arc<LiveValues>>,
    /// `values` has yet to be told of some.
    untold: bool,
    /// Stored values were sent that the plugin has not played with yet.
    unplayed: bool,
    /// A parameter that lost its stored value may still have to get its own back.
    give_back_due: bool,
    // First retry in the stored map followed by the sorted lane list.
    deferred_target: usize,
    /// Scratch for `apply_params`: indexes of the track's automation lanes for this slot, kept
    /// so the audio thread reuses its allocation.
    lanes: Vec<usize>,
    /// The band an audition holds soloed on this instance, over the stored `solo` (see
    /// [`crate::Audition`]).
    pub(crate) audition: Option<f32>,
    /// The `solo` value last sent to the plugin, by any path, so a change to what it should play
    /// is sent even when the stored map no longer holds `solo` (an older session, or Undo).
    solo_sent: Option<f32>,
    /// Unstored parameters currently under automation, at most one per parameter. Reserved for
    /// every parameter when the slot is made, so the audio thread never grows it: a hold is
    /// pushed only for a parameter that has none, so the length never passes the parameter count.
    pub(crate) holds: Vec<LaneHold>,
    /// The plugin's parameter indexes sorted by id, built with the slot. The audio thread finds a
    /// lane's parameter by binary search instead of scanning every parameter on every block,
    /// including a lane that names a parameter the plugin does not have.
    by_id: Box<[usize]>,
    pub(crate) failed: bool,
    /// A failed plugin is retried once on the next reset; a second failure keeps it out for the
    /// rest of the session, so a plugin that always fails stops oscillating the track's latency
    /// (and the compensation reallocations that go with it) on every stop or seek (#919).
    pub(crate) retried: bool,
    /// `process` ran since the last [`Strip::flush_plugins`], which then leaves this slot alone:
    /// that call answered the plugin's request, and a flush would take it out of processing.
    processed: bool,
    /// The last block went past the plugin (bypassed, inactive or failed), so what it still holds is
    /// old sound. See [`PluginSlot::plays`].
    skipped: bool,
    /// The strip starts too (`Strip::started`), so the values the plugin gets in the next processing pass
    /// ([`apply_params`]) are where it starts from. Finding its latency (`note_insert_latency`) sends
    /// values too, but reads them on an earlier clock, so it leaves the start to that pass.
    pub(crate) starting: bool,
    /// The plugin has not yet been given all the stored values once: those it gets until then are
    /// restored, not chosen (see [`ParamState::chosen`]).
    restoring: bool,
    /// The pool audio last handed to the plugin with `load_impulse` (effects that play an impulse
    /// response).
    pub(crate) impulse: Option<Arc<SourceAudio>>,
}

/// What a [`PluginSlot`] keeps in memory next to its plugin. Made on the control thread when it can be, and handed
/// back there when the slot goes ([`crate::parts`]).
pub(crate) struct SlotRoom {
    pub(crate) id: String,
    applied: Vec<(usize, f32)>,
    params: Box<[ParamState]>,
    lanes: Vec<usize>,
    holds: Vec<LaneHold>,
    by_id: Box<[usize]>,
    impulse: Option<Arc<SourceAudio>>,
    /// See [`PreparedInstance::values`].
    pub(crate) values: Option<Arc<LiveValues>>,
}

impl SlotRoom {
    /// Room for every parameter of the plugin plus all keys `ins` stores: an old session, or one
    /// made with another version of the plugin, can store keys it no longer has, and every
    /// parameter it does have can still be added to those while the slot plays. The audio thread
    /// works within this room (see `apply_values` and `apply_params`).
    /// What is known from `values` of the stored values the plugin has from its state, and of its own
    /// values for them, goes along.
    pub(crate) fn new(ins: &soundcraft_model::Insert, plugin: &dyn Plugin, values: Option<Arc<LiveValues>>) -> Self {
        let params = &plugin.info().params;
        let room = params.len().saturating_add(ins.params.len());
        let id_at = |i: usize| params.get(i).map_or("", |p| p.id);
        let mut by_id: Vec<usize> = (0..params.len()).collect();
        by_id.sort_by(|&a, &b| id_at(a).cmp(id_at(b)));
        let mut states = vec![ParamState::default(); params.len()].into_boxed_slice();
        if let Some(values) = &values {
            for (i, state) in states.iter_mut().enumerate() {
                if let Some((_, v)) = values.in_state.iter().find(|(id, _)| id == id_at(i)) {
                    (state.in_state, state.given) = (Some(*v), Some(*v));
                }
                if let Some((_, v)) = values.own_before.iter().find(|(id, _)| *id == id_at(i)) {
                    state.own = Own::Value(*v);
                }
            }
        }
        SlotRoom {
            id: ins.plugin.clone(),
            // A first change of a parameter and a first automation lane come during playback.
            applied: Vec::with_capacity(room),
            params: states,
            lanes: Vec::with_capacity(room),
            holds: Vec::with_capacity(params.len()),
            by_id: by_id.into_boxed_slice(),
            impulse: None,
            values,
        }
    }
}

impl PluginSlot {
    /// Processes a block with the slot's plugin and notes that it did.
    pub(crate) fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.processed = true;
        self.plugin.process(io, frames);
    }

    /// Forgets that the value `ins` stores for `id` was sent, so that the next block sends it again.
    pub(crate) fn send_again(&mut self, ins: &soundcraft_model::Insert, id: &str) {
        // `applied` is in the map's order. When it is from another map, the next block sends every value anyway.
        if let Some((_, sent)) = ins.params.keys().position(|k| k == id).and_then(|i| self.applied.get_mut(i)) {
            *sent = f32::NAN;
        }
        if let Some(state) = plugin_param_index(self, id).and_then(|i| self.params.get_mut(i)) {
            state.in_state = None;
        }
    }

    /// Notes the stored value the plugin has played with for a parameter (see [`LiveValues::note`]).
    fn note_played(&self, param: usize, value: Option<f32>) {
        if let Some(values) = &self.values {
            values.note(param, value);
        }
    }

    pub(crate) fn new(ins: &soundcraft_model::Insert, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        let room = SlotRoom::new(ins, plugin.as_ref(), None);
        Self::with_room(room, ch, plugin)
    }

    /// Allocates nothing.
    pub(crate) fn with_room(room: SlotRoom, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        let SlotRoom { id, applied, params, lanes, holds, by_id, impulse, values } = room;
        PluginSlot {
            id,
            ch,
            plugin,
            applied,
            params,
            values,
            untold: false,
            unplayed: false,
            give_back_due: false,
            deferred_target: 0,
            lanes,
            holds,
            by_id,
            audition: None,
            solo_sent: None,
            failed: false,
            retried: false,
            skipped: false,
            processed: false,
            impulse,
            starting: true,
            restoring: true,
        }
    }

    /// The lanes that drove this slot's parameters at the last [`apply_params`].
    pub(crate) fn driving<'a>(&'a self, t: &'a Track) -> impl Iterator<Item = &'a AutomationLane> + Clone {
        driving(&self.lanes, &t.automation)
    }

    /// Whether `ins` processes this block. The first block after some that went past the plugin
    /// starts it from silence: a delay or reverb would otherwise play on with the sound it held
    /// when it was bypassed. A compressor or gate keeps its gain. A hosted one can only be reset as a
    /// whole, which would let it come back wide open, and many aren't filed under Dynamics. So of the
    /// hosted ones only those that say they hold sound are reset.
    pub(crate) fn plays(&mut self, ins: &soundcraft_model::Insert) -> bool {
        use soundcraft_dsp::Category::{Delay, Modulation, Reverb};
        let plays = ins.active && !ins.bypass && !self.failed;
        let back = std::mem::replace(&mut self.skipped, !plays) && plays;
        if back && (!is_third_party(&self.id) || matches!(self.plugin.info().category, Delay | Reverb | Modulation)) {
            self.plugin.resume();
        }
        plays
    }

    /// Whether Bypass alone keeps the plugin from playing: the sound goes past it.
    pub(crate) fn is_bypassed(&self, ins: &soundcraft_model::Insert) -> bool {
        ins.bypass && ins.active && !self.failed
    }

    /// The plugin, and what the slot kept next to it. Frees nothing.
    fn take_apart(self) -> (Box<dyn Plugin>, SlotRoom) {
        let PluginSlot { id, plugin, applied, params, lanes, holds, by_id, impulse, values, .. } = self;
        (plugin, SlotRoom { id, applied, params, lanes, holds, by_id, impulse, values })
    }
}

/// The `lanes` that `order` names and that have breakpoints.
fn driving<'a>(order: &'a [usize], lanes: &'a [AutomationLane]) -> impl Iterator<Item = &'a AutomationLane> + Clone {
    order.iter().filter_map(|&j| lanes.get(j)).filter(|l| !l.points.is_empty())
}

#[cfg(test)]
impl PluginSlot {
    pub(crate) fn test_instance(id: String, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        Self::new(&soundcraft_model::Insert::new(id), ch, plugin)
    }

    /// As if the plugin had been made with these.
    fn take_values(&mut self, values: Arc<LiveValues>) {
        let room = SlotRoom::new(&soundcraft_model::Insert::new(self.id.as_str()), self.plugin.as_ref(), Some(values));
        (self.params, self.values) = (room.params, room.values);
    }

    fn reserve_for(&mut self, ins: &soundcraft_model::Insert) {
        let room = self.params.len().saturating_add(ins.params.len());
        self.applied.reserve(room);
        self.lanes.reserve(room);
    }
}

pub(crate) struct Strip {
    pub(crate) buf: Vec<Vec<f32>>,
    /// Pre-fader copy for pre-fader sends.
    pub(crate) pre: Vec<Vec<f32>>,
    pub(crate) scratch: Vec<f32>,
    /// Where a plugin runs one step of a block in which its automation moves ([`run_plugin`]).
    pub(crate) steps: Vec<Vec<f32>>,
    pub(crate) plugins: Vec<Option<PluginSlot>>,
    pub(crate) instrument: Option<PluginSlot>,
    /// The pool audio handed to the instrument with `set_sample` (sample-playing instruments).
    pub(crate) sample: Option<Arc<SourceAudio>>,
    /// What the instrument plays it from, held here too so that it is not freed when the instrument lets go of it.
    pub(crate) sample_source: Option<Arc<dyn SampleSource>>,
    /// Preallocated scratch for controller chase.
    chase_events: Vec<ChaseEvent>,
    /// MIDI notes currently sounding on the instrument (channel and pitch), for note-offs at stops/seek.
    pub(crate) held: ClipNotes,
    /// Notes held by live MIDI input.
    pub(crate) live: LiveNotes,
    /// The instrument's next block starts somewhere new: send it the controllers in effect there.
    pub(crate) chase: bool,
    /// Live controllers moved the instrument and were let go: the next block sends it the clips'
    /// controllers again, without striking the notes already sounding (that is `chase`).
    pub(crate) restore_controllers: bool,
    /// The last block played the clips: stopped monitoring has their sustain pedal to let go of.
    pub(crate) clips_played: bool,
    /// How late the clips' MIDI played in the last block that played them: [`midi_offset`] in samples and [`rtp_delay`]
    /// in ticks.
    clips_late: (i64, i64),
    pub(crate) bounce_skip_source: bool,
    pub(crate) bounce_skip_fader: bool,
    pub(crate) muted: bool,
    /// The interface is monitoring this live input. Keep its input meter, skip software routing.
    pub(crate) direct_monitor: bool,
    /// The level of an input the interface plays inside a punch: only the meter shows it.
    pub(crate) input_level: [f32; MAX_CHANNELS],
    /// Reads the track's lanes at the time of the sound its fader gets in this block.
    pub(crate) clock: Clock,
    pub(crate) readings: InsertReadings,
    /// The inserts whose level is measured before and after them, one bit per slot ([`MixEngine::watch_inserts`]).
    pub(crate) watched: u32,
    /// The level the faders ended the previous block on, so a fader move between blocks ramps
    /// across the next block instead of stepping. `None` before the first block.
    pub(crate) fader_db: Option<FaderEnd>,
    /// The same for the fader of each send ([`super::automation::send_fader`]).
    pub(crate) send_faders: [Option<SendEnd>; SEND_SLOTS],
    /// Per-clip effect chains (Clip Effects) and a scratch buffer to render clips into.
    pub(crate) clip_fx: HashMap<u64, ClipFx>,
    /// How many clip effects this strip had to make or drop itself.
    pub(crate) clip_fx_made: usize,
    /// The outputs of the strip's instrument that tracks have as their input, each once.
    pub(crate) tapped: Vec<TappedBus>,
    /// The outputs switched on at the instrument, in order.
    tap_active: Vec<u8>,
    /// Room to work out the outputs wanted, so that a block allocates nothing.
    tap_wanted: Vec<u8>,
    /// How many buffers for instrument outputs were made while rendering, instead of ahead.
    pub(crate) taps_made: usize,
    /// A block went by since the strip was made, reset or given another number of channels, also when
    /// its track was inactive and had no part in it.
    pub(crate) started: bool,
    clipbuf: Vec<Vec<f32>>,
    /// Total latency of the active inserts (samples).
    pub(crate) latency: usize,
    /// What its plugins' latency is over [`MAX_LATENCY`]: nothing makes up for that part.
    pub(crate) over_limit: usize,
    /// Sample ages of the selected send taps after their actual applied alignment.
    /// How late the sound was that the inserts got in the last block.
    pub(crate) input_age: SignalAge,
    /// How late the sound was that each insert slot got in the last block.
    pub(crate) insert_ages: [SignalAge; INSERT_SLOTS],
    /// How late the sound was that went into an Aux last. It may still play that.
    pub(crate) fed_age: SignalAge,
    /// An Aux that nothing goes into in this block: all it can play is what went in before.
    pub(crate) resting: bool,
    pub(crate) send_pre_age: SignalAge,
    pub(crate) send_post_age: SignalAge,
    /// Delay compensation: align this strip with the slowest one (post- and pre-fader paths),
    /// plus extra delay for direct-to-main outputs so they line up with aux returns.
    pub(crate) align: DelayLine,
    pub(crate) align_pre: DelayLine,
    pub(crate) out_extra: DelayLine,
    /// The output's extra delay while the track may hear its input (`hears`), in place of
    /// `out_extra`: its live input waits only the part it keeps (see `kept_wait`).
    pub(crate) out_kept: AheadLine,
    /// The extra delay of each send slot to the main mix or an output path (see `route_wait`).
    pub(crate) send_extra: Vec<DelayLine>,
    /// Per send slot, as `out_kept` for the output.
    pub(crate) send_kept: Vec<AheadLine>,
    /// The track may hear its input ([`may_hear_input`]), as of the last block: its outputs and
    /// sends then go through `out_kept` / `send_kept`, else through `out_extra` / `send_extra`.
    pub(crate) hears: bool,
    /// This block: when the track's live input reaches the main mix's sum, if it plays there (see
    /// `kept_wait`).
    pub(crate) on_main: Option<usize>,
    /// The last block ended on this track's live input, so its delay lines hold that input: when
    /// the track stops hearing it ([`listens`]), the lines are emptied, the written-ahead ones too
    /// ([`Strip::forget_all_delay`]). A block that ended on its clips leaves this false, so the
    /// clip audio in the lines plays out.
    pub(crate) listening: bool,
    /// The frames of the last block that were this track's live input. A punch edge inside the
    /// block makes it part of the block: those frames play without a wait, the rest lines up
    /// ([`DelayLine::process_around`]).
    pub(crate) heard: std::ops::Range<usize>,
    pub(crate) outbuf: Vec<Vec<f32>>,
    /// The low-passes of this strip's LFE sends, when the session filters them.
    pub(crate) lfe: super::lfe::LfeFeeds,
    pub(crate) failures: PluginFailures,
    /// How loud the strip is on the AFL/PFL listen bus as the last block left it: fading in or out of a solo.
    pub(crate) listen_gain: f32,
    /// An aux's alignment of its pre-fader signal on the listen bus (its pre-fader sends go unaligned).
    pub(crate) listen_align: DelayLine,
    /// Under the path plan ([`crate::path_pdc`]) the strip's own lines don't wait for the main mix: these do,
    /// for the listen bus. Its post-fader signal waits in `listen_post` (into `listen_buf`) and a track's
    /// pre-fader one in `listen_pre` (into `outbuf`), fed in every block of AFL and PFL; `listen_wait` is
    /// how long in this block (`None`: the strip's own alignment lines it up).
    pub(crate) listen_post: DelayLine,
    pub(crate) listen_pre: DelayLine,
    pub(crate) listen_buf: Vec<Vec<f32>>,
    pub(crate) listen_wait: Option<usize>,
    /// Without the path plan, for a track that may hear its input: its input frames wait here, written
    /// ahead as in `out_kept`, as long as its copy on the main mix does (`Listen::tap`), the post-fader
    /// signal in `listen_kept` and the pre-fader one in `listen_kept_pre`, each already at its tap's fade.
    pub(crate) listen_kept: AheadLine,
    pub(crate) listen_kept_pre: AheadLine,
    /// The listen bus took it as an aux in the last block ([`crate::listen`]'s `tap`): it played a bus.
    pub(crate) listen_as_aux: bool,
    /// The listen bus took its monitored input at once in the last block (its mute on the short line).
    pub(crate) listen_at_once: bool,
    /// When its input would reach the main mix's sum, silenced or not (`listen_on_main`), as of the
    /// last block without the path plan.
    pub(crate) listen_on_main: Option<usize>,
    /// How loud the solo leaves the strip (1 heard, 0 muted by it), and the fade it is on.
    pub(crate) solo_gain: f32,
    pub(crate) solo_ramp: Option<(f32, f32)>,
    /// After a solo's fade out, the frames its delays still play of it before the solo mutes the
    /// strip, its post-fader sends included.
    pub(crate) solo_drain: usize,
    /// The tap `listen_gain` is for, and the one fading out after a switch between AFL and PFL.
    pub(crate) listen_mode: Option<crate::ListenMode>,
    pub(crate) listen_old: Option<(crate::ListenMode, f32)>,
    /// What the track plays while it is frozen, instead of its clips and plugins.
    pub(crate) frozen: Option<Arc<SourceAudio>>,
    /// How late the sound in it is.
    pub(crate) frozen_age: SignalAge,
    /// Whether this block plays it ([`crate::freeze::plays_frozen`]).
    pub(crate) plays_frozen: bool,
    /// The tracks a frozen aux was fed by.
    pub(crate) frozen_feeds: Vec<TrackId>,
    /// How late an aux's bus is in this block: a frozen one plays as late, to stay in time.
    pub(crate) bus_latency: usize,
    /// It has played since the engine was reset (a start or a seek).
    pub(crate) running: bool,
    /// It goes over to its frozen audio in the middle of playback: its delay is filled from there.
    pub(crate) joins_frozen: bool,
    /// The latency its plugins had when it went over in the middle of playback: the mix keeps
    /// waiting as long until playback starts anew, or every other track would skip ahead.
    pub(crate) held_latency: usize,
}

/// Most latency delay compensation handles: 2^20 samples, about 22 s at 48 kHz. A strip reports
/// at most this, whatever its plugins claim, so a bogus value can't stall offline renders.
pub(crate) const MAX_LATENCY: usize = 1 << 20;

/// Room a strip's delay-compensation lines have from the start: a latency below this can come,
/// go and change during playback without allocating on the audio thread.
pub(crate) const DELAY_ROOM: usize = 1 << 12;

/// A multichannel delay line (samples). A line with room ([`DelayLine::reserve`]) also takes in
/// what passes while its delay is zero, so a delay that comes up during playback starts from the
/// audio before it instead of a gap. The rings only grow (keeping their contents), so a delay
/// change in the callback moves the read offset instead of reallocating and zeroing.
#[derive(Default)]
pub(crate) struct DelayLine {
    pub(crate) bufs: Vec<Vec<f32>>,
    /// Write position in the rings.
    idx: usize,
    /// Samples written since the line was last cleared, up to the rings' length: a read further
    /// back is silent, whatever the rings hold there.
    held: usize,
    /// Current delay (samples).
    pub(crate) len: usize,
}

impl DelayLine {
    /// Room for delays below [`DELAY_ROOM`] on `ch` channels. Allocates the first time.
    pub(crate) fn reserve(&mut self, ch: usize) {
        self.make_room(DELAY_ROOM, ch);
    }
    pub(crate) fn set(&mut self, len: usize, ch: usize) {
        let len = len.min(MAX_LATENCY);
        self.len = len;
        self.make_room(if len == 0 { 0 } else { len + 1 }, ch);
    }
    fn make_room(&mut self, need: usize, ch: usize) {
        let cap = self.bufs.first().map_or(0, Vec::len);
        if self.bufs.len() != ch {
            self.bufs.resize_with(ch, || vec![0.0; cap]);
        }
        if need > cap {
            let new_cap = need.next_power_of_two().min(MAX_LATENCY + 1);
            let start = self.idx.min(cap);
            for ring in &mut self.bufs {
                let mut grown = Vec::with_capacity(new_cap);
                grown.extend_from_slice(ring.get(start..).unwrap_or(&[]));
                grown.extend_from_slice(ring.get(..start).unwrap_or(&[]));
                grown.resize(new_cap, 0.0);
                *ring = grown;
            }
            self.idx = cap;
        }
    }
    pub(crate) fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.process_span(io, 0..frames);
    }
    /// [`DelayLine::process`], except that frames `live` of the block play as they are: a
    /// monitored input heard without a wait in a block that a punch edge splits. The line forgets
    /// them and all before them, so they never play a second time, and the frames after them
    /// start from silence (the track's own audio from there waits, as after a punch-out on a block
    /// edge). An empty `live` is [`DelayLine::process`]. No allocation.
    pub(crate) fn process_around(&mut self, io: &mut [Vec<f32>], frames: usize, live: std::ops::Range<usize>) {
        if live.is_empty() {
            self.process(io, frames);
            return;
        }
        self.process_span(io, 0..live.start.min(frames));
        self.clear();
        self.process_span(io, live.end.min(frames)..frames);
    }
    /// Delay frames `span` of `io`, as the next frames to come through the line.
    fn process_span(&mut self, io: &mut [Vec<f32>], span: std::ops::Range<usize>) {
        let frames = span.len();
        if frames == 0 {
            return;
        }
        if self.len == 0 {
            self.pass_span(io, span);
            return;
        }
        let start = self.idx;
        let mut end = start;
        for (c, ch) in io.iter_mut().enumerate() {
            let Some(ring) = self.bufs.get_mut(c) else { continue };
            let cap = ring.len();
            if cap <= self.len {
                continue;
            }
            let silent = self.len.saturating_sub(self.held);
            let mut i = start % cap;
            for (k, x) in ch.iter_mut().take(span.end).skip(span.start).enumerate() {
                if let Some(w) = ring.get_mut(i) {
                    *w = *x;
                }
                if let Some(r) = ring.get((i + cap - self.len) % cap) {
                    *x = if k < silent { 0.0 } else { *r };
                }
                i += 1;
                if i >= cap {
                    i = 0;
                }
            }
            end = i;
        }
        self.idx = end;
        self.hold(frames);
    }
    /// Take in frames `span` of `io` without delaying them (a zero delay). Nothing to do for a
    /// line without room.
    fn pass_span(&mut self, io: &[Vec<f32>], span: std::ops::Range<usize>) {
        let frames = span.len();
        let start = self.idx;
        let mut end = start;
        for (ring, ch) in self.bufs.iter_mut().zip(io) {
            let cap = ring.len();
            if cap == 0 {
                continue;
            }
            let mut i = start % cap;
            let part = ch.get(span.start.min(ch.len())..span.end.min(ch.len())).unwrap_or(&[]);
            for part in part.chunks(cap) {
                let (tail, head) = part.split_at(part.len().min(cap - i));
                if let Some(w) = ring.get_mut(i..i + tail.len()) {
                    w.copy_from_slice(tail);
                }
                if let Some(w) = ring.get_mut(..head.len()) {
                    w.copy_from_slice(head);
                }
                i = (i + part.len()) % cap;
            }
            end = i;
        }
        self.idx = end;
        self.hold(frames);
    }
    fn hold(&mut self, frames: usize) {
        self.held = self.held.saturating_add(frames).min(self.bufs.first().map_or(0, Vec::len));
    }
    /// Forget what the line holds. Costs nothing however long the rings are.
    pub(crate) fn clear(&mut self) {
        self.held = 0;
    }
    /// How many of the latest input frames the line still holds.
    pub(crate) fn held(&self) -> usize {
        self.held
    }
    /// Copy `frames` of the input that came `back` frames before the newest, oldest first, into `dst`
    /// (each channel is cleared first). Frames older than what the line holds are silent, the rest
    /// come through. Stays within what `dst` has room for.
    pub(crate) fn read_back(&self, dst: &mut [Vec<f32>], back: usize, frames: usize) {
        for (ring, out) in self.bufs.iter().zip(dst) {
            out.clear();
            let cap = ring.len();
            if cap == 0 || frames > back {
                out.resize(frames, 0.0);
                continue;
            }
            let lost = back.saturating_sub(self.held.min(cap)).min(frames);
            let (back, frames) = (back - lost, frames - lost);
            out.resize(lost, 0.0);
            if frames == 0 {
                continue;
            }
            let start = (self.idx % cap + cap - back) % cap;
            let first = frames.min(cap - start);
            out.extend_from_slice(ring.get(start..start + first).unwrap_or(&[]));
            out.extend_from_slice(ring.get(..frames - first).unwrap_or(&[]));
        }
    }

    /// Raises what the line holds to at least `value`, all the way back: what it would play next is
    /// never lower. No allocation.
    pub(crate) fn raise_to(&mut self, value: f32) {
        for ring in &mut self.bufs {
            ring.iter_mut().for_each(|x| *x = x.max(value));
        }
        self.held = self.len.max(self.held);
    }

    /// Replaces what the line holds with what `past` writes: the `len` samples before this block,
    /// into silent buffers.
    fn refill(&mut self, past: impl FnOnce(&mut [Vec<f32>], usize)) {
        for ring in &mut self.bufs {
            ring.iter_mut().take(self.len).for_each(|x| *x = 0.0);
        }
        if self.len > 0 {
            past(&mut self.bufs, self.len);
        }
        self.idx = self.len;
        self.held = self.len;
    }

    /// Whether it has rings to hold anything in.
    pub(crate) fn has_rings(&self) -> bool {
        self.bufs.first().is_some_and(|ring| !ring.is_empty())
    }

    /// Whether [`DelayLine::reserve`] finds its room on `ch` channels made.
    pub(crate) fn has_room(&self, ch: usize) -> bool {
        self.bufs.len() == ch && self.has_rings()
    }

    /// Goes on in the rings of `other`, empty ones for another number of channels, with what this line holds. Rings
    /// that grew stay: `reserve` gives them the channels then. Allocates and frees nothing.
    pub(crate) fn move_to(&mut self, other: &mut DelayLine) {
        let ring = |line: &DelayLine| line.bufs.first().map_or(0, Vec::len);
        if ring(self) != ring(other) {
            return;
        }
        for (mine, theirs) in self.bufs.iter_mut().zip(&mut other.bufs) {
            std::mem::swap(mine, theirs);
        }
        std::mem::swap(&mut self.bufs, &mut other.bufs);
    }
    /// What channel `ring` of the line plays `j` frames from now (below its delay), as
    /// [`DelayLine::process`] would.
    fn coming(&self, ring: &[f32], j: usize) -> f32 {
        let cap = ring.len();
        if cap <= self.len || j < self.len.saturating_sub(self.held) {
            return 0.0;
        }
        ring.get((self.idx + cap + j - self.len) % cap).copied().unwrap_or(0.0)
    }
    /// Make the next `len` frames the line plays (its delay) `next(channel, frame)`.
    fn load(&mut self, len: usize, mut next: impl FnMut(usize, usize) -> Option<f32>) {
        for (c, ring) in self.bufs.iter_mut().enumerate() {
            let cap = ring.len();
            if cap <= len {
                continue;
            }
            for j in 0..len {
                let x = next(c, j).unwrap_or(0.0);
                if let Some(w) = ring.get_mut((self.idx + cap + j - len) % cap) {
                    *w = x;
                }
            }
        }
        let cap = self.bufs.first().map_or(0, Vec::len);
        self.held = self.held.max(len).min(cap);
    }
}

/// A pair of delay lines for each send of a track, as [`Strip::send_extra`] and [`Strip::send_kept`].
#[derive(Default)]
pub(crate) struct SendLines {
    pub(crate) extra: Vec<DelayLine>,
    pub(crate) kept: Vec<AheadLine>,
}

/// The delay line of an output or send of a track that may hear its live input. Each frame is
/// written ahead, to the slot it is to be played from: what the track plays waits the route's
/// whole delay, its live input only the part it keeps (`kept_wait`). A slot is emptied as it is
/// played. A change of either delay, or the input starting or stopping, only moves where new frames
/// go: nothing written plays twice. Where new frames land on frames not played yet, the new ones
/// are kept and the older dropped (as the clip is dropped at a punch-in); where nothing lands,
/// there is silence.
#[derive(Default)]
pub(crate) struct AheadLine {
    pub(crate) bufs: Vec<Vec<f32>>,
    /// Ring index of the next frame to play.
    now: usize,
    /// How many slots from `now` may hold something.
    reach: usize,
}

impl AheadLine {
    /// Room for delays below [`DELAY_ROOM`] on `ch` channels. Allocates the first time.
    pub(crate) fn reserve(&mut self, ch: usize) {
        self.make_room(DELAY_ROOM, ch);
    }
    fn make_room(&mut self, need: usize, ch: usize) {
        let cap = self.bufs.first().map_or(0, Vec::len);
        if self.bufs.len() != ch {
            self.bufs.resize_with(ch, || vec![0.0; cap]);
        }
        if need > cap {
            let new_cap = need.next_power_of_two().min(MAX_LATENCY + 1);
            let start = self.now.min(cap);
            for ring in &mut self.bufs {
                let mut grown = Vec::with_capacity(new_cap);
                grown.extend_from_slice(ring.get(start..).unwrap_or(&[]));
                grown.extend_from_slice(ring.get(..start).unwrap_or(&[]));
                grown.resize(new_cap, 0.0);
                *ring = grown;
            }
            self.now = 0;
        }
    }
    /// Nothing written is waiting to play.
    pub(crate) fn is_empty(&self) -> bool {
        self.reach == 0
    }
    /// Whether it has rings to hold anything in.
    pub(crate) fn has_rings(&self) -> bool {
        self.bufs.first().is_some_and(|ring| !ring.is_empty())
    }
    /// Whether [`AheadLine::reserve`] finds its room on `ch` channels made.
    pub(crate) fn has_room(&self, ch: usize) -> bool {
        self.bufs.len() == ch && self.has_rings()
    }
    /// As [`DelayLine::move_to`]: goes on in the rings of `other`, empty ones for another number of
    /// channels, with what this line holds. Allocates and frees nothing.
    pub(crate) fn move_to(&mut self, other: &mut AheadLine) {
        let ring = |line: &AheadLine| line.bufs.first().map_or(0, Vec::len);
        if ring(self) != ring(other) {
            return;
        }
        for (mine, theirs) in self.bufs.iter_mut().zip(&mut other.bufs) {
            std::mem::swap(mine, theirs);
        }
        std::mem::swap(&mut self.bufs, &mut other.bufs);
    }
    /// Play one block of `io` in place: frames outside `live` come out `wait` frames later, those
    /// in `live` `kept` frames later. No allocation for delays below [`DELAY_ROOM`] once reserved.
    pub(crate) fn process(&mut self, io: &mut [Vec<f32>], frames: usize, live: std::ops::Range<usize>, wait: usize, kept: usize) {
        let (wait, kept) = (wait.min(MAX_LATENCY), kept.min(MAX_LATENCY));
        self.make_room(wait.max(kept) + 1, io.len());
        let mut reach = self.reach;
        for (ring, ch) in self.bufs.iter_mut().zip(io.iter_mut()) {
            let cap = ring.len();
            if cap == 0 {
                continue;
            }
            for (i, x) in ch.iter_mut().take(frames).enumerate() {
                let ahead = if live.contains(&i) { kept } else { wait };
                if let Some(w) = ring.get_mut((self.now + i + ahead) % cap) {
                    *w = *x;
                }
                reach = reach.max(i + ahead + 1);
                if let Some(r) = ring.get_mut((self.now + i) % cap) {
                    *x = std::mem::take(r);
                }
            }
        }
        let cap = self.bufs.first().map_or(0, Vec::len).max(1);
        self.now = (self.now + frames) % cap;
        self.reach = reach.saturating_sub(frames);
    }
    /// As [`AheadLine::process`] with only the frames in `live` written, `kept` frames later; every
    /// frame of `io` becomes what the line plays then (silence where nothing landed). For a tap that
    /// takes the other frames elsewhere.
    pub(crate) fn process_only(&mut self, io: &mut [Vec<f32>], frames: usize, live: std::ops::Range<usize>, kept: usize) {
        let kept = kept.min(MAX_LATENCY);
        self.make_room(kept + 1, io.len());
        let mut reach = self.reach;
        for (ring, ch) in self.bufs.iter_mut().zip(io.iter_mut()) {
            let cap = ring.len();
            if cap == 0 {
                continue;
            }
            for (i, x) in ch.iter_mut().take(frames).enumerate() {
                if live.contains(&i) {
                    if let Some(w) = ring.get_mut((self.now + i + kept) % cap) {
                        *w = *x;
                    }
                    reach = reach.max(i + kept + 1);
                }
                *x = ring.get_mut((self.now + i) % cap).map_or(0.0, std::mem::take);
            }
        }
        let cap = self.bufs.first().map_or(0, Vec::len).max(1);
        self.now = (self.now + frames) % cap;
        self.reach = reach.saturating_sub(frames);
    }
    /// Empty it: nothing written plays. Costs what it holds, at most its delay.
    pub(crate) fn clear(&mut self) {
        for ring in &mut self.bufs {
            let cap = ring.len();
            for k in 0..self.reach.min(cap) {
                if let Some(x) = ring.get_mut((self.now + k) % cap) {
                    *x = 0.0;
                }
            }
        }
        self.reach = 0;
    }
    /// Take over what `line` would play in its next frames (its delay), and empty `line`: the track
    /// starts to be able to hear its input. Nothing is lost or played twice. With nothing to take
    /// (no delay), it takes no memory either.
    pub(crate) fn take_from(&mut self, line: &mut DelayLine) {
        self.clear();
        let len = line.len;
        if len == 0 {
            line.clear();
            return;
        }
        self.make_room(len + 1, line.bufs.len());
        for (ring, from) in self.bufs.iter_mut().zip(&line.bufs) {
            let cap = ring.len();
            for j in 0..len {
                if let Some(w) = ring.get_mut((self.now + j) % cap) {
                    *w = line.coming(from, j);
                }
            }
        }
        self.reach = len;
        line.clear();
    }
    /// Hand what it would play in the next `len` frames to `line` (set to that delay), and empty
    /// itself: the track can no longer hear its input. Nothing plays twice; what it holds beyond
    /// `len` (written for a longer wait) is dropped, and with no delay all of it, taking no memory.
    pub(crate) fn hand_to(&mut self, line: &mut DelayLine, len: usize) {
        if len == 0 {
            line.len = 0;
            line.clear();
            self.clear();
            return;
        }
        let ch = self.bufs.len();
        line.set(len, ch);
        // The line caps its delay at `MAX_LATENCY`: load that, not the wait it was asked for.
        let len = line.len;
        line.load(len, |c, j| {
            let ring = self.bufs.get_mut(c)?;
            let cap = ring.len();
            if cap == 0 || j >= self.reach {
                return Some(0.0);
            }
            ring.get_mut((self.now + j) % cap).map(std::mem::take)
        });
        self.clear();
    }
}

impl Strip {
    /// Its plugins delay it by `total` samples: at most [`MAX_LATENCY`] of them count, and the rest is noted.
    fn set_latency(&mut self, total: usize) {
        self.latency = total.min(MAX_LATENCY);
        self.over_limit = total - self.latency;
    }

    /// Lets the instrument and the inserts that asked for it apply their own parameter changes
    /// (`Plugin::flush`), except those processed since the last call. A failed slot (until a reset
    /// retries it, #919) is out of the signal path, so it is skipped here too.
    pub(crate) fn flush_plugins(&mut self) {
        for slot in self.instrument.iter_mut().chain(self.plugins.iter_mut().flatten()) {
            // Taken first: the mark is cleared for failed slots too.
            if !std::mem::take(&mut slot.processed) && !slot.failed {
                slot.plugin.flush();
            }
        }
    }

    /// Sends the stored parameter values of `t`'s hosted (third-party) inserts, as automation has
    /// them at `pos`, to their plugins where they changed since the last send, processed or not.
    /// Built-in inserts are left out: they have no editor of their own to reconcile and get their
    /// values when they render, at the position they play from (a reset in between snaps their
    /// smoothers to the last value sent).
    pub(crate) fn apply_insert_params(&mut self, t: &Track, pos: Samples) {
        for (i, (ins, slot)) in t.mixer.inserts.iter().zip(self.plugins.iter_mut()).enumerate() {
            if let (Some(ins), Some(slot)) = (ins, slot)
                && !slot.failed
                && is_third_party(&slot.id)
            {
                apply_params(slot, ins, t, i, pos);
            }
        }
    }

    /// The track starts playing its frozen audio: its plugins stop here, so they start afresh when
    /// they are used again, the clips' notes held there struck anew.
    pub(crate) fn rest_plugins(&mut self) {
        for p in self.plugins.iter_mut().flatten().chain(self.instrument.as_mut()) {
            p.plugin.all_notes_off();
            p.plugin.reset();
        }
        self.clip_fx.values_mut().for_each(ClipFx::reset);
        self.held.clear();
        self.live.clear();
        self.chase = true;
    }

    /// The next block doesn't follow on the last one, so a fader moved meanwhile starts at its new level, instead of ramping to it.
    pub(crate) fn forget_faders(&mut self) {
        self.fader_db = None;
        self.send_faders = [None; SEND_SLOTS];
    }

    /// Off the listen bus, with no fade going: a strip left out of the blocks, or one the next block
    /// takes as it is (after a reset).
    pub(crate) fn forget_listen(&mut self) {
        (self.listen_gain, self.listen_mode, self.listen_old) = (0.0, None, None);
    }

    /// The whole last block was live input, so it skipped delay compensation, all but the wait for
    /// the master inserts on a path that shares the main mix's channels (`kept_wait`).
    pub(crate) fn heard_whole_block(&self) -> bool {
        self.listening && self.heard.start == 0
    }

    /// Empty the delay-compensation lines (no allocation), so what they hold is never played: the live input of a track that stopped hearing it.
    /// Nothing that came in late is left then.
    pub(crate) fn forget_delay(&mut self) {
        (self.input_age, self.fed_age) = (SignalAge::Known(0), SignalAge::Known(0));
        self.align.clear();
        self.align_pre.clear();
        self.out_extra.clear();
        self.listen_align.clear();
        self.listen_post.clear();
        self.listen_pre.clear();
        self.send_extra.iter_mut().for_each(DelayLine::clear);
    }

    /// [`Strip::forget_delay`], and what the lines of a track that may hear its input hold too:
    /// the track stops hearing its input, rendering stops, or the track leaves the blocks. Costs
    /// what they hold.
    pub(crate) fn forget_all_delay(&mut self) {
        self.forget_delay();
        self.out_kept.clear();
        self.send_kept.iter_mut().for_each(AheadLine::clear);
        self.listen_kept.clear();
        self.listen_kept_pre.clear();
        self.tapped.iter_mut().for_each(|tap| tap.align.clear());
    }

    /// The instrument's output `bus`, when a track has it as its input.
    pub(crate) fn tap(&self, bus: u8) -> Option<&TappedBus> {
        self.tapped.iter().find(|tap| tap.bus == bus)
    }

    /// The instrument is another one, or was prepared again: its extra outputs are off. The next block switches on the
    /// ones that tracks have as their input. Their buffers stay, silent. Allocates and frees nothing.
    pub(crate) fn forget_taps(&mut self) {
        for tap in &mut self.tapped {
            tap.out.buf.iter_mut().for_each(|c| c.fill(0.0));
            tap.align.clear();
            (tap.latency, tap.late, tap.out.age, tap.out.fed) = (0, 0, SignalAge::Empty, false);
        }
        self.tap_active.clear();
    }

    /// Every buffer a block of `mb` frames in `ch` channels needs, also those a pre-fader send or delay compensation
    /// would first need during playback.
    pub(crate) fn make_room(&mut self, ch: usize, mb: usize) {
        self.buf = vec![vec![0.0; mb]; ch];
        self.clipbuf = vec![vec![0.0; mb]; ch];
        self.steps = super::param_steps::room(ch);
        self.scratch.resize(self.scratch.len().max(mb), 0.0);
        for copies in [&mut self.pre, &mut self.outbuf, &mut self.listen_buf] {
            copies.clear();
            copies.resize_with(ch, || Vec::with_capacity(mb));
        }
        for line in [&mut self.align, &mut self.align_pre, &mut self.out_extra, &mut self.listen_align, &mut self.listen_post, &mut self.listen_pre] {
            line.reserve(ch);
        }
        self.out_kept.reserve(ch);
        self.listen_kept.reserve(ch);
        self.listen_kept_pre.reserve(ch);
    }

    /// A pair of delay lines (`send_extra`, `send_kept`) for each send of `t`, with room where the send may wait
    /// ([`crate::send_room`]). Returns whether any of it had to be made.
    pub(crate) fn fit_send_lines(&mut self, t: &Track, ch: usize) -> bool {
        let sends = t.mixer.sends.len();
        let mut made = self.send_extra.len() != sends || self.send_kept.len() != sends;
        if made {
            self.send_extra.resize_with(sends, DelayLine::default);
            self.send_kept.resize_with(sends, AheadLine::default);
        }
        for ((line, kept), send) in self.send_extra.iter_mut().zip(&mut self.send_kept).zip(&t.mixer.sends) {
            let (waits, keeps) = crate::send_room(t, send);
            if waits {
                made |= !line.has_room(ch);
                line.reserve(ch);
            }
            if keeps {
                made |= !kept.has_room(ch);
                kept.reserve(ch);
            }
        }
        made
    }

    /// Goes on with `lines`, a pair per send, in place of its own: a send that had one keeps what it holds. Leaves its
    /// own there. Allocates and frees nothing.
    pub(crate) fn take_send_lines(&mut self, lines: &mut SendLines, ch: usize) {
        for (own, new) in self.send_extra.iter_mut().zip(lines.extra.iter_mut()) {
            if own.has_rings() {
                if !own.has_room(ch) {
                    own.move_to(new);
                }
                std::mem::swap(own, new);
            }
        }
        for (own, new) in self.send_kept.iter_mut().zip(lines.kept.iter_mut()) {
            if own.has_rings() {
                if !own.has_room(ch) {
                    own.move_to(new);
                }
                std::mem::swap(own, new);
            }
        }
        std::mem::swap(&mut self.send_extra, &mut lines.extra);
        std::mem::swap(&mut self.send_kept, &mut lines.kept);
    }

    /// Takes the buffers of `room`, a strip made for another number of channels, and leaves it its own. Allocates and
    /// frees nothing.
    pub(crate) fn move_to(&mut self, room: &mut Strip) {
        std::mem::swap(&mut self.buf, &mut room.buf);
        std::mem::swap(&mut self.clipbuf, &mut room.clipbuf);
        std::mem::swap(&mut self.pre, &mut room.pre);
        std::mem::swap(&mut self.outbuf, &mut room.outbuf);
        std::mem::swap(&mut self.steps, &mut room.steps);
        self.align.move_to(&mut room.align);
        self.align_pre.move_to(&mut room.align_pre);
        self.out_extra.move_to(&mut room.out_extra);
        self.listen_align.move_to(&mut room.listen_align);
        self.listen_post.move_to(&mut room.listen_post);
        self.listen_pre.move_to(&mut room.listen_pre);
        std::mem::swap(&mut self.listen_buf, &mut room.listen_buf);
        self.out_kept.move_to(&mut room.out_kept);
        self.listen_kept.move_to(&mut room.listen_kept);
        self.listen_kept_pre.move_to(&mut room.listen_kept_pre);
        self.lfe.move_to(&mut room.lfe);
    }

    pub(crate) fn new() -> Self {
        Strip {
            buf: Vec::new(),
            pre: Vec::new(),
            scratch: Vec::new(),
            steps: Vec::new(),
            plugins: Vec::new(),
            instrument: None,
            sample: None,
            sample_source: None,
            chase_events: chase_scratch(),
            held: ClipNotes::new(),
            live: LiveNotes::default(),
            chase: true,
            restore_controllers: false,
            clips_played: false,
            clips_late: (0, 0),
            bounce_skip_source: false,
            bounce_skip_fader: false,
            muted: false,
            direct_monitor: false,
            input_level: [0.0; MAX_CHANNELS],
            clock: Clock::from(0),
            readings: InsertReadings::default(),
            watched: 0,
            fader_db: None,
            send_faders: [None; SEND_SLOTS],
            clip_fx: HashMap::new(),
            clip_fx_made: 0,
            tapped: Vec::new(),
            tap_active: Vec::with_capacity(OUTPUTS),
            tap_wanted: Vec::with_capacity(OUTPUTS),
            taps_made: 0,
            started: false,
            clipbuf: Vec::new(),
            latency: 0,
            over_limit: 0,
            input_age: SignalAge::Known(0),
            insert_ages: [SignalAge::Known(0); INSERT_SLOTS],
            fed_age: SignalAge::Known(0),
            resting: false,
            send_pre_age: SignalAge::Known(0),
            send_post_age: SignalAge::Known(0),
            align: DelayLine::default(),
            align_pre: DelayLine::default(),
            out_extra: DelayLine::default(),
            out_kept: AheadLine::default(),
            send_extra: Vec::new(),
            send_kept: Vec::new(),
            hears: false,
            on_main: None,
            listening: false,
            heard: 0..0,
            outbuf: Vec::new(),
            lfe: super::lfe::LfeFeeds::new(),
            failures: PluginFailures::default(),
            listen_gain: 0.0,
            listen_align: DelayLine::default(),
            listen_post: DelayLine::default(),
            listen_pre: DelayLine::default(),
            listen_buf: Vec::new(),
            listen_wait: None,
            listen_kept: AheadLine::default(),
            listen_kept_pre: AheadLine::default(),
            listen_as_aux: false,
            listen_at_once: false,
            listen_on_main: None,
            listen_mode: None,
            listen_old: None,
            solo_gain: 1.0,
            solo_ramp: None,
            solo_drain: 0,
            frozen: None,
            frozen_age: SignalAge::Known(0),
            plays_frozen: false,
            frozen_feeds: Vec::new(),
            bus_latency: 0,
            running: false,
            joins_frozen: false,
            held_latency: 0,
        }
    }
}

/// Where a buffer is and how much room it has. A buffer that grows or is replaced shows up here;
/// memory taken and given back within a block does not.
#[cfg(test)]
pub(crate) fn place<T>(v: &Vec<T>) -> (usize, usize) {
    (v.as_ptr() as usize, v.capacity())
}

#[cfg(test)]
impl Strip {
    /// The [`place`] of the strip's own render buffers. Not the LFE feeds, and not what plugins
    /// and clip effects keep inside.
    pub(crate) fn places(&self) -> Vec<(usize, usize)> {
        let lines = [
            &self.align.bufs,
            &self.align_pre.bufs,
            &self.out_extra.bufs,
            &self.out_kept.bufs,
            &self.listen_kept.bufs,
            &self.listen_kept_pre.bufs,
            &self.listen_align.bufs,
            &self.listen_post.bufs,
            &self.listen_pre.bufs,
        ];
        let planar = [&self.buf, &self.pre, &self.clipbuf, &self.outbuf, &self.listen_buf, &self.steps].into_iter().chain(lines);
        let slots = self.plugins.iter().flatten().chain(&self.instrument);
        let mut out = vec![place(&self.scratch), place(&self.plugins)];
        out.extend(self.held.places());
        out.extend(planar.flat_map(|b| std::iter::once(place(b)).chain(b.iter().map(place))));
        let taps = self.tapped.iter().flat_map(|tap| tap.out.buf.iter().chain(&tap.align.bufs));
        out.extend(taps.map(place));
        out.extend(slots.flat_map(|p| [place(&p.applied), place(&p.lanes), place(&p.holds)]));
        out
    }
}

/// What `sync` needs to fill a slot.
pub(crate) struct SlotCtx<'a> {
    pub(crate) sr: f32,
    pub(crate) mb: usize,
    pub(crate) external: bool,
    /// The engine renders offline: plugins it creates are told so.
    pub(crate) offline: bool,
    pub(crate) session: &'a Session,
    pub(crate) adopt: &'a mut HashMap<(TrackId, usize), PreparedInstance>,
    /// Slots whose new instance the host could not make (see [`crate::MixEngine::unload`]).
    pub(crate) unload: &'a [(TrackId, usize)],
    pub(crate) retired: &'a mut Vec<Box<dyn Plugin>>,
    /// What the control thread made ahead.
    pub(crate) offered: &'a mut Offered,
}

impl SlotCtx<'_> {
    pub(crate) fn retire(&mut self, slot: Option<PluginSlot>) {
        if let Some(s) = slot {
            let (plugin, room) = s.take_apart();
            self.retired.push(plugin);
            self.offered.hand_back_room(room);
        }
    }

    /// True when the host handed over an instance for this slot. It replaces whatever the slot
    /// holds, even an instance of the same plugin: the host made it because it no longer tracks
    /// the old one (it was removed and re-added between two renders), and drives its editor.
    /// A slot the host could not make a new instance for counts too: it is emptied.
    pub(crate) fn waiting(&self, t: TrackId, idx: usize) -> bool {
        self.external && (self.adopt.contains_key(&(t, idx)) || self.unload.contains(&(t, idx)))
    }

    /// A new instance for `ins` on track `track`, slot `idx`, prepared for `ch` channels.
    pub(crate) fn make(&mut self, t: TrackId, idx: usize, ins: &soundcraft_model::Insert, ch: usize) -> Option<PluginSlot> {
        let third = is_third_party(&ins.plugin);
        // The instrument slot's sample is handed over without work (`sync_sample`).
        let outside = third || (idx != INSTRUMENT_SLOT && made_outside(ins));
        let (plugin, values) = if outside && self.external {
            match self.adopt.remove(&(t, idx)) {
                Some(PreparedInstance { id, ch: made_for, plugin, values, .. }) => {
                    let fits = id == ins.plugin && made_for == ch;
                    self.offered.hand_back_name(id);
                    if fits {
                        Some((plugin, values))
                    } else {
                        self.retired.push(plugin);
                        None
                    }
                }
                None => None,
            }
        } else if let Some(slot) = self.offered.slot(t, idx, &ins.plugin, ch) {
            return Some(slot);
        } else {
            self.offered.made_here();
            let state = if has_state(&ins.plugin) { ins.state_bytes() } else { None };
            create_instance_for(&ins.plugin, state.as_deref(), self.sr, self.mb, ch, self.offline).map(|mut n| {
                if third && state.is_some() {
                    n.settle(self.session, t, idx);
                }
                (n.plugin, Some(n.values))
            })
        }?;
        let room = match self.offered.room(t, idx, &ins.plugin, values.as_ref()) {
            Some(room) => room,
            None => {
                self.offered.made_here();
                SlotRoom::new(ins, plugin.as_ref(), values)
            }
        };
        Some(PluginSlot::with_room(room, ch, plugin))
    }
}

/// Source → trim → inserts → (pre-fader copy) → mute/fader for one strip. Independent of other
/// strips except that aux inputs read `busses`, so non-aux strips can run in parallel.
/// Live input routed to monitored tracks.
pub(crate) struct LiveInput<'a> {
    pub(crate) input: &'a [Vec<f32>],
    pub(crate) midi: &'a [LiveMidi],
    pub(crate) ports: Option<&'a MidiPorts>,
    /// Ports whose events were dropped before this block.
    pub(crate) midi_lost: u64,
    /// The editor's auditions for this block, and whether some were dropped before it.
    pub(crate) audition: &'a [Audition],
    pub(crate) audition_lost: bool,
    pub(crate) monitor_only: bool,
    pub(crate) recording: bool,
    /// See [`crate::MixEngine::midi_only`].
    pub(crate) midi_only: bool,
    pub(crate) direct_monitor_available: bool,
    /// Where in the block record-armed tracks hear their input while recording.
    pub(crate) armed_input: ArmedInput,
    /// The position whose audio the track's bus holds in this block, for an audio track that hears one: behind the
    /// block's by the bus's delay compensation. `armed_input` is worked out there too.
    pub(crate) bus_pos: Samples,
}

impl LiveInput<'_> {
    /// Whether record-armed audio tracks may hear their input: while stopped, or in a record pass that records
    /// their audio ([`crate::MixEngine::midi_only`] records none).
    pub(crate) fn armed_listens(&self) -> bool {
        self.monitor_only || (self.recording && !self.midi_only)
    }
}

/// Where in a block record-armed audio tracks hear their input instead of their clips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArmedInput {
    /// Not recording, or a block outside the punch range: they play their clips.
    Clips,
    /// Recording with no punch range: their input for the whole block (silence with Options >
    /// Monitor Input on Record-Enabled Tracks off).
    Input,
    /// A punch range covers frames `from..to` of the block: their input there (silence with
    /// Options > Monitor Input on Record-Enabled Tracks off), their clips around it. The clips (and their clip effects) are rendered across the whole block, so a
    /// clip that spans the punch comes back at the punch-out with its effects up to date.
    Punch { from: usize, to: usize },
}

impl ArmedInput {
    /// Where the block of `frames` at `pos` hears the input: `recording`, into `punch` if any.
    pub(crate) fn of_block(recording: bool, punch: Option<Range>, pos: Samples, frames: usize) -> Self {
        if !recording {
            return Self::Clips;
        }
        let Some(p) = punch else { return Self::Input };
        let at = |x: Samples| usize::try_from(x.saturating_sub(pos).max(0)).unwrap_or(usize::MAX).min(frames);
        let (from, to) = (at(p.start), at(p.end));
        if from < to { Self::Punch { from, to } } else { Self::Clips }
    }
}

/// The block being rendered: where it starts, its length, and whether the solo mutes the strip it is for.
#[derive(Clone, Copy)]
pub(crate) struct Block {
    pub(crate) pos: Samples,
    /// Where the transport was last moved to. `None` while it is stopped.
    pub(crate) start: Option<Samples>,
    pub(crate) frames: usize,
    pub(crate) soloed_out: bool,
    /// The solo mode switched into or out of Solo In Place with this block: a strip whose solo mute
    /// changes with it fades, by these steps a frame (muting, un-muting), instead of stepping.
    pub(crate) solo_ramp: Option<(f32, f32)>,
    /// The strip keeps its pre-fader signal ([`Strip::pre`]) for PFL listening.
    pub(crate) pre_tap: bool,
}

impl Block {
    /// Reads automation at the time of a sound that plugins and buses have made `age` late.
    pub(crate) fn clock(self, age: SignalAge) -> Clock {
        let clock = age.clock(self.pos);
        self.start.map_or(clock.stopped(), |start| clock.not_before(start))
    }
}

fn zero_buf(buf: &mut [Vec<f32>], frames: usize) {
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
}

/// Input monitoring: the track hears its hardware input instead of its clips. With no input
/// (`Route::None`) it hears nothing.
fn monitor_input(t: &Track, strip: &mut Strip, live: &LiveInput<'_>, frames: usize) {
    monitor_input_span(t, strip, live, 0, frames);
}

/// [`monitor_input`] for frames `from..to` of the block only: they hear the input (or, with no
/// input, nothing) in place of what the strip held there. Each frame of the span is written once.
fn monitor_input_span(t: &Track, strip: &mut Strip, live: &LiveInput<'_>, from: usize, to: usize) {
    let first = match &t.mixer.input {
        Route::None | Route::Bus(_) | Route::Instrument { .. } => None,
        Route::Hardware(h) => Some(crate::routing::input_channel(h).unwrap_or(0)),
        _ => Some(0),
    };
    let n_in = live.input.len().max(1);
    for (k, dst) in strip.buf.iter_mut().enumerate() {
        let src = first.and_then(|f| f.checked_add(k)).and_then(|c| live.input.get(c % n_in)).map_or(&[][..], Vec::as_slice);
        for (i, d) in dst.iter_mut().enumerate().take(to).skip(from) {
            *d = src.get(i).copied().unwrap_or(0.0);
        }
    }
}

/// Silence frames `from..to` of the strip's block, in place: no allocation.
fn silence_span(strip: &mut Strip, from: usize, to: usize) {
    for dst in strip.buf.iter_mut() {
        dst.iter_mut().take(to).skip(from).for_each(|d| *d = 0.0);
    }
}

/// Render the audio clips overlapping the block into the strip, through their clip effects, and what still
/// rings in the effects of the clips before it.
fn render_audio_clips(s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
    let Block { pos, frames, .. } = blk;
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    let ringing = strip.clip_fx.values().any(|fx| fx.ringing > 0);
    for clip in t.clips() {
        if clip.muted || !clip.is_audio() {
            continue;
        }
        let playing = clip.range().overlaps(&block);
        if !playing {
            if clip.start >= block.end && clip.start - block.end < crate::stream::STREAM_BLOCK as i64 {
                crate::stream::hint_upcoming(s, clip);
            }
            if !within_lookahead(s, clip, block.end) && !(ringing && strip.clip_fx.get(&clip.id.0).is_some_and(|fx| fx.ringing > 0)) {
                continue;
            }
        }
        match clip_fx_params(s, clip.id.0) {
            None if playing => render_clip(s, clip, pos, frames, &mut strip.buf, &mut strip.scratch),
            None => {}
            Some(params) => {
                let nch = strip.buf.len();
                let new = usize::from(!strip.clip_fx.contains_key(&clip.id.0));
                let fx = strip.clip_fx.entry(clip.id.0).or_insert_with(|| ClipFx::new(s.sample_rate.as_f64() as f32, nch));
                strip.clip_fx_made = strip.clip_fx_made.wrapping_add(new + fx.configure(params));
                if clip.start >= block.end.saturating_add(fx.lookahead()) {
                    continue;
                }
                if strip.clipbuf.len() != nch || strip.clipbuf.first().map_or(0, Vec::len) < frames {
                    strip.clipbuf = vec![vec![0.0; frames.max(strip.scratch.len())]; nch];
                }
                // Where the sound starts there is nothing to glide from. Effects added while the clip plays
                // do glide in. A loop goes on with what the effects hold, as if there were no seam.
                if fx.starting && (!strip.started || clip.start >= pos) {
                    fx.reset();
                }
                fx.starting = false;
                fx.play(s, clip, pos, frames, &mut strip.clipbuf, playing);
                for (d, c) in strip.buf.iter_mut().zip(strip.clipbuf.iter()) {
                    for (x, y) in d.iter_mut().zip(c.iter()).take(frames) {
                        *x += *y;
                    }
                }
            }
        }
    }
}

/// A track plays frames `span` of the bus or instrument output that is its input, in place of what the strip held there.
fn read_bus(t: &Track, strip: &mut Strip, feeds: Feeds<'_>, span: std::ops::Range<usize>) -> SignalAge {
    if let Some(src) = feeds.get(&t.mixer.input) {
        strip.resting = src.age == SignalAge::Empty;
        let input_age = src.age.input(src.resting_age.input(strip.fed_age));
        if src.fed {
            strip.fed_age = input_age;
        }
        let format = strip_format(t, strip.buf.len());
        src.write_to(&mut strip.buf, format, span);
        return input_age;
    }
    silence_span(strip, span.start, span.end);
    // Without an input, it may still play what went in before.
    strip.resting = true;
    strip.fed_age
}

/// An audio track plays the bus that it hears ([`hears_bus`]), or its clips where it records and the block is outside the
/// punch range. Returns the age of what it plays, and whether the block ends on the bus.
fn hear_bus(s: &Session, t: &Track, strip: &mut Strip, feeds: Feeds<'_>, live: &LiveInput<'_>, blk: Block) -> (SignalAge, bool) {
    let always = t.mixer.input_monitor || live.monitor_only;
    let (from, to) = match live.armed_input {
        ArmedInput::Punch { from, to } if !always => (from, to),
        ArmedInput::Clips if !always => (0, 0),
        _ => {
            // Keep streamed clips ready for a punch-out, as for a hardware input.
            if !live.monitor_only {
                render_audio_clips(s, t, strip, blk);
            }
            return (read_bus(t, strip, feeds, 0..blk.frames), true);
        }
    };
    // The clips play as late as the bus is, so that the two meet at the edges of the punch.
    render_audio_clips(s, t, strip, Block { pos: live.bus_pos, ..blk });
    read_bus(t, strip, feeds, from..to);
    // The clip outside the punch still sets the clock downstream, even on an empty bus.
    strip.resting = false;
    let late = u64::try_from(blk.pos.saturating_sub(live.bus_pos)).unwrap_or(0);
    (SignalAge::Known(late), from < to && to == blk.frames)
}

/// Render the track's instrument into the strip.
fn render_instrument(s: &Session, t: &Track, strip: &mut Strip, live: &LiveInput<'_>, blk: Block, transport: &Transport) {
    let Block { pos, frames, .. } = blk;
    if let Some(inst) = strip.instrument.as_mut().filter(|i| !i.failed) {
        // #152: push the instrument's stored parameter values into the live plugin
        // before processing, the same way inserts do below. Without this, the values
        // loaded from a session (or set via `mix.insert_state`) never reach the plugin
        // instance and the rendered audio matches the plugin's defaults — e.g. a saved
        // `level = -12 dB` sounds the same as `level = -6 dB`.
        if let Some(ins) = &t.instrument {
            apply_params(inst, ins, t, INSTRUMENT_SLOT, pos);
        }
        inst.plugin.set_transport(transport);
        // Whether the clips' controller values were sent to the instrument for this block.
        // A start or seek: notes already sounding are struck again too (not when only a live
        // source went away, below; those notes are still held).
        let chase = std::mem::take(&mut strip.chase);
        // A seek sends every channel's controllers again; live controllers that were let go only
        // moved the first channel, where live input plays.
        let restore = std::mem::take(&mut strip.restore_controllers);
        let mut chased = chase || restore;
        // An offset or a Real-Time Properties delay changed while playing moves the clips under the playhead. The notes
        // whose end that skips end before any controllers are sent: a pedal that is down at the new place would hold them.
        let mut moved_from = None;
        if !live.monitor_only {
            let (offset, delay) = (midi_offset(s, t), rtp_delay(s, t.id));
            let before = std::mem::replace(&mut strip.clips_late, (offset, delay));
            if before != (offset, delay) && !chase && strip.clips_played {
                release_moved(s, t, pos, inst, &mut strip.held, &mut strip.live);
                moved_from = Some((pos.saturating_sub(before.0), before.1));
            }
        }
        let restore_live = || if moved_from.is_some() { Chase::RestoreAfterMove } else { Chase::Reset(1) };
        if chased {
            let why = if chase { Chase::Reset(u16::MAX) } else { restore_live() };
            chase_controllers(s, t, pos, inst, &mut strip.chase_events, why, &mut strip.live);
            // What a device still holds (a bend, the mod wheel) goes on top; it won't send it again.
            strip.live.resend_controllers(inst.plugin.as_mut());
        }
        // Apply skipped pedal releases and reconcile the controllers at the new clip position.
        if let Some((played_to, delay)) = moved_from {
            chase_controllers(s, t, pos, inst, &mut strip.chase_events, Chase::Moved(played_to, delay, restore), &mut strip.live);
            strip.live.resend_after_move(inst.plugin.as_mut());
        }
        // Live sources that went away (a port that lost input, an input the track no longer
        // listens to) let go first, before anything of this block reaches the instrument. The
        // clip notes are the ones held when the block starts (told at the end of the last one).
        // When such a source had moved the instrument's controllers and the track still plays
        // live input, nothing else would set them back: the clips' values as they stand at the
        // start of the block, then those of the devices that are still there. The clips' own
        // events of this block come after that, so a controller a clip changes right at the
        // start of the block keeps its new value.
        strip.live.begin_block();
        if midi_thru(s, t) && strip.live.reconcile(t, live.midi_lost, live.ports, inst.plugin.as_mut()) {
            chase_controllers(s, t, pos, inst, &mut strip.chase_events, restore_live(), &mut strip.live);
            strip.live.resend_controllers(inst.plugin.as_mut());
            chased = true;
        }
        // The editor's auditions reach this track whatever it listens to. They sound at the start
        // of the block, so they take or let go of their pitches before the clips' and the live
        // events of the block are weighed against what holds them.
        let tail = (s.sample_rate.as_f64() * AUDITION_TAIL_SECS) as usize;
        let mine = live.audition.iter().filter(|a| a.track == t.id).map(|a| a.event);
        strip.live.audition(inst.plugin.as_mut(), mine, live.audition_lost, frames, tail);
        if !live.monitor_only && !strip.bounce_skip_source {
            schedule_notes(s, t, pos, frames, inst, &mut strip.held, &mut strip.live, chase);
            strip.clips_played = true;
        } else {
            // Stopped: the clips are silent, only live MIDI input plays. Playback that ran to its
            // end left the clips' notes without their note-offs: end them here, except a pitch a
            // live key still holds.
            for (channel, notes) in strip.held.held().iter().enumerate() {
                for note in (0..128u8).filter(|note| notes & (1u128 << note) != 0) {
                    if channel != 0 || !strip.live.holds(note) {
                        inst.plugin.note_off_channel(0, channel as u8, note);
                    }
                }
            }
            strip.held.clear();
            // The clips' sustain pedal goes up too (its own pedal-up will not be played), or the
            // instrument would hold those notes for good. Live input keeps its pedal in
            // `strip.live`, not on the instrument, so keys held live are not released by this.
            // The same after the clips' controllers were sent again while stopped (a live device
            // went away): a pedal the clips hold down there has no pedal-up coming either.
            if std::mem::take(&mut strip.clips_played) || chased {
                let channels = if is_third_party(&inst.id) { 16 } else { 1 };
                for channel in 0..channels {
                    inst.plugin.midi(0, [0xB0 | channel, 64, 0]);
                }
            }
        }
        tell_clip_notes(&strip.held, &mut strip.live);
        if midi_thru(s, t) {
            strip.live.play(t, soundcraft_model::MidiOutput::of(&s.edit, t.id), inst.plugin.as_mut(), live.midi, live.ports, frames);
        } else if strip.live.touched() && strip.live.release(inst.plugin.as_mut()) {
            // Live controllers moved the instrument: the next block sets them from the clips.
            strip.restore_controllers = true;
        }
        forget_moved(inst);
        let max_block = strip.scratch.len().max(frames);
        let made = switch_instrument_outputs(s, t, inst, &mut strip.tapped, &mut strip.tap_active, &mut strip.tap_wanted, max_block);
        strip.taps_made = strip.taps_made.wrapping_add(made);
        let steps = &mut strip.steps;
        let mut run = |inst: &mut PluginSlot, buf: &mut [Vec<f32>]| match &t.instrument {
            Some(ins) => {
                run_plugin(inst, ins, t, INSTRUMENT_SLOT, (pos.into(), frames, transport.playing), buf, steps);
            }
            None => inst.process(buf, frames),
        };
        if strip.buf.len() >= 2 {
            run(inst, &mut strip.buf);
        } else if let Some(c0) = strip.buf.first_mut() {
            // Mono MIDI track: render the instrument in stereo and fold.
            let mut st = [std::mem::take(c0), std::mem::take(&mut strip.scratch)];
            run(inst, &mut st);
            let [a, b] = st;
            *c0 = a;
            strip.scratch = b;
            for (x, y) in c0.iter_mut().zip(strip.scratch.iter()).take(frames) {
                *x = 0.5 * (*x + *y);
            }
        }
        if contain_failure(inst, &mut strip.buf, frames) {
            strip.failures.record(INSTRUMENT_SLOT);
        }
        if tap_instrument_outputs(inst, &mut strip.tapped, frames) {
            strip.failures.record(INSTRUMENT_SLOT);
        }
        // After an audition's tail, a stopped track goes on rendering while its instrument, or the
        // inserts and auxes after it, are still heard, so a long release rings out instead of
        // freezing where it was cut and sounding again with the next audition. When that ends,
        // this block is faded out and the instrument reset.
        if strip.live.auditioning() {
            let peak = strip.tapped.iter().map(|tap| loudest(&tap.out.buf, frames)).fold(loudest(&strip.buf, frames), f32::max);
            let sr = s.sample_rate.as_f64();
            let limits = ((sr * AUDITION_QUIET_SECS) as usize, (sr * AUDITION_RING_CAP_SECS) as usize);
            if strip.live.audition_rendered(!live.monitor_only, peak, frames, limits) {
                let step = 1.0 / frames.max(1) as f32;
                for c in strip.buf.iter_mut().chain(strip.tapped.iter_mut().flat_map(|tap| &mut tap.out.buf)) {
                    for (i, x) in c.iter_mut().take(frames).enumerate() {
                        *x *= 1.0 - i as f32 * step;
                    }
                }
                inst.plugin.all_notes_off();
                inst.plugin.reset();
                // The reset also cleared the controllers: set them again now, as when a live
                // source goes away (the clips' values here, then live input's, a held bend or the
                // mod wheel), and not by a chase in a later block, whose controller reset would
                // undo live input's. Stopped, the clips' pedal is not held (as above).
                // The reset took every channel's controllers, so every channel gets them back.
                chase_controllers(s, t, pos, inst, &mut strip.chase_events, Chase::Reset(u16::MAX), &mut strip.live);
                for channel in 0..if is_third_party(&inst.id) { 16 } else { 1 } {
                    inst.plugin.midi(0, [0xB0 | channel, 64, 0]);
                }
                strip.live.resend_controllers(inst.plugin.as_mut());
            }
        }
    } else {
        strip.forget_taps();
    }
}

/// Switches on the outputs of `inst` that tracks have as their input, and the others off, before it renders the block: an
/// output that is off is silent. The main output, 0, is always on. Returns how many buffers of up to `max_block` frames
/// it had to make, because no offer had brought them ([`Offered::place_taps`]).
fn switch_instrument_outputs(
    s: &Session,
    t: &Track,
    inst: &mut PluginSlot,
    tapped: &mut Vec<TappedBus>,
    active: &mut Vec<u8>,
    wanted: &mut Vec<u8>,
    max_block: usize,
) -> usize {
    let available = inst.plugin.output_buses().len();
    if available == 0 {
        return 0;
    }
    wanted.clear();
    for bus in routed_outputs(s, t.id).filter(|b| usize::from(*b) < available) {
        if !wanted.contains(&bus) {
            wanted.push(bus);
        }
    }
    wanted.sort_unstable();
    if *wanted == *active {
        return 0;
    }
    for &b in active.iter().filter(|b| !wanted.contains(b) && **b > 0) {
        inst.plugin.set_output_bus_active(usize::from(b), false);
    }
    for &b in wanted.iter().filter(|b| !active.contains(b) && **b > 0) {
        inst.plugin.set_output_bus_active(usize::from(b), true);
    }
    active.clone_from(wanted);
    // An output that stays keeps its buffers, or what waits in its delay line would be cut out of what is heard.
    let channels = |bus: u8| inst.plugin.output_buses().get(usize::from(bus)).map_or(1, output_channels);
    tapped.retain(|tap| active.contains(&tap.bus) && tap.out.buf.len() == channels(tap.bus));
    let mut made = 0;
    for &bus in active.iter() {
        if !tapped.iter().any(|tap| tap.bus == bus) {
            tapped.push(TappedBus::new(bus, channels(bus), max_block));
            made += 1;
        }
    }
    made
}

/// The outputs of the instrument on `inst` that tracks have as their input, in no order, some more than once.
pub(crate) fn routed_outputs(s: &Session, inst: TrackId) -> impl Iterator<Item = u8> {
    s.tracks.iter().filter_map(move |o| match &o.mixer.input {
        Route::Instrument { track, bus } if *track == inst => Some(*bus),
        _ => None,
    })
}

/// The channels an instrument output is taken with.
pub(crate) fn output_channels(out: &soundcraft_dsp::OutputBus) -> usize {
    out.channels.clamp(1, MAX_CHANNELS)
}

/// Copies what the plugin has just rendered on its outputs for the tracks that have them as their input. Nothing from
/// one that failed. True when one of these outputs makes it fail.
fn tap_instrument_outputs(inst: &mut PluginSlot, tapped: &mut [TappedBus], frames: usize) -> bool {
    let mut failed = false;
    for tap in tapped.iter_mut() {
        if inst.failed {
            break;
        }
        inst.plugin.tap_output(usize::from(tap.bus), &mut tap.out.buf, frames);
        failed |= contain_failure(inst, &mut tap.out.buf, frames);
        tap.latency = inst.plugin.latency().min(MAX_LATENCY);
        (tap.out.age, tap.out.fed) = (SignalAge::Known(0).delayed(inst.plugin.latency()), true);
    }
    failed
}

/// Runs a hosted instrument on `frames` of silence, at most `max_block` at a time, with the
/// parameters in effect at `pos` and the transport stopped. The caller resets it. Some instruments play
/// at full level only after they processed a little audio; waiting does not help them. Built-in
/// instruments need none of this. True when there was one to run. Allocates.
pub(crate) fn warm_up_instrument(s: &Session, t: &Track, strip: &mut Strip, pos: Samples, frames: usize, max_block: usize) -> bool {
    let Some(inst) = strip.instrument.as_mut().filter(|i| !i.failed && is_third_party(&i.id)) else { return false };
    if let Some(ins) = &t.instrument {
        apply_params(inst, ins, t, INSTRUMENT_SLOT, pos);
    }
    inst.plugin.set_transport(&transport_at(s, pos, false, false));
    let mut silence = vec![vec![0.0f32; max_block]; inst.ch.max(1)];
    let mut left = frames;
    while left > 0 && max_block > 0 {
        let n = left.min(max_block);
        for c in &mut silence {
            c.fill(0.0);
        }
        inst.plugin.process(&mut silence, n);
        left -= n;
    }
    true
}

/// Runs each active hosted insert that the session moves a knob of on `frames` of silence, with the
/// values in effect at `pos` and the transport stopped, and resets it. A plugin comes back from its
/// saved state with its knobs where they were when it was saved, which after playing is where the
/// automation left them. Many glide from there to the first value they get, so the start of a bounce
/// would depend on where playback stopped. Built-in plugins don't come back from a state. True when a
/// latency changed. Allocates.
pub(crate) fn settle_inserts(s: &Session, t: &Track, strip: &mut Strip, pos: Samples, frames: usize, max_block: usize) -> bool {
    let mut changed = false;
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed || !is_third_party(&slot.id) || !moves_knobs(t, ins, i, slot) {
            continue;
        }
        let before = slot.plugin.latency();
        slot.plugin.set_transport(&transport_at(s, pos, false, false));
        let mut silence = vec![vec![0.0f32; max_block]; slot.ch.max(1)];
        let mut left = frames;
        while left > 0 && max_block > 0 {
            let n = left.min(max_block);
            for c in &mut silence {
                c.fill(0.0);
            }
            // Every block: a plugin with more knobs than its queue holds takes them in turns.
            apply_params(slot, ins, t, i, pos);
            slot.plugin.process(&mut silence, n);
            // Some plugins pass a new value on through the main thread.
            slot.plugin.idle();
            left -= n;
        }
        slot.plugin.reset();
        changed |= slot.plugin.latency() != before;
    }
    changed
}

/// Whether the session moves a knob of insert `i` of `t`: a lane drives one, or the insert
/// stores another value than the plugin came back with.
fn moves_knobs(t: &Track, ins: &soundcraft_model::Insert, i: usize, slot: &PluginSlot) -> bool {
    let driven =
        |l: &soundcraft_model::AutomationLane| !l.points.is_empty() && matches!(l.param, AutoParam::Plugin { slot, .. } if usize::from(slot) == i);
    // A value takes a rounding trip through the plugin's own range.
    let moved = |(id, value): (&String, &f32)| slot.plugin.param(id).is_some_and(|now| (now - value).abs() > 1e-4 * value.abs().max(1.0));
    (t.mixer.automation_mode.reads() && t.automation.iter().any(driven)) || ins.params.iter().any(moved)
}

/// The loudest sample of the first `frames` of `buf`.
pub(crate) fn loudest(buf: &[Vec<f32>], frames: usize) -> f32 {
    buf.iter().flat_map(|c| c.iter().take(frames)).fold(0.0f32, |m, x| m.max(x.abs()))
}

/// Whether bit `slot` of a strip's `watched` is set.
pub(crate) fn is_watched(watched: u32, slot: usize) -> bool {
    u32::try_from(slot).ok().and_then(|slot| watched.checked_shr(slot)).is_some_and(|bits| bits & 1 == 1)
}

/// Run the active inserts in order; records their latency, gain reduction and watched levels.
fn run_inserts(t: &Track, strip: &mut Strip, blk: Block, transport: &Transport, input_age: SignalAge) {
    let frames = blk.frames;
    let mut readings = InsertReadings::default();
    let inst_latency = strip.instrument.as_ref().filter(|i| !i.failed).map_or(0, |i| i.plugin.latency());
    let mut latency = inst_latency;
    let mut send_age = input_age.delayed(inst_latency);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        if let Some(age) = strip.insert_ages.get_mut(i) {
            *age = send_age;
        }
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !slot.plays(ins) {
            if is_watched(strip.watched, i) && slot.is_bypassed(ins) {
                readings.note_passed(i, insert_peaks(&strip.buf, frames));
            }
            continue;
        }
        let clock = blk.clock(send_age);
        apply_params(slot, ins, t, i, clock.at(0));
        slot.plugin.set_transport(transport);
        let before = is_watched(strip.watched, i).then(|| insert_peaks(&strip.buf, frames));
        let ran = run_plugin(slot, ins, t, i, (clock, frames, transport.playing), &mut strip.buf, &mut strip.steps);
        if contain_failure(slot, &mut strip.buf, frames) {
            strip.failures.record(i);
            continue;
        }
        if let (Some(before), Some(levels)) = (before, readings.levels.get_mut(i)) {
            *levels = InsertLevels { before, after: insert_peaks(&strip.buf, frames) };
        }
        latency = latency.saturating_add(ran.latency);
        send_age = send_age.delayed(ran.latency);
        readings.note_reduction(i, ran.gain_reduction_db, ran.least_reduction_db);
    }
    strip.readings = readings;
    strip.set_latency(latency);
    strip.input_age = input_age;
    strip.send_pre_age = send_age;
    strip.send_post_age = send_age;
}

/// The levels a strip's fader applies: its volume and that of `vca`, its active VCA Master, and the trim
/// automation (an offset on top of the volume curve).
fn fader_levels<'a>(t: &'a Track, vca: Option<&'a Track>) -> ([Level<'a>; 2], Level<'a>) {
    ([volume_level(t), vca.map_or(Level::Fixed(0.0), volume_level)], trim_level(t))
}

/// Fader gain (volume, trim and VCA automation), read at every sample of the block. `vca` is the active VCA Master:
/// its fader offsets the member's, and its mute mutes the member.
fn apply_fader(t: &Track, vca: Option<&Track>, strip: &mut Strip, frames: usize) {
    let (faders, trim) = fader_levels(t, vca);
    strip.muted |= vca.is_some_and(|v| v.mixer.mute);
    if strip.bounce_skip_fader && !strip.muted {
        return;
    }
    let ramp = fader_ramp(&mut strip.fader_db, faders, strip.clock, frames);
    let levels = if strip.muted {
        [Level::Fixed(-144.0), Level::Fixed(0.0), Level::Fixed(0.0), Level::Fixed(0.0)]
    } else {
        [faders[0], trim, faders[1], ramp]
    };
    apply_gain(&levels, strip.clock, frames, crate::FADER_MAX_DB, &mut strip.buf);
}

/// The mute lane of `t`, when it is read and has points.
fn mute_lane(t: &Track) -> Option<&AutomationLane> {
    t.lane(&AutoParam::Mute).filter(|lane| t.mixer.automation_mode.reads() && !lane.points.is_empty())
}

/// Whether mute automation keeps the track muted all through `range`: its own, or that of its active VCA Master.
/// (The two taking turns isn't looked for.)
pub(crate) fn automation_keeps_muted(t: &Track, vca: Option<&Track>, range: Range) -> bool {
    let last = range.end.saturating_sub(1).max(range.start);
    [mute_lane(t), vca.and_then(mute_lane)].into_iter().flatten().any(|lane| {
        let inside = lane.points.iter().filter(|p| range.start <= p.at && p.at <= last).map(|p| p.value);
        // A lane goes straight from one point to the next, so it is lowest at one of them or an end of the range.
        inside.chain([range.start, last].map(|at| lane.value_at(at, 0.0))).all(|value| value >= 0.5)
    })
}

/// Whether mute automation mutes the track at `at`: its own, or that of its active VCA Master. `None` when neither lane
/// is read and has points.
pub(crate) fn mute_automation_at<'a>(t: &'a Track, vca: Option<&'a Track>) -> Option<impl Fn(Samples) -> bool + 'a> {
    let lanes = [mute_lane(t), vca.and_then(mute_lane)];
    lanes.iter().any(Option::is_some).then_some(move |at| lanes.iter().flatten().any(|lane| lane.value_at(at, 0.0) >= 0.5))
}

/// Track mute automation gates the audio after the fader without splitting processor blocks. The
/// pre-fader tap is taken before the mute, so pre-fader sends keep sending, as with the static mute.
/// Keep the existing curve interpolation, first-lane and mode policy. The lane is read by the
/// fader's clock.
fn gate_mute_automation(t: &Track, vca: Option<&Track>, clock: Clock, frames: usize, buf: &mut [Vec<f32>]) {
    if let Some(muted) = mute_automation_at(t, vca) {
        for i in 0..frames {
            if muted(clock.at(i)) {
                for channel in buf.iter_mut() {
                    if let Some(sample) = channel.get_mut(i) {
                        *sample = 0.0;
                    }
                }
            }
        }
    }
}

/// Whether `t` may be fed its live input: an audio track with its input-monitor switch on, or
/// record-enabled with Options > Monitor Input on Record-Enabled Tracks on when `armed`, while stopped or
/// recording, and an aux or folder on a hardware input always. A punch-out does not change it, so the input heard up to there plays out.
pub(crate) fn listens(s: &Session, t: &Track, armed: bool) -> bool {
    crate::plays_live_input(t)
        || t.kind == TrackKind::Audio && (t.mixer.input_monitor || (t.mixer.record_arm && armed && crate::monitors_armed_input(s)))
}

/// Whether an audio track plays a bus or an instrument's output in this block: its input is one, and it hears its input ([`listens`]).
pub(crate) fn hears_bus(s: &Session, t: &Track, live: &LiveInput<'_>) -> bool {
    super::routing::has_mix_input(t) && listens(s, t, live.armed_listens())
}

/// Whether `t` may hear its live input at all, whatever the transport: [`listens`] for some block.
/// Stable across punch edges, so what such a track keeps of its waits (`kept_wait`) does not move
/// there.
pub(crate) fn may_hear_input(s: &Session, t: &Track) -> bool {
    t.kind == TrackKind::Audio && (t.mixer.input_monitor || (t.mixer.record_arm && crate::monitors_armed_input(s)))
}

pub(crate) fn process_strip(s: &Session, t: &Track, strip: &mut Strip, feeds: Feeds<'_>, live: &LiveInput<'_>, blk: Block) {
    let Block { pos, frames, .. } = blk;
    // An aux or folder initializes the entire strip in read_bus. A frozen track's render is played into a zeroed one.
    if strip.plays_frozen || !reads_bus(t) || crate::plays_live_input(t) {
        zero_buf(&mut strip.buf, frames);
    }
    strip.input_level = [0.0; MAX_CHANNELS];
    let hears_input = t.kind == TrackKind::Audio
        && !live.input.is_empty()
        && (t.mixer.input_monitor
            // Record-enable alone is heard only with Options > Monitor Input on Record-Enabled Tracks (#42).
            || (t.mixer.record_arm && (live.monitor_only || live.armed_input == ArmedInput::Input) && crate::monitors_armed_input(s)));
    // The interface's own monitor mix, where it has one, plays the physical input. Suppress only
    // the software copy of a live input, retaining clip playback around a punch and in Auto Input playback.
    let direct_input = t.kind == TrackKind::Audio
        && live.direct_monitor_available
        && s.edit.flag("options.low_latency_monitoring")
        // A hardware input reaches the interface's own monitor mix; a bus or an instrument does not, and with none the
        // track may still sound (a signal generator among its inserts).
        && !matches!(&t.mixer.input, Route::Bus(_) | Route::Instrument { .. } | Route::Main | Route::None);
    let direct_monitor = hears_input && direct_input;
    // A track that stops hearing its input in software (the option or its monitor switch turned off,
    // the recording pass over, or the interface monitoring it from now on) drops the input its delay
    // compensation still holds, instead of playing it out after the switch. Only when the last block
    // ended on that input: after a pre-roll, post-roll or punch-out the lines hold clip audio, which
    // plays out.
    if strip.listening && (direct_input || !listens(s, t, live.armed_listens())) {
        strip.forget_all_delay();
    }
    if direct_monitor && !strip.direct_monitor {
        strip.forget_all_delay();
        // A fader or send moved until SoundCraft plays the input again starts at its new level.
        strip.forget_faders();
        // The inserts hear nothing while the interface monitors. They come back as from a bypass
        // (see `PluginSlot::plays`): a lookahead does not replay input from before the hand-off, and
        // a compressor keeps its gain.
        for p in strip.plugins.iter_mut().flatten() {
            p.skipped = true;
        }
    }
    strip.direct_monitor = direct_monitor;
    strip.running = true;
    strip.resting = false;
    if strip.plays_frozen {
        // As when it plays live: one that nothing goes into has no say in the delay of its folder.
        strip.resting = reads_bus(t) && feeds.get(&t.mixer.input).is_none_or(|b| b.age == SignalAge::Empty);
        play_frozen(t, strip, pos, frames);
        finish_strip(s, t, strip, blk);
        return;
    }
    if direct_monitor {
        // While playing, its clips are rendered under the input that replaces them, as below.
        if !live.monitor_only {
            render_audio_clips(s, t, strip, blk);
        }
        strip.clip_fx.values_mut().for_each(ClipFx::end_block);
        monitor_input(t, strip, live, frames);
        strip.readings = InsertReadings::default();
        strip.listening = false;
        strip.heard = 0..0;
        note_insert_latency(t, strip, blk, SignalAge::Known(0));
        return;
    }
    // Whether this block ends on live input, set by the arm that feeds it.
    let mut ends_on_input = false;
    // The frames that are live input, set with it.
    let mut heard = 0..0;
    let mut input_age = SignalAge::Known(0);
    let transport = transport_at(s, pos, !live.monitor_only, live.recording);
    match t.kind {
        // Its input is a bus: no audio input device is needed to hear that (#1931).
        TrackKind::Audio if hears_bus(s, t, live) => {
            (input_age, ends_on_input) = hear_bus(s, t, strip, feeds, live, blk);
            // A monitored bus is already aligned. No frames bypassed delay compensation.
            heard = frames..frames;
        }
        TrackKind::Audio if hears_input => {
            // While playing, its clips are rendered under the input that replaces them, as below.
            if !live.monitor_only {
                render_audio_clips(s, t, strip, blk);
            }
            monitor_input(t, strip, live, frames);
            ends_on_input = true;
            heard = 0..frames;
        }
        TrackKind::Audio if live.monitor_only => {}
        // Inside the punch an armed track never plays the take it replaces. With Options > Monitor
        // Input on Record-Enabled Tracks on it plays its input there, or nothing (no input, or no
        // device to give it); with the option off, nothing: its input is only captured (#42). Its
        // clips play before and after the punch either way. An input the interface monitors itself is
        // left out as with the option off: its own monitor mix plays it. Only the source is replaced: the
        // inserts below keep running, so a reverb or delay fed by the pre-roll decays naturally
        // into the punch, as punching in on hardware does.
        TrackKind::Audio if t.mixer.record_arm && matches!(live.armed_input, ArmedInput::Punch { .. }) => {
            render_audio_clips(s, t, strip, blk);
            if let ArmedInput::Punch { from, to } = live.armed_input {
                if crate::monitors_armed_input(s) && !direct_input {
                    monitor_input_span(t, strip, live, from, to);
                    if !live.input.is_empty() {
                        ends_on_input = to == frames;
                        heard = from..to;
                    }
                } else {
                    if crate::monitors_armed_input(s) {
                        // Nobody hears it from here, but its level is watched while it is recorded.
                        monitor_input_span(t, strip, live, from, to);
                        for (level, c) in strip.input_level.iter_mut().zip(&strip.buf) {
                            *level = crate::meter::peak(c.get(from..to).unwrap_or_default());
                        }
                    }
                    silence_span(strip, from, to);
                }
            }
        }
        // Recording with no punch range, and the option off or no audio input: an armed track is
        // silent, never the take it replaces (as inside a punch); its input is only captured (#42).
        // Its clips are rendered all the same: recording can stop in any block, and a clip played
        // from disk is only there at once if its audio was asked for before.
        TrackKind::Audio if t.mixer.record_arm && live.armed_input == ArmedInput::Input => {
            render_audio_clips(s, t, strip, blk);
            silence_span(strip, 0, frames);
        }
        // Stopped: only a track that plays live MIDI input sounds (and one that just stopped
        // doing so, to release its notes), and one the editor auditions a note on.
        TrackKind::Instrument | TrackKind::Midi
            if live.monitor_only
                && !midi_thru(s, t)
                && !strip.live.touched()
                && !strip.live.auditioning()
                && !live.audition.iter().any(|a| a.track == t.id) =>
        {
            if let Some(i) = strip.instrument.as_mut().filter(|i| !i.failed) {
                i.plugin.flush_edits();
            }
        }
        TrackKind::Audio if strip.bounce_skip_source => {}
        TrackKind::Audio => render_audio_clips(s, t, strip, blk),
        TrackKind::Aux | TrackKind::Folder if crate::plays_live_input(t) => {
            monitor_input(t, strip, live, frames);
            ends_on_input = !live.input.is_empty();
        }
        TrackKind::Aux | TrackKind::Folder => {
            input_age = read_bus(t, strip, feeds, 0..frames);
        }
        TrackKind::Instrument | TrackKind::Midi => render_instrument(s, t, strip, live, blk, &transport),
        _ => {}
    }
    strip.listening = ends_on_input;
    strip.heard = heard;
    let trim = db_to_gain(t.mixer.trim_db) * if t.mixer.phase_invert { -1.0 } else { 1.0 };
    if (trim - 1.0).abs() > f32::EPSILON {
        for c in strip.buf.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x *= trim);
        }
    }
    strip.clip_fx.values_mut().for_each(ClipFx::end_block);
    run_inserts(t, strip, blk, &transport, input_age);
    if strip.live.auditioning() {
        strip.live.hear(loudest(&strip.buf, frames));
    }
    finish_strip(s, t, strip, blk);
}

/// The frozen audio of the block, in place of everything up to the last insert.
fn play_frozen(t: &Track, strip: &mut Strip, pos: Samples, frames: usize) {
    // Only what reads a bus waits for it here. On any other track the line is the pre-fader
    // sends', which take the block in later.
    let waits = reads_bus(t);
    let late = if waits { strip.bus_latency } else { 0 };
    if waits {
        strip.align_pre.set(late, strip.buf.len());
    }
    if let Some(audio) = &strip.frozen {
        if strip.joins_frozen && waits {
            // What the delay holds is from the last time the render played.
            strip.align_pre.refill(|bufs, n| super::freeze::play(audio, pos.saturating_sub_unsigned(n as u64), n, bufs));
        }
        super::freeze::play(audio, pos, frames, &mut strip.buf);
    }
    if waits {
        strip.align_pre.process(&mut strip.buf, frames);
    }
    strip.listening = false;
    strip.heard = 0..0;
    strip.readings = InsertReadings::default();
    strip.set_latency(0);
    strip.input_age = strip.frozen_age.delayed(late);
    strip.send_pre_age = strip.input_age;
    strip.send_post_age = strip.input_age;
}

/// A strip that starts playing its frozen audio while the mix runs: puts what it would have played
/// just before this block into its alignment delays, whose lengths are set. Its plugins' latency is
/// gone, so they are longer than before by that much, and what they hold ends that much too early.
pub(crate) fn refill_alignment(s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
    if !std::mem::take(&mut strip.joins_frozen) {
        return;
    }
    let Some(audio) = &strip.frozen else { return };
    // An aux plays its frozen audio as late as the bus it reads.
    let late = strip.bus_latency;
    let from = |n: usize| blk.pos.saturating_sub_unsigned(n as u64);
    let (muted, vca) = (strip.muted, active_vca(s, t));
    strip.align.refill(|bufs, n| {
        if muted {
            return;
        }
        super::freeze::play(audio, from(n.saturating_add(late)), n, bufs);
        let (faders, trim) = fader_levels(t, vca);
        // By the clock the fader has in every block: that of the sound.
        let clock = Block { pos: from(n), ..blk }.clock(strip.frozen_age.delayed(late));
        apply_gain(&[faders[0], trim, faders[1]], clock, n, crate::FADER_MAX_DB, bufs);
        gate_mute_automation(t, vca, clock, n, bufs);
    });
    if !reads_bus(t) && (blk.pre_tap || t.mixer.sends.iter().flatten().any(|x| x.pre_fader)) {
        strip.align_pre.refill(|bufs, n| super::freeze::play(audio, from(n), n, bufs));
    }
    // In AFL and PFL an aux's pre-fader signal waits in its own line as long as its output does: that
    // line grows too, and is filled from the render, as late as the bus it reads.
    if reads_bus(t) && blk.pre_tap {
        strip.listen_align.set(strip.align.len, strip.buf.len());
        strip.listen_align.refill(|bufs, n| super::freeze::play(audio, from(n.saturating_add(late)), n, bufs));
    }
}

/// Fills `line`, `len` long as [`DelayLine::set`] left it, with the last `len` frames `from` took in
/// before this block (it has taken this block's `frames` already), oldest first, through `tmp` (a
/// block's room on as many channels). What `from` no longer holds is silence. Allocates nothing.
pub(crate) fn prime_from(line: &mut DelayLine, from: &DelayLine, frames: usize, tmp: &mut [Vec<f32>]) {
    let len = line.len;
    for ring in &mut line.bufs {
        ring.iter_mut().take(len).for_each(|x| *x = 0.0);
    }
    let chunk = tmp.first().map_or(0, Vec::capacity);
    if chunk == 0 || line.bufs.len() != tmp.len() {
        (line.idx, line.held) = (len, len);
        return;
    }
    let mut done = 0;
    while done < len {
        let n = (len - done).min(chunk);
        from.read_back(tmp, len + frames - done, n);
        for (ring, part) in line.bufs.iter_mut().zip(tmp.iter()) {
            if let (Some(dst), Some(src)) = (ring.get_mut(done..done + n), part.get(..n)) {
                dst.copy_from_slice(src);
            }
        }
        done += n;
    }
    (line.idx, line.held) = (len, len);
}

/// A strip that starts playing its frozen audio while the mix runs under the path plan, listened in
/// AFL or PFL: its listen lines wait `wait` now (longer by the latency its plugins had) and are filled
/// from the render, post-fader for AFL and as it is for PFL, as [`refill_alignment`] fills its own.
pub(crate) fn refill_listen(s: &Session, t: &Track, strip: &mut Strip, blk: Block, wait: usize) {
    let Some(audio) = &strip.frozen else { return };
    let late = strip.bus_latency;
    let ch = strip.buf.len();
    let from = |n: usize| blk.pos.saturating_sub_unsigned(n as u64);
    let (muted, vca) = (strip.muted, active_vca(s, t));
    strip.listen_post.set(wait, ch);
    strip.listen_post.refill(|bufs, n| {
        if muted {
            return;
        }
        super::freeze::play(audio, from(n.saturating_add(late)), n, bufs);
        let (faders, trim) = fader_levels(t, vca);
        let clock = Block { pos: from(n), ..blk }.clock(strip.frozen_age.delayed(late));
        apply_gain(&[faders[0], trim, faders[1]], clock, n, crate::FADER_MAX_DB, bufs);
        gate_mute_automation(t, vca, clock, n, bufs);
    });
    let pre = if reads_bus(t) { &mut strip.listen_align } else { &mut strip.listen_pre };
    pre.set(wait, ch);
    pre.refill(|bufs, n| super::freeze::play(audio, from(n.saturating_add(late)), n, bufs));
}

/// The end of [`process_strip`], the same for a frozen track: pre-fader copy, mute and fader.
fn finish_strip(s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
    let Block { frames, soloed_out, .. } = blk;
    // The solo's mute: a step, or a fade when a switch of solo mode brought it.
    let (from, to, step) = solo_gain(strip, soloed_out, blk);
    if soloed_out && step > 0.0 && to == 0.0 {
        // A fade out ended: what the alignment and the sends' waits hold of it plays out first.
        let sends = strip.send_extra.iter().map(|l| l.len).max().unwrap_or(0);
        strip.solo_drain = strip.align.len + strip.out_extra.len + sends;
    }
    let faded = soloed_out && from == 0.0 && to == 0.0;
    let draining = faded && strip.solo_drain > 0;
    if draining {
        strip.solo_drain = strip.solo_drain.saturating_sub(frames);
    } else if !soloed_out {
        strip.solo_drain = 0;
    }
    let solo_silent = faded && !draining;
    strip.muted = t.mixer.mute || solo_silent;
    // The pre-fader signal for the pre-fader sends, and for AFL/PFL: a frozen track's is its render.
    if blk.pre_tap || t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
        // Room for the longest block from the start: this one may be short.
        let room = strip.buf.first().map_or(0, Vec::len);
        strip.pre.resize_with(strip.buf.len(), || Vec::with_capacity(room));
        for (d, src) in strip.pre.iter_mut().zip(strip.buf.iter()) {
            d.clear();
            d.extend_from_slice(src.get(..frames).unwrap_or(&[]));
        }
    }
    // A frozen track's sound is as late as its render plays, whatever its plugins' delay was.
    strip.clock = blk.clock(strip.send_post_age);
    let vca = active_vca(s, t);
    apply_fader(t, vca, strip, frames);
    gate_mute_automation(t, vca, strip.clock, frames, &mut strip.buf);
    if !strip.muted && (from != 1.0 || to != 1.0) {
        fade_by_solo(strip, (from, to, step), frames);
    }
}

/// The gain the solo leaves the strip at, at the start and end of this block (1 heard, 0 muted),
/// and how far it moves a frame meanwhile. A
/// change of `soloed_out` steps at once, as the solo always has, unless a switch of solo mode came
/// with this block ([`Block::solo_ramp`]): then it fades, and goes on fading in the blocks after.
fn solo_gain(strip: &mut Strip, soloed_out: bool, blk: Block) -> (f32, f32, f32) {
    let target = if soloed_out { 0.0 } else { 1.0 };
    let from = strip.solo_gain;
    if from != target {
        strip.solo_ramp = match (blk.solo_ramp, strip.solo_ramp) {
            (Some((mute, unmute)), _) => Some((target, if soloed_out { mute } else { unmute })),
            (None, Some((heading, step))) if heading == target => Some((target, step)),
            _ => None,
        };
        if strip.solo_ramp.is_none() {
            strip.solo_gain = target;
        }
    }
    if let Some((heading, step)) = strip.solo_ramp {
        let moved = step * blk.frames as f32;
        strip.solo_gain = if heading > from { (from + moved).min(heading) } else { (from - moved).max(heading) };
        if strip.solo_gain == heading {
            strip.solo_ramp = None;
        }
        return (from, strip.solo_gain, step);
    }
    (strip.solo_gain, strip.solo_gain, 0.0)
}

/// The strip's block times the solo's fade: from `from`, `step` a frame towards `to`, then `to`.
fn fade_by_solo(strip: &mut Strip, (from, to, step): (f32, f32, f32), frames: usize) {
    for c in strip.buf.iter_mut() {
        for (i, x) in c.iter_mut().take(frames).enumerate() {
            let moved = step * (i + 1) as f32;
            *x *= if to > from { (from + moved).min(to) } else { (from - moved).max(to) };
        }
    }
}

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. True then. Called after each block the plugin processed.
pub(crate) fn contain_failure(slot: &mut PluginSlot, buf: &mut [Vec<f32>], frames: usize) -> bool {
    slot.unplayed = slot.unplayed && !slot.plugin.has_params_set();
    // A branch-free fold vectorizes; `all` runs about 8 times slower here.
    if buf.iter().all(|c| c.get(..frames).unwrap_or(c).iter().fold(true, |ok, x| ok & x.is_finite())) {
        return false;
    }
    for c in buf.iter_mut() {
        c.iter_mut().take(frames).for_each(|x| *x = 0.0);
    }
    slot.failed = true;
    true
}

pub(crate) fn strip_channels(t: &Track, main_ch: usize) -> usize {
    match t.kind {
        TrackKind::Master => main_ch,
        TrackKind::Instrument => t.channels().clamp(2, MAX_CHANNELS),
        _ => t.channels().clamp(1, MAX_CHANNELS),
    }
}

/// The format a strip's buffer actually carries (a mono instrument renders in stereo).
pub(crate) fn strip_format(t: &Track, n: usize) -> ChannelFormat {
    if t.format.channels().min(MAX_CHANNELS) == n { t.format } else { ChannelFormat::for_channels(n) }
}

/// Record insert latency without processing audio, so this block can compensate for it. `age` is how
/// late the sound is that the inserts will get.
pub(crate) fn note_insert_latency(t: &Track, strip: &mut Strip, blk: Block, age: SignalAge) {
    let mut latency = 0usize;
    // A frozen track's inserts are in its audio already.
    let inserts = if strip.plays_frozen { &[] } else { t.mixer.inserts.as_slice() };
    for (i, ins) in inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed {
            continue;
        }
        // Only to learn the latency: the settings here are read on an earlier clock than the
        // processing pass reads them on (an aux's input age is the last block's), so the start of
        // the plugin waits for that pass.
        push_params(slot, ins, t, i, blk.clock(age.delayed(latency)).at(0));
        latency = latency.saturating_add(slot.plugin.latency());
    }
    strip.set_latency(latency);
}

/// Sets the parameters for a block that starts at `pos`.
pub(crate) fn apply_params(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, t: &Track, i: usize, pos: Samples) {
    push_params(slot, ins, t, i, pos);
    // A built-in plugin glides to a new value, and a reset ends the glide. Nothing has played yet
    // here, so there is nothing to glide from. Hosted plugins smooth, or don't, as they like.
    if std::mem::take(&mut slot.starting) && !crate::is_third_party(&slot.id) {
        slot.plugin.reset();
    }
}

fn push_params(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, t: &Track, i: usize, pos: Samples) {
    apply_params_at(slot, ins, t, i, (pos, 0), pos);
}

/// Sets the parameters for `pos`, which is at sample `offset` of a block whose sound starts at `block`.
/// A plugin that takes points gets them at that place of its next `process` call.
pub(crate) fn apply_params_at(
    slot: &mut PluginSlot,
    ins: &soundcraft_model::Insert,
    t: &Track,
    i: usize,
    (block, offset): (Samples, usize),
    pos: Samples,
) {
    // Automation lanes address insert slots by index and the instrument (`INSTRUMENT_SLOT`) by
    // `INSTRUMENT_AUTO_SLOT`, so the instrument never picks up slot A's lanes.
    // Out-of-range inserts still apply stored values, but release all holds and skip audition.
    let slot_u8 = if i == INSTRUMENT_SLOT { Some(INSTRUMENT_AUTO_SLOT) } else { u8::try_from(i).ok() };
    let audition = slot_u8.and(slot.audition);
    let lanes = &t.automation;
    let name = |j: usize| match lanes.get(j).map(|l| &l.param) {
        Some(AutoParam::Plugin { param, .. }) => param.as_str(),
        _ => "",
    };
    let active = |j: usize| lanes.get(j).filter(|l| !l.points.is_empty());
    // This slot's lanes, ordered by parameter name (the parameter map's order) and keeping only
    // the first lane per name (the one a lookup by name finds). Matching them to the parameters
    // in one merge costs O(lanes log lanes + params) per block, not O(lanes x params).
    let mut order = std::mem::take(&mut slot.lanes);
    order.clear();
    if let Some(slot_u8) = slot_u8
        && t.mixer.automation_mode.reads()
    {
        let own_lanes = || {
            lanes.iter().enumerate().filter_map(|(j, l)| match &l.param {
                AutoParam::Plugin { slot: s, param } if *s == slot_u8 => Some((j, param.as_str())),
                _ => None,
            })
        };
        // Never past the room reserved with the slot, so the audio thread does not allocate. That
        // holds one lane for every parameter the plugin has. Repeated lanes are left out before
        // they take any of it: a session can hold more of those than there is room.
        let room = order.capacity();
        for (j, param) in own_lanes() {
            if order.len() < room
                && let Some(state) = plugin_param_index(slot, param).and_then(|p| slot.params.get_mut(p))
                && !std::mem::replace(&mut state.has_lane, true)
            {
                order.push(j);
            }
        }
        for &j in &order {
            if let Some(state) = plugin_param_index(slot, name(j)).and_then(|p| slot.params.get_mut(p)) {
                state.has_lane = false;
            }
        }
        // What is left goes to lanes for keys the plugin lacks but the insert stores.
        let left = room.saturating_sub(order.len());
        let unlisted = own_lanes().filter(|(_, param)| plugin_param_index(slot, param).is_none() && ins.params.contains_key(*param));
        order.extend(unlisted.map(|(j, _)| j).take(left));
        if !order.iter().any(|&j| active(j).is_some()) {
            order.clear();
        }
        order.sort_unstable_by(|&a, &b| name(a).cmp(name(b)).then(a.cmp(&b)));
        order.dedup_by(|later, kept| name(*later) == name(*kept));
    }
    // A plugin that takes one value a block gets the one at the block's start.
    let pos = if super::is_third_party(&ins.plugin) && !slot.plugin.takes_points() { pos } else { step_at(driving(&order, lanes), pos).0 };
    // The strip was lined up with the latency at the block's start.
    let latency_params = slot.plugin.latency_params();
    let pos = |param: &str| if latency_params.contains(&param) { block } else { pos };
    if !slot.holds.is_empty() {
        // A hold stays while a lane with points still drives its parameter and the insert does
        // not store that parameter.
        let info = slot.plugin.info();
        let released = release_inactive_holds(slot, ins, |hold| {
            info.params.get(hold.param).is_some_and(|p| {
                !ins.params.contains_key(p.id)
                    && order.binary_search_by(|&j| name(j).cmp(p.id)).ok().and_then(|k| order.get(k)).and_then(|&j| active(j)).is_some()
            })
        });
        if !released {
            slot.lanes = order;
            return;
        }
    }
    let built_in = !crate::is_third_party(&slot.id);
    prepare_values(slot, ins);
    // A parameter that goes from a stored value to a lane is not given back in between. A
    // built-in's `solo` is: its lane plays below, without a hold.
    let has_lane = |id: &str| {
        !(built_in && id == crate::AUDITION_PARAM)
            && order.binary_search_by(|&j| name(j).cmp(id)).ok().and_then(|k| order.get(k)).and_then(|&j| active(j)).is_some()
    };
    if slot.give_back_due && !give_back_undriven(slot, ins, has_lane) {
        slot.lanes = order;
        return;
    }
    // Whether the plugin has played with all it was sent before.
    let played = slot.untold && !slot.unplayed;
    slot.untold &= !played;
    // Visit the stored map and sorted lanes as one ring. Finish the suffix, then the
    // other pass, before revisiting earlier changing targets. Each merge starts afresh.
    let stored = ins.params.len();
    let end = stored + order.len();
    let start = std::mem::take(&mut slot.deferred_target).min(end);
    let mut solo_lane = None;
    for range in [start..end, 0..start] {
        let mut next = order.iter().copied().peekable();
        if !apply_values(slot, ins, range.start.min(stored)..range.end.min(stored), (offset, played), |k, val| {
            if let Some(band) = audition
                && k == crate::AUDITION_PARAM
            {
                return (band, false);
            }
            while next.next_if(|&j| name(j) < k).is_some() {}
            if let Some(l) = next.peek().filter(|&&j| name(j) == k).and_then(|&j| active(j)) {
                return (l.value_at(pos(k), val), true);
            }
            (val, false)
        }) {
            // Values this call has not come to are told of later.
            slot.untold = true;
            slot.lanes = order;
            return;
        }
        // Lanes absent from the stored map drive parameters that live in the plugin (a hosted
        // plug-in's state blob) and are tracked in `slot.holds`. Built-in solo waits for audition.
        let mut keys = ins.params.keys().map(String::as_str).peekable();
        for index in range.start.max(stored)..range.end {
            let Some(&j) = order.get(index - stored) else { continue };
            let Some(lane) = active(j) else { continue };
            let n = name(j);
            while keys.next_if(|k| *k < n).is_some() {}
            if keys.peek() != Some(&n) {
                if n == crate::AUDITION_PARAM && built_in {
                    solo_lane = Some(lane);
                } else if !drive_unstored_lane(slot, n, lane, pos(n), offset) {
                    slot.untold |= played;
                    if offset > 0 {
                        defer(slot, index);
                        continue;
                    }
                    slot.deferred_target = index;
                    slot.lanes = order;
                    return;
                }
            }
        }
    }
    slot.lanes = order;
    // Every stored value has been given to the plugin once. Only a block's start says so: inside a
    // block the refused ones are passed over.
    if offset == 0 {
        slot.restoring = false;
    }
    // An insert stored without `solo` plays its audition, its lane or the plugin's default, whatever was
    // last sent (the stored-values pass never visits a key the map lacks).
    // Built-ins only: a third-party plugin's baseline is its saved state, not its defaults.
    if slot_u8.is_some() && built_in && !ins.params.contains_key(crate::AUDITION_PARAM) {
        let v = audition.or_else(|| {
            let default = slot.plugin.info().params.iter().find(|p| p.id == crate::AUDITION_PARAM)?.default;
            Some(solo_lane.map_or(default, |l| l.value_at(pos(crate::AUDITION_PARAM), default)))
        });
        if let Some(v) = v
            && slot.solo_sent.map(f32::to_bits) != Some(v.to_bits())
        {
            slot.plugin.set_param(crate::AUDITION_PARAM, v);
            slot.solo_sent = Some(v);
        }
    }
}

/// The parameter with this id, in O(log params). With duplicate ids the lowest index wins, as a
/// scan from the start would find.
pub(crate) fn plugin_param_index(slot: &PluginSlot, id: &str) -> Option<usize> {
    let params = &slot.plugin.info().params;
    let id_at = |i: usize| params.get(i).map_or("", |p| p.id);
    let k = slot.by_id.partition_point(|&i| id_at(i) < id);
    slot.by_id.get(k).copied().filter(|&i| id_at(i) == id)
}

fn plugin_param_id(slot: &PluginSlot, index: usize) -> Option<&'static str> {
    slot.plugin.info().params.get(index).map(|p| p.id)
}

/// Before the host writes a parameter: notes the plugin's own value, the first time.
fn note_own(slot: &mut PluginSlot, param: usize) {
    let Some(id) = plugin_param_id(slot, param) else { return };
    let Some(state) = slot.params.get_mut(param).filter(|s| matches!(s.own, Own::Untouched)) else { return };
    state.own = slot.plugin.param(id).filter(|v| v.is_finite()).map_or(Own::Unknown, Own::Value);
}

/// Sends a parameter nothing drives any more its own value back, when that is known. A made-up one,
/// such as the reported default, would overwrite what the plugin has. False when the plugin's queue
/// is full: the value is kept, to try again.
fn give_back(slot: &mut PluginSlot, param: usize) -> bool {
    let Some(Own::Value(own)) = slot.params.get(param).map(|s| s.own) else { return true };
    if let Some(id) = plugin_param_id(slot, param) {
        if slot.plugin.admit_param(id, own) == ParamAdmission::Retry {
            return false;
        }
        if id == crate::AUDITION_PARAM {
            slot.solo_sent = Some(own);
        }
    }
    if let Some(state) = slot.params.get_mut(param) {
        state.own = Own::Untouched;
    }
    true
}

/// Sends the plugin its own value of `id` again, unless a lane drives it: something other than the
/// audio thread may have changed it (see [`crate::MixEngine::give_own`]). A value the plugin did not
/// report is not made up.
pub(crate) fn give_own(slot: &mut PluginSlot, id: &str) {
    let Some(param) = plugin_param_index(slot, id) else { return };
    let Some(state) = slot.params.get(param).filter(|p| p.hold.is_none()) else { return };
    let own = match state.own {
        Own::Value(v) => Some(v),
        Own::Untouched => slot.plugin.param(id).filter(|v| v.is_finite()),
        Own::Unknown => None,
    };
    if let Some(v) = own {
        slot.plugin.set_param(id, v);
        // Still stored in the next session (Undo and Redo in one frame): it is sent again.
        if let Some(state) = slot.params.get_mut(param) {
            state.in_state = None;
        }
        if let Some((_, last)) = slot.applied.iter_mut().find(|(p, _)| *p == param) {
            *last = f32::NAN;
        }
    }
}

/// [`give_back`] for every parameter that is neither stored nor driven by a lane. Goes over all of
/// them, so only while `give_back_due`: after the stored keys changed, until no value is left that
/// the plugin had no room for or whose lane has no hold yet. False when the plugin's queue is full.
fn give_back_undriven(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, has_lane: impl Fn(&str) -> bool) -> bool {
    let mut waits_for_hold = false;
    for param in 0..slot.params.len() {
        let written = slot.params.get(param).is_some_and(|s| s.hold.is_none() && matches!(s.own, Own::Value(_)));
        let Some(id) = plugin_param_id(slot, param).filter(|id| written && !ins.params.contains_key(*id)) else { continue };
        if has_lane(id) {
            waits_for_hold = true;
        } else if !give_back(slot, param) {
            return false;
        }
    }
    slot.give_back_due = waits_for_hold;
    true
}

fn live_differs_from_lane(live: f32, lane: f32) -> bool {
    if live.to_bits() == lane.to_bits() {
        return false;
    }
    let diff = (live - lane).abs();
    if !diff.is_finite() {
        return true;
    }
    let scale = live.abs().max(lane.abs());
    diff > PARAM_MATCH_TOLERANCE * (1.0 + scale)
}

/// Ends the holds that are no longer active. The plugin gets its own value back, unless the insert
/// now stores the parameter: then the stored value follows. False when the plugin's queue is full:
/// the hold stays, to try again.
fn release_inactive_holds(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, mut still_active: impl FnMut(&LaneHold) -> bool) -> bool {
    let mut i = 0;
    while let Some(hold) = slot.holds.get(i) {
        if still_active(hold) {
            i += 1;
            continue;
        }
        let param = hold.param;
        if plugin_param_id(slot, param).is_some_and(|id| !ins.params.contains_key(id)) && !give_back(slot, param) {
            return false;
        }
        slot.plugin.publish_automation_base(param, None);
        slot.holds.swap_remove(i);
        if let Some(state) = slot.params.get_mut(param) {
            state.hold = None;
        }
        // The last hold moved into this place.
        if let Some(state) = slot.holds.get(i).and_then(|moved| slot.params.get_mut(moved.param)) {
            state.hold = Some(i);
        }
    }
    true
}

/// False when the plugin's queue is full, as in [`drive_hold`].
fn drive_unstored_lane(slot: &mut PluginSlot, name: &str, lane: &AutomationLane, pos: Samples, offset: usize) -> bool {
    let Some(param) = plugin_param_index(slot, name) else { return true };
    let index = match slot.params.get(param).and_then(|s| s.hold) {
        Some(i) => i,
        None => {
            // Never past the capacity reserved in `PluginSlot::new`: one hold per parameter at most.
            // Should that ever not hold, the lane goes undriven rather than allocate on this thread.
            let i = slot.holds.len();
            if i == slot.holds.capacity() {
                return true;
            }
            // Before the first write, so the lane can give the parameter back.
            note_own(slot, param);
            if let Some(Own::Value(base)) = slot.params.get(param).map(|p| p.own) {
                slot.plugin.publish_automation_base(param, Some(base));
            }
            slot.holds.push(LaneHold { param, last: f32::NAN, settled: f32::NAN });
            if let Some(state) = slot.params.get_mut(param) {
                state.hold = Some(i);
            }
            i
        }
    };
    drive_hold(slot, index, lane, pos, offset)
}

/// False when the plugin's queue is full: the lane's value is sent again.
fn drive_hold(slot: &mut PluginSlot, index: usize, lane: &AutomationLane, pos: Samples, offset: usize) -> bool {
    let Some((param, last, settled)) = slot.holds.get(index).map(|h| (h.param, h.last, h.settled)) else { return true };
    // An active lane has points, so the fallback is never used.
    let value = lane.value_at(pos, 0.0);
    let Some(id) = plugin_param_id(slot, param) else { return true };
    let changed = value.to_bits() != last.to_bits();
    // An editor edit moves the live value off what the plugin settled on. Comparing with the
    // raw lane target would stay true forever when the plugin clamps or rounds the write.
    let diverged = slot.plugin.param(id).is_some_and(|live| live_differs_from_lane(live, settled));
    if changed || diverged {
        if admit_at(slot.plugin.as_mut(), offset, id, value) == ParamAdmission::Retry {
            return false;
        }
        let settled_now = slot.plugin.param(id).unwrap_or(value);
        if let Some(hold) = slot.holds.get_mut(index) {
            hold.last = value;
            hold.settled = settled_now;
        }
    }
    true
}

/// A parameter no longer stored has no stored value: should the same one come back, it is sent.
/// Goes over all of them, so it is for when the stored keys changed.
fn forget_removed(slot: &mut PluginSlot, ins: &soundcraft_model::Insert) {
    for param in 0..slot.params.len() {
        if plugin_param_id(slot, param).is_some_and(|id| !ins.params.contains_key(id)) {
            if let Some(state) = slot.params.get_mut(param) {
                state.in_state = None;
            }
            slot.note_played(param, None);
        }
    }
}

fn admit_at(plugin: &mut dyn Plugin, offset: usize, id: &str, value: f32) -> ParamAdmission {
    if offset > 0 { plugin.admit_param_at(offset, id, value) } else { plugin.admit_param(id, value) }
}

/// The plugin had no room for the target `index` inside the block: the first one refused is where the
/// next block starts.
fn defer(slot: &mut PluginSlot, index: usize) {
    if slot.deferred_target == 0 {
        slot.deferred_target = index;
    }
}

/// A stored value a MIDI controller replaced is not what the plugin's state holds from the next
/// block on. Called before that block is processed.
fn forget_moved(slot: &mut PluginSlot) {
    for &(param, _) in &slot.applied {
        if slot.plugin.moved_by_midi(param) {
            slot.note_played(param, None);
        }
    }
}

/// Lines `applied` up with the stored keys. When they are not the ones of last time (another
/// insert's map may play on this instance now), every value is sent afresh, and what the new map
/// lacks is given back. Never grows `applied`: only keys the plugin lacks, added while the slot
/// plays, can use up its room, and one that has no place is sent in every block.
fn prepare_values(slot: &mut PluginSlot, ins: &soundcraft_model::Insert) {
    let room = slot.applied.capacity();
    let same = slot.applied.len() == ins.params.len().min(room)
        && ins.params.keys().zip(&slot.applied).all(|(k, &(param, _))| match param {
            UNLISTED => plugin_param_index(slot, k).is_none(),
            _ => plugin_param_id(slot, param) == Some(k.as_str()),
        });
    if !same {
        let mut applied = std::mem::take(&mut slot.applied);
        applied.clear();
        applied.extend(ins.params.keys().take(room).map(|k| (plugin_param_index(slot, k).unwrap_or(UNLISTED), f32::NAN)));
        slot.applied = applied;
        slot.deferred_target = 0;
    }
    if !same || ins.params.len() > room {
        forget_removed(slot, ins);
    }
    // Keys without a place are not compared, so any of them may have changed.
    slot.give_back_due |= !same || ins.params.len() > room;
}

/// Sends the stored values in this part of the map that changed since last time. `value` maps the
/// stored value to the one to play, and says whether a lane gives it: then it is also sent again when
/// an edit in a third-party plugin's own window moved the plugin off it, as in [`drive_hold`].
/// Stops at the first refusal for lack of room, and is false then. Inside a block (`offset` past 0)
/// it goes on: a parameter that already has a value in the block still gets its last one.
/// A value the plugin's saved state holds is not sent (see [`crate::settled`]) until it changes or a
/// lane drives it. `played`: the plugin has played with all it was sent before.
fn apply_values(
    slot: &mut PluginSlot,
    ins: &soundcraft_model::Insert,
    range: std::ops::Range<usize>,
    (offset, played): (usize, bool),
    mut value: impl FnMut(&str, f32) -> (f32, bool),
) -> bool {
    if range.is_empty() {
        return true;
    }
    let third_party = crate::is_third_party(&slot.id);
    for (index, (k, v)) in ins.params.iter().enumerate().take(range.end).skip(range.start) {
        let place = slot.applied.get(index).copied();
        let (param, last) = place.unwrap_or_else(|| (plugin_param_index(slot, k).unwrap_or(UNLISTED), f32::NAN));
        let (val, by_lane) = value(k, *v);
        let state = slot.params.get(param).copied().unwrap_or_default();
        let sent = state.given.is_some();
        let settled = state.settled.filter(|_| by_lane && third_party);
        let diverged = settled.is_some_and(|settled| slot.plugin.param(k).is_some_and(|live| live_differs_from_lane(live, settled)));
        // Only queue pressure keeps the target pending. A rejected ID or impossible mapping
        // must not cost a host lookup on each unchanged audio block.
        let differs = match state.in_state {
            Some(held) => by_lane || val.to_bits() != held.to_bits(),
            None => val.to_bits() != last.to_bits(),
        };
        // A lane taking over a value that was only restored: the plugin may have skipped that one.
        let takes_over = by_lane && sent && !state.chosen;
        if differs || diverged || takes_over {
            slot.note_played(param, None);
            note_own(slot, param);
            // A stored value the plugin was given before (or is first given), and nothing chose
            // since: a change after the plugin had a value, and a lane, are choices.
            let changed = state.given.is_some_and(|given| given.to_bits() != val.to_bits());
            let restore = !by_lane && !state.chosen && !changed && (slot.restoring || sent);
            // Queue pressure is shared by the slot. Stop at the first refusal instead of
            // asking a full queue about every pending target, even when it never drains.
            // This bound is per apply_params call: delay-compensated aux/master inserts can
            // be visited in both latency discovery and processing in a single audio block.
            let admission = if restore { slot.plugin.admit_restored_param(k, val) } else { admit_at(slot.plugin.as_mut(), offset, k, val) };
            if admission == ParamAdmission::Retry {
                if offset > 0 {
                    if slot.deferred_target == 0 {
                        slot.deferred_target = index;
                    }
                    continue;
                }
                slot.deferred_target = index;
                return false;
            }
            if let Some(state) = slot.params.get_mut(param) {
                state.settled = (by_lane && third_party).then(|| slot.plugin.param(k).unwrap_or(val));
                state.given = Some(val);
                // The plugin no longer has the value from its state.
                state.in_state = None;
                state.chosen |= !restore;
            }
            if !by_lane {
                (slot.untold, slot.unplayed) = (true, true);
            }
            if k == crate::AUDITION_PARAM {
                slot.solo_sent = Some(val);
            }
            if let Some(place) = slot.applied.get_mut(index) {
                *place = (param, val);
            }
        } else if played && !by_lane && !slot.plugin.moved_by_midi(param) {
            slot.note_played(param, Some(val));
        }
    }
    true
}

#[cfg(test)]
mod apply_params_tests {
    use super::*;
    use soundcraft_model::{AutomationLane, Insert};
    use std::sync::Mutex;

    /// A built-in gain that logs every parameter set.
    struct Recorder {
        inner: Box<dyn Plugin>,
        info: &'static soundcraft_dsp::PluginInfo,
        sets: Arc<Mutex<Vec<(String, f32)>>>,
        /// A MIDI message moved its parameters since one was last set.
        moved: bool,
        first: Option<ParamAdmission>,
        retry_remaining: usize,
        block_budget: Option<Arc<std::sync::atomic::AtomicUsize>>,
    }

    impl Plugin for Recorder {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.info
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.admit_param(id, v) == ParamAdmission::Accepted
        }
        fn admit_param(&mut self, id: &str, v: f32) -> ParamAdmission {
            self.sets.lock().unwrap().push((id.to_string(), v));
            self.moved = false;
            if self.retry_remaining > 0 {
                self.retry_remaining -= 1;
                return ParamAdmission::Retry;
            }
            if let Some(budget) = &self.block_budget
                && budget.try_update(std::sync::atomic::Ordering::Relaxed, std::sync::atomic::Ordering::Relaxed, |n| n.checked_sub(1)).is_err()
            {
                return ParamAdmission::Retry;
            }
            self.first.take().unwrap_or(ParamAdmission::Accepted)
        }
        fn midi(&mut self, _offset: usize, _msg: [u8; 3]) {
            self.moved = true;
        }
        fn moved_by_midi(&self, _index: usize) -> bool {
            self.moved
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
    }

    fn recorder() -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of(soundcraft_dsp::plugin_info("gain").unwrap())
    }

    fn recorder_with_admission(first: Option<ParamAdmission>) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of_with_admission(soundcraft_dsp::plugin_info("gain").unwrap(), first)
    }

    fn recorder_of(info: &'static soundcraft_dsp::PluginInfo) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of_with_admission(info, None)
    }

    fn recorder_of_with_admission(
        info: &'static soundcraft_dsp::PluginInfo,
        first: Option<ParamAdmission>,
    ) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let inner = soundcraft_dsp::create(info.id).unwrap();
        let plugin = Box::new(Recorder { inner, info, sets: Arc::clone(&sets), moved: false, first, retry_remaining: 0, block_budget: None });
        (PluginSlot::test_instance(info.id.into(), 2, plugin), sets)
    }

    /// A plugin description with these parameters.
    fn info_of(ids: impl IntoIterator<Item = String>) -> &'static soundcraft_dsp::PluginInfo {
        let gain = soundcraft_dsp::plugin_info("gain").unwrap();
        let params: Vec<_> = ids.into_iter().map(|id| soundcraft_dsp::ParamInfo { id: id.leak(), ..gain.params[0] }).collect();
        Box::leak(Box::new(soundcraft_dsp::PluginInfo { params: params.leak(), ..*gain }))
    }

    /// Sends the stored values, on a track without lanes.
    fn apply_stored(slot: &mut PluginSlot, ins: &Insert) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        apply_params(slot, ins, s.track(t).unwrap(), 0, 0);
    }

    fn lane(slot: u8, param: &str, point: Option<f32>) -> AutomationLane {
        let mut l = AutomationLane::new(AutoParam::Plugin { slot, param: param.into() });
        if let Some(v) = point {
            l.set_point(0, v);
        }
        l
    }

    /// An Undo and a Redo in one frame, as two requests of a script can be: the mixer never gets the
    /// session without the value, only the request in between. Also for a value that came with the
    /// plugin's state.
    #[test]
    fn a_value_redone_before_the_next_session_is_there_again() {
        struct Shared(f32, Arc<Mutex<f32>>);
        impl Plugin for Shared {
            fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
                soundcraft_dsp::plugin_info("gain").unwrap()
            }
            fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, _id: &str, v: f32) -> bool {
                self.0 = v;
                *self.1.lock().unwrap() = v;
                true
            }
            fn param(&self, _id: &str) -> Option<f32> {
                Some(self.0)
            }
            fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
        }
        let (own, stored) = (0.8, -7.0);
        for in_state in [false, true] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let tr = s.track(t).unwrap();
            let has = Arc::new(Mutex::new(if in_state { stored } else { own }));
            let plugin = Shared(*has.lock().unwrap(), Arc::clone(&has));
            let values = in_state.then(|| {
                let mut values = LiveValues::new(plugin.info().params, vec![("gain".into(), stored)]);
                values.own_before = vec![("gain", own)];
                Arc::new(values)
            });
            let mut ins = Insert::new("gain");
            let mut slot = PluginSlot::with_room(SlotRoom::new(&ins, &plugin, values), 2, Box::new(plugin));
            ins.params.insert("gain".into(), stored);
            apply_params(&mut slot, &ins, tr, 0, 0);
            assert_eq!(*has.lock().unwrap(), stored);
            give_own(&mut slot, "gain");
            assert_eq!(*has.lock().unwrap(), own);
            apply_params(&mut slot, &ins, tr, 0, 0);
            let redone = *has.lock().unwrap();
            ins.params.clear();
            apply_params(&mut slot, &ins, tr, 0, 0);
            let undone = *has.lock().unwrap();
            assert_eq!((redone, undone), (stored, own), "in the state: {in_state} (after Redo, after Undo again)");
        }
    }

    /// Finding a plugin's latency takes the settings of an earlier clock than the block's processing
    /// pass does, so it leaves the start of the plugin to that pass.
    #[test]
    fn finding_the_latency_does_not_start_a_plugin() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = vec![{
            let mut l = lane(0, "gain", Some(0.0));
            l.set_point(99, 0.0);
            l.set_point(100, -12.0);
            l
        }];
        tr.mixer.inserts[0] = Some(Insert::new("gain"));
        let tr = s.track(t).unwrap();
        let ins = tr.mixer.inserts[0].clone().unwrap();
        let (slot, sets) = recorder();
        let mut strip = Strip::new();
        strip.plugins = vec![Some(slot)];
        let blk = Block { pos: 100, start: Some(0), frames: 16, soloed_out: false, pre_tap: false, solo_ramp: None };
        // The input is as late as in the last block, which had nothing: the value before the step.
        note_insert_latency(tr, &mut strip, blk, SignalAge::Known(50));
        let slot = strip.plugins[0].as_mut().unwrap();
        assert_eq!(sets.lock().unwrap().last().map(|s| s.1), Some(0.0));
        assert!(slot.starting, "the plugin has not started");
        // The processing pass has the final clock: the value after it, and the plugin starts there.
        apply_params(slot, &ins, tr, 0, blk.clock(SignalAge::Known(0)).at(0));
        assert_eq!(sets.lock().unwrap().last().map(|s| s.1), Some(-12.0));
        assert!(!slot.starting);
    }

    #[test]
    fn first_lane_per_param_of_this_slot_drives_it() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = vec![
            lane(0, "c", None),
            lane(1, "a", Some(5.0)),
            lane(0, "b", Some(9.0)),
            lane(0, "c", Some(7.0)),
            lane(0, "zz", Some(1.0)),
            lane(0, "b", Some(8.0)),
        ];
        let mut ins = Insert::new("gain");
        for (k, v) in [("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0)] {
            ins.params.insert(k.into(), v);
        }
        let (mut slot, sets) = recorder();
        slot.reserve_for(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        let want: Vec<(String, f32)> = [("a", 1.0), ("b", 9.0), ("c", 3.0), ("d", 4.0)].iter().map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(got, want);
        // Unchanged values are not sent again.
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), 4);
    }

    /// A lane for a parameter the insert does not store still drives the plugin. An empty lane
    /// is not a value, and it is not sent again while it holds steady.
    #[test]
    fn an_unstored_param_follows_a_nonempty_lane_and_ignores_an_empty_one() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let played = 0.4f32;
        tr.automation = vec![lane(0, "played", Some(played)), lane(0, "silent", None)];
        assert!(tr.automation[1].points.is_empty(), "the empty lane has no point to send");
        let ins = Insert::new("gain");
        let (mut slot, sets) = recorder_of(info_of(["played", "silent"].map(String::from)));
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        assert!(got.iter().any(|(k, v)| k == "played" && (*v - played).abs() < 1e-6), "{got:?}");
        assert!(!got.iter().any(|(k, _)| k == "silent"), "{got:?}");
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), got.len(), "a steady lane is not set every block");
        tr.automation.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), got.len(), "dropping the lane does not invent a value");
    }

    /// The plugin's own value, distinct from the reported default of the built-in it describes.
    struct OwnValue {
        value: f32,
        sets: Arc<Mutex<Vec<(String, f32)>>>,
    }

    impl Plugin for OwnValue {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugin_info("gain").unwrap()
        }
        fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.sets.lock().unwrap().push((id.to_string(), v));
            self.value = v;
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            (id == "gain").then_some(self.value)
        }
        fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    }

    /// Undoing the first stored override puts the live plugin back to the value it had before
    /// that override, not the default its description reports.
    #[test]
    fn a_dropped_override_restores_the_value_the_plugin_had() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let own = 0.8f32;
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(OwnValue { value: own, sets: Arc::clone(&sets) }));
        let reported = slot.plugin.info().params.iter().find(|p| p.id == "gain").unwrap().default;
        let edited = (own + reported) / 2.0;
        assert!((own - reported).abs() > 0.1 && (edited - own).abs() > 0.1 && (edited - reported).abs() > 0.1);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("gain".into(), edited);
        apply_params(&mut slot, &ins, tr, 0, 0);
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let now = slot.plugin.param("gain").unwrap();
        assert!((now - own).abs() < 1e-5, "restored {now}, own {own}, reported {reported}");
        let log = sets.lock().unwrap().clone();
        let last = log.last().unwrap();
        assert_eq!(last.0, "gain");
        assert!((last.1 - own).abs() < 1e-5, "last send {last:?}");
        assert!(log.iter().all(|(_, v)| (*v - reported).abs() > 0.1), "reported default was sent: {log:?}");
    }

    /// A plugin whose window shares its values with the audio thread has a moved value at once. Undone
    /// before the next block, the move never came by here, so the plugin is sent its own value on
    /// request; a value it did not report is not made up, and a lane keeps driving.
    #[test]
    fn a_value_moved_and_undone_between_two_blocks_goes_back_on_request() {
        /// Reports the value it started with, or none, as the hosts do for one they did not set.
        struct Shared {
            own: Option<f32>,
            has: Arc<Mutex<f32>>,
        }
        impl Plugin for Shared {
            fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
                soundcraft_dsp::plugin_info("gain").unwrap()
            }
            fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, _id: &str, v: f32) -> bool {
                *self.has.lock().unwrap() = v;
                self.own = Some(v);
                true
            }
            fn param(&self, _id: &str) -> Option<f32> {
                self.own
            }
            fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
        }
        let (own, moved, driven) = (0.8, -7.0, -3.0);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let ins = Insert::new("gain");
        for (reported, automated, want) in [(Some(own), false, own), (None, false, moved), (Some(own), true, moved)] {
            let has = Arc::new(Mutex::new(own));
            let plugin = Shared { own: reported, has: Arc::clone(&has) };
            let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(plugin));
            let tr = s.track_mut(t).unwrap();
            tr.automation = if automated { vec![lane(0, "gain", Some(driven))] } else { Vec::new() };
            apply_params(&mut slot, &ins, tr, 0, 0);
            *has.lock().unwrap() = moved;
            give_own(&mut slot, "gain");
            assert_eq!(*has.lock().unwrap(), want, "reported {reported:?}, automated {automated}");
        }
    }

    /// A parameter the plugin cannot read is not given a made-up value when the override leaves.
    #[test]
    fn a_value_the_plugin_does_not_report_is_not_invented_when_the_override_goes() {
        struct MuteRead {
            sets: Arc<Mutex<Vec<f32>>>,
        }
        impl Plugin for MuteRead {
            fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
                soundcraft_dsp::plugin_info("gain").unwrap()
            }
            fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
            fn reset(&mut self) {}
            fn set_param(&mut self, _id: &str, v: f32) -> bool {
                self.sets.lock().unwrap().push(v);
                true
            }
            fn param(&self, _id: &str) -> Option<f32> {
                None
            }
            fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
        }
        let sets = Arc::new(Mutex::new(Vec::new()));
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(MuteRead { sets: Arc::clone(&sets) }));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("gain".into(), 0.3);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let sent = sets.lock().unwrap().len();
        assert!(sent > 0);
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        // Nor when a lane lets go.
        tr.automation = vec![lane(0, "gain", Some(0.6))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        tr.automation.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let log = sets.lock().unwrap().clone();
        assert_eq!(log.len(), sent + 1, "no made-up restore: {log:?}");
    }

    /// Like a hosted adapter: a value is unknown until the host writes it, then reads back as written.
    struct KnownOnceWritten {
        value: Option<f32>,
        sets: Arc<Mutex<Vec<f32>>>,
    }

    impl Plugin for KnownOnceWritten {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugin_info("gain").unwrap()
        }
        fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _id: &str, v: f32) -> bool {
            self.sets.lock().unwrap().push(v);
            self.value = Some(v);
            true
        }
        fn param(&self, _id: &str) -> Option<f32> {
            self.value
        }
        fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    }

    /// Unreadable at the first edit, readable after it: the second edit must not take the first one for the plugin's
    /// own value, so dropping the override sends nothing back.
    #[test]
    fn an_unread_first_value_is_not_replaced_by_a_value_the_host_wrote() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(KnownOnceWritten { value: None, sets: Arc::clone(&sets) }));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        for edit in [0.3, 0.6] {
            ins.params.insert("gain".into(), edit);
            apply_params(&mut slot, &ins, tr, 0, 0);
        }
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        // A later override, after the first one went: the value it reads is still the host's.
        ins.params.insert("gain".into(), 0.9);
        apply_params(&mut slot, &ins, tr, 0, 0);
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let log = sets.lock().unwrap().clone();
        assert_eq!(log, [0.3, 0.6, 0.9], "no restore to a value the host wrote: {log:?}");
    }

    /// A lane drives a key the insert does not store, an override takes it over, then both go: the plugin is back at its
    /// own value from before the lane, never at a value the lane or the override wrote.
    #[test]
    fn a_key_no_lane_or_override_drives_any_more_goes_back_to_the_plugins_own_value() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let own = 0.8f32;
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(OwnValue { value: own, sets: Arc::clone(&sets) }));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        tr.automation = vec![lane(0, "gain", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!((slot.plugin.param("gain").unwrap() - 0.3).abs() < 1e-5, "the lane drives the unstored key");
        ins.params.insert("gain".into(), 0.5);
        tr.automation.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!((slot.plugin.param("gain").unwrap() - 0.5).abs() < 1e-5, "the override takes over");
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let now = slot.plugin.param("gain").unwrap();
        assert!((now - own).abs() < 1e-5, "back at {now}, own {own}");
    }

    /// Clearing the last lane of an unstored key gives the plugin its own value back.
    #[test]
    fn clearing_the_lane_of_an_unstored_key_restores_the_plugins_own_value() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let own = 0.8f32;
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(OwnValue { value: own, sets: Arc::clone(&sets) }));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let ins = Insert::new("gain");
        tr.automation = vec![lane(0, "gain", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), 1, "a steady lane is sent once");
        tr.automation[0].points.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let now = slot.plugin.param("gain").unwrap();
        assert!((now - own).abs() < 1e-5, "back at {now}, own {own}");
    }

    /// A plugin that reads back every key it was sent, and `own` for the rest.
    struct OwnValues {
        info: &'static soundcraft_dsp::PluginInfo,
        own: f32,
        values: HashMap<String, f32>,
        sets: Arc<Mutex<Vec<(String, f32)>>>,
    }

    impl Plugin for OwnValues {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.info
        }
        fn prepare(&mut self, _sr: f32, _mb: usize, _ch: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.sets.lock().unwrap().push((id.to_string(), v));
            self.values.insert(id.to_string(), v);
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            Some(self.values.get(id).copied().unwrap_or(self.own))
        }
        fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    }

    /// Several steady lanes for unstored keys, out of name order: each keeps driving its key in the next block, none
    /// is taken for undriven and put back to the plugin's own value.
    #[test]
    fn steady_lanes_for_several_unstored_keys_keep_driving_them() {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let plugin = OwnValues { info: info_of(["a", "b", "c"].map(String::from)), own: 0.8, values: HashMap::new(), sets: Arc::clone(&sets) };
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(plugin));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let ins = Insert::new("gain");
        tr.automation = vec![lane(0, "c", Some(0.1)), lane(0, "a", Some(0.2)), lane(0, "b", Some(0.3))];
        for _ in 0..3 {
            apply_params(&mut slot, &ins, tr, 0, 0);
        }
        let log = sets.lock().unwrap().clone();
        assert_eq!(log.len(), 3, "each lane sent once: {log:?}");
        for (k, v) in [("a", 0.2), ("b", 0.3), ("c", 0.1)] {
            let now = slot.plugin.param(k).unwrap();
            assert!((now - v).abs() < 1e-5, "{k} at {now}, its lane at {v}: {log:?}");
        }
        // One lane goes and another moves: each parameter still follows its own.
        tr.automation = vec![lane(0, "c", Some(0.6)), lane(0, "b", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        for (k, v) in [("a", 0.8), ("b", 0.3), ("c", 0.6)] {
            let now = slot.plugin.param(k).unwrap();
            assert!((now - v).abs() < 1e-5, "{k} at {now}, not {v}");
        }
    }

    /// Values the plugin has from its state are left alone, also when other stored keys come and go
    /// around them, until they change or a lane drives them. The control thread is told of a value
    /// only once the plugin has played with it.
    #[test]
    fn values_of_the_saved_state_are_sent_only_once_changed() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut ins = Insert::new("gain");
        ins.set_state_bytes(b"state");
        ins.params.extend(["b", "c"].map(|k| (k.to_string(), 0.5)));
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let flag = crate::settled_flag(&s, t, 0, |_| Some(0.5)).unwrap();
        crate::note_settled(&mut s, &flag);
        let (mut slot, sets) = recorder_of(info_of(["a", "b", "c", "d"].map(String::from)));
        slot.take_values(Arc::new(LiveValues::new(slot.plugin.info().params, crate::settled_values(&s, t, 0))));
        let values = slot.values.clone().unwrap();
        let played = || values.played().into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        let sent = |slot: &mut PluginSlot, s: &Session| {
            let tr = s.track(t).unwrap();
            apply_params(slot, tr.mixer.inserts[0].as_ref().unwrap(), tr, 0, 0);
            std::mem::take(&mut *sets.lock().unwrap()).into_iter().map(|(k, _)| k).collect::<Vec<_>>()
        };
        fn stored(s: &mut Session, t: TrackId) -> &mut std::collections::BTreeMap<String, f32> {
            &mut s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params
        }
        stored(&mut s, t).insert("d".into(), 0.5);
        assert_eq!(sent(&mut slot, &s), ["d"], "stored since the instance was made");
        assert!(sent(&mut slot, &s).is_empty());
        assert_eq!(played(), ["b", "c"], "no block was processed with the other");
        contain_failure(&mut slot, &mut [], 0);
        assert!(sent(&mut slot, &s).is_empty());
        assert_eq!(played(), ["b", "c", "d"]);
        stored(&mut s, t).insert("a".into(), 0.5);
        let after = sent(&mut slot, &s);
        assert!(after.contains(&"a".into()) && !after.contains(&"b".into()) && !after.contains(&"c".into()), "{after:?}");
        stored(&mut s, t).insert("b".into(), 0.75);
        assert_eq!(sent(&mut slot, &s), ["b"], "an edit");
        assert!(!played().contains(&"b") && played().contains(&"c"), "{:?}", played());
        contain_failure(&mut slot, &mut [], 0);
        s.track_mut(t).unwrap().automation = vec![lane(0, "c", Some(0.5))];
        assert_eq!(sent(&mut slot, &s), ["c"], "a lane, also at the value the state holds");
        contain_failure(&mut slot, &mut [], 0);
        assert!(sent(&mut slot, &s).is_empty());
        assert_eq!(played(), ["a", "b", "d"], "a state can hold any value of the lane");
    }

    /// A value from the state counts only for the stored value it was noted with: when that one is
    /// removed (Undo, say) and stored again, it is sent.
    #[test]
    fn a_value_stored_again_is_sent_although_the_state_held_it() {
        let (mut slot, sets) = recorder_of(info_of(["a", "b"].map(String::from)));
        slot.take_values(Arc::new(LiveValues::new(slot.plugin.info().params, vec![("a".into(), 0.5)])));
        let mut ins = Insert::new("gain");
        for stored in [true, false, true] {
            ins.params.clear();
            ins.params.extend(stored.then(|| ("a".to_string(), 0.5)));
            assert!(sets.lock().unwrap().is_empty());
            apply_stored(&mut slot, &ins);
        }
        assert_eq!(*sets.lock().unwrap(), [("a".to_string(), 0.5)]);
    }

    /// A controller that moves a parameter leaves the plugin's state with another value than the one
    /// stored, so that one has to be sent again after a reopen.
    #[test]
    fn a_stored_value_a_controller_replaced_is_not_noted() {
        let (mut slot, _) = recorder_of(info_of(["a"].map(String::from)));
        slot.take_values(Arc::new(LiveValues::new(slot.plugin.info().params, vec![("a".into(), 0.5)])));
        let mut ins = Insert::new("gain");
        let mut block = |slot: &mut PluginSlot, stored: f32, moved: bool| {
            ins.params.insert("a".into(), stored);
            apply_stored(slot, &ins);
            if moved {
                slot.plugin.midi(0, [0xB0, 74, 127]);
            }
            forget_moved(slot);
            contain_failure(slot, &mut [], 0);
            slot.values.as_ref().unwrap().played()
        };
        assert_eq!(block(&mut slot, 0.5, false), [("a", 0.5)]);
        assert_eq!(block(&mut slot, 0.5, true), []);
        assert_eq!(block(&mut slot, 0.5, false), []);
        block(&mut slot, 0.75, true);
        assert_eq!(block(&mut slot, 0.75, false), [], "the controller came after the value");
        block(&mut slot, 0.25, false);
        assert_eq!(block(&mut slot, 0.25, false), [("a", 0.25)]);
    }

    /// `apply_params` runs in the audio callback: whatever the session stores or automates, and
    /// however that changes, it works in the storage the slot was made with.
    #[test]
    fn stored_values_and_lanes_that_come_and_go_use_the_storage_of_the_slot() {
        let ids: Vec<String> = (0..64).map(|i| format!("p{i:02}")).collect();
        let (mut slot, _) = recorder_of(info_of(ids.clone()));
        let storage = |s: &PluginSlot| {
            [
                (s.applied.as_ptr() as usize, s.applied.capacity()),
                (s.holds.as_ptr() as usize, s.holds.capacity()),
                (s.lanes.as_ptr() as usize, s.lanes.capacity()),
            ]
        };
        let made = storage(&slot);
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        for split in [0, 64, 1, 40, 0, 63] {
            let (stored, automated) = ids.split_at(split);
            let mut ins = Insert::new("gain");
            ins.params.extend(stored.iter().map(|id| (id.clone(), 0.5)));
            tr.automation = automated.iter().map(|id| lane(0, id, Some(0.2))).collect();
            apply_params(&mut slot, &ins, tr, 0, 0);
            assert_eq!(storage(&slot), made, "{split} stored");
        }
    }

    /// A session can store keys, and have lanes for keys, that the plugin no longer has. Every
    /// parameter it does have can be added to those while it plays, and even more such keys: the
    /// storage of the slot still does not move, and every parameter is still sent.
    #[test]
    fn parameters_added_next_to_obsolete_keys_use_the_storage_of_the_slot() {
        let ids: Vec<String> = (0..64).map(|i| format!("p{i:02}")).collect();
        // Before, between and after the plugin's own keys in the map's order.
        let gone = |n: usize| (0..n).map(|i| format!("{}{i:03}", ["a", "p1x", "z"][i % 3])).collect::<Vec<_>>();
        let (mut slot, sets) = recorder_of(info_of(ids.clone()));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.extend(gone(48).into_iter().map(|id| (id, 0.5)));
        slot.reserve_for(&ins);
        let storage = |s: &PluginSlot| (s.applied.as_ptr(), s.applied.capacity(), s.lanes.as_ptr(), s.lanes.capacity());
        let made = storage(&slot);
        apply_params(&mut slot, &ins, tr, 0, 0);
        for (stored, obsolete, value) in [(1, 48, 0.1), (64, 48, 0.2), (0, 0, 0.3), (64, 48, 0.4), (64, 400, 0.6), (0, 400, 0.7)] {
            ins.params.clear();
            ins.params.extend(gone(obsolete).into_iter().map(|id| (id, 0.5)));
            ins.params.extend(ids.iter().take(stored).map(|id| (id.clone(), value)));
            tr.automation = gone(400).iter().chain(ids.iter().skip(stored)).map(|id| lane(0, id, Some(value))).collect();
            sets.lock().unwrap().clear();
            apply_params(&mut slot, &ins, tr, 0, 0);
            assert_eq!(storage(&slot), made, "{stored} stored, {obsolete} obsolete");
            let log = sets.lock().unwrap().clone();
            for id in &ids {
                assert!(log.iter().any(|(k, v)| k == id && (*v - value).abs() < 1e-6), "{id} was not sent with {stored} stored");
            }
        }
    }

    /// A session can hold several lanes for one parameter; the first counts. More of them than the
    /// slot has room for do not push out another parameter's lane, wherever that one is.
    #[test]
    fn repeated_lanes_for_a_parameter_leave_room_for_the_others() {
        let (mut slot, sets) = recorder_of(info_of(["a", "b"].map(String::from)));
        let made = (slot.lanes.as_ptr(), slot.lanes.capacity());
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        let repeats = made.1 + 8;
        // Unstored, then stored in the insert: the two ways a lane reaches the plugin.
        for value in [0.2, 0.4] {
            tr.automation = vec![lane(0, "a", Some(value))];
            tr.automation.extend((0..repeats).map(|_| lane(0, "a", Some(0.9))));
            tr.automation.push(lane(0, "b", Some(value + 0.1)));
            sets.lock().unwrap().clear();
            apply_params(&mut slot, &ins, tr, 0, 0);
            let log = sets.lock().unwrap().clone();
            for (id, v) in [("a", value), ("b", value + 0.1)] {
                let sent: Vec<f32> = log.iter().filter(|(k, _)| k == id).map(|(_, v)| *v).collect();
                assert!(sent.len() == 1 && (sent[0] - v).abs() < 1e-6, "{id} was sent {sent:?}, its first lane is at {v}");
            }
            assert_eq!((slot.lanes.as_ptr(), slot.lanes.capacity()), made, "the storage of the slot moved");
            ins.params.extend(["a", "b"].map(|id| (id.to_string(), 0.5)));
        }
    }

    /// A stored value goes and a lane takes the parameter over in the same block: it follows the
    /// lane, and still gets the plugin's own value back when that ends.
    #[test]
    fn a_lane_that_takes_over_from_a_stored_value_keeps_the_plugins_own_value() {
        let own = 0.8f32;
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(OwnValue { value: own, sets: Arc::default() }));
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("gain".into(), 0.5);
        apply_params(&mut slot, &ins, tr, 0, 0);
        ins.params.clear();
        tr.automation = vec![lane(0, "gain", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!((slot.plugin.param("gain").unwrap() - 0.3).abs() < 1e-5, "the lane drives it");
        tr.automation.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!((slot.plugin.param("gain").unwrap() - own).abs() < 1e-5, "back at its own value");
    }

    /// One override replaced by another of the same value: the new key is sent, though the map keeps its length.
    #[test]
    fn an_override_moved_to_another_key_is_sent() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("a".into(), 0.5);
        let (mut slot, sets) = recorder_of(info_of(["a", "b"].map(String::from)));
        apply_params(&mut slot, &ins, tr, 0, 0);
        ins.params.clear();
        ins.params.insert("b".into(), 0.5);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let log = sets.lock().unwrap().clone();
        assert!(log.iter().any(|(k, v)| k == "b" && (*v - 0.5).abs() < 1e-6), "{log:?}");
    }

    /// A lane replaced at the same index by a lane for another key, with the same value: the new key is sent.
    #[test]
    fn a_lane_replaced_by_one_for_another_key_is_sent() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let ins = Insert::new("gain");
        let (mut slot, sets) = recorder_of(info_of(["a", "b"].map(String::from)));
        tr.automation = vec![lane(0, "a", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        tr.automation = vec![lane(0, "b", Some(0.3))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        let log = sets.lock().unwrap().clone();
        assert!(log.iter().any(|(k, v)| k == "b" && (*v - 0.3).abs() < 1e-6), "{log:?}");
    }

    /// Many lanes for keys the insert does not store: every later block stays linear in the lanes.
    /// No wall-clock bound (the test rules leave timings out): a quadratic search over this many
    /// lanes would stall the test until the runner's timeout.
    #[test]
    fn many_unstored_lanes_apply_again_without_a_quadratic_search() {
        let n = 40_000;
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = (0..n).rev().map(|i| lane(0, &format!("p{i:06}"), Some(i as f32))).collect();
        let ins = Insert::new("gain");
        let (mut slot, sets) = recorder_of(info_of((0..n).map(|i| format!("p{i:06}"))));
        apply_params(&mut slot, &ins, tr, 0, 0);
        let first = sets.lock().unwrap().len();
        assert_eq!(first, n, "every lane is played once");
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), first, "an unchanged block sends nothing again");
    }

    #[test]
    fn retries_the_same_target_after_a_setter_refusal() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("gain".into(), 0.5);
        let (mut slot, attempts) = recorder_with_admission(Some(ParamAdmission::Retry));

        for _ in 0..3 {
            apply_params(&mut slot, &ins, tr, 0, 0);
        }
        let attempted = attempts.lock().unwrap();
        assert_eq!(attempted.as_slice(), &[("gain".to_string(), 0.5), ("gain".to_string(), 0.5)]);
    }

    #[test]
    fn full_queue_bounds_attempts_without_losing_pending_targets() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let track = s.track(t).unwrap();
        let mut insert = Insert::new("gain");
        for key in ["a", "b", "c"] {
            insert.params.insert(key.into(), 0.5);
        }
        let sets = Arc::new(Mutex::new(Vec::new()));
        let plugin = Box::new(Recorder {
            inner: soundcraft_dsp::create("gain").unwrap(),
            info: soundcraft_dsp::plugin_info("gain").unwrap(),
            moved: false,
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 3,
            block_budget: None,
        });
        let mut slot = PluginSlot::test_instance("gain".into(), 2, plugin);
        slot.reserve_for(&insert);

        for _ in 0..3 {
            apply_params(&mut slot, &insert, track, 0, 0);
        }
        assert!(sets.lock().unwrap().iter().all(|(k, _)| k == "a"));
        sets.lock().unwrap().clear();

        apply_params(&mut slot, &insert, track, 0, 0);
        apply_params(&mut slot, &insert, track, 0, 0);
        assert_eq!(sets.lock().unwrap().as_slice(), &[("a".into(), 0.5), ("b".into(), 0.5), ("c".into(), 0.5)]);
    }

    #[test]
    fn a_rejected_target_is_not_retried_until_its_value_changes() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let track = s.track(t).unwrap();
        let mut insert = Insert::new("gain");
        insert.params.insert("gain".into(), 0.5);
        let (mut slot, attempts) = recorder_with_admission(Some(ParamAdmission::Rejected));
        for _ in 0..8 {
            apply_params(&mut slot, &insert, track, 0, 0);
        }
        insert.params.insert("gain".into(), 0.25);
        for _ in 0..8 {
            apply_params(&mut slot, &insert, track, 0, 0);
        }
        assert_eq!(attempts.lock().unwrap().as_slice(), &[("gain".into(), 0.5), ("gain".into(), 0.25)]);
    }

    /// The plugin's own value of a key the insert no longer stores waits for room, too, and a stored
    /// value it had no room for is not noted as played.
    #[test]
    fn a_dropped_key_is_given_back_after_queue_pressure() {
        let full = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let plugin = QueueGain { gain: soundcraft_dsp::create("gain").unwrap(), full: Arc::clone(&full) };
        let own = plugin.param("gain").unwrap();
        let mut slot = PluginSlot::test_instance("clap:fixture.gain".into(), 2, Box::new(plugin));
        slot.take_values(Arc::new(LiveValues::new(slot.plugin.info().params, Vec::new())));
        let mut stored = Insert::new("clap:fixture.gain");
        stored.params.insert("gain".into(), own - 6.0);
        full.store(true, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..3 {
            apply_stored(&mut slot, &stored);
            contain_failure(&mut slot, &mut [], 0);
        }
        let played = slot.values.as_ref().unwrap().played();
        assert!(played.is_empty(), "{played:?}");
        full.store(false, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..3 {
            apply_stored(&mut slot, &stored);
            contain_failure(&mut slot, &mut [], 0);
        }
        assert_eq!(slot.values.as_ref().unwrap().played(), [("gain", own - 6.0)]);

        let dropped = Insert::new("clap:fixture.gain");
        full.store(true, std::sync::atomic::Ordering::Relaxed);
        apply_stored(&mut slot, &dropped);
        assert_eq!(slot.plugin.param("gain"), Some(own - 6.0));
        full.store(false, std::sync::atomic::Ordering::Relaxed);
        apply_stored(&mut slot, &dropped);
        assert_eq!(slot.plugin.param("gain"), Some(own));
    }

    /// Test a real DSP parameter through a host whose queue can temporarily be full.
    struct QueueGain {
        gain: Box<dyn Plugin>,
        full: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Plugin for QueueGain {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.gain.info()
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.gain.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.gain.reset();
        }
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            self.admit_param(id, value) == ParamAdmission::Accepted
        }
        fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
            if self.full.load(std::sync::atomic::Ordering::Relaxed) { ParamAdmission::Retry } else { self.gain.admit_param(id, value) }
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.gain.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.gain.process(io, frames);
        }
    }

    fn gains_after_blocks(blocks: &[(bool, bool)]) -> Vec<f32> {
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let track = session.track_mut(track).unwrap();
        let full = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let plugin = QueueGain { gain: soundcraft_dsp::create("gain").unwrap(), full: Arc::clone(&full) };
        let mut slot = PluginSlot::test_instance("gain".into(), 2, Box::new(plugin));
        let insert = Insert::new("gain");
        blocks
            .iter()
            .map(|&(automation, no_room)| {
                track.automation = if automation { vec![lane(0, "gain", Some(-12.0))] } else { Vec::new() };
                full.store(no_room, std::sync::atomic::Ordering::Relaxed);
                apply_params(&mut slot, &insert, track, 0, 0);
                slot.plugin.param("gain").unwrap()
            })
            .collect()
    }

    #[test]
    fn a_flat_unstored_lane_is_retried_after_queue_pressure() {
        let values = gains_after_blocks(&[(true, true), (true, false), (true, false)]);
        assert_ne!(values[0], values[1]);
        assert_eq!(values[1], -12.0);
        assert_eq!(values[1], values[2]);
    }

    #[test]
    fn an_unstored_lane_gives_back_its_original_value_after_queue_pressure() {
        let values = gains_after_blocks(&[(false, false), (true, false), (false, true), (false, false)]);
        assert_ne!(values[0], values[1]);
        assert_eq!(values[1], values[2]);
        assert_eq!(values[0], values[3]);
    }

    #[test]
    fn an_audition_plays_over_the_stored_solo_and_its_lane_until_cleared() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = vec![lane(0, crate::AUDITION_PARAM, Some(4.0))];
        let mut ins = Insert::new("gain");
        ins.params.insert(crate::AUDITION_PARAM.into(), 0.0);
        let (mut slot, sets) = recorder();
        let last = |sets: &Arc<Mutex<Vec<(String, f32)>>>| sets.lock().unwrap().last().cloned().map(|(_, v)| v);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(last(&sets), Some(4.0), "the lane plays");
        slot.audition = Some(2.0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(last(&sets), Some(2.0), "the audition plays over it");
        slot.audition = None;
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(last(&sets), Some(4.0), "cleared, the lane plays again");
        assert_eq!(ins.params[crate::AUDITION_PARAM], 0.0, "the session is untouched");
    }

    #[test]
    fn an_audition_plays_on_an_insert_stored_without_solo() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("cleanq");
        ins.params.insert("output_gain".into(), 0.0);
        let (mut slot, sets) = recorder_of(soundcraft_dsp::plugin_info("cleanq").unwrap());
        let solo = |sets: &Arc<Mutex<Vec<(String, f32)>>>| {
            sets.lock().unwrap().iter().filter(|(k, _)| k == crate::AUDITION_PARAM).map(|(_, v)| *v).collect::<Vec<_>>()
        };
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(solo(&sets), [0.0], "nothing held: the default, once");
        slot.audition = Some(3.0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(solo(&sets), [0.0, 3.0], "sent once");
        slot.audition = None;
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(solo(&sets), [0.0, 3.0, 0.0], "ended: the plugin's default");
    }

    #[test]
    fn an_audition_plays_over_a_solo_lane_the_insert_does_not_store() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = vec![lane(0, crate::AUDITION_PARAM, Some(4.0))];
        let ins = Insert::new("cleanq");
        // The real plugin: the lane compares what it sent with the value the plugin reports.
        let mut slot = PluginSlot::test_instance("cleanq".into(), 2, soundcraft_dsp::create("cleanq").unwrap());
        // Several blocks each: the lane must not take the band back while the audition holds it.
        let mut play = |audition: Option<f32>, tr: &Track| {
            slot.audition = audition;
            for _ in 0..3 {
                apply_params(&mut slot, &ins, tr, 0, 0);
                assert_eq!(slot.plugin.param(crate::AUDITION_PARAM), Some(audition.unwrap_or(if tr.automation.is_empty() { 0.0 } else { 4.0 })));
            }
        };
        play(None, tr);
        play(Some(2.0), tr);
        play(None, tr);
        tr.automation.clear();
        play(None, tr);
    }

    #[test]
    fn another_inserts_map_on_a_reused_instance_is_sent_by_name() {
        // Two CleanQs with equal-sized maps swapped onto one instance: one stores output gain 1,
        // the other solo 1. The solo must reach the plugin, not pass for the old output gain.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut a = Insert::new("cleanq");
        a.params.insert("b01_on".into(), 2.0);
        a.params.insert("output_gain".into(), 1.0);
        let mut b = Insert::new("cleanq");
        b.params.insert("b01_on".into(), 2.0);
        b.params.insert(crate::AUDITION_PARAM.into(), 1.0);
        let (mut slot, sets) = recorder_of(soundcraft_dsp::plugin_info("cleanq").unwrap());
        apply_params(&mut slot, &a, tr, 0, 0);
        sets.lock().unwrap().clear();
        apply_params(&mut slot, &b, tr, 0, 0);
        let sent = sets.lock().unwrap().clone();
        assert!(sent.contains(&(crate::AUDITION_PARAM.to_string(), 1.0)), "{sent:?}");
        assert!(sent.contains(&("b01_on".to_string(), 2.0)), "every value afresh: {sent:?}");
    }

    #[test]
    fn a_parameter_the_incoming_map_lacks_goes_back_to_its_default() {
        // Swapped onto one instance: +12 dB output gain stored, then a map without output gain.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut a = Insert::new("cleanq");
        a.params.insert("b01_on".into(), 2.0);
        a.params.insert("output_gain".into(), 12.0);
        let mut b = Insert::new("cleanq");
        b.params.insert("b01_on".into(), 2.0);
        b.params.insert(crate::AUDITION_PARAM.into(), 0.0);
        let (mut slot, sets) = recorder_of(soundcraft_dsp::plugin_info("cleanq").unwrap());
        apply_params(&mut slot, &a, tr, 0, 0);
        sets.lock().unwrap().clear();
        apply_params(&mut slot, &b, tr, 0, 0);
        let gain = sets.lock().unwrap().iter().filter(|(k, _)| k == "output_gain").map(|(_, v)| *v).next_back();
        assert_eq!(gain, Some(0.0), "the +12 dB trim does not survive the swap");
        sets.lock().unwrap().clear();
        apply_params(&mut slot, &b, tr, 0, 0);
        let after = sets.lock().unwrap().clone();
        assert!(after.is_empty(), "then nothing more: {after:?}");
    }

    #[test]
    fn a_third_party_plugin_gets_its_own_value_back_when_its_map_drops_it() {
        // A CLAP insert whose map drops `gain` (Undo of an edit the saved state didn't hold): its
        // baseline is its saved state, so it gets the value it had before, not the factory default.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut edited = Insert::new("clap:fixture.gain");
        edited.params.insert("gain".into(), 12.0);
        let saved = Insert::new("clap:fixture.gain");
        let (mut slot, sets) = recorder_of(soundcraft_dsp::plugin_info("gain").unwrap());
        slot.id = "clap:fixture.gain".into();
        let mut loaded = soundcraft_dsp::create("gain").unwrap();
        loaded.set_param("gain", -3.0);
        slot.plugin = Box::new(Recorder {
            inner: loaded,
            info: slot.plugin.info(),
            sets: Arc::clone(&sets),
            moved: false,
            first: None,
            retry_remaining: 0,
            block_budget: None,
        });
        apply_params(&mut slot, &edited, tr, 0, 0);
        sets.lock().unwrap().clear();
        apply_params(&mut slot, &saved, tr, 0, 0);
        let sent = sets.lock().unwrap().clone();
        assert_eq!(sent, [("gain".to_string(), -3.0)], "the value from the saved state, not the default");
    }

    /// An edit in the plugin's own window moves the plugin off a lane, also a flat one on a stored
    /// value: the lane takes it back with the next block, as it plays in a bounce.
    #[test]
    fn a_lane_on_a_stored_value_takes_back_an_edit_in_the_plugins_window() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("clap:fixture.gain");
        ins.params.insert("gain".into(), 3.0);
        let mut slot = PluginSlot::test_instance("clap:fixture.gain".into(), 2, soundcraft_dsp::create("gain").unwrap());
        slot.reserve_for(&ins);
        for (automated, plays) in [(true, -12.0), (false, 6.0)] {
            tr.automation = if automated { vec![lane(0, "gain", Some(-12.0))] } else { Vec::new() };
            apply_params(&mut slot, &ins, tr, 0, 0);
            slot.plugin.set_param("gain", 6.0);
            apply_params(&mut slot, &ins, tr, 0, 0);
            assert_eq!(slot.plugin.param("gain"), Some(plays), "automated: {automated}");
        }
    }

    #[test]
    fn a_solo_that_leaves_the_stored_params_goes_back_to_the_default() {
        // An older insert without `solo`; an edit stores it; an audition plays band 2; Undo takes
        // the edit (and its key) away and ends the audition.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut legacy = Insert::new("cleanq");
        legacy.params.insert("output_gain".into(), 0.0);
        let mut edited = legacy.clone();
        edited.params.insert(crate::AUDITION_PARAM.into(), 0.0);
        let (mut slot, sets) = recorder_of(soundcraft_dsp::plugin_info("cleanq").unwrap());
        let solo = |sets: &Arc<Mutex<Vec<(String, f32)>>>| {
            sets.lock().unwrap().iter().filter(|(k, _)| k == crate::AUDITION_PARAM).map(|(_, v)| *v).next_back()
        };
        apply_params(&mut slot, &legacy, tr, 0, 0);
        apply_params(&mut slot, &edited, tr, 0, 0);
        slot.audition = Some(2.0);
        apply_params(&mut slot, &edited, tr, 0, 0);
        assert_eq!(solo(&sets), Some(2.0));
        slot.audition = None;
        apply_params(&mut slot, &legacy, tr, 0, 0);
        assert_eq!(solo(&sets), Some(0.0), "the plugin no longer plays band 2");
    }

    #[test]
    fn deferred_stored_target_is_not_starved_by_changing_earlier_lanes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let sets = Arc::new(Mutex::new(Vec::new()));
        let budget = Arc::new(AtomicUsize::new(768));
        let recorder = Recorder {
            inner: soundcraft_dsp::create("gain").unwrap(),
            info: soundcraft_dsp::plugin_info("gain").unwrap(),
            moved: false,
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 0,
            block_budget: Some(Arc::clone(&budget)),
        };
        let mut slot = PluginSlot::test_instance("clap:fixture.many-params".into(), 2, Box::new(recorder));
        let mut ins = Insert::new("clap:fixture.many-params");
        for i in 1000..1768 {
            let key = i.to_string();
            ins.params.insert(key.clone(), 0.0);
            let mut l = lane(0, &key, Some(1.0));
            l.set_point(1, 2.0);
            l.set_point(2, 3.0);
            tr.automation.push(l);
        }
        ins.params.insert("1768".into(), 42.0);
        slot.reserve_for(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(slot.applied[768].1.is_nan());
        assert_eq!(sets.lock().unwrap().len(), 769, "one refused target is enough");
        sets.lock().unwrap().clear();
        budget.store(768, Ordering::Relaxed);
        apply_params(&mut slot, &ins, tr, 0, 1);
        assert_eq!(slot.applied[768].1, 42.0);
        let attempted = sets.lock().unwrap();
        assert_eq!(attempted.first().unwrap(), &("1768".into(), 42.0));
        assert_eq!(attempted[1], ("1000".into(), 2.0), "the wrap still evaluates the correct automation lane");
        assert_eq!(attempted.len(), 769);
    }

    // Use three real parameter IDs and a one-write queue to model repeated drains.
    fn admitted_after_drains(stored: usize) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut session = Session::default();
        let t = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let track = session.track_mut(t).unwrap();
        let sets = Arc::new(Mutex::new(Vec::new()));
        let budget = Arc::new(AtomicUsize::new(0));
        let recorder = Recorder {
            inner: soundcraft_dsp::create("cleanq").unwrap(),
            info: soundcraft_dsp::plugin_info("cleanq").unwrap(),
            moved: false,
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 0,
            block_budget: Some(Arc::clone(&budget)),
        };
        let mut slot = PluginSlot::test_instance("clap:fixture.pressure".into(), 2, Box::new(recorder));
        let mut insert = Insert::new(&slot.id);
        let mut ids = slot.plugin.info().params.iter().take(3).map(|p| p.id).collect::<Vec<_>>();
        ids.sort_unstable();
        for (i, &id) in ids.iter().enumerate() {
            if i < stored {
                insert.params.insert(id.into(), 0.0);
            }
            let mut l = lane(0, id, Some(1.0));
            if i < 2 {
                l.set_point(3, 4.0);
            }
            track.automation.push(l);
        }
        // The last lane is flat. It must get a turn, then yield to the changing lanes again.
        for (pos, expected) in (0..).zip(ids.iter().chain(ids.first())) {
            budget.store(1, Ordering::Relaxed);
            apply_params(&mut slot, &insert, track, 0, pos);
            let mut attempts = sets.lock().unwrap();
            assert_eq!(attempts[0].0, *expected, "first admitted on visit {pos}");
            assert!(attempts.len() <= 2, "stop after the first refusal");
            attempts.clear();
        }
    }

    #[test]
    fn unstored_lane_progresses_when_stored_targets_saturate_the_queue() {
        admitted_after_drains(2);
    }

    #[test]
    fn unstored_lane_progresses_when_earlier_lanes_saturate_the_queue() {
        admitted_after_drains(0);
    }

    /// A third-party gain at -3 dB of its own with a queue that takes `budget` more values, and what
    /// it was sent.
    fn pressed_gain() -> (PluginSlot, Arc<std::sync::atomic::AtomicUsize>, Arc<Mutex<Vec<(String, f32)>>>) {
        let budget = Arc::new(std::sync::atomic::AtomicUsize::new(usize::MAX));
        let sets = Arc::new(Mutex::new(Vec::new()));
        let mut inner = soundcraft_dsp::create("gain").unwrap();
        inner.set_param("gain", -3.0);
        let info = inner.info();
        let plugin =
            Recorder { inner, info, sets: Arc::clone(&sets), moved: false, first: None, retry_remaining: 0, block_budget: Some(Arc::clone(&budget)) };
        (PluginSlot::test_instance("clap:fixture.gain".into(), 2, Box::new(plugin)), budget, sets)
    }

    /// A stored value that goes away while the plugin's queue is full: the plugin gets its own value
    /// back once there is room, and only once.
    #[test]
    fn a_dropped_stored_value_is_given_back_after_queue_pressure() {
        use std::sync::atomic::Ordering;
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let (mut slot, budget, sets) = pressed_gain();
        let mut ins = Insert::new("clap:fixture.gain");
        ins.params.insert("gain".into(), 6.0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        ins.params.clear();
        budget.store(0, Ordering::Relaxed);
        apply_params(&mut slot, &ins, tr, 0, 0);
        budget.store(9, Ordering::Relaxed);
        for _ in 0..2 {
            apply_params(&mut slot, &ins, tr, 0, 0);
        }
        let own = ("gain".to_string(), -3.0);
        assert_eq!(*sets.lock().unwrap(), [("gain".to_string(), 6.0), own.clone(), own], "stored, refused, given back");
    }

    /// A lane takes over from a stored value but goes away before the full queue let it start.
    #[test]
    fn a_lane_that_never_got_through_a_full_queue_does_not_keep_the_plugins_own_value() {
        use std::sync::atomic::Ordering;
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let (mut slot, budget, sets) = pressed_gain();
        let mut ins = Insert::new("clap:fixture.gain");
        ins.params.insert("gain".into(), 6.0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        // The new key comes first and is refused, so the lane has no turn yet.
        ins.params.clear();
        ins.params.insert("a".into(), 1.0);
        tr.automation = vec![lane(0, "gain", Some(9.0))];
        budget.store(0, Ordering::Relaxed);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(slot.holds.is_empty());
        tr.automation.clear();
        budget.store(9, Ordering::Relaxed);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(sets.lock().unwrap().contains(&("gain".to_string(), -3.0)), "{:?}", sets.lock().unwrap());
    }

    /// A gain that logs how each parameter was set: a value restored from the session as
    /// `restore <id>`, a chosen one as `<id>`.
    struct IntentLog {
        inner: Box<dyn Plugin>,
        info: &'static soundcraft_dsp::PluginInfo,
        sets: Arc<Mutex<Vec<(String, f32)>>>,
    }

    impl Plugin for IntentLog {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.info
        }
        fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
            self.inner.prepare(sr, mb, ch);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, v: f32) -> bool {
            self.sets.lock().unwrap().push((id.to_string(), v));
            true
        }
        fn admit_restored_param(&mut self, id: &str, v: f32) -> ParamAdmission {
            self.sets.lock().unwrap().push((format!("restore {id}"), v));
            ParamAdmission::Accepted
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
    }

    fn intent_log(ins: &Insert) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let info = info_of(["a", "b", "c", "d"].map(String::from));
        let plugin = Box::new(IntentLog { inner: soundcraft_dsp::create("gain").unwrap(), info, sets: Arc::clone(&sets) });
        let mut slot = PluginSlot::test_instance("gain".into(), 2, plugin);
        slot.reserve_for(ins);
        (slot, sets)
    }

    fn pairs(v: &[(&str, f32)]) -> Vec<(String, f32)> {
        v.iter().map(|(k, x)| (k.to_string(), *x)).collect()
    }

    #[test]
    fn only_the_first_pass_over_stored_params_restores_them() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("b".into(), 1.0);
        ins.params.insert("d".into(), 2.0);
        let (mut slot, sets) = intent_log(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        // An edit to a stored param, and a new one, are chosen, also when they equal a default.
        ins.params.insert("b".into(), 0.0);
        ins.params.insert("c".into(), 0.0);
        slot.reserve_for(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        // The new key makes the slot send every value again; only the changed ones are choices.
        assert_eq!(got, pairs(&[("restore b", 1.0), ("restore d", 2.0), ("b", 0.0), ("c", 0.0), ("restore d", 2.0)]));
        // Automation is a choice from the first pass on.
        tr.automation = vec![lane(0, "b", Some(0.0))];
        let (mut slot, sets) = intent_log(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        assert!(got.contains(&("b".to_string(), 0.0)), "{got:?}");
        assert!(got.contains(&("restore c".to_string(), 0.0)), "{got:?}");
    }

    #[test]
    fn a_lane_taking_over_a_restored_value_sends_it_even_when_the_number_is_the_same() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("a".into(), 0.0);
        ins.params.insert("b".into(), 0.0);
        let (mut slot, sets) = intent_log(&ins);
        apply_params(&mut slot, &ins, tr, 0, 0);
        // A lane for `a` starts reading, at the number that was restored.
        tr.automation = vec![lane(0, "a", Some(0.0))];
        apply_params(&mut slot, &ins, tr, 0, 0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        assert_eq!(got, pairs(&[("restore a", 0.0), ("restore b", 0.0), ("a", 0.0)]), "sent once, and not again while it stays the same");
    }

    #[test]
    fn a_param_dropped_from_the_map_goes_back_to_its_default() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let (mut slot, sets) = recorder();
        // Nothing was sent yet: an empty map leaves the plugin's own state alone.
        let mut ins = Insert::new("gain");
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(sets.lock().unwrap().is_empty());
        ins.params.insert("gain".into(), -6.0);
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(*sets.lock().unwrap(), vec![("gain".to_string(), -6.0)]);
        // An Undo to the sparser map restores the default the plugin had before.
        ins.params.clear();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().last(), Some(&("gain".to_string(), 0.0)));
        assert_eq!(sets.lock().unwrap().len(), 2);
        // And only once.
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), 2);
    }

    #[test]
    fn many_params_and_lanes_apply_without_a_quadratic_search() {
        let n = 40_000;
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        tr.automation = (0..n).rev().map(|i| lane(0, &format!("p{i:06}"), Some(i as f32))).collect();
        let mut ins = Insert::new("gain");
        for i in 0..n {
            ins.params.insert(format!("p{i:06}"), -1.0);
        }
        let (mut slot, sets) = recorder();
        slot.reserve_for(&ins);
        let start = std::time::Instant::now();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        let got = sets.lock().unwrap();
        assert_eq!(got.len(), n);
        assert!(got.iter().all(|(k, v)| k == &format!("p{:06}", *v as usize)));
    }
}
