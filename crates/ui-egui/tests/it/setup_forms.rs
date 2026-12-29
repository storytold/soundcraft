//! The setup forms drawn by craft-ui's shared parameter dialog: Session Setup, Score Setup, New Session, Current Timecode
//! Position, Current Feet+Frames Position and Video Sync Offset. Each is a dialog named by its title whose controls are
//! named by their visible labels and reached by Tab; Enter runs the dialog's command with the shown values, Escape closes
//! it without running anything.

use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_time::TimeFormat;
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

/// Replaces the text of the focused field with `text`.
fn type_over(h: &mut AppHarness, text: &str) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(Event::Text(text.into()));
    h.run_steps(2);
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

/// Presses Tab until the widget whose name starts with `name` has the focus, and fails with the names passed.
fn tab_to(h: &mut AppHarness, name: &str) {
    tab_until(h, name, Modifiers::NONE);
}

/// Presses Shift+Tab until the widget whose name starts with `name` has the focus.
fn tab_back_to(h: &mut AppHarness, name: &str) {
    tab_until(h, name, Modifiers::SHIFT);
}

fn tab_until(h: &mut AppHarness, name: &str, modifiers: Modifiers) {
    let mut seen = Vec::new();
    for _ in 0..8 {
        if focused_name(h).is_some_and(|n| n.starts_with(name)) {
            return;
        }
        h.key_press_modifiers(modifiers, Key::Tab);
        h.run_steps(3);
        seen.push(focused_name(h).unwrap_or_default());
    }
    panic!("Tab did not reach {name}: {seen:?}");
}

/// The engine's current score setup.
fn score_setup(app: &mut SoundApp) -> Value {
    app.run("file.score_setup", json!({})).unwrap()
}

#[test]
fn session_setup_names_its_lists_and_applies_a_rate_picked_by_keyboard() {
    let mut h = harness(|app| menus::invoke_menu(app, "setup.session", "Setup > Session"));
    assert_eq!(h.state().dialogs.open_name(), Some("session"));
    let names = names_under(&h, "Session Setup");
    for label in ["Timecode Rate", "Bit Depth"] {
        assert!(names.iter().any(|(role, name)| *role == Role::ComboBox && name.starts_with(label)), "{label} is a named list: {names:?}");
    }
    let before = h.state().engine.session().frame_rate.label().to_owned();

    // The form opens on OK; Shift+Tab goes back to the lists. Open Timecode Rate, move to another rate and take it.
    tab_back_to(&mut h, "Timecode Rate");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), Some("session"), "Enter on the list opens it and keeps the dialog");
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let picked = match &h.state().dialogs.open {
        Some(Dialog::Session { frame_rate, .. }) => frame_rate.clone(),
        other => panic!("Session Setup closed early: {other:?}"),
    };
    assert_ne!(picked, before, "the arrow key and Enter picked another rate");

    tab_to(&mut h, "OK");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes Session Setup");
    assert_eq!(h.state().engine.session().frame_rate.label(), picked, "OK ran setup.session with the picked rate");
}

/// Session Setup opens with the session's own values: OK without a change leaves each bit depth as it is.
#[test]
fn session_setup_keeps_a_bit_depth_nobody_changed() {
    for depth in ["16", "24", "32f"] {
        let mut h = harness(|app| {
            app.run("setup.session", json!({"bit_depth": depth})).unwrap();
            menus::invoke_menu(app, "setup.session", "Setup > Session");
        });
        let before = h.state().engine.session().bit_depth;
        tab_to(&mut h, "OK");
        press(&mut h, Key::Enter);
        assert_eq!(h.state().dialogs.open_name(), None, "OK closes Session Setup");
        assert_eq!(h.state().engine.session().bit_depth, before, "a {depth} session");
    }
}

#[test]
fn midi_input_filter_menu_stages_edits_and_escape_discards_them() {
    let mut h = harness(|app| {
        app.engine.execute("setup.midi_input_filter", &json!({"mode": "all_except", "kinds": []})).unwrap();
        menus::invoke_menu(app, "setup.midi_input_filter", "Setup > MIDI > MIDI Input Filter...");
    });
    assert_eq!(h.state().dialogs.open_name(), Some("midi_input_filter"));
    let names = names_under(&h, "MIDI Input Filter");
    for label in ["All", "Only", "All Except"] {
        assert!(names.iter().any(|(role, name)| *role == Role::RadioButton && name == label), "{label} mode is an accessible radio: {names:?}");
    }
    assert!(names.iter().any(|(role, name)| *role == Role::CheckBox && name.starts_with("Notes")), "message kind is accessible: {names:?}");
    let before = h.state().engine.session().edit.flags.clone();
    h.get_by_role_and_label(Role::CheckBox, "Notes").click();
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Notes").accesskit_node().toggled(), Some(Toggled::True));
    assert_eq!(h.state().engine.session().edit.flags, before, "editing the staged form does not mutate the session");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().dialogs.open_name(), None, "Escape closes the hosted form");
    assert_eq!(h.state().engine.session().edit.flags, before, "Escape discards the draft");
}

#[test]
fn midi_input_filter_ok_applies_the_selected_kind_once() {
    let mut h = harness(|app| {
        app.engine.execute("setup.midi_input_filter", &json!({"mode": "all_except", "kinds": []})).unwrap();
        menus::invoke_menu(app, "setup.midi_input_filter", "Setup > MIDI > MIDI Input Filter...");
    });
    assert_eq!(h.state().dialogs.open_name(), Some("midi_input_filter"));
    h.get_by_role_and_label(Role::CheckBox, "Notes").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the hosted form");
    assert!(h.state().engine.session().edit.flag("midi.filter.notes"), "OK applies the selected filter");
    assert!(h.state().engine.session().edit.flag("midi.filter.mode.all_except"), "the selected mode remains explicit");
}

#[test]
fn midi_input_filter_reopens_the_keyboard_confirmed_mode_after_an_empty_legacy_update() {
    const COMMAND: &str = "setup.midi_input_filter";
    const MENU: &str = "Setup > MIDI > MIDI Input Filter...";
    let mut h = harness(|app| {
        app.engine.execute(COMMAND, &json!({"mode": "all"})).unwrap();
        menus::invoke_menu(app, COMMAND, MENU);
    });
    h.get_by_role_and_label(Role::RadioButton, "Only").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, "Notes").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "OK").focus();
    h.run_steps(3);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert!(h.state().engine.session().edit.flag("midi.filter.only"));

    h.state_mut().engine.execute(COMMAND, &json!({"filter": []})).unwrap();
    menus::invoke_menu(h.state_mut(), COMMAND, MENU);
    h.run_steps(4);
    assert!(matches!(&h.state().dialogs.open, Some(Dialog::MidiInputFilter { mode, .. }) if mode == "only"));
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Notes").accesskit_node().toggled(), Some(Toggled::True));
}

#[test]
fn midi_input_filter_ok_preserves_a_newer_legacy_edit_in_the_same_session() {
    const COMMAND: &str = "setup.midi_input_filter";
    const MENU: &str = "Setup > MIDI > MIDI Input Filter...";
    let mut h = harness(|app| {
        app.run(COMMAND, json!({"mode": "all_except", "kinds": ["notes"]})).unwrap();
        menus::invoke_menu(app, COMMAND, MENU);
    });
    h.get_by_role_and_label(Role::Button, "OK").focus();
    h.run_steps(3);
    // A control client blocks another kind without changing the mode shown in the open form.
    h.state_mut().run(COMMAND, json!({"filter": ["cc"]})).unwrap();
    assert!(h.state().engine.session().edit.flag("midi.filter.cc"));
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert!(h.state().engine.session().edit.flag("midi.filter.cc"), "the old form cannot undo the client's edit");
    let status = h.get_by_role_and_label(Role::Status, "MIDI Input Filter changed. Reopen it to edit the current settings.");
    assert_eq!(status.accesskit_node().live(), egui::accesskit::Live::Polite);

    menus::invoke_menu(h.state_mut(), COMMAND, MENU);
    h.run_steps(4);
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Control Change").accesskit_node().toggled(), Some(Toggled::True));
}

#[test]
fn midi_input_filter_confirmation_survives_undo_but_not_session_replacement() {
    const COMMAND: &str = "setup.midi_input_filter";
    let mut h = harness(|app| {
        app.engine.execute(COMMAND, &json!({"mode": "all_except", "kinds": []})).unwrap();
        app.run("track.new", json!({"name": "Undo this track"})).unwrap();
        menus::invoke_menu(app, COMMAND, "Setup > MIDI > MIDI Input Filter...");
    });
    let host_id = |h: &AppHarness| h.state().framework_dialogs.open_dialogs().iter().find(|d| d.key.as_deref() == Some(COMMAND)).unwrap().id;
    let first = host_id(&h);
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, first, "notes", json!(true)).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, first);
    let undo = h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(undo["undone"], true);
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), None, "same-document Undo leaves the existing confirmation valid");
    assert!(h.state().engine.session().edit.flag("midi.filter.notes"));

    let app = h.state_mut();
    app.engine.execute(COMMAND, &json!({"mode": "all_except", "kinds": []})).unwrap();
    menus::invoke_menu(app, COMMAND, "Setup > MIDI > MIDI Input Filter...");
    h.run_steps(4);
    let outgoing = host_id(&h);
    let app = h.state_mut();
    app.framework_dialogs.set_json_field(&ctx, outgoing, "notes", json!(true)).unwrap();
    app.framework_dialogs.confirm_by_id(&ctx, outgoing);
    app.run("session.new", json!({"template": "demo", "replace": true})).unwrap();
    app.engine.execute(COMMAND, &json!({"mode": "all_except", "kinds": []})).unwrap();
    menus::invoke_menu(app, COMMAND, "Setup > MIDI > MIDI Input Filter...");
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), Some("midi_input_filter"));
    assert_ne!(host_id(&h), outgoing, "the replacement document gets its own form");
    assert!(!h.state().engine.session().edit.flag("midi.filter.notes"), "the outgoing confirmation cannot change the new session");
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Notes").accesskit_node().toggled(), Some(Toggled::False));
}

#[test]
fn score_setup_opens_on_its_title_and_enter_applies_every_row() {
    let mut h = harness(|app| menus::invoke_menu(app, "file.score_setup", "File > Score Setup..."));
    let names = names_under(&h, "Score Setup");
    for (role, label) in
        [(Role::TextInput, "Title"), (Role::TextInput, "Composer"), (Role::SpinButton, "Bars per system"), (Role::CheckBox, "Show track names")]
    {
        assert!(names.iter().any(|(r, name)| *r == role && name.starts_with(label)), "{label} is a {role:?} named by its label: {names:?}");
    }
    assert!(focused_name(&h).is_some_and(|n| n.starts_with("Title")), "the title field has the focus when the dialog opens");
    let before = score_setup(h.state_mut());

    type_over(&mut h, "Night Music");
    tab_to(&mut h, "Bars per system");
    // The row keeps the count within the command's 1 to 16.
    type_over(&mut h, "40");
    tab_to(&mut h, "Show track names");
    press(&mut h, Key::Space);
    tab_to(&mut h, "OK");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes Score Setup");

    let after = score_setup(h.state_mut());
    assert_eq!(after["title"], "Night Music", "the typed title: {after}");
    assert_eq!(after["composer"], before["composer"], "the untouched composer");
    let bars = after["bars_per_system"].as_u64().unwrap_or_default();
    assert!(bars > before["bars_per_system"].as_u64().unwrap_or_default() && bars <= 16, "the typed count, kept within 16: {after}");
    assert_ne!(after["show_track_names"], before["show_track_names"], "Space toggled Show track names: {after}");
}

/// Opens New Session, types `name`, picks the rate under the shown one when `other_rate`, picks the demo when
/// `demo`, all by keyboard, and presses Create. Returns the rate the dialog held when Create was pressed.
fn new_session_by_keyboard(name: &str, other_rate: bool, demo: bool) -> (AppHarness, u32) {
    let mut h = harness(|app| menus::invoke_menu(app, "session.new", "File > New Session..."));
    assert!(focused_name(&h).is_some_and(|n| n.starts_with("Name")), "the name field has the focus when the dialog opens");
    let rate = |h: &AppHarness| match &h.state().dialogs.open {
        Some(Dialog::NewSession { sample_rate, .. }) => *sample_rate,
        other => panic!("New Session is not open: {other:?}"),
    };
    let opened_at = rate(&h);
    type_over(&mut h, name);
    if other_rate {
        tab_to(&mut h, "Sample Rate");
        press(&mut h, Key::Enter);
        press(&mut h, Key::ArrowDown);
        press(&mut h, Key::Enter);
        assert_ne!(rate(&h), opened_at, "the arrow key and Enter picked another rate");
    }
    if demo {
        tab_back_to(&mut h, "Demo session");
        press(&mut h, Key::Space);
    }
    let picked = rate(&h);
    tab_to(&mut h, "Create");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Create closes New Session");
    (h, picked)
}

#[test]
fn new_session_names_its_rows_and_starts_blank() {
    let h = harness(|app| menus::invoke_menu(app, "session.new", "File > New Session..."));
    assert_eq!(h.state().dialogs.open_name(), Some("new_session"));
    let names = names_under(&h, "New Session");
    for (role, label) in [(Role::RadioButton, "Demo session"), (Role::TextInput, "Name"), (Role::ComboBox, "Sample Rate"), (Role::Button, "Create")] {
        assert!(names.iter().any(|(r, name)| *r == role && name.starts_with(label)), "{label} is a {role:?} named by its label: {names:?}");
    }
    for (start, picked) in [("Blank session", Toggled::True), ("Demo session", Toggled::False)] {
        let card = h.get_by_role_and_label(Role::RadioButton, start);
        assert_eq!(card.accesskit_node().toggled(), Some(picked), "a new session starts blank unless asked");
    }
    assert!(!names.iter().any(|(_, name)| name.contains("Start from the demo")), "the demo is asked for once");
}

#[test]
fn new_session_makes_a_blank_session_at_the_rate_picked_by_keyboard() {
    let (h, picked) = new_session_by_keyboard("Field Recordings", true, false);
    let s = h.state().engine.session();
    assert_eq!(s.name, "Field Recordings", "Create made the session with the typed name");
    assert_eq!(s.sample_rate.hz(), picked, "at the picked rate");
    assert!(s.tracks.is_empty(), "a blank session");
}

#[test]
fn new_session_starts_from_the_demo_when_its_card_is_picked_by_keyboard() {
    // The demo template is a whole session of its own: the engine keeps the demo's rate, so only the template is checked.
    let blank = new_session_by_keyboard("Blank", false, false).0.state().engine.session().tracks.len();
    let (h, _) = new_session_by_keyboard("From the demo", false, true);
    assert!(h.state().engine.session().tracks.len() > blank, "Create started from the demo, which has tracks");
}

#[test]
fn tab_stays_in_an_open_setup_form_and_escape_leaves_it() {
    let mut h = harness(|app| menus::invoke_menu(app, "setup.session", "Setup > Session"));
    let inside = |h: &AppHarness| h.get_by_role_and_label(Role::Dialog, "Session Setup").query_by(|n| n.is_focused()).is_some();
    assert!(inside(&h), "the form has the focus when it opens");
    // The form is modal (see `setup_forms::hosted`): Tab goes round its controls, and Escape is the way out.
    let mut seen = Vec::new();
    for _ in 0..8 {
        press(&mut h, Key::Tab);
        seen.push((focused_name(&h).unwrap_or_default(), inside(&h)));
    }
    assert!(seen.iter().all(|(_, inside)| *inside), "Tab stays in the modal form: {seen:?}");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().dialogs.open_name(), None, "Escape leaves it");
    assert!(h.query_by_role_and_label(Role::Dialog, "Session Setup").is_none(), "and the form is gone");
}

#[test]
fn the_dialog_host_sets_a_setup_form_field_and_ok_applies_it() {
    let mut h = harness(|app| menus::invoke_menu(app, "file.score_setup", "File > Score Setup..."));
    let open = h.state().framework_dialogs.open_dialogs();
    let form = open.iter().find(|d| d.key.as_deref() == Some("file.score_setup")).expect("Score Setup is on the dialog host");
    assert!(form.fields.as_ref().is_some_and(|f| f.get("composer").is_some()), "the host lists its fields: {:?}", form.fields);
    let id = form.id;
    let ctx = h.ctx.clone();
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "composer", json!("Ada Lovelace")).unwrap();
    h.run_steps(3);
    assert!(
        matches!(&h.state().dialogs.open, Some(Dialog::ScoreSetup { composer, .. }) if composer == "Ada Lovelace"),
        "the host's field reaches the open dialog"
    );
    tab_to(&mut h, "OK");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes Score Setup");
    assert_eq!(score_setup(h.state_mut())["composer"], "Ada Lovelace", "OK applied the field the host set");
}

#[test]
fn escape_closes_new_session_and_keeps_the_open_session() {
    let mut h = harness(|app| menus::invoke_menu(app, "session.new", "File > New Session..."));
    let name = h.state().engine.session().name.clone();
    let tracks = h.state().engine.session().tracks.len();
    type_over(&mut h, "Not made");
    press(&mut h, Key::Escape);
    assert_eq!(h.state().dialogs.open_name(), None, "Escape closes New Session");
    let s = h.state().engine.session();
    assert_eq!((s.name.as_str(), s.tracks.len()), (name.as_str(), tracks), "the open session is untouched");
}

#[test]
fn opening_a_setup_form_again_while_it_is_open_keeps_it_open_with_its_edits() {
    for (cmd, path, name, title) in [
        ("setup.session", "Setup > Session", "session", "Session Setup"),
        ("file.score_setup", "File > Score Setup...", "score_setup", "Score Setup"),
        ("session.new", "File > New Session...", "new_session", "New Session"),
    ] {
        let mut h = harness(|app| menus::invoke_menu(app, cmd, path));
        let typed = matches!(h.state().dialogs.open, Some(Dialog::ScoreSetup { .. } | Dialog::NewSession { .. }));
        if typed {
            type_over(&mut h, "Kept");
        }
        menus::invoke_menu(h.state_mut(), cmd, path);
        h.run_steps(6);
        assert_eq!(h.state().dialogs.open_name(), Some(name), "{title} is still open after it was opened again");
        assert!(h.state().framework_dialogs.open_dialogs().iter().any(|d| d.key.as_deref() == Some(cmd)), "{title} is still on the dialog host");
        assert!(!names_under(&h, title).is_empty(), "{title} is still drawn");
        if typed {
            let kept = match &h.state().dialogs.open {
                Some(Dialog::ScoreSetup { title, .. }) => title.clone(),
                Some(Dialog::NewSession { name, .. }) => name.clone(),
                other => panic!("{other:?}"),
            };
            assert_eq!(kept, "Kept", "{title} kept what was typed");
        }
    }
}

#[test]
fn create_asks_to_save_unsaved_changes_and_keeps_the_session_until_answered() {
    let mut h = harness(|app| {
        app.run("file.score_setup", json!({"title": "Unsaved"})).unwrap();
        menus::invoke_menu(app, "session.new", "File > New Session...");
    });
    assert!(h.state().engine.is_dirty(), "the session has unsaved changes");
    let before = h.state().engine.session().name.clone();
    type_over(&mut h, "Fresh");
    let opened_at = match &h.state().dialogs.open {
        Some(Dialog::NewSession { sample_rate, .. }) => *sample_rate,
        other => panic!("New Session is not open: {other:?}"),
    };
    tab_to(&mut h, "Sample Rate");
    press(&mut h, Key::Enter);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::Enter);
    let picked = match &h.state().dialogs.open {
        Some(Dialog::NewSession { sample_rate, .. }) => *sample_rate,
        other => panic!("New Session closed early: {other:?}"),
    };
    assert_ne!(picked, opened_at, "another rate was picked");
    tab_to(&mut h, "Create");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"), "Create asks to save the unsaved changes first");
    assert_eq!(h.state().engine.session().name, before, "the open session stays until the question is answered");
    assert_eq!(score_setup(h.state_mut())["title"], "Unsaved", "with its changes");

    // Don't Save: the new session is made with what the form held.
    h.get_by_label("Don't Save").click();
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), None, "the question is answered");
    let s = h.state().engine.session();
    assert_eq!(s.name, "Fresh", "the new session has the typed name");
    assert_eq!(s.sample_rate.hz(), picked, "and the picked rate");
}

#[test]
fn a_host_client_cancelling_a_setup_form_closes_it() {
    let mut h = harness(|app| menus::invoke_menu(app, "file.score_setup", "File > Score Setup..."));
    let id =
        h.state().framework_dialogs.open_dialogs().iter().find(|d| d.key.as_deref() == Some("file.score_setup")).expect("Score Setup is open").id;
    let ctx = h.ctx.clone();
    assert!(h.state_mut().framework_dialogs.cancel_by_id(&ctx, id), "the host cancels the form");
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), None, "the cancel closes Score Setup");
    assert!(h.state().framework_dialogs.open_dialogs().iter().all(|d| d.key.as_deref() != Some("file.score_setup")), "and it does not reopen");
}

#[test]
fn a_setup_form_opened_after_a_host_cancel_of_another_stays_open() {
    for (cmd, path, name) in [("session.new", "File > New Session...", "new_session"), ("file.score_setup", "File > Score Setup...", "score_setup")] {
        let mut h = harness(|app| menus::invoke_menu(app, "file.score_setup", "File > Score Setup..."));
        let id =
            h.state().framework_dialogs.open_dialogs().iter().find(|d| d.key.as_deref() == Some("file.score_setup")).expect("Score Setup is open").id;
        let ctx = h.ctx.clone();
        // Between passes: a host client cancels Score Setup, then a menu opens a setup form in its place.
        assert!(h.state_mut().framework_dialogs.cancel_by_id(&ctx, id));
        menus::invoke_menu(h.state_mut(), cmd, path);
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open_name(), Some(name), "{cmd} opened after the cancel stays open");
        assert!(h.state().framework_dialogs.open_dialogs().iter().any(|d| d.key.as_deref() == Some(cmd)), "{cmd} is on the dialog host");
    }
}

#[test]
fn a_template_of_spaces_leaves_the_rate_enabled() {
    let mut h = harness(|app| menus::invoke_menu(app, "session.new", "File > New Session..."));
    tab_to(&mut h, "Template");
    type_over(&mut h, "   ");
    h.run_steps(2);
    let row = h.query_by(|n| n.role() == Role::ComboBox && n.label().is_some_and(|l| l.starts_with("Sample Rate"))).expect("the row");
    assert!(!row.accesskit_node().is_disabled(), "the rate stays enabled: Create reads spaces as no template");
}

#[test]
fn a_host_clients_ok_right_after_new_session_is_opened_again_creates_it() {
    let mut h = harness(|app| menus::invoke_menu(app, "session.new", "File > New Session..."));
    let id = h.state().framework_dialogs.open_dialogs().iter().find(|d| d.key.as_deref() == Some("session.new")).expect("New Session is open").id;
    let ctx = h.ctx.clone();
    // Between passes: a menu opens New Session again, which keeps the open form, and a host client names it and presses OK.
    menus::invoke_menu(h.state_mut(), "session.new", "File > New Session...");
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "name", json!("From the host")).unwrap();
    // New Session holds its Create, so the press files the answer rather than closing the form: `session.new` answers it
    // in the next pass, and the form closes only once the session is made.
    assert!(!h.state_mut().framework_dialogs.confirm_by_id(&ctx, id), "the host presses Create, which waits for `session.new`");
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), None, "Create closes New Session");
    assert_eq!(h.state().engine.session().name, "From the host", "and makes the session the client named");
}

/// The three position forms: command, menu item, title and the name of their field.
const POSITION_FORMS: [(&str, &str, &str, &str); 3] = [
    ("setup.current_timecode", "Setup > Current Timecode Position...", "Current Timecode Position", "Timecode"),
    ("setup.current_feet_frames", "Setup > Current Feet+Frames Position...", "Current Feet+Frames Position", "Feet+Frames"),
    ("setup.video_sync_offset", "Setup > Video Sync Offset...", "Video Sync Offset", "Delay picture by"),
];

/// Opens position form `n` from its menu item with the insertion point at `at`, once `before` has run.
fn position_form(n: usize, at: i64, before: impl FnOnce(&mut SoundApp)) -> AppHarness {
    let (id, path, title, field) = POSITION_FORMS[n];
    let h = harness(|app| {
        before(app);
        app.run("edit.select", json!({"start": at, "end": at})).unwrap();
        menus::invoke_menu(app, id, path);
    });
    assert_eq!(h.state().dialogs.open_name(), id.strip_prefix("setup."), "{path} opens its form");
    assert!(names_under(&h, title).iter().any(|(_, name)| name.starts_with(field)), "{title} names its field");
    assert!(focused_name(&h).is_some_and(|name| name.starts_with(field)), "{title} opens on its field, not {:?}", focused_name(&h));
    h
}

/// The value shown in the focused field.
fn focused_value(h: &AppHarness) -> String {
    h.get_by(|n| n.is_focused()).accesskit_node().value().unwrap_or_default()
}

/// What the insertion point reads in `format`.
fn reading(h: &AppHarness, format: TimeFormat) -> String {
    let s = h.state().engine.session();
    s.format_position(s.edit.selection.start, format)
}

#[test]
fn current_timecode_position_sets_what_the_insertion_point_reads() {
    let mut h = position_form(0, 480_000, |_| {});
    let before = reading(&h, TimeFormat::Timecode);
    assert_eq!(focused_value(&h), before, "the form opens with the present reading");
    type_over(&mut h, "10:00:00:00");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the form");
    assert_eq!(reading(&h, TimeFormat::Timecode), "10:00:00:00");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(reading(&h, TimeFormat::Timecode), before, "one Undo takes it back");
}

#[test]
fn a_timecode_the_rate_does_not_have_keeps_the_form_open_with_the_reason() {
    let mut h = position_form(0, 0, |app| {
        app.run("setup.session", json!({"frame_rate": "29.97 Drop"})).unwrap();
    });
    let before = reading(&h, TimeFormat::Timecode);
    type_over(&mut h, "01:01:00;00");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), Some("current_timecode"), "the form stays open");
    assert_eq!(reading(&h, TimeFormat::Timecode), before, "and nothing changed");
    let names = names_under(&h, "Current Timecode Position");
    let shown = names.iter().any(|(_, name)| name.contains("01:01:00;00") && name.contains("29.97 Drop") && !name.contains("setup."));
    assert!(shown, "the form says why, without the command's name: {names:?}");
    let heard = |n: &egui_kittest::Node<'_>| {
        n.accesskit_node().live() == Live::Polite && n.accesskit_node().label().is_some_and(|l| l.contains("29.97 Drop"))
    };
    assert!(h.query_all_by_role(Role::Status).any(|n| heard(&n)), "a screen reader hears why");

    tab_back_to(&mut h, "Timecode");
    type_over(&mut h, "01:01:00;02");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "a corrected timecode goes through");
    assert_eq!(reading(&h, TimeFormat::Timecode), "01:01:00;02");
    assert_eq!(h.state().ui.status, "", "and the refusal is off the status line");

    // Escape after a refusal takes it off too, also when the form was opened again while it was still open.
    for again in [false, true] {
        menus::invoke_menu(h.state_mut(), "setup.current_timecode", "Setup > Current Timecode Position...");
        h.run_steps(3);
        type_over(&mut h, "01000000");
        press(&mut h, Key::Enter);
        assert!(h.state().ui.status.contains("HH:MM:SS:FF"), "says what to type: {}", h.state().ui.status);
        if again {
            menus::invoke_menu(h.state_mut(), "setup.current_timecode", "Setup > Current Timecode Position...");
            h.run_steps(3);
        }
        press(&mut h, Key::Escape);
        assert_eq!((h.state().dialogs.open_name(), h.state().ui.status.as_str()), (None, ""), "opened again: {again}");
    }
}

/// Another dialog or another session in the place of a form whose value was refused takes the reason off the status line;
/// what something else has said since stays.
#[test]
fn a_refusal_goes_with_the_form_another_dialog_replaces() {
    let replaced = |by: fn(&mut SoundApp), said: Option<&str>| {
        let mut h = position_form(0, 0, |_| {});
        type_over(&mut h, "01000000");
        press(&mut h, Key::Enter);
        assert!(h.state().ui.status.contains("HH:MM:SS:FF"), "says what to type: {}", h.state().ui.status);
        if let Some(said) = said {
            h.state_mut().ui.status = said.into();
        }
        by(h.state_mut());
        h.run_steps(3);
        (h.state().dialogs.open_name(), h.state().ui.status.clone())
    };
    let another_form: fn(&mut SoundApp) = |app| menus::invoke_menu(app, POSITION_FORMS[1].0, POSITION_FORMS[1].1);
    let new_tracks: fn(&mut SoundApp) = |app| menus::invoke_menu(app, "ui.new_tracks_dialog", "Track > New...");
    let new_session: fn(&mut SoundApp) = |app| drop(app.run("session.new", json!({})).unwrap());
    assert_eq!(replaced(another_form, None), (Some("current_feet_frames"), String::new()));
    assert_eq!(replaced(new_tracks, None), (Some("new_tracks"), String::new()));
    assert_eq!(replaced(new_session, None), (None, String::new()));
    assert_eq!(replaced(new_tracks, Some("Saved")), (Some("new_tracks"), "Saved".into()));
}

#[test]
fn current_feet_frames_position_sets_what_the_insertion_point_reads() {
    let mut h = position_form(1, 480_000, |_| {});
    assert_eq!(focused_value(&h), reading(&h, TimeFormat::FeetFrames), "the form opens with the present reading");
    type_over(&mut h, "12+08");
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the form");
    assert_eq!(reading(&h, TimeFormat::FeetFrames), "12+08");
}

/// A typed plus sign is the number's own, not an addition to the offset shown.
#[test]
fn video_sync_offset_takes_signed_frames() {
    for (typed, frames) in [("-3", -3.0), ("+2", 2.0)] {
        let mut h = position_form(2, 0, |app| {
            app.run("setup.video_sync_offset", json!({"frames": 5})).unwrap();
        });
        assert!(focused_value(&h).starts_with('5'), "the form opens with the stored offset: {}", focused_value(&h));
        type_over(&mut h, typed);
        press(&mut h, Key::Enter);
        assert_eq!(h.state().dialogs.open_name(), None, "OK closes the form");
        assert_eq!(h.state_mut().run("setup.video_sync_offset", json!({})).unwrap()["frames"], frames, "typed {typed}");
    }
}

/// The forms round what they show, so OK without a change must not send it back: here the insertion point and the offset
/// lie between two frames.
#[test]
fn a_position_form_left_unchanged_changes_nothing() {
    for (n, (id, ..)) in POSITION_FORMS.iter().enumerate() {
        for key in [Key::Enter, Key::Escape] {
            let mut h = position_form(n, 480_100, |app| {
                app.run("setup.video_sync_offset", json!({"samples": 100})).unwrap();
            });
            let before = h.state().engine.session().to_json().unwrap();
            press(&mut h, key);
            assert_eq!(h.state().dialogs.open_name(), None, "{key:?} closes {id}");
            assert_eq!(h.state().engine.session().to_json().unwrap(), before, "{key:?} in {id} leaves the session as it was");
        }
    }
}

/// A form shows a reading of the session it was opened in: another session taking its place closes it, so what was typed
/// for the old one doesn't reach the new one.
#[test]
fn a_position_form_closes_with_its_session() {
    for (n, typed) in ["02:00:00:00", "100+00", "7"].into_iter().enumerate() {
        let mut h = position_form(n, 480_000, |_| {});
        type_over(&mut h, typed);
        h.state_mut().run("session.new", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), None, "{}", POSITION_FORMS[n].0);
        let before = h.state().engine.session().to_json().unwrap();
        press(&mut h, Key::Enter);
        assert_eq!(h.state().engine.session().to_json().unwrap(), before, "{} leaves the new session alone", POSITION_FORMS[n].0);
    }
}

/// The offset is shown to three decimals, so typing the shown number again keeps the stored one. At 29.97 fps one sample
/// shows as 0.001, which is nearer to two.
#[test]
fn typing_the_shown_offset_again_changes_nothing() {
    let mut h = position_form(2, 0, |app| {
        app.run("setup.session", json!({"frame_rate": "29.97"})).unwrap();
        app.run("setup.video_sync_offset", json!({"samples": 1})).unwrap();
    });
    let shown = focused_value(&h).trim_end_matches(" frames").to_owned();
    type_over(&mut h, &shown);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "OK closes the form");
    assert_eq!(h.state_mut().run("setup.video_sync_offset", json!({})).unwrap()["samples"], 1.0, "typed {shown}");
}

/// Typing the shown timecode again moves nothing in any spelling the command takes, zero with a minus among them: here the
/// insertion point lies between two frames, so sending the timecode would move the session start.
#[test]
fn typing_the_shown_timecode_again_changes_nothing() {
    let spellings: [(i64, fn(&str) -> String); 4] = [
        (480_100, str::to_owned),
        (480_100, |shown| shown.replace(':', ".")),
        (480_100, |shown| shown.trim_start_matches("00:").to_owned()),
        (100, |zero| format!("-{zero}")),
    ];
    for (at, spelling) in spellings {
        let mut h = position_form(0, at, |_| {});
        let before = h.state().engine.session().timecode_start;
        let typed = spelling(&focused_value(&h));
        type_over(&mut h, &typed);
        press(&mut h, Key::Enter);
        assert_eq!(h.state().dialogs.open_name(), None, "OK closes the form, typed {typed}");
        assert_eq!(h.state().engine.session().timecode_start, before, "typed {typed}");
    }
}

/// A control client can replace the session and open the form again before the next pass. That form is the new session's:
/// it doesn't take over what was typed for the old one, nor an OK the old form was given, though both opened with the same
/// value.
#[test]
fn a_position_form_opened_again_for_a_new_session_starts_afresh() {
    for (n, typed) in ["02:00:00:00", "100+00", "7"].into_iter().enumerate() {
        let (id, path, ..) = POSITION_FORMS[n];
        let hosted = |h: &AppHarness| h.state().framework_dialogs.open_dialogs().into_iter().find(|d| d.key.as_deref() == Some(id));
        for confirmed in [false, true] {
            let mut h = position_form(n, 0, |_| {});
            let old = hosted(&h).unwrap();
            type_over(&mut h, typed);
            let ctx = h.ctx.clone();
            let app = h.state_mut();
            if confirmed {
                app.framework_dialogs.confirm_by_id(&ctx, old.id);
            }
            app.run("session.new", json!({})).unwrap();
            let before = app.engine.session().to_json().unwrap();
            menus::invoke_menu(app, id, path);
            h.run_steps(4);
            assert_eq!(h.state().engine.session().to_json().unwrap(), before, "{id} leaves the new session alone, confirmed: {confirmed}");
            assert_eq!(hosted(&h).map(|new| new.fields), Some(old.fields), "{id} shows the new session's value, confirmed: {confirmed}");
        }
    }
}
