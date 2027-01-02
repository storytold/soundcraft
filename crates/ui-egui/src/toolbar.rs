//! The Edit window toolbar.

use crate::controls::EditorUi as _;
use crate::keymap::{given_away, tip, tip_of_keys, tip_with};
use crate::look::DisplayPalette;
use crate::theme::{Tokens, bold, numerals, regular};
use crate::widgets::{expose_menu_button, expose_toggle, show_focus, show_focus_round};
use crate::{SoundApp, icons};
use craft_ui::buttons::ButtonOutput;
use craft_ui::contract::{Props as _, Show as _};
use egui::{Align2, Color32, CornerRadius, Painter, PointerButton, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::ZoomMode;
use soundcraft_engine::edit::{SHUFFLE_LOCK, SNAP_TO_GRID};
use soundcraft_model::{EditMode, EditState, Session, Tool};
use soundcraft_time::{FeetFramesValue, GridScale, GridValue, NoteValue, TimeFormat, TimecodeValue, format_length};

mod counters;
pub(crate) mod keys;

use counters::counters;
use keys::{
    LARGE_CORNER, SMALL_CORNER, face, frame_face, horizontal_zoom_key, icon_key, joined, lit_fill, off_fill, paint_text, preset_key, readout_key,
    text_key, vertical_rocker,
};

pub const HEIGHT: f32 = 85.0;

/// The height of the sections, in the middle of the toolbar: what is left below is for the scroll bar.
const SECTION: f32 = 71.0;
/// The space on both sides of a section. Narrow: with wider ones they do not fit a 13-inch MacBook's window (#2605).
const PAD: f32 = 9.0;
/// Where the row of large keys starts in a section, and how high it is.
const LARGE: [f32; 2] = [9.0, 30.0];
/// The same of the row of small keys under it, 4 points below.
const SMALL: [f32; 2] = [43.0, 19.0];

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

/// The box of a display, as wide as `r`, from `y` below its top and `h` high.
fn readout(ui: &Ui, r: Rect, y: f32, h: f32, fill: Color32, border: Color32) -> Rect {
    let r = Rect::from_min_size(r.min + vec2(0.0, y), vec2(r.width(), h));
    ui.painter().rect(r, LARGE_CORNER, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    r
}

fn group_readout_tokens(palette: DisplayPalette) -> Tokens {
    let mut t = Tokens::current();
    let (ink, fill) = palette.pair(t.group_text, t.toolbar_group);
    t.toolbar_group = fill;
    t.group_text = ink;
    t.group_label = palette.ink_on(t.group_label, fill);
    t.counter_rule = palette.detail(t.counter_rule);
    t.group_border = palette.detail(t.group_border);
    t
}

/// The sizes a value beside a label comes in, largest first: a timecode with subframes needs more room than a bar.
const VALUE: [f32; 4] = [13.0, 12.0, 11.0, 9.5];
/// The same for the small print of the main display.
const SMALL_VALUE: [f32; 4] = [12.5, 11.5, 10.5, 9.5];

/// `text` as [`numerals`] in the first of `sizes` that is not wider than `room`. A longer value, such as the samples of
/// a very long session, gets smaller still until it fits.
fn fitted(p: &Painter, text: &str, sizes: &[f32], room: f32, color: Color32) -> std::sync::Arc<egui::Galley> {
    let mut size = sizes.first().copied().unwrap_or(1.0);
    let mut rest = sizes.iter().skip(1);
    loop {
        let galley = numerals(p, text, size, color);
        if galley.size().x <= room || size <= 1.0 {
            return galley;
        }
        size = rest.next().copied().unwrap_or(size - 0.5);
    }
}

/// Paints `text` [`fitted`] to `room`, with its right edge and vertical centre at `at`.
fn paint_fitted(p: &Painter, at: egui::Pos2, text: &str, sizes: [f32; 4], room: f32, color: Color32) {
    let galley = fitted(p, text, &sizes, room, color);
    p.galley(Align2::RIGHT_CENTER.anchor_size(at, galley.size()).min, galley, color);
}

/// Paints the word `text`, translated, beside a value: from `at`, its left edge and vertical centre, and at most `room`
/// wide. Returns where it is.
fn paint_label(p: &Painter, at: egui::Pos2, text: &str, size: f32, room: f32, ink: Color32) -> Rect {
    let galley = keys::word(p, crate::localization::text(text), regular, size, room, ink);
    let place = Align2::LEFT_CENTER.anchor_size(at, galley.size());
    p.galley(place.min, galley, ink);
    place
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, crate::look::shade_surface(t.toolbar_bg, app.surface_brightness().toolbar));
    // craft-ui's tool bar: the toolbar role and name, and a row too long for the window scrolls under an overlay bar.
    use craft_ui::bars::{Bar, BarKind};
    use craft_ui::contract::ShowContainer as _;
    // How wide the rest of the toolbar was, to tell whether the macro buttons fit beside it.
    let rest = ui.scope_id().with("rest");
    let macros = ui.data(|d| d.get_temp(rest)).unwrap_or(0.0) + section_width(MACROS) <= full.width();
    let bar = Bar::new(crate::localization::text("Edit toolbar"), BarKind::Tool).tab_stops();
    keys::scope(ui, |ui| {
        bar.show(ui, |ui, _| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let start = ui.cursor().min.x;
            edit_modes(app, ui);
            zoom_group(app, ui);
            tools(app, ui);
            counters(app, ui);
            grid_nudge(app, ui);
            transport(app, ui);
            tempo(app, ui);
            let before = ui.cursor().min.x;
            if macros {
                macro_keys(ui);
            }
            let after = ui.cursor().min.x;
            output_meter(app, ui);
            // With the 12 the bar's padding at both ends takes.
            let width = ui.cursor().min.x - start - (after - before) + 12.0;
            if ui.data(|d| d.get_temp(rest)) != Some(width) {
                ui.data_mut(|d| d.insert_temp(rest, width));
                ui.ctx().request_repaint();
            }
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

fn draw_mode_cell(
    p: &egui::Painter,
    (cell, corners): (Rect, CornerRadius),
    resp: &egui::Response,
    t: &Tokens,
    m: EditMode,
    (state, palette): (&ModeCellState, DisplayPalette),
    label: &str,
) {
    let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
    // `on` means `cur == m`, or Grid showing Relative Grid: the active colour is always cur's.
    let colors = if on { (t.mode_on_text, t.edit_mode_on(state.cur)) } else { (t.mode_off_text, t.mode_off) };
    let palette = if on { palette.active_mode_key() } else { palette };
    let fg = keys::palette_face(p, cell, resp, corners, colors, (on, palette));
    if m == EditMode::Grid && state.snap {
        // The Snap to Grid outline wears the Grid colour, so it never reads as the green of Slip.
        let grid = t.edit_mode_on(if state.cur.is_grid() { state.cur } else { EditMode::Grid });
        p.rect_stroke(cell, corners, Stroke::new(1.5, palette.color(grid)), StrokeKind::Inside);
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
    let palette = app.ui.theme_adjustments.toolbar_palette();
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
        ui.painter().rect_filled(r.shrink(5.0), LARGE_CORNER, t.group_border);
        // Each cell with its border, which it shares with the next.
        let cells = r.shrink(6.0);
        let middle = cells.min + face + vec2(1.0, 1.0);
        let mut drawn = Vec::with_capacity(4);
        for (m, cx, cy, label, keys) in modes {
            let xs = if cx == 0 { cells.min.x..=middle.x + 1.0 } else { middle.x..=cells.max.x };
            let ys = if cy == 0 { cells.min.y..=middle.y + 1.0 } else { middle.y..=cells.max.y };
            let cell = Rect::from_x_y_ranges(xs, ys);
            // Round where the group ends.
            let corner = |x, y| if (cx, cy) == (x, y) { SMALL_CORNER } else { 0 };
            let corners = CornerRadius { nw: corner(0, 0), ne: corner(1, 0), sw: corner(0, 1), se: corner(1, 1) };
            let on = state.cur == m || (m == EditMode::Grid && state.cur == EditMode::GridRelative);
            // The first of its keys that was not given to another command, or a dash.
            let key = keys.into_iter().find(|k| !given_away(k)).unwrap_or("–");
            // The word on the cell, in the interface language; the id stays with the English one.
            let name = crate::localization::text(mode_text(m, state.cur, label));
            let button = keys::button(ui.scope_id().with(("mode", label)), name).selected(on).tooltip(edit_mode_tooltip(m, state.locked, &cmd, key));
            let resp = button.show_at(ui, cell).response;
            draw_mode_cell(ui.painter(), (cell, corners), &resp, &t, m, (&state, palette), label);
            // One of four, where craft-ui's button is a switch.
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
            if resp.clicked() {
                mode_click(app, m, ui.input(|i| i.modifiers));
            }
            // Inside the Snap to Grid outline, whose colour the focus would not stand out from.
            drawn.push((if m == EditMode::Grid && state.snap { cell.shrink(2.0) } else { cell }, corners, resp));
        }
        // Last, over the borders the cells share.
        for (cell, corners, resp) in &drawn {
            show_focus_round(ui.painter(), *cell, *corners, resp);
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

/// Shows the focus of joined keys again, over the border of the key drawn after each.
fn show_joined_focus(ui: &Ui, keys: &[(ButtonOutput, CornerRadius)]) {
    for (key, corners) in keys {
        show_focus_round(ui.painter(), key.rect, *corners, key);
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
        let left = horizontal_zoom_key(&mut top, vec2(15.0, LARGE[1]), "triangle_left", joined(LARGE_CORNER, 0, 4), (&left_label, &left_tip));
        if left.clicked {
            let _ = app.run("view.zoom_out", json!({}));
        }
        drawn.push((left.button, joined(LARGE_CORNER, 0, 4)));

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
        drawn.extend([audio_up.button, audio_down.button].map(|b| (b, CornerRadius::ZERO)));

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
        drawn.extend([midi_up.button, midi_down.button].map(|b| (b, CornerRadius::ZERO)));

        top.add_space(-1.0);
        let right_label = tip("Zoom in (Cmd+])", "view.zoom_in", mac);
        let right_tip = crate::localized_format!("{label}; drag left/right to zoom", label = right_label);
        let right = horizontal_zoom_key(&mut top, vec2(15.0, LARGE[1]), "triangle_right", joined(LARGE_CORNER, 3, 4), (&right_label, &right_tip));
        if right.clicked {
            let _ = app.run("view.zoom_in", json!({}));
        }
        drawn.push((right.button, joined(LARGE_CORNER, 3, 4)));

        let h_drag = left.drag_px + right.drag_px;
        if h_drag != 0.0 {
            let [x0, _, x1, _] = app.edit_layout.timeline;
            let params = if x1 > x0 { json!({"factor": drag_factor(h_drag), "width_px": x1 - x0}) } else { json!({"factor": drag_factor(h_drag)}) };
            let _ = app.run("view.zoom_by", params);
        }

        let mut presets = key_row(ui, r, SMALL);
        for (i, width) in [(1_usize, 19.0), (2, 19.0), (3, 18.0), (4, 19.0), (5, 19.0)] {
            if i > 1 {
                presets.add_space(-1.0);
            }
            let tip = "Zoom preset (click to recall, Cmd-click to store)";
            // Each preset is named by its number, so the five are told apart.
            let name = format!("{} {i}", crate::localization::text("Zoom Preset"));
            let corners = joined(SMALL_CORNER, i - 1, 5);
            let resp = preset_key(&mut presets, vec2(width, SMALL[1]), &i.to_string(), &name, tip, corners);
            if resp.clicked() {
                let store = ui.input(|x| x.modifiers.command);
                let _ = app.run("view.zoom_preset", json!({"preset": i, "store": store}));
            }
            drawn.push((resp, corners));
        }
        show_joined_focus(ui, &drawn);
    });
}

/// The tool selector, including Smart-tool membership and Zoom Toggle.
fn tools(app: &mut SoundApp, ui: &mut Ui) {
    const WIDTH: f32 = 276.0;
    /// The small keys: how wide they are, and from the left edge of one to that of the next.
    const OPTION: f32 = 36.0;
    const PITCH: f32 = 40.0;
    /// The Smart Tool frame, from the section's edge: it shows beside its three keys, and above them.
    const FRAME: [f32; 2] = [76.0, 200.0];
    const FRAME_TOP: f32 = 2.0;

    let t = Tokens::current();
    let cur = app.engine.session().edit.tool;
    let mac = ui.ctx().os().is_mac();
    section(ui, WIDTH, |ui, r| {
        // The frame around three keys selects the Smart Tool. A press above it counts too.
        let bottom = r.min.y + LARGE[0] + LARGE[1];
        let frame = Rect::from_min_max(pos2(r.min.x + FRAME[0], r.min.y + FRAME_TOP), pos2(r.min.x + FRAME[1], bottom));
        let lip = Rect::from_min_max(pos2(frame.min.x, r.min.y), pos2(frame.max.x, r.min.y + LARGE[0]));
        let smart = ui.interact(lip, ui.scope_id().with("smart"), Sense::click());
        frame_face(ui.painter(), frame, &smart, if cur == Tool::Smart { lit_fill(&t) } else { t.tool_bracket_off });

        let mut top = key_row(ui, r, LARGE);
        let toggled = app.engine.session().edit.zoom_toggle.is_some();
        let tip = tip("Zoom Toggle (E)", "view.zoom_toggle", mac);
        // On its own: it is a switch, and the others are one choice.
        if icon_key(&mut top, vec2(OPTION, LARGE[1]), "zoom_toggle", toggled, &tip, LARGE_CORNER.into()).clicked() {
            crate::edit_window::zoom_toggle(app);
        }
        let mut end = OPTION;
        let mut drawn = Vec::with_capacity(6);
        // Each tool, its icon and where its key starts and how wide it is. They share borders, except where the frame
        // shows between them.
        for (i, (tool, icon, x, w)) in [
            (Tool::Zoom, "zoom", 40.0, 37.0),
            (Tool::Trim, "trim", 82.0, 38.0),
            (Tool::Selector, "selector", 119.0, 38.0),
            (Tool::Grabber, "grabber", 156.0, 38.0),
            (Tool::Scrubber, "scrubber", 199.0, 39.0),
            (Tool::Pencil, "pencil", 237.0, 39.0),
        ]
        .into_iter()
        .enumerate()
        {
            top.add_space(x - end);
            end = x + w;
            let smart_member = cur == Tool::Smart && matches!(tool, Tool::Trim | Tool::Selector | Tool::Grabber);
            let key = crate::shortcuts::tool_shortcut(tool).map(|k| crate::shortcuts::display_shortcut(k, mac));
            let tip = format!("{}{}", crate::localization::text(tool.label()), key.map(|k| format!(" ({k})")).unwrap_or_default());
            let size = vec2(w, LARGE[1]);
            let corners = joined(LARGE_CORNER, i, 6);
            if tool == Tool::Zoom {
                zoom_tool_selector(app, &mut top, size, cur == tool, &tip, corners);
                continue;
            }
            let resp = icon_key(&mut top, size, icon, cur == tool || smart_member, &tip, corners);
            if resp.clicked() {
                let _ = app.run("edit.tool", json!({"tool": tool.id()}));
            }
            drawn.push((resp, corners));
        }
        show_joined_focus(ui, &drawn);
        expose_toggle(&smart, crate::localization::text("Smart Tool"), cur == Tool::Smart);
        // All four sides of it: the toolbar cuts off what sticks out at the top.
        show_focus(ui.painter(), smart.rect.intersect(ui.clip_rect()), &smart);
        if smart.on_hover_text(tip_of_keys("Smart Tool (F6+F7 / F7+F8)", &["F6", "F7", "F8"])).clicked() {
            let _ = app.run("edit.tool", json!({"tool": "smart"}));
        }

        let mut options = key_row(ui, r, SMALL);
        options.spacing_mut().item_spacing.x = PITCH - OPTION;
        const SIZE: egui::Vec2 = vec2(OPTION, SMALL[1]);
        let e = app.engine.session().edit.clone();
        for (id, icon, on, tip) in option_toggles(&e) {
            if icon_key(&mut options, SIZE, icon, on, tip, SMALL_CORNER.into()).clicked() {
                let _ = app.run(id, json!({}));
            }
        }
        let focus = e.keyboard_focus == "commands";
        let tip = "Commands Keyboard Focus (single-key editing)";
        if text_key(&mut options, SIZE, "a-z", focus, tip, SMALL_CORNER.into()).clicked() {
            let _ = app.run("options.keyboard_focus", json!({}));
        }
    });
}

/// Draw the Zoom tool key and its Normal/Single mode popup.
fn zoom_tool_selector(app: &mut SoundApp, ui: &mut Ui, size: egui::Vec2, selected: bool, tip: &str, corners: CornerRadius) {
    let mode = app.engine.zoom_mode();
    let t = Tokens::current();
    let (id, rect) = ui.allocate_space(size);
    let menu_rect = Rect::from_min_max(pos2(rect.max.x - 12.0, rect.min.y), rect.max);
    let select_rect = Rect::from_min_max(rect.min, pos2(menu_rect.min.x, rect.max.y));
    let tip = crate::localization::text(tip);
    let mode_tip = crate::localization::text("Zoom tool mode");
    let select = keys::show_unpainted(ui, keys::button(id, tip).selected(selected), select_rect);
    let menu = keys::show_unpainted(ui, keys::button(id.with("menu"), mode_tip), menu_rect);
    let combined = select.union(menu.response.clone());
    let (fill, ink) = if selected { (lit_fill(&t), keys::lit_ink(&t)) } else { (off_fill(&t, combined.hovered()), t.text) };
    face(ui.painter(), rect, &combined, fill, corners);
    let icon = if mode == ZoomMode::Single { "zoom_single" } else { "zoom" };
    icons::draw(ui.painter(), Rect::from_center_size(rect.center() - vec2(2.0, 0.0), vec2(20.0, 20.0)), icon, ink);
    icons::draw(ui.painter(), Rect::from_min_size(pos2(rect.max.x - 9.0, rect.max.y - 9.0), vec2(7.0, 6.0)), "triangle_down", ink);
    show_focus_round(ui.painter(), rect, corners, &select);
    show_focus(ui.painter(), menu_rect, &menu);
    if select.clicks == 2 {
        let timeline_width = (app.edit_layout.timeline[2] - app.edit_layout.timeline[0]).max(0.0);
        let width = if timeline_width >= 100.0 { timeline_width } else { (ui.ctx().content_rect().width() - 420.0).max(100.0) };
        let _ = app.run("edit.tool", json!({"tool": Tool::Zoom.id()}));
        let _ = app.run("view.zoom_reset", json!({"width_px": width}));
    } else if select.clicked() {
        let _ = app.run("edit.tool", json!({"tool": Tool::Zoom.id()}));
    }
    let held = ui.input(|i| {
        i.pointer.primary_down()
            && i.pointer.press_origin().is_some_and(|p| rect.contains(p))
            && i.pointer.latest_pos().is_some_and(|p| rect.contains(p))
            && i.pointer.press_start_time().is_some_and(|started| i.time - started >= 0.3)
    });
    if ui.input(|i| i.pointer.primary_down() && i.pointer.press_origin().is_some_and(|p| rect.contains(p)))
        && let Some(remaining) = ui.input(|i| i.pointer.press_start_time().map(|started| 0.3 - (i.time - started)))
        && remaining > 0.0
    {
        ui.ctx().request_repaint_after_secs(remaining as f32);
    }
    let long_press_id = combined.id.with("long_press");
    let (primary_down, primary_pressed, primary_released) =
        ui.input(|i| (i.pointer.primary_down(), i.pointer.button_pressed(PointerButton::Primary), i.pointer.primary_released()));
    // A press that ends without a release (the system cancelled the touch) or a new press forgets the old hold.
    if primary_pressed || (!primary_down && !primary_released) {
        ui.ctx().data_mut(|d| d.remove::<bool>(long_press_id));
    }
    if held {
        ui.ctx().data_mut(|d| d.insert_temp(long_press_id, true));
    }
    let released_after_hold = primary_released && ui.ctx().data(|d| d.get_temp::<bool>(long_press_id)).unwrap_or(false);
    if primary_released {
        ui.ctx().data_mut(|d| d.remove::<bool>(long_press_id));
    }
    let secondary_pressed = combined.hovered() && ui.input(|i| i.pointer.button_pressed(PointerButton::Secondary));
    let open = (menu.clicked() || secondary_pressed || held || released_after_hold).then_some(egui::SetOpenCommand::Bool(true));
    let close = if released_after_hold { egui::PopupCloseBehavior::IgnoreClicks } else { egui::PopupCloseBehavior::CloseOnClickOutside };
    egui::Popup::menu(&combined).open_memory(open).close_behavior(close).show(|ui| {
        for choice in [ZoomMode::Normal, ZoomMode::Single] {
            let response = ui.selectable_label(mode == choice, choice.label());
            if response.clicked() {
                let _ = app.run("edit.zoom_mode", json!({"mode": choice.id()}));
                let _ = app.run("edit.tool", json!({"tool": Tool::Zoom.id()}));
                ui.close();
            }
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

/// The time formats of a counter's menu: picking one runs `command` (`view.main_counter` or `view.sub_counter`) with it.
fn format_menu_items(app: &mut SoundApp, ui: &mut Ui, current: Option<TimeFormat>, command: &str) {
    for f in TimeFormat::ALL {
        if ui.choice(current == Some(f), crate::localization::text(f.label())).clicked() {
            let _ = app.run(command, json!({"format": f.id()}));
        }
    }
}

/// The Options › Solo Mode items, enabled and ticked as there, for the Solo key's right-click menu.
fn solo_mode_items(app: &mut SoundApp, ui: &mut Ui) {
    const LEAVES: [&str; 5] = ["SIP (Solo In Place)", "AFL (After Fader Listen)", "PFL (Pre Fader Listen)", "X-OR (Cancels Previous Solo)", "Latch"];
    for (i, leaf) in LEAVES.iter().enumerate() {
        if i == 3 {
            ui.rule();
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

/// Draws the compact Grid and Nudge readouts and their scale menus.
fn grid_nudge(app: &mut SoundApp, ui: &mut Ui) {
    let palette = app.toolbar_display_palette();
    let t = group_readout_tokens(palette);
    let (grid, nudge, lines, grid_follow, nudge_follow, clips_markers) = {
        let e = &app.engine.session().edit;
        (e.grid, e.nudge, e.grid_lines, e.grid_follow_main, e.nudge_follow_main, e.grid_clips_markers)
    };
    section(ui, 148.0, |ui, r| {
        let r = readout(ui, r, 0.0, SECTION, t.toolbar_group, t.group_border);
        let middle = r.min.y + 35.5;
        ui.painter().hline(r.min.x + 6.0..=r.max.x - 6.0, middle, Stroke::new(1.0, t.counter_rule));
        let key = Rect::from_min_size(r.min + vec2(6.0, 8.0), vec2(44.0, 20.0));
        let name = crate::localization::text("Grid");
        let button = keys::button(ui.scope_id().with("grid_lines"), name).tooltip(crate::localization::text("Show grid lines"));
        if readout_key(ui, button, key, name, (lines, palette)).clicked() {
            let _ = app.run("view.grid_lines", json!({}));
        }
        let grid_text = if clips_markers {
            crate::localization::text(GridScale::ClipsMarkers.label()).to_owned()
        } else {
            compact_grid_label(app.engine.session(), grid)
        };
        let place = Rect::from_min_max(pos2(key.max.x + 2.0, r.min.y + 4.0), pos2(r.max.x - 3.0, middle - 3.0));
        let resp = increment(ui, "grid_value", place, (!clips_markers).then_some(grid), &grid_text, "Grid Value", &t);
        value_menu(app, &resp, "view.grid", grid, grid_follow, clips_markers, true);

        let place = place.translate(vec2(0.0, middle - r.min.y - 0.5));
        let label = paint_label(ui.painter(), pos2(r.min.x + 9.0, place.center().y), "Nudge", 12.5, 60.0, t.group_label);
        let place = Rect::from_min_max(pos2(place.min.x.max(label.max.x + 2.0), place.min.y), place.max);
        let nudge_text = compact_grid_label(app.engine.session(), nudge);
        let resp = increment(ui, "nudge_value", place, Some(nudge), &nudge_text, "Nudge Value", &t);
        value_menu(app, &resp, "view.nudge", nudge, nudge_follow, false, false);
    });
}

/// The Grid or Nudge value in `r`, with the note it stands for, as the button `name` that opens a menu.
fn increment(ui: &Ui, id: &str, r: Rect, note: Option<GridValue>, text: &str, name: &str, t: &Tokens) -> egui::Response {
    let mut left = r.min.x;
    if let Some(value @ GridValue::Note { .. }) = note {
        draw_compact_note_icon(ui.painter(), r, value, t.group_text);
        left += 17.0;
    }
    let right = r.max.x - 14.0;
    paint_fitted(ui.painter(), pos2(right, r.center().y), text, VALUE, right - left - 2.0, t.group_text);
    let arrow = Rect::from_center_size(pos2(r.max.x - 6.0, r.center().y), vec2(10.0, 10.0));
    icons::draw(ui.painter(), arrow, "triangle_down", t.group_label);
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::click());
    show_focus(ui.painter(), r, &resp);
    expose_menu_button(&resp, crate::localization::text(name));
    // The value is only painted: a screen reader gets it as the description.
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(text));
    resp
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
    draw_note_value_icon(painter, Rect::from_center_size(pos2(rect.min.x + 11.0, rect.center().y), vec2(14.0, 16.0)), value, dotted, triplet, color);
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
                ui.rule();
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
        ui.rule();
        for scale in GridScale::TIME {
            let selected = !clips_markers && current.scale() == scale;
            if ui.choice(selected, crate::localization::text(scale.label())).clicked() {
                let _ = app.run(cmd, json!({"format": scale.id(), "follow_main": false}));
                ui.close();
            }
        }
        if allow_clips && ui.choice(clips_markers, crate::localization::text(GridScale::ClipsMarkers.label())).clicked() {
            let _ = app.run(cmd, json!({"format": GridScale::ClipsMarkers.id(), "follow_main": false}));
            ui.close();
        }
        ui.rule();
        if ui.choice(follow_main, crate::localization::text("Follow Main Time Scale")).clicked() {
            let _ = app.run(cmd, json!({"follow_main": !follow_main}));
            ui.close();
        }
    });
}

/// Adds one text menu value and dispatches its command when selected.
fn menu_value(ui: &mut Ui, app: &mut SoundApp, cmd: &str, selected: bool, label: &str, value: serde_json::Value) {
    if ui.choice(selected, crate::localization::text(label)).clicked() {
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
/// and off twice a second, so a flashing Record button shows the transport is armed but not rolling.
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

/// The Record buttons' tooltip: they arm the transport; the keys that record at once, named for
/// the OS the app runs on (asked at runtime, as the shortcuts do, so the web build in a Mac browser
/// names Cmd+Space), or the keys `transport.record` was given instead. When the pass waits for a
/// note (`waits`), the keys wait too.
pub(crate) fn record_tip(mac: bool, waits: bool) -> std::borrow::Cow<'static, str> {
    // macOS gives Cmd+Space to Spotlight unless the user frees it, so name F12 first.
    let text = match (mac, waits) {
        (true, false) => "Record Ready (record at once: F12 or Cmd+Space)",
        (false, false) => "Record Ready (record at once: F12 or Ctrl+Space)",
        (true, true) => "Record Ready (F12 or Cmd+Space too, with Wait for Note on)",
        (false, true) => "Record Ready (F12 or Ctrl+Space too, with Wait for Note on)",
    };
    let shown = tip_with(text, "transport.record", Some("F12"), mac);
    if shown == crate::localization::text(text) {
        return shown;
    }
    let keys = crate::keymap::shown("transport.record", mac);
    if keys.is_empty() {
        crate::localization::text("Record Ready").into()
    } else if waits {
        crate::localized_format!("Record Ready ({keys} too, with Wait for Note on)", keys = keys).into()
    } else {
        crate::localized_format!("Record Ready (record at once: {keys})", keys = keys).into()
    }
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
    // A bar can measure its contents more than once. Opening a popup there
    // would mount its rows twice with the same identities.
    if !ui.is_visible() || craft_ui::runtime::measure::active(ui.ctx()) {
        return;
    }
    let name = crate::localization::text(if looped { "Play (Loop Playback)" } else { "Play" });
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), playing, name));
    (face.paint)(ui.painter(), r, &resp, if lit { t.play_on } else { (face.off)(&resp) });
    let ink = if lit { t.play_on_mark } else { t.counter_text };
    // While it plays, the key pauses: Play then goes on from the playhead.
    if playing {
        icons::draw(ui.painter(), r.shrink(3.0), "pause", ink);
    } else if looped {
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
        ui.caption(&*tip(if playing { "Pause (Space)" } else { "Play (Space)" }, "transport.play", mac));
        ui.caption(crate::localization::text("Shift-click for Half-Speed Playback when stopped"));
        if mac {
            ui.caption(crate::localization::text("Control-click to toggle Loop Playback when stopped"));
        }
        ui.caption(crate::localization::text("Right-click or press Shift+F10 for playback options"));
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
                let _ = app.run(if playing { "transport.pause" } else { "transport.play" }, json!({}));
            }
        }
    }
    crate::widgets::context_menu(&resp, app.dialogs.open.is_none(), |ui| {
        // Also while it plays: the toolbar has no other switch for it.
        if crate::widgets::checkbox_enabled(ui, !app.engine.transport.recording, &mut looped, crate::localization::text("Loop Playback")).changed() {
            let _ = app.run("options.loop_playback", json!({"value": looped}));
            ui.close();
        }
        ui.add_enabled_ui(stopped, |ui| {
            if ui.action(crate::localization::text("Half-Speed Playback")).clicked() {
                let _ = app.run("transport.half_speed", json!({}));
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
    let mac = ui.ctx().os().is_mac();
    const KEY: egui::Vec2 = vec2(30.0, LARGE[1]);
    /// From the left edge of a key to that of the next.
    const PITCH: f32 = 34.0;
    let corners = CornerRadius::same(LARGE_CORNER);
    section(ui, 3.0 * PITCH + KEY.x, |ui, g| {
        let mut top = key_row(ui, g, LARGE);
        top.spacing_mut().item_spacing.x = PITCH - KEY.x;
        sync_key(&mut top, KEY);
        let (id, r) = top.allocate_space(KEY);
        let resp = keys::button(id, &tip("Stop (Space)", "transport.stop", mac)).show_at(&mut top, r).response;
        face(ui.painter(), r, &resp, off_fill(&t, resp.hovered()), corners);
        show_focus_round(ui.painter(), r, corners, &resp);
        icons::draw(ui.painter(), r.shrink(3.0), "stop", if playing { t.text } else { t.accent });
        if resp.clicked() {
            let _ = app.run("transport.stop", json!({}));
        }
        play_button(app, &mut top, KEY, KeyFace { paint: large_face, off: |resp| off_fill(&Tokens::current(), resp.hovered()) });
        let (id, r) = top.allocate_space(KEY);
        // Its state for assistive technology holds while the button flashes.
        let name = record_tip(mac, app.pass_waits_for_note());
        let resp = keys::button(id, &name).selected(record_on).show_at(&mut top, r).response;
        face(ui.painter(), r, &resp, if record_lit { t.record_on } else { off_fill(&t, resp.hovered()) }, corners);
        show_focus_round(ui.painter(), r, corners, &resp);
        icons::draw(ui.painter(), r.shrink(3.0), "record", t.rec);
        if let Some(why) = app.record_hint() {
            // Below the whole group, so the hint covers none of its buttons.
            let below = Rect::from_min_max(r.min, pos2(r.max.x, g.max.y));
            egui::Tooltip::always_open(ui.ctx().clone(), resp.layer_id, resp.id, below).show(|ui| ui.caption(why));
        }
        if resp.clicked() {
            let _ = app.record_ready_from_window();
        }
        let mut bottom = key_row(ui, g, SMALL);
        bottom.spacing_mut().item_spacing.x = PITCH - KEY.x;
        for (icon, cmd, name) in [
            ("rtz", "transport.rtz", "Return to Zero (Home)"),
            ("rewind", "transport.rewind", "Rewind"),
            ("ffwd", "transport.fast_forward", "Fast Forward"),
            ("end", "transport.go_to_end", "Go to End (End)"),
        ] {
            let resp = icon_key(&mut bottom, vec2(KEY.x, SMALL[1]), icon, None, &tip(name, cmd, mac), SMALL_CORNER.into());
            // Once when let go, also after a long hold, which `clicked` leaves out.
            if resp.clicks > 0 {
                let _ = app.run(cmd, json!({}));
            }
        }
    });
}

/// The face of a large key that stands alone.
fn large_face(p: &Painter, r: Rect, resp: &egui::Response, fill: Color32) {
    face(p, r, resp, fill, LARGE_CORNER.into());
}

/// A key for something SoundCraft can't do yet: it is off, and says `why`. `icon` paints what it shows, in the ink given.
fn later_key(ui: &mut Ui, size: egui::Vec2, corner: u8, name: &str, why: &str, icon: impl FnOnce(&Painter, Rect, Color32)) {
    let t = Tokens::current();
    ui.add_enabled_ui(false, |ui| {
        let (r, resp) = ui.allocate_exact_size(size, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, false, name));
        resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(why));
        // The painter of a disabled part of the window dims what it paints.
        face(ui.painter(), r, &resp, off_fill(&t, false), corner.into());
        icon(ui.painter(), r, t.text);
        resp.on_disabled_hover_ui(|ui| {
            ui.caption(name);
            ui.caption(why);
        });
    });
}

/// The place of the switch that follows the time code of another device.
fn sync_key(ui: &mut Ui, size: egui::Vec2) {
    let why = crate::localization::text("SoundCraft can't follow another device's time code yet");
    later_key(ui, size, LARGE_CORNER, crate::localization::text("Transport Online"), why, |p, r, ink| {
        icons::draw(p, Rect::from_center_size(r.center(), vec2(22.0, 22.0)), "clock", ink);
    });
}

/// How wide the section of the macro buttons is.
const MACROS: f32 = 98.0;

/// The place of six buttons that will each run what the person chooses. A window too narrow for them does without: they
/// are not worth a scroll bar.
fn macro_keys(ui: &mut Ui) {
    const PITCH: f32 = 34.0;
    let why = crate::localization::text("Macro buttons can't be given anything to run yet");
    section(ui, MACROS, |ui, g| {
        for (row, letters, corner) in [(LARGE, ["A", "B", "C"], LARGE_CORNER), (SMALL, ["D", "E", "F"], SMALL_CORNER)] {
            let mut keys = key_row(ui, g, row);
            keys.spacing_mut().item_spacing.x = PITCH - 30.0;
            for letter in letters {
                let name = format!("{letter}, {}", crate::localization::text("Macro Button"));
                later_key(&mut keys, vec2(30.0, row[1]), corner, &name, why, |p, r, ink| paint_text(p, r, letter, ink));
            }
        }
    });
}

/// How far below Tap a press still counts: craft-ui's bar takes it there, where egui alone would give a near miss to the
/// key.
const NEAR: f32 = 4.0;

/// The count-off's length and the tempo, over the keys that belong to them. The tempo value edits the event at or before
/// the playhead.
fn tempo(app: &mut SoundApp, ui: &mut Ui) {
    let palette = app.toolbar_display_palette();
    let t = group_readout_tokens(palette);
    let (bpm, countoff, click, bars) = {
        let s = app.engine.session();
        let tick = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        (s.tempo.tempo_at_tick(tick), s.edit.countoff, s.edit.click, s.edit.countoff_bars)
    };
    section(ui, 158.0, |ui, r| {
        let r = readout(ui, r, 0.0, SECTION, t.toolbar_group, t.group_border);
        let (count_y, tempo_y, rule) = (r.min.y + 16.0, r.min.y + 34.0, r.min.y + 48.5);
        let right = r.max.x - 8.0;
        paint_label(ui.painter(), pos2(r.min.x + 8.0, count_y), "Count", 11.5, 50.0, t.group_label);
        ui.painter().hline(r.min.x + 6.0..=r.max.x - 6.0, rule, Stroke::new(1.0, t.counter_rule));
        countoff_bars(app, ui, Rect::from_min_max(pos2(r.min.x + 60.0, r.min.y + 5.0), pos2(r.max.x - 3.0, r.min.y + 24.5)), right, bars);
        tempo_value(app, ui, [r.min.x + 8.0, right], tempo_y, bpm);

        let row = Rect::from_min_size(r.min + vec2(6.0, 52.0), vec2(146.0, 16.0));
        let [metronome, quantize, tap, wait, count] =
            keys::panel_row(ui.painter(), row, [24.0, 24.0, 29.0, 24.0, 39.0], palette.color(t.panel_keys.line));
        let corners = |i| joined(SMALL_CORNER, i, 5);
        let colours = |on: bool| if on { t.panel_keys.on } else { palette.key(t.panel_keys.off) };

        let resp = keys::show_unpainted(ui, keys::button(ui.scope_id().with("click"), crate::localization::text("Click")).selected(click), metronome);
        let ink = keys::panel_face(ui.painter(), metronome, &resp, corners(0), colours(click));
        icons::draw(ui.painter(), Rect::from_center_size(metronome.center(), vec2(13.0, 13.0)), "click", ink);
        if resp.clicked() {
            let _ = app.run("options.click", json!({}));
        }

        crate::input_quantize::toolbar_key(app, ui, quantize);
        tap_key(app, ui, tap);
        wait_for_note_key(app, ui, wait, corners(3));

        let shown = crate::localization::text("Count");
        // What the key says leads its name, in every language.
        let name = crate::localization::text("Count Off");
        let name = if name.starts_with(shown) { name.to_owned() } else { format!("{shown}, {name}") };
        let button = keys::button(ui.scope_id().with("countoff"), &name).selected(countoff);
        let near = Rect::from_min_max(pos2(count.min.x, rule + 1.5), row.max + vec2(NEAR, 0.0));
        let resp = keys::show_unpainted(ui, button, near);
        let ink = keys::panel_face(ui.painter(), count, &resp, corners(4), colours(countoff));
        keys::panel_text(ui.painter(), count, shown, ink);
        if resp.clicked() {
            let _ = app.run("options.countoff", json!({}));
        }
    });
}

/// How many bars are counted off, ending at `right`, and the menu to change it.
fn countoff_bars(app: &mut SoundApp, ui: &Ui, r: Rect, right: f32, bars: u32) {
    let t = group_readout_tokens(app.toolbar_display_palette());
    let label =
        |bars: u32| if bars == 1 { crate::localization::text("1 bar").to_owned() } else { crate::localized_format!("{bars} bars", bars = bars) };
    let text = label(bars);
    paint_fitted(ui.painter(), pos2(right, r.min.y + 11.0), &text, SMALL_VALUE, right - r.min.x, t.group_text);
    let resp = ui.interact(r, ui.scope_id().with("countoff_bars"), Sense::click());
    show_focus(ui.painter(), r, &resp);
    expose_menu_button(&resp, crate::localization::text("Count Off Length"));
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(text));
    egui::Popup::menu(&resp).show(|ui| {
        for n in [1, 2, 3, 4, 8] {
            if ui.choice(n == bars, label(n)).clicked() {
                let _ = app.run("setup.click_countoff", json!({"countoff_bars": n}));
            }
        }
    });
    resp.on_hover_text(crate::localization::text("How long to count off before recording"));
}

/// The Wait for Note key of the MIDI keys, after Tap and before Count: lit while on, flashing while the transport
/// waits for a MIDI event.
fn wait_for_note_key(app: &mut SoundApp, ui: &mut Ui, rect: Rect, corners: CornerRadius) {
    let t = Tokens::current();
    let on = app.wait_for_note();
    let lit = note_wait_lit(app, ui.ctx()).unwrap_or(on);
    // Its state for assistive technology holds while it flashes.
    let button = keys::button(ui.scope_id().with("wait_for_note"), crate::localization::text("Wait for Note")).selected(on);
    let resp = keys::show_unpainted(ui, button.tooltip(wait_for_note_tip()), rect).response;
    let colours = if lit { t.panel_keys.on } else { t.panel_keys.off };
    let ink = keys::panel_face(ui.painter(), rect, &resp, corners, colours);
    icons::draw(ui.painter(), Rect::from_center_size(rect.center(), vec2(13.0, 13.0)), "note", ink);
    if resp.clicked() {
        let _ = app.run("options.wait_for_note", json!({}));
    }
}

/// The size of the tempo's digits.
const TEMPO_SIZE: f32 = 12.5;

/// The label at `left` and the tempo in effect at the playhead, right-aligned at `right`: drag it (Shift for fine
/// steps), or click and type.
fn tempo_value(app: &mut SoundApp, ui: &mut Ui, [left, right]: [f32; 2], y: f32, bpm: f64) {
    let palette = app.toolbar_display_palette();
    let t = group_readout_tokens(palette);
    // Measured with every digit a 4, Inter's widest: the box must not change width as the digits do.
    let widest = format!("{bpm:.4}").replace(|c: char| c.is_ascii_digit(), "4");
    let w = ui.painter().layout_no_wrap(widest, regular(TEMPO_SIZE), t.group_text).size().x;
    // Up to the group's edge: craft-ui's bar takes a press just beside a field, which egui alone would give to the field,
    // and a selection often starts right of the last digit.
    let rect = Rect::from_min_max(pos2(right - w - 5.0, y - 9.5), pos2(right + 8.0, y + 9.5));
    let label = paint_label(ui.painter(), pos2(left, y), "Tempo", 11.5, rect.min.x - 2.0 - left, t.group_label);
    let note = Rect::from_center_size(pos2(right - w - 12.0, y), vec2(12.0, 12.0));
    // A longer word takes the note's place.
    if label.max.x <= note.min.x {
        icons::draw(ui.painter(), note, "note", t.group_text);
    }
    // The value fills the box and ends at `right`, under the numbers above it, however narrow its digits are.
    let layout = egui::Layout::centered_and_justified(egui::Direction::LeftToRight).with_main_align(egui::Align::Max);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
    c.spacing_mut().button_padding.x = 8.0;
    c.style_mut().override_font_id = Some(regular(TEMPO_SIZE));
    let v = c.visuals_mut();
    v.override_text_color = Some(t.group_text);
    let field = palette.color(crate::theme::group_field(&Tokens::current()));
    if palette != DisplayPalette::default() {
        v.override_text_color = Some(crate::waveform_appearance::ensure_contrast(t.group_text, field));
    }
    v.text_edit_bg_color = Some(field);
    // The outline only has to show on the field, not on the panels, whose colour is picked apart from the toolbars'.
    [v.panel_fill, v.window_fill, v.extreme_bg_color] = [field; 3];
    // The caret can vanish there too.
    if crate::theme::contrast_ratio(v.text_cursor.stroke.color, field) < 3.0 {
        v.text_cursor.stroke.color = t.group_text;
    }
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
    // Not up to the tempo field nor over the keys beside it: a press there is no tap.
    let hit = Rect::from_min_max(rect.min, rect.max + vec2(0.0, NEAR));
    let button = keys::button(ui.scope_id().with("tap_tempo"), crate::localization::text("Tap Tempo"));
    let resp = keys::show_unpainted(ui, button.tooltip(crate::localization::text("Click on the beat to set the tempo")), hit).response;
    // Bright while a tap is down, as a lit key.
    let colours = if resp.is_pointer_button_down_on() { t.panel_keys.on } else { t.panel_keys.off };
    let colours = app.toolbar_display_palette().key(colours);
    let ink = keys::panel_face(ui.painter(), rect, &resp, CornerRadius::ZERO, colours);
    keys::panel_text(ui.painter(), rect, crate::localization::text("Tap"), ink);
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
    let (place, _) = ui.allocate_exact_size(vec2(PAD + 20.0, SECTION), Sense::hover());
    // As high as the two rows of keys.
    let r = Rect::from_min_max(place.min + vec2(PAD, LARGE[0]), pos2(place.max.x, place.min.y + SMALL[0] + SMALL[1]));
    let m = app.main_meter;
    let w = (r.width() - 2.0) / 2.0;
    for c in 0..2 {
        let rr = Rect::from_min_size(pos2(r.min.x + c as f32 * (w + 2.0), r.min.y), vec2(w, r.height()));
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
    use egui::{Event, Modifiers};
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

    /// A value too long for the smallest of its sizes still fits its room, and a short one keeps the largest.
    #[test]
    fn a_long_value_shrinks_until_it_fits() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let lay = |text, room| fitted(ui.painter(), text, &VALUE, room, Color32::WHITE).size();
            for text in ["17:22:21:05.99", "\u{2212}3001976512", "9223372036854775807"] {
                for room in [40.0, 80.0] {
                    assert!(lay(text, room).x <= room, "{text} in {room}");
                }
            }
            assert_eq!(lay("1|1|000", 80.0), numerals(ui.painter(), "1|1|000", VALUE[0], Color32::WHITE).size());
        });
        output.textures_delta.clear();
    }

    /// The longest translations of the words beside a value get smaller, so that the value keeps its place.
    #[test]
    fn a_long_word_leaves_room_for_the_value_beside_it() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let wide = |text, room| keys::word(ui.painter(), text, regular, 12.5, room, Color32::WHITE).size().x;
            for text in ["Desplazamiento", "Andamento", "Hienosiirto"] {
                assert!(wide(text, f32::INFINITY) > 60.0 && wide(text, 60.0) <= 61.0, "{text}");
            }
            assert_eq!(wide("Nudge", 60.0), wide("Nudge", f32::INFINITY));
        });
        output.textures_delta.clear();
    }

    /// The tempo reads while it is typed too, when a colour is picked for the toolbars, the panels or both. The caret
    /// and the field's outline show as well.
    #[test]
    fn a_tempo_being_typed_reads_with_custom_colours() {
        use craft_theme::{ColorToken, Mode};
        let _palette = crate::theme::lock_test_palette();
        for (mode, far, strong) in [(Mode::Dark, 255, Color32::from_rgb(255, 128, 255)), (Mode::Light, 0, Color32::from_rgb(0, 0, 255))] {
            let (far, ink) = (Color32::from_gray(far), Color32::from_gray(255 - far));
            let panels = [(ColorToken::SurfacePanel, far), (ColorToken::TextNormal, ink), (ColorToken::TextMuted, ink)];
            let both = |c| [(ColorToken::SurfacePanel, c), (ColorToken::SurfaceChrome, c)];
            for picks in [&panels[..], &[(ColorToken::SurfaceChrome, far)], &both(strong), &both(far)] {
                let mut look = crate::look::CustomLook::default();
                for (token, color) in picks {
                    look.set(mode, *token, Some(*color));
                }
                let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
                let mut harness =
                    Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(300.0, 60.0)).build_ui_state(
                        |ui, app: &mut SoundApp| {
                            crate::theme::set_custom_look(&look);
                            crate::theme::apply(ui.ctx(), mode == Mode::Light);
                            tempo_value(app, ui, [20.0, 200.0], 30.0, 120.0);
                        },
                        app,
                    );
                harness.run_steps(2);
                harness.get_by_label("Tempo (BPM)").click();
                harness.run_steps(3);
                // The caret at the end, so that no selection covers the field.
                harness.key_press(egui::Key::End);
                harness.run_steps(1);
                let value = Tokens::current().group_text;
                let shapes = &harness.output().shapes;
                let typed = shapes.iter().rposition(|s| matches!(&s.shape, egui::Shape::Text(s) if s.galley.text().starts_with("120"))).unwrap();
                let middle = shapes[typed].shape.visual_bounding_rect().center();
                let field = shapes[..typed].iter().rev().find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.fill.is_opaque() && r.rect.contains(middle) => Some(r.fill),
                    _ => None,
                });
                crate::theme::set_custom_look(&crate::look::CustomLook::default());
                let field = field.expect("the field's fill");
                let caret = harness.ctx.global_style().visuals.text_cursor.stroke.width;
                let caret = shapes[typed..].iter().find_map(|s| match &s.shape {
                    egui::Shape::LineSegment { stroke, .. } if stroke.width == caret => Some(stroke.color),
                    _ => None,
                });
                let edge = shapes[..typed].iter().rev().find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.stroke.width > 0.0 && r.rect.contains(middle) => Some(r.stroke.color),
                    _ => None,
                });
                let ratio = crate::theme::contrast_ratio(edge.expect("the field's outline"), field);
                assert!(ratio >= 3.0, "{mode:?} {picks:?}: the outline of {field:?} is {ratio:.2} to 1");
                let ratio = crate::theme::contrast_ratio(caret.expect("the caret"), field);
                assert!(ratio >= 3.0, "{mode:?} {picks:?}: the caret on {field:?} is {ratio:.2} to 1");
                let ratio = crate::theme::contrast_ratio(value, field);
                assert!(ratio >= 4.5, "{mode:?} {picks:?}: {value:?} on {field:?} is {ratio:.2} to 1");
            }
        }
        crate::theme::apply(&egui::Context::default(), false);
    }

    /// Builds a compact Grid/Nudge toolbar test harness.
    fn harness() -> Harness<'static, SoundApp> {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut harness = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(700.0, 700.0)).build_ui_state(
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

    /// A short selection value keeps its full size in its field.
    #[test]
    fn short_selection_values_are_not_shrunk() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            // The room right of the widest label ("Length") in the counters' box, as the counters lay it out.
            let room = 77.0;
            for text in ["0", "0:00.000", "1|1|000"] {
                let galley = fitted(ui.painter(), text, &SMALL_VALUE, room, Color32::WHITE);
                assert_eq!(galley.size(), numerals(ui.painter(), text, SMALL_VALUE[0], Color32::WHITE).size(), "{text}");
            }
        });
        output.textures_delta.clear();
    }

    /// Long counter values stay inside their own fields.
    #[test]
    fn counter_values_fit_their_complete_field() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for text in ["1042:21.177", "17:22:21:05", "3001976512", "−3001976512", "9223372036854775807"] {
                for room in [156.0, 84.0, 118.0] {
                    let painted = fitted(ui.painter(), text, &[26.0, 24.0, 20.0, 16.0], room, Color32::WHITE).size();
                    assert!(painted.x <= room, "{text}: {painted:?} outside {room}");
                }
            }
        });
        output.textures_delta.clear();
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

    fn zoom_selector() -> Harness<'static, SoundApp> {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(240.0, 160.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, app: &mut SoundApp| zoom_tool_selector(app, ui, vec2(37.0, LARGE[1]), true, "Zoom tool", joined(LARGE_CORNER, 0, 6)),
                app,
            );
        h.run_steps(3);
        h
    }

    fn pointer_button(h: &mut Harness<SoundApp>, at: egui::Pos2, button: PointerButton, pressed: bool) {
        h.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
        h.step();
    }

    #[test]
    fn zoom_mode_menu_opens_on_right_click_and_closes_after_a_choice() {
        let mut h = zoom_selector();
        let at = h.get_by_label("Zoom tool").rect().center();
        h.hover_at(at);
        pointer_button(&mut h, at, PointerButton::Secondary, true);
        pointer_button(&mut h, at, PointerButton::Secondary, false);
        assert!(h.query_by_label("Single Zoom").is_some());

        // Popup accessibility rectangles are local to their Area in kittest, so click the second
        // row relative to the anchored tool button.
        let choice = pos2(at.x + 10.0, h.get_by_label("Zoom tool").rect().max.y + 42.0);
        h.hover_at(choice);
        pointer_button(&mut h, choice, PointerButton::Primary, true);
        pointer_button(&mut h, choice, PointerButton::Primary, false);
        h.run_steps(2);
        assert_eq!(h.state().engine.zoom_mode(), ZoomMode::Single);
        assert!(h.query_by_label("Single Zoom").is_none());
    }

    #[test]
    fn zoom_mode_menu_stays_open_after_a_long_press_is_released() {
        let mut h = zoom_selector();
        let at = h.get_by_label("Zoom tool").rect().center();
        h.hover_at(at);
        pointer_button(&mut h, at, PointerButton::Primary, true);
        h.run_steps(20);
        assert!(h.query_by_label("Single Zoom").is_some());

        pointer_button(&mut h, at, PointerButton::Primary, false);
        h.run_steps(2);
        assert!(h.query_by_label("Single Zoom").is_some());

        let outside = pos2(200.0, 130.0);
        h.hover_at(outside);
        pointer_button(&mut h, outside, PointerButton::Primary, true);
        pointer_button(&mut h, outside, PointerButton::Primary, false);
        h.run_steps(2);
        assert!(h.query_by_label("Single Zoom").is_none());
    }

    /// A touch the system cancels ends with no release: the hold it started must not decide the next tap.
    #[test]
    fn a_cancelled_long_press_does_not_keep_the_zoom_menu_open_for_the_next_tap() {
        let mut h = zoom_selector();
        let at = h.get_by_label("Zoom tool").rect().center();
        h.hover_at(at);
        pointer_button(&mut h, at, PointerButton::Primary, true);
        h.run_steps(20);
        assert!(h.query_by_label("Single Zoom").is_some());

        // What the app does when it takes a touch back: the pointer is reset, no release arrives.
        h.ctx.input_mut(|i| i.pointer = Default::default());
        h.run_steps(2);

        let outside = pos2(200.0, 130.0);
        h.hover_at(outside);
        pointer_button(&mut h, outside, PointerButton::Primary, true);
        pointer_button(&mut h, outside, PointerButton::Primary, false);
        h.run_steps(2);
        assert!(h.query_by_label("Single Zoom").is_none());
    }

    #[test]
    fn double_clicking_the_zoom_tool_resets_zoom() {
        let mut h = zoom_selector();
        h.state_mut().engine.execute("view.zoom_set", &json!({"samples_per_px": 17.0})).unwrap();
        h.state_mut().engine.execute("view.scroll", &json!({"to": 12_000})).unwrap();
        h.state_mut().engine.execute("view.waveform_zoom", &json!({"value": 8.0})).unwrap();
        let at = h.get_by_label("Zoom tool").rect().left_center();
        h.hover_at(at);
        for _ in 0..2 {
            pointer_button(&mut h, at, PointerButton::Primary, true);
            pointer_button(&mut h, at, PointerButton::Primary, false);
        }
        h.run_steps(2);

        let session = h.state().engine.session();
        assert_eq!(session.edit.tool, Tool::Zoom);
        assert_eq!(session.edit.zoom.samples_per_px, 1024.0);
        assert_eq!(session.edit.zoom.scroll, 0);
        assert_eq!(session.edit.zoom.waveform_zoom, 1.0);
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
