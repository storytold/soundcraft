//! The Edit window toolbar.

use crate::counter::{CounterEdit, CounterTarget, component_ranges, display as counter_display};
use crate::theme::{Tokens, bold, mono, regular};
use crate::widgets::{icon_button, key, key_fill};
use crate::{MainWindow, SoundApp, icons};
use egui::{Align2, Color32, CornerRadius, Key, Painter, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::edit::{SHUFFLE_LOCK, SNAP_TO_GRID};
use soundcraft_model::{AutoParam, EditMode, EditState, Session, Tool, TrackKind};
use soundcraft_time::{FeetFramesValue, GridScale, GridValue, NoteValue, Samples, TimeFormat, TimecodeValue, format_length};

pub const HEIGHT: f32 = 78.0;

fn group(ui: &mut Ui, w: f32, h: f32, add: impl FnOnce(&mut Ui, Rect)) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.toolbar_group, Stroke::new(1.0, t.group_border), StrokeKind::Inside);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink(5.0)).layout(egui::Layout::left_to_right(egui::Align::Min)));
    add(&mut child, r);
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.toolbar_bg);
    ui.add_space(4.0);
    // Solid bar: it takes its own strip under the groups instead of floating over their bottom row.
    // ponytail: HEIGHT (4 + 64 + the 10 pt bar) is sized for it by hand; taller groups would clip it.
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::horizontal()
        .id_salt("edit_toolbar_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                edit_modes(app, ui);
                zoom_group(app, ui);
                tools(app, ui);
                counters(app, ui);
                grid_nudge(app, ui);
                transport(app, ui);
                tempo_meter(app, ui);
                output_meter(app, ui);
            });
        });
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
    key(p, cell, resp, if on { t.edit_mode_on(state.cur) } else { t.mode_off });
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
}

/// The Shuffle, Spot, Slip and Grid mode selector with its keyboard hints and relative-grid state.
fn edit_modes(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let ed = &app.engine.session().edit;
    let state = ModeCellState { cur: ed.edit_mode, snap: ed.flag(SNAP_TO_GRID), locked: ed.flag(SHUFFLE_LOCK) };
    let cmd = crate::shortcuts::shortcut_label("Cmd", ui.ctx().os() == egui::os::OperatingSystem::Mac);
    let modes = [
        (EditMode::Shuffle, 0, 0, "SHUFFLE", "F1"),
        (EditMode::Spot, 1, 0, "SPOT", "F3"),
        (EditMode::Slip, 0, 1, "SLIP", "F2"),
        (EditMode::Grid, 1, 1, "GRID", "F4"),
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
        for (m, cx, cy, label, fkey) in modes {
            let cell = Rect::from_min_size(pos2(inner.min.x + cw * cx as f32, inner.min.y + ch * cy as f32), vec2(cw, ch)).shrink(1.0);
            let resp = ui.interact(cell, ui.scope_id().with(("mode", label)), Sense::click());
            draw_mode_cell(ui.painter(), cell, &resp, &t, m, &state, label);
            let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label));
            if resp.clicked() {
                mode_click(app, m, ui.input(|i| i.modifiers));
            }
            resp.on_hover_text(edit_mode_tooltip(m, state.locked, &cmd, fkey));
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
    group(ui, 128.0, 52.0, |ui, _| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(2.0, 3.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if icon_button(ui, vec2(28.0, 22.0), "minus", false, "Zoom out (Cmd+[)").clicked() {
                    let _ = app.run("view.zoom_out", json!({}));
                }
                if icon_button(ui, vec2(30.0, 22.0), "wave", false, "Waveform zoom in (Cmd+Alt+])").clicked() {
                    let _ = app.run("view.waveform_zoom", json!({"factor": 2.0}));
                }
                if icon_button(ui, vec2(28.0, 22.0), "plus", false, "Zoom in (Cmd+])").clicked() {
                    let _ = app.run("view.zoom_in", json!({}));
                }
                if icon_button(ui, vec2(28.0, 22.0), "zoom", false, "Fill window with session (Alt+A)").clicked() {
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
                if icon_button(ui, vec2(36.0, 26.0), "zoom_toggle", app.engine.session().edit.zoom_toggle.is_some(), "Zoom Toggle (E)").clicked() {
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
            if resp.on_hover_text(crate::localization::text("Smart Tool (F6+F7 / F7+F8)")).clicked() {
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
        (s.edit.main_counter, s.edit.sub_counter, s.edit.selection)
    };
    let pos = app.position();
    let (r, _) = ui.allocate_exact_size(vec2(350.0, 64.0), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);
    let main_y = r.min.y + 14.0;
    ui.painter().text(pos2(r.min.x + 10.0, main_y), Align2::LEFT_CENTER, crate::localization::text("Main"), regular(10.0), t.counter_label);
    let main_value = Rect::from_min_max(pos2(r.min.x + 40.0, r.min.y + 4.0), pos2(r.min.x + 158.0, r.min.y + 24.0));
    counter_field(app, ui, main_value, CounterTarget::Main, pos, main_fmt);
    let main_menu = Rect::from_min_max(pos2(r.min.x + 160.0, r.min.y + 4.0), pos2(r.min.x + 176.0, r.min.y + 24.0));
    let main_resp = ui.interact(main_menu, ui.scope_id().with("main_counter_format"), Sense::click());
    main_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), crate::localization::text("Main counter format")));
    icons::draw(ui.painter(), Rect::from_center_size(main_menu.center(), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
    egui::Popup::menu(&main_resp).show(|ui| {
        for f in TimeFormat::ALL {
            if ui.selectable_label(main_fmt == f, crate::localization::text(f.label())).clicked() {
                clear_counter_edit(app, ui);
                let _ = app.run("view.main_counter", json!({"format": f.id()}));
            }
        }
    });
    let sub_y = r.min.y + 34.0;
    ui.painter().text(pos2(r.min.x + 10.0, sub_y), Align2::LEFT_CENTER, crate::localization::text("Sub"), regular(10.0), t.counter_label);
    let sub_text = sub_fmt.map_or_else(|| "—".into(), |format| fmt_pos(app, pos, format));
    fitted_text(ui, Rect::from_min_max(pos2(r.min.x + 40.0, r.min.y + 25.0), pos2(r.min.x + 158.0, r.min.y + 44.0)), &sub_text, 20.0, t.counter_text);
    let sub_menu = Rect::from_min_max(pos2(r.min.x + 6.0, r.min.y + 25.0), pos2(r.min.x + 176.0, r.min.y + 44.0));
    let sub_resp = ui.interact(sub_menu, ui.scope_id().with("sub_counter_format"), Sense::click());
    sub_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), crate::localization::text("Sub counter format")));
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 168.0, sub_menu.center().y), vec2(9.0, 9.0)), "triangle_down", t.text_dim);
    egui::Popup::menu(&sub_resp).show(|ui| {
        if ui.selectable_label(sub_fmt.is_none(), crate::localization::text("Hidden")).clicked() {
            clear_counter_edit(app, ui);
            let _ = app.run("view.sub_counter", json!({"format": null}));
        }
        ui.separator();
        for format in TimeFormat::ALL {
            if ui.selectable_label(sub_fmt == Some(format), crate::localization::text(format.label())).clicked() {
                clear_counter_edit(app, ui);
                let _ = app.run("view.sub_counter", json!({"format": format.id()}));
            }
        }
    });

    let rows = [("Start", CounterTarget::Start, sel.start), ("End", CounterTarget::End, sel.end), ("Length", CounterTarget::Length, sel.len())];
    for (i, (label, target, value)) in rows.into_iter().enumerate() {
        let y = r.min.y + 9.0 + i as f32 * 13.0;
        ui.painter().text(pos2(r.min.x + 226.0, y), Align2::RIGHT_CENTER, crate::localization::text(label), regular(10.0), t.counter_label);
        let field = Rect::from_min_max(pos2(r.min.x + 230.0, y - 6.0), pos2(r.min.x + 344.0, y + 6.0));
        counter_field(app, ui, field, target, value, main_fmt);
    }

    let y = r.max.y - 10.0;
    ui.painter().line_segment([pos2(r.min.x + 6.0, r.max.y - 21.0), pos2(r.max.x - 6.0, r.max.y - 21.0)], Stroke::new(1.0, t.counter_rule));
    let cursor_at = app.cursor_readout.as_ref().map_or_else(|| "—".into(), |(at, _)| fmt_pos(app, *at, main_fmt));
    let cursor_value = app.cursor_readout.as_ref().map_or("—", |(_, value)| value.as_str());
    for x in [124.0, 202.0] {
        ui.painter().vline(r.min.x + x, r.max.y - 19.0..=r.max.y - 3.0, Stroke::new(1.0, t.counter_rule));
    }
    ui.painter().text(pos2(r.min.x + 10.0, y), Align2::LEFT_CENTER, crate::localization::text("Cursor"), regular(9.5), t.counter_label);
    let position_rect = Rect::from_min_max(pos2(r.min.x + 40.0, r.max.y - 19.0), pos2(r.min.x + 120.0, r.max.y - 3.0));
    fitted_text(ui, position_rect, &cursor_at, 9.5, t.counter_text);
    ui.interact(position_rect, ui.scope_id().with("cursor_position"), Sense::hover()).widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), crate::localization::text("Cursor position"));
        info.current_text_value = Some(cursor_at.clone());
        info
    });
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 135.0, y), vec2(12.0, 11.0)), "wave", t.counter_text);
    let value_rect = Rect::from_min_max(pos2(r.min.x + 144.0, r.max.y - 19.0), pos2(r.min.x + 198.0, r.max.y - 3.0));
    ui.interact(value_rect, ui.scope_id().with("cursor_value"), Sense::hover()).widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), crate::localization::text("Cursor value"));
        info.current_text_value = Some(cursor_value.to_owned());
        info
    });
    let value_font = fitted_mono(ui, cursor_value, 9.5, value_rect.width(), value_rect.height());
    ui.painter().text(pos2(value_rect.max.x, y), Align2::RIGHT_CENTER, cursor_value, value_font, t.counter_text);
    status_indicators(app, ui, Rect::from_min_max(pos2(r.min.x + 204.0, r.max.y - 19.0), pos2(r.max.x - 5.0, r.max.y - 3.0)));
}

/// Paints right-aligned monospaced text reduced to fit its rectangle.
fn fitted_text(ui: &Ui, rect: Rect, text: &str, maximum_size: f32, color: Color32) {
    ui.painter().text(
        pos2(rect.max.x, rect.center().y),
        Align2::RIGHT_CENTER,
        text,
        fitted_mono(ui, text, maximum_size, rect.width(), rect.height()),
        color,
    );
}

/// Chooses monospaced text that fits both dimensions of its field.
fn fitted_mono(ui: &Ui, text: &str, maximum_size: f32, width: f32, height: f32) -> egui::FontId {
    let mut size = maximum_size;
    while size > 1.0 {
        let measured = ui.painter().layout_no_wrap(text.into(), mono(size), Color32::WHITE).size();
        if measured.x <= width && measured.y <= height {
            break;
        }
        size -= 0.5;
    }
    mono(size)
}

/// Returns the stable focus id for one toolbar counter field.
fn counter_id(target: CounterTarget) -> egui::Id {
    egui::Id::unique(("toolbar_counter", target))
}

/// Cancels the provisional counter entry and releases its keyboard focus.
fn clear_counter_edit(app: &mut SoundApp, ui: &mut Ui) {
    if let Some(edit) = app.counter_edit.take() {
        ui.memory_mut(|memory| memory.surrender_focus(counter_id(edit.target)));
    }
}

/// Paints and handles pointer interaction for an editable counter field.
fn counter_field(app: &mut SoundApp, ui: &mut Ui, rect: Rect, target: CounterTarget, value: Samples, format: TimeFormat) {
    let t = Tokens::current();
    let (size, label) = match target {
        CounterTarget::Main => (21.0, "Main Counter"),
        CounterTarget::Start => (10.0, "Start"),
        CounterTarget::End => (10.0, "End"),
        CounterTarget::Length => (10.0, "Length"),
    };
    let shown = app
        .counter_edit
        .as_ref()
        .filter(|edit| edit.target == target && edit.format == format)
        .map_or_else(|| counter_display(app.engine.session(), target, value, format), |edit| edit.display(app.engine.session()));
    let font = fitted_mono(ui, &shown, size, rect.width(), rect.height());
    let galley = ui.painter().layout_no_wrap(shown.clone(), font.clone(), t.counter_text);
    let text_left = rect.max.x - galley.size().x;
    let highlight = app.counter_edit.as_ref().filter(|edit| edit.target == target && edit.format == format).map(|edit| {
        let char_width = ui.painter().layout_no_wrap("0".into(), font.clone(), t.counter_text).size().x;
        edit.unit.and_then(|unit| component_ranges(&shown, format).get(unit).cloned()).map_or_else(
            || Rect::from_min_max(pos2(text_left, rect.min.y), pos2(rect.max.x, rect.max.y)),
            |range| {
                Rect::from_min_max(
                    pos2(text_left + range.start as f32 * char_width, rect.min.y),
                    pos2(text_left + range.end as f32 * char_width, rect.max.y),
                )
            },
        )
    });
    if let Some(highlight) = highlight {
        ui.painter().rect_filled(highlight, 1.0, t.counter_text.gamma_multiply(0.86));
    }
    ui.painter().text(pos2(rect.max.x, rect.center().y), Align2::RIGHT_CENTER, &shown, font.clone(), t.counter_text);
    if let Some(highlight) = highlight {
        ui.painter().with_clip_rect(highlight).text(pos2(rect.max.x, rect.center().y), Align2::RIGHT_CENTER, &shown, font.clone(), t.counter_bg);
    }
    let response = ui.interact(rect, counter_id(target), Sense::click());
    response.clone().widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), crate::localization::text(label));
        info.current_text_value = Some(shown.clone());
        info
    });
    let active_here = app.counter_edit.as_ref().is_some_and(|edit| edit.target == target && edit.format == format);
    if active_here && ui.input(|input| input.pointer.primary_clicked()) && !response.hovered() {
        clear_counter_edit(app, ui);
    }
    if response.clicked() || response.gained_focus() {
        let was_active = active_here;
        let unit = was_active
            .then(|| {
                response.interact_pointer_pos().and_then(|point| {
                    if point.x < text_left || point.x >= rect.max.x {
                        return None;
                    }
                    let char_width = ui.painter().layout_no_wrap("0".into(), font, t.counter_text).size().x.max(1.0);
                    let index = ((point.x - text_left) / char_width).floor() as usize;
                    component_ranges(&shown, format).iter().position(|range| range.contains(&index))
                })
            })
            .flatten();
        let edit_value = app.counter_edit.as_ref().filter(|edit| was_active && edit.target == target).map_or(value, |edit| edit.value);
        app.counter_edit = Some(CounterEdit::new(target, format, edit_value, unit));
        response.request_focus();
    }
}

/// Routes counter-specific text and navigation keys while a counter edit is active.
pub(crate) fn handle_counter_keyboard(app: &mut SoundApp, ui: &mut Ui) {
    let edit_visible = app.ui.mix_separate || app.ui.window == MainWindow::Edit;
    if !edit_visible || crate::framework::overlay_open(app, ui.ctx()) {
        clear_counter_edit(app, ui);
        return;
    }
    if app.counter_edit.as_ref().is_some_and(|edit| edit.format != app.engine.session().edit.main_counter) {
        clear_counter_edit(app, ui);
    }
    if app.counter_edit.as_ref().is_some_and(|edit| {
        crate::framework::widget_has_keyboard(ui.ctx())
            && ui.memory(|memory| memory.focused()).is_some_and(|focused| focused != counter_id(edit.target))
    }) {
        clear_counter_edit(app, ui);
        return;
    }
    if app.counter_edit.is_none() {
        if crate::framework::widget_has_keyboard(ui.ctx()) {
            return;
        }
        let star = ui.input_mut(|input| {
            let found = input.events.iter().any(|event| matches!(event, egui::Event::Text(text) if text == "*"));
            if found {
                input.events.retain(|event| !matches!(event, egui::Event::Text(text) if text == "*"));
            }
            found
        });
        if star {
            let format = app.engine.session().edit.main_counter;
            app.counter_edit = Some(CounterEdit::new(CounterTarget::Main, format, app.position(), None));
            ui.memory_mut(|memory| memory.request_focus(counter_id(CounterTarget::Main)));
        } else {
            return;
        }
    }
    // Preserve event order: several fields may be entered in one frame (for example "200/400").
    enum Input {
        Digit(char),
        Unit(i32),
        Step(i64),
        Calculate(i64),
        NextField,
        Commit,
        Cancel,
    }
    let actions = ui.input_mut(|input| {
        let mut actions = Vec::new();
        input.events.retain(|event| match event {
            egui::Event::Text(text) if text.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, '.' | '/' | '+' | '-' | '−')) => {
                actions.extend(text.chars().map(|ch| match ch {
                    '.' => Input::Unit(1),
                    '/' => Input::NextField,
                    '+' => Input::Calculate(1),
                    '-' | '−' => Input::Calculate(-1),
                    digit => Input::Digit(digit),
                }));
                false
            }
            egui::Event::Key { key, pressed: true, modifiers, .. } if modifiers.is_none() => {
                let action = match key {
                    Key::ArrowLeft => Input::Unit(-1),
                    Key::ArrowRight => Input::Unit(1),
                    Key::ArrowUp => Input::Step(1),
                    Key::ArrowDown => Input::Step(-1),
                    Key::Plus => Input::Calculate(1),
                    Key::Minus => Input::Calculate(-1),
                    Key::Enter => Input::Commit,
                    Key::Escape => Input::Cancel,
                    _ => return true,
                };
                actions.push(action);
                false
            }
            _ => true,
        });
        actions
    });
    for action in actions {
        let session = app.engine.session_arc();
        let Some(edit) = app.counter_edit.as_mut() else { break };
        match action {
            Input::Digit(digit) => edit.digit(&session, digit),
            Input::Unit(direction) => edit.move_unit(direction, &session),
            Input::Step(direction) => edit.step(&session, direction),
            Input::Calculate(direction) => edit.begin_calculation(direction),
            Input::NextField if edit.target != CounterTarget::Main => {
                let (target, value) = (edit.target, edit.value);
                apply_counter_value(app, target, value);
                let next = match target {
                    CounterTarget::Start => CounterTarget::End,
                    CounterTarget::End => CounterTarget::Length,
                    CounterTarget::Length => CounterTarget::Start,
                    CounterTarget::Main => CounterTarget::Main,
                };
                let selection = app.engine.session().edit.selection;
                let value = match next {
                    CounterTarget::Main => app.position(),
                    CounterTarget::Start => selection.start,
                    CounterTarget::End => selection.end,
                    CounterTarget::Length => selection.len(),
                };
                app.counter_edit = Some(CounterEdit::new(next, session.edit.main_counter, value, None));
                ui.memory_mut(|memory| memory.request_focus(counter_id(next)));
            }
            Input::Commit => {
                let (target, value) = (edit.target, edit.value);
                apply_counter_value(app, target, value);
                clear_counter_edit(app, ui);
            }
            Input::Cancel => clear_counter_edit(app, ui),
            Input::NextField => {}
        }
    }
}

/// Commits a counter value through the corresponding scriptable engine commands.
fn apply_counter_value(app: &mut SoundApp, target: CounterTarget, value: Samples) {
    let selection = app.engine.session().edit.selection;
    match target {
        CounterTarget::Main => {
            let _ = app.run("edit.select", json!({"start": value}));
            let _ = app.run("transport.locate", json!({"at": value}));
        }
        CounterTarget::Start => {
            let _ = app.run("edit.select", json!({"start": value, "end": selection.end.max(value)}));
        }
        CounterTarget::End => {
            let _ = app.run("edit.select", json!({"start": selection.start.min(value), "end": value}));
        }
        CounterTarget::Length => {
            let _ = app.run("edit.select", json!({"start": selection.start, "end": selection.start.saturating_add(value)}));
        }
    }
}

/// Paints session status badges and dispatches their available actions.
fn status_indicators(app: &mut SoundApp, ui: &mut Ui, rect: Rect) {
    let t = Tokens::current();
    let now = ui.input(|input| input.time);
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    let revision = app.engine.revision;
    let (timeline_online, session_online) = match app.media_status {
        Some((_, checked_at, status)) if now >= checked_at && now - checked_at < 1.0 => status,
        _ => {
            let status = soundcraft_engine::inspect::media_online(app.engine.session());
            app.media_status = Some((revision, now, status));
            status
        }
    };
    let overload = app.meter_snapshot.delay_compensation_overloaded;
    let delay = app.engine.session().edit.delay_compensation;
    let busy = app.bounce.is_some() || app.imports.busy();
    let freeze_eligible = |track: &&soundcraft_model::Track| {
        app.engine.session().track_shown(track) && !track.inactive && matches!(track.kind, TrackKind::Audio | TrackKind::Aux | TrackKind::Instrument)
    };
    let frozen = app.engine.session().tracks.iter().filter(freeze_eligible).any(|track| track.frozen);
    let solo = app.engine.session().tracks.iter().any(|track| track.mixer.solo);
    let position = app.position();
    let mute = app.engine.session().tracks.iter().any(|track| {
        track.mixer.mute
            || (track.mixer.automation_mode.reads() && track.lane(&AutoParam::Mute).is_some_and(|lane| lane.value_at(position, 0.0) >= 0.5))
    });
    let green = t.counter_text;
    let red = t.rec;
    let dim = t.counter_off;
    let specs = [
        (
            "TL",
            16.0,
            if timeline_online { green } else { red },
            if timeline_online { "Timeline media is online" } else { "Timeline media needs attention" },
            0u8,
        ),
        (
            "S",
            14.0,
            if session_online { green } else { red },
            if session_online { "Session media is online" } else { "Session media needs attention (click for details)" },
            1,
        ),
        (
            "Dly",
            22.0,
            if !delay {
                dim
            } else if overload {
                red
            } else {
                green
            },
            if !delay {
                "Delay compensation is inactive"
            } else if overload {
                "Delay compensation is overloaded"
            } else {
                "Delay compensation is active"
            },
            2,
        ),
        (
            "Bg",
            16.0,
            if app.task_error.is_some() {
                red
            } else if busy {
                green
            } else {
                dim
            },
            if app.task_error.is_some() {
                "A background task needs attention (click to open)"
            } else if busy {
                "A background task is running (click to open)"
            } else {
                "No background tasks (click to open)"
            },
            3,
        ),
        (
            "Frz",
            18.0,
            if frozen { green } else { dim },
            if frozen {
                "Frozen tracks (Option/Alt-click or Enter toggles all eligible tracks)"
            } else {
                "No frozen tracks (Option/Alt-click or Enter toggles all eligible tracks)"
            },
            4,
        ),
        ("S", 14.0, if solo { t.solo } else { dim }, if solo { "Soloed tracks (click to clear)" } else { "No soloed tracks" }, 5),
        ("M", 14.0, if mute { t.mute } else { dim }, if mute { "Muted tracks" } else { "No muted tracks" }, 6),
    ];
    let total: f32 = specs.iter().map(|(_, width, _, _, _)| *width + 2.0).sum();
    let mut x = rect.max.x - total;
    for (label, width, color, tip, action) in specs {
        let badge = Rect::from_min_size(pos2(x, rect.min.y), vec2(width, rect.height()));
        let active = match action {
            0 => timeline_online,
            1 => session_online,
            2 => delay && !overload,
            3 => busy || app.task_error.is_some(),
            4 => frozen,
            5 => solo,
            _ => mute,
        };
        let attention = (action <= 1 && !active) || (action == 2 && delay && overload) || (action == 3 && app.task_error.is_some());
        status_indicator(app, ui, badge, (label, color, tip, action), active, attention);
        x += width + 2.0;
    }
}

/// Draws one accessible status badge and handles its pointer or keyboard action.
fn status_indicator(app: &mut SoundApp, ui: &mut Ui, badge: Rect, spec: (&'static str, Color32, &'static str, u8), active: bool, attention: bool) {
    let (label, color, tip, action) = spec;
    let t = Tokens::current();
    let dim = t.counter_off;
    let actionable = matches!(action, 1 | 3 | 4) || (action == 5 && active);
    let response = ui.interact(badge, ui.scope_id().with(("counter_status", action)), if actionable { Sense::click() } else { Sense::hover() });
    let previous = ui.ctx().data_mut(|data| {
        let id = response.id.with("announced_status");
        let previous = data.get_temp::<(bool, &'static str)>(id);
        data.insert_temp(id, (active, tip));
        previous
    });
    if previous.is_some_and(|previous| previous != (active, tip)) {
        craft_ui::runtime::access::announce(ui.ctx(), crate::localization::text(tip), craft_ui::runtime::access::Politeness::Polite);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            if actionable { egui::Role::Button } else { egui::Role::Label },
            ui.is_enabled(),
            active,
            format!("{}: {}", crate::localization::text(label), crate::localization::text(tip)),
        )
    });
    let paint = color.gamma_multiply(if response.hovered() { 1.15 } else { 0.9 });
    match action {
        0 => icons::draw(ui.painter(), badge.shrink(2.0), "timeline_status", paint),
        1 => icons::draw(ui.painter(), badge.shrink(2.0), "session_status", paint),
        2 => {
            ui.painter().text(badge.center(), Align2::CENTER_CENTER, label, bold(8.5), paint);
        }
        3 => icons::draw(ui.painter(), badge.shrink(2.0), "task_status", paint),
        4 => icons::draw(ui.painter(), badge.shrink(2.0), "freeze", paint),
        _ => {
            ui.painter().rect_filled(badge, 1.0, color.gamma_multiply(if color == dim { 0.45 } else { 0.9 }));
            let foreground = if color == dim { t.counter_text.gamma_multiply(0.55) } else { t.mode_on_text };
            ui.painter().text(badge.center(), Align2::CENTER_CENTER, label, bold(9.0), foreground);
        }
    };
    if attention {
        ui.painter().text(badge.right_bottom(), Align2::RIGHT_BOTTOM, "!", bold(9.0), t.counter_text);
    } else if action >= 2 && !active {
        ui.painter().line_segment([badge.left_top() + vec2(2.0, 2.0), badge.right_bottom() - vec2(2.0, 2.0)], Stroke::new(1.0, t.counter_text));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(badge, 1.0, Stroke::new(1.0, t.counter_text), StrokeKind::Inside);
    }
    let response = response.on_hover_text(crate::localization::text(tip));
    let keyboard_activation = actionable
        && ui.is_enabled()
        && response.has_focus()
        && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Enter) || input.consume_key(egui::Modifiers::NONE, Key::Space));
    if response.clicked() || keyboard_activation {
        match action {
            1 => {
                let _ = app.run("window.audio_health", json!({"value": true}));
            }
            3 => {
                let _ = app.run("window.task_manager", json!({}));
            }
            4 if keyboard_activation || ui.input(|input| input.modifiers.alt) => {
                let _ = app.run("track.freeze_all", json!({}));
            }
            5 if active => {
                let _ = app.run("mix.clear_solos", json!({}));
            }
            _ => {}
        }
    }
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
                    let id = match value {
                        NoteValue::Bar => "1 bar",
                        NoteValue::Whole => "whole",
                        NoteValue::Half => "1/2",
                        NoteValue::Quarter => "1/4",
                        NoteValue::Eighth => "1/8",
                        NoteValue::Sixteenth => "1/16",
                        NoteValue::ThirtySecond => "1/32",
                        NoteValue::SixtyFourth => "1/64",
                    };
                    menu_note_value(ui, app, cmd, selected == value, value, json!(format!("{id}{suffix}")));
                }
                ui.separator();
                let (value, dotted, triplet) = match current {
                    GridValue::Note { value, dotted, triplet } => (value, dotted, triplet),
                    _ => (NoteValue::Sixteenth, false, false),
                };
                let base = match value {
                    NoteValue::Bar => "1 bar",
                    NoteValue::Whole => "whole",
                    NoteValue::Half => "1/2",
                    NoteValue::Quarter => "1/4",
                    NoteValue::Eighth => "1/8",
                    NoteValue::Sixteenth => "1/16",
                    NoteValue::ThirtySecond => "1/32",
                    NoteValue::SixtyFourth => "1/64",
                };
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

fn transport(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let playing = app.is_playing();
    let recording = app.engine.transport.recording;
    let looped = app.engine.session().edit.loop_playback;
    // 4 buttons of 38 + 3 gaps of 3 + the group's 2 x 5 padding (ponytail: hand-counted, as in `tools`).
    group(ui, 4.0 * 38.0 + 3.0 * 3.0 + 10.0, 64.0, |ui, g| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = vec2(3.0, 4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                if icon_button(ui, vec2(38.0, 28.0), "loop", looped, "Loop Playback (Cmd+Shift+L)").clicked() {
                    let _ = app.run("options.loop_playback", json!({}));
                }
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
                key(ui.painter(), r, &resp, key_fill(&resp));
                icons::draw(ui.painter(), r.shrink(5.0), "stop", if playing { t.text } else { t.accent });
                if resp.on_hover_text(crate::localization::text("Stop (Space)")).clicked() {
                    let _ = app.run("transport.stop", json!({}));
                }
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
                key(ui.painter(), r, &resp, if playing { Color32::from_rgb(40, 90, 50) } else { key_fill(&resp) });
                icons::draw(ui.painter(), r.shrink(5.0), "play", if playing { Color32::from_rgb(120, 255, 140) } else { t.counter_text });
                if resp.on_hover_text(crate::localization::text("Play (Space)")).clicked() {
                    let _ = app.run("transport.play", json!({}));
                }
                let (r, resp) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
                key(ui.painter(), r, &resp, if recording { Color32::from_rgb(110, 30, 30) } else { key_fill(&resp) });
                icons::draw(ui.painter(), r.shrink(5.0), "record", t.rec);
                // macOS gives Cmd+Space to Spotlight unless the user frees it, so name F12 first.
                let resp = resp.on_hover_text(crate::localization::text("Record (F12 or Cmd+Space)"));
                if let Some(why) = app.record_hint() {
                    // Below the whole group, so the hint covers none of its buttons.
                    let below = Rect::from_min_max(r.min, pos2(r.max.x, g.max.y));
                    egui::Tooltip::always_open(ui.ctx().clone(), resp.layer_id, resp.id, below).show(|ui| ui.label(why));
                }
                if resp.clicked() {
                    let _ = app.run("transport.record", json!({}));
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (icon, cmd, tip) in [
                    ("rtz", "transport.rtz", "Return to Zero (Home)"),
                    ("rewind", "transport.rewind", "Rewind"),
                    ("ffwd", "transport.fast_forward", "Fast Forward"),
                    ("end", "transport.go_to_end", "Go to End (End)"),
                ] {
                    if icon_button(ui, vec2(38.0, 22.0), icon, false, tip).clicked() {
                        let _ = app.run(cmd, json!({}));
                    }
                }
            });
        });
    });
}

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
    let resp = ui.interact(co, ui.scope_id().with("countoff"), Sense::click());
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
    ui.painter().text(pos2(r.min.x + 70.0, r.min.y + 32.0), Align2::RIGHT_CENTER, crate::localization::text("Meter"), regular(11.0), t.counter_label);
    ui.painter().text(pos2(r.max.x - 8.0, r.min.y + 32.0), Align2::RIGHT_CENTER, meter, mono(11.0), t.counter_text);
    ui.painter().text(pos2(r.min.x + 70.0, r.min.y + 48.0), Align2::RIGHT_CENTER, crate::localization::text("Tempo"), regular(11.0), t.counter_label);
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 82.0, r.min.y + 48.0), vec2(13.0, 13.0)), "note", t.counter_text);
    tempo_value(app, ui, r.max.x - 8.0, r.min.y + 48.0, bpm);
    let clk = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 40.0), vec2(18.0, 18.0));
    icons::draw(ui.painter(), clk, "click", if click { t.counter_text } else { t.text_dim });
    if ui.interact(clk, ui.scope_id().with("click"), Sense::click()).on_hover_text(crate::localization::text("Click")).clicked() {
        let _ = app.run("options.click", json!({}));
    }
}

/// The tempo in effect at the playhead, right-aligned at `right`: drag it (Shift for fine steps),
/// or click and type.
fn tempo_value(app: &mut SoundApp, ui: &mut Ui, right: f32, y: f32, bpm: f64) {
    let t = Tokens::current();
    let w = ui.painter().layout_no_wrap(format!("{bpm:.4}"), mono(11.0), t.counter_text).size().x;
    let rect = Rect::from_min_max(pos2(right - w - 4.0, y - 8.0), pos2(right + 4.0, y + 8.0));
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
    if resp.changed() {
        let s = app.engine.session();
        let tick = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        let event = s.tempo.tempos().iter().rev().find(|e| e.tick <= tick).map_or(0, |e| e.tick);
        let at = s.tempo.tick_to_samples(event, s.sample_rate);
        let _ = app.engine.execute_merged("event.tempo", &json!({"bpm": value, "at": at}), "toolbar_tempo");
    }
    if resp.drag_stopped() || resp.lost_focus() {
        app.engine.end_merge();
    }
    resp.on_hover_text(crate::localization::text("Drag to change the tempo (Shift: fine steps), or click to type it"));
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
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod counter_input_tests {
    use super::*;
    use crate::Services;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput};
    use egui_kittest::{Harness, kittest::Queryable};
    use soundcraft_engine::Engine;
    use soundcraft_time::Range;

    /// Builds the minimal application state used by counter input tests.
    fn app() -> SoundApp {
        SoundApp::new(Engine::default(), None, Services::default())
    }

    /// Long and signed counter values fit vertically as well as horizontally.
    #[test]
    fn counter_fonts_fit_the_complete_field_rectangle() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            for text in ["1042:21.177", "17:22:21:05", "3001976512", "−3001976512"] {
                for (width, height) in [(118.0, 20.0), (114.0, 12.0)] {
                    let font = fitted_mono(ui, text, 21.0, width, height);
                    let size = ui.painter().layout_no_wrap(text.into(), font, Color32::WHITE).size();
                    assert!(size.x <= width && size.y <= height, "{text}: {size:?}");
                }
            }
        });
        output.textures_delta.clear();
    }

    /// Repeated document edits cannot bypass the media filesystem check's cache interval.
    #[test]
    fn media_checks_are_throttled_across_session_revision_changes() {
        let ctx = egui::Context::default();
        let mut app = app();
        let mut draw = |time| {
            let mut output = ctx.run_ui(RawInput { time: Some(time), ..Default::default() }, |ui| {
                status_indicators(&mut app, ui, Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 20.0)));
            });
            output.textures_delta.clear();
        };
        draw(1.0);
        app.engine.session_mut().videos.push(soundcraft_model::VideoSource {
            id: soundcraft_model::SourceId(900),
            name: "Missing movie".into(),
            path: String::new(),
            width: 1,
            height: 1,
            frame_rate: 24.0,
            duration: 1.0,
            codec: "test".into(),
            offline: None,
        });
        let mut output = ctx.run_ui(RawInput { time: Some(1.25), ..Default::default() }, |ui| {
            status_indicators(&mut app, ui, Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 20.0)));
        });
        output.textures_delta.clear();
        assert_eq!(app.media_status.map(|(_, _, status)| status), Some((true, true)));
        let mut output = ctx.run_ui(RawInput { time: Some(2.25), ..Default::default() }, |ui| {
            status_indicators(&mut app, ui, Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 20.0)));
        });
        output.textures_delta.clear();
        assert_eq!(app.media_status.map(|(_, _, status)| status), Some((true, false)));
    }

    /// A modal Preferences window leaves counter values untouched and ends provisional input.
    #[test]
    fn preferences_hold_back_counter_input() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 100, None));
        app.ui.show_preferences = true;
        let before = app.engine.session().edit.selection;
        let mut output =
            ctx.run_ui(RawInput { events: vec![Event::Text("250".into())], ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert!(app.counter_edit.is_none());
        assert_eq!(app.engine.session().edit.selection, before);
    }

    /// A background error gets an accessible name and one announcement, without repeating each frame.
    #[test]
    fn status_changes_are_announced_once() {
        let mut fonts_ready = false;
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).build_ui_state(
            move |ui, state: &mut (SoundApp, Vec<String>)| {
                if !fonts_ready {
                    crate::fonts::install(ui.ctx(), false);
                    fonts_ready = true;
                    return;
                }
                status_indicators(&mut state.0, ui, Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 20.0)));
                state.1.extend(craft_ui::runtime::frame::take_output(ui.ctx()).announcements);
            },
            (app(), Vec::new()),
        );
        harness.run_steps(3);
        harness.state_mut().0.task_error = Some("Export failed".into());
        harness.run_steps(3);
        let _ = harness.get_by_label("Bg: A background task needs attention (click to open)");
        assert_eq!(harness.state().1.iter().filter(|text| text.contains("background task needs attention")).count(), 1);
    }

    /// Replacing a document discards its provisional entry and cached media report.
    #[test]
    fn replacing_the_document_cancels_provisional_counter_state() {
        let mut app = app();
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 250, None));
        app.media_status = Some((app.engine.revision, 1.0, (false, false)));
        app.audio_health_report = Some(Ok(json!({"healthy": false})));
        app.cursor_readout = Some((250, "0".into()));
        app.document_replaced();
        assert!(app.counter_edit.is_none());
        assert!(app.media_status.is_none());
        assert!(app.audio_health_report.is_none());
        assert!(app.cursor_readout.is_none());
    }

    /// Sends a complete primary-button click to the UI test harness.
    fn click(harness: &mut Harness<'_, SoundApp>, pos: Pos2) {
        for pressed in [true, false] {
            harness.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            harness.run();
        }
    }

    #[test]
    /// Selects the full value on first click and a single unit on the next click.
    fn first_counter_click_selects_all_and_second_click_selects_a_unit() {
        let mut fonts_ready = false;
        let mut harness = Harness::builder().with_size(vec2(500.0, 100.0)).build_ui_state(
            move |ui, app| {
                if !fonts_ready {
                    crate::fonts::install(ui.ctx(), true);
                    fonts_ready = true;
                    return;
                }
                counters(app, ui);
            },
            app(),
        );
        harness.run();
        let rect = harness.get_by_label("Main Counter").rect();
        click(&mut harness, pos2(rect.max.x - 4.0, rect.center().y));
        assert_eq!(harness.state().counter_edit.as_ref().and_then(|edit| edit.unit), None);
        click(&mut harness, pos2(rect.max.x - 4.0, rect.center().y));
        assert!(harness.state().counter_edit.as_ref().and_then(|edit| edit.unit).is_some());
    }

    #[test]
    /// Leaves counter shortcuts available while an unrelated text field has focus.
    fn another_focused_field_keeps_the_counter_shortcut() {
        let ctx = egui::Context::default();
        let mut app = app();
        let raw = RawInput { events: vec![Event::Text("*".into())], ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            ui.memory_mut(|memory| memory.request_focus(egui::Id::unique("another_text_field")));
            handle_counter_keyboard(&mut app, ui);
        });
        output.textures_delta.clear();
        assert!(app.counter_edit.is_none());
    }

    #[test]
    /// Keeps typed values local to the editor until Enter commits them.
    fn typing_is_local_until_enter_commits_the_selection() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("view.main_counter", json!({"format": "samples"})).unwrap();
        app.engine.session_mut().edit.selection = Range::new(100, 200);
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 100, None));
        let raw = RawInput { events: vec![Event::Text("150".into())], ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            ui.memory_mut(|memory| memory.request_focus(counter_id(CounterTarget::Start)));
            handle_counter_keyboard(&mut app, ui);
        });
        output.textures_delta.clear();
        assert_eq!(app.engine.session().edit.selection, Range::new(100, 200));
        assert_eq!(app.counter_edit.as_ref().map(|edit| edit.value), Some(150));

        let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let mut output = ctx.run_ui(RawInput { events: vec![enter], ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.engine.session().edit.selection, Range::new(150, 200));
        assert!(app.counter_edit.is_none());
    }

    #[test]
    /// Cancels an edit whose format no longer matches the main counter.
    fn changing_the_main_timebase_cancels_an_old_edit() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Main, TimeFormat::MinSecs, 0, None));
        app.run("view.main_counter", json!({"format": "timecode"})).unwrap();
        let mut output = ctx.run_ui(RawInput::default(), |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert!(app.counter_edit.is_none());
    }

    #[test]
    /// Keeps keyboard navigation active without relying on transient widget focus.
    fn arrows_keep_editing_active_without_transient_widget_focus() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Main, TimeFormat::MinSecs, 48_000, Some(1)));
        let right = Event::Key { key: Key::ArrowRight, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let mut output = ctx.run_ui(RawInput { events: vec![right], ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.counter_edit.as_ref().and_then(|edit| edit.unit), Some(2));

        let down = Event::Key { key: Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let mut output = ctx.run_ui(RawInput { events: vec![down], ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert!(app.counter_edit.is_some());
    }

    #[test]
    /// Collapses a range when the main counter is moved inside that range.
    fn main_entry_inside_a_selection_moves_to_a_point() {
        let mut app = app();
        app.engine.session_mut().edit.selection = Range::new(100, 300);
        apply_counter_value(&mut app, CounterTarget::Main, 200);
        assert_eq!(app.engine.session().edit.selection, Range::point(200));
        assert_eq!(app.engine.session().edit.playhead, 200);
    }

    #[test]
    /// Collapses invalid crossed selection bounds at the newly entered value.
    fn crossing_a_selection_boundary_collapses_it_at_the_edited_value() {
        let mut app = app();
        app.engine.session_mut().edit.selection = Range::new(100, 200);
        apply_counter_value(&mut app, CounterTarget::Start, 250);
        assert_eq!(app.engine.session().edit.selection, Range::point(250));

        app.engine.session_mut().edit.selection = Range::new(100, 200);
        apply_counter_value(&mut app, CounterTarget::End, 50);
        assert_eq!(app.engine.session().edit.selection, Range::point(50));
    }

    #[test]
    /// Commits one selection boundary and advances to the next with slash.
    fn slash_commits_one_selection_field_and_moves_to_the_next() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("view.main_counter", json!({"format": "samples"})).unwrap();
        app.engine.session_mut().edit.selection = Range::new(100, 300);
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 100, None));

        let raw = RawInput { events: vec![Event::Text("200/".into())], ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.engine.session().edit.selection, Range::new(200, 300));
        assert_eq!(app.counter_edit.as_ref().map(|edit| (edit.target, edit.value)), Some((CounterTarget::End, 300)));
    }

    /// Slash-delimited entries keep their order when several values arrive in one frame.
    #[test]
    fn batched_counter_input_commits_each_field_in_order() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("view.main_counter", json!({"format": "samples"})).unwrap();
        app.engine.session_mut().edit.selection = Range::new(100, 500);
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 100, None));
        let events = vec![
            Event::Text("200/400".into()),
            Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
        ];
        let mut output = ctx.run_ui(RawInput { events, ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.engine.session().edit.selection, Range::new(200, 400));
        assert!(app.counter_edit.is_none());
    }

    #[test]
    /// Applies counter arithmetic and closes the editor with a single Enter.
    fn calculator_entry_applies_and_closes_on_the_first_enter() {
        let ctx = egui::Context::default();
        let mut app = app();
        app.run("view.main_counter", json!({"format": "samples"})).unwrap();
        app.engine.session_mut().edit.selection = Range::new(1_000, 3_000);
        app.counter_edit = Some(CounterEdit::new(CounterTarget::Start, TimeFormat::Samples, 1_000, None));

        let raw = RawInput { events: vec![Event::Text("+250".into())], ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.counter_edit.as_ref().map(|edit| edit.value), Some(1_250));
        assert_eq!(app.engine.session().edit.selection, Range::new(1_000, 3_000));

        let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let mut output = ctx.run_ui(RawInput { events: vec![enter], ..Default::default() }, |ui| handle_counter_keyboard(&mut app, ui));
        output.textures_delta.clear();
        assert_eq!(app.engine.session().edit.selection.start, 1_250);
        assert!(app.counter_edit.is_none());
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

    /// Opens a toolbar value menu and lets the popup settle.
    fn open(harness: &mut Harness<SoundApp>, label: &str) {
        harness.get_by_label(label).click();
        harness.run_steps(3);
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
