//! Step Sequencer: rows of pitches by 16 steps per page for the target MIDI clip. Every edit goes through
//! `midi.step_set`; the grid is read with `midi.step_grid` (again only when the document changes).
//! Keyboard follows the WAI-ARIA grid pattern with one tab stop: arrows, Home/End and
//! PageUp/PageDown move focus, Space or Enter toggles a step.
use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Event, EventFilter, Id, Key, Modifiers, Rect, Role, Sense, Stroke, StrokeKind, WidgetInfo, pos2, vec2};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Steps shown at once. A page is a fixed run of steps, not a bar: the meter may differ from 4/4.
const PAGE: i64 = 16;
const CELL: f32 = 26.0;
const GAP: f32 = 3.0;
const BEAT_GAP: f32 = 7.0;
const NAME_WIDTH: f32 = 190.0;
const MARGIN: f32 = 4.0;
const VISIBLE_ROWS: f32 = 9.0;
const VELOCITY_STEP: i64 = 10;
/// Rows shown for an empty clip: a basic kit by General MIDI percussion key (bass drum, snare, clap,
/// low floor tom, closed and open hi-hat, low tom, crash cymbal), so a new pattern is ready to click.
const DEFAULT_ROWS: [u8; 8] = [36, 38, 39, 41, 42, 45, 46, 49];

/// The row label: the General MIDI percussion name with the note name, or the note name alone.
/// Names come from `soundcraft_midi`, as in the event list, and are not translated.
fn row_name(pitch: u8) -> String {
    match soundcraft_midi::gm_drum_name(pitch) {
        Some(name) => format!("{name} ({})", soundcraft_midi::note_name(pitch)),
        None => soundcraft_midi::note_name(pitch),
    }
}

/// Where the keyboard cursor is, kept between frames.
#[derive(Clone, Copy, PartialEq)]
struct Cursor {
    pitch: u8,
    step: i64,
}

#[derive(Clone, Copy)]
enum Move {
    Step(i64),
    Row(bool),
}

/// The grid of a clip as read from `midi.step_grid`, valid for one document revision.
#[derive(Clone)]
struct Grid {
    clip: u64,
    revision: u64,
    steps: i64,
    on: HashMap<(u8, i64), u8>,
}

fn cell_id(pitch: u8, step: i64) -> Id {
    Id::unique("step_grid_cell").with((pitch, step))
}

fn read_grid(app: &mut SoundApp, clip: u64) -> Result<Grid, String> {
    let g = app.engine.execute("midi.step_grid", &json!({"clip": clip})).map_err(|e| e.to_string())?;
    let mut on = HashMap::new();
    for row in g["rows"].as_array().into_iter().flatten() {
        let pitch = row["pitch"].as_u64().and_then(|p| u8::try_from(p).ok()).unwrap_or(0);
        for s in row["steps"].as_array().into_iter().flatten() {
            on.insert((pitch, s["step"].as_i64().unwrap_or(0)), s["velocity"].as_u64().and_then(|v| u8::try_from(v).ok()).unwrap_or(100));
        }
    }
    Ok(Grid { clip, revision: app.engine.revision, steps: g["steps"].as_i64().unwrap_or(0), on })
}

/// The grid for the document as it is now: reused until the document changes.
fn grid(app: &mut SoundApp, ctx: &egui::Context, clip: u64) -> Result<Grid, String> {
    let key = Id::unique("step_grid_cache");
    if let Some(g) = ctx.data(|d| d.get_temp::<Grid>(key)).filter(|g| g.clip == clip && g.revision == app.engine.revision) {
        return Ok(g);
    }
    let g = read_grid(app, clip)?;
    ctx.data_mut(|d| d.insert_temp(key, g.clone()));
    Ok(g)
}

/// The step the transport is on, while it plays: a step of the clip counts ticks from the clip start.
fn playing_step(app: &SoundApp, clip: soundcraft_model::ClipId, steps: i64) -> Option<i64> {
    if !app.is_playing() {
        return None;
    }
    let s = app.engine.session();
    let (_, c) = s.find_clip(clip)?;
    let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    let step = (tick(app.engine.transport.position) - tick(c.start)).div_euclid(soundcraft_time::TICKS_PER_QUARTER / 4);
    (0..steps).contains(&step).then_some(step)
}

pub(super) fn step_grid(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_step_grid;
    let return_id = Id::unique("step_grid_return_focus");
    if !open {
        ctx.data_mut(|d| d.remove::<Option<Id>>(return_id));
        return;
    }
    // The first frame of an open window remembers where focus was, so closing can put it back.
    let first = ctx.data(|d| d.get_temp::<Option<Id>>(return_id)).is_none();
    if first {
        let before = ctx.memory(|m| m.focused());
        ctx.data_mut(|d| d.insert_temp(return_id, before));
    }
    let mut close = false;
    egui::Window::new(crate::localization::text("Step Sequencer"))
        .id(Id::unique("Step Sequencer"))
        .open(&mut open)
        .default_size(vec2(NAME_WIDTH + 16.0 * (CELL + GAP) + 3.0 * BEAT_GAP + 40.0, 380.0))
        .show(ctx, |ui| close = body(app, ui, first));
    if close {
        open = false;
    }
    if !open {
        // If that widget is gone (the window was opened from a menu), focus stays nowhere in particular.
        if let Some(Some(id)) = ctx.data(|d| d.get_temp::<Option<Id>>(return_id)) {
            ctx.memory_mut(|m| m.request_focus(id));
        }
        ctx.data_mut(|d| d.remove::<Option<Id>>(return_id));
    }
    app.ui.show_step_grid = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui, first: bool) -> bool {
    let t = Tokens::current();
    let Some(clip) = crate::midi_editor::target_clip(app) else {
        ui.label(crate::localization::text("Select a MIDI clip."));
        return escape_with_nothing_to_focus(ui);
    };
    let ctx = ui.ctx().clone();
    let Grid { steps, on, .. } = match grid(app, &ctx, clip.0) {
        Ok(g) => g,
        Err(e) => {
            ui.label(crate::localization::error_text(&e));
            return escape_with_nothing_to_focus(ui);
        }
    };
    let (cursor_key, page_key, want_key) = (Id::unique("step_grid_cursor"), Id::unique("step_grid_page"), Id::unique("step_grid_want_focus"));
    let mut rows: Vec<u8> = DEFAULT_ROWS.iter().copied().chain(on.keys().map(|k| k.0)).collect();
    rows.sort_unstable();
    rows.dedup();
    let pages = (steps + PAGE - 1) / PAGE;
    let saved = ctx.data(|d| d.get_temp::<Cursor>(cursor_key));
    let mut cursor = saved.filter(|c| rows.contains(&c.pitch) && c.step < steps).unwrap_or(Cursor { pitch: rows[0], step: 0 });
    let mut page = ctx.data(|d| d.get_temp::<i64>(page_key)).unwrap_or(0).clamp(0, pages - 1);
    let mut want: Option<Id> = ctx.data(|d| d.get_temp::<Option<Id>>(want_key)).flatten();
    // The cursor cell went away (its row lost its last note, or the clip got shorter): keep the nearest cell,
    // and keep focus on the grid if it was on the old one, or the page would have no tab stop.
    if let Some(old) = saved.filter(|c| *c != cursor) {
        cursor = Cursor { pitch: rows.iter().copied().min_by_key(|p| p.abs_diff(old.pitch)).unwrap_or(rows[0]), step: old.step.min(steps - 1) };
        page = cursor.step / PAGE;
        let old_id = cell_id(old.pitch, old.step);
        if want == Some(old_id) || ctx.memory(|m| m.focused()) == Some(old_id) {
            want = Some(cell_id(cursor.pitch, cursor.step));
        }
    }
    if first {
        want = Some(cell_id(cursor.pitch, cursor.step));
        page = cursor.step / PAGE;
    }
    let mut close = false;
    let mut toggle: Option<(Cursor, bool)> = None;
    let mut velocity_delta = 0;
    let mut inside_focus = false;

    let before = page;
    ui.horizontal(|ui| {
        let previous = ui.add_enabled(page > 0, egui::Button::new(crate::localization::text("Previous steps")));
        if previous.clicked() {
            page -= 1;
        }
        let from = page * PAGE + 1;
        let to = ((page + 1) * PAGE).min(steps);
        ui.label(crate::localized_format!("Steps {from}–{to} of {steps}", from = from, to = to, steps = steps));
        let next = ui.add_enabled(page + 1 < pages, egui::Button::new(crate::localization::text("Next steps")));
        if next.clicked() {
            page += 1;
        }
        inside_focus |= previous.has_focus() || next.has_focus();
    });
    if page != before {
        // The cursor goes with the page, so the grid keeps a cell to Tab into.
        cursor.step = (page * PAGE + cursor.step % PAGE).min(steps - 1);
        // A button that has just turned off cannot keep focus: hand it to the cell.
        if page == 0 || page + 1 >= pages {
            want = Some(cell_id(cursor.pitch, cursor.step));
        }
    }
    // No repaint request here: while it plays the app already repaints at the meter rate (#207).
    let now = playing_step(app, clip, steps);

    let first_step = page * PAGE;
    let count = (steps - first_step).min(PAGE);
    let x_of = |i: i64| MARGIN + NAME_WIDTH + i as f32 * (CELL + GAP) + (i / 4) as f32 * BEAT_GAP;
    let width = x_of(PAGE) + MARGIN;
    // Step numbers stay put while the rows scroll. The playing step is bold and carries a triangle in the playhead colour.
    let (header, _) = ui.allocate_exact_size(vec2(width, CELL), Sense::hover());
    for i in 0..count {
        let n = first_step + i;
        let x = header.min.x + x_of(i) + CELL / 2.0;
        let playing = now == Some(n);
        ui.painter().text(
            pos2(x, header.min.y + CELL / 2.0 - 2.0),
            Align2::CENTER_CENTER,
            (n + 1).to_string(),
            if playing { bold(11.0) } else { regular(11.0) },
            t.text,
        );
        if playing {
            let p = pos2(x, header.min.y + CELL - 2.0);
            ui.painter().add(egui::Shape::convex_polygon(vec![p + vec2(-4.0, -5.0), p + vec2(4.0, -5.0), p], t.playhead, Stroke::NONE));
        }
    }

    let mut ring: Option<Rect> = None;
    egui::ScrollArea::vertical().max_height((CELL + GAP) * VISIBLE_ROWS + MARGIN * 2.0).auto_shrink([false, true]).show(ui, |ui| {
        let (area, _) = ui.allocate_exact_size(vec2(width, (CELL + GAP) * rows.len() as f32 + MARGIN * 2.0), Sense::hover());
        for (r, &pitch) in rows.iter().enumerate() {
            let y = area.min.y + MARGIN + (CELL + GAP) * r as f32;
            let name = row_name(pitch);
            ui.painter().text(pos2(area.min.x + MARGIN + NAME_WIDTH - 8.0, y + CELL / 2.0), Align2::RIGHT_CENTER, &name, regular(12.0), t.text);
            for i in 0..count {
                let step = first_step + i;
                let rect = Rect::from_min_size(pos2(area.min.x + x_of(i), y), vec2(CELL, CELL));
                let id = cell_id(pitch, step);
                let here = Cursor { pitch, step };
                // One tab stop: only the cursor cell takes keyboard focus, the others still click.
                let sense = if here == cursor { Sense::click() } else { Sense::CLICK };
                let resp = ui.interact(rect, id, sense);
                let velocity = on.get(&(pitch, step)).copied();
                let label = crate::localized_format!("{row}, step {step}", row = name, step = step + 1);
                resp.widget_info(|| {
                    let mut info = WidgetInfo::selected(Role::Cell, true, velocity.is_some(), label.clone());
                    info.value = velocity.map(f64::from);
                    info
                });
                if now == Some(step) {
                    ctx.accesskit_node_builder(id, |n| n.set_description(crate::localization::text("Playing")));
                }
                if want == Some(id) {
                    resp.request_focus();
                    resp.scroll_to_me(None);
                    want = None;
                }
                if resp.has_focus() {
                    inside_focus = true;
                    ring = Some(rect);
                    ctx.memory_mut(|m| {
                        m.set_focus_lock_filter(id, EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: true })
                    });
                }
                if resp.clicked() {
                    cursor = here;
                    want = Some(id);
                    toggle = Some((here, velocity.is_some()));
                }
                paint_cell(ui, rect, velocity, now == Some(step), (step / 4) % 2 == 1, &t);
            }
        }
        // After every cell, so a neighbour never covers it.
        if let Some(r) = ring {
            ui.painter().rect_stroke(r.expand(2.0), 4.0, Stroke::new(2.0, t.accent), StrokeKind::Outside);
        }
    });

    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(crate::localization::text(
            "Arrow keys move, Space or Enter turns a step on or off, plus and minus change its velocity, Esc closes.",
        ))
        .small(),
    );

    // egui lets go of a focused widget on Escape before this code runs, so a button looks unfocused on that frame:
    // focus that was in the window last frame and is nowhere now counts too.
    let had_key = Id::unique("step_grid_had_focus");
    let had = ctx.data(|d| d.get_temp::<bool>(had_key)).unwrap_or(false);
    if inside_focus || (had && ctx.memory(|m| m.focused()).is_none()) {
        close = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    }
    ctx.data_mut(|d| d.insert_temp(had_key, inside_focus));
    let on_cell = ring.is_some();
    let mut mv = None;
    if on_cell {
        let keys = |ui: &egui::Ui, k: Key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        mv = if keys(ui, Key::ArrowLeft) {
            Some(Move::Step(-1))
        } else if keys(ui, Key::ArrowRight) {
            Some(Move::Step(1))
        } else if keys(ui, Key::ArrowUp) {
            Some(Move::Row(false))
        } else if keys(ui, Key::ArrowDown) {
            Some(Move::Row(true))
        } else if keys(ui, Key::Home) {
            Some(Move::Step(-steps))
        } else if keys(ui, Key::End) {
            Some(Move::Step(steps))
        } else if keys(ui, Key::PageUp) {
            Some(Move::Step(-PAGE))
        } else if keys(ui, Key::PageDown) {
            Some(Move::Step(PAGE))
        } else {
            None
        };
        // Plus and minus count with any Shift state (on many layouts plus is Shift and equals), but not with Ctrl, Alt or Command.
        let pressed = |keys: &[Key]| {
            ui.input(|i| {
                i.events.iter().any(
                    |e| matches!(e, Event::Key { key, pressed: true, modifiers, .. } if keys.contains(key) && !modifiers.command && !modifiers.ctrl && !modifiers.alt),
                )
            })
        };
        if pressed(&[Key::Plus, Key::Equals]) {
            velocity_delta = VELOCITY_STEP;
        } else if pressed(&[Key::Minus]) {
            velocity_delta = -VELOCITY_STEP;
        }
    }

    if let Some(m) = mv {
        let row = rows.iter().position(|p| *p == cursor.pitch).unwrap_or(0);
        match m {
            Move::Step(d) => cursor.step = (cursor.step + d).clamp(0, steps - 1),
            Move::Row(down) => cursor.pitch = rows[if down { (row + 1).min(rows.len() - 1) } else { row.saturating_sub(1) }],
        }
        page = cursor.step / PAGE;
        want = Some(cell_id(cursor.pitch, cursor.step));
    }
    if velocity_delta != 0
        && let Some(v) = on.get(&(cursor.pitch, cursor.step))
    {
        set_step(app, clip.0, cursor, true, Some((i64::from(*v) + velocity_delta).clamp(1, 127)));
    }
    if let Some((c, was_on)) = toggle {
        set_step(app, clip.0, c, !was_on, None);
    }
    ctx.data_mut(|d| {
        d.insert_temp(cursor_key, cursor);
        d.insert_temp(page_key, page);
        d.insert_temp(want_key, want);
    });
    close
}

/// With no grid there is nothing in the window to focus, so Escape closes it as it closes the Output window:
/// with nothing focused the runtime delivers it as the window's cancel, not as a key.
fn escape_with_nothing_to_focus(ui: &egui::Ui) -> bool {
    !egui::Popup::is_any_open(ui.ctx()) && crate::framework::escape_pressed(ui.ctx())
}

fn set_step(app: &mut SoundApp, clip: u64, c: Cursor, on: bool, velocity: Option<i64>) {
    let mut p = json!({"clip": clip, "pitch": c.pitch, "step": c.step, "on": on});
    if let Some(v) = velocity {
        p["velocity"] = Value::from(v);
    }
    let before = app.engine.session_arc();
    let _ = app.run("midi.step_set", p);
    // The piano roll selects notes by index, and a step edit can move them, as an undo can.
    crate::midi_editor::reconcile_note_history(app, &before);
}

fn paint_cell(ui: &egui::Ui, rect: Rect, velocity: Option<u8>, playing: bool, alt_beat: bool, t: &Tokens) {
    let p = ui.painter();
    p.rect_filled(rect, 3.0, if alt_beat { t.playlist_alt } else { t.playlist_bg });
    match velocity {
        Some(v) => {
            p.rect_filled(rect, 3.0, t.mode_on);
            p.rect_stroke(rect, 3.0, Stroke::new(1.0, t.text), StrokeKind::Inside);
            // Velocity as the height of a bar along the bottom edge, in the label colour.
            let h = (rect.height() - 6.0) * f32::from(v) / 127.0;
            p.rect_filled(
                Rect::from_min_max(pos2(rect.min.x + 4.0, rect.max.y - 3.0 - h), pos2(rect.max.x - 4.0, rect.max.y - 3.0)),
                1.0,
                t.mode_on_text,
            );
        }
        None => {
            p.rect_stroke(rect, 3.0, Stroke::new(1.0, t.text_dim), StrokeKind::Inside);
        }
    }
    if playing {
        p.rect_stroke(rect.expand(1.0), 3.0, Stroke::new(1.5, t.playhead), StrokeKind::Outside);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    fn ratio(a: Color32, b: Color32) -> f64 {
        let luminance = |c: Color32| {
            let lin = |v: u8| {
                let s = f64::from(v) / 255.0;
                if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Each pair touches in the painted grid: text and marks on the window, the cell's edge against
    /// the window and its own ground, the velocity bar on the on-step fill.
    #[test]
    fn grid_colours_meet_contrast_in_both_themes() {
        for (theme, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let pairs = [
                ("step numbers and row names on the window", t.text, t.panel_bg2, 4.5),
                ("off step edge on the window", t.text_dim, t.panel_bg2, 3.0),
                ("off step edge on its ground", t.text_dim, t.playlist_bg, 3.0),
                ("off step edge on the alternate ground", t.text_dim, t.playlist_alt, 3.0),
                ("on step edge on the window", t.text, t.panel_bg2, 3.0),
                ("velocity bar on the on step", t.mode_on_text, t.mode_on, 3.0),
                ("focus ring on the window", t.accent, t.panel_bg2, 3.0),
                ("playing step number on the window", t.text, t.panel_bg2, 4.5),
                ("playing step mark on the window", t.playhead, t.panel_bg2, 3.0),
            ];
            for (what, fg, bg, min) in pairs {
                let got = ratio(fg, bg);
                assert!(got >= min, "{theme}: {what} has contrast {got}, needs {min}");
            }
        }
    }
}
