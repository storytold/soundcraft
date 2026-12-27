//! The Spectral Editor: a clip's sound as a picture of its frequencies over time, edited in that picture. It works on a
//! copy with its own undo; Apply puts that in the clip, and what was moved to layers on tracks of their own, as one undo
//! step of the session (`clip.spectral_place`). The heavy work runs off the UI thread.

mod picture;
mod pointer;
mod view;
pub(crate) mod window;

use crate::SoundApp;
use crate::localization::text;
use serde_json::{Value, json};
use soundcraft_dsp::spectral::{self, Fill, LOWEST, Piece, Selection, Shape, Spot};
use soundcraft_engine::cmd::spectral::{SpectralClip, sounds_as_before, source_sound};
use soundcraft_model::{Clip, ClipId};
use std::sync::{Arc, mpsc};

type Sound = Arc<Vec<Vec<f32>>>;

/// The longest clip it opens, in seconds.
const LONGEST: f64 = 1200.0;
/// The samples the undo steps may hold: a gigabyte.
const REMEMBERED: usize = 256 << 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Box,
    Time,
    Band,
    Lasso,
    Brush,
    Wand,
}

impl Tool {
    const ALL: [Tool; 6] = [Tool::Box, Tool::Time, Tool::Band, Tool::Lasso, Tool::Brush, Tool::Wand];

    fn icon_and_tip(self) -> (&'static str, &'static str) {
        match self {
            Tool::Box => ("spectral_box", "Rectangle: drag over a time and its frequencies (1)"),
            Tool::Time => ("spectral_time", "Time: drag over a time, with all its frequencies (2)"),
            Tool::Band => ("spectral_band", "Frequencies: drag over frequencies, for the whole clip (3)"),
            Tool::Lasso => ("lasso", "Lasso: draw a line around the sound (4)"),
            Tool::Brush => ("brush", "Brush: paint over the sound (5)"),
            Tool::Wand => ("wand", "Magic wand: click a sound to select all of it (6)"),
        }
    }
}

/// What can be done with the selection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Edit {
    Erase,
    /// Everything else is erased.
    Keep,
    Gain(f32),
    Repair(Fill),
    /// It moves to a layer of its own.
    Layer,
}

#[derive(Debug, Clone, PartialEq)]
struct Layer {
    name: String,
    piece: Piece,
}

/// What an edit changed: how that sounded and which layers there were. Taking it back swaps them.
struct Step {
    was: Piece,
    layers: Vec<Arc<Layer>>,
    state: u64,
}

/// What a worker found: the difference to the sound, how much of it to add, and whether it becomes a layer.
struct Found {
    piece: Piece,
    gain: f32,
    layer: bool,
}

/// What is listened to.
struct Listening {
    /// Where in the clip it began, in seconds.
    from: f64,
}

struct Document {
    clip: ClipId,
    was: Clip,
    /// The session it belongs to.
    session: u64,
    rate: u32,
    sound: Sound,
    /// As it was when it was opened or last applied.
    original: Sound,
    layers: Vec<Arc<Layer>>,
    named: usize,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// Which of its states the sound is in, the newest of them, and the one the session has.
    state: u64,
    newest: u64,
    applied: u64,
    selection: Selection,
    /// Where the next playback begins, in seconds.
    cursor: f64,
    view: view::Frame,
    picture: picture::Picture,
    drag: Option<pointer::Drag>,
    working: Option<mpsc::Receiver<Found>>,
    /// The clip has another sound in the session now.
    outdated: bool,
    seen: u64,
}

/// How the window is set, whatever clip it shows.
pub struct Spectral {
    pub(crate) open: bool,
    come_forward: bool,
    doc: Option<Document>,
    pub(crate) tool: Tool,
    /// The brush's radius in points, the wand's reach in dB.
    brush: f64,
    reach: f64,
    gain: f64,
    fill: Fill,
    detail: view::Detail,
    /// The levels, in dB, that are darkest and brightest.
    levels: [f64; 2],
    looped: bool,
    listening: Option<Listening>,
    /// Closing asks what becomes of the edits.
    asking: bool,
    pub(crate) said: Option<String>,
}

impl Default for Spectral {
    fn default() -> Self {
        Self {
            open: false,
            come_forward: false,
            doc: None,
            tool: Tool::Box,
            brush: 14.0,
            reach: 24.0,
            gain: -12.0,
            fill: Fill::Auto,
            detail: view::Detail::Balanced,
            levels: [-100.0, -10.0],
            looped: false,
            listening: None,
            asking: false,
            said: None,
        }
    }
}

impl Document {
    fn new(clip: ClipId, was: Clip, session: u64, rate: u32, channels: Vec<Vec<f32>>) -> Document {
        let sound = Arc::new(channels);
        let seconds = sound.first().map_or(0, Vec::len) as f64 / f64::from(rate.max(1));
        let highest = (f64::from(rate) / 2.0).min(22_000.0);
        Document {
            clip,
            was,
            session,
            rate,
            original: Arc::clone(&sound),
            sound,
            layers: Vec::new(),
            named: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            state: 0,
            newest: 0,
            applied: 0,
            selection: Selection::default(),
            cursor: 0.0,
            view: view::Frame::whole(seconds, (LOWEST, highest)),
            picture: Default::default(),
            drag: None,
            working: None,
            outdated: false,
            seen: 0,
        }
    }

    fn seconds(&self) -> f64 {
        self.view.whole.0.1
    }

    fn edited(&self) -> bool {
        self.state != self.applied
    }

    /// Adds `piece`, `gain` times as loud, as one step.
    fn change(&mut self, piece: &Piece, gain: f32, layers: Vec<Arc<Layer>>) {
        let sound = Arc::make_mut(&mut self.sound);
        let end = |c: &Vec<f32>| (piece.start + piece.len()).min(c.len());
        let was = Piece { start: piece.start, channels: sound.iter().map(|c| c.get(piece.start..end(c)).unwrap_or_default().to_vec()).collect() };
        piece.add_to(sound, gain);
        let layers = std::mem::replace(&mut self.layers, layers);
        self.undo.push(Step { was, layers, state: self.state });
        self.redo.clear();
        self.newest += 1;
        self.state = self.newest;
        let size = |s: &Step| s.was.len() * s.was.channels.len();
        while self.undo.len() > 1 && self.undo.iter().map(size).sum::<usize>() > REMEMBERED {
            self.undo.remove(0);
        }
    }

    fn take_back(&mut self, redo: bool) -> bool {
        let from = if redo { &mut self.redo } else { &mut self.undo };
        let Some(mut step) = from.pop() else { return false };
        let sound = Arc::make_mut(&mut self.sound);
        for (now, was) in sound.iter_mut().zip(&mut step.was.channels) {
            if let Some(now) = now.get_mut(step.was.start..step.was.start + was.len()) {
                now.swap_with_slice(was);
            }
        }
        std::mem::swap(&mut self.layers, &mut step.layers);
        std::mem::swap(&mut self.state, &mut step.state);
        if redo {
            self.undo.push(step)
        } else {
            self.redo.push(step)
        }
        true
    }

    /// Puts layer `i` back where it came from.
    fn merge(&mut self, i: usize) {
        let mut layers = self.layers.clone();
        if i < layers.len() {
            let layer = layers.remove(i);
            self.change(&layer.piece, 1.0, layers);
        }
    }

    /// Begins an edit of the selection on a worker.
    fn begin(&mut self, edit: Edit) -> Result<(), String> {
        if self.working.is_some() {
            return Err(text("Wait until the edit under way is done").into());
        }
        if self.selection.is_empty() {
            return Err(text("Select something in the picture first").into());
        }
        let (sound, rate, mut selection) = (Arc::clone(&self.sound), self.rate, self.selection.clone());
        selection.inverted = edit == Edit::Keep;
        let work = move || match edit {
            Edit::Repair(fill) => Found { piece: spectral::repair(&sound, rate, &selection, fill), gain: 1.0, layer: false },
            Edit::Gain(db) => Found { piece: spectral::part(&sound, rate, &selection), gain: soundcraft_dsp::db_to_gain(db) - 1.0, layer: false },
            Edit::Erase | Edit::Keep | Edit::Layer => {
                Found { piece: spectral::part(&sound, rate, &selection), gain: -1.0, layer: edit == Edit::Layer }
            }
        };
        let (tx, rx) = mpsc::channel();
        let run = move || {
            let _ = tx.send(work());
        };
        std::thread::Builder::new().name("spectral".into()).spawn(run).map_err(|e| e.to_string())?;
        self.working = Some(rx);
        Ok(())
    }

    /// Takes in what the worker found. `None` while it is at it.
    fn finish(&mut self) -> Option<Result<(), String>> {
        let found = match self.working.as_ref()?.try_recv() {
            Ok(found) => found,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.working = None;
                return Some(Err(text("The edit failed").into()));
            }
        };
        self.working = None;
        if found.piece.is_empty() || found.piece.channels.iter().flatten().all(|x| *x == 0.0) {
            return Some(Err(text("There was nothing to change there").into()));
        }
        let mut layers = self.layers.clone();
        if found.layer {
            self.named += 1;
            let name = crate::localized_format!("Layer {n}", n = self.named);
            layers.push(Arc::new(Layer { name, piece: found.piece.clone() }));
        }
        self.change(&found.piece, found.gain, layers);
        Some(Ok(()))
    }

    fn select(&mut self, shape: Shape, add: bool) {
        if !add {
            self.selection.shapes.clear();
        }
        self.selection.shapes.push(shape);
    }
}

/// All of the clip.
fn named_all(doc: &Document) -> Shape {
    Shape::Box(Spot { at: 0.0, hz: 0.0 }, Spot { at: doc.seconds(), hz: f64::from(doc.rate) / 2.0 })
}

/// An engine error without the name of the command.
fn plain(e: &str) -> String {
    let bare = e.strip_prefix("bad parameters for `ui.spectral`: ").or_else(|| e.strip_prefix("bad parameters for `clip.spectral_place`: "));
    crate::localization::error_text(bare.unwrap_or(e))
}

impl SoundApp {
    /// Opens the editor on `clip`, or on the selected one.
    pub(crate) fn open_spectral(&mut self, clip: Option<ClipId>) -> Result<(), String> {
        let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&self.engine)).ok_or_else(|| text("Select an audio clip.").to_owned())?;
        if let Some(doc) = self.spectral.doc.as_ref().filter(|_| self.spectral.open) {
            if doc.clip == clip && !doc.outdated {
                self.spectral.come_forward = true;
                return Ok(());
            }
            if doc.edited() {
                self.spectral.come_forward = true;
                return Err(text("Apply or discard the edits of the clip in the Spectral Editor first").into());
            }
        }
        self.load_spectral(clip)?;
        (self.spectral.open, self.spectral.come_forward, self.spectral.said) = (true, true, None);
        Ok(())
    }

    fn load_spectral(&mut self, clip: ClipId) -> Result<(), String> {
        let sound = source_sound(self.engine.session(), clip, LONGEST).map_err(|e| plain(&e.to_string()))?;
        let was = self.engine.session().find_clip(clip).map(|(_, c)| c.clone()).ok_or("that clip is gone")?;
        self.stop_spectral();
        let mut doc = Document::new(clip, was, self.engine.session_serial(), sound.rate, sound.channels);
        // The same clip again, after an undo in the session: the view stays.
        if let Some(old) = self.spectral.doc.take().filter(|old| old.clip == clip && old.view.whole == doc.view.whole) {
            (doc.view, doc.cursor, doc.selection) = (old.view, old.cursor, old.selection);
        }
        self.spectral.doc = Some(doc);
        Ok(())
    }

    fn close_spectral(&mut self) {
        self.stop_spectral();
        self.spectral.doc = None;
        (self.spectral.open, self.spectral.asking) = (false, false);
    }

    /// Puts the edited sound in its clip.
    pub(crate) fn apply_spectral(&mut self) -> Result<Value, String> {
        if self.engine.transport.recording || self.take_tail.is_some() {
            return Err(text("Finish recording first").into());
        }
        let Some(doc) = self.spectral.doc.as_ref() else { return Err(text("No clip is open in the Spectral Editor").into()) };
        if doc.working.is_some() {
            return Err(text("Wait until the edit under way is done").into());
        }
        if !doc.edited() {
            return Err(text("There are no edits to apply").into());
        }
        let len = doc.sound.first().map_or(0, Vec::len);
        let whole = |piece: &Piece| {
            let mut all = vec![vec![0.0; len]; piece.channels.len()];
            piece.add_to(&mut all, 1.0);
            all
        };
        let layers = doc.layers.iter().map(|l| (l.name.clone(), whole(&l.piece))).collect();
        let edited = SpectralClip { clip: doc.clip, was: doc.was.clone(), rate: doc.rate, channels: (*doc.sound).clone(), layers };
        self.engine.offer_spectral(edited);
        let reply = self.run("clip.spectral_place", json!({})).map_err(|e| plain(&e))?;
        if let Some(doc) = &mut self.spectral.doc {
            if let Some((_, now)) = self.engine.session().find_clip(doc.clip) {
                doc.was = now.clone();
            }
            doc.original = Arc::clone(&doc.sound);
            doc.layers.clear();
            doc.undo.clear();
            doc.redo.clear();
            doc.applied = doc.state;
        }
        let tracks = reply["tracks"].as_array().map_or(0, Vec::len);
        let said = match tracks {
            0 => text("Applied to the clip").to_owned(),
            n => crate::localized_format!("Applied to the clip; new tracks for the layers: {n}", n = n),
        };
        self.ui.say(said.clone());
        self.spectral.said = Some(said);
        Ok(reply)
    }

    /// Before the session is saved or left, edits that were not applied yet go into it.
    pub(crate) fn settle_spectral(&mut self) {
        if self.spectral.doc.as_ref().is_some_and(|d| d.edited() && !d.outdated && d.session == self.engine.session_serial()) {
            let done = self.apply_spectral();
            self.tell_spectral(done.map(drop));
        }
    }

    pub(crate) fn settle_spectral_to_save(&mut self, command: &str) {
        if matches!(command, "session.save" | "session.save_as") {
            self.settle_spectral();
        }
    }

    fn tell_spectral(&mut self, done: Result<(), String>) {
        self.spectral.said = done.err();
    }

    /// Follows the session, the worker and what is heard, once a frame.
    pub(crate) fn follow_spectral(&mut self, ctx: &egui::Context) {
        let Some(doc) = &mut self.spectral.doc else { return };
        if doc.session != self.engine.session_serial() {
            self.close_spectral();
            return;
        }
        if doc.working.is_some() {
            ctx.request_repaint_after_secs(0.03);
            if let Some(done) = doc.finish() {
                self.tell_spectral(done);
            }
        }
        self.follow_clip();
        if self.spectral.listening.is_some() {
            ctx.request_repaint_after_secs(0.03);
            let Some(p) = &self.player else { return };
            p.set_preview(1.0, self.spectral.looped);
            if p.preview_status().is_none() {
                self.spectral.listening = None;
                if let Some(why) = p.take_preview_error() {
                    self.spectral.said = Some(crate::localized_format!("Preview failed: {error}", error = why));
                }
            }
        }
    }

    /// Notices that the clip got another sound in the session, by an undo say: it is shown unless there are edits here.
    fn follow_clip(&mut self) {
        let now = self.engine.revision;
        let Some(doc) = self.spectral.doc.as_mut().filter(|d| d.seen != now) else { return };
        doc.seen = now;
        let clip = self.engine.session().find_clip(doc.clip).map(|(_, c)| c);
        doc.outdated = clip.is_none_or(|c| !sounds_as_before(&doc.was, c));
        let id = doc.clip;
        if let Some(c) = clip.filter(|_| !doc.outdated) {
            doc.was = c.clone();
        } else if clip.is_some() && !doc.edited() && doc.working.is_none() {
            let done = self.load_spectral(id);
            self.tell_spectral(done);
        }
    }

    pub(crate) fn hears_spectral(&self) -> bool {
        self.spectral.listening.is_some()
    }

    fn stop_spectral(&mut self) {
        if self.spectral.listening.take().is_some()
            && let Some(p) = &self.player
        {
            p.stop_preview();
        }
    }

    /// Plays `sound` of the clip from second `from` to `to`.
    fn play_spectral(&mut self, sound: impl FnOnce() -> Piece + Send + 'static, from: f64) -> Result<(), String> {
        if self.is_playing() {
            self.run("transport.stop", json!({}))?;
        }
        let rate = self.spectral.doc.as_ref().map_or(48_000, |d| d.rate);
        let looped = self.spectral.looped;
        let p = self.player.as_ref().filter(|p| !p.output_stopped() && !p.output_stalled());
        let p = p.ok_or_else(|| text("There is no audio output to listen with").to_owned())?;
        self.workspace.previewing = None;
        p.set_preview(1.0, looped);
        p.preview(0.0, move |_| {
            let channels = sound().channels;
            let format = soundcraft_model::ChannelFormat::for_channels(channels.len());
            let options = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
            let file = craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: rate, channels }, &options).map_err(|e| e.to_string())?;
            let decoder = craft_audio::Decoder::open(file, None, &Default::default()).map_err(|e| e.to_string())?;
            Ok((decoder, format))
        })?;
        self.spectral.listening = Some(Listening { from });
        Ok(())
    }

    /// Plays the edited sound, or the original one: the selected time, or from the cursor on.
    fn listen(&mut self, original: bool) -> Result<(), String> {
        let Some(doc) = &self.spectral.doc else { return Ok(()) };
        let sound = Arc::clone(if original { &doc.original } else { &doc.sound });
        let (from, to) = doc.selection.extent().unwrap_or((doc.cursor, doc.seconds()));
        let from = if from < doc.seconds() - 0.01 { from.max(0.0) } else { 0.0 };
        let rate = f64::from(doc.rate);
        let cut = move || {
            let (a, b) = ((from * rate) as usize, (to * rate) as usize);
            Piece { start: a, channels: sound.iter().map(|c| c.get(a..b.clamp(a, c.len())).unwrap_or_default().to_vec()).collect() }
        };
        self.play_spectral(cut, from)
    }

    /// Plays only what is selected.
    fn listen_to_selection(&mut self) -> Result<(), String> {
        let Some(doc) = self.spectral.doc.as_ref().filter(|d| !d.selection.is_empty()) else {
            return Err(text("Select something in the picture first").into());
        };
        let (sound, rate, selection) = (Arc::clone(&doc.sound), doc.rate, doc.selection.clone());
        let from = selection.extent().map_or(0.0, |(from, _)| from.max(0.0));
        let part = move || {
            let mut part = spectral::part(&sound, rate, &selection);
            // The window's silence before it.
            let early = ((from * f64::from(rate)) as usize).saturating_sub(part.start);
            for c in &mut part.channels {
                c.drain(..early.min(c.len()));
            }
            part
        };
        self.play_spectral(part, from)
    }

    fn listen_to_layer(&mut self, i: usize) -> Result<(), String> {
        let Some((layer, rate)) = self.spectral.doc.as_ref().and_then(|d| Some((Arc::clone(d.layers.get(i)?), d.rate))) else { return Ok(()) };
        let from = layer.piece.start as f64 / f64::from(rate);
        self.play_spectral(move || layer.piece.clone(), from)
    }

    /// Where in the clip it is heard now, in seconds.
    fn heard_spectral(&self) -> Option<f64> {
        let l = self.spectral.listening.as_ref()?;
        Some(l.from + self.player.as_ref()?.preview_status()?.position)
    }

    pub(crate) fn edit_spectral(&mut self, edit: Edit) {
        if let Some(doc) = &mut self.spectral.doc {
            let done = doc.begin(edit);
            self.tell_spectral(done);
        }
    }

    pub(crate) fn undo_spectral(&mut self, redo: bool) {
        if let Some(doc) = self.spectral.doc.as_mut().filter(|d| d.working.is_none()) {
            doc.take_back(redo);
            self.spectral.said = None;
        }
    }
}

/// The areas `select` names: `{from, to, low, high}` in seconds of the clip and Hz, or `{at, hz}` for the magic wand.
fn named(app: &SoundApp, doc: &Document, p: &Value) -> Result<Vec<Shape>, String> {
    let list = p.as_array().ok_or("`select` must be a list of {from, to, low, high} or {at, hz}")?;
    let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite() && *x >= 0.0);
    let one = |v: &Value| {
        if let (Some(at), Some(hz)) = (number(v, "at"), number(v, "hz")) {
            let size = app.spectral.detail.size(&doc.view, doc.rate);
            return spectral::alike(&doc.sound, doc.rate, size, Spot { at, hz }, app.spectral.reach as f32, doc.view.time)
                .ok_or_else(|| text("There is no sound there").to_owned());
        }
        let [from, to] = [number(v, "from").unwrap_or(0.0), number(v, "to").unwrap_or(doc.seconds())];
        let [low, high] = [number(v, "low").unwrap_or(0.0), number(v, "high").unwrap_or(f64::from(doc.rate) / 2.0)];
        if from >= to || low >= high {
            return Err("an area must end after it begins".to_owned());
        }
        Ok(Shape::Box(Spot { at: from, hz: low }, Spot { at: to, hz: high }))
    };
    list.iter().map(one).collect()
}

fn named_edit(app: &SoundApp, p: &Value) -> Result<Option<Edit>, String> {
    let Some(id) = p.get("edit") else { return Ok(None) };
    let fill = match p.get("from").and_then(Value::as_str) {
        None | Some("auto") => Fill::Auto,
        Some("time") => Fill::Time,
        Some("frequencies") => Fill::Frequencies,
        Some(_) => return Err("`from` must be auto, time or frequencies".into()),
    };
    let gain = p.get("gain_db").and_then(Value::as_f64).unwrap_or(app.spectral.gain).clamp(-60.0, 24.0);
    Ok(Some(match id.as_str() {
        Some("erase") => Edit::Erase,
        Some("keep") => Edit::Keep,
        Some("gain") => Edit::Gain(gain as f32),
        Some("repair") => Edit::Repair(fill),
        Some("layer") => Edit::Layer,
        _ => return Err("`edit` must be erase, keep, gain, repair or layer".into()),
    }))
}

/// `ui.spectral`: `{clip?}` opens a clip (default: the selected one, unless one is open); `{select: [{from, to, low, high} |
/// {at, hz}], overtones?}` selects; `{edit: erase | keep | gain | repair | layer, gain_db?, from?: auto | time |
/// frequencies}` edits that; `{undo: true}`, `{redo: true}`, `{apply: true}`, `{close: true}` (edits not applied are
/// lost); `{listen: edited | original | selection | stop}`. Returns how it stands: `{clip, busy, heard, selection, edits, layers, unapplied, said}`.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let told = |key: &str| p.get(key).and_then(Value::as_bool) == Some(true);
    if told("close") {
        app.close_spectral();
        return Ok(json!({"clip": null}));
    }
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId);
    if clip.is_some() || !app.spectral.open {
        app.open_spectral(clip)?;
    }
    if told("undo") || told("redo") {
        app.undo_spectral(told("redo"));
    }
    if let (Some(list), Some(doc)) = (p.get("select"), &app.spectral.doc) {
        let shapes = named(app, doc, list)?;
        if let Some(doc) = &mut app.spectral.doc {
            doc.selection.shapes = shapes;
        }
    }
    if let (Some(n), Some(doc)) = (p.get("overtones").and_then(Value::as_u64), &mut app.spectral.doc) {
        doc.selection.overtones = n.min(32) as u8;
    }
    if let (Some(edit), Some(doc)) = (named_edit(app, p)?, &mut app.spectral.doc) {
        doc.begin(edit)?;
        app.spectral.said = None;
    }
    if told("apply") {
        app.apply_spectral()?;
    }
    match p.get("listen").and_then(Value::as_str) {
        Some("edited") => app.listen(false)?,
        Some("original") => app.listen(true)?,
        Some("selection") => app.listen_to_selection()?,
        Some("stop") => app.stop_spectral(),
        Some(_) => return Err("`listen` must be edited, original, selection or stop".into()),
        None => {}
    }
    let heard = app.heard_spectral();
    let Some(doc) = &app.spectral.doc else { return Ok(json!({"clip": null})) };
    Ok(json!({
        "heard": heard,
        "clip": doc.clip.0,
        "busy": doc.working.is_some(),
        "selection": doc.selection.extent().map(|(from, to)| [from, to]),
        "edits": doc.undo.len(),
        "layers": doc.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
        "unapplied": doc.edited(),
        "said": app.spectral.said,
    }))
}
