//! Input Quantize: the Edit toolbar's key with its menu, and the window behind Event › MIDI Operations › Input
//! Quantize. All of them set `event.input_quantize`, so agents and the command line can do the same.

use crate::theme::{Tokens, bold, mono};
use crate::widgets::key;
use crate::{SoundApp, icons};
use egui::{Align2, CornerRadius, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_model::Session;
use soundcraft_time::TICKS_PER_QUARTER;

const COMMAND: &str = "event.input_quantize";
/// The grids on offer: the command's name for each, and how many of them make a whole note.
const GRIDS: [(&str, i64); 10] =
    [("1/1", 1), ("1/2", 2), ("1/4", 4), ("1/4t", 6), ("1/8", 8), ("1/8t", 12), ("1/16", 16), ("1/16t", 24), ("1/32", 32), ("1/64", 64)];

fn grid_ticks(per_whole: i64) -> i64 {
    4 * TICKS_PER_QUARTER / per_whole
}

/// The grid in effect, by name, or in ticks when a command set one that is not on the list.
fn grid_label(s: &Session) -> String {
    // Within what the engine records with (`quantize_opts`): a longer grid shows as the one it is cut to.
    let ticks = s.edit.value("midi.input_quantize.grid_ticks", grid_ticks(16) as f64).clamp(1.0, (16 * TICKS_PER_QUARTER) as f64) as i64;
    GRIDS.iter().find(|g| grid_ticks(g.1) == ticks).map_or_else(|| crate::localized_format!("{n} ticks", n = ticks), |g| g.0.to_string())
}

fn is_on(app: &SoundApp) -> bool {
    app.engine.session().edit.flag("midi.input_quantize")
}

/// The switch, Grid, Strength and Swing. Returns the switch, which comes first, the Grid list's button, and whether that list was open.
fn settings(app: &mut SoundApp, ui: &mut Ui) -> (egui::Response, egui::Response, bool) {
    let (mut on, grid, mut strength, mut swing) = {
        let s = app.engine.session();
        // Rounded as the sliders show them, so that only an edit, and not opening the settings, changes the session.
        let value = |id: &str, default| s.edit.value(id, default).round().clamp(0.0, 100.0);
        (is_on(app), grid_label(s), value("midi.input_quantize.strength", 100.0), value("midi.input_quantize.swing", 0.0))
    };
    let switch = ui.checkbox(&mut on, crate::localization::text("Quantize MIDI as it is recorded"));
    if switch.changed() {
        let _ = app.run(COMMAND, json!({"enabled": on}));
    }
    let list = crate::widgets::value_box(egui::ComboBox::from_label(crate::localization::text("Grid"))).selected_text(&grid).show_ui(ui, |ui| {
        for (name, _) in GRIDS {
            if ui.selectable_label(grid == name, name).clicked() {
                let _ = app.run(COMMAND, json!({"grid": name}));
            }
        }
    });
    for (id, value, label) in [("strength", &mut strength, "Strength %"), ("swing", &mut swing, "Swing %")] {
        if crate::widgets::FineSlider::new(value, 0.0..=100.0).integer().text(crate::localization::text(label)).show(ui).changed() {
            let _ = app.run(COMMAND, json!({id: *value}));
        }
    }
    (switch, list.response, list.inner.is_some())
}

/// Event › MIDI Operations › Input Quantize.
pub fn window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_input_quantize;
    if !open {
        return;
    }
    let shown = egui::Window::new(crate::localization::text("Input Quantize"))
        .id(egui::Id::unique("Input Quantize"))
        .open(&mut open)
        .resizable(false)
        .default_width(300.0)
        .default_pos(pos2(420.0, 160.0))
        .show(ctx, |ui| {
            settings(app, ui);
            ui.label(
                egui::RichText::new(crate::localization::text("Applies to the next recording. Restore Performance brings back what you played."))
                    .small(),
            );
        });
    // Escape closes it like the other floating tool windows, when it is the topmost.
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_input_quantize = open;
}

/// The key's text and the width of the toolbar group around it.
fn group_width(ui: &Ui) -> f32 {
    let label = ui.painter().layout_no_wrap(crate::localization::text("Input Quantize").into(), bold(11.0), Tokens::current().text);
    label.size().x + 22.0
}

/// What the toolbar remembers between frames.
#[derive(Clone, Copy, Default)]
struct Shown {
    /// The menu is open.
    open: bool,
    /// The keyboard opened the menu, and its first control has not had the focus yet.
    focus: bool,
    /// The pass that last drew the toolbar group.
    pass: u64,
}

impl Shown {
    /// The menu's state, closed again if the toolbar was away in between, as in the Mix window.
    fn load(ctx: &egui::Context) -> Self {
        let shown = ctx.data(|d| d.get_temp::<Self>(egui::Id::unique("input_quantize_menu"))).unwrap_or_default();
        if shown.pass + 1 < ctx.cumulative_pass_nr() { Self::default() } else { shown }
    }
}

/// Whether the toolbar's menu was open when this pass drew it. egui's popup memory does not know it, so the floating
/// windows' Escape asks here, as it asks that memory about menus and lists.
pub(crate) fn menu_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Shown>(egui::Id::unique("input_quantize_menu")))
        .is_some_and(|shown| shown.open && shown.pass == ctx.cumulative_pass_nr())
}

/// Whether the group fits beside the rest of the toolbar (`others` wide) in a window `width` wide.
pub fn fits(ui: &Ui, others: f32, width: f32) -> bool {
    others + group_width(ui) + crate::toolbar::GAP <= width
}

/// Whether the toolbar shows the group even where it doesn't fit: while Input Quantize is on or its menu is open.
pub fn in_use(app: &SoundApp, ui: &Ui) -> bool {
    is_on(app) || Shown::load(ui.ctx()).open
}

fn focus_ring(ui: &Ui, resp: &egui::Response, t: &Tokens) {
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect.expand(1.0), 3.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
}

/// The toolbar group: a key that switches Input Quantize, and its grid, which opens the settings.
pub fn toolbar_group(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let on = is_on(app);
    let (r, _) = ui.allocate_exact_size(vec2(group_width(ui), 64.0), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(4), t.counter_bg, Stroke::new(1.0, t.counter_border), StrokeKind::Inside);

    let cell = Rect::from_min_max(pos2(r.min.x + 6.0, r.min.y + 8.0), pos2(r.max.x - 6.0, r.min.y + 26.0));
    let resp = ui.interact(cell, ui.scope_id().with("input_quantize"), Sense::click());
    let name = crate::localization::text("Input Quantize");
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, name));
    key(ui.painter(), cell, &resp, if on { t.mode_on } else { t.counter_off });
    ui.painter().text(cell.center(), Align2::CENTER_CENTER, name, bold(11.0), if on { t.mode_on_text } else { t.mode_off_text });
    focus_ring(ui, &resp, &t);
    if resp.on_hover_text(crate::localization::text("Put MIDI notes on the grid as they are recorded")).clicked() {
        let _ = app.run(COMMAND, json!({"enabled": !on}));
    }

    let cell = Rect::from_min_max(pos2(r.min.x + 6.0, r.min.y + 34.0), pos2(r.max.x - 4.0, r.min.y + 54.0));
    let resp = ui.interact(cell, ui.scope_id().with("input_quantize_grid"), Sense::click());
    let grid = grid_label(app.engine.session());
    ui.painter().text(pos2(cell.max.x - 14.0, cell.center().y), Align2::RIGHT_CENTER, &grid, mono(11.0), t.counter_text);
    icons::draw(ui.painter(), Rect::from_center_size(pos2(cell.max.x - 6.0, cell.center().y), vec2(10.0, 10.0)), "triangle_down", t.text_dim);
    focus_ring(ui, &resp, &t);
    menu(app, ui, resp, &grid);
}

/// The settings under the toolbar's grid value `resp`.
fn menu(app: &mut SoundApp, ui: &Ui, resp: egui::Response, grid: &str) {
    let ctx = ui.ctx().clone();
    let id = egui::Id::unique("input_quantize_menu");
    let mut shown = Shown::load(&ctx);
    let was_open = shown.open;
    let name = crate::localized_format!("{grid}, Input Quantize settings", grid = grid);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
    ctx.accesskit_node_builder(resp.id, |node| node.set_expanded(was_open));
    let resp = resp.on_hover_text(crate::localization::text("Input Quantize settings"));
    if resp.clicked() {
        let by_mouse = resp.clicked_by(egui::PointerButton::Primary);
        shown = Shown { open: !was_open, focus: !was_open && !by_mouse, pass: 0 };
    }
    // A dialog over the toolbar gets the keyboard and its Escape to itself.
    if crate::framework::dialog_open(app, &ctx) {
        shown.open = false;
    }
    if shown.open {
        let popup = egui::Popup::from_response(&resp)
            .id(id.with("popup"))
            .kind(egui::PopupKind::Popup)
            .width(260.0)
            .open_bool(&mut shown.open)
            .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
            .accessible_name(crate::localization::text("Input Quantize"))
            .show(|ui| settings(app, ui));
        if let Some(popup) = popup {
            let (switch, list, list_open) = popup.inner;
            if shown.focus && was_open {
                switch.request_focus();
                shown.focus = false;
            }
            let outside = was_open && popup.response.clicked_elsewhere() && !resp.clicked();
            // The Grid list is a popup of its own: a click in it, or Escape, closes the list and not this menu.
            if list_open {
                shown.open = true;
                // The list took the focus with it when it closed.
                if !egui::Popup::is_any_open(&ctx) && ctx.memory(|m| m.focused().is_none()) {
                    list.request_focus();
                }
            } else if !shown.open || crate::framework::escape_pressed(&ctx) {
                shown.open = false;
                resp.request_focus();
            } else if outside {
                shown.open = false;
            }
        }
        if shown.focus {
            ctx.request_repaint();
        }
    }
    shown.pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(id, shown));
}
