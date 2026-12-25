//! The Step Sequencer's Fill and Randomize menus. They stay open, so a pattern can be tried again and again.
use super::row_name;
use crate::SoundApp;
use crate::localization;
use crate::panels::midi_editor::announce;
use egui::{Id, Popup, PopupCloseBehavior, Response, Ui};
use serde_json::{Value, json};

/// What the menus are set to, kept while the app runs.
#[derive(Clone, Copy)]
struct Settings {
    pulses: i64,
    rotation: i64,
    steps: bool,
    velocity: bool,
    density: i64,
}

/// `pitch` is the row the menus work on: the one the keyboard cursor is in. `rows` are all rows shown.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, clip: u64, pitch: u8, rows: &[u8]) {
    let key = Id::unique("step_grid_tools");
    let mut set = ui.ctx().data(|d| d.get_temp(key)).unwrap_or(Settings { pulses: 4, rotation: 0, steps: true, velocity: false, density: 50 });
    let mut run: Option<(String, &str, Value)> = None;

    let fill = ui.button(localization::text("Fill")).on_hover_text(crate::localized_format!("Fill {row} with a pattern", row = row_name(pitch)));
    menu(ui, &fill, |ui| {
        ui.label(row_name(pitch));
        for (label, every) in [
            (localization::text("Every step"), 1),
            (localization::text("Every 2nd step"), 2),
            (localization::text("Every 3rd step"), 3),
            (localization::text("Every 4th step"), 4),
        ] {
            if ui.button(label).clicked() {
                run = Some((label.to_string(), "midi.step_fill", json!({"clip": clip, "pitch": pitch, "every": every})));
            }
        }
        ui.separator();
        number(ui, localization::text("Hits in 16 steps"), &mut set.pulses, 0..=16, "");
        number(ui, localization::text("Move right by"), &mut set.rotation, 0..=15, "");
        let label = localization::text("Spread evenly");
        if ui.button(label).clicked() {
            run = Some((label.to_string(), "midi.step_fill", json!({"clip": clip, "pitch": pitch, "pulses": set.pulses, "rotation": set.rotation})));
        }
    });

    let randomize = ui.button(localization::text("Randomize"));
    menu(ui, &randomize, |ui| {
        ui.checkbox(&mut set.steps, localization::text("Steps"));
        ui.add_enabled_ui(set.steps, |ui| number(ui, localization::text("Density"), &mut set.density, 0..=100, "%"));
        ui.checkbox(&mut set.velocity, localization::text("Velocity"));
        ui.separator();
        ui.add_enabled_ui(set.steps || set.velocity, |ui| {
            for (label, pitches) in [
                (crate::localized_format!("Randomize {row}", row = row_name(pitch)), vec![pitch]),
                (localization::text("Randomize every row").to_string(), rows.to_vec()),
            ] {
                if ui.button(&label).clicked() {
                    // A seed per click: a try that happens to change nothing must not be drawn again by the next one.
                    let seed = ui.ctx().cumulative_frame_nr();
                    let p =
                        json!({"seed": seed, "clip": clip, "pitches": pitches, "steps": set.steps, "velocity": set.velocity, "density": set.density});
                    run = Some((label, "midi.step_randomize", p));
                }
            }
        });
    });
    ui.ctx().data_mut(|d| d.insert_temp(key, set));

    if let Some((label, id, params)) = run {
        match app.run(id, params) {
            Ok(_) => announce(app, crate::localized_format!("Done: {action}", action = label)),
            Err(e) => {
                // Said here, so the status line only shows it.
                app.ui.announcement.clear();
                announce(app, localization::error_text(&e));
            }
        }
    }
}

/// A menu under `button` that stays open until Escape or a click outside. Escape gives the keyboard back to the button.
fn menu(ui: &Ui, button: &Response, content: impl FnOnce(&mut Ui)) {
    let ctx = ui.ctx();
    let id = Popup::default_response_id(button);
    let was_open = Popup::is_id_open(ctx, id);
    Popup::menu(button).close_behavior(PopupCloseBehavior::CloseOnClickOutside).show(content);
    let open = Popup::is_id_open(ctx, id);
    ctx.accesskit_node_builder(button.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    if was_open && !open && crate::framework::escape_pressed(ctx) {
        button.request_focus();
    }
}

/// A labelled number field.
fn number(ui: &mut Ui, name: &str, value: &mut i64, range: std::ops::RangeInclusive<i64>, suffix: &str) {
    ui.horizontal(|ui| {
        let label = ui.label(name);
        ui.add(egui::DragValue::new(value).range(range).suffix(suffix)).labelled_by(label.id);
    });
}
