//! The piano roll's zoom: how wide a beat and how high a pitch's row is, and which part of the clip is in view.
//!
//! A clip opens whole. The wheel with Ctrl (Cmd on a Mac) zooms in time around the pointer, with Alt in pitch; with Shift, or
//! sideways, it scrolls. The buttons and the bar under the notes do the same.

use super::{ROW_H, TICKS_PER_QUARTER};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use egui::{Rect, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Value, json};

/// The height of the row with the scroll bar and the zoom buttons under the velocity lane, and the width of the close button.
pub(super) const BAR_H: f32 = 18.0;
pub(super) const CLOSE_W: f32 = 26.0;
/// The widest a quarter note gets, in points.
const WIDEST: f32 = 1600.0;
/// Of the size at which the whole clip fits: the narrowest, or [`NARROW`] points a quarter note if that is less, so that
/// there is room after a short clip.
const NARROWEST: f32 = 0.2;
const NARROW: f32 = 12.0;
const ROWS: std::ops::RangeInclusive<f32> = 5.0..=36.0;
/// A row in the editor's own window, to begin with.
const ROOMY: f32 = 14.0;
/// One press of a button.
const STEP: f32 = 1.4;

fn narrowest(fit: f32) -> f32 {
    (fit * NARROWEST).min(NARROW)
}

#[derive(Debug, Clone, Default)]
pub struct Zoom {
    /// Points a quarter note takes; `None` while the whole clip is shown, whatever the editor's width.
    quarter: Option<f32>,
    /// How far it is scrolled, in points.
    left: f32,
    /// A pitch's row over [`ROW_H`]; 0 is 1.
    rows: f32,
    /// The playhead was in view on the last frame.
    followed: bool,
}

impl Zoom {
    /// Keeps `per_tick` points a tick and `left` ticks out of view at the left, in a view `width` points wide of `len` ticks.
    pub(super) fn hold(&mut self, per_tick: f32, left: f64, (width, len): (f32, i64)) {
        self.quarter = Some(per_tick * TICKS_PER_QUARTER as f32);
        self.left = (left * f64::from(per_tick)) as f32;
        self.place(width, len);
    }

    pub(super) fn show_all(&mut self) {
        (self.quarter, self.left, self.followed) = (None, 0.0, false);
    }

    /// Rows with room for the note names, unless a height was chosen before.
    pub(super) fn roomy(&mut self) {
        if self.rows == 0.0 {
            self.rows = ROOMY / ROW_H;
        }
    }

    pub(super) fn row_height(&self) -> f32 {
        if self.rows > 0.0 { ROW_H * self.rows } else { ROW_H }
    }

    fn fitting(width: f32, len: i64) -> f32 {
        width.max(1.0) * TICKS_PER_QUARTER as f32 / len.max(1) as f32
    }

    /// Points per tick and the scroll for a roll `width` wide over a clip of `len` ticks.
    pub(super) fn place(&mut self, width: f32, len: i64) -> (f32, f32) {
        let fit = Self::fitting(width, len);
        let quarter = self.quarter.map_or(fit, |q| q.clamp(narrowest(fit), WIDEST.max(fit)));
        let whole = quarter * len.max(1) as f32 / TICKS_PER_QUARTER as f32;
        self.left = if self.left.is_finite() { self.left.clamp(0.0, (whole - width).max(0.0)) } else { 0.0 };
        (quarter / TICKS_PER_QUARTER as f32, self.left)
    }

    /// Zooms in time by `by`; what is `at` points from the roll's left stays there.
    fn stretch(&mut self, by: f32, at: f32, width: f32, len: i64) {
        let (before, left) = self.place(width, len);
        let fit = Self::fitting(width, len);
        let quarter = (before * TICKS_PER_QUARTER as f32 * by).clamp(narrowest(fit), WIDEST.max(fit));
        // As good as the whole clip: it is that from then on.
        self.quarter = ((quarter / fit - 1.0).abs() > 0.01).then_some(quarter);
        let tick = (left + at) / before;
        self.left = tick * self.quarter.unwrap_or(fit) / TICKS_PER_QUARTER as f32 - at;
        self.place(width, len);
    }

    fn raise(&mut self, by: f32) -> f32 {
        let before = self.row_height();
        self.rows = (before * by).clamp(*ROWS.start(), *ROWS.end()) / ROW_H;
        self.row_height() / before
    }

    /// Turns the page when the playhead leaves the view at the right, unless it was scrolled away from.
    pub(super) fn follow(&mut self, playhead: Option<i64>, width: f32, len: i64) {
        let (per_tick, left) = self.place(width, len);
        let Some(tick) = playhead else {
            self.followed = false;
            return;
        };
        let x = tick as f32 * per_tick - left;
        if self.followed && x > width {
            self.left = tick as f32 * per_tick - width * 0.05;
            self.place(width, len);
        }
        self.followed = (0.0..=width).contains(&x) || self.followed && x > width;
    }
}

/// The wheel over the notes. A note being dragged keeps the view still.
pub(super) fn wheel(app: &mut SoundApp, ui: &Ui, roll: Rect, len: i64) {
    let Some(at) = ui.input(|i| i.pointer.hover_pos()).filter(|p| roll.contains(*p) && ui.rect_contains_pointer(roll)) else { return };
    if app.midi.drag.is_some() || app.midi.band.is_some() {
        return;
    }
    let (zoom, pan, alt) = ui.ctx().input_mut(|i| {
        let zoom = if i.multi_touch().is_some() { 1.0 } else { i.zoom_delta() };
        let alt = i.modifiers.alt && !i.modifiers.command;
        let pan = std::mem::take(&mut i.smooth_scroll_delta.x);
        let tall = if alt { std::mem::take(&mut i.smooth_scroll_delta.y) } else { 0.0 };
        (zoom, pan, tall)
    });
    if (zoom - 1.0).abs() > 1e-4 {
        app.midi.zoom.stretch(zoom, at.x - roll.min.x, roll.width(), len);
    }
    if pan != 0.0 {
        app.midi.zoom.left -= pan;
        app.midi.zoom.followed = false;
    }
    if alt != 0.0 {
        raise(app, (alt / 200.0).exp(), at.y - roll.min.y);
    }
}

/// Makes the rows higher by `by`; the pitch `at` points from the roll's top stays there.
fn raise(app: &mut SoundApp, by: f32, at: f32) {
    let real = app.midi.zoom.raise(by);
    app.midi.scroll = (app.midi.scroll + at) * real - at;
}

/// The size of the roll on the last frame and the length of what it shows, for the buttons.
fn last(app: &SoundApp, ctx: &egui::Context) -> Option<(Rect, i64)> {
    let roll = ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-roll")))?;
    app.engine.session().find_clip(app.midi.clip?)?;
    Some((roll, app.midi.others.view_len.max(1)))
}

/// The row under the notes: the scroll bar, then the zoom buttons at its right end.
pub(super) fn row(app: &mut SoundApp, ui: &mut Ui, row: Rect, len: i64) {
    let mut left = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)));
    left.set_clip_rect(row.expand2(vec2(0.0, 1.0)).intersect(ui.clip_rect()));
    left.spacing_mut().item_spacing.x = 3.0;
    left.spacing_mut().interact_size.y = row.height() - 2.0;
    left.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    // Right to left.
    for (label, name, wide, tall) in [
        ("↕+", "Higher rows (Alt+wheel)", 1.0, 1.25),
        ("↕−", "Lower rows (Alt+wheel)", 1.0, 1.0 / 1.25),
        ("", "Show the whole clip", 0.0, 1.0),
        ("+", "Zoom in in time (Ctrl+wheel)", STEP, 1.0),
        ("−", "Zoom out in time (Ctrl+wheel)", 1.0 / STEP, 1.0),
    ] {
        let shown = if label.is_empty() { text("Show All") } else { label };
        let resp = left.add(egui::Button::new(shown).small().min_size(vec2(24.0, 0.0))).on_hover_text(text(name));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text(name)));
        if resp.clicked() {
            change(app, ui.ctx(), wide, tall);
        }
    }
    let bar = Rect::from_min_max(pos2(row.min.x, row.min.y + 4.0), pos2(left.min_rect().min.x - 8.0, row.max.y - 4.0));
    if bar.width() > 40.0 {
        scroll_bar(app, ui, bar, row.width(), len);
    }
}

/// `wide` 0 shows the whole clip.
fn change(app: &mut SoundApp, ctx: &egui::Context, wide: f32, tall: f32) {
    let Some((roll, len)) = last(app, ctx) else { return };
    if wide == 0.0 {
        app.midi.zoom.show_all();
    } else if wide != 1.0 {
        app.midi.zoom.stretch(wide, roll.width() / 2.0, roll.width(), len);
    }
    if tall != 1.0 {
        raise(app, tall, roll.height() / 2.0);
    }
    ctx.request_repaint();
}

/// `ui.midi_zoom`: `{time?: factor, pitch?: factor, all?: true}` zooms the piano roll; returns `{quarter, left, row}` in
/// points, `quarter` null while the whole clip is shown.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let factor = |key: &str| match p.get(key) {
        None => Ok(1.0),
        Some(v) => {
            v.as_f64().filter(|f| (0.01..=100.0).contains(f)).map(|f| f as f32).ok_or_else(|| format!("`{key}` must be a number in 0.01..=100"))
        }
    };
    let (time, pitch) = (factor("time")?, factor("pitch")?);
    let time = if p.get("all").and_then(Value::as_bool) == Some(true) { 0.0 } else { time };
    if let Some(ctx) = app.docking_context.clone() {
        change(app, &ctx, time, pitch);
    }
    let z = &app.midi.zoom;
    Ok(json!({"quarter": z.quarter, "left": z.left, "row": z.row_height()}))
}

/// The bar that shows and moves the part of the clip in view.
fn scroll_bar(app: &mut SoundApp, ui: &mut Ui, bar: Rect, roll: f32, len: i64) {
    let t = Tokens::current();
    let (per_tick, left) = app.midi.zoom.place(roll, len);
    let whole = (len as f32 * per_tick).max(roll);
    let resp = ui.interact(bar, ui.scope_id().with("midi-roll-scroll"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, text("Scroll the notes")));
    let painter = ui.painter();
    painter.rect_filled(bar, 3.0, t.panel_bg2);
    let shown = (roll / whole).min(1.0);
    let size = (bar.width() * shown).max(24.0).min(bar.width());
    let room = (bar.width() - size).max(0.0);
    let range = whole - roll;
    let at = if range > 0.0 { left / range * room } else { 0.0 };
    let thumb = Rect::from_min_size(pos2(bar.min.x + at, bar.min.y + 1.0), vec2(size, bar.height() - 2.0));
    let ink = if resp.hovered() || resp.dragged() { 0.6 } else { 0.35 };
    painter.rect_filled(thumb, 3.0, t.text_dim.gamma_multiply(ink));
    if room <= 0.0 {
        return;
    }
    if resp.drag_started() || resp.clicked() {
        // Beside the thumb: it comes to the pointer.
        if let Some(p) = resp.interact_pointer_pos().filter(|p| !thumb.contains(*p)) {
            app.midi.zoom.left = (p.x - bar.min.x - size / 2.0) / room * range;
        }
    }
    if resp.dragged() {
        app.midi.zoom.left += resp.drag_delta().x / room * range;
        app.midi.zoom.followed = false;
    }
}

/// The cross at the right end of the header. True when it was pressed.
pub(super) fn close_button(ui: &mut Ui, header: Rect) -> bool {
    let t = Tokens::current();
    let r = Rect::from_center_size(pos2(header.max.x - CLOSE_W / 2.0, header.center().y), vec2(CLOSE_W - 6.0, header.height() - 4.0));
    let resp = ui.interact(r, ui.scope_id().with("midi-editor-close"), Sense::click()).on_hover_text(text("Close the MIDI Editor"));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text("Close the MIDI Editor")));
    if resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.text_dim.gamma_multiply(0.25));
    }
    if resp.has_focus() {
        crate::widgets::focus_ring(ui.painter(), r);
    }
    let cross = Rect::from_center_size(r.center(), vec2(8.0, 8.0));
    for line in [[cross.left_top(), cross.right_bottom()], [cross.right_top(), cross.left_bottom()]] {
        ui.painter().line_segment(line, Stroke::new(1.6, t.header_text));
    }
    resp.clicked()
}

/// Left of the cross: opens the editor in a window of its own. True when it was pressed.
pub(super) fn own_window_button(ui: &mut Ui, header: Rect) -> bool {
    let t = Tokens::current();
    let r = Rect::from_center_size(pos2(header.max.x - CLOSE_W / 2.0, header.center().y), vec2(CLOSE_W - 6.0, header.height() - 4.0));
    let name = text("Open in Its Own Window");
    let resp = ui.interact(r, ui.scope_id().with("midi-editor-own-window"), Sense::click()).on_hover_text(name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    if resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.text_dim.gamma_multiply(0.25));
    }
    if resp.has_focus() {
        crate::widgets::focus_ring(ui.painter(), r);
    }
    let frame = Rect::from_center_size(r.center(), vec2(12.0, 10.0));
    ui.painter().rect_stroke(frame, 1.0, Stroke::new(1.3, t.header_text), egui::StrokeKind::Middle);
    ui.painter().line_segment([frame.left_top() + vec2(0.0, 2.5), frame.right_top() + vec2(0.0, 2.5)], Stroke::new(1.6, t.header_text));
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: i64 = TICKS_PER_QUARTER * 64;

    #[test]
    fn what_is_under_the_pointer_stays_there() {
        let mut z = Zoom::default();
        assert_eq!(z.place(800.0, LEN), (800.0 / LEN as f32, 0.0), "a clip opens whole");
        let tick = |z: &mut Zoom, at: f32| {
            let (per_tick, left) = z.place(800.0, LEN);
            (left + at) / per_tick
        };
        let before = tick(&mut z, 300.0);
        z.stretch(6.0, 300.0, 800.0, LEN);
        assert!((tick(&mut z, 300.0) - before).abs() < 2.0);
        z.stretch(0.5, 300.0, 800.0, LEN);
        assert!((tick(&mut z, 300.0) - before).abs() < 2.0);
        z.stretch(1.0 / 3.0, 300.0, 800.0, LEN);
        assert_eq!(z.quarter, None, "back at the whole clip");
        assert_eq!(z.place(500.0, LEN).0, 500.0 / LEN as f32, "which fits a narrower editor too");
    }

    #[test]
    fn the_zoom_has_ends_and_never_scrolls_past_the_clip() {
        let mut z = Zoom::default();
        for _ in 0..50 {
            z.stretch(STEP, 800.0, 800.0, LEN);
        }
        let (per_tick, left) = z.place(800.0, LEN);
        assert!((per_tick * TICKS_PER_QUARTER as f32 - WIDEST).abs() < 1.0);
        assert!(left + 800.0 <= LEN as f32 * per_tick + 1.0);
        for _ in 0..50 {
            z.stretch(1.0 / STEP, 0.0, 800.0, LEN);
        }
        assert_eq!(z.place(800.0, LEN).1, 0.0);
        assert!((z.quarter.unwrap_or(0.0) / Zoom::fitting(800.0, LEN) - NARROWEST).abs() < 0.01);
        assert_eq!(narrowest(380.0), NARROW, "a clip of one bar leaves room for many more");
    }

    #[test]
    fn the_page_turns_with_the_playhead_unless_it_was_scrolled_away_from() {
        let mut z = Zoom::default();
        z.stretch(8.0, 0.0, 800.0, LEN);
        let (per_tick, _) = z.place(800.0, LEN);
        z.follow(Some((700.0 / per_tick) as i64), 800.0, LEN);
        z.follow(Some((810.0 / per_tick) as i64), 800.0, LEN);
        assert!(z.left > 700.0, "{}", z.left);
        z.left = 3000.0;
        z.followed = false;
        z.follow(Some((820.0 / per_tick) as i64), 800.0, LEN);
        assert_eq!(z.left, 3000.0);
    }
}
