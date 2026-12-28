//! Four optional columns beside the track headers (View › Edit Window Views): the preamp's trim, the MIDI Real-Time Properties,
//! the markers of the track, and its color.

use super::{Rect, Sense, SoundApp, Stroke, Tokens, Track, TrackKind, Ui, json, pos2, regular, rgb, vec2};
use crate::localization::text;
use crate::widgets::{inset, show_focus};
use egui::Color32;
use soundcraft_model::MarkerId;

/// The column's background, and its own `Ui`.
fn column(ui: &mut Ui, r: Rect, name: &str, bg: Color32) -> Ui {
    ui.painter().rect_filled(r, 0.0, bg);
    ui.painter().vline(r.min.x, r.y_range(), Stroke::new(1.0, Tokens::current().border));
    ui.new_child(egui::UiBuilder::new().id_salt(("edit_column", name)).max_rect(r))
}

/// A number dragged or typed in `r`.
fn number(ui: &mut Ui, r: Rect, name: String, drag: egui::DragValue<'_>) -> egui::Response {
    inset(ui.painter(), r, Tokens::current().counter_bg);
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(&name));
    c.spacing_mut().interact_size.y = r.height();
    c.style_mut().override_font_id = Some(regular(10.0));
    c.add_sized(r.size(), drag).accessible_name(name)
}

/// Mic Preamps: the level the input of an audio track enters the inserts at.
pub(super) fn preamp(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, bg: Color32) {
    let mut ui = column(ui, r, "mic_preamps", bg);
    if track.kind != TrackKind::Audio || r.height() < 20.0 {
        return;
    }
    let mut db = track.mixer.trim_db;
    let field = Rect::from_min_size(r.min + vec2(5.0, 3.0), vec2(r.width() - 9.0, 15.0));
    let drag = egui::DragValue::new(&mut db).range(-24.0..=24.0).speed(0.1).suffix(" dB").max_decimals(1);
    let resp = number(&mut ui, field, format!("{}, {}", text("Input Trim"), track.name), drag);
    let step = format!("trim:{}", track.id.0);
    if resp.changed() {
        let _ = app.engine.execute_merged("mix.trim", &json!({"tracks": [track.id.0], "db": db}), &step);
    }
    crate::widgets::end_value_edit(&mut app.engine, &resp, &step);
}

/// Real-Time Properties: what playback changes in a track's MIDI notes, which stay as they are.
pub(super) fn realtime(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, bg: Color32) {
    let mut ui = column(ui, r, "realtime_properties", bg);
    if !matches!(track.kind, TrackKind::Midi | TrackKind::Instrument) {
        return;
    }
    let t = Tokens::current();
    for (k, (key, label, plain, range, speed)) in REALTIME.into_iter().enumerate() {
        let row = Rect::from_min_size(r.min + vec2(4.0, 3.0 + 17.0 * k as f32), vec2(r.width() - 7.0, 15.0));
        if row.max.y > r.max.y - 1.0 {
            break;
        }
        ui.painter().with_clip_rect(row).text(row.left_center(), egui::Align2::LEFT_CENTER, text(label), regular(9.0), t.text_dim);
        let field = (key, label, plain, range, speed);
        realtime_field(app, track, field, |name, drag| number(&mut ui, row.with_min_x(row.max.x - 42.0), name, drag));
    }
}

/// Key, name, the value that changes nothing, range and drag speed.
type RealtimeField = (&'static str, &'static str, f64, std::ops::RangeInclusive<f64>, f64);

const REALTIME: [RealtimeField; 4] = [
    ("velocity", "Velocity", 0.0, -127.0..=127.0, 0.5),
    ("transpose", "Transpose", 0.0, -127.0..=127.0, 0.1),
    ("duration", "Duration", 100.0, 1.0..=1000.0, 1.0),
    ("delay", "Delay (ticks)", 0.0, -3840.0..=3840.0, 2.0),
];

fn realtime_field(app: &mut SoundApp, track: &Track, field: RealtimeField, show: impl FnOnce(String, egui::DragValue<'_>) -> egui::Response) {
    let (key, label, plain, range, speed) = field;
    let was = app.engine.session().edit.values.get(&format!("rtp.{}.{key}", track.id.0)).copied().unwrap_or(plain);
    let mut v = was;
    let drag = egui::DragValue::new(&mut v).range(range).speed(speed).max_decimals(0).suffix(if key == "duration" { " %" } else { "" });
    let resp = show(format!("{}, {}", text(label), track.name), drag);
    let step = format!("rtp-{key}:{}", track.id.0);
    // A double-click types; an Alt-click takes the change off.
    if resp.clicked() && resp.ctx.input(|i| i.modifiers.alt) {
        v = plain;
    }
    if v != was {
        let _ = app.engine.execute_merged("event.midi_rtp", &json!({"tracks": [track.id.0], key: v}), &step);
    }
    crate::widgets::end_value_edit(&mut app.engine, &resp, &step);
}

/// The same, in a line, for the MIDI editor.
pub(crate) fn realtime_line(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    ui.label(egui::RichText::new(text("As it plays:")).strong());
    for field in REALTIME {
        ui.label(text(field.1));
        realtime_field(app, track, field, |name, drag| ui.add(drag).accessible_name(name));
        ui.add_space(8.0);
    }
}

/// Marker Controls: to the track's marker before or after the edit cursor, and a new one at it.
pub(super) fn markers(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, bg: Color32) {
    let mut ui = column(ui, r, "marker_controls", bg);
    if r.height() < 20.0 {
        return;
    }
    let s = app.engine.session();
    let here = if app.is_playing() { app.position() } else { s.edit.selection.start };
    let own = || s.markers.iter().filter(|m| m.track == Some(track.id));
    let before = own().filter(|m| m.start < here).max_by_key(|m| (m.start, m.id)).map(|m| (m.id, m.number));
    let after = own().filter(|m| m.start > here).min_by_key(|m| (m.start, m.id)).map(|m| (m.id, m.number));
    let mut c = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_size(r.min + vec2(4.0, 3.0), vec2(r.width() - 6.0, 17.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    c.spacing_mut().item_spacing.x = 2.0;
    let mut key = |sign: &str, tip: &str, on: bool| {
        let name = format!("{}, {}", text(tip), track.name);
        let button = egui::Button::new(egui::RichText::new(sign).font(regular(10.0))).min_size(vec2(20.0, 16.0)).small();
        let resp = c.add_enabled(on, button).on_hover_text(text(tip));
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, &name));
        resp.clicked()
    };
    let go = |to: Option<(MarkerId, u32)>| to.map(|(_, number)| ("markers.recall", json!({"number": number})));
    let mut ask = None;
    if key("◀", "Previous marker of this track", before.is_some()) {
        ask = go(before);
    }
    if key("+", "New marker on this track", true) {
        ask = Some(("markers.add", json!({"at": here.max(0), "track": track.id.0})));
    }
    if key("▶", "Next marker of this track", after.is_some()) {
        ask = go(after);
    }
    if let Some((command, p)) = ask {
        let _ = app.run(command, p);
    }
}

/// Pinned Tracks: whether the track stays at the top while the others scroll.
pub(super) fn pin(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, bg: Color32) {
    let mut ui = column(ui, r, "pinned_tracks", bg);
    let key = Rect::from_min_size(r.min + vec2(7.0, 4.0), vec2(20.0, 18.0));
    let resp = toggle(&mut ui, key, track.pinned, format!("{}, {}", text("Pin at the top"), track.name));
    let ink = if track.pinned { Color32::BLACK } else { Tokens::current().text };
    crate::icons::draw(ui.painter(), Rect::from_center_size(key.center(), vec2(12.0, 12.0)), "pin", ink);
    if resp.on_hover_text(text("Pin at the top")).clicked() {
        let _ = app.run("track.pin", json!({"tracks": [track.id.0], "value": !track.pinned}));
    }
}

/// Object: whether the track is a part of the bed, or an object with a place of its own in the ADM file.
pub(super) fn object(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, bg: Color32) {
    let mut ui = column(ui, r, "object", bg);
    if can_be_object(track) && r.height() >= 20.0 {
        object_key(app, &mut ui, track, Rect::from_min_size(r.min + vec2(4.0, 4.0), vec2(r.width() - 7.0, 18.0)));
    }
}

/// Whether `track` has a sound of its own to be an object.
pub(crate) fn can_be_object(track: &Track) -> bool {
    track.kind.is_audio_path() && track.kind != TrackKind::Master
}

/// The Bed/Object button of `track`.
pub(crate) fn object_key(app: &mut SoundApp, ui: &mut Ui, track: &Track, key: Rect) {
    let on = app.engine.session().edit.flag(&format!("object.{}", track.id.0));
    let resp = toggle(ui, key, on, format!("{}, {}", text("Object"), track.name));
    let ink = if on { Color32::BLACK } else { Tokens::current().text };
    ui.painter().text(key.center(), egui::Align2::CENTER_CENTER, text(if on { "Object" } else { "Bed" }), regular(10.0), ink);
    if resp.on_hover_text(text("Object: kept apart in the ADM file, with its position. Bed: mixed with the others")).clicked() {
        let _ = app.run("track.object", json!({"tracks": [track.id.0], "object": !on}));
    }
}

fn toggle(ui: &mut Ui, r: Rect, on: bool, name: String) -> egui::Response {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with(("toggle", &name)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &name));
    ui.painter().rect_filled(r, 3.0, if on { t.accent } else { t.button });
    show_focus(ui.painter(), r, &resp);
    resp
}

/// Track Color: the color, large; a click opens the wheel.
pub(super) fn color(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let ui = column(ui, r, "track_color", Tokens::current().panel_bg2);
    let band = r.shrink(3.0);
    let resp = ui.interact(band, ui.scope_id().with(("track_color_column", track.id.0)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}, {}", text("Track Color"), track.name)));
    ui.painter().rect_filled(band, 2.0, rgb(track.color));
    show_focus(ui.painter(), band, &resp);
    let clicked = resp.clicked();
    resp.on_hover_text(text("Click: track color"));
    if clicked {
        crate::track_color::clicked(app, &ui, track.id, Rect::from_min_max(pos2(band.min.x, band.min.y), band.max), super::tracks::in_edit_window);
    }
}

#[cfg(test)]
mod tests {
    use crate::{Services, SoundApp};
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    #[test]
    fn the_columns_change_the_track_beside_them() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        app.run("track.new", json!({"name": "Bass", "kind": "midi"})).unwrap();
        for view in ["mic_preamps", "realtime_properties", "marker_controls", "track_color"] {
            app.run(&format!("view.edit_{view}"), json!({"value": true})).unwrap();
        }
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1400.0, 800.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(5);
        h.get_by_label("Input Trim, Vox");
        assert!(h.query_by_label("Input Trim, Bass").is_none() && h.query_by_label("Transpose, Vox").is_none());
        h.get_by_label("Transpose, Bass");
        h.get_by_label("New marker on this track, Vox").click();
        h.run_steps(4);
        let s = h.state().engine.session();
        assert_eq!(s.markers.iter().map(|m| m.track).collect::<Vec<_>>(), [Some(s.tracks[0].id)]);
        h.get_by_label("Track Color, Bass").click();
        h.run_steps(3);
        assert_eq!(h.state_mut().run("ui.track_color", json!({})).unwrap()["open"], true);
    }
}
