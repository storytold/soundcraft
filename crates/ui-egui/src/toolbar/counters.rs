//! The toolbar's main display: the position, the selection, what is under the pointer, and the keys that clear every
//! solo, mute and freeze.

use super::{SECTION, SMALL_VALUE, fitted, fmt_pos, format_menu_items, keys, paint_fitted, readout, section, solo_mode_items};
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, regular};
use crate::widgets::{context_menu, context_menu_by_key, expose_menu_button, show_focus};
use crate::{SoundApp, icons};
use egui::{Align2, Color32, CornerRadius, Rect, Response, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::shows_sub_counter;
use soundcraft_model::{TrackId, TrackKind};
use soundcraft_time::{TimeFormat, format_length};

const WIDTH: f32 = 339.0;
/// Where the start, end and length begin, right of the main counter.
const SELECTION: f32 = 206.0;
/// The line over the bottom row, and the middle of that row.
const RULE: f32 = 49.5;
const BOTTOM: f32 = 60.5;
/// Where the pointer's position ends in the bottom row, and the level under it begins.
const POINTER_END: f32 = 136.5;
/// The joined keys, with the line around them.
const KEYS: Rect = Rect::from_min_max(pos2(252.0, 53.0), pos2(331.0, 69.0));

fn counter_tokens(app: &SoundApp) -> Tokens {
    let mut t = Tokens::current();
    let palette = app.toolbar_display_palette();
    (t.counter_text, t.counter_bg) = palette.pair(t.counter_text, t.counter_bg);
    t.counter_label = palette.ink_on(t.counter_label, t.counter_bg);
    t.counter_rule = palette.detail(t.counter_rule);
    t.counter_border = palette.detail(t.counter_border);
    t
}

/// Main and sub position counters with their format menus, the selection, and what is under the pointer.
pub(super) fn counters(app: &mut SoundApp, ui: &mut Ui) {
    let t = counter_tokens(app);
    let (main_fmt, sub_fmt, sel) = {
        let e = &app.engine.session().edit;
        (e.main_counter, e.sub_counter.filter(|_| shows_sub_counter(e)), e.selection)
    };
    let pos = app.engine.counter_position();
    section(ui, WIDTH, |ui, r| {
        let r = readout(ui, r, 0.0, SECTION, t.counter_bg, t.counter_border);
        let at = |x: f32, y: f32| r.min + vec2(x, y);
        for y in [6.0..=44.0, 54.0..=66.0] {
            let x = if y.contains(&54.0) { POINTER_END } else { SELECTION };
            ui.painter().vline(r.min.x + x, r.min.y + y.start()..=r.min.y + y.end(), Stroke::new(1.0, t.counter_rule));
        }
        ui.painter().hline(r.min.x + 6.0..=r.max.x - 6.0, r.min.y + RULE, Stroke::new(1.0, t.counter_rule));

        let main = Rect::from_min_max(r.min + vec2(3.0, 3.0), at(SELECTION - 2.0, RULE - 2.0));
        let text = fmt_pos(app, pos, main_fmt);
        // As big as the format allows: a timecode is longer than bars and beats.
        let room = SELECTION - 32.0;
        let digits = fitted(ui.painter(), &text, &[36.0, 31.0, 28.0, 23.0], room, t.counter_text);
        ui.painter().galley(Align2::CENTER_CENTER.anchor_size(at(99.0, 25.5), digits.size()).min, digits, t.counter_text);
        icons::draw(ui.painter(), Rect::from_center_size(at(SELECTION - 10.0, 25.5), vec2(11.0, 11.0)), "triangle_down", t.counter_label);
        let resp = ui.interact(main, ui.scope_id().with("main_counter"), Sense::click());
        show_focus(ui.painter(), main, &resp);
        expose_menu_button(&resp, crate::localization::text("Main Counter"));
        // What the small print of the display used to say.
        let saved = if app.engine.is_dirty() { "modified" } else { "saved" };
        let audio = app.player().map_or("no audio engine", |p| if p.silent { "silent clock" } else { "audio on" });
        let status = format!("{} · {}", crate::localization::text(saved), crate::localization::text(audio));
        egui::Popup::menu(&resp).show(|ui| format_menu_items(app, ui, Some(main_fmt), "view.main_counter"));
        resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(status.as_str()));
        resp.on_hover_text(status);

        let s = app.engine.session();
        let rows = [
            ("Start", fmt_pos(app, sel.start, main_fmt)),
            ("End", fmt_pos(app, sel.end, main_fmt)),
            ("Length", format_length(sel.start, sel.len(), main_fmt, s.sample_rate, &s.tempo, s.frame_rate)),
        ];
        for (i, (label, value)) in rows.into_iter().enumerate() {
            let y = 12.0 + 14.2 * i as f32;
            let label =
                ui.painter().text(at(SELECTION + 8.0, y), Align2::LEFT_CENTER, crate::localization::text(label), regular(11.0), t.counter_label);
            let right = at(WIDTH - 8.0, y);
            paint_fitted(ui.painter(), right, &value, SMALL_VALUE, right.x - label.max.x - 4.0, t.counter_text);
        }

        pointer_row(app, ui, r, sub_fmt.map(|f| (f, fmt_pos(app, pos, f))), main_fmt);
        clear_keys(app, ui, KEYS.translate(r.min.to_vec2()));
    });
}

/// The bottom row up to the keys: where the pointer is over the tracks, or the sub counter, and how loud the clip under
/// the pointer is there.
fn pointer_row(app: &mut SoundApp, ui: &mut Ui, r: Rect, sub: Option<(TimeFormat, String)>, main_fmt: TimeFormat) {
    let t = counter_tokens(app);
    let y = r.min.y + BOTTOM;
    let under = under_pointer(app, ui);
    const NOTHING: &str = "–";
    let place = Rect::from_min_max(pos2(r.min.x + 3.0, r.min.y + RULE + 2.0), pos2(r.min.x + POINTER_END - 1.0, r.max.y - 2.0));
    let resp = ui.interact(place, ui.scope_id().with("sub_counter"), Sense::click());
    let (label, name, value) = match &sub {
        Some((_, value)) => ("Sub", "Sub Counter", value.clone()),
        None => ("Cursor", "Cursor", under.as_ref().map_or(NOTHING.into(), |u| fmt_pos(app, u.at, main_fmt))),
    };
    let label = ui.painter().text(pos2(r.min.x + 9.0, y), Align2::LEFT_CENTER, crate::localization::text(label), regular(11.0), t.counter_label);
    let right = r.min.x + POINTER_END - 9.5;
    paint_fitted(ui.painter(), pos2(right, y), &value, SMALL_VALUE, right - label.max.x - 4.0, t.counter_text);
    show_focus(ui.painter(), place, &resp);
    expose_menu_button(&resp, crate::localization::text(name));
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(value));
    egui::Popup::menu(&resp).show(|ui| {
        if ui.choice(sub.is_none(), crate::localization::text("Cursor")).clicked() {
            let _ = app.run("view.sub_counter", json!({"visible": false}));
        }
        ui.rule();
        ui.caption(crate::localization::text("Sub Counter"));
        format_menu_items(app, ui, sub.as_ref().map(|s| s.0), "view.sub_counter");
    });
    resp.on_hover_text(crate::localization::text(if sub.is_some() {
        "The position in a second format. Click to choose another, or to show where the pointer is"
    } else {
        "Where the pointer is over the tracks. Click to show a second counter here"
    }));

    let level = under.and_then(|u| u.level).map_or(NOTHING.into(), |db| if db.is_finite() { format!("{db:.1} dB") } else { "−∞ dB".into() });
    let place = Rect::from_min_max(pos2(r.min.x + POINTER_END + 1.0, place.min.y), pos2(r.min.x + KEYS.min.x - 4.0, place.max.y));
    icons::draw(ui.painter(), Rect::from_center_size(pos2(r.min.x + 151.5, y), vec2(15.0, 15.0)), "level", t.counter_label);
    paint_fitted(ui.painter(), pos2(r.min.x + 219.0, y), &level, SMALL_VALUE, 58.0, t.counter_text);
    let resp = ui.interact(place, ui.scope_id().with("pointer_level"), Sense::hover());
    let tip = crate::localization::text("Level of the clip under the pointer");
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, &level));
    resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(tip));
    resp.on_hover_text(tip);
}

/// What is under the pointer in the Edit window's tracks.
struct UnderPointer {
    at: i64,
    /// The peak in dB of the audio clip there.
    level: Option<f32>,
}

/// `None` while the pointer is elsewhere, or a menu or window lies between.
fn under_pointer(app: &SoundApp, ui: &Ui) -> Option<UnderPointer> {
    let pointer = ui.ctx().pointer_latest_pos()?;
    if ui.ctx().layer_id_at(pointer).is_some_and(|layer| layer != ui.layer_id()) {
        return None;
    }
    let (at, clip) = crate::edit_window::at_pointer(app, pointer)?;
    let s = app.engine.session();
    let peak = clip.and_then(|(track, clip)| crate::waveform::peak_at(ui.ctx(), s, clip, track.channels(), at));
    Some(UnderPointer { at, level: peak.map(|peak| 20.0 * peak.log10()) })
}

/// The joined keys that clear every solo, mute and freeze. Each glows in its colour while there is something to clear.
fn clear_keys(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let colours = Tokens::current().panel_keys;
    // A basic folder has no audio path, so a solo or mute stored on one doesn't count (#2002).
    let audible = |tr: &&soundcraft_model::Track| tr.kind != TrackKind::BasicFolder;
    let tracks = &app.engine.session().tracks;
    let solo = tracks.iter().filter(audible).any(|tr| tr.mixer.solo);
    let mute = tracks.iter().filter(audible).any(|tr| tr.mixer.mute);
    let frozen: Vec<TrackId> = tracks.iter().filter(|tr| tr.frozen).map(|tr| tr.id).collect();

    let text = crate::localization::text;
    let palette = app.toolbar_display_palette();
    let off = palette.key(colours.off);
    let [s, m, f] = keys::panel_row(ui.painter(), r, [25.0; 3], palette.color(colours.line));
    let [left, middle, right] = [0, 1, 2].map(|i| keys::joined(keys::SMALL_CORNER, i, 3));
    // The visible letter leads the name, in every language.
    let resp = clear_key(ui, (s, left), "S", text("S, Solo: Clear All Solos"), "Clear All Solos", (off, solo.then_some(colours.solo)));
    let clear = solo && resp.clicked() && !context_menu_by_key(&resp);
    // Its right-click menu picks the solo mode and Latch or X-OR, as Options › Solo Mode does.
    context_menu(&resp, app.dialogs.open.is_none(), |ui| solo_mode_items(app, ui));
    if clear {
        let _ = app.run("mix.clear_solos", json!({}));
    }
    let name = format!("M, {}", text("Clear All Mutes"));
    if clear_key(ui, (m, middle), "M", &name, "Clear All Mutes", (off, mute.then_some(colours.mute))).clicked() && mute {
        let _ = app.run("mix.clear_mutes", json!({}));
    }
    let name = text("Clear All Freezes");
    let lit = (!frozen.is_empty()).then_some(colours.freeze);
    if clear_key(ui, (f, right), "", name, "Clear All Freezes", (off, lit)).clicked() && lit.is_some() {
        let _ = app.run("track.freeze", json!({"tracks": frozen, "value": false}));
    }
}

/// One of them, showing `letter`, or a snowflake without one. `lit` are its colours while there is something to clear.
/// Not craft-ui's button, which reports no secondary click: the solo key has a menu.
fn clear_key(
    ui: &mut Ui,
    (r, corners): (Rect, CornerRadius),
    letter: &str,
    name: &str,
    tip: &'static str,
    (off, lit): ([Color32; 2], Option<[Color32; 2]>),
) -> Response {
    let resp = ui.interact(r, ui.scope_id().with(tip), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), lit.is_some(), name));
    let resp = resp.on_hover_text(crate::localization::text(tip));
    let ink = keys::panel_face(ui.painter(), r, &resp, corners, lit.unwrap_or(off));
    // Not colour alone: a lit key also has a line under its letter.
    let body = if lit.is_some() { r.translate(vec2(0.0, -1.0)) } else { r };
    if letter.is_empty() {
        icons::draw(ui.painter(), Rect::from_center_size(body.center(), vec2(11.0, 11.0)), "snowflake", ink);
    } else {
        keys::panel_text(ui.painter(), body, letter, ink);
    }
    if lit.is_some() {
        ui.painter().rect_filled(clear_key_cue(r), 0.0, ink);
    }
    resp
}

/// The line under the letter of a lit key.
fn clear_key_cue(r: Rect) -> Rect {
    Rect::from_min_max(pos2(r.center().x - 4.0, r.max.y - 2.0), pos2(r.center().x + 4.0, r.max.y - 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line that says a key is lit without colour is on the key, and under its letter.
    #[test]
    fn the_line_of_a_lit_key_is_on_it() {
        let key = Rect::from_min_size(pos2(1.0, 54.0), vec2(25.0, 14.0));
        let line = clear_key_cue(key);
        assert!(key.contains_rect(line) && line.min.y > key.center().y && line.is_positive());
    }
}
