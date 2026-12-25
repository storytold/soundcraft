//! Dragging an instrument or MIDI track's instrument onto another such track's instrument slot moves
//! it there; Alt (Option) at the drop copies it (#2000). An instrument goes on no insert slot, and
//! the instrument slot takes no insert.

use egui::{DragAndDrop, Event, Modifiers, Rect};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{Insert, TrackId, TrackKind};
use soundcraft_ui_egui::{InsertDrag, InstrumentDrag, MainWindow, Services, SoundApp};

/// Keys and Bass are instrument tracks, Keys with a drum synth; Vox is an audio track with an insert.
fn mix() -> Harness<'static, SoundApp> {
    let mut e = soundcraft_engine::Engine::default();
    for (name, kind) in [("Keys", "instrument"), ("Bass", "instrument"), ("Vox", "audio")] {
        e.execute("track.new", &json!({"count": 1, "name": name, "kind": kind})).unwrap();
    }
    e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "drum_synth"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor"})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    app.ui.window = MainWindow::Mix;
    app.ui.mix_views.push("instruments".into());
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

fn instrument(h: &Harness<'_, SoundApp>, track: &str) -> Option<Insert> {
    h.state().engine.session().track_by_name(track).and_then(|t| t.instrument.clone())
}

fn instrument_slot(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    h.get_by_label_contains(&format!("Instrument for {track}")).rect()
}

fn insert_slot(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    h.get_by_label(&format!("Insert A for {track}")).rect()
}

/// The notice under a slot that says `why`: an alert. The Mix window's status line says it too.
fn notice_saying<'h>(h: &'h Harness<'_, SoundApp>, why: &'h str) -> Option<egui_kittest::Node<'h>> {
    let mut alerts = h.query_all_by_label_contains(why).filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Alert);
    let first = alerts.next();
    assert!(alerts.next().is_none(), "one notice says {why:?}");
    first
}

/// Drags from `from` to `to` and drops there, `alt` held at the drop.
fn drag_and_drop<T: std::any::Any + Send + Sync>(h: &mut Harness<'_, SoundApp>, from: Rect, to: Rect, alt: bool) {
    h.hover_at(from.center());
    h.step();
    h.drag_at(from.center());
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    assert!(DragAndDrop::has_payload_of_type::<T>(&h.ctx), "something is being dragged");
    if alt {
        h.event(Event::ModifiersChanged(Modifiers::ALT));
    }
    h.drop_at(to.center());
    h.run_steps(2);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
}

#[test]
fn dragging_an_instrument_moves_it_to_another_instrument_track_in_one_undo_step() {
    let mut h = mix();
    let synth = instrument(&h, "Keys");
    let (from, to) = (instrument_slot(&h, "Keys"), instrument_slot(&h, "Bass"));
    drag_and_drop::<InstrumentDrag>(&mut h, from, to, false);
    assert_eq!((instrument(&h, "Keys"), instrument(&h, "Bass")), (None, synth.clone()), "moved, settings and all");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(instrument(&h, "Keys"), synth, "one Undo puts it back");
}

#[test]
fn alt_dragging_an_instrument_copies_it() {
    let mut h = mix();
    let synth = instrument(&h, "Keys");
    let (from, to) = (instrument_slot(&h, "Keys"), instrument_slot(&h, "Bass"));
    drag_and_drop::<InstrumentDrag>(&mut h, from, to, true);
    assert_eq!((instrument(&h, "Keys"), instrument(&h, "Bass")), (synth.clone(), synth));
}

/// An instrument dropped on an insert slot, or an insert on an instrument slot, changes nothing and
/// says why under the slot, announced as an alert.
#[test]
fn an_instrument_and_an_insert_do_not_trade_slots() {
    let mut h = mix();
    let (synth, comp) = (instrument(&h, "Keys"), h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0].clone());
    let (keys, vox) = (instrument_slot(&h, "Keys"), insert_slot(&h, "Vox"));
    drag_and_drop::<InstrumentDrag>(&mut h, keys, vox, false);
    let notice = notice_saying(&h, "instrument slot").expect("a notice says why");
    assert_eq!(notice.accesskit_node().role(), egui::accesskit::Role::Alert);
    assert!(notice.rect().top() >= vox.bottom(), "the reason shows under the slot it was dropped on");
    let (vox, bass) = (insert_slot(&h, "Vox"), instrument_slot(&h, "Bass"));
    drag_and_drop::<InsertDrag>(&mut h, vox, bass, false);
    assert!(notice_saying(&h, "can't go in the instrument slot").is_some());
    assert_eq!(instrument(&h, "Keys"), synth, "the instrument stayed");
    assert_eq!(h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0], comp, "the insert stayed");
    assert_ne!(instrument(&h, "Bass").map(|i| i.plugin).as_deref(), Some("compressor"));
}

#[test]
fn the_instrument_menu_moves_and_copies_without_a_drag() {
    let mut h = mix();
    let synth = instrument(&h, "Keys");
    for (item, copy) in [("Copy to", true), ("Move to", false)] {
        h.get_by_label_contains("Instrument for Keys").click_secondary();
        h.run_steps(2);
        h.get_by_label(item).hover();
        h.run_steps(2);
        let menu = h.get_by_label(item).rect();
        h.query_all_by_label("Bass").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Bass in the submenu").click();
        h.run_steps(3);
        assert_eq!(instrument(&h, "Bass"), synth);
        assert_eq!(instrument(&h, "Keys").is_some(), copy, "{item}");
        if copy {
            h.state_mut().run("edit.undo", json!({})).unwrap();
            h.run_steps(2);
        }
    }
}

/// A MIDI strip has the same instrument slot (#2886): the menu offers the MIDI track, and what it
/// put there drags on to an instrument track.
#[test]
fn an_instrument_goes_to_a_midi_strip_and_back() {
    let mut h = mix();
    h.state_mut().run("track.new", json!({"count": 1, "name": "Seq", "kind": "midi"})).unwrap();
    h.run_steps(4);
    let synth = instrument(&h, "Keys");
    h.get_by_label_contains("Instrument for Keys").click_secondary();
    h.run_steps(2);
    let named = |h: &Harness<'_, SoundApp>, track: &str| h.query_all_by_label(track).count();
    let audio_before = named(&h, "Vox");
    h.get_by_label("Move to").hover();
    h.run_steps(2);
    let menu = h.get_by_label("Move to").rect();
    assert_eq!(named(&h, "Vox"), audio_before, "the submenu doesn't offer an audio track");
    h.query_all_by_label("Seq").find(|n| n.rect().left() >= menu.right() - 1.0).expect("Seq in the submenu").click();
    h.run_steps(3);
    assert_eq!((instrument(&h, "Keys"), instrument(&h, "Seq")), (None, synth.clone()), "the menu moved it to the MIDI track");
    let (from, to) = (instrument_slot(&h, "Seq"), instrument_slot(&h, "Bass"));
    drag_and_drop::<InstrumentDrag>(&mut h, from, to, false);
    assert_eq!((instrument(&h, "Seq"), instrument(&h, "Bass")), (None, synth), "and a drag moved it on, settings and all");
}

fn gain_state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// FredApps' case on #659 for an instrument, end to end through the app, the command and a real
/// player: Keys plays B, Bass plays A, and Keys' instrument is copied onto Bass. A read of Bass's
/// instance taken before the player has made the copy's must not be stored over the copy; once the
/// player has it, Bass plays B, and Undo brings A back to the slot and its live instance.
#[test]
fn a_copied_instrument_wins_over_the_live_one_it_replaces() {
    crate::track_preset_state::install_clap_fixture();
    let (a, b) = (gain_state(0.5), gain_state(1.5));
    let mut e = soundcraft_engine::Engine::default();
    let mut ids = Vec::new();
    for (name, state) in [("Keys", &b), ("Bass", &a)] {
        e.execute("track.new", &json!({"count": 1, "name": name, "kind": "instrument"})).unwrap();
        let t = e.session().track_by_name(name).unwrap().id;
        let mut ins = Insert::new("clap:org.soundcraft.test.gain");
        ins.set_state_bytes(state);
        e.session_mut().track_mut(t).unwrap().instrument = Some(ins);
        assert_eq!(e.session().track(t).unwrap().kind, TrackKind::Instrument);
        ids.push(t);
    }
    let (keys, bass) = (ids[0], ids[1]);
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut app = SoundApp::new(e, Some(player), Services::default());
    let live = |app: &SoundApp| app.player().unwrap().capture_states().into_iter().find(|s| (s.0, s.1) == (bass, slot)).map(|s| s.2);
    let stored = |app: &SoundApp, t: TrackId| app.engine.session().track(t)?.instrument.as_ref()?.state_bytes();
    assert_eq!(live(&app), Some(a.clone()));

    app.run("mix.instrument_transfer", json!({"track": keys.0, "to_track": bass.0, "copy": true})).unwrap();
    app.capture_plugin_states();
    assert_eq!(stored(&app, bass), Some(b.clone()), "the replaced instance's A is not stored over the copy");
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
    assert_eq!(live(&app), Some(b.clone()), "the live instrument holds the copied settings");
    app.capture_plugin_states();
    assert_eq!(stored(&app, bass), Some(b), "saving keeps the copy");

    app.run("edit.undo", json!({})).unwrap();
    app.player().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
    assert_eq!(live(&app), Some(a.clone()));
    app.capture_plugin_states();
    assert_eq!(stored(&app, bass), Some(a));
}

/// FredApps' case on #2519: the instrument a transfer would replace can't give its live state now
/// (a fake state reader stands in for one that fails). Undo could bring it back only with the
/// settings it last stored, so neither a move nor a copy onto it runs: both instruments and the
/// history stay as they were, and the status line says why.
#[test]
fn a_transfer_onto_an_instrument_whose_state_cant_be_read_is_refused() {
    let mut e = soundcraft_engine::Engine::default();
    for name in ["Keys", "Bass"] {
        e.execute("track.new", &json!({"count": 1, "name": name, "kind": "instrument"})).unwrap();
    }
    let (keys, bass) = (e.session().track_by_name("Keys").unwrap().id, e.session().track_by_name("Bass").unwrap().id);
    e.execute("mix.instrument", &json!({"track": keys.0, "plugin": "drum_synth"})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    player.set_state_reader(bass, soundcraft_mix::INSTRUMENT_SLOT, Box::new(|| None::<Vec<u8>>));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    let state = |app: &SoundApp| {
        let on = |t: TrackId| app.engine.session().track(t).and_then(|t| t.instrument.clone());
        (on(keys), on(bass), app.engine.undo_history())
    };
    let before = state(&app);
    assert!(before.1.is_some(), "Bass has an instrument to replace");
    for copy in [false, true] {
        let r = app.run("mix.instrument_transfer", json!({"track": keys.0, "to_track": bass.0, "copy": copy}));
        assert!(r.is_err(), "copy: {copy}");
        assert_eq!(state(&app), before, "copy: {copy}");
        assert!(app.ui.status.contains("current settings"), "{}", app.ui.status);
    }
}

/// An instrument whose plugin isn't known on this system (a hosted one whose host isn't built
/// here) can still be moved from its menu.
#[test]
fn an_unknown_instrument_still_has_move_to() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    let mut h = mix();
    let keys = h.state().engine.session().track_by_name("Keys").unwrap().id;
    h.state_mut().engine.session_mut().track_mut(keys).unwrap().instrument = Some(Insert::new("clap:org.soundcraft.test.not-installed"));
    h.run_steps(2);
    h.get_by_label_contains("Instrument for Keys").click_secondary();
    h.run_steps(2);
    assert!(h.query_by_label("Move to").is_some() && h.query_by_label("Copy to").is_some());
}

/// Another button's release during a drag drops nothing: only the drag's own (primary) does.
#[test]
fn another_buttons_release_drops_nothing() {
    let mut h = mix();
    let (synth, bass) = (instrument(&h, "Keys"), instrument(&h, "Bass"));
    let (from, to) = (instrument_slot(&h, "Keys"), instrument_slot(&h, "Bass"));
    h.hover_at(from.center());
    h.step();
    h.drag_at(from.center());
    h.step();
    for k in 1..=4 {
        h.hover_at(from.center().lerp(to.center(), k as f32 / 4.0));
        h.step();
    }
    let button = |pressed| Event::PointerButton { pos: to.center(), button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    h.event(button(true));
    h.step();
    h.event(button(false));
    h.step();
    assert_eq!((instrument(&h, "Keys"), instrument(&h, "Bass")), (synth, bass), "nothing moves");
}

/// A moved instrument's open window goes with it to its new track.
#[test]
fn a_moved_instruments_window_follows_it() {
    let mut h = mix();
    let (keys, bass) = {
        let s = h.state().engine.session();
        (s.track_by_name("Keys").unwrap().id, s.track_by_name("Bass").unwrap().id)
    };
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    h.state_mut().show_plugin_window((keys, slot), false);
    h.run_steps(2);
    let (from, to) = (instrument_slot(&h, "Keys"), instrument_slot(&h, "Bass"));
    drag_and_drop::<InstrumentDrag>(&mut h, from, to, false);
    let app = h.state();
    assert!(app.plugin_window_role((bass, slot)).is_some(), "the window shows it on Bass");
    assert!(app.plugin_window_role((keys, slot)).is_none(), "and no longer on Keys");
}
