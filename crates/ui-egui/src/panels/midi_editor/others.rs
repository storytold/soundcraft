//! Several clips in the editor's own window: the MIDI clips selected in the Edit window, and those of the tracks shown with
//! them. One is being edited; a press on another's note goes on in that clip. Notes chosen in several clips are moved and
//! changed together, as one undo step.

use super::{Roll, audition, clip_notes, say_error, target_clip};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::regular;
use egui::{Align2, Color32, Rect, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{MidiEditorTool, midi_reference_tracks};
use soundcraft_midi::Note;
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::Range;
use std::collections::BTreeMap;

/// The most clips shown at once.
const MOST: usize = 128;
const STEP: &str = "midi-several-clips";

/// Notes chosen in a clip that isn't the one being edited: their places, and what they were, which tells whether something
/// else changed them since.
#[derive(Debug, Clone, Default)]
struct Chosen {
    indices: Vec<usize>,
    notes: Vec<Note>,
}

#[derive(Debug, Clone, Default)]
pub struct Others {
    shown: Vec<ClipId>,
    chosen: BTreeMap<ClipId, Chosen>,
    /// When several MIDI clips were last selected, and which: a double-click on one of them selects it alone first.
    many: Option<(f64, Vec<ClipId>)>,
    /// A Shift press on another clip's note is being held: the roll leaves it alone.
    taken: bool,
    /// The length in ticks of all that is shown.
    pub(super) view_len: i64,
}

fn is_midi(c: &Clip) -> bool {
    matches!(c.content, ClipContent::Midi { .. })
}

fn midi_selected(s: &Session) -> Vec<ClipId> {
    s.edit.selected_clips.iter().copied().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| is_midi(c))).collect()
}

impl Others {
    /// Which clips are shown with `cid`, and which of the notes chosen in them are still there.
    pub(super) fn look(&mut self, s: &Session, cid: ClipId, on: bool) {
        self.shown.clear();
        if on {
            let selected = midi_selected(s);
            let reach = selected
                .iter()
                .filter_map(|id| s.find_clip(*id))
                .map(|(_, c)| c.range())
                .reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)));
            let reach = reach.or_else(|| s.find_clip(cid).map(|(_, c)| c.range()));
            self.shown.extend(selected.iter().copied().filter(|id| *id != cid).take(MOST));
            let tracks = midi_reference_tracks(s).into_iter().filter_map(|t| s.track(t));
            let beside = tracks.flat_map(|t| t.clips()).filter(|c| is_midi(c) && reach.is_some_and(|r| c.range().overlaps(&r)));
            for id in beside.map(|c| c.id) {
                if self.shown.len() < MOST && id != cid && !self.shown.contains(&id) {
                    self.shown.push(id);
                }
            }
        }
        let shown = &self.shown;
        self.chosen.retain(|id, c| {
            let notes = clip_notes(s, *id).unwrap_or(&[]);
            shown.contains(id) && !c.indices.is_empty() && c.indices.iter().zip(&c.notes).all(|(i, n)| notes.get(*i) == Some(n))
        });
    }

    /// Where the selected clips begin and how long they are together, in ticks from the start of the edited one, which begins
    /// at `base` and is `len` long.
    pub(super) fn span(&self, s: &Session, (base, len): (i64, i64)) -> (i64, i64) {
        let ticks = |at| s.tempo.samples_to_ticks(at, s.sample_rate) - base;
        let selected = self.shown.iter().filter(|id| s.edit.selected_clips.contains(id)).filter_map(|id| s.find_clip(*id));
        let (from, to) = selected.fold((0, len), |(a, b), (_, c)| (a.min(ticks(c.start)), b.max(ticks(c.end()))));
        (from, (to - from).max(1))
    }

    pub(super) fn none_chosen(&self) -> bool {
        self.chosen.is_empty()
    }

    pub(super) fn count(&self) -> usize {
        self.chosen.values().map(|c| c.indices.len()).sum()
    }

    pub(super) fn any_shown(&self) -> bool {
        !self.shown.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.chosen.clear();
    }

    fn choose(&mut self, s: &Session, id: ClipId, mut indices: Vec<usize>) {
        indices.sort_unstable();
        indices.dedup();
        let notes: Vec<Note> = clip_notes(s, id).map_or_else(Vec::new, |all| indices.iter().filter_map(|i| all.get(*i).copied()).collect());
        if indices.is_empty() || notes.len() != indices.len() {
            self.chosen.remove(&id);
        } else {
            self.chosen.insert(id, Chosen { indices, notes });
        }
    }
}

/// Every frame, also while the window is closed: remembers a selection of several clips.
pub(super) fn remember(app: &mut SoundApp) {
    let s = app.engine.session();
    if s.edit.selected_clips.len() > 1 {
        let many = midi_selected(s);
        if many.len() > 1 {
            app.midi.others.many = Some((app.uptime, many));
        }
    }
}

/// `clicked` was double-clicked: the clips selected together with it just before are opened with it.
pub(super) fn open_with(app: &mut SoundApp, clicked: ClipId) {
    let Some((when, many)) = app.midi.others.many.take() else { return };
    if app.uptime - when < 1.2 && many.contains(&clicked) {
        let _ = app.run("edit.select", json!({"clips": many.iter().map(|c| c.0).collect::<Vec<_>>()}));
        app.midi.switch_clip(clicked);
    }
}

/// The ticks from the edited clip's start, `base`, to that of `clip`.
fn offset(s: &Session, base: i64, clip: &Clip) -> i64 {
    s.tempo.samples_to_ticks(clip.start, s.sample_rate) - base
}

/// Each other clip shown, its track's colour, its offset and its notes.
fn each<'a>(app: &SoundApp, s: &'a Session, base: i64) -> Vec<(ClipId, [u8; 3], i64, &'a Clip, &'a [Note])> {
    let clip = |id: &ClipId| {
        let (t, c) = s.find_clip(*id)?;
        let ClipContent::Midi { sequence } = &c.content else { return None };
        Some((*id, s.track(t).map_or([120, 120, 200], |t| t.color), offset(s, base, c), c, sequence.notes.as_slice()))
    };
    app.midi.others.shown.iter().filter_map(clip).collect()
}

/// The ticks of a clip that its notes play in.
fn length(s: &Session, c: &Clip) -> i64 {
    s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate)
}

/// The other clips' notes, their ends and their names, behind the edited one.
pub(super) fn draw(app: &SoundApp, painter: &egui::Painter, g: &Roll<'_>, s: &Session, (cid, base): (ClipId, i64)) {
    let painter = &painter.with_clip_rect(g.roll.intersect(painter.clip_rect()));
    if !app.midi.others.any_shown() {
        return;
    }
    // Clips that begin together have their names one above the other.
    let mut named: Vec<i64> = Vec::new();
    let mut ends = |from: i64, len: i64, name: &str, ink: Color32| {
        let below = named.iter().filter(|f| **f == from).count() as f32;
        named.push(from);
        for tick in [from, from.saturating_add(len)] {
            let x = g.x_of(tick);
            painter.line_segment([pos2(x, g.roll.min.y), pos2(x, g.roll.max.y)], Stroke::new(1.0, ink.gamma_multiply(0.6)));
        }
        let at = pos2(g.x_of(from).max(g.roll.min.x) + 12.0, g.roll.max.y - 3.0 - below * 12.0);
        painter.text(at, Align2::LEFT_BOTTOM, name, regular(9.5), ink);
    };
    // A move under way takes the notes chosen here along.
    let by = app.midi.drag.as_ref().filter(|d| d.trim.is_none()).map(|d| (hold_back(app, earliest_of(g, &app.midi.selected, d.dx_ticks)), d.dy_semi));
    for (id, [r, gr, b], from, clip, notes) in each(app, s, base) {
        let color = Color32::from_rgb(r, gr, b);
        let len = length(s, clip);
        ends(from, len, &clip.name, color);
        let chosen = app.midi.others.chosen.get(&id).map_or(&[][..], |c| c.indices.as_slice());
        for (i, n) in notes.iter().enumerate().filter(|(_, n)| n.start < len) {
            let on = chosen.binary_search(&i).is_ok();
            let (dx, dy) = by.filter(|_| on).unwrap_or((0, 0));
            let pitch = (i64::from(n.pitch) + dy).clamp(0, 127) as i32;
            let r = g.note_rect(from + n.start + dx, n.length.min(len - n.start), pitch);
            if r.max.x < g.roll.min.x || r.min.x > g.roll.max.x || g.drums.is_some_and(|d| !d.has(n.pitch)) {
                continue;
            }
            let fill = if on { Color32::from_gray(225) } else { color.gamma_multiply(0.45) };
            g.draw_note(painter, r, fill, if on { Color32::BLACK } else { color });
        }
    }
    if let Some((_, c)) = s.find_clip(cid) {
        ends(0, g.len_ticks, &c.name, Color32::WHITE);
    }
}

fn earliest_of(g: &Roll<'_>, selected: &[usize], dx: i64) -> i64 {
    super::shared_delta(&g.sequence.notes, selected, dx)
}

/// `dx` ticks held back so that none of the notes chosen in the other clips goes before its clip.
pub(super) fn hold_back(app: &SoundApp, dx: i64) -> i64 {
    let first = app.midi.others.chosen.values().flat_map(|c| c.notes.iter().map(|n| n.start)).min();
    first.map_or(dx, |f| dx.max(f.saturating_neg().min(0)))
}

/// Edits `id` from now on, in the view as it is.
fn activate(app: &mut SoundApp, g: &Roll<'_>, cid: ClipId, id: ClipId) {
    let s = app.engine.session_arc();
    let start = |id| s.find_clip(id).map_or(0, |(_, c)| s.tempo.samples_to_ticks(c.start, s.sample_rate));
    let pad = if g.drums.is_some() { super::drums::PAD } else { 0.0 };
    let left_edge = start(cid) as f64 + f64::from(g.tick_at(g.roll.min.x + pad));
    if !s.edit.selected_clips.contains(&id) {
        // A clip of a track that is only shown: it joins those open.
        let mut all: Vec<u64> = midi_selected(&s).iter().map(|c| c.0).collect();
        all.push(id.0);
        let selected = app.run("edit.select", json!({"clips": all}));
        say_error(app, selected);
    }
    let kept = std::mem::take(&mut app.midi.others);
    let (zoom, scroll) = (app.midi.zoom.clone(), app.midi.scroll);
    app.midi.switch_clip(id);
    (app.midi.others, app.midi.zoom, app.midi.scroll, app.midi.centred) = (kept, zoom, scroll, Some(id));
    // What is in view stays where it is, also when more clips count now.
    let s = app.engine.session_arc();
    app.midi.others.look(&s, id, true);
    let len = s.find_clip(id).map_or(1, |(_, c)| length(&s, c));
    let (origin, view_len) = app.midi.others.span(&s, (start(id), len));
    app.midi.zoom.hold(g.px_per_tick, left_edge - (start(id) + origin) as f64, (g.roll.width() - pad, view_len));
}

/// A press on the roll that is another clip's: goes on in that clip or, with Shift, adds its note to those chosen. True
/// while the roll itself is to leave the pointer alone.
pub(super) fn press(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId) -> bool {
    if app.midi.others.taken {
        app.midi.others.taken = ui.input(|i| i.pointer.any_down());
        return true;
    }
    if !app.midi.others.any_shown() {
        return false;
    }
    let at = ui.input(|i| if i.pointer.primary_pressed() { i.pointer.interact_pos() } else { None });
    let Some(p) = at.filter(|p| g.roll.contains(*p) && ui.rect_contains_pointer(g.roll) && g.hit(*p).is_none()) else { return false };
    let s = app.engine.session_arc();
    let base = s.find_clip(cid).map_or(0, |(_, c)| s.tempo.samples_to_ticks(c.start, s.sample_rate));
    let clips = each(app, &s, base);
    let hit = clips.iter().find_map(|(id, _, from, _, notes)| {
        let i = notes.iter().rposition(|n| g.note_rect(from + n.start, n.length, i32::from(n.pitch)).contains(p))?;
        Some((*id, i, *notes.get(i)?))
    });
    if let Some((id, i, note)) = hit {
        let mut there = app.midi.others.chosen.get(&id).map_or_else(Vec::new, |c| c.indices.clone());
        if ui.input(|x| x.modifiers.shift) {
            if there.contains(&i) {
                there.retain(|j| *j != i);
            } else {
                there.push(i);
            }
            app.midi.others.choose(&s, id, there);
            app.midi.others.taken = true;
            return true;
        }
        let (mut here, among) = (app.midi.selected.clone(), there.contains(&i));
        activate(app, g, cid, id);
        if among {
            // One of the notes chosen: all of them stay so.
            here.sort_unstable();
            app.midi.others.choose(&s, cid, here);
            app.midi.others.chosen.remove(&id);
            app.midi.selected = there;
        } else {
            app.midi.others.clear();
            app.midi.selected = vec![i];
        }
        if let Some((track, _)) = s.find_clip(id) {
            app.midi.pressed = Some(note);
            audition::press(app, track, note.pitch, note.velocity);
        }
        return true;
    }
    // A note drawn where another clip is goes into that clip, the one on the same track first.
    let draws = matches!(MidiEditorTool::current(&s), MidiEditorTool::Draw | MidiEditorTool::Chord);
    let tick = g.tick_at(p.x) as i64;
    if !draws || (0..g.len_ticks).contains(&tick) {
        return false;
    }
    let track = |id| s.find_clip(id).map(|(t, _)| t);
    let under = clips.iter().filter(|(.., from, c, _)| (*from..from + length(&s, c)).contains(&tick)).map(|c| c.0);
    let Some(id) = under.min_by_key(|id| track(*id) != track(cid)) else { return false };
    activate(app, g, cid, id);
    app.midi.others.clear();
    true
}

/// A box over the roll was let go: takes the notes of the other clips in it too.
pub(super) fn select_in(app: &mut SoundApp, g: &Roll<'_>, cid: ClipId, band: Rect) {
    let s = app.engine.session_arc();
    let base = s.find_clip(cid).map_or(0, |(_, c)| s.tempo.samples_to_ticks(c.start, s.sample_rate));
    app.midi.others.clear();
    for (id, _, from, _, notes) in each(app, &s, base) {
        let inside = |n: &Note| g.note_rect(from + n.start, n.length, i32::from(n.pitch)).intersects(band);
        app.midi.others.choose(&s, id, notes.iter().enumerate().filter(|(_, n)| inside(n)).map(|(i, _)| i).collect());
    }
}

pub(super) fn select_all(app: &mut SoundApp) {
    let s = app.engine.session_arc();
    for id in app.midi.others.shown.clone() {
        let count = clip_notes(&s, id).map_or(0, <[Note]>::len);
        app.midi.others.choose(&s, id, (0..count).collect());
    }
}

/// Runs `command` on the other clips' chosen notes, as a part of the undo step `key`. What they are then is chosen.
pub(super) fn also(app: &mut SoundApp, command: &str, params: &Value, key: &str) {
    for (id, c) in std::mem::take(&mut app.midi.others.chosen) {
        let mut p = params.clone();
        p["indices"] = json!(c.indices);
        if p.get("clips").is_some() {
            p["clips"] = json!([id.0]);
        } else {
            p["clip"] = json!(id.0);
        }
        match app.engine.execute_merged(command, &p, key) {
            Ok(reply) => {
                let now = places(&reply, id, &c.indices);
                let s = app.engine.session_arc();
                app.midi.others.choose(&s, id, now);
            }
            Err(e) => app.show_command_error(command, &e),
        }
    }
}

/// Where a command's reply says the notes `indices` of `id` are.
fn places(reply: &Value, id: ClipId, indices: &[usize]) -> Vec<usize> {
    if let Ok(now) = serde_json::from_value::<Vec<usize>>(reply["indices"].clone()) {
        return now;
    }
    if let Ok(moved) = serde_json::from_value::<Vec<[usize; 2]>>(reply["moved"].clone()) {
        let to: BTreeMap<usize, usize> = moved.into_iter().map(|[a, b]| (a, b)).collect();
        return indices.iter().map(|i| to.get(i).copied().unwrap_or(*i)).collect();
    }
    let map = reply["note_map"].as_array().and_then(|m| m.iter().find(|m| m["clip"].as_u64() == Some(id.0)));
    let new_of = map.and_then(|m| serde_json::from_value::<Vec<Option<usize>>>(m["new_of"].clone()).ok()).unwrap_or_default();
    indices.iter().filter_map(|i| new_of.get(*i).copied().flatten()).collect()
}

/// Runs an edit of the edited clip's notes on those chosen in the other clips too, all as one undo step. Without any it runs
/// as it always did, with [`SoundApp::run`] when `followed`.
pub(super) fn everywhere(app: &mut SoundApp, cid: ClipId, followed: bool, command: &str, mut params: Value) -> Result<Value, String> {
    if app.midi.others.none_chosen() {
        return if followed { app.run(command, params) } else { app.run_note_edit(command, params) };
    }
    if command == "midi.notes_move"
        && let Some(dx) = params["ticks"].as_i64().filter(|dx| *dx < 0)
    {
        // All go as far as the one nearest to its clip's start can.
        let own = clip_notes(app.engine.session(), cid).unwrap_or(&[]);
        params["ticks"] = json!(hold_back(app, super::shared_delta(own, &app.midi.selected, dx)));
    }
    app.engine.end_merge();
    let some = params["indices"].as_array().is_some_and(|i| !i.is_empty());
    let done = if some {
        let was = app.midi.selected.clone();
        app.engine.execute_merged(command, &params, STEP).map(|mut reply| {
            reply["indices"] = json!(places(&reply, cid, &was));
            reply
        })
    } else {
        Ok(json!({"indices": []}))
    };
    let reply = match done {
        Ok(reply) => reply,
        Err(e) => {
            app.engine.end_merge();
            app.show_command_error(command, &e);
            return Err(e.to_string());
        }
    };
    also(app, command, &params, STEP);
    app.engine.end_merge();
    app.midi.selected = serde_json::from_value(reply["indices"].clone()).unwrap_or_default();
    Ok(reply)
}

/// The settings column's list of the clips shown: which one is edited, and the tracks shown with it.
pub(super) fn settings(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let s = app.engine.session_arc();
    let mut pick = None;
    let clips: Vec<ClipId> = std::iter::once(cid).chain(app.midi.others.shown.iter().copied()).collect();
    let mut rows: Vec<_> = clips.iter().filter_map(|id| s.find_clip(*id).map(|(t, c)| (s.track_index(t), c.start, *id, t, c))).collect();
    rows.sort_by_key(|r| (r.0, r.1));
    egui::ScrollArea::vertical().id_salt("midi_clips").max_height(130.0).show(ui, |ui| {
        for (_, _, id, track, clip) in rows {
            let (name, [r, g, b]) = s.track(track).map_or(("", [120, 120, 200]), |t| (t.name.as_str(), t.color));
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(vec2(9.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(Rect::from_center_size(dot.center(), vec2(9.0, 9.0)), 2.0, Color32::from_rgb(r, g, b));
                let label = if name == clip.name { name.to_string() } else { format!("{name} · {}", clip.name) };
                if ui.add(egui::Button::selectable(id == cid, label).truncate()).clicked() && id != cid {
                    pick = Some(id);
                }
            });
        }
    });
    if let Some(id) = pick {
        app.midi.others.clear();
        let mut all: Vec<u64> = midi_selected(&s).iter().map(|c| c.0).collect();
        if !all.contains(&id.0) {
            all.push(id.0);
            let done = app.run("edit.select", json!({"clips": all}));
            say_error(app, done);
        }
        app.midi.switch_clip(id);
    }
    let Some((own, _)) = s.find_clip(cid) else { return };
    if ui.button(text("Open the Whole Track")).on_hover_text(text("Shows every MIDI clip of this track together")).clicked() {
        let all: Vec<u64> = s.track(own).map_or(&[][..], |t| t.clips()).iter().filter(|c| is_midi(c)).map(|c| c.id.0).collect();
        let done = app.run("edit.select", json!({"clips": all}));
        say_error(app, done);
    }
    let shown = midi_reference_tracks(&s);
    let tracks: Vec<(TrackId, String)> = s.tracks.iter().filter(|t| t.kind.is_midi() && t.id != own).map(|t| (t.id, t.name.clone())).collect();
    ui.add_enabled_ui(!tracks.is_empty(), |ui| {
        ui.menu_button(text("Show Other Tracks…"), |ui| {
            for (id, name) in tracks {
                let mut on = shown.contains(&id);
                if ui.checkbox(&mut on, name).changed() {
                    let done = app.run("midi.reference_tracks", json!({"tracks": [id.0], "shown": on}));
                    say_error(app, done);
                }
            }
        });
    });
    debug_assert!(target_clip(app).is_some());
}
