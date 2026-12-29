//! Window › Trim and Downmix: how a surround or height mix sounds on fewer speakers, and listening to it that way.

use crate::SoundApp;
use crate::localization::text;
use egui::{Button, RichText, Slider, vec2};
use serde_json::{Value, json};
use soundcraft_mix::downmix::{Downmix, OFF_DB};

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_downmix;
    if !open {
        return;
    }
    let window = crate::window_style::window(text("Trim and Downmix"))
        .id(egui::Id::unique("Trim and Downmix"))
        .default_pos(ctx.content_rect().center() - egui::vec2(230.0, 260.0));
    let shown = window.open(&mut open).default_size(vec2(460.0, 420.0)).resizable(false).show(ctx, |ui| body(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_downmix = open;
}

fn body(app: &mut SoundApp, ui: &mut egui::Ui) {
    let main = app.engine.session().main_format();
    ui.label(crate::localized_format!("Main output: {}", text(main.label())));
    let folds = Downmix::ALL.iter().any(|d| d.folds(main));
    if !folds {
        ui.label(RichText::new(text("The mix is in stereo: there is nothing to fold down. Choose a surround format in Setup › I/O first.")).small());
    }
    let Ok(now) = app.engine.execute("setup.downmix", &json!({})) else { return };
    let mut set: Vec<Value> = Vec::new();
    ui.horizontal(|ui| {
        ui.label(text("Listen in"));
        let choices = std::iter::once(("off", text("Full format"), true)).chain(Downmix::ALL.iter().map(|d| (d.label(), d.label(), d.folds(main))));
        for (id, label, there) in choices {
            if ui.add_enabled(there, Button::selectable(now["monitor"] == id, label)).clicked() {
                set.push(json!({"monitor": id}));
            }
        }
    });
    ui.separator();
    for d in Downmix::ALL {
        ui.strong(d.label());
        let trims = &now[d.label()];
        egui::Grid::new(("downmix", d.label())).num_columns(2).show(ui, |ui| {
            for (key, label, on) in [("surround_db", "Surround trim", true), ("height_db", "Height trim", main.has_height())] {
                level(ui, text(label), &trims[key], (-24.0, 6.0), on && d.folds(main))
                    .into_iter()
                    .for_each(|v| set.push(json!({"for": d.label(), key: v})));
            }
            let label = ui.label(text("Heights go to"));
            let mut place = trims["height_place"].as_f64().unwrap_or(0.5);
            let slider = Slider::new(&mut place, 0.0..=1.0).step_by(0.01).custom_formatter(|v, _| match v {
                v if v <= 0.0 => text("Front").into(),
                v if v >= 1.0 => text("Surrounds").into(),
                v => format!("{:.0} / {:.0}", (1.0 - v) * 100.0, v * 100.0),
            });
            if ui.add_enabled(d.folds(main) && main.has_height(), slider).labelled_by(label.id).changed() {
                set.push(json!({"for": d.label(), "height_place": place}));
            }
            ui.end_row();
            if d == Downmix::Stereo {
                level(ui, text("Center"), &now["center_db"], (-12.0, 6.0), folds).into_iter().for_each(|v| set.push(json!({"center_db": v})));
                level(ui, text("LFE"), &now["lfe_db"], (OFF_DB, 6.0), folds).into_iter().for_each(|v| set.push(json!({"lfe_db": v})));
            }
        });
        if d == Downmix::Stereo {
            ui.horizontal(|ui| {
                for (id, label, hint) in [
                    ("lo_ro", "Lo/Ro", "Plain stereo: each surround on its side"),
                    ("lt_rt", "Lt/Rt", "The surrounds out of phase, for a matrix decoder to find"),
                ] {
                    if ui.selectable_label(now["stereo"] == id, label).on_hover_text(text(hint)).clicked() {
                        set.push(json!({"stereo": id}));
                    }
                }
            });
        }
        ui.add_space(4.0);
    }
    ui.separator();
    ui.horizontal(|ui| {
        if ui.button(text("Reset")).clicked() {
            set.push(json!({"reset": true}));
        }
        ui.label(RichText::new(text("A bounce folded down uses these settings; other bounces don't change.")).small());
    });
    for p in set {
        let _ = app.run("setup.downmix", p);
    }
}

/// A level in dB, off at the bottom of a range that goes down to [`OFF_DB`]. The new one once it is moved.
fn level(ui: &mut egui::Ui, name: &str, now: &Value, (low, high): (f64, f64), on: bool) -> Option<f64> {
    let label = ui.label(name);
    let mut db = now.as_f64().unwrap_or(0.0);
    let shown = |v: f64, _: std::ops::RangeInclusive<usize>| if v <= OFF_DB { text("Off").into() } else { format!("{v:+.1} dB") };
    let resp = ui.add_enabled(on, Slider::new(&mut db, low..=high).step_by(0.1).custom_formatter(shown)).labelled_by(label.id);
    ui.end_row();
    resp.changed().then_some(db)
}
