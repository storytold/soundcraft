//! The Step Sequencer's Fill and Randomize menus and its Swing field. The menus stay open, so a pattern can be tried
//! again and again.
use super::row_name;
use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::localization;
use crate::panels::midi_editor::announce;
use egui::{Id, Popup, PopupCloseBehavior, Response, Ui};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What the menus are set to, kept while the app runs.
#[derive(Clone, Copy)]
struct Settings {
    pulses: i64,
    rotation: i64,
    steps: bool,
    velocity: bool,
    density: i64,
}

/// `pitch` is the row the keyboard cursor is in: a menu works on it. `rows` are all rows shown, `names` the track's key names.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, clip: u64, pitch: u8, rows: &[u8], names: &BTreeMap<u8, String>, swing: i64) {
    let key = Id::unique("step_grid_tools");
    let mut set = ui.ctx().data(|d| d.get_temp(key)).unwrap_or(Settings { pulses: 4, rotation: 0, steps: true, velocity: false, density: 50 });
    let mut run: Option<(String, &str, Value)> = None;
    let give_back = !crate::framework::dialog_open(app, ui.ctx());

    // Keep the popup anchors in the host focus order for Shift+Tab and Escape.
    let fill =
        ui.button(localization::text("Fill")).on_hover_text(crate::localized_format!("Fill {row} with a pattern", row = row_name(names, pitch)));
    menu(ui, &fill, give_back, Held { clip, pitch, rows: rows.to_vec() }, |ui, pitch, _| {
        ui.caption(row_name(names, pitch));
        for (label, every) in [
            (localization::text("Every step"), 1),
            (localization::text("Every 2nd step"), 2),
            (localization::text("Every 3rd step"), 3),
            (localization::text("Every 4th step"), 4),
        ] {
            if ui.action(label).clicked() {
                run = Some((label.to_string(), "midi.step_fill", json!({"clip": clip, "pitch": pitch, "every": every})));
            }
        }
        ui.rule();
        number(ui, localization::text("Hits in 16 steps"), &mut set.pulses, 0..=16, "");
        number(ui, localization::text("Move right by"), &mut set.rotation, 0..=15, "");
        let label = localization::text("Spread evenly");
        if ui.action(label).clicked() {
            run = Some((label.to_string(), "midi.step_fill", json!({"clip": clip, "pitch": pitch, "pulses": set.pulses, "rotation": set.rotation})));
        }
    });

    let randomize = ui.button(localization::text("Randomize"));
    menu(ui, &randomize, give_back, Held { clip, pitch, rows: rows.to_vec() }, |ui, pitch, rows| {
        ui.checkbox(&mut set.steps, localization::text("Steps"));
        ui.add_enabled_ui(set.steps, |ui| number(ui, localization::text("Density"), &mut set.density, 0..=100, "%"));
        ui.checkbox(&mut set.velocity, localization::text("Velocity"));
        ui.rule();
        // The popup draws these command rows with the host menu colors.
        ui.add_enabled_ui(set.steps || set.velocity, |ui| {
            for (label, pitches) in [
                (crate::localized_format!("Randomize {row}", row = row_name(names, pitch)), vec![pitch]),
                (localization::text("Randomize every row").to_string(), rows.to_vec()),
            ] {
                if ui.action(label.as_str()).clicked() {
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

    let label = ui.label(localization::text("Swing"));
    // Applied when a drag ends, so it takes no note along that was placed where the drag passes.
    let (field, percent) = settled_field(ui, ("step_swing", app.doc_epoch, clip), swing, |field| field.range(0..=100).suffix("%"));
    field.labelled_by(label.id).on_hover_text(localization::text("Delays every second sixteenth"));
    if let Some(percent) = percent {
        run = Some((localization::text("Swing").to_string(), "midi.step_swing", json!({"clip": clip, "amount": percent})));
    }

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

/// A number field that gives a value other than `current` once: when a drag ends or a typed value is entered, not on the
/// way there. `scope` says what the value is for: each has its own field, so a value typed for one is not set in the one
/// shown next.
pub(super) fn settled_field(
    ui: &mut Ui,
    scope: impl std::hash::Hash + Copy + std::fmt::Debug,
    current: i64,
    style: impl for<'a> FnOnce(egui::DragValue<'a>) -> egui::DragValue<'a>,
) -> (Response, Option<i64>) {
    let dragged = Id::unique(("step_grid_field", scope));
    let held = ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
    let drag = ui.data(|d| d.get_temp::<i64>(dragged)).filter(|_| held);
    let mut value = drag.unwrap_or(current);
    let field = style(egui::DragValue::new(&mut value)).update_while_editing(false);
    let field = ui.push_id(scope, |ui| ui.add(field)).inner;
    // While the field has the keyboard, a drag selects text in it.
    let dragging = field.dragged() && !field.has_focus();
    let escape = if dragging { crate::framework::take_escape(ui.ctx()) } else { crate::framework::escape_pressed(ui.ctx()) };
    if dragging && !escape {
        ui.data_mut(|d| d.insert_temp(dragged, value));
        return (field, None);
    }
    ui.data_mut(|d| d.remove::<i64>(dragged));
    if dragging {
        ui.ctx().stop_dragging();
    }
    // Escape gives a drag up. When egui ended the drag for it, the button is still down.
    let given_up = escape || (drag.is_some() && ui.input(|i| i.pointer.primary_down()));
    let entered = (field.changed() || field.drag_stopped()) && !given_up && value != current;
    (field, entered.then_some(value))
}

/// Says that `button` opens a menu, and whether it is open.
pub(super) fn describe_menu(button: &Response) {
    let open = Popup::is_id_open(&button.ctx, Popup::default_response_id(button));
    button.ctx.accesskit_node_builder(button.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
}

/// What an open menu works on.
#[derive(Clone)]
struct Held {
    clip: u64,
    /// The row the cursor was in when the menu opened.
    pitch: u8,
    /// Every row shown since then.
    rows: Vec<u8>,
}

/// A menu under `button` that stays open until Escape or a click outside. It keeps the rows it opened on, and `content`
/// gets them: a row can lose its last step and go, and the next try must not miss it or land on another one. Once it was
/// not drawn for a pass, it starts from `now` again.
fn menu(ui: &Ui, button: &Response, give_back: bool, now: Held, content: impl FnOnce(&mut Ui, u8, &[u8])) {
    let ctx = ui.ctx();
    let id = Popup::default_response_id(button);
    let key = id.with("rows");
    let pass = ctx.cumulative_pass_nr();
    let kept = ctx.data(|d| d.get_temp::<(u64, Held)>(key)).filter(|(drawn, held)| *drawn + 1 >= pass && held.clip == now.clip);
    let mut held = kept.map_or_else(|| now.clone(), |(_, held)| held);
    held.rows.extend(now.rows);
    held.rows.sort_unstable();
    held.rows.dedup();
    crate::widgets::button_menu(button, give_back, PopupCloseBehavior::CloseOnClickOutside, |ui| content(ui, held.pitch, &held.rows));
    if Popup::is_id_open(ctx, id) {
        ctx.data_mut(|d| d.insert_temp(key, (pass, held)));
    } else {
        ctx.data_mut(|d| d.remove::<(u64, Held)>(key));
    }
    describe_menu(button);
}

/// A labelled number field.
fn number(ui: &mut Ui, name: &str, value: &mut i64, range: std::ops::RangeInclusive<i64>, suffix: &str) {
    ui.horizontal(|ui| {
        let label = ui.label(name);
        ui.add(egui::DragValue::new(value).range(range).suffix(suffix)).labelled_by(label.id);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    #[derive(Default)]
    struct State {
        hidden: bool,
        open: bool,
        pitch: u8,
        /// The row and rows the open menu worked on in the last pass.
        got: Option<(u8, Vec<u8>)>,
    }

    #[test]
    fn a_menu_opened_again_after_it_was_not_drawn_works_on_the_row_of_then() {
        let draw = |ui: &mut Ui, s: &mut State| {
            s.got = None;
            if s.hidden {
                return;
            }
            let button = ui.button("Fill");
            if std::mem::take(&mut s.open) {
                Popup::open_id(ui.ctx(), Popup::default_response_id(&button));
            }
            menu(ui, &button, false, Held { clip: 1, pitch: s.pitch, rows: vec![s.pitch] }, |_, pitch, rows| s.got = Some((pitch, rows.to_vec())));
        };
        let mut h = Harness::new_ui_state(draw, State { pitch: 36, ..Default::default() });
        h.state_mut().open = true;
        h.run_steps(2);
        assert_eq!(h.state().got, Some((36, vec![36])));
        // While it stays open it keeps its row, and the rows shown since.
        h.state_mut().pitch = 38;
        h.run_steps(2);
        assert_eq!(h.state().got, Some((36, vec![36, 38])));
        h.state_mut().hidden = true;
        h.run_steps(2);
        *h.state_mut() = State { open: true, pitch: 42, ..Default::default() };
        h.run_steps(2);
        assert_eq!(h.state().got, Some((42, vec![42])));
    }
}
