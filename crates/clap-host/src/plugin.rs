//! `ClapPlugin`: a loaded CLAP instance behind the safe `soundcraft_dsp::Plugin` trait.

use crate::ffi::{EVENT_CAP, Event, GuiLink, HostSet, Hosted, Instance, NotePort, PortBuffers, ProcessInput, Report, mouse_down};
use clap_sys::ext::note_ports::{CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{
    GestureTracker, MidiMoved, OutputBus, ParamAdmission, ParamGesture, Plugin, PluginEditor, PluginInfo, RawGesture, SysExQueue, Transport,
};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Largest block we activate a plugin for.
const MAX_BLOCK: usize = 1 << 16;
/// Most `on_main_thread` calls one `idle` runs for a plugin that keeps asking for more.
const MAX_CALLBACKS_PER_IDLE: usize = 8;
/// Most channels a host strip may ask for.
const MAX_CHANNELS: usize = 64;
/// Queue slots that only note releases (from `note_off` or a MIDI note-off) may take: one per
/// channel/key, so a queue that parameter changes, note-ons or other MIDI filled still has room
/// to release every held key on a reset (#1464).
const RELEASE_RESERVE: usize = 16 * 128;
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
    bases: soundcraft_dsp::AutomationBases,
    // At most one deferred release per parameter. Reserved before playback.
    releasing: Vec<usize>,
    info: &'static PluginInfo,
    /// CLAP id of each `info.params` entry (same order).
    ids: Vec<u32>,
    values: Vec<f32>,
    /// Whether each of `values` came from the plugin (read at creation or after a state load, or
    /// set by us). One the plugin could not report holds the reported default for display, and
    /// `param` does not pass it off as the plugin's own value.
    known: Vec<bool>,
    /// Pending events, sorted once before processing. Fixed capacity during processing; offline
    /// instances reserve all listed parameters before preparation.
    queue: Vec<Event>,
    /// A parameter value did not reach the plugin: the queue was full, or it failed to process.
    param_lost: bool,
    event_order: Vec<(u32, usize)>,
    /// The bytes of the SysEx messages in `queue`.
    sysex: SysExQueue,
    inputs: PortBuffers,
    outputs: PortBuffers,
    in_main: Option<usize>,
    out_main: Option<usize>,
    /// The outputs as the host counts them: the main one first, then the others in the plugin's order.
    out_buses: Vec<OutputBus>,
    /// The port of each of `out_buses`.
    out_ports: Vec<usize>,
    /// `outputs` holds what the last `process` played. Not after a block the plugin missed.
    played: bool,
    notes: NoteMode,
    /// The note port takes raw MIDI (controllers, pitch bend, program changes).
    midi_in: bool,
    /// Whether MIDI can have moved each param (same order as `ids`) since the host last set it.
    midi_moved: MidiMoved,
    held: [[bool; 128]; 16],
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
    host_set: Arc<HostSet>,
}

impl ClapPlugin {
    pub(crate) fn new(mut inst: Instance, info: &'static PluginInfo) -> ClapPlugin {
        let ids: Vec<u32> = info
            .params
            .iter()
            .map(|p| {
                p.id.parse::<u32>().unwrap_or_else(|e| {
                    log::warn!("clap: parameter id {:?} is not a number: {e}", p.id);
                    u32::MAX
                })
            })
            .collect();
        let read: Vec<Option<f32>> = info.params.iter().zip(&ids).map(|(p, id)| inst.param_value(*id).map(|v| p.clamp(v as f32))).collect();
        let known = read.iter().map(Option::is_some).collect();
        let values = read.iter().zip(info.params).map(|(r, p)| r.unwrap_or(p.default)).collect();
        let host_set = Arc::new(HostSet::new(&ids));
        inst.host_set = host_set.clone();
        ClapPlugin {
            host_set,
            inst: Hosted::new(inst),
            bases: Default::default(),
            releasing: Vec::with_capacity(ids.len()),
            info,
            midi_moved: MidiMoved::new(ids.len()),
            ids,
            values,
            known,
            queue: Vec::with_capacity(EVENT_CAP),
            param_lost: false,
            event_order: vec![(0, 0); EVENT_CAP],
            sysex: SysExQueue::default(),
            inputs: PortBuffers::new(&[], 0),
            outputs: PortBuffers::new(&[], 0),
            in_main: None,
            out_main: None,
            out_buses: Vec::new(),
            out_ports: Vec::new(),
            played: false,
            notes: NoteMode::None,
            midi_in: false,
            held: [[false; 128]; 16],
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
        Self::finish_releases(&mut self.releasing, &self.bases);
        self.param_lost = false;
        self.midi_moved.state_loaded();
    }

    fn finish_releases(releasing: &mut Vec<usize>, bases: &soundcraft_dsp::AutomationBases) {
        for index in releasing.drain(..) {
            bases.set(index, None);
        }
    }

    /// Hands a parameter's value to `queue`, and remembers it once it is in.
    fn queue_value(&mut self, id: &str, value: f32, queue: impl FnOnce(&mut Vec<Event>, u32, f64) -> ParamAdmission) -> ParamAdmission {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return ParamAdmission::Rejected };
        let (Some(pi), Some(&cid), Some(slot)) = (self.info.params.get(i), self.ids.get(i), self.values.get_mut(i)) else {
            return ParamAdmission::Rejected;
        };
        if cid == u32::MAX {
            return ParamAdmission::Rejected; // CLAP_INVALID_ID, also used for malformed IDs.
        }
        let v = pi.clamp(value);
        let admission = queue(&mut self.queue, cid, f64::from(v));
        if admission == ParamAdmission::Accepted {
            *slot = v;
            self.host_set.put(cid, f64::from(v));
            if let Some(k) = self.known.get_mut(i) {
                *k = true;
            }
            self.midi_moved.host_set(i);
        }
        admission
    }

    /// Queues an event other than a note release; see [`push_event`]. A note played while the plugin is off
    /// is dropped here: it is not to sound once the plugin is back.
    fn push(&mut self, e: Event) {
        if starts_note(&e) && self.inst.is_off() {
            return;
        }
        let param = matches!(e, Event::Param { .. });
        if !push_event(&mut self.queue, e, false) {
            self.param_lost |= param;
        }
    }

    /// Makes room for new SysEx messages once none waits.
    fn clear_sysex(&mut self) {
        if !self.queue.iter().any(|e| matches!(e, Event::SysEx { .. })) {
            self.sysex.clear();
        }
    }
}

/// Removes the first `count` events, which a block had. On failure, it keeps that block's
/// parameter changes in order at the start of the next block.
fn finish_block(queue: &mut Vec<Event>, count: usize, ok: bool) {
    let mut i = 0;
    queue.retain_mut(|e| {
        i += 1;
        if i > count {
            return true;
        }
        if !ok && matches!(e, Event::Param { .. }) {
            e.set_time(0);
            return true;
        }
        false
    });
}

/// Appends in arrival order; drops the event when the queue is full (never
/// allocates on the audio thread). Only a `release` may take the last [`RELEASE_RESERVE`] slots.
/// Returns whether the event was queued.
fn push_event(queue: &mut Vec<Event>, e: Event, release: bool) -> bool {
    let room = if release { queue.capacity() } else { queue.capacity().saturating_sub(RELEASE_RESERVE) };
    if queue.len() >= room {
        return false;
    }
    queue.push(e);
    true
}

/// Puts a parameter value at `time`, before the notes there, as the values at a block's start are.
fn insert_point(queue: &mut Vec<Event>, time: u32, id: u32, value: f64) {
    let before = |q: &Event| q.time() < time || (q.time() == time && matches!(q, Event::Param { .. }));
    let pos = queue.iter().rposition(before).map_or(0, |i| i + 1);
    queue.insert(pos, Event::Param { time, id, value });
}

/// Whether a parameter that has nothing queued yet may take a slot.
fn param_fits(queue: &Vec<Event>) -> bool {
    queue.len() < queue.capacity().saturating_sub(RELEASE_RESERVE + NOTE_HEADROOM)
}

/// Queues a parameter value at `time` inside the block. When the queue is full the value takes the
/// place of the parameter's last one, so the parameter still ends the block where it should.
fn queue_point(queue: &mut Vec<Event>, time: u32, id: u32, value: f64) -> ParamAdmission {
    if param_fits(queue) {
        insert_point(queue, time, id, value);
        return ParamAdmission::Accepted;
    }
    let Some(Event::Param { value: last, .. }) = queue.iter_mut().rev().find(|e| matches!(e, Event::Param { id: i, .. } if *i == id)) else {
        return ParamAdmission::Retry;
    };
    *last = value;
    ParamAdmission::Accepted
}

/// Queues a parameter value at the block's start, replacing any pending values for that parameter
/// even at capacity. This includes changes carried over from an earlier block.
fn queue_param(queue: &mut Vec<Event>, cid: u32, value: f64) -> ParamAdmission {
    let pending = |e: &Event| matches!(e, Event::Param { id, .. } if *id == cid);
    if !queue.iter().any(pending) && !param_fits(queue) {
        return ParamAdmission::Retry;
    }
    queue.retain(|e| !pending(e));
    insert_point(queue, 0, cid, value);
    ParamAdmission::Accepted
}

/// Whether `e` starts a note (a MIDI note-on at velocity 0 is a release).
fn starts_note(e: &Event) -> bool {
    match e {
        Event::NoteOn { .. } => true,
        Event::Midi { data: [status, _, velocity], .. } => status & 0xF0 == 0x90 && *velocity > 0,
        _ => false,
    }
}

/// The release of `key` in the note port's dialect (`None` without a note port).
fn release_event(notes: NoteMode, time: u32, channel: u8, key: u8) -> Option<Event> {
    match notes {
        NoteMode::Clap => Some(Event::NoteOff { time, channel, key }),
        NoteMode::Midi => Some(Event::Midi { time, data: [0x80 | channel, key, 0] }),
        NoteMode::None => None,
    }
}

/// Queues one release per sounding key, preserving pending releases and parameter edits.
fn release_on_reset(queue: &mut Vec<Event>, held: &[[bool; 128]; 16], notes: NoteMode) {
    let pending = keep_releases(queue);
    // The retained non-release events used only the non-reserved part of the queue.
    // The union of queued and sounding keys therefore always fits in the reserve.
    for (channel, (held, pending)) in held.iter().zip(pending).enumerate() {
        for (key, (&held, pending)) in held.iter().zip(pending).enumerate() {
            if held
                && !pending
                && let Some(event) = release_event(notes, 0, channel as u8, key as u8)
            {
                push_event(queue, event, true);
            }
        }
    }
}

/// Records note state in sample order. On error the plugin may have processed only a
/// prefix of the events, so attacks may have sounded but releases are unconfirmed.
fn track_delivered_notes(held: &mut [[bool; 128]; 16], events: &[Event], complete: bool) {
    for event in events {
        if let Some((channel, key, sounding)) = note_state(*event)
            && (complete || sounding)
            && let Some(slot) = held.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(key)))
        {
            *slot = sounding;
        }
    }
}

fn note_state(event: Event) -> Option<(u8, u8, bool)> {
    match event {
        Event::NoteOn { channel, key, .. } => Some((channel, key, true)),
        Event::NoteOff { channel, key, .. } => Some((channel, key, false)),
        Event::Midi { data: [status, key, velocity], .. } => {
            let channel = status & 0x0F;
            match status & 0xF0 {
                0x80 => Some((channel, key, false)),
                0x90 => Some((channel, key, velocity != 0)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// What a reset keeps of the pending events: parameter changes, and the releases (CLAP note-offs
/// and MIDI note-offs, one per channel and key), all moved to the start of the next block. Note-ons
/// and other MIDI belong to the position being left. One release per key leaves room in the queue
/// for `all_notes_off`.
fn keep_releases(queue: &mut Vec<Event>) -> [[bool; 128]; 16] {
    let mut seen = [[false; 128]; 16];
    queue.retain(|event| {
        matches!(event, Event::Param { .. })
            || note_state(*event).is_some_and(|(channel, key, sounding)| {
                !sounding && first_release(seen.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(key))))
            })
    });
    for event in queue.iter_mut() {
        event.set_time(0);
    }
    seen
}

/// Marks a key's release as seen; true only the first time (false for a key out of range).
fn first_release(seen: Option<&mut bool>) -> bool {
    seen.is_some_and(|s| !std::mem::replace(s, true))
}

fn pick_main(ports: &[crate::ffi::PortInfo]) -> Option<usize> {
    ports.iter().position(|p| p.main && p.channels > 0).or_else(|| ports.iter().position(|p| p.channels > 0))
}

/// The output ports with channels, `main` first and the others in the plugin's order.
fn bus_ports(ports: &[crate::ffi::PortInfo], main: Option<usize>) -> Vec<usize> {
    let others = ports.iter().enumerate().filter(|(i, p)| p.channels > 0 && Some(*i) != main).map(|(i, _)| i);
    main.into_iter().chain(others).collect()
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
    fn automation_bases(&mut self) -> Option<&mut soundcraft_dsp::AutomationBases> {
        Some(&mut self.bases)
    }

    fn publish_automation_base(&mut self, index: usize, value: Option<f32>) {
        // A new hold supersedes a release that hasn't reached the plugin yet.
        if let Some(i) = self.releasing.iter().position(|&p| p == index) {
            self.releasing.swap_remove(i);
        }
        if value.is_none()
            && let Some(&id) = self.ids.get(index)
            && self.queue.iter().any(|e| matches!(e, Event::Param { id: queued, .. } if *queued == id))
        {
            self.releasing.push(index);
        } else {
            self.bases.set(index, value);
        }
    }

    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn forget_start(&mut self) {
        self.inst.link().host().forget_start();
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let _activity = note(crate::FORMAT, self.info.name, Action::SetUp);
        self.prepared = Some((sample_rate, max_block, channels));
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        self.played = false;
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
                self.out_buses.clear();
                self.out_ports.clear();
                self.max_block = 0;
                self.inst.clear_latency();
                self.latency = 0;
                return;
            }
        };
        self.in_main = pick_main(&ins);
        self.out_main = pick_main(&outs);
        self.out_ports = bus_ports(&outs, self.out_main);
        self.out_buses = self
            .out_ports
            .iter()
            .enumerate()
            .map(|(bus, &port)| OutputBus {
                name: self.inst.output_name(port).unwrap_or_else(|| format!("Out {}", bus + 1)),
                channels: outs.get(port).map_or(0, |p| p.channels as usize),
            })
            .collect();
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

    fn is_ready(&self) -> bool {
        self.inst.is_active() && self.max_block > 0
    }

    fn restored_params_applied(&self) -> bool {
        self.is_ready() && !self.queue.iter().any(|event| matches!(event, Event::Param { .. }))
    }

    fn set_offline(&mut self, offline: bool) {
        // A short offline render cannot defer part of its initial parameter map to another
        // block: there may be no next block. Before prepare, reserve enough for every listed
        // parameter plus the original event budget, including notes and pending releases.
        // Match the native event list capacity so no accepted target is dropped by conversion.
        if offline {
            let cap = offline_event_capacity(self.ids.len());
            self.queue.reserve_exact(cap.saturating_sub(self.queue.len()));
            // The sort needs scratch for the whole queue.
            self.event_order.resize(self.queue.capacity().max(self.event_order.len()), (0, 0));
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
        soundcraft_dsp::sort_timed_events(&mut self.queue, &mut self.event_order, Event::time);
        self.all_notes_off();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }

    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        self.queue_value(id, value, queue_param)
    }

    fn takes_points(&self) -> bool {
        true
    }

    fn admit_param_at(&mut self, offset: usize, id: &str, value: f32) -> ParamAdmission {
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        self.queue_value(id, value, |queue, cid, value| queue_point(queue, time, cid, value))
    }

    fn has_params_set(&self) -> bool {
        !self.param_lost && !self.queue.iter().any(|e| matches!(e, Event::Param { .. }))
    }

    fn moved_by_midi(&self, index: usize) -> bool {
        self.midi_moved.get(index)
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

    fn output_buses(&self) -> &[OutputBus] {
        &self.out_buses
    }

    // CLAP has no switch for a single output: the plugin renders all of them, read or not.

    fn tap_output(&self, bus: usize, dst: &mut [Vec<f32>], frames: usize) {
        let Some(&port) = self.out_ports.get(bus) else { return };
        let last = self.outputs.channels(port).saturating_sub(1);
        for (c, d) in dst.iter_mut().enumerate() {
            let Some(d) = d.get_mut(..frames) else { continue };
            match self.outputs.channel(port, c.min(last)).and_then(|s| s.get(..frames)).filter(|_| self.played) {
                Some(src) => d.copy_from_slice(src),
                None => d.fill(0.0),
            }
        }
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.played = false;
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
        soundcraft_dsp::sort_timed_events(&mut self.queue, &mut self.event_order, Event::time);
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
                    sysex: &self.sysex,
                    offset,
                    transport: self.transport.as_ref(),
                },
            );
            track_delivered_notes(&mut self.held, events, r.is_ok());
            finish_block(&mut self.queue, k, r.is_ok());
            // Parameter events all have time zero. A refused block retains them.
            if r.is_ok() && !self.releasing.is_empty() {
                Self::finish_releases(&mut self.releasing, &self.bases);
            }
            self.steady = self.steady.saturating_add(i64::try_from(n).unwrap_or(0));
            self.played = r.is_ok();
            match (r, self.out_main) {
                (Ok(_), Some(p)) => {
                    read_output(&self.outputs, p, io, ch, (start, n));
                }
                (Err(e), _) => log::debug!("{}: {e}", self.info.id),
                _ => {}
            }
            start += n;
        }
        self.clear_sysex();
    }

    /// Answers a pending `request_flush` with `params.flush`, at most once per request. Does not
    /// call the plugin while it is inactive (the request is kept until activation) or when none is
    /// pending. Either way, edits an earlier call could not hand to the UI are handed over.
    fn flush(&mut self) {
        self.inst.publish_out_params();
        // The main thread is restarting the plugin: the request is kept for the next call.
        let Some(turn) = self.inst.turn() else { return };
        // Inactive: keep the request until the plugin is activated.
        if !self.inst.is_active() {
            return;
        }
        // Consume before calling, so a request made by the plugin during the flush is kept.
        if self.inst.take_flush_request() {
            self.inst.flush(&turn);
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
            let _activity = note(crate::FORMAT, self.info.name, Action::Callback);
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
        self.note_on_channel(offset, 0, note, velocity);
    }

    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        if channel >= 16 || note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        let vel = velocity.min(127);
        let event = match self.notes {
            NoteMode::Clap => Event::NoteOn { time, channel, key: note, velocity: f64::from(vel) / 127.0 },
            NoteMode::Midi => Event::Midi { time, data: [0x90 | channel, note, vel] },
            NoteMode::None => return,
        };
        self.push(event);
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.note_off_channel(offset, 0, note);
    }

    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        if channel >= 16 || note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        if let Some(event) = release_event(self.notes, time, channel, note) {
            push_event(&mut self.queue, event, true);
        }
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        if self.midi_in {
            self.midi_moved.message(msg);
            let event = Event::Midi { time: u32::try_from(offset).unwrap_or(u32::MAX), data: msg };
            if note_state(event).is_some_and(|(_, _, sounding)| !sounding) {
                push_event(&mut self.queue, event, true);
            } else {
                // A note-on while the plugin is off is dropped, as for `note_on_channel`.
                self.push(event);
            }
        }
    }

    fn sysex(&mut self, offset: usize, message: &mut dyn Iterator<Item = &[u8]>) {
        // As a note-on, it is dropped while the plugin is off.
        if self.midi_in
            && !self.inst.is_off()
            && let Some(message) = self.sysex.push(message)
        {
            self.push(Event::SysEx { time: u32::try_from(offset).unwrap_or(u32::MAX), message });
            self.midi_moved.sysex();
        }
    }

    fn all_notes_off(&mut self) {
        release_on_reset(&mut self.queue, &self.held, self.notes);
        self.clear_sysex();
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
        // Just brought to the front: a control in it may be grabbed at once.
        if link.is_open() {
            return link.open(self.info.name, self.info.name);
        }
        // What it grabs while its window is made is not a hand, as when the editor handle opens it.
        link.host().opening.begin();
        let opened = link.open(self.info.name, self.info.name);
        link.host().opening.end_in(GestureTracker::OPENING);
        opened
    }

    fn close_editor(&mut self) {
        if let Some(link) = self.inst.gui() {
            link.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let window = self.inst.gui().is_some();
        Some(Box::new(ClapEditor {
            link: self.inst.link(),
            info: self.info,
            ids: self.ids.clone(),
            gestures: GestureTracker::default(),
            host_set: self.host_set.clone(),
            window,
            track: None,
        }))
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
    gestures: GestureTracker,
    host_set: Arc<HostSet>,
    /// The plugin has an editor (`clap.gui`).
    window: bool,
    /// The name of the track the plugin sits on, for the window title.
    track: Option<String>,
}

impl ClapEditor {
    /// Notes the plugin's values, so a gesture can tell what a parameter was before it.
    fn know_values(&mut self) {
        for &id in &self.ids {
            // Older than what the plugin says now.
            self.host_set.take(id);
            if let Some(v) = self.link.param_value(id) {
                self.gestures.know(id, v);
            }
        }
    }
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
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        let title = soundcraft_dsp::editor_title(self.info.name, self.track.as_deref());
        // Just brought to the front: a control in it may be grabbed at once.
        if self.link.is_open() {
            return self.link.open(self.info.name, &title);
        }
        // Edits reported before the editor opened are stale.
        let _ = self.link.idle(self.info.name);
        self.gestures.clear();
        // Any grab it reports from now on, until the window has settled, is not a hand: the audio thread decides as it
        // reports it, which the UI may read much later.
        let host = self.link.host();
        host.opening.begin();
        let opened = self.link.open(self.info.name, &title);
        // What it reported while its window was made; the edits in it still reach the session.
        self.gestures.opened();
        host.opening.end_in(GestureTracker::OPENING);
        self.know_values();
        opened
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

    fn shown_confirmed(&self) -> bool {
        self.link.shown_confirmed()
    }

    fn set_aside(&mut self, aside: bool) {
        self.link.set_aside(aside);
    }

    fn dock(&mut self, dock: Option<&soundcraft_dsp::Dock>) {
        self.link.dock(dock);
    }

    fn docked(&self) -> Option<soundcraft_dsp::Docked> {
        self.link.docked()
    }

    fn resize_docked(&mut self, width: u32, height: u32) {
        self.link.resize_docked(width, height);
    }

    fn service_window(&mut self) {
        self.link.service_window();
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        let raw = self.link.idle(self.info.name);
        // What a plugin without an editor reports (a meter, say) is no edit of the user's.
        if !self.window {
            return Vec::new();
        }
        let mut out: Vec<(String, f32)> = Vec::new();
        for report in raw {
            let (cid, v) = match report {
                Report::Value(id, v) => {
                    self.gestures.change(id, v);
                    (id, v)
                }
                // The session follows it, but no gesture takes it.
                Report::Unrecorded(id, v) => {
                    self.gestures.change_unrecorded(id, v);
                    (id, v)
                }
                Report::Begin(id, host) => {
                    if let Some(v) = host {
                        self.gestures.know(id, v);
                    }
                    self.gestures.begin(id, mouse_down());
                    continue;
                }
                Report::Aside(id) => {
                    self.gestures.begin_aside(id);
                    continue;
                }
                Report::End(id) => {
                    self.gestures.end(id);
                    continue;
                }
            };
            let Some(i) = self.ids.iter().position(|&x| x == cid) else { continue };
            let Some(p) = self.info.params.get(i) else { continue };
            let v = p.clamp(v as f32);
            // Keep only the latest value per parameter.
            match out.iter_mut().find(|(id, _)| id == p.id) {
                Some(e) => e.1 = v,
                None => out.push((p.id.to_string(), v)),
            }
        }
        if self.link.host().values_replaced.swap(false, Ordering::Relaxed) {
            self.gestures.values_replaced();
        }
        out
    }

    fn gestures(&mut self) -> Vec<ParamGesture> {
        let stale = self.gestures.is_stale();
        // The range of a control, in the plugin's own numbers.
        let span = |id: u32| {
            let p = self.ids.iter().position(|&x| x == id).and_then(|i| self.info.params.get(i));
            p.map_or(0.0, |p| f64::from(p.max - p.min))
        };
        let taken = self.gestures.take(span);
        if stale {
            self.know_values();
        }
        let gesture = |g: RawGesture| {
            let p = self.info.params.get(self.ids.iter().position(|&x| x == g.id)?)?;
            let value = |v: f64| p.clamp(v as f32);
            Some(ParamGesture { id: p.id.to_string(), value: value(g.value), before: g.before.map(value), held: g.held })
        };
        taken.into_iter().filter_map(gesture).collect()
    }

    fn state_changed(&mut self) -> bool {
        self.window && self.link.host().dirty.swap(false, Ordering::Relaxed)
    }

    fn capture(&mut self) -> Result<soundcraft_dsp::EditorImage, String> {
        let (width, height, rgba) = self.link.capture()?;
        Ok(soundcraft_dsp::EditorImage { width, height, rgba })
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

    /// A failed block's parameter changes are retried before newer automation points.
    #[test]
    fn a_failed_block_leaves_its_parameter_changes_for_the_next_one() {
        let initial = Event::Param { time: 0, id: 4, value: 0.25 };
        let later = Event::NoteOff { time: 600, channel: 0, key: 60 };
        let mut queue = Vec::with_capacity(EVENT_CAP);
        queue.extend([initial, Event::NoteOn { time: 0, channel: 0, key: 60, velocity: 1.0 }, Event::Param { time: 500, id: 4, value: 0.5 }, later]);
        finish_block(&mut queue, 3, false);
        assert_eq!(queue_point(&mut queue, 200, 4, 0.75), ParamAdmission::Accepted);
        assert_eq!(queue, [initial, Event::Param { time: 0, id: 4, value: 0.5 }, Event::Param { time: 200, id: 4, value: 0.75 }, later]);
        finish_block(&mut queue, 3, true);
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
                    Event::NoteOn { time: 1, channel: 0, key, velocity: 1.0 }
                } else {
                    Event::Midi { time: 1, data: [0x90, key, 127] }
                };
                assert!(push_event(&mut queue, e, false), "{notes:?}: note {key} survives the parameter burst");
            }
            for slot in 0..RELEASE_RESERVE {
                let (channel, key) = ((slot / 128) as u8, (slot % 128) as u8);
                assert!(push_event(&mut queue, release_event(notes, 2, channel, key).unwrap(), true), "{notes:?}: release {channel}/{key}");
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
            for slot in 0..RELEASE_RESERVE {
                assert!(push_event(&mut queue, release_event(NoteMode::Clap, 0, (slot / 128) as u8, (slot % 128) as u8).unwrap(), true));
            }
            for id in 0..count as u32 {
                assert_eq!(queue_param(&mut queue, id, 0.125), ParamAdmission::Accepted);
            }
            for key in 0..NOTE_HEADROOM as u8 {
                assert!(push_event(&mut queue, Event::NoteOn { time: 0, channel: 0, key, velocity: 1.0 }, false));
            }
            for slot in 0..RELEASE_RESERVE {
                assert!(push_event(&mut queue, release_event(NoteMode::Clap, 0, (slot / 128) as u8, (slot % 128) as u8).unwrap(), true));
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
            Event::NoteOn { channel: 0, time: 3, key: 60, velocity: 1.0 },
            Event::NoteOff { channel: 0, time: 5, key: 60 },
            Event::NoteOff { channel: 0, time: 9, key: 60 },
            Event::NoteOff { channel: 0, time: 12, key: 64 },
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
                Event::NoteOff { channel: 0, time: 0, key: 60 },
                Event::NoteOff { channel: 0, time: 0, key: 64 },
                Event::Midi { time: 0, data: [0x80, 62, 0] },
                Event::Midi { time: 0, data: [0x83, 62, 0] },
                Event::Midi { time: 0, data: [0x91, 67, 0] },
            ]
        );
    }

    #[test]
    fn a_full_controller_chase_leaves_room_for_bend_and_note_releases() {
        let mut queue = Vec::with_capacity(EVENT_CAP);
        for channel in 0..16u8 {
            assert!(push_event(&mut queue, Event::Midi { time: 0, data: [0xB0 | channel, 121, 0] }, false));
            for cc in 0..=127u8 {
                assert!(push_event(&mut queue, Event::Midi { time: 0, data: [0xB0 | channel, cc, 1] }, false));
            }
        }
        assert!(push_event(&mut queue, Event::Midi { time: 0, data: [0xEF, 0, 64] }, false));
        let held = [[true; 128]; 16];
        release_on_reset(&mut queue, &held, NoteMode::Clap);
        assert_eq!(queue.iter().filter(|event| matches!(event, Event::NoteOff { .. })).count(), RELEASE_RESERVE);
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
                let _ = push_event(&mut q, release_event(notes, 7, 0, key).unwrap(), true);
            }
            let mut held = [[true; 128]; 16];
            release_on_reset(&mut q, &held, notes);
            track_delivered_notes(&mut held, &q, true);
            assert_eq!(held, [[false; 128]; 16]);
            assert_eq!(q.iter().filter(|e| matches!(e, Event::Param { .. })).count(), EVENT_CAP - RELEASE_RESERVE, "{notes:?}");
            for key in 0..128u8 {
                let want = release_event(notes, 0, 0, key).unwrap();
                assert_eq!(q.iter().filter(|e| **e == want).count(), 1, "{notes:?}: key {key} is released once");
            }
            assert_eq!(q.len(), EVENT_CAP);
        }
    }

    #[test]
    fn values_inside_a_block_come_before_the_notes_there_and_end_right_when_the_queue_is_full() {
        let mut q = Vec::with_capacity(EVENT_CAP);
        assert!(push_event(&mut q, release_event(NoteMode::Clap, 64, 0, 60).unwrap(), true));
        assert_eq!(queue_point(&mut q, 64, 7, 0.5), ParamAdmission::Accepted);
        assert_eq!(queue_point(&mut q, 128, 7, 0.75), ParamAdmission::Accepted);
        assert!(matches!(q[..], [Event::Param { value: 0.5, .. }, Event::NoteOff { .. }, Event::Param { value: 0.75, .. }]), "{q:?}");

        for time in 0..EVENT_CAP as u32 {
            assert_eq!(queue_point(&mut q, 128 + time, 7, f64::from(time)), ParamAdmission::Accepted);
        }
        assert_eq!(q.len(), EVENT_CAP - RELEASE_RESERVE - NOTE_HEADROOM, "room for notes and releases is left");
        assert!(matches!(q.last(), Some(Event::Param { value, .. }) if *value == EVENT_CAP as f64 - 1.0), "the last value is the one that stays");
        assert_eq!(queue_point(&mut q, 9, 8, 1.0), ParamAdmission::Retry, "nor is there room for another parameter: it is told");
    }

    /// A release that finds the queue full (parameter changes plus duplicate releases) leaves its
    /// key held, so the reset that follows still releases it, as the mix's `all_notes_off`
    /// then `reset` does on Stop.
    #[test]
    fn a_release_the_full_queue_drops_is_sent_by_the_next_reset() {
        for notes in [NoteMode::Clap, NoteMode::Midi] {
            let mut q = Vec::with_capacity(EVENT_CAP);
            let mut held = [[false; 128]; 16];
            for id in 0..EVENT_CAP as u32 {
                let _ = push_event(&mut q, Event::Param { time: 0, id, value: 0.0 }, false);
            }
            // Key 0 pressed and released over and over fills the reserve with its releases.
            for t in 0..RELEASE_RESERVE as u32 {
                assert!(push_event(&mut q, release_event(notes, t, 0, 0).unwrap(), true));
            }
            assert_eq!(q.len(), EVENT_CAP, "{notes:?}: the queue is full");
            held[0][5] = true;
            assert!(!push_event(&mut q, release_event(notes, 0, 0, 5).unwrap(), true));
            assert!(held[0][5], "{notes:?}: a release that was not queued leaves its key held");
            release_on_reset(&mut q, &held, notes);
            for key in [0u8, 5] {
                let want = release_event(notes, 0, 0, key).unwrap();
                assert_eq!(q.iter().filter(|e| **e == want).count(), 1, "{notes:?}: key {key} is released once");
            }
            track_delivered_notes(&mut held, &q, true);
            assert_eq!(held, [[false; 128]; 16]);
        }
    }

    /// A queue full of releases still has room to release every held key after a reset.
    #[test]
    fn reset_keeps_room_to_release_every_held_key() {
        let mut q = Vec::with_capacity(EVENT_CAP);
        for i in 0..EVENT_CAP {
            q.push(Event::NoteOff { channel: 0, time: i as u32, key: (i % 4) as u8 });
        }
        keep_releases(&mut q);
        let want: Vec<Event> = (0..4u8).map(|key| Event::NoteOff { channel: 0, time: 0, key }).collect();
        assert_eq!(q, want, "one release per key remains");
    }

    #[test]
    fn the_main_output_is_the_first_wherever_the_plugin_has_it() {
        let port = |channels, main| crate::ffi::PortInfo { channels, main };
        let ports = [port(2, false), port(0, false), port(2, true), port(1, false)];
        assert_eq!(bus_ports(&ports, pick_main(&ports)), [2, 0, 3]);
    }

    #[test]
    fn reset_preserves_same_pitch_releases_on_different_channels() {
        let mut q = vec![
            Event::NoteOff { time: 2, channel: 0, key: 60 },
            Event::NoteOff { time: 3, channel: 9, key: 60 },
            Event::NoteOff { time: 4, channel: 9, key: 60 },
        ];
        keep_releases(&mut q);
        assert_eq!(q, vec![Event::NoteOff { time: 0, channel: 0, key: 60 }, Event::NoteOff { time: 0, channel: 9, key: 60 }]);
        for mode in [NoteMode::Clap, NoteMode::Midi] {
            let e = release_event(mode, 7, 9, 60).unwrap();
            match e {
                Event::NoteOff { channel, key, .. } => assert_eq!((channel, key), (9, 60)),
                Event::Midi { data, .. } => assert_eq!(data, [0x89, 60, 0]),
                _ => panic!("expected note release"),
            }
        }
    }
}
