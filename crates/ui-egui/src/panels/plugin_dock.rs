//! A hosted plugin's window: SoundCraft's two rows and the plugin's own editor under them, in one OS window
//! (#2689). The rows are an egui viewport, and the plugin host puts the editor's window inside it
//! ([`soundcraft_dsp::Dock`]). Where the system can't do that ([`crate::Services::native_window`]), the editor keeps
//! a window of its own.

use super::plugin_header::{self, Header, LIST, ROW};
use super::{SoundApp, Tokens};
use crate::plugin_windows::Slot;
use egui::{Rect, Sense, ViewportCommand, ViewportId, pos2, vec2};
use soundcraft_dsp::Dock;
use std::collections::HashMap;

/// Narrower than this the rows have no room for the presets; a smaller editor stands in the middle.
const MIN_WIDTH: f32 = 340.0;
/// What a window shows of itself around an editor that takes other sizes, to be dragged by.
const BORDER: f32 = 5.0;
/// The size of a window whose editor hasn't said one yet.
const OPENING: egui::Vec2 = vec2(560.0, 360.0);
/// Frames an editor waits for its window. Then it opens in one of its own rather than not at all.
const PATIENCE: u8 = 30;

#[derive(Default)]
pub(crate) struct Docks {
    /// Editors to open once their window is there, and the frames each has waited.
    waiting: Vec<(Slot, u8)>,
    windows: HashMap<Slot, Window>,
}

#[derive(Default)]
struct Window {
    /// Where it opened.
    start: Option<egui::Pos2>,
    /// Where it is, and the size it had when the editor was last offered one.
    outer: Option<Rect>,
    inner: egui::Vec2,
    /// The plugin whose editor was last in it, that editor's size in pixels, and whether it takes others. The window
    /// stays like that while the plugin gets a new instance, for A/B or a preset.
    last: Option<(&'static str, egui::Vec2, bool)>,
    /// What covered the editor, in the window's points.
    covered: Vec<Rect>,
}

impl Docks {
    /// Opens `at`'s editor when its window is next drawn.
    pub(crate) fn wants(&mut self, at: Slot) {
        if !self.waits(at) {
            self.waiting.push((at, 0));
        }
    }

    pub(crate) fn waits(&self, at: Slot) -> bool {
        self.waiting.iter().any(|(slot, _)| *slot == at)
    }

    /// `at` no longer has a window.
    pub(crate) fn left(&mut self, at: Slot) {
        self.waiting.retain(|(slot, _)| *slot != at);
    }
}

fn viewport(at: Slot) -> ViewportId {
    ViewportId::from_hash_of(("soundcraft.plugin", at.0.0, at.1))
}

/// Whether `id` is the window of a plugin whose own editor is in it.
pub(super) fn is_window(app: &SoundApp, id: ViewportId) -> bool {
    app.ui.plugin_windows.iter().any(|&at| viewport(at) == id)
}

/// Whether `at`'s window has the plugin's own editor in it, or is about to.
pub(super) fn shows(app: &SoundApp, at: Slot) -> bool {
    app.services.native_window.is_some()
        && (app.plugin_docks.waits(at) || app.reopens(at) || app.player().is_some_and(|p| p.docked_editor(at.0, at.1).is_some()))
}

/// Draws the window of `head`'s plugin. Whether it was closed.
pub(super) fn window(app: &mut SoundApp, ctx: &egui::Context, head: &Header<'_>) -> bool {
    let at = head.at;
    let id = viewport(at);
    let mut state = app.plugin_docks.windows.remove(&at).unwrap_or_default();
    // An instrument has no presets of its own, so no second row.
    let rows = if at.1 == soundcraft_mix::INSTRUMENT_SLOT { ROW } else { 2.0 * ROW };
    let list = if rows > ROW && app.plugin_header.shows_list(at) { LIST } else { 0.0 };
    let docked = app.player().and_then(|p| p.docked_editor(at.0, at.1));
    if let Some(d) = docked {
        state.last = Some((head.info.id, vec2(d.width as f32, d.height as f32), d.resizable));
    }
    let last = state.last.filter(|(plugin, ..)| *plugin == head.info.id);
    let border = if last.is_some_and(|(.., resizable)| resizable) { BORDER } else { 0.0 };
    // The window can be on a screen with another scale than the main one's.
    let scale = ctx.input_for(id, |i| i.pixels_per_point());
    let editor = last.map_or(OPENING, |(_, size, _)| size / scale);
    let size = vec2(list + editor.x.max(MIN_WIDTH) + border, rows + editor.y + border);
    let replaced = app.ui.plugin_window_focus.replaced.take_if(|(new, _)| *new == at).map(|(_, old)| old);
    let start = *state.start.get_or_insert_with(|| {
        let stood = replaced.and_then(|old| app.plugin_docks.windows.get(&old)?.outer);
        let main = ctx.input(|i| i.viewport().inner_rect).map_or(egui::Vec2::ZERO, |r| r.min.to_vec2());
        let first = Rect::from_min_size(pos2((ctx.content_rect().width() - size.x - 40.0).max(24.0), 120.0), size);
        stood.map_or_else(|| super::plugins::clear_of_slot_panel(ctx, first) + main, |r| r.min)
    });
    let title = soundcraft_dsp::editor_title(head.info.name, app.engine.session().track(at.0).map(|t| t.name.as_str()));
    let builder = crate::os_window::builder()
        .with_title(title)
        // The first row is the window's title bar.
        .with_decorations(false)
        .with_resizable(border > 0.0)
        .with_taskbar(false)
        .with_position(start)
        .with_inner_size(size)
        // It stays in front of the main window, where SoundCraft asks its questions. Nor is there anything to see
        // before the editor is in.
        .with_visible(last.is_some() && !crate::framework::question_open(app, ctx));
    let focus = docked.is_some() && app.ui.plugin_window_focus.into == Some(at);
    let mut closed = false;
    ctx.show_viewport_immediate(id, builder, |ui, _| {
        ui.set_style(ui.ctx().global_style());
        let menu_open = crate::framework::any_popup_open(ui.ctx());
        // As in the Video window: the session's shortcuts work here too, and what the main window found of its own
        // keyboard focus stays as it was.
        crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
        let main_focus = (app.dialogs.focus_elsewhere, app.dialogs.focus_before);
        crate::shortcuts::handle(app, ui.ctx());
        (app.dialogs.focus_elsewhere, app.dialogs.focus_before) = main_focus;
        app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
        if focus {
            ui.ctx().send_viewport_cmd(ViewportCommand::Focus);
        }
        let whole = ui.ctx().content_rect();
        ui.painter().rect_filled(whole, 0.0, Tokens::current().panel_bg);
        // Under the rows' controls: what misses them moves the window.
        let title = ui.interact(whole.with_max_y(whole.top() + rows), ui.scope_id().with("move"), Sense::DRAG);
        if pulled(&title) {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        let mut popups = Vec::new();
        ui.spacing_mut().item_spacing.y = 0.0;
        closed = plugin_header::title_row(app, ui, head, &mut popups, |app, ui| super::plugins::keep_toggle(app, ui, at, focus));
        if rows > ROW {
            plugin_header::tool_row(app, ui, head, &mut popups);
        }
        if list > 0.0 {
            plugin_header::preset_list(
                app,
                ui,
                head,
                Rect::from_min_max(pos2(whole.left(), whole.top() + rows), pos2(whole.left() + list, whole.bottom())),
            );
        }
        if border > 0.0 {
            resize_edges(ui, whole);
        }
        app.text_focused_in_other_window |= ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
        let inside = ui.ctx().input(|i| i.focused);
        closed |= ui.ctx().input(|i| i.viewport().close_requested());
        closed |= inside && !menu_open && crate::framework::escape_pressed(ui.ctx());
        state.covered = ui.ctx().memory(|m| {
            let over = m.areas().visible_layer_ids().into_iter().filter(|layer| layer.order > egui::Order::Middle);
            over.filter_map(|layer| m.area_rect(layer.id)).filter(|r| r.is_positive()).collect()
        });
        state.outer = ui.ctx().input(|i| i.viewport().outer_rect).or(state.outer);
        // Another size than the editor's: the user dragged the window, or the system gave it less room. The editor
        // gets the offer once, and the window then follows what it settled on.
        let inner = whole.size();
        if border > 0.0 && (inner - state.inner).abs().max_elem() > 1.0 && (inner - size).abs().max_elem() > 1.5 && title.ctx.cumulative_pass_nr() > 1
        {
            let room = ((inner - vec2(list + border, rows + border)).max(vec2(80.0, 40.0)) * scale).round();
            if let Some(p) = app.player() {
                p.resize_docked_editor(at.0, at.1, room.x as u32, room.y as u32);
            }
        }
        state.inner = inner;
    });
    if focus {
        app.ui.plugin_window_focus.into = None;
    }
    // The editor stands under the rows, right of the list, in the middle of a wider window.
    let left = list + ((size.x - list - border - editor.x) / 2.0).max(0.0);
    let corner = (vec2(left, rows) * scale).round();
    let covered = std::mem::take(&mut state.covered).into_iter().map(|r| {
        let (min, max) = (r.min.to_vec2() * scale - corner, r.max.to_vec2() * scale - corner);
        [min.x.floor() as i32, min.y.floor() as i32, max.x.ceil() as i32, max.y.ceil() as i32]
    });
    let mut covered: Vec<_> = covered.filter(|r| r[3] > 0).collect();
    covered.sort_unstable();
    app.plugin_docks.windows.insert(at, state);
    let place = app.services.native_window.as_ref().and_then(|find| {
        let owner = find(ViewportId::ROOT).unwrap_or(0);
        Some(Dock { window: find(id)?, owner, x: corner.x as i32, y: corner.y as i32, covered })
    });
    if closed {
        return true;
    }
    let Some(p) = &app.player else { return false };
    if place.is_some() {
        p.dock_editor(at.0, at.1, place.as_ref());
    }
    let Some(waits) = app.plugin_docks.waiting.iter_mut().find(|(slot, _)| *slot == at) else { return false };
    waits.1 += 1;
    if place.is_some() || waits.1 > PATIENCE {
        if place.is_none() {
            p.dock_editor(at.0, at.1, None);
        }
        let opened = p.open_editor(at.0, at.1);
        app.plugin_docks.left(at);
        if let Err(e) = opened {
            app.ui.say(format!("{}: {}", head.info.name, crate::localization::error_text(&e)));
        }
    }
    ctx.request_repaint();
    false
}

/// Whether a drag of `part` begins in this frame. A press alone doesn't count: a click that is over before the system
/// takes the window would leave it hanging on the pointer.
fn pulled(part: &egui::Response) -> bool {
    let pulling = part.dragged() && part.ctx.input(|i| i.pointer.is_decidedly_dragging());
    let was = part.ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default::<bool>(part.id), pulling));
    pulling && !was
}

/// The edges of a window without a frame, which resize it.
fn resize_edges(ui: &egui::Ui, whole: Rect) {
    use egui::{CursorIcon, ResizeDirection};
    let inner = whole.shrink(BORDER);
    let edges = [
        (whole.with_min_x(inner.right()), CursorIcon::ResizeHorizontal, ResizeDirection::East),
        (whole.with_min_y(inner.bottom()), CursorIcon::ResizeVertical, ResizeDirection::South),
        (Rect::from_min_max(whole.max - vec2(3.0, 3.0) * BORDER, whole.max), CursorIcon::ResizeNwSe, ResizeDirection::SouthEast),
    ];
    for (rect, cursor, direction) in edges {
        let edge = ui.interact(rect, ui.scope_id().with(("edge", cursor as u8)), Sense::DRAG).on_hover_cursor(cursor);
        if pulled(&edge) {
            ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}
