use super::settled::{LiveValues, insert, settled_values};
use super::strip::strip_channels;
use super::{Plugin, SampleSource, Session, TrackId, main_channels};
use soundcraft_model::{AutoParam, INSTRUMENT_AUTO_SLOT, Insert, SourceId};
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

/// Whether an insert's instance is made off the audio thread in realtime use: a hosted third-party
/// plugin, or the IR Reverb, which plans its transforms when it is made and works a response out
/// when it is given one (far longer than an audio block), and frees all of that when it goes.
pub fn made_outside(ins: &Insert) -> bool {
    is_third_party(&ins.plugin) || ins.plugin == soundcraft_dsp::plugins::convolution::INFO.id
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
}

/// A plugin instance created and prepared off the audio thread, handed to [`MixEngine::adopt`].
pub struct PreparedInstance {
    pub track: TrackId,
    pub slot: usize,
    pub id: String,
    pub ch: usize,
    pub plugin: Box<dyn Plugin>,
    /// From [`NewInstance::values`]. `None` sends it every stored value.
    pub values: Option<Arc<LiveValues>>,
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
                out.push(InstanceSpec { track: t.id, slot: i, id: ins.plugin.clone(), ch, state, impulse });
            }
        }
        if let Some(ins) = &t.instrument
            && is_third_party(&ins.plugin)
        {
            out.push(InstanceSpec {
                track: t.id,
                slot: INSTRUMENT_SLOT,
                id: ins.plugin.clone(),
                ch: ch.max(2),
                state: ins.state_bytes(),
                impulse: None,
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
    /// Which of the values stored for its slot it has (see [`create_spec_instance`]).
    pub values: Arc<LiveValues>,
}

impl NewInstance {
    /// For one made from another state than the one stored: that state holds these stored values.
    pub fn has(&mut self, values: &[(&'static str, f32)]) {
        let values = values.iter().map(|(id, v)| ((*id).to_string(), *v)).collect();
        self.values = Arc::new(LiveValues::new(self.plugin.info().params, values));
    }

    /// Notes the plugin's own values, which it gets back when the session no longer stores one. For a
    /// parameter this slot of `s` stores, its own is the one the instance it replaces had (`before`):
    /// the state this one was made from can hold the stored value. So it is for one a lane drives. Those
    /// `owed` that nothing stores now are sent to the plugin.
    pub fn keep_own(&mut self, s: &Session, track: TrackId, slot: usize, before: Option<&LiveValues>, owed: impl Iterator<Item = &'static str>) {
        let Some((t, ins)) = s.track(track).and_then(|t| Some((t, insert(t, slot)?))) else { return };
        for id in owed.filter(|id| !ins.params.contains_key(*id)) {
            if let Some(v) = before.and_then(|b| b.own(id)) {
                self.plugin.set_param(id, v);
            }
        }
        let lane_slot = if slot == INSTRUMENT_SLOT { Some(INSTRUMENT_AUTO_SLOT) } else { u8::try_from(slot).ok() };
        let driven =
            |id: &str| t.automation.iter().any(|l| matches!(&l.param, AutoParam::Plugin { slot, param } if Some(*slot) == lane_slot && param == id));
        if let Some(values) = Arc::get_mut(&mut self.values) {
            values.note_own(self.plugin.as_ref(), |id| ins.params.contains_key(id) || driven(id), before);
        }
    }

    /// Notes which of the values stored for this slot of `s` the plugin has from the state stored
    /// there, which it was made from.
    pub(crate) fn settle(&mut self, s: &Session, track: TrackId, slot: usize) {
        if !self.refused_state {
            self.values = Arc::new(LiveValues::new(self.plugin.info().params, settled_values(s, track, slot)));
        }
    }
}

/// Creates a plugin (built-in or hosted), restores `state` (if any) and prepares it. Expensive
/// for third-party plugins: in realtime use, call it on the control thread.
pub fn create_instance(id: &str, state: Option<&[u8]>, sample_rate: f32, max_block: usize, ch: usize) -> Option<NewInstance> {
    create_instance_for(id, state, sample_rate, max_block, ch, false)
}

/// The instance `spec` asks for, for session `s`: [`create_instance`], and then the impulse response
/// the spec names, worked out here. For the control thread.
pub fn create_spec_instance(spec: &InstanceSpec, s: &Session, sample_rate: f32, max_block: usize) -> Option<NewInstance> {
    let mut made = create_instance(&spec.id, spec.state.as_deref(), sample_rate, max_block, spec.ch)?;
    if let Some(audio) = spec.impulse.and_then(|id| s.pool.get(id)) {
        let response = super::midi::PoolSample(Arc::clone(audio));
        made.plugin.load_impulse(Some(&response as &dyn SampleSource));
    }
    if spec.state.is_some() {
        made.settle(s, spec.track, spec.slot);
    }
    Some(made)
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
) -> Option<NewInstance> {
    let mut plugin = create_plugin(id)?;
    if offline {
        plugin.set_offline(true);
    }
    let refused_state = state.is_some_and(|st| !plugin.load_state(st));
    if refused_state {
        log::warn!("{id}: the plugin did not accept its stored state");
    }
    plugin.prepare(sample_rate, max_block, ch);
    let values = Arc::new(LiveValues::new(plugin.info().params, Vec::new()));
    Some(NewInstance { plugin, refused_state, values })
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
