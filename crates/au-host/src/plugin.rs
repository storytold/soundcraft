//! `AuPlugin`: a loaded Audio Unit behind the safe `soundcraft_dsp::Plugin` trait.

use crate::ffi::{Instance, StateLink};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{MidiMoved, Plugin, PluginEditor, PluginInfo, Transport};
use std::sync::Arc;

/// Most MIDI events queued between two blocks (extra events are dropped).
const EVENT_CAP: usize = 8192;
/// Most channels a host strip may ask for.
const MAX_CHANNELS: usize = 64;

/// A queued MIDI channel message at a frame offset within the next `process` call.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MidiEvent {
    time: u32,
    status: u8,
    data1: u8,
    data2: u8,
}

/// A hosted Audio Unit. Parameter ids are global-scope `AudioUnitParameterID`s as decimal
/// strings; values are the unit's own values, with names and ranges in `info().params`.
pub struct AuPlugin {
    inst: Instance,
    info: &'static PluginInfo,
    /// Audio Unit id of each `info.params` entry (same order).
    ids: Vec<u32>,
    values: Vec<f32>,
    /// Whether each of `values` came from the plugin (read at creation or after a state load, or
    /// set by us). One the plugin could not report holds the reported default for display, and
    /// `param` does not pass it off as the plugin's own value.
    known: Vec<bool>,
    /// Whether each of `values` was set by the host since the unit was made or its state was last
    /// loaded. The others are the unit's own, and what it shows is not always what it plays, so
    /// they are never sent back to it, unless the unit itself changed one in `prepare`.
    host_set: Vec<bool>,
    /// Whether MIDI can have moved each param (same order as `ids`) since the host last set it.
    midi_moved: MidiMoved,
    /// Pending MIDI, sorted once before processing. Never grows past `EVENT_CAP`.
    events: Vec<MidiEvent>,
    event_order: Vec<(u32, usize)>,
    held: [[bool; 128]; 16],
    /// Takes audio input (effects); instruments replace the buffer contents.
    has_input: bool,
    /// Accepts MIDI (instruments and music effects).
    takes_midi: bool,
    channels: usize,
    tail: usize,
}

impl AuPlugin {
    pub(crate) fn new(inst: Instance, info: &'static PluginInfo, has_input: bool, takes_midi: bool) -> AuPlugin {
        let ids: Vec<u32> = info
            .params
            .iter()
            .map(|p| {
                p.id.parse::<u32>().unwrap_or_else(|e| {
                    log::warn!("{}: parameter id {:?} is not a number ({e})", info.id, p.id);
                    u32::MAX
                })
            })
            .collect();
        let read: Vec<Option<f32>> = info.params.iter().zip(&ids).map(|(p, &id)| inst.get_param(id).map(|v| p.clamp(v))).collect();
        let known = read.iter().map(Option::is_some).collect();
        let values = read.iter().zip(info.params).map(|(r, p)| r.unwrap_or(p.default)).collect();
        AuPlugin {
            inst,
            info,
            host_set: vec![false; ids.len()],
            midi_moved: MidiMoved::new(ids.len()),
            ids,
            values,
            known,
            events: Vec::with_capacity(EVENT_CAP),
            event_order: vec![(0, 0); EVENT_CAP],
            held: [[false; 128]; 16],
            has_input,
            takes_midi,
            channels: 2,
            tail: 0,
        }
    }

    pub(crate) fn factory_presets(&self) -> Vec<(i32, String)> {
        self.inst.factory_presets()
    }

    /// The name of the unit's own preset `number`, and the unit's state with it; `None` when it has none or refuses it.
    pub(crate) fn factory_preset_state(&self, number: i32) -> Option<(String, Vec<u8>)> {
        let _activity = note(crate::FORMAT, self.info.name, Action::RestoreState);
        let name = self.inst.use_factory_preset(number)?;
        Some((name, self.inst.state_link().save_state()?))
    }

    /// The editor's size in points without showing it (makes the view in a hidden window and
    /// tears it down, or reads the open one). Main thread only.
    pub fn editor_size(&self) -> Result<(u32, u32), String> {
        let link = self.inst.state_link();
        if !link.has_view() {
            return Err("this plug-in has no editor".into());
        }
        link.probe()
    }

    /// The unit's link once its view can be shown: the unit has a view, and the edits made in it
    /// are heard. Every way of opening the view goes through here, because without a listener
    /// those edits would never reach the session; the plugin window then keeps its generic
    /// sliders, which do.
    fn heard_link(&self) -> Result<Arc<StateLink>, String> {
        let link = self.inst.state_link();
        if !link.has_view() {
            return Err("this plug-in has no editor".into());
        }
        if !link.listen(&self.ids) {
            return Err("no parameter listener".into());
        }
        Ok(link)
    }

    /// Re-reads every parameter value from the unit (after a state load). One it doesn't report
    /// now is no longer known: `prepare` would send the one from before the load over the state.
    fn refresh_values(&mut self) {
        for (((slot, k), p), &id) in self.values.iter_mut().zip(self.known.iter_mut()).zip(self.info.params).zip(&self.ids) {
            let read = self.inst.get_param(id);
            if let Some(v) = read {
                *slot = p.clamp(v);
            }
            *k = read.is_some();
        }
        self.host_set.fill(false);
        self.midi_moved.state_loaded();
    }

    /// What `prepare` sends again, so a re-initialized unit matches the session: every value the
    /// host set (see `host_set`).
    fn host_values(&self) -> impl Iterator<Item = (u32, f32)> + '_ {
        self.ids.iter().zip(&self.values).zip(&self.host_set).filter(|&(_, &set)| set).map(|((&id, &v), _)| (id, v))
    }

    /// Appends in arrival order; drops the event when the queue is full (never
    /// allocates on the audio thread).
    fn push_event(&mut self, e: MidiEvent) -> bool {
        let release = e.status & 0xF0 == 0x80;
        let room = if release { self.events.capacity() } else { self.events.capacity().saturating_sub(16 * 128) };
        if !self.takes_midi || self.events.len() >= room {
            return false;
        }
        self.events.push(e);
        true
    }
}

impl Plugin for AuPlugin {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let _activity = note(crate::FORMAT, self.info.name, Action::SetUp);
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        self.channels = channels.clamp(1, MAX_CHANNELS);
        let had: Vec<Option<f32>> = self.ids.iter().map(|&id| self.inst.get_param(id)).collect();
        if let Err(e) = self.inst.configure(sr, max_block, self.channels) {
            log::warn!("{}: {e}", self.info.id);
        }
        // A unit may only report its values once initialized: read the ones it could not report
        // at creation.
        for (((slot, k), p), &id) in self.values.iter_mut().zip(self.known.iter_mut()).zip(self.info.params).zip(&self.ids) {
            if !*k && let Some(v) = self.inst.get_param(id) {
                *slot = p.clamp(v);
                *k = true;
            }
        }
        // A unit may lose a value of its state while it is initialized: AUPitch turns its Full
        // Frequency switch on again. Its own readings are compared, so one that shows another value
        // than it plays is left alone.
        for (&id, had) in self.ids.iter().zip(had) {
            if let Some(v) = had.filter(|_| self.inst.get_param(id) != had) {
                self.inst.set_param(id, v);
            }
        }
        for (id, v) in self.host_values() {
            self.inst.set_param(id, v);
        }
        // Asked after that: the values may set the latency and the tail.
        self.inst.refresh_latency();
        self.tail = if self.inst.is_ready() { self.inst.tail() } else { 0 };
    }

    fn is_ready(&self) -> bool {
        self.inst.is_ready()
    }

    fn set_offline(&mut self, offline: bool) {
        // Units without the setting render the same way either way.
        self.inst.set_offline(offline);
    }

    fn reset(&mut self) {
        self.events.clear();
        self.held = [[false; 128]; 16];
        self.inst.reset();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return false };
        let (Some(pi), Some(&aid)) = (self.info.params.get(i), self.ids.get(i)) else { return false };
        let v = pi.clamp(value);
        if !self.inst.set_param(aid, v) {
            return false;
        }
        if let Some(slot) = self.values.get_mut(i) {
            *slot = v;
        }
        if let Some(k) = self.known.get_mut(i) {
            *k = true;
        }
        if let Some(h) = self.host_set.get_mut(i) {
            *h = true;
        }
        self.midi_moved.host_set(i);
        true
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
        self.inst.value_text(*self.ids.get(i)?, self.info.params.get(i)?.clamp(value))
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let value = self.inst.value_from_text(*self.ids.get(i)?, text)?;
        Some(self.info.params.get(i)?.clamp(value))
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        if frames == 0 || ch == 0 {
            return;
        }
        if !self.inst.is_ready() {
            // Effects pass through; instruments are silent.
            if !self.has_input {
                for c in io.iter_mut().take(ch) {
                    c.iter_mut().take(frames).for_each(|s| *s = 0.0);
                }
            }
            self.events.clear();
            return;
        }
        let max = self.inst.max_frames();
        let au_ch = self.inst.channels();
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        soundcraft_dsp::sort_timed_events(&mut self.events, &mut self.event_order, |event| event.time);
        for e in &mut self.events {
            e.time = e.time.min(last);
        }
        let mut start = 0usize;
        while start < frames {
            let n = (frames - start).min(max);
            if self.has_input {
                for c in 0..au_ch {
                    let src = io.get(c.min(ch - 1)).and_then(|s| s.get(start..start + n));
                    if let (Some(src), Some(dst)) = (src, self.inst.input_mut(c).and_then(|d| d.get_mut(..n))) {
                        dst.copy_from_slice(src);
                    }
                }
            }
            let end = start + n;
            let k = self.events.iter().position(|e| e.time as usize >= end).unwrap_or(self.events.len());
            for e in self.events.iter().take(k) {
                let offset = u32::try_from((e.time as usize).saturating_sub(start)).unwrap_or(0);
                self.inst.midi(e.status, e.data1, e.data2, offset);
            }
            self.events.drain(..k);
            match self.inst.render(n) {
                Ok(()) => {
                    for (c, dst) in io.iter_mut().take(ch).enumerate() {
                        let Some(dst) = dst.get_mut(start..end) else { continue };
                        if ch == 1 && au_ch >= 2 {
                            if let (Some(l), Some(r)) = (self.inst.output(0, n), self.inst.output(1, n)) {
                                for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                                    *d = 0.5 * (a + b);
                                }
                            }
                        } else if let Some(src) = self.inst.output(c.min(au_ch.saturating_sub(1)), n) {
                            for (d, &s) in dst.iter_mut().zip(src) {
                                *d = s;
                            }
                        }
                    }
                }
                Err(e) => {
                    log::debug!("{}: render failed ({e})", self.info.id);
                    if !self.has_input {
                        for c in io.iter_mut().take(ch) {
                            if let Some(d) = c.get_mut(start..end) {
                                d.iter_mut().for_each(|s| *s = 0.0);
                            }
                        }
                    }
                }
            }
            start = end;
        }
    }

    fn latency(&self) -> usize {
        self.inst.latency()
    }

    fn idle(&mut self) {
        // Ask rather than wait for the unit to say so: AUPeakLimiter never does, and others do on
        // the thread that changed the setting, which may be the audio thread.
        self.inst.refresh_latency();
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.inst.set_transport(transport);
    }

    fn tail_samples(&self) -> usize {
        self.tail
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.note_on_channel(offset, 0, note, velocity);
    }

    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        if channel >= 16 || note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        // Velocity 0 would be a note-off.
        if self.push_event(MidiEvent { time, status: 0x90 | channel, data1: note, data2: velocity.clamp(1, 127) })
            && let Some(h) = self.held.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(note)))
        {
            *h = true;
        }
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.note_off_channel(offset, 0, note);
    }

    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        if channel >= 16 || note > 127 {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        if self.push_event(MidiEvent { time, status: 0x80 | channel, data1: note, data2: 0 })
            && let Some(h) = self.held.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(note)))
        {
            *h = false;
        }
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let [status, data1, data2] = msg;
        if status & 0xF0 >= 0xA0 && status & 0xF0 < 0xF0 {
            let time = u32::try_from(offset).unwrap_or(u32::MAX);
            if self.push_event(MidiEvent { time, status, data1: data1 & 0x7F, data2: data2 & 0x7F }) {
                self.midi_moved.message(msg);
            }
        }
    }

    fn all_notes_off(&mut self) {
        for channel in 0..16u8 {
            for k in 0..128u8 {
                if self.held.get(usize::from(channel)).and_then(|keys| keys.get(usize::from(k))).copied().unwrap_or(false) {
                    self.note_off_channel(0, channel, k);
                }
            }
            self.push_event(MidiEvent { time: 0, status: 0xB0 | channel, data1: 123, data2: 0 });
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
        self.heard_link()?.open(self.info.name)
    }

    fn close_editor(&mut self) {
        let _activity = note(crate::FORMAT, self.info.name, Action::CloseWindow);
        self.inst.state_link().close();
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        // A unit with a view, heard through a listener, gets a handle that opens it. Any other
        // unit gets a parameter-only handle: it reads and parses parameter text on the UI thread
        // while this instance renders, but has no window (the plugin window keeps its generic
        // sliders).
        let windowed = match self.heard_link() {
            Ok(_) => true,
            Err(why) => {
                if self.inst.state_link().has_view() {
                    log::warn!("{}: {why}; the unit's own view is not offered", self.info.id);
                }
                false
            }
        };
        Some(Box::new(AuEditor { link: self.inst.state_link(), info: self.info, ids: self.ids.clone(), windowed }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn soundcraft_dsp::PluginStateReader>> {
        let link = self.inst.state_link();
        let name = self.info.name;
        Some(Box::new(move || {
            let _activity = note(crate::FORMAT, name, Action::SaveState);
            link.save_state()
        }))
    }
}

/// An Audio Unit's editor (its Cocoa view in a host window), driven from the main thread, and
/// its parameter text, current values and latency, usable on the UI thread while the instance
/// renders.
struct AuEditor {
    link: Arc<StateLink>,
    info: &'static PluginInfo,
    /// Audio Unit id of each `info.params` entry (same order).
    ids: Vec<u32>,
    /// The unit has a view and its edits are heard; without it the handle opens no window.
    windowed: bool,
}

impl PluginEditor for AuEditor {
    fn open(&mut self) -> Result<(), String> {
        if !self.windowed {
            return Err("this plug-in has no editor".into());
        }
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        self.link.open(self.info.name)
    }

    fn close(&mut self) {
        let _activity = note(crate::FORMAT, self.info.name, Action::CloseWindow);
        self.link.close();
    }

    fn is_open(&self) -> bool {
        self.link.is_open()
    }

    fn set_aside(&mut self, aside: bool) {
        self.link.set_aside(aside);
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        // The user closed the window: its teardown happens in this call.
        let closing = self.link.close_pending().then(|| note(crate::FORMAT, self.info.name, Action::CloseWindow));
        self.link.idle();
        drop(closing);
        // As in `AuPlugin::idle`: the playing instance takes a new latency from here.
        self.link.refresh_latency();
        let mut out = Vec::new();
        for (aid, v) in self.link.take_edits() {
            let Some(i) = self.ids.iter().position(|&x| x == aid) else { continue };
            if let Some(p) = self.info.params.get(i) {
                out.push((p.id.to_string(), p.clamp(v)));
            }
        }
        out
    }

    fn set_param(&mut self, id: &str, value: f32) {
        if !self.windowed {
            return;
        }
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return };
        if let (Some(p), Some(&aid)) = (self.info.params.get(i), self.ids.get(i)) {
            self.link.set_param(aid, p.clamp(value));
        }
    }

    /// A value set through the link is the unit's, and its view hears of it. For a unit without a view `set_param` sets
    /// nothing.
    fn shows_host_values(&self) -> bool {
        self.windowed
    }

    fn has_window(&self) -> bool {
        self.windowed
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        self.link.value_text(*self.ids.get(i)?, self.info.params.get(i)?.clamp(value))
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let value = self.link.value_from_text(*self.ids.get(i)?, text)?;
        Some(self.info.params.get(i)?.clamp(value))
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let value = self.link.param_value(*self.ids.get(i)?)?;
        Some(self.info.params.get(i)?.clamp(value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_dsp::{Category, ParamInfo, Taper, Unit};

    /// `prepare` sends the values the session set, and none the unit has of its own: not one it
    /// reports, nor the reported default of one it can't, nor one from a state it loaded.
    #[test]
    fn prepare_sends_only_the_values_the_session_set() {
        let four = |c: &[u8; 4]| u32::from_be_bytes(*c);
        let Ok(inst) = Instance::new(four(b"aufx"), four(b"lpas"), four(b"appl"), true) else {
            eprintln!("AULowpass not installed; skipping");
            return;
        };
        // AULowpass has parameters 0 (cutoff) and 1 (resonance), and none with the other id.
        const fn param(id: &'static str) -> ParamInfo {
            ParamInfo {
                id,
                name: "P",
                min: 0.0,
                max: 20_000.0,
                default: 500.0,
                unit: Unit::Hz,
                taper: Taper::Linear,
                choices: &[],
                automatable: true,
            }
        }
        static PARAMS: [ParamInfo; 2] = [param("0"), param("4242")];
        static INFO: PluginInfo = PluginInfo {
            id: "au:test",
            name: "Test",
            short_name: "Test",
            category: Category::Eq,
            params: &PARAMS,
            is_instrument: false,
            audiosuite: false,
        };
        let mut p = AuPlugin::new(inst, &INFO, true, false);
        p.prepare(48_000.0, 512, 2);
        let sent = |p: &AuPlugin| p.host_values().map(|(id, _)| id).collect::<Vec<_>>();
        assert!(sent(&p).is_empty(), "{:?}", sent(&p));
        assert!(!p.set_param("4242", 700.0));
        assert!(sent(&p).is_empty(), "the unit doesn't take it");
        assert!(p.set_param("0", 700.0));
        assert_eq!(sent(&p), [0], "a value the session set is sent again");
        let state = p.save_state().unwrap();
        assert!(p.load_state(&state));
        assert!(sent(&p).is_empty(), "a loaded state replaces what was set before");
    }
}
