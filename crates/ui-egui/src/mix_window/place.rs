//! Where the Mix window is: in the main window, or detached in a window of its own, on a second monitor if there is one, and
//! full screen there. A bar over the strips has the buttons for it. The place and the size it was left at are kept.

use crate::SoundApp;
use crate::localization::text;
use crate::panels::video_window::{placing_scale, reachable_place, remembered_rect};
use crate::theme::Tokens;
use crate::widgets::icon_button;
use egui::{Rect, Sense, Ui, Vec2, ViewportCommand, vec2};
use serde_json::{Value, json};

const BAR_H: f32 = 34.0;
/// The buttons at its start.
const SWITCH: Vec2 = vec2(40.0, 28.0);
/// How many passes full screen waits to know which monitor the window is on, when no one tells.
const PATIENCE: u32 = 30;

/// What the detached window needs while it is there.
#[derive(Debug, Default)]
pub(crate) struct Place {
    /// Where it opened, `[x, y, width, height]` in points: kept while it is open, so that the builder never moves a window
    /// the user is dragging.
    start: Option<Option<[f32; 4]>>,
    /// Full screen as the OS last reported it, to tell its own change from ours.
    seen_full: Option<bool>,
    /// It is on a connected monitor, or was put on one.
    settled: bool,
    passes: u32,
    monitors: Option<Vec<Rect>>,
}

impl Place {
    /// Whether the desktop app should say where the monitors are.
    pub(crate) fn wants_monitors(app: &SoundApp) -> bool {
        app.ui.mix_separate && !app.mix_place.settled
    }

    pub(crate) fn set_monitors(&mut self, monitors: &[Rect]) {
        self.monitors = Some(monitors.to_vec());
    }
}

/// The window as it is asked for in this pass.
pub(super) fn builder(app: &mut SoundApp, title: String) -> egui::ViewportBuilder {
    let start = *app.mix_place.start.get_or_insert(app.ui.mix_window_rect);
    let mut b = crate::os_window::builder()
        .with_title(title)
        .with_min_inner_size([480.0, 320.0])
        .with_inner_size(start.map_or([1100.0, 720.0], |r| [r[2], r[3]]))
        // Full screen fills the monitor the window is on, so it goes to its own first.
        .with_fullscreen(app.ui.mix_fullscreen && app.mix_place.settled);
    if let Some([x, y, ..]) = start {
        b = b.with_position([x, y]);
    }
    b
}

/// Follows the detached window: its place, and full screen left or entered from the OS or with Escape and F11.
pub(super) fn follow(app: &mut SoundApp, ctx: &egui::Context) {
    let (full, outer, inner, size) = ctx.input(|i| {
        let v = i.viewport();
        (v.fullscreen, v.outer_rect, v.inner_rect, v.monitor_size)
    });
    let place = &mut app.mix_place;
    if place.settled && full.is_some() && full != place.seen_full {
        if let (Some(now), Some(_)) = (full, place.seen_full) {
            app.ui.mix_fullscreen = now;
        }
        place.seen_full = full;
    }
    if app.ui.mix_fullscreen && !ctx.text_edit_focused() && crate::framework::take_escape(ctx) {
        app.ui.mix_fullscreen = false;
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11)) {
        app.ui.mix_fullscreen = !app.ui.mix_fullscreen;
    }
    if !place.settled {
        settle(place, ctx, outer);
        ctx.request_repaint();
        return;
    }
    // Neither full screen nor as large as the monitor is a place to go back to.
    let fills = |inner: Rect| size.is_some_and(|m| inner.width() >= m.x - 1.0 && inner.height() >= m.y - 1.0);
    if !app.ui.mix_fullscreen
        && full != Some(true)
        && let (Some(outer), Some(inner)) = (outer, inner)
        && !fills(inner)
        && let Some(rect) = remembered_rect(outer, inner)
    {
        app.ui.mix_window_rect = Some(rect);
    }
}

/// Puts the window, just opened, where it can be seen: the first time on a monitor the main window isn't on, filling it, if there
/// is one; later where it was left, unless that monitor is gone.
fn settle(place: &mut Place, ctx: &egui::Context, outer: Option<Rect>) {
    place.passes += 1;
    let Some(monitors) = place.monitors.take() else {
        // Not told: it stays where the OS put it.
        place.settled = place.passes > PATIENCE;
        return;
    };
    let zoom = ctx.zoom_factor();
    let (scale, main) = ctx.input(|i| {
        let main = i.raw.viewports.get(&egui::ViewportId::ROOT).and_then(|v| v.outer_rect.map(|r| r * placing_scale(v, zoom)));
        (placing_scale(i.viewport(), zoom), main)
    });
    // No place: the OS doesn't tell where windows are (Wayland), and doesn't let them be put anywhere either.
    let Some(outer) = outer else {
        place.settled = place.passes > PATIENCE;
        return;
    };
    place.settled = true;
    if place.start.flatten().is_none() {
        if let Some(other) = other_monitor(&monitors, main) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition((other.min + Vec2::splat(40.0 * scale)) / scale));
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
    } else if let Some(to) = reachable_place(outer * scale, scale, &monitors, main.map(|m| m.min + Vec2::splat(40.0 * scale))) {
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(to / scale));
    }
}

/// The largest monitor that the main window is not on: most of it is on another.
fn other_monitor(monitors: &[Rect], main: Option<Rect>) -> Option<Rect> {
    let main = main?;
    let area = |r: Rect| if r.is_positive() { r.area() } else { 0.0 };
    let its = monitors.iter().copied().max_by(|a, b| area(a.intersect(main)).total_cmp(&area(b.intersect(main))))?;
    monitors.iter().copied().filter(|m| *m != its).max_by(|a, b| area(*a).total_cmp(&area(*b)))
}

/// Detaches the Mix window or puts it back.
pub(crate) fn detach(app: &mut SoundApp, on: bool) {
    if on == app.ui.mix_separate {
        return;
    }
    app.mix_place = Place::default();
    if on {
        app.ui.mix_separate = true;
        super::bring_forward(app, crate::MainWindow::Mix);
    } else {
        app.ui.mix_fullscreen = false;
        super::separate_closed(app);
    }
}

/// `window.mix_fullscreen`: `{value?}` fills the monitor with the Mix window, detached first if it isn't.
pub(crate) fn fullscreen(app: &mut SoundApp, p: &Value) -> Value {
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!(app.ui.mix_separate && app.ui.mix_fullscreen));
    if on {
        detach(app, true);
    }
    app.ui.mix_fullscreen = on;
    json!({"value": on})
}

/// The bar over the strips: detach or put back, and full screen in the corner. A double-click on it does what the button in the
/// corner does.
pub(super) fn bar(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let detached = app.ui.mix_separate;
    let frame = egui::Frame::NONE.fill(t.toolbar_bg).inner_margin(egui::Margin::symmetric(6, 3));
    egui::Panel::top("mix_bar").exact_size(BAR_H).frame(frame).show(ui, |ui| {
        let all = ui.interact(ui.max_rect(), ui.scope_id().with("mix_bar"), Sense::CLICK);
        // Its own room in the row, which the buttons at the other end keep as well.
        let mut start = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let name = crate::keymap::tip("Edit window (Cmd+=)", "window.toggle_mix_edit", ui.ctx().os().is_mac());
        if icon_button(&mut start, SWITCH, "edit_window", false, &name).clicked() {
            let _ = app.run("window.edit", json!({}));
        }
        super::rows::button(app, &mut start, SWITCH);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Where every window is drawn inside the main one there is no other monitor to fill.
            if !ui.ctx().embed_viewports() {
                let full = detached && app.ui.mix_fullscreen;
                let (icon, tip) = if full {
                    ("full_screen_exit", "Leave full screen (Esc)")
                } else if detached {
                    ("full_screen", "Fill this monitor with the Mix window (F11)")
                } else {
                    ("full_screen", "Detach the Mix window and fill the monitor with it: the second one, if there is one")
                };
                if icon_button(ui, vec2(24.0, 20.0), icon, full, text(tip)).clicked() || all.double_clicked() {
                    let _ = app.run("window.mix_fullscreen", json!({}));
                }
            }
            let (icon, label, tip) = if detached {
                ("attach", "Reattach", "Puts the Mix window back into the main window")
            } else {
                (
                    "detach",
                    "Detach",
                    "Opens the Mix window in a window of its own, to drag to another monitor; it goes there by itself the first time",
                )
            };
            let mut clicked = ui.button(text(label)).on_hover_text(text(tip)).clicked();
            clicked |= icon_button(ui, vec2(24.0, 20.0), icon, false, text(tip)).clicked();
            if clicked {
                let _ = app.run("window.mix_separate", json!({"value": !detached}));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    #[test]
    fn the_other_monitor_is_the_one_without_the_main_window() {
        let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(x, y), vec2(w, h));
        let (left, right) = (at(0.0, 0.0, 1920.0, 1080.0), at(1920.0, 0.0, 2560.0, 1440.0));
        assert_eq!(other_monitor(&[left, right], Some(at(-8.0, -8.0, 1936.0, 1096.0))), Some(right), "maximized, it sticks out a little");
        assert_eq!(other_monitor(&[left, right], Some(at(2000.0, 50.0, 1000.0, 800.0))), Some(left));
        assert_eq!(other_monitor(&[left], Some(at(10.0, 10.0, 900.0, 800.0))), None);
        assert_eq!(other_monitor(&[left, right], None), None);
    }
}
