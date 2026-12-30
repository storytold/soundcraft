//! Grips at the top of the clip's two ends that trim or extend the clip being edited, by dragging or, with the keyboard
//! on one, by a grid step with the left and right arrow keys. On a clip shown whole they are in the roll's top corners;
//! zoomed in, an end that is scrolled out of the roll has no grip until it is back in view.

use super::{Roll, target_clip};
use crate::SoundApp;
use egui::{PointerButton, Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_model::ClipId;

const GRIP: egui::Vec2 = vec2(9.0, 18.0);

/// Where a grip dragged `dx` points from `edge` lands, in note ticks: whole grid steps, and never
/// past the other end of the clip. `None` if it has not moved a step, even on a clip shorter than
/// the grid.
fn dragged_to(g: &Roll<'_>, start: bool, dx: f32) -> Option<i64> {
    let by = g.snap(dx / g.px_per_tick.max(f32::EPSILON));
    (by != 0).then(|| landing(by, start, g.len_ticks, g.grid_ticks))
}

fn landing(by: i64, start: bool, len: i64, grid: i64) -> i64 {
    // Never longer than the clip, or dragging inward on a short one would extend it.
    let step = grid.min(len).max(1);
    if start { by.min(len - step) } else { (len + by).max(step) }
}

/// How many grid steps the left and right arrow keys move the grip `id` while it has the keyboard, and a screen reader
/// at any time. `None` for a grip that gets neither.
fn key_steps(ui: &Ui, id: egui::Id) -> Option<i64> {
    use egui::accesskit::Action;
    let focused = ui.memory(|m| m.has_focus(id));
    if focused {
        let arrows = egui::EventFilter { horizontal_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, arrows));
    }
    ui.input_mut(|i| {
        let mut steps = i.num_accesskit_action_requests(id, Action::Increment) as i64 - i.num_accesskit_action_requests(id, Action::Decrement) as i64;
        if focused {
            steps += i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) as i64;
            steps -= i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) as i64;
        }
        (focused || steps != 0).then_some(steps)
    })
}

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId) {
    let color = crate::theme::Tokens::current().text;
    let ends = [
        (true, g.x_of(0), 1.0, crate::localization::text("Clip Start")),
        (false, g.x_at_tick(g.span_ticks), -1.0, crate::localization::text("Clip End")),
    ];
    for (start, end_x, inward, name) in ends {
        // Rounding can leave an end that is in view a hair outside.
        let x = end_x.clamp(g.roll.min.x, g.roll.max.x);
        if (end_x - x).abs() > 0.5 {
            continue;
        }
        let rect = Rect::from_two_pos(pos2(x, g.roll.min.y), pos2(x + inward * GRIP.x, g.roll.min.y + GRIP.y));
        let resp = ui.interact(rect, ui.scope_id().with(("clip-edge", cid.0, start)), Sense::drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, name));
        ui.ctx().accesskit_node_builder(resp.id, |n| {
            n.add_action(egui::accesskit::Action::Increment);
            n.add_action(egui::accesskit::Action::Decrement);
        });
        if let Some(to) = key_steps(ui, resp.id).and_then(|steps| {
            let by = g.grid_ticks.max(1).saturating_mul(steps);
            (steps != 0).then(|| landing(by, start, g.len_ticks, g.grid_ticks))
        }) {
            trim_in_view(app, cid, start, to);
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeHorizontal).on_hover_text(name);
        // A bracket facing into the clip, filled so it stays visible over notes.
        let painter = ui.painter();
        painter.rect_filled(rect, 1.0, color.gamma_multiply(if resp.hovered() || resp.dragged() { 0.35 } else { 0.18 }));
        if resp.has_focus() {
            crate::widgets::focus_ring(painter, rect);
        }
        let stroke = Stroke::new(2.0, color);
        painter.line_segment([rect.left_top(), rect.left_bottom()].map(|p| pos2(x + inward, p.y)), stroke);
        for y in [rect.min.y + 1.0, rect.max.y - 1.0] {
            painter.line_segment([pos2(x + inward, y), pos2(x + inward * 6.0, y)], stroke);
        }
        if resp.dragged_by(PointerButton::Primary)
            && let Some(delta) = resp.total_drag_delta()
        {
            if crate::framework::escape_pressed(ui.ctx()) {
                app.midi.edge_drag = None;
                ui.ctx().stop_dragging();
            } else {
                app.midi.edge_drag = dragged_to(g, start, delta.x).map(|to| (start, to));
                if let Some((_, to)) = app.midi.edge_drag {
                    // Past the roll's edge the line is not drawn, but the drag still counts.
                    let at = g.x_of(to);
                    painter.with_clip_rect(g.roll).line_segment([pos2(at, g.roll.min.y), pos2(at, g.roll.max.y)], Stroke::new(1.0, color));
                }
            }
        }
        // Only a release seen by the grip commits: a drag left over from a hidden editor does not.
        if resp.drag_stopped_by(PointerButton::Primary)
            && let Some((end, to)) = app.midi.edge_drag.take()
            && end == start
            && !crate::framework::escape_pressed(ui.ctx())
        {
            trim_in_view(app, cid, end, to);
        }
    }
}

/// [`trim`], keeping that end on screen: zoomed in, the clip's new length moves it, and a grip that
/// went out of view would lose the keyboard.
fn trim_in_view(app: &mut SoundApp, cid: ClipId, start: bool, to: i64) {
    trim(app, cid, start, to);
    // Past the last place the view can start, which it is held to.
    let _ = app.run("ui.midi_view", json!({"left_tick": if start { 0 } else { to }}));
}

/// Move one end of the clip to note tick `to`.
pub(super) fn trim(app: &mut SoundApp, cid: ClipId, start: bool, to: i64) {
    let s = app.engine.session();
    let Some((_, clip)) = s.find_clip(cid) else { return };
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let sample = s.tempo.tick_to_samples(base.saturating_add(to).max(0), s.sample_rate);
    if sample == if start { clip.start } else { clip.end() } {
        return;
    }
    let params = if start { json!({"clip": cid.0, "start": sample}) } else { json!({"clip": cid.0, "end": sample}) };
    if app.run("edit.trim_clip", params).is_ok() {
        // The notes are counted from the clip's start, so the old selection may mean other notes.
        app.midi.selected.clear();
        if target_clip(app) != Some(cid) {
            let _ = app.run("edit.select", json!({"clips": [cid.0]}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_inward_drag_never_extends_a_clip_shorter_than_the_grid() {
        assert!(landing(240, true, 120, 240) >= 0);
        assert!(landing(-240, false, 120, 240) <= 120);
    }
}
