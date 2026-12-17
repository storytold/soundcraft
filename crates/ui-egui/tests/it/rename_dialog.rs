use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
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

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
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
