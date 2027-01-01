//! Dragging an insert moves it to the slot it's dropped on, on the same or another track; Alt
//! (Option) at the drop copies it (#638, #2000). A hosted plugin's settings go with it.

use egui::{DragAndDrop, Event, Key, Modifiers, Rect};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{Insert, TrackId, b64};
use soundcraft_ui_egui::{InsertDrag, MainWindow, Services, SoundApp};

/// Vox has a compressor on A, Gtr another one on B with different settings.
fn mix() -> Harness<'static, SoundApp> {
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor", "params": {"threshold": -10.0, "ratio": 2.0}})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn insert(h: &Harness<'_, SoundApp>, track: &str, slot: usize) -> Option<Insert> {
    h.state().engine.session().track_by_name(track).and_then(|t| t.mixer.inserts[slot].clone())
}

/// The notice under a slot that says `why`: an alert. The Mix window's status line says it too.
fn notice_saying<'h>(h: &'h Harness<'_, SoundApp>, why: &'h str) -> Option<egui_kittest::Node<'h>> {
    let mut alerts = h.query_all_by_label_contains(why).filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Alert);
    let first = alerts.next();
    assert!(alerts.next().is_none(), "one notice says {why:?}");
    first
}

/// Insert `letter`'s slot on `track`'s strip.
fn slot(h: &Harness<'_, SoundApp>, letter: char, track: &str) -> Rect {
    h.get_by_label(&format!("Insert {letter} for {track}")).rect()
}

/// Presses on `from` and moves onto `to` over a few frames, without releasing.
fn drag(h: &mut Harness<'_, SoundApp>, from: Rect, to: Rect) {
    h.hover_at(from.center());
    h.step();
    h.drag_at(from.center());
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    assert!(DragAndDrop::has_payload_of_type::<InsertDrag>(&h.ctx), "the insert is being dragged");
}

fn drop(h: &mut Harness<'_, SoundApp>, at: Rect) {
    h.drop_at(at.center());
    h.run_steps(2);
}

#[test]
fn dragging_an_insert_moves_it_to_another_tracks_slot_in_one_undo_step() {
    let mut h = mix();
    let (a, b) = (insert(&h, "Vox", 0), insert(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert_eq!(insert(&h, "Vox", 0), None);
    assert_eq!(insert(&h, "Gtr", 1), a, "the dragged compressor replaces Gtr's");

    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Gtr", 1)), (a, b));
}

#[test]
fn dragging_an_insert_moves_it_within_its_track() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'D', "Vox"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Vox", 3)), (None, a));
}

#[test]
fn alt_dragging_an_insert_copies_it() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    drop(&mut h, to);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    assert_eq!(insert(&h, "Vox", 0), a, "the original stays");
    assert_eq!(insert(&h, "Gtr", 1), a);
}

#[test]
fn alt_on_the_press_copies_even_after_it_is_released() {
    let mut h = mix();
    let original = insert(&h, "Vox", 0);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    h.hover_at(from.center());
    h.step();
    h.event(Event::PointerButton { pos: from.center(), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::ALT });
    h.step();
    h.hover_at(to.center());
    h.step();
    assert!(DragAndDrop::has_payload_of_type::<InsertDrag>(&h.ctx));
    drop(&mut h, to);
    assert_eq!(insert(&h, "Vox", 0), original, "the original stays");
    assert_eq!(insert(&h, "Gtr", 1), original);

    let next = slot(&h, 'D', "Vox");
    drag(&mut h, from, next);
    drop(&mut h, next);
    assert_eq!(insert(&h, "Vox", 0), None, "a later plain drag still moves the insert");
    assert_eq!(insert(&h, "Vox", 3), original);
}

#[test]
fn escape_cancels_a_drag() {
    let mut h = mix();
    let (a, b) = (insert(&h, "Vox", 0), insert(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.key_press(Key::Escape);
    h.step();
    assert!(!DragAndDrop::has_any_payload(&h.ctx));
    drop(&mut h, to);
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Gtr", 1)), (a, b));
}

#[test]
fn a_click_still_opens_the_insert() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    let here = slot(&h, 'A', "Vox");
    h.hover_at(here.center());
    h.step();
    h.drag_at(here.center());
    h.step();
    drop(&mut h, here);
    let vox = h.state().engine.session().track_by_name("Vox").unwrap().id;
    assert!(h.state().ui.plugin_windows.contains(&(vox, 0)));
    assert_eq!(insert(&h, "Vox", 0), a);
}

/// The insert's menu moves and copies it too, so nothing needs a drag.
#[test]
fn the_insert_menu_moves_and_copies_without_a_drag() {
    let mut h = mix();
    let a = insert(&h, "Vox", 0);
    for (item, slot) in [("Copy to", 'C'), ("Move to", 'B')] {
        h.get_by_label("Insert A for Vox").click_secondary();
        h.run_steps(3);
        let menu = h.get_by_label(item).rect();
        h.get_by_label(item).hover();
        h.run_steps(3);
        // The submenu's Gtr opens to the right of the item, apart from the strip's own Gtr.
        h.query_all_by_label("Gtr").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Gtr in the menu").hover();
        h.run_steps(3);
        h.query_all_by_label_contains(&format!("Insert {slot}"))
            .find(|n| n.accesskit_node().label().is_some_and(|l| !l.contains(" for ")))
            .unwrap()
            .click();
        h.run_steps(3);
        assert!(h.query_by_label(item).is_none(), "{item} closes the menu");
    }
    assert_eq!((insert(&h, "Gtr", 2), insert(&h, "Gtr", 1)), (a.clone(), a));
    assert_eq!(insert(&h, "Vox", 0), None, "Move to empties the slot it came from");
}

/// The test CLAP gain's state: its gain, then its mode, as little-endian f64s.
fn gain_state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

fn stored(app: &SoundApp, t: TrackId) -> Option<Vec<u8>> {
    app.engine.session().track(t)?.mixer.inserts[0].as_ref()?.state_bytes()
}

/// FredApps' case on #659, end to end through the app, the command and a real player: Vox's gain
/// plugin is at B, Gtr's at A, and Vox's is copied onto Gtr's slot. A read of Gtr's instance taken
/// before the player has made the copy's (it still plays A) must not be stored over the copy, and
/// once the player has it, the slot plays B and saving stores B. (The player's own test covers a
/// live instance edited from A to B before A is copied back onto it.)
#[test]
fn a_copied_state_wins_over_the_live_one_it_replaces() {
    crate::track_preset_state::install_clap_fixture();
    let (a, b) = (gain_state(0.5), gain_state(1.5));
    let mut e = soundcraft_engine::Engine::default();
    let mut ids = Vec::new();
    for (name, state) in [("Vox", &b), ("Gtr", &a)] {
        e.execute("track.new", &json!({"count": 1, "name": name, "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": name, "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
        e.execute("mix.insert_state", &json!({"track": name, "slot": "a", "state": b64::encode(state)})).unwrap();
        ids.push(e.session().track_by_name(name).unwrap().id);
    }
    let (vox, gtr) = (ids[0], ids[1]);
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    let live = |app: &SoundApp| app.player().unwrap().capture_states().into_iter().find(|s| s.0 == gtr).map(|s| s.2);
    assert_eq!(live(&app), Some(a.clone()));

    app.run("mix.insert_transfer", json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "a", "copy": true})).unwrap();
    // A save or a knob's read-back can come before the frame that hands the player the session.
    app.capture_plugin_states();
    assert_eq!(stored(&app, gtr), Some(b.clone()), "the replaced instance's A is not stored over the copy");
    // What the app does each frame after a document change: hand the session to the player.
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
    assert_eq!(live(&app), Some(b.clone()), "the live instance holds the copied settings");
    app.capture_plugin_states();
    assert_eq!(stored(&app, gtr), Some(b), "saving keeps the copy");

    // Undo brings A back to the slot, and to its live instance.
    app.run("edit.undo", json!({})).unwrap();
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
    assert_eq!(live(&app), Some(a.clone()));
    app.capture_plugin_states();
    assert_eq!(stored(&app, gtr), Some(a));
}

/// A state stored again with the bytes the slot already holds (a script forcing a reload) gives the
/// slot a new generation, and the app hands it to the player with the session: otherwise the player
/// keeps the old instance and every later read-back from it is dropped as stale.
#[test]
fn a_state_stored_again_unchanged_still_reaches_the_player() {
    crate::track_preset_state::install_clap_fixture();
    let a = gain_state(0.5);
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "stereo"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    e.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": b64::encode(&a)})).unwrap();
    let vox = e.session().track_by_name("Vox").unwrap().id;
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let app = SoundApp::new(e, Some(player), Services::default());
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
        },
        app,
    );
    h.run_steps(2);
    let gens = |h: &Harness<'_, SoundApp>| (h.state().engine.state_generation(vox, 0), h.state().player().unwrap().state_generation(vox, 0));
    let before = gens(&h);
    h.state_mut().run("mix.insert_state", json!({"track": "Vox", "slot": "a", "state": b64::encode(&a)})).unwrap();
    h.run_steps(2);
    let after = gens(&h);
    assert_ne!(after.0, before.0, "a state given on purpose gets a new generation");
    assert_eq!(after.1, Some(after.0), "and the player has it");
}

/// FredApps' case on #2517: the plugin a drop would replace can't give its live state now (a fake
/// state reader stands in for one that fails). Undo could bring it back only with the settings it
/// last stored, so neither a move nor a copy onto it runs: both slots and the history stay as they
/// were, and the status line says why.
#[test]
fn a_drop_onto_a_plugin_whose_state_cant_be_read_is_refused() {
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor", "params": {"threshold": -10.0}})).unwrap();
    let gtr = e.session().track_by_name("Gtr").unwrap().id;
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    player.set_state_reader(gtr, 1, Box::new(|| None::<Vec<u8>>));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    let slots = |app: &SoundApp| {
        let at = |name: &str, k: usize| app.engine.session().track_by_name(name).and_then(|t| t.mixer.inserts[k].clone());
        (at("Vox", 0), at("Gtr", 1))
    };
    let (before, history) = (slots(&app), app.engine.undo_history());
    for copy in [false, true] {
        let r = app.run("mix.insert_transfer", json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": copy}));
        assert!(r.is_err(), "copy: {copy}");
        assert_eq!(slots(&app), before, "copy: {copy}");
        assert_eq!(app.engine.undo_history(), history, "copy: {copy}");
        assert!(app.ui.status.contains("current settings"), "{}", app.ui.status);
    }
}

/// An instrument plugin gets no MIDI in an insert slot, so a drop of one onto another slot changes
/// nothing and says why under the slot (the Mix window has no status line), announced as an alert.
#[test]
fn a_refused_drop_says_why_under_the_slot() {
    let mut h = mix();
    put_synth(&mut h, "Gtr", 0);
    h.run_steps(3);
    let before = insert(&h, "Vox", 2);
    let (from, to) = (slot(&h, 'A', "Gtr"), slot(&h, 'C', "Vox"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert_eq!(insert(&h, "Vox", 2), before, "nothing moves");
    assert!(insert(&h, "Gtr", 0).is_some());
    let notice = notice_saying(&h, "instrument slot").expect("a notice says why");
    assert_eq!(notice.accesskit_node().role(), egui::accesskit::Role::Alert);
    assert!(notice.rect().top() >= to.bottom(), "the reason shows under the slot it was dropped on");
}

/// The notice is an alert, so the status line, which shows the reason too, isn't a second voice.
#[test]
fn a_refused_drop_is_heard_once() {
    let mut h = mix();
    put_synth(&mut h, "Gtr", 0);
    h.run_steps(3);
    let (from, to) = (slot(&h, 'A', "Gtr"), slot(&h, 'C', "Vox"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    assert!(h.state().ui.status.contains("instrument slot"), "{}", h.state().ui.status);
    let live = |n: &egui_kittest::Node<'_>| n.accesskit_node().data().live().is_some_and(|live| live != egui::accesskit::Live::Off);
    assert_eq!(h.query_all_by_label_contains("instrument slot").filter(live).count(), 1);
}

/// A move or copy that goes through is said to screen readers: the slots it changes may be away
/// from the focus.
#[test]
fn a_move_is_announced() {
    let mut h = mix();
    let before = h.state().ui.announcements;
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    let ui = &h.state().ui;
    assert!(ui.announcements > before);
    assert_eq!(ui.announcement, ui.status);
    assert!(ui.status.starts_with("Moved"), "{}", ui.status);
}

/// Puts an instrument plugin in an insert slot, which no command does (it would play nothing there).
fn put_synth(h: &mut Harness<'_, SoundApp>, track: &str, slot: usize) {
    let e = &mut h.state_mut().engine;
    let id = e.session().track_by_name(track).unwrap().id;
    e.session_mut().track_mut(id).unwrap().mixer.inserts[slot] = Some(Insert::new("drum_synth"));
}

/// A drag with the secondary button (the one that opens the menu) moves nothing.
#[test]
fn a_secondary_button_drag_moves_nothing() {
    let mut h = mix();
    let (a, b) = (insert(&h, "Vox", 0), insert(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    h.hover_at(from.center());
    h.step();
    h.event(button(from.center(), true));
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    h.event(button(to.center(), false));
    h.run_steps(2);
    assert_eq!((insert(&h, "Vox", 0), insert(&h, "Gtr", 1)), (a, b));
}

/// With Cmd/Ctrl held a drag over slots is the bypass gesture's (#2233): it picks up no insert,
/// and its release moves and copies nothing, whatever it bypasses.
#[test]
fn a_cmd_drag_moves_no_insert() {
    let mut h = mix();
    let plugin = |h: &Harness<'_, SoundApp>, t, k| insert(h, t, k).map(|i| (i.plugin, i.params));
    let (a, b) = (plugin(&h, "Vox", 0), plugin(&h, "Gtr", 1));
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::COMMAND };
    h.event(Event::ModifiersChanged(Modifiers::COMMAND));
    h.hover_at(from.center());
    h.step();
    h.event(button(from.center(), true));
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
        assert!(!DragAndDrop::has_payload_of_type::<InsertDrag>(&h.ctx), "no insert is picked up");
    }
    h.event(button(to.center(), false));
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!((plugin(&h, "Vox", 0), plugin(&h, "Gtr", 1)), (a, b), "each plugin stays in its slot");
}

/// The slot a drag picked an insert up from holds something else by the drop (an Undo made
/// mid-drag): nothing moves, and the drop says why.
#[test]
fn a_change_under_a_drag_moves_nothing() {
    let mut h = mix();
    let b = insert(&h, "Gtr", 1);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.state_mut().run("mix.insert", json!({"track": "Vox", "slot": "a", "plugin": "chorus"})).unwrap();
    drop(&mut h, to);
    assert_eq!(insert(&h, "Gtr", 1), b, "nothing replaces Gtr's insert");
    assert!(insert(&h, "Vox", 0).is_some_and(|i| i.plugin == "chorus"));
    assert_eq!(notice_saying(&h, "changed during the drag").expect("a notice says why").accesskit_node().role(), egui::accesskit::Role::Alert);
}

/// A plugin moved with its window kept open (Shift-click) reopens kept on its new slot, and the
/// reusable window, showing another insert, stays as it is.
#[test]
fn a_moved_kept_window_stays_kept() {
    use soundcraft_ui_egui::plugin_windows::Role;
    let mut h = mix();
    let (vox, gtr) = {
        let s = h.state().engine.session();
        (s.track_by_name("Vox").unwrap().id, s.track_by_name("Gtr").unwrap().id)
    };
    h.state_mut().show_plugin_window((vox, 0), true);
    h.state_mut().show_plugin_window((gtr, 1), false);
    h.run_steps(2);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'C', "Gtr"));
    drag(&mut h, from, to);
    drop(&mut h, to);
    let app = h.state();
    assert_eq!(app.plugin_window_role((gtr, 2)), Some(Role::Kept), "the moved window stays kept");
    assert_eq!(app.plugin_window_role((gtr, 1)), Some(Role::Reusable), "the reusable window keeps its insert");
}

/// A move refused from the menu onto a slot the Mix window hides (F to J) still says why, under
/// the slot whose menu it is.
#[test]
fn a_menu_move_refused_onto_a_hidden_slot_says_why() {
    let mut h = mix();
    put_synth(&mut h, "Gtr", 0);
    h.run_steps(3);
    assert!(h.query_by_label("Insert F for Vox").is_none(), "F to J are hidden");
    let source = slot(&h, 'A', "Gtr");
    h.get_by_label("Insert A for Gtr").click_secondary();
    h.run_steps(3);
    let menu = h.get_by_label("Move to").rect();
    h.get_by_label("Move to").hover();
    h.run_steps(3);
    h.query_all_by_label("Vox").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Vox in the menu").hover();
    h.run_steps(3);
    h.query_all_by_label_contains("Insert F").find(|n| n.accesskit_node().label().is_some_and(|l| !l.contains(" for "))).unwrap().click();
    h.run_steps(3);
    assert_eq!(insert(&h, "Vox", 5), None, "nothing moves");
    let notice = notice_saying(&h, "instrument slot").expect("a notice says why");
    assert_eq!(notice.accesskit_node().role(), egui::accesskit::Role::Alert);
    assert!(notice.rect().top() >= source.bottom(), "the reason shows under the slot whose menu it is");
}

/// An Undo made during a drag, even one that leaves the dragged insert as it was (its automation,
/// say), drops nothing.
#[test]
fn an_undo_during_a_drag_moves_nothing() {
    let mut h = mix();
    h.state_mut().run("mix.insert", json!({"track": "Gtr", "slot": "c", "plugin": "chorus"})).unwrap();
    h.run_steps(2);
    let b = insert(&h, "Gtr", 1);
    let (from, to) = (slot(&h, 'A', "Vox"), slot(&h, 'B', "Gtr"));
    drag(&mut h, from, to);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    drop(&mut h, to);
    assert_eq!(insert(&h, "Gtr", 1), b, "nothing replaces Gtr's insert");
    assert!(insert(&h, "Vox", 0).is_some(), "Vox keeps its insert");
}

/// In a Move to list longer than the window, the entry the keyboard moves to scrolls into view.
#[test]
fn a_destination_reached_by_keyboard_scrolls_into_view() {
    let mut h = mix();
    h.state_mut().run("track.new", json!({"count": 60, "name": "Pad", "format": "mono"})).unwrap();
    h.run_steps(3);
    h.get_by_label("Insert A for Vox").click_secondary();
    h.run_steps(3);
    let menu = h.get_by_label("Move to").rect();
    h.get_by_label("Move to").hover();
    h.run_steps(3);
    let screen = h.ctx.content_rect();
    h.query_all_by_label("Gtr").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Gtr first in the list").focus();
    h.run_steps(2);
    for _ in 0..45 {
        h.key_press(egui::Key::ArrowDown);
        h.step();
    }
    h.run_steps(3);
    let focused = h.ctx.memory(|m| m.focused()).expect("an entry has the focus");
    let rect = h.ctx.read_response(focused).expect("the focused entry").rect;
    assert!(screen.contains_rect(rect), "the focused entry {rect:?} is on screen {screen:?}");
}
