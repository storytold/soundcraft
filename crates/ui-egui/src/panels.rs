//! Side panels (Tracks, Groups, Clips) and floating windows.

use crate::SoundApp;
use crate::theme::{Tokens, bold, mono, regular, rgb};
use egui::{Align2, Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_model::{ClipId, SourceId};

mod about;
mod cleanq_editor;
mod clips;
mod color_palette;
mod convolution_display;
mod convolution_panel;
mod delay_panel;
mod dynamics_panel;
mod eq_graph;
mod eq_panel;
mod eq_strip;
pub(crate) mod escape;
mod history;
pub(crate) mod io_listen_paths;
pub(crate) mod keyboard_shortcuts;
pub(crate) mod list_focus;
mod list_search;
pub(crate) mod lost_output;
mod memory;
mod plugin_controls;
pub(crate) mod plugin_dock;
pub(crate) mod plugin_header;
pub(crate) mod plugin_native;
mod plugin_view;
mod plugins;
mod reverb_panel;
pub(crate) use plugins::{
    preset_dir, preset_file, preset_folder_ok, preset_name, preset_names, recallable, rename_preset, save_preset_as, typed_preset_name,
};
mod step_grid;
pub(crate) use step_grid::{VELOCITY_GESTURE, has_keyboard as step_grid_has_keyboard};
mod tracks;
mod transport;

use about::{about, session_info};
pub use clips::clip_list;
pub(crate) use clips::switch_clip_list_kind;
pub use color_palette::PaletteTarget;
pub(crate) use color_palette::{retarget as palette_retarget, target_color as palette_target_color};
pub(crate) use history::undo_history;
pub(crate) use memory::memory_locations;
pub(crate) use midi_editor::{fret_has_keyboard, roll_has_keyboard};
use plugins::plugin_windows;
pub(crate) use plugins::{has_displays, has_skins, plugin_window_has_keyboard};
pub use tracks::tracks_and_groups;
use transport::{big_counter, transport_window};
pub(crate) use workspace::has_keyboard as workspace_list_has_keyboard;

pub mod extra_windows;
pub mod impulse_window;
pub(crate) mod look_window;
pub(crate) mod loopback;
pub mod midi_editor;
pub(crate) mod midi_keyboard_keys;
pub(crate) mod more_outputs;
pub mod sampler_window;
pub mod score_editor;
pub mod tuner;
pub mod video_window;
pub mod windows;
pub mod workspace;

fn panel_header(ui: &mut Ui, title: &str) {
    panel_header_before(ui, title, f32::INFINITY);
}

/// [`panel_header`] with its title cut short with an ellipsis where it would run past `right`, the left edge of the
/// header's own buttons.
fn panel_header_before(ui: &mut Ui, title: &str, right: f32) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, t.panel_bg2);
    let left = r.min.x + 8.0;
    let mut job = egui::text::LayoutJob::simple(crate::localization::text(title).to_owned(), bold(11.5), t.header_text, (right - left).max(0.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(Align2::LEFT_CENTER.anchor_size(pos2(left, r.center().y), galley.size()).min, galley, t.header_text);
    ui.painter().line_segment([pos2(r.min.x, r.max.y), pos2(r.max.x, r.max.y)], Stroke::new(1.0, t.border));
}

/// Apply a pending gutter page/drag target to the next frame's `ScrollArea`. `State::offset` is
/// private in egui 0.37, so the target cannot be written directly; it is applied here before layout.
fn with_pending_offset(area: egui::ScrollArea, ui: &Ui, salt: &str) -> egui::ScrollArea {
    // Match `ScrollArea` exactly: it hashes an `IdSalt` into the persistent id.
    let id = ui.make_persistent_id(egui::IdSalt::new(salt));
    let pending = ui.ctx().memory_mut(|m| m.data.remove_temp::<f32>(id.with("gutter_target")));
    match pending {
        Some(y) => area.vertical_scroll_offset(y),
        None => area,
    }
}

/// A list's scroll thumb in the gutter beside it, when the list is longer than its space: drag it,
/// or click above or below it to page. The target applies on the next frame, because the public
/// `ScrollArea` API has no way to write the current pass's offset.
fn gutter_scroll<R>(ui: &Ui, gutter: Rect, out: &egui::scroll_area::ScrollAreaOutput<R>) {
    let t = Tokens::current();
    let (view, content) = (out.inner_rect.height(), out.content_size.y);
    if content <= view + 0.5 {
        return;
    }
    let bar = Rect::from_x_y_ranges(gutter.x_range(), out.inner_rect.y_range());
    let (max, h) = (content - view, (bar.height() * view / content).max(20.0));
    let offset = out.state.clamped_offset().y;
    let thumb = Rect::from_min_size(pos2(bar.min.x + 2.0, bar.min.y + (bar.height() - h) * offset / max), vec2(bar.width() - 4.0, h));
    let resp = ui.interact(bar, out.id.with("gutter"), Sense::click_and_drag());
    ui.painter().rect_filled(thumb, 3.0, t.scroll_thumb(t.list_gutter(), resp.hovered() || resp.dragged()));
    let to = if resp.dragged() {
        Some(offset + resp.drag_delta().y * max / (bar.height() - h).max(1.0))
    } else if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.clicked()) {
        let page = if p.y < thumb.min.y {
            -view
        } else if p.y > thumb.max.y {
            view
        } else {
            0.0
        };
        Some(offset + page)
    } else {
        None
    };
    if let Some(y) = to {
        ui.ctx().memory_mut(|m| m.data.insert_temp(out.id.with("gutter_target"), y.clamp(0.0, max)));
        ui.ctx().request_repaint();
    }
}

/// Floating windows. Escape closes the topmost of them ([`escape`]).
pub fn floating(app: &mut SoundApp, ctx: &egui::Context) {
    escape::begin(app, ctx);
    transport_window(app, ctx);
    big_counter(app, ctx);
    plugin_windows(app, ctx);
    crate::skin::let_go(ctx);
    crate::mix_window::send_window(app, ctx);
    crate::mix_window::output_window(app, ctx);
    about(app, ctx);
    session_info(app, ctx);
}

/// End of the pass, after every window that can hold a text field has drawn: records whether a menu or a text
/// field holds the keyboard, so the next pass leaves its Escape to them.
pub(crate) fn floating_end(ctx: &egui::Context) {
    escape::end(ctx);
}

/// After a floating window's `show` outside this module: closes it on this pass's Escape when it is on top.
pub(crate) fn escape_window<R>(ctx: &egui::Context, shown: &Option<egui::InnerResponse<R>>, open: &mut bool) {
    escape::window(ctx, shown, open);
}
