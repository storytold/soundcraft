//! Track > Scroll to Track: asks for a track, then selects it and scrolls it into view.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

/// Twenty tracks, more than fit in the window, with the dialog open. The third one is called "Take 15".
fn dialog() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for i in 1..=20 {
        let name = if i == 3 { "Take 15".into() } else { format!("T{i:02}") };
        app.run("track.new", json!({"name": name})).unwrap();
    }
    menus::invoke_menu(&mut app, "track.scroll_to", "Track > Scroll to Track...");
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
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
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(3);
}

fn selected(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let s = h.state().engine.session();
    s.edit.selected_tracks.iter().filter_map(|t| s.track(*t)).map(|t| t.name.clone()).collect()
}

#[test]
fn typing_a_name_or_number_and_enter_goes_to_the_track() {
    // "15" is a track's number and part of another one's name: the number comes first, Down goes to the next match.
    for (text, down, track) in [("t18", false, "T18"), ("15", false, "T15"), ("15", true, "Take 15")] {
        let mut h = dialog();
        h.event(Event::Text(text.into()));
        h.run_steps(2);
        if down {
            press(&mut h, Key::ArrowDown);
        }
        press(&mut h, Key::Enter);
        assert_eq!(selected(&h), [track], "{text}");
        let id = h.state().engine.session().track_by_name(track).unwrap().id.0;
        let layout = &h.state().edit_layout;
        let row = layout.rows.iter().find(|(t, _)| *t == id).unwrap().1;
        let [_, top, _, bottom] = layout.timeline;
        assert!(row[1] >= top && row[3] <= bottom, "{track} is in view: {row:?} in {top} to {bottom}");
        assert!(h.state().dialogs.open.is_none(), "the dialog closed");
    }
}

#[test]
fn text_that_no_track_matches_leaves_everything_as_it_was() {
    let mut h = dialog();
    let (before, scroll) = (selected(&h), h.state().edit_layout.scroll_y);
    h.event(Event::Text("bagpipe".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    h.get_by_label("No track matches.");
    assert_eq!((selected(&h), h.state().edit_layout.scroll_y), (before, scroll));
}

#[test]
fn tab_goes_past_the_list_to_ok() {
    let mut h = dialog();
    h.event(Event::Text("t1".into()));
    h.run_steps(2);
    for key in [Key::ArrowDown, Key::Tab, Key::Tab] {
        press(&mut h, key);
    }
    assert!(h.get_by_label("OK").is_focused());
    press(&mut h, Key::Space);
    assert_eq!(selected(&h), ["T11"]);
}

#[test]
fn typing_goes_on_after_an_enter_that_matched_nothing() {
    let mut h = dialog();
    h.event(Event::Text("t1x".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    press(&mut h, Key::Backspace);
    h.event(Event::Text("8".into()));
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!((selected(&h), h.state().dialogs.open.is_none()), (vec!["T18".to_string()], true));
}

#[test]
fn another_session_closes_the_window() {
    let mut h = dialog();
    h.state_mut().run("session.new", json!({"name": "Other", "replace": true})).unwrap();
    h.run_steps(2);
    assert!(h.state().dialogs.open.is_none(), "it still lists the tracks of the session before");
}

#[test]
fn down_typed_together_with_the_text_goes_to_the_next_match() {
    let mut h = dialog();
    h.event(Event::Text("t1".into()));
    h.key_press_modifiers(Modifiers::NONE, Key::ArrowDown);
    h.run_steps(2);
    press(&mut h, Key::Enter);
    assert_eq!(selected(&h), ["T11"]);
}

#[test]
fn a_track_deleted_meanwhile_leaves_the_list() {
    let mut h = dialog();
    h.event(Event::Text("t18".into()));
    h.run_steps(2);
    h.state_mut().run("track.delete", json!({"tracks": ["T18"]})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("18 T18").is_none());
}

#[test]
fn the_list_follows_a_choice_that_a_deletion_moved() {
    // The last track is selected, so the list opens scrolled down to it.
    let mut h = dialog();
    h.state_mut().run("track.delete", json!({"tracks": ["T20"]})).unwrap();
    // The list scrolls smoothly: give it the frames to arrive.
    h.run_steps(30);
    // T20 was chosen and is gone: the first track is the choice now, and the list shows it.
    let (row, ok) = (h.get_by_label("1 T01").rect(), h.get_by_label("OK").rect());
    assert!(row.min.y >= 0.0 && row.max.y <= ok.min.y, "the first row is in the list, above OK: {row:?}, OK at {ok:?}");
    let list_top = h.get_all_by_label("Track name or number").map(|n| n.rect().max.y).fold(0.0, f32::max);
    assert!(row.min.y >= list_top, "and below the text field: {row:?}, field to {list_top}");
}

#[test]
fn the_list_follows_a_choice_that_moved_to_another_row() {
    // The last track is chosen, so the list opens scrolled down to it.
    let mut h = dialog();
    h.state_mut().run("track.move", json!({"track": "T20", "to": 0})).unwrap();
    h.run_steps(30);
    // Still T20, now the first row: the list shows it rather than leave OK on a row out of sight.
    let (row, ok) = (h.get_by_label("1 T20").rect(), h.get_by_label("OK").rect());
    assert!(row.min.y >= 0.0 && row.max.y <= ok.min.y, "the moved row is in the list, above OK: {row:?}, OK at {ok:?}");
    let list_top = h.get_all_by_label("Track name or number").map(|n| n.rect().max.y).fold(0.0, f32::max);
    assert!(row.min.y >= list_top, "and below the text field: {row:?}, field to {list_top}");
}

#[test]
fn a_session_without_tracks_says_so_instead_of_opening_an_empty_list() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    menus::invoke_menu(&mut app, "track.scroll_to", "Track > Scroll to Track...");
    assert!(app.dialogs.open.is_none());
    assert!(app.ui.status.contains("no tracks"), "{}", app.ui.status);
}
