//! The Audio Editor: one audio clip's waveform, large, in a window of its own, to edit the sound inside it. It works on the
//! session itself: the selection is the Edit window's, each edit is one undo step, and playback is the transport's.

mod pointer;
mod view;
pub(crate) mod window;

use crate::SoundApp;
use crate::localization::text;
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, FadeShape, SourceId, TrackId};
use soundcraft_time::Samples;
use std::sync::mpsc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Select,
    /// Points on the clip's gain line.
    Volume,
}

/// What the attacks shown were found in: the sound the clip plays, and how sensitively.
type Heard = (Option<SourceId>, Samples, Samples, u32);

#[derive(Default)]
struct Attacks {
    of: Option<Heard>,
    /// From the start of the clip.
    at: Vec<Samples>,
    finding: Option<(Heard, mpsc::Receiver<Vec<Samples>>)>,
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
    show_attacks: bool,
    sensitivity: f64,
    strength: f64,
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
            show_attacks: true,
            sensitivity: 50.0,
            strength: 100.0,
            gain: -6.0,
            silence: 0.5,
            shape: FadeShape::Linear,
            said: None,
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
            let said =
                crate::localized_format!("{n} attacks were put on the grid; the clip is now in {m} parts.", n = done["moved"], m = done["pieces"]);
            self.ui.say(said.clone());
            self.audio_editor.said = Some(said);
        }
    }

    /// Keeps the attacks of the clip shown, looking for them off the UI thread. True while it does.
    fn follow_attacks(&mut self, ctx: &egui::Context, track: TrackId, clip: &Clip) -> bool {
        let sensitivity = self.audio_editor.sensitivity;
        let key = (clip.source(), clip.source_offset(), clip.length, sensitivity.round() as u32);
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
        let (session, again, clip) = (self.engine.session_arc(), ctx.clone(), clip.clone());
        let find = move || {
            let found = soundcraft_engine::cmd::beats::attacks_in(&session, track, &clip, sensitivity / 100.0).unwrap_or_default();
            let _ = tx.send(found.into_iter().map(|at| at - clip.start).collect());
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
        let at = &self.audio_editor.attacks.at;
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
        let at = if self.audio_editor.to_grid { s.snap_to_grid_excluding(at, &[]) } else { at };
        let inside = at.clamp(clip.start, clip.end());
        if landed && self.audio_editor.to_zero && inside != clip.start && inside != clip.end() {
            return soundcraft_engine::cmd::audio_edit::zero_crossing(s, clip.id, inside);
        }
        inside
    }
}

/// `ui.audio_editor`: `{clip?, close?: true, view?: [from, to] (session positions), height?: the waveform's zoom, tool?: select |
/// volume, grid?: bool, zero?: bool, do?: cut | copy | paste | mix | delete | silence | align}` opens the editor on a clip
/// (default: the selected one, unless one is open) and works in it. Returns `{clip, view, height, selection, attacks, said}`.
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
        Some(_) => return Err("`tool` must be select or volume".into()),
    };
    for (key, on) in [("grid", &mut app.audio_editor.to_grid), ("zero", &mut app.audio_editor.to_zero)] {
        *on = p.get(key).and_then(Value::as_bool).unwrap_or(*on);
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
        Some(_) => return Err("`do` must be cut, copy, paste, mix, delete, silence or align".into()),
    }
    let Some((track, clip)) = app.edited_clip() else { return Ok(json!({"clip": null})) };
    let selection = app.selected_sound(track, &clip).map(|(a, b)| [a, b]);
    let ed = &app.audio_editor;
    let (from, to) = ed.view.shown(&clip);
    Ok(json!({
        "clip": clip.id.0, "view": [from, to], "height": ed.view.height(), "selection": selection,
        "attacks": ed.attacks.at.len(), "said": ed.said,
    }))
}

/// Whether the clip's file is there to be drawn.
fn is_online(app: &SoundApp, clip: &Clip) -> bool {
    matches!(clip.content, ClipContent::Audio { source, .. } if app.engine.session().pool.get(source).is_some())
}
