use super::automation::{FaderEnd, Level, SendEnd, apply_gain, fader_ramp, transport_at, trim_level, volume_level};
use super::clips::{ClipFx, clip_fx_params, render_clip, within_lookahead};
use super::instances::{INSTRUMENT_SLOT, PluginFailures, PreparedInstance, create_instance_for, is_third_party, made_outside};
use super::live_midi::{AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_TAIL_SECS, Audition, LiveMidi, LiveNotes, MidiPorts, midi_thru};
use super::midi::{chase_controllers, schedule_notes};
use super::pan::{PanSpec, apply_matrix, build_matrix, identity_matrix};
use super::param_steps::{run_plugin, step_at};
use super::parts::Offered;
use super::routing::active_vca;
use super::send_automation::{Clock, SignalAge};
use super::{
    AutoParam, BusId, ChannelFormat, MAX_CHANNELS, PanLaw, Plugin, Range, Route, Samples, Session, SourceAudio, Track, TrackId, TrackKind, Transport,
    db_to_gain,
};
use soundcraft_dsp::ParamAdmission;
use soundcraft_model::{AutomationLane, INSTRUMENT_AUTO_SLOT, SEND_SLOTS};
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

/// One unstored parameter an automation lane is driving.
///
/// `param` is an index into `plugin.info().params` (those ids are `'static`, so restoring does
/// not keep the session's `String`); it is the hold's identity, so a lane removed and added again
/// for the same parameter keeps the hold, and a lane on another parameter never takes it over.
/// `last` is the lane target
/// last sent, so a steady lane does not write again. `settled` is the value the plugin reported
/// after that write: a host may clamp or round, and an editor edit is a move away from that
/// settled value, not away from the raw lane target. `original` is the plugin's value from before
/// the lane took over; nothing in the session stores it.
pub(crate) struct LaneHold {
    param: usize,
    pub(crate) last: f32,
    pub(crate) settled: f32,
    original: f32,
}

/// Absolute and relative tolerance for "the plugin already has the lane's value". A plugin that
/// quantizes can sit a hair off what automation sent; an editor move is far larger.
const PARAM_MATCH_TOLERANCE: f32 = 1.0e-6;

pub(crate) struct PluginSlot {
    pub(crate) id: String,
    /// Channel count the plugin was prepared for.
    pub(crate) ch: usize,
    pub(crate) plugin: Box<dyn Plugin>,
    /// Last accepted or rejected targets, in the insert's parameter-map order, each with its
    /// parameter's name key ([`name_key`]): a value counts as sent only under the same name, so a
    /// slot that gets another insert's map (a move, a swap, a replacement) sends it afresh.
    applied: Vec<(u64, f32)>,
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
    /// The last block went past the plugin (bypassed, inactive or failed), so what it still holds is
    /// old sound. See [`PluginSlot::plays`].
    skipped: bool,
    /// The pool audio last handed to the plugin with `load_impulse` (effects that play an impulse
    /// response).
    pub(crate) impulse: Option<Arc<SourceAudio>>,
}

/// What a [`PluginSlot`] keeps in memory next to its plugin. Made on the control thread when it can be, and handed
/// back there when the slot goes ([`crate::parts`]).
pub(crate) struct SlotRoom {
    pub(crate) id: String,
    applied: Vec<(u64, f32)>,
    lanes: Vec<usize>,
    holds: Vec<LaneHold>,
    by_id: Box<[usize]>,
    impulse: Option<Arc<SourceAudio>>,
}

impl SlotRoom {
    pub(crate) fn new(id: String, plugin: &dyn Plugin) -> Self {
        let params = &plugin.info().params;
        let id_at = |i: usize| params.get(i).map_or("", |p| p.id);
        let mut by_id: Vec<usize> = (0..params.len()).collect();
        by_id.sort_by(|&a, &b| id_at(a).cmp(id_at(b)));
        SlotRoom {
            id,
            // A first change of a parameter and a first automation lane come during playback.
            applied: Vec::with_capacity(params.len()),
            lanes: Vec::with_capacity(params.len()),
            holds: Vec::with_capacity(params.len()),
            by_id: by_id.into_boxed_slice(),
            impulse: None,
        }
    }
}

impl PluginSlot {
    /// Forgets that the value of `id` was sent, so that the next block sends it again.
    pub(crate) fn send_again(&mut self, id: &str) {
        let name = name_key(id);
        if let Some((_, sent)) = self.applied.iter_mut().find(|(n, _)| *n == name) {
            *sent = f32::NAN;
        }
    }

    pub(crate) fn new(id: String, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        let room = SlotRoom::new(id, plugin.as_ref());
        Self::with_room(room, ch, plugin)
    }

    /// Allocates nothing.
    pub(crate) fn with_room(room: SlotRoom, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        let SlotRoom { id, applied, lanes, holds, by_id, impulse } = room;
        PluginSlot {
            id,
            ch,
            plugin,
            applied,
            deferred_target: 0,
            lanes,
            holds,
            by_id,
            audition: None,
            solo_sent: None,
            failed: false,
            retried: false,
            skipped: false,
            impulse,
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

    /// The plugin, and what the slot kept next to it. Frees nothing.
    fn take_apart(self) -> (Box<dyn Plugin>, SlotRoom) {
        let PluginSlot { id, plugin, applied, lanes, holds, by_id, impulse, .. } = self;
        (plugin, SlotRoom { id, applied, lanes, holds, by_id, impulse })
    }
}

/// The `lanes` that `order` names and that have breakpoints.
fn driving<'a>(order: &'a [usize], lanes: &'a [AutomationLane]) -> impl Iterator<Item = &'a AutomationLane> + Clone {
    order.iter().filter_map(|&j| lanes.get(j)).filter(|l| !l.points.is_empty())
}

#[cfg(test)]
impl PluginSlot {
    pub(crate) fn test_instance(id: String, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        Self::new(id, ch, plugin)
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
    /// MIDI notes currently sounding on the instrument (pitch), for note-offs at stops/seek. Room
    /// for [`HELD_NOTES`] from the start, so the audio thread never grows it.
    pub(crate) held: Vec<u8>,
    /// Notes held by live MIDI input.
    pub(crate) live: LiveNotes,
    /// The instrument's next block starts somewhere new: send it the controllers in effect there.
    pub(crate) chase: bool,
    /// Live controllers moved the instrument and were let go: the next block sends it the clips'
    /// controllers again, without striking the notes already sounding (that is `chase`).
    pub(crate) restore_controllers: bool,
    /// The last block played the clips: stopped monitoring has their sustain pedal to let go of.
    pub(crate) clips_played: bool,
    pub(crate) muted: bool,
    /// Reads the track's lanes at the time of the sound its fader gets in this block.
    pub(crate) clock: Clock,
    pub(crate) gr: f32,
    /// The level the faders ended the previous block on, so a fader move between blocks ramps
    /// across the next block instead of stepping. `None` before the first block.
    pub(crate) fader_db: Option<FaderEnd>,
    /// The same for the fader of each send ([`super::automation::send_fader`]).
    pub(crate) send_faders: [Option<SendEnd>; SEND_SLOTS],
    /// Per-clip effect chains (Clip Effects) and a scratch buffer to render clips into.
    pub(crate) clip_fx: HashMap<u64, ClipFx>,
    /// How many clip effects this strip had to make or drop itself.
    pub(crate) clip_fx_made: usize,
    clipbuf: Vec<Vec<f32>>,
    /// Total latency of the active inserts (samples).
    pub(crate) latency: usize,
    /// Sample ages of the selected send taps after their actual applied alignment.
    /// How late the sound was that the inserts got in the last block.
    pub(crate) input_age: SignalAge,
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
}

/// Most clip notes a strip keeps track of for their note-offs.
pub(crate) const HELD_NOTES: usize = 128;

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
    /// The next block doesn't follow on the last one, so a fader moved meanwhile starts at its new level, instead of ramping to it.
    pub(crate) fn forget_faders(&mut self) {
        self.fader_db = None;
        self.send_faders = [None; SEND_SLOTS];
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
        self.send_extra.iter_mut().for_each(DelayLine::clear);
    }

    /// [`Strip::forget_delay`], and what the lines of a track that may hear its input hold too:
    /// the track stops hearing its input, rendering stops, or the track leaves the blocks. Costs
    /// what they hold.
    pub(crate) fn forget_all_delay(&mut self) {
        self.forget_delay();
        self.out_kept.clear();
        self.send_kept.iter_mut().for_each(AheadLine::clear);
    }

    /// Every buffer a block of `mb` frames in `ch` channels needs, also those a pre-fader send or delay compensation
    /// would first need during playback.
    pub(crate) fn make_room(&mut self, ch: usize, mb: usize) {
        self.buf = vec![vec![0.0; mb]; ch];
        self.clipbuf = vec![vec![0.0; mb]; ch];
        self.steps = super::param_steps::room(ch);
        self.scratch.resize(self.scratch.len().max(mb), 0.0);
        for copies in [&mut self.pre, &mut self.outbuf] {
            copies.clear();
            copies.resize_with(ch, || Vec::with_capacity(mb));
        }
        for line in [&mut self.align, &mut self.align_pre, &mut self.out_extra] {
            line.reserve(ch);
        }
        self.out_kept.reserve(ch);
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
        self.out_kept.move_to(&mut room.out_kept);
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
            held: Vec::with_capacity(HELD_NOTES),
            live: LiveNotes::default(),
            chase: true,
            restore_controllers: false,
            clips_played: false,
            muted: false,
            clock: Clock::from(0),
            gr: 0.0,
            fader_db: None,
            send_faders: [None; SEND_SLOTS],
            clip_fx: HashMap::new(),
            clip_fx_made: 0,
            clipbuf: Vec::new(),
            latency: 0,
            input_age: SignalAge::Known(0),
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
        let lines = [&self.align.bufs, &self.align_pre.bufs, &self.out_extra.bufs, &self.out_kept.bufs];
        let planar = [&self.buf, &self.pre, &self.clipbuf, &self.outbuf, &self.steps].into_iter().chain(lines);
        let slots = self.plugins.iter().flatten().chain(&self.instrument);
        let mut out = vec![place(&self.scratch), place(&self.held), place(&self.plugins)];
        out.extend(planar.flat_map(|b| std::iter::once(place(b)).chain(b.iter().map(place))));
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

    /// A new instance for `ins` on track `t`, slot `idx`, prepared for `ch` channels.
    pub(crate) fn make(&mut self, t: TrackId, idx: usize, ins: &soundcraft_model::Insert, ch: usize) -> Option<PluginSlot> {
        let third = is_third_party(&ins.plugin);
        // The instrument slot's sample is handed over without work (`sync_sample`).
        let outside = third || (idx != INSTRUMENT_SLOT && made_outside(ins));
        let plugin = if outside && self.external {
            match self.adopt.remove(&(t, idx)) {
                Some(PreparedInstance { id, ch: made_for, plugin, .. }) => {
                    let fits = id == ins.plugin && made_for == ch;
                    self.offered.hand_back_name(id);
                    if fits {
                        Some(plugin)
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
            let state = if third { ins.state_bytes() } else { None };
            create_instance_for(&ins.plugin, state.as_deref(), self.sr, self.mb, ch, self.offline).map(|n| n.plugin)
        }?;
        let room = match self.offered.room(t, idx, &ins.plugin) {
            Some(room) => room,
            None => {
                self.offered.made_here();
                SlotRoom::new(ins.plugin.clone(), plugin.as_ref())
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
    /// Where in the block record-armed tracks hear their input while recording.
    pub(crate) armed_input: ArmedInput,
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
        Route::None => None,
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

/// Render the audio clips overlapping the block into the strip, through their clip effects.
fn render_audio_clips(s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
    let Block { pos, frames, .. } = blk;
    let block = Range { start: pos, end: pos.saturating_add(frames as i64) };
    for clip in t.clips() {
        if clip.muted || !clip.is_audio() {
            continue;
        }
        let playing = clip.range().overlaps(&block);
        if !playing {
            if clip.start >= block.end && clip.start - block.end < crate::stream::STREAM_BLOCK as i64 {
                crate::stream::hint_upcoming(s, clip);
            }
            if !within_lookahead(s, clip, block.end) {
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
                fx.render(s, clip, pos, frames, &mut strip.clipbuf);
                for (d, c) in strip.buf.iter_mut().zip(strip.clipbuf.iter()) {
                    for (x, y) in d.iter_mut().zip(c.iter()).take(frames) {
                        *x += *y;
                    }
                }
            }
        }
    }
}

/// An aux or folder reads the bus its input is routed from.
fn read_aux_bus(t: &Track, strip: &mut Strip, busses: &HashMap<BusId, BusBuf>, frames: usize) -> SignalAge {
    if let Route::Bus(b) = &t.mixer.input
        && let Some(src) = busses.get(b)
    {
        strip.resting = src.age == SignalAge::Empty;
        let input_age = src.age.input(src.resting_age.input(strip.fed_age));
        if src.fed {
            strip.fed_age = input_age;
        }
        let (ns, nd) = (src.buf.len(), strip.buf.len());
        let dst_fmt = strip_format(t, nd);
        let m = if src.fmt == dst_fmt && ns == nd {
            identity_matrix(ns)
        } else if ns == 1 && nd == 2 {
            // A mono bus feeds both sides of a stereo aux.
            let mut m = [[0.0; MAX_CHANNELS]; MAX_CHANNELS];
            m[0][0] = 1.0;
            m[0][1] = 1.0;
            m
        } else {
            let stereo = if ns == 1 { [0.0, 0.0] } else { [-1.0, 1.0] };
            build_matrix(src.fmt, ns, dst_fmt, nd, &PanSpec { stereo, surround: None }, PanLaw::Minus3)
        };
        apply_matrix(&src.buf, frames, &mut strip.buf, &m, 1.0);
        return input_age;
    }
    // Without an input, it may still play what went in before.
    strip.resting = true;
    strip.fed_age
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
        let mut chased = chase | std::mem::take(&mut strip.restore_controllers);
        if chased {
            let from_clips = chase_controllers(s, t, pos, inst);
            strip.live.restore_defaults(from_clips, inst.plugin.as_mut());
            // What a device still holds (a bend, the mod wheel) goes on top; it won't send it again.
            strip.live.resend_controllers(inst.plugin.as_mut());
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
        if midi_thru(t) && strip.live.reconcile(t, live.midi_lost, live.ports, inst.plugin.as_mut()) {
            let from_clips = chase_controllers(s, t, pos, inst);
            strip.live.restore_defaults(from_clips, inst.plugin.as_mut());
            strip.live.resend_controllers(inst.plugin.as_mut());
            chased = true;
        }
        // The editor's auditions reach this track whatever it listens to. They sound at the start
        // of the block, so they take or let go of their pitches before the clips' and the live
        // events of the block are weighed against what holds them.
        let tail = (s.sample_rate.as_f64() * AUDITION_TAIL_SECS) as usize;
        let mine = live.audition.iter().filter(|a| a.track == t.id).map(|a| a.event);
        strip.live.audition(inst.plugin.as_mut(), mine, live.audition_lost, frames, tail);
        if !live.monitor_only {
            schedule_notes(s, t, pos, frames, inst, &mut strip.held, &mut strip.live, chase);
            strip.clips_played = true;
        } else {
            // Stopped: the clips are silent, only live MIDI input plays. Playback that ran to its
            // end left the clips' notes without their note-offs: end them here, except a pitch a
            // live key still holds.
            for note in strip.held.drain(..) {
                if !strip.live.holds(note) {
                    inst.plugin.note_off(0, note);
                }
            }
            // The clips' sustain pedal goes up too (its own pedal-up will not be played), or the
            // instrument would hold those notes for good. Live input keeps its pedal in
            // `strip.live`, not on the instrument, so keys held live are not released by this.
            // The same after the clips' controllers were sent again while stopped (a live device
            // went away): a pedal the clips hold down there has no pedal-up coming either.
            if std::mem::take(&mut strip.clips_played) || chased {
                inst.plugin.midi(0, [0xB0, 64, 0]);
            }
        }
        strip.live.set_clip_notes(&strip.held);
        if midi_thru(t) {
            strip.live.play(t, inst.plugin.as_mut(), live.midi, live.ports, frames);
        } else if strip.live.touched() && strip.live.release(inst.plugin.as_mut()) {
            // Live controllers moved the instrument: the next block sets them from the clips.
            strip.restore_controllers = true;
        }
        let steps = &mut strip.steps;
        let mut run = |inst: &mut PluginSlot, buf: &mut [Vec<f32>]| match &t.instrument {
            Some(ins) => {
                run_plugin(inst, ins, t, INSTRUMENT_SLOT, (pos.into(), frames, transport.playing), buf, steps);
            }
            None => inst.plugin.process(buf, frames),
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
        // After an audition's tail, a stopped track goes on rendering while its instrument, or the
        // inserts and auxes after it, are still heard, so a long release rings out instead of
        // freezing where it was cut and sounding again with the next audition. When that ends,
        // this block is faded out and the instrument reset.
        if strip.live.auditioning() {
            let peak = loudest(&strip.buf, frames);
            let sr = s.sample_rate.as_f64();
            let limits = ((sr * AUDITION_QUIET_SECS) as usize, (sr * AUDITION_RING_CAP_SECS) as usize);
            if strip.live.audition_rendered(!live.monitor_only, peak, frames, limits) {
                let step = 1.0 / frames.max(1) as f32;
                for c in strip.buf.iter_mut() {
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
                let from_clips = chase_controllers(s, t, pos, inst);
                inst.plugin.midi(0, [0xB0, 64, 0]);
                strip.live.restore_defaults(from_clips, inst.plugin.as_mut());
                strip.live.resend_controllers(inst.plugin.as_mut());
            }
        }
    }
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

/// Run the active inserts in order; records their latency and the first gain reduction.
fn run_inserts(t: &Track, strip: &mut Strip, blk: Block, transport: &Transport, input_age: SignalAge) {
    let frames = blk.frames;
    let mut gr = 0.0f32;
    let inst_latency = strip.instrument.as_ref().filter(|i| !i.failed).map_or(0, |i| i.plugin.latency());
    let mut latency = inst_latency;
    let mut send_age = input_age.delayed(inst_latency);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !slot.plays(ins) {
            continue;
        }
        let clock = blk.clock(send_age);
        apply_params(slot, ins, t, i, clock.at(0));
        slot.plugin.set_transport(transport);
        let ran = run_plugin(slot, ins, t, i, (clock, frames, transport.playing), &mut strip.buf, &mut strip.steps);
        if contain_failure(slot, &mut strip.buf, frames) {
            strip.failures.record(i);
            continue;
        }
        latency = latency.saturating_add(ran.latency);
        send_age = send_age.delayed(ran.latency);
        if gr == 0.0 {
            gr = ran.gain_reduction_db;
        }
    }
    strip.gr = gr;
    strip.latency = latency.min(MAX_LATENCY);
    strip.input_age = input_age;
    strip.send_pre_age = send_age;
    strip.send_post_age = send_age;
}

/// Fader gain (volume, trim and VCA automation), read at every sample of the block. `vca` is the active VCA Master.
fn apply_fader(t: &Track, vca: Option<&Track>, strip: &mut Strip, frames: usize) {
    let trim = trim_level(t);
    // An active VCA master: its fader offsets the member's, and its mute mutes the member.
    let mut vca_level = Level::Fixed(0.0);
    if let Some(vca) = vca {
        vca_level = volume_level(vca);
        if vca.mixer.mute {
            strip.muted = true;
        }
    }
    let volume = volume_level(t);
    let ramp = fader_ramp(&mut strip.fader_db, [volume, vca_level], strip.clock, frames);
    let levels =
        if strip.muted { [Level::Fixed(-144.0), Level::Fixed(0.0), Level::Fixed(0.0), Level::Fixed(0.0)] } else { [volume, trim, vca_level, ramp] };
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
fn gate_mute_automation(t: &Track, vca: Option<&Track>, strip: &mut Strip, frames: usize) {
    if let Some(muted) = mute_automation_at(t, vca) {
        for i in 0..frames {
            if muted(strip.clock.at(i)) {
                for channel in strip.buf.iter_mut() {
                    if let Some(sample) = channel.get_mut(i) {
                        *sample = 0.0;
                    }
                }
            }
        }
    }
}

/// Whether this block may feed `t` its live input: an audio track with its input-monitor switch
/// on, or record-enabled with Options > Monitor Input on Record-Enabled Tracks on while stopped or
/// recording, and an aux or folder on a hardware input always. A punch-out does not change it, so
/// the input heard up to there plays out.
pub(crate) fn listens(s: &Session, t: &Track, live: &LiveInput<'_>) -> bool {
    crate::plays_live_input(t)
        || t.kind == TrackKind::Audio
            && (t.mixer.input_monitor || (t.mixer.record_arm && (live.monitor_only || live.recording) && crate::monitors_armed_input(s)))
}

/// Whether `t` may hear its live input at all, whatever the transport: [`listens`] for some block.
/// Stable across punch edges, so what such a track keeps of its waits (`kept_wait`) does not move
/// there.
pub(crate) fn may_hear_input(s: &Session, t: &Track) -> bool {
    t.kind == TrackKind::Audio && (t.mixer.input_monitor || (t.mixer.record_arm && crate::monitors_armed_input(s)))
}

pub(crate) fn process_strip(s: &Session, t: &Track, strip: &mut Strip, busses: &HashMap<BusId, BusBuf>, live: &LiveInput<'_>, blk: Block) {
    let Block { pos, frames, soloed_out, .. } = blk;
    zero_buf(&mut strip.buf, frames);
    // A track that stops hearing its input (the option or its monitor switch turned off, or the
    // recording pass over) drops the input its delay compensation still holds, instead of playing
    // it out after the switch. Only when the last block ended on that input: after a pre-roll,
    // post-roll or punch-out the lines hold clip audio, which plays out.
    if strip.listening && !listens(s, t, live) {
        strip.forget_all_delay();
    }
    // Whether this block ends on live input, set by the arm that feeds it.
    let mut ends_on_input = false;
    // The frames that are live input, set with it.
    let mut heard = 0..0;
    let mut input_age = SignalAge::Known(0);
    strip.resting = false;
    let transport = transport_at(s, pos, !live.monitor_only, live.recording);
    match t.kind {
        // Record-enable alone is heard only with Options > Monitor Input on Record-Enabled Tracks (#42).
        TrackKind::Audio
            if !live.input.is_empty()
                && (t.mixer.input_monitor
                    || (t.mixer.record_arm && (live.monitor_only || live.armed_input == ArmedInput::Input) && crate::monitors_armed_input(s))) =>
        {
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
        // clips play before and after the punch either way. Only the source is replaced: the
        // inserts below keep running, so a reverb or delay fed by the pre-roll decays naturally
        // into the punch, as punching in on hardware does.
        TrackKind::Audio if t.mixer.record_arm && matches!(live.armed_input, ArmedInput::Punch { .. }) => {
            render_audio_clips(s, t, strip, blk);
            if let ArmedInput::Punch { from, to } = live.armed_input {
                if crate::monitors_armed_input(s) {
                    monitor_input_span(t, strip, live, from, to);
                    if !live.input.is_empty() {
                        ends_on_input = to == frames;
                        heard = from..to;
                    }
                } else {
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
                && !midi_thru(t)
                && !strip.live.touched()
                && !strip.live.auditioning()
                && !live.audition.iter().any(|a| a.track == t.id) => {}
        TrackKind::Audio => render_audio_clips(s, t, strip, blk),
        TrackKind::Aux | TrackKind::Folder if crate::plays_live_input(t) => {
            monitor_input(t, strip, live, frames);
            ends_on_input = !live.input.is_empty();
        }
        TrackKind::Aux | TrackKind::Folder => {
            input_age = read_aux_bus(t, strip, busses, frames);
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
    run_inserts(t, strip, blk, &transport, input_age);
    if strip.live.auditioning() {
        strip.live.hear(loudest(&strip.buf, frames));
    }
    strip.muted = t.mixer.mute || soloed_out;
    if t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
        // Room for the longest block from the start: this one may be short.
        let room = strip.buf.first().map_or(0, Vec::len);
        strip.pre.resize_with(strip.buf.len(), || Vec::with_capacity(room));
        for (d, src) in strip.pre.iter_mut().zip(strip.buf.iter()) {
            d.clear();
            d.extend_from_slice(src.get(..frames).unwrap_or(&[]));
        }
    }
    strip.clock = blk.clock(strip.send_post_age);
    let vca = active_vca(s, t);
    apply_fader(t, vca, strip, frames);
    gate_mute_automation(t, vca, strip, frames);
}

/// Silences a block the plugin filled with NaN or infinity and takes the plugin out until the
/// next [`MixEngine::reset`]. True then.
pub(crate) fn contain_failure(slot: &mut PluginSlot, buf: &mut [Vec<f32>], frames: usize) -> bool {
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
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed {
            continue;
        }
        apply_params(slot, ins, t, i, blk.clock(age.delayed(latency)).at(0));
        latency = latency.saturating_add(slot.plugin.latency());
    }
    strip.latency = latency.min(MAX_LATENCY);
}

pub(crate) fn apply_params(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, t: &Track, i: usize, pos: Samples) {
    apply_params_at(slot, ins, t, i, pos, pos);
}

/// Sets the parameters for `pos`, inside a block that starts at `block`.
pub(crate) fn apply_params_at(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, t: &Track, i: usize, block: Samples, pos: Samples) {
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
        order
            .extend(lanes.iter().enumerate().filter(|(_, l)| matches!(&l.param, AutoParam::Plugin { slot, .. } if *slot == slot_u8)).map(|(j, _)| j));
        if !order.iter().any(|&j| active(j).is_some()) {
            order.clear();
        }
        order.sort_unstable_by(|&a, &b| name(a).cmp(name(b)).then(a.cmp(&b)));
        order.dedup_by(|later, kept| name(*later) == name(*kept));
    }
    // A hosted plugin gets the whole block at once, so it keeps the value at the block's start.
    let pos = if super::is_third_party(&ins.plugin) { pos } else { step_at(driving(&order, lanes), pos).0 };
    // The strip was lined up with the latency at the block's start.
    let latency_params = slot.plugin.latency_params();
    let pos = |param: &str| if latency_params.contains(&param) { block } else { pos };
    if !slot.holds.is_empty() {
        // A hold stays while a lane with points still drives its parameter and the insert does
        // not store that parameter; otherwise the plugin gets back the value it had before.
        let info = slot.plugin.info();
        let restored = release_inactive_holds(slot, |hold| {
            info.params.get(hold.param).is_some_and(|p| {
                !ins.params.contains_key(p.id)
                    && order.binary_search_by(|&j| name(j).cmp(p.id)).ok().and_then(|k| order.get(k)).and_then(|&j| active(j)).is_some()
            })
        });
        if !restored {
            slot.lanes = order;
            return;
        }
    }
    prepare_values(slot, ins);
    // Visit the stored map and sorted lanes as one ring. Finish the suffix, then the
    // other pass, before revisiting earlier changing targets. Each merge starts afresh.
    let stored = ins.params.len();
    let end = stored + order.len();
    let start = std::mem::take(&mut slot.deferred_target).min(end);
    let built_in = !crate::is_third_party(&slot.id);
    let mut solo_lane = None;
    for range in [start..end, 0..start] {
        let mut next = order.iter().copied().peekable();
        if !apply_values(slot, ins, range.start.min(stored)..range.end.min(stored), |k, val| {
            if let Some(band) = audition
                && k == crate::AUDITION_PARAM
            {
                return band;
            }
            while next.next_if(|&j| name(j) < k).is_some() {}
            if let Some(l) = next.peek().filter(|&&j| name(j) == k).and_then(|&j| active(j)) {
                return l.value_at(pos(k), val);
            }
            val
        }) {
            slot.lanes = order;
            return;
        }
        // Only lanes absent from the stored map need a hold. Built-in solo waits for audition.
        let mut keys = ins.params.keys().map(String::as_str).peekable();
        for index in range.start.max(stored)..range.end {
            let Some(&j) = order.get(index - stored) else { continue };
            let Some(lane) = active(j) else { continue };
            let n = name(j);
            while keys.next_if(|k| *k < n).is_some() {}
            if keys.peek() != Some(&n) {
                if n == crate::AUDITION_PARAM && built_in {
                    solo_lane = Some(lane);
                } else if !drive_unstored_lane(slot, n, lane, pos(n)) {
                    slot.deferred_target = index;
                    slot.lanes = order;
                    return;
                }
            }
        }
    }
    slot.lanes = order;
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

/// A parameter name as a number (FNV-1a), to tell cached values apart by name without allocating.
fn name_key(k: &str) -> u64 {
    k.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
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

/// Plugin value to put back when the lane lets go. The live value wins; the parameter's default
/// covers a plugin that does not report it. Non-finite values are not a value we can restore.
fn read_original(slot: &PluginSlot, id: &str, index: usize) -> f32 {
    let reported = slot.plugin.param(id).filter(|v| v.is_finite());
    if let Some(v) = reported {
        return v;
    }
    slot.plugin.info().params.get(index).map(|p| p.default).filter(|v| v.is_finite()).unwrap_or(0.0)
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

fn release_inactive_holds(slot: &mut PluginSlot, mut still_active: impl FnMut(&LaneHold) -> bool) -> bool {
    let mut i = 0;
    while i < slot.holds.len() {
        let active = match slot.holds.get(i) {
            Some(hold) => still_active(hold),
            None => break,
        };
        if active {
            i += 1;
            continue;
        }
        if !restore_hold(slot, i) {
            return false;
        }
        slot.holds.swap_remove(i);
    }
    true
}

/// Returns false on queue pressure: keep the hold and retry its original value.
fn restore_hold(slot: &mut PluginSlot, index: usize) -> bool {
    let Some((param, original)) = slot.holds.get(index).map(|h| (h.param, h.original)) else { return true };
    plugin_param_id(slot, param).is_none_or(|id| slot.plugin.admit_param(id, original) != ParamAdmission::Retry)
}

fn drive_unstored_lane(slot: &mut PluginSlot, name: &str, lane: &AutomationLane, pos: Samples) -> bool {
    let info = slot.plugin.info();
    let index = if let Some(i) = slot.holds.iter().position(|h| info.params.get(h.param).is_some_and(|p| p.id == name)) {
        i
    } else if let Some(param) = plugin_param_index(slot, name) {
        // Read the plugin before the first write, so the lane can give the parameter back.
        let original = read_original(slot, name, param);
        // Never past the capacity reserved in `PluginSlot::new`: one hold per parameter at most.
        // Should that ever not hold, the lane goes undriven rather than allocate on this thread.
        if slot.holds.len() == slot.holds.capacity() {
            return true;
        }
        slot.holds.push(LaneHold { param, last: f32::NAN, settled: f32::NAN, original });
        match slot.holds.len().checked_sub(1) {
            Some(i) => i,
            None => return true,
        }
    } else {
        return true;
    };
    drive_hold(slot, index, lane, pos)
}

fn drive_hold(slot: &mut PluginSlot, index: usize, lane: &AutomationLane, pos: Samples) -> bool {
    let Some((param, original, last, settled)) = slot.holds.get(index).map(|h| (h.param, h.original, h.last, h.settled)) else { return true };
    let value = lane.value_at(pos, original);
    let Some(id) = plugin_param_id(slot, param) else { return true };
    let changed = value.to_bits() != last.to_bits();
    // An editor edit moves the live value off what the plugin settled on. Comparing with the
    // raw lane target would stay true forever when the plugin clamps or rounds the write.
    let diverged = slot.plugin.param(id).is_some_and(|live| live_differs_from_lane(live, settled));
    if changed || diverged {
        if slot.plugin.admit_param(id, value) == ParamAdmission::Retry {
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

/// When the map's names differ from the cached ones (another insert's map now on this instance),
/// every value is sent afresh, and for a built-in plugin a parameter the old map set that the new
/// one lacks goes back to the plugin's default (its real baseline). A third-party plugin keeps such
/// a value, as before: its baseline is its saved state, which is too costly to reload on the audio
/// thread for one key. The cache only grows its allocation when the map does.
fn prepare_values(slot: &mut PluginSlot, ins: &soundcraft_model::Insert) {
    let same = slot.applied.len() == ins.params.len() && ins.params.keys().zip(&slot.applied).all(|(k, (n, _))| name_key(k) == *n);
    if !same {
        let defaults: &[soundcraft_dsp::ParamInfo] = if crate::is_third_party(&slot.id) { &[] } else { slot.plugin.info().params };
        for pi in defaults {
            if !ins.params.contains_key(pi.id) && slot.applied.iter().any(|(n, _)| *n == name_key(pi.id)) {
                slot.plugin.set_param(pi.id, pi.default);
                if pi.id == crate::AUDITION_PARAM {
                    slot.solo_sent = Some(pi.default);
                }
            }
        }
        slot.deferred_target = 0;
        slot.applied.clear();
        slot.applied.extend(ins.params.keys().map(|k| (name_key(k), f32::NAN)));
    }
}

/// Send changed stored targets in this part of the map, stopping at the first refusal.
fn apply_values(
    slot: &mut PluginSlot,
    ins: &soundcraft_model::Insert,
    range: std::ops::Range<usize>,
    mut value: impl FnMut(&str, f32) -> f32,
) -> bool {
    if range.is_empty() {
        return true;
    }
    let params = ins.params.iter().zip(&mut slot.applied).enumerate();
    for (index, ((k, v), (_, last))) in params.take(range.end).skip(range.start) {
        let val = value(k, *v);
        // Only queue pressure keeps the target pending. A rejected ID or impossible mapping
        // must not cost a host lookup on each unchanged audio block.
        if val.to_bits() != last.to_bits() {
            // Queue pressure is shared by the slot. Stop at the first refusal instead of
            // asking a full queue about every pending target, even when it never drains.
            // This bound is per apply_params call: delay-compensated aux/master inserts can
            // be visited in both latency discovery and processing in a single audio block.
            if slot.plugin.admit_param(k, val) == ParamAdmission::Retry {
                slot.deferred_target = index;
                return false;
            }
            *last = val;
            if k == crate::AUDITION_PARAM {
                slot.solo_sent = Some(val);
            }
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
        sets: Arc<Mutex<Vec<(String, f32)>>>,
        first: Option<ParamAdmission>,
        retry_remaining: usize,
        block_budget: Option<Arc<std::sync::atomic::AtomicUsize>>,
    }

    impl Plugin for Recorder {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.inner.info()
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
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
    }

    fn recorder() -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of("gain")
    }

    fn recorder_with_admission(first: Option<ParamAdmission>) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of_with_admission("gain", first)
    }

    fn recorder_of(id: &str) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        recorder_of_with_admission(id, None)
    }

    fn recorder_of_with_admission(id: &str, first: Option<ParamAdmission>) -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let plugin =
            Box::new(Recorder { inner: soundcraft_dsp::create(id).unwrap(), sets: Arc::clone(&sets), first, retry_remaining: 0, block_budget: None });
        (PluginSlot::new(id.into(), 2, plugin), sets)
    }

    fn lane(slot: u8, param: &str, point: Option<f32>) -> AutomationLane {
        let mut l = AutomationLane::new(AutoParam::Plugin { slot, param: param.into() });
        if let Some(v) = point {
            l.set_point(0, v);
        }
        l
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
        apply_params(&mut slot, &ins, tr, 0, 0);
        let got = sets.lock().unwrap().clone();
        let want: Vec<(String, f32)> = [("a", 1.0), ("b", 9.0), ("c", 3.0), ("d", 4.0)].iter().map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(got, want);
        // Unchanged values are not sent again.
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), 4);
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
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 3,
            block_budget: None,
        });
        let mut slot = PluginSlot::new("gain".into(), 2, plugin);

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
        let mut slot = PluginSlot::new("gain".into(), 2, Box::new(plugin));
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
        let (mut slot, sets) = recorder_of("cleanq");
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
        let mut slot = PluginSlot::new("cleanq".into(), 2, soundcraft_dsp::create("cleanq").unwrap());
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
        let (mut slot, sets) = recorder_of("cleanq");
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
        let (mut slot, sets) = recorder_of("cleanq");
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
    fn a_third_party_plugin_keeps_a_value_its_map_drops() {
        // A CLAP insert whose map drops `gain` (Undo of an edit the saved state didn't hold): its
        // baseline is its saved state, so no factory default is sent; the value stays, as before.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut edited = Insert::new("clap:fixture.gain");
        edited.params.insert("gain".into(), 12.0);
        let saved = Insert::new("clap:fixture.gain");
        let (mut slot, sets) = recorder_of("gain");
        slot.id = "clap:fixture.gain".into();
        apply_params(&mut slot, &edited, tr, 0, 0);
        sets.lock().unwrap().clear();
        apply_params(&mut slot, &saved, tr, 0, 0);
        let sent = sets.lock().unwrap().clone();
        assert!(sent.is_empty(), "no factory default over the saved state: {sent:?}");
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
        let (mut slot, sets) = recorder_of("cleanq");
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
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 0,
            block_budget: Some(Arc::clone(&budget)),
        };
        let mut slot = PluginSlot::new("clap:fixture.many-params".into(), 2, Box::new(recorder));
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
            sets: Arc::clone(&sets),
            first: None,
            retry_remaining: 0,
            block_budget: Some(Arc::clone(&budget)),
        };
        let mut slot = PluginSlot::new("clap:fixture.pressure".into(), 2, Box::new(recorder));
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
        let start = std::time::Instant::now();
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
        let got = sets.lock().unwrap();
        assert_eq!(got.len(), n);
        assert!(got.iter().all(|(k, v)| k == &format!("p{:06}", *v as usize)));
    }
}
