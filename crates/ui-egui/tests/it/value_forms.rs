//! The one-value dialogs drawn by craft-ui's shared parameter dialog: Repeat (and the other `Dialog::Number` forms),
//! Tempo Change, Key Change and Fades. Each is a dialog named by its title whose controls are named by their visible labels and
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
        menus::invoke_menu(app, "event.quantize", "Event > Quantize strength");
        clip = Some(id);
    });
    let id = clip.unwrap();
    assert_eq!(h.state().dialogs.open_name(), Some("number"));
    let shown = h.get_by_role_and_label(Role::SpinButton, "Value").accesskit_node().value().unwrap_or_default();
    assert!(shown.contains('%'), "the field shows its unit: {shown:?}");
    assert!(h.ctx.text_edit_focused(), "the field has the keyboard when the dialog opens");
    let before = notes(h.state(), id);
    let off = *before.iter().find(|(_, s)| s % grid == 40).expect("the off-grid note");
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("50".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter closes Quantize strength");
    let after = notes(h.state(), id);
    assert!(after.contains(&(off.0, off.1 - 20)), "50% moves the note halfway to the grid: {off:?} -> {after:?}");
    assert!(!after.contains(&off), "the note did not stay off the grid: {after:?}");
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

/// The count Repeat shows after a typed fraction is the count it repeats by: the field commits the whole number it
/// rounds to, so OK can't run a count other than the one on screen.
#[test]
fn repeat_runs_the_whole_count_its_field_shows_after_a_typed_fraction() {
    let clips = |app: &SoundApp| app.engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    for typed in ["2.5", "4.5"] {
        let mut h = harness(|app| {
            app.run("edit.select_all", serde_json::json!({})).unwrap();
            menus::invoke_menu(app, "edit.repeat", "Edit > Repeat...");
        });
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(Event::Text(typed.into()));
        h.run_steps(2);
        // Tab away so the field commits what was typed, then accept with OK.
        press(&mut h, Key::Tab);
        let shown = h.get_by_role_and_label(Role::SpinButton, "Value").accesskit_node().value().unwrap_or_default();
        let count: usize =
            shown.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("a whole count is shown for {typed}: {shown:?}"));
        let before = clips(h.state());
        h.get_by_role_and_label(Role::Button, "OK").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), None, "OK closes Repeat");
        assert_eq!(clips(h.state()), before * (count + 1), "typed {typed}, shown {shown:?}: OK repeats by the shown count");
    }
}

/// Shift keeps the fraction typed into it: only Repeat's count is whole.
#[test]
fn shift_keeps_a_typed_fraction_of_a_second() {
    let mut h = harness(|app| menus::invoke_menu(app, "edit.shift", "Edit > Shift..."));
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text("0.25".into()));
    h.run_steps(2);
    press(&mut h, Key::Tab);
    assert!(matches!(h.state().dialogs.open, Some(Dialog::Number { value, .. }) if (value - 0.25).abs() < 1e-9), "Shift keeps 0.25 s");
}

/// The menu item asks for the key instead of adding one, starts from the key in force at the insertion point, and
/// respells a note the other scale writes differently.
#[test]
fn add_key_change_asks_for_the_key_and_adds_it_at_the_insertion_point() {
    let mut h = harness(|app| {
        app.run("event.add_key_change", serde_json::json!({"key": "Db major", "at": 0})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 96_000})).unwrap();
        menus::invoke_menu(app, "event.add_key_change", "Event > Add Key Change...");
    });
    assert_eq!(h.state().engine.session().key_signatures.len(), 1, "nothing is added before OK");
    let names = names_under(&h, "Key Change");
    assert!(names.iter().any(|(role, name)| *role == Role::ComboBox && name.starts_with("Key")), "{names:?}");
    h.get_by_role_and_label(Role::RadioButton, "Minor").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None);
    let expected = [(0, "Db major".to_owned()), (96_000, "C# minor".to_owned())];
    assert_eq!(h.state().engine.session().key_signatures, expected);
}
