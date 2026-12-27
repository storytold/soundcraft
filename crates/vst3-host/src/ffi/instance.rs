use super::editor::EditorLink;
use super::host::HostContext;
use super::module::Bundle;
use super::process::{BusBuffers, EventList, MemoryStream, NoteEvent, ParamChanges};
use super::{
    Arc, AtomicU64, ComPtr, ComWrapper, EVENT_CAP, IAudioProcessorTrait, IComponentTrait, IConnectionPointTrait, IEditControllerTrait,
    IMidiMappingTrait, IPluginBaseTrait, MAX_BUS_CHANNELS, MAX_BUSES, MAX_PARAMS, MAX_STATE_BYTES, ManuallyDrop, Mutex, Ordering, PARAM_QUEUE_CAP,
    PITCH_BEND, PoisonError, QUEUE_POINTS, STATE_MAGIC, Transport, Vst3Error, ok, read_c16, sb, sv,
};

// ---- instances -----------------------------------------------------------------------------

/// One parameter as reported by `IEditController::getParameterInfo`, plus its plain range.
#[derive(Debug, Clone)]
pub(crate) struct RawParam {
    pub id: u32,
    pub title: String,
    pub units: String,
    pub step_count: i32,
    pub default_normalized: f64,
    pub flags: i32,
}

pub(crate) const PARAM_HIDDEN: i32 = sv::ParameterInfo_::ParameterFlags_::kIsHidden;

pub(crate) const PARAM_READ_ONLY: i32 = sv::ParameterInfo_::ParameterFlags_::kIsReadOnly;

pub(crate) const PARAM_BYPASS: i32 = sv::ParameterInfo_::ParameterFlags_::kIsBypass;

pub(crate) const PARAM_AUTOMATABLE: i32 = sv::ParameterInfo_::ParameterFlags_::kCanAutomate;

/// The audio bus layout chosen by [`Instance::configure`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Layout {
    pub inputs: Vec<u32>,
    pub outputs: Vec<u32>,
    pub event_input: bool,
}

/// `"input"` or `"output"`, for error messages.
fn dir_name(dir: sv::BusDirections) -> &'static str {
    if dir == sv::BusDirections_::kInput { "input" } else { "output" }
}

pub(super) fn apply_transport(c: &mut sv::ProcessContext, t: &Transport) {
    use sv::ProcessContext_::StatesAndFlags_::{
        kBarPositionValid, kContTimeValid, kPlaying, kProjectTimeMusicValid, kRecording, kTempoValid, kTimeSigValid,
    };
    let mut state = kTempoValid | kTimeSigValid | kProjectTimeMusicValid | kBarPositionValid | kContTimeValid;
    if t.playing {
        state |= kPlaying;
    }
    if t.recording {
        state |= kRecording;
    }
    // The flag constants are the C default enum type: i32 on Windows, u32 elsewhere.
    #[allow(clippy::unnecessary_cast)]
    let state = state as u32;
    c.state = state;
    c.tempo = t.tempo;
    c.timeSigNumerator = i32::try_from(t.numerator).unwrap_or(4);
    c.timeSigDenominator = i32::try_from(t.denominator).unwrap_or(4);
    c.projectTimeSamples = t.samples;
    c.projectTimeMusic = t.quarters;
    c.barPositionMusic = t.bar_start;
}

/// A live plugin: component + audio processor (+ edit controller) and the host objects.
pub(crate) struct Instance {
    pub(super) processor: Option<ComPtr<sv::IAudioProcessor>>,
    pub(super) controller: Option<ComPtr<sv::IEditController>>,
    /// The controller is the component itself (single-component plugin).
    pub(super) single: bool,
    pub(super) connections: Option<(ComPtr<sv::IConnectionPoint>, ComPtr<sv::IConnectionPoint>)>,
    pub(super) component_initialized: bool,
    pub(super) controller_initialized: bool,
    pub(super) active: bool,
    pub(super) processing: bool,
    /// `process` was called since processing started, so the plugin may hold audio.
    pub(super) processed: bool,
    pub(super) max_frames: usize,
    /// `kRealtime` or `kOffline`, for `setupProcessing` and every `process` call.
    pub(super) process_mode: i32,
    pub(super) in_params: ComWrapper<ParamChanges>,
    pub(super) out_params: ComWrapper<ParamChanges>,
    pub(super) in_events: ComWrapper<EventList>,
    pub(super) out_events: ComWrapper<EventList>,
    pub(super) context: sv::ProcessContext,
    pub(super) event_in: bool,
    pub(super) editor: Arc<EditorLink>,
    // Field order matters for drop: `Drop::drop` shuts the plugin down first; then the component
    // and host objects are released, and the bundle (which keeps the code mapped) goes last.
    pub(super) component: ComPtr<sv::IComponent>,
    pub(super) host: ComWrapper<HostContext>,
    pub(super) bundle: Arc<Bundle>,
}

// SAFETY: an `Instance` is used through `&mut self` only, so calls into the plugin are always
// serialised. SoundCraft creates instances on the engine/UI thread and then moves them into the
// mix engine (documented limitation: VST3 expects `setActive`, controller calls etc. on the UI
// thread; they may then happen on the audio thread).
unsafe impl Send for Instance {}

impl Instance {
    fn processor(&self) -> Option<&ComPtr<sv::IAudioProcessor>> {
        self.processor.as_ref()
    }

    pub fn host(&self) -> &HostContext {
        &self.host
    }

    /// A counted reference to the host context (editor handles read its edit queue).
    pub fn host_ref(&self) -> ComWrapper<HostContext> {
        self.host.clone()
    }

    /// The editor link shared with editor handles (`None` without an edit controller).
    pub fn editor(&self) -> Option<Arc<EditorLink>> {
        self.editor.has_controller().then(|| Arc::clone(&self.editor))
    }

    /// The same link, also without an edit controller: for state handles and the latency.
    pub fn state_link(&self) -> Arc<EditorLink> {
        Arc::clone(&self.editor)
    }

    /// Writes one state into a fresh memory stream.
    pub(super) fn read_state(f: impl FnOnce(*mut sb::IBStream) -> sb::tresult) -> Option<Vec<u8>> {
        let stream = MemoryStream::new(Vec::new());
        let s = stream.as_com_ref::<sb::IBStream>()?;
        ok(f(s.as_ptr())).then(|| stream.take())
    }

    /// Restores a [`EditorLink::save_state`] blob (or a bare component state): component
    /// `setState`, then the controller's `setComponentState` and `setState`. `false` when the
    /// blob is malformed or the component refuses it.
    pub fn load_state(&self, data: &[u8]) -> bool {
        let Some((comp, ctrl)) = split_state(data) else { return false };
        let stream = MemoryStream::new(comp.to_vec());
        let Some(s) = stream.as_com_ref::<sb::IBStream>() else { return false };
        // SAFETY: valid component; the stream lives on this frame for the call.
        if !ok(unsafe { self.component.setState(s.as_ptr()) }) {
            return false;
        }
        if let Some(c) = &self.controller {
            stream.lock().1 = 0;
            // SAFETY: valid controller; the same stream, rewound.
            unsafe { c.setComponentState(s.as_ptr()) };
            if !ctrl.is_empty() {
                let cs = MemoryStream::new(ctrl.to_vec());
                if let Some(r) = cs.as_com_ref::<sb::IBStream>() {
                    // SAFETY: valid controller; the stream lives on this frame for the call.
                    unsafe { c.setState(r.as_ptr()) };
                }
            }
        }
        true
    }

    /// Copies the component's state into the controller (`getState` → `setComponentState`).
    pub(super) fn sync_controller_state(&self) {
        let Some(c) = &self.controller else { return };
        let stream = ComWrapper::new(MemoryStream { inner: Mutex::new((Vec::new(), 0)) });
        let Some(s) = stream.as_com_ref::<sb::IBStream>() else { return };
        // SAFETY: valid component; the stream lives on this frame for the whole call.
        if ok(unsafe { self.component.getState(s.as_ptr()) }) {
            stream.lock().1 = 0;
            // SAFETY: valid controller; same stream, rewound.
            unsafe { c.setComponentState(s.as_ptr()) };
        }
    }

    pub fn params(&self) -> Vec<RawParam> {
        let Some(c) = &self.controller else { return Vec::new() };
        // SAFETY: valid controller.
        let n = unsafe { c.getParameterCount() }.clamp(0, MAX_PARAMS);
        let mut out = Vec::new();
        for i in 0..n {
            // SAFETY: `ParameterInfo` is plain data; all-zero is valid.
            let mut info: sv::ParameterInfo = unsafe { std::mem::zeroed() };
            // SAFETY: index below the count; `info` is writable.
            if !ok(unsafe { c.getParameterInfo(i, &mut info) }) {
                continue;
            }
            let d = info.defaultNormalizedValue;
            out.push(RawParam {
                id: info.id,
                title: read_c16(&info.title),
                units: read_c16(&info.units),
                step_count: info.stepCount.max(0),
                default_normalized: if d.is_finite() { d.clamp(0.0, 1.0) } else { 0.0 },
                flags: info.flags,
            });
        }
        out
    }

    /// Normalized → plain (`None` without a controller or for a non-finite answer).
    pub fn to_plain(&self, id: u32, normalized: f64) -> Option<f64> {
        let c = self.controller.as_ref()?;
        // SAFETY: valid controller.
        let v = unsafe { c.normalizedParamToPlain(id, normalized.clamp(0.0, 1.0)) };
        v.is_finite().then_some(v)
    }

    pub fn normalized_value(&self, id: u32) -> Option<f64> {
        let c = self.controller.as_ref()?;
        // SAFETY: valid controller.
        let v = unsafe { c.getParamNormalized(id) };
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }

    /// The parameter each MIDI controller drives on channel 1 (`IMidiMapping`), indexed by VST3's
    /// controller numbers: CCs 0–127, then [`AFTERTOUCH`] and [`PITCH_BEND`]. Main thread only.
    pub fn midi_mapping(&self) -> Vec<Option<u32>> {
        let Some(m) = self.controller.as_ref().and_then(|c| c.cast::<sv::IMidiMapping>()) else { return Vec::new() };
        (0..=PITCH_BEND)
            .map(|n| {
                let mut id: sv::ParamID = 0;
                let n = i16::try_from(n).unwrap_or(0);
                // SAFETY: valid mapping interface on the main thread; `id` is a local.
                ok(unsafe { m.getMidiControllerAssignment(0, 0, n, &mut id) }).then_some(id)
            })
            .collect()
    }

    /// Every parameter some MIDI controller drives on any of the 16 channels (`IMidiMapping`),
    /// sorted and deduplicated. JUCE reports these as stand-in parameters: a change to one is
    /// turned into a MIDI message, not stored state. Main thread only.
    pub fn midi_mapped_ids(&self) -> Vec<u32> {
        let Some(m) = self.controller.as_ref().and_then(|c| c.cast::<sv::IMidiMapping>()) else { return Vec::new() };
        let mut ids = Vec::new();
        for channel in 0..16i16 {
            for n in 0..=PITCH_BEND {
                let mut id: sv::ParamID = 0;
                let n = i16::try_from(n).unwrap_or(0);
                // SAFETY: valid mapping interface on the main thread; `id` is a local.
                if ok(unsafe { m.getMidiControllerAssignment(0, channel, n, &mut id) }) {
                    ids.push(id);
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    pub fn value_text(&self, id: u32, normalized: f64) -> Option<String> {
        // The edit controller is shared with the editor and is main-thread only.
        self.editor.value_text(id, normalized)
    }

    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f64> {
        self.editor.value_from_text(id, text)
    }

    /// The latency the plugin last gave. Any thread; asks it nothing.
    pub fn latency(&self) -> u32 {
        self.host.latency.load(Ordering::Relaxed)
    }

    /// Asks the plugin for its latency: for the owner, outside realtime playback (there, the
    /// editor handle asks on the main thread).
    pub fn refresh_latency(&self) {
        // SAFETY: valid processor.
        let samples = self.processor().map_or(0, |p| unsafe { p.getLatencySamples() });
        self.host.latency.store(samples, Ordering::Relaxed);
    }

    pub fn tail(&self) -> u32 {
        // SAFETY: valid processor.
        self.processor().map_or(0, |p| unsafe { p.getTailSamples() })
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Whether it is in the processing state ([`Instance::start_processing`]).
    pub fn is_processing(&self) -> bool {
        self.processing
    }

    /// Offline (`kOffline`: no realtime pressure, e.g. a bounce) or realtime processing, from the
    /// next [`Instance::configure`] on.
    pub fn set_offline(&mut self, offline: bool) {
        self.process_mode = if offline { sv::ProcessModes_::kOffline } else { sv::ProcessModes_::kRealtime } as i32;
    }

    fn bus_count(&self, media: sv::MediaTypes, dir: sv::BusDirections) -> i32 {
        // SAFETY: valid component.
        unsafe { self.component.getBusCount(media as sv::MediaType, dir as sv::BusDirection) }.max(0)
    }

    /// The plugin's audio buses in one direction. More than `MAX_BUSES` is an error: we never
    /// hand a plugin fewer buses than it advertised.
    fn audio_bus_count(&self, dir: sv::BusDirections) -> Result<i32, Vst3Error> {
        let n = self.bus_count(sv::MediaTypes_::kAudio, dir);
        if n > MAX_BUSES {
            return Err(Vst3Error::Process(format!("{n} audio {} buses (at most {MAX_BUSES} supported)", dir_name(dir))));
        }
        Ok(n)
    }

    fn arrangement(&self, dir: sv::BusDirections, index: i32) -> Option<sv::SpeakerArrangement> {
        let p = self.processor()?;
        let mut arr: sv::SpeakerArrangement = 0;
        // SAFETY: valid processor; `arr` is writable.
        ok(unsafe { p.getBusArrangement(dir as sv::BusDirection, index, &mut arr) }).then_some(arr)
    }

    /// Channels of one audio bus. More than `MAX_BUS_CHANNELS` is an error, as for the bus count.
    fn bus_channels(&self, dir: sv::BusDirections, index: i32) -> Result<u32, Vst3Error> {
        let channels = if let Some(arr) = self.arrangement(dir, index) {
            arr.count_ones()
        } else {
            // SAFETY: plain data; all-zero is valid.
            let mut info: sv::BusInfo = unsafe { std::mem::zeroed() };
            // SAFETY: valid component; index below the bus count; `info` is writable.
            if ok(unsafe { self.component.getBusInfo(sv::MediaTypes_::kAudio as sv::MediaType, dir as sv::BusDirection, index, &mut info) }) {
                u32::try_from(info.channelCount).unwrap_or(0)
            } else {
                0
            }
        };
        if channels > MAX_BUS_CHANNELS {
            return Err(Vst3Error::Process(format!(
                "audio {} bus {index} has {channels} channels (at most {MAX_BUS_CHANNELS} supported)",
                dir_name(dir)
            )));
        }
        Ok(channels)
    }

    /// Whether the plugin takes a mono main input with a stereo main output, and chooses its layouts:
    /// one that also takes 5.1 in with mono out accepts whatever it is asked (as the SDK's own default
    /// does), which says nothing about its sound. An instance that takes the layout is left in it, until
    /// [`Instance::configure`] asks for the one to run in.
    pub fn mono_to_stereo(&self) -> bool {
        let (din, dout) = (sv::BusDirections_::kInput, sv::BusDirections_::kOutput);
        let (Ok(nin), Ok(nout), Some(p)) = (self.audio_bus_count(din), self.audio_bus_count(dout), self.processor()) else { return false };
        let current = |dir: sv::BusDirections, n: i32| -> Vec<sv::SpeakerArrangement> {
            (0..n).map(|i| self.arrangement(dir, i).unwrap_or(sv::SpeakerArr::kStereo)).collect()
        };
        let (ins, outs) = (current(din, nin), current(dout, nout));
        let (Some(&main_in), Some(&main_out)) = (ins.first(), outs.first()) else { return false };
        let accepts = |i: sv::SpeakerArrangement, o: sv::SpeakerArrangement| {
            let (mut ins, mut outs) = (ins.clone(), outs.clone());
            (ins[0], outs[0]) = (i, o);
            // SAFETY: valid, inactive processor; the arrays hold exactly `nin`/`nout` arrangements and
            // outlive the call.
            ok(unsafe { p.setBusArrangements(ins.as_mut_ptr(), nin, outs.as_mut_ptr(), nout) })
        };
        if accepts(sv::SpeakerArr::k51, sv::SpeakerArr::kMono) {
            accepts(main_in, main_out);
            return false;
        }
        accepts(sv::SpeakerArr::kMono, sv::SpeakerArr::kStereo)
    }

    /// Stops processing, deactivates, negotiates the bus layout (main buses mono or stereo as
    /// asked, falling back to stereo, then mono in with stereo out, then the plugin's own choice), activates the main
    /// buses, sets up 32-bit processing and activates the component. A layout beyond
    /// `MAX_BUSES` buses or `MAX_BUS_CHANNELS` channels per bus is an error, and the component
    /// stays inactive.
    pub fn configure(&mut self, sample_rate: f64, max_frames: usize, mono: bool) -> Result<Layout, Vst3Error> {
        self.shutdown();
        let audio = sv::MediaTypes_::kAudio;
        let event = sv::MediaTypes_::kEvent;
        let (din, dout) = (sv::BusDirections_::kInput, sv::BusDirections_::kOutput);
        let nin = self.audio_bus_count(din)?;
        let nout = self.audio_bus_count(dout)?;
        let current = |s: &Self, dir: sv::BusDirections, n: i32| -> Vec<sv::SpeakerArrangement> {
            (0..n).map(|i| s.arrangement(dir, i).unwrap_or(sv::SpeakerArr::kStereo)).collect()
        };
        let want = if mono { sv::SpeakerArr::kMono } else { sv::SpeakerArr::kStereo };
        let p = self.processor().ok_or_else(|| Vst3Error::Process("no audio processor".into()))?.clone();
        let mut tried_ok = false;
        // A plugin that runs neither mono nor stereo throughout may make stereo from mono.
        let (mono, stereo) = (sv::SpeakerArr::kMono, sv::SpeakerArr::kStereo);
        for (main_in, main_out) in [(want, want), (stereo, stereo), (mono, stereo)] {
            let mut ins = current(self, din, nin);
            let mut outs = current(self, dout, nout);
            if let Some(a) = ins.first_mut() {
                *a = main_in;
            }
            if let Some(a) = outs.first_mut() {
                *a = main_out;
            }
            // SAFETY: valid processor; the arrays hold exactly `nin`/`nout` arrangements and
            // outlive the call.
            if ok(unsafe { p.setBusArrangements(ins.as_mut_ptr(), nin, outs.as_mut_ptr(), nout) }) {
                tried_ok = true;
                break;
            }
        }
        if !tried_ok {
            log::debug!("vst3: plugin refused mono/stereo bus arrangements; using its own");
        }
        let layout = Layout {
            inputs: (0..nin).map(|i| self.bus_channels(din, i)).collect::<Result<_, _>>()?,
            outputs: (0..nout).map(|i| self.bus_channels(dout, i)).collect::<Result<_, _>>()?,
            event_input: self.bus_count(event, din) > 0,
        };
        // Main buses on, aux buses off (VST3 still gets buffers for every bus).
        for (dir, n) in [(din, nin), (dout, nout)] {
            for i in 0..n {
                // SAFETY: valid component; index below the bus count.
                unsafe { self.component.activateBus(audio as sv::MediaType, dir as sv::BusDirection, i, u8::from(i == 0)) };
            }
        }
        if layout.event_input {
            // SAFETY: valid component; event input bus 0 exists.
            unsafe { self.component.activateBus(event as sv::MediaType, din as sv::BusDirection, 0, 1) };
        }
        self.event_in = layout.event_input;
        let sample32 = sv::SymbolicSampleSizes_::kSample32 as i32;
        // SAFETY: valid processor.
        if !ok(unsafe { p.canProcessSampleSize(sample32) }) {
            return Err(Vst3Error::Process("plugin cannot process 32-bit float".into()));
        }
        let max = i32::try_from(max_frames).unwrap_or(i32::MAX);
        let mut setup =
            sv::ProcessSetup { processMode: self.process_mode, symbolicSampleSize: sample32, maxSamplesPerBlock: max, sampleRate: sample_rate };
        // SAFETY: valid processor, inactive; `setup` is a valid struct for the call.
        if !ok(unsafe { p.setupProcessing(&mut setup) }) {
            return Err(Vst3Error::Process("setupProcessing failed".into()));
        }
        // SAFETY: valid component, configured above.
        if !ok(unsafe { self.component.setActive(1) }) {
            return Err(Vst3Error::Process("setActive failed".into()));
        }
        self.active = true;
        self.max_frames = max_frames;
        self.context.sampleRate = sample_rate;
        self.context.tempo = 120.0;
        self.context.timeSigNumerator = 4;
        self.context.timeSigDenominator = 4;
        // The flag constants are the C default enum type: i32 on Windows, u32 elsewhere.
        #[allow(clippy::unnecessary_cast)]
        let flags = (sv::ProcessContext_::StatesAndFlags_::kTempoValid | sv::ProcessContext_::StatesAndFlags_::kTimeSigValid) as u32;
        self.context.state = flags;
        self.refresh_latency();
        self.editor.set_processor(self.processor.clone());
        Ok(layout)
    }

    /// `setProcessing(false)` + `setActive(false)` when needed.
    pub fn shutdown(&mut self) {
        self.editor.set_processor(None);
        if self.processing {
            if let Some(p) = self.processor() {
                // SAFETY: valid processor in the processing state.
                unsafe { p.setProcessing(0) };
            }
            self.processing = false;
        }
        if self.active {
            // SAFETY: valid, active component.
            unsafe { self.component.setActive(0) };
            self.active = false;
        }
    }

    /// Enters the processing state (`setProcessing(true)`). Plugins may clear their delay lines
    /// here, which takes time. True when this call entered it: not when it was in that state
    /// already, isn't active or has no processor.
    pub fn start_processing(&mut self) -> bool {
        if !self.active || self.processing {
            return false;
        }
        let Some(p) = self.processor() else { return false };
        // Many plugins return kNotImplemented here; that is not an error.
        // SAFETY: valid, active processor.
        unsafe { p.setProcessing(1) };
        self.processing = true;
        self.processed = false;
        true
    }

    /// Leaves the processing state (`setProcessing(false)`), unless nothing was processed since it
    /// was entered: there is nothing to drop then. [`Instance::start_processing`] or the next
    /// [`Instance::process`] enters it again. The API allows this on the audio thread and means it
    /// for what a host does at a stop or a jump: plugins drop what they still hold there (delay
    /// lines, reverb tails), where `setActive(false)` would have them free and allocate their
    /// buffers.
    pub fn stop_processing(&mut self) {
        if !self.processing || !self.processed {
            return;
        }
        if let Some(p) = self.processor() {
            // SAFETY: valid processor in the processing state.
            unsafe { p.setProcessing(0) };
        }
        self.processing = false;
    }

    /// Flushes the plugin's internal state (delay lines, filter memory, reverb tails) without
    /// touching its parameters. Follows the same lifecycle rules as [`Instance::shutdown`]:
    /// `setProcessing(false)` only if processing had started, then `setActive(false)`,
    /// `setActive(true)`, then `setProcessing(true)` again only if it had been on before (otherwise
    /// the next `process` call starts it, as after `configure`).
    ///
    /// Errors, without calling the plugin at all, when the instance is not active (never
    /// configured, or an earlier reactivation failed: call [`Instance::configure`] again), or when
    /// there is no audio processor. When the plugin refuses `setActive(true)` it is left inactive.
    /// A plugin may answer `setProcessing` with "not implemented"; that is fine.
    pub fn reactivate(&mut self) -> Result<(), Vst3Error> {
        if !self.active {
            return Err(Vst3Error::Process("not active".into()));
        }
        let p = self.processor().ok_or_else(|| Vst3Error::Process("no audio processor".into()))?.clone();
        // The handles leave the plugin alone until it is active again.
        self.editor.set_processor(None);
        let was_processing = self.processing;
        if was_processing {
            // SAFETY: valid processor in the processing state.
            unsafe { p.setProcessing(0) };
            self.processing = false;
        }
        // SAFETY: valid, active component.
        unsafe { self.component.setActive(0) };
        self.active = false;
        // SAFETY: valid component, deactivated just above; the plugin keeps its setup.
        if !ok(unsafe { self.component.setActive(1) }) {
            return Err(Vst3Error::Process("setActive failed".into()));
        }
        self.active = true;
        if was_processing {
            // SAFETY: valid, active processor. Many plugins return kNotImplemented here; that is not an error.
            unsafe { p.setProcessing(1) };
            self.processing = true;
        }
        self.refresh_latency();
        self.editor.set_processor(Some(p));
        Ok(())
    }

    /// Makes the queues for the parameter changes the host sends: room for `params` parameters,
    /// and for every MIDI controller in case the parameters they drive aren't among those.
    /// Allocates; called once, before the first `process`, which sends nothing without it.
    pub fn size_param_queues(&mut self, params: usize) {
        let cap = params.min(PARAM_QUEUE_CAP).saturating_add(PITCH_BEND + 1);
        self.in_params = ComWrapper::new(ParamChanges::new(cap, QUEUE_POINTS));
    }

    /// Runs one `process` call over `frames` frames: `params` (id, value, order) become points at
    /// offset 0, `controls` (time, id, value, order) points at their time when it falls in this
    /// call, and `notes` (sorted by time) have their times made relative to `offset`. Of two
    /// points for one parameter at one offset, the one with the higher order wins.
    pub fn process(&mut self, input: ProcessInput<'_>) -> Result<(), Vst3Error> {
        let ProcessInput { frames, inputs, outputs, params, controls, notes, offset, project_time, transport } = input;
        if !self.active {
            return Err(Vst3Error::Process("not active".into()));
        }
        if frames == 0 || frames > self.max_frames || frames > inputs.frames || frames > outputs.frames {
            return Err(Vst3Error::Process("block larger than the configured size".into()));
        }
        let p = self.processor.clone().ok_or_else(|| Vst3Error::Process("no audio processor".into()))?;
        self.start_processing();
        self.processed = true;
        self.in_params.clear();
        for &(id, v, order) in params.iter().take(PARAM_QUEUE_CAP) {
            self.in_params.set(id, 0, v.clamp(0.0, 1.0), order);
        }
        for &(time, id, v, order) in controls {
            if let Some(at) = time.checked_sub(offset).filter(|&t| (t as usize) < frames) {
                self.in_params.set(id, i32::try_from(at).unwrap_or(0), v.clamp(0.0, 1.0), order);
            }
        }
        self.out_params.clear();
        let event_in = self.event_in;
        self.in_events.with(|v| {
            v.clear();
            if event_in {
                for n in notes.iter().take(EVENT_CAP) {
                    v.push(n.to_raw(offset));
                }
            }
        });
        self.out_events.with(Vec::clear);
        inputs.refresh();
        outputs.refresh();
        self.context.continousTimeSamples = project_time;
        match transport {
            Some(t) => apply_transport(&mut self.context, t),
            None => self.context.projectTimeSamples = project_time,
        }
        let mut data = sv::ProcessData {
            processMode: self.process_mode,
            symbolicSampleSize: sv::SymbolicSampleSizes_::kSample32 as i32,
            numSamples: i32::try_from(frames).unwrap_or(0),
            numInputs: i32::try_from(inputs.bufs.len()).unwrap_or(0),
            numOutputs: i32::try_from(outputs.bufs.len()).unwrap_or(0),
            inputs: if inputs.bufs.is_empty() { std::ptr::null_mut() } else { inputs.bufs.as_mut_ptr() },
            outputs: if outputs.bufs.is_empty() { std::ptr::null_mut() } else { outputs.bufs.as_mut_ptr() },
            inputParameterChanges: self.in_params.as_com_ref::<sv::IParameterChanges>().map_or(std::ptr::null_mut(), |r| r.as_ptr()),
            outputParameterChanges: self.out_params.as_com_ref::<sv::IParameterChanges>().map_or(std::ptr::null_mut(), |r| r.as_ptr()),
            inputEvents: self.in_events.as_com_ref::<sv::IEventList>().map_or(std::ptr::null_mut(), |r| r.as_ptr()),
            outputEvents: self.out_events.as_com_ref::<sv::IEventList>().map_or(std::ptr::null_mut(), |r| r.as_ptr()),
            processContext: &mut self.context,
        };
        // SAFETY: valid, active processor. Every channel pointer refers to `frames` (or more) valid
        // f32s owned by `inputs`/`outputs`, borrowed for the whole call; the bus tables, the
        // parameter/event objects and the context are owned by `self` and untouched until the
        // call returns.
        let r = unsafe { p.process(&mut data) };
        if ok(r) { Ok(()) } else { Err(Vst3Error::Process(format!("process returned {r}"))) }
    }
}

pub(crate) struct ProcessInput<'a> {
    pub frames: usize,
    pub inputs: &'a mut BusBuffers,
    pub outputs: &'a mut BusBuffers,
    pub params: &'a [(u32, f64, u64)],
    pub controls: &'a [(u32, u32, f64, u64)],
    pub notes: &'a [NoteEvent],
    pub offset: u32,
    pub project_time: i64,
    pub transport: Option<&'a Transport>,
}

/// The plugin's [`Instance`]. VST3 terminates a plugin on the thread that made it (the UI thread in
/// the app), so one dropped on any other thread waits for its own thread to come by
/// ([`release_dropped`]). One dropped on its thread can wait too, until messages it posted to a
/// window of its own have been delivered. An audio stream that ends late, say, lets go of its
/// plugins on its own thread.
pub(crate) struct Hosted {
    inst: ManuallyDrop<Instance>,
    /// The thread that made it, the only one that may terminate it.
    made_on: std::thread::ThreadId,
}

/// The plugins let go of, until their creating thread terminates them ([`release_dropped`]).
static DROPPED: Mutex<Vec<Dropped>> = Mutex::new(Vec::new());

/// The most plugins that wait at once, for when many bounces follow each other in one frame. More than one bounce of a
/// big session uses.
const MAX_WAITING: usize = 256;

struct Dropped {
    inst: Instance,
    /// The thread that made it, the only one that may terminate it.
    made_on: std::thread::ThreadId,
    /// Dropped in this one of the UI thread's [`ROUNDS`] (0: before the first, so it goes the next time).
    round: u64,
}

/// How often the UI thread has come by, once per frame. 0 in a program without a window: no messages are delivered there.
static ROUNDS: AtomicU64 = AtomicU64::new(0);

fn dropped() -> std::sync::MutexGuard<'static, Vec<Dropped>> {
    DROPPED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which of the plugins let go of are terminated.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Release {
    /// The window's turn, once per frame: those that messages were delivered to since they were let go of.
    Frame,
    /// The same ones, between two frames.
    Ready,
    /// All of them.
    All,
}

/// Whether a plugin of `bundle` that was let go of is still there.
pub(crate) fn any_waiting(bundle: &Arc<Bundle>) -> bool {
    dropped().iter().any(|d| Arc::ptr_eq(&d.inst.bundle, bundle))
}

/// One let go of in this frame, before this call, has had no messages yet: only the second call after it is past
/// them for sure.
fn waits_for_messages(d: &Dropped, round: u64, which: Release) -> bool {
    which != Release::All && d.round > 0 && round < d.round + 2
}

/// One ready plugin made on `here`, or `None`. One whose own nested event loop is busy stays queued.
fn take_ready(here: std::thread::ThreadId, round: u64, which: Release) -> Option<Instance> {
    let mut waiting = dropped();
    let ready = waiting.iter().position(|d| d.made_on == here && !waits_for_messages(d, round, which) && !d.inst.editor.busy());
    ready.map(|i| waiting.remove(i).inst)
}

/// Terminates the plugins of `bundle` that were let go of, when they were made on this thread, to make room for a new
/// one. The others keep waiting for their messages. Whether there were any.
pub(crate) fn release_waiting(bundle: &Arc<Bundle>) -> bool {
    let here = std::thread::current().id();
    let goes = |d: &Dropped| d.made_on == here && Arc::ptr_eq(&d.inst.bundle, bundle) && !d.inst.editor.busy();
    // Not under the lock: a plugin may take its time.
    let all = std::mem::take(&mut *dropped());
    let (gone, wait): (Vec<_>, Vec<_>) = all.into_iter().partition(goes);
    dropped().extend(wait);
    let any = !gone.is_empty();
    drop(gone);
    any
}

/// Count one frame's message-delivery round. Only the registered UI thread delivers them.
fn count_frame(which: Release) {
    if which == Release::Frame && super::window::on_main_thread() {
        ROUNDS.fetch_add(1, Ordering::Relaxed);
    }
}

/// Terminates the plugins that were let go of and waited for the calling thread. Their own thread
/// only: another one is not legal for them, also one that happens to be the UI thread.
pub(crate) fn release_dropped(which: Release) {
    count_frame(which);
    let here = std::thread::current().id();
    let round = ROUNDS.load(Ordering::Relaxed);
    // Not under the lock: a plugin may take its time.
    while let Some(inst) = take_ready(here, round, which) {
        drop(inst);
    }
}

/// Lets go of this thread's waiting plugins until `budget` has passed, always at least one when
/// one is ready, and returns how many of this thread's still wait. One whose own nested event
/// loop is busy stays queued.
pub(crate) fn release_dropped_within(budget: std::time::Duration) -> usize {
    count_frame(Release::Frame);
    let here = std::thread::current().id();
    let round = ROUNDS.load(Ordering::Relaxed);
    let started = std::time::Instant::now();
    // Not under the lock: a plugin may take its time.
    while let Some(inst) = take_ready(here, round, Release::Frame) {
        drop(inst);
        if started.elapsed() >= budget {
            break;
        }
    }
    dropped_pending()
}

/// How many dropped instances wait for the calling thread.
pub(crate) fn dropped_pending() -> usize {
    let here = std::thread::current().id();
    dropped().iter().filter(|d| d.made_on == here).count()
}

impl Hosted {
    pub fn new(inst: Instance) -> Hosted {
        Hosted { inst: ManuallyDrop::new(inst), made_on: std::thread::current().id() }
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
        // Messages that a plugin posted to a window of its own are delivered between two frames. Those still on their way
        // to the copy a bounce just used would find it gone, and take the app down.
        let here = std::thread::current().id();
        let round = ROUNDS.load(Ordering::Relaxed);
        let waits = here != self.made_on || (round > 0 && !inst.editor.has_window());
        // (else it goes here and now)
        if waits {
            inst.editor.leave_for_creator();
            let mut list = dropped();
            list.push(Dropped { inst, made_on: self.made_on, round });
            // The one that has waited longest goes now, as it did before any waited, but only when
            // this is its creating thread: the cap never licenses termination on another one.
            let over = here == self.made_on && round > 0 && list.len() > MAX_WAITING;
            let oldest = over.then(|| list.iter().position(|d| d.made_on == here && !d.inst.editor.busy())).flatten().map(|i| list.remove(i).inst);
            // Not under the lock: a plugin may take its time.
            drop(list);
            drop(oldest);
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.bundle.deliver_waiting_messages();
        // Close any editor and cut its handles off before the controller goes away.
        let conn = self.editor.take_conn();
        if self.editor.kill() {
            self.bundle.mark_leaked();
        }
        self.shutdown();
        // Stopping can make it post more; it is still whole here.
        #[cfg(windows)]
        self.bundle.deliver_waiting_messages();
        if let Some((a, b)) = self.connections.take()
            && let Some((pa, pb)) =
                conn.as_ref().and_then(|(x, y)| x.as_com_ref::<sv::IConnectionPoint>().zip(y.as_com_ref::<sv::IConnectionPoint>()))
        {
            // SAFETY: the four endpoints were connected in `instantiate`; each link is
            // disconnected before either side terminates.
            unsafe {
                a.disconnect(pa.as_ptr());
                b.disconnect(pb.as_ptr());
                pa.disconnect(b.as_ptr());
                pb.disconnect(a.as_ptr());
            }
        }
        if let Some(c) = self.controller.take() {
            // SAFETY: valid controller; detach our handler before it goes away.
            unsafe { c.setComponentHandler(std::ptr::null_mut()) };
            if self.controller_initialized {
                // SAFETY: separately created controller, initialised once; terminated once.
                unsafe { c.terminate() };
            }
        }
        self.processor = None;
        if self.component_initialized {
            // SAFETY: valid component, inactive; terminated exactly once.
            unsafe { self.component.terminate() };
            self.component_initialized = false;
        }
    }
}

/// Splits a state blob into (component, controller) parts. A blob without SoundCraft's container
/// header is taken as a bare component state.
pub(crate) fn split_state(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let Some(rest) = data.strip_prefix(STATE_MAGIC) else {
        return (!data.is_empty() && data.len() <= MAX_STATE_BYTES.saturating_mul(2)).then_some((data, &[][..]));
    };
    // The two sections, each with its 4-byte length: the magic is not counted against their limit.
    if rest.len() > MAX_STATE_BYTES.saturating_mul(2).saturating_add(8) {
        return None;
    }
    let take = |b: &[u8]| -> Option<(usize, usize)> {
        let n = u32::from_le_bytes(b.get(..4)?.try_into().ok()?) as usize;
        (n <= MAX_STATE_BYTES && b.len() >= 4 + n).then_some((4, 4 + n))
    };
    let (a, b) = take(rest)?;
    let comp = rest.get(a..b)?;
    let rest = rest.get(b..)?;
    let (c, d) = take(rest)?;
    let ctrl = rest.get(c..d)?;
    (d == rest.len()).then_some((comp, ctrl))
}
