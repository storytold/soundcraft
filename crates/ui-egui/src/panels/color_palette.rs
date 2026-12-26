//! The Color Palette window (Window › Color Palette): the swatches of `soundcraft_model::palette_color`, three rows of
//! 23 hues. "Apply to" chooses what they colour: the selected tracks (with Shift, the selected clips), every clip on
//! the selected tracks, the selected clips (as the Clip List shows them), a group or a memory location. While the
//! menu is on Groups or Markers, clicking a group in the Groups list or a memory location in its ruler picks it.
//!
//! The swatches are a grid: Tab reaches it, the arrow keys move between swatches (Home and End to the ends of a
//! row), and Space or Enter applies the focused one. The swatches shrink to fit a narrow window, down to
//! `MIN_SWATCH`; below that the grid scrolls sideways, and the focused swatch is scrolled into view.
//!
//! Above the grid, Hold keeps the chosen swatch marked while the selection changes, Default gives back the automatic
//! colour, and None makes tracks and groups black. For clips Default takes the clip's own colour away, so it shows
//! its track's; a black, translucent "no colour" clip is not available yet (a clip's colour has no transparency), so
//! None says so and changes nothing. For a memory location both give it the default marker colour.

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

/// What the palette colours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaletteTarget {
    /// The selected tracks; with Shift, the selected clips.
    #[default]
    Tracks,
    /// Every clip on the selected tracks' playlists in use.
    ClipsInTracks,
    /// The selected clips, highlighted in the Clip List. A clip has one colour, so they take it in the Edit window
    /// too.
    ClipsInClipList,
    /// The group picked beside the menu.
    Groups,
    /// The memory location picked beside the menu.
    Markers,
}

impl PaletteTarget {
    pub const ALL: [Self; 5] = [Self::Tracks, Self::ClipsInTracks, Self::ClipsInClipList, Self::Groups, Self::Markers];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tracks => "Tracks",
            Self::ClipsInTracks => "Clips in Tracks",
            Self::ClipsInClipList => "Clips in Clip List",
            Self::Groups => "Groups",
            Self::Markers => "Markers",
        }
    }
}

/// What a swatch, Default or None asks for.
#[derive(Clone, Copy)]
enum Paint {
    /// A swatch: its colour and palette index.
    Swatch([u8; 3], usize),
    Default,
    None,
}

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_color_palette;
    super::windows::win(ctx, &mut open, "Color Palette", vec2(580.0, 190.0), |ui| {
        target_menu(app, ui);
        match app.ui.color_palette_target {
            PaletteTarget::Tracks => {
                ui.label(crate::localization::text("Apply to selected tracks (Shift: selected clips)"));
            }
            // A clip has one colour, shown in the Clip List and the Edit window alike; say so rather than promise a
            // colour for the list alone.
            PaletteTarget::ClipsInClipList => {
                ui.label(crate::localization::text("The selected clips take the color in the Edit window too"));
            }
            _ => {}
        }
        buttons(app, ui);
        ui.scope(|ui| swatches(app, ui));
        ui.separator();
        crate::widgets::add_slider(
            ui,
            egui::Slider::new(&mut app.ui.track_tint, 0.0..=1.0).show_value(false).text(crate::localization::text("Track tint in the Edit window")),
        );
    });
    app.ui.show_color_palette = open;
}

/// A click on a group or memory location elsewhere picks it as what the palette colours, while the palette is open
/// on that kind of target; `true` when it did.
pub(crate) fn retarget(app: &mut SoundApp, target: PaletteTarget, id: u64) -> bool {
    let picks = app.ui.show_color_palette && app.ui.color_palette_target == target;
    if picks {
        app.ui.color_palette_item = Some(id);
    }
    picks
}

/// "Apply to", and for a group or memory location, which one.
fn target_menu(app: &mut SoundApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        let mut target = app.ui.color_palette_target;
        // The label goes first, as it reads, and names the menu.
        let caption = ui.label(crate::localization::text("Apply to"));
        crate::widgets::value_box(egui::ComboBox::from_id_salt("color-palette-target"))
            .selected_text(crate::localization::text(target.label()))
            .show_ui(ui, |ui| {
                for t in PaletteTarget::ALL {
                    ui.selectable_value(&mut target, t, crate::localization::text(t.label()));
                }
            })
            .response
            .labelled_by(caption.id);
        if target != app.ui.color_palette_target {
            app.ui.color_palette_target = target;
            app.ui.color_palette_item = None;
        }
        let (label, empty) = match target {
            PaletteTarget::Groups => ("Group", "No groups"),
            PaletteTarget::Markers => ("Marker", "No memory locations"),
            _ => return,
        };
        let mut item = picked_item(app);
        // Only the picked one's name is made each frame; the rest only while the menu is open.
        let shown = item.and_then(|id| item_name(app, target, id)).unwrap_or_else(|| crate::localization::text(empty).to_string());
        let caption = ui.label(crate::localization::text(label));
        crate::widgets::value_box(egui::ComboBox::from_id_salt("color-palette-item"))
            .selected_text(shown)
            .show_ui(ui, |ui| {
                let s = app.engine.session();
                if target == PaletteTarget::Groups {
                    for g in &s.groups {
                        ui.selectable_value(&mut item, Some(g.id.0), &g.name);
                    }
                } else {
                    for m in &s.markers {
                        ui.selectable_value(&mut item, Some(m.id.0), format!("{} {}", m.number, m.name));
                    }
                }
            })
            .response
            .labelled_by(caption.id);
        app.ui.color_palette_item = item;
    });
}

/// The group or memory location the palette colours: the one picked, or the first while none is.
fn picked_item(app: &SoundApp) -> Option<u64> {
    let s = app.engine.session();
    let picked = app.ui.color_palette_item;
    match app.ui.color_palette_target {
        PaletteTarget::Groups => picked.filter(|id| s.groups.iter().any(|g| g.id.0 == *id)).or_else(|| s.groups.first().map(|g| g.id.0)),
        PaletteTarget::Markers => picked.filter(|id| s.markers.iter().any(|m| m.id.0 == *id)).or_else(|| s.markers.first().map(|m| m.id.0)),
        _ => None,
    }
}

/// The name a group or memory location goes by in the menu.
fn item_name(app: &SoundApp, target: PaletteTarget, id: u64) -> Option<String> {
    let s = app.engine.session();
    match target {
        PaletteTarget::Groups => s.groups.iter().find(|g| g.id.0 == id).map(|g| g.name.clone()),
        _ => s.markers.iter().find(|m| m.id.0 == id).map(|m| format!("{} {}", m.number, m.name)),
    }
}

/// Every clip on the selected tracks' playlists in use.
fn clips_on_selected_tracks(app: &SoundApp) -> impl Iterator<Item = ClipId> + '_ {
    let s = app.engine.session();
    s.edit.selected_tracks.iter().filter_map(|t| s.track(*t)).flat_map(|t| t.clips().iter().map(|c| c.id))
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
fn selected_track_color(app: &SoundApp) -> Option<[u8; 3]> {
    let s = app.engine.session();
    s.edit.selected_tracks.first().and_then(|t| s.track(*t)).map(|t| t.color)
}

/// The clips a Shift click with "Apply to" Tracks colours, as `clip.color` picks them: the selected clips, or else
/// those the edit selection touches on the selected tracks. A selected clip that no longer exists is left out, as
/// `clip.color` skips it, so an empty list means nothing to colour.
fn shift_clips(app: &SoundApp) -> Vec<ClipId> {
    let s = app.engine.session();
    soundcraft_engine::cmd::clip_ids_param(&app.engine, &json!({})).into_iter().filter(|c| s.find_clip(*c).is_some()).collect()
}

/// The colour of what the palette colours now.
pub(crate) fn target_color(app: &SoundApp) -> Option<[u8; 3]> {
    shown_color(app, false)
}

/// The colour of what a click colours, with Shift held or not: the swatch to mark as chosen. Like `clip.color`, it
/// skips a selected clip that no longer exists.
fn shown_color(app: &SoundApp, shift: bool) -> Option<[u8; 3]> {
    let s = app.engine.session();
    match app.ui.color_palette_target {
        // The list of Shift clips is built whole, but the clip lookups stop at the first one found.
        PaletteTarget::Tracks if shift => {
            soundcraft_engine::cmd::clip_ids_param(&app.engine, &json!({})).into_iter().find_map(|c| clip_color(app, c))
        }
        PaletteTarget::Tracks => selected_track_color(app),
        PaletteTarget::ClipsInTracks => clips_on_selected_tracks(app).next().and_then(|c| clip_color(app, c)),
        PaletteTarget::ClipsInClipList => s.edit.selected_clips.iter().find_map(|c| clip_color(app, *c)),
        PaletteTarget::Groups => picked_item(app).and_then(|id| s.groups.iter().find(|g| g.id.0 == id)).map(|g| g.color),
        // A memory location without its own colour shows the ruler's default one.
        PaletteTarget::Markers => picked_item(app)
            .and_then(|id| s.markers.iter().find(|m| m.id.0 == id))
            .map(|m| m.color.unwrap_or(crate::edit_window::DEFAULT_MARKER_COLOR)),
    }
}

/// Applies `paint` to the palette's target, through the engine commands. Shift with Tracks colours the selected
/// clips, as it always has. Hold takes the new colour only when the engine applied it.
fn apply(app: &mut SoundApp, paint: Paint, shift: bool) {
    let target = match app.ui.color_palette_target {
        PaletteTarget::Tracks if shift => PaletteTarget::ClipsInClipList,
        t => t,
    };
    let rgb = match paint {
        Paint::Swatch(c, _) => json!(c),
        Paint::None if matches!(target, PaletteTarget::Tracks | PaletteTarget::Groups) => json!([0, 0, 0]),
        // A clip without its own colour shows its track's; a memory location without one, the default marker colour.
        Paint::Default | Paint::None => json!(null),
    };
    let clips = matches!(target, PaletteTarget::ClipsInTracks | PaletteTarget::ClipsInClipList);
    if clips && matches!(paint, Paint::None) {
        // A clip's colour has no transparency, so the black, translucent "no colour" body can't be shown; say so
        // rather than pass another look off as it.
        say(app, crate::localization::text("Clips cannot be set to no color yet; they are unchanged"));
        return;
    }
    let done = match target {
        PaletteTarget::Tracks => match paint {
            Paint::Swatch(_, index) => app.run("track.color", json!({"swatch": index})),
            Paint::Default => app.run("track.color", json!({"color": "default"})),
            Paint::None => app.run("track.color", json!({"color": rgb})),
        },
        PaletteTarget::ClipsInTracks | PaletteTarget::ClipsInClipList => {
            // Always the clips by id: without them clip.color would colour the clip under the edit cursor.
            let ids: Vec<u64> = if target == PaletteTarget::ClipsInTracks {
                clips_on_selected_tracks(app).map(|c| c.0).collect()
            } else if shift && app.ui.color_palette_target == PaletteTarget::Tracks {
                shift_clips(app).iter().map(|c| c.0).collect()
            } else {
                // A selected clip whose track was deleted stays selected; clip.color would skip it and report success.
                let s = app.engine.session();
                s.edit.selected_clips.iter().filter(|c| s.find_clip(**c).is_some()).map(|c| c.0).collect()
            };
            if ids.is_empty() {
                let why = if target == PaletteTarget::ClipsInTracks { "The selected tracks have no clips" } else { "No clips are selected" };
                say(app, crate::localization::text(why));
                return;
            }
            app.run("clip.color", json!({"clips": ids, "color": rgb}))
        }
        PaletteTarget::Groups => match (picked_item(app), paint) {
            // Default is not offered for groups: they have no automatic colour to go back to.
            (Some(group), Paint::Swatch(..) | Paint::None) => app.run("track.group_modify", json!({"group": group, "color": rgb})),
            _ => return,
        },
        PaletteTarget::Markers => match picked_item(app) {
            Some(marker) => app.run("markers.edit", json!({"id": marker, "color": rgb})),
            None => return,
        },
    };
    if done.is_ok() && app.ui.color_palette_hold {
        app.ui.color_palette_held = match paint {
            Paint::Swatch(c, _) => Some(c),
            _ => shown_color(app, shift),
        };
    }
}

fn buttons(app: &mut SoundApp, ui: &mut Ui) {
    let target = app.ui.color_palette_target;
    ui.horizontal(|ui| {
        let hold = ui
            .add(egui::Button::selectable(app.ui.color_palette_hold, crate::localization::text("Hold Color")))
            .on_hover_text(crate::localization::text("Keep the chosen color marked while the selection changes"));
        let shift = ui.input(|i| i.modifiers.shift);
        if hold.clicked() {
            let _ = app.run("window.color_palette_hold", json!({}));
            // The command takes the colour of what the palette colours; with Shift the swatch marked is the clip's.
            if app.ui.color_palette_hold {
                app.ui.color_palette_held = shown_color(app, shift);
            }
        }
        let (default_tip, none_tip) = match target {
            PaletteTarget::Tracks => (
                "Give the selected tracks the color a new track in their place would get (Shift: the selected clips follow their track)",
                "Make the selected tracks black (not available for clips yet)",
            ),
            PaletteTarget::ClipsInTracks | PaletteTarget::ClipsInClipList => {
                ("Take the clips' own color away, so they follow their track", "Clips cannot be set to no color yet")
            }
            PaletteTarget::Groups => ("Groups have no automatic color to go back to.", "Make the group black"),
            PaletteTarget::Markers => ("Give the memory location the default marker color", "Give the memory location the default marker color"),
        };
        let default = ui.add_enabled(target != PaletteTarget::Groups, egui::Button::new(crate::localization::text("Default")));
        let default = if target == PaletteTarget::Groups {
            default.on_disabled_hover_text(crate::localization::text(default_tip))
        } else {
            default.on_hover_text(crate::localization::text(default_tip))
        };
        if default.clicked() {
            apply(app, Paint::Default, shift);
        }
        if ui.button(crate::localization::text("None")).on_hover_text(crate::localization::text(none_tip)).clicked() {
            apply(app, Paint::None, shift);
        }
    });
}

/// Says `text` in the status bar and through the live region, since focus stays on the button that was clicked.
fn say(app: &mut SoundApp, text: &str) {
    app.ui.status = text.to_owned();
    app.ui.announcement = app.ui.status.clone();
    app.ui.announcements += 1;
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
    let current = shown_color(app, shift);
    current_chip(ui, current);
    // The swatch marked as chosen: the colour of what a click colours, or the held one.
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
                        apply(app, Paint::Swatch(color, row * PALETTE_COLUMNS + column), shift);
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
    // The colour itself, for someone who can't see the swatch. Built only while assistive technology is listening.
    let hex = || format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]);
    let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(hex()));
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
    resp.on_hover_ui(|ui| {
        ui.label(format!("{name} {}", hex()));
    })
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
