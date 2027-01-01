//! Step Sequencer, a view of the MIDI Editor: rows of pitches by 16 steps per page for the target MIDI clip. The grid's edits go through
//! `midi.step_set`, the Fill and Randomize menus' through `midi.step_fill` and `midi.step_randomize`, the velocity lane's through `midi.notes_velocity`; the grid is read with `midi.step_grid` (again only when the
//! document changes). A row can have its own number of steps and step width (`midi.step_row`, in [`rows`]): its columns
//! are then its own steps, and the lane writes their velocity with `midi.step_set`, which changes every repeat.
//! Keyboard follows the WAI-ARIA grid pattern with one tab stop: arrows, Home/End and
//! PageUp/PageDown move focus, Enter toggles a step. Space stays Play/Stop (see [`has_keyboard`]).
use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Event, EventFilter, Id, Key, Modifiers, Rect, Role, Sense, Stroke, StrokeKind, WidgetInfo, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, ClipId};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

mod rows;
mod tools;

/// The length of a step in ticks: a sixteenth, the grid `midi.step_grid` and `midi.step_set` use by default.
const STEP_TICKS: i64 = soundcraft_time::TICKS_PER_QUARTER / 4;
/// Steps shown at once. A page is a fixed run of steps, not a bar: the meter may differ from 4/4.
const PAGE: i64 = 16;
/// Steps in a beat: they are set apart from the next beat's.
const BEAT: i64 = 4;
const CELL: f32 = 26.0;
const GAP: f32 = 3.0;
const BEAT_GAP: f32 = 7.0;
const NAME_WIDTH: f32 = 190.0;
/// The room for a row's own controls, between its name and its steps.
const SETUP_WIDTH: f32 = 100.0;
const MARGIN: f32 = 4.0;
/// The height kept for the help line under the lane.
const HELP_H: f32 = 24.0;
const VELOCITY_STEP: i64 = 10;
const LANE_HEIGHT: f32 = 64.0;
/// The lane with the gap above it.
const LANE_SPACE: f32 = LANE_HEIGHT + 4.0;
/// Rows shown for an empty clip: a basic kit by General MIDI percussion key (bass drum, snare, clap,
/// low floor tom, closed and open hi-hat, low tom, crash cymbal), so a new pattern is ready to click.
const DEFAULT_ROWS: [u8; 8] = [36, 38, 39, 41, 42, 45, 46, 49];

/// The name the track gives the key, or the General MIDI percussion name. Those come from `soundcraft_midi`, as in the
/// event list, and are not translated.
fn drum_name(names: &BTreeMap<u8, String>, pitch: u8) -> Option<&str> {
    names.get(&pitch).map(String::as_str).or_else(|| soundcraft_midi::gm_drum_name(pitch))
}

/// The row label: the key's name, if it has one, with the note name.
fn row_name(names: &BTreeMap<u8, String>, pitch: u8) -> String {
    super::midi_editor::key_label(drum_name(names, pitch), pitch)
}

/// What a first step says that begins before the clip does.
const EARLY_STEP: &str = "This step starts before the clip, so its note starts with the clip";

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
struct Grid {
    clip: u64,
    revision: u64,
    steps: i64,
    /// Whether the clip has room for a sixteenth. Without it only the rows with steps of their own can be edited, and the
    /// steps are those of the first of them.
    sixteenths: bool,
    /// In percent.
    swing: i64,
    /// Where step 0 starts in ticks from the clip start: the steps follow the song's bars, not the clip (negative: before it).
    origin: i64,
    /// How far into a beat step 0 is, in steps.
    beat_step: i64,
    on: HashMap<(u8, i64), u8>,
    /// The rows with steps of their own. The others run through the clip's steps once.
    own: HashMap<u8, rows::Setup>,
    /// The pitches shown, low to high: the default drum rows, every pitch with a step on and every row set up.
    rows: Vec<u8>,
    names: BTreeMap<u8, String>,
}

impl Grid {
    /// How many steps the row of `pitch` has.
    fn cells(&self, pitch: u8) -> i64 {
        self.own.get(&pitch).map_or(self.steps, |r| r.length)
    }

    fn editable(&self, pitch: u8) -> bool {
        self.sixteenths || self.own.contains_key(&pitch)
    }
}

fn cell_id(pitch: u8, step: i64) -> Id {
    Id::unique("step_grid_cell").with((pitch, step))
}

fn focused_cell_key() -> Id {
    Id::unique("step_grid_focused_cell")
}

/// Whether a grid cell has the keyboard. The shortcuts then run only Undo, Redo, Space, Shift+Space and Cmd+Space, and take
/// Space out of the input, as from a plugin window: while programming a pattern Space keeps playing and stopping, Enter
/// toggles the step.
pub(crate) fn has_keyboard(ctx: &egui::Context) -> bool {
    let cell = ctx.data(|d| d.get_temp::<Option<Id>>(focused_cell_key())).flatten();
    cell.is_some() && ctx.memory(|m| m.focused()) == cell
}

fn read_grid(app: &mut SoundApp, clip: u64) -> Result<Grid, String> {
    let g = app.engine.execute("midi.step_grid", &json!({"clip": clip})).map_err(|e| e.to_string())?;
    let (mut on, mut own) = (HashMap::new(), HashMap::new());
    for row in g["rows"].as_array().into_iter().flatten() {
        let pitch = row["pitch"].as_u64().and_then(|p| u8::try_from(p).ok()).unwrap_or(0);
        if let Some(length) = row["length"].as_i64() {
            own.insert(pitch, rows::Setup { length, size: row["step_size"].as_str().unwrap_or_default().to_string() });
        }
        for s in row["steps"].as_array().into_iter().flatten() {
            on.insert((pitch, s["step"].as_i64().unwrap_or(0)), s["velocity"].as_u64().and_then(|v| u8::try_from(v).ok()).unwrap_or(100));
        }
    }
    let mut rows: Vec<u8> = DEFAULT_ROWS.iter().copied().chain(on.keys().map(|k| k.0)).chain(own.keys().copied()).collect();
    rows.sort_unstable();
    rows.dedup();
    let s = app.engine.session();
    let names = s.find_clip(ClipId(clip)).map(|(track, _)| soundcraft_engine::cmd::midi_key_names(&s.edit, track)).unwrap_or_default();
    let number = |key: &str| g[key].as_i64().unwrap_or(0);
    Ok(Grid {
        clip,
        revision: app.engine.revision,
        steps: number("steps"),
        sixteenths: g["grid"] == "1/16",
        swing: number("swing"),
        origin: number("origin_ticks"),
        beat_step: number("bar_step").rem_euclid(BEAT),
        on,
        own,
        rows,
        names,
    })
}

/// The grid for the document as it is now: reused until the document changes. Shared, so a frame does not copy it.
fn grid(app: &mut SoundApp, ctx: &egui::Context, clip: u64) -> Result<Arc<Grid>, String> {
    let key = Id::unique("step_grid_cache");
    if let Some(g) = ctx.data(|d| d.get_temp::<Arc<Grid>>(key)).filter(|g| g.clip == clip && g.revision == app.engine.revision) {
        return Ok(g);
    }
    let g = Arc::new(read_grid(app, clip)?);
    ctx.data_mut(|d| d.insert_temp(key, Arc::clone(&g)));
    Ok(g)
}

/// The step the transport is on, while it plays, in a grid whose step 0 starts `origin` ticks after the clip.
fn playing_step(app: &SoundApp, clip: soundcraft_model::ClipId, steps: i64, origin: i64) -> Option<i64> {
    if !app.is_playing() {
        return None;
    }
    let s = app.engine.session();
    let (_, c) = s.find_clip(clip)?;
    let tick = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    let position = app.engine.transport.position;
    let at = tick(position) - tick(c.start);
    // The clip may end a little after its last step does: that part belongs to the last step, as its notes do.
    let step = (at - origin).div_euclid(STEP_TICKS).min(steps - 1).max(0);
    c.range().contains(position).then_some(step)
}

/// The MIDI Editor's Step Sequencer view, in `ui`. `first` (the Event menu's `window.step_grid`) puts the keyboard
/// focus on the grid.
pub(super) fn show(app: &mut SoundApp, ui: &mut egui::Ui, first: bool) {
    let t = Tokens::current();
    let Some(clip) = crate::midi_editor::target_clip(app) else { return };
    let ctx = ui.ctx().clone();
    let g = match grid(app, &ctx, clip.0) {
        Ok(g) => g,
        Err(e) => {
            ui.add(crate::controls::report_text(crate::localization::error_text(&e)));
            return;
        }
    };
    let (on, rows, names) = (&g.on, &g.rows, &g.names);
    // The longest row decides the pages: one of short steps can have more than the clip has sixteenths.
    let steps = rows.iter().map(|p| g.cells(*p)).max().unwrap_or(g.steps);
    let (cursor_key, page_key, want_key) = (Id::unique("step_grid_cursor"), Id::unique("step_grid_page"), Id::unique("step_grid_want_focus"));
    let pages = (steps + PAGE - 1) / PAGE;
    let saved = ctx.data(|d| d.get_temp::<Cursor>(cursor_key));
    let mut cursor = saved.filter(|c| rows.contains(&c.pitch) && c.step < g.cells(c.pitch)).unwrap_or(Cursor { pitch: rows[0], step: 0 });
    let mut page = ctx.data(|d| d.get_temp::<i64>(page_key)).unwrap_or(0).clamp(0, pages - 1);
    let mut want: Option<Id> = ctx.data(|d| d.get_temp::<Option<Id>>(want_key)).flatten();
    // The cursor cell went away (its row lost its last note, or the clip got shorter): keep the nearest cell,
    // and keep focus on the grid if it was on the old one, or the page would have no tab stop.
    if let Some(old) = saved.filter(|c| *c != cursor) {
        let pitch = rows.iter().copied().min_by_key(|p| p.abs_diff(old.pitch)).unwrap_or(rows[0]);
        cursor = Cursor { pitch, step: old.step.min(g.cells(pitch) - 1) };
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
    let mut toggle: Option<(Cursor, bool)> = None;
    let mut velocity_delta = 0;

    // The page buttons move the cursor, and a click in a row does too. The row's controls stay where they are until the
    // next frame: a length typed for the row is entered only while its field is drawn.
    let controls_row = cursor.pitch;
    let before = page;
    ui.horizontal_wrapped(|ui| {
        // Before the page buttons, so Tab goes from those straight into the grid.
        tools::show(app, ui, clip.0, cursor.pitch, rows, names, g.swing);
        let previous = ui.add_enabled_control(page > 0, crate::controls::Action::new(crate::localization::text("Previous steps")));
        if previous.clicked() {
            page -= 1;
        }
        let from = page * PAGE + 1;
        let to = ((page + 1) * PAGE).min(steps);
        ui.caption(crate::localized_format!("Steps {from}–{to} of {steps}", from = from, to = to, steps = steps));
        let next = ui.add_enabled_control(page + 1 < pages, crate::controls::Action::new(crate::localization::text("Next steps")));
        if next.clicked() {
            page += 1;
        }
    });
    if page != before {
        // The cursor goes with the page, so the grid keeps a cell to Tab into.
        // A row that ends before this page hands it to the nearest one that does not.
        let here = rows.iter().copied().filter(|p| g.cells(*p) > page * PAGE);
        cursor.pitch = here.min_by_key(|p| p.abs_diff(cursor.pitch)).unwrap_or(cursor.pitch);
        cursor.step = (page * PAGE + cursor.step % PAGE).min(g.cells(cursor.pitch) - 1);
        // A button that has just turned off cannot keep focus: hand it to the cell.
        if page == 0 || page + 1 >= pages {
            want = Some(cell_id(cursor.pitch, cursor.step));
        }
    }
    // No repaint request here: while it plays the app already repaints at the meter rate (#207).
    let now = playing_step(app, clip, g.steps, g.origin);

    let first_step = page * PAGE;
    let count = (steps - first_step).min(PAGE);
    let odd_beat = |step: i64| ((g.beat_step + step) / BEAT) % 2 == 1;
    // The part of step 0 that is before the clip, 0 to a half.
    let cut = (-g.origin).max(0) as f32 / STEP_TICKS as f32;
    let x_of = |i: i64| MARGIN + NAME_WIDTH + SETUP_WIDTH + i as f32 * (CELL + GAP) + ((g.beat_step + i) / BEAT) as f32 * BEAT_GAP;
    let width = x_of(PAGE) + MARGIN;
    let mut ring: Option<Rect> = None;
    let mut focused_cell: Option<Id> = None;
    let setup_of = |pitch: u8| match g.own.get(&pitch) {
        Some(r) => rows::Setup { length: r.length, size: r.size.clone() },
        None => rows::Setup { length: g.steps, size: "1/16".into() },
    };
    let mut row_change: Option<(u8, Value)> = None;
    // A click below moves the cursor. The lane stays on this row until the next frame: the page shown is still its own.
    let shown_row = cursor.pitch;
    // The editor can be narrower than the grid: the header and the rows scroll sideways together.
    egui::ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| {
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

        // The rows scroll in what the editor has left above the help line.
        let room = (ui.available_height() - LANE_SPACE - HELP_H).max(CELL + GAP + MARGIN * 2.0);
        let mut reveal = None;
        egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(width, (CELL + GAP) * rows.len() as f32 + MARGIN * 2.0), Sense::hover());
            let mut setup_at = None;
            for (r, &pitch) in rows.iter().enumerate() {
                let y = area.min.y + MARGIN + (CELL + GAP) * r as f32;
                let name = row_name(names, pitch);
                // A long name is cut, not its note.
                let (key, right) = (drum_name(names, pitch).unwrap_or_default(), pos2(area.min.x + MARGIN + NAME_WIDTH - 8.0, y + CELL / 2.0));
                let note = ui.painter().text(right, Align2::RIGHT_CENTER, name.strip_prefix(key).unwrap_or(&name), regular(12.0), t.text);
                let key = crate::widgets::elided(ui.painter(), key, regular(12.0), t.text, note.min.x - area.min.x - MARGIN);
                ui.painter().galley(Align2::RIGHT_CENTER.anchor_size(note.left_center(), key.size()).min, key, t.text);
                let setup = Rect::from_min_size(pos2(area.min.x + MARGIN + NAME_WIDTH, y), vec2(SETUP_WIDTH - 8.0, CELL));
                if pitch == controls_row {
                    setup_at = Some((pitch, setup));
                } else {
                    // The other rows say how they are set up; a click brings the controls there.
                    let words = rows::summary(&setup_of(pitch));
                    ui.painter().text(setup.left_center() + vec2(4.0, 0.0), Align2::LEFT_CENTER, &words, regular(11.0), t.text);
                    let resp = ui.interact(setup, Id::unique("step_row_summary").with(pitch), Sense::CLICK);
                    resp.widget_info(|| {
                        WidgetInfo::labeled(Role::Button, true, crate::localized_format!("{row}: {setup}", row = name, setup = words))
                    });
                    if resp.clicked() {
                        cursor = Cursor { pitch, step: cursor.step.min(g.cells(pitch) - 1) };
                        // The row may end before this page.
                        page = cursor.step / PAGE;
                    }
                }
                for i in 0..count {
                    let step = first_step + i;
                    let rect = Rect::from_min_size(pos2(area.min.x + x_of(i), y), vec2(CELL, CELL));
                    if step >= g.cells(pitch) {
                        // Past the end of the row: no step to set, only its place.
                        ui.painter().hline(rect.shrink(8.0).x_range(), rect.center().y, Stroke::new(1.0, t.text_dim));
                        continue;
                    }
                    // A row's own steps are not the clip's: the cut first step and the playing one are the clip's.
                    let own = g.own.contains_key(&pitch);
                    let now = now.filter(|_| !own);
                    let starts_early = !own && step == 0 && cut > 0.0;
                    // A step that starts before the clip shows only its part in the clip.
                    let shown = if starts_early { rect.with_min_x(rect.min.x + CELL * cut) } else { rect };
                    let id = cell_id(pitch, step);
                    let here = Cursor { pitch, step };
                    // One tab stop: only the cursor cell takes keyboard focus, the others still click.
                    let editable = g.editable(pitch);
                    let sense = match (here == cursor, editable) {
                        (true, true) => Sense::click(),
                        (true, false) => Sense::focusable_noninteractive(),
                        (false, true) => Sense::CLICK,
                        (false, false) => Sense::hover(),
                    };
                    let resp = ui.interact(shown, id, sense);
                    let velocity = on.get(&(pitch, step)).copied();
                    // Built only when egui asks: for an event or a screen reader, not on every frame.
                    resp.widget_info(|| {
                        let label = crate::localized_format!("{row}, step {step}", row = name, step = step + 1);
                        let mut info = WidgetInfo::selected(Role::Cell, editable, velocity.is_some(), label);
                        info.value = velocity.map(f64::from);
                        info
                    });
                    let mut about = Vec::new();
                    if now == Some(step) {
                        about.push(crate::localization::text("Playing"));
                    }
                    if starts_early {
                        about.push(crate::localization::text(EARLY_STEP));
                    }
                    if !about.is_empty() {
                        ctx.accesskit_node_builder(id, |n| n.set_description(about.join(". ")));
                    }
                    if want == Some(id) {
                        resp.request_focus();
                        resp.scroll_to_me(None);
                        // A keyboard move to the first step (Home) brings the row names back into view with it.
                        reveal = Some(if i == 0 { rect.with_min_x(area.min.x) } else { rect });
                        want = None;
                    }
                    if resp.has_focus() {
                        ring = Some(shown);
                        focused_cell = Some(id);
                        ctx.memory_mut(|m| {
                            m.set_focus_lock_filter(id, EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: false })
                        });
                    }
                    if resp.clicked() {
                        cursor = here;
                        // Focus only: a clicked cell is under the pointer already, so the grid must not scroll.
                        resp.request_focus();
                        // Recorded now, so the next frame's shortcuts already see the clicked cell as the grid's.
                        focused_cell = Some(id);
                        toggle = Some((here, velocity.is_some()));
                    }
                    if editable || velocity.is_some() {
                        paint_cell(ui, shown, velocity, now == Some(step), odd_beat(step), &t);
                    } else {
                        ui.painter().hline(rect.shrink(8.0).x_range(), rect.center().y, Stroke::new(1.0, t.text_dim));
                    }
                    if starts_early {
                        resp.on_hover_text(crate::localization::text(EARLY_STEP));
                    }
                }
            }
            // After the cells, so Tab goes from the step to its row's controls.
            if let Some((pitch, rect)) = setup_at {
                let (change, focused) = rows::controls(app, ui, rect, (clip.0, pitch), &setup_of(pitch), g.steps, g.own.contains_key(&pitch));
                row_change = change.map(|p| (pitch, p));
                if focused {
                    ui.scroll_to_rect(rect, None);
                    reveal = Some(rect.with_min_x(area.min.x));
                }
            }
            // After every cell, so a neighbour never covers it.
            if let Some(r) = ring {
                ui.painter().rect_stroke(r.expand(2.0), 4.0, Stroke::new(2.0, t.accent), StrokeKind::Outside);
            }
        });
        // egui's vertical area takes both scroll targets, so hand the cell to this horizontal one again (no animation:
        // a keyboard move lands at once).
        if let Some(r) = reveal {
            ui.scroll_to_rect_animation(r, None, egui::style::ScrollAnimation::none());
        }
        // In the same sideways scroll as the grid, so its bars stay under their columns.
        let own = g.own.contains_key(&shown_row);
        let cells = g.cells(shown_row);
        let lane = Lane {
            clip: clip.0,
            pitch: shown_row,
            name: &row_name(names, shown_row),
            own,
            first_step,
            count: count.min(cells - first_step).max(1),
            now: now.filter(|_| !own),
            width,
            x: &x_of,
            origin: g.origin,
            steps: cells,
            step_ticks: rows::step_ticks(&setup_of(shown_row).size),
            cut: if own { 0.0 } else { cut },
            odd_beat: &odd_beat,
        };
        let none = HashMap::new();
        velocity_lane(app, ui, &lane, if g.editable(shown_row) { on } else { &none }, &t);
    });

    ui.add_space(4.0);
    ui.caption(
        egui::RichText::new(crate::localization::text("Arrow keys move, Enter turns a step on or off, plus and minus change its velocity.")).small(),
    );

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
            Move::Step(d) => cursor.step = (cursor.step + d).clamp(0, g.cells(cursor.pitch) - 1),
            Move::Row(down) => {
                cursor.pitch = rows[if down { (row + 1).min(rows.len() - 1) } else { row.saturating_sub(1) }];
                cursor.step = cursor.step.min(g.cells(cursor.pitch) - 1);
            }
        }
        page = cursor.step / PAGE;
        want = Some(cell_id(cursor.pitch, cursor.step));
    }
    if velocity_delta != 0
        && g.editable(cursor.pitch)
        && let Some(v) = on.get(&(cursor.pitch, cursor.step))
    {
        set_step(app, clip.0, cursor, "velocity", (i64::from(*v) + velocity_delta).clamp(1, 127));
    }
    if let Some((c, was_on)) = toggle {
        set_step(app, clip.0, c, "on", !was_on);
    }
    if let Some((pitch, params)) = row_change {
        rows::apply(app, clip.0, pitch, &row_name(names, pitch), params);
    }
    ctx.data_mut(|d| {
        d.insert_temp(cursor_key, cursor);
        d.insert_temp(focused_cell_key(), focused_cell);
        d.insert_temp(page_key, page);
        d.insert_temp(want_key, want);
    });
}

/// What the velocity lane shows: one row of the clip, the current page, and the grid's column positions.
struct Lane<'a> {
    clip: u64,
    pitch: u8,
    name: &'a str,
    /// Whether the row has steps of its own.
    own: bool,
    first_step: i64,
    count: i64,
    now: Option<i64>,
    width: f32,
    x: &'a dyn Fn(i64) -> f32,
    /// Where step 0 starts, in ticks from the clip start.
    origin: i64,
    /// How many steps the row has.
    steps: i64,
    /// How long each of them is, in ticks.
    step_ticks: i64,
    /// The part of step 0 that is before the clip.
    cut: f32,
    odd_beat: &'a dyn Fn(i64) -> bool,
}

/// The merge key of a lane drag: one undo step. Writes that do not belong to the drag (a plugin editor's, say) stay out of it.
pub(crate) const VELOCITY_GESTURE: &str = "step_velocity";

/// Which lane a drag started on: document (`SoundApp::doc_epoch`), clip, row, page, and the grid's mapping of notes to steps
/// (where step 0 starts, how many steps there are, whether they are the row's own, how long one is). A change of any of them
/// ends the drag's memory, so a meter, tempo or step width edit, or a move of the clip, that puts other notes in the columns
/// does not leave the drag writing the notes of the old ones. Another session can have a clip of the same id.
type Gesture = (u64, u64, u8, i64, i64, i64, bool, i64);

/// What a lane drag keeps between frames.
#[derive(Clone, Default)]
struct LaneDrag {
    /// None once the drag has ended, or when the press was not on the lane: a new press starts the next one.
    gesture: Option<Gesture>,
    /// The column and height the pointer was at.
    column: i64,
    y: f32,
    /// By step, the index and value of the note the drag writes there, as it last left it. A velocity edit re-sorts a
    /// step's notes, so the first note read back may be another one; the index keeps the note apart from another one
    /// that equals it in value.
    written: HashMap<i64, (usize, Note)>,
}

/// The index of the drag's note of a step, while the sequence still holds that note there.
fn written_index(notes: &[Note], written: Option<&(usize, Note)>) -> Option<(usize, Note)> {
    written.copied().filter(|(i, n)| notes.get(*i) == Some(n))
}

/// The velocity of the pointer height `y` in a lane: the full bar height is 127, clamped to 1..127.
fn velocity_at(y: f32, bars: Rect) -> u8 {
    (127.0 * (bars.max.y - y) / bars.height()).round().clamp(1.0, 127.0) as u8
}

/// Sets the velocity of one note of `step` to `v`: the one this drag wrote there before, or else the step's own,
/// which the lane shows. By index, so a second note in the step keeps its own. A step the drag has written leaves
/// that note alone once another edit has moved or removed it: the step's own note is not the drag's to change then.
/// True when a row of its own now has `v` on that step; the bars of other rows are read back from `written`.
fn set_lane_velocity(app: &mut SoundApp, l: &Lane, step: i64, v: u8, written: &mut HashMap<i64, (usize, Note)>) -> bool {
    if l.own {
        // The step's note in every repeat. A call that changes nothing adds no undo step.
        let p = json!({"clip": l.clip, "pitch": l.pitch, "step": step, "velocity": v});
        let in_use = super::midi_editor::notes_in_use(app);
        return match app.engine.execute_merged("midi.step_set", &p, VELOCITY_GESTURE) {
            Ok(reply) => {
                if let Some((clip, notes)) = in_use {
                    super::midi_editor::follow_notes(app, clip, notes.as_deref(), &reply);
                }
                true
            }
            Err(e) => {
                app.show_command_error("midi.step_set", &e);
                log::warn!("midi.step_set: {e}");
                false
            }
        };
    }
    let before = app.engine.session_arc();
    let Some((_, clip)) = before.find_clip(ClipId(l.clip)) else { return false };
    let ClipContent::Midi { sequence } = &clip.content else { return false };
    let tick = |at| before.tempo.samples_to_ticks(at, before.sample_rate);
    // A note past the clip's end does not sound, so it is no step's.
    let clip_end = tick(clip.end()) - tick(clip.start);
    // A note is of the step whose start is nearest, the earlier of two, as in `midi.step_grid`. The first step also takes
    // what is ahead of it and the last one what comes after it.
    let from = |step: i64| l.origin + step * STEP_TICKS - (STEP_TICKS - 1) / 2;
    let end = if step + 1 == l.steps { clip_end } else { from(step + 1).min(clip_end) };
    let window = if step == 0 { 0 } else { from(step) }..end;
    let target = match written.get(&step) {
        Some(w) => written_index(&sequence.notes, Some(w)),
        None => {
            // The same pick as `midi.step_grid`: the earliest, the last of those that start together.
            sequence
                .notes
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, n)| n.pitch == l.pitch && window.contains(&n.start))
                .min_by_key(|(_, n)| n.start)
                .map(|(i, n)| (i, *n))
        }
    };
    let Some((index, note)) = target else { return false };
    // Only a real change goes to the engine: a call that changes nothing would still add an undo step.
    if note.velocity == v {
        return false;
    }
    let p = json!({"clip": l.clip, "indices": [index], "values": [v]});
    let in_use = super::midi_editor::notes_in_use(app);
    match app.engine.execute_merged("midi.notes_velocity", &p, VELOCITY_GESTURE) {
        Ok(reply) => {
            // The piano roll selects notes by index. The command keeps notes that start together in place whatever
            // their velocity, and its reply says where each went, so the selection holds.
            if let Some((clip, notes)) = in_use {
                super::midi_editor::follow_notes(app, clip, notes.as_deref(), &reply);
            }
            // The reply says where the written note went; without it the note is no longer known.
            match reply["indices"][0].as_u64().and_then(|i| usize::try_from(i).ok()) {
                Some(i) => written.insert(step, (i, Note { velocity: v, ..note })),
                None => written.remove(&step),
            };
        }
        Err(e) => {
            app.show_command_error("midi.notes_velocity", &e);
            log::warn!("midi.notes_velocity: {e}");
        }
    }
    false
}

/// A lane under the grid with one bar per on-step of the cursor row. Pressing or dragging with the primary button
/// sets the velocity of the on-steps the pointer crosses; it never turns a step on. A step holding more than one note
/// changes one of them. Held as one merged gesture, so one undo step. No keyboard focus: the grid keeps one tab stop.
fn velocity_lane(app: &mut SoundApp, ui: &mut egui::Ui, l: &Lane, on: &HashMap<(u8, i64), u8>, t: &Tokens) {
    ui.add_space(4.0);
    let (area, _) = ui.allocate_exact_size(vec2(l.width, LANE_HEIGHT), Sense::hover());
    let first_x = area.min.x + (l.x)(0);
    // The part of step 0 that lies before the clip is empty, so it takes no press.
    let empty = if l.first_step == 0 { CELL * l.cut } else { 0.0 };
    let columns = Rect::from_min_max(pos2(first_x + empty, area.min.y), pos2(area.min.x + (l.x)(l.count - 1) + CELL, area.max.y));
    let bars = Rect::from_min_max(pos2(first_x, area.min.y + 3.0), pos2(columns.max.x, area.max.y - 3.0));
    let lane_id = Id::unique("step_grid_lane");
    let resp = ui.interact(columns, lane_id, Sense::CLICK | Sense::DRAG);
    let last_key = Id::unique("step_grid_lane_last");
    let at = |i: i64| l.first_step + i;
    let mut shown: HashMap<i64, u8> = (0..l.count).filter_map(|i| Some((at(i), *on.get(&(l.pitch, at(i)))?))).collect();
    let gesture = (app.doc_epoch, l.clip, l.pitch, l.first_step, l.origin, l.steps, l.own, l.step_ticks);
    // egui presses a widget with any button. The release frame still carries the drag's last position.
    let (down, released) = ui.input(|i| (i.pointer.primary_down(), i.pointer.primary_released()));
    // A press here is a drag at once: before egui has told a drag from a click, a release that also moved the
    // pointer comes with no position.
    if down && resp.is_pointer_button_down_on() {
        ui.ctx().set_dragged_id(lane_id);
    }
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| down || released) {
        let dist = |i: i64| (area.min.x + (l.x)(i) + CELL / 2.0 - pos.x).abs();
        let here = (0..l.count).min_by(|a, b| dist(*a).total_cmp(&dist(*b))).unwrap_or(0);
        let pressed = ui.input(|i| i.pointer.primary_pressed());
        // A quick second press can come without a frame in between that would have ended the first one's gesture.
        if pressed && app.engine.merge_key() == Some(VELOCITY_GESTURE) {
            app.engine.end_merge();
        }
        let held = ui.ctx().data(|d| d.get_temp::<LaneDrag>(last_key));
        // A drag belongs to the clip, row, page and step mapping it was pressed on. When one of them changes under a held
        // pointer (a key moves the row or page, a command picks another clip or changes the meter), it ends for good, also
        // if the old target comes back. A primary press elsewhere starts none: the lane still answers it while another button is held on it.
        let live = if pressed { resp.interact_rect.contains(pos) } else { held.as_ref().is_some_and(|d| d.gesture == Some(gesture)) };
        if !live {
            if app.engine.merge_key() == Some(VELOCITY_GESTURE) {
                app.engine.end_merge();
            }
            ui.ctx().data_mut(|d| d.insert_temp(last_key, LaneDrag::default()));
        } else {
            // A new press starts fresh, so a stale position never reaches steps the pointer never crossed.
            let mut drag =
                held.filter(|_| !pressed).unwrap_or_else(|| LaneDrag { gesture: Some(gesture), column: here, y: pos.y, written: HashMap::new() });
            // A fast drag skips columns between two frames: fill them along the line from the last pointer position.
            let span = (here - drag.column).abs();
            for k in 0..=span {
                let step = l.first_step + drag.column + k * (here - drag.column).signum();
                // Within one column there is no line to follow: the height is the pointer's now.
                let y = if span == 0 { pos.y } else { drag.y + (pos.y - drag.y) * k as f32 / span as f32 };
                if let Some(bar) = shown.get_mut(&step) {
                    let v = velocity_at(y, bars);
                    if set_lane_velocity(app, l, step, v, &mut drag.written) {
                        *bar = v;
                    }
                }
            }
            // The bars follow the notes the drag writes, also where another note of the step now comes first.
            if let Some((_, c)) = app.engine.session().find_clip(ClipId(l.clip))
                && let ClipContent::Midi { sequence } = &c.content
            {
                shown.extend(drag.written.iter().filter_map(|(&step, w)| Some((step, written_index(&sequence.notes, Some(w))?.1.velocity))));
            }
            drag.column = here;
            drag.y = pos.y;
            ui.ctx().data_mut(|d| d.insert_temp(last_key, drag));
        }
    } else {
        // The grid cell keeps keyboard focus, so app.rs does not end the merge: the lane ends its own gesture.
        let was = ui.ctx().data_mut(|d| d.remove_temp::<LaneDrag>(last_key)).is_some();
        if was && app.engine.merge_key() == Some(VELOCITY_GESTURE) {
            app.engine.end_merge();
        }
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Group, true, crate::localized_format!("Velocity, {row}", row = l.name)));

    // A long row name wraps in the names' column instead of running out of it.
    let label = ui.painter().layout(crate::localized_format!("Velocity, {row}", row = l.name), regular(12.0), t.text, NAME_WIDTH - 8.0);
    ui.painter().galley(pos2(first_x - 8.0 - label.size().x, area.center().y - label.size().y / 2.0), label, t.text);
    for i in 0..l.count {
        let step = l.first_step + i;
        let x = area.min.x + (l.x)(i);
        let col = Rect::from_min_max(pos2(if step == 0 { x + CELL * l.cut } else { x }, bars.min.y), pos2(x + CELL, bars.max.y));
        ui.painter().rect_filled(col, 3.0, if (l.odd_beat)(step) { t.playlist_alt } else { t.playlist_bg });
        if let Some(&v) = shown.get(&step) {
            let h = (col.height() * f32::from(v) / 127.0).max(2.0);
            let bar_rect = Rect::from_min_max(pos2(col.min.x, col.max.y - h), col.max);
            ui.painter().rect_filled(bar_rect, 2.0, t.mode_on);
            ui.painter().rect_stroke(bar_rect, 2.0, Stroke::new(1.0, t.text), StrokeKind::Inside);
            let bar = ui.interact(col, lane_id.with(step), Sense::hover());
            let label = crate::localized_format!("{row}, step {step} velocity", row = l.name, step = step + 1);
            bar.widget_info(|| {
                let mut info = WidgetInfo::labeled(Role::Meter, true, label.clone());
                info.value = Some(f64::from(v));
                info
            });
        }
        if l.now == Some(step) {
            ui.painter().rect_stroke(col.expand(1.0), 3.0, Stroke::new(1.5, t.playhead), StrokeKind::Outside);
        }
    }
}

/// Turns a step on or off (`what` is `on`) or changes the velocity of the notes it has.
fn set_step(app: &mut SoundApp, clip: u64, c: Cursor, what: &str, value: impl Into<Value>) {
    let mut p = json!({"clip": clip, "pitch": c.pitch, "step": c.step});
    p[what] = value.into();
    // `run` keeps the piano roll's selection on its notes.
    let _ = app.run("midi.step_set", p);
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

    /// Each pair touches in the painted grid: text and marks on the editor body, the cell's edge against
    /// the body and its own ground, the velocity bar on the on-step fill. The MIDI Editor fills its body
    /// with `panel_bg` (`panel_bg2` is only its header).
    #[test]
    fn grid_colours_meet_contrast_in_both_themes() {
        for (theme, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let pairs = [
                ("step numbers and row names on the body", t.text, t.panel_bg, 4.5),
                ("off step edge on the body", t.text_dim, t.panel_bg, 3.0),
                ("off step edge on its ground", t.text_dim, t.playlist_bg, 3.0),
                ("off step edge on the alternate ground", t.text_dim, t.playlist_alt, 3.0),
                ("on step edge on the body", t.text, t.panel_bg, 3.0),
                ("velocity bar on the on step", t.mode_on_text, t.mode_on, 3.0),
                ("focus ring on the body", t.accent, t.panel_bg, 3.0),
                ("playing step number on the body", t.text, t.panel_bg, 4.5),
                ("playing step mark on the body", t.playhead, t.panel_bg, 3.0),
            ];
            for (what, fg, bg, min) in pairs {
                let got = ratio(fg, bg);
                assert!(got >= min, "{theme}: {what} has contrast {got}, needs {min}");
            }
        }
    }
}
