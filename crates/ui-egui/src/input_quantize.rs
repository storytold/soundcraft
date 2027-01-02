//! Input Quantize: the Edit toolbar's key with its menu, and the window behind Event › MIDI Operations › Input
//! Quantize. All of them set `event.input_quantize`, so agents and the command line can do the same.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::Tokens;
use crate::toolbar::keys;
use egui::{CornerRadius, Rect, Sense, Ui, pos2};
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
    let palette = app.toolbar_display_palette();
    let visuals = ui.visuals_mut();
    let panel_fill = visuals.window_fill();
    for widget in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active, &mut visuals.widgets.open] {
        let fill = palette.color(widget.weak_bg_fill);
        widget.fg_stroke.color = palette.ink_on(widget.fg_stroke.color, crate::theme::composite(fill, panel_fill));
        widget.weak_bg_fill = fill;
        widget.bg_fill = palette.color(widget.bg_fill);
    }
    let (ink, fill) = palette.pair(visuals.selection.stroke.color, visuals.selection.bg_fill);
    visuals.selection.stroke.color = ink;
    visuals.selection.bg_fill = fill;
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

/// The toolbar's key: a click switches Input Quantize, and a right-click or Shift+F10 opens its settings. Not craft-ui's
/// button, which reports no secondary click.
pub(crate) fn toolbar_key(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let on = is_on(app);
    let resp = ui.interact(r, ui.scope_id().with("input_quantize"), Sense::click());
    // What the key says leads its name, in every language.
    let name = format!("IQ, {}", crate::localization::text("Input Quantize"));
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, &name));
    let colours = Tokens::current().panel_keys;
    let face = if on { colours.on } else { app.toolbar_display_palette().key(colours.off) };
    let ink = keys::panel_face(ui.painter(), r, &resp, CornerRadius::ZERO, face);
    keys::panel_text(ui.painter(), r, "IQ", ink);
    let grid = grid_label(app.engine.session());
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(grid.as_str()));
    let resp = resp.on_hover_ui(|ui| {
        ui.caption(format!("{} ({grid})", crate::localization::text("Input Quantize")));
        ui.caption(crate::localization::text("Put MIDI notes on the grid as they are recorded"));
        ui.caption(crate::localization::text("Right-click or press Shift+F10 for the settings"));
    });
    menu(app, ui, &resp);
    if resp.clicked() {
        let _ = app.run(COMMAND, json!({"enabled": !on}));
    }
}

/// The settings under the toolbar's key `resp`.
fn menu(app: &mut SoundApp, ui: &Ui, resp: &egui::Response) {
    let ctx = ui.ctx().clone();
    let id = egui::Id::unique("input_quantize_menu");
    let mut shown = Shown::load(&ctx);
    let was_open = shown.open;
    ctx.accesskit_node_builder(resp.id, |node| node.set_expanded(was_open));
    let by_key = resp.has_focus() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if resp.secondary_clicked() || by_key {
        shown = Shown { open: !was_open, focus: !was_open && by_key, pass: 0 };
    }
    // A dialog over the toolbar gets the keyboard and its Escape to itself.
    if crate::framework::dialog_open(app, &ctx) {
        shown.open = false;
    }
    if shown.open {
        let popup = egui::Popup::from_response(resp)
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
            let outside = was_open && popup.response.clicked_elsewhere() && !resp.secondary_clicked();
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
