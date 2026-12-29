//! Setup › Click/Countoff: how the metronome sounds and when, and the bars it counts before playback or a take.

use crate::SoundApp;
use crate::localization::text;
use egui::{ComboBox, DragValue};
use serde_json::{Value, json};

/// What each click may last, besides the meter's own beat.
const NOTES: [u64; 7] = [1, 2, 4, 8, 16, 32, 64];

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.click_window;
    if !open {
        return;
    }
    let window = crate::window_style::window(text("Click/Countoff"))
        .id(egui::Id::unique("Click/Countoff"))
        .default_pos(ctx.content_rect().center() - egui::vec2(200.0, 200.0));
    let shown = window.open(&mut open).default_width(400.0).resizable(false).show(ctx, |ui| contents(app, ui));
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.click_window = open;
}

fn contents(app: &mut SoundApp, ui: &mut egui::Ui) {
    let Ok(now) = app.engine.execute("setup.click_countoff", &json!({})) else { return };
    let mut set = Value::Null;
    let mut click = app.engine.session().edit.click;
    if ui.checkbox(&mut click, text("Click")).changed() {
        let _ = app.run("options.click", json!({"value": click}));
    }
    let mut only = now["only_during_record"] == true;
    if ui.add_enabled(click, egui::Checkbox::new(&mut only, text("Only during record"))).changed() {
        set["only_during_record"] = json!(only);
    }
    ui.add_space(4.0);
    egui::Grid::new("click").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
        let mut number = |ui: &mut egui::Ui, name: &str, key: &str, range: std::ops::RangeInclusive<f64>, unit: &str| {
            let label = ui.label(text(name));
            let mut value = now[key].as_f64().unwrap_or(*range.start());
            if ui.add(DragValue::new(&mut value).range(range).max_decimals(0).suffix(unit)).labelled_by(label.id).changed() {
                set[key] = json!(value);
            }
            ui.end_row();
        };
        number(ui, "Volume", "volume_db", -60.0..=12.0, " dB");
        number(ui, "Accented note", "accent_note", 0.0..=127.0, "");
        number(ui, "Accent velocity", "accent_velocity", 1.0..=127.0, "");
        number(ui, "Other notes", "normal_note", 0.0..=127.0, "");
        number(ui, "Velocity", "normal_velocity", 1.0..=127.0, "");
        let label = ui.label(text("A click every"));
        let chosen = now["note_value"].as_f64().map(|n| n as u64);
        let name = |n: Option<u64>| n.map_or_else(|| text("Beat of the meter").to_owned(), |n| format!("1/{n}"));
        ui.horizontal(|ui| {
            let combo = ComboBox::from_id_salt("click_note").selected_text(name(chosen)).show_ui(ui, |ui| {
                for n in std::iter::once(None).chain(NOTES.map(Some)) {
                    if ui.selectable_label(n == chosen, name(n)).clicked() {
                        set["note_value"] = json!(n);
                    }
                }
            });
            combo.response.labelled_by(label.id);
            let mut dotted = now["dotted"] == true;
            if ui.add_enabled(chosen.is_some(), egui::Checkbox::new(&mut dotted, text("Dotted"))).changed() {
                set["dotted"] = json!(dotted);
            }
        });
        ui.end_row();
    });
    ui.separator();
    let mut counts = now["countoff"] == true;
    if ui.checkbox(&mut counts, text("Count off before playback and recording")).changed() {
        set["countoff"] = json!(counts);
    }
    ui.horizontal(|ui| {
        let label = ui.label(text("Bars"));
        let mut bars = now["countoff_bars"].as_u64().unwrap_or(2);
        if ui.add_enabled(counts, DragValue::new(&mut bars).range(1..=16)).labelled_by(label.id).changed() {
            set["countoff_bars"] = json!(bars);
        }
    });
    if !set.is_null() {
        let _ = app.run("setup.click_countoff", set);
    }
}
