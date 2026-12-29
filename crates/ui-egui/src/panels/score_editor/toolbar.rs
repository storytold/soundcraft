//! The two rows over the page: playback, tools and note values; what is shown and how.

use super::{Tool, keys, run};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, mono};
use crate::widgets::icon_button;
use egui::{Color32, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::score::{Clefs, FINEST, KEY_NAMES, ScoreSetup, clef_of};

const KEY: egui::Vec2 = vec2(28.0, 26.0);

pub(super) fn tools(app: &mut SoundApp, ui: &mut Ui) {
    if icon_button(ui, KEY, "rtz", false, "Return to Zero").clicked() {
        run(app, "transport.rtz", &json!({}), None);
    }
    let playing = app.is_playing();
    if icon_button(ui, KEY, "play", playing, "Play").clicked() {
        run(app, "transport.toggle", &json!({}), None);
    }
    let s = app.engine.session_arc();
    let b = s.tempo.bar_beat_at(app.position(), s.sample_rate);
    ui.label(egui::RichText::new(format!("{}|{}", b.bar, b.beat)).font(mono(14.0)));
    ui.separator();
    for (tool, icon, tip) in [
        (Tool::Select, "arrow", "Select and move notes (Esc)"),
        (Tool::Write, "pencil", "Write notes with the mouse, or with the letters A to G (N)"),
        (Tool::Erase, "eraser", "Remove notes"),
    ] {
        if icon_button(ui, KEY, icon, app.score.tool == tool, tip).clicked() {
            app.score.tool = tool;
        }
    }
    ui.separator();
    for (part, tip) in [
        (1, "Whole note (1)"),
        (2, "Half note (2)"),
        (4, "Quarter note (3)"),
        (8, "Eighth note (4)"),
        (16, "Sixteenth note (5)"),
        (32, "Thirty-second note (6)"),
    ] {
        if drawn(ui, app.score.part == part, tip, |p, r, c| value(p, r, part, c)) {
            keys::value(app, part);
        }
    }
    if drawn(ui, app.score.dotted, "Dotted (.)", |p, r, c| {
        p.circle_filled(r.center(), 3.0, c);
    }) {
        app.score.dotted = !app.score.dotted;
        app.score.triplet = false;
        keys::lengthen(app);
    }
    if drawn(ui, app.score.triplet, "Triplet (T)", |p, r, c| {
        p.text(r.center(), egui::Align2::CENTER_CENTER, "3", crate::theme::bold(14.0), c);
    }) {
        app.score.triplet = !app.score.triplet;
        app.score.dotted = false;
        keys::lengthen(app);
    }
    ui.separator();
    for (sign, tip) in [(-1, "Flat"), (0, "Natural"), (1, "Sharp")] {
        if drawn(ui, app.score.sign == Some(sign), tip, |p, r, c| alteration(p, r, sign, c)) {
            let on = app.score.sign == Some(sign);
            app.score.sign = if on { None } else { Some(sign) };
        }
    }
    ui.separator();
    let some = !app.score.selected.is_empty();
    ui.add_enabled_ui(some, |ui| {
        for (label, by, tip) in [("−8", -12, "Down an octave"), ("+8", 12, "Up an octave")] {
            if ui.button(label).on_hover_text(text(tip)).accessible_name(text(tip)).clicked() {
                keys::transpose(app, by);
            }
        }
        if ui.button(text("Delete")).clicked() {
            keys::delete(app);
        }
    });
}

/// A key with a sign of music on it.
fn drawn(ui: &mut Ui, on: bool, tip: &str, draw: impl FnOnce(&egui::Painter, Rect, Color32)) -> bool {
    let t = Tokens::current();
    let (r, resp) = ui.allocate_exact_size(KEY, Sense::click());
    let tip = text(tip);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, tip));
    let fill = if on {
        t.accent
    } else if resp.hovered() {
        t.panel_bg2
    } else {
        t.panel_bg
    };
    ui.painter().rect(r.shrink(1.0), 3.0, fill, Stroke::new(1.0, t.border), StrokeKind::Inside);
    draw(ui.painter(), r, if on { Color32::WHITE } else { t.text });
    crate::widgets::show_focus(ui.painter(), r, &resp);
    resp.on_hover_text(tip).clicked()
}

fn value(p: &egui::Painter, r: Rect, part: u32, c: Color32) {
    let at = if part == 1 { r.center() } else { pos2(r.center().x - 2.5, r.bottom() - 7.5) };
    let round: Vec<_> = (0..16)
        .map(|k| {
            let a = k as f32 / 16.0 * std::f32::consts::TAU;
            let (x, y) = (a.cos() * 4.6, a.sin() * 3.0);
            at + vec2(x * 0.94 + y * 0.34, y * 0.94 - x * 0.34)
        })
        .collect();
    if part <= 2 {
        p.add(Shape::closed_line(round, Stroke::new(1.6, c)));
    } else {
        p.add(Shape::convex_polygon(round, c, Stroke::NONE));
    }
    if part == 1 {
        return;
    }
    let (foot, top) = (at + vec2(4.2, -1.0), pos2(at.x + 4.2, r.top() + 4.0));
    p.line_segment([foot, top], Stroke::new(1.3, c));
    for k in 0..part.trailing_zeros().saturating_sub(2) {
        let y = top.y + 3.6 * k as f32;
        p.line_segment([pos2(top.x, y), pos2(top.x + 5.0, y + 5.0)], Stroke::new(1.6, c));
    }
}

fn alteration(p: &egui::Painter, r: Rect, sign: i8, c: Color32) {
    let (m, thin, thick) = (r.center(), Stroke::new(1.2, c), Stroke::new(2.0, c));
    let line = |x1: f32, y1: f32, x2: f32, y2: f32, s: Stroke| {
        p.line_segment([m + vec2(x1, y1), m + vec2(x2, y2)], s);
    };
    match sign {
        -1 => {
            line(-3.0, -8.0, -3.0, 6.0, thin);
            let round = [(-3.0, 0.0), (1.0, -2.0), (3.0, 0.5), (0.5, 4.0), (-3.0, 6.0)];
            p.add(Shape::line(round.into_iter().map(|(x, y)| m + vec2(x, y)).collect(), Stroke::new(1.6, c)));
        }
        0 => {
            line(-2.5, -8.0, -2.5, 4.0, thin);
            line(2.5, -4.0, 2.5, 8.0, thin);
            line(-2.5, -2.5, 2.5, -4.0, thick);
            line(-2.5, 4.0, 2.5, 2.5, thick);
        }
        _ => {
            line(-1.8, -7.0, -1.8, 8.0, thin);
            line(1.8, -8.0, 1.8, 7.0, thin);
            line(-4.5, -1.8, 4.5, -3.6, thick);
            line(-4.5, 3.6, 4.5, 1.8, thick);
        }
    }
}

pub(super) fn setup(app: &mut SoundApp, ui: &mut Ui) {
    let s = app.engine.session_arc();
    let shown = text(if app.score.all { "All MIDI Tracks" } else { "Selected Tracks" });
    let combo = egui::ComboBox::from_id_salt("score_tracks").selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(&mut app.score.all, false, text("Selected Tracks"));
        ui.selectable_value(&mut app.score.all, true, text("All MIDI Tracks"));
    });
    combo.response.accessible_name(text("Tracks Shown"));
    clef(app, ui, &s);
    key(app, ui, &s);
    let mut set = ScoreSetup::from_session(&s);
    let was = set.clone();
    let name = |f: u32| {
        text(if f == 8 {
            "Eighths"
        } else if f == 32 {
            "Thirty-seconds"
        } else {
            "Sixteenths"
        })
    };
    let combo = egui::ComboBox::from_id_salt("score_finest").width(110.0).selected_text(name(set.finest)).show_ui(ui, |ui| {
        for f in FINEST {
            ui.selectable_value(&mut set.finest, f, name(f));
        }
    });
    combo.response.on_hover_text(text("The shortest notes written. What is played isn't changed.")).accessible_name(text("Shortest Note"));
    ui.checkbox(&mut set.triplets, text("Triplets"));
    if set != was {
        run(app, "file.score_setup", &json!({"finest": set.finest, "triplets": set.triplets}), None);
    }
    ui.separator();
    let mut percent = app.score.zoom * 100.0;
    let zoom = ui.add(egui::Slider::new(&mut percent, 40.0..=250.0).fixed_decimals(0).suffix(" %"));
    if zoom.accessible_name(text("Zoom")).changed() {
        app.score.zoom = percent / 100.0;
    }
    ui.checkbox(&mut app.score.follow, text("Follow Playback"));
    ui.separator();
    if ui.button(text("Title...")).clicked() {
        crate::menus::invoke_menu(app, "file.score_setup", "File > Score Setup...");
    }
    if ui.button(text("PDF...")).on_hover_text(text("Writes the score as A4 pages, to print or send")).clicked() {
        crate::menus::invoke_menu(app, "file.print_score", "File > Print Score...");
    }
    if ui.button(text("MusicXML...")).on_hover_text(text("For MuseScore and other notation programs")).clicked() {
        crate::menus::invoke_menu(app, "file.export_sibelius", "File > Export > MusicXML...");
    }
}

fn clef_name(c: Option<Clefs>) -> &'static str {
    text(match c {
        None => "Clef: Automatic",
        Some(Clefs::Treble) => "Treble Clef",
        Some(Clefs::Bass) => "Bass Clef",
        Some(Clefs::Piano) => "Two Staves (Piano)",
        Some(Clefs::TrebleDown) => "Guitar (an Octave Lower)",
        Some(Clefs::BassDown) => "Bass Guitar (an Octave Lower)",
        Some(Clefs::Alto) => "Alto Clef",
    })
}

/// The clef of the track last clicked in, or of the first one.
fn clef(app: &mut SoundApp, ui: &mut Ui, s: &soundcraft_model::Session) {
    let parts = &app.score.shown.score.parts;
    let Some(track) = app.score.caret.map(|c| c.0).filter(|t| parts.iter().any(|p| p.track == *t)).or_else(|| parts.first().map(|p| p.track)) else {
        return;
    };
    let now = clef_of(s, track);
    let mut set = None;
    let combo = egui::ComboBox::from_id_salt("score_clef").width(150.0).selected_text(clef_name(now)).show_ui(ui, |ui| {
        if ui.selectable_label(now.is_none(), clef_name(None)).clicked() {
            set = Some("auto");
        }
        for (id, c) in Clefs::ALL {
            if ui.selectable_label(now == Some(c), clef_name(Some(c))).clicked() {
                set = Some(id);
            }
        }
    });
    let name = s.track(track).map(|t| t.name.clone()).unwrap_or_default();
    let tip = crate::localized_format!("Clef of {track}", track = name);
    combo.response.on_hover_text(&tip).accessible_name(tip);
    if let Some(id) = set {
        run(app, "score.clef", &json!({"track": track.0, "clef": id}), None);
    }
}

fn key(app: &mut SoundApp, ui: &mut Ui, s: &soundcraft_model::Session) {
    let named = |tonic: &str, minor: bool| {
        let sign = tonic.get(1..).unwrap_or_default().replace('#', "♯").replace('b', "♭");
        let note = format!("{}{sign}", text(tonic.get(..1).unwrap_or("C")));
        format!("{note} {}", text(if minor { "minor" } else { "major" }))
    };
    let now = app.score.shown.score.bars.first().map(|b| b.key).unwrap_or_default();
    let of = |k: soundcraft_engine::score::Key| {
        let names = KEY_NAMES.get((k.fifths + 7).clamp(0, 14) as usize).copied().unwrap_or(("C", "A"));
        named(if k.minor { names.1 } else { names.0 }, k.minor)
    };
    let auto = s.key_signatures.is_empty();
    let shown = if auto { format!("{} ({})", of(now), text("found")) } else { of(now) };
    let mut set = None;
    let combo = egui::ComboBox::from_id_salt("score_key").width(130.0).selected_text(shown).height(420.0).show_ui(ui, |ui| {
        for minor in [false, true] {
            for (a, b) in KEY_NAMES {
                let tonic = if minor { b } else { a };
                if ui.button(named(tonic, minor)).clicked() {
                    set = Some(format!("{tonic} {}", if minor { "minor" } else { "major" }));
                    ui.close();
                }
            }
            ui.separator();
        }
    });
    combo.response.accessible_name(text("Key"));
    if let Some(k) = set {
        run(app, "event.add_key_change", &json!({"key": k, "at": 0}), None);
    }
}
