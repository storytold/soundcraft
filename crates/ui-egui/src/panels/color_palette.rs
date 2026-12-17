//! The Color Palette window (Window › Color Palette): the swatches of `soundcraft_model::palette_color`, three rows of
//! 23 hues, applied to the selected tracks, or with Shift to the selected clips.
//!
//! The swatches are a grid: Tab reaches it, the arrow keys move between swatches (Home and End to the ends of a
//! row), and Space or Enter applies the focused one. The swatches shrink to fit a narrow window, down to
//! `MIN_SWATCH`; below that the grid scrolls sideways, and the focused swatch is scrolled into view.
//!
//! Above the grid, Hold keeps the chosen swatch marked while the selection changes, Default gives the tracks back
//! the colour a new track in their place would get, and None makes them black. With Shift, Default takes the
//! selected clips' own colour away, so they show their track's. A black, translucent "no colour" clip is not
//! available yet (a clip's colour has no transparency), so Shift with None says so and changes nothing.

use crate::SoundApp;
use crate::theme::{Tokens, rgb};
use egui::{Color32, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, vec2};
use serde_json::json;
use soundcraft_model::{ClipId, PALETTE_COLUMNS, PALETTE_ROWS, palette_color};

/// Width and height of a swatch when the window is wide enough, in points. With the gap between them each takes 24
/// points, the smallest comfortable pointer target.
const SWATCH: f32 = 22.0;
/// The smallest a swatch gets in a narrow window before the grid scrolls instead.
const MIN_SWATCH: f32 = 16.0;
const GAP: f32 = 2.0;

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_color_palette;
    super::windows::win(ctx, &mut open, "Color Palette", vec2(580.0, 150.0), |ui| {
        ui.label(crate::localization::text("Apply to selected tracks (Shift: selected clips)"));
        buttons(app, ui);
        ui.scope(|ui| swatches(app, ui));
        ui.separator();
        ui.add(
            egui::Slider::new(&mut app.ui.track_tint, 0.0..=1.0).show_value(false).text(crate::localization::text("Track tint in the Edit window")),
        );
    });
    app.ui.show_color_palette = open;
}

/// The focus id of the swatch in `row` and `column`.
pub(crate) fn swatch_id(row: usize, column: usize) -> egui::Id {
    egui::Id::unique(("color-palette-swatch", row, column))
}

/// The outline every swatch gets, so the darkest row still stands out from the window.
pub(crate) fn swatch_outline(t: &Tokens) -> Color32 {
    t.text_dim
}

/// The swatch size that fits 23 swatches and their gaps in `width`, between `MIN_SWATCH` and `SWATCH`.
fn swatch_size(width: f32) -> f32 {
    let columns = PALETTE_COLUMNS as f32;
    ((width - GAP * (columns - 1.0)) / columns).floor().clamp(MIN_SWATCH, SWATCH)
}

/// The colour a clip shows: its own, or its track's.
fn clip_color(app: &SoundApp, clip: ClipId) -> Option<[u8; 3]> {
    let s = app.engine.session();
    let (track, c) = s.find_clip(clip)?;
    c.color.or_else(|| s.track(track).map(|t| t.color))
}

/// The colour of the first selected track.
pub(crate) fn selected_track_color(app: &SoundApp) -> Option<[u8; 3]> {
    let s = app.engine.session();
    s.edit.selected_tracks.first().and_then(|t| s.track(*t)).map(|t| t.color)
}

/// The clips a Shift click colours, as `clip.color` picks them: the selected clips, or else those the edit selection
/// touches on the selected tracks.
/// A selected clip that no longer exists is left out, as `clip.color` skips it, so an empty list means nothing to colour.
fn shift_clips(app: &SoundApp) -> Vec<ClipId> {
    let s = app.engine.session();
    soundcraft_engine::cmd::clip_ids_param(&app.engine, &json!({})).into_iter().filter(|c| s.find_clip(*c).is_some()).collect()
}

/// The colour a click would replace: the first selected track's, or with Shift held the first Shift clip that still
/// exists (`clip.color` skips a selected clip that is gone, so the chip does too). The list of Shift clips is built
/// whole, but the clip lookups stop at the first one found.
fn current_color(app: &SoundApp, shift: bool) -> Option<[u8; 3]> {
    if shift {
        soundcraft_engine::cmd::clip_ids_param(&app.engine, &json!({})).into_iter().find_map(|c| clip_color(app, c))
    } else {
        selected_track_color(app)
    }
}

/// Gives the Shift clips `color` (`null`: their track's). With none to colour it says so in the status bar and
/// changes nothing, so Hold keeps what it had; `true` when the engine applied it.
fn colour_clips(app: &mut SoundApp, color: serde_json::Value) -> bool {
    let clips: Vec<u64> = shift_clips(app).iter().map(|c| c.0).collect();
    if clips.is_empty() {
        say(app, crate::localization::text("No clips are selected"));
        return false;
    }
    app.run("clip.color", json!({"clips": clips, "color": color})).is_ok()
}

fn buttons(app: &mut SoundApp, ui: &mut Ui) {
    let clips = ui.input(|i| i.modifiers.shift);
    ui.horizontal(|ui| {
        let hold = ui
            .add(egui::Button::selectable(app.ui.color_palette_hold, crate::localization::text("Hold Color")))
            .on_hover_text(crate::localization::text("Keep the chosen color marked while the selection changes"));
        if hold.clicked() {
            let _ = app.run("window.color_palette_hold", json!({}));
            // The command takes the selected track's colour; with Shift the swatch marked is the clip's.
            if app.ui.color_palette_hold {
                app.ui.color_palette_held = current_color(app, clips);
            }
        }
        let default = ui.button(crate::localization::text("Default")).on_hover_text(crate::localization::text(
            "Give the selected tracks the color a new track in their place would get (Shift: the selected clips follow their track)",
        ));
        if default.clicked() {
            let done = if clips { colour_clips(app, json!(null)) } else { app.run("track.color", json!({"color": "default"})).is_ok() };
            if done && app.ui.color_palette_hold {
                app.ui.color_palette_held = current_color(app, clips);
            }
        }
        let none = ui
            .button(crate::localization::text("None"))
            .on_hover_text(crate::localization::text("Make the selected tracks black (not available for clips yet)"));
        if none.clicked() {
            if clips {
                // A clip's colour has no transparency, so the black, translucent "no colour" body can't be shown;
                // say so rather than pass another look off as it.
                say(app, crate::localization::text("Clips cannot be set to no color yet; they are unchanged"));
            } else if app.run("track.color", json!({"color": [0, 0, 0]})).is_ok() {
                held(app, [0, 0, 0]);
            }
        }
    });
}

/// Says `text` in the status bar and through the live region, since focus stays on the button that was clicked.
fn say(app: &mut SoundApp, text: &str) {
    app.ui.status = text.to_owned();
    app.ui.announcement = app.ui.status.clone();
    app.ui.announcements += 1;
}

/// While Hold is on, the colour just applied is the one it keeps marked.
fn held(app: &mut SoundApp, color: [u8; 3]) {
    if app.ui.color_palette_hold {
        app.ui.color_palette_held = Some(color);
    }
}

/// A chip that always shows the colour a click would replace, with its hex code, whether or not it is a swatch.
fn current_chip(ui: &mut Ui, color: Option<[u8; 3]>) {
    let t = Tokens::current();
    ui.horizontal(|ui| {
        ui.label(crate::localization::text("Current color"));
        let (r, resp) = ui.allocate_exact_size(vec2(SWATCH * 2.0, SWATCH * 0.75), Sense::hover());
        let (name, code) = match color {
            Some([red, green, blue]) => {
                let code = format!("#{red:02X}{green:02X}{blue:02X}");
                (crate::localized_format!("Current color {code}", code = code.as_str()), code)
            }
            None => (crate::localization::text("Current color: nothing selected").to_owned(), "\u{2014}".to_owned()),
        };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));
        // Shift changes what the chip shows while the focus stays on a swatch, so it announces itself.
        let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_live(egui::accesskit::Live::Polite));
        let p = ui.painter();
        if let Some(color) = color {
            p.rect_filled(r, 3.0, rgb(color));
        } else {
            p.line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.0, swatch_outline(&t)));
        }
        p.rect_stroke(r, 3.0, Stroke::new(1.0, swatch_outline(&t)), StrokeKind::Inside);
        resp.on_hover_text(&name);
        ui.label(egui::RichText::new(code).monospace());
    });
}

fn swatches(app: &mut SoundApp, ui: &mut Ui) {
    let shift = ui.input(|i| i.modifiers.shift);
    let current = current_color(app, shift);
    current_chip(ui, current);
    // The swatch marked as chosen: the colour a click would replace, or the held one.
    let marked = if app.ui.color_palette_hold { app.ui.color_palette_held } else { current };
    let size = swatch_size(ui.available_width());
    let mut focused = None;
    // The swatch the arrow keys moved to last frame, to scroll into view as it is drawn.
    let reveal_key = egui::Id::unique("color-palette-reveal");
    let reveal = ui.data_mut(|d| d.remove_temp::<(usize, usize)>(reveal_key));
    egui::ScrollArea::horizontal().id_salt("color-palette-grid").show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        for row in 0..PALETTE_ROWS {
            ui.horizontal(|ui| {
                for column in 0..PALETTE_COLUMNS {
                    let Some(color) = palette_color(row, column) else { continue };
                    let resp = swatch(ui, row, column, color, size, marked == Some(color));
                    if reveal == Some((row, column)) {
                        resp.scroll_to_me(None);
                    }
                    if resp.has_focus() {
                        focused = Some((row, column));
                    }
                    if resp.clicked() {
                        let done = if ui.input(|i| i.modifiers.shift) {
                            colour_clips(app, json!(color))
                        } else {
                            app.run("track.color", json!({"swatch": row * PALETTE_COLUMNS + column})).is_ok()
                        };
                        if done {
                            held(app, color);
                        }
                    }
                }
            });
        }
    });
    if let Some((row, column)) = focused
        && let Some((row, column)) = arrow_target(ui, row, column)
    {
        ui.data_mut(|d| d.insert_temp(reveal_key, (row, column)));
        ui.memory_mut(|m| {
            m.request_focus(swatch_id(row, column));
            // egui would otherwise move the focus by the same key to whatever lies that way, past the grid's edge too.
            m.move_focus(egui::FocusDirection::None);
        });
    }
}

/// Where an arrow, Home or End key pressed now takes the focus from the swatch at `row`, `column`. The focus stops
/// at the grid's edges.
fn arrow_target(ui: &Ui, row: usize, column: usize) -> Option<(usize, usize)> {
    ui.input_mut(|i| {
        let mut take = |key| i.consume_key(Modifiers::NONE, key);
        if take(Key::ArrowLeft) {
            Some((row, column.saturating_sub(1)))
        } else if take(Key::ArrowRight) {
            Some((row, (column + 1).min(PALETTE_COLUMNS - 1)))
        } else if take(Key::ArrowUp) {
            Some((row.saturating_sub(1), column))
        } else if take(Key::ArrowDown) {
            Some(((row + 1).min(PALETTE_ROWS - 1), column))
        } else if take(Key::Home) {
            Some((row, 0))
        } else if take(Key::End) {
            Some((row, PALETTE_COLUMNS - 1))
        } else {
            None
        }
    })
}

fn swatch(ui: &mut Ui, row: usize, column: usize, color: [u8; 3], size: f32, on: bool) -> egui::Response {
    let t = Tokens::current();
    let (_, r) = ui.allocate_space(vec2(size, size));
    let resp = ui.interact(r, swatch_id(row, column), Sense::click());
    if resp.gained_focus() {
        // In a narrow window the grid scrolls; keep the swatch Tab reaches in view.
        resp.scroll_to_me(None);
    }
    let name = crate::localized_format!("Color {column}, row {row}", column = column + 1, row = row + 1);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, &name));
    let p = ui.painter();
    p.rect_filled(r, 3.0, rgb(color));
    p.rect_stroke(r, 3.0, Stroke::new(1.0, swatch_outline(&t)), StrokeKind::Inside);
    if on {
        mark_chosen(p, r, color, &t);
    }
    if resp.has_focus() {
        // In the gap round the swatch, where no neighbour paints over it.
        p.rect_stroke(r.expand(GAP), 4.0, Stroke::new(GAP, t.text), StrokeKind::Inside);
    }
    resp.on_hover_text(name)
}

/// The marked swatch (the colour a click would replace, or the held one while Hold is on) gets a heavier frame and a
/// tick, so it doesn't rest on colour alone.
fn mark_chosen(p: &egui::Painter, r: Rect, color: [u8; 3], t: &Tokens) {
    p.rect_stroke(r, 3.0, Stroke::new(2.0, t.text), StrokeKind::Inside);
    // The tick in black or white, whichever stands out from the swatch.
    let light = u32::from(color[0]) * 299 + u32::from(color[1]) * 587 + u32::from(color[2]) * 114 > 140_000;
    let ink = if light { Color32::BLACK } else { Color32::WHITE };
    let c = r.center();
    p.line_segment([c + vec2(-5.0, 0.0), c + vec2(-1.5, 3.5)], Stroke::new(2.0, ink));
    p.line_segment([c + vec2(-1.5, 3.5), c + vec2(5.0, -4.0)], Stroke::new(2.0, ink));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f64 {
        let lum = |c: Color32| {
            let lin = |v: u8| {
                let v = f64::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// The outline is what shows a dark swatch's edge on a dark window, and a pale one's on a light window.
    #[test]
    fn swatch_outlines_stand_out_from_the_window_in_both_themes() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let ratio = contrast(swatch_outline(&t), t.panel_bg2);
            assert!(ratio >= 3.0, "{name}: swatch outline contrast {ratio:.2} is below 3:1");
            let ring = contrast(t.text, t.panel_bg2);
            assert!(ring >= 3.0, "{name}: focus ring and chosen frame contrast {ring:.2} is below 3:1");
        }
    }
}
