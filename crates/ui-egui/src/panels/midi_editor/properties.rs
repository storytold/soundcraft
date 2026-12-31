//! A small window to type exact values for the selected notes.

use super::Roll;
use crate::SoundApp;
use crate::controls::EditorUi as _;
use serde_json::json;
use soundcraft_model::ClipId;

/// What the window edits. A field is sent only if it differs from what it showed on opening, so a
/// mixed selection keeps its own values for everything left untouched.
#[derive(Debug, Clone)]
pub struct NoteProperties {
    /// The notes the window was opened for: it closes if the selection moves on.
    notes: Vec<usize>,
    /// Those notes as they were: an undo or another edit can put other notes at the same indices.
    originals: Vec<soundcraft_midi::Note>,
    shown: Values,
    typed: Values,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Values {
    /// In ticks from the clip's start. The earliest selected note goes here and the rest follow.
    start: i64,
    pitch: u8,
    velocity: u8,
    release_velocity: u8,
    length: i64,
    /// Counted from 1, as musicians name channels.
    channel: u8,
}

/// Open the window on the selection, showing its first note's values.
pub(super) fn open(app: &mut SoundApp, g: &Roll<'_>) {
    let Some(n) = app.midi.selected.iter().min().and_then(|&i| g.sequence.notes.get(i)) else { return };
    // A loaded clip may be unsorted, so the first index need not be the earliest note.
    let start = app.midi.selected.iter().filter_map(|&i| g.sequence.notes.get(i)).map(|n| n.start).min().unwrap_or(n.start);
    let shown = Values {
        start,
        pitch: n.pitch,
        velocity: n.velocity,
        release_velocity: n.release_velocity,
        length: n.length,
        channel: n.channel.saturating_add(1),
    };
    let originals = app.midi.selected.iter().filter_map(|&i| g.sequence.notes.get(i).copied()).collect();
    app.midi.properties = Some(NoteProperties { notes: app.midi.selected.clone(), originals, shown, typed: shown });
}

pub(super) fn window(app: &mut SoundApp, ctx: &egui::Context, cid: ClipId) {
    let Some(mut state) = app.midi.properties.take() else { return };
    let unchanged = match app.engine.session().find_clip(cid).map(|(_, c)| &c.content) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => {
            state.notes.iter().filter_map(|&i| sequence.notes.get(i)).eq(state.originals.iter())
        }
        _ => false,
    };
    if state.notes != app.midi.selected || !unchanged {
        return;
    }
    // Taken, so the same Escape does not close a floating window too. A dialog or menu in front has it first.
    let overlay = crate::framework::overlay_open(app, ctx) || crate::framework::craft_popup_open(ctx);
    let escape = !overlay && crate::framework::take_escape(ctx);
    let (mut open, mut apply, mut cancel) = (true, false, escape);
    let mut field_focused = false;
    egui::Window::new(crate::localization::text("Note Properties"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .show(ctx, |ui| {
            egui::Grid::new("note-properties").num_columns(2).show(ui, |ui| {
                let v = &mut state.typed;
                fn field(ui: &mut egui::Ui, label: &str, value: impl egui::Widget) -> egui::Response {
                    let name = ui.caption(label).id;
                    let resp = ui.add(value).labelled_by(name);
                    ui.end_row();
                    resp
                }
                fn number_field(ui: &mut egui::Ui, label: &str, value: impl egui::Widget, focused: &mut bool) {
                    let resp = field(ui, label, value);
                    *focused |= craft_ui::runtime::focus::has(ui.ctx(), resp.id) || crate::controls::number_escaped(&resp);
                }
                number_field(
                    ui,
                    crate::localization::text("Start (ticks)"),
                    crate::controls::Number::new(&mut v.start).range(0..=i64::MAX),
                    &mut field_focused,
                );
                let pitch = crate::widgets::value_box(egui::DragValue::new(&mut v.pitch))
                    .range(0..=127)
                    .custom_formatter(|p, _| soundcraft_midi::note_name(p as u8))
                    .custom_parser(pitch_of);
                field(ui, crate::localization::text("Pitch"), pitch);
                number_field(
                    ui,
                    crate::localization::text("Velocity"),
                    crate::controls::Number::new(&mut v.velocity).range(1..=127),
                    &mut field_focused,
                );
                number_field(
                    ui,
                    crate::localization::text("Release Velocity"),
                    crate::controls::Number::new(&mut v.release_velocity).range(0..=127),
                    &mut field_focused,
                );
                number_field(
                    ui,
                    crate::localization::text("Length (ticks)"),
                    crate::controls::Number::new(&mut v.length).range(1..=i64::MAX),
                    &mut field_focused,
                );
                number_field(
                    ui,
                    crate::localization::text("Channel"),
                    crate::controls::Number::new(&mut v.channel).range(1..=16),
                    &mut field_focused,
                );
            });
            ui.horizontal(|ui| {
                apply = ui.action(crate::localization::text("Apply")).clicked();
                cancel |= ui.action(crate::localization::text("Cancel")).clicked();
            });
        });
    // A focused Craft number field takes Escape before window intents see it. Close and discard pending
    // changes on the first press when one of this window's own fields has focus and no list/overlay is open.
    if !cancel && !overlay && field_focused && !craft_ui::runtime::keys::escape_places(ctx).is_empty() {
        cancel = true;
        ctx.memory_mut(egui::Memory::stop_text_input);
    }
    if apply {
        apply_values(app, cid, &state);
    } else if open && !cancel {
        app.midi.properties = Some(state);
    }
}

/// Sends what was changed in the window. An error goes to the status line, as from any command.
fn apply_values(app: &mut SoundApp, cid: ClipId, state: &NoteProperties) {
    let (new, old) = (state.typed, state.shown);
    let mut params = json!({"clip": cid.0, "indices": state.notes});
    if new.pitch != old.pitch {
        params["pitch"] = json!(new.pitch);
    }
    if new.velocity != old.velocity {
        params["velocity"] = json!(new.velocity);
    }
    if new.release_velocity != old.release_velocity {
        params["release_velocity"] = json!(new.release_velocity);
    }
    if new.length != old.length {
        params["length_ticks"] = json!(new.length);
    }
    if new.channel != old.channel {
        params["channel"] = json!(new.channel.saturating_sub(1));
    }
    // Properties first, then the move: one undo step for the two.
    let mut selected = state.notes.clone();
    let indices = |v: serde_json::Value| v.get("indices").and_then(|i| serde_json::from_value::<Vec<usize>>(i.clone()).ok());
    const MERGE: &str = "note-properties";
    app.engine.end_merge();
    if (Values { start: old.start, ..new }) != old {
        match app.engine.execute_merged("midi.notes_set", &params, MERGE).map(indices) {
            Ok(found) => selected = found.unwrap_or_default(),
            Err(e) => {
                app.show_command_error("midi.notes_set", &e);
                selected.clear();
            }
        }
    }
    if new.start != old.start && !selected.is_empty() {
        let params = json!({"clip": cid.0, "indices": selected, "ticks": new.start.saturating_sub(old.start)});
        match app.engine.execute_merged("midi.notes_move", &params, MERGE).map(indices) {
            Ok(found) => selected = found.unwrap_or_default(),
            Err(e) => {
                app.show_command_error("midi.notes_move", &e);
                selected.clear();
            }
        }
    }
    app.engine.end_merge();
    app.midi.selected = selected;
}

/// The pitch a typed note name (as the field shows it) or MIDI number means.
fn pitch_of(text: &str) -> Option<f64> {
    let text = text.trim();
    text.parse().ok().or_else(|| (0..=127u8).find(|p| soundcraft_midi::note_name(*p).eq_ignore_ascii_case(text)).map(f64::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_the_engine_refuses_is_said() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let shown = Values { start: 0, pitch: 60, velocity: 100, release_velocity: 64, length: 240, channel: 1 };
        for typed in [Values { velocity: 90, ..shown }, Values { start: 240, ..shown }] {
            app.ui.status.clear();
            let state = NoteProperties { notes: vec![0], originals: Vec::new(), shown, typed };
            apply_values(&mut app, ClipId(u64::MAX), &state);
            assert!(!app.ui.status.is_empty(), "{typed:?}");
        }
    }

    #[test]
    fn a_pitch_is_typed_by_the_name_it_is_shown_with_or_by_its_number() {
        for p in 0..=127u8 {
            assert_eq!(super::pitch_of(&soundcraft_midi::note_name(p).to_lowercase()), Some(f64::from(p)));
            assert_eq!(super::pitch_of(&p.to_string()), Some(f64::from(p)));
        }
        assert_eq!(super::pitch_of("nothing"), None);
    }
}
