//! The Edit window: toolbar, rulers, track headers and playlists.

use crate::dialogs::Dialog;
use crate::spot::Spot;
use crate::theme::{Tokens, bold, clip_colors, regular, rgb};
use crate::widgets::{groove, level_pos, meter_pos, raised_key, shade};
use crate::{Gesture, SoundApp, toolbar};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::edit as ops;
use soundcraft_model::{AutoParam, Clip, ClipContent, ClipId, EditMode, Session, Tool, Track, TrackHeight, TrackId, TrackKind};
use soundcraft_time::{GridValue, NoteValue, Range, Samples, TimeFormat, format_position};
use std::collections::HashSet;
use std::sync::Arc;

mod automation;
pub(crate) mod clips;
mod drag;
pub(crate) mod file_drop;
mod folder_block;
mod gain_line;
mod header;
mod input;
mod key_ruler;
mod layout;
mod overlay;
mod rulers;
pub(crate) mod scroll;
mod start_hint;
mod track_markers;
mod tracks;
mod universe;

pub(crate) use automation::automation_id;
#[cfg(test)]
use automation::draw_automation;
pub use clips::strip_silence_stroke;
#[cfg(test)]
use clips::{
    ClipCut, PILL_BG, PILL_HEIGHT, PILL_INSET, PILL_MIN_WIDTH, PILL_PAD, clip_cut, clip_cut_in, clip_cuts, clip_marks, fade_curve_points,
    marks_pill_left, name_pill_width,
};
pub(crate) use clips::{draw_clip_labels, missing_pill, text_pill};
use drag::drive_drag;
#[cfg(test)]
use drag::fade_drag_range;
pub use drag::{ClipDrag, TrimSource};
pub use folder_block::BlockDrag;
pub(crate) use header::{arrow, drop_mark};
#[cfg(test)]
use header::{header_column, header_selector};
pub(crate) use input::at_pointer;
pub use input::{CLIP_FADER_TRAVEL, clip_gain_icon};
#[cfg(test)]
use input::{clip_at, fade_midpoint};
pub(crate) use key_ruler::key_at;
use layout::COLUMN_TITLES_H;
#[cfg(test)]
use layout::lane_rect;
pub use layout::{
    COLUMN_W, EditLayout, HEADER_W, LANE_H, RULER_H, edit_columns, header_width, meter_channels, meter_width, rect, sample_at, track_header_width,
    track_height, x_of,
};
use overlay::overlay;
pub(crate) use overlay::playhead_colour;
pub use rulers::ruler_height;
pub(crate) use rulers::{DEFAULT_MARKER_COLOR, marker_has_keyboard};
#[cfg(test)]
use rulers::{arrow_half, locator_boxes, selection_marker_colour, selection_markers};
use rulers::{column_titles, draw_rulers, views_button};
#[cfg(test)]
use scroll::{FollowFrame, ScrollFollowMode, centered_scroll, follow_mode_update, follow_update};
use scroll::{bar_drag, follow_playhead, follow_zoom_toggle, hscrollbar, scroll_and_zoom, scroll_into_view};
pub(crate) use scroll::{leave_room_for_gutters, show_stopped};
pub use scroll::{zoom_toggle, zoom_toggle_to_track_area};
#[cfg(test)]
pub(crate) use track_markers::marker_band;
pub(crate) use track_markers::position_line;
#[cfg(test)]
pub(crate) use tracks::track_menu_item_enabled;
use tracks::track_row;
pub(crate) use tracks::{click_track, height_targets, track_context_menu_among};
use universe::universe;

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    drive_drag(app, ui.ctx());
    let toolbar_fill = crate::look::shade_surface(t.toolbar_bg, app.surface_brightness().toolbar);
    egui::Panel::top("edit_toolbar").exact_size(toolbar::HEIGHT).frame(egui::Frame::NONE.fill(toolbar_fill)).show(ui, |ui| toolbar::show(app, ui));
    crate::panels::lost_output::show(app, ui, crate::MainWindow::Edit);
    status_bar(app, ui);
    egui::Panel::bottom("lower_dock_tabs").exact_size(22.0).frame(egui::Frame::NONE.fill(t.panel_bg2)).show(ui, |ui| dock_tabs(app, ui));
    if app.ui.show_universe {
        egui::Panel::top("universe").exact_size(64.0).frame(egui::Frame::NONE.fill(Tokens::current().universe_bg)).show(ui, |ui| universe(app, ui));
    }
    crate::docking::show(app, ui, crate::MainWindow::Edit);
}

/// Three dock toggle tabs for MIDI Editor, Memory Locations and Undo History.
fn dock_tabs(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let r = ui.max_rect();
    let mut x = r.min.x + 10.0;
    for (label, on, id) in [
        ("MIDI EDITOR", app.ui.show_midi_editor, "window.midi_editor"),
        ("MEMORY LOCATIONS", app.ui.show_memory_locations, "window.memory_locations"),
        ("UNDO HISTORY", app.ui.show_undo_history, "window.undo_history"),
    ] {
        let g = ui.painter().layout_no_wrap(crate::localization::text(label).to_string(), bold(10.5), if on { Color32::WHITE } else { t.text_dim });
        let tr = Rect::from_min_size(pos2(x, r.min.y + 2.0), vec2(g.size().x + 16.0, r.height() - 4.0));
        if on {
            ui.painter().rect_filled(tr, 3.0, t.accent_dark);
        }
        ui.painter().galley(pos2(tr.min.x + 8.0, tr.center().y - g.size().y * 0.5), g, Color32::WHITE);
        let resp = ui.interact(tr, ui.scope_id().with(("dock", label)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, crate::localization::text(label)));
        if resp.has_focus() {
            ui.painter().rect_stroke(tr, 3.0, Stroke::new(1.5, if on { Color32::WHITE } else { t.text }), StrokeKind::Inside);
        }
        if resp.clicked() {
            let _ = app.run(id, json!({}));
        }
        x = tr.max.x + 6.0;
    }
}

/// The right end of the status bar: the undo label, then the frame time when the option is on, however slow the
/// frames are (a slow frame is what the readout is for). While the app is idle, frames are only drawn every quarter
/// second or so, and the readout counts those gaps too.
fn status_right(undo: String, show_frame_time: bool, frame_ms: f32) -> String {
    if show_frame_time { crate::localized_format!("{undo}   {ms:.1} ms/frame", undo = undo, ms = frame_ms) } else { undo }
}

/// The session's details and the last message on the left, wrapped to the room the undo readout
/// leaves, so a long message (what inserting on many tracks skipped) stays on screen; the bar grows
/// to fit it.
fn status_bar(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let s = app.engine.session();
    let depth = match s.bit_depth {
        soundcraft_model::BitDepthSetting::Int16 => crate::localization::text("16-bit"),
        soundcraft_model::BitDepthSetting::Int24 => crate::localization::text("24-bit"),
        soundcraft_model::BitDepthSetting::Float32 => crate::localization::text("32-bit float"),
    };
    let tracks = if s.tracks.len() == 1 { crate::localized_format!("1 track") } else { crate::localized_format!("{n} tracks", n = s.tracks.len()) };
    // Each part capped on its own, so a long session name can't push the message out.
    // The session name is a caption, not an instruction to add rows to the status bar.
    let mut name = s.name.replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ");
    let status = capped_status(&app.status_shown());
    soundcraft_model::truncate_chars(&mut name, soundcraft_model::MAX_NAME_CHARS);
    let left = crate::localized_format!("{} · {} Hz · {} · {} · {}", name, s.sample_rate.hz(), depth, tracks, status);
    let undo = app.engine.undo_label().map_or(String::new(), |l| crate::localized_format!("Undo {l}", l = crate::localization::text(l)));
    let right = status_right(undo, app.ui.show_frame_time, app.frame_ms);
    let right = ui.painter().layout_no_wrap(right, regular(11.0), t.text_dim);
    let left = ui.painter().layout(left, regular(11.0), t.text_dim, (ui.available_width() - right.size().x - 40.0).max(80.0));
    let height = (left.size().y + 8.0).max(22.0);
    egui::Panel::bottom("edit_status").exact_size(height).frame(egui::Frame::NONE.fill(t.toolbar_bg)).show(ui, |ui| {
        let r = ui.max_rect();
        window_drag_area(ui, r);
        let left_pos = pos2(r.min.x + 10.0, r.center().y - left.size().y / 2.0);
        // Other controls announce their own messages. Avoid speaking them again in this live region.
        #[cfg(any(unix, windows))]
        if app.engine.media_catalog.enabled {
            let status = ui.interact(r, ui.scope_id().with("media_scan_status"), egui::Sense::hover());
            ui.ctx().accesskit_node_builder(status.id, |node| {
                node.set_role(egui::accesskit::Role::Status);
                if app.media.announcement == app.ui.status {
                    node.set_label(app.media.announcement.clone());
                }
                node.set_live(egui::accesskit::Live::Polite);
            });
        }
        if !status.is_empty() {
            let id = ui.scope_id().with("status_message");
            let ctx = ui.ctx();
            ctx.register_accesskit_parent(id, ui.unique_id());
            let bounds = Rect::from_min_size(left_pos, left.size());
            let _ = ctx.accesskit_node_builder(id, |node| {
                node.set_role(egui::accesskit::Role::Label);
                node.set_value(status.clone());
                node.set_bounds(egui::accesskit::Rect::new(bounds.min.x as f64, bounds.min.y as f64, bounds.max.x as f64, bounds.max.y as f64));
            });
        }
        ui.painter().galley(left_pos, left, t.text_dim);
        ui.painter().galley(pos2(r.max.x - 10.0 - right.size().x, r.center().y - right.size().y / 2.0), right, t.text_dim);
    });
}

/// On macOS a press-and-drag on `rect` moves the window, as the title bar does. The status bar only paints text, so all
/// of it drags. It is no widget and takes no press, so a finger that lands on it holds nothing: a primary drag that
/// began on it, with nothing shown over it, is handed to the system.
fn window_drag_area(ui: &Ui, rect: Rect) {
    if !cfg!(target_os = "macos") {
        return;
    }
    let ctx = ui.ctx();
    let origin = ctx.input(|i| {
        (i.pointer.button_down(egui::PointerButton::Primary) && i.pointer.is_decidedly_dragging()).then(|| i.pointer.press_origin()).flatten()
    });
    let dragging = origin.is_some_and(|at| rect.contains(at) && ctx.layer_id_at(at) == Some(ui.layer_id())) && !ctx.egui_is_using_pointer();
    // Once for each drag: the system moves the window from there.
    let was = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(ui.scope_id().with("window_drag")), dragging));
    if dragging && !was {
        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
}

/// `status` cut to the length either window's status line shows, so a very long one (a summary of
/// many skipped tracks) isn't copied and laid out whole every frame.
pub(crate) fn capped_status(status: &str) -> String {
    let mut status = status.to_owned();
    soundcraft_model::truncate_chars(&mut status, 4 * soundcraft_model::MAX_NAME_CHARS);
    status
}

/// The Mix window's status line: `status`, capped as the Edit window's is ([`capped_status`]), laid
/// out on one paragraph (a line break in a file name doesn't start a new line), wrapped at `wrap`,
/// and at most `rows` lines, the rest cut off with an ellipsis.
pub(crate) fn status_galley(ui: &Ui, status: &str, wrap: f32, rows: usize) -> std::sync::Arc<egui::Galley> {
    let flat = capped_status(status).replace(['\r', '\n'], " ");
    let mut job = egui::text::LayoutJob::simple(flat, regular(11.0), Tokens::current().text_dim, wrap);
    job.wrap.max_rows = rows;
    job.wrap.overflow_character = Some('…');
    ui.painter().layout_job(job)
}

/// Paints the Mix window's status `galley` (from [`status_galley`]) with its left middle at `pos`,
/// labelled with the status, capped as it is drawn. A status cut short shows all of that on hover.
/// Screen readers hear a status a feature announces through `app::status_live_region`, not here,
/// so it isn't read twice.
pub(crate) fn status_line(app: &SoundApp, ui: &mut Ui, pos: Pos2, galley: std::sync::Arc<egui::Galley>) {
    let shown = Align2::LEFT_CENTER.anchor_size(pos, galley.size());
    let elided = galley.elided;
    ui.painter().galley(shown.min, galley, Tokens::current().text_dim);
    let mut said = ui.interact(shown, ui.scope_id().with("status"), egui::Sense::hover());
    let status = capped_status(&app.status_shown());
    if elided {
        said = said.on_hover_text(status.as_str());
    }
    said.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, status.as_str()));
}

pub(crate) fn main_area(app: &mut SoundApp, ui: &mut Ui) {
    let session = app.engine.session();
    let mut ruler_height_total = session.edit.rulers.iter().map(|ruler| ruler_height(ruler)).sum::<f32>();
    if session.edit.flag("view.ruler.tempo_editor") && session.edit.rulers.iter().any(|ruler| ruler == "tempo") {
        ruler_height_total += ruler_height("tempo_editor");
    }
    let full = ui.max_rect();
    let header = track_area(app, full).min.x - full.min.x;
    let minimum = vec2(header + 64.0, ruler_height_total + COLUMN_TITLES_H + 100.0);
    crate::docking::minimum_body(ui, minimum, |ui| main_area_content(app, ui));
}

/// The rulers shown, in order, with the tempo editor under the tempo ruler when it is open.
fn edit_rulers(s: &soundcraft_model::Session) -> Vec<String> {
    let mut rulers = s.edit.rulers.clone();
    if s.edit.flag("view.ruler.tempo_editor")
        && let Some(i) = rulers.iter().position(|r| r == "tempo")
    {
        rulers.insert(i + 1, "tempo_editor".into());
    }
    rulers
}

/// The track area inside the Edit window's body `full`: below the rulers and column titles, right of the track
/// headers and columns, above the horizontal scrollbar. Read from the session, so it follows rulers and columns a
/// command has just changed.
pub(crate) fn track_area(app: &SoundApp, full: Rect) -> Rect {
    let s = app.engine.session();
    let cols = edit_columns(s);
    let rulers_h = edit_rulers(s).iter().map(|r| ruler_height(r)).sum::<f32>() + 6.0 + COLUMN_TITLES_H;
    let hscroll_h = 14.0;
    let hw =
        layout::track_header_width_with_folders(s, app.ui.theme_adjustments.folder_indentation_and_spacing) + cols.iter().map(|c| c.3).sum::<f32>();
    Rect::from_min_max(pos2(full.min.x + hw, full.min.y + rulers_h), pos2(full.max.x - 12.0, full.max.y - hscroll_h))
}

/// Lay out the Edit window: rulers, track headers and lanes, empty-area selection, overlays and both scrollbars.
fn main_area_content(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let full = ui.max_rect();
    let rulers = edit_rulers(app.engine.session());
    let cols = edit_columns(app.engine.session());
    let tl = track_area(app, full);
    let header = Rect::from_min_max(full.min, pos2(tl.min.x, tl.max.y));
    let rulers_rect = Rect::from_min_max(pos2(full.min.x, full.min.y), pos2(full.max.x, tl.min.y));
    app.edit_layout.body = [full.min.x, full.min.y, full.max.x, full.max.y];
    app.file_drops.timeline(tl, ui.clip_rect());
    app.edit_layout.timeline = [tl.min.x, tl.min.y, tl.max.x, tl.max.y];
    follow_zoom_toggle(app);
    ui.painter().rect_filled(full, 0.0, t.window_bg);
    let held = app.edit_layout.press_view.is_some();
    app.edit_layout.note_press(ui, app.engine.session(), Rect::from_min_max(pos2(tl.min.x, rulers_rect.min.y), tl.max));
    if !held {
        show_stopped(app, ui);
    }
    scroll_and_zoom(app, ui, full, tl);
    // What waited for a release is dropped by a wheel that turns right after it.
    show_stopped(app, ui);
    follow_playhead(app, tl);
    draw_rulers(app, ui, rulers_rect, tl, &rulers);
    column_titles(ui, rulers_rect, tl.min.x, &cols, app.ui.insert_slots == crate::mix_window::InsertLayout::List);
    views_button(app, ui, rulers_rect);
    if let Some(id) = app.edit_scroll_into_view.take() {
        scroll_into_view(app, id, tl.height());
    }
    // Tracks.
    let folder_spacing = app.ui.theme_adjustments.folder_indentation_and_spacing;
    let (rows, content_h) = scroll::content_rows(&app.engine, folder_spacing);
    app.edit_layout.content_h = content_h;
    if !folder_spacing {
        app.edit_layout.scroll_by(0.0, tl.height());
    }
    let top = tl.min.y - app.edit_layout.scroll_y;
    app.edit_layout.rows.clear();
    for (t, offset, _) in rows {
        let y = top + offset;
        let h = track_height(&app.engine, t);
        app.edit_layout.rows.push((t.id.0, [full.min.x, y, tl.max.x, y + h]));
    }
    let y = top + content_h;
    let clip_rect = Rect::from_min_max(pos2(full.min.x, tl.min.y), pos2(full.max.x, tl.max.y));
    let grid_color = crate::look::grid_color_override(app, crate::look::chosen(app));
    let grid = clips::GridLines::new(app.engine.session(), tl, grid_color);
    let grid_revision = app.engine.revision;
    if let Some(values) = app.ui.waveform_appearance.appearance() {
        let painter = ui.painter().with_clip_rect(tl);
        let backdrop = values.timeline_background(t.window_bg);
        painter.rect_filled(tl, 0.0, backdrop);
        // Track lanes draw their own grid over this background.
        let empty = Rect::from_min_max(pos2(tl.min.x, y.max(tl.min.y)), tl.max);
        if empty.is_positive() {
            grid.draw(&painter, empty, &[], Some(values.grid(crate::look::uses_preset_grid(app))), backdrop, 1.0);
        }
    }
    app.edit_layout.marker_lines = overlay::MarkerLines::new(app.engine.session(), tl);
    app.edit_layout.marker_lines.draw(&ui.painter().with_clip_rect(tl), tl);
    let rows = app.edit_layout.rows.clone();
    for &(id, r) in &rows {
        let row = rect(r);
        if row.max.y >= clip_rect.min.y && row.min.y <= clip_rect.max.y {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(row));
            child.set_clip_rect(clip_rect);
            track_row(app, &mut child, TrackId(id), row, tl, &cols, &grid);
        }
    }
    // Each row's border crosses the gutter below it after the lines above were drawn, so the
    // gutters get them again; the lanes keep theirs under the clips.
    let gutters = ui.painter().with_clip_rect(tl);
    for (_, r) in &app.edit_layout.rows {
        app.edit_layout.marker_lines.draw(&gutters, Rect::from_min_max(pos2(tl.min.x, r[3]), pos2(tl.max.x, r[3] + 1.0)));
    }
    let scroll = (app.edit_layout.scroll_y, app.edit_layout.max_scroll_y(tl.height()));
    let bounds = Rect::from_min_max(clip_rect.min, tl.max);
    let gaps = rows.iter().map(|(id, r)| (TrackId(*id), r[1], r[3]));
    if let Some(offset) = crate::track_reorder::update(app, ui.ctx(), crate::track_reorder::View::Edit, bounds, gaps, scroll) {
        app.edit_layout.scroll_y = offset;
    }
    // Keep one consistent grid snapshot during this pass, then refresh after a row edits it.
    if app.engine.revision != grid_revision {
        ui.ctx().request_repaint();
    }
    // Below the tracks a click clears the selection and a double-click opens New Tracks.
    let empty = Rect::from_min_max(pos2(full.min.x, y.max(tl.min.y)), tl.max);
    if empty.height() > 4.0 {
        let resp = ui.interact(empty, ui.scope_id().with("empty"), Sense::CLICK);
        if resp.double_clicked() {
            let _ = crate::dialogs::open_or_refuse(app, "track.new");
        } else if resp.clicked() {
            let _ = app.run("edit.select_none", json!({}));
        }
    }
    overlay(app, ui, tl, Rect::from_min_max(pos2(tl.min.x, rulers_rect.min.y), tl.max));
    // An empty session offers the ways to start over the timeline.
    start_hint::show(app, ui, empty);
    let _ = header;
    // Horizontal scrollbar.
    let sb = Rect::from_min_max(pos2(tl.min.x, tl.max.y), pos2(tl.max.x, full.max.y));
    hscrollbar(app, ui, sb, tl);
    // Vertical scrollbar gutter.
    let vs = Rect::from_min_max(pos2(tl.max.x, tl.min.y), pos2(full.max.x, tl.max.y));
    ui.painter().rect_filled(vs, 0.0, t.panel_bg);
    if content_h > tl.height() {
        let frac = tl.height() / content_h;
        let off = app.edit_layout.scroll_y / content_h;
        let thumb = Rect::from_min_size(pos2(vs.min.x + 2.0, vs.min.y + vs.height() * off), vec2(vs.width() - 4.0, (vs.height() * frac).max(20.0)));
        let resp = ui.interact(vs, ui.scope_id().with("vscroll"), Sense::DRAG);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, crate::localization::text("Scroll the tracks")));
        ui.painter().rect_filled(thumb, 3.0, t.scroll_thumb(t.panel_bg, resp.hovered() || resp.dragged()));
        if resp.dragged() {
            scroll::pan_vertical(app, bar_drag(&resp).y / frac, tl.height());
        }
    }
}

#[cfg(test)]
mod tests;
