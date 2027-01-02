use super::activation::{Setup, Turn};
use super::bundle::Bundle;
use super::events::{
    Event, HostSet, RawEvent, ReadCursor, Report, ReportSink, hand_over, in_events_get, in_events_size, istream_read, out_events_try_push,
    transport_event,
};
use super::gui::GuiLink;
use super::host::HostState;
use super::{
    Arc, CLAP_AUDIO_PORT_IS_MAIN, CLAP_PROCESS_ERROR, CStr, CString, ClapError, MAX_PARAMS, MAX_PORT_CHANNELS, MAX_PORTS, Mutex, Ordering,
    PoisonError, Transport, c_char, c_void, clap_audio_buffer, clap_audio_port_info, clap_host, clap_input_events, clap_istream, clap_note_port_info,
    clap_output_events, clap_param_info, clap_plugin, clap_plugin_audio_ports, clap_plugin_latency, clap_plugin_note_ports, clap_plugin_params,
    clap_plugin_state, clap_process, read_name,
};
use super::{CLAP_RENDER_OFFLINE, CLAP_RENDER_REALTIME, clap_plugin_render};
use clap_sys::id::CLAP_INVALID_ID;
use soundcraft_dsp::SysExQueue;
use std::mem::ManuallyDrop;
use std::sync::TryLockError;

// ---- audio buffers -------------------------------------------------------------------------

/// Planar f32 buffers for every audio port in one direction, with the pointer tables CLAP needs.
/// Allocated in `new`; `process` only rewrites pointers in place (no allocation).
pub(crate) struct PortBuffers {
    data: Vec<Vec<Vec<f32>>>,
    ptrs: Vec<Vec<*mut f32>>,
    bufs: Vec<clap_audio_buffer>,
    frames: usize,
}

// SAFETY: the raw pointers only ever point into `data`, which this struct owns; moving the struct
// to another thread moves that ownership with it.
unsafe impl Send for PortBuffers {}

impl PortBuffers {
    /// One buffer set per port, `channels[p]` channels each (capped), `frames` long.
    pub fn new(channels: &[u32], frames: usize) -> PortBuffers {
        let data: Vec<Vec<Vec<f32>>> =
            channels.iter().take(MAX_PORTS as usize).map(|&c| (0..c.min(MAX_PORT_CHANNELS)).map(|_| vec![0.0; frames]).collect()).collect();
        let ptrs = data.iter().map(|p| vec![std::ptr::null_mut(); p.len()]).collect();
        let bufs = data
            .iter()
            .map(|_| clap_audio_buffer { data32: std::ptr::null_mut(), data64: std::ptr::null_mut(), channel_count: 0, latency: 0, constant_mask: 0 })
            .collect();
        PortBuffers { data, ptrs, bufs, frames }
    }

    pub fn channels(&self, port: usize) -> usize {
        self.data.get(port).map_or(0, Vec::len)
    }

    pub fn channel(&self, port: usize, ch: usize) -> Option<&[f32]> {
        self.data.get(port).and_then(|p| p.get(ch)).map(Vec::as_slice)
    }

    pub fn channel_mut(&mut self, port: usize, ch: usize) -> Option<&mut [f32]> {
        self.data.get_mut(port).and_then(|p| p.get_mut(ch)).map(Vec::as_mut_slice)
    }

    /// Points the CLAP tables at the current data (no allocation).
    fn refresh(&mut self) {
        for ((d, p), b) in self.data.iter_mut().zip(self.ptrs.iter_mut()).zip(self.bufs.iter_mut()) {
            for (dc, pc) in d.iter_mut().zip(p.iter_mut()) {
                *pc = dc.as_mut_ptr();
            }
            b.data32 = p.as_mut_ptr();
            b.data64 = std::ptr::null_mut();
            b.channel_count = u32::try_from(p.len()).unwrap_or(0);
            b.constant_mask = 0;
        }
    }
}

// ---- instances -----------------------------------------------------------------------------

/// See [`Instance::audio_ports`].
///
/// # Safety
/// `plugin` is live and `ports` is its `clap.audio-ports` extension, or null.
pub(super) unsafe fn audio_ports(
    plugin: *const clap_plugin,
    ports: *const clap_plugin_audio_ports,
    is_input: bool,
) -> Result<Vec<PortInfo>, ClapError> {
    // SAFETY: null or the plugin's static vtable (contract).
    let Some(p) = (unsafe { ports.as_ref() }) else { return Ok(Vec::new()) };
    let (Some(count), Some(get)) = (p.count, p.get) else { return Ok(Vec::new()) };
    let dir = if is_input { "input" } else { "output" };
    // SAFETY: vtable call with its instance.
    let n = unsafe { count(plugin, is_input) };
    if n > MAX_PORTS {
        return Err(ClapError::Process(format!("{n} audio {dir} ports (at most {MAX_PORTS} supported)")));
    }
    let mut out = Vec::new();
    for i in 0..n {
        // SAFETY: plain data; all-zero (null port_type pointer) is valid.
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        // SAFETY: index below the count; `info` is writable.
        if unsafe { get(plugin, i, is_input, &mut info) } {
            if info.channel_count > MAX_PORT_CHANNELS {
                return Err(ClapError::Process(format!(
                    "audio {dir} port {i} has {} channels (at most {MAX_PORT_CHANNELS} supported)",
                    info.channel_count
                )));
            }
            out.push(PortInfo { channels: info.channel_count, main: info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0 });
        } else {
            // Keep port indices aligned: an unreadable port still needs a (silent) buffer slot.
            out.push(PortInfo { channels: 0, main: false });
        }
    }
    Ok(out)
}

/// The latency the plugin reports now (0 without `clap.latency`).
///
/// # Safety
/// `plugin` is live and `latency` is its `clap.latency` extension, or null.
pub(super) unsafe fn plugin_latency(plugin: *const clap_plugin, latency: *const clap_plugin_latency) -> u32 {
    // SAFETY: null or the plugin's static vtable (contract).
    match unsafe { latency.as_ref() }.and_then(|l| l.get) {
        // SAFETY: live instance (contract).
        Some(f) => unsafe { f(plugin) },
        None => 0,
    }
}

/// What one audio port looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PortInfo {
    pub channels: u32,
    pub main: bool,
}

/// One parameter as reported by `clap_plugin_params.get_info`.
#[derive(Debug, Clone)]
pub(crate) struct RawParam {
    pub id: u32,
    pub name: String,
    pub module: String,
    pub flags: u32,
    pub min: f64,
    pub max: f64,
    pub default: f64,
}

/// Note dialects of the plugin's first input note port.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NotePort {
    pub supported: u32,
    pub preferred: u32,
}

/// Moves the reports into the UI's queue (see [`hand_over`]). Never blocks or grows. A full queue
/// drops the values that do not fit; while the UI is reading the queue, the reports stay in
/// `reported`, for the next call.
pub(super) fn publish_edits(reported: &mut Vec<Report>, queue: &Mutex<Vec<Report>>) {
    if reported.is_empty() {
        return;
    }
    let mut edits = match queue.try_lock() {
        Ok(edits) => edits,
        // As the reader does: a panic elsewhere does not end the editor's edits.
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    hand_over(reported, &mut edits);
}

/// A live plugin instance plus the host struct it was created with.
pub(crate) struct Instance {
    pub(super) plugin: *const clap_plugin,
    pub(super) params: *const clap_plugin_params,
    pub(super) ports: *const clap_plugin_audio_ports,
    pub(super) latency: *const clap_plugin_latency,
    pub(super) notes: *const clap_plugin_note_ports,
    pub(super) state_ext: *const clap_plugin_state,
    pub(super) render: *const clap_plugin_render,
    pub(super) gui: Arc<GuiLink>,
    pub(super) raw: Vec<RawEvent>,
    /// Parameter values and gestures the plugin reported through output events (`process`,
    /// `params.flush`) that are not yet in the UI queue.
    pub(super) out_params: Vec<Report>,
    /// What the host set each parameter to, for the gestures among them.
    pub(crate) host_set: Arc<HostSet>,
    pub(super) max_frames: usize,
    pub(super) created: bool,
    // Field order matters for drop: the plugin is destroyed in `Drop::drop` first; then the host
    // struct and its state, then the bundle (which keeps the code mapped) go.
    pub(super) _host: Box<clap_host>,
    pub(super) state: Arc<HostState>,
    pub(super) _bundle: Arc<Bundle>,
}

// SAFETY: an `Instance` is used through `&mut self` only, so its own calls into the plugin are
// always serialised; the main thread's calls through the `GuiLink` that would clash with processing
// take a `Turn`. CLAP lets audio-thread functions run on any one thread at a time; SoundCraft creates
// instances on the engine/UI thread and then moves them into the mix engine (documented
// limitation: some main-thread calls such as `activate` may then happen on the audio thread).
unsafe impl Send for Instance {}

impl Instance {
    fn vt(&self) -> clap_plugin {
        // SAFETY: `plugin` is non-null (checked at creation) and alive until `Drop`.
        unsafe { *self.plugin }
    }

    pub(super) fn extension<T>(&self, id: &CStr) -> *const T {
        match self.vt().get_extension {
            // SAFETY: valid instance; `id` is a static NUL-terminated string.
            Some(f) => unsafe { f(self.plugin, id.as_ptr()) }.cast::<T>(),
            None => std::ptr::null(),
        }
    }

    pub fn state(&self) -> &HostState {
        &self.state
    }

    /// The editor link shared with editor handles (`None` when the plugin has no `clap.gui`).
    pub fn gui(&self) -> Option<Arc<GuiLink>> {
        self.gui.available().then(|| Arc::clone(&self.gui))
    }

    /// The link itself, whatever the plugin has to offer over it.
    pub fn link(&self) -> Arc<GuiLink> {
        Arc::clone(&self.gui)
    }

    /// The same link, for state handles (`None` when the plugin has no `clap.state`).
    pub fn state_link(&self) -> Option<Arc<GuiLink>> {
        (!self.state_ext.is_null()).then(|| Arc::clone(&self.gui))
    }

    /// `clap_plugin_state.load` from memory. `false` without the extension or when refused.
    pub fn load_state(&self, data: &[u8]) -> bool {
        // SAFETY: the extension pointer, when non-null, points to a static vtable in the plugin.
        let Some(load) = (unsafe { self.state_ext.as_ref() }).and_then(|s| s.load) else { return false };
        let mut cursor = ReadCursor { data, pos: 0 };
        let stream = clap_istream { ctx: (&mut cursor as *mut ReadCursor<'_>).cast::<c_void>(), read: Some(istream_read) };
        // SAFETY: valid instance; the stream and its cursor live on this frame for the call.
        unsafe { load(self.plugin, &stream) }
    }

    /// `clap_plugin_render.set`: offline (no realtime pressure) or realtime. `false` without the
    /// extension or when the plugin can't switch.
    pub fn set_render_mode(&self, offline: bool) -> bool {
        // SAFETY: the extension pointer, when non-null, points to a static vtable in the plugin.
        let Some(set) = (unsafe { self.render.as_ref() }).and_then(|r| r.set) else { return false };
        let mode = if offline { CLAP_RENDER_OFFLINE } else { CLAP_RENDER_REALTIME };
        // SAFETY: valid instance, called from the thread that owns it.
        unsafe { set(self.plugin, mode) }
    }

    /// Runs `on_main_thread` if the plugin asked for a callback.
    pub fn service_callback(&mut self) {
        if self.state.callback.swap(false, Ordering::Relaxed)
            && let Some(f) = self.vt().on_main_thread
        {
            // SAFETY: valid instance; the plugin asked for this call via `request_callback`.
            unsafe { f(self.plugin) };
        }
    }

    pub fn params(&self) -> Vec<RawParam> {
        // SAFETY: the extension pointer, when non-null, points to a static vtable in the plugin.
        let Some(p) = (unsafe { self.params.as_ref() }) else { return Vec::new() };
        let (Some(count), Some(get_info)) = (p.count, p.get_info) else { return Vec::new() };
        // SAFETY: vtable call with the instance it belongs to.
        let n = unsafe { count(self.plugin) }.min(MAX_PARAMS);
        let mut out = Vec::new();
        for i in 0..n {
            // SAFETY: `clap_param_info` is plain data (integers, floats, char arrays, a nullable
            // pointer); all-zero is a valid value.
            let mut info: clap_param_info = unsafe { std::mem::zeroed() };
            // SAFETY: index below the count; `info` is a valid, writable struct.
            if !unsafe { get_info(self.plugin, i, &mut info) } {
                continue;
            }
            if info.id == CLAP_INVALID_ID {
                // Kept in the list like any other, so nothing else about the plugin changes.
                log::warn!("clap: parameter {i} ({:?}) reports CLAP_INVALID_ID as its id", read_name(&info.name));
            }
            let (min, max) = (info.min_value, info.max_value);
            if !(min.is_finite() && max.is_finite()) || max < min {
                continue;
            }
            let default = if info.default_value.is_finite() { info.default_value.clamp(min, max) } else { min };
            out.push(RawParam { id: info.id, name: read_name(&info.name), module: read_name(&info.module), flags: info.flags, min, max, default });
        }
        out
    }

    pub fn param_value(&self, id: u32) -> Option<f64> {
        // SAFETY: see `params`.
        let p = unsafe { self.params.as_ref() }?;
        let get = p.get_value?;
        let mut v = 0.0f64;
        // SAFETY: valid instance; `v` is writable.
        (unsafe { get(self.plugin, id, &mut v) } && v.is_finite()).then_some(v)
    }

    pub fn value_text(&self, id: u32, value: f64) -> Option<String> {
        // `value_to_text` is [main-thread].
        if !super::gui::on_main_thread() {
            return None;
        }
        // SAFETY: see `params`.
        let p = unsafe { self.params.as_ref() }?;
        let f = p.value_to_text?;
        let mut buf = [0 as c_char; 128];
        // SAFETY: valid instance on the main thread; we pass the buffer's true capacity.
        let ok = unsafe { f(self.plugin, id, value, buf.as_mut_ptr(), buf.len() as u32) };
        ok.then(|| read_name(&buf)).filter(|s| !s.is_empty())
    }

    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f64> {
        // `text_to_value` is [main-thread].
        if !super::gui::on_main_thread() || text.chars().nth(256).is_some() {
            return None;
        }
        // SAFETY: see `params`.
        let p = unsafe { self.params.as_ref() }?;
        let f = p.text_to_value?;
        let text = CString::new(text).ok()?;
        let mut value = 0.0;
        // SAFETY: valid instance on the main thread; `text` is NUL-terminated and `value` is writable.
        let ok = unsafe { f(self.plugin, id, text.as_ptr(), &mut value) };
        (ok && value.is_finite()).then_some(value)
    }

    /// The plugin's audio ports in one direction. A layout beyond `MAX_PORTS` ports or
    /// `MAX_PORT_CHANNELS` channels per port is an error: we never hand a plugin fewer ports or
    /// channels than it advertised.
    pub fn audio_ports(&self, is_input: bool) -> Result<Vec<PortInfo>, ClapError> {
        // SAFETY: valid instance and its own extension.
        unsafe { audio_ports(self.plugin, self.ports, is_input) }
    }

    /// The plugin's name for audio output port `index` ("Out 2", "Kick"…), when it gives one.
    pub fn output_name(&self, index: usize) -> Option<String> {
        // SAFETY: null or the plugin's static vtable.
        let get = unsafe { self.ports.as_ref() }?.get?;
        // SAFETY: plain data; all-zero (null port_type pointer) is valid.
        let mut info: clap_audio_port_info = unsafe { std::mem::zeroed() };
        // SAFETY: vtable call with its instance; it refuses an index it doesn't have; `info` is writable.
        let ok = unsafe { get(self.plugin, u32::try_from(index).ok()?, false, &mut info) };
        ok.then(|| read_name(&info.name)).filter(|n| !n.is_empty())
    }

    /// Whether the main ports are mono in and stereo out.
    pub fn mono_to_stereo(&self) -> bool {
        let main = |is_input| {
            let ports = self.audio_ports(is_input).ok()?;
            // The ports that processing uses (`pick_main`): one without channels is never the main one.
            let mut used = ports.iter().filter(|p| p.channels > 0);
            used.clone().find(|p| p.main).or_else(|| used.next()).map(|p| p.channels)
        };
        main(true) == Some(1) && main(false) == Some(2)
    }

    pub fn note_port(&self) -> Option<NotePort> {
        // SAFETY: see `params`.
        let p = unsafe { self.notes.as_ref() }?;
        let (count, get) = (p.count?, p.get?);
        // SAFETY: vtable call with its instance.
        if unsafe { count(self.plugin, true) } == 0 {
            return None;
        }
        // SAFETY: plain data; all-zero is valid.
        let mut info: clap_note_port_info = unsafe { std::mem::zeroed() };
        // SAFETY: index 0 is below the non-zero count; `info` is writable.
        unsafe { get(self.plugin, 0, true, &mut info) }.then_some(NotePort { supported: info.supported_dialects, preferred: info.preferred_dialect })
    }

    /// The latency the plugin was last activated with, or announced since. Any thread.
    pub fn latency(&self) -> u32 {
        self.state.activation.latency.load(Ordering::Relaxed)
    }

    /// Asks the plugin for its latency (main thread, or the owner outside playback).
    pub fn refresh_latency(&self) {
        // SAFETY: valid instance and its own extension.
        let samples = unsafe { plugin_latency(self.plugin, self.latency) };
        self.state.activation.latency.store(samples, Ordering::Relaxed);
    }

    /// The plugin will not run (it has no layout to run with): it delays nothing.
    pub fn clear_latency(&self) {
        self.state.activation.latency.store(0, Ordering::Relaxed);
    }

    pub fn is_active(&self) -> bool {
        self.state.activation.active.load(Ordering::Relaxed)
    }

    /// The plugin stays inactive until something activates it: this is not just a restart under way.
    pub fn is_off(&self) -> bool {
        self.state.activation.off.load(Ordering::Relaxed)
    }

    /// The turn a block of processing needs; `None` while the main thread restarts the plugin.
    /// Never blocks.
    pub fn turn(&self) -> Option<Turn> {
        Turn::take(&self.state)
    }

    /// Activates the plugin for the ports it has now, given as `ports` (inputs, outputs).
    pub fn activate(&mut self, sample_rate: f64, max_frames: u32, ports: (Vec<PortInfo>, Vec<PortInfo>)) -> Result<(), ClapError> {
        self.deactivate();
        let turn = Turn::wait(&self.state);
        // SAFETY: valid instance, inactive: without a setup nobody else activates it.
        unsafe { turn.activate(self.plugin, sample_rate, max_frames)? };
        self.max_frames = max_frames as usize;
        self.state.activation.note_setup(Some(Setup { sample_rate, max_frames, inputs: ports.0, outputs: ports.1 }));
        Ok(())
    }

    pub fn deactivate(&mut self) {
        let turn = Turn::wait(&self.state);
        self.state.activation.note_setup(None);
        self.state.activation.off.store(true, Ordering::Relaxed);
        // SAFETY: valid instance.
        unsafe { turn.deactivate(self.plugin) };
    }

    /// Calls the plugin's `clap_plugin.reset` (clears its audio state). Does nothing for a
    /// plugin without `reset`. While the plugin is being restarted it waits for the next block.
    pub fn reset(&mut self) {
        let turn = self.turn();
        self.state.activation.reset_wanted.store(turn.is_none(), Ordering::Relaxed);
        if turn.is_some() {
            self.reset_now();
        }
    }

    /// During a turn of this thread's.
    fn reset_now(&mut self) {
        if self.is_active()
            && let Some(f) = self.vt().reset
        {
            // SAFETY: valid, active instance.
            unsafe { f(self.plugin) };
        }
    }

    /// Hands the parameter changes the plugin reported to the UI queue (see [`publish_edits`]).
    pub fn publish_out_params(&mut self) {
        publish_edits(&mut self.out_params, &self.state.edits);
    }

    /// Forgets a pending `request_flush`: the `process` call that follows applies the plugin's
    /// changes itself.
    pub fn clear_flush_request(&self) {
        // A swap that acquires, so that `process` sees the edit whose request it clears.
        self.state.flush.swap(false, Ordering::AcqRel);
    }

    /// True once per `request_flush`: consumes the flag, so a request made while the flush runs
    /// arms the next one.
    pub fn take_flush_request(&self) -> bool {
        self.state.flush.swap(false, Ordering::AcqRel)
    }

    /// Takes a plugin that is still in the started-processing state out of it (`stop_processing`).
    /// The next `process` starts it again.
    fn stop_processing(&mut self, _turn: &Turn) {
        if self.state.activation.processing.swap(false, Ordering::Relaxed)
            && let Some(f) = self.vt().stop_processing
        {
            // SAFETY: valid, active instance in the processing state; the turn makes this thread the
            // only one calling the plugin's processing functions.
            unsafe { f(self.plugin) };
        }
    }

    /// `clap_plugin_params.flush` with no input events: lets a plugin that is not being processed
    /// apply its pending (editor) parameter changes and report them as output events, which go to
    /// the UI like `process` ones. Audio thread; no audio is touched. `params.flush` is meant for
    /// an active plugin that is not processing (while processing, `process` applies the changes),
    /// so a plugin that is no longer processed (a stop, a bypass) but is still in the
    /// started-processing state is moved out of it first; the next `process` starts it again.
    /// Does nothing on an inactive instance or without `clap.params.flush`.
    pub fn flush(&mut self, turn: &Turn) {
        if !self.is_active() {
            return;
        }
        // SAFETY: the extension pointer, when non-null, points to a static vtable in the plugin.
        let Some(flush) = (unsafe { self.params.as_ref() }).and_then(|p| p.flush) else { return };
        self.stop_processing(turn);
        self.raw.clear();
        // Not clearing `out_params`: what it still holds could not be published yet.
        self.publish_out_params();
        let in_events = clap_input_events {
            ctx: (&self.raw as *const Vec<RawEvent>).cast_mut().cast::<c_void>(),
            size: Some(in_events_size),
            get: Some(in_events_get),
        };
        let mut sink = ReportSink { queue: &mut self.out_params, host_set: &self.host_set, opening: &self.state.opening };
        let out_events = clap_output_events { ctx: (&mut sink as *mut ReportSink<'_>).cast::<c_void>(), try_push: Some(out_events_try_push) };
        // SAFETY: valid, active instance; `&mut self` rules out a concurrent `process`. The event
        // lists and their contexts live on this stack frame / in `self.raw` and `self.out_params`,
        // untouched until the call returns.
        unsafe { flush(self.plugin, &in_events, &out_events) };
        self.publish_out_params();
    }

    /// Reserve the same bounded input-event capacity as the offline host queue before prepare.
    pub(crate) fn reserve_input_events(&mut self, capacity: usize) {
        self.raw.reserve_exact(capacity.saturating_sub(self.raw.len()));
    }

    /// Runs one `clap_process` call over `frames` frames. Events must be sorted by time; their
    /// times are made relative to `offset`. Returns the CLAP process status.
    pub fn process(&mut self, _turn: &Turn, input: ProcessInput<'_>) -> Result<i32, ClapError> {
        let ProcessInput { frames, steady_time, inputs, outputs, events, sysex, offset, transport } = input;
        // What an earlier call reported while the UI held the queue goes out first.
        self.publish_out_params();
        if !self.is_active() {
            return Err(ClapError::Process("not active".into()));
        }
        if frames == 0 || frames > self.max_frames || frames > inputs.frames || frames > outputs.frames {
            return Err(ClapError::Process("block larger than the activated size".into()));
        }
        if self.state.activation.reset_wanted.swap(false, Ordering::Relaxed) {
            self.reset_now();
        }
        if !self.state.activation.processing.load(Ordering::Relaxed) {
            let ok = match self.vt().start_processing {
                // SAFETY: valid, active instance.
                Some(f) => unsafe { f(self.plugin) },
                None => true,
            };
            if !ok {
                return Err(ClapError::Process("start_processing failed".into()));
            }
            self.state.activation.processing.store(true, Ordering::Relaxed);
        }
        let process = self.vt().process.ok_or_else(|| ClapError::Process("plugin has no process".into()))?;
        // This call applies whatever the plugin asked to flush (cleared only once it really runs,
        // so a rejected block does not lose the request).
        self.clear_flush_request();
        self.raw.clear();
        for e in events.iter().take(self.raw.capacity()) {
            self.raw.push(RawEvent::from_event(e, sysex, offset));
        }
        inputs.refresh();
        outputs.refresh();
        let in_events = clap_input_events {
            ctx: (&self.raw as *const Vec<RawEvent>).cast_mut().cast::<c_void>(),
            size: Some(in_events_size),
            get: Some(in_events_get),
        };
        let mut sink = ReportSink { queue: &mut self.out_params, host_set: &self.host_set, opening: &self.state.opening };
        let out_events = clap_output_events { ctx: (&mut sink as *mut ReportSink<'_>).cast::<c_void>(), try_push: Some(out_events_try_push) };
        let transport = transport.map(transport_event);
        let p = clap_process {
            steady_time,
            frames_count: u32::try_from(frames).unwrap_or(0),
            transport: transport.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
            audio_inputs: inputs.bufs.as_ptr(),
            audio_outputs: outputs.bufs.as_mut_ptr(),
            audio_inputs_count: u32::try_from(inputs.bufs.len()).unwrap_or(0),
            audio_outputs_count: u32::try_from(outputs.bufs.len()).unwrap_or(0),
            in_events: &in_events,
            out_events: &out_events,
        };
        // SAFETY: valid, processing instance. Every buffer pointer refers to `frames` (or more)
        // valid f32s owned by `inputs`/`outputs`, which are borrowed for the whole call; the event
        // lists and their contexts and the transport live on this stack frame / in `self.raw`, and the
        // SysEx bytes in `sysex`, borrowed for the whole call: untouched until the call returns.
        let status = unsafe { process(self.plugin, &p) };
        self.publish_out_params();
        // Counted once its reports can be read: one that waits for the next block leaves this one uncounted.
        if self.out_params.is_empty() {
            self.state.blocks.fetch_add(1, Ordering::Release);
        }
        if status == CLAP_PROCESS_ERROR { Err(ClapError::Process("plugin reported a processing error".into())) } else { Ok(status) }
    }
}

pub(crate) struct ProcessInput<'a> {
    pub frames: usize,
    pub steady_time: i64,
    pub inputs: &'a mut PortBuffers,
    pub outputs: &'a mut PortBuffers,
    pub events: &'a [Event],
    /// The bytes of the SysEx messages among `events`.
    pub sysex: &'a SysExQueue,
    pub offset: u32,
    pub transport: Option<&'a Transport>,
}

/// The plugin's [`Instance`]. Dropped on another thread, it waits for the main thread if it was made there or has its
/// GUI there: CLAP destroys a plugin there, and what the plugin still has waiting there needs it alive. Otherwise it
/// goes where it is dropped. An audio stream that ends late, say, lets go of its plugins on its own thread.
///
/// One dropped on the main thread from inside a call of its own (a plugin running a nested event loop in
/// `adjust_size`, say) waits in the same place until that call returned.
pub(crate) struct Hosted {
    inst: ManuallyDrop<Instance>,
    /// Made on the main thread.
    made_on_main: bool,
}

/// Let go of on another thread, or on the main thread from inside a call into the plugin, until the
/// main thread comes by with no such call going on ([`release_dropped`]).
static DROPPED: Mutex<Vec<Instance>> = Mutex::new(Vec::new());

fn dropped() -> std::sync::MutexGuard<'static, Vec<Instance>> {
    DROPPED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets go of the dropped plugins that had to wait. Main thread only (no-op elsewhere).
pub(crate) fn release_dropped() {
    if super::gui::on_main_thread() {
        // Not under the lock: a plugin may take its time.
        let gone = std::mem::take(&mut *dropped());
        // One whose own nested event loop got here goes the next time, once its call returned.
        let (busy, gone): (Vec<_>, Vec<_>) = gone.into_iter().partition(|inst| inst.gui.busy());
        dropped().extend(busy);
        drop(gone);
    }
}

impl Hosted {
    pub fn new(inst: Instance) -> Hosted {
        Hosted { inst: ManuallyDrop::new(inst), made_on_main: super::gui::on_main_thread() }
    }
}

impl std::ops::Deref for Hosted {
    type Target = Instance;
    fn deref(&self) -> &Instance {
        &self.inst
    }
}

impl std::ops::DerefMut for Hosted {
    fn deref_mut(&mut self) -> &mut Instance {
        &mut self.inst
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        // SAFETY: taken once, here, and `self.inst` is not used again.
        let inst = unsafe { ManuallyDrop::take(&mut self.inst) };
        // (else it goes here and now)
        let waits = if super::gui::on_main_thread() { inst.gui.leave_until_returned() } else { inst.gui.leave_for_main(self.made_on_main) };
        if waits {
            dropped().push(inst);
        }
        // (else it goes here and now)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        #[cfg(windows)]
        self._bundle.deliver_waiting_messages();
        // Editors first (CLAP: destroy the GUI before the plugin), and no handle may call in after.
        self.gui.kill();
        self.deactivate();
        // Stopping can make it post more; it is still whole here.
        #[cfg(windows)]
        self._bundle.deliver_waiting_messages();
        if self.created
            && let Some(f) = self.vt().destroy
        {
            // SAFETY: valid instance, deactivated above; destroyed exactly once.
            unsafe { f(self.plugin) };
        }
        self.created = false;
    }
}

// Not on macOS: a unit test never runs on the process's main thread there (see the tests in `gui.rs`);
// `tests/editor_main_thread.rs` does.
#[cfg(test)]
#[cfg(not(target_os = "macos"))]
mod tests {
    use super::super::clap_plugin_gui;
    use super::super::gui::Deferred;
    use super::super::sizer::{GuiSizer, SizeTarget};
    use super::*;
    use std::cell::RefCell;

    /// What the fake plugins saw, in order, with the thread each event happened on. The tests
    /// share it, so they run one at a time.
    static EVENTS: Mutex<Vec<(&'static str, String)>> = Mutex::new(Vec::new());
    static SERIAL: Mutex<()> = Mutex::new(());

    fn event(e: &'static str) {
        let thread = std::thread::current().name().unwrap_or_default().to_string();
        EVENTS.lock().unwrap_or_else(PoisonError::into_inner).push((e, thread));
    }

    fn events() -> Vec<&'static str> {
        EVENTS.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|e| e.0).collect()
    }

    thread_local! {
        /// The instance the plugin drops from inside one of its calls (from a "nested event loop").
        static DROP_INSIDE: RefCell<Option<Hosted>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn plugin_destroy(_p: *const clap_plugin) {
        event("plugin destroyed");
    }

    unsafe extern "C" fn gui_destroy(_p: *const clap_plugin) {
        event("gui destroyed");
    }

    /// A nested event loop in the plugin: its instance is dropped, and the app's frame comes by.
    fn nested_loop() {
        drop(DROP_INSIDE.with(|d| d.borrow_mut().take()));
        release_dropped();
    }

    unsafe extern "C" fn dropping_adjust(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        nested_loop();
        event("adjust_size returned");
        true
    }

    unsafe extern "C" fn dropping_gui_destroy(_p: *const clap_plugin) {
        nested_loop();
        event("gui destroyed");
    }

    unsafe extern "C" fn take_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        event("set_size");
        true
    }

    static GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: None,
        get_preferred_api: None,
        create: None,
        destroy: Some(gui_destroy),
        set_scale: None,
        get_size: None,
        can_resize: None,
        get_resize_hints: None,
        adjust_size: Some(dropping_adjust),
        set_size: Some(take_size),
        set_parent: None,
        set_transient: None,
        suggest_title: None,
        show: None,
        hide: None,
    };

    /// A real `Instance` of a fake plugin (leaked) with its GUI created, as `open` leaves it.
    fn instance(gui: &'static clap_plugin_gui, sizer: Option<Arc<GuiSizer>>) -> Hosted {
        let plugin: *const clap_plugin = Box::leak(Box::new(clap_plugin {
            desc: std::ptr::null(),
            plugin_data: std::ptr::null_mut(),
            init: None,
            destroy: Some(plugin_destroy),
            activate: None,
            deactivate: None,
            start_processing: None,
            stop_processing: None,
            reset: None,
            process: None,
            get_extension: None,
            on_main_thread: None,
        }));
        let host = Box::new(clap_host {
            clap_version: clap_sys::version::CLAP_VERSION,
            host_data: std::ptr::null_mut(),
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: None,
            request_restart: None,
            request_process: None,
            request_callback: None,
        });
        if let Some(s) = &sizer {
            s.set_target(Some(SizeTarget { plugin, adjust_size: gui.adjust_size, set_size: gui.set_size }), true);
        }
        let inst = Instance {
            plugin,
            params: std::ptr::null(),
            ports: std::ptr::null(),
            latency: std::ptr::null(),
            notes: std::ptr::null(),
            state_ext: std::ptr::null(),
            render: std::ptr::null(),
            gui: Arc::new(GuiLink::default()),
            raw: Vec::new(),
            out_params: Vec::new(),
            host_set: Arc::default(),
            max_frames: 0,
            created: true,
            _host: host,
            state: Arc::new(HostState::default()),
            _bundle: Bundle::stub(),
        };
        {
            let mut g = inst.gui.lock();
            g.plugin = plugin;
            g.gui = gui;
            g.alive = true;
            g.created = true;
            g.visible = true;
            g.sizer = sizer;
        }
        Hosted::new(inst)
    }

    /// Runs `f` on a thread named "main" (what `on_main_thread` checks in tests), one test at a
    /// time.
    fn on_main(f: impl FnOnce() + Send + 'static) {
        let _serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        EVENTS.lock().unwrap_or_else(PoisonError::into_inner).clear();
        std::thread::Builder::new().name("main".into()).spawn(f).expect("spawn").join().expect("test thread");
    }

    /// Everything went on the main thread, and a later frame finds nothing left to destroy.
    fn gone_once(want: &[&str]) {
        release_dropped();
        assert_eq!(events(), want);
        let threads: Vec<String> = EVENTS.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|e| e.1.clone()).collect();
        assert!(threads.iter().all(|t| t == "main"), "torn down on {threads:?}");
    }

    /// An instance dropped on the main thread from inside the plugin's `adjust_size` (a nested event
    /// loop) waits for that call to return, which then tells it nothing more: its GUI goes, then the
    /// plugin, both once.
    #[test]
    fn an_instance_dropped_during_adjust_size_goes_after_it_returns() {
        on_main(|| {
            let sizer = Arc::new(GuiSizer::new(400, 300));
            let inst = instance(&GUI, Some(sizer.clone()));
            let link = inst.gui.clone();
            DROP_INSIDE.with(|d| *d.borrow_mut() = Some(inst));
            sizer.user_resized(500.0, 350.0, |_, _| panic!("the window is left to the teardown"));
            assert_eq!(events(), ["adjust_size returned"], "torn down under adjust_size, or told a size after it");
            assert!(!link.is_open());
            assert!(link.open("Fake", "Editor").is_err(), "a dropped instance's editor reopened");
            link.close();
            assert_eq!(events(), ["adjust_size returned"], "a handle destroyed the GUI");
            release_dropped();
            gone_once(&["adjust_size returned", "gui destroyed", "plugin destroyed"]);
        });
    }

    /// An instance dropped on the main thread while its editor closes, from a nested event loop in
    /// `gui.destroy`: neither waits for itself, and the plugin goes after its GUI.
    #[test]
    fn an_instance_dropped_while_its_gui_is_destroyed_goes_after_it() {
        static NESTING: clap_plugin_gui = clap_plugin_gui { destroy: Some(dropping_gui_destroy), ..GUI };
        on_main(|| {
            let inst = instance(&NESTING, None);
            let link = inst.gui.clone();
            DROP_INSIDE.with(|d| *d.borrow_mut() = Some(inst));
            link.close();
            assert_eq!(events(), ["gui destroyed"], "the plugin went under its GUI");
            release_dropped();
            gone_once(&["gui destroyed", "plugin destroyed"]);
            assert!(link.open("Fake", "Editor").is_err(), "a dropped instance's editor reopened");
        });
    }

    /// An instance dropped off the main thread with its editor open destroys nothing there, and
    /// neither does a handle: the next frame destroys the GUI, closes its window, then destroys the plugin.
    #[test]
    fn an_instance_dropped_off_the_main_thread_goes_on_the_main_thread() {
        on_main(|| {
            let inst = instance(&GUI, None);
            #[cfg(windows)]
            let window = {
                let w = super::super::hostwin::HostWindow::new("Editor", 200.0, 100.0).expect("window");
                let h = w.raw();
                inst.gui.lock().window = Some(w);
                h
            };
            let link = inst.gui.clone();
            std::thread::Builder::new().name("audio".into()).spawn(move || drop(inst)).expect("spawn").join().expect("no panic");
            assert!(!link.is_open());
            link.close();
            assert!(events().is_empty(), "torn down too early: {:?}", events());
            release_dropped();
            gone_once(&["gui destroyed", "plugin destroyed"]);
            #[cfg(windows)]
            // SAFETY: `IsWindow` accepts any value.
            assert_eq!(unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(window) }, 0, "the host window outlived its instance");
        });
    }

    /// A size negotiation of the host window that follows a resize the host applied (what `idle`
    /// does on macOS) runs without the editor lock: a plugin that closes its editor from a nested
    /// event loop in it, or has its instance dropped on another thread (which waits for that
    /// lock), neither deadlocks nor finds the editor still there afterwards.
    #[test]
    fn a_host_applied_resize_settles_without_the_editor_lock() {
        on_main(|| {
            // Nothing happens to the editor: it is handed back for the rest of the frame.
            let inst = instance(&GUI, None);
            let link = inst.gui.clone();
            let probe = link.clone();
            let settle: Deferred = Box::new(move || assert!(probe.inner.try_lock().is_ok(), "the editor lock is held while the plugin is called"));
            let back = link.settle_unlocked(link.lock(), settle);
            assert!(back.is_some(), "the editor is still open");
            drop(back);

            // The plugin closes the editor from inside the call.
            let closer = link.clone();
            let settle: Deferred = Box::new(move || closer.close());
            assert!(link.settle_unlocked(link.lock(), settle).is_none(), "the closed editor is gone");
            assert_eq!(events(), ["gui destroyed"]);
            drop(inst);
            release_dropped();
            gone_once(&["gui destroyed", "plugin destroyed"]);
        });
    }

    /// As above, with the instance dropped on another thread while the main thread settles.
    #[test]
    fn an_instance_dropped_elsewhere_while_the_window_settles_waits_for_it() {
        on_main(|| {
            let inst = instance(&GUI, None);
            let link = inst.gui.clone();
            let main = link.clone();
            let settle: Deferred = Box::new(move || {
                assert!(main.inner.try_lock().is_ok(), "the editor lock is held while the plugin is called");
                // The drop waits for the main thread, and takes the lock to say so.
                std::thread::Builder::new().name("audio".into()).spawn(move || drop(inst)).expect("spawn").join().expect("no panic");
                main.close();
                let _ = main.idle("Fake");
                event("settled");
            });
            assert!(link.settle_unlocked(link.lock(), settle).is_none(), "the dropped instance's editor is gone");
            assert_eq!(events(), ["settled"], "torn down under the call");
            release_dropped();
            gone_once(&["settled", "gui destroyed", "plugin destroyed"]);
        });
    }

    /// The instance the plugin's `adjust_size` below hands to another thread to drop.
    static DROP_ELSEWHERE: Mutex<Option<Hosted>> = Mutex::new(None);

    unsafe extern "C" fn adjust_dropped_elsewhere(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        let inst = DROP_ELSEWHERE.lock().unwrap_or_else(PoisonError::into_inner).take();
        let link = inst.as_ref().map(|i| i.gui.clone());
        // The drop must not wait for the sizer's lock, which this thread holds.
        std::thread::Builder::new().name("audio".into()).spawn(move || drop(inst)).expect("spawn").join().expect("no panic");
        if let Some(link) = link {
            link.close();
            let _ = link.idle("Fake");
        }
        nested_loop();
        event("adjust_size returned");
        true
    }

    /// An instance dropped off the main thread while the main thread is inside its plugin's
    /// `adjust_size`: a frame that runs in there must leave it alone until the call returned.
    #[test]
    fn an_instance_dropped_elsewhere_during_adjust_size_waits_for_it_to_return() {
        static PUMPING: clap_plugin_gui = clap_plugin_gui { adjust_size: Some(adjust_dropped_elsewhere), set_size: None, ..GUI };
        on_main(|| {
            let sizer = Arc::new(GuiSizer::new(200, 100));
            *DROP_ELSEWHERE.lock().unwrap_or_else(PoisonError::into_inner) = Some(instance(&PUMPING, Some(sizer.clone())));
            sizer.user_resized(300.0, 200.0, |_, _| {});
            assert_eq!(events(), ["adjust_size returned"], "torn down under adjust_size");
            release_dropped();
            gone_once(&["adjust_size returned", "gui destroyed", "plugin destroyed"]);
        });
    }
}
