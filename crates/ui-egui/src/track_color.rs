//! The track colour picker: a wheel of hues and saturations with a brightness slider, the palette's swatches and the user's
//! own colours. It opens beside a track's colour, at the end of its header in the Edit window or on its strip in the Mix
//! window, renames the track, and colours the track, or all the selected ones when it is one of them, while the pointer moves.

use crate::SoundApp;
use crate::localization::text;
use crate::panels::{palette_outline, palette_swatch};
use crate::theme::{Tokens, rgb};
use egui::epaint::{Hsva, Mesh};
use egui::{Color32, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_model::{PALETTE_COLUMNS, PALETTE_ROWS, Session, Track, TrackId, palette_color};

const WHEEL: f32 = 176.0;
const SWATCH: f32 = 14.0;
const GAP: f32 = 2.0;
/// The most colours a user keeps.
const MOST: usize = 46;

/// The picker while it is open.
pub(crate) struct Picker {
    tracks: Vec<TrackId>,
    /// The window it is in: Mix can have one of its own.
    viewport: egui::ViewportId,
    /// What it opened beside.
    beside: Rect,
    /// The colour as the wheel has it: hue and saturation stay while it is black or grey.
    color: Hsva,
    /// What is typed as its code, while it is.
    code: Option<String>,
    /// What is typed as the track's name, while it is.
    name: Option<String>,
    /// The first track's colour when the picker opened.
    was: [u8; 3],
    /// Counts the gestures: what one does is one undo step.
    gesture: u64,
    /// Just opened: it goes beside the track.
    new: bool,
}

fn hsv(c: [u8; 3]) -> Hsva {
    Hsva::from_srgb(c)
}

fn code_of(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

/// `#RRGGBB`, with or without the `#`.
fn parse(code: &str) -> Option<[u8; 3]> {
    let code = code.trim().trim_start_matches('#');
    if code.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(code, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// Opens the picker for `tracks`, beside `beside`.
pub(crate) fn open(app: &mut SoundApp, ctx: &egui::Context, tracks: Vec<TrackId>, beside: Rect) {
    let Some(was) = tracks.first().and_then(|t| app.engine.session().track(*t)).map(|t| t.color) else { return };
    let gesture = app.track_color.as_ref().map_or(0, |p| p.gesture) + 1;
    // Open already, it stays where it was put, for the next track.
    let new = app.track_color.as_ref().is_none_or(|p| p.viewport != ctx.viewport_id());
    app.track_color = Some(Picker { tracks, viewport: ctx.viewport_id(), beside, color: hsv(was), code: None, name: None, was, gesture, new });
}

/// A click on a track's colour: selects the track as its name does, and, without a key held, opens the picker. A track that is
/// one of several selected keeps them, and they are coloured together.
pub(crate) fn clicked(app: &mut SoundApp, ui: &Ui, id: TrackId, beside: Rect, shown: impl Fn(&Session, &Track) -> bool) {
    let mods = ui.input(|i| i.modifiers);
    let selected = app.engine.session().edit.selected_tracks.contains(&id);
    if !(selected && mods.is_none()) {
        crate::edit_window::click_track(app, id, mods, shown);
    }
    if mods.is_none() {
        let mut tracks = vec![id];
        tracks.extend(app.engine.session().edit.selected_tracks.iter().copied().filter(|t| *t != id));
        open(app, ui.ctx(), tracks, beside);
    }
}

/// Draws the picker in the window it was opened in.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(mut p) = app.track_color.take_if(|p| p.viewport == ctx.viewport_id()) else { return };
    p.tracks.retain(|t| app.engine.session().track(*t).is_some());
    let Some(first) = p.tracks.first().and_then(|t| app.engine.session().track(*t)) else { return };
    // Undo, or a command, changed it.
    if first.color != p.color.to_srgb() {
        p.color = hsv(first.color);
    }
    let several = p.tracks.len();
    let title = (several > 1).then(|| crate::localized_format!("{n} tracks take this color", n = several));
    if ctx.input(|i| i.pointer.any_pressed()) {
        p.gesture += 1;
    }
    let mut open = true;
    let mut window = crate::window_style::window(egui::RichText::new(text("Track Color")).font(crate::theme::bold(13.0)))
        .id(egui::Id::unique("track-color"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .constrain_to(ctx.content_rect());
    // It opens beside the track; from there the user drags it by its title.
    if p.new {
        window = window.current_pos(p.beside.right_top() + vec2(6.0, 0.0));
    }
    let shown = window.show(ctx, |ui| contents(app, ui, &mut p, title.as_deref()));
    crate::panels::escape_window(ctx, &shown, &mut open);
    // The floating windows' Escape is the main window's; the Mix window can have one of its own.
    if ctx.viewport_id() != egui::ViewportId::ROOT && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        open = false;
    }
    if open {
        p.new = false;
        app.track_color = Some(p);
    }
}

fn contents(app: &mut SoundApp, ui: &mut Ui, p: &mut Picker, title: Option<&str>) {
    ui.set_width(PALETTE_COLUMNS as f32 * (SWATCH + GAP) - GAP);
    // The track that was clicked is the one renamed, also when others take the colour with it.
    if let Some((track, name)) = p.tracks.first().and_then(|t| Some((*t, app.engine.session().track(*t)?.name.clone()))) {
        name_field(app, ui, &mut p.name, track, &name);
    }
    if let Some(title) = title {
        ui.add(egui::Label::new(egui::RichText::new(title).small()).truncate());
    }
    ui.horizontal(|ui| {
        if wheel(ui, &mut p.color) {
            paint(app, p);
        }
        ui.add_space(6.0);
        ui.vertical(|ui| side(app, ui, p));
    });
    ui.add_space(4.0);
    if let Some(c) = ui.scope(|ui| swatches(ui, p.color.to_srgb())).inner {
        p.color = hsv(c);
        paint(app, p);
    }
    ui.add_space(4.0);
    own_colors(app, ui, p);
}

/// The track's name, written over to rename it: Enter or a click elsewhere takes it, Escape leaves it.
fn name_field(app: &mut SoundApp, ui: &mut Ui, typed: &mut Option<String>, track: TrackId, name: &str) {
    ui.horizontal(|ui| {
        let label = ui.label(text("Name"));
        let mut shown = typed.clone().unwrap_or_else(|| name.to_owned());
        let field = ui.add(egui::TextEdit::singleline(&mut shown).desired_width(ui.available_width() - 8.0)).labelled_by(label.id);
        if field.changed() {
            *typed = Some(shown);
        }
        if field.lost_focus() {
            let left = ui.input(|i| i.key_pressed(Key::Escape));
            if let Some(new) = typed.take()
                && !left
                && !new.trim().is_empty()
                && new.trim() != name
            {
                let _ = app.run("track.rename", json!({"track": track.0, "name": new.trim()}));
            }
        }
    });
}

/// Colours the tracks as the picker is.
fn paint(app: &mut SoundApp, p: &mut Picker) {
    p.code = None;
    let tracks: Vec<u64> = p.tracks.iter().map(|t| t.0).collect();
    let _ = app.engine.execute_merged("track.color", &json!({"tracks": tracks, "color": p.color.to_srgb()}), &format!("track_color:{}", p.gesture));
}

/// The colour at `at` from the middle of the wheel, 1 at its rim: hue around, from red on the right, saturation outwards.
fn on_wheel(at: egui::Vec2, value: f32) -> Hsva {
    Hsva::new((-at.y.atan2(at.x) / std::f32::consts::TAU).rem_euclid(1.0), at.length().min(1.0), value, 1.0)
}

fn place(c: &Hsva) -> egui::Vec2 {
    let angle = -c.h * std::f32::consts::TAU;
    vec2(angle.cos(), angle.sin()) * c.s
}

/// The wheel, at the brightness `color` has. True when it was changed: by the pointer, or by the arrow keys while it has the
/// focus.
fn wheel(ui: &mut Ui, color: &mut Hsva) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(WHEEL, WHEEL), Sense::click_and_drag());
    let (middle, radius) = (rect.center(), WHEEL / 2.0 - 3.0);
    let mut changed = false;
    if (resp.is_pointer_button_down_on() || resp.dragged())
        && let Some(at) = resp.interact_pointer_pos()
    {
        // From black every hue would be black still: a wheel click there means the colour it shows.
        let value = if color.v < 0.05 { 1.0 } else { color.v };
        *color = on_wheel((at - middle) / radius, value);
        changed = true;
    }
    if resp.has_focus() {
        let locked = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, locked));
        let step = |key, by: f32| if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) { by } else { 0.0 };
        let turn = step(Key::ArrowRight, 0.02) + step(Key::ArrowLeft, -0.02);
        let out = step(Key::ArrowUp, 0.05) + step(Key::ArrowDown, -0.05);
        if turn != 0.0 || out != 0.0 {
            (color.h, color.s) = ((color.h + turn).rem_euclid(1.0), (color.s + out).clamp(0.0, 1.0));
            changed = true;
        }
    }
    let now = code_of(color.to_srgb());
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::ColorWell, true, text("Color wheel"));
        info.current_text_value = Some(now.clone());
        info
    });
    let t = Tokens::current();
    ui.painter().add(Shape::mesh(disc(middle, radius, color.v)));
    let rim = if resp.has_focus() { Stroke::new(2.0, t.text) } else { Stroke::new(1.0, palette_outline(&t)) };
    ui.painter().circle_stroke(middle, radius, rim);
    let at = middle + place(color) * radius;
    ui.painter().circle(at, 6.0, rgb(color.to_srgb()), Stroke::new(3.0, Color32::BLACK));
    ui.painter().circle_stroke(at, 6.0, Stroke::new(1.5, Color32::WHITE));
    changed
}

fn disc(middle: Pos2, radius: f32, value: f32) -> Mesh {
    const AROUND: u32 = 72;
    const OUT: u32 = 8;
    let mut mesh = Mesh::default();
    for ring in 0..=OUT {
        for k in 0..=AROUND {
            let c = Hsva::new(k as f32 / AROUND as f32, ring as f32 / OUT as f32, value, 1.0);
            mesh.colored_vertex(middle + place(&c) * radius, rgb(c.to_srgb()));
            if ring > 0 && k > 0 {
                let (b, a) = (ring * (AROUND + 1) + k, (ring - 1) * (AROUND + 1) + k);
                mesh.add_triangle(a - 1, a, b);
                mesh.add_triangle(a - 1, b, b - 1);
            }
        }
    }
    mesh
}

/// Beside the wheel: brightness, the code, and the colour it was.
fn side(app: &mut SoundApp, ui: &mut Ui, p: &mut Picker) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let half = pos2(r.center().x, r.max.y);
    ui.painter().rect_filled(Rect::from_min_max(r.min, half), 0.0, rgb(p.was));
    ui.painter().rect_filled(Rect::from_min_max(pos2(half.x, r.min.y), r.max), 0.0, rgb(p.color.to_srgb()));
    ui.painter().rect_stroke(r, 0.0, Stroke::new(1.0, palette_outline(&t)), StrokeKind::Inside);
    ui.label(egui::RichText::new(text("Before / now")).small());
    let id = ui.label(text("Brightness (%)")).id;
    let mut bright = f64::from(p.color.v * 100.0).round();
    ui.spacing_mut().slider_width = 100.0;
    if crate::widgets::FineSlider::new(&mut bright, 0.0..=100.0).integer().show(ui).labelled_by(id).changed() {
        p.color.v = (bright / 100.0) as f32;
        paint(app, p);
    }
    ui.horizontal(|ui| {
        let id = ui.label(text("Code")).id;
        let mut code = p.code.clone().unwrap_or_else(|| code_of(p.color.to_srgb()));
        let field = ui.add(egui::TextEdit::singleline(&mut code).desired_width(76.0).char_limit(7)).labelled_by(id);
        if field.changed() {
            if let Some(c) = parse(&code) {
                p.color = hsv(c);
                paint(app, p);
            }
            p.code = Some(code);
        } else if !field.has_focus() {
            p.code = None;
        }
    });
    if ui.button(text("Default")).on_hover_text(text("The color a new track in its place would get")).clicked() {
        p.gesture += 1;
        let tracks: Vec<u64> = p.tracks.iter().map(|t| t.0).collect();
        let _ = app.run("track.color", json!({"tracks": tracks, "color": "default"}));
        if let Some(t) = p.tracks.first().and_then(|t| app.engine.session().track(*t)) {
            p.color = hsv(t.color);
        }
    }
}

/// The palette's swatches; the colour of the one clicked.
fn swatches(ui: &mut Ui, now: [u8; 3]) -> Option<[u8; 3]> {
    let mut picked = None;
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    ui.spacing_mut().interact_size.y = SWATCH;
    for row in 0..PALETTE_ROWS {
        ui.horizontal(|ui| {
            for column in 0..PALETTE_COLUMNS {
                let Some(c) = palette_color(row, column) else { continue };
                let id = egui::Id::unique(("track-color-swatch", row, column));
                if palette_swatch(ui, id, (row, column), c, SWATCH, c == now).clicked() {
                    picked = Some(c);
                }
            }
        });
    }
    picked
}

/// The user's own colours: a click takes one, a right click forgets it, and + keeps the colour shown.
fn own_colors(app: &mut SoundApp, ui: &mut Ui, p: &mut Picker) {
    let now = p.color.to_srgb();
    ui.label(egui::RichText::new(text("My Colors")).small());
    ui.horizontal_wrapped(|ui| {
        let (mut take, mut forget) = (None, None);
        for (i, c) in app.ui.my_colors.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(SWATCH, SWATCH), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, *c == now, format!("{} {}", text("My Colors"), code_of(*c))));
            ui.painter().rect_filled(r, 3.0, rgb(*c));
            let t = Tokens::current();
            let on = *c == now || resp.has_focus();
            ui.painter().rect_stroke(
                r,
                3.0,
                Stroke::new(if on { 2.0 } else { 1.0 }, if on { t.text } else { palette_outline(&t) }),
                StrokeKind::Inside,
            );
            if resp.clicked() {
                take = Some(*c);
            }
            if resp.secondary_clicked() {
                forget = Some(i);
            }
            resp.on_hover_text(text("Click: use it; right-click: remove it"));
        }
        let full = app.ui.my_colors.len() >= MOST || app.ui.my_colors.contains(&now);
        if ui.add_enabled(!full, egui::Button::new("+").small()).on_hover_text(text("Keep this color")).clicked() {
            app.ui.my_colors.push(now);
        }
        if let Some(i) = forget {
            app.ui.my_colors.remove(i);
        }
        if let Some(c) = take {
            p.color = hsv(c);
            paint(app, p);
        }
    });
}

/// `ui.track_color`: `{track?: id, open?: false closes it}` → what it shows. Without `track`, the selected tracks.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let asked = p.get("track").and_then(Value::as_u64).map(TrackId);
    match p.get("open").and_then(Value::as_bool) {
        Some(false) => app.track_color = None,
        opening if opening.is_some() || asked.is_some() => {
            let s = app.engine.session();
            let tracks = asked.map_or_else(|| s.edit.selected_tracks.clone(), |t| vec![t]);
            let ctx = app.docking_context.clone().unwrap_or_default();
            let [x, y, _, _] = app.edit_layout.timeline;
            open(app, &ctx, tracks, Rect::from_min_size(pos2(x, y), egui::Vec2::ZERO));
            if app.track_color.is_none() {
                return Err(text("Select a track first").into());
            }
        }
        _ => {}
    }
    let shown = app.track_color.as_ref();
    Ok(json!({"open": shown.is_some(), "tracks": shown.map(|p| p.tracks.clone()), "color": shown.map(|p| p.color.to_srgb())}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_has_one_place_on_the_wheel_and_one_code() {
        for c in [[255, 0, 0], [12, 200, 90], [80, 80, 255], [201, 199, 3]] {
            let hsva = hsv(c);
            assert_eq!(on_wheel(place(&hsva), hsva.v).to_srgb(), c);
            assert_eq!(parse(&code_of(c)), Some(c));
        }
        assert_eq!(on_wheel(vec2(9.0, 0.0), 1.0).to_srgb(), [255, 0, 0], "past the rim is the rim");
        for wrong in ["", "#12", "12345g", "#1234567", "é1234"] {
            assert_eq!(parse(wrong), None, "{wrong}");
        }
    }
}
