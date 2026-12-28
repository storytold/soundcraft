//! The Edit window toolbar.

use crate::keymap::{given_away, tip, tip_of_keys, tip_with};
use crate::theme::{Tokens, bold, mono, regular};
use crate::widgets::{acts_on_release, icon_button, key, key_fill, key_unfocused, show_focus};
use crate::{SoundApp, icons};
use egui::{Align2, Color32, CornerRadius, Painter, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::edit::{SHUFFLE_LOCK, SNAP_TO_GRID};
use soundcraft_model::{EditMode, EditState, Session, Tool};
use soundcraft_time::{FeetFramesValue, GridScale, GridValue, NoteValue, TimeFormat, TimecodeValue, format_length};

pub const HEIGHT: f32 = 78.0;

fn group(ui: &mut Ui, w: f32, h: f32, add: impl FnOnce(&mut Ui, Rect)) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.toolbar_group, Stroke::new(1.0, t.group_border), StrokeKind::Inside);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(5.0)).layout(egui::Layout::left_to_right(egui::Align::Min)));
    add(&mut child, r);
}

/// Between the groups. Narrow: with wider gaps they do not fit a 13-inch MacBook's window (#2605).
pub(crate) const GAP: f32 = 4.0;

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.toolbar_bg);
    // How wide the rest of the toolbar was, to tell whether Input Quantize still fits beside it.
    let others_id = ui.scope_id().with("without_input_quantize");
    let others = ui.data(|d| d.get_temp::<f32>(others_id)).unwrap_or(f32::INFINITY);
    let fits = crate::input_quantize::fits(ui, others, full.width());
    // Without room it goes behind the transport: switched on, it would push Record off the window.
    let behind = !fits && crate::input_quantize::in_use(app, ui);
    let mut now = others;
    // craft-ui's tool bar: the toolbar role and name, and a row too long for the window scrolls under an overlay bar.
    use craft_ui::bars::{Bar, BarKind};
    use craft_ui::contract::ShowContainer as _;
    Bar::new(crate::localization::text("Edit toolbar"), BarKind::Tool).show(ui, |ui, _| {
        ui.spacing_mut().item_spacing.x = GAP;
        let start = ui.cursor().min.x;
        let mut quantize_width = 0.0;
        let mut quantize = |app: &mut SoundApp, ui: &mut Ui| {
            let before = ui.cursor().min.x;
            crate::input_quantize::toolbar_group(app, ui);
            quantize_width = ui.cursor().min.x - before;
        };
        edit_modes(app, ui);
        zoom_group(app, ui);
        tools(app, ui);
        counters(app, ui);
        grid_nudge(app, ui);
        if fits {
            quantize(app, ui);
        }
        transport(app, ui);
        if behind {
            quantize(app, ui);
        }
        tempo_meter(app, ui);
        output_meter(app, ui);
        // Without the gap behind the last group, and with the 12 the bar's padding at both ends takes.
        now = ui.cursor().min.x - start - quantize_width - GAP + 12.0;
    });
    if (now - others).abs() > 0.5 || !others.is_finite() {
        ui.data_mut(|d| d.insert_temp(others_id, now));
        ui.ctx().request_repaint();
    }
}

struct ModeCellState {
    cur: EditMode,
    snap: bool,
    locked: bool,
}

fn edit_mode_tooltip(m: EditMode, locked: bool, cmd: &str, fkey: &str) -> String {
    match m {
        EditMode::Shuffle if locked => crate::localized_format!("Shuffle is locked ({cmd}-click to unlock)", cmd = cmd),
        EditMode::Shuffle => crate::localized_format!("Shuffle mode ({fkey}); {cmd}-click locks it out", fkey = fkey, cmd = cmd),
        EditMode::Grid => {
            crate::localized_format!("Grid mode ({fkey}; again for Relative); Shift-click: Snap to Grid in the other modes", fkey = fkey)
        }
        EditMode::Slip => crate::localized_format!("Slip mode ({fkey}); Shift-click adds Snap to Grid", fkey = fkey),
        _ => crate::localized_format!("Spot mode ({fkey}); Shift-click adds Snap to Grid", fkey = fkey),
    }
}

fn draw_mode_cell(p: &egui::Painter, cell: Rect, resp: &egui::Response, t: &Tokens, m: EditMode, state: &ModeCellState, label: &str) {
    let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
    // `on` means `cur == m`, or Grid showing Relative Grid: the active colour is always cur's.
    key_unfocused(p, cell, resp, if on { t.edit_mode_on(state.cur) } else { t.mode_off });
    let fg = if on { t.mode_on_text } else { t.mode_off_text };
    if m == EditMode::Grid && state.snap {
        // The Snap to Grid outline wears the Grid colour, so it never reads as the green of Slip.
        let grid = t.edit_mode_on(if state.cur.is_grid() { state.cur } else { EditMode::Grid });
        p.rect_stroke(cell, 1.0, Stroke::new(1.5, grid), StrokeKind::Inside);
    }
    if m == EditMode::Shuffle && state.locked {
        icons::draw(p, Rect::from_center_size(cell.center(), vec2(15.0, 15.0)), "lock", fg);
    } else {
        let txt = if m == EditMode::Grid && state.cur == EditMode::GridRelative { "REL GRID" } else { label };
        p.text(cell.center(), Align2::CENTER_CENTER, crate::localization::text(txt), bold(10.5), fg);
    }
    // Last, over the Snap to Grid outline.
    show_focus(p, cell, resp);
}

/// The Shuffle, Spot, Slip and Grid mode selector with its keyboard hints and relative-grid state.
fn edit_modes(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let ed = &app.engine.session().edit;
    let state = ModeCellState { cur: ed.edit_mode, snap: ed.flag(SNAP_TO_GRID), locked: ed.flag(SHUFFLE_LOCK) };
    let cmd = crate::shortcuts::shortcut_label("Cmd", ui.ctx().os() == egui::os::OperatingSystem::Mac);
    let modes = [
        (EditMode::Shuffle, 0, 0, "SHUFFLE", ["F1", "Alt+1"]),
        (EditMode::Spot, 1, 0, "SPOT", ["F3", "Alt+3"]),
        (EditMode::Slip, 0, 1, "SLIP", ["F2", "Alt+2"]),
        (EditMode::Grid, 1, 1, "GRID", ["F4", "Alt+4"]),
    ];
    let widest = modes
        .iter()
        .map(|m| m.3)
        .chain(["REL GRID"])
        .map(|l| ui.painter().layout_no_wrap(crate::localization::text(l).into(), bold(10.5), t.text).size().x)
        .fold(0.0, f32::max);
    group(ui, 2.0 * widest + 44.0, 52.0, |ui, r| {
        let inner = r.shrink(6.0);
        let cw = inner.width() / 2.0;
        let ch = inner.height() / 2.0;
        for (m, cx, cy, label, keys) in modes {
            let cell = Rect::from_min_size(pos2(inner.min.x + cw * cx as f32, inner.min.y + ch * cy as f32), vec2(cw, ch)).shrink(1.0);
            let resp = ui.interact(cell, ui.scope_id().with(("mode", label)), Sense::click());
            draw_mode_cell(ui.painter(), cell, &resp, &t, m, &state, label);
            let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label));
            if resp.clicked() {
                mode_click(app, m, ui.input(|i| i.modifiers));
            }
            // The first of its keys that was not given to another command, or a dash.
            let key = keys.into_iter().find(|k| !given_away(k)).unwrap_or("–");
            resp.on_hover_text(edit_mode_tooltip(m, state.locked, &cmd, key));
        }
    });
}

/// Shift adds Snap to Grid to Shuffle, Slip and Spot (on Grid it toggles it for the current mode);
/// Cmd/Ctrl on Shuffle toggles Shuffle Lock.
fn mode_click(app: &mut SoundApp, m: EditMode, mods: egui::Modifiers) {
    let cur = app.engine.session().edit.edit_mode;
    let _ = if m == EditMode::Shuffle && mods.command {
        app.run("edit.shuffle_lock", json!({}))
    } else if m == EditMode::Grid && mods.shift && !cur.is_grid() {
        app.run("edit.snap_to_grid", json!({}))
    } else {
        let id = match m {
            EditMode::Shuffle => "shuffle",
            EditMode::Spot => "spot",
            EditMode::Slip => "slip",
            _ => crate::shortcuts::grid_mode(app),
        };
        app.run("edit.mode", json!({"mode": id, "snap_to_grid": mods.shift}))
    };
}

fn zoom_group(app: &mut SoundApp, ui: &mut Ui) {
    let mac = ui.ctx().os().is_mac();
    group(ui, 128.0, 52.0, |ui, _| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, vec2(28.0, 22.0), "minus", false, &tip("Zoom out (Cmd+[)", "view.zoom_out", mac)).clicked() {
                    let _ = app.run("view.zoom_out", json!({}));
                }
                if icon_button(ui, vec2(30.0, 22.0), "wave", false, tip_of_keys("Waveform zoom in (Cmd+Alt+])", &["Cmd+Alt+]"])).clicked() {
                    let _ = app.run("view.waveform_zoom", json!({"factor": 2.0}));
                }
                if icon_button(ui, vec2(28.0, 22.0), "plus", false, &tip("Zoom in (Cmd+])", "view.zoom_in", mac)).clicked() {
                    let _ = app.run("view.zoom_in", json!({}));
                }
                if icon_button(ui, vec2(28.0, 22.0), "zoom", false, &tip("Fill window with session (Alt+A)", "view.zoom_fit", mac)).clicked() {
                    let w = ui.ctx().content_rect().width() - 420.0;
                    let _ = app.run("view.zoom_fit", json!({"width_px": w}));
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for i in 1..=5 {
                    let r = crate::widgets::text_toggle(
                        ui,
                        vec2(22.0, 18.0),
                        &i.to_string(),
                        false,
                        Color32::GRAY,
                        crate::localization::text("Zoom preset (click to recall, Cmd-click to store)"),
                    );
                    if r.clicked() {
                        let store = ui.input(|x| x.modifiers.command);
                        let _ = app.run("view.zoom_preset", json!({"preset": i, "store": store}));
                    }
                }
            });
        });
    });
}

/// The tool selector, including Smart-tool membership and Zoom Toggle.
fn tools(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let cur = app.engine.session().edit.tool;
    // 7 buttons of 36 + 6 gaps of 2 + the group's 2 x 5 padding: no dead strip on the right (#704).
    // ponytail: still a hand-counted width, stale if a button is added; upgrade: size the group from its content.
    group(ui, 7.0 * 36.0 + 6.0 * 2.0 + 10.0, 52.0, |ui, r| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 3.0);
            let row = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let toggled = app.engine.session().edit.zoom_toggle.is_some();
                let name = tip("Zoom Toggle (E)", "view.zoom_toggle", ui.ctx().os().is_mac());
                if icon_button(ui, vec2(36.0, 26.0), "zoom_toggle", toggled, &name).clicked() {
                    crate::edit_window::zoom_toggle(app);
                }
                for (tool, icon) in [
                    (Tool::Zoom, "zoom"),
                    (Tool::Trim, "trim"),
                    (Tool::Selector, "selector"),
                    (Tool::Grabber, "grabber"),
                    (Tool::Scrubber, "scrubber"),
                    (Tool::Pencil, "pencil"),
                ] {
                    let smart_member = cur == Tool::Smart && matches!(tool, Tool::Trim | Tool::Selector | Tool::Grabber);
                    let key = crate::shortcuts::tool_shortcut(tool).map(|k| crate::shortcuts::display_shortcut(k, ui.ctx().os().is_mac()));
                    let tip = format!("{}{}", crate::localization::text(tool.label()), key.map(|k| format!(" ({k})")).unwrap_or_default());
                    if icon_button(ui, vec2(36.0, 26.0), icon, cur == tool || smart_member, &tip).clicked() {
                        let _ = app.run("edit.tool", json!({"tool": tool.id()}));
                    }
                }
            });
            // Smart tool bracket above Trim/Selector/Grabber.
            let rr = row.response.rect;
            let bx0 = rr.min.x + 76.0;
            let bx1 = bx0 + 38.0 * 3.0 - 2.0;
            let bracket = Rect::from_min_max(pos2(bx0 - 2.0, r.min.y + 1.0), pos2(bx1 + 2.0, r.min.y + 5.0));
            let resp = ui.interact(bracket.expand2(vec2(0.0, 2.0)), ui.scope_id().with("smart"), Sense::click());
            ui.painter().rect_filled(bracket, 1.0, if cur == Tool::Smart { t.accent } else { t.tool_bracket_off });
            // All four sides of it: the toolbar cuts off what sticks out at the top.
            show_focus(ui.painter(), resp.rect.intersect(ui.clip_rect()), &resp);
            if resp.on_hover_text(tip_of_keys("Smart Tool (F6+F7 / F7+F8)", &["F6", "F7", "F8"])).clicked() {
                let _ = app.run("edit.tool", json!({"tool": "smart"}));
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let e = app.engine.session().edit.clone();
                for (id, icon, on, tip) in option_toggles(&e) {
                    if icon_button(ui, vec2(36.0, 18.0), icon, on, tip).clicked() {
                        let _ = app.run(id, json!({}));
                    }
                }
                let focus = e.keyboard_focus == "commands";
                if crate::widgets::text_toggle(
                    ui,
                    vec2(36.0, 18.0),
                    "a-z",
                    focus,
                    t.accent,
                    crate::localization::text("Commands Keyboard Focus (single-key editing)"),
                )
                .clicked()
                {
                    let _ = app.run("options.keyboard_focus", json!({}));
                }
            });
        });
    });
}

/// The Edit-window toolbar's option toggles: (command id, icon, on, tooltip).
fn option_toggles(e: &EditState) -> [(&'static str, &'static str, bool, &'static str); 6] {
    [
        ("options.tab_to_transient", "tab_transient", e.tab_to_transient, "Tab to Transient"),
        ("options.link_timeline_edit", "link", e.link_timeline_edit, "Link Timeline and Edit Selection"),
        ("options.link_track_edit", "link_track", e.link_track_edit, "Link Track and Edit Selection"),
        ("options.insertion_follows_playback", "insertion_follows", e.insertion_follows_playback, "Insertion Follows Playback"),
        ("options.mirrored_midi", "note", e.mirrored_midi, "Mirrored MIDI Editing"),
        ("options.automation_follows_edit", "wave", e.automation_follows_edit, "Automation Follows Edit"),
    ]
}

fn fmt_pos(app: &SoundApp, at: i64, f: TimeFormat) -> String {
    let s = app.engine.session();
    s.format_position(at, f)
}

/// Main and sub position counters with their format menus, selection readouts and dirty/device status.
fn counters(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let (main_fmt, sub_fmt, sel) = {
        let s = app.engine.session();
        (s.edit.main_counter, s.edit.sub_counter.unwrap_or(TimeFormat::Samples), s.edit.selection)
    };
    let pos = app.engine.counter_position();
    let (whole, _) = ui.allocate_exact_size(vec2(318.0 + SOLO_COLUMN, 64.0), Sense::hover());
    ui.painter().rect(whole, CornerRadius::same(4), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);
    // The readouts keep their places; the clear-solos key takes a column at the right edge.
    let r = Rect::from_min_max(whole.min, pos2(whole.max.x - SOLO_COLUMN, whole.max.y));
    clear_solos_key(app, ui, Rect::from_min_size(pos2(r.max.x, whole.min.y + 6.0), vec2(SOLO_COLUMN - 6.0, 20.0)));
    let main_r = Rect::from_min_max(r.min, pos2(r.min.x + 180.0, r.min.y + 44.0));
    let txt = fmt_pos(app, pos, main_fmt);
    ui.painter().text(pos2(main_r.max.x - 18.0, main_r.center().y), Align2::RIGHT_CENTER, txt, mono(26.0), t.counter_text);
    let resp = ui.interact(main_r, ui.scope_id().with("main_counter"), Sense::click());
    icons::draw(ui.painter(), Rect::from_center_size(pos2(main_r.max.x - 9.0, main_r.center().y), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
    show_focus(ui.painter(), main_r, &resp);
    format_menu(app, &resp, main_fmt, "view.main_counter");
    // Start / End / Length.
    let s = app.engine.session();
    let rows = [
        ("Start", fmt_pos(app, sel.start, main_fmt)),
        ("End", fmt_pos(app, sel.end, main_fmt)),
        ("Length", format_length(sel.start, sel.len(), main_fmt, s.sample_rate, &s.tempo, s.frame_rate)),
    ];
    for (i, (label, val)) in rows.iter().enumerate() {
        let y = r.min.y + 10.0 + i as f32 * 13.0;
        ui.painter().text(pos2(r.min.x + 214.0, y), Align2::RIGHT_CENTER, crate::localization::text(label), regular(11.0), t.counter_label);
        ui.painter().text(pos2(r.max.x - 8.0, y), Align2::RIGHT_CENTER, val, mono(11.0), t.counter_text);
    }
    // Sub counter row.
    let y = r.max.y - 11.0;
    ui.painter().line_segment([pos2(r.min.x + 6.0, r.max.y - 21.0), pos2(r.max.x - 6.0, r.max.y - 21.0)], Stroke::new(1.0, t.counter_rule));
    ui.painter().text(pos2(r.min.x + 10.0, y), Align2::LEFT_CENTER, crate::localization::text("Sub"), regular(11.0), t.counter_label);
    ui.painter().text(pos2(r.min.x + 150.0, y), Align2::RIGHT_CENTER, fmt_pos(app, pos, sub_fmt), mono(11.0), t.counter_text);
    let sub_r = Rect::from_min_max(pos2(r.min.x + 6.0, r.max.y - 20.0), pos2(r.min.x + 164.0, r.max.y - 2.0));
    let sub_resp = ui.interact(sub_r, ui.scope_id().with("sub_counter"), Sense::click());
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 158.0, y), vec2(8.0, 8.0)), "triangle_down", t.text_dim);
    show_focus(ui.painter(), sub_r, &sub_resp);
    format_menu(app, &sub_resp, sub_fmt, "view.sub_counter");
    let st = if app.engine.is_dirty() { "modified" } else { "saved" };
    let dev = app.player().map_or("no audio engine", |p| if p.silent { "silent clock" } else { "audio on" });
    ui.painter().text(
        pos2(r.max.x - 8.0, y),
        Align2::RIGHT_CENTER,
        format!("{} · {}", crate::localization::text(st), crate::localization::text(dev)),
        regular(10.0),
        t.text_dim,
    );
}

/// The width of the counters' clear-solos column.
const SOLO_COLUMN: f32 = 30.0;

/// The counters' solo key: lit while any track is soloed, and a click or Space/Enter clears every solo (#2002).
fn clear_solos_key(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let lit = app.engine.session().tracks.iter().any(|tr| tr.mixer.solo);
    let tip = crate::localization::text("Clear All Solos");
    // The visible letter leads the name, in every language.
    let name = crate::localization::text("S, Solo: Clear All Solos");
    let resp = ui.interact(r, ui.scope_id().with("clear_solos"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), lit, name));
    let (fill, ink) = solo_key_colours(&t, lit, resp.hovered());
    key_unfocused(ui.painter(), r, &resp, fill);
    ui.painter().text(r.center() - vec2(0.0, 1.0), Align2::CENTER_CENTER, "S", bold(11.0), ink);
    // Not colour alone: a lit key also underlines its letter.
    if let Some(bar) = solo_key_cue(r, lit) {
        ui.painter().rect_filled(bar, 0.0, ink);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r.expand(1.0), 3.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    if resp.on_hover_text(tip).clicked() {
        let _ = app.run("mix.clear_solos", json!({}));
    }
}

/// The solo key's face and letter: solo yellow while any track is soloed, else a plain key.
fn solo_key_colours(t: &Tokens, lit: bool, hovered: bool) -> (Color32, Color32) {
    if lit { (t.solo, t.text_dark) } else { (if hovered { t.button_hi } else { t.button }, t.text) }
}

/// The bar under the solo key's letter, drawn only while any track is soloed.
fn solo_key_cue(r: Rect, lit: bool) -> Option<Rect> {
    lit.then(|| Rect::from_center_size(pos2(r.center().x, r.max.y - 4.0), vec2(10.0, 2.0)))
}

/// A counter's time-format menu: picking a format runs `command` (`view.main_counter` or
/// `view.sub_counter`) with it.
fn format_menu(app: &mut SoundApp, resp: &egui::Response, current: TimeFormat, command: &str) {
    egui::Popup::menu(resp).show(|ui| {
        for f in TimeFormat::ALL {
            if ui.selectable_label(current == f, crate::localization::text(f.label())).clicked() {
                let _ = app.run(command, json!({"format": f.id()}));
            }
        }
    });
}

/// Draws the compact Grid and Nudge readouts and their scale menus.
fn grid_nudge(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let (grid, nudge, lines, grid_follow, nudge_follow, clips_markers) = {
        let e = &app.engine.session().edit;
        (e.grid, e.nudge, e.grid_lines, e.grid_follow_main, e.nudge_follow_main, e.grid_clips_markers)
    };
    let (r, _) = ui.allocate_exact_size(vec2(170.0, 64.0), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);
    let gl = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 8.0), vec2(48.0, 16.0));
    let resp = ui.interact(gl, ui.scope_id().with("grid_lines"), Sense::click());
    key(ui.painter(), gl, &resp, if lines { t.mode_on } else { t.counter_off });
    ui.painter().text(
        gl.center(),
        Align2::CENTER_CENTER,
        crate::localization::text("Grid"),
        bold(11.0),
        if lines { t.mode_on_text } else { t.mode_off_text },
    );
    if resp.on_hover_text(crate::localization::text("Show grid lines")).clicked() {
        let _ = app.run("view.grid_lines", json!({}));
    }
    let gr = Rect::from_min_max(pos2(r.min.x + 60.0, r.min.y + 6.0), pos2(r.max.x - 4.0, r.min.y + 26.0));
    let grid_label = if clips_markers { GridScale::ClipsMarkers.label().to_string() } else { compact_grid_label(app.engine.session(), grid) };
    if !clips_markers {
        draw_compact_note_icon(ui.painter(), gr, grid, t.counter_text);
    }
    ui.painter().text(pos2(gr.max.x - 14.0, gr.center().y), Align2::RIGHT_CENTER, crate::localization::text(&grid_label), mono(11.0), t.counter_text);
    let gresp = ui.interact(gr, ui.scope_id().with("grid_value"), Sense::click());
    show_focus(ui.painter(), gr, &gresp);
    value_menu(app, &gresp, "view.grid", grid, grid_follow, clips_markers, true);
    ui.painter().text(pos2(r.min.x + 10.0, r.min.y + 44.0), Align2::LEFT_CENTER, crate::localization::text("Nudge"), regular(11.0), t.counter_label);
    let nr = Rect::from_min_max(pos2(r.min.x + 60.0, r.min.y + 34.0), pos2(r.max.x - 4.0, r.min.y + 54.0));
    draw_compact_note_icon(ui.painter(), nr, nudge, t.counter_text);
    ui.painter().text(
        pos2(nr.max.x - 14.0, nr.center().y),
        Align2::RIGHT_CENTER,
        compact_grid_label(app.engine.session(), nudge),
        mono(11.0),
        t.counter_text,
    );
    let nresp = ui.interact(nr, ui.scope_id().with("nudge_value"), Sense::click());
    show_focus(ui.painter(), nr, &nresp);
    value_menu(app, &nresp, "view.nudge", nudge, nudge_follow, false, false);
    for rr in [gr, nr] {
        icons::draw(ui.painter(), Rect::from_center_size(pos2(rr.max.x - 6.0, rr.center().y), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
    }
}

/// Formats a Grid/Nudge increment in the compact counter style for its time scale.
fn compact_grid_label(session: &Session, value: GridValue) -> String {
    match value {
        GridValue::Note { value, dotted, triplet } => {
            let at_tick = session.tempo.samples_to_ticks(session.edit.selection.start, session.sample_rate);
            let meter = session.tempo.meter_at_tick(at_tick);
            let mut ticks = if value == NoteValue::Bar { meter.ticks_per_bar() } else { value.ticks() };
            if dotted {
                ticks = ticks * 3 / 2;
            }
            if triplet {
                ticks = ticks * 2 / 3;
            }
            let per_bar = meter.ticks_per_bar().max(1);
            let per_beat = meter.ticks_per_beat().max(1);
            let bars = ticks / per_bar;
            let remaining = ticks % per_bar;
            format!("{bars}|{}|{:03}", remaining / per_beat, remaining % per_beat)
        }
        GridValue::Seconds(seconds) => {
            let samples = session.sample_rate.samples(seconds);
            format_length(session.edit.selection.start, samples, TimeFormat::MinSecs, session.sample_rate, &session.tempo, session.frame_rate)
        }
        GridValue::Frames(frames) => {
            let samples = session.frame_rate.samples_at_frame(frames, session.sample_rate);
            format!(
                "{}.00",
                format_length(session.edit.selection.start, samples, TimeFormat::Timecode, session.sample_rate, &session.tempo, session.frame_rate)
            )
        }
        GridValue::Timecode(value) => match value {
            TimecodeValue::Second => "00:00:01:00.00",
            TimecodeValue::FiveFrames => "00:00:00:05.00",
            TimecodeValue::Frame => "00:00:00:01.00",
            TimecodeValue::HalfFrame => "00:00:00:00.50",
            TimecodeValue::QuarterFrame => "00:00:00:00.25",
            TimecodeValue::SubFrame => "00:00:00:00.01",
        }
        .to_string(),
        GridValue::FeetFrames(value) => match value {
            FeetFramesValue::Foot => "1+00",
            FeetFramesValue::Frame => "0+01",
            FeetFramesValue::QuarterFrame => "0+00.25",
            FeetFramesValue::SubFrame => "0+00.01",
        }
        .to_string(),
        GridValue::Samples(samples) => samples.to_string(),
    }
}

/// Draws the musical symbol beside a compact Bars|Beats value.
fn draw_compact_note_icon(painter: &Painter, rect: Rect, value: GridValue, color: Color32) {
    let GridValue::Note { value, dotted, triplet } = value else { return };
    draw_note_value_icon(painter, Rect::from_min_size(pos2(rect.min.x + 1.0, rect.min.y + 2.0), vec2(14.0, 16.0)), value, dotted, triplet, color);
}

/// Draws a musical duration and its optional dotted or triplet modifier.
fn draw_note_value_icon(painter: &Painter, rect: Rect, value: NoteValue, dotted: bool, triplet: bool, color: Color32) {
    let stroke = Stroke::new(1.2, color);
    let head = pos2(rect.min.x + 4.0, rect.max.y - 3.5);
    if value == NoteValue::Bar {
        painter.line_segment([pos2(rect.min.x + 2.0, rect.min.y + 2.0), pos2(rect.min.x + 2.0, rect.max.y - 2.0)], stroke);
        painter.line_segment([pos2(rect.min.x + 5.0, rect.min.y + 2.0), pos2(rect.min.x + 5.0, rect.max.y - 2.0)], stroke);
        painter.line_segment([pos2(rect.min.x + 2.0, rect.min.y + 3.0), pos2(rect.min.x + 10.0, rect.min.y + 3.0)], stroke);
    } else {
        let hollow = matches!(value, NoteValue::Whole | NoteValue::Half);
        if hollow {
            painter.circle_stroke(head, 2.2, stroke);
        } else {
            painter.circle_filled(head, 2.2, color);
        }
        if value != NoteValue::Whole {
            let stem_x = head.x + 2.0;
            painter.line_segment([pos2(stem_x, head.y), pos2(stem_x, rect.min.y + 2.0)], stroke);
            let flags = match value {
                NoteValue::Eighth => 1,
                NoteValue::Sixteenth => 2,
                NoteValue::ThirtySecond => 3,
                NoteValue::SixtyFourth => 4,
                _ => 0,
            };
            for flag in 0..flags {
                let y = rect.min.y + 2.0 + flag as f32 * 2.0;
                painter.line_segment([pos2(stem_x, y), pos2(stem_x + 4.0, y + 2.5)], stroke);
            }
        }
    }
    if dotted {
        painter.circle_filled(pos2(rect.max.x - 1.5, head.y), 1.0, color);
    }
    if triplet {
        painter.text(pos2(rect.min.x, rect.min.y), Align2::LEFT_TOP, "3", regular(7.0), color);
    }
}

/// A note value's id in `view.grid` and `view.nudge`, before any dotted (`.`) or triplet (`t`) mark.
pub(crate) fn note_value_id(value: NoteValue) -> &'static str {
    match value {
        NoteValue::Bar => "1 bar",
        NoteValue::Whole => "whole",
        NoteValue::Half => "1/2",
        NoteValue::Quarter => "1/4",
        NoteValue::Eighth => "1/8",
        NoteValue::Sixteenth => "1/16",
        NoteValue::ThirtySecond => "1/32",
        NoteValue::SixtyFourth => "1/64",
    }
}

/// A note value's translated name, as the grid menus show it.
pub(crate) fn note_value_name(value: NoteValue) -> &'static str {
    match value {
        NoteValue::Bar => crate::localization::text("1 bar"),
        NoteValue::Whole => crate::localization::text("Whole note"),
        NoteValue::Half => crate::localization::text("1/2 note"),
        NoteValue::Quarter => crate::localization::text("1/4 note"),
        NoteValue::Eighth => crate::localization::text("1/8 note"),
        NoteValue::Sixteenth => crate::localization::text("1/16 note"),
        NoteValue::ThirtySecond => crate::localization::text("1/32 note"),
        NoteValue::SixtyFourth => crate::localization::text("1/64 note"),
    }
}

/// Shows the complete Grid or Nudge increment, scale, and follow-mode menu.
fn value_menu(app: &mut SoundApp, resp: &egui::Response, cmd: &str, current: GridValue, follow_main: bool, clips_markers: bool, allow_clips: bool) {
    egui::Popup::menu(resp).show(|ui| {
        ui.set_min_width(210.0);
        match current.scale() {
            GridScale::BarsBeats => {
                let selected = match current {
                    GridValue::Note { value, .. } => value,
                    _ => NoteValue::Sixteenth,
                };
                let suffix = match current {
                    GridValue::Note { dotted: true, .. } => ".",
                    GridValue::Note { triplet: true, .. } => "t",
                    _ => "",
                };
                for value in NoteValue::ALL {
                    let id = note_value_id(value);
                    menu_note_value(ui, app, cmd, selected == value, value, json!(format!("{id}{suffix}")));
                }
                ui.separator();
                let (value, dotted, triplet) = match current {
                    GridValue::Note { value, dotted, triplet } => (value, dotted, triplet),
                    _ => (NoteValue::Sixteenth, false, false),
                };
                let base = note_value_id(value);
                menu_modifier(ui, app, cmd, dotted, "Dotted", "·", json!(if dotted { base.to_string() } else { format!("{base}.") }));
                menu_modifier(ui, app, cmd, triplet, "Triplet", "3", json!(if triplet { base.to_string() } else { format!("{base}t") }));
            }
            GridScale::MinSecs => {
                for seconds in [1.0, 0.5, 0.1, 0.01, 0.001] {
                    let value = GridValue::Seconds(seconds);
                    menu_value(ui, app, cmd, current == value, &value.label(), json!({"seconds": seconds}));
                }
            }
            GridScale::Timecode => {
                for value in TimecodeValue::ALL {
                    let selected = current == GridValue::Timecode(value)
                        || matches!(
                            (current, value),
                            (GridValue::Frames(5), TimecodeValue::FiveFrames) | (GridValue::Frames(1), TimecodeValue::Frame)
                        );
                    menu_value(ui, app, cmd, selected, value.label(), json!({"timecode": value.id()}));
                }
            }
            GridScale::FeetFrames => {
                for value in FeetFramesValue::ALL {
                    menu_value(ui, app, cmd, current == GridValue::FeetFrames(value), value.label(), json!({"feet_frames": value.id()}));
                }
            }
            GridScale::Samples => {
                for samples in [10_000, 1_000, 100, 10, 2, 1] {
                    let value = GridValue::Samples(samples);
                    menu_value(ui, app, cmd, current == value, &value.label(), json!({"samples": samples}));
                }
            }
            GridScale::ClipsMarkers => {}
        }
        ui.separator();
        for scale in GridScale::TIME {
            let selected = !clips_markers && current.scale() == scale;
            if ui.selectable_label(selected, crate::localization::text(scale.label())).clicked() {
                let _ = app.run(cmd, json!({"format": scale.id(), "follow_main": false}));
                ui.close();
            }
        }
        if allow_clips && ui.selectable_label(clips_markers, crate::localization::text(GridScale::ClipsMarkers.label())).clicked() {
            let _ = app.run(cmd, json!({"format": GridScale::ClipsMarkers.id(), "follow_main": false}));
            ui.close();
        }
        ui.separator();
        if ui.selectable_label(follow_main, crate::localization::text("Follow Main Time Scale")).clicked() {
            let _ = app.run(cmd, json!({"follow_main": !follow_main}));
            ui.close();
        }
    });
}

/// Adds one text menu value and dispatches its command when selected.
fn menu_value(ui: &mut Ui, app: &mut SoundApp, cmd: &str, selected: bool, label: &str, value: serde_json::Value) {
    if ui.selectable_label(selected, crate::localization::text(label)).clicked() {
        let _ = app.run(cmd, json!({"value": value}));
        ui.close();
    }
}

/// Adds one musical value with its duration symbol.
fn menu_note_value(ui: &mut Ui, app: &mut SoundApp, cmd: &str, selected: bool, note: NoteValue, value: serde_json::Value) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        draw_note_value_icon(ui.painter(), rect, note, false, false, ui.visuals().text_color());
        menu_value(ui, app, cmd, selected, note.label(), value);
    });
}

/// Adds a dotted or triplet modifier with its compact symbol.
fn menu_modifier(ui: &mut Ui, app: &mut SoundApp, cmd: &str, selected: bool, label: &str, symbol: &str, value: serde_json::Value) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, symbol, regular(11.0), ui.visuals().text_color());
        menu_value(ui, app, cmd, selected, label, value);
    });
}

/// Whether a Record button is lit this frame: steadily while recording, and in Record Ready on
/// and off twice a second, so an armed transport is told apart from one that records.
pub(crate) fn record_lit(app: &SoundApp, ctx: &egui::Context) -> bool {
    if app.engine.transport.recording {
        return true;
    }
    if !app.record_ready() {
        return false;
    }
    let phase = ctx.input(|i| i.time) * 2.0;
    ctx.request_repaint_after_secs(((1.0 - phase.fract()) / 2.0) as f32);
    (phase as i64) % 2 == 0
}

/// Play and Wait for Note while the transport waits for a MIDI event: they flash with the Record
/// button. `None` while not waiting.
pub(crate) fn note_wait_lit(app: &SoundApp, ctx: &egui::Context) -> Option<bool> {
    app.waiting_for_note().then(|| record_lit(app, ctx))
}

/// The Wait for Note buttons' tooltip.
pub(crate) fn wait_for_note_tip() -> &'static str {
    crate::localization::text("Wait for Note: Record from stop waits, and the first MIDI event you play starts the pass at the start point")
}

/// The Record buttons' tooltip: they arm the transport; the keys that record at once on `os` (asked
/// at runtime, as the shortcuts do, so the web build in a Mac browser names Cmd+Space). When the
/// pass waits for a note (`waits`), the keys wait too. Keys given to other commands are named as
/// [`tip_with`] names them.
pub(crate) fn record_tip(os: egui::os::OperatingSystem, waits: bool) -> std::borrow::Cow<'static, str> {
    // macOS gives Cmd+Space to Spotlight unless the user frees it, so name F12 first.
    let mac = os == egui::os::OperatingSystem::Mac;
    let text = match (mac, waits) {
        (true, false) => "Record Ready (record at once: F12 or Cmd+Space)",
        (false, false) => "Record Ready (record at once: F12 or Ctrl+Space)",
        (true, true) => "Record Ready (F12 or Cmd+Space too, with Wait for Note on)",
        (false, true) => "Record Ready (F12 or Ctrl+Space too, with Wait for Note on)",
    };
    tip_with(text, "transport.record", Some("F12"), mac)
}

/// Read the click's own modifiers, even if the keys are up by the end of the
/// input pass. A keyboard or accessibility activation remains ordinary Play.
fn play_click_modifiers(resp: &egui::Response) -> egui::Modifiers {
    let Some(clicked) = [egui::PointerButton::Primary, egui::PointerButton::Secondary].into_iter().find(|&button| resp.clicked_by(button)) else {
        return egui::Modifiers::NONE;
    };
    resp.ctx.input(|i| {
        i.events
            .iter()
            .rev()
            .find_map(|event| match event {
                egui::Event::PointerButton { pressed: false, pos, button, modifiers } if *button == clicked && resp.rect.contains(*pos) => {
                    Some(*modifiers)
                }
                _ => None,
            })
            .unwrap_or(i.modifiers)
    })
}

/// The Edit toolbar and floating Transport share the same Play gestures and menu.
pub(crate) fn play_button(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2) {
    let t = Tokens::current();
    let playing = app.is_playing();
    // Waiting for a note, Play flashes with Record.
    let lit = playing || note_wait_lit(app, ui.ctx()) == Some(true);
    let mut looped = app.engine.session().edit.loop_playback;
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let name = crate::localization::text(if looped { "Play (Loop Playback)" } else { "Play" });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), playing, name));
    key_unfocused(ui.painter(), r, &resp, if lit { Color32::from_rgb(40, 90, 50) } else { key_fill(&resp) });
    let ink = if lit { Color32::from_rgb(120, 255, 140) } else { t.counter_text };
    if looped {
        icons::draw(ui.painter(), r, "loop", ink);
        icons::draw(ui.painter(), Rect::from_center_size(r.center(), vec2(12.0, 10.0)), "play", ink);
    } else {
        icons::draw(ui.painter(), r.shrink(5.0), "play", ink);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r.expand(1.0), 3.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    let mac = ui.ctx().os().is_mac();
    let resp = resp.on_hover_ui(|ui| {
        ui.label(&*tip("Play (Space)", "transport.play", mac));
        ui.label(crate::localization::text("Shift-click for Half-Speed Playback when stopped"));
        if mac {
            ui.label(crate::localization::text("Control-click to toggle Loop Playback when stopped"));
        }
        ui.label(crate::localization::text("Right-click or press Shift+F10 for playback options"));
    });
    // Half-Speed starts from the selection. Don't restart a running pass or
    // race a transport request that the host hasn't applied yet.
    let stopped = !playing && !app.engine.transport.recording && app.engine.transport_requests.is_empty();
    if (resp.clicked() || resp.secondary_clicked()) && !crate::widgets::context_menu_by_key(&resp) {
        let modifiers = play_click_modifiers(&resp);
        // macOS can deliver a Control-click as a secondary click. It owns
        // the gesture either way, so it must not also open the menu.
        if mac && modifiers == egui::Modifiers::CTRL {
            egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&resp));
            if stopped {
                let _ = app.run("options.loop_playback", json!({}));
            }
            return;
        }
        if resp.clicked() {
            if modifiers == egui::Modifiers::SHIFT {
                if stopped {
                    let _ = app.run("transport.half_speed", json!({}));
                }
            } else {
                let _ = app.run("transport.play", json!({}));
            }
        }
    }
    crate::widgets::context_menu(&resp, app.dialogs.open.is_none(), |ui| {
        ui.add_enabled_ui(stopped, |ui| {
            if ui.button(crate::localization::text("Half-Speed Playback")).clicked() {
                let _ = app.run("transport.half_speed", json!({}));
                ui.close();
            }
            if ui.checkbox(&mut looped, crate::localization::text("Loop Playback")).changed() {
                let _ = app.run("options.loop_playback", json!({"value": looped}));
                ui.close();
            }
        });
    });
}

fn transport(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let playing = app.is_playing();
    let recording = app.engine.transport.recording;
    let record_on = recording || app.record_ready();
    let record_lit = record_lit(app, ui.ctx());
    let looped = app.engine.session().edit.loop_playback;
    let mac = ui.ctx().os().is_mac();
    // 4 buttons of 38 + 3 gaps of 3 + the group's 2 x 5 padding (ponytail: hand-counted, as in `tools`).
    group(ui, 4.0 * 38.0 + 3.0 * 3.0 + 10.0, 64.0, |ui, g| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(3.0, 4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                if icon_button(ui, vec2(38.0, 28.0), "loop", looped, &tip("Loop Playback (Cmd+Shift+L)", "options.loop_playback", mac)).clicked() {
                    let _ = app.run("options.loop_playback", json!({}));
                }
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
                key(ui.painter(), r, &resp, key_fill(&resp));
                icons::draw(ui.painter(), r.shrink(5.0), "stop", if playing { t.text } else { t.accent });
                if resp.on_hover_text(&*tip("Stop (Space)", "transport.stop", mac)).clicked() {
                    let _ = app.run("transport.stop", json!({}));
                }
                play_button(app, ui, vec2(38.0, 28.0));
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
                key(ui.painter(), r, &resp, if record_lit { Color32::from_rgb(110, 30, 30) } else { key_fill(&resp) });
                icons::draw(ui.painter(), r.shrink(5.0), "record", t.rec);
                // Its state for assistive technology holds while the button flashes.
                let tip = record_tip(ui.ctx().os(), app.pass_waits_for_note());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, record_on, &*tip));
                let resp = resp.on_hover_text(&*tip);
                if let Some(why) = app.record_hint() {
                    // Below the whole group, so the hint covers none of its buttons.
                    let below = Rect::from_min_max(r.min, pos2(r.max.x, g.max.y));
                    egui::Tooltip::always_open(ui.ctx().clone(), resp.layer_id, resp.id, below).show(|ui| ui.label(why));
                }
                if resp.clicked() {
                    let _ = app.run("transport.record_ready", json!({}));
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (icon, cmd, name) in [
                    ("rtz", "transport.rtz", "Return to Zero (Home)"),
                    ("rewind", "transport.rewind", "Rewind"),
                    ("ffwd", "transport.fast_forward", "Fast Forward"),
                    ("end", "transport.go_to_end", "Go to End (End)"),
                ] {
                    let resp = icon_button(ui, vec2(38.0, 22.0), icon, false, &tip(name, cmd, mac));
                    // Rewind and Fast Forward act once when let go, even after a long hold.
                    let acts = if matches!(cmd, "transport.rewind" | "transport.fast_forward") { acts_on_release(&resp) } else { resp.clicked() };
                    if acts {
                        let _ = app.run(cmd, json!({}));
                    }
                }
            });
        });
    });
}

/// How far beside a small key a press still counts: craft-ui's bar takes it there, where egui alone would give a near miss
/// to the key.
const NEAR: f32 = 4.0;

/// Count-off, meter and tempo readouts; the tempo value edits the event at or before the playhead.
fn tempo_meter(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let (bpm, meter, countoff, click, bars) = {
        let s = app.engine.session();
        let tick = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        let m = s.tempo.meter_at_tick(tick);
        (s.tempo.tempo_at_tick(tick), format!("{}/{}", m.numerator, m.denominator), s.edit.countoff, s.edit.click, s.edit.countoff_bars)
    };
    let (r, _) = ui.allocate_exact_size(vec2(150.0, 64.0), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);
    let co = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 6.0), vec2(64.0, 15.0));
    let resp = ui.interact(co.expand(NEAR), ui.scope_id().with("countoff"), Sense::click());
    key(ui.painter(), co, &resp, if countoff { t.mode_on } else { t.counter_off });
    ui.painter().text(
        co.center(),
        Align2::CENTER_CENTER,
        crate::localization::text("Count Off"),
        bold(10.0),
        if countoff { t.mode_on_text } else { t.mode_off_text },
    );
    if resp.clicked() {
        let _ = app.run("options.countoff", json!({}));
    }
    ui.painter().text(
        pos2(r.max.x - 8.0, co.center().y),
        Align2::RIGHT_CENTER,
        crate::localized_format!("{bars} bars", bars = bars),
        mono(11.0),
        t.counter_text,
    );
    let wait_key = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 25.0), vec2(22.0, 14.0));
    wait_for_note_key(app, ui, wait_key);
    // Right-aligned before the Tap key, and clear of the Wait for Note key in every language.
    let label = crate::localization::text("Meter");
    let painter = ui.painter();
    let size = fitted_label_size(|size| painter.layout_no_wrap(label.to_owned(), regular(size), t.counter_label).size().x, METER_LABEL_ROOM);
    painter.text(pos2(r.min.x + 70.0, r.min.y + 32.0), Align2::RIGHT_CENTER, label, regular(size), t.counter_label);
    ui.painter().text(pos2(r.max.x - 8.0, r.min.y + 32.0), Align2::RIGHT_CENTER, meter, mono(11.0), t.counter_text);
    ui.painter().text(pos2(r.min.x + 70.0, r.min.y + 48.0), Align2::RIGHT_CENTER, crate::localization::text("Tempo"), regular(11.0), t.counter_label);
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 82.0, r.min.y + 48.0), vec2(13.0, 13.0)), "note", t.counter_text);
    tempo_value(app, ui, r.max.x - 8.0, r.min.y + 48.0, bpm);
    tap_key(app, ui, Rect::from_min_size(pos2(r.min.x + 76.0, r.min.y + 25.0), vec2(28.0, 13.0)));
    let clk = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 40.0), vec2(18.0, 18.0));
    icons::draw(ui.painter(), clk, "click", if click { t.counter_text } else { t.text_dim });
    let resp = ui.interact(clk.expand(NEAR), ui.scope_id().with("click"), Sense::click());
    show_focus(ui.painter(), clk.expand(1.0), &resp);
    if resp.on_hover_text(crate::localization::text("Click")).clicked() {
        let _ = app.run("options.click", json!({}));
    }
}

/// The room for the Meter label of the toolbar's MIDI controls: from 3 px after the Wait for Note
/// key (which ends at 28) to its right edge at 70.
const METER_LABEL_ROOM: f32 = 70.0 - 28.0 - 3.0;

/// The size of a counter label that has `room` (`width_at` measures it at a size): 11 pt, or
/// smaller for a translation too long for that, down to 7 pt.
fn fitted_label_size(width_at: impl Fn(f32) -> f32, room: f32) -> f32 {
    let width = width_at(11.0);
    if width <= room { 11.0 } else { (11.0 * room / width).max(7.0) }
}

/// The Wait for Note key of the toolbar's MIDI controls, beside Count Off: lit while on,
/// flashing while the transport waits for a MIDI event.
fn wait_for_note_key(app: &mut SoundApp, ui: &mut Ui, rect: Rect) {
    let t = Tokens::current();
    let on = app.wait_for_note();
    let lit = note_wait_lit(app, ui.ctx()).unwrap_or(on);
    let resp = ui.interact(rect, ui.scope_id().with("wait_for_note"), Sense::click());
    key(ui.painter(), rect, &resp, if lit { t.mode_on } else { t.counter_off });
    icons::draw(ui.painter(), Rect::from_center_size(rect.center(), vec2(11.0, 11.0)), "note", if lit { t.mode_on_text } else { t.mode_off_text });
    // Its state for assistive technology holds while it flashes.
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, crate::localization::text("Wait for Note")));
    if resp.on_hover_text(wait_for_note_tip()).clicked() {
        let _ = app.run("options.wait_for_note", json!({}));
    }
}

/// The tempo in effect at the playhead, right-aligned at `right`: drag it (Shift for fine steps),
/// or click and type.
fn tempo_value(app: &mut SoundApp, ui: &mut Ui, right: f32, y: f32, bpm: f64) {
    let t = Tokens::current();
    let w = ui.painter().layout_no_wrap(format!("{bpm:.4}"), mono(11.0), t.counter_text).size().x;
    // Up to the group's edge: craft-ui's bar takes a press just beside a field, which egui alone would give to the field,
    // and a selection often starts right of the last digit.
    let rect = Rect::from_min_max(pos2(right - w - 8.0, y - 10.0), pos2(right + 8.0, y + 10.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    c.style_mut().override_font_id = Some(mono(11.0));
    let v = c.visuals_mut();
    v.override_text_color = Some(t.counter_text);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.weak_bg_fill = Color32::TRANSPARENT;
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.counter_border);
    let mut value = bpm;
    let resp = c
        .add_sized(rect.size(), egui::DragValue::new(&mut value).speed(0.1).range(5.0..=1000.0).fixed_decimals(4))
        .accessible_name(crate::localization::text("Tempo (BPM)"));
    let step = "toolbar_tempo";
    if resp.changed() {
        let s = app.engine.session();
        let tick = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        let event = s.tempo.tempos().iter().rev().find(|e| e.tick <= tick).map_or(0, |e| e.tick);
        let at = s.tempo.tick_to_samples(event, s.sample_rate);
        let _ = app.engine.execute_merged("event.tempo", &json!({"bpm": value, "at": at}), step);
    }
    crate::widgets::end_value_edit(&mut app.engine, &resp, step);
    resp.on_hover_text(crate::localization::text("Drag to change the tempo (Shift: fine steps), or click to type it"));
}

/// Tap key: each click is a beat, and from the second one the tempo at the playhead follows the
/// clicks (`event.tap_tempo`).
fn tap_key(app: &mut SoundApp, ui: &mut Ui, rect: Rect) {
    let t = Tokens::current();
    // Not further down: the tempo field starts right below, and a press there is no tap.
    let hit = Rect::from_min_max(rect.min - vec2(NEAR, 3.0), rect.max + vec2(NEAR, 0.0));
    let resp = ui.interact(hit, ui.scope_id().with("tap_tempo"), Sense::click());
    key_unfocused(ui.painter(), rect, &resp, t.counter_off);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, crate::localization::text("Tap"), bold(10.0), t.mode_off_text);
    // Keyboard users see which control Enter will activate, as on the other toolbar keys.
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), 3.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localization::text("Tap Tempo")));
    // A mouse tap counts when the button goes down, on the beat, however long it is held; a keyboard or
    // accessibility activation, which has no press of its own, counts when it comes. A click pressed and released
    // in one frame is no longer down on the key but counts as its press.
    let (now, pressed) = ui.input(|i| (i.time * 1000.0, i.pointer.primary_pressed()));
    let mouse_click = resp.clicked_by(egui::PointerButton::Primary);
    if (pressed && (resp.is_pointer_button_down_on() || mouse_click)) || (resp.clicked() && !mouse_click) {
        let _ = app.run("event.tap_tempo", json!({"time_ms": now, "at": app.position()}));
    }
    resp.on_hover_text(crate::localization::text("Click on the beat to set the tempo"));
}

/// Draws the compact stereo main-output meter.
fn output_meter(app: &mut SoundApp, ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(26.0, 64.0), Sense::hover());
    let m = app.main_meter;
    let w = (r.width() - 6.0) / 2.0;
    for c in 0..2 {
        let rr = Rect::from_min_size(pos2(r.min.x + 2.0 + c as f32 * (w + 2.0), r.min.y), vec2(w, r.height()));
        crate::widgets::meter(ui, rr, m.level[c], m.hold[c], m.clip);
    }
    let name = crate::localization::text("Main output");
    if crate::widgets::clip_light(ui, r, ui.scope_id().with("toolbar_clip_light"), m.clip, name) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use egui_kittest::{Harness, kittest::Queryable};

    /// Builds a compact Grid/Nudge toolbar test harness.
    fn harness() -> Harness<'static, SoundApp> {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut harness = Harness::builder().with_size(vec2(700.0, 700.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let edit = &app.engine.session().edit;
                let (grid, grid_follow, clips, nudge, nudge_follow) =
                    (edit.grid, edit.grid_follow_main, edit.grid_clips_markers, edit.nudge, edit.nudge_follow_main);
                let grid_anchor = ui.button("Grid menu");
                value_menu(app, &grid_anchor, "view.grid", grid, grid_follow, clips, true);
                let nudge_anchor = ui.button("Nudge menu");
                value_menu(app, &nudge_anchor, "view.nudge", nudge, nudge_follow, false, false);
            },
            app,
        );
        harness.run_steps(3);
        harness
    }

    /// The Meter label of the MIDI controls never runs into the Wait for Note key beside it, in
    /// any language: a longer translation is set smaller.
    #[test]
    fn the_meter_label_clears_the_wait_for_note_key_in_every_language() {
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
        output.textures_delta.clear();
        for language in crate::localization::Language::ALL {
            let label = language.text("Meter");
            let width_at = |size: f32| ctx.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), regular(size), Color32::WHITE).size().x);
            let size = fitted_label_size(width_at, METER_LABEL_ROOM);
            assert!(width_at(size) <= METER_LABEL_ROOM + 0.5, "{label:?} ({}): {} px at {size} pt", language.id(), width_at(size));
        }
    }

    /// Opens a toolbar value menu and lets the popup settle.
    fn open(harness: &mut Harness<SoundApp>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
    }

    /// The counters' solo key's letter reads at 4.5:1 lit and unlit, at rest and hovered, in both themes.
    #[test]
    fn the_solo_keys_letter_is_readable_in_both_themes() {
        fn lum(c: Color32) -> f64 {
            let lin = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        }
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            assert_ne!(solo_key_colours(&t, true, false).0, solo_key_colours(&t, false, false).0, "{name}: lit and unlit look alike");
            // The underline, in the letter's colour, marks the lit key without relying on colour.
            let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(SOLO_COLUMN - 6.0, 20.0));
            assert!(solo_key_cue(r, true).is_some_and(|bar| r.contains_rect(bar)), "{name}: the lit key has its underline inside it");
            assert!(solo_key_cue(r, false).is_none(), "{name}: an unlit key has no underline");
            for (lit, hovered) in [(true, false), (true, true), (false, false), (false, true)] {
                let (fill, ink) = solo_key_colours(&t, lit, hovered);
                let (a, b) = (lum(fill), lum(ink));
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 4.5, "{name}: lit {lit}, hovered {hovered}: contrast {ratio:.2}");
            }
        }
    }

    /// Compact values use their corresponding counter formats and symbols.
    #[test]
    fn compact_grid_values_use_their_counter_formats() {
        let session = Session::default();
        let note = |value, dotted, triplet| GridValue::Note { value, dotted, triplet };
        assert_eq!(compact_grid_label(&session, note(NoteValue::Quarter, false, false)), "0|1|000");
        assert_eq!(compact_grid_label(&session, note(NoteValue::Eighth, false, true)), "0|0|320");
        assert_eq!(compact_grid_label(&session, GridValue::Seconds(0.001)), "0:00.001");
        assert_eq!(compact_grid_label(&session, GridValue::Timecode(TimecodeValue::Second)), "00:00:01:00.00");
        assert_eq!(compact_grid_label(&session, GridValue::Timecode(TimecodeValue::QuarterFrame)), "00:00:00:00.25");
        assert_eq!(compact_grid_label(&session, GridValue::FeetFrames(FeetFramesValue::Foot)), "1+00");
        assert_eq!(compact_grid_label(&session, GridValue::Samples(10_000)), "10000");
    }

    /// The Grid menu exposes every scale and retains its numeric value in Clips/Markers mode.
    #[test]
    fn grid_menu_exposes_each_scale_and_keeps_the_increment_in_clips_markers_mode() {
        let mut harness = harness();
        open(&mut harness, "Grid menu");
        for label in ["Bars|Beats", "Min:Secs", "Timecode", "Feet+Frames", "Samples", "Clips/Markers", "Follow Main Time Scale"] {
            let _ = harness.get_by_label(label);
        }
        for label in ["1 bar", "Whole note", "1/2 note", "1/4 note", "1/8 note", "1/16 note", "1/32 note", "1/64 note", "Dotted", "Triplet"] {
            let _ = harness.get_by_label(label);
        }

        harness.get_by_label("Timecode").click();
        harness.run_steps(3);
        open(&mut harness, "Grid menu");
        for label in ["1 second", "5 frames", "1 frame", "1/2 frame", "1/4 frame", "1 subframe"] {
            let _ = harness.get_by_label(label);
        }
        harness.get_by_label("1/4 frame").click();
        harness.run_steps(3);
        open(&mut harness, "Grid menu");
        harness.get_by_label("Clips/Markers").click();
        harness.run_steps(3);
        let edit = &harness.state().engine.session().edit;
        assert_eq!(edit.grid, GridValue::Timecode(TimecodeValue::QuarterFrame));
        assert!(edit.grid_clips_markers);
        open(&mut harness, "Grid menu");
        harness.get_by_label("1/2 frame").click();
        harness.run_steps(3);
        let edit = &harness.state().engine.session().edit;
        assert_eq!(edit.grid, GridValue::Timecode(TimecodeValue::HalfFrame));
        assert!(!edit.grid_clips_markers);
    }

    /// Selecting another musical increment preserves the active dotted or triplet modifier.
    #[test]
    fn note_menu_keeps_the_current_modifier_when_changing_value() {
        let mut harness = harness();
        harness.state_mut().run("view.grid", json!({"value": "1/8t"})).unwrap();
        harness.run_steps(3);
        open(&mut harness, "Grid menu");
        harness.get_by_label("1/16 note").click();
        harness.run_steps(3);
        assert_eq!(harness.state().engine.session().edit.grid, GridValue::Note { value: NoteValue::Sixteenth, dotted: false, triplet: true });
        open(&mut harness, "Grid menu");
        harness.get_by_label("Whole note").click();
        harness.run_steps(3);
        assert_eq!(harness.state().engine.session().edit.grid, GridValue::Note { value: NoteValue::Whole, dotted: false, triplet: true });
    }

    /// The Nudge menu exposes every numeric scale without the Grid-only Clips/Markers mode.
    #[test]
    fn nudge_menu_has_every_numeric_scale_but_no_clips_markers_mode() {
        let mut harness = harness();
        open(&mut harness, "Nudge menu");
        for label in ["Bars|Beats", "Min:Secs", "Timecode", "Feet+Frames", "Samples", "Follow Main Time Scale"] {
            let _ = harness.get_by_label(label);
        }
        assert_eq!(harness.query_all_by_label("Clips/Markers").count(), 0);
        harness.get_by_label("Samples").click();
        harness.run_steps(3);
        open(&mut harness, "Nudge menu");
        for label in ["10000 samples", "1000 samples", "100 samples", "10 samples", "2 samples", "1 sample"] {
            let _ = harness.get_by_label(label);
        }
    }

    /// #1262: the two link toggles differ only by their icon, so each option toggle needs its own.
    #[test]
    fn option_toggles_have_distinct_icons() {
        let toggles = option_toggles(&EditState::default());
        let timeline = toggles.iter().find(|t| t.0 == "options.link_timeline_edit").unwrap();
        let track = toggles.iter().find(|t| t.0 == "options.link_track_edit").unwrap();
        assert_ne!(timeline.1, track.1, "the timeline and track links need different icons");
        let mut icons: Vec<&str> = toggles.iter().map(|t| t.1).collect();
        icons.sort_unstable();
        icons.dedup();
        assert_eq!(icons.len(), toggles.len(), "every option toggle needs its own icon");
    }
}
