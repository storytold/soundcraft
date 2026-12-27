//! `ClapPlugin`: a loaded CLAP instance behind the safe `soundcraft_dsp::Plugin` trait.

use crate::ffi::{EVENT_CAP, Event, GuiLink, Hosted, Instance, NotePort, PortBuffers, ProcessInput};
use clap_sys::ext::note_ports::{CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{ParamAdmission, Plugin, PluginEditor, PluginInfo, Transport};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Largest block we activate a plugin for.
const MAX_BLOCK: usize = 1 << 16;
/// Most `on_main_thread` calls one `idle` runs for a plugin that keeps asking for more.
const MAX_CALLBACKS_PER_IDLE: usize = 8;
/// Most channels a host strip may ask for.
const MAX_CHANNELS: usize = 64;
/// Queue slots that only releases from `note_off` may take: one per key, so a queue that
/// parameter changes, note-ons or other MIDI filled still has room to release every held key on
/// a reset (#1464).
const RELEASE_RESERVE: usize = 128;
/// A burst of parameters cannot occupy these non-release slots ahead of the block's note-ons.
/// Notes and other MIDI can use them; releases still get their own reserve.
const NOTE_HEADROOM: usize = 128;

/// The scanned parameter list is bounded by the host; keep the original MIDI event budget.
fn offline_event_capacity(params: usize) -> usize {
    EVENT_CAP.saturating_add(params)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum NoteMode {
    None,
    Clap,
    Midi,
}

/// A hosted CLAP plugin. Parameter ids are the CLAP param ids as decimal strings ("0", "17", …);
/// their human names are in `info().params`.
pub struct ClapPlugin {
    inst: Hosted,
    info: &'static PluginInfo,
    /// CLAP id of each `info.params` entry (same order).
    ids: Vec<u32>,
    values: Vec<f32>,
    /// Whether each of `values` came from the plugin (read at creation or after a state load, or
    /// set by us). One the plugin could not report holds the reported default for display, and
    /// `param` does not pass it off as the plugin's own value.
    known: Vec<bool>,
    /// Pending events, kept sorted by time (stable for equal times). Fixed capacity during
    /// processing; offline instances reserve all listed parameters before preparation.
    queue: Vec<Event>,
    inputs: PortBuffers,
    outputs: PortBuffers,
    in_main: Option<usize>,
    out_main: Option<usize>,
    notes: NoteMode,
    /// The note port takes raw MIDI (controllers, pitch bend, program changes).
    midi_in: bool,
    held: [bool; 128],
    channels: usize,
    max_block: usize,
    /// The latency of the last block played, read during its turn: a restart right after the block
    /// can't change what the mixer lines that block up with.
    latency: usize,
    /// What the last `prepare` was asked for, to restart the plugin the same way.
    prepared: Option<(f32, usize, usize)>,
    /// How many times `idle` restarted it and it is running again.
    restarts: usize,
    steady: i64,
    transport: Option<Transport>,
}

impl ClapPlugin {
    pub(crate) fn new(inst: Instance, info: &'static PluginInfo) -> ClapPlugin {
        let ids: Vec<u32> = info.params.iter().map(|p| p.id.parse::<u32>().unwrap_or(u32::MAX)).collect();
        let read: Vec<Option<f32>> = info.params.iter().zip(&ids).map(|(p, id)| inst.param_value(*id).map(|v| p.clamp(v as f32))).collect();
        let known = read.iter().map(Option::is_some).collect();
        let values = read.iter().zip(info.params).map(|(r, p)| r.unwrap_or(p.default)).collect();
        ClapPlugin {
            inst: Hosted::new(inst),
            info,
            ids,
            values,
            known,
            queue: Vec::with_capacity(EVENT_CAP),
            inputs: PortBuffers::new(&[], 0),
            outputs: PortBuffers::new(&[], 0),
            in_main: None,
            out_main: None,
            notes: NoteMode::None,
            midi_in: false,
            held: [false; 128],
            channels: 2,
            max_block: 0,
            latency: 0,
            prepared: None,
            restarts: 0,
            steady: 0,
            transport: None,
        }
    }

    /// Re-reads every parameter value from the plugin (after a state load). One it doesn't report
    /// now is no longer known: the value from before the load says nothing about the loaded state.
    fn refresh_values(&mut self) {
        for (((v, k), p), id) in self.values.iter_mut().zip(self.known.iter_mut()).zip(self.info.params).zip(&self.ids) {
            let read = self.inst.param_value(*id);
            if let Some(x) = read {
                *v = p.clamp(x as f32);
            }
            *k = read.is_some();
        }
        // Pending changes from before the load would undo it.
        self.queue.retain(|e| !matches!(e, Event::Param { .. }));
    }

    /// Queues an event other than a note release; see [`push_event`]. A note played while the plugin is off
    /// is dropped here: it is not to sound once the plugin is back.
    fn push(&mut self, e: Event) {
        if starts_note(&e) && self.inst.is_off() {
            return;
        }
        push_event(&mut self.queue, e, false);
    }
}

/// Drops the first `count` events, which a block had. When it failed (`ok` is false), the plugin may not have read them:
/// the parameter changes among them stay for the next block, and its notes are gone.
fn finish_block(queue: &mut Vec<Event>, count: usize, ok: bool) {
    let mut i = 0;
    queue.retain(|e| {
        i += 1;
        i > count || (!ok && matches!(e, Event::Param { .. }))
    });
}

/// Inserts keeping the queue time-sorted; drops the event when the queue is full (never
/// allocates on the audio thread). Only a `release` may take the last [`RELEASE_RESERVE`] slots.
/// Returns whether the event was queued.
fn push_event(queue: &mut Vec<Event>, e: Event, release: bool) -> bool {
    let room = if release { queue.capacity() } else { queue.capacity().saturating_sub(RELEASE_RESERVE) };
    if queue.len() >= room {
        return false;
    }
    let pos = queue.iter().rposition(|q| q.time() <= e.time()).map_or(0, |i| i + 1);
    queue.insert(pos, e);
    true
}

/// A newer value for the same queued parameter is admitted even at capacity.
fn queue_param(queue: &mut Vec<Event>, cid: u32, value: f64) -> ParamAdmission {
    if let Some(Event::Param { value: pending, .. }) = queue.iter_mut().find(|e| matches!(e, Event::Param { id, .. } if *id == cid)) {
        *pending = value;
        return ParamAdmission::Accepted;
    }
    if queue.len() < queue.capacity().saturating_sub(RELEASE_RESERVE + NOTE_HEADROOM)
        && push_event(queue, Event::Param { time: 0, id: cid, value }, false)
    {
        ParamAdmission::Accepted
    } else {
        ParamAdmission::Retry
    }
}

/// Whether `e` starts a note (a MIDI note-on at velocity 0 is a release).
fn starts_note(e: &Event) -> bool {
    match e {
        Event::NoteOn { .. } => true,
        Event::Midi { data: [status, _, velocity], .. } => status & 0xF0 == 0x90 && *velocity > 0,
        _ => false,
    }
}

/// Queues the release of `key` at `time`. The key stays held when the queue has no room, so a
/// later reset still releases it (#1464).
fn queue_release(queue: &mut Vec<Event>, held: &mut [bool; 128], notes: NoteMode, time: u32, key: u8) {
    if let Some(e) = release_event(notes, time, key)
        && push_event(queue, e, true)
        && let Some(h) = held.get_mut(usize::from(key))
    {
        *h = false;
    }
}

/// The release of `key` in the note port's dialect (`None` without a note port).
fn release_event(notes: NoteMode, time: u32, key: u8) -> Option<Event> {
    match notes {
        NoteMode::Clap => Some(Event::NoteOff { time, key }),
        NoteMode::Midi => Some(Event::Midi { time, data: [0x80, key, 0] }),
        NoteMode::None => None,
    }
}

/// The queue after a reset: [`keep_releases`], then a release at the start of the next block for
/// every key still `held` that has none yet, so each key is released once. Clears `held`.
///
/// It never runs out of room: events other than `note_off` releases fill at most
/// `capacity - RELEASE_RESERVE` slots, and the releases left are one per key.
fn release_on_reset(queue: &mut Vec<Event>, held: &mut [bool; 128], notes: NoteMode) {
    keep_releases(queue);
    for e in queue.iter() {
        let key = match *e {
            Event::NoteOff { key, .. } => Some(key),
            // Channel 1, where `note_off` sends them.
            Event::Midi { data: [status, key, velocity], .. } if status & 0x0F == 0 && is_midi_note_off(status, velocity) => Some(key),
            _ => None,
        };
        if let Some(h) = key.and_then(|k| held.get_mut(usize::from(k))) {
            *h = false;
        }
    }
    for key in 0..128u8 {
        if held.get(usize::from(key)).copied().unwrap_or(false)
            && let Some(e) = release_event(notes, 0, key)
        {
            let _ = push_event(queue, e, true);
        }
    }
    *held = [false; 128];
}

/// What a reset keeps of the pending events: parameter changes, and the releases (CLAP note-offs
/// and MIDI note-offs, one per channel and key), all moved to the start of the next block. Note-ons
/// and other MIDI belong to the position being left. One release per key leaves room in the queue
/// for `all_notes_off`.
fn keep_releases(queue: &mut Vec<Event>) {
    let mut clap_off = [false; 128];
    let mut midi_off = [[false; 128]; 16];
    queue.retain(|e| match *e {
        Event::Param { .. } => true,
        Event::NoteOff { key, .. } => first_release(clap_off.get_mut(usize::from(key))),
        Event::Midi { data: [status, key, velocity], .. } if is_midi_note_off(status, velocity) => {
            first_release(midi_off.get_mut(usize::from(status & 0x0F)).and_then(|c| c.get_mut(usize::from(key))))
        }
        _ => false,
    });
    for e in queue.iter_mut() {
        e.set_time(0);
    }
}

/// Marks a key's release as seen; true only the first time (false for a key out of range).
fn first_release(seen: Option<&mut bool>) -> bool {
    seen.is_some_and(|s| !std::mem::replace(s, true))
}

/// A MIDI 1.0 note-off: status 0x8n, or a note-on (0x9n) with velocity 0.
fn is_midi_note_off(status: u8, velocity: u8) -> bool {
    match status & 0xF0 {
        0x80 => true,
        0x90 => velocity == 0,
        _ => false,
    }
}

fn pick_main(ports: &[crate::ffi::PortInfo]) -> Option<usize> {
    ports.iter().position(|p| p.main && p.channels > 0).or_else(|| ports.iter().position(|p| p.channels > 0))
}

fn note_mode(p: Option<NotePort>) -> NoteMode {
    match p {
        Some(p) if p.supported & CLAP_NOTE_DIALECT_CLAP != 0 => NoteMode::Clap,
        Some(p) if p.supported & CLAP_NOTE_DIALECT_MIDI != 0 => NoteMode::Midi,
        _ => NoteMode::None,
    }
}

/// Copy `n` frames from `start` of the host buffers into the plugin's input `port` (a mono source
/// fills every port channel; a mono port takes the average of the first two).
fn feed_input(inputs: &mut PortBuffers, port: usize, io: &[Vec<f32>], ch: usize, (start, n): (usize, usize)) {
    if ch >= 2 && inputs.channels(port) == 1 {
        let side = |c: usize| io.get(c).and_then(|s| s.get(start..start + n));
        if let (Some(l), Some(r), Some(dst)) = (side(0), side(1), inputs.channel_mut(port, 0).and_then(|d| d.get_mut(..n))) {
            for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                *d = 0.5 * (a + b);
            }
        }
        return;
    }
    for c in 0..inputs.channels(port) {
        let src = io.get(c.min(ch - 1)).and_then(|s| s.get(start..start + n));
        if let (Some(src), Some(dst)) = (src, inputs.channel_mut(port, c).and_then(|d| d.get_mut(..n))) {
            dst.copy_from_slice(src);
        }
    }
}

/// Copy `n` frames of the plugin's output `port` into the host buffers from `start`; a mono host
/// buffer takes the average of a stereo port.
fn read_output(outputs: &PortBuffers, port: usize, io: &mut [Vec<f32>], ch: usize, (start, n): (usize, usize)) {
    let oc = outputs.channels(port);
    for (c, dst) in io.iter_mut().take(ch).enumerate() {
        let Some(dst) = dst.get_mut(start..start + n) else { continue };
        if ch == 1 && oc >= 2 {
            if let (Some(l), Some(r)) = (outputs.channel(port, 0), outputs.channel(port, 1)) {
                for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                    *d = 0.5 * (a + b);
                }
            }
        } else if let Some(src) = outputs.channel(port, c.min(oc.saturating_sub(1))).and_then(|s| s.get(..n)) {
            dst.copy_from_slice(src);
        }
    }
}

impl Plugin for ClapPlugin {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let _activity = note(crate::FORMAT, self.info.name, Action::SetUp);
        self.prepared = Some((sample_rate, max_block, channels));
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        self.inst.deactivate();
        self.inst.service_callback();
        let ports = self.inst.audio_ports(true).and_then(|ins| Ok((ins, self.inst.audio_ports(false)?)));
        let (ins, outs) = match ports {
            Ok(p) => p,
            Err(e) => {
                // Unsupported layout: stay inactive (`process` passes audio through untouched).
                log::warn!("{}: {e}", self.info.id);
                self.inputs = PortBuffers::new(&[], 0);
                self.outputs = PortBuffers::new(&[], 0);
                self.in_main = None;
                self.out_main = None;
                self.max_block = 0;
                self.inst.clear_latency();
                self.latency = 0;
                return;
            }
        };
        self.in_main = pick_main(&ins);
        self.out_main = pick_main(&outs);
        self.inputs = PortBuffers::new(&ins.iter().map(|p| p.channels).collect::<Vec<_>>(), mb);
        self.outputs = PortBuffers::new(&outs.iter().map(|p| p.channels).collect::<Vec<_>>(), mb);
        let port = self.inst.note_port();
        self.notes = note_mode(port);
        self.midi_in = port.is_some_and(|p| p.supported & CLAP_NOTE_DIALECT_MIDI != 0);
        self.max_block = mb;
        self.inst.state().restart.store(false, Ordering::Relaxed);
        match self.inst.activate(sr, u32::try_from(mb).unwrap_or(u32::MAX), (ins, outs)) {
            Ok(()) => {
                self.inst.refresh_latency();
                self.inst.state().latency_changed.store(false, Ordering::Relaxed);
            }
            Err(e) => {
                log::warn!("{}: {e}", self.info.id);
                self.inst.clear_latency();
            }
        }
        self.latency = self.inst.latency() as usize;
    }

    fn set_offline(&mut self, offline: bool) {
        // A short offline render cannot defer part of its initial parameter map to another
        // block: there may be no next block. Before prepare, reserve enough for every listed
        // parameter plus the original event budget, including notes and pending releases.
        // Match the native event list capacity so no accepted target is dropped by conversion.
        if offline {
            let cap = offline_event_capacity(self.ids.len());
            self.queue.reserve_exact(cap.saturating_sub(self.queue.len()));
            self.inst.reserve_input_events(self.queue.capacity());
        }
        // `clap.render`: plugins without it render the same way either way.
        self.inst.set_render_mode(offline);
    }

    fn reset(&mut self) {
        self.inst.reset();
        // Keep pending releases and release whatever is still held: CLAP asks `reset` to kill
        // voices, but some plugins' doesn't (Surge XT's), and they would sound on with nothing
        // left to release them (#1464).
        release_on_reset(&mut self.queue, &mut self.held, self.notes);
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }

    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return ParamAdmission::Rejected };
        let (Some(pi), Some(&cid), Some(slot)) = (self.info.params.get(i), self.ids.get(i), self.values.get_mut(i)) else {
            return ParamAdmission::Rejected;
        };
        if cid == u32::MAX {
            return ParamAdmission::Rejected; // CLAP_INVALID_ID, also used for malformed IDs.
        }
        let v = pi.clamp(value);
        let admission = queue_param(&mut self.queue, cid, f64::from(v));
        if admission == ParamAdmission::Accepted {
            *slot = v;
            if let Some(k) = self.known.get_mut(i) {
                *k = true;
            }
        }
        admission
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        self.known.get(i).copied().unwrap_or(false).then(|| self.values.get(i).copied()).flatten()
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let (&cid, pi) = (self.ids.get(i)?, self.info.params.get(i)?);
        self.inst.value_text(cid, f64::from(pi.clamp(value)))
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let (&cid, pi) = (self.ids.get(i)?, self.info.params.get(i)?);
        let value = self.inst.value_from_text(cid, text)? as f32;
        value.is_finite().then(|| pi.clamp(value))
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if self.max_block == 0 {
            return;
        }
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        if frames == 0 || ch == 0 {
            return;
        }
        let Some(turn) = self.inst.turn() else {
            // The main thread is restarting the plugin: it has nothing to play in this block, and
            // what it was to be told comes at the start of the next.
            for c in io.iter_mut().take(ch) {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
            self.queue.iter_mut().for_each(|e| e.set_time(0));
            self.steady = self.steady.saturating_add(i64::try_from(frames).unwrap_or(0));
            return;
        };
        self.latency = self.inst.latency() as usize;
        // Only with the turn: a plugin that is being restarted is inactive too.
        if !self.inst.is_active() {
            // After a restart that failed: a note queued before it did is not to sound once the plugin is
            // back, and the rest comes at the start of the first block then.
            self.queue.retain(|e| !starts_note(e));
            self.queue.iter_mut().for_each(|e| e.set_time(0));
            return;
        }
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        for e in &mut self.queue {
            if e.time() > last {
                e.set_time(last);
            }
        }
        let mut start = 0usize;
        while start < frames {
            let n = (frames - start).min(self.max_block);
            let end = u32::try_from(start + n).unwrap_or(u32::MAX);
            // Feed the main input port (mono sources fill every port channel).
            if let Some(p) = self.in_main {
                feed_input(&mut self.inputs, p, io, ch, (start, n));
            }
            let k = self.queue.iter().position(|e| e.time() >= end).unwrap_or(self.queue.len());
            let offset = u32::try_from(start).unwrap_or(u32::MAX);
            let events = self.queue.get(..k).unwrap_or(&[]);
            let r = self.inst.process(
                &turn,
                ProcessInput {
                    frames: n,
                    steady_time: self.steady,
                    inputs: &mut self.inputs,
                    outputs: &mut self.outputs,
                    events,
                    offset,
                    transport: self.transport.as_ref(),
                },
            );
            finish_block(&mut self.queue, k, r.is_ok());
            self.steady = self.steady.saturating_add(i64::try_from(n).unwrap_or(0));
            match (r, self.out_main) {
                (Ok(_), Some(p)) => {
                    read_output(&self.outputs, p, io, ch, (start, n));
                }
                (Err(e), _) => log::debug!("{}: {e}", self.info.id),
                _ => {}
            }
            start += n;
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn idle(&mut self) {
        // A plugin that finds a new latency while processing asks for `on_main_thread`, and from
        // there for a restart (maybe after more callbacks): the new value only counts once it is
        // activated again. Run every callback it asks for here, a bounded number of them.
        for _ in 0..MAX_CALLBACKS_PER_IDLE {
            if !self.inst.state().callback.load(Ordering::Relaxed) {
                break;
            }
            self.inst.service_callback();
        }
        if self.inst.state().restart.swap(false, Ordering::Relaxed) {
            if let Some((sr, mb, ch)) = self.prepared {
                self.prepare(sr, mb, ch);
                // Only a restart that left the plugin running counts: a rejected layout or a failed
                // activation leaves it inactive, with nothing to warm up again.
                if self.inst.is_active() {
                    self.restarts = self.restarts.saturating_add(1);
                }
            }
        } else if self.inst.is_active() && self.inst.state().latency_changed.swap(false, Ordering::Relaxed) {
            self.inst.refresh_latency();
            self.latency = self.inst.latency() as usize;
        }
    }

    fn restarts(&self) -> usize {
        self.restarts
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = Some(*transport);
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        if note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        let vel = velocity.min(127);
        match self.notes {
            NoteMode::Clap => self.push(Event::NoteOn { time, key: note, velocity: f64::from(vel) / 127.0 }),
            NoteMode::Midi => self.push(Event::Midi { time, data: [0x90, note, vel] }),
            NoteMode::None => return,
        }
        if let Some(h) = self.held.get_mut(note as usize) {
            *h = true;
        }
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        if note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        queue_release(&mut self.queue, &mut self.held, self.notes, time, note);
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if self.midi_in {
            self.push(Event::Midi { time: u32::try_from(offset).unwrap_or(u32::MAX), data: msg });
        }
    }

    fn all_notes_off(&mut self) {
        for k in 0..128u8 {
            if self.held.get(k as usize).copied().unwrap_or(false) {
                self.note_off(0, k);
            }
        }
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let _activity = note(crate::FORMAT, self.info.name, Action::RestoreState);
        let ok = self.inst.load_state(data);
        if ok {
            self.refresh_values();
        }
        ok
    }

    fn open_editor(&mut self) -> Result<(), String> {
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        let link = self.inst.gui().ok_or_else(|| "this plugin has no editor".to_string())?;
        link.open(self.info.name, self.info.name)
    }

    fn close_editor(&mut self) {
        if let Some(link) = self.inst.gui() {
            link.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let window = self.inst.gui().is_some();
        Some(Box::new(ClapEditor { link: self.inst.link(), info: self.info, ids: self.ids.clone(), window, track: None }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn soundcraft_dsp::PluginStateReader>> {
        let link = self.inst.state_link()?;
        let name = self.info.name;
        Some(Box::new(move || {
            let _activity = note(crate::FORMAT, name, Action::SaveState);
            link.save_state()
        }))
    }
}

/// The main thread's handle to a CLAP plugin (see [`GuiLink`]): its editor, when it has one, and
/// the callbacks and restarts it asks for while the instance plays.
struct ClapEditor {
    link: Arc<GuiLink>,
    info: &'static PluginInfo,
    ids: Vec<u32>,
    /// The plugin has an editor (`clap.gui`).
    window: bool,
    /// The name of the track the plugin sits on, for the window title.
    track: Option<String>,
}

impl PluginEditor for ClapEditor {
    fn edits_come_with_a_block(&self) -> bool {
        true
    }

    fn blocks_run(&self) -> u64 {
        self.link.host().blocks.load(Ordering::Acquire)
    }

    fn values(&self) -> Vec<(String, f32)> {
        let params = self.ids.iter().zip(self.info.params.iter());
        params
            .filter_map(|(&cid, p)| {
                let value = self.link.param_value(cid)? as f32;
                value.is_finite().then(|| (p.id.to_string(), p.clamp(value)))
            })
            .collect()
    }

    fn has_window(&self) -> bool {
        self.window
    }

    fn open(&mut self) -> Result<(), String> {
        // Edits reported before the editor opened are stale.
        let _ = self.link.idle();
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        self.link.open(self.info.name, &soundcraft_dsp::editor_title(self.info.name, self.track.as_deref()))
    }

    fn set_track_name(&mut self, name: &str) {
        self.link.set_track_name(name);
        self.track = Some(name.to_string());
        self.link.set_title(&soundcraft_dsp::editor_title(self.info.name, Some(name)));
    }

    fn close(&mut self) {
        self.link.close();
    }

    fn is_open(&self) -> bool {
        self.link.is_open()
    }

    fn set_aside(&mut self, aside: bool) {
        self.link.set_aside(aside);
    }

    fn service_window(&mut self) {
        self.link.service_window();
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        let raw = self.link.idle();
        // What a plugin without an editor reports (a meter, say) is no edit of the user's.
        if !self.window {
            return Vec::new();
        }
        let mut out: Vec<(String, f32)> = Vec::new();
        for (cid, v) in raw {
            let Some(i) = self.ids.iter().position(|&x| x == cid) else { continue };
            let Some(p) = self.info.params.get(i) else { continue };
            let v = p.clamp(v as f32);
            // Keep only the latest value per parameter.
            match out.iter_mut().find(|(id, _)| id == p.id) {
                Some(e) => e.1 = v,
                None => out.push((p.id.to_string(), v)),
            }
        }
        out
    }

    fn state_changed(&mut self) -> bool {
        self.window && self.link.host().dirty.swap(false, Ordering::Relaxed)
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let (&cid, pi) = (self.ids.get(i)?, self.info.params.get(i)?);
        self.link.value_text(cid, f64::from(pi.clamp(value)))
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let (&cid, pi) = (self.ids.get(i)?, self.info.params.get(i)?);
        let value = self.link.value_from_text(cid, text)? as f32;
        value.is_finite().then(|| pi.clamp(value))
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let (&cid, pi) = (self.ids.get(i)?, self.info.params.get(i)?);
        let value = self.link.param_value(cid)? as f32;
        value.is_finite().then(|| pi.clamp(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The next block gets the parameter changes of a failed one, but not its notes.
    #[test]
    fn a_failed_block_leaves_its_parameter_changes_for_the_next_one() {
        let param = Event::Param { time: 0, id: 4, value: 0.5 };
        let later = Event::NoteOff { time: 32, key: 60 };
        let mut queue = vec![Event::NoteOn { time: 0, key: 60, velocity: 1.0 }, param, later];
        finish_block(&mut queue, 2, false);
        assert_eq!(queue, [param, later]);
        finish_block(&mut queue, 1, true);
        assert_eq!(queue, [later]);
    }

    #[test]
    fn parameter_bursts_leave_room_for_note_ons_and_releases() {
        for notes in [NoteMode::Clap, NoteMode::Midi] {
            let mut queue = Vec::with_capacity(EVENT_CAP);
            let mut deferred = Vec::new();
            for id in 0..EVENT_CAP as u32 {
                if queue_param(&mut queue, id, 0.125) == ParamAdmission::Retry {
                    deferred.push(id);
                }
            }
            assert!(!deferred.is_empty());
            assert_eq!(queue.len(), EVENT_CAP - RELEASE_RESERVE - NOTE_HEADROOM);
            for key in 0..NOTE_HEADROOM as u8 {
                let e = if notes == NoteMode::Clap {
                    Event::NoteOn { time: 1, key, velocity: 1.0 }
                } else {
                    Event::Midi { time: 1, data: [0x90, key, 127] }
                };
                assert!(push_event(&mut queue, e, false), "{notes:?}: note {key} survives the parameter burst");
            }
            for key in 0..RELEASE_RESERVE as u8 {
                assert!(push_event(&mut queue, release_event(notes, 2, key).unwrap(), true), "{notes:?}: release {key}");
            }
            assert_eq!(queue.len(), EVENT_CAP);
            assert_eq!(queue_param(&mut queue, 0, 0.75), ParamAdmission::Accepted);
            assert_eq!(queue.iter().filter(|e| matches!(e, Event::Param { id: 0, .. })).count(), 1);
            assert!(queue.contains(&Event::Param { time: 0, id: 0, value: 0.75 }));
            queue.clear(); // A processing block drains this queue.
            for id in deferred {
                assert_eq!(queue_param(&mut queue, id, 0.125), ParamAdmission::Accepted);
            }
        }
    }

    #[test]
    fn offline_initial_targets_fit_before_the_first_block_with_note_headroom() {
        for count in [769, 896, 4096] {
            let mut queue = Vec::with_capacity(offline_event_capacity(count));
            for key in 0..RELEASE_RESERVE as u8 {
                assert!(push_event(&mut queue, release_event(NoteMode::Clap, 0, key).unwrap(), true));
            }
            for id in 0..count as u32 {
                assert_eq!(queue_param(&mut queue, id, 0.125), ParamAdmission::Accepted);
            }
            for key in 0..NOTE_HEADROOM as u8 {
                assert!(push_event(&mut queue, Event::NoteOn { time: 0, key, velocity: 1.0 }, false));
            }
            for key in 0..RELEASE_RESERVE as u8 {
                assert!(push_event(&mut queue, release_event(NoteMode::Clap, 0, key).unwrap(), true));
            }
            assert_eq!(queue.iter().filter(|e| matches!(e, Event::Param { .. })).count(), count);
        }
    }

    /// A reset keeps parameter changes and one release per key, at the start of the next block,
    /// and drops note-ons and other MIDI.
    #[test]
    fn reset_keeps_params_and_one_release_per_key() {
        let mut q = vec![
            Event::Param { time: 0, id: 4, value: 0.5 },
            Event::NoteOn { time: 3, key: 60, velocity: 1.0 },
            Event::NoteOff { time: 5, key: 60 },
            Event::NoteOff { time: 9, key: 60 },
            Event::NoteOff { time: 12, key: 64 },
            Event::Midi { time: 20, data: [0x90, 62, 90] },
            Event::Midi { time: 21, data: [0xB0, 64, 127] },
            Event::Midi { time: 22, data: [0x80, 62, 0] },
            Event::Midi { time: 23, data: [0x80, 62, 40] },
            Event::Midi { time: 24, data: [0x83, 62, 0] },
            Event::Midi { time: 25, data: [0x91, 67, 0] },
            Event::Midi { time: 26, data: [0x80, 200, 0] },
        ];
        keep_releases(&mut q);
        assert_eq!(
            q,
            vec![
                Event::Param { time: 0, id: 4, value: 0.5 },
                Event::NoteOff { time: 0, key: 60 },
                Event::NoteOff { time: 0, key: 64 },
                Event::Midi { time: 0, data: [0x80, 62, 0] },
                Event::Midi { time: 0, data: [0x83, 62, 0] },
                Event::Midi { time: 0, data: [0x91, 67, 0] },
            ]
        );
    }

    /// A queue that parameter changes filled still releases every held key on a reset, once
    /// each, and keeps the parameter changes.
    #[test]
    fn a_full_queue_still_releases_every_held_key_on_reset() {
        for notes in [NoteMode::Clap, NoteMode::Midi] {
            let mut q = Vec::with_capacity(EVENT_CAP);
            for id in 0..EVENT_CAP as u32 {
                let _ = push_event(&mut q, Event::Param { time: 0, id, value: 0.0 }, false);
            }
            assert_eq!(q.len(), EVENT_CAP - RELEASE_RESERVE, "parameter changes leave the reserve free");
            // Keys 0..4 already have a release queued, and are held again after it.
            for key in 0..4u8 {
                let _ = push_event(&mut q, release_event(notes, 7, key).unwrap(), true);
            }
            let mut held = [true; 128];
            release_on_reset(&mut q, &mut held, notes);
            assert_eq!(held, [false; 128]);
            assert_eq!(q.iter().filter(|e| matches!(e, Event::Param { .. })).count(), EVENT_CAP - RELEASE_RESERVE, "{notes:?}");
            for key in 0..128u8 {
                let want = release_event(notes, 0, key).unwrap();
                assert_eq!(q.iter().filter(|e| **e == want).count(), 1, "{notes:?}: key {key} is released once");
            }
            assert_eq!(q.len(), EVENT_CAP);
        }
    }

    /// A release that finds the queue full (parameter changes plus duplicate releases) leaves its
    /// key held, so the reset that follows still releases it, as the mix's `all_notes_off`
    /// then `reset` does on Stop.
    #[test]
    fn a_release_the_full_queue_drops_is_sent_by_the_next_reset() {
        for notes in [NoteMode::Clap, NoteMode::Midi] {
            let mut q = Vec::with_capacity(EVENT_CAP);
            let mut held = [false; 128];
            for id in 0..EVENT_CAP as u32 {
                let _ = push_event(&mut q, Event::Param { time: 0, id, value: 0.0 }, false);
            }
            // Key 0 pressed and released over and over fills the reserve with its releases.
            for t in 0..RELEASE_RESERVE as u32 {
                held[0] = true;
                queue_release(&mut q, &mut held, notes, t, 0);
            }
            assert_eq!(q.len(), EVENT_CAP, "{notes:?}: the queue is full");
            held[5] = true;
            queue_release(&mut q, &mut held, notes, 0, 5);
            assert!(held[5], "{notes:?}: a release that was not queued leaves its key held");
            release_on_reset(&mut q, &mut held, notes);
            for key in [0u8, 5] {
                let want = release_event(notes, 0, key).unwrap();
                assert_eq!(q.iter().filter(|e| **e == want).count(), 1, "{notes:?}: key {key} is released once");
            }
            assert_eq!(held, [false; 128]);
        }
    }

    /// A queue full of releases still has room to release every held key after a reset.
    #[test]
    fn reset_keeps_room_to_release_every_held_key() {
        let mut q = Vec::with_capacity(EVENT_CAP);
        for i in 0..EVENT_CAP {
            q.push(Event::NoteOff { time: i as u32, key: (i % 4) as u8 });
        }
        keep_releases(&mut q);
        let want: Vec<Event> = (0..4u8).map(|key| Event::NoteOff { time: 0, key }).collect();
        assert_eq!(q, want, "one release per key remains");
    }
}
