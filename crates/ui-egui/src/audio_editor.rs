//! The Audio Editor: one audio clip's waveform, large, in a window of its own, to edit the sound inside it. It works on the
//! session itself: the selection is the Edit window's, each edit is one undo step, and playback is the transport's.

mod pointer;
mod view;
pub(crate) mod window;

use crate::SoundApp;
use crate::localization::text;
use serde_json::{Value, json};
use soundcraft_dsp::warp::Method;
use soundcraft_engine::cmd::warp::{Prepared, Wanted, Warp, prepare, warp_of};
use soundcraft_model::{Clip, ClipContent, ClipId, FadeShape, SourceId, TrackId};
use soundcraft_time::Samples;
use std::sync::mpsc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Select,
    /// Points on the clip's gain line.
    Volume,
    /// Attacks and other places are dragged elsewhere in time.
    Warp,
}

/// What the attacks shown were found in: the sound the clip plays, and how sensitively.
type Heard = (Option<SourceId>, Samples, Samples, u32);

#[derive(Default)]
struct Attacks {
    of: Option<Heard>,
    /// In the clip's sound before any warp, from its start.
    at: Vec<Samples>,
    finding: Option<(Heard, mpsc::Receiver<Vec<Samples>>)>,
}

/// A warp being made off the UI thread.
struct Making {
    answer: mpsc::Receiver<Result<Prepared, String>>,
    /// What was dragged, and where: shown there until it is done.
    landing: Option<(Samples, Samples)>,
    /// Whether it puts the attacks on the grid.
    grid: bool,
}

/// How the window is set, and the clip it shows.
pub struct AudioEditor {
    pub(crate) open: bool,
    come_forward: bool,
    clip: Option<ClipId>,
    track: TrackId,
    /// Where the clip was last, to find what became of it when it is gone.
    was: (Samples, Samples),
    /// The clip selected in the Edit window when it was last looked at.
    selected: Option<ClipId>,
    session: u64,
    view: view::View,
    tool: Tool,
    /// Selections go to the grid, and to where the sound crosses zero.
    to_grid: bool,
    to_zero: bool,
    drag: Option<pointer::Drag>,
    attacks: Attacks,
    /// The clip shown with its warp points, and the engine's revision they are of.
    warp: Option<Warp>,
    seen: Option<(u64, ClipId)>,
    making: Option<Making>,
    /// How a clip not warped yet will be stretched; `None` as its track says.
    method: Option<Method>,
    show_attacks: bool,
    sensitivity: f64,
    strength: f64,
    swing: f64,
    gain: f64,
    silence: f64,
    shape: FadeShape,
    said: Option<String>,
}

impl Default for AudioEditor {
    fn default() -> Self {
        Self {
            open: false,
            come_forward: false,
            clip: None,
            track: TrackId(0),
            was: (0, 0),
            selected: None,
            session: 0,
            view: view::View::default(),
            tool: Tool::Select,
            to_grid: false,
            to_zero: true,
            drag: None,
            attacks: Attacks::default(),
            warp: None,
            seen: None,
            making: None,
            method: None,
            show_attacks: true,
            sensitivity: 50.0,
            strength: 100.0,
            swing: 0.0,
            gain: -6.0,
            silence: 0.5,
            shape: FadeShape::Linear,
            said: None,
        }
    }
}

impl AudioEditor {
    /// How the clip shown is stretched, or will be.
    fn method(&self) -> Method {
        let own = self.warp.as_ref().map_or(Method::Rhythmic, |w| w.method);
        if self.is_warped() { own } else { self.method.unwrap_or(own) }
    }

    fn is_warped(&self) -> bool {
        self.warp.as_ref().is_some_and(|w| w.points.len() > 2 || !w.is_plain())
    }

    /// What is held, or was just let go of, and where it goes.
    fn moving(&self) -> Option<(Samples, Samples)> {
        match self.drag {
            Some(pointer::Drag::Warp { from, to }) => Some((from, to)),
            _ => self.making.as_ref()?.landing,
        }
    }

    /// Where the attacks are in the clip as it plays, from its start.
    fn attacks_now(&self) -> Vec<Samples> {
        let at = self.attacks.at.iter();
        match &self.warp {
            Some(w) if !w.is_plain() => at.map(|at| w.plays_at(*at)).collect(),
            _ => at.copied().collect(),
        }
    }
}

/// An engine error without the name of its command.
fn plain(why: &str) -> String {
    let bare = why.strip_prefix("bad parameters for `").and_then(|rest| rest.split_once("`: ")).map_or(why, |(_, bare)| bare);
    crate::localization::error_text(bare)
}

impl SoundApp {
    /// Opens the editor on `clip`, or on the selected audio clip.
    pub(crate) fn open_audio_editor(&mut self, clip: Option<ClipId>) -> Result<(), String> {
        let clip = clip.or_else(|| crate::dialogs::selected_audio_clip(&self.engine)).ok_or_else(|| text("Select an audio clip.").to_owned())?;
        self.show_in_audio_editor(clip).ok_or_else(|| text("Select an audio clip.").to_owned())?;
        (self.audio_editor.open, self.audio_editor.come_forward) = (true, true);
        Ok(())
    }

    fn show_in_audio_editor(&mut self, clip: ClipId) -> Option<()> {
        let (track, c) = self.engine.session().find_clip(clip).filter(|(_, c)| c.is_audio())?;
        let span = (c.start, c.end());
        let ed = &mut self.audio_editor;
        if ed.clip != Some(clip) {
            ed.view.show_all();
            ed.said = None;
        }
        (ed.clip, ed.track, ed.was, ed.drag) = (Some(clip), track, span, None);
        (ed.session, ed.selected) = (self.engine.session_serial(), Some(clip));
        Some(())
    }

    /// The clip shown. When it is gone, as after it was divided, what is in its place; a clip selected in the Edit window
    /// takes its place too.
    fn edited_clip(&mut self) -> Option<(TrackId, Clip)> {
        if self.audio_editor.session != self.engine.session_serial() {
            self.audio_editor.open = false;
            return None;
        }
        let selected = crate::dialogs::selected_audio_clip(&self.engine);
        if selected != self.audio_editor.selected && self.audio_editor.drag.is_none() {
            self.audio_editor.selected = selected;
            if let Some(clip) = selected.filter(|c| Some(*c) != self.audio_editor.clip) {
                self.show_in_audio_editor(clip);
            }
        }
        let clip = self.audio_editor.clip?;
        if let Some((track, c)) = self.engine.session().find_clip(clip) {
            let found = (track, c.clone());
            self.audio_editor.was = (c.start, c.end());
            return Some(found);
        }
        let (from, to) = self.audio_editor.was;
        let on = self.engine.session().track(self.audio_editor.track)?;
        let next = on.clips().iter().filter(|c| c.is_audio() && c.start < to && c.end() > from).min_by_key(|c| c.start)?.id;
        self.show_in_audio_editor(next)?;
        self.engine.session().find_clip(next).map(|(t, c)| (t, c.clone()))
    }

    /// What is selected inside `clip` on `track`; its start and end are the same for a cursor.
    fn selected_sound(&self, track: TrackId, clip: &Clip) -> Option<(Samples, Samples)> {
        let edit = &self.engine.session().edit;
        let r = edit.selection;
        let (from, to) = (r.start.max(clip.start), r.end.min(clip.end()));
        (edit.selected_tracks.contains(&track) && from <= to && (from < to || r.start == r.end)).then_some((from, to))
    }

    fn select_sound(&mut self, track: TrackId, from: Samples, to: Samples) {
        let _ = self.engine.execute("edit.select", &json!({"tracks": [track.0], "start": from.min(to), "end": from.max(to), "exact": true}));
        self.audio_editor.selected = crate::dialogs::selected_audio_clip(&self.engine);
    }

    fn tell_audio(&mut self, done: Result<Value, String>) -> Option<Value> {
        match done {
            Ok(reply) => {
                self.audio_editor.said = None;
                Some(reply)
            }
            Err(why) => {
                self.audio_editor.said = Some(plain(&why));
                None
            }
        }
    }

    /// Runs a `clip.audio_…` command on the part that is selected, or with `whole` on all of the clip when none is.
    fn edit_sound(&mut self, id: &str, whole: bool, mut p: Value) -> Option<Value> {
        let (track, clip) = self.edited_clip()?;
        let part = self.selected_sound(track, &clip).filter(|(a, b)| a < b).or(whole.then(|| (clip.start, clip.end())));
        let Some((from, to)) = part else {
            self.audio_editor.said = Some(text("Select a part of the sound first").into());
            return None;
        };
        (p["clip"], p["start"], p["end"]) = (json!(clip.id.0), json!(from), json!(to));
        let done = self.run(id, p);
        self.tell_audio(done)
    }

    fn copy_sound(&mut self) {
        if self.edit_sound("clip.audio_copy", false, json!({})).is_some() {
            // For the tracks as well.
            let _ = self.run("edit.copy", json!({}));
            self.audio_editor.said = Some(text("Copied").into());
        }
    }

    fn cut_sound(&mut self, copy: bool) {
        if copy && self.selected_part().is_some() {
            let _ = self.run("edit.copy", json!({}));
        }
        if let Some(done) = self.edit_sound("clip.audio_cut", false, json!({"copy": copy})) {
            let at = done["start"].as_i64().unwrap_or(0);
            self.select_sound(self.audio_editor.track, at, at);
        }
    }

    fn selected_part(&mut self) -> Option<(Samples, Samples)> {
        let (track, clip) = self.edited_clip()?;
        self.selected_sound(track, &clip).filter(|(a, b)| a < b)
    }

    /// Runs a command that puts sound in at the cursor, in place of what is selected, and selects it.
    fn put_sound(&mut self, id: &str, mut p: Value) {
        let Some((track, clip)) = self.edited_clip() else { return };
        let (from, to) = self.selected_sound(track, &clip).unwrap_or((clip.end(), clip.end()));
        (p["clip"], p["at"], p["end"]) = (json!(clip.id.0), json!(from), json!(to));
        let done = self.run(id, p);
        let Some(done) = self.tell_audio(done) else { return };
        if let (Some(a), Some(b)) = (done["start"].as_i64(), done["end"].as_i64()) {
            self.select_sound(track, a, b);
        }
        if done["hidden"].as_i64().unwrap_or(0) > 0 {
            let said =
                "The next clip leaves no room for all of it: the end of the sound is there, hidden. Move the next clip, then lengthen this one.";
            self.audio_editor.said = Some(text(said).into());
        }
    }

    fn paste_sound(&mut self, mix: bool) {
        self.put_sound("clip.audio_paste", json!({"mix": mix}));
    }

    /// A fade at the clip's start or end that reaches to the selection or the cursor.
    fn fade_clip(&mut self, fade_in: bool) {
        let Some((track, clip)) = self.edited_clip() else { return };
        let to = self.selected_sound(track, &clip).map(|(a, b)| if fade_in { b } else { a });
        let length = to.map_or(0, |to| if fade_in { to - clip.start } else { clip.end() - to });
        if length <= 0 {
            self.audio_editor.said = Some(text("Click where the fade ends first").into());
            return;
        }
        let shape = self.audio_editor.shape;
        self.set_fade(clip.id, fade_in, length, shape);
    }

    fn set_fade(&mut self, clip: ClipId, fade_in: bool, length: Samples, shape: FadeShape) {
        let side = if fade_in { "in" } else { "out" };
        let done = if length > 0 {
            self.run("edit.fades_create", json!({"clip": clip.0, "side": side, "length": length, "shape": shape.label()}))
        } else {
            self.run("clip.fade_remove", json!({"clip": clip.0, "side": side}))
        };
        self.tell_audio(done);
    }

    /// Divides the clip at its attacks and puts them on the grid.
    fn align_sound(&mut self) {
        let Some((_, clip)) = self.edited_clip() else { return };
        let ed = &self.audio_editor;
        let p = json!({"clips": [clip.id.0], "sensitivity": ed.sensitivity / 100.0, "strength": ed.strength});
        let done = self.run("clip.align_beats", p);
        if let Some(done) = self.tell_audio(done) {
            let said = crate::localized_format!("The attacks are on the grid; the clip is now in {n} parts.", n = done["pieces"]);
            self.ui.say(said.clone());
            self.audio_editor.said = Some(said);
        }
    }

    /// Keeps the warp points of the clip shown.
    fn follow_warp(&mut self, clip: ClipId) {
        let now = Some((self.engine.revision, clip));
        if self.audio_editor.seen != now {
            self.audio_editor.warp = warp_of(self.engine.session(), clip);
            self.audio_editor.seen = now;
        }
    }

    /// Puts what plays at `from` in the clip at `to`. The attacks beside it stay where they are.
    fn move_sound(&mut self, clip: ClipId, from: Samples, to: Samples) {
        let ed = &self.audio_editor;
        let Some(w) = &ed.warp else { return };
        let source = ed.attacks.at.iter().copied().find(|at| w.plays_at(*at) == from).unwrap_or_else(|| w.comes_from(from));
        let source = w.points.iter().find(|p| p.1 == from).map_or(source, |p| p.0);
        let mut points: Vec<_> = w.points.iter().copied().filter(|p| p.0 != source).collect();
        let held = |at: Samples| w.points.iter().any(|p| p.0 == at);
        let before = ed.attacks.at.iter().copied().rfind(|at| *at < source);
        let after = ed.attacks.at.iter().copied().find(|at| *at > source);
        // Unless a point nearer than the attack holds the sound there already.
        let nearer = |a: Samples, b: Samples| w.points.iter().any(|p| p.0 > a && p.0 < b);
        for at in [before.filter(|a| !nearer(*a, source)), after.filter(|a| !nearer(source, *a))].into_iter().flatten().filter(|at| !held(*at)) {
            points.push((at, w.plays_at(at)));
        }
        points.push((source, to));
        self.make_warp(clip, Wanted::Points(points), Some((from, to)));
    }

    /// Begins to make a warp on a thread; [`Self::follow_making`] puts it in the clip.
    fn make_warp(&mut self, clip: ClipId, wanted: Wanted, landing: Option<(Samples, Samples)>) {
        if self.audio_editor.making.is_some() {
            self.audio_editor.said = Some(text("Wait until the stretching under way is done").into());
            return;
        }
        let (tx, answer) = mpsc::channel();
        let (session, method, grid) = (self.engine.session_arc(), self.audio_editor.method(), matches!(wanted, Wanted::Grid(_)));
        let make = move || {
            let _ = tx.send(prepare(&session, clip, wanted, method).map_err(|e| e.to_string()));
        };
        match std::thread::Builder::new().name("warp".into()).spawn(make) {
            Ok(_) => self.audio_editor.making = Some(Making { answer, landing, grid }),
            Err(why) => self.audio_editor.said = Some(why.to_string()),
        }
    }

    /// Puts a warp that is made in its clip: one undo step.
    fn follow_making(&mut self, ctx: &egui::Context) {
        if self.audio_editor.session != self.engine.session_serial() {
            self.audio_editor.making = None;
        }
        let Some(making) = &self.audio_editor.making else { return };
        let ready = match making.answer.try_recv() {
            Ok(ready) => ready,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after_secs(0.03);
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("the stretching failed".to_owned()),
        };
        let grid = making.grid;
        self.audio_editor.making = None;
        let done = ready.and_then(|ready| {
            let (clip, points, method) = (ready.clip.0, ready.points.clone(), ready.method.id());
            self.engine.offer_warp(ready);
            self.run("clip.warp", json!({"clip": clip, "points": points, "method": method}))
        });
        if let Some(done) = self.tell_audio(done).filter(|_| grid) {
            let n = done["points"].as_array().map_or(0, |p| p.len().saturating_sub(2));
            self.audio_editor.said = Some(crate::localized_format!("Attacks put on the grid by stretching: {n}", n = n));
        }
    }

    /// Chooses how the clip is stretched; a warped one is stretched anew.
    fn set_method(&mut self, clip: ClipId, method: Method) {
        let ed = &mut self.audio_editor;
        ed.method = Some(method);
        if !ed.is_warped() || ed.method() == method {
            return;
        }
        if ed.making.is_some() {
            ed.said = Some(text("Wait until the stretching under way is done").into());
            return;
        }
        if let Some(w) = &mut ed.warp {
            // As it will be: the thread reads the method here, the session's clip keeps its own until then.
            w.method = method;
            let points = w.points.clone();
            self.make_warp(clip, Wanted::Points(points), None);
        }
    }

    /// Lets go of the warp point at `at` in the clip.
    fn free_sound(&mut self, clip: ClipId, at: Samples) {
        let Some(w) = &self.audio_editor.warp else { return };
        let points = w.points.iter().copied().filter(|p| p.1 != at).collect();
        self.make_warp(clip, Wanted::Points(points), None);
    }

    /// Puts the attacks on the grid by stretching what is between them.
    fn stretch_to_grid(&mut self) {
        let Some((_, clip)) = self.edited_clip() else { return };
        let ed = &self.audio_editor;
        let how = [ed.sensitivity, ed.strength, ed.swing].map(|x| x / 100.0);
        self.make_warp(clip.id, Wanted::Grid(how), None);
    }

    fn remove_warp(&mut self) {
        let Some((_, clip)) = self.edited_clip() else { return };
        let done = self.run("clip.remove_warp", json!({"clips": [clip.id.0]}));
        self.tell_audio(done);
    }

    /// Keeps the attacks of the clip shown, looking for them off the UI thread. True while it does.
    fn follow_attacks(&mut self, ctx: &egui::Context, clip: &Clip) -> bool {
        let sensitivity = self.audio_editor.sensitivity;
        let original = self.audio_editor.warp.as_ref().map_or(clip, |w| &w.original);
        let key = (original.source(), original.source_offset(), original.length, sensitivity.round() as u32);
        let a = &mut self.audio_editor.attacks;
        if let Some((of, answer)) = &a.finding {
            match answer.try_recv() {
                Ok(found) => (a.at, a.of, a.finding) = (found, Some(*of), None),
                Err(mpsc::TryRecvError::Disconnected) => (a.of, a.finding) = (Some(*of), None),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if a.of == Some(key) || a.finding.is_some() {
            return a.finding.is_some();
        }
        let (tx, rx) = mpsc::channel();
        let (session, again, clip) = (self.engine.session_arc(), ctx.clone(), clip.id);
        let find = move || {
            let found = soundcraft_engine::cmd::warp::attacks_of(&session, clip, sensitivity / 100.0).unwrap_or_default();
            let _ = tx.send(found);
            again.request_repaint();
        };
        if std::thread::Builder::new().name("attacks".into()).spawn(find).is_ok() {
            self.audio_editor.attacks.finding = Some((key, rx));
        }
        true
    }

    /// Puts the cursor on the next attack, or the one before it.
    fn step_attack(&mut self, back: bool) {
        let Some((track, clip)) = self.edited_clip() else { return };
        let now = self.selected_sound(track, &clip).map_or(clip.start, |s| s.0) - clip.start;
        let at = self.audio_editor.attacks_now();
        let next = if back {
            at.iter().rev().find(|a| **a < now).copied().or(Some(0))
        } else {
            at.iter().find(|a| **a > now).copied().or(Some(clip.length))
        };
        if let Some(next) = next {
            self.select_sound(track, clip.start + next, clip.start + next);
            self.audio_editor.view.reveal((clip.start + next) as f64);
        }
    }

    fn snapped(&self, clip: &Clip, at: Samples, landed: bool) -> Samples {
        let s = self.engine.session();
        let mut at = at;
        if self.audio_editor.to_grid {
            // Ten points near a line, as the Edit window's magnet.
            let line = s.snap_to_grid_excluding(at, &[]);
            if (line - at).abs() as f64 <= 10.0 * self.audio_editor.view.samples_per_point(clip) {
                return line.clamp(clip.start, clip.end());
            }
            at = at.max(0);
        }
        let inside = at.clamp(clip.start, clip.end());
        if landed && self.audio_editor.to_zero && inside != clip.start && inside != clip.end() {
            return soundcraft_engine::cmd::audio_edit::zero_crossing(s, clip.id, inside);
        }
        inside
    }
}

/// `ui.audio_editor`: `{clip?, close?: true, view?: [from, to] (session positions), height?: the waveform's zoom, tool?: select |
/// volume | warp, grid?: bool, zero?: bool, method?: rhythmic | monophonic | polyphonic, do?: cut | copy | paste | mix | delete | silence | align | stretch | unwarp}` opens the editor on a clip
/// (default: the selected one, unless one is open) and works in it. Returns `{clip, busy, method, view, height, selection, attacks, said}`.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if p.get("close").and_then(Value::as_bool) == Some(true) {
        app.audio_editor.open = false;
        return Ok(json!({"clip": null}));
    }
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId);
    if clip.is_some() || !app.audio_editor.open {
        app.open_audio_editor(clip)?;
    }
    if let Some([from, to]) = p.get("view").and_then(Value::as_array).map(Vec::as_slice) {
        let (from, to) = from.as_f64().zip(to.as_f64()).filter(|(a, b)| a < b).ok_or("`view` must be two positions in order")?;
        app.audio_editor.view.show(from, to);
    }
    if let Some(high) = p.get("height").and_then(Value::as_f64) {
        app.audio_editor.view.set_height(high as f32);
    }
    app.audio_editor.tool = match p.get("tool").and_then(Value::as_str) {
        None => app.audio_editor.tool,
        Some("select") => Tool::Select,
        Some("volume") => Tool::Volume,
        Some("warp") => Tool::Warp,
        Some(_) => return Err("`tool` must be select, volume or warp".into()),
    };
    for (key, on) in [("grid", &mut app.audio_editor.to_grid), ("zero", &mut app.audio_editor.to_zero)] {
        *on = p.get(key).and_then(Value::as_bool).unwrap_or(*on);
    }
    if let Some(method) = p.get("method").and_then(Value::as_str) {
        let method = Method::from_id(method).ok_or("`method` must be rhythmic, monophonic or polyphonic")?;
        if let Some((_, clip)) = app.edited_clip() {
            app.follow_warp(clip.id);
            app.set_method(clip.id, method);
        }
    }
    match p.get("do").and_then(Value::as_str) {
        None => {}
        Some("cut") => app.cut_sound(true),
        Some("copy") => app.copy_sound(),
        Some("paste") => app.paste_sound(false),
        Some("mix") => app.paste_sound(true),
        Some("delete") => app.cut_sound(false),
        Some("silence") => drop(app.edit_sound("clip.audio_process", false, json!({"process": "silence"}))),
        Some("align") => app.align_sound(),
        Some("stretch") => app.stretch_to_grid(),
        Some("unwarp") => app.remove_warp(),
        Some(_) => return Err("`do` must be cut, copy, paste, mix, delete, silence, align, stretch or unwarp".into()),
    }
    let Some((track, clip)) = app.edited_clip() else { return Ok(json!({"clip": null})) };
    let selection = app.selected_sound(track, &clip).map(|(a, b)| [a, b]);
    app.follow_warp(clip.id);
    let ed = &app.audio_editor;
    let (from, to) = ed.view.shown(&clip);
    Ok(json!({
        "clip": clip.id.0, "busy": ed.making.is_some(), "method": ed.method().id(), "view": [from, to], "height": ed.view.height(), "selection": selection,
        "attacks": ed.attacks.at.len(), "points": ed.warp.as_ref().map_or(0, |w| w.points.len().saturating_sub(2)), "said": ed.said,
    }))
}

/// Whether the clip's file is there to be drawn.
fn is_online(app: &SoundApp, clip: &Clip) -> bool {
    matches!(clip.content, ClipContent::Audio { source, .. } if app.engine.session().pool.get(source).is_some())
}
