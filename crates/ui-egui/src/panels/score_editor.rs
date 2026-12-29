//! The Score Editor: MIDI tracks as an engraved score, in a window of its own, where notes are put, moved and removed.
//!
//! The notes are the tracks' MIDI notes: the page is laid out again after every change, wherever it was made, and every edit is
//! an engine command, so it undoes like any other. A thread of its own engraves ([`worker`]), so nothing waits for it.

mod keys;
mod sheet;
mod toolbar;
mod worker;

use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use egui::{TextureHandle, Ui};
use serde_json::{Value, json};
use soundcraft_engine::score::{Head, NoteRef, Score, ScoreSetup, UNIT, layout, musicxml};
use soundcraft_engrave::{Page, Paper};
use soundcraft_model::{Session, TrackId};
use std::collections::HashMap;
use std::sync::{Arc, Weak};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Tool {
    #[default]
    Select,
    Write,
    Erase,
}

/// What a page shows at one place: the note or rest with one id.
#[derive(Debug, Clone)]
struct Place {
    part: usize,
    staff: usize,
    bar: usize,
    /// In score units.
    start: i64,
    length: i64,
    head: Option<Head>,
}

/// A page and its picture.
struct Drawn {
    page: Arc<Page>,
    /// Each measure on it: places in time, and across the page.
    bars: Vec<(usize, Vec<(i64, f32)>)>,
    picture: Option<TextureHandle>,
    /// The width it was last asked to be drawn at, in pixels.
    asked: u32,
}

/// A score that was engraved.
#[derive(Default)]
struct Shown {
    number: u64,
    score: Score,
    places: HashMap<String, Place>,
    pages: Vec<Option<Drawn>>,
    /// How many pages there are is known.
    laid: bool,
}

pub(crate) struct ScoreEditor {
    worker: Option<worker::Worker>,
    /// It couldn't be started, or this is the web build.
    absent: bool,
    seen: Weak<Session>,
    scope: Vec<TrackId>,
    xml: String,
    number: u64,
    shown: Shown,
    /// The one being engraved, which takes its place once what is in sight is drawn.
    next: Option<Shown>,
    in_sight: std::ops::Range<usize>,
    pub(crate) tool: Tool,
    /// 1 for a whole note to 32.
    part: u32,
    dotted: bool,
    triplet: bool,
    /// The sign the next notes written have, whatever the key.
    sign: Option<i8>,
    all: bool,
    zoom: f32,
    follow: bool,
    pub(crate) selected: Vec<NoteRef>,
    drag: Option<sheet::Drag>,
    /// Where notes typed on the keyboard go: a track, a staff and score units.
    caret: Option<(TrackId, usize, i64)>,
    last_pitch: u8,
    come_forward: bool,
    /// Where the first page is on the screen, and how large.
    origin: Option<(egui::Pos2, f32)>,
}

impl Default for ScoreEditor {
    fn default() -> Self {
        Self {
            worker: None,
            absent: false,
            seen: Weak::new(),
            scope: Vec::new(),
            xml: String::new(),
            number: 0,
            shown: Shown::default(),
            next: None,
            in_sight: 0..1,
            tool: Tool::Select,
            part: 4,
            dotted: false,
            triplet: false,
            sign: None,
            all: false,
            zoom: 1.0,
            follow: true,
            selected: Vec::new(),
            drag: None,
            caret: None,
            last_pitch: 67,
            come_forward: false,
            origin: None,
        }
    }
}

impl ScoreEditor {
    /// The chosen value, in score units.
    fn length(&self) -> i64 {
        let whole = 4 * soundcraft_engine::score::QUARTER / i64::from(self.part.max(1));
        if self.triplet {
            whole * 2 / 3
        } else if self.dotted {
            whole * 3 / 2
        } else {
            whole
        }
    }

    /// Whether what is on the page is the session as it is.
    fn settled(&self) -> bool {
        self.shown.number == self.number && self.next.is_none()
    }
}

pub(crate) fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.score_editor")
}

pub(crate) fn pass_is_own(app: &SoundApp) -> bool {
    app.docking_context.as_ref().is_some_and(|ctx| ctx.viewport_id() == viewport())
}

/// Whether a key pressed now is this window's. Where windows are shown inside the main one, that is so whenever it is open.
pub(crate) fn has_keys(app: &SoundApp) -> bool {
    app.ui.show_score && (pass_is_own(app) || app.docking_context.as_ref().is_some_and(egui::Context::embed_viewports))
}

pub(crate) use keys::handle as handle_keys;

impl SoundApp {
    /// Where the Score Editor's first page has its notes, and how far apart two lines are, once it shows the session as it is.
    pub fn score_places(&self) -> Option<(Vec<egui::Pos2>, f32)> {
        sheet::places(&self.score)
    }
}

/// Runs a command and says what went wrong. The selection follows the notes. Changes with the same `gesture` are one step to undo.
fn run(app: &mut SoundApp, id: &str, p: &Value, gesture: Option<&str>) -> Option<Value> {
    let done = match gesture {
        Some(g) => app.engine.execute_merged(id, p, &format!("score:{g}")).map_err(|e| e.to_string()),
        None => app.run(id, p.clone()),
    };
    match done {
        Ok(reply) => {
            follow(&mut app.score.selected, &reply);
            Some(reply)
        }
        Err(e) => {
            app.ui.say(crate::localization::error_text(&e));
            None
        }
    }
}

/// Notes keep being the ones they were when a command puts others before them.
fn follow(selected: &mut Vec<NoteRef>, reply: &Value) {
    for map in reply.get("note_map").and_then(Value::as_array).into_iter().flatten() {
        let clip = map["clip"].as_u64();
        selected.retain_mut(|n| {
            if Some(n.clip.0) != clip {
                return true;
            }
            let to = map["new_of"].get(n.index).and_then(Value::as_u64);
            if let Some(to) = to {
                n.index = to as usize;
            }
            to.is_some()
        });
    }
}

/// Runs `id` on the selected notes of every clip, as one step.
fn on_selected(app: &mut SoundApp, id: &str, p: &Value) {
    let clips = soundcraft_engine::cmd::score::by_clip(&app.score.selected);
    for (clip, indices) in clips {
        let mut p = p.clone();
        p["clip"] = json!(clip.0);
        p["indices"] = json!(indices);
        run(app, id, &p, Some("selected"));
    }
    app.engine.end_merge();
}

/// The tracks on the page: the selected MIDI tracks; none stands for all of them.
fn scope(app: &SoundApp) -> Vec<TrackId> {
    let s = app.engine.session();
    if app.score.all {
        return Vec::new();
    }
    let mut on: Vec<TrackId> = s.tracks.iter().filter(|t| t.kind.is_midi() && s.edit.selected_tracks.contains(&t.id)).map(|t| t.id).collect();
    if on.is_empty()
        && let Some((track, _)) = crate::midi_editor::target_clip(app).and_then(|c| s.find_clip(c))
    {
        on.push(track);
    }
    on
}

/// Has the score engraved again when the session, or what of it is shown, has changed.
fn refresh(app: &mut SoundApp, ctx: &egui::Context) {
    let s = app.engine.session_arc();
    let scope = scope(app);
    let ed = &mut app.score;
    if ed.worker.is_none() && !ed.absent {
        ed.worker = worker::Worker::start(ctx.clone());
        ed.absent = ed.worker.is_none();
    }
    if std::ptr::eq(ed.seen.as_ptr(), Arc::as_ptr(&s)) && scope == ed.scope && ed.number > 0 {
        return;
    }
    ed.seen = Arc::downgrade(&s);
    let setup = ScoreSetup::from_session(&s);
    let score = layout(&s, &scope, &setup);
    ed.scope = scope;
    ed.selected.retain(|n| note(&s, *n).is_some());
    let xml = musicxml(&score, &setup);
    if xml == ed.xml && ed.number > 0 {
        return;
    }
    ed.number += 1;
    let places = places(&score);
    ed.next = Some(Shown { number: ed.number, laid: score.parts.is_empty(), score, places, pages: Vec::new() });
    if let Some(w) = &ed.worker {
        w.engrave(ed.number, xml.clone(), Paper::A4);
    }
    ed.xml = xml;
}

pub(super) fn note(s: &Session, n: NoteRef) -> Option<soundcraft_midi::Note> {
    let soundcraft_model::ClipContent::Midi { sequence } = &s.find_clip(n.clip)?.1.content else { return None };
    sequence.notes.get(n.index).copied()
}

fn places(score: &Score) -> HashMap<String, Place> {
    let mut all = HashMap::new();
    for (part, p) in score.parts.iter().enumerate() {
        for (bar, voices) in p.measures.iter().enumerate() {
            for v in voices {
                for i in &v.items {
                    let place = Place { part, staff: v.staff, bar, start: i.start, length: i.length, head: None };
                    if i.heads.is_empty() {
                        all.insert(format!("t{}-{}", p.track.0, i.id), place);
                    } else {
                        all.extend(i.heads.iter().map(|h| (h.id.clone(), Place { head: Some(h.clone()), ..place.clone() })));
                    }
                }
            }
        }
    }
    all
}

/// Takes what the thread has done.
fn receive(app: &mut SoundApp, ctx: &egui::Context) {
    let ed = &mut app.score;
    let Some(w) = &ed.worker else { return };
    for done in w.done() {
        let number = done.number();
        let Some(shown) = [Some(&mut ed.shown), ed.next.as_mut()].into_iter().flatten().find(|s| s.number == number) else { continue };
        match done {
            worker::Done::Laid { pages, .. } => {
                shown.laid = true;
                shown.pages = (0..pages).map(|_| None).collect();
            }
            worker::Done::Page { n, page, .. } => {
                let bars = sheet::bars(&page, shown);
                if let Some(at) = shown.pages.get_mut(n) {
                    *at = Some(Drawn { page, bars, picture: None, asked: 0 });
                }
            }
            worker::Done::Picture { n, size, dots, .. } => {
                if let Some(Some(p)) = shown.pages.get_mut(n) {
                    let image = egui::ColorImage::new(size, dots.into_iter().map(egui::Color32::from_black_alpha).collect());
                    p.picture = Some(ctx.load_texture("score page", image, egui::TextureOptions::LINEAR));
                }
            }
        }
    }
    // The new page takes the old one's place in one go.
    let ready = |s: &Shown| {
        s.laid && ed.in_sight.clone().filter(|n| *n < s.pages.len()).all(|n| matches!(s.pages.get(n), Some(Some(p)) if p.picture.is_some()))
    };
    if ed.next.as_ref().is_some_and(ready)
        && let Some(next) = ed.next.take()
    {
        ed.shown = next;
    }
}

/// `window.score`: `{value?: bool}` opens or closes it (toggles when omitted).
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    app.ui.show_score = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.show_score);
    app.score.come_forward = app.ui.show_score;
    Ok(json!({"value": app.ui.show_score}))
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.ui.show_score {
        if app.score.number > 0 {
            app.score = ScoreEditor { zoom: app.score.zoom, all: app.score.all, follow: app.score.follow, ..Default::default() };
        }
        return;
    }
    let title = format!("{}  —  {}", app.engine.session().name, text("Score Editor"));
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1120.0, 860.0]).with_min_inner_size([640.0, 420.0]);
    let held = app.ui.show_search || crate::framework::modal_open(ctx);
    ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        let native = class != egui::ViewportClass::EmbeddedWindow;
        let dialog = crate::mix_window::dialog_in_main(app);
        if native {
            crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
            app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
            app.end_step_at_new_gesture(ui.ctx());
            if !held {
                crate::shortcuts::handle(app, ui.ctx());
            }
        }
        if std::mem::take(&mut app.score.come_forward) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        contents(app, ui);
        if native {
            app.text_focused_in_other_window |= ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
            // A dialog asked for here opens in the main window.
            if !dialog && crate::mix_window::dialog_in_main(app) {
                ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
            }
        }
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            app.ui.show_score = false;
        }
    });
}

fn contents(app: &mut SoundApp, ui: &mut Ui) {
    refresh(app, ui.ctx());
    receive(app, ui.ctx());
    let t = Tokens::current();
    let bar = egui::Frame::NONE.fill(t.toolbar_bg).inner_margin(egui::Margin::symmetric(8, 4));
    egui::Panel::top("score_tools").exact_size(36.0).frame(bar).show(ui, |ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| toolbar::tools(app, ui)));
    });
    egui::Panel::top("score_setup").exact_size(32.0).frame(bar).show(ui, |ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| toolbar::setup(app, ui)));
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel_bg)).show(ui, |ui| {
        let message = if app.score.absent {
            "The score can't be engraved here"
        } else if app.score.settled() && app.score.shown.score.parts.is_empty() {
            "Select a MIDI clip or MIDI track."
        } else {
            sheet::show(app, ui);
            return;
        };
        ui.centered_and_justified(|ui| ui.label(text(message)));
    });
}

/// Units as the engine's ticks.
fn ticks(units: i64) -> i64 {
    units * UNIT
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_model::ClipId;

    #[test]
    fn selected_notes_are_followed() {
        let n = |clip, index| NoteRef { clip: ClipId(clip), index };
        let mut on = vec![n(1, 0), n(1, 2), n(2, 0)];
        follow(&mut on, &json!({"note_map": [{"clip": 1, "new_of": [3, 0, null]}]}));
        assert_eq!(on, [n(1, 3), n(2, 0)]);
        follow(&mut on, &json!({}));
        assert_eq!(on.len(), 2);
    }

    #[test]
    fn values_have_their_lengths() {
        let mut e = ScoreEditor { part: 8, ..Default::default() };
        assert_eq!(ticks(e.length()), 480);
        e.dotted = true;
        assert_eq!(ticks(e.length()), 720);
        e.triplet = true;
        assert_eq!(ticks(e.length()), 320);
    }
}
