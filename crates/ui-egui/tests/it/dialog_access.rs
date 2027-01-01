//! Dialogs are modal dialogs for the keyboard and screen readers: they take the focus when they open, keep Tab inside,
//! and give the focus back when they close.

use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable, by},
};
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Vocal"})).unwrap();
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
    h
}

fn focused_label(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_all(by().predicate(|n| n.is_focused())).next().and_then(|n| n.accesskit_node().label())
}

fn ask(h: &mut Harness<'_, SoundApp>, then: &str) {
    h.state_mut().dialogs.open = Some(Dialog::SaveChanges { then: (then.into(), json!({})) });
    h.run_steps(4);
}

#[test]
fn escape_cancels_a_file_dialog_with_the_keyboard_in_a_field() {
    for (command, role, field) in [
        ("session.save_as", Role::TextInput, "File path"),
        ("session.open", Role::TextInput, "File path"),
        ("session.save_template", Role::TextInput, "File path"),
        ("file.import_audio", Role::TextInput, "File path"),
        ("file.import_midi", Role::TextInput, "File path"),
        ("file.bounce_mix", Role::TextInput, "File"),
        ("file.bounce_mix", Role::SpinButton, "Custom"),
    ] {
        let mut h = harness();
        let app = h.state_mut();
        assert!(app.dialogs.open_for_command(&app.engine, command));
        h.run_steps(5);
        h.get_by_role_and_label(role, field).focus();
        h.run_steps(3);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), None, "{command}: {field}");
    }
}

#[test]
fn a_question_takes_the_focus_keeps_tab_inside_and_gives_the_focus_back() {
    let mut h = harness();
    h.get_by_label("SHUFFLE").focus();
    h.run_steps(2);
    assert_eq!(focused_label(&h).as_deref(), Some("SHUFFLE"));

    ask(&mut h, "session.close");
    let dialog = h.get_by_role_and_label(Role::AlertDialog, "Unsaved Changes");
    assert!(dialog.accesskit_node().is_modal());
    let area = dialog.rect();
    assert_eq!(focused_label(&h).as_deref(), Some("Save"), "the default button has the focus");
    for _ in 0..5 {
        h.key_press(Key::Tab);
        h.run_steps(2);
        let focused = h.query_all(by().predicate(|n| n.is_focused())).next().expect("something has the focus");
        assert!(area.contains(focused.rect().center()), "Tab stays in the dialog, but reached {:?}", focused.accesskit_node().label());
    }

    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::AlertDialog, "Unsaved Changes").is_none());
    assert_eq!(focused_label(&h).as_deref(), Some("SHUFFLE"), "the focus goes back where it was");
}

#[test]
fn a_question_that_throws_work_away_starts_on_cancel() {
    let mut h = harness();
    ask(&mut h, "session.revert");
    h.get_by_role_and_label(Role::AlertDialog, "Revert to Saved");
    assert_eq!(focused_label(&h).as_deref(), Some("Cancel"));
}

#[test]
fn file_changed_is_an_alert_dialog() {
    let mut h = harness();
    h.state_mut().dialogs.open = Some(Dialog::FileChanged { save: ("session.save".into(), json!({})) });
    h.run_steps(4);
    let dialog = h.get_by_role_and_label(Role::AlertDialog, "Session File Changed");
    assert!(dialog.accesskit_node().is_modal());
}

#[test]
fn a_list_in_a_dialog_can_be_used_from_the_keyboard() {
    let mut h = harness();
    let bounce = Dialog::Bounce {
        path: "song.wav".into(),
        format: craft_audio::EncodeFormat::Wav,
        bit_depth: "24".into(),
        sample_rate: 48_000,
        normalize: false,
        dither: false,
    };
    h.state_mut().dialogs.open = Some(bounce);
    h.run_steps(4);
    h.get_by_role_and_label(Role::ComboBox, "Bit Depth").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    let list_item = |h: &Harness<'_, SoundApp>| focused_label(h).is_some_and(|l| l == "16-bit" || l == "32f-bit");
    for _ in 0..8 {
        if list_item(&h) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    assert!(list_item(&h), "Tab reaches the list's items, not {:?}", focused_label(&h));
    h.key_press(Key::Enter);
    h.run_steps(3);
    let Some(Dialog::Bounce { bit_depth, .. }) = &h.state().dialogs.open else { panic!("the dialog stays open") };
    assert_ne!(bit_depth, "24", "the item was chosen");
    let chosen = bit_depth.clone();
    let picker = h.get_by_role_and_label(Role::ComboBox, "Bit Depth");
    assert_eq!(picker.accesskit_node().data().is_expanded(), Some(false), "Enter closes the list");
    assert!(picker.accesskit_node().is_focused(), "the picker gets the focus back");
    h.key_press(Key::Space);
    h.run_steps(4);
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, "Bit Depth").accesskit_node().data().is_expanded(), Some(true), "Space reopens it");
    h.key_press(Key::Escape);
    h.run_steps(3);
    let Some(Dialog::Bounce { bit_depth, .. }) = &h.state().dialogs.open else { panic!("Escape closes only the list") };
    assert_eq!(bit_depth, &chosen);
    let picker = h.get_by_role_and_label(Role::ComboBox, "Bit Depth");
    assert_eq!(picker.accesskit_node().data().is_expanded(), Some(false));
    assert!(picker.accesskit_node().is_focused(), "Escape returns focus to the picker");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none(), "a second Escape closes the dialog");
}
