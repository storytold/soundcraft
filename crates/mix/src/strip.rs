use super::automation::{Level, apply_gain, transport_at, volume_level};
use super::clips::{ClipFx, clip_fx_params, render_clip};
use super::instances::{INSTRUMENT_SLOT, PluginFailures, PreparedInstance, create_instance_for, is_third_party, made_outside};
use super::live_midi::{LiveMidi, LiveNotes, MidiPorts, midi_thru};
use super::midi::{chase_controllers, schedule_notes};
use super::pan::{PanSpec, apply_matrix, build_matrix, identity_matrix};
use super::routing::solo_muted;
use super::send_automation::SignalAge;
use super::{
    AutoParam, BusId, ChannelFormat, MAX_CHANNELS, PanLaw, Plugin, Range, Route, Samples, Session, SourceAudio, Track, TrackId, TrackKind, Transport,
    db_to_gain,
};
use std::collections::HashMap;
use std::sync::Arc;

/// A bus: its format and one buffer per channel.
pub(crate) struct BusBuf {
    pub(crate) fmt: ChannelFormat,
    pub(crate) buf: Vec<Vec<f32>>,
    /// Age shared by the routed contributions in this block, or Mixed when they differ.
    pub(crate) age: SignalAge,
}

pub(crate) struct PluginSlot {
    pub(crate) id: String,
    /// Channel count the plugin was prepared for.
    pub(crate) ch: usize,
    pub(crate) plugin: Box<dyn Plugin>,
    /// Last values pushed to the plugin, with their keys, in the insert's parameter-map order.
    applied: Vec<(String, f32)>,
    /// The plugin's own value of a key before the host first wrote it, by a stored override or by a
    /// lane for a key the insert does not store; `None` when it could not be read then, kept so it is
    /// never read again. A `Some` is sent back once neither drives the key any more, so undoing the override or clearing the lane does not
    /// leave the live plugin there, and a value the host wrote is never taken for the plugin's own.
    prior: HashMap<String, Option<f32>>,
    /// Scratch for `apply_params`: indexes of the track's automation lanes for this slot, kept
    /// so the audio thread reuses its allocation.
    lanes: Vec<usize>,
    /// Lane indexes for parameters the insert does not store, reused across blocks.
    auto_ids: Vec<usize>,
    /// Lane index, key and last value sent for each of `auto_ids`, so a steady lane is not set again every block.
    auto_sent: Vec<(usize, String, f32)>,
    pub(crate) failed: bool,
    /// A failed plugin is retried once on the next reset; a second failure keeps it out for the
    /// rest of the session, so a plugin that always fails stops oscillating the track's latency
    /// (and the compensation reallocations that go with it) on every stop or seek (#919).
    pub(crate) retried: bool,
    /// The pool audio last handed to the plugin with `load_impulse` (effects that play an impulse
    /// response).
    pub(crate) impulse: Option<Arc<SourceAudio>>,
}

#[cfg(test)]
impl PluginSlot {
    pub(crate) fn test_instance(id: String, ch: usize, plugin: Box<dyn Plugin>) -> Self {
        Self {
            id,
            ch,
            plugin,
            applied: Vec::new(),
            prior: HashMap::new(),
            lanes: Vec::new(),
            auto_ids: Vec::new(),
            auto_sent: Vec::new(),
            failed: false,
            retried: false,
            impulse: None,
        }
    }
}

pub(crate) struct Strip {
    pub(crate) buf: Vec<Vec<f32>>,
    /// Pre-fader copy for pre-fader sends.
    pub(crate) pre: Vec<Vec<f32>>,
    pub(crate) scratch: Vec<f32>,
    pub(crate) plugins: Vec<Option<PluginSlot>>,
    pub(crate) instrument: Option<PluginSlot>,
    /// The pool audio handed to the instrument with `set_sample` (sample-playing instruments).
    pub(crate) sample: Option<Arc<SourceAudio>>,
    /// MIDI notes currently sounding on the instrument (pitch), for note-offs at stops/seek.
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
    pub(crate) gr: f32,
    /// The static fader level (dB) the previous block ended on, so a fader move between blocks
    /// ramps across the next block instead of stepping. `None` before the first block and while
    /// volume automation drives the fader.
    pub(crate) fader_db: Option<f32>,
    /// Per-clip effect chains (Clip Effects) and a scratch buffer to render clips into.
    pub(crate) clip_fx: HashMap<u64, ClipFx>,
    clipbuf: Vec<Vec<f32>>,
    /// Total latency of the active inserts (samples).
    pub(crate) latency: usize,
    /// Sample ages of the selected send taps after their actual applied alignment.
    pub(crate) send_pre_age: SignalAge,
    pub(crate) send_post_age: SignalAge,
    /// Delay compensation: align this strip with the slowest one (post- and pre-fader paths),
    /// plus extra delay for direct-to-main outputs so they line up with aux returns.
    pub(crate) align: DelayLine,
    pub(crate) align_pre: DelayLine,
    pub(crate) out_extra: DelayLine,
    /// The last block ended on this track's live input, so its delay lines hold that input: when
    /// the track stops hearing it ([`listens`]), the lines are zeroed ([`Strip::forget_delay`]). A
    /// block that ended on its clips leaves this false, so the clip audio in the lines plays out.
    pub(crate) listening: bool,
    pub(crate) outbuf: Vec<Vec<f32>>,
    /// The low-passes of this strip's LFE sends, when the session filters them.
    pub(crate) lfe: super::lfe::LfeFeeds,
    pub(crate) failures: PluginFailures,
}

/// Most latency delay compensation handles: 2^20 samples, about 22 s at 48 kHz. A strip reports
/// at most this, whatever its plugins claim, so a bogus value can't stall offline renders.
pub(crate) const MAX_LATENCY: usize = 1 << 20;

/// A multichannel delay line (samples). The rings only grow (keeping their contents), so a delay
/// change in the callback moves the read offset instead of reallocating and zeroing.
#[derive(Default)]
pub(crate) struct DelayLine {
    pub(crate) bufs: Vec<Vec<f32>>,
    /// Write position in the rings.
    idx: usize,
    /// Current delay (samples).
    pub(crate) len: usize,
}

impl DelayLine {
    pub(crate) fn set(&mut self, len: usize, ch: usize) {
        let len = len.min(MAX_LATENCY);
        self.len = len;
        let cap = self.bufs.first().map_or(0, Vec::len);
        if self.bufs.len() != ch {
            self.bufs.resize_with(ch, || vec![0.0; cap]);
        }
        let need = if len == 0 { 0 } else { len + 1 };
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
        if self.len == 0 {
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
            let mut i = start % cap;
            for x in ch.iter_mut().take(frames) {
                if let Some(w) = ring.get_mut(i) {
                    *w = *x;
                }
                if let Some(r) = ring.get((i + cap - self.len) % cap) {
                    *x = *r;
                }
                i += 1;
                if i >= cap {
                    i = 0;
                }
            }
            end = i;
        }
        self.idx = end;
    }
    pub(crate) fn clear(&mut self) {
        self.bufs.iter_mut().for_each(|b| b.fill(0.0));
    }
}

impl Strip {
    /// Zero the delay-compensation lines in place (no allocation), so what they hold is never
    /// played: the live input of a track that stopped hearing it.
    pub(crate) fn forget_delay(&mut self) {
        self.align.clear();
        self.align_pre.clear();
        self.out_extra.clear();
    }

    pub(crate) fn new() -> Self {
        Strip {
            buf: Vec::new(),
            pre: Vec::new(),
            scratch: Vec::new(),
            plugins: Vec::new(),
            instrument: None,
            sample: None,
            held: Vec::new(),
            live: LiveNotes::default(),
            chase: true,
            restore_controllers: false,
            clips_played: false,
            muted: false,
            gr: 0.0,
            fader_db: None,
            clip_fx: HashMap::new(),
            clipbuf: Vec::new(),
            latency: 0,
            send_pre_age: SignalAge::Known(0),
            send_post_age: SignalAge::Known(0),
            align: DelayLine::default(),
            align_pre: DelayLine::default(),
            out_extra: DelayLine::default(),
            listening: false,
            outbuf: Vec::new(),
            lfe: super::lfe::LfeFeeds::new(),
            failures: PluginFailures::default(),
        }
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
}

impl SlotCtx<'_> {
    pub(crate) fn retire(&mut self, slot: Option<PluginSlot>) {
        if let Some(s) = slot {
            self.retired.push(s.plugin);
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
                Some(p) if p.id == ins.plugin && p.ch == ch => Some(p.plugin),
                Some(p) => {
                    self.retired.push(p.plugin);
                    None
                }
                None => None,
            }
        } else {
            let state = if third { ins.state_bytes() } else { None };
            create_instance_for(&ins.plugin, state.as_deref(), self.sr, self.mb, ch, self.offline).map(|n| n.plugin)
        }?;
        Some(PluginSlot {
            id: ins.plugin.clone(),
            ch,
            plugin,
            applied: Vec::new(),
            prior: HashMap::new(),
            lanes: Vec::new(),
            auto_ids: Vec::new(),
            auto_sent: Vec::new(),
            failed: false,
            retried: false,
            impulse: None,
        })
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

/// The block being rendered: where it starts, its length, and whether any track is soloed.
#[derive(Clone, Copy)]
pub(crate) struct Block {
    pub(crate) pos: Samples,
    pub(crate) frames: usize,
    pub(crate) any_solo: bool,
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
        Route::Hardware(h) => {
            Some(h.trim_start_matches("In ").split(['-', ' ']).next().and_then(|n| n.parse::<usize>().ok()).map_or(0, |n| n.saturating_sub(1)))
        }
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
        if !clip.range().overlaps(&block) {
            if clip.start >= block.end && clip.start - block.end < crate::stream::STREAM_BLOCK as i64 {
                crate::stream::hint_upcoming(s, clip);
            }
            continue;
        }
        match clip_fx_params(s, clip.id.0) {
            None => render_clip(s, clip, pos, frames, &mut strip.buf, &mut strip.scratch),
            Some(params) => {
                let nch = strip.buf.len();
                if strip.clipbuf.len() != nch || strip.clipbuf.first().map_or(0, Vec::len) < frames {
                    strip.clipbuf = vec![vec![0.0; frames.max(strip.scratch.len())]; nch];
                }
                zero_buf(&mut strip.clipbuf, frames);
                render_clip(s, clip, pos, frames, &mut strip.clipbuf, &mut strip.scratch);
                let fx = strip.clip_fx.entry(clip.id.0).or_insert_with(|| ClipFx::new(s.sample_rate.as_f64() as f32, nch));
                fx.configure(params);
                fx.process(&mut strip.clipbuf, frames);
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
        let input_age = src.age.input();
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
    SignalAge::Known(0)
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
        if strip.buf.len() >= 2 {
            inst.plugin.process(&mut strip.buf, frames);
        } else if let Some(c0) = strip.buf.first_mut() {
            // Mono MIDI track: render the instrument in stereo and fold.
            let mut st = [std::mem::take(c0), std::mem::take(&mut strip.scratch)];
            inst.plugin.process(&mut st, frames);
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
    }
}

/// Run the active inserts in order; records their latency and the first gain reduction.
fn run_inserts(t: &Track, strip: &mut Strip, blk: Block, transport: &Transport, input_age: SignalAge) {
    let Block { pos, frames, .. } = blk;
    let mut gr = 0.0f32;
    let inst_latency = strip.instrument.as_ref().filter(|i| !i.failed).map_or(0, |i| i.plugin.latency());
    let mut latency = inst_latency;
    let mut send_age = input_age.delayed(inst_latency);
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed {
            continue;
        }
        apply_params(slot, ins, t, i, pos);
        slot.plugin.set_transport(transport);
        slot.plugin.process(&mut strip.buf, frames);
        if contain_failure(slot, &mut strip.buf, frames) {
            strip.failures.record(i);
            continue;
        }
        let declared_latency = slot.plugin.latency();
        latency = latency.saturating_add(declared_latency);
        send_age = send_age.delayed(declared_latency);
        if gr == 0.0 {
            gr = slot.plugin.gain_reduction_db();
        }
    }
    strip.gr = gr;
    strip.latency = latency.min(MAX_LATENCY);
    strip.send_pre_age = send_age;
    strip.send_post_age = send_age;
}

/// Fader gain (volume, trim and VCA automation), read at every sample of the block. A static
/// fader that moved since the previous block (a fader drag during playback) ramps linearly in dB
/// across this block from its previous level, so the change does not step at the block boundary.
/// A fresh strip (every offline bounce) has no previous level and renders as before.
fn apply_fader(s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
    let Block { pos, frames, .. } = blk;
    // Trim automation (an offset on top of the volume curve).
    let trim = t
        .automation
        .iter()
        .find(|l| matches!(&l.param, AutoParam::Plugin { slot: u8::MAX, param } if param == "trim"))
        .filter(|l| !l.points.is_empty())
        .map_or(Level::Fixed(0.0), |l| Level::Lane(l, 0.0));
    // VCA master: its fader offsets the member's, and its mute mutes the member.
    let mut vca_level = Level::Fixed(0.0);
    if let Some(vid) = t.mixer.vca
        && let Some(vca) = s.tracks.iter().find(|x| x.id.0 == vid && x.kind == TrackKind::Vca)
    {
        vca_level = volume_level(vca);
        if vca.mixer.mute {
            strip.muted = true;
        }
    }
    let mut volume = volume_level(t);
    // An empty block renders nothing, so it must not consume a pending ramp.
    if frames > 0 {
        if let Level::Fixed(db) = volume {
            if let Some(previous) = strip.fader_db.filter(|p| *p != db && p.is_finite() && db.is_finite()) {
                // A one-frame block has no room for a ramp, so the new level applies at once;
                // a ramp with from == to would keep the old level for that frame.
                if frames > 1 {
                    let to = pos.saturating_add(i64::try_from(frames - 1).unwrap_or(i64::MAX));
                    volume = Level::Ramp { from: pos, to, start: previous, end: db };
                }
            }
            strip.fader_db = Some(db);
        } else {
            strip.fader_db = None;
        }
    }
    let levels = if strip.muted { [Level::Fixed(-144.0), Level::Fixed(0.0), Level::Fixed(0.0)] } else { [volume, trim, vca_level] };
    apply_gain(&levels, pos, frames, 12.0, &mut strip.buf);
}

/// Whether the track's mute automation mutes it at `at`. `None` when the lane is not read or
/// has no points.
pub(crate) fn mute_automation_at(t: &Track) -> Option<impl Fn(Samples) -> bool + '_> {
    if !t.mixer.automation_mode.reads() {
        return None;
    }
    let lane = t.lane(&AutoParam::Mute).filter(|lane| !lane.points.is_empty())?;
    Some(move |at| lane.value_at(at, 0.0) >= 0.5)
}

/// Track mute automation gates the audio after the fader without splitting processor blocks. The
/// pre-fader tap is taken before the mute, so pre-fader sends keep sending, as with the static mute.
/// Keep the existing curve interpolation, first-lane and mode policy, and render-position
/// clock. Processor/bus age and Master/VCA automation policy are separate concerns.
fn gate_mute_automation(t: &Track, strip: &mut Strip, blk: Block) {
    let Block { pos, frames, .. } = blk;
    if let Some(muted) = mute_automation_at(t) {
        for i in 0..frames {
            let at = pos.saturating_add(i64::try_from(i).unwrap_or(i64::MAX));
            if muted(at) {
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
/// recording. A punch-out does not change it, so the input heard up to there plays out.
pub(crate) fn listens(s: &Session, t: &Track, live: &LiveInput<'_>) -> bool {
    t.kind == TrackKind::Audio
        && (t.mixer.input_monitor || (t.mixer.record_arm && (live.monitor_only || live.recording) && crate::monitors_armed_input(s)))
}

pub(crate) fn process_strip(s: &Session, t: &Track, strip: &mut Strip, busses: &HashMap<BusId, BusBuf>, live: &LiveInput<'_>, blk: Block) {
    let Block { pos, frames, any_solo } = blk;
    zero_buf(&mut strip.buf, frames);
    // A track that stops hearing its input (the option or its monitor switch turned off, or the
    // recording pass over) drops the input its delay compensation still holds, instead of playing
    // it out after the switch. Only when the last block ended on that input: after a pre-roll,
    // post-roll or punch-out the lines hold clip audio, which plays out.
    if strip.listening && !listens(s, t, live) {
        strip.forget_delay();
    }
    // Whether this block ends on live input, set by the arm that feeds it.
    let mut ends_on_input = false;
    let mut input_age = SignalAge::Known(0);
    let transport = transport_at(s, pos, !live.monitor_only, live.recording);
    match t.kind {
        // Record-enable alone is heard only with Options > Monitor Input on Record-Enabled Tracks (#42).
        TrackKind::Audio
            if !live.input.is_empty()
                && (t.mixer.input_monitor
                    || (t.mixer.record_arm && (live.monitor_only || live.armed_input == ArmedInput::Input) && crate::monitors_armed_input(s))) =>
        {
            monitor_input(t, strip, live, frames);
            ends_on_input = true;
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
                    ends_on_input = to == frames && !live.input.is_empty();
                } else {
                    silence_span(strip, from, to);
                }
            }
        }
        // Recording with no punch range, and the option off or no audio input: an armed track is
        // silent, never the take it replaces (as inside a punch); its input is only captured (#42).
        // The strip is already zeroed.
        TrackKind::Audio if t.mixer.record_arm && live.armed_input == ArmedInput::Input => {}
        // Stopped: only a track that plays live MIDI input sounds (and one that just stopped
        // doing so, to release its notes).
        TrackKind::Instrument | TrackKind::Midi if live.monitor_only && !midi_thru(t) && !strip.live.touched() => {}
        TrackKind::Audio => render_audio_clips(s, t, strip, blk),
        TrackKind::Aux | TrackKind::Folder => {
            input_age = read_aux_bus(t, strip, busses, frames);
        }
        TrackKind::Instrument | TrackKind::Midi => render_instrument(s, t, strip, live, blk, &transport),
        _ => {}
    }
    strip.listening = ends_on_input;
    let trim = db_to_gain(t.mixer.trim_db) * if t.mixer.phase_invert { -1.0 } else { 1.0 };
    if (trim - 1.0).abs() > f32::EPSILON {
        for c in strip.buf.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x *= trim);
        }
    }
    run_inserts(t, strip, blk, &transport, input_age);
    let soloed_out = solo_muted(s, t, any_solo);
    strip.muted = t.mixer.mute || soloed_out;
    if t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
        strip.pre.resize_with(strip.buf.len(), Vec::new);
        for (d, src) in strip.pre.iter_mut().zip(strip.buf.iter()) {
            d.clear();
            d.extend_from_slice(src.get(..frames).unwrap_or(&[]));
        }
    }
    apply_fader(s, t, strip, blk);
    gate_mute_automation(t, strip, blk);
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

/// Record insert latency without processing audio, so this block can compensate for it.
pub(crate) fn note_insert_latency(t: &Track, strip: &mut Strip, pos: Samples) {
    let mut latency = 0usize;
    for (i, ins) in t.mixer.inserts.iter().enumerate() {
        let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) else { continue };
        if !ins.active || ins.bypass || slot.failed {
            continue;
        }
        apply_params(slot, ins, t, i, pos);
        latency = latency.saturating_add(slot.plugin.latency());
    }
    strip.latency = latency.min(MAX_LATENCY);
}

pub(crate) fn apply_params(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, t: &Track, i: usize, pos: Samples) {
    // Automation lanes address insert slots; the instrument (`INSTRUMENT_SLOT`) has none, so it
    // must not pick up slot A's lanes.
    let Ok(slot_u8) = u8::try_from(i) else {
        return apply_values(slot, ins, |_| false, |_, v| v);
    };
    let lanes = &t.automation;
    let name = |j: usize| match lanes.get(j).map(|l| &l.param) {
        Some(AutoParam::Plugin { param, .. }) => param.as_str(),
        _ => "",
    };
    // This slot's lanes, ordered by parameter name (the parameter map's order) and keeping only
    // the first lane per name (the one a lookup by name finds). Matching them to the parameters
    // in one merge costs O(lanes log lanes + params) per block, not O(lanes x params).
    let mut order = std::mem::take(&mut slot.lanes);
    order.clear();
    if t.mixer.automation_mode.reads() {
        order
            .extend(lanes.iter().enumerate().filter(|(_, l)| matches!(&l.param, AutoParam::Plugin { slot, .. } if *slot == slot_u8)).map(|(j, _)| j));
        if !order.iter().any(|&j| lanes.get(j).is_some_and(|l| !l.points.is_empty())) {
            order.clear();
        }
        order.sort_unstable_by(|&a, &b| name(a).cmp(name(b)).then(a.cmp(&b)));
        order.dedup_by(|later, kept| name(*later) == name(*kept));
    }
    // A lane for a parameter the insert does not store still drives the plugin. An empty lane
    // is not a value, and it is not remembered as a document override.
    let mut unlisted = std::mem::take(&mut slot.auto_ids);
    unlisted.clear();
    order.retain(|&j| match lanes.get(j) {
        Some(l) if matches!(&l.param, AutoParam::Plugin { param, .. } if ins.params.contains_key(param)) => true,
        Some(l) if !l.points.is_empty() && matches!(&l.param, AutoParam::Plugin { .. }) => {
            unlisted.push(j);
            false
        }
        _ => false,
    });
    let mut next = order.iter().copied().peekable();
    // `unlisted` keeps `order`'s name order, one lane per name.
    let driven = |k: &str| unlisted.binary_search_by(|&j| name(j).cmp(k)).is_ok();
    apply_values(slot, ins, driven, |k, val| {
        while next.next_if(|&j| name(j) < k).is_some() {}
        if let Some(l) = next.peek().filter(|&&j| name(j) == k).and_then(|&j| lanes.get(j))
            && !l.points.is_empty()
        {
            return l.value_at(pos, val);
        }
        val
    });
    // By index and name: a lane replaced at the same index by one for another key is a new target.
    let same = slot.auto_sent.len() == unlisted.len() && slot.auto_sent.iter().zip(&unlisted).all(|((id, key, _), j)| id == j && key == name(*j));
    if !same {
        slot.auto_sent.clear();
        slot.auto_sent.extend(unlisted.iter().copied().map(|j| (j, name(j).to_owned(), f32::NAN)));
    }
    for n in 0..slot.auto_sent.len() {
        let j = slot.auto_sent[n].0;
        let last = slot.auto_sent[n].2;
        let Some(l) = lanes.get(j) else { continue };
        let AutoParam::Plugin { param, .. } = &l.param else { continue };
        if l.points.is_empty() {
            continue;
        }
        let val = l.value_at(pos, 0.0);
        if val.to_bits() != last.to_bits() {
            if !slot.prior.contains_key(param) {
                slot.prior.insert(param.clone(), slot.plugin.param(param));
            }
            slot.plugin.set_param(param, val);
            slot.auto_sent[n].2 = val;
        }
    }
    slot.lanes = order;
    slot.auto_ids = unlisted;
}

/// Sends each stored param (as mapped by `value`) to the plugin when it changed since last time.
/// A key that neither the map nor a lane (`driven`) drives any more is put back to the value the
/// plugin had before the host first wrote it, when that value could be read.
fn apply_values(slot: &mut PluginSlot, ins: &soundcraft_model::Insert, driven: impl Fn(&str) -> bool, mut value: impl FnMut(&str, f32) -> f32) {
    let mut prior = std::mem::take(&mut slot.prior);
    prior.retain(|k, v| {
        if ins.params.contains_key(k) || driven(k) {
            return true;
        }
        // An unreadable first value stays recorded as unreadable: a later override must not
        // read back a value the host wrote and take it for the plugin's own.
        let Some(v) = v else { return true };
        slot.plugin.set_param(k, *v);
        false
    });
    slot.prior = prior;
    slot.applied.truncate(ins.params.len());
    for (i, (k, v)) in ins.params.iter().enumerate() {
        // A key new at this place (the map changed) is sent, whatever value the place held before.
        if slot.applied.get(i).is_none_or(|(key, _)| key != k) {
            let fresh = (k.clone(), f32::NAN);
            match slot.applied.get_mut(i) {
                Some(place) => *place = fresh,
                None => slot.applied.push(fresh),
            }
        }
        let val = value(k, *v);
        let last = &mut slot.applied[i].1;
        if val.to_bits() != last.to_bits() {
            // The first attempt counts, unreadable included: a later read would see a value the host wrote.
            if !slot.prior.contains_key(k) {
                slot.prior.insert(k.clone(), slot.plugin.param(k));
            }
            slot.plugin.set_param(k, val);
            *last = val;
        }
    }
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
            self.sets.lock().unwrap().push((id.to_string(), v));
            true
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
    }

    fn recorder() -> (PluginSlot, Arc<Mutex<Vec<(String, f32)>>>) {
        let sets = Arc::new(Mutex::new(Vec::new()));
        let plugin = Box::new(Recorder { inner: soundcraft_dsp::create("gain").unwrap(), sets: Arc::clone(&sets) });
        (
            PluginSlot {
                id: "gain".into(),
                ch: 2,
                plugin,
                applied: Vec::new(),
                prior: HashMap::new(),
                lanes: Vec::new(),
                auto_ids: Vec::new(),
                auto_sent: Vec::new(),
                failed: false,
                retried: false,
                impulse: None,
            },
            sets,
        )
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
        let want: Vec<(String, f32)> =
            [("a", 1.0), ("b", 9.0), ("c", 3.0), ("d", 4.0), ("zz", 1.0)].iter().map(|(k, v)| (k.to_string(), *v)).collect();
        assert_eq!(got, want);
        // Unchanged values are not sent again.
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), want.len());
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
        let (mut slot, sets) = recorder();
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
        let log = sets.lock().unwrap().clone();
        assert_eq!(log.len(), sent, "no made-up restore: {log:?}");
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
        own: f32,
        values: HashMap<String, f32>,
        sets: Arc<Mutex<Vec<(String, f32)>>>,
    }

    impl Plugin for OwnValues {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugin_info("gain").unwrap()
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
        let plugin = OwnValues { own: 0.8, values: HashMap::new(), sets: Arc::clone(&sets) };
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
    }

    /// One override replaced by another of the same value: the new key is sent, though the map keeps its length.
    #[test]
    fn an_override_moved_to_another_key_is_sent() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let tr = s.track_mut(t).unwrap();
        let mut ins = Insert::new("gain");
        ins.params.insert("a".into(), 0.5);
        let (mut slot, sets) = recorder();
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
        let (mut slot, sets) = recorder();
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
        let (mut slot, sets) = recorder();
        apply_params(&mut slot, &ins, tr, 0, 0);
        let first = sets.lock().unwrap().len();
        assert_eq!(first, n, "every lane is played once");
        apply_params(&mut slot, &ins, tr, 0, 0);
        assert_eq!(sets.lock().unwrap().len(), first, "an unchanged block sends nothing again");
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
