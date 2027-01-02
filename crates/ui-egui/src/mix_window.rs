//! The Mix window: one channel strip per track.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold, regular, rgb};
use crate::widgets::{
    PannerEdit, PannerSpeaker, SelectorLabels, db_text, fader_in, fader_response, fader_slot, groove, inset, meter, meter_scale, multi_meter,
    pan_knob, pan_knob_in, pan_text, raised_key, rec_toggle, record_safe_button, selector_box_hovering, selector_box_named, shade, surround_panner,
    text_toggle, vgradient,
};
use egui::{Align2, Color32, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::{INSERT_SECTIONS, SECTION_SLOTS};
use soundcraft_engine::midi_learn::{Parameter, Target};
use soundcraft_model::{AutoParam, ChannelFormat, INSERT_SLOTS, Route, Session, SurroundPan, Track, TrackId, TrackKind};

pub(crate) mod drop_notice;
mod find;
mod insert_drag;
mod insert_list;
mod instrument_drag;
mod modifiers;
mod output;
mod peak;
mod plugin_menu;
pub(crate) use instrument_drag::{drop_instrument, instrument_targets};
pub(crate) use peak::clear_peaks;
pub(crate) use plugin_menu::instrument_choices;
mod route_context;
mod routing;
mod section_menu;
mod send_drag;
mod sends;
mod slot_copy;
mod slots;

pub(crate) use find::{MixFind, command as find_command, heading as find_heading};
pub use insert_list::{InsertLayout, Reveals};
pub(crate) use insert_list::{ListPlace, insert_list, list_takes_wheel};
pub(crate) use output::{output_window, toggle_output_window};
pub(crate) use plugin_menu::{Kept, SCAN_REFRESH, in_process_scan_note, keep_held, pick_instrument, scanning_text};
pub(crate) use plugin_menu::{held_name, held_text};
pub use plugin_menu::{instrument_menu, plugin_failure, plugin_info, plugin_menu};
pub(crate) use route_context::path_context_menu;
pub(crate) use routing::{
    channel_span, free_bus_name, input_name, main_span, midi_output_popup, midi_output_selector, output_available, output_name, route_popup,
    selector_tooltip, strip_output,
};
#[cfg(test)]
use sends::dragged_send_db;
#[cfg(test)]
pub(crate) use sends::move_send_fader;
pub(crate) use sends::{Readout, editable_readout, parse_db, parse_pan};
pub(crate) use sends::{announce_send_pre_fader_changes, send_slot, send_window, sync_rename_draft};
pub(crate) use slots::{
    dimmed, edit_column_info, finish_bypass_gesture, full_name, gesture_holds_merge, gesture_under_way, insert_slot, instrument_slot, shown_name,
};

pub fn strip_width(narrow: bool) -> f32 {
    if narrow { 64.0 } else { 82.0 }
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    crate::panels::lost_output::show(app, ui, crate::MainWindow::Mix);
    // The Edit window's status line is not on screen here, so a status (a warning or an error) shows here too.
    // A long one (a long file name) wraps, so a narrow window shows it, up to three lines: the
    // strips stay in view, and all of it is on hover.
    let status = app.status_shown();
    if !status.is_empty() {
        let t = Tokens::current();
        let wrap = (ui.available_width() - 20.0).max(40.0);
        let galley = crate::edit_window::status_galley(ui, &status, wrap, 3);
        let height = (galley.size().y + 8.0).max(22.0);
        egui::Panel::bottom("mix_status").exact_size(height).frame(egui::Frame::NONE.fill(t.toolbar_bg)).show(ui, |ui| {
            let r = ui.max_rect();
            crate::edit_window::status_line(app, ui, pos2(r.min.x + 10.0, r.center().y), galley);
        });
    }
    crate::docking::show(app, ui, crate::MainWindow::Mix);
}

/// The Mix window in its own native window (Window › Mix in Separate Window), so Edit and Mix can
/// be seen at once, e.g. one per monitor. Closing that window brings Mix back into the main one.
/// Keys pressed in it run the shortcuts as those of the main window do. Backends without multiple
/// windows show it as a floating egui window instead, whose keys are the main window's.
pub fn show_separate(app: &mut SoundApp, ctx: &egui::Context) {
    let title = format!("{}  —  {}", app.engine.session().name, crate::localization::text("Mix"));
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1100.0, 720.0]).with_min_inner_size([480.0, 320.0]);
    let id = separate_viewport();
    // A modal dialog in the main window holds back the shortcuts here too (`shortcuts::handle` knows only
    // SoundCraft's own dialogs).
    let held = app.ui.show_search || crate::framework::modal_open(ctx);
    ctx.show_viewport_immediate(id, builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        // Whether a dialog was open before. While this window has the keyboard, that is as of its last pass: the
        // macOS menu bar runs its items before the windows draw.
        let seen = egui::Id::unique("mix_dialog_seen");
        let keyboard = ui.ctx().viewport_id() == id && ui.input(|i| i.viewport().focused) == Some(true);
        let last_pass = keyboard.then(|| ui.data(|d| d.get_temp::<bool>(seen))).flatten();
        let dialog = last_pass.unwrap_or_else(|| dialog_in_main(app));
        // Before the shortcuts take them.
        let keys = keys_pressed(ui.ctx());
        // Embedded viewports share the root pass, which already dispatched clipboard chords and shortcuts.
        // Only a native viewport has its own event stream and needs its own conversion.
        if class != egui::ViewportClass::EmbeddedWindow {
            crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
            // The main window's pass saw only its own pointer. A fader held here is held too: it stays one undo
            // step and writes automation.
            app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
            app.end_step_at_new_gesture(ui.ctx());
            // After the pointer, as in the main window: a key pressed with a fader held finds it held, and one
            // pressed with a new press makes a step of its own.
            if !held {
                crate::shortcuts::handle(app, ui.ctx());
            }
        }
        // As the main window does for a press of its own, which it sees also when Mix is shown inside it.
        if ui.ctx().viewport_id() == id && ui.input(|i| i.pointer.any_pressed()) {
            app.end_plugin_turn();
        }
        app.drawing_separate_mix = true;
        show(app, ui);
        // A Command-press on a Solo button here is followed by this window's pointer.
        crate::panels::io_listen_paths::follow_press(app, ui.ctx());
        app.drawing_separate_mix = false;
        // Read here, while egui is in this window: its focus is kept per window.
        app.text_focused_in_other_window = ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
        // A dialog asked for here opens in the main window, and has the keyboard until it is answered.
        let dialog_now = dialog_in_main(app);
        if !dialog && dialog_now {
            bring_forward_after(app, crate::MainWindow::Edit, keys, true);
        }
        ui.data_mut(|d| d.insert_temp(seen, dialog_now));
        come_forward(app, ui.ctx());
        // Embedded Mix shares the root pass and its floating controls. Only a native Mix
        // viewport has its own accessibility tree and needs to flush here.
        if ui.ctx().viewport_id() != egui::ViewportId::ROOT {
            announce_send_pre_fader_changes(app, ui.ctx());
        }
        // This window's own bypass gesture: its pointer and pass are not the main window's. Shown
        // inside the main window instead, the main window's pass runs it.
        if ui.ctx().viewport_id() == id {
            app.end_mix_pass(ui.ctx());
            finish_bypass_gesture(app, &ui.ctx().clone());
        }
        crate::app::status_live_region(ui, &mut app.ui, true);
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            separate_closed(app);
        }
    });
}

/// Whether one of the dialogs that open in the main window is up, also one that floats there.
pub(crate) fn dialog_in_main(app: &SoundApp) -> bool {
    app.dialogs.open.is_some() || app.ui.show_preferences || app.ui.show_search || app.ui.show_shortcuts
}

/// The Mix window's own native window, while Mix is in a separate window.
pub(crate) fn separate_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.mix")
}

/// The input of any window just before its pass, for eframe's `ViewportHooks::raw_input`: eframe doesn't call the app's
/// `raw_input_hook` for the Mix window of its own, which is an immediate viewport. Leaves the input of other windows alone.
pub fn separate_raw_input(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if raw.viewport_id == separate_viewport() {
        crate::app::mix_raw_input(ctx, raw);
    }
}

/// Whether the pass under way is that of a Mix window of its own: a key pressed in it is Mix's.
pub(crate) fn pass_is_separate(app: &SoundApp) -> bool {
    app.docking_context.as_ref().is_some_and(|ctx| ctx.viewport_id() == separate_viewport())
}

/// Whether Mix is in front: on screen in the main window or, in a window of its own, the one with the keyboard.
pub(crate) fn in_front(app: &SoundApp) -> bool {
    if !app.ui.mix_separate {
        return app.ui.window == crate::MainWindow::Mix;
    }
    if let Some(next) = &app.forward {
        return next.window == crate::MainWindow::Mix;
    }
    let focused = |window| app.docking_context.as_ref().and_then(|ctx| ctx.input_for(window, |i| i.viewport().focused)) == Some(true);
    pass_is_separate(app) || (focused(separate_viewport()) && !focused(egui::ViewportId::ROOT))
}

/// A window on its way to the front, see [`bring_forward`].
pub(crate) struct Forward {
    window: crate::MainWindow,
    /// The keys pressed in the pass that asked, and the window they were pressed in.
    keys: Vec<egui::Key>,
    pressed_in: egui::ViewportId,
    /// Asked for because a dialog opened in the main window: it comes only while a dialog is up.
    for_dialog: bool,
}

/// Brings the Edit or the Mix window to the front, when Mix has a window of its own, or the main window from a native
/// plugin window. Asked for with a key, it comes once the key is up: the OS sends the auto-repeats of a held key to the
/// window in front, which takes the first for a new press, so a held Mix/Edit key would switch back and forth.
pub(crate) fn bring_forward(app: &mut SoundApp, window: crate::MainWindow) {
    let keys = app.docking_context.as_ref().map_or_else(Vec::new, keys_pressed);
    bring_forward_after(app, window, keys, false);
}

/// The keys pressed in this pass that nothing has taken yet.
pub(crate) fn keys_pressed(ctx: &egui::Context) -> Vec<egui::Key> {
    let pressed = |event: &egui::Event| match event {
        egui::Event::Key { key, pressed: true, .. } => Some(*key),
        _ => None,
    };
    ctx.input(|i| i.events.iter().filter_map(pressed).collect())
}

/// [`bring_forward`] once `keys`, pressed in this pass's window, are up. With `for_dialog`, the window is brought
/// forward for a dialog that just opened in the main window, and only while one is up: one closed in between (by a
/// command, with the key still down) leaves the keyboard where it is.
pub(crate) fn bring_forward_after(app: &mut SoundApp, window: crate::MainWindow, keys: Vec<egui::Key>, for_dialog: bool) {
    let pressed_in = app.docking_context.as_ref().map_or(egui::ViewportId::ROOT, egui::Context::viewport_id);
    let others = app.ui.mix_separate || app.native_plugins.has(pressed_in);
    app.forward = others.then_some(Forward { window, keys, pressed_in, for_dialog });
}

/// Gives the keyboard to the window [`bring_forward`] asked for, unless its key is still down. Called in the Mix
/// window's pass, or without one in a native plugin window's. Who leaves the window with the key down, for another
/// program say, stays where they went.
pub(crate) fn come_forward(app: &mut SoundApp, ctx: &egui::Context) {
    if app.forward.as_ref().is_some_and(|next| next.for_dialog) && !dialog_in_main(app) {
        app.forward = None;
        return;
    }
    let key_up = |next: &mut Forward| !ctx.input_for(next.pressed_in, |i| next.keys.iter().any(|key| i.key_down(*key)));
    let Some(next) = app.forward.take_if(key_up) else { return };
    if !next.keys.is_empty() && ctx.input_for(next.pressed_in, |i| i.viewport().focused) == Some(false) {
        return;
    }
    // A dialog asked for in a plugin window has the keyboard in its own window, where it has one. Mix inside the main
    // window comes forward with that.
    let dialog = crate::os_dialog::take_modal(ctx).filter(|_| next.for_dialog && app.native_plugins.has(next.pressed_in));
    let to = if let Some(dialog) = dialog {
        dialog
    } else if next.window == crate::MainWindow::Mix && app.ui.mix_separate {
        ctx.viewport_id()
    } else {
        egui::ViewportId::ROOT
    };
    ctx.send_viewport_cmd_to(to, egui::ViewportCommand::Focus);
}

/// The separate Mix window was closed: Mix goes back into the main window.
pub fn separate_closed(app: &mut SoundApp) {
    app.ui.mix_separate = false;
    app.text_focused_in_other_window = false;
    app.ui.window = crate::MainWindow::Mix;
}

/// A `Move to` or `Copy to` list of destinations, scrolled when it is taller than the window
/// (a menu doesn't scroll by itself, so the last ones would be out of reach).
pub(super) fn scrolled_menu(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let max_h = (ui.ctx().content_rect().height() - 80.0).max(160.0);
    egui::ScrollArea::vertical().id_salt("destinations").max_height(max_h).show(ui, add);
}

/// Scrolls an entry of a [`scrolled_menu`], or of any other scrolled list, into view when the keyboard moves to it.
pub(crate) fn keep_in_view(entry: &egui::Response) {
    if entry.gained_focus() {
        entry.scroll_to_me(None);
    }
}

/// Whether a track has a strip in the Mix window: the Edit window's rule (unhidden, every folder above it open),
/// less video tracks, which have no mixer.
pub(crate) fn in_mix(s: &Session, t: &Track) -> bool {
    // Picture tracks and basic folders have no audio path, so no strip.
    !matches!(t.kind, TrackKind::Video | TrackKind::BasicFolder) && s.track_shown(t)
}

/// How much lighter a strip's body is at its top than at its foot: it is a gradient between the two.
pub(crate) const BODY_SHADE: f32 = 0.02;
/// The height of a strip's body before its controls are measured.
const FIRST_STRIP_H: f32 = 560.0;

/// How tall a strip's body is: what the last frame measured, with the room `around` the controls.
fn body_height(measured: Option<f32>, around: f32) -> f32 {
    measured.map_or(FIRST_STRIP_H, |m| m + around)
}

/// Whether the strips are taller than the window, so the Mix scrolls down rather than cutting the
/// bottom of a strip (or the lowest folder band) off.
fn scrolls_down(view_h: f32, body: f32) -> bool {
    view_h < body
}

/// How far in from the strips' edges the outermost frame's line runs, and how much further in each nested frame's
/// line runs: the lines stay in the margin round a strip's controls, never across them. A frame's side line steps
/// in only for the lines of other frames down the same strip edge, see [`placed_runs`]. With Track Color shown, the
/// top and bottom lines run instead along the colour bands' rows, each in the row of its folder's colour.
const FRAME_INSET: f32 = FRAME_STROKE / 2.0;
const FRAME_STEP: f32 = FRAME_STROKE + GUTTER;
const FRAME_STROKE: f32 = 1.5;
/// The dark line between a colour band's folder rows, and round a nested frame, so neighbouring colours that are
/// alike still read apart.
const GUTTER: f32 = 1.0;
/// How many frame lines the 4 pt margin holds side by side. Past that, every folder still gets its outline, and no
/// strip moves or widens: the side lines of the deeper frames down one strip edge share the innermost of these slots
/// (see [`placed_runs`]), and the strips' controls start one step lower per level the deepest strip has past this, so
/// the top and bottom lines each keep their own row and their rows still line up.
const MARGIN_LEVELS: usize = 2;
/// The margin between a strip's edges and its controls.
const STRIP_MARGIN: f32 = 4.0;
/// How far the light line down a strip's left edge, and the border down its right, reach into the strip.
const STRIP_EDGE_LEFT: f32 = 1.0;
const STRIP_EDGE_RIGHT: f32 = 0.5;
/// The room between the comments box and what is painted down either side of its strip.
const COMMENTS_SIDE: f32 = 3.0;
/// How much darker a folder's comments box is than the folder's colour round it.
const COMMENTS_SHADE: f32 = -0.1;
/// The bar in a folder's colour across the top of its strip, in the margin over its controls, with Track Color hidden.
const FOLDER_BAR_H: f32 = 3.0;
/// The bands of colour across the top and the foot of every strip with Track Color shown: slim, but a strip's
/// colour still reads from across the room. Each is cut into [`BAND_ROWS`] rows, see [`band_colours`].
const COLOR_BAND_H: f32 = 14.0;
/// The rows of a colour band: the three outermost folders round the track, outermost at the band's outer edge, then
/// the track's own colour, nearest the strip's controls.
const BAND_ROWS: usize = 4;
/// The plain colour band at a strip's foot was this tall, inside the gap under the comments; the bands above it take
/// their room from the strip's layout area.
const OLD_FOOT_BAND_H: f32 = 5.0;

/// The folders a track sits in, outermost first: the folder at index `n` is nested `n` folders deep. Read from
/// membership (`Track::folder`), not from a track kind, so every kind of folder is framed.
fn enclosing_folders(s: &Session, id: TrackId) -> Vec<TrackId> {
    let mut chain = Vec::new();
    let mut current = s.track(id).and_then(|t| t.folder);
    // The cap guards against a cyclic folder chain in a hostile session file, as `track_shown` does.
    for _ in 0..64 {
        let Some(folder) = current.and_then(|f| s.track(f)) else { break };
        chain.push(folder.id);
        current = folder.folder;
    }
    chain.reverse();
    chain
}

/// Draw the horizontal Mix window strips for visible non-video tracks, or those of them it keeps, with a frame round each folder's own strip
/// and its members (a closed or empty folder's frame holds only its strip), scroll one requested strip into view and open New Tracks when the space past the last strip is
/// double-clicked.
pub(crate) fn content(app: &mut SoundApp, ui: &mut Ui) {
    let ids = find::update(app, ui.ctx());
    let s = app.engine.session();
    let chains: Vec<Vec<TrackId>> = ids.iter().map(|id| enclosing_folders(s, *id)).collect();
    let folders: Vec<bool> = ids.iter().map(|id| s.track(*id).is_some_and(Track::is_folder)).collect();
    // A cyclic chain is cut at 64 links by `enclosing_folders`, so a hostile file can't make this unbounded. A
    // folder's own strip sits inside its frame too, one level deeper than its chain.
    let levels = chains.iter().zip(&folders).map(|(c, f)| c.len() + usize::from(*f)).max().unwrap_or(0);
    // Room over (and under) the strips' controls for the top and bottom lines of folders nested past what the margin
    // holds, or with Track Color shown, past the colour bands' rows.
    let color = app.ui.mix_views.iter().any(|v| v == "color");
    let sides = frame_sides(&ids, &chains, &folders, levels);
    let deep_top = levels.saturating_sub(if color { BAND_ROWS } else { MARGIN_LEVELS }) as f32 * FRAME_STEP;
    // Taken for this frame only: a strip that isn't drawn (hidden track, or one in a closed folder) must not scroll
    // the Mix whenever it comes back. A request made during this frame (the strip's menu) waits for the next.
    let scroll_to = app.mix_scroll_into_view.take();
    // Strips are as tall as their controls need, so a window too short for them
    // scrolls down to the bottom row rather than cutting it off. How tall a strip's body must be depends on the
    // sections the Mix shows, so it is measured as the strips are drawn and used from the next frame on. The room the
    // colour bands and deep frames' lines take round the controls is known now, so it is added afresh every frame:
    // showing Track Color makes room for its bands in the frame that first paints them.
    let body_id = ui.scope_id().with("mix_strip_body");
    let measured = ui.ctx().data(|d| d.get_temp::<f32>(body_id));
    let around = if color { deep_top + COLOR_BAND_H - OLD_FOOT_BAND_H } else { 2.0 * deep_top };
    let body = body_height(measured, around);
    // With Track Color shown, the top bands stand over the scrolled strips, so they stay in view as the strips scroll
    // down under them.
    let area = ui.available_rect_before_wrap();
    let header = Rect::from_min_size(area.min, vec2(area.width(), if color { COLOR_BAND_H + deep_top } else { 0.0 }));
    let view_h = area.height() - header.height() - section_menu::BAR_H;
    // The strips reach the foot of the window. The scrolling insert list takes half of the height they have to spare, in
    // whole rows; the fader gets the rest. Not counted in what a strip needs, or the strips would never shrink back.
    let room = if measured.is_some() { (view_h - body).max(0.0) } else { 0.0 };
    let least = least_list_rows(app);
    let rows = if least > 0 { (least + (room / 2.0 / SLOT_PITCH) as usize).min(INSERT_SLOTS) } else { 0 };
    let list = ListRows { rows, least };
    let fader_h = FADER_H + room - (rows - least) as f32 * SLOT_PITCH;
    let tall = scrolls_down(view_h, body);
    // The button that shows and hides the strips' sections stands at the left of the horizontal scroll bar, which is
    // always there.
    let button = section_menu::show(app, ui, Rect::from_min_max(pos2(area.min.x, area.max.y - section_menu::BAR_H), area.max));
    let mut own_bars = ui.spacing().scroll;
    // The Mix, and the comments boxes in it, stop at their edges rather than spring back from past them.
    own_bars.kinetic.rubber_band = false;
    ui.spacing_mut().scroll = section_menu::scroll_style(own_bars);
    let side = if tall { section_menu::BAR_H } else { 0.0 };
    let bars = Rect::from_min_max(pos2(button.max.x, header.max.y), area.max - vec2(side, section_menu::BAR_H));
    let mut scroll = egui::ScrollArea::new([true, tall])
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
        .scroll_bar_rect(bars)
        .vertical_scroll_bar_label(crate::localization::text("Mix"));
    let below = Rect::from_min_max(pos2(area.min.x, header.max.y), area.max);
    let mut body_ui = ui.new_child(egui::UiBuilder::new().id_salt("mix_body").max_rect(below));
    // Where a strip dragged to an edge scrolled the Mix to.
    let dragged_to = ui.scope_id().with("mix_dragged_to");
    if let Some(offset) = ui.data_mut(|d| d.remove_temp::<f32>(dragged_to)) {
        scroll = scroll.horizontal_scroll_offset(offset);
    }
    let out = scroll.show(&mut body_ui, |ui| {
        ui.spacing_mut().scroll = own_bars;
        let h = body + room;
        let strips = ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            // Looked up once a redraw, not per strip: a session can have hundreds of tracks, and every strip is
            // drawn, those scrolled out of view too.
            let session = app.engine.session_arc();
            let tracks: std::collections::HashMap<TrackId, &Track> = session.tracks.iter().map(|t| (t.id, t)).collect();
            let color = app.ui.mix_views.iter().any(|v| v == "color");
            let pan_h = ids.iter().filter_map(|id| tracks.get(id)).filter_map(|track| panner_height(app, track)).fold(PAN_KNOBS_H, f32::max);
            let drawn: Vec<StripLayout> = ids
                .iter()
                .zip(&chains)
                .zip(&sides)
                .map(|((id, chain), frame_sides)| {
                    let bands = color.then(|| tracks.get(id).map(|track| band_colours(&tracks, track, chain))).flatten();
                    strip(
                        app,
                        ui,
                        *id,
                        StripPlace { chain, frame_sides: *frame_sides, bands, list, pan_h, fader_h },
                        scroll_to == Some(*id),
                        deep_top,
                        h,
                    )
                })
                .collect();
            // Over the strips, and over the bands that stand above them.
            let mut over = ui.new_child(egui::UiBuilder::new().id_salt("mix_over").max_rect(ui.max_rect()));
            over.set_clip_rect(ui.clip_rect().with_min_y(ui.clip_rect().min.y.min(header.min.y)));
            // With the bands shown a strip reaches from the top of its band, wherever it is scrolled to.
            let columns: Vec<Rect> = drawn.iter().map(|d| if color { d.column.with_min_y(header.min.y) } else { d.column }).collect();
            if color {
                for ((id, place), column) in ids.iter().zip(&drawn).zip(&columns) {
                    if let Some(bands) = &place.bands {
                        strip_header(&over, Rect::from_min_size(column.min, vec2(column.width(), header.height())), bands);
                        band_click(app, &over, *id, Rect::from_min_size(column.min, vec2(column.width(), COLOR_BAND_H)), true);
                    }
                }
            }
            let needed = drawn.iter().map(|d| d.needed).fold(0.0, f32::max);
            if measured.is_none_or(|m| (needed - m).abs() > 0.5) {
                ui.ctx().data_mut(|d| d.insert_temp(body_id, needed));
                ui.ctx().request_repaint();
            }
            if levels > 0 {
                for frame in folder_frames(&ids, &chains, &folders, &columns, levels, color) {
                    folder_frame(&mut over, &tracks, &frame);
                }
            }
            let rest = Rect::from_min_max(pos2(ui.cursor().min.x, ui.clip_rect().min.y), ui.clip_rect().max);
            if rest.width() > 4.0 && ui.interact(rest, ui.scope_id().with("past_strips"), Sense::CLICK).double_clicked() {
                let _ = crate::dialogs::open_or_refuse(app, "track.new");
            }
            drawn
        });
        let listed = app.extra.insert_reveals.focused.take();
        if tall {
            reveal_focused_control(ui, strips.response.rect, &strips.inner, listed);
        }
        strips.inner.iter().map(|d| d.column.x_range()).collect::<Vec<_>>()
    });
    // Strips can be left out after a drag began.
    if app.mix_find.active() {
        crate::track_reorder::cancel(ui.ctx(), crate::track_reorder::View::Mix);
    }
    let viewport = out.inner_rect.with_min_y(header.min.y);
    let scroll = (out.state.clamped_offset().x, (out.content_size.x - viewport.width()).max(0.0));
    let places = ids.iter().zip(&out.inner).map(|(id, x)| (*id, x.min, x.max));
    if let Some(offset) = crate::track_reorder::update(app, ui.ctx(), crate::track_reorder::View::Mix, viewport, places, scroll) {
        ui.data_mut(|d| d.insert_temp(dragged_to, offset));
    }
}

/// Lets `resp`, a strip's name or colour band, be dragged to another place among the strips, as a name in the Edit window
/// is. Not while strips are left out: between two that show there may be others, so a drop has no one place.
fn strip_drag(app: &SoundApp, resp: &egui::Response, id: TrackId) {
    if !app.mix_find.active() {
        crate::track_reorder::begin(app, resp, id, crate::track_reorder::View::Mix);
    }
}

/// The top of a strip that stays in place as the Mix scrolls down: its colour band and, under it, the strip's own body
/// where the lines of deeply nested folders run.
fn strip_header(ui: &Ui, r: Rect, bands: &([Color32; BAND_ROWS], usize)) {
    let t = Tokens::current();
    ui.painter().rect_filled(r, 0.0, t.dark_rack.map_or(shade(t.strip_bg, BODY_SHADE), |rack| rack.ground));
    color_band(ui, Rect::from_min_size(r.min, vec2(r.width(), COLOR_BAND_H)), bands, true);
    ui.painter().vline(r.max.x, r.y_range(), Stroke::new(1.0, t.border));
}

/// Reveal a newly focused Mix control vertically while keeping the horizontal position.
/// `listed` is an insert slot that took the focus, where its list is about to show it.
fn reveal_focused_control(ui: &Ui, strips: Rect, drawn: &[StripLayout], listed: Option<(egui::Id, Rect)>) {
    let Some(id) = ui.ctx().memory(|memory| memory.focused()) else { return };
    let Some(focus) = ui.ctx().read_response(id) else { return };
    let listed = listed.filter(|(slot, _)| *slot == id);
    if focus.layer_id != ui.layer_id() || (listed.is_none() && !focus.gained_focus()) {
        return;
    }
    // The nested text editor can grow beyond the strip, but the Mix reveals only its fixed box.
    let rect = drawn
        .iter()
        .filter_map(|strip| strip.comments)
        .chain(listed)
        .find_map(|(field, bounds)| (field == id).then_some(bounds))
        .unwrap_or(focus.rect);
    if !strips.contains_rect(rect) {
        return;
    }
    let visible = ui.clip_rect();
    let dy = if rect.top() < visible.top() { visible.top() - rect.top() } else { (visible.bottom() - rect.bottom()).min(0.0) };
    if dy != 0.0 {
        ui.scroll_with_delta(vec2(0.0, dy));
    }
}

/// One frame round a run of neighbouring strips of one folder: its own strip and the members beside it, in any order,
/// or only its strip when it is closed or empty, or only members when another strip parts them from the folder's.
struct FolderFrame {
    folder: TrackId,
    /// How many folders this one is nested in: deeper frames' top and bottom lines are drawn further in, inside their
    /// parents'.
    level: usize,
    /// The margin slots its left and right lines take, see [`placed_runs`].
    slots: (usize, usize),
    /// The frame's outline, inset from the strips it encloses.
    rect: Rect,
    /// Whether its first and its last strip are members' and not the folder's own: a dark line then parts the strip from
    /// the frame's side line, down `beside`.
    parted: (bool, bool),
    beside: egui::Rangef,
    /// The member strips it encloses, in order, the folder's own left out. The first tells apart two frames of one
    /// folder, when a track outside the folder sits between its members.
    members: Vec<TrackId>,
}

/// The frames of folders nested up to `levels` deep, outermost first: each folder's strip with the run of its
/// members' strips beside it, as one block with no line between them; a closed folder's frame holds only its strip.
/// Members parted from their folder's strip by another strip get a frame of their own.
fn folder_frames(ids: &[TrackId], chains: &[Vec<TrackId>], folders: &[bool], columns: &[Rect], levels: usize, bands: bool) -> Vec<FolderFrame> {
    placed_runs(ids, chains, folders, levels)
        .into_iter()
        .filter_map(|PlacedRun { run, level, left, right }| {
            // Every frame's top and bottom lines have a row of their own, one step in per level: the room past the
            // margin is kept over and under the controls. On the bands, a frame's line runs along the row of its
            // folder's colour, see [`band_line`].
            let ends = if bands { band_line(level) } else { FRAME_INSET + FRAME_STEP * level as f32 };
            let (first, last) = (columns.get(run.start)?, columns.get(run.end - 1)?);
            let rect = Rect::from_min_max(
                pos2(first.min.x + slot_inset(left), first.min.y + ends),
                pos2(last.max.x - slot_inset(right), first.max.y.max(last.max.y) - ends),
            );
            let members =
                (run.start..run.end).filter(|i| member(chains, *i, level) == Some(run.folder)).filter_map(|i| ids.get(i).copied()).collect();
            // On the bands the dark line meets the gutter under the folder's row.
            let under = if bands { COLOR_BAND_H / BAND_ROWS as f32 * (level + 1).min(BAND_ROWS) as f32 - ends } else { FRAME_STROKE / 2.0 };
            let beside = rect.y_range().shrink(under);
            let parted = parted(ids, &run, left, right);
            Some(FolderFrame { folder: run.folder, level, slots: (left, right), rect, parted, beside, members })
        })
        .collect()
}

/// Whether a dark line parts the first and the last strip of a run from its frame's side lines: where the strip is a
/// member's, and the margin has room inside the line.
fn parted(ids: &[TrackId], run: &FrameRun, left: usize, right: usize) -> (bool, bool) {
    let member = |i: usize| ids.get(i).is_some_and(|id| *id != run.folder);
    (left + 1 < MARGIN_LEVELS && member(run.start), right + 1 < MARGIN_LEVELS && member(run.end - 1))
}

/// How far in from a strip's edge a frame line in margin slot `slot` runs.
fn slot_inset(slot: usize) -> f32 {
    FRAME_INSET + FRAME_STEP * slot.min(MARGIN_LEVELS - 1) as f32
}

/// A folder's run of strips, nested `level` deep, and the margin slots its left and right lines take.
struct PlacedRun {
    run: FrameRun,
    level: usize,
    left: usize,
    right: usize,
}

/// The frame runs of folders nested up to `levels` deep, outermost first, each with the slots its side lines take in
/// the margin. A line takes the slot outside it only when the line of a frame round it runs down the same strip edge,
/// so the lines down one edge sit outermost first, side by side, and a nested frame that starts or ends on a strip of
/// its own has its line at the strip's edge. The margin holds [`MARGIN_LEVELS`] slots; deeper lines down an edge share
/// the innermost, each frame drawn over its parents', so every frame keeps its own top and bottom lines and the
/// corners where they meet that edge, and no strip widens however deep the folders nest.
fn placed_runs(ids: &[TrackId], chains: &[Vec<TrackId>], folders: &[bool], levels: usize) -> Vec<PlacedRun> {
    // How many frames' lines already run down each strip's left and right edge.
    let (mut lefts, mut rights) = (vec![0_usize; ids.len()], vec![0_usize; ids.len()]);
    let take = |count: &mut usize| {
        let slot = (*count).min(MARGIN_LEVELS - 1);
        *count += 1;
        slot
    };
    let mut placed = Vec::new();
    for level in 0..levels {
        for run in frame_runs(ids, chains, folders, level) {
            let left = lefts.get_mut(run.start).map_or(0, take);
            let right = rights.get_mut(run.end - 1).map_or(0, take);
            placed.push(PlacedRun { run, level, left, right });
        }
    }
    placed
}

/// The strips one folder's frame encloses, by index: from `start` to before `end`, its own strip and its members'.
struct FrameRun {
    folder: TrackId,
    start: usize,
    end: usize,
}

/// The folder nested `level` deep that the strip at `i` sits in, if any.
fn member(chains: &[Vec<TrackId>], i: usize, level: usize) -> Option<TrackId> {
    chains.get(i).and_then(|b| b.get(level)).copied()
}

/// The runs of strips framed by folders nested `level` deep, as [`folder_frames`] describes them.
fn frame_runs(ids: &[TrackId], chains: &[Vec<TrackId>], folders: &[bool], level: usize) -> Vec<FrameRun> {
    // The folder nested `level` deep that the strip at `i` belongs to: the one whose own strip it is, or the one it
    // sits in.
    let own = |i: usize| (folders.get(i) == Some(&true) && chains.get(i).map(Vec::len) == Some(level)).then(|| ids.get(i).copied()).flatten();
    let of = |i: usize| own(i).or_else(|| member(chains, i, level));
    let mut runs = Vec::new();
    let mut i = 0;
    while i < ids.len() {
        let Some(folder) = of(i) else {
            i += 1;
            continue;
        };
        let start = i;
        while of(i) == Some(folder) {
            i += 1;
        }
        runs.push(FrameRun { folder, start, end: i });
    }
    runs
}

/// How far in from each strip's left and right edges the frame lines running down it reach: on the first strip of a
/// frame, its left line and those of the frames round it that start there too; on the last, the right lines.
fn frame_sides(ids: &[TrackId], chains: &[Vec<TrackId>], folders: &[bool], levels: usize) -> Vec<(f32, f32)> {
    let mut sides = vec![(0.0_f32, 0.0_f32); ids.len()];
    let reach = |slot: usize| slot_inset(slot) + FRAME_STROKE / 2.0;
    for PlacedRun { run, left, right, .. } in placed_runs(ids, chains, folders, levels) {
        let parted = parted(ids, &run, left, right);
        let gutter = |parted: bool| if parted { GUTTER } else { 0.0 };
        if let Some(s) = sides.get_mut(run.start) {
            s.0 = s.0.max(reach(left) + gutter(parted.0));
        }
        if let Some(s) = sides.get_mut(run.end - 1) {
            s.1 = s.1.max(reach(right) + gutter(parted.1));
        }
    }
    // A folder's own strip has its colour down both sides, whether or not its frame ends there.
    for (s, _) in sides.iter_mut().zip(folders).filter(|(_, folder)| **folder) {
        *s = (s.0.max(reach(0)), s.1.max(reach(0)));
    }
    sides
}

/// How far in from a strip's top and foot the lines of a frame `level` deep run with Track Color shown: along the
/// folder's row of the colour bands, just inside its outer edge, so the gutter round a nested frame lies on the
/// band's own gutter there and the rest of the row shows the folder's colour. A folder nested past the bands' folder
/// rows has none, so its lines run under them, one step further in per level, through the track's own row and on
/// into the room `content` keeps for it.
fn band_line(level: usize) -> f32 {
    let row = COLOR_BAND_H / BAND_ROWS as f32;
    // Past the gutter at the row's edge, for a nested frame.
    let gutter = if level > 0 { GUTTER / 2.0 } else { 0.0 };
    let past_rows = level.saturating_sub(BAND_ROWS - 1) as f32 * FRAME_STEP;
    FRAME_INSET + gutter + row * level.min(BAND_ROWS - 1) as f32 + past_rows
}

/// A bar of `colour` down a strip, `width` wide round `x`.
fn side_bar(ui: &Ui, x: f32, y: egui::Rangef, width: f32, colour: Color32) {
    ui.painter().rect_filled(Rect::from_x_y_ranges(egui::Rangef::point(x).expand(width / 2.0), y), 0.0, colour);
}

/// A folder's frame in its colour, round its own strip and its members' strips, inside their margin; a closed or
/// empty folder's frame holds only its strip. It is decoration; its node names the folder and the members it holds, and each
/// member strip's name says its folder, so colour isn't the only sign of who belongs.
fn folder_frame(ui: &mut Ui, tracks: &std::collections::HashMap<TrackId, &Track>, frame: &FolderFrame) {
    let Some(folder) = tracks.get(&frame.folder) else { return };
    // A frame scrolled out of view is neither painted nor named.
    if !ui.is_rect_visible(frame.rect) {
        return;
    }
    if frame.level > 0 {
        // A gutter round a nested frame, between its line and its parent's: over and under it, and beside a side line
        // that sits inside another's. A side line at the strip's edge has none beside it; that side of the gutter runs
        // under the line, which is wider and drawn over it.
        let gutter = Stroke::new(GUTTER, Tokens::current().border);
        let out = (FRAME_STROKE + GUTTER) / 2.0;
        let beside = |slot: usize| if slot > 0 { out } else { 0.0 };
        let round = Rect::from_min_max(frame.rect.min - vec2(beside(frame.slots.0), out), frame.rect.max + vec2(beside(frame.slots.1), out));
        ui.painter().rect_stroke(round, CornerRadius::ZERO, gutter, StrokeKind::Middle);
    }
    let in_by = (FRAME_STROKE + GUTTER) / 2.0;
    for (parted, x) in [(frame.parted.0, frame.rect.min.x + in_by), (frame.parted.1, frame.rect.max.x - in_by)] {
        if parted {
            side_bar(ui, x, frame.beside, GUTTER, Tokens::current().border);
        }
    }
    let stroke = Stroke::new(FRAME_STROKE, rgb(folder.color));
    ui.painter().rect_stroke(frame.rect, CornerRadius::ZERO, stroke, StrokeKind::Middle);
    // The node takes only the frame's top edge, the strips' empty margin over their controls, so it never sits on a
    // control's pointer area.
    let edge = Rect::from_min_max(frame.rect.min - vec2(0.0, FRAME_STROKE), pos2(frame.rect.max.x, frame.rect.min.y + FRAME_STROKE));
    // A closed folder's frame holds only its strip, whose name plate already says so.
    let Some(first) = frame.members.first().map(|m| m.0) else { return };
    let resp = ui.interact(edge, ui.scope_id().with(("folder_frame", frame.folder.0, frame.level, first)), Sense::hover());
    // The name is built only when egui asks for it: while assistive technology is listening.
    resp.widget_info(|| {
        let names: Vec<&str> = frame.members.iter().filter_map(|m| tracks.get(m)).map(|m| m.name.as_str()).collect();
        egui::WidgetInfo::labeled(egui::Role::Group, true, crate::localized_format!("{} folder: {}", folder.name, names.join(", ")))
    });
}

/// The open/closed triangle: pointing down when open, right when closed. Painted, as the glyphs may be missing.
pub(crate) fn disclosure(p: &egui::Painter, c: egui::Pos2, open: bool, color: Color32) {
    let pts = if open {
        vec![c + vec2(-3.5, -2.0), c + vec2(3.5, -2.0), c + vec2(0.0, 2.5)]
    } else {
        vec![c + vec2(-2.0, -3.5), c + vec2(2.5, 0.0), c + vec2(-2.0, 3.5)]
    };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// WCAG relative luminance.
fn luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// WCAG contrast ratio of two colours.
fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The text colour for a folder's or a MIDI note's colour fill: black or white, whichever reads better. One of the two always
/// reaches 4.5:1 on any fill (at worst about 4.58:1, on a mid grey), which the theme's near-black text doesn't.
pub(crate) fn ink_on(fill: Color32) -> Color32 {
    if contrast(fill, Color32::BLACK) >= contrast(fill, Color32::WHITE) { Color32::BLACK } else { Color32::WHITE }
}

/// Format of the destination a track's output feeds (the main mix, a bus, or stereo).
fn output_format(app: &SoundApp, track: &Track) -> ChannelFormat {
    let s = app.engine.session();
    match &track.mixer.output {
        Route::Main => s.main_format(),
        Route::Bus(b) => s.bus(*b).map_or(ChannelFormat::Stereo, |b| b.format),
        Route::Hardware(name) => s.outputs.iter().find(|path| path.name.eq_ignore_ascii_case(name)).map_or(ChannelFormat::Stereo, |path| path.format),
        _ => ChannelFormat::Stereo,
    }
}

/// Whether the strip pans a track with the surround panner, because its output is multichannel, instead of the stereo pans.
pub(crate) fn surround_panned(app: &SoundApp, track: &Track) -> bool {
    let out_fmt = output_format(app, track);
    out_fmt.channels() > 2 && !out_fmt.is_ambisonic() && !matches!(track.kind, TrackKind::Master | TrackKind::Vca) && track.channels() <= 2
}

/// Speaker dots of a format, placed on the panner square.
fn panner_speakers(fmt: ChannelFormat) -> Vec<PannerSpeaker> {
    let sp = fmt.speakers();
    let layout: Vec<soundcraft_dsp::pan::SpeakerPos> =
        sp.iter().map(|s| soundcraft_dsp::pan::SpeakerPos { az: s.azimuth(), el: s.elevation(), lfe: s.is_lfe() }).collect();
    sp.iter()
        .filter(|s| !s.is_lfe())
        .map(|s| {
            let (x, y) = soundcraft_dsp::pan::azimuth_to_puck(&layout, s.azimuth());
            PannerSpeaker { label: s.label(), x, y, height: s.is_height() }
        })
        .collect()
}

/// Pro Tools' names for sections in narrow strips, and in any strip too narrow for the full ones.
fn short_label(text: &str) -> &str {
    if let Some(section) = INSERT_SECTIONS.iter().find(|s| s.title == text) {
        return section.short_title;
    }
    match text {
        "SENDS A-E" => "S A-E",
        "SENDS F-J" => "S F-J",
        "INSTRUMENT" => "INST",
        _ => text,
    }
}

/// The ground of a strip's section: plain, with no outline.
fn section_panel(ui: &Ui, r: Rect) {
    ui.painter().rect_filled(r, 3.0, Tokens::current().rack().panel);
}

/// A section's caption. Narrow strips always use the short names, as Pro Tools' Narrow Mix does, so
/// every narrow strip reads the same whatever the UI font: measuring alone left the full name in
/// place wherever a narrower font (egui's built-in face on a system with no fonts) happened to fit.
/// Other strips shorten a name only when it doesn't fit with 2 pt to spare on each side.
fn section_label(ui: &Ui, r: Rect, text: &str, narrow: bool) {
    caption(ui, r, crate::localization::text(text), crate::localization::text(short_label(text)), narrow);
}

/// [`section_label`] with the full and the short name already in the user's language.
fn caption(ui: &Ui, r: Rect, text: &str, short: &str, narrow: bool) {
    let p = ui.painter();
    let color = Tokens::current().rack().caption;
    let label = if narrow { short } else { text };
    let mut galley = p.layout_no_wrap(label.to_owned(), bold(10.0), color);
    if galley.size().x > r.width() - 4.0 {
        galley = p.layout_no_wrap(short.to_owned(), bold(10.0), color);
    }
    p.galley(Align2::CENTER_CENTER.anchor_size(pos2(r.center().x, r.min.y + 7.0), galley.size()).min, galley, color);
}

/// Draw one mixer channel strip: preamp, instrument, insert and send sections, EQ curve, routing, fader and
/// meters, with its interactions.
/// The height of the strip's footer: volume readout and name plate.
const STRIP_FOOT_H: f32 = 64.0;
/// How far over the end of that room the name starts.
const NAME_UP: f32 = 26.0;
/// The least height of a strip's fader: a window too short for it scrolls down.
const FADER_H: f32 = 242.0;
/// How far a strip's meter reaches past the fader's travel, up for its clip light and down.
const METER_OVER: f32 = 12.0;
const METER_UNDER: f32 = 18.0;
/// The width of a strip's meter with one bar, and of each bar of a stereo one.
const MONO_METER_W: f32 = 8.0;
const STEREO_BAR_W: f32 = 7.0;
/// How many lines of a track's comments the box at the foot of its strip shows.
const COMMENTS_ROWS: usize = 6;
/// The comments box's padding around its text.
const COMMENTS_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

/// The comments box's text font.
fn comments_font() -> egui::FontId {
    regular(10.0)
}

/// The height of one line in the comments box: its font's row height plus the theme's extra line spacing, as the
/// text editor lays it out.
fn comments_line_h(ui: &Ui) -> f32 {
    ui.fonts_mut(|f| f.row_height(&comments_font())) + ui.spacing().extra_text_line_spacing
}

/// The height of the comments box at the foot of a strip, under the name plate: `COMMENTS_ROWS` lines of its
/// font, laid out as the editor lays them out (each line rounded to whole pixels), and its padding, so it shows as
/// many whole lines at any text size and interface scale.
fn comments_box_h(ui: &Ui) -> f32 {
    let mut job = egui::text::LayoutJob::simple("\n".repeat(COMMENTS_ROWS - 1), comments_font(), Color32::PLACEHOLDER, f32::INFINITY);
    job.keep_trailing_whitespace = true;
    let line_h = comments_line_h(ui);
    for section in &mut job.sections {
        section.format.line_height = Some(line_h);
    }
    ui.fonts_mut(|f| f.layout_job(job)).size().y + COMMENTS_MARGIN.sum().y
}

/// One mixer strip's geometry and settings, shared by its sections.
struct StripCtx<'a> {
    track: &'a Track,
    id: TrackId,
    /// The folders the track sits in, outermost first, as `content` read them for the frames.
    chain: &'a [TrackId],
    /// The whole column; the controls are laid out in it less the room the lines of folders nested past the margin take.
    column: Rect,
    x0: f32,
    inner_w: f32,
    narrow: bool,
    selected: bool,
    views: Vec<String>,
    all: bool,
    /// How far in from the column's left and right edges frame lines run down this strip.
    frame_sides: (f32, f32),
    /// The comments box's height, from [`comments_box_h`].
    comments_box_h: f32,
    list: ListRows,
}

/// How many rows the scrolling insert list has in every strip, and how many of those a strip can't do without. Both
/// are 0 with the inserts in sections.
#[derive(Clone, Copy)]
struct ListRows {
    rows: usize,
    least: usize,
}

/// The rows a strip's insert list always has: as many as the insert sections the Mix shows would, up to ten.
fn least_list_rows(app: &SoundApp) -> usize {
    if app.ui.insert_slots != InsertLayout::List {
        return 0;
    }
    let shown = INSERT_SECTIONS.iter().filter(|s| app.ui.mix_views.iter().any(|v| v == s.id || v == "all")).count();
    shown.min(2) * SECTION_SLOTS
}

impl StripCtx<'_> {
    /// Whether the mixer shows the section named `view`.
    fn shows(&self, view: &str) -> bool {
        self.all || self.views.iter().any(|x| x == view)
    }

    /// How much the comments box adds to the strip's footer: the box and the gap above it, when the Mix shows it.
    fn comments_h(&self) -> f32 {
        if self.shows("comments") { self.comments_box_h + 4.0 } else { 0.0 }
    }

    /// The height of the strip's footer under the fader: volume readout, name plate and, when shown, comments.
    fn foot_h(&self) -> f32 {
        STRIP_FOOT_H + self.comments_h()
    }
}

/// Where a strip's track sits: the folders round it, outermost first, how far in the frame lines run from its left and
/// right edges, and, with Track Color shown, its colour bands' rows (see [`band_colours`]), worked out once a redraw
/// for every strip.
struct StripPlace<'a> {
    chain: &'a [TrackId],
    frame_sides: (f32, f32),
    bands: Option<([Color32; BAND_ROWS], usize)>,
    list: ListRows,
    /// The room for the pan controls, as tall on every strip, so what is under them stands level.
    pan_h: f32,
    /// The height of the fader, [`FADER_H`] or more.
    fader_h: f32,
}

struct StripLayout {
    column: Rect,
    /// With Track Color shown, the strip's colour bands' rows, for its [`strip_header`].
    bands: Option<([Color32; BAND_ROWS], usize)>,
    needed: f32,
    comments: Option<(egui::Id, Rect)>,
}

/// Returns the strip's `h` tall column and the height its controls need: the sections above the fader, the fader and
/// the footer. The track sits in the folders `chain`, and frame lines run `frame_sides` in from its
/// left and right edges. Its controls keep `deep_top` clear above and below them for the lines of folders nested past
/// the margin; every strip is as wide, however deep it is nested. With Track Color shown, the colour band at its
/// foot takes its height from the controls' area; the one at its top is drawn over the strips, see [`strip_header`].
fn strip(app: &mut SoundApp, ui: &mut Ui, id: TrackId, place: StripPlace, scroll_here: bool, deep_top: f32, h: f32) -> StripLayout {
    let StripPlace { chain, frame_sides, bands, list, pan_h, fader_h } = place;
    let t = Tokens::current();
    let session = app.engine.session_arc();
    let Some(track) = session.track(id) else {
        return StripLayout { column: Rect::NOTHING, bands: None, needed: 0.0, comments: None };
    };
    let narrow = app.ui.narrow_mix;
    let (column, _) = ui.allocate_exact_size(vec2(strip_width(narrow), h), Sense::hover());
    let color = app.ui.mix_views.iter().any(|v| v == "color");
    // With Track Color shown, the room for deep frames' top lines is in the strip's header.
    let mut r = Rect::from_min_max(column.min + vec2(0.0, if color { 0.0 } else { deep_top }), column.max - vec2(0.0, deep_top));
    if scroll_here {
        // egui stops `item_spacing` short of the edge (the scroll area's, not the strips' 1 pt),
        // which would leave a sliver of the previous strip showing.
        let margin = ui.ctx().global_style().spacing.item_spacing.x;
        ui.scroll_to_rect(column.translate(vec2(margin, 0.0)), Some(egui::Align::Min));
    }
    let foot_band = if color { COLOR_BAND_H - OLD_FOOT_BAND_H } else { 0.0 };
    if color {
        r.max.y -= foot_band;
    }
    let selected = app.engine.session().edit.selected_tracks.contains(&id);
    // The mid grey of a light strip is flat, as its comments box of the same grey is.
    let ground = t.rack().body;
    vgradient(ui.painter(), column, if t.dark_rack.is_some() { ground } else { shade(ground, BODY_SHADE) }, ground);
    // A light strip's own edge would glare on its mid grey.
    let edge = if t.dark_rack.is_some() { Tokens::DARK.edge_light } else { t.edge_light };
    ui.painter().vline(column.min.x + 0.5, column.y_range(), Stroke::new(1.0, edge));
    // With Track Color shown, every strip has a band of colour across its top and its foot, so a strip is found by
    // colour at a glance and the folders round it read across neighbouring strips. With it hidden, a folder's strip
    // keeps a thin bar: it carries its colour more strongly than its members', round its name and comments too.
    // Filled in once the height of the sections is known; the folder's colour goes over it.
    let rack_at = ui.painter().add(egui::Shape::Noop);
    if let (true, Some(colours)) = (color, &bands) {
        let band = Rect::from_min_max(pos2(column.min.x, column.max.y - COLOR_BAND_H), column.max);
        color_band(ui, band, colours, false);
        band_click(app, ui, id, band, false);
    } else if track.is_folder() {
        ui.painter().rect_filled(Rect::from_min_size(column.min, vec2(column.width(), FOLDER_BAR_H)), 0.0, rgb(track.color));
    }
    if track.is_folder() {
        // The folder's colour runs down both sides of its own strip, inside the lines of the frames round it.
        for x in [column.min.x + frame_sides.0 - FRAME_STROKE / 2.0, column.max.x - frame_sides.1 + FRAME_STROKE / 2.0] {
            side_bar(ui, x, column.y_range(), FRAME_STROKE, rgb(track.color));
        }
    }
    let mut y = r.min.y + STRIP_MARGIN;
    let inner_w = r.width() - 2.0 * STRIP_MARGIN;
    let x0 = r.min.x + STRIP_MARGIN;
    let views = app.ui.mix_views.clone();
    let all = views.iter().any(|x| x == "all");
    let cx = StripCtx { track, id, chain, column, x0, inner_w, narrow, selected, views, all, frame_sides, comments_box_h: comments_box_h(ui), list };
    // Preamp and instrument rows keep their height on every strip so sections line up;
    // their controls only appear on tracks with an input.
    y = preamp_section(app, ui, &cx, y);
    y = instrument_section(app, ui, &cx, y);
    y = slot_sections(app, ui, &cx, y);
    y = eq_section(ui, &cx, app.engine.session().sample_rate.hz() as f32, y);
    y = io_section(app, ui, &cx, y);
    if let Some(rack) = t.dark_rack {
        let sections = Rect::from_min_max(column.min, pos2(column.max.x, y - 2.0));
        ui.painter().set(rack_at, egui::Shape::rect_filled(sections, 0.0, rack.ground));
    }
    y = group_selector(app, ui, &cx, y);
    pan_section(app, ui, &cx, y);
    y += pan_h;
    y = toggle_rows(app, ui, &cx, y);
    let needed = y - r.min.y + FADER_H + cx.foot_h() - (list.rows - list.least) as f32 * SLOT_PITCH;
    fader_and_meter(app, ui, &cx, y, fader_h);
    let foot = y + fader_h + STRIP_FOOT_H;
    // From its name down to its colour band, a folder's strip is its colour, and another's has the ground of its sections.
    if let Some(fill) = if track.is_folder() { Some(rgb(track.color)) } else { t.dark_rack.map(|rack| rack.ground) } {
        let to = column.max.y - if color { COLOR_BAND_H } else { 0.0 };
        let block = Rect::from_min_max(pos2(column.min.x, foot - NAME_UP - 2.0), pos2(column.max.x, to));
        ui.painter().rect_filled(block, 0.0, fill);
    }
    name_and_readout(app, ui, &cx, foot);
    // Drawn last so keyboard focus reaches it after the fader and the volume readout, as it sits under them.
    let comments = comments_section(app, ui, &cx, foot);
    StripLayout { column, bands, needed, comments }
}

/// Input gain stage ahead of the inserts (the track's trim). Only audio tracks have an input to trim:
/// instrument and MIDI tracks take MIDI in. Other strips keep the row's height, empty, so sections line up.
fn preamp_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, id, narrow, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    if cx.shows("mic_preamps") {
        let sec = Rect::from_min_size(pos2(x0, y), vec2(inner_w, 34.0));
        section_panel(ui, sec);
        if track.kind == TrackKind::Audio {
            section_label(ui, sec, "PREAMP", narrow);
            // The row of the strip's other sections, drawn as the volume readout: the value in the
            // readout colour on its dark box. It still drags, and a click types a value.
            let kr = Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 16.0), vec2(inner_w - 4.0, 15.0));
            inset(ui.painter(), kr, t.counter_bg);
            let mut db = track.mixer.trim_db;
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(kr));
            readout_style(c.style_mut(), t.counter_text);
            let resp = c
                .add_sized(kr.size(), egui::DragValue::new(&mut db).range(-24.0..=24.0).speed(0.1).suffix(" dB").max_decimals(1))
                // Starts with the row's visible label, in the interface language.
                .accessible_name(format!(
                    "{}, {}, {} (dB)",
                    crate::localization::text("PREAMP"),
                    crate::localization::text("Input Trim"),
                    track.name
                ));
            let step = format!("trim:{}", id.0);
            if resp.changed() {
                let _ = app.engine.execute_merged("mix.trim", &json!({"tracks": [id.0], "db": db}), &step);
            }
            crate::widgets::end_value_edit(&mut app.engine, &resp, &step);
        } else if track.mixer.trim_db != 0.0 && !matches!(track.kind, TrackKind::Master | TrackKind::Vca) {
            // No input to trim, but a trim saved on this track (by an older session) still sets its
            // level: show it, and let it go back to 0 dB, rather than change the mix unseen. The
            // mixer reads no trim on a Master or VCA strip, so those show none.
            section_label(ui, sec, "PREAMP", narrow);
            let kr = Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 16.0), vec2(inner_w - 4.0, 15.0));
            inset(ui.painter(), kr, t.counter_bg);
            // The signed amount is the visible label, so it shows whole in a narrow strip; the
            // name starts with it and adds the action, and the hover help says both.
            let db = format!("{:+.1}", track.mixer.trim_db);
            let shown = format!("{db} dB");
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(kr));
            readout_style(c.style_mut(), t.counter_text);
            // Keep the same counter font and ink as the editable preamp above. A standard
            // button can elide the dB suffix on a narrow strip with wider system fonts.
            let resp = c
                .add_sized(kr.size(), egui::Button::new(shown.as_str()).truncate())
                .accessible_name(format!("{shown}, {}, {}", crate::localization::text("reset PREAMP trim"), track.name))
                .on_hover_text(crate::localized_format!(
                    "This track has no input to trim, but its saved trim of {db} dB still sets its level. Click to set it to 0 dB.",
                    db = db.as_str()
                ));
            if resp.clicked() {
                let _ = app.run("mix.trim", json!({"tracks": [id.0], "db": 0.0}));
            }
        }
        y = sec.max.y + 4.0;
    }
    y
}

/// A value widget drawn on a readout box: no fill of its own in any state, so the box shows through,
/// the value in `text` in the readout's font. Hover and focus keep egui's outline, so the keyboard
/// focus stays visible.
fn readout_style(style: &mut egui::Style, text: Color32) {
    style.override_font_id = Some(regular(9.0));
    style.visuals.override_text_color = Some(text);
    let w = &mut style.visuals.widgets;
    for state in [&mut w.inactive, &mut w.hovered, &mut w.active] {
        state.bg_fill = Color32::TRANSPARENT;
        state.weak_bg_fill = Color32::TRANSPARENT;
    }
    w.inactive.bg_stroke = Stroke::NONE;
    style.visuals.extreme_bg_color = Color32::TRANSPARENT;
}

/// The instrument slot. Instrument and MIDI tracks, and any track already holding an instrument
/// plugin, show it; other strips keep the row's height, an empty panel, so sections line up.
fn instrument_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, narrow, x0, inner_w, .. } = *cx;
    if cx.shows("instruments") {
        let sec = Rect::from_min_size(pos2(x0, y), vec2(inner_w, 34.0));
        section_panel(ui, sec);
        if instrument_row(app, ui, track, Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 16.0), vec2(inner_w - 4.0, 15.0))) {
            section_label(ui, sec, "INSTRUMENT", narrow);
        }
        y = sec.max.y + 4.0;
    }
    y
}

/// A track's instrument in `r`, here and in the Edit window's Instruments column. False, with nothing drawn, on a
/// track that has none and can't pick one.
pub(crate) fn instrument_row(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) -> bool {
    let slot = instrument_insert(track);
    // Instrument and MIDI tracks pick the track's own instrument here; a MIDI track whose
    // only instrument sits in an insert slot (and any other strip with one) shows that insert.
    let own = track.kind == TrackKind::Instrument || (track.kind == TrackKind::Midi && (track.instrument.is_some() || slot.is_none()));
    match slot {
        _ if own => instrument_slot(app, ui, track, r),
        // The insert also shows in its Inserts row: this copy gets its own id scope so the two
        // don't share egui's interaction and focus state.
        Some(k) => {
            // `new_child` doesn't advance the parent's cursor, unlike `push_id`.
            let mut child = ui.new_child(egui::UiBuilder::new().id_salt("instrument-row").max_rect(r));
            insert_slot(app, &mut child, track, k, r);
        }
        None => return false,
    }
    true
}

/// The first insert of `track` that holds an instrument plugin.
fn instrument_insert(track: &Track) -> Option<usize> {
    track.mixer.inserts.iter().position(|i| i.as_ref().is_some_and(|i| plugin_info(&i.plugin).is_some_and(|p| p.is_instrument)))
}

/// The insert that [`instrument_row`] shows as the instrument of a MIDI track with none of its own, a session
/// saved with its instrument in an insert. The Track menu's Instrument entry only names that instrument, and the
/// native menu bar refuses a pick made before the track got into this state.
pub(crate) fn midi_instrument_insert(track: &Track) -> Option<usize> {
    if track.kind == TrackKind::Midi && track.instrument.is_none() { instrument_insert(track) } else { None }
}

/// The name of the instrument that [`midi_instrument_insert`] finds in `track`, as the plugin list names it.
pub(crate) fn midi_instrument_insert_name(track: &Track) -> Option<String> {
    let held = track.mixer.inserts[midi_instrument_insert(track)?].as_ref()?;
    Some(plugin_info(&held.plugin).map_or(held.plugin.as_str(), |p| p.name).to_string())
}

/// How far apart the slots of a strip are.
const SLOT_PITCH: f32 = 17.0;

/// The strip's inserts as one scrolling list; its caption names the slots in view.
fn insert_list_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, y: f32) -> f32 {
    let rows = cx.list.rows;
    let sec = Rect::from_min_size(pos2(cx.x0, y), vec2(cx.inner_w, 16.0 + rows as f32 * SLOT_PITCH));
    let top = sec.min.y + 15.0;
    // Room for the position bar at the right.
    let cell = |_: isize, row: isize| Rect::from_min_size(pos2(sec.min.x + 2.0, top + row as f32 * SLOT_PITCH), vec2(cx.inner_w - 7.0, 15.0));
    // A used slot is drawn a point larger than its cell.
    let area = Rect::from_min_size(pos2(sec.min.x, top - 1.0), vec2(sec.width(), rows as f32 * SLOT_PITCH));
    let bar = Rect::from_min_max(pos2(sec.max.x - 3.0, area.min.y), pos2(sec.max.x - 1.0, area.max.y));
    let drawn = insert_list(app, ui, cx.track, &ListPlace { area, cols: 1, per: rows, cell: &cell, bar });
    if drawn.scrolls && ui.rect_contains_pointer(area) {
        // The list took it: the Mix doesn't scroll as well.
        ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
    }
    let (from, to) = (slots::slot_letter(drawn.first), slots::slot_letter(drawn.first + rows - 1));
    let (title, short) = (crate::localized_format!("INSERTS {}-{}", from, to), crate::localized_format!("I {}-{}", from, to));
    caption(ui, sec, &title, &short, cx.narrow);
    sec.max.y + 4.0
}

/// The insert and send sections.
fn slot_sections(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, narrow, x0, inner_w, .. } = *cx;
    if cx.list.rows > 0 {
        y = insert_list_section(app, ui, cx, y);
    }
    let inserts = INSERT_SECTIONS.iter().filter(|_| cx.list.rows == 0).map(|s| (s.id, s.title, s.first, false));
    for (key, title, off, is_send) in inserts.chain([("sends_ae", "SENDS A-E", 0, true), ("sends_fj", "SENDS F-J", 5, true)]) {
        if !cx.shows(key) {
            continue;
        }
        let sec = Rect::from_min_size(pos2(x0, y), vec2(inner_w, 16.0 + 5.0 * 17.0));
        y = sec.max.y + 4.0;
        // The room left empty keeps the sections of all strips level.
        if is_send && !soundcraft_mix::has_pan_and_sends(track.kind) {
            continue;
        }
        section_label(ui, sec, title, narrow);
        for k in 0..5 {
            let sr = Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 15.0 + k as f32 * 17.0), vec2(inner_w - 4.0, 15.0));
            if is_send {
                send_slot(app, ui, track, off + k, sr);
            } else {
                insert_slot(app, ui, track, off + k, sr);
            }
        }
    }
    y
}

/// The height of the EQ section's plot.
const EQ_PLOT_H: f32 = 68.0;

/// The EQ curve.
fn eq_section(ui: &mut Ui, cx: &StripCtx<'_>, sample_rate: f32, mut y: f32) -> f32 {
    let StripCtx { track, narrow, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    if cx.shows("eq_curve") {
        let panel = Rect::from_min_size(pos2(x0, y), vec2(inner_w, 16.0 + EQ_PLOT_H + 2.0));
        section_panel(ui, panel);
        section_label(ui, panel, "EQ", narrow);
        let sec = Rect::from_min_size(pos2(x0 + 2.0, panel.min.y + 16.0), vec2(inner_w - 4.0, EQ_PLOT_H));
        let p = ui.painter().with_clip_rect(sec.intersect(ui.clip_rect()));
        p.rect_filled(sec, 0.0, t.counter_bg);
        for k in 1..6 {
            p.hline(sec.x_range(), sec.min.y + sec.height() * k as f32 / 6.0, Stroke::new(1.0, t.counter_rule.gamma_multiply(0.6)));
        }
        for k in 1..3 {
            p.vline(sec.min.x + sec.width() * k as f32 / 3.0, sec.y_range(), Stroke::new(1.0, t.counter_rule.gamma_multiply(0.6)));
        }
        p.hline(sec.x_range(), sec.center().y, Stroke::new(1.0, t.text_dim.gamma_multiply(0.6)));
        let n = 40;
        // With no active EQ the box stays empty: a flat line would suggest an EQ that isn't there.
        // Such a strip computes nothing.
        if let Some(resp) =
            track.mixer.inserts.iter().flatten().any(drawn_eq).then(|| eq_freqs(n, sample_rate)).and_then(|f| eq_curve(track, &f, sample_rate))
        {
            let pts: Vec<egui::Pos2> = resp
                .iter()
                .enumerate()
                .map(|(i, db)| {
                    pos2(sec.min.x + sec.width() * i as f32 / (n - 1) as f32, sec.center().y - db.clamp(-18.0, 18.0) / 18.0 * sec.height() * 0.45)
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(1.5, t.counter_text)));
            // A light beside the caption while an EQ is at work.
            let light = crate::theme::legible(t.counter_text, &[t.rack().panel], 3.0);
            ui.painter().rect_filled(Rect::from_center_size(pos2(panel.min.x + 7.0, panel.min.y + 7.0), vec2(3.0, 3.0)), 0.0, light);
        }
        y = panel.max.y + 4.0;
    }
    y
}

/// Whether the EQ curve draws this insert: an active, unbypassed 7-band or 1-band EQ.
fn drawn_eq(i: &soundcraft_model::Insert) -> bool {
    i.active && !i.bypass && matches!(i.plugin.as_str(), "eq_7band" | "eq_1band")
}

/// `n` frequencies, evenly spaced on a log scale from 20 Hz up to 20 kHz or, at a lower sample rate,
/// to just under Nyquist (99% of it), where the response still means something.
fn eq_freqs(n: usize, sample_rate: f32) -> Vec<f32> {
    let top = (sample_rate * 0.5 * 0.99).min(20_000.0);
    (0..n).map(|i| 20.0 * (top / 20.0).powf(i as f32 / (n.max(2) - 1) as f32)).collect()
}

/// The track's combined EQ response in dB at `freqs`: the responses of its active, unbypassed EQ
/// inserts summed in insert order, as the signal passes through them. `None` without any.
fn eq_curve(track: &Track, freqs: &[f32], sample_rate: f32) -> Option<Vec<f32>> {
    let mut sum: Option<Vec<f32>> = None;
    for ins in track.mixer.inserts.iter().flatten().filter(|i| drawn_eq(i)) {
        let params: Vec<(&str, f32)> = ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let resp = match ins.plugin.as_str() {
            "eq_7band" => soundcraft_dsp::eq7_response(&params, freqs, sample_rate),
            "eq_1band" => soundcraft_dsp::eq1_response(&params, freqs, sample_rate),
            _ => continue,
        };
        match &mut sum {
            Some(total) => total.iter_mut().zip(resp).for_each(|(a, b)| *a += b),
            None => sum = Some(resp),
        }
    }
    sum
}

/// Draw the comments field under the name plate, whose row ends at `foot`, and return its fixed box for focus reveal.
fn comments_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, foot: f32) -> Option<(egui::Id, Rect)> {
    let StripCtx { track, id, column, frame_sides, .. } = *cx;
    let t = Tokens::current();
    if cx.shows("comments") {
        // The name plate ends 8 pt above `foot`: the box starts 4 pt under the plate. It is as tall in every window: a
        // tall one leaves its spare room under the box.
        let top = foot - 4.0;
        let bottom = top + cx.comments_box_h;
        // Centred between what is painted down the strip's sides: its light edge on the left and border on the
        // right, or the frame lines inside them, with as much room each side.
        let left = column.min.x + frame_sides.0.max(STRIP_EDGE_LEFT) + COMMENTS_SIDE;
        let right = column.max.x - frame_sides.1.max(STRIP_EDGE_RIGHT) - COMMENTS_SIDE;
        let sec = Rect::from_min_max(pos2(left, top), pos2(right, bottom));
        let inner_w = sec.width();
        let mut c = track.comments.clone();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(sec));
        // A multiline editor grows with its text: it scrolls inside the box instead of drawing over the colour band.
        child.set_clip_rect(sec.intersect(ui.clip_rect()));
        // A folder's comments box is a shade darker than its colour round it, its text and caret in whichever of black
        // or white reads. So are those of a box on the dark ground of a light strip, which has a grey of its own.
        let own_fill = if track.is_folder() { Some(shade(rgb(track.color), COMMENTS_SHADE)) } else { t.dark_rack.map(|rack| rack.comments) };
        if let Some(fill) = own_fill {
            let ink = ink_on(fill);
            let v = child.visuals_mut();
            v.extreme_bg_color = fill;
            v.text_edit_bg_color = Some(fill);
            v.override_text_color = Some(ink);
            // The caret too, or it can vanish against the fill.
            v.text_cursor.stroke.color = ink;
        }
        let w = &mut child.visuals_mut().widgets;
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open, &mut w.noninteractive] {
            state.corner_radius = CornerRadius::ZERO;
            // No outline at rest. A clear one, as the theme gives a field without any its own; the focused box keeps its ring.
            state.bg_stroke = Stroke::new(1.0, Color32::TRANSPARENT);
        }
        let edit_id = ui.scope_id().with(("mix-comments-edit", id.0));
        // Out of the editor, a comment longer than the box ends in an ellipsis on its last line; while it is
        // being edited the whole text is laid out and scrolls inside the box.
        let editing = ui.memory(|m| m.has_focus(edit_id));
        let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, wrap_width: f32| comments_layout(ui, text.as_str(), wrap_width, !editing);
        let field = egui::ScrollArea::vertical()
            .id_salt(("mix-comments", id.0))
            .max_height(sec.height())
            // The scroll area's default least height (64 pt) is taller than the box, and would hide its last line.
            .min_scrolled_height(sec.height())
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                // Read the stored selection before the editor sees the shortened text: it clamps a caret left in
                // the hidden lines to the last one that shows.
                let before = egui::text_edit::TextEditState::load(ui.ctx(), edit_id).and_then(|s| s.cursor.char_range());
                let mut out = egui::TextEdit::multiline(&mut c)
                    .id(edit_id)
                    .char_limit(soundcraft_model::MAX_COMMENT_CHARS)
                    .desired_width(inner_w)
                    // `min_size` alone sets the height: six rows asked for here come out a fraction of a point taller
                    // than the box, and the scroll bar would show over a comment that fits.
                    .desired_rows(1)
                    .min_size(vec2(inner_w, sec.height()))
                    .margin(COMMENTS_MARGIN)
                    .font(comments_font())
                    .layouter(&mut layouter)
                    .show(ui);
                // The click that starts editing was placed on the shortened text, where a point past the ellipsis
                // maps into the hidden lines: place the clicked end on the whole text, which shows from now on. A
                // Shift-click keeps the end it selects from, where it was on the whole text. A plain click leaves the
                // editor a bare caret, so a range here is the word or line a double- or triple-click selected. The
                // editor found it from a point on the shortened text, so it is kept only when it holds the point
                // clicked on the whole text; past the ellipsis it would be a hidden word, so the caret goes to that point.
                if let Some(at) = out.response.interact_pointer_pos().filter(|_| !editing && out.response.has_focus()) {
                    let shift = ui.input(|i| i.modifiers.shift);
                    let full = comments_layout(ui, &c, out.galley.job.wrap.max_width, false);
                    let clicked = full.cursor_from_pos(at - out.galley_pos);
                    let holds_click = |r: egui::text::CCursorRange| {
                        let [lo, hi] = r.sorted_cursors();
                        !r.is_empty() && (lo.index..=hi.index).contains(&clicked.index)
                    };
                    let range = match (before.or(out.state.cursor.char_range()), out.state.cursor.char_range()) {
                        (Some(r), _) if shift => Some(egui::text::CCursorRange::two(r.secondary, clicked)),
                        (_, Some(selected)) if holds_click(selected) => None,
                        _ => Some(egui::text::CCursorRange::one(clicked)),
                    };
                    if let Some(range) = range {
                        out.state.cursor.set_char_range(Some(range));
                        out.state.store(ui.ctx(), edit_id);
                    }
                }
                crate::widgets::named_text_field(out.response.response, &crate::localized_format!("Comments for {}", track.name))
            })
            .inner;
        if let Some(fill) = own_fill.filter(|_| field.has_focus()) {
            // The theme's ring is made for the grey of a strip, and can be lost on a colour of the box's own.
            let ring = Stroke::new(FOCUS_RING_W, ink_on(if track.is_folder() { rgb(track.color) } else { fill }));
            ui.painter().rect_stroke(sec, CornerRadius::ZERO, ring, StrokeKind::Inside);
        }
        if field.changed() {
            app.store_track_comments(id, &c);
        }
        return Some((field.id, sec));
    }
    None
}

/// A comment laid out as the comments box shows it: in rows of the box's line height, `capped` to the box's six,
/// the last ending in an ellipsis when there is more.
fn comments_layout(ui: &Ui, text: &str, wrap_width: f32, capped: bool) -> std::sync::Arc<egui::Galley> {
    let color = ui.visuals().override_text_color.unwrap_or_else(|| ui.visuals().widgets.inactive.text_color());
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), comments_font(), color, wrap_width);
    job.keep_trailing_whitespace = true;
    let line_h = comments_line_h(ui);
    for section in &mut job.sections {
        section.format.line_height = Some(line_h);
    }
    if capped {
        job.wrap.max_rows = COMMENTS_ROWS;
        job.wrap.overflow_character = Some('…');
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Whether a track shows an input selector. A master fader has no input of its own:
/// it only shows the output of the path it controls.
pub(crate) fn has_input_selector(kind: TrackKind) -> bool {
    kind != TrackKind::Master
}

/// Input (except on master faders), output and automation mode selectors. The MIDI output of a MIDI or instrument
/// track is shown and chosen in its output selector, so no strip needs another row for it.
fn io_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, id, narrow, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    if cx.shows("io") {
        let has_input = has_input_selector(track.kind);
        let sec = Rect::from_min_size(pos2(x0, y), vec2(inner_w, 16.0 + 2.0 * 18.0));
        section_panel(ui, sec);
        section_label(ui, sec, "I / O", narrow);
        let in_r = Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 15.0), vec2(inner_w - 4.0, 16.0));
        let out_r = if has_input { Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 33.0), vec2(inner_w - 4.0, 16.0)) } else { in_r };
        if has_input {
            let mut c = ui.new_child(egui::UiBuilder::new().id_salt(("mix-input", id.0)).max_rect(in_r));
            let input = input_name(app, track);
            let tooltip = selector_tooltip(app, &c, in_r, track, true, crate::localization::text("Input"));
            let resp = selector_box_named(
                &mut c,
                in_r.width(),
                in_r.height(),
                &input,
                t.text,
                SelectorLabels { name: &crate::localized_format!("Input for {}", track.name), value: &input, tooltip: &tooltip },
            );
            route_popup(app, &resp, id, true);
            path_context_menu(app, &resp, id, true);
        }
        let mut c = ui.new_child(egui::UiBuilder::new().id_salt(("mix-output", id.0)).max_rect(out_r));
        let output = strip_output(app, track, c.rect_contains_pointer(out_r));
        let color = if output.missing { c.visuals().warn_fg_color } else { t.text };
        let resp = selector_box_named(
            &mut c,
            out_r.width(),
            out_r.height(),
            &output.text,
            color,
            SelectorLabels { name: &crate::localized_format!("Output for {}", track.name), value: &output.text, tooltip: &output.tooltip },
        );
        route_popup(app, &resp, id, false);
        path_context_menu(app, &resp, id, false);
        // Automation mode, in a panel of its own.
        let sec = Rect::from_min_size(pos2(x0, sec.max.y + 4.0), vec2(inner_w, 16.0 + 18.0));
        section_panel(ui, sec);
        section_label(ui, sec, "AUTO", narrow);
        let am_r = Rect::from_min_size(pos2(x0 + 2.0, sec.min.y + 15.0), vec2(inner_w - 4.0, 16.0));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(am_r));
        let mode = track.mixer.automation_mode;
        let colors = if mode == soundcraft_model::AutomationMode::Read {
            [t.auto_read; 2]
        } else if mode == soundcraft_model::AutomationMode::Off {
            [t.text_dim; 2]
        } else {
            [t.auto_write, t.auto_write_hover]
        };
        let full_label = crate::localized_format!("auto {}", crate::localization::text(mode.label()));
        let label = if mode == soundcraft_model::AutomationMode::TouchLatch {
            if narrow { "t/l" } else { crate::localization::text(mode.label()) }
        } else if narrow {
            crate::localization::text(mode.label())
        } else {
            &full_label
        };
        let resp = selector_box_hovering(
            &mut c,
            am_r.width(),
            am_r.height(),
            label,
            colors,
            SelectorLabels { name: &crate::localized_format!("Automation mode for {}", track.name), value: &full_label, tooltip: &full_label },
        );
        egui::Popup::menu(&resp).show(|ui| {
            for m in soundcraft_model::AutomationMode::ALL {
                if ui.choice(m == mode, crate::localization::text(m.label())).clicked() {
                    let _ = app.run("mix.automation_mode", json!({"track": id.0, "mode": m.label()}));
                }
            }
        });
        y = sec.max.y + 4.0;
    }
    y
}

/// The group selector.
fn group_selector(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, id, narrow, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    // Group selector.
    let no_group = if narrow { "nogrp" } else { "no group" };
    let gname = app
        .engine
        .session()
        .groups
        .iter()
        .find(|g| g.members.contains(&id))
        .map_or(crate::localization::text(no_group).to_string(), |g| g.name.clone());
    let gr = Rect::from_min_size(pos2(x0 + 2.0, y), vec2(inner_w - 4.0, 16.0));
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(gr));
    let _ = selector_box_named(
        &mut c,
        gr.width(),
        gr.height(),
        &gname,
        t.text_dim,
        SelectorLabels { name: &crate::localized_format!("Group for {}", track.name), value: &gname, tooltip: crate::localization::text("Group") },
    );
    y += 22.0;
    y
}

/// The size of a strip's pan knobs.
const PAN_KNOB: f32 = 25.0;

/// The width of a mono strip's pan value and its label.
const PAN_BOX: f32 = 58.0;

/// The start of the undo key of a surround panner.
const PANNER_KEY: &str = "span:";

/// The height of a strip's pan knobs with their values and the gap under them.
const PAN_KNOBS_H: f32 = PAN_KNOB + 23.0;

/// The width of a surround panner in a strip with `inner_w` for its controls, and the height of the rows under it.
fn panner_size(inner_w: f32, out_fmt: ChannelFormat) -> (f32, f32) {
    ((inner_w - 4.0).min(88.0), if out_fmt.has_height() { 22.0 } else { 11.0 })
}

/// The height of `track`'s surround panner and the gap under it, if its strip has one.
fn panner_height(app: &SoundApp, track: &Track) -> Option<f32> {
    let (size, rows) = panner_size(strip_width(app.ui.narrow_mix) - 2.0 * STRIP_MARGIN, output_format(app, track));
    surround_panned(app, track).then_some(size + rows + 6.0)
}

/// Pan: a surround panner when the output is multichannel, else the stereo knobs.
fn pan_section(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, y: f32) {
    let StripCtx { track, id, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    // Pan: a surround panner when the output is multichannel, else the stereo knobs.
    let out_fmt = output_format(app, track);
    if surround_panned(app, track) {
        let (size, rows) = panner_size(inner_w, out_fmt);
        let sp = track.mixer.surround.unwrap_or_else(|| {
            SurroundPan::from_stereo(if track.mixer.pan.len() == 1 { track.mixer.pan.first().copied().unwrap_or(0.0) } else { 0.0 })
        });
        let pr = Rect::from_min_size(pos2(x0 + (inner_w - size) * 0.5, y), vec2(size, size + rows));
        let mut c = ui.new_child(egui::UiBuilder::new().max_rect(pr).layout(egui::Layout::top_down(egui::Align::Min)));
        c.spacing_mut().item_spacing.y = 1.0;
        let speakers = panner_speakers(out_fmt);
        let z = out_fmt.has_height().then_some(sp.z);
        let merge = format!("{PANNER_KEY}{}", id.0);
        let (edit, gesture) = surround_panner(&mut c, size, &speakers, (sp.x, sp.y), sp.divergence, z, &track.name);
        // The arrow keys pressed while a control keeps the focus are one undo step, and so are each drag and each click.
        if gesture.boundary && app.engine.merge_key() == Some(merge.as_str()) {
            app.engine.end_merge();
        }
        if edit != PannerEdit::default() {
            let mut params = json!({"track": id.0});
            let (x, y) = edit.position.unzip();
            for (key, value) in [("x", x), ("y", y), ("divergence", edit.divergence), ("z", edit.height)] {
                if let Some(value) = value {
                    params[key] = json!(value);
                }
            }
            let _ = app.engine.execute_merged("mix.surround_pan", &params, &merge);
        }
        if gesture.clicked && app.engine.merge_key() == Some(merge.as_str()) {
            app.engine.end_merge();
        }
    } else if !track.mixer.pan.is_empty() && track.kind != TrackKind::Vca {
        // A master fader has nothing to pan.
        let n = if soundcraft_mix::has_pan_and_sends(track.kind) { track.mixer.pan.len().min(2) } else { 0 };
        let ks = (inner_w / 2.0 - 6.0).min(PAN_KNOB);
        let readout_y = y + PAN_KNOB + 10.0;
        // A stereo track's two values share one box, parted by a line.
        if n == 2 {
            let pr = Rect::from_center_size(pos2(x0 + inner_w * 0.5, readout_y), vec2(inner_w - 4.0, 14.0));
            inset(ui.painter(), pr, t.counter_bg);
            ui.painter().vline(pr.center().x, pr.y_range().shrink(3.0), Stroke::new(1.0, t.counter_text.gamma_multiply(0.4)));
        }
        for i in 0..n {
            let cx = if n == 2 { x0 + inner_w * (0.25 + 0.5 * i as f32) } else { x0 + inner_w * 0.5 };
            let kr = Rect::from_center_size(pos2(cx, y + PAN_KNOB / 2.0), vec2(ks, ks));
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(kr));
            let mut v = track.mixer.pan.get(i).copied().unwrap_or(0.0);
            let before = v;
            let tip = crate::localized_format!("{} pan {} (drag; double-click centres)", track.name, i + 1);
            let resp = pan_knob_in(&mut c, ks, &mut v, &tip, t.rack().fader);
            if resp.dragged() {
                app.gesture = Some(crate::Gesture::Pan { track: id, index: i });
            }
            if (v - before).abs() > f32::EPSILON {
                let _ = app.engine.execute_merged("mix.pan", &json!({"track": id.0, "pan": v, "index": i}), &format!("pan:{}:{i}", id.0));
            }
            app.midi_learn_menu(&resp, Target { track: id, parameter: Parameter::Pan(i) });
            // Two readouts side by side stay inside the controls' width, clear of the margin folder frames run in.
            let mut pr = Rect::from_center_size(pos2(cx, readout_y), vec2((ks + 14.0).min(inner_w / n as f32 - 3.0), 13.0));
            // A mono track's one value has its box to itself, with what it is at the left.
            if n == 1 {
                pr = Rect::from_center_size(pr.center(), vec2((inner_w - 4.0).min(PAN_BOX), 14.0));
                inset(ui.painter(), pr, t.counter_bg);
                let word = ui.painter().layout_no_wrap(crate::localization::text("pan").to_owned(), regular(9.0), t.counter_text);
                // Left out where its word is so long that the widest value would be cut.
                let widest = crate::widgets::pan_text_width(ui.painter(), &pan_text(-1.0), regular(9.0));
                let value_x = pr.min.x + 5.0 + word.size().x + 1.0;
                if value_x + widest <= pr.max.x {
                    ui.painter().galley(pos2(pr.min.x + 5.0, pr.center().y - word.size().y / 2.0), word, t.counter_text);
                    pr.min.x = value_x;
                }
            }
            let (_, entered) = editable_readout(
                ui,
                pr,
                ui.scope_id().with(("pan-value", id.0, i)),
                Readout {
                    name: &crate::localized_format!("{} pan {}", track.name, i + 1),
                    display: &pan_text(v),
                    edit_initial: &format!("{:.0}", v * 100.0),
                    parse: parse_pan,
                    reset: 0.0,
                    centred_pan: n == 1,
                },
            );
            if let Some(v) = entered {
                let _ = app.engine.execute_merged("mix.pan", &json!({"track": id.0, "pan": v, "index": i}), &format!("pan:{}:{i}", id.0));
            }
        }
    }
}

/// The width of a strip's Input, Record, Solo and Mute buttons, and the gap between two.
const TOGGLE_W: f32 = 26.0;
const TOGGLE_GAP: f32 = 6.0;

/// Rec / Input / Solo / Mute.
fn toggle_rows(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, mut y: f32) -> f32 {
    let StripCtx { track, id, x0, inner_w, .. } = *cx;
    let t = Tokens::current();
    // Rec / Input / Solo / Mute.
    // The pairs sit in the middle of the strip, with room round each.
    let bw = ((inner_w - TOGGLE_GAP) / 2.0).min(TOGGLE_W);
    let (left, width) = (x0 + (inner_w - 2.0 * bw - TOGGLE_GAP) / 2.0, 2.0 * bw + TOGGLE_GAP);
    let mut row = ui.new_child(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(left, y), vec2(width, 20.0))).layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    if track.inactive {
        row.disable();
    }
    row.spacing_mut().item_spacing.x = TOGGLE_GAP;
    if track.kind.has_playlist() {
        let input_label = crate::localized_format!("Input monitoring for {}", track.name);
        let input = text_toggle(&mut row, vec2(bw, 17.0), "I", track.mixer.input_monitor, t.input, &input_label);
        let video = track.kind == TrackKind::Video;
        if input.on_hover_text(crate::solo_mute::record_input_hint(video)).clicked() {
            let mods = row.input(|i| i.modifiers);
            crate::solo_mute::record_input_click(app, id, mods, "mix.input_monitor", track.mixer.input_monitor);
        }
        let record_label = crate::localized_format!("Record enable for {}", track.name);
        let safe = soundcraft_engine::record_safe::is_on(app.engine.session(), id);
        let size = vec2(bw, 17.0);
        let record =
            if safe { record_safe_button(&mut row, size, &record_label) } else { rec_toggle(&mut row, size, track.mixer.record_arm, &record_label) };
        if record.on_hover_text(crate::solo_mute::record_hint(video, safe)).clicked() {
            let mods = row.input(|i| i.modifiers);
            crate::solo_mute::record_input_click(app, id, mods, "mix.record_arm", track.mixer.record_arm);
        }
    }
    y += 24.0;
    let mut row = ui.new_child(
        egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(left, y), vec2(width, 20.0))).layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    if track.inactive {
        row.disable();
    }
    row.spacing_mut().item_spacing.x = TOGGLE_GAP;
    if track.kind != TrackKind::Master {
        let solo_label = crate::localized_format!("Solo for {}", track.name);
        let solo = text_toggle(&mut row, vec2(bw, 17.0), "S", track.mixer.solo, t.solo, &solo_label);
        if crate::solo_mute::shows_solo_safe(app.engine.session(), track) {
            crate::solo_mute::mark_solo_safe(&row, &solo, track.mixer.solo);
        }
        crate::solo_mute::solo_press(app, &solo);
        app.midi_learn_menu(&solo, Target { track: id, parameter: Parameter::Solo });
        if solo.clicked() {
            crate::solo_mute::solo_click(app, id, row.input(|i| i.modifiers));
        }
        let mute_label = crate::localized_format!("Mute for {}", track.name);
        let mute = text_toggle(&mut row, vec2(bw, 17.0), "M", track.mixer.mute, t.mute, &mute_label);
        app.midi_learn_menu(&mute, Target { track: id, parameter: Parameter::Mute });
        if mute.clicked() {
            crate::solo_mute::mute_click(app, id, row.input(|i| i.modifiers));
        }
    }
    y += 26.0;
    y
}

/// The least width of the area that clears a strip's clip light.
const CLIP_LIGHT_W: f32 = 24.0;

/// The fader, `h` tall, and its meter.
fn fader_and_meter(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, y: f32, h: f32) {
    let StripCtx { track, id, narrow, x0, inner_w, .. } = *cx;
    let colours = Tokens::current().rack().fader;
    // Fader + meter.
    let wide_meter = (if track.kind == TrackKind::Master { app.engine.session().main_format() } else { track.format }).channels() > 2;
    let fr = Rect::from_min_size(pos2(x0, y), vec2(inner_w * if wide_meter { 0.45 } else { 0.57 }, h));
    let display_db = mixer_display_volume_db(app, track, id);
    // A record-enabled audio track's fader is on its record level, drawn red with an "R".
    let record = app.engine.on_record_level(track);
    let (response, moved) = fader_in(ui, fr, display_db, ui.scope_id().with(("fader", id.0)), &format!("{} level", track.name), colours, record);
    app.midi_learn_menu(&response, Target { track: id, parameter: Parameter::Volume });
    if let Some(db) = moved {
        move_track_fader(app, id, display_db, db);
    }
    let md = app.meters.get(&id).copied().unwrap_or_default();
    let slot = fader_slot(fr);
    let strip_fmt = if track.kind == TrackKind::Master { app.engine.session().main_format() } else { track.format };
    let all_chans = strip_fmt.channels().min(crate::METER_BARS);
    let chans = if track.kind == TrackKind::Master { 2 } else { track.channels().min(2) };
    let right = x0 + inner_w - if narrow || wide_meter { 2.0 } else { 6.0 };
    let left = if wide_meter {
        fr.max.x + 4.0
    } else if chans >= 2 {
        right - 2.0 * STEREO_BAR_W + 1.0
    } else {
        right - MONO_METER_W
    };
    let mr = Rect::from_min_max(pos2(left, slot.min.y - METER_OVER), pos2(right, slot.max.y + METER_UNDER));
    if !narrow && !wide_meter {
        meter_scale(ui.painter(), mr, mr.min.x - 1.0, colours.text);
    }
    if all_chans > 2 {
        // One bar per channel. The last of a wider strip is for the channels left too.
        let level = md.level.get(..all_chans).unwrap_or_default();
        let hold = md.hold.get(..all_chans).unwrap_or_default();
        multi_meter(ui, mr, level, hold, md.clip);
    } else if chans >= 2 {
        // The two share the line between them.
        let bar = vec2(STEREO_BAR_W, mr.height());
        for (k, x) in [mr.min.x, mr.max.x - STEREO_BAR_W].into_iter().enumerate() {
            meter(ui, Rect::from_min_size(pos2(x, mr.min.y), bar), md.level[k], md.hold[k], md.clip);
        }
    } else {
        meter(ui, mr, md.level[0], md.hold[0], md.clip);
    }
    // Wider than a slim meter, so it is easy to hit, but clear of the fader.
    let light = mr.with_min_x(mr.min.x.min((right - CLIP_LIGHT_W).max(fr.max.x)));
    if crate::widgets::clip_light(ui, light, ui.scope_id().with(("clip_light", id.0)), md.clip, &track.name) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
}

/// The level shown by a Mix fader. Playback reads the volume lane in every automation mode
/// except Off and Write; mirror that evaluated value here without changing the stored fader.
/// A fader that is actively writing keeps showing its manual position so Touch/Latch rides
/// remain controllable.
fn displayed_volume_db(track: &Track, position: i64, overrides_automation: bool) -> f32 {
    displayed_db(track, &AutoParam::Volume, track.mixer.volume_db, position, overrides_automation)
}

/// [`displayed_volume_db`] for any level: `stored` is where its own control stands.
fn displayed_db(track: &Track, param: &AutoParam, stored: f32, position: i64, overrides_automation: bool) -> f32 {
    if !overrides_automation
        && track.mixer.automation_mode.reads()
        && track.mixer.automation_mode != soundcraft_model::AutomationMode::Write
        && let Some(lane) = track.lane(param)
        && !lane.points.is_empty()
    {
        return lane.value_at(position, stored);
    }
    stored
}

/// Controls set by hand while stopped, each with the undo step that first did so: Undo of that step releases the control
/// to its automation again, and Redo of it takes the hold up again.
pub(crate) struct StoppedLevels<K>(std::collections::HashMap<K, StoppedLevel>);

struct StoppedLevel {
    /// None when it was set to the level it had, which makes no step: no Undo takes that back.
    step: Option<u64>,
    held: bool,
}

impl<K> Default for StoppedLevels<K> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<K: Eq + std::hash::Hash> StoppedLevels<K> {
    pub(crate) fn contains(&self, key: &K) -> bool {
        self.0.get(key).is_some_and(|l| l.held)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Holds a control at its stored level after a move that made `step` (see [`step_since`]).
    fn hold(&mut self, key: K, step: Option<u64>) {
        if !self.contains(&key) {
            self.0.insert(key, StoppedLevel { step, held: true });
        }
    }

    /// After an Undo or a Redo of `step`.
    fn follow_history(&mut self, step: u64, undone: bool) {
        for level in self.0.values_mut().filter(|l| l.step == Some(step)) {
            level.held = !undone;
        }
    }
}

/// The undo step of a move made on `before`, or None if it changed nothing.
fn step_since(app: &SoundApp, before: &std::sync::Arc<soundcraft_model::Session>) -> Option<u64> {
    app.engine.undo_step().filter(|_| !std::sync::Arc::ptr_eq(before, &app.engine.session_arc()))
}

/// Undo of a move made while stopped gives the faders and sends it moved back to their automation. The next move then
/// starts from the level their curves play, also when the button is still held.
pub(crate) fn follow_stopped_levels(app: &mut SoundApp, undone: bool) {
    if app.is_playing() {
        return;
    }
    if let Some(step) = if undone { app.engine.redo_step() } else { app.engine.undo_step() } {
        app.stopped_volume_overrides.follow_history(step, undone);
        app.stopped_send_overrides.follow_history(step, undone);
    }
    app.carried.clear();
}

fn fader_is_grabbed(app: &SoundApp, id: TrackId) -> bool {
    let Some(crate::Gesture::Fader { track, .. }) = app.gesture else { return false };
    track == id || carried_members(app, track, None).any(|t| t.id == id)
}

/// The tracks in `lead`'s mix group whose faders (or, with `send`, whose sends in that slot) are written along when its
/// own is ridden.
pub(crate) fn ridden_members(app: &SoundApp, lead: TrackId, send: Option<usize>) -> impl Iterator<Item = &Track> {
    use soundcraft_model::AutomationMode as M;
    let s = app.engine.session();
    soundcraft_engine::cmd::group_members(s, lead, send)
        .into_iter()
        .filter_map(|id| s.track(id))
        .filter(|t| matches!(t.mixer.automation_mode, M::Touch | M::Latch | M::TouchLatch))
}

/// Which control of a member is ridden: its fader, or the send now in the slot.
fn control_instance(app: &SoundApp, id: TrackId, send: Option<usize>) -> u64 {
    send.map_or(0, |slot| app.engine.send_generation(id, slot))
}

/// Whether the held control's moves already carry this member along.
fn carries(app: &SoundApp, id: TrackId, send: Option<usize>) -> bool {
    app.carried.get(&id) == Some(&control_instance(app, id, send))
}

/// The [`ridden_members`] that a move of the held control has carried along: they are held with it. For a send, only
/// while the send in the slot is still the held one: with it removed or replaced, the ride it began carries nobody.
pub(crate) fn carried_members(app: &SoundApp, lead: TrackId, send: Option<usize>) -> impl Iterator<Item = &Track> {
    let lead_held = send.is_none_or(|slot| {
        let has_send = app.engine.session().track(lead).and_then(|t| t.mixer.sends.get(slot)).is_some_and(Option::is_some);
        has_send && carries(app, lead, send)
    });
    ridden_members(app, lead, send).filter(move |t| lead_held && carries(app, t.id, send))
}

/// Latch keeps writing after mouse-up, so it must keep the fader on its manual value for the
/// remainder of the pass. Before a Latch fader has been touched, it still follows playback.
fn fader_overrides_automation(grabbed: bool, mode: soundcraft_model::AutomationMode, latched: bool) -> bool {
    grabbed || matches!(mode, soundcraft_model::AutomationMode::Latch | soundcraft_model::AutomationMode::TouchLatch) && latched
}

/// Both Mix displays follow playback while running, and show the level where Play starts while stopped. A track on its
/// record level shows that level: it has no automation.
pub(crate) fn mixer_display_volume_db(app: &SoundApp, track: &Track, id: TrackId) -> f32 {
    if app.engine.on_record_level(track) {
        return app.engine.fader_db(track);
    }
    displayed_volume_db(
        track,
        app.position(),
        fader_overrides_automation(fader_is_grabbed(app, id), track.mixer.automation_mode, app.touched.contains(&id))
            || !app.is_playing() && app.stopped_volume_overrides.contains(&id),
    )
}

/// Sample the displayed level before grabbing the fader switches it to its stored value. The members of its group whose
/// automation is written along move from the level they show too, also before Play: the fader may still be held then.
pub(crate) fn move_track_fader(app: &mut SoundApp, id: TrackId, start_db: f32, db: f32) {
    if !matches!(app.gesture, Some(crate::Gesture::Fader { track, .. }) if track == id) {
        app.carried.clear();
    }
    let (members, levels): (Vec<_>, Vec<_>) = ridden_members(app, id, None)
        .map(|t| (t.id, json!({"track": t.id.0, "db": mixer_display_volume_db(app, t, t.id).clamp(-144.0, 12.0)})))
        .unzip();
    let before = app.engine.session_arc();
    if commit_volume_with(app, id, db, levels) {
        app.carried = members.iter().map(|t| (*t, control_instance(app, *t, None))).collect();
        if !app.is_playing() {
            let step = step_since(app, &before);
            // A move of a record level leaves what the play level shows alone.
            let on_record = |t: TrackId| app.engine.session().track(t).is_some_and(|tr| app.engine.on_record_level(tr));
            let held: Vec<TrackId> = members.into_iter().filter(|t| !on_record(*t)).collect();
            for t in held {
                app.stopped_volume_overrides.hold(t, step);
            }
        }
    }
    let record = app.engine.session().track(id).is_some_and(|t| app.engine.on_record_level(t));
    app.gesture = Some(crate::Gesture::Fader { track: id, start_db, record });
    app.fader_gesture_in_mix = pass_is_separate(app);
}

/// Mix, Output and Edit controls use the same group movement and undo key. While stopped,
/// keep the manual level on screen until the next playback lets Read take over again.
/// The group follows the move from the level on screen, except when the stored level already is
/// the target: a repeated reset on a playing Read track, whose fader goes back to the ride, then
/// leaves the rest of the group where it is.
pub(crate) fn commit_volume(app: &mut SoundApp, id: TrackId, db: f32) {
    commit_volume_with(app, id, db, Vec::new());
}

/// Returns whether the move went through.
fn commit_volume_with(app: &mut SoundApp, id: TrackId, db: f32, group_levels: Vec<serde_json::Value>) -> bool {
    let before = app.engine.session_arc();
    let Some(track) = before.track(id) else { return false };
    let stored = app.engine.fader_db(track);
    let from = if stored == db { stored } else { mixer_display_volume_db(app, track, id) };
    let params = json!({"track": id.0, "db": db, "group_from_db": from, "group_levels": group_levels});
    let moved = app.engine.execute_merged("mix.volume", &params, &format!("fader:{}", id.0)).is_ok();
    // A move of the record level leaves what the play level shows alone.
    if moved && !app.is_playing() && !app.engine.on_record_level(track) {
        let step = step_since(app, &before);
        app.stopped_volume_overrides.hold(id, step);
    }
    moved
}

/// Volume readout, kind label and name plate, ending at `bottom`.
fn name_and_readout(app: &mut SoundApp, ui: &mut Ui, cx: &StripCtx<'_>, bottom: f32) {
    let StripCtx { track, id, chain, column, x0, inner_w, selected, .. } = *cx;
    let t = Tokens::current();
    let mut vr = Rect::from_min_size(pos2(x0 + 4.0, bottom - STRIP_FOOT_H + 4.0), vec2(inner_w - 8.0, 15.0));
    let button_ring = if track.is_folder() {
        // The folder button sits beside the readout, which gives it room and has the strip's whole width for it.
        (vr.min.x, vr.max.x) = (x0, x0 + inner_w);
        let br = Rect::from_min_size(pos2(vr.max.x - FOLDER_BUTTON_W, vr.min.y), vec2(FOLDER_BUTTON_W, vr.height()));
        vr.max.x = br.min.x - 2.0;
        folder_button(app, ui, track, br, t.rack().body)
    } else {
        None
    };
    peak::level_readouts(app, ui, track, vr);
    // The folder button's focus ring reaches past the gap to the readout, so it goes on after the readout.
    if let Some(ring) = button_ring {
        ui.painter().add(ring);
    }
    let kind = match track.kind {
        TrackKind::Audio => "audio",
        TrackKind::Aux => "aux",
        TrackKind::Master => "master",
        TrackKind::Midi => "midi",
        TrackKind::Instrument => "inst",
        TrackKind::Vca => "vca",
        TrackKind::Folder | TrackKind::BasicFolder => "folder",
        TrackKind::Video => "video",
    };
    ui.painter().text(pos2(vr.center().x, vr.max.y + 9.0), Align2::CENTER_CENTER, crate::localization::text(kind), regular(9.5), t.rack().fader.text);
    let nr = Rect::from_min_size(pos2(x0, bottom - NAME_UP), vec2(inner_w, 18.0));
    // Only the name shows the selection: dark on a white plate. Otherwise it stands on the strip itself, or on a folder's
    // strip, on a plate of the same grey with the folder's colour round it.
    let (plate, ink) = if selected { (t.name_field_sel, t.name_sel_text) } else { (t.rack().ground, t.rack().text) };
    if selected {
        ui.painter().rect(nr, CornerRadius::ZERO, plate, Stroke::new(1.0, Color32::BLACK), StrokeKind::Inside);
    } else if track.is_folder() {
        ui.painter().rect_filled(nr, 0.0, plate);
    }
    let mut text_r = nr;
    if track.is_folder() {
        // A folder mark by the name, in the name's colour, so a folder's strip reads as one by shape, not only colour.
        let icon = Rect::from_center_size(pos2(nr.min.x + 2.0 + FOLDER_ICON_W / 2.0, nr.center().y), vec2(FOLDER_ICON_W, FOLDER_ICON_W));
        crate::icons::draw(ui.painter(), icon, "folder", ink);
        text_r.min.x = icon.max.x + 2.0;
    }
    // Shortened word by word to fit the plate, beside the mark on a folder's strip.
    let font = bold(12.0);
    let shown = crate::name_fit::fit_to(ui.painter(), &track.name, &font, text_r.width() - 4.0);
    // An inactive track's name is dimmed and italic.
    let name_ink = if track.inactive { crate::theme::legible(ink.lerp_to_gamma(plate, 0.35), &[plate], 4.5) } else { ink };
    let galley = crate::widgets::track_name_galley(ui.painter(), &shown, 12.0, name_ink, track.inactive);
    ui.painter().with_clip_rect(text_r).galley(Align2::CENTER_CENTER.anchor_size(text_r.center(), galley.size()).min, galley, name_ink);
    let mut nresp = ui.interact(nr, ui.scope_id().with(("strip_name", id.0)), Sense::click_and_drag());
    // The name plate is the strip's own node: its name is the track's, its description the folder it sits in and,
    // on a folder's strip, whether it is open.
    nresp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, crate::localized_format!("{} track name", track.name))
    });
    if shown != track.name {
        nresp = nresp.on_hover_text(&track.name);
    }
    // Built only while assistive technology is listening, from the folders `content` already found.
    let session = app.engine.session();
    let _ = ui.ctx().accesskit_node_builder(nresp.id, |node| {
        let description = strip_description(session, track, chain);
        if !description.is_empty() {
            node.set_description(description);
        }
    });
    if nresp.has_focus() {
        // Inside the plate, as the margin round it carries the folder frames' lines: the accent where it stands out
        // 3:1 from the plate, else the plate's text colour, which reaches 4.5:1.
        let ring = if contrast(t.accent, plate) >= 3.0 { t.accent } else { ink };
        ui.painter().rect_stroke(nr, CornerRadius::ZERO, Stroke::new(FOCUS_RING_W, ring), StrokeKind::Inside);
    }
    strip_drag(app, &nresp, id);
    if nresp.clicked() {
        select_by_click(app, ui, id);
    }
    if nresp.double_clicked() {
        app.dialogs.open_rename_track(id, &track.name);
    }
    nresp.context_menu(|ui| {
        find::spill_item(app, ui, id);
        let session = app.engine.session();
        let selected = find::in_reach(session, &app.mix_find, session.edit.selected_tracks.clone());
        crate::edit_window::track_context_menu_among(app, ui, id, nresp.id, &selected);
    });
    // A plugin dropped on the name goes to the track as a whole, as on an Edit window track header.
    crate::plugin_browser::drop_target(app, ui, &nresp, crate::plugin_browser::DropTarget::Track(id));
    ui.painter().line_segment([pos2(column.max.x, column.min.y), column.max], Stroke::new(1.0, t.border));
}

/// A colour band's rows, outer edge first: the colours of the three outermost folders `chain` (outermost first) holds
/// the track in, each inside the one before, then the track's own colour filling the rest. Every strip shows a
/// folder in the same row, the row its frame runs along, however deep the strip is nested. So a top-level folder's
/// band is all its own colour, and a member's (a nested folder's too) starts with its folders' at its edge, the row
/// its folder's frame runs along. Also how many of the rows are folders'.
fn band_colours(tracks: &std::collections::HashMap<TrackId, &Track>, track: &Track, chain: &[TrackId]) -> ([Color32; BAND_ROWS], usize) {
    let own = rgb(track.color);
    let folders: Vec<Color32> = chain.iter().take(BAND_ROWS - 1).filter_map(|f| tracks.get(f)).map(|f| rgb(f.color)).collect();
    (std::array::from_fn(|k| folders.get(k).copied().unwrap_or(own)), folders.len())
}

/// A click on a strip's name or colour bands selects its track, with the modifiers of a click in the track list.
fn select_by_click(app: &mut SoundApp, ui: &Ui, id: TrackId) {
    // Shift adds only strips on screen, not ones Find or Spill left out between them.
    let shown = find::shown(app.engine.session(), &app.mix_find);
    crate::edit_window::click_track(app, id, ui.input(|i| i.modifiers), |_, t| shown.contains(&t.id));
}

/// Selects the track whose colour `band` is clicked, and moves it where the band is dragged. For the pointer alone: by
/// keyboard the strip's name selects it.
fn band_click(app: &mut SoundApp, ui: &Ui, id: TrackId, band: Rect, top: bool) {
    let resp = ui.interact(band, ui.scope_id().with(("strip_band", id.0, top)), Sense::CLICK | Sense::DRAG);
    strip_drag(app, &resp, id);
    if resp.clicked() {
        select_by_click(app, ui, id);
    }
}

/// A band of colour across a strip, its rows from `colours`, the first at the band's outer edge: the top of a band
/// across the strip's top (`top`), the bottom of one across its foot. Plain colour: the strip's name plate names it.
/// A gutter parts each of the first `folders` rows from the next, taken out of the rows either side.
fn color_band(ui: &Ui, band: Rect, (colours, folders): &([Color32; BAND_ROWS], usize), top: bool) {
    let row_h = band.height() / BAND_ROWS as f32;
    let at = |k: usize| if top { band.min.y + row_h * k as f32 } else { band.max.y - row_h * k as f32 };
    for (k, c) in colours.iter().enumerate() {
        ui.painter().rect_filled(Rect::from_x_y_ranges(band.x_range(), egui::Rangef::new(at(k).min(at(k + 1)), at(k).max(at(k + 1)))), 0.0, *c);
    }
    let border = Tokens::current().border;
    for k in 1..=(*folders).min(BAND_ROWS - 1) {
        let y = at(k);
        ui.painter().rect_filled(Rect::from_x_y_ranges(band.x_range(), egui::Rangef::new(y - GUTTER / 2.0, y + GUTTER / 2.0)), 0.0, border);
    }
}

/// The width of the folder mark by a folder strip's name.
const FOLDER_ICON_W: f32 = 14.0;

/// The width of the ring round the inside of a focused name plate.
const FOCUS_RING_W: f32 = 1.5;

/// A strip's description for assistive technology: on a folder's strip, that it is a folder and whether it is open;
/// on a strip inside the folders `chain` (outermost first), the nearest folder and the ones round it.
fn strip_description(s: &Session, track: &Track, chain: &[TrackId]) -> String {
    let mut parts = Vec::new();
    if track.is_folder() {
        parts.push(crate::localization::text(if track.folder_open { "Folder, open" } else { "Folder, closed" }).to_owned());
    }
    let names: Vec<&str> = chain.iter().rev().filter_map(|f| s.track(*f)).map(|f| f.name.as_str()).collect();
    match names.split_first() {
        Some((nearest, [])) => parts.push(crate::localized_format!("In folder {}", nearest)),
        Some((nearest, outer)) => parts.push(crate::localized_format!("In folder {}, inside {}", nearest, outer.join(", "))),
        None => {}
    }
    parts.join(". ")
}

/// The width of the folder button beside a folder strip's volume readout.
const FOLDER_BUTTON_W: f32 = 15.0;

/// A folder strip's button: opens and closes the folder, so its members' strips show or hide, through the command
/// the Edit window's folder button and the Tracks list run, so all three agree. Its name says the folder's state.
/// Returns its focus ring, while it has focus, for the caller to paint once the readout beside it is down.
fn folder_button(app: &mut SoundApp, ui: &mut Ui, track: &Track, br: Rect, strip_bg: Color32) -> Option<egui::Shape> {
    let t = Tokens::current();
    let open = track.folder_open;
    let resp = ui.interact(br, ui.scope_id().with(("folder_toggle", track.id.0)), Sense::click());
    let name = if open { crate::localized_format!("{} folder, open", track.name) } else { crate::localized_format!("{} folder, closed", track.name) };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), open, &name));
    crate::widgets::key_unfocused(ui.painter(), br, &resp, crate::widgets::key_fill(&resp));
    disclosure(ui.painter(), br.center(), open, t.text);
    // The accent where it stands out 3:1 from the strip (the dark theme), else the theme's text colour: from the whole
    // of the strip's body, its lighter top as well as its foot, as the body is a gradient between them.
    let ring = resp.has_focus().then(|| {
        let reads = [strip_bg, shade(strip_bg, BODY_SHADE)].iter().all(|bg| contrast(t.accent, *bg) >= 3.0);
        let colour = if reads { t.accent } else { t.text };
        egui::Shape::rect_stroke(br.expand(1.0), 2.0, Stroke::new(1.5, colour), StrokeKind::Outside)
    });
    let tip = crate::localization::text(if open { "Close folder" } else { "Open folder" });
    if resp.on_hover_text(tip).clicked() {
        let _ = app.run("track.folder_toggle", json!({"track": track.id.0}));
    }
    ring
}

#[cfg(test)]
mod tests {
    use super::{
        Readout, displayed_volume_db, dragged_send_db, editable_readout, fader_overrides_automation, mixer_display_volume_db, parse_db, parse_pan,
    };
    use egui::{Event, Modifiers, PointerButton, Rect, pos2, vec2};
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use soundcraft_model::{AutoParam, AutomationMode, ChannelFormat, Track, TrackId, TrackKind};

    fn eq(gain_db: f32, bypass: bool) -> soundcraft_model::Insert {
        let mut i = soundcraft_model::Insert::new("eq_1band");
        i.params.insert("freq".into(), 1000.0);
        i.params.insert("gain".into(), gain_db);
        i.bypass = bypass;
        i
    }

    fn track_with(inserts: Vec<soundcraft_model::Insert>) -> soundcraft_model::Track {
        let mut t =
            soundcraft_model::Track::new(soundcraft_model::TrackId(1), "T", TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, [0, 0, 0]);
        for (k, i) in inserts.into_iter().enumerate() {
            t.mixer.inserts[k] = Some(i);
        }
        t
    }

    fn peak(curve: &[f32]) -> f32 {
        curve.iter().copied().fold(f32::MIN, f32::max)
    }

    /// The curve is every active EQ on the track, not the first one found.
    #[test]
    fn eq_curve_sums_every_active_eq_and_skips_bypassed_ones() {
        let freqs = [100.0, 500.0, 1000.0, 2000.0, 10_000.0];
        let one = super::eq_curve(&track_with(vec![eq(6.0, false)]), &freqs, 48_000.0).unwrap();
        let two = super::eq_curve(&track_with(vec![eq(6.0, false), eq(6.0, false)]), &freqs, 48_000.0).unwrap();
        assert!(peak(&two) > peak(&one) + 1.0, "two boosts draw higher than one: {one:?} vs {two:?}");
        let with_bypassed = super::eq_curve(&track_with(vec![eq(6.0, false), eq(6.0, true)]), &freqs, 48_000.0).unwrap();
        assert_eq!(with_bypassed, one, "a bypassed EQ changes nothing");
        assert!(super::eq_curve(&track_with(vec![eq(6.0, true)]), &freqs, 48_000.0).is_none(), "no active EQ, no curve");
        let mut inactive = eq(6.0, false);
        inactive.active = false;
        assert_eq!(
            super::eq_curve(&track_with(vec![eq(6.0, false), inactive.clone()]), &freqs, 48_000.0).unwrap(),
            one,
            "an inactive EQ changes nothing"
        );
        assert!(super::eq_curve(&track_with(vec![inactive]), &freqs, 48_000.0).is_none(), "an inactive EQ alone draws no curve");
        assert!(super::eq_curve(&track_with(vec![]), &freqs, 48_000.0).is_none());
    }

    /// The response is computed at the session's rate: near Nyquist a lower rate bends the curve. A peak gives its
    /// set gain at its centre whatever the rate, so the curve is read beside it.
    #[test]
    fn eq_curve_follows_the_sample_rate() {
        let mut hi = eq(6.0, false);
        hi.params.insert("freq".into(), 15_000.0);
        let t = track_with(vec![hi]);
        let freqs = [14_000.0];
        let at_44 = super::eq_curve(&t, &freqs, 44_100.0).unwrap()[0];
        let at_96 = super::eq_curve(&t, &freqs, 96_000.0).unwrap()[0];
        assert!((at_44 - at_96).abs() > 0.2, "beside a band near Nyquist the rate changes the curve: {at_44} dB at 44.1 kHz, {at_96} dB at 96 kHz");
    }

    /// A 7-band EQ adds its own response to the sum, after a 1-band EQ on the same track.
    #[test]
    fn eq_curve_adds_a_seven_band_eq_by_its_own_response() {
        let freqs = [100.0, 1000.0, 4000.0, 10_000.0];
        let mut seven = soundcraft_model::Insert::new("eq_7band");
        seven.params.insert("high_mid_gain".into(), -9.0);
        let t = track_with(vec![eq(6.0, false), seven]);
        let curve = super::eq_curve(&t, &freqs, 48_000.0).unwrap();
        let one = soundcraft_dsp::eq1_response(&[("freq", 1000.0), ("gain", 6.0)], &freqs, 48_000.0);
        let cut = soundcraft_dsp::eq7_response(&[("high_mid_gain", -9.0)], &freqs, 48_000.0);
        for (i, f) in freqs.iter().enumerate() {
            assert!((curve[i] - (one[i] + cut[i])).abs() < 1e-3, "at {f} Hz the curve is {} dB, not {} + {} dB", curve[i], one[i], cut[i]);
        }
        assert!(curve[2] < one[2] - 3.0, "the 7-band cut pulls the curve down at 4 kHz: {curve:?} vs {one:?}");
    }

    /// The curve's span stays under Nyquist at a low rate and reaches no further at a high one.
    #[test]
    fn eq_curve_span_stays_below_nyquist() {
        for rate in [22_050.0, 32_000.0, 48_000.0, 96_000.0] {
            let f = super::eq_freqs(40, rate);
            assert!(f.windows(2).all(|w| w[1] > w[0]), "rising at {rate}");
            assert!(*f.last().unwrap() < rate / 2.0, "under Nyquist at {rate}");
        }
        assert!(super::eq_freqs(40, 32_000.0).last() < super::eq_freqs(40, 48_000.0).last(), "a low rate ends lower");
        assert_eq!(super::eq_freqs(40, 48_000.0).last(), super::eq_freqs(40, 96_000.0).last(), "a high rate keeps the audible span");
        // 20 kHz is under Nyquist at 44.1 kHz, so that rate keeps the whole span too.
        assert_eq!(super::eq_freqs(40, 44_100.0).last(), super::eq_freqs(40, 48_000.0).last(), "44.1 kHz keeps the audible span");
        // At a low rate the span ends just under Nyquist, past a band centred near the top.
        assert!(*super::eq_freqs(40, 8_000.0).last().unwrap() > 3_800.0, "a low rate reaches close to Nyquist");
    }

    /// A folder's comments and name sit on its colour: whatever the colour, the text reaches 4.5:1.
    #[test]
    fn text_on_any_folder_colour_reaches_four_and_a_half_to_one() {
        for r in (0..=255u8).step_by(15) {
            for g in (0..=255u8).step_by(15) {
                for b in (0..=255u8).step_by(15) {
                    let fill = egui::Color32::from_rgb(r, g, b);
                    let ratio = super::contrast(fill, super::ink_on(fill));
                    assert!(ratio >= 4.5, "text on {fill:?} has contrast {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn master_strip_has_no_input_selector() {
        assert!(!super::has_input_selector(TrackKind::Master));
        assert!(super::has_input_selector(TrackKind::Audio));
        assert!(super::has_input_selector(TrackKind::Aux));
    }

    #[test]
    fn read_automation_moves_the_displayed_fader_but_not_a_grabbed_one() {
        let mut track = Track::new(TrackId(1), "Vocal", TrackKind::Audio, ChannelFormat::Mono, [0, 0, 0]);
        track.mixer.volume_db = -3.0;
        track.mixer.automation_mode = AutomationMode::Read;
        let lane = track.lane_mut(&AutoParam::Volume);
        lane.set_point(0, -12.0);
        lane.set_point(480, 0.0);

        assert_eq!(displayed_volume_db(&track, 240, false), -6.0, "the cap follows the interpolated playback value");
        assert_eq!(displayed_volume_db(&track, 240, true), -3.0, "a grabbed fader keeps its manual position");

        track.mixer.automation_mode = AutomationMode::Write;
        assert_eq!(displayed_volume_db(&track, 240, false), -3.0, "Write displays the value being written");

        track.mixer.automation_mode = AutomationMode::Latch;
        assert_eq!(
            displayed_volume_db(&track, 240, fader_overrides_automation(false, track.mixer.automation_mode, false)),
            -6.0,
            "an untouched Latch fader follows playback"
        );
        assert_eq!(
            displayed_volume_db(&track, 240, fader_overrides_automation(false, track.mixer.automation_mode, true)),
            -3.0,
            "an active Latch pass keeps its manual level after release"
        );
        assert!(!fader_overrides_automation(false, AutomationMode::Touch, true), "Touch returns to automation after release");
    }

    #[test]
    fn stopped_mixer_displays_follow_the_edit_insertion() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
        let track = app.engine.session_mut().track_mut(id).unwrap();
        track.mixer.automation_mode = AutomationMode::Read;
        let lane = track.lane_mut(&AutoParam::Volume);
        lane.set_point(0, -12.0);
        lane.set_point(480, 0.0);

        // Selecting moves the stopped edit insertion but deliberately leaves the playhead alone.
        app.run("edit.select", json!({"tracks": [id.0], "start": 240, "end": 240})).unwrap();
        assert_eq!(app.engine.transport.position, 0, "the test did not locate the transport");
        assert_eq!(app.position(), 240);

        let track = app.engine.session().track(id).unwrap();
        let display_db = mixer_display_volume_db(&app, track, id);
        assert_eq!(display_db, -6.0, "the fader and readout share the stopped-insertion display value");
        assert_eq!(format!("{display_db:.1}"), "-6.0", "numeric editing starts from the value shown in the readout");
    }

    #[test]
    fn stopped_manual_volume_remains_visible_until_read_automation_plays() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
        let track = app.engine.session_mut().track_mut(id).unwrap();
        track.mixer.volume_db = -3.0;
        track.mixer.automation_mode = AutomationMode::Read;
        let lane = track.lane_mut(&AutoParam::Volume);
        lane.set_point(0, -12.0);
        lane.set_point(480, 0.0);
        app.run("edit.select", json!({"tracks": [id.0], "start": 240, "end": 240})).unwrap();

        let track = app.engine.session().track(id).unwrap();
        assert_eq!(mixer_display_volume_db(&app, track, id), -6.0);
        assert_eq!(track.mixer.volume_db, -3.0);

        super::commit_volume(&mut app, id, -9.0);
        assert!(app.stopped_volume_overrides.contains(&id));
        let track = app.engine.session().track(id).unwrap();
        assert_eq!(mixer_display_volume_db(&app, track, id), -9.0, "the typed static value remains visible while stopped");
        assert_eq!(track.mixer.volume_db, -9.0);

        app.engine.transport_requests.push(crate::TransportRequest::PlayFrom(240));
        app.handle_transport(0.0);
        assert!(app.is_playing());
        assert_eq!(app.position(), 240);
        assert!(app.stopped_volume_overrides.is_empty());
        let track = app.engine.session().track(id).unwrap();
        assert_eq!(mixer_display_volume_db(&app, track, id), -6.0, "Read automation takes over when playback begins");
        assert_eq!(track.mixer.volume_db, -9.0, "playback must not overwrite the stored manual level");
    }

    /// Undo goes back to the level set by hand before the move, also when that is the one stored all along.
    #[test]
    fn undo_keeps_a_level_set_by_hand_before_the_move_it_takes_back() {
        for start in [0.0, -9.0] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
            let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
            let track = app.engine.session_mut().track_mut(id).unwrap();
            track.mixer.automation_mode = AutomationMode::Read;
            track.lane_mut(&AutoParam::Volume).set_point(0, -20.0);
            let shown = |app: &crate::SoundApp| mixer_display_volume_db(app, app.engine.session().track(id).unwrap(), id);
            for db in [start, 0.0, -5.0] {
                super::commit_volume(&mut app, id, db);
                app.engine.end_merge();
            }
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(shown(&app), 0.0, "set by hand after {start}");
            app.run("edit.redo", json!({})).unwrap();
            assert_eq!(shown(&app), -5.0);
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(shown(&app), 0.0, "again after Redo");
            super::commit_volume(&mut app, id, -8.0);
            app.engine.end_merge();
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(shown(&app), 0.0, "a second move undone too");
            app.run("mix.volume", json!({"tracks": [id.0], "db": -3.0})).unwrap();
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(shown(&app), 0.0, "a change not made on the fader undone");
            if start != 0.0 {
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!(shown(&app), start);
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!(shown(&app), -20.0, "nothing set by hand is left: the curve");
                for db in [start, 0.0] {
                    super::commit_volume(&mut app, id, db);
                    app.engine.end_merge();
                }
                for _ in 0..2 {
                    app.run("edit.undo", json!({})).unwrap();
                }
                assert_eq!(shown(&app), -20.0, "also when the last move ended on the stored level");
            }
        }
    }

    /// A group move leaves a member that was set by hand before it held there when it is taken back, also one set to the
    /// level it had, which no Undo takes back.
    #[test]
    fn undo_of_a_group_move_keeps_a_member_set_by_hand() {
        for by_hand in [0.0, -6.0] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
            let [lead, member] = ["Lead", "Member"].map(|name| {
                let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
                let track = app.engine.session_mut().track_mut(id).unwrap();
                track.mixer.automation_mode = AutomationMode::Read;
                track.lane_mut(&AutoParam::Volume).set_point(0, -20.0);
                id
            });
            app.run("track.group", json!({"tracks": [lead.0, member.0]})).unwrap();
            let stored = |app: &crate::SoundApp| app.engine.session().track(member).unwrap().mixer.volume_db;
            let shown = |app: &crate::SoundApp| mixer_display_volume_db(app, app.engine.session().track(member).unwrap(), member);
            super::commit_volume(&mut app, member, by_hand);
            app.engine.end_merge();
            assert_eq!(shown(&app), by_hand);
            for db in [-4.0, -9.0] {
                super::move_track_fader(&mut app, lead, 0.0, db);
                app.gesture = None;
                app.engine.end_merge();
                assert_ne!(stored(&app), by_hand, "the member follows the lead");
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!((stored(&app), shown(&app)), (by_hand, by_hand));
            }
        }
    }

    /// What a Mix window's cancelled touch clears is told by the write: a fader moved in the main window's pass, such as the
    /// one in Edit, is not the Mix window's, also after one that was.
    #[test]
    fn a_fader_write_records_whether_the_separate_mix_window_made_it() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let lead = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lead"));
        let ctx = egui::Context::default();
        for (window, in_mix) in [(egui::ViewportId::ROOT, false), (super::separate_viewport(), true), (egui::ViewportId::ROOT, false)] {
            let windows = [egui::ViewportId::ROOT, window].into_iter().map(|id| (id, egui::ViewportInfo::default())).collect();
            let raw = egui::RawInput { viewport_id: window, viewports: windows, ..Default::default() };
            ctx.run_ui(raw, |ui| {
                app.docking_context = Some(ui.ctx().clone());
                super::move_track_fader(&mut app, lead, 0.0, -4.0);
            })
            .textures_delta
            .clear();
            assert_eq!(app.fader_gesture_in_mix, in_mix, "a fader moved in {window:?}");
        }
    }

    #[test]
    fn replacing_session_discards_stopped_fader_override() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Old"));
        super::commit_volume(&mut app, id, -9.0);
        assert!(app.stopped_volume_overrides.contains(&id));

        // A failed open must leave the current session and its stopped level alone.
        assert!(app.run("session.open", json!({"path": ""})).is_err());
        assert!(app.stopped_volume_overrides.contains(&id));

        app.run("session.new", json!({"replace": true})).unwrap();
        let new_id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("New"));
        assert_eq!(id, new_id, "exercise a track ID reused by the new session");
        let track = app.engine.session_mut().track_mut(new_id).unwrap();
        track.mixer.automation_mode = AutomationMode::Read;
        track.lane_mut(&AutoParam::Volume).set_point(0, -12.0);
        let track = app.engine.session().track(new_id).unwrap();
        assert_eq!(mixer_display_volume_db(&app, track, new_id), -12.0, "new session displays its automation");
    }

    #[test]
    fn grouped_drag_follows_only_the_move_from_the_visible_read_level() {
        for playing in [false, true] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
            let session = app.engine.session_mut();
            let lead = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lead"));
            let other = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
            session.track_mut(other).unwrap().mixer.volume_db = -3.0;
            let track = session.track_mut(lead).unwrap();
            track.mixer.volume_db = -3.0;
            track.mixer.automation_mode = AutomationMode::Read;
            track.lane_mut(&AutoParam::Volume).set_point(0, -12.0);
            app.run("track.group", json!({"tracks": [lead.0, other.0]})).unwrap();
            app.engine.transport.playing = playing;
            let levels = |app: &crate::SoundApp| [lead, other].map(|id| app.engine.session().track(id).unwrap().mixer.volume_db);
            super::move_track_fader(&mut app, lead, -12.0, -11.5);
            assert_eq!(levels(&app), [-11.5, -2.5]);
            super::move_track_fader(&mut app, lead, -11.5, -11.0);
            assert_eq!(levels(&app), [-11.0, -2.0]);
            app.engine.undo();
            assert_eq!(levels(&app), [-3.0, -3.0]);
        }
    }

    #[test]
    fn repeated_reset_of_a_playing_read_track_moves_the_group_once() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let session = app.engine.session_mut();
        let lead = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Lead"));
        let other = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
        session.track_mut(other).unwrap().mixer.volume_db = -3.0;
        let track = session.track_mut(lead).unwrap();
        track.mixer.volume_db = -3.0;
        track.mixer.automation_mode = AutomationMode::Read;
        track.lane_mut(&AutoParam::Volume).set_point(0, -12.0);
        app.run("track.group", json!({"tracks": [lead.0, other.0]})).unwrap();
        app.engine.transport.playing = true;
        let levels = |app: &crate::SoundApp| [lead, other].map(|id| app.engine.session().track(id).unwrap().mixer.volume_db);
        super::commit_volume(&mut app, lead, 0.0);
        assert_eq!(levels(&app), [0.0, 9.0], "the first reset moves the group by the visible move");
        super::commit_volume(&mut app, lead, 0.0);
        assert_eq!(levels(&app), [0.0, 9.0], "the stored level already is 0 dB, so the group stays");
        super::commit_volume(&mut app, lead, 0.0);
        assert_eq!(levels(&app), [0.0, 9.0]);
    }

    #[test]
    fn a_stopped_mix_fader_drag_holds_its_level_until_playback() {
        use egui_kittest::{Harness, kittest::NodeT};

        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, Default::default());
        let id = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vocal"));
        let track = app.engine.session_mut().track_mut(id).unwrap();
        track.mixer.automation_mode = AutomationMode::Read;
        let lane = track.lane_mut(&AutoParam::Volume);
        lane.set_point(0, -12.0);
        lane.set_point(480, 0.0);
        app.run("edit.select", json!({"tracks": [id.0], "start": 240, "end": 240})).unwrap();
        app.ui.window = crate::MainWindow::Mix;

        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(900.0, 700.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                |ui, app: &mut crate::SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        let fader = h.get_by_label("Vocal level").rect();
        let from = fader.center();
        let to = from - vec2(0.0, 40.0);
        h.event(Event::PointerMoved(from));
        h.step();
        h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        h.event(Event::PointerMoved(to));
        h.step();
        h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();

        let held = h.state().engine.session().track(id).unwrap().mixer.volume_db;
        assert!(held > -6.0, "the drag changed the level from the Read lane's stopped value");
        assert!(h.state().stopped_volume_overrides.contains(&id), "releasing the Mix fader preserves the stopped manual level");
        let stopped_display = h.get_by_label("Vocal level").accesskit_node().numeric_value().unwrap() as f32;
        assert!((stopped_display - held).abs() < 0.01, "after release the fader still displays its manual level");

        h.state_mut().engine.transport_requests.push(crate::TransportRequest::PlayFrom(240));
        h.step();
        assert!(h.state().is_playing());
        assert!(h.state().stopped_volume_overrides.is_empty(), "normal playback clears the stopped manual hold");
        let playback_display = h.get_by_label("Vocal level").accesskit_node().numeric_value().unwrap() as f32;
        assert!(playback_display < held - 0.5, "Read automation retakes the fader display when playback starts");
        assert_eq!(h.state().engine.session().track(id).unwrap().mixer.volume_db, held, "playback does not overwrite the manual level");
    }

    #[test]
    fn typed_db_accepts_console_notation_and_clamps() {
        assert_eq!(parse_db("-6 dB"), Some(-6.0));
        assert_eq!(parse_db("+3,5"), Some(3.5));
        assert_eq!(parse_db("off"), Some(-144.0));
        assert_eq!(parse_db("99"), Some(12.0));
        assert_eq!(parse_db("loud"), None);
    }

    #[test]
    fn typed_pan_accepts_percent_console_and_fractional_values() {
        assert_eq!(parse_pan("-50"), Some(-0.5));
        assert_eq!(parse_pan("<35"), Some(-0.35));
        assert_eq!(parse_pan("35>"), Some(0.35));
        assert_eq!(parse_pan("R25"), Some(0.25));
        assert_eq!(parse_pan("0.5"), Some(0.5));
        assert_eq!(parse_pan("center"), None);
    }

    #[test]
    fn send_drags_follow_the_fader_taper_down_to_minus_infinity() {
        assert!((dragged_send_db(0.0, -10.0, false) - 1.44).abs() < 0.01);
        assert!((dragged_send_db(0.0, -10.0, true) - 0.192).abs() < 0.01);
        assert_eq!(dragged_send_db(0.0, 400.0, false), -144.0);
        let up = dragged_send_db(-144.0, -1.0, false);
        assert!(up > -144.0 && up < -100.0, "one point up leaves −∞ gently, got {up}");
        assert_eq!(dragged_send_db(12.0, -50.0, false), 12.0);
    }

    /// Alt-click resets a readout; a click opens its text field, and hiding the widget drops focus so the formatted
    /// display returns.
    #[test]
    fn readouts_reset_on_alt_click_and_drop_a_field_that_lost_focus() {
        let ctx = egui::Context::default();
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 14.0));
        let click = |mods: Modifiers| {
            let press = |pressed| Event::PointerButton { pos: r.center(), button: PointerButton::Primary, pressed, modifiers: mods };
            vec![Event::ModifiersChanged(mods), Event::PointerMoved(r.center()), press(true), press(false)]
        };
        let mut time = 0.0;
        let mut frame = |events: Vec<Event>, shown: bool| {
            time += 0.5;
            let mut out = (false, None);
            let mut full = ctx.run_ui(egui::RawInput { events, time: Some(time), ..Default::default() }, |ui| {
                if shown {
                    let (resp, value) = editable_readout(
                        ui,
                        r,
                        egui::Id::unique("readout"),
                        Readout { name: "Readout", display: "-3.0", edit_initial: "-3.0", parse: parse_db, reset: 0.0, centred_pan: false },
                    );
                    out = (resp.is_some(), value);
                }
            });
            full.textures_delta.clear();
            out
        };
        assert_eq!(frame(vec![], true), (true, None));
        assert_eq!(frame(click(Modifiers::ALT), true), (true, Some(0.0)), "Alt-click resets");
        frame(vec![Event::ModifiersChanged(Modifiers::NONE)], true);
        frame(click(Modifiers::NONE), true);
        assert_eq!(frame(vec![], true), (false, None), "a click opens the text field");
        for _ in 0..3 {
            frame(vec![], false);
        }
        frame(vec![], true);
        assert_eq!(frame(vec![], true), (true, None), "hidden, the field lost focus, so the readout is back");
    }

    /// The field opens with a value rounded for display, so leaving it must not set that one.
    #[test]
    fn a_readout_sets_only_what_is_typed() {
        let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(40.0, 14.0));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(200.0, 100.0)).build_ui_state(
            |ui, set: &mut Vec<f32>| {
                let readout = Readout { name: "Volume", display: "-5.4", edit_initial: "-5.4", parse: parse_db, reset: 0.0, centred_pan: false };
                set.extend(editable_readout(ui, r, egui::Id::unique("readout"), readout).1);
            },
            vec![],
        );
        let click = |h: &mut egui_kittest::Harness<'_, Vec<f32>>, pos| {
            h.event(Event::PointerMoved(pos));
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            }
            h.run_steps(4);
        };
        for typed in [Some("-3"), None, Some("-5.4")] {
            for enter in [true, false] {
                h.state_mut().clear();
                click(&mut h, r.center());
                assert!(h.query_by_label("Volume").is_some(), "the click opens the field");
                if let Some(text) = typed {
                    h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
                    h.event(Event::Text(text.into()));
                }
                if enter {
                    h.key_press(egui::Key::Enter);
                    h.run_steps(4);
                } else {
                    click(&mut h, pos2(150.0, 80.0));
                }
                assert!(h.query_by_label("Volume").is_none(), "the field is closed");
                assert_eq!(*h.state(), typed.iter().map(|text| text.parse().unwrap()).collect::<Vec<f32>>(), "typed {typed:?}, Enter {enter}");
            }
        }
    }
}

#[cfg(test)]
mod strip_height_tests {
    use super::*;

    /// A strip's body is as tall as its controls, and the area scrolls down exactly when the window is shorter than the
    /// body and its folder bands together.
    #[test]
    fn strips_are_as_tall_as_their_controls_and_the_area_scrolls_when_the_window_is_shorter() {
        assert!(body_height(Some(400.0), 0.0) < body_height(Some(700.0), 0.0), "taller sections make a taller strip");
        assert!(!scrolls_down(900.0, body_height(Some(600.0), 0.0)), "a window with room for the strips does not scroll down");
        assert!(scrolls_down(700.0, body_height(Some(760.0), 0.0)), "strips taller than the window scroll");
        assert!(!scrolls_down(700.0, body_height(Some(690.0), 0.0)), "strips that just fit do not scroll");
        let bands = 2.0 * COLOR_BAND_H - OLD_FOOT_BAND_H;
        assert!(scrolls_down(700.0, body_height(Some(690.0), bands)), "color bands take height from the strips");
    }
}
