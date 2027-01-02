//! #2975: a focused control outside a dialog leaves the session's chords to the shortcuts.
use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn volume(h: &Harness<'_, SoundApp>) -> f32 {
    h.state().engine.session().track_by_name("Kick").unwrap().mixer.volume_db
}

/// The controls of the Kick strip the issue names: a button, a slider and a combo box.
const CONTROLS: [(Role, &str); 3] = [(Role::Button, "Solo for Kick"), (Role::Slider, "Kick level"), (Role::ComboBox, "Output for Kick")];

#[test]
fn undo_and_redo_work_while_a_control_has_the_focus() {
    for (role, label) in CONTROLS {
        let mut h = harness();
        let before = volume(&h);
        h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
        h.get_by_role_and_label(role, label).focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(2);
        assert_eq!(volume(&h), before, "{label}: undone");
        assert!(h.get_by_role_and_label(role, label).is_focused(), "{label}: the focus stays");
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        h.run_steps(2);
        assert_eq!(volume(&h), before - 7.0, "{label}: redone");
    }
}

#[test]
fn a_focused_button_keeps_space_and_the_keys_without_a_chord() {
    let mut h = harness();
    let soloed = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Kick").unwrap().mixer.solo;
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    h.key_press(Key::Space);
    h.run_steps(2);
    assert!(soloed(&h), "Space presses the button");
    assert!(!h.state().engine.transport.playing, "and does not play");
    let undo_len = h.state().engine.undo_history().len();
    for key in [Key::Delete, Key::T, Key::ArrowDown] {
        h.key_press(key);
        h.run_steps(2);
    }
    assert_eq!(h.state().engine.undo_history().len(), undo_len, "a key alone runs no edit behind the control");
}

#[test]
fn a_menu_open_over_the_window_keeps_every_chord() {
    let mut h = harness();
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.get_by_role_and_label(Role::ComboBox, "Output for Kick").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx), "Enter opens the menu");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(volume(&h), before - 7.0);
}

/// Cut, Copy and Paste act on the clips, not on a control that holds no text.
#[test]
fn the_clipboard_chords_reach_the_clips_from_a_focused_control() {
    let mut h = harness();
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::X);
    h.run_steps(2);
    assert!(h.state().engine.session().find_clip(clip).is_none(), "cut");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert!(h.state().engine.session().find_clip(clip).is_some(), "undone");
}

/// Copy and Paste too: Copy fills the session clipboard, and Paste adds an edit.
#[test]
fn copy_and_paste_reach_the_clips_from_a_focused_control() {
    let mut h = harness();
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    let empty = h.state().engine.clipboard.clone();
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::C);
    h.run_steps(2);
    assert_ne!(h.state().engine.clipboard, empty, "copied");
    let history = h.state().engine.undo_history();
    h.key_press_modifiers(Modifiers::COMMAND, Key::V);
    h.run_steps(2);
    assert_ne!(h.state().engine.undo_history(), history, "pasted");
}

/// A text field keeps its own chords: they edit the text, never the session.
#[test]
fn a_text_field_keeps_its_chords() {
    let mut h = harness();
    h.state_mut().ui.window = MainWindow::Edit;
    h.run_steps(3);
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    let field = h.get_by_role_and_label(Role::TextInput, "Find clips");
    field.focus();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Find clips").type_text("ki");
    h.run_steps(2);
    for key in [Key::A, Key::X, Key::Z] {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run_steps(2);
    }
    assert_eq!(volume(&h), before - 7.0, "Ctrl+Z is the field's");
    assert!(h.state().engine.session().find_clip(clip).is_some(), "so is Ctrl+X");
}

#[test]
fn a_chord_right_after_one_that_opened_search_stays_off_the_session() {
    let mut h = harness();
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    // Search has a key of its own only on macOS. Both presses in one pass.
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let cmd = Modifiers::COMMAND | Modifiers::MAC_CMD;
    for (key, modifiers) in [(Key::S, cmd | Modifiers::CTRL), (Key::Z, cmd)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert!(h.state().ui.show_search);
    assert_eq!(volume(&h), before - 7.0, "Undo does not run behind Search");
}

/// The same with nothing focused: the keys after the one that opened Search belong to Search.
#[test]
fn a_chord_right_after_search_opened_from_the_session_view_stays_off_the_session() {
    let mut h = harness();
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.run_steps(2);
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let cmd = Modifiers::COMMAND | Modifiers::MAC_CMD;
    for (key, modifiers) in [(Key::S, cmd | Modifiers::CTRL), (Key::Z, cmd)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert!(h.state().ui.show_search);
    assert_eq!(volume(&h), before - 7.0, "Undo does not run behind Search");
}

/// A key that may start a text edit in the control, then Cut, in one pass: the clips are not cut.
#[test]
fn a_cut_right_after_a_key_the_control_got_stays_off_the_clips() {
    for first in [Key::Enter, Key::Space, Key::Num5] {
        let mut h = harness();
        let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
        h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
        h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
        h.run_steps(2);
        for (key, modifiers) in [(first, Modifiers::NONE), (Key::X, Modifiers::COMMAND)] {
            h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        }
        h.run_steps(2);
        assert!(h.state().engine.session().find_clip(clip).is_some(), "{first:?}");
    }
}

/// The menu of a dock tab is the framework's, not one of egui's popups: it keeps the chords too.
#[test]
fn a_dock_tabs_menu_keeps_every_chord() {
    let mut h = harness();
    h.state_mut().run("window.edit", json!({})).unwrap();
    h.run_steps(4);
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.get_by_role_and_label(Role::Tab, "Clips").click_secondary();
    h.run_steps(4);
    assert!(h.query_all_by_role(Role::MenuItem).any(|n| n.is_focused()), "the tab's menu has the focus");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(volume(&h), before - 7.0);
}

/// The control that had the keyboard does not take the key after the one that opened Search.
#[test]
fn a_key_right_after_one_that_opened_search_does_not_reach_the_focused_control() {
    let mut h = harness();
    let soloed = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Kick").unwrap().mixer.solo;
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let cmd = Modifiers::COMMAND | Modifiers::MAC_CMD;
    for (key, modifiers) in [(Key::S, cmd | Modifiers::CTRL), (Key::Space, Modifiers::NONE)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert!(h.state().ui.show_search);
    assert!(!soloed(&h), "Space does not press Solo behind Search");
}

/// Enter on a control that opens a menu, then Save, in one pass: the menu is about to open, so the chord is not the session's.
/// (A session with no file asks where to save, which is what shows Save ran.)
#[test]
fn a_chord_right_after_a_key_that_opens_the_controls_menu_stays_off_the_session() {
    let mut h = harness();
    h.get_by_role_and_label(Role::ComboBox, "Output for Kick").focus();
    h.run_steps(2);
    for (key, modifiers) in [(Key::Enter, Modifiers::NONE), (Key::S, Modifiers::COMMAND | Modifiers::CTRL)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx), "Enter opens the menu");
    assert!(h.state().dialogs.open.is_none(), "Save does not run behind the menu");
}

/// A dock column's flyout is a popup of the framework's too, but no menu: its controls pass the chords.
#[test]
fn a_control_in_a_dock_columns_flyout_passes_the_chords() {
    use craft_behavior::dock::{Action, Permissions};
    use soundcraft_ui_egui::docking::Panel;
    let mut h = harness();
    h.state_mut().run("window.edit", json!({})).unwrap();
    h.run_steps(4);
    h.state_mut().ui.docking.apply(Action::set_iconic(Panel::Clips, true), false, |_| Permissions::default()).unwrap();
    h.run_steps(4);
    let before = volume(&h);
    h.state_mut().run("mix.volume", json!({"track": "Kick", "db": before - 7.0})).unwrap();
    h.get_by_role_and_label(Role::Button, "Clips").click();
    h.run_steps(8);
    // The flyout opens on the list's Keyboard Focus button: Tab on to the list, then an arrow to a clip.
    let on = |h: &Harness<'_, SoundApp>, role| h.query_all_by_role(role).any(|n| n.is_focused());
    for _ in 0..8 {
        if on(&h, Role::ListBox) || on(&h, Role::ListBoxOption) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    h.key_press(Key::ArrowDown);
    h.run_steps(2);
    assert!(on(&h, Role::ListBoxOption), "a clip in the flyout has the focus");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(volume(&h), before);
}

/// A key that may start a text edit in the control, then a chord a field has no use for, in one pass: it is not the
/// session's either.
#[test]
fn a_chord_no_field_uses_right_after_a_key_the_control_got_stays_off_the_session() {
    let mut h = harness();
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.get_by_role_and_label(Role::Button, "Solo for Kick").focus();
    h.run_steps(2);
    let press = |h: &mut Harness<'_, SoundApp>, keys: &[(Key, Modifiers)]| {
        for &(key, modifiers) in keys {
            for pressed in [true, false] {
                h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
            }
        }
        h.run_steps(2);
    };
    press(&mut h, &[(Key::Num5, Modifiers::NONE), (Key::B, Modifiers::COMMAND)]);
    assert!(h.state().engine.session().find_clip(clip).is_some(), "not cleared");
    press(&mut h, &[(Key::B, Modifiers::COMMAND)]);
    assert!(h.state().engine.session().find_clip(clip).is_none(), "the same chord alone clears the clip");
}
