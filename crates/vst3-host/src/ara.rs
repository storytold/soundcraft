//! A VST3 plugin used through ARA: a document of the track's clips, renderer instances that play them, and an instance
//! for the plugin's window. All are bound to the one document, so an edit in the window is heard at once.
//!
//! The audio engine holds an [`AraPlugin`] (the renderers); the UI thread holds an [`AraEditor`] (the document and the
//! window). A renderer may only be given other clips while it is inactive, so when clips come or go
//! [`PluginEditor::update_ara`] returns new renderers to swap in, and the old ones play on until then.

pub(crate) mod archive;

use crate::Vst3Error;
use crate::ffi::ara_host::{Bound, Document, Role, collect_documents, lanes};
use crate::plugin::Vst3Plugin;
use crate::registry;
use archive::{is_ara_state, view_state};
use soundcraft_dsp::ara::{AraNotes, AraRenderer, AraRequest, AraTrack};
use soundcraft_dsp::{ParamAdmission, Plugin, PluginEditor, PluginInfo, PluginStateReader, Transport};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Most crossfading clips rendered apart at one time. More than two clips over each other are possible only in a session
/// edited by hand; the rest play as recorded.
const MAX_LANES: usize = 4;
/// How long an offline render waits for an analysis that makes no progress.
const ANALYSIS_PATIENCE: Duration = Duration::from_secs(20);

/// How renderers are set up.
#[derive(Clone, Copy)]
pub struct Setup {
    pub sample_rate: f32,
    pub max_block: usize,
    pub channels: usize,
    pub offline: bool,
}

/// What the instances of one insert share. Used on the UI thread, except that the last reference may go elsewhere.
struct Shared {
    doc: Document,
    /// The instance with the window, made when it is first opened. Before `doc`'s fields matter: see `Drop`.
    view: Option<View>,
    /// The window's stored state, until there is a window to read it from.
    view_state: Vec<u8>,
    id: String,
    setup: Setup,
    selection: (Vec<u64>, Option<(f64, f64)>),
    /// The track as last told, and which clips the last renderers were made to play together.
    track: Option<AraTrack>,
    layout: Vec<Vec<u64>>,
    /// The notes of the clips, and which state of the document ([`Document::content`]) they are of.
    notes: Option<(u64, AraNotes)>,
}

struct View {
    editor: Box<dyn PluginEditor>,
    // The instance goes before its binding.
    plugin: Vst3Plugin,
    bound: Bound,
}

type Link = Arc<Mutex<Shared>>;

fn lock(l: &Link) -> MutexGuard<'_, Shared> {
    l.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One lane: an instance and the clips it plays.
struct Lane {
    plugin: Vst3Plugin,
    out: Vec<Vec<f32>>,
    bound: Bound,
}

/// The renderers of one insert.
pub struct AraPlugin {
    lanes: Vec<Lane>,
    info: &'static PluginInfo,
    transport: Transport,
    sample_rate: f64,
    link: Link,
}

/// Makes plugin `id` for `track` with its stored `state` (an ARA one, or that of an ordinary insert of it, which then
/// sets up its window). `Ok(None)` when the plugin does not speak ARA: it is then to be used as an ordinary insert.
pub fn create(id: &str, track: &AraTrack, state: Option<&[u8]>, setup: Setup) -> Result<Option<AraPlugin>, Vst3Error> {
    if !registry::speaks_ara(id) {
        return Ok(None);
    }
    // Learned from an instance of its own: these ones are bound before anything is asked of them.
    let info = registry::plugin_info(id).ok_or_else(|| Vst3Error::NotFound(id.to_string()))?;
    let Some(factory) = registry::instantiate_unbound(id)?.ara_factory() else { return Ok(None) };
    let refused = || Vst3Error::Instantiate(id.to_string(), "the plugin made no ARA document".into());
    let mut doc = Document::new(factory, &track.session).ok_or_else(refused)?;
    let ara_state = state.filter(|s| is_ara_state(s));
    match ara_state {
        Some(s) => {
            if !doc.restore(s, track) {
                log::warn!("{id}: the plugin did not accept its stored edits");
            }
        }
        None => {
            doc.update(track);
        }
    }
    let view_state = match (ara_state, state) {
        (Some(s), _) => view_state(s).unwrap_or_default(),
        (None, Some(s)) => s.to_vec(),
        (None, None) => Vec::new(),
    };
    let mut shared = Shared {
        doc,
        view: None,
        view_state,
        id: id.to_string(),
        setup,
        selection: (Vec::new(), None),
        track: Some(track.clone()),
        layout: Vec::new(),
        notes: None,
    };
    if setup.offline {
        shared.wait_for_analysis();
    }
    let made = shared.renderers(track)?;
    shared.doc.idle();
    shared.doc.take_changed();
    Ok(Some(AraPlugin { lanes: made, info, transport: Transport::default(), sample_rate: track.sample_rate, link: Arc::new(Mutex::new(shared)) }))
}

impl Shared {
    fn layout_of(&self, track: &AraTrack) -> Vec<Vec<u64>> {
        let playing = self.doc.playing();
        let clips: Vec<_> = track.clips.iter().filter(|c| playing.contains(&c.id)).cloned().collect();
        lanes(&clips)
    }

    /// Whether two clips one renderer plays now lie over each other, so they need one each.
    fn needs_lanes(&self, track: &AraTrack) -> bool {
        let lane = |id: &u64| self.layout.iter().position(|l| l.contains(id));
        let mut clips: Vec<_> = track.clips.iter().filter_map(|c| Some((lane(&c.id)?, c.start, c.start.saturating_add(c.length)))).collect();
        clips.sort_unstable();
        clips.windows(2).any(|w| matches!(w, [a, b] if a.0 == b.0 && b.1 < a.2))
    }

    /// New renderers for the clips the document plays now.
    fn renderers(&mut self, track: &AraTrack) -> Result<Vec<Lane>, Vst3Error> {
        let mut sets = self.layout_of(track);
        if sets.len() > MAX_LANES {
            log::warn!("{}: more than {MAX_LANES} clips over each other; some play unedited", self.id);
            sets.truncate(MAX_LANES);
        }
        if sets.is_empty() {
            sets.push(Vec::new());
        }
        self.layout.clone_from(&sets);
        let s = self.setup;
        sets.iter()
            .map(|ids| {
                let (plugin, bound) = self.instance(Role::Renderer, ids)?;
                let mut plugin = plugin;
                plugin.set_offline(s.offline);
                plugin.prepare(s.sample_rate, s.max_block, s.channels);
                Ok(Lane { plugin, out: vec![vec![0.0; s.max_block]; s.channels], bound })
            })
            .collect()
    }

    fn instance(&mut self, role: Role, ids: &[u64]) -> Result<(Vst3Plugin, Bound), Vst3Error> {
        let info = registry::plugin_info(&self.id).ok_or_else(|| Vst3Error::NotFound(self.id.clone()))?;
        let mut inst = registry::instantiate_unbound(&self.id)?;
        let refused = || Vst3Error::Instantiate(self.id.clone(), "the plugin did not bind to its ARA document".into());
        let bound = inst.bind_ara(&mut self.doc, role, ids).ok_or_else(refused)?;
        Ok((Vst3Plugin::new(inst, info), bound))
    }

    /// Lets an analysis the restored edits need finish before an offline render reads them.
    fn wait_for_analysis(&mut self) {
        let mut last = (None, Instant::now());
        loop {
            self.doc.idle();
            let now = self.doc.analysis();
            if now.is_none() {
                return;
            }
            if now != last.0 {
                last = (now, Instant::now());
            } else if last.1.elapsed() > ANALYSIS_PATIENCE {
                log::warn!("{}: the plugin's analysis makes no progress; rendering without it", self.id);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The instance with the window.
    fn view(&mut self) -> Result<&mut View, String> {
        if self.view.is_none() {
            let (mut plugin, bound) = self.instance(Role::View, &[]).map_err(|e| e.to_string())?;
            if !self.view_state.is_empty() && !plugin.load_state(&self.view_state) {
                log::warn!("{}: the plugin did not accept its window's stored state", self.id);
            }
            plugin.prepare(self.setup.sample_rate, self.setup.max_block, self.setup.channels);
            let editor = plugin.editor().ok_or_else(|| "this plugin has no editor".to_string())?;
            self.view = Some(View { editor, plugin, bound });
        }
        self.view.as_mut().ok_or_else(|| "this plugin has no editor".to_string())
    }

    fn tell_selection(&self) {
        if let Some(v) = self.view.as_ref().filter(|v| v.editor.is_open()) {
            self.doc.select(&v.bound, &self.selection.0, self.selection.1);
        }
    }

    fn save(&mut self) -> Option<Vec<u8>> {
        if let Some(state) = self.view.as_mut().and_then(|v| v.plugin.save_state()) {
            self.view_state = state;
        }
        self.doc.save(self.view_state.clone())
    }
}

impl AraRenderer for AraPlugin {
    fn render(&mut self, frames: usize) {
        for lane in &mut self.lanes {
            for c in &mut lane.out {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
            // It reads recordings, not a live signal: asked for the sound its latency ahead, it is on time.
            let ahead = lane.plugin.latency();
            let mut t = self.transport;
            if ahead > 0 {
                let seconds = ahead as f64 / self.sample_rate.max(1.0);
                t.samples = t.samples.saturating_add(i64::try_from(ahead).unwrap_or(0));
                t.seconds += seconds;
                t.quarters += seconds * t.tempo / 60.0;
            }
            lane.plugin.set_transport(&t);
            lane.plugin.process(&mut lane.out, frames);
        }
    }

    fn lane(&self, clip: u64) -> Option<usize> {
        self.lanes.iter().position(|l| l.bound.clips().contains(&clip))
    }

    fn lanes(&self) -> usize {
        self.lanes.len()
    }

    fn output(&self, lane: usize) -> &[Vec<f32>] {
        self.lanes.get(lane).map_or(&[], |l| l.out.as_slice())
    }
}

impl Plugin for AraPlugin {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    /// Set up when made, for the block size and rate given then.
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        self.sample_rate = f64::from(sample_rate);
        for l in &mut self.lanes {
            l.plugin.prepare(sample_rate, max_block, channels);
            l.out = vec![vec![0.0; max_block]; channels];
        }
        let mut s = lock(&self.link);
        s.setup = Setup { sample_rate, max_block, channels, ..s.setup };
    }

    fn set_offline(&mut self, offline: bool) {
        for l in &mut self.lanes {
            l.plugin.set_offline(offline);
        }
    }

    fn reset(&mut self) {
        for l in &mut self.lanes {
            l.plugin.reset();
        }
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }

    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        let mut all = ParamAdmission::Accepted;
        for l in &mut self.lanes {
            let one = l.plugin.admit_param(id, value);
            if one != ParamAdmission::Accepted {
                all = one;
            }
        }
        all
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.lanes.first()?.plugin.param(id)
    }

    /// Every lane at once, in place of the input. The mix takes the lanes one by one ([`Plugin::ara`]).
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.render(frames);
        for (c, out) in io.iter_mut().enumerate() {
            for (i, x) in out.iter_mut().enumerate().take(frames) {
                *x = self.lanes.iter().filter_map(|l| l.out.get(c)?.get(i)).sum();
            }
        }
    }

    fn idle(&mut self) {
        for l in &mut self.lanes {
            l.plugin.idle();
        }
        lock(&self.link).doc.idle();
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = *transport;
    }

    fn load_state(&mut self, _data: &[u8]) -> bool {
        // Given when it is made ([`create`]): a renderer keeps nothing of its own.
        false
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        Some(Box::new(AraEditor { link: Arc::clone(&self.link) }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        let link = Arc::clone(&self.link);
        Some(Box::new(move || lock(&link).save()))
    }

    fn ara(&mut self) -> Option<&mut dyn AraRenderer> {
        Some(self)
    }
}

/// The UI thread's side of an ARA insert: the document, and the plugin's window.
struct AraEditor {
    link: Link,
}

impl AraEditor {
    fn with_view<T>(&self, f: impl FnOnce(&mut View) -> T) -> Option<T> {
        lock(&self.link).view.as_mut().map(f)
    }
}

impl PluginEditor for AraEditor {
    fn open(&mut self) -> Result<(), String> {
        let mut s = lock(&self.link);
        // The window shows what the analysis finds: have it done by the time someone looks.
        s.doc.analyse();
        s.view()?.editor.open()?;
        s.tell_selection();
        Ok(())
    }

    fn close(&mut self) {
        self.with_view(|v| v.editor.close());
    }

    fn is_open(&self) -> bool {
        self.with_view(|v| v.editor.is_open()).unwrap_or(false)
    }

    fn set_aside(&mut self, aside: bool) {
        self.with_view(|v| v.editor.set_aside(aside));
    }

    fn picture_asked(&mut self) -> bool {
        let mut asked = false;
        self.with_view(|v| asked = v.editor.picture_asked());
        asked
    }

    fn picture(&mut self) -> Option<soundcraft_dsp::WindowPicture> {
        let mut out = None;
        self.with_view(|v| out = v.editor.picture());
        out
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        collect_documents();
        let mut s = lock(&self.link);
        s.doc.idle();
        s.view.as_mut().map(|v| v.editor.idle()).unwrap_or_default()
    }

    fn state_changed(&mut self) -> bool {
        lock(&self.link).doc.take_changed()
    }

    fn set_param(&mut self, id: &str, value: f32) {
        self.with_view(|v| v.editor.set_param(id, value));
    }

    fn shows_host_values(&self) -> bool {
        self.with_view(|v| v.editor.shows_host_values()).unwrap_or(false)
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        self.with_view(|v| v.editor.value_text(id, value))?
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        self.with_view(|v| v.editor.value_from_text(id, text))?
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.with_view(|v| v.editor.param(id))?
    }

    fn is_ara(&self) -> bool {
        true
    }

    fn update_ara(&mut self, track: &AraTrack) -> Option<Box<dyn Plugin>> {
        let mut s = lock(&self.link);
        let changed = s.doc.update(track);
        s.track = Some(track.clone());
        if !changed && !s.needs_lanes(track) {
            return None;
        }
        let info = registry::plugin_info(&s.id)?;
        let made = match s.renderers(track) {
            Ok(m) => m,
            Err(e) => {
                log::warn!("{e}; the clips play as before");
                return None;
            }
        };
        let rate = track.sample_rate;
        Some(Box::new(AraPlugin { lanes: made, info, transport: Transport::default(), sample_rate: rate, link: Arc::clone(&self.link) }))
    }

    fn restore_ara(&mut self, state: &[u8]) -> bool {
        let mut s = lock(&self.link);
        let Some(track) = s.track.clone() else { return false };
        is_ara_state(state) && s.doc.restore(state, &track)
    }

    fn select_ara(&mut self, clips: &[u64], range: Option<(f64, f64)>) {
        let mut s = lock(&self.link);
        let new = (clips.to_vec(), range);
        if s.selection != new {
            s.selection = new;
            s.tell_selection();
        }
    }

    fn ara_notes(&mut self) -> Option<AraNotes> {
        let mut s = lock(&self.link);
        if s.notes.is_none() {
            s.doc.analyse();
        }
        s.doc.idle();
        let now = s.doc.content();
        if s.notes.as_ref().is_none_or(|(of, _)| *of != now) {
            s.notes = Some((now, Arc::new(s.doc.notes())));
        }
        s.notes.as_ref().map(|(_, notes)| Arc::clone(notes))
    }

    fn take_ara_requests(&mut self) -> Vec<AraRequest> {
        lock(&self.link).doc.take_requests()
    }

    fn ara_analysis(&self) -> Option<f32> {
        lock(&self.link).doc.analysis()
    }
}
