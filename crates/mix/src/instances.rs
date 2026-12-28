use super::strip::strip_channels;
use super::{Plugin, SampleSource, Session, TrackId, main_channels};
use soundcraft_model::{Insert, SourceId};
use std::sync::Arc;

#[cfg(test)]
thread_local! {
    static TEST_PLUGIN_FACTORIES: std::cell::RefCell<std::collections::HashMap<String, Box<dyn Fn() -> Box<dyn Plugin>>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Installs a factory for one test plugin id on this thread (tests use it to observe plugins
/// created inside `sync`, which they cannot adopt before the sync happens).
#[cfg(test)]
pub(crate) fn register_test_plugin(id: &str, factory: impl Fn() -> Box<dyn Plugin> + 'static) {
    TEST_PLUGIN_FACTORIES.with(|factories| {
        factories.borrow_mut().insert(id.to_string(), Box::new(factory));
    });
}

#[cfg(test)]
pub(crate) fn unregister_test_plugin(id: &str) {
    TEST_PLUGIN_FACTORIES.with(|factories| {
        factories.borrow_mut().remove(id);
    });
}

/// Slot index used for a track's instrument plugin in [`InstanceSpec`] and [`PreparedInstance`]
/// (insert slots use their index).
pub const INSTRUMENT_SLOT: usize = usize::MAX;

/// Hosted third-party plugin ids (CLAP or VST3): created off the audio thread in realtime use.
pub fn is_third_party(id: &str) -> bool {
    id.starts_with(soundcraft_clap_host::ID_PREFIX)
        || id.starts_with(soundcraft_vst3_host::ID_PREFIX)
        || id.starts_with(soundcraft_au_host::ID_PREFIX)
}

/// Whether a hosted plugin can parse parameter text on this thread. CLAP and VST3 parsers are
/// main-thread only; Audio Units and built-in processors parse anywhere.
pub fn param_text_on_this_thread(id: &str) -> bool {
    if id.starts_with(soundcraft_clap_host::ID_PREFIX) {
        soundcraft_clap_host::param_text_on_this_thread()
    } else if id.starts_with(soundcraft_vst3_host::ID_PREFIX) {
        soundcraft_vst3_host::param_text_on_this_thread()
    } else {
        true
    }
}

const GUITAR: &str = soundcraft_dsp::plugins::guitar::ID;

/// Has the guitar rigs that play be the ones in `s`, the session's now: their pedals and amplifiers are in the insert's state, and
/// change without another instance. For the control thread.
pub fn follow_rigs(s: &Session) {
    for t in &s.tracks {
        for (slot, ins) in t.mixer.inserts.iter().enumerate() {
            if let Some(ins) = ins.as_ref().filter(|i| i.plugin == GUITAR)
                && let Some(live) = soundcraft_dsp::plugins::guitar::live(t.id.0, slot)
            {
                live.follow(ins.state_bytes().as_deref());
            }
        }
    }
}

/// Whether an insert's instance is made off the audio thread in realtime use: a hosted third-party
/// plugin, or the IR Reverb, which plans its transforms when it is made and works a response out
/// when it is given one (far longer than an audio block), and frees all of that when it goes; or the
/// preamp, whose circuit takes as long to build, and the guitar rig, whose amplifiers do.
pub fn made_outside(ins: &Insert) -> bool {
    is_third_party(&ins.plugin)
        || [soundcraft_dsp::plugins::convolution::INFO.id, soundcraft_dsp::plugins::valvra::ID, GUITAR].contains(&ins.plugin.as_str())
}

/// A plugin instance a session needs that is made off the audio thread in realtime use: which
/// slot, which plugin, how many channels, and the state to restore or the response to play.
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSpec {
    pub track: TrackId,
    /// Insert slot index, or [`INSTRUMENT_SLOT`].
    pub slot: usize,
    pub id: String,
    /// Channel count the instance is prepared for.
    pub ch: usize,
    /// Decoded [`Insert::state`](soundcraft_model::Insert::state).
    pub state: Option<Vec<u8>>,
    /// The source a built-in insert plays as its impulse response, when its audio is there.
    pub impulse: Option<SourceId>,
    /// The insert has a sidechain source: a hosted plugin is made with that input on.
    pub keyed: bool,
}

/// A plugin instance created and prepared off the audio thread, handed to [`MixEngine::adopt`].
pub struct PreparedInstance {
    pub track: TrackId,
    pub slot: usize,
    pub id: String,
    pub ch: usize,
    pub plugin: Box<dyn Plugin>,
}

/// The channel count the instance in `slot` of `t` (an insert index or [`INSTRUMENT_SLOT`]) is made for. An instrument
/// has a stereo output on a mono track too.
pub fn instance_channels(t: &soundcraft_model::Track, main_ch: usize, slot: usize) -> usize {
    let ch = strip_channels(t, main_ch);
    if slot == INSTRUMENT_SLOT { ch.max(2) } else { ch }
}

/// Every slot of a session whose instance is made off the audio thread in realtime use (hosted
/// inserts and instruments, and built-in inserts with an impulse response), with the channel count
/// [`MixEngine::sync`] prepares it for. Inactive and master tracks are included (they have strips).
pub fn instance_specs(s: &Session) -> Vec<InstanceSpec> {
    let main_ch = main_channels(s);
    let mut out = Vec::new();
    for t in &s.tracks {
        let ch = strip_channels(t, main_ch);
        for (i, ins) in t.mixer.inserts.iter().enumerate() {
            if let Some(ins) = ins
                && made_outside(ins)
            {
                let third = is_third_party(&ins.plugin);
                // A response whose audio is missing is not one to play: when the audio comes, the
                // host sees a spec that changed and makes the instance again.
                let (state, impulse) = if third { (ins.state_bytes(), None) } else { (None, ins.sample.filter(|id| s.pool.get(*id).is_some())) };
                out.push(InstanceSpec {
                    track: t.id,
                    slot: i,
                    id: ins.plugin.clone(),
                    ch,
                    state,
                    impulse,
                    keyed: crate::key::heard_source(s, t, ins).is_some(),
                });
            }
        }
        if let Some(ins) = &t.instrument
            && is_third_party(&ins.plugin)
        {
            out.push(InstanceSpec {
                track: t.id,
                slot: INSTRUMENT_SLOT,
                id: ins.plugin.clone(),
                ch: instance_channels(t, main_ch, INSTRUMENT_SLOT),
                state: ins.state_bytes(),
                impulse: None,
                keyed: false,
            });
        }
    }
    out
}

/// A plugin made by [`create_instance`].
pub struct NewInstance {
    pub plugin: Box<dyn Plugin>,
    /// The plugin refused the stored state and starts from its defaults.
    pub refused_state: bool,
}

/// Creates a plugin (built-in or hosted), restores `state` (if any) and prepares it. Expensive
/// for third-party plugins: in realtime use, call it on the control thread.
pub fn create_instance(id: &str, state: Option<&[u8]>, sample_rate: f32, max_block: usize, ch: usize) -> Option<NewInstance> {
    create_instance_for(id, state, sample_rate, max_block, ch, false, false)
}

/// The instance `spec` asks for, for session `s`: [`create_instance`], and then the impulse response
/// the spec names, worked out here, with the settings of its insert. For the control thread.
pub fn create_spec_instance(spec: &InstanceSpec, s: &Session, sample_rate: f32, max_block: usize) -> Option<NewInstance> {
    let setup = InstanceSetup { sample_rate, max_block, ch: spec.ch, offline: false };
    if let Some(t) = s.track(spec.track)
        && let Some(plugin) = create_ara_instance(&spec.id, spec.state.as_deref(), s, t, spec.slot, setup)
    {
        return Some(NewInstance { plugin, refused_state: false });
    }
    let mut made = create_instance_for(&spec.id, spec.state.as_deref(), sample_rate, max_block, spec.ch, false, spec.keyed)?;
    if spec.id == soundcraft_dsp::plugins::valvra::ID
        && let Some(ins) = s.track(spec.track).and_then(|t| t.mixer.inserts.get(spec.slot)?.as_ref())
    {
        // It is made ready for its settings, not for the defaults and then for them.
        for (id, value) in &ins.params {
            made.plugin.set_param(id, *value);
        }
        made.plugin.prepare(sample_rate, max_block, spec.ch);
    }
    if spec.id == GUITAR
        && let Some(ins) = s.track(spec.track).and_then(|t| t.mixer.inserts.get(spec.slot)?.as_ref())
    {
        if let Some(state) = ins.state_bytes() {
            made.refused_state = !made.plugin.load_state(&state);
        }
        made.plugin.set_place(spec.track.0, spec.slot);
    }
    if let Some(audio) = spec.impulse.and_then(|id| s.pool.get(id)) {
        let response = super::midi::PoolSample(Arc::clone(audio));
        made.plugin.load_impulse(Some(&response as &dyn SampleSource));
        // It takes over while the track plays: it starts at its settings. On the way there from the
        // defaults, a reverb at Mix 100 % would let the dry track through.
        if let Some(ins) = s.track(spec.track).and_then(|t| t.mixer.inserts.get(spec.slot)?.as_ref()) {
            for (id, value) in &ins.params {
                made.plugin.set_param(id, *value);
            }
            made.plugin.reset();
        }
    }
    Some(made)
}

/// How an instance is prepared.
#[derive(Clone, Copy)]
pub(crate) struct InstanceSetup {
    pub sample_rate: f32,
    pub max_block: usize,
    pub ch: usize,
    pub offline: bool,
}

/// The instance for insert `slot` of `t` when its plugin speaks ARA and the slot is one for that ([`crate::takes_ara`]).
/// `None` for any other, or when the plugin refuses: it is then made as an ordinary insert.
pub(crate) fn create_ara_instance(
    id: &str,
    state: Option<&[u8]>,
    s: &Session,
    t: &soundcraft_model::Track,
    slot: usize,
    setup: InstanceSetup,
) -> Option<Box<dyn Plugin>> {
    if !crate::takes_ara(t, slot) || !id.starts_with(soundcraft_vst3_host::ID_PREFIX) {
        return None;
    }
    #[cfg(test)]
    if let Some(p) = TEST_PLUGIN_FACTORIES.with(|factories| factories.borrow().get(id).map(|factory| factory())) {
        return Some(p);
    }
    hosted_ara_instance(id, state, s, t, setup)
}

#[cfg(target_arch = "wasm32")]
fn hosted_ara_instance(_: &str, _: Option<&[u8]>, _: &Session, _: &soundcraft_model::Track, _: InstanceSetup) -> Option<Box<dyn Plugin>> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn hosted_ara_instance(id: &str, state: Option<&[u8]>, s: &Session, t: &soundcraft_model::Track, setup: InstanceSetup) -> Option<Box<dyn Plugin>> {
    if !soundcraft_vst3_host::speaks_ara(id) {
        return None;
    }
    let setup =
        soundcraft_vst3_host::AraSetup { sample_rate: setup.sample_rate, max_block: setup.max_block, channels: setup.ch, offline: setup.offline };
    match soundcraft_vst3_host::create_ara(id, &crate::ara_track(s, t), state, setup) {
        Ok(p) => p.map(|p| Box::new(p) as Box<dyn Plugin>),
        Err(e) => {
            log::warn!("{e}; using it as an ordinary insert");
            None
        }
    }
}

/// [`create_instance`] for an engine that renders offline (`offline`) or in realtime: the plugin
/// is told which before it is prepared ([`Plugin::set_offline`]).
pub(crate) fn create_instance_for(
    id: &str,
    state: Option<&[u8]>,
    sample_rate: f32,
    max_block: usize,
    ch: usize,
    offline: bool,
    keyed: bool,
) -> Option<NewInstance> {
    let mut plugin = create_plugin(id)?;
    if offline {
        plugin.set_offline(true);
    }
    plugin.set_key_input(keyed);
    let refused_state = state.is_some_and(|st| !plugin.load_state(st));
    if refused_state {
        log::warn!("{id}: the plugin did not accept its stored state");
    }
    plugin.prepare(sample_rate, max_block, ch);
    Some(NewInstance { plugin, refused_state })
}

/// Whether two saved states of the hosted plugin `id` hold the same settings. A VST3 plugin's state also has a part for
/// what its editor shows, which is not compared.
pub fn same_settings(id: &str, a: &[u8], b: &[u8]) -> bool {
    if !id.starts_with(soundcraft_vst3_host::ID_PREFIX) {
        return a == b;
    }
    soundcraft_vst3_host::component_state(a) == soundcraft_vst3_host::component_state(b)
}

/// How often a strip's plugins were taken out of the signal path for putting out NaN or infinity.
/// Each stays out until the engine is next reset (playback starts or stops).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PluginFailures {
    /// It only grows.
    pub count: u32,
    /// The slot of the latest: an insert index or [`INSTRUMENT_SLOT`].
    pub last: usize,
}

impl PluginFailures {
    pub(crate) fn record(&mut self, slot: usize) {
        self.count = self.count.wrapping_add(1);
        self.last = slot;
    }
}

/// A built-in plugin, else a hosted CLAP plugin (`clap:<id>`).
pub(crate) fn create_plugin(id: &str) -> Option<Box<dyn Plugin>> {
    // Tests never load real plug-ins; adopt a fake instead. Scanning the machine's plug-in folders
    // loads every installed plug-in in-process, and some never unload, so a test that reached the
    // real hosts would hang on a developer machine (CI has none installed).
    #[cfg(test)]
    {
        if let Some(p) = TEST_PLUGIN_FACTORIES.with(|factories| factories.borrow().get(id).map(|factory| factory())) {
            return Some(p);
        }
        if is_third_party(id) {
            return None;
        }
    }
    soundcraft_dsp::create(id)
        .or_else(|| soundcraft_clap_host::create(id))
        .or_else(|| soundcraft_vst3_host::create(id))
        .or_else(|| soundcraft_au_host::create(id))
}
