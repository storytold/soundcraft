use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

#[test]
fn typing_in_the_rename_clip_dialog_replaces_the_old_name() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].clone();
    app.run("edit.select", json!({"clips": [clip.id.0]})).unwrap();
    menus::invoke_menu(&mut app, "clip.rename", "Clip > Rename...");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..3 {
        h.step();
    }
    h.input_mut().events.push(Event::Text("Intro".into()));
    h.step();
    h.input_mut().events.push(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.step();
    let session = h.state().engine.session();
    let renamed = session.tracks.iter().flat_map(|t| t.clips()).find(|c| c.id == clip.id).map(|c| c.name.clone());
    assert_eq!(renamed.as_deref(), Some("Intro"));
}

type AppHarness = Harness<'static, SoundApp>;

/// Rename Track open for the track named `track`, drawn for a few passes.
fn rename_track(track: &str) -> AppHarness {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let t = app.engine.session().track_by_name(track).unwrap().id;
    app.dialogs.open_rename_track(t, track);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// The accessibility name of the widget that has the keyboard focus.
fn focused_name(h: &AppHarness) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

fn press(h: &mut AppHarness, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(3);
}

fn track_names(h: &AppHarness) -> Vec<String> {
    h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect()
}

#[test]
fn the_rename_track_name_takes_the_focus_once_so_tab_can_reach_cancel() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.dialogs.open_rename_track(kick, "Kick");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "the dialog opens in Name");
    // A new name that OK would apply, so Enter on Cancel can only keep "Kick" if Cancel, not OK, has the focus.
    h.event(Event::Text("Drums".into()));
    h.run_steps(1);

    for _ in 0..4 {
        if h.get_by_role_and_label(Role::Button, "Cancel").is_focused() {
            break;
        }
        press(&mut h, Key::Tab);
    }
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Cancel").is_focused(), "Tab reaches Cancel and Name does not take the focus back");

    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None, "Enter on Cancel closes the dialog");
    assert!(h.state().engine.session().track_by_name("Kick").is_some(), "Cancel leaves the name as it was");
    assert!(h.state().engine.session().track_by_name("Drums").is_none(), "Cancel drops the typed name");

    // Opened again, Name takes the focus again with the old name selected, so typing replaces it.
    h.state_mut().dialogs.open_rename_track(kick, "Kick");
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "the reopened dialog starts in Name");
    h.event(Event::Text("Intro".into()));
    h.run_steps(1);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert!(h.state().engine.session().track_by_name("Intro").is_some(), "the typed name replaced the old one");
}

#[test]
fn a_rename_set_in_the_place_of_another_opens_with_its_own_name() {
    let mut h = rename_track("Kick");
    h.event(Event::Text("Typed".into()));
    h.run_steps(2);
    let app = h.state_mut();
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.dialogs.open_rename_track(snare, "Snare");
    h.run_steps(4);
    assert!(
        matches!(&h.state().dialogs.open, Some(Dialog::RenameTrack { id, name }) if *id == snare && name == "Snare"),
        "the form Kick left is not kept"
    );
    assert_eq!(focused_name(&h).as_deref(), Some("Name"));
    h.event(Event::Text("Snare 2".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), None);
    let names = track_names(&h);
    assert!(names.contains(&"Snare 2".to_owned()) && names.contains(&"Kick".to_owned()), "only Snare is renamed: {names:?}");
}

#[test]
fn a_rename_opened_right_after_the_session_is_replaced_starts_from_the_new_name() {
    let mut h = rename_track("Kick");
    h.event(Event::Text("Typed".into()));
    h.run_steps(2);
    let app = h.state_mut();
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    // Replaced and opened again in one go, before the next pass: the new session's Kick has the old one's id.
    app.run("session.new", json!({"template": "demo"})).unwrap();
    assert_eq!(app.engine.session().track_by_name("Kick").map(|t| t.id), Some(kick), "the new session reuses the id");
    app.dialogs.open_rename_track(kick, "Kick");
    h.run_steps(4);
    assert!(
        matches!(&h.state().dialogs.open, Some(Dialog::RenameTrack { id, name }) if *id == kick && name == "Kick"),
        "the old session's draft is not carried into the new form"
    );
    press(&mut h, Key::Enter);
    assert!(track_names(&h).contains(&"Kick".to_owned()), "OK keeps the new session's name: {:?}", track_names(&h));
}

#[test]
fn an_ok_queued_before_undo_does_not_rename_the_track_that_takes_the_id() {
    let mut h = rename_track("Kick");
    let app = h.state_mut();
    app.run("track.new", json!({"name": "Voice"})).unwrap();
    let voice = app.engine.session().track_by_name("Voice").unwrap().id;
    app.dialogs.open_rename_track(voice, "Voice");
    h.run_steps(4);
    let open = h.state().framework_dialogs.open_dialogs();
    let id = open.iter().find(|d| d.key.as_deref() == Some("track.rename")).expect("Rename Track is on the dialog host").id;
    let ctx = h.ctx.clone();
    // A host client types a name and presses OK; before the next pass, Undo takes Voice away and a new track gets its id.
    h.state_mut().framework_dialogs.set_json_field(&ctx, id, "name", json!("Renamed")).unwrap();
    h.state_mut().framework_dialogs.confirm_by_id(&ctx, id);
    let app = h.state_mut();
    app.run("edit.undo", json!({})).unwrap();
    app.run("track.new", json!({"name": "Other"})).unwrap();
    assert_eq!(app.engine.session().track_by_name("Other").map(|t| t.id), Some(voice), "the new track reuses the id");
    h.run_steps(4);
    let names = track_names(&h);
    assert!(names.contains(&"Other".to_owned()) && !names.contains(&"Renamed".to_owned()), "the queued OK renames nothing: {names:?}");
    assert_eq!(h.state().dialogs.open_name(), None, "Undo closed the rename form");
}

#[test]
fn a_rename_form_undo_closes_leaves_no_answer_on_the_dialog_host() {
    use craft_ui::patterns::form_dialogs::HostedParamDialog;
    let mut h = rename_track("Kick");
    h.state_mut().run("track.new", json!({"name": "Voice"})).unwrap();
    h.run_steps(2);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), None, "Undo closed the rename form");
    // Each Undo opens the next rename form as an instance of its own, so a cancel left behind would stay for good.
    assert!(h.state_mut().framework_dialogs.take_keyed::<HostedParamDialog>().is_none(), "the closed form's answer is still held");
}
