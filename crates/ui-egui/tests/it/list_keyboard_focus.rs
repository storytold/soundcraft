//! #1986: Keyboard Focus for the Clip List and the Groups list.
use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const CLIPS: &str = "Clip List Keyboard Focus (type a name to select its clip)";
const GROUPS: &str = "Groups Keyboard Focus (type a group's letter to turn it on or off)";

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.session_mut().groups.clear();
    app.run("track.group", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 900.0))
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

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(2);
}

/// Presses the button `label` with the keyboard alone.
fn take_focus(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).focus();
    h.run_steps(1);
    press(h, Key::Enter);
}

fn on(h: &Harness<'_, SoundApp>, label: &str) -> bool {
    h.get_by_role_and_label(Role::Button, label).accesskit_node().toggled() == Some(Toggled::True)
}

fn drums(h: &Harness<'_, SoundApp>) -> bool {
    h.state().engine.session().groups[0].active
}

#[test]
fn only_one_place_has_the_keyboard_focus() {
    let mut h = harness();
    take_focus(&mut h, CLIPS);
    assert!(on(&h, CLIPS) && !on(&h, GROUPS));
    take_focus(&mut h, GROUPS);
    assert!(!on(&h, CLIPS) && on(&h, GROUPS), "taking it here takes it from the other list");
    assert_eq!(h.state().engine.session().edit.keyboard_focus, "groups");
    take_focus(&mut h, GROUPS);
    assert!(!on(&h, GROUPS), "a second press gives it back");
}

#[test]
fn a_letter_turns_its_group_on_and_off_and_undo_works_from_the_button() {
    let mut h = harness();
    assert!(drums(&h));
    press(&mut h, Key::A);
    assert!(drums(&h), "without the focus a letter is no group key");
    take_focus(&mut h, GROUPS);
    press(&mut h, Key::A);
    assert!(!drums(&h));
    press(&mut h, Key::Q);
    assert!(!drums(&h), "no group has that letter");
    assert!(h.get_by_role_and_label(Role::Button, GROUPS).is_focused());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert!(drums(&h), "Ctrl+Z works with the button focused");
}

/// The names of the clips and files selected in the session.
fn selected(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    let clips = s.edit.selected_clips.iter().filter_map(|c| s.find_clip(*c)).map(|(_, c)| c.name.clone());
    clips.chain(s.edit.selected_sources.iter().filter_map(|x| s.source(*x)).map(|x| x.name.clone())).collect()
}

#[test]
fn typing_a_name_selects_its_clip_and_brings_its_row_into_view() {
    let mut h = harness();
    {
        let s = h.state_mut().engine.session_mut();
        let model = s.track_by_name("Kick").unwrap().clips()[0].clone();
        let ids: Vec<_> = (0..120).map(|_| s.new_clip_id()).collect();
        let last = s.tracks.iter().rposition(|t| t.kind == model_kind()).unwrap();
        let clips = &mut s.tracks[last].playlist_mut().unwrap().clips;
        for (i, id) in ids.into_iter().enumerate() {
            let mut c = model.clone();
            (c.id, c.start, c.name) = (id, 10_000_000 + i as i64 * 1_000_000, if i == 119 { "Zulu".into() } else { format!("Filler {i}") });
            clips.push(c);
        }
    }
    h.run_steps(3);
    let painted = |h: &Harness<'_, SoundApp>| h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "Zulu"));
    assert!(!painted(&h), "the row starts out of view");
    take_focus(&mut h, CLIPS);
    press(&mut h, Key::Z);
    press(&mut h, Key::U);
    h.run_steps(2);
    assert_eq!(selected(&h), ["Zulu"]);
    assert!(painted(&h), "its row is scrolled into view");
}

fn model_kind() -> soundcraft_model::TrackKind {
    soundcraft_model::TrackKind::Audio
}

/// With no control focused, a letter that is also a shortcut (T zooms) is still the list's.
#[test]
fn a_letter_for_the_list_runs_no_shortcut() {
    let mut h = harness();
    let zoom = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.zoom.samples_per_px;
    let before = zoom(&h);
    h.state_mut().run("options.keyboard_focus", json!({"focus": "groups"})).unwrap();
    h.run_steps(2);
    press(&mut h, Key::T);
    assert_eq!(zoom(&h), before);
    h.state_mut().run("options.keyboard_focus", json!({"focus": "none"})).unwrap();
    press(&mut h, Key::T);
    assert_ne!(zoom(&h), before, "it zooms again once the list gives the focus back");
}

#[test]
fn the_find_field_keeps_its_letters() {
    let mut h = harness();
    take_focus(&mut h, GROUPS);
    h.get_by_role_and_label(Role::TextInput, "Find clips").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("a".into()));
    press(&mut h, Key::A);
    assert!(drums(&h));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Find clips").value().as_deref(), Some("a"));
}

#[test]
fn a_letter_right_after_a_change_of_window_leaves_the_hidden_list_alone() {
    let mut h = harness();
    h.state_mut().run("options.keyboard_focus", json!({"focus": "clips"})).unwrap();
    h.run_steps(2);
    assert_eq!(selected(&h), Vec::<String>::new());
    // Both presses in one pass.
    for (key, modifiers) in [(Key::Equals, Modifiers::COMMAND), (Key::S, Modifiers::NONE)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert_eq!(h.state().ui.window, soundcraft_ui_egui::MainWindow::Mix);
    assert_eq!(selected(&h), Vec::<String>::new());
}

/// The Mix window shows the groups too, so a letter right after the change of window still turns its group on or off.
#[test]
fn a_group_letter_right_after_a_change_of_window_reaches_the_group() {
    let mut h = harness();
    h.state_mut().run("options.keyboard_focus", json!({"focus": "groups"})).unwrap();
    h.run_steps(2);
    let before = drums(&h);
    for (key, modifiers) in [(Key::Equals, Modifiers::COMMAND), (Key::A, Modifiers::NONE)] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert_eq!(h.state().ui.window, soundcraft_ui_egui::MainWindow::Mix);
    assert_eq!(drums(&h), !before);
}

fn key(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

#[test]
fn a_group_letter_right_after_a_change_of_window_leaves_groups_behind_a_tab_alone() {
    let mut h = harness();
    h.state_mut().ui.window = soundcraft_ui_egui::MainWindow::Mix;
    h.state_mut().ui.show_memory_locations = true;
    h.run_steps(3);
    for step in
        [json!({"operation": "move", "panel": "memory", "target": "tracks", "zone": "tab"}), json!({"operation": "activate", "panel": "memory"})]
    {
        h.state_mut().run("ui.dock", step).unwrap();
        h.run_steps(2);
    }
    assert!(h.query_by_role_and_label(Role::Button, GROUPS).is_none(), "Mix has Groups behind another tab");
    h.state_mut().ui.window = soundcraft_ui_egui::MainWindow::Edit;
    h.run_steps(3);
    h.state_mut().run("options.keyboard_focus", json!({"focus": "groups"})).unwrap();
    h.run_steps(2);
    let before = drums(&h);
    h.input_mut().events.extend([key(Key::Equals, Modifiers::COMMAND), key(Key::A, Modifiers::NONE)]);
    h.run_steps(2);
    assert_eq!(h.state().ui.window, soundcraft_ui_egui::MainWindow::Mix);
    assert_eq!(drums(&h), before);
}

/// A letter the list takes starts no text edit, so an Undo right after it is the session's.
#[test]
fn undo_right_after_a_group_letter_takes_it_back() {
    let mut h = harness();
    take_focus(&mut h, GROUPS);
    h.get_by_role_and_label(Role::Button, GROUPS).focus();
    h.run_steps(1);
    let before = drums(&h);
    h.input_mut().events.extend([key(Key::A, Modifiers::NONE), key(Key::Z, Modifiers::COMMAND)]);
    h.run_steps(2);
    assert_eq!(drums(&h), before);
}

#[test]
fn a_letter_right_after_a_click_in_find_is_not_the_lists() {
    let mut h = harness();
    take_focus(&mut h, GROUPS);
    let before = drums(&h);
    let pos = h.get_by_role_and_label(Role::TextInput, "Find clips").rect().center();
    h.event(egui::Event::PointerMoved(pos));
    h.run_steps(1);
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), key(Key::A, Modifiers::NONE)]);
    h.run_steps(1);
    h.input_mut().events.push(button(false));
    h.run_steps(2);
    assert_eq!(drums(&h), before);
}

/// Hidden in Mix and opened again in Edit, the panel is on its way back into Mix's layout: the letter counts.
#[test]
fn a_group_letter_right_after_a_change_of_window_reaches_groups_opened_again_in_the_other() {
    let mut h = harness();
    h.state_mut().ui.window = soundcraft_ui_egui::MainWindow::Mix;
    h.state_mut().ui.show_tracks_list = false;
    h.run_steps(3);
    h.state_mut().ui.window = soundcraft_ui_egui::MainWindow::Edit;
    h.run_steps(3);
    h.state_mut().ui.show_tracks_list = true;
    h.run_steps(3);
    h.state_mut().run("options.keyboard_focus", json!({"focus": "groups"})).unwrap();
    h.run_steps(2);
    let before = drums(&h);
    h.input_mut().events.extend([key(Key::Equals, Modifiers::COMMAND), key(Key::A, Modifiers::NONE)]);
    h.run_steps(2);
    assert_eq!(h.state().ui.window, soundcraft_ui_egui::MainWindow::Mix);
    assert_eq!(drums(&h), !before);
}

/// The hyphen, `+` or `=` of a clip name is typed into the list too: it is no Nudge and no step of the Grid value, and
/// the number after it still counts.
#[test]
fn a_separator_in_a_clip_name_does_not_nudge_the_clip() {
    let mut h = harness();
    let id = {
        let s = h.state_mut().engine.session_mut();
        let mut c = s.track_by_name("Kick").unwrap().clips()[0].clone();
        let id = s.new_clip_id();
        (c.id, c.start, c.name) = (id, 10_000_000, "Zulu-2".into());
        let last = s.tracks.iter().rposition(|t| t.kind == model_kind()).unwrap();
        s.tracks[last].playlist_mut().unwrap().clips.push(c);
        id
    };
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, CLIPS).click();
    h.run_steps(3);
    press(&mut h, Key::Z);
    assert_eq!(selected(&h), ["Zulu-2"]);
    let grid = h.state().engine.session().edit.grid.label();
    for (key, mods) in [
        (Key::Minus, Modifiers::NONE),
        (Key::Plus, Modifiers::NONE),
        (Key::Equals, Modifiers::NONE),
        (Key::Equals, Modifiers::SHIFT),
        (Key::Plus, Modifiers::SHIFT),
    ] {
        h.key_press_modifiers(mods, key);
        h.run_steps(2);
        let s = h.state().engine.session();
        assert_eq!((s.find_clip(id).unwrap().1.start, s.edit.grid.label()), (10_000_000, grid.clone()), "{key:?} {mods:?} belongs to the name");
    }
    let names = |h: &mut Harness<'static, SoundApp>, name: &str| {
        let s = h.state_mut().engine.session_mut();
        let track = s.tracks.iter().position(|t| t.clips().iter().any(|c| c.id == id)).unwrap();
        s.tracks[track].playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == id).unwrap().name = name.into();
        h.run_steps(3);
    };
    names(&mut h, "Zulu+Two_3");
    // The typing goes on from the Z and the separators above.
    for key in [Key::U, Key::L, Key::U, Key::Plus, Key::T, Key::W, Key::O, Key::Minus, Key::Num3] {
        press(&mut h, key);
    }
    assert_eq!(h.state().ui.status, "Selected Zulu+Two_3", "the last character found it again");
}

/// Enter on the a-z button gives the Keyboard Focus back, so a letter after it in the same pass is no group key.
#[test]
fn a_letter_right_after_the_button_gave_the_focus_back_is_not_the_lists() {
    let mut h = harness();
    take_focus(&mut h, GROUPS);
    assert!(h.get_by_role_and_label(Role::Button, GROUPS).is_focused());
    let before = drums(&h);
    h.input_mut().events.extend([key(Key::Enter, Modifiers::NONE), key(Key::A, Modifiers::NONE)]);
    h.run_steps(2);
    assert!(!on(&h, GROUPS));
    assert_eq!(drums(&h), before);
}

/// A panel hidden by a command just before the letter is gone from the next draw, so the letter is not its list's.
#[test]
fn a_group_letter_right_after_the_panel_was_hidden_is_not_the_lists() {
    let mut h = harness();
    take_focus(&mut h, GROUPS);
    let before = drums(&h);
    h.state_mut().ui.show_tracks_list = false;
    h.input_mut().events.push(key(Key::A, Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(drums(&h), before);
}

/// Enter presses the focused button after the shortcuts ran, so a chord right after it is not the session's: the
/// control may be opening a menu. The same chord alone still is.
#[test]
fn a_chord_right_after_enter_for_a_focused_control_is_not_the_sessions() {
    for enter in [true, false] {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, CLIPS).focus();
        h.run_steps(1);
        let chord = key(Key::Equals, Modifiers::COMMAND);
        h.input_mut().events.extend(if enter { vec![key(Key::Enter, Modifiers::NONE), chord] } else { vec![chord] });
        h.run_steps(2);
        let window = if enter { soundcraft_ui_egui::MainWindow::Edit } else { soundcraft_ui_egui::MainWindow::Mix };
        assert_eq!(h.state().ui.window, window, "after Enter: {enter}");
    }
}

/// Shift with a letter is the session's (Shift+M is Mute, Shift+A bypasses the inserts), whichever list has the focus:
/// neither list tells capitals apart.
#[test]
fn shift_with_a_letter_stays_with_the_shortcuts() {
    for (list, label) in [("groups", GROUPS), ("clips", CLIPS)] {
        let mut h = harness();
        let kick = h.state().engine.session().track_by_name("Kick").unwrap().id;
        h.state_mut().engine.session_mut().edit.selected_tracks = vec![kick];
        let muted = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute;
        let (before, selection) = (muted(&h), selected(&h));
        // The mode stays on while no control has the keyboard, as after a click on the canvas.
        h.state_mut().run("options.keyboard_focus", json!({"focus": list})).unwrap();
        h.run_steps(2);
        assert!(on(&h, label), "{list}");
        h.key_press_modifiers(Modifiers::SHIFT, Key::M);
        h.run_steps(2);
        assert_ne!(muted(&h), before, "{list}: Shift+M still mutes");
        h.key_press_modifiers(Modifiers::SHIFT, Key::A);
        h.run_steps(2);
        assert!(drums(&h), "{list}: Shift+A is no group letter");
        assert_eq!(selected(&h), selection, "{list}: and no clip name");
    }
}

/// A list opened in the flyout of a collapsed dock column is on screen: its letters reach it.
#[test]
fn a_group_letter_reaches_the_list_in_a_collapsed_columns_flyout() {
    use craft_behavior::dock::{Action, Permissions};
    use soundcraft_ui_egui::docking::Panel;
    let mut h = harness();
    h.state_mut().ui.docking.apply(Action::set_iconic(Panel::Tracks, true), false, |_| Permissions::default()).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Tracks and Groups").click();
    h.run_steps(8);
    take_focus(&mut h, GROUPS);
    assert!(on(&h, GROUPS));
    press(&mut h, Key::A);
    assert!(!drums(&h), "the letter turned the group off");
}
