//! The one-value dialogs drawn by craft-ui's shared parameter dialog: Repeat (and the other `Dialog::Number` forms),
//! Tempo Change, Fades, and the full Quantize dialog. Each is a dialog named by its title whose controls are named by their visible labels and
//! reached by Tab; Enter runs the dialog's command with the shown value, Escape closes it without running anything.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

type AppHarness = Harness<'static, SoundApp>;

fn harness(open: impl FnOnce(&mut SoundApp)) -> AppHarness {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    open(&mut app);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn press(h: &mut AppHarness, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(3);
}

/// The accessibility name of the widget that has the keyboard focus.
fn focused_name(h: &AppHarness) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

/// Every named node under the dialog named `title`, with its role, in the order the tree lists them.
fn names_under(h: &AppHarness, title: &str) -> Vec<(Role, String)> {
    let dialog = h.get_by_role_and_label(Role::Dialog, title);
    dialog.query_all_by(|_| true).filter_map(|n| n.accesskit_node().label().map(|name| (n.accesskit_node().role(), name))).collect()
}

#[test]
fn repeat_names_its_field_by_its_label_and_enter_runs_edit_repeat_with_the_typed_count() {
    let mut h = harness(|app| {
        app.run("edit.select_all", serde_json::json!({})).unwrap();
        menus::invoke_menu(app, "edit.repeat", "Edit > Repeat...");
    });
    assert_eq!(h.state().dialogs.open_name(), Some("number"));
    let names = names_under(&h, "Repeat");
    assert!(names.iter().any(|(role, name)| *role == Role::SpinButton && name.starts_with("Value")), "the number field is named Value: {names:?}");
    let shown = h.get_by_role_and_label(Role::SpinButton, "Value").accesskit_node().value().unwrap_or_default();
    assert!(shown.contains("times"), "the field shows its unit: {shown:?}");
    assert!(h.ctx.text_edit_focused(), "the number field has the keyboard when the dialog opens");

    // Replace the count and accept with Enter from the field.
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("3".into()));
    h.run_steps(2);
    let clips = |app: &SoundApp| app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    let before = clips(h.state());
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter closes Repeat");
    // Each clip in the selection is followed by three copies: the typed count, not the dialog's default of two.
    assert_eq!(clips(h.state()), before * 4, "Enter ran edit.repeat with the typed count");
}

#[test]
fn escape_closes_the_dialog_without_running_its_command() {
    let mut h = harness(|app| menus::invoke_menu(app, "edit.shift", "Edit > Shift..."));
    assert!(h.query_by_role_and_label(Role::Dialog, "Shift (seconds)").is_some(), "Shift is a dialog named by its title");
    let undo = h.state().engine.can_undo();
    press(&mut h, Key::Escape);
    assert_eq!(h.state().dialogs.open_name(), None, "Escape closes Shift");
    assert_eq!(h.state().engine.can_undo(), undo, "nothing ran");
}

#[test]
fn tab_walks_from_the_field_to_the_buttons_in_order() {
    let mut h = harness(|app| menus::invoke_menu(app, "event.transpose", "Event > Transpose..."));
    let first = focused_name(&h).unwrap_or_default();
    assert!(first.starts_with("Value"), "focus starts on the field: {first}");
    let mut seen = vec![first];
    for _ in 0..3 {
        press(&mut h, Key::Tab);
        seen.push(focused_name(&h).unwrap_or_default());
    }
    let cancel = seen.iter().position(|n| n == "Cancel");
    let ok = seen.iter().position(|n| n == "OK");
    assert!(cancel.is_some() && ok.is_some(), "Tab reaches Cancel and OK: {seen:?}");
    assert_eq!(h.state().dialogs.open_name(), Some("number"), "Tab keeps the focus inside the dialog");
}

#[test]
fn tempo_change_opens_on_its_value_and_keeps_it_within_the_engine_limits() {
    let mut h = harness(|app| {
        app.dialogs.open = Some(Dialog::TempoChange { at: 0, bpm: 120.0 });
    });
    let names = names_under(&h, "Tempo Change (BPM)");
    assert!(names.iter().any(|(role, name)| *role == Role::SpinButton && name.starts_with("Tempo (BPM)")), "{names:?}");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("5000".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    // The field clamps what it is given, so the dialog never sends a tempo the engine refuses.
    let bpm = h.state().engine.session().tempo.tempo_at_tick(0);
    assert!(bpm <= 1000.0 && bpm > 120.0, "the typed tempo is kept within the limit: {bpm}");
}

#[test]
fn fades_lists_its_shapes_as_radio_buttons_with_the_chosen_one_checked() {
    let mut h = harness(|app| menus::invoke_menu(app, "edit.fades_create", "Edit > Fades > Create..."));
    let dialog = h.get_by_role_and_label(Role::Dialog, "Fades");
    let radios: Vec<(String, Option<Toggled>)> =
        dialog.query_all_by_role(Role::RadioButton).filter_map(|n| n.accesskit_node().label().map(|l| (l, n.accesskit_node().toggled()))).collect();
    let shapes: Vec<&str> = soundcraft_model::FadeShape::ALL.iter().map(|s| s.label()).collect();
    for shape in &shapes {
        assert!(radios.iter().any(|(name, _)| name.starts_with(shape)), "{shape} is a radio button: {radios:?}");
    }
    let checked: Vec<&String> = radios.iter().filter(|(_, t)| *t == Some(Toggled::True)).map(|(n, _)| n).collect();
    assert_eq!(checked.len(), 1, "exactly one shape is checked: {radios:?}");
    h.get_by_role_and_label(Role::RadioButton, "Linear").click();
    h.run_steps(2);
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Fades { shape }) if shape == "linear"), "a click picks the shape");
}

#[test]
fn fades_picks_a_shape_and_runs_by_keyboard_alone() {
    let mut h = harness(|app| {
        app.run("edit.select_all", serde_json::json!({})).unwrap();
        menus::invoke_menu(app, "edit.fades_create", "Edit > Fades > Create...");
    });
    // The shapes are one radio group: Tab stops once, on the checked shape, and the arrow keys move between shapes.
    let mut seen = Vec::new();
    for _ in 0..6 {
        if names_under(&h, "Fades").iter().any(|(role, name)| *role == Role::RadioButton && focused_name(&h).as_deref() == Some(name)) {
            break;
        }
        press(&mut h, Key::Tab);
        seen.push(focused_name(&h).unwrap_or_default());
    }
    for _ in 0..soundcraft_model::FadeShape::ALL.len() {
        if focused_name(&h).is_some_and(|n| n.starts_with("Linear")) {
            break;
        }
        press(&mut h, Key::ArrowUp);
        seen.push(focused_name(&h).unwrap_or_default());
    }
    assert!(focused_name(&h).is_some_and(|n| n.starts_with("Linear")), "Tab and the arrow keys reach Linear: {seen:?}");
    press(&mut h, Key::Space);
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Fades { shape }) if shape == "linear"), "Space picks the focused shape");
    // Enter on a radio only picks it; Tab on to OK and press Enter there.
    for _ in 0..4 {
        if focused_name(&h).as_deref() == Some("OK") {
            break;
        }
        press(&mut h, Key::Tab);
    }
    assert_eq!(focused_name(&h).as_deref(), Some("OK"), "Tab reaches OK from the shapes");
    let undo = h.state().engine.undo_label().map(str::to_owned);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter on OK closes Fades");
    assert_ne!(h.state().engine.undo_label().map(str::to_owned), undo, "Enter ran edit.fades_create");
}

/// The notes (pitch, start tick) of MIDI clip `id`.
fn notes(app: &SoundApp, id: soundcraft_model::ClipId) -> Vec<(u8, i64)> {
    match &app.engine.session().find_clip(id).expect("the clip").1.content {
        soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| (n.pitch, n.start)).collect(),
        _ => Vec::new(),
    }
}

#[test]
fn quantize_strength_moves_an_off_grid_note_by_the_typed_share_from_the_keyboard() {
    let grid = soundcraft_time::TICKS_PER_QUARTER / 4; // the command's default grid, a sixteenth
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if !sequence.notes.is_empty()))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip with notes");
        // Put its first note 40 ticks after a grid line: full strength would move it back 40, half strength 20.
        let start = notes(app, id)[0].1 / grid * grid + 40;
        app.run("midi.note_edit", serde_json::json!({"clip": id.0, "index": 0, "start_ticks": start})).unwrap();
        app.run("edit.select", serde_json::json!({"clips": [id.0]})).unwrap();
        menus::invoke_menu(app, "event.quantize", "Event > Quantize");
        clip = Some(id);
    });
    let id = clip.unwrap();
    assert_eq!(h.state().dialogs.open_name(), Some("quantize"));
    assert!(h.query_by_role_and_label(Role::Slider, "Strength %").is_some(), "the full dialog exposes Strength");
    assert_eq!(focused_name(&h).as_deref(), Some("Strength %"), "the modal opens with keyboard focus on Strength");
    let before = notes(h.state(), id);
    let off = *before.iter().find(|(_, s)| s % grid == 40).expect("the off-grid note");
    for _ in 0..50 {
        press(&mut h, Key::ArrowLeft);
    }
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter applies and closes Quantize");
    let after = notes(h.state(), id);
    assert!(after.contains(&(off.0, off.1 - 20)), "50% moves the note halfway to the grid: {off:?} -> {after:?}");
    assert!(!after.contains(&off), "the note did not stay off the grid: {after:?}");
}

#[test]
fn quantize_dialog_keeps_its_opening_note_target_after_editor_selection_changes() {
    let grid = soundcraft_time::TICKS_PER_QUARTER / 4;
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if sequence.notes.len() > 1))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip with multiple notes");
        let start = notes(app, id)[0].1 / grid * grid + 40;
        app.run("midi.note_edit", serde_json::json!({"clip": id.0, "index": 0, "start_ticks": start})).unwrap();
        app.run("edit.select", serde_json::json!({"clips": [id.0]})).unwrap();
        app.ui.show_midi_editor = true;
        app.midi.clip = Some(id);
        app.midi.selected = vec![0];
        menus::invoke_menu(app, "event.quantize", "Event > Quantize");
        clip = Some(id);
    });
    let id = clip.unwrap();
    let before = notes(h.state(), id);
    let original = before[0];
    let other = before[1];
    assert_eq!(focused_name(&h).as_deref(), Some("Strength %"));
    h.state_mut().midi.selected = vec![1];
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    let after = notes(h.state(), id);
    assert!(after.contains(&(original.0, original.1 - 40)), "the captured note is quantized");
    assert!(after.contains(&other), "the newly selected note is untouched");
    let other_index = after.iter().position(|note| *note == other).expect("the unaffected note remains after sorting");
    assert_eq!(h.state().midi.selected, [other_index], "the unrelated current note selection follows its note after sorting");
}

#[test]
fn quantize_dialog_remaps_mixed_live_selection_after_sort() {
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if sequence.notes.len() > 1))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip with multiple notes");
        let start = notes(app, id)[0].1 / 240 * 240 + 40;
        app.run("midi.note_edit", serde_json::json!({"clip": id.0, "index": 0, "start_ticks": start})).unwrap();
        app.run("edit.select", serde_json::json!({"clips": [id.0]})).unwrap();
        app.ui.show_midi_editor = true;
        app.midi.clip = Some(id);
        app.midi.selected = vec![0];
        menus::invoke_menu(app, "event.quantize", "Event > Quantize");
        clip = Some(id);
    });
    let id = clip.unwrap();
    let before = notes(h.state(), id);
    h.state_mut().midi.selected = vec![0, 1];
    press(&mut h, Key::Enter);
    let after = notes(h.state(), id);
    assert_ne!(after, before, "the captured target is applied");
    let first = after.iter().position(|note| note.0 == before[0].0 && note.1 == before[0].1 - 40).unwrap();
    let second = after.iter().position(|note| *note == before[1]).unwrap();
    assert_eq!(h.state().midi.selected, [first, second], "captured and unrelated selected notes follow their values after sorting");
}

#[test]
fn whole_clip_quantize_remaps_a_note_selected_while_dialog_is_open() {
    let mut clip = None;
    let mut h = harness(|app| {
        let track =
            app.engine.session_mut().add_track(soundcraft_engine::model::TrackKind::Midi, soundcraft_engine::model::ChannelFormat::Mono, None);
        let id = app.run("midi.new_clip", serde_json::json!({"track": track.0})).unwrap()["clip"].as_u64().unwrap();
        app.run("midi.note_add", serde_json::json!({"clip": id, "pitch": 127, "start_ticks": 260})).unwrap();
        app.run("midi.note_add", serde_json::json!({"clip": id, "pitch": 0, "start_ticks": 340})).unwrap();
        app.run("edit.select", serde_json::json!({"clips": [id]})).unwrap();
        menus::invoke_menu(app, "event.quantize", "Event > Quantize");
        clip = Some(soundcraft_model::ClipId(id));
    });
    let id = clip.unwrap();
    let before = notes(h.state(), id);
    assert_eq!((before[0].0, before[0].1), (127, 260));
    assert_eq!((before[1].0, before[1].1), (0, 340));
    h.state_mut().ui.show_midi_editor = true;
    h.state_mut().midi.clip = Some(id);
    h.state_mut().midi.selected = vec![0];
    press(&mut h, Key::Enter);
    let after = notes(h.state(), id);
    let expected = (before[0].1 + 120) / 240 * 240;
    let selected_index = after
        .iter()
        .position(|note| note.0 == before[0].0 && note.1 == expected)
        .expect("the selected note's projected result is present after whole-clip sorting");
    assert_ne!(selected_index, 0, "the off-grid notes quantize to one tick and reorder by pitch");
    assert_eq!(h.state().midi.selected, [selected_index], "late live selection follows the projected note after its index changes");
}

#[test]
fn quantize_index_bookkeeping_does_not_change_other_explicit_midi_commands() {
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if !sequence.notes.is_empty()))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip");
        app.ui.show_midi_editor = true;
        app.midi.clip = Some(id);
        app.midi.selected = vec![0];
        clip = Some(id);
    });
    let id = clip.unwrap();
    let before = h.state().midi.selected.clone();
    h.state_mut().run("midi.notes_move", serde_json::json!({"clip": id.0, "indices": [0], "ticks": 0})).unwrap();
    assert_eq!(h.state().midi.selected, before, "non-Quantize command selection is unchanged");
}

#[test]
fn quantize_dialog_rejects_changed_notes_without_an_extra_undo_step() {
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if sequence.notes.len() > 1))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip with multiple notes");
        app.run("edit.select", serde_json::json!({"clips": [id.0]})).unwrap();
        app.ui.show_midi_editor = true;
        app.midi.clip = Some(id);
        app.midi.selected = vec![0];
        menus::invoke_menu(app, "event.quantize", "Event > Quantize");
        clip = Some(id);
    });
    let id = clip.unwrap();
    let before = notes(h.state(), id);
    h.state_mut().run("midi.note_edit", serde_json::json!({"clip": id.0, "index": 1, "start_ticks": before[1].1 + 17})).unwrap();
    let after_edit = notes(h.state(), id);
    let undo = h.state().engine.undo_label().map(str::to_owned);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(notes(h.state(), id), after_edit, "stale quantize target applies no note changes");
    assert_eq!(h.state().engine.undo_label().map(str::to_owned), undo, "rejection adds no undo step");
    assert!(h.state().ui.status.contains("MIDI notes changed"), "the user is told why nothing ran");
}

#[test]
fn alt_click_on_cancel_still_cancels() {
    let mut h = harness(|app| menus::invoke_menu(app, "edit.shift", "Edit > Shift..."));
    let undo = h.state().engine.can_undo();
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Button, "Reset").is_none(), "holding Alt does not turn Cancel into Reset");
    h.get_by_role_and_label(Role::Button, "Cancel").click_modifiers(Modifiers::ALT);
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "Alt-click on Cancel closes the dialog");
    assert_eq!(h.state().engine.can_undo(), undo, "nothing ran");
}

#[test]
fn the_footer_buttons_follow_the_interface_language() {
    let h = harness(|app| {
        app.ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
        menus::invoke_menu(app, "edit.shift", "Edit > Shift...");
    });
    assert!(h.query_by_role_and_label(Role::Button, "Cancelar").is_some(), "Cancel is shown in the interface language");
    assert!(h.query_by_role_and_label(Role::Button, "Cancel").is_none(), "no English Cancel beside it");
}

#[test]
fn a_typed_plus_number_is_the_value_not_an_addition() {
    let mut clip = None;
    let mut h = harness(|app| {
        let id = app
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| t.clips())
            .find(|c| matches!(&c.content, soundcraft_model::ClipContent::Midi { sequence } if !sequence.notes.is_empty()))
            .map(|c| c.id)
            .expect("the demo has a MIDI clip with notes");
        app.run("edit.select", serde_json::json!({"clips": [id.0]})).unwrap();
        menus::invoke_menu(app, "event.transpose", "Event > Transpose...");
        clip = Some(id);
    });
    let id = clip.unwrap();
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::Number { value, .. }) if *value != 0.0), "Transpose opens on a nonzero default");
    let before: Vec<u8> = notes(h.state(), id).iter().map(|n| n.0).collect();
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("+3".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter closes Transpose");
    let after: Vec<u8> = notes(h.state(), id).iter().map(|n| n.0).collect();
    let moved: Vec<i32> = before.iter().zip(&after).map(|(b, a)| i32::from(*a) - i32::from(*b)).collect();
    assert!(moved.iter().all(|d| *d == 3), "+3 transposes by 3, not by the default plus 3: {moved:?}");
}
