//! The Edit window toolbar.

use crate::keymap::{given_away, tip, tip_of_keys, tip_with};
use crate::theme::{Tokens, bold, paint_numerals, regular};
use crate::widgets::{expose_menu_button, expose_toggle, show_focus};
use crate::{SoundApp, icons};
use craft_ui::buttons::ButtonOutput;
use craft_ui::contract::{Props as _, Show as _};
use egui::{Align2, Color32, CornerRadius, Painter, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::edit::{SHUFFLE_LOCK, SNAP_TO_GRID};
use soundcraft_model::{EditMode, EditState, Session, Tool};
use soundcraft_time::{FeetFramesValue, GridScale, GridValue, NoteValue, TimeFormat, TimecodeValue, format_length};

pub(crate) mod keys;

use keys::{
    face, frame_face, horizontal_zoom_key, icon_key, lit_fill, lit_ink, off_fill, preset_key, readout_key, solid_face, text_key, vertical_rocker,
};

pub const HEIGHT: f32 = 85.0;

/// The height of the sections, in the middle of the toolbar: what is left below is for the scroll bar.
const SECTION: f32 = 71.0;
/// The space on both sides of a section. Narrow: with wider ones they do not fit a 13-inch MacBook's window (#2605).
const PAD: f32 = 9.0;
/// Where the row of large keys starts in a section, and how high it is.
const LARGE: [f32; 2] = [6.0, 30.0];
/// The same of the row of small keys under it.
const SMALL: [f32; 2] = [48.0, 19.0];
/// A small key.
const SMALL_KEY: egui::Vec2 = vec2(31.0, SMALL[1]);
/// From the left edge of a small or transport key to that of the next.
const PITCH: f32 = 35.0;

/// A section `w` wide with a divider after it, as high as the toolbar. `add` gets the place for its controls.
pub(crate) fn section(ui: &mut Ui, w: f32, add: impl FnOnce(&mut Ui, Rect)) {
    let (r, _) = ui.allocate_exact_size(vec2(section_width(w), SECTION), Sense::hover());
    // The panel's own edge takes a point of the height. The bar cuts off what is painted in its padding, so clip anew.
    let top = (r.center().y - (HEIGHT - 1.0) / 2.0).round();
    let whole = egui::Rangef::new(top, top + HEIGHT - 1.0);
    let mut p = ui.painter().clone();
    p.set_clip_rect(Rect::from_x_y_ranges(p.clip_rect().x_range(), whole));
    p.vline(r.max.x - 0.5, whole, Stroke::new(1.0, Tokens::current().group_border));
    add(ui, r.shrink2(vec2(PAD, 0.0)));
}

/// How much of the toolbar a [`section`] `w` wide takes.
pub(crate) fn section_width(w: f32) -> f32 {
    w + 2.0 * PAD
}

/// The box of a readout, as wide as `r`, from `y` below its top and `h` high.
pub(crate) fn readout(ui: &Ui, r: Rect, y: f32, h: f32) -> Rect {
    let t = Tokens::current();
    let r = Rect::from_min_size(r.min + vec2(0.0, y), vec2(r.width(), h));
    ui.painter().rect(r, CornerRadius::same(2), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);
    r
}

/// The place of the box of two lines that the grid and Input Quantize have: from the section's top, and its height.
pub(crate) const TWO_LINES: [f32; 2] = [12.0, 46.0];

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
    let bar = Bar::new(crate::localization::text("Edit toolbar"), BarKind::Tool).tab_stops();
    keys::scope(ui, |ui| {
        bar.show(ui, |ui, _| {
            ui.spacing_mut().item_spacing.x = 0.0;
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
            // With the 12 the bar's padding at both ends takes.
            now = ui.cursor().min.x - start - quantize_width + 12.0;
        })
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
    solid_face(p, cell, resp, if on { t.edit_mode_on(state.cur) } else { t.mode_off });
    let fg = if on { t.mode_on_text } else { t.mode_off_text };
    if m == EditMode::Grid && state.snap {
        // The Snap to Grid outline wears the Grid colour, so it never reads as the green of Slip.
        let grid = t.edit_mode_on(if state.cur.is_grid() { state.cur } else { EditMode::Grid });
        p.rect_stroke(cell, 0.0, Stroke::new(1.5, grid), StrokeKind::Inside);
    }
    if m == EditMode::Shuffle && state.locked {
        icons::draw(p, Rect::from_center_size(cell.center(), vec2(15.0, 15.0)), "lock", fg);
    } else {
        p.text(cell.center(), Align2::CENTER_CENTER, crate::localization::text(mode_text(m, state.cur, label)), bold(10.5), fg);
    }
}

/// The English word on the cell of mode `m` while `cur` is the edit mode: Grid's cell tells Relative Grid apart.
fn mode_text(m: EditMode, cur: EditMode, label: &str) -> &str {
    if m == EditMode::Grid && cur == EditMode::GridRelative { "REL GRID" } else { label }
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
    // The cells' faces, a point apart, in a frame 2 wide with 5 around it.
    let face = vec2((widest + 12.0).ceil(), 15.0);
    let size = 2.0 * face + vec2(15.0, 15.0);
    section(ui, size.x, |ui, r| {
        let r = Rect::from_min_size(r.min + vec2(0.0, (SECTION - size.y) / 2.0), size);
        ui.painter().rect(r, 4.0, t.toolbar_group, Stroke::new(1.0, t.group_border), StrokeKind::Inside);
        ui.painter().rect_filled(r.shrink(5.0), 2.0, t.group_border);
        // Each cell with its border, which it shares with the next.
        let cells = r.shrink(6.0);
        let middle = cells.min + face + vec2(1.0, 1.0);
        let mut drawn = Vec::with_capacity(4);
        for (m, cx, cy, label, keys) in modes {
            let xs = if cx == 0 { cells.min.x..=middle.x + 1.0 } else { middle.x..=cells.max.x };
            let ys = if cy == 0 { cells.min.y..=middle.y + 1.0 } else { middle.y..=cells.max.y };
            let cell = Rect::from_x_y_ranges(xs, ys);
            let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
            // The first of its keys that was not given to another command, or a dash.
            let key = keys.into_iter().find(|k| !given_away(k)).unwrap_or("–");
            // The word on the cell, in the interface language; the id stays with the English one.
            let name = crate::localization::text(mode_text(m, state.cur, label));
            let button = keys::button(ui.scope_id().with(("mode", label)), name).selected(on).tooltip(edit_mode_tooltip(m, state.locked, &cmd, key));
            let resp = button.show_at(ui, cell).response;
            draw_mode_cell(ui.painter(), cell, &resp, &t, m, &state, label);
            // One of four, where craft-ui's button is a switch.
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
            if resp.clicked() {
                mode_click(app, m, ui.input(|i| i.modifiers));
            }
            // Inside the Snap to Grid outline, whose colour the focus would not stand out from.
            drawn.push((if m == EditMode::Grid && state.snap { cell.shrink(2.0) } else { cell }, resp));
        }
        // Last, over the borders the cells share.
        for (cell, resp) in &drawn {
            show_focus(ui.painter(), *cell, resp);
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

/// A row of keys in the section `r`, at `y` below its top and `h` high. The keys are placed without gaps.
fn key_row(ui: &mut Ui, r: Rect, [y, h]: [f32; 2]) -> Ui {
    let rect = Rect::from_min_size(r.min + vec2(0.0, y), vec2(r.width(), h));
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    row.spacing_mut().item_spacing.x = 0.0;
    row
}

/// The line between the two rows of keys of the section `r`.
fn row_divider(ui: &Ui, r: Rect) {
    ui.painter().hline(
        r.x_range(),
        (r.min.y + (LARGE[0] + LARGE[1] + SMALL[0]) / 2.0).floor() + 0.5,
        Stroke::new(1.0, Tokens::current().group_border),
    );
}

/// Shows the focus of joined keys again, over the border of the key drawn after each.
fn show_joined_focus(ui: &Ui, keys: &[ButtonOutput]) {
    for key in keys {
        show_focus(ui.painter(), key.rect, key);
    }
}

fn zoom_group(app: &mut SoundApp, ui: &mut Ui) {
    let mac = ui.ctx().os().is_mac();
    // Each key shares a border with the next: a row's widths, less a point for each shared border, make 90.
    section(ui, 90.0, |ui, r| {
        let mut top = key_row(ui, r, LARGE);
        let mut drawn = Vec::with_capacity(11);
        let alt = ui.input(|x| x.modifiers.alt);
        let drag_factor = |px: f32| 2.0_f64.powf((f64::from(px) / 80.0).clamp(-12.0, 12.0));

        let left_label = tip("Zoom out (Cmd+[)", "view.zoom_out", mac);
        let left_tip = crate::localized_format!("{label}; drag left/right to zoom", label = left_label);
        let left = horizontal_zoom_key(&mut top, vec2(15.0, LARGE[1]), "triangle_left", &left_label, &left_tip);
        if left.clicked {
            let _ = app.run("view.zoom_out", json!({}));
        }
        drawn.push(left.button);

        top.add_space(-1.0);
        let audio_up_label = tip_of_keys("Waveform zoom in (Cmd+Alt+])", &["Cmd+Alt+]"]);
        let audio_down_label = tip_of_keys("Waveform zoom out (Cmd+Alt+[)", &["Cmd+Alt+["]);
        let audio_up_tip = crate::localized_format!("{label}; drag up/down to zoom, Alt-click to reset", label = audio_up_label);
        let audio_down_tip = crate::localized_format!("{label}; drag up/down to zoom, Alt-click to reset", label = audio_down_label);
        let [audio_up, audio_down] = vertical_rocker(
            &mut top,
            vec2(32.0, LARGE[1]),
            icons::ZoomGlyph::Audio,
            (audio_up_label, &audio_up_tip),
            (audio_down_label, &audio_down_tip),
        );
        if audio_up.clicked {
            let params = if alt { json!({"value": 1.0}) } else { json!({"factor": 2.0}) };
            let _ = app.run("view.waveform_zoom", params);
        }
        if audio_down.clicked {
            let params = if alt { json!({"value": 1.0}) } else { json!({"factor": 0.5}) };
            let _ = app.run("view.waveform_zoom", params);
        }
        let audio_drag = audio_up.drag_px + audio_down.drag_px;
        if audio_drag != 0.0 {
            let _ = app.run("view.waveform_zoom", json!({"factor": drag_factor(audio_drag)}));
        }
        drawn.extend([audio_up.button, audio_down.button]);

        top.add_space(-1.0);
        let midi_up_label = tip_of_keys("MIDI zoom in (Cmd+Shift+])", &["Cmd+Shift+]"]);
        let midi_down_label = tip_of_keys("MIDI zoom out (Cmd+Shift+[)", &["Cmd+Shift+["]);
        let midi_up_tip = crate::localized_format!("{label}; drag up/down to zoom, Alt-click to reset", label = midi_up_label);
        let midi_down_tip = crate::localized_format!("{label}; drag up/down to zoom, Alt-click to reset", label = midi_down_label);
        let [midi_up, midi_down] =
            vertical_rocker(&mut top, vec2(31.0, LARGE[1]), icons::ZoomGlyph::Midi, (midi_up_label, &midi_up_tip), (midi_down_label, &midi_down_tip));
        if midi_up.clicked {
            let params = if alt { json!({"value": 1.0}) } else { json!({"factor": 2.0}) };
            let _ = app.run("view.midi_zoom", params);
        }
        if midi_down.clicked {
            let params = if alt { json!({"value": 1.0}) } else { json!({"factor": 0.5}) };
            let _ = app.run("view.midi_zoom", params);
        }
        let midi_drag = midi_up.drag_px + midi_down.drag_px;
        if midi_drag != 0.0 {
            let _ = app.run("view.midi_zoom", json!({"factor": drag_factor(midi_drag)}));
        }
        drawn.extend([midi_up.button, midi_down.button]);

        top.add_space(-1.0);
        let right_label = tip("Zoom in (Cmd+])", "view.zoom_in", mac);
        let right_tip = crate::localized_format!("{label}; drag left/right to zoom", label = right_label);
        let right = horizontal_zoom_key(&mut top, vec2(15.0, LARGE[1]), "triangle_right", &right_label, &right_tip);
        if right.clicked {
            let _ = app.run("view.zoom_in", json!({}));
        }
        drawn.push(right.button);

        let h_drag = left.drag_px + right.drag_px;
        if h_drag != 0.0 {
            let [x0, _, x1, _] = app.edit_layout.timeline;
            let params = if x1 > x0 { json!({"factor": drag_factor(h_drag), "width_px": x1 - x0}) } else { json!({"factor": drag_factor(h_drag)}) };
            let _ = app.run("view.zoom_by", params);
        }

        row_divider(ui, r);
        let mut presets = key_row(ui, r, SMALL);
        for (i, width) in [(1, 19.0), (2, 19.0), (3, 18.0), (4, 19.0), (5, 19.0)] {
            if i > 1 {
                presets.add_space(-1.0);
            }
            let tip = "Zoom preset (click to recall, Cmd-click to store)";
            // Each preset is named by its number, so the five are told apart.
            let name = format!("{} {i}", crate::localization::text("Zoom Preset"));
            let resp = preset_key(&mut presets, vec2(width, SMALL[1]), &i.to_string(), &name, tip);
            if resp.clicked() {
                let store = ui.input(|x| x.modifiers.command);
                let _ = app.run("view.zoom_preset", json!({"preset": i, "store": store}));
            }
            drawn.push(resp);
        }
        show_joined_focus(ui, &drawn);
    });
}

/// The tool selector, including Smart-tool membership and Zoom Toggle.
fn tools(app: &mut SoundApp, ui: &mut Ui) {
    const KEY: egui::Vec2 = vec2(38.0, LARGE[1]);
    /// Where the row of tools starts: Zoom Toggle, then the joined keys.
    const TOGGLE: f32 = 18.0;
    const KEYS: f32 = 54.0;
    /// The Smart Tool frame: how far it shows beside its three keys, and above them.
    const FRAME: egui::Vec2 = vec2(7.0, LARGE[0]);
    /// Where the second half of the options starts, and the divider before it.
    const EDITING: f32 = 174.0;
    const DIVIDER: f32 = 156.5;

    let t = Tokens::current();
    let cur = app.engine.session().edit.tool;
    let mac = ui.ctx().os().is_mac();
    // Six keys sharing borders, except where the frame shows between them.
    section(ui, KEYS + 6.0 * KEY.x - 3.0 + 2.0 * FRAME.x, |ui, r| {
        // Three keys, each sharing a border with the next, in the frame that selects the Smart Tool.
        let keys = Rect::from_min_size(pos2(r.min.x + KEYS + KEY.x + FRAME.x, r.min.y + LARGE[0]), vec2(3.0 * KEY.x - 2.0, KEY.y));
        let frame = Rect::from_min_max(keys.min - FRAME, pos2(keys.max.x + FRAME.x, keys.max.y));
        let lip = Rect::from_min_max(pos2(frame.min.x, r.min.y), pos2(frame.max.x, keys.min.y));
        let smart = ui.interact(lip, ui.scope_id().with("smart"), Sense::click());
        frame_face(ui.painter(), frame, &smart, if cur == Tool::Smart { lit_fill(&t) } else { t.tool_bracket_off });

        let mut top = key_row(ui, r, LARGE);
        top.add_space(TOGGLE);
        let toggled = app.engine.session().edit.zoom_toggle.is_some();
        if icon_key(&mut top, SMALL_KEY, "zoom_toggle", toggled, &tip("Zoom Toggle (E)", "view.zoom_toggle", mac)).clicked() {
            crate::edit_window::zoom_toggle(app);
        }
        top.add_space(KEYS - TOGGLE - SMALL_KEY.x);
        let mut drawn = Vec::with_capacity(6);
        // Each tool, its icon and the space before its key: the frame's side, or the border shared with the key before.
        for (tool, icon, before) in [
            (Tool::Zoom, "zoom", 0.0),
            (Tool::Trim, "trim", FRAME.x),
            (Tool::Selector, "selector", -1.0),
            (Tool::Grabber, "grabber", -1.0),
            (Tool::Scrubber, "scrubber", FRAME.x),
            (Tool::Pencil, "pencil", -1.0),
        ] {
            top.add_space(before);
            let smart_member = cur == Tool::Smart && matches!(tool, Tool::Trim | Tool::Selector | Tool::Grabber);
            let key = crate::shortcuts::tool_shortcut(tool).map(|k| crate::shortcuts::display_shortcut(k, mac));
            let tip = format!("{}{}", crate::localization::text(tool.label()), key.map(|k| format!(" ({k})")).unwrap_or_default());
            let resp = icon_key(&mut top, KEY, icon, cur == tool || smart_member, &tip);
            if resp.clicked() {
                let _ = app.run("edit.tool", json!({"tool": tool.id()}));
            }
            drawn.push(resp);
        }
        show_joined_focus(ui, &drawn);
        expose_toggle(&smart, crate::localization::text("Smart Tool"), cur == Tool::Smart);
        // All four sides of it: the toolbar cuts off what sticks out at the top.
        show_focus(ui.painter(), smart.rect.intersect(ui.clip_rect()), &smart);
        if smart.on_hover_text(tip_of_keys("Smart Tool (F6+F7 / F7+F8)", &["F6", "F7", "F8"])).clicked() {
            let _ = app.run("edit.tool", json!({"tool": "smart"}));
        }

        row_divider(ui, r);
        let mut options = key_row(ui, r, SMALL);
        let e = app.engine.session().edit.clone();
        for (i, (id, icon, on, tip)) in option_toggles(&e).into_iter().enumerate() {
            // Following and linking the selection on the left, the other editing options on the right.
            if i == 4 {
                let x = r.min.x + DIVIDER;
                options.painter().vline(x, r.min.y + SMALL[0]..=r.min.y + SMALL[0] + SMALL[1], Stroke::new(1.0, t.group_border));
                options.add_space(EDITING - 3.0 * PITCH - SMALL_KEY.x);
            } else if i > 0 {
                options.add_space(PITCH - SMALL_KEY.x);
            }
            if icon_key(&mut options, SMALL_KEY, icon, on, tip).clicked() {
                let _ = app.run(id, json!({}));
            }
        }
        options.add_space(PITCH - SMALL_KEY.x);
        let focus = e.keyboard_focus == "commands";
        if text_key(&mut options, SMALL_KEY, "a-z", focus, "Commands Keyboard Focus (single-key editing)").clicked() {
            let _ = app.run("options.keyboard_focus", json!({}));
        }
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
    section(ui, 313.0 + SOLO_COLUMN, |ui, r| {
        let whole = readout(ui, r, 0.0, SECTION);
        // The readouts keep their places; the clear-solos key takes a column at the right edge.
        let r = Rect::from_min_max(whole.min, pos2(whole.max.x - SOLO_COLUMN, whole.max.y));
        clear_solos_key(app, ui, Rect::from_min_size(pos2(r.max.x, whole.min.y + 6.0), vec2(SOLO_COLUMN - 6.0, SMALL[1])));
        // Down to the rule above the sub counter, so the counter is centred in its space.
        let main_r = Rect::from_min_max(r.min, pos2(r.min.x + 178.0, r.max.y - 23.0));
        let txt = fmt_pos(app, pos, main_fmt);
        paint_numerals(ui.painter(), pos2(main_r.max.x - 18.0, main_r.center().y), txt, 24.0, t.counter_text);
        let resp = ui.interact(main_r, ui.scope_id().with("main_counter"), Sense::click());
        icons::draw(ui.painter(), Rect::from_center_size(pos2(main_r.max.x - 9.0, main_r.center().y), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
        show_focus(ui.painter(), main_r, &resp);
        expose_menu_button(&resp, crate::localization::text("Main Counter"));
        format_menu(app, &resp, main_fmt, "view.main_counter");
        ui.painter().vline(r.min.x + 177.5, r.min.y + 6.0..=r.min.y + 44.0, Stroke::new(1.0, t.counter_rule));
        // Start / End / Length.
        let s = app.engine.session();
        let rows = [
            ("Start", fmt_pos(app, sel.start, main_fmt)),
            ("End", fmt_pos(app, sel.end, main_fmt)),
            ("Length", format_length(sel.start, sel.len(), main_fmt, s.sample_rate, &s.tempo, s.frame_rate)),
        ];
        for (i, (label, val)) in rows.iter().enumerate() {
            let y = r.min.y + 12.5 + i as f32 * 12.0;
            ui.painter().text(pos2(r.min.x + 219.0, y), Align2::RIGHT_CENTER, crate::localization::text(label), regular(11.0), t.counter_label);
            paint_numerals(ui.painter(), pos2(r.max.x - 8.0, y), val, 10.5, t.counter_text);
        }
        // Sub counter row.
        let y = r.max.y - 12.0;
        ui.painter().line_segment([pos2(r.min.x + 6.0, r.max.y - 22.0), pos2(r.max.x - 6.0, r.max.y - 22.0)], Stroke::new(1.0, t.counter_rule));
        ui.painter().text(pos2(r.min.x + 10.0, y), Align2::LEFT_CENTER, crate::localization::text("Sub"), regular(11.0), t.counter_label);
        paint_numerals(ui.painter(), pos2(r.min.x + 150.0, y), fmt_pos(app, pos, sub_fmt), 11.0, t.counter_text);
        let sub_r = Rect::from_min_max(pos2(r.min.x + 6.0, r.max.y - 21.0), pos2(r.min.x + 164.0, r.max.y - 3.0));
        let sub_resp = ui.interact(sub_r, ui.scope_id().with("sub_counter"), Sense::click());
        icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 158.0, y), vec2(8.0, 8.0)), "triangle_down", t.text_dim);
        show_focus(ui.painter(), sub_r, &sub_resp);
        expose_menu_button(&sub_resp, crate::localization::text("Sub Counter"));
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
    });
}

/// The width of the counters' clear-solos column.
const SOLO_COLUMN: f32 = 26.0;

/// The counters' solo key: lit while any track is soloed (a basic folder has no audio path, so a
/// solo flag stored on one doesn't count), and a click or Space/Enter clears every solo (#2002).
fn clear_solos_key(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let lit = app.engine.session().tracks.iter().any(|tr| tr.mixer.solo && tr.kind != soundcraft_model::TrackKind::BasicFolder);
    let tip = crate::localization::text("Clear All Solos");
    // The visible letter leads the name, in every language.
    let name = crate::localization::text("S, Solo: Clear All Solos");
    let resp = keys::button(ui.scope_id().with("clear_solos"), name).selected(lit).tooltip(tip).show_at(ui, r).response;
    let (fill, ink) = solo_key_colours(&t, lit, resp.hovered());
    face(ui.painter(), r, &resp, fill);
    ui.painter().text(r.center() - vec2(0.0, 1.0), Align2::CENTER_CENTER, "S", bold(11.0), ink);
    // Not colour alone: a lit key also underlines its letter.
    if let Some(bar) = solo_key_cue(r, lit) {
        ui.painter().rect_filled(bar, 0.0, ink);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r.expand(1.0), 0.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    // Its right-click menu picks the solo mode and Latch or X-OR, as Options › Solo Mode does.
    resp.context_menu(|ui| solo_mode_items(app, ui));
    if resp.clicked() {
        let _ = app.run("mix.clear_solos", json!({}));
    }
}

/// The Options › Solo Mode items, enabled and ticked as there, for the Solo key's right-click menu.
fn solo_mode_items(app: &mut SoundApp, ui: &mut Ui) {
    const LEAVES: [&str; 5] = ["SIP (Solo In Place)", "AFL (After Fader Listen)", "PFL (Pre Fader Listen)", "X-OR (Cancels Previous Solo)", "Latch"];
    for (i, leaf) in LEAVES.iter().enumerate() {
        if i == 3 {
            ui.separator();
        }
        let path = format!("Options > Solo Mode > {leaf}");
        let Some(id) = crate::menus::command_for_path(&path, &crate::menus::ui_aliases()) else { continue };
        let (enabled, checked) = crate::menus::item_state(app, &path, Some(&id));
        let label = crate::localization::text(leaf);
        let item = ui.add_enabled(enabled, egui::Button::selectable(checked, label));
        if item.clicked() {
            crate::menus::invoke_menu(app, &id, &path);
            ui.close();
        }
    }
}

/// The solo key's face and letter: solo yellow while any track is soloed, else a plain key.
fn solo_key_colours(t: &Tokens, lit: bool, hovered: bool) -> (Color32, Color32) {
    if lit { (t.solo, t.text_dark) } else { (off_fill(t, hovered), t.text) }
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
    section(ui, 148.0, |ui, r| {
        let r = readout(ui, r, TWO_LINES[0], TWO_LINES[1]);
        let gl = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 6.0), vec2(40.0, 13.0));
        let name = crate::localization::text("Grid");
        let button = keys::button(ui.scope_id().with("grid_lines"), name).tooltip(crate::localization::text("Show grid lines"));
        if readout_key(ui, button, gl, gl, name, 11.0, lines).clicked() {
            let _ = app.run("view.grid_lines", json!({}));
        }
        let gr = Rect::from_min_max(pos2(r.min.x + 50.0, r.min.y + 3.0), pos2(r.max.x - 4.0, r.min.y + 22.0));
        let grid_label = if clips_markers { GridScale::ClipsMarkers.label().to_string() } else { compact_grid_label(app.engine.session(), grid) };
        if !clips_markers {
            draw_compact_note_icon(ui.painter(), gr, grid, t.counter_text);
        }
        let grid_text = crate::localization::text(&grid_label);
        paint_numerals(ui.painter(), pos2(gr.max.x - 14.0, gr.center().y), grid_text, 11.0, t.counter_text);
        let gresp = ui.interact(gr, ui.scope_id().with("grid_value"), Sense::click());
        show_focus(ui.painter(), gr, &gresp);
        expose_menu_button(&gresp, crate::localization::text("Grid Value"));
        // The value is only painted: a screen reader gets it as the description.
        gresp.ctx.accesskit_node_builder(gresp.id, |node| node.set_description(grid_text));
        value_menu(app, &gresp, "view.grid", grid, grid_follow, clips_markers, true);
        ui.painter().text(
            pos2(r.min.x + 8.0, r.min.y + 33.5),
            Align2::LEFT_CENTER,
            crate::localization::text("Nudge"),
            regular(11.0),
            t.counter_label,
        );
        let nr = Rect::from_min_max(pos2(r.min.x + 50.0, r.min.y + 24.0), pos2(r.max.x - 4.0, r.min.y + 43.0));
        draw_compact_note_icon(ui.painter(), nr, nudge, t.counter_text);
        let nudge_text = compact_grid_label(app.engine.session(), nudge);
        paint_numerals(ui.painter(), pos2(nr.max.x - 14.0, nr.center().y), &nudge_text, 11.0, t.counter_text);
        ui.painter().hline(r.min.x + 6.0..=r.max.x - 6.0, r.min.y + 22.5, Stroke::new(1.0, t.counter_rule));
        let nresp = ui.interact(nr, ui.scope_id().with("nudge_value"), Sense::click());
        show_focus(ui.painter(), nr, &nresp);
        expose_menu_button(&nresp, crate::localization::text("Nudge Value"));
        nresp.ctx.accesskit_node_builder(nresp.id, |node| node.set_description(nudge_text));
        value_menu(app, &nresp, "view.nudge", nudge, nudge_follow, false, false);
        for rr in [gr, nr] {
            icons::draw(ui.painter(), Rect::from_center_size(pos2(rr.max.x - 6.0, rr.center().y), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
        }
    });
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

/// Paints a key's face and names the fill it has while it is off: the toolbar and the Transport window differ.
pub(crate) struct KeyFace {
    pub paint: fn(&Painter, Rect, &egui::Response, Color32),
    pub off: fn(&egui::Response) -> Color32,
}

/// The Edit toolbar and floating Transport share the same Play gestures and menu. Not craft-ui's button, which
/// reports no secondary click: Play has a menu, and macOS can deliver its Control-click as one.
pub(crate) fn play_button(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2, face: KeyFace) {
    let t = Tokens::current();
    let playing = app.is_playing();
    // Waiting for a note, Play flashes with Record.
    let lit = playing || note_wait_lit(app, ui.ctx()) == Some(true);
    let mut looped = app.engine.session().edit.loop_playback;
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let name = crate::localization::text(if looped { "Play (Loop Playback)" } else { "Play" });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), playing, name));
    (face.paint)(ui.painter(), r, &resp, if lit { Color32::from_rgb(40, 90, 50) } else { (face.off)(&resp) });
    let ink = if lit { Color32::from_rgb(120, 255, 140) } else { t.counter_text };
    if looped {
        icons::draw(ui.painter(), r, "loop", ink);
        icons::draw(ui.painter(), Rect::from_center_size(r.center(), vec2(12.0, 10.0)), "play", ink);
    } else {
        icons::draw(ui.painter(), r.shrink(3.0), "play", ink);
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
    const KEY: egui::Vec2 = vec2(SMALL_KEY.x, LARGE[1]);
    section(ui, 3.0 * PITCH + KEY.x, |ui, g| {
        let mut top = key_row(ui, g, LARGE);
        top.spacing_mut().item_spacing.x = PITCH - KEY.x;
        if icon_key(&mut top, KEY, "loop", looped, &tip("Loop Playback (Cmd+Shift+L)", "options.loop_playback", mac)).clicked() {
            let _ = app.run("options.loop_playback", json!({}));
        }
        let (id, r) = top.allocate_space(KEY);
        let resp = keys::button(id, &tip("Stop (Space)", "transport.stop", mac)).show_at(&mut top, r).response;
        face(ui.painter(), r, &resp, off_fill(&t, resp.hovered()));
        show_focus(ui.painter(), r, &resp);
        icons::draw(ui.painter(), r.shrink(3.0), "stop", if playing { t.text } else { t.accent });
        if resp.clicked() {
            let _ = app.run("transport.stop", json!({}));
        }
        play_button(app, &mut top, KEY, KeyFace { paint: face, off: |resp| off_fill(&Tokens::current(), resp.hovered()) });
        let (id, r) = top.allocate_space(KEY);
        // Its state for assistive technology holds while the button flashes.
        let name = record_tip(ui.ctx().os(), app.pass_waits_for_note());
        let resp = keys::button(id, &name).selected(record_on).show_at(&mut top, r).response;
        face(ui.painter(), r, &resp, if record_lit { Color32::from_rgb(110, 30, 30) } else { off_fill(&t, resp.hovered()) });
        show_focus(ui.painter(), r, &resp);
        icons::draw(ui.painter(), r.shrink(3.0), "record", t.rec);
        if let Some(why) = app.record_hint() {
            // Below the whole group, so the hint covers none of its buttons.
            let below = Rect::from_min_max(r.min, pos2(r.max.x, g.max.y));
            egui::Tooltip::always_open(ui.ctx().clone(), resp.layer_id, resp.id, below).show(|ui| ui.label(why));
        }
        if resp.clicked() {
            let _ = app.run("transport.record_ready", json!({}));
        }
        row_divider(ui, g);
        let mut bottom = key_row(ui, g, SMALL);
        bottom.spacing_mut().item_spacing.x = PITCH - KEY.x;
        for (icon, cmd, name) in [
            ("rtz", "transport.rtz", "Return to Zero (Home)"),
            ("rewind", "transport.rewind", "Rewind"),
            ("ffwd", "transport.fast_forward", "Fast Forward"),
            ("end", "transport.go_to_end", "Go to End (End)"),
        ] {
            let resp = icon_key(&mut bottom, SMALL_KEY, icon, None, &tip(name, cmd, mac));
            // Once when let go, also after a long hold, which `clicked` leaves out.
            if resp.clicks > 0 {
                let _ = app.run(cmd, json!({}));
            }
        }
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
    section(ui, 142.0, |ui, place| {
        let r = readout(ui, place, 0.0, 45.0);
        let co = Rect::from_min_size(pos2(r.min.x + 6.0, r.min.y + 4.0), vec2(56.0, 13.0));
        let name = crate::localization::text("Count Off");
        let button = keys::button(ui.scope_id().with("countoff"), name);
        if readout_key(ui, button, co.expand(NEAR), co, name, 10.0, countoff).clicked() {
            let _ = app.run("options.countoff", json!({}));
        }
        paint_numerals(ui.painter(), pos2(r.max.x - 8.0, co.center().y), crate::localized_format!("{bars} bars", bars = bars), 11.0, t.counter_text);
        ui.painter().text(
            pos2(r.min.x + 60.0, r.min.y + 23.0),
            Align2::RIGHT_CENTER,
            crate::localization::text("Meter"),
            regular(11.0),
            t.counter_label,
        );
        paint_numerals(ui.painter(), pos2(r.max.x - 8.0, r.min.y + 23.0), meter, 11.0, t.counter_text);
        ui.painter().text(
            pos2(r.min.x + 60.0, r.min.y + 35.0),
            Align2::RIGHT_CENTER,
            crate::localization::text("Tempo"),
            regular(11.0),
            t.counter_label,
        );
        icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 71.0, r.min.y + 35.0), vec2(13.0, 13.0)), "note", t.counter_text);
        tempo_value(app, ui, r.max.x - 8.0, r.min.y + 35.0, bpm);
        let mut keys = key_row(ui, place, SMALL);
        if icon_key(&mut keys, SMALL_KEY, "click", click, "Click").clicked() {
            let _ = app.run("options.click", json!({}));
        }
        tap_key(app, ui, Rect::from_min_size(place.min + vec2(PITCH, SMALL[0]), SMALL_KEY));
        wait_for_note_key(app, ui, Rect::from_min_size(place.min + vec2(2.0 * PITCH, SMALL[0]), SMALL_KEY));
    });
}

/// The Wait for Note key of the toolbar's MIDI controls, after Click and Tap: lit while on,
/// flashing while the transport waits for a MIDI event.
fn wait_for_note_key(app: &mut SoundApp, ui: &mut Ui, rect: Rect) {
    let t = Tokens::current();
    let on = app.wait_for_note();
    let lit = note_wait_lit(app, ui.ctx()).unwrap_or(on);
    // Its state for assistive technology holds while it flashes.
    let button = keys::button(ui.scope_id().with("wait_for_note"), crate::localization::text("Wait for Note")).selected(on);
    // The last key of the row: a press just right of it or below it still counts.
    let hit = Rect::from_min_max(rect.min, rect.max + vec2(NEAR, NEAR));
    let resp = keys::show_unpainted(ui, button.tooltip(wait_for_note_tip()), hit).response;
    face(ui.painter(), rect, &resp, if lit { lit_fill(&t) } else { off_fill(&t, resp.hovered()) });
    let ink = if lit { lit_ink(&t) } else { t.text };
    icons::draw(ui.painter(), Rect::from_center_size(rect.center(), vec2(13.0, 13.0)), "note", ink);
    show_focus(ui.painter(), rect, &resp);
    if resp.clicked() {
        let _ = app.run("options.wait_for_note", json!({}));
    }
}

/// The tempo in effect at the playhead, right-aligned at `right`: drag it (Shift for fine steps),
/// or click and type.
fn tempo_value(app: &mut SoundApp, ui: &mut Ui, right: f32, y: f32, bpm: f64) {
    let t = Tokens::current();
    // Measured with every digit a 4, Inter's widest: the box must not change width as the digits do.
    let widest = format!("{bpm:.4}").replace(|c: char| c.is_ascii_digit(), "4");
    let w = ui.painter().layout_no_wrap(widest, regular(11.0), t.counter_text).size().x;
    // Up to the group's edge: craft-ui's bar takes a press just beside a field, which egui alone would give to the field,
    // and a selection often starts right of the last digit.
    let rect = Rect::from_min_max(pos2(right - w - 8.0, y - 10.0), pos2(right + 8.0, y + 10.0));
    // The value fills the box and ends at `right`, under the numbers above it, however narrow its digits are.
    let layout = egui::Layout::centered_and_justified(egui::Direction::LeftToRight).with_main_align(egui::Align::Max);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    c.spacing_mut().button_padding.x = 8.0;
    c.style_mut().override_font_id = Some(regular(11.0));
    let v = c.visuals_mut();
    v.override_text_color = Some(t.counter_text);
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
        w.weak_bg_fill = Color32::TRANSPARENT;
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, t.counter_border);
    let mut value = bpm;
    let resp = c
        .add(egui::DragValue::new(&mut value).speed(0.1).range(5.0..=1000.0).fixed_decimals(4))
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
    // Not to the left, where the Click key is, nor to the right, where the Wait for Note key is,
    // nor up to the tempo field: a press there is no tap.
    let hit = Rect::from_min_max(rect.min, rect.max + vec2(0.0, NEAR));
    let button = keys::button(ui.scope_id().with("tap_tempo"), crate::localization::text("Tap Tempo"));
    let resp = keys::show_unpainted(ui, button.tooltip(crate::localization::text("Click on the beat to set the tempo")), hit).response;
    face(ui.painter(), rect, &resp, off_fill(&t, resp.hovered()));
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, crate::localization::text("Tap"), bold(10.0), t.text);
    // Keyboard users see which control Enter will activate, as on the other toolbar keys.
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), 0.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    // A mouse tap counts when the button goes down, on the beat, however long it is held; a keyboard or
    // accessibility activation, which has no press of its own, counts when it comes. A click pressed and released
    // in one frame is no longer down on the key but counts as its press.
    let (now, pressed) = ui.input(|i| (i.time * 1000.0, i.pointer.primary_pressed()));
    let mouse_click = resp.clicked_by(egui::PointerButton::Primary);
    if (pressed && (resp.is_pointer_button_down_on() || mouse_click)) || (resp.clicked() && !mouse_click) {
        let _ = app.run("event.tap_tempo", json!({"time_ms": now, "at": app.position()}));
    }
}

/// Draws the compact stereo main-output meter.
fn output_meter(app: &mut SoundApp, ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(26.0, SECTION), Sense::hover());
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

    /// The Solo key's right-click menu offers the solo modes as Options › Solo Mode does: AFL and PFL
    /// once the session has an AFL/PFL path, and picking one switches the mode.
    #[test]
    fn the_solo_keys_menu_switches_the_solo_mode() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        app.run("setup.afl_pfl_path", json!({"path": "Phones"})).unwrap();
        let mut harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(400.0, 300.0))
            .build_ui_state(|ui, app: &mut SoundApp| solo_mode_items(app, ui), app);
        harness.run_steps(2);
        harness.get_by_label("AFL (After Fader Listen)").click();
        harness.run_steps(2);
        assert_eq!(soundcraft_mix::listen_mode(harness.state().engine.session()), Some(soundcraft_mix::ListenMode::Afl));
        harness.get_by_label("X-OR (Cancels Previous Solo)").click();
        harness.run_steps(2);
        assert!(harness.state().engine.session().edit.solo_mode.contains("xor"));
    }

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
            let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(SOLO_COLUMN - 6.0, SMALL[1]));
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

    #[test]
    fn zoom_group_controls_horizontal_audio_and_midi_zoom() {
        use egui::accesskit::Role;

        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1470.0, 200.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                show(app, ui);
            },
            app,
        );
        h.ctx.set_os(egui::os::OperatingSystem::Mac);
        h.run_steps(4);

        for label in [
            "Zoom out (Cmd+[)",
            "Waveform zoom in (Cmd+Alt+])",
            "Waveform zoom out (Cmd+Alt+[)",
            "MIDI zoom in (Cmd+Shift+])",
            "MIDI zoom out (Cmd+Shift+[)",
            "Zoom in (Cmd+])",
        ] {
            let _ = h.get_by_role_and_label(Role::Button, label);
        }
        assert!(h.query_by_label("Fill window with session (Alt+A)").is_none(), "Fill window button was removed from the toolbar");

        let alt_click = |h: &mut Harness<SoundApp>, label: &str| {
            let pos = h.get_by_role_and_label(Role::Button, label).rect().center();
            let mods = egui::Modifiers::ALT;
            h.event(egui::Event::ModifiersChanged(mods));
            h.event(egui::Event::PointerMoved(pos));
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
            h.step();
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers: mods });
            h.step();
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
            h.run_steps(2);
        };

        let spp0 = h.state().engine.session().edit.zoom.samples_per_px;
        h.get_by_role_and_label(Role::Button, "Zoom out (Cmd+[)").click();
        h.run_steps(3);
        let spp1 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!(spp1 > spp0, "zoom out increased spp: {spp0} -> {spp1}");
        h.get_by_role_and_label(Role::Button, "Zoom in (Cmd+])").click();
        h.run_steps(3);
        let spp2 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!(spp2 < spp1, "zoom in decreased spp: {spp1} -> {spp2}");

        h.get_by_role_and_label(Role::Button, "Waveform zoom in (Cmd+Alt+])").click();
        h.run_steps(3);
        assert_eq!(h.state().engine.session().edit.zoom.waveform_zoom, 2.0);
        alt_click(&mut h, "Waveform zoom in (Cmd+Alt+])");
        assert_eq!(h.state().engine.session().edit.zoom.waveform_zoom, 1.0);
        h.get_by_role_and_label(Role::Button, "Waveform zoom out (Cmd+Alt+[)").click();
        h.run_steps(3);
        assert_eq!(h.state().engine.session().edit.zoom.waveform_zoom, 0.5);
        alt_click(&mut h, "Waveform zoom out (Cmd+Alt+[)");
        assert_eq!(h.state().engine.session().edit.zoom.waveform_zoom, 1.0);

        h.get_by_role_and_label(Role::Button, "MIDI zoom in (Cmd+Shift+])").click();
        h.run_steps(3);
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 2.0);
        alt_click(&mut h, "MIDI zoom in (Cmd+Shift+])");
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 1.0);
        h.get_by_role_and_label(Role::Button, "MIDI zoom out (Cmd+Shift+[)").click();
        h.run_steps(3);
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 0.5);
        alt_click(&mut h, "MIDI zoom out (Cmd+Shift+[)");
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 1.0);

        h.get_by_role_and_label(Role::Button, "MIDI zoom in (Cmd+Shift+])").focus();
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 2.0);
        h.get_by_role_and_label(Role::Button, "MIDI zoom out (Cmd+Shift+[)").focus();
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(soundcraft_engine::midi_zoom(&h.state().engine.session().edit), 1.0);
    }

    #[test]
    fn zoom_rocker_icons_keep_contrast_in_both_themes() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let base = off_fill(&t, false);
            for (state, fill) in
                [("rest", base), ("hover", off_fill(&t, true)), ("pressed", crate::widgets::shade(base, crate::widgets::PRESSED_SHADE[0]))]
            {
                let ratio = crate::theme::contrast_ratio(t.text, fill);
                assert!(ratio >= 4.5, "{name} {state}: contrast {ratio:.2}");
            }
        }
    }

    #[test]
    fn zoom_group_buttons_support_smooth_drag_without_spurious_click() {
        use egui::accesskit::Role;

        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1470.0, 200.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                show(app, ui);
            },
            app,
        );
        h.ctx.set_os(egui::os::OperatingSystem::Mac);
        h.run_steps(4);

        let drag_button = |h: &mut Harness<SoundApp>, label: &str, delta: egui::Vec2, return_to_start: bool| {
            let start = h.get_by_role_and_label(Role::Button, label).rect().center();
            let mods = egui::Modifiers::NONE;
            h.event(egui::Event::PointerMoved(start));
            h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
            h.step();
            let mid = start + delta * 0.5;
            let end = start + delta;
            h.event(egui::Event::PointerMoved(mid));
            h.step();
            h.event(egui::Event::PointerMoved(end));
            h.step();
            let release = if return_to_start {
                h.event(egui::Event::PointerMoved(mid));
                h.step();
                h.event(egui::Event::PointerMoved(start));
                h.step();
                start
            } else {
                end
            };
            h.event(egui::Event::PointerButton { pos: release, button: egui::PointerButton::Primary, pressed: false, modifiers: mods });
            h.run_steps(2);
        };

        let spp0 = h.state().engine.session().edit.zoom.samples_per_px;
        drag_button(&mut h, "Zoom out (Cmd+[)", vec2(44.0, 0.0), false);
        let spp1 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!(spp1 < spp0 * 0.8 && spp1 > spp0 * 0.6, "left arrow drag right should smoothly zoom in: {spp0} -> {spp1}");
        drag_button(&mut h, "Zoom out (Cmd+[)", vec2(-44.0, 0.0), false);
        let spp2 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!((spp2 / spp0 - 1.0).abs() < 0.05, "left arrow drag left should smoothly zoom back out: {spp0} -> {spp2}");

        drag_button(&mut h, "Zoom in (Cmd+])", vec2(-44.0, 0.0), false);
        let spp3 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!(spp3 > spp2 * 1.25 && spp3 < spp2 * 1.6, "right arrow drag left should smoothly zoom out: {spp2} -> {spp3}");
        drag_button(&mut h, "Zoom in (Cmd+])", vec2(44.0, 0.0), false);
        let spp4 = h.state().engine.session().edit.zoom.samples_per_px;
        assert!((spp4 / spp2 - 1.0).abs() < 0.05, "right arrow drag right should smoothly zoom back in: {spp2} -> {spp4}");

        drag_button(&mut h, "Waveform zoom in (Cmd+Alt+])", vec2(0.0, -44.0), false);
        let wf1 = h.state().engine.session().edit.zoom.waveform_zoom;
        assert!((1.3..=1.5).contains(&wf1), "audio drag up should smoothly zoom to ~sqrt(2), got {wf1}");
        drag_button(&mut h, "Waveform zoom in (Cmd+Alt+])", vec2(0.0, 44.0), false);
        let wf2 = h.state().engine.session().edit.zoom.waveform_zoom;
        assert!((wf2 - 1.0).abs() < 0.05, "audio drag down should smoothly return near 1.0, got {wf2}");

        // Dragging away and back over the button before releasing must not fire a discrete click.
        drag_button(&mut h, "Waveform zoom in (Cmd+Alt+])", vec2(0.0, -44.0), true);
        let wf3 = h.state().engine.session().edit.zoom.waveform_zoom;
        assert!((wf3 - 1.0).abs() < 0.05, "returning drag release must not trigger a discrete click, got {wf3}");

        drag_button(&mut h, "Waveform zoom out (Cmd+Alt+[)", vec2(0.0, -44.0), false);
        let wf4 = h.state().engine.session().edit.zoom.waveform_zoom;
        assert!((1.3..=1.5).contains(&wf4), "audio bottom half drag up should still zoom in, got {wf4}");
        let _ = h.state_mut().run("view.waveform_zoom", json!({"value": 1.0}));

        drag_button(&mut h, "MIDI zoom in (Cmd+Shift+])", vec2(0.0, -44.0), false);
        let m1 = soundcraft_engine::midi_zoom(&h.state().engine.session().edit);
        assert!((1.3..=1.5).contains(&m1), "MIDI drag up should smoothly zoom to ~sqrt(2), got {m1}");
        drag_button(&mut h, "MIDI zoom in (Cmd+Shift+])", vec2(0.0, 44.0), false);
        let m2 = soundcraft_engine::midi_zoom(&h.state().engine.session().edit);
        assert!((m2 - 1.0).abs() < 0.05, "MIDI drag down should smoothly return near 1.0, got {m2}");

        // A quick drag whose movement arrives in the same frame as the release must still apply.
        let _ = h.state_mut().run("view.waveform_zoom", json!({"value": 1.0}));
        h.run_steps(2);
        let start = h.get_by_role_and_label(Role::Button, "Waveform zoom in (Cmd+Alt+])").rect().center();
        let mods = egui::Modifiers::NONE;
        h.event(egui::Event::PointerMoved(start));
        h.event(egui::Event::PointerButton { pos: start, button: egui::PointerButton::Primary, pressed: true, modifiers: mods });
        h.step();
        let end = start + vec2(0.0, -44.0);
        h.event(egui::Event::PointerMoved(end));
        h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers: mods });
        h.run_steps(2);
        let wf_quick = h.state().engine.session().edit.zoom.waveform_zoom;
        assert!((1.3..=1.5).contains(&wf_quick), "same-frame move and release should still smoothly zoom to ~sqrt(2), got {wf_quick}");
    }
}
