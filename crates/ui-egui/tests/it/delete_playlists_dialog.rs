//! A track's playlist menu › Delete Unused…: the user chooses, over all tracks, which unused playlists go (#1974).
use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Kick with two unused playlists and Snare with one, and the dialog opened from Kick's playlist menu.
fn dialog() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for (track, name) in [("Kick", "Take 1"), ("Kick", "Take 2"), ("Snare", "Take 1")] {
        app.run("track.playlist_new", json!({"track": track, "name": name})).unwrap();
    }
    for track in ["Kick", "Snare"] {
        app.run("track.playlist_select", json!({"track": track, "index": 0})).unwrap();
    }
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    assert!(app.dialogs.open_delete_playlists(&app.engine, &[kick]));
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

fn playlists(h: &Harness<'_, SoundApp>, track: &str) -> usize {
    h.state().engine.session().track_by_name(track).unwrap().playlists.len()
}

fn ticked(h: &Harness<'_, SoundApp>, label: &str) -> bool {
    h.get_by_role_and_label(Role::CheckBox, label).accesskit_node().toggled() == Some(Toggled::True)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn only_the_ticked_playlists_of_any_track_are_deleted() {
    let mut h = dialog();
    assert!(ticked(&h, "Kick: Take 1") && ticked(&h, "Kick: Take 2"), "the track the menu belongs to starts ticked");
    assert!(!ticked(&h, "Snare: Take 1") && !ticked(&h, "Select All"));
    h.get_by_role_and_label(Role::CheckBox, "Kick: Take 1").click();
    h.get_by_role_and_label(Role::CheckBox, "Snare: Take 1").click();
    h.run_steps(2);
    let steps = h.state().engine.undo_history().len();
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
    let left: Vec<_> = h.state().engine.session().track_by_name("Kick").unwrap().playlists.iter().map(|p| p.name.clone()).collect();
    assert!(left.iter().any(|n| n == "Take 1") && !left.iter().any(|n| n == "Take 2"), "{left:?}");
    assert_eq!(playlists(&h, "Snare"), 1);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "one undo step");
}

#[test]
fn the_keyboard_alone_ticks_and_deletes_and_escape_deletes_nothing() {
    let mut h = dialog();
    press(&mut h, Key::Escape);
    assert_eq!((h.state().dialogs.open_name(), playlists(&h, "Kick"), playlists(&h, "Snare")), (None, 3, 2));

    let mut h = dialog();
    // The focus starts on Select All: Space ticks every playlist, and once more none, which Delete refuses.
    press(&mut h, Key::Space);
    assert!(ticked(&h, "Snare: Take 1") && ticked(&h, "Select All"));
    press(&mut h, Key::Space);
    assert!(!ticked(&h, "Kick: Take 1"));
    assert!(h.get_by_role_and_label(Role::Button, "Delete").accesskit_node().is_disabled(), "nothing is chosen");
    // Down the list to Snare's, then over Cancel to Delete.
    for _ in 0..3 {
        press(&mut h, Key::Tab);
    }
    press(&mut h, Key::Space);
    assert!(ticked(&h, "Snare: Take 1") && !ticked(&h, "Kick: Take 2"));
    for _ in 0..2 {
        press(&mut h, Key::Tab);
    }
    press(&mut h, Key::Enter);
    assert_eq!((h.state().dialogs.open_name(), playlists(&h, "Kick"), playlists(&h, "Snare")), (None, 3, 1));
}

#[test]
fn undo_closes_the_dialog_and_no_unused_playlist_opens_none() {
    let mut h = dialog();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None, "its list may name other playlists now");
    h.state_mut().run("track.playlist_delete_unused", json!({"tracks": ["Kick", "Snare"]})).unwrap();
    let app = h.state_mut();
    assert!(!app.dialogs.open_delete_playlists(&app.engine, &[]));
}

/// Two playlists of a track can share a name: with one gone meanwhile, the other must not be deleted in its place.
#[test]
fn a_list_that_changed_while_open_deletes_nothing() {
    let mut h = dialog();
    h.state_mut().run("track.playlist_new", json!({"track": "Snare", "name": "Take 1"})).unwrap();
    h.state_mut().run("track.playlist_select", json!({"track": "Snare", "index": 0})).unwrap();
    let before = (playlists(&h, "Kick"), playlists(&h, "Snare"));
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!((playlists(&h, "Kick"), playlists(&h, "Snare")), before);
    assert!(h.state().ui.status.contains("nothing was deleted"), "{}", h.state().ui.status);
}

/// The same when the playlist in its place has the same name and only other clips.
#[test]
fn a_playlist_replaced_by_a_namesake_while_open_is_not_deleted() {
    let mut h = dialog();
    let s = h.state_mut().engine.session_mut();
    let id = s.track_by_name("Snare").unwrap().id;
    let mut clip = s.track(id).unwrap().clips()[0].clone();
    clip.id = s.new_clip_id();
    let t = s.track_mut(id).unwrap();
    t.playlists.iter_mut().find(|p| p.name == "Take 1").unwrap().clips = vec![clip];
    let before = (playlists(&h, "Kick"), playlists(&h, "Snare"));
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run_steps(2);
    assert_eq!((playlists(&h, "Kick"), playlists(&h, "Snare")), before);
    assert!(h.state().ui.status.contains("nothing was deleted"), "{}", h.state().ui.status);
}

/// With no unused playlist, the menu and Search say so rather than do nothing.
#[test]
fn the_menu_says_when_there_is_no_unused_playlist() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    soundcraft_ui_egui::menus::invoke_menu(&mut app, "track.playlist_delete_unused", "");
    assert_eq!(app.dialogs.open_name(), None);
    assert_eq!(app.ui.status, "No track has an unused playlist.");
}
