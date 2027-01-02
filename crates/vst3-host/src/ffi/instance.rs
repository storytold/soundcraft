use super::editor::EditorLink;
use super::host::HostContext;
use super::module::Bundle;
use super::process::{BusBuffers, EventList, HostPoint, MemoryStream, NoteEvent, ParamChanges};
use super::{
    Arc, AtomicU64, ComPtr, ComWrapper, EVENT_CAP, IAudioProcessorTrait, IComponentTrait, IConnectionPointTrait, IEditControllerTrait,
    IMidiMappingTrait, IPluginBaseTrait, MAX_BUS_CHANNELS, MAX_BUSES, MAX_PARAMS, MAX_STATE_BYTES, MIDI_CHANNELS, ManuallyDrop, Mutex, Ordering,
    PARAM_QUEUE_CAP, PITCH_BEND, PROGRAM_CHANGE, PoisonError, QUEUE_POINTS, STATE_MAGIC, Transport, Vst3Error, ok, read_c16, sb, sv,
};
use soundcraft_dsp::SysExQueue;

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

/// What Program Change drives on each MIDI channel: the parameter `IMidiMapping` assigns it to and
/// that parameter's step count (`None`: nothing assigned, or an answer [`program_assignments`]
/// doesn't believe).
pub(crate) type ProgramParams = [Option<(u32, i32)>; MIDI_CHANNELS];

/// Every parameter of controller `c` (`getParameterInfo`). Main thread only.
pub(super) fn params_of(c: &ComPtr<sv::IEditController>) -> Vec<RawParam> {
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

/// The parameters to send Program Change to, from each channel's answer for controller 130.
///
/// 130 is also the number of controllers, so a plugin with a table of 130 per channel answers with
/// the entry past the channel's row: the next channel's Bank Select (`bank_select`). Such an answer
/// is refused unless the parameter says it is a Program Change one (`flagged`). The last channel has
/// no next one, so once another channel showed the overread, its answer needs the flag too.
pub(super) fn program_assignments(
    answers: [Option<u32>; MIDI_CHANNELS],
    bank_select: impl Fn(usize) -> Option<u32>,
    flagged: impl Fn(u32) -> bool,
) -> [Option<u32>; MIDI_CHANNELS] {
    let aliases: [bool; MIDI_CHANNELS] = std::array::from_fn(|channel| {
        let next = channel + 1;
        answers.get(channel).copied().flatten().is_some_and(|id| !flagged(id) && next < MIDI_CHANNELS && bank_select(next) == Some(id))
    });
    let overreads = aliases.contains(&true);
    std::array::from_fn(|channel| {
        let past_its_row = aliases.get(channel) == Some(&true) || (overreads && channel + 1 == MIDI_CHANNELS);
        answers.get(channel).copied().flatten().filter(|&id| flagged(id) || !past_its_row)
    })
}

/// What Program Change drives on each channel of controller `c`, read again. Main thread only.
pub(super) fn program_params_of(c: &ComPtr<sv::IEditController>) -> ProgramParams {
    let Some(m) = c.cast::<sv::IMidiMapping>() else { return [None; MIDI_CHANNELS] };
    let params = params_of(c);
    let assigned = |channel: usize, controller: usize| {
        let mut id: sv::ParamID = 0;
        let (channel, controller) = (i16::try_from(channel).ok()?, i16::try_from(controller).ok()?);
        // SAFETY: valid mapping interface on the main thread; `id` is a local.
        ok(unsafe { m.getMidiControllerAssignment(0, channel, controller, &mut id) }).then_some(id)
    };
    let found = |id: u32| params.iter().find(|p| p.id == id);
    let ids = program_assignments(
        std::array::from_fn(|channel| assigned(channel, PROGRAM_CHANGE)),
        |channel| assigned(channel, BANK_SELECT),
        |id| found(id).is_some_and(|p| p.flags & PARAM_PROGRAM_CHANGE != 0),
    );
    ids.map(|id| id.map(|id| (id, found(id).map_or(0, |p| p.step_count))))
}

/// MIDI CC 0.
const BANK_SELECT: usize = 0;

const PARAM_PROGRAM_CHANGE: i32 = sv::ParameterInfo_::ParameterFlags_::kIsProgramChange;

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

pub(super) fn apply_transport(c: &mut sv::ProcessContext, t: &Transport, offset: u32) {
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
    // Stopped callbacks still process live instruments, but consume no project timeline.
    let offset = if t.playing { offset } else { 0 };
    // `t` describes the original host block. Program changes and max-block limits may split it;
    // use the absolute offset into that block, never the context left by the preceding sub-block.
    let delta = if offset > 0 && c.sampleRate.is_finite() && c.sampleRate > 0.0 && t.tempo.is_finite() {
        f64::from(offset) / c.sampleRate * t.tempo / 60.0
    } else {
        0.0
    };
    c.projectTimeSamples = t.samples.saturating_add(i64::from(offset));
    c.projectTimeMusic = t.quarters + delta;
    c.barPositionMusic = t.bar_start;
    let bar_length = 4.0 * f64::from(t.numerator) / f64::from(t.denominator);
    let bars = (c.projectTimeMusic - t.bar_start) / bar_length;
    if offset > 0 && bar_length.is_finite() && bar_length > 0.0 && bars.is_finite() {
        c.barPositionMusic += bars.floor().max(0.0) * bar_length;
    }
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
    /// The points of the call being made, on their way into `in_params`; sized with it.
    pub(super) points: Vec<HostPoint>,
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
        self.controller.as_ref().map(params_of).unwrap_or_default()
    }

    /// What Program Change drives on each MIDI channel, and the parameter's step count. Main
    /// thread only.
    pub fn program_params(&self) -> ProgramParams {
        self.controller.as_ref().map_or([None; MIDI_CHANNELS], program_params_of)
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

    /// The parameter each MIDI controller drives (`IMidiMapping`), indexed by channel then VST3's
    /// controller numbers: CCs 0–127, then [`AFTERTOUCH`] and [`PITCH_BEND`]. A channel for which the
    /// plug-in maps nothing at all takes channel 1's row, so an instrument that answers for channel 1
    /// only still gets the controllers of clips on other channels. Main thread only.
    pub fn midi_mapping(&self) -> Vec<Option<u32>> {
        let Some(m) = self.controller.as_ref().and_then(|c| c.cast::<sv::IMidiMapping>()) else { return Vec::new() };
        let mut map: Vec<Option<u32>> = (0..16i16)
            .flat_map(|channel| (0..=PITCH_BEND).map(move |n| (channel, n)))
            .map(|(channel, n)| {
                let mut id: sv::ParamID = 0;
                let n = i16::try_from(n).unwrap_or(0);
                // SAFETY: valid mapping interface on the main thread; `id` is a local.
                ok(unsafe { m.getMidiControllerAssignment(0, channel, n, &mut id) }).then_some(id)
            })
            .collect();
        let stride = PITCH_BEND + 1;
        let first: Vec<Option<u32>> = map.iter().take(stride).copied().collect();
        for row in map.chunks_mut(stride).skip(1) {
            if row.iter().all(Option::is_none) {
                row.copy_from_slice(&first);
            }
        }
        map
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

    /// Hands the plugin the messages it posted to itself (Windows; see
    /// `Bundle::deliver_messages_between_blocks`).
    pub fn deliver_own_messages(&self) {
        #[cfg(windows)]
        self.bundle.deliver_messages_between_blocks();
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

    /// The plugin's name for one audio bus ("Out 2", "Kick"…), when it gives one.
    pub fn audio_bus_name(&self, dir: sv::BusDirections, index: i32) -> Option<String> {
        // SAFETY: plain data; all-zero is valid.
        let mut info: sv::BusInfo = unsafe { std::mem::zeroed() };
        // SAFETY: valid component; index below the bus count; `info` is writable.
        let r = unsafe { self.component.getBusInfo(sv::MediaTypes_::kAudio as sv::MediaType, dir as sv::BusDirection, index, &mut info) };
        let name = ok(r).then(|| read_c16(&info.name))?;
        (!name.is_empty()).then_some(name)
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
        // Main buses on, aux inputs off (VST3 still gets buffers for every bus). An instrument's aux outputs are on too,
        // routed or not: a bus may only be switched before `setActive`, from the main thread, so not when a track picks
        // an output while the song plays.
        for (dir, n) in [(din, nin), (dout, nout)] {
            for i in 0..n {
                let on = i == 0 || (dir == dout && layout.event_input);
                // SAFETY: valid component; index below the bus count.
                unsafe { self.component.activateBus(audio as sv::MediaType, dir as sv::BusDirection, i, u8::from(on)) };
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
    /// and for every controller point of a block in case the parameters they drive aren't among those.
    /// Allocates; called once, before the first `process`, which sends nothing without it.
    pub fn size_param_queues(&mut self, params: usize) {
        let cap = params.min(PARAM_QUEUE_CAP).saturating_add(EVENT_CAP);
        self.in_params = ComWrapper::new(ParamChanges::new(cap, QUEUE_POINTS));
        self.points = Vec::with_capacity(cap);
    }

    /// Runs one `process` call over `frames` frames: `params` (id, value, order) become points at
    /// offset 0, `controls` points at their time when it falls in this call, and `notes` (sorted by
    /// time) have their times made relative to `offset`. Of two points for one parameter at one
    /// offset, the one with the higher order wins, and the parameter queues are made in the order
    /// of the winning points (see [`ParamChanges::set_all`]).
    pub fn process(&mut self, input: ProcessInput<'_>) -> Result<(), Vst3Error> {
        let ProcessInput { frames, inputs, outputs, params, controls, notes, sysex, offset, project_time, transport } = input;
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
        let params = params.iter().take(PARAM_QUEUE_CAP).map(|&(id, value, order)| (0, order, id, value));
        let controls = controls.iter().filter_map(|c| {
            let at = c.time.checked_sub(offset).filter(|&t| (t as usize) < frames)?;
            Some((i32::try_from(at).unwrap_or(0), c.order, c.id, c.value))
        });
        self.points.clear();
        // Never grows: there is room for every host value and controller point.
        let room = self.points.capacity();
        self.points.extend(params.chain(controls).take(room).enumerate().map(|(seq, (offset, order, id, value))| HostPoint {
            offset,
            order,
            seq,
            id,
            value: value.clamp(0.0, 1.0),
        }));
        self.in_params.set_all(&mut self.points);
        self.out_params.clear();
        let event_in = self.event_in;
        self.in_events.with(|v| {
            v.clear();
            if event_in {
                for n in notes.iter().take(EVENT_CAP) {
                    v.push(n.to_raw(sysex, offset));
                }
            }
        });
        self.out_events.with(Vec::clear);
        inputs.refresh();
        outputs.refresh();
        self.context.continousTimeSamples = project_time;
        match transport {
            Some(t) => apply_transport(&mut self.context, t, offset),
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
        // parameter/event objects and the context are owned by `self`, and the SysEx bytes by `sysex`,
        // borrowed for the whole call: untouched until the call returns.
        let r = unsafe { p.process(&mut data) };
        if ok(r) { Ok(()) } else { Err(Vst3Error::Process(format!("process returned {r}"))) }
    }
}

/// A controller message waiting for its block.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ControlPoint {
    /// Frames from the start of the host block.
    pub time: u32,
    /// The parameter it drives, and the normalized value.
    pub id: u32,
    pub value: f64,
    /// Which host call made it.
    pub order: u64,
    /// Whether it came from a Program Change.
    pub program: bool,
}

pub(crate) struct ProcessInput<'a> {
    pub frames: usize,
    pub inputs: &'a mut BusBuffers,
    pub outputs: &'a mut BusBuffers,
    pub params: &'a [(u32, f64, u64)],
    pub controls: &'a [ControlPoint],
    pub notes: &'a [NoteEvent],
    /// The bytes of the SysEx messages among `notes`.
    pub sysex: &'a SysExQueue,
    pub offset: u32,
    pub project_time: i64,
    pub transport: Option<&'a Transport>,
}

/// The plugin's [`Instance`]. Dropped on another thread, it waits for the UI thread if it was made there or has its
/// editor open there: VST3 terminates a plugin there, and what the plugin still has waiting there needs it alive.
/// Otherwise it goes where it is dropped. An audio stream that ends late, say, lets go of its plugins on its own thread.
/// One dropped on the UI thread waits too, until its messages have been delivered.
pub(crate) struct Hosted {
    inst: ManuallyDrop<Instance>,
    /// Made on the UI thread.
    made_on_ui: bool,
}

/// The plugins let go of, until the UI thread terminates them with no call into them going on ([`release_dropped`]).
static DROPPED: Mutex<Vec<Dropped>> = Mutex::new(Vec::new());

/// The most plugins that wait at once, for when many bounces follow each other in one frame. More than one bounce of a
/// big session uses.
const MAX_WAITING: usize = 256;

struct Dropped {
    inst: Instance,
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

/// Terminates the plugins of `bundle` that were let go of, when this is the UI thread, to make room for a new one. The
/// others keep waiting for their messages. Whether there were any.
pub(crate) fn release_waiting(bundle: &Arc<Bundle>) -> bool {
    if !super::window::on_main_thread() {
        return false;
    }
    let goes = |d: &Dropped| Arc::ptr_eq(&d.inst.bundle, bundle) && !d.inst.editor.busy();
    // Not under the lock: a plugin may take its time.
    let all = std::mem::take(&mut *dropped());
    let (gone, wait): (Vec<_>, Vec<_>) = all.into_iter().partition(goes);
    dropped().extend(wait);
    !gone.is_empty()
}

/// Terminates the plugins that were let go of and waited for the UI thread. UI thread only (no-op elsewhere).
pub(crate) fn release_dropped(which: Release) {
    if super::window::on_main_thread() {
        if which == Release::Frame {
            ROUNDS.fetch_add(1, Ordering::Relaxed);
        }
        let round = ROUNDS.load(Ordering::Relaxed);
        // Not under the lock: a plugin may take its time.
        let gone = std::mem::take(&mut *dropped());
        // One let go of in this frame, before this call, has had no messages yet: only the second call after it is past
        // them for sure. One whose own nested event loop got here goes the next time, once its call returned.
        let waits = |d: &Dropped| (which != Release::All && d.round > 0 && round < d.round + 2) || d.inst.editor.busy();
        let (wait, gone): (Vec<_>, Vec<_>) = gone.into_iter().partition(waits);
        dropped().extend(wait);
        drop(gone);
    }
}

impl Hosted {
    pub fn new(inst: Instance) -> Hosted {
        Hosted { inst: ManuallyDrop::new(inst), made_on_ui: super::window::on_main_thread() }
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
        let here = super::window::on_main_thread();
        let round = ROUNDS.load(Ordering::Relaxed);
        // One dropped from inside a call into the plugin waits for that call first: asking it for its window could mean
        // waiting for this thread's own lock.
        let waits = if here {
            inst.editor.leave_until_returned() || (round > 0 && !inst.editor.has_window() && inst.editor.leave_for_main(self.made_on_ui))
        } else {
            inst.editor.leave_for_main(self.made_on_ui)
        };
        if waits {
            let mut list = dropped();
            list.push(Dropped { inst, round });
            // The one that has waited longest goes now, as it did before any waited.
            let over = here && round > 0 && list.len() > MAX_WAITING;
            let oldest = over.then(|| list.iter().position(|d| d.round > 0 && !d.inst.editor.busy())).flatten().map(|i| list.remove(i));
            // Not under the lock: a plugin may take its time.
            drop(list);
            drop(oldest);
        }
        // (else it goes here and now)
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
