//! Window › MIDI Keyboard plays notes from the computer keyboard (#1209):
//! A plays C and T plays F#/Gb, Z/X move the octave and C/V the velocity. While its
//! Computer Keyboard switch is on, those keys play instead of running shortcuts; a note ends when
//! its key comes up, when the switch goes off, when the window closes and when the app loses focus.
use egui::{Event, Key, Modifiers, accesskit::Role, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_playback::midi::MidiInputs;
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

/// The app with no MIDI device and the MIDI Keyboard window open, its Computer Keyboard switch on.
fn harness() -> AppHarness {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    app.ui.midi_keyboard_computer_keys = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn key(h: &mut AppHarness, key: Key, pressed: bool, modifiers: Modifiers) {
    h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
    h.run_steps(2);
}

fn down(h: &mut AppHarness, k: Key) {
    key(h, k, true, Modifiers::NONE);
}

fn up(h: &mut AppHarness, k: Key) {
    key(h, k, false, Modifiers::NONE);
}

fn tap(h: &mut AppHarness, k: Key) {
    down(h, k);
    up(h, k);
}

/// (messages so far, status nibble, note, velocity) of the last message the window sent.
fn last(h: &AppHarness) -> (u32, u8, u8, u8) {
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    last.map_or((count, 0, 0, 0), |m| (count, m.status & 0xF0, m.data1, m.data2))
}

#[test]
fn computer_keys_play_notes_until_the_key_comes_up() {
    let mut h = harness();
    down(&mut h, Key::A);
    let (count, status, a, velocity) = last(&h);
    assert_eq!((count, status), (1, 0x90), "A plays a note");
    assert!(velocity > 0, "with a velocity");
    assert_eq!(a % 12, 0, "A plays a C");
    up(&mut h, Key::A);
    assert_eq!(last(&h), (2, 0x80, a, 0), "letting go of A ends it");
    down(&mut h, Key::T);
    let (_, status, t, _) = last(&h);
    assert_eq!((status, t), (0x90, a + 6), "T plays the F#/Gb above");
    // A held key's auto-repeat plays nothing more.
    h.event(Event::Key { key: Key::T, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(last(&h).0, 3, "an auto-repeat is not a new note");
    up(&mut h, Key::T);
    assert_eq!(last(&h), (4, 0x80, t, 0));
}

#[test]
fn z_and_x_move_the_octave_and_c_and_v_the_velocity() {
    let mut h = harness();
    down(&mut h, Key::A);
    let (_, _, c, velocity) = last(&h);
    up(&mut h, Key::A);
    tap(&mut h, Key::X);
    down(&mut h, Key::A);
    assert_eq!(last(&h).2, c + 12, "X moves an octave up");
    // A note held across an octave change ends on the pitch it started on.
    tap(&mut h, Key::Z);
    tap(&mut h, Key::Z);
    up(&mut h, Key::A);
    let (_, status, note, _) = last(&h);
    assert_eq!((status, note), (0x80, c + 12), "the held note ends where it started");
    down(&mut h, Key::A);
    assert_eq!(last(&h).2, c - 12, "Z moves an octave down");
    up(&mut h, Key::A);
    tap(&mut h, Key::V);
    down(&mut h, Key::A);
    let louder = last(&h).3;
    up(&mut h, Key::A);
    assert!(louder > velocity, "V raises the velocity");
    tap(&mut h, Key::C);
    tap(&mut h, Key::C);
    down(&mut h, Key::A);
    assert!(last(&h).3 < velocity, "C lowers it");
    up(&mut h, Key::A);
    // The octave stops at C-2: more Z presses do not wrap or go below note 0.
    for _ in 0..12 {
        tap(&mut h, Key::Z);
    }
    down(&mut h, Key::A);
    assert_eq!(last(&h).2, 0, "the lowest octave starts at C-2");
}

#[test]
fn computer_keys_take_the_place_of_single_key_shortcuts_until_switched_off() {
    let mut h = harness();
    let zoom = |h: &AppHarness| h.state().engine.session().edit.zoom.samples_per_px;
    let before = zoom(&h);
    tap(&mut h, Key::T);
    assert_eq!(zoom(&h), before, "T plays, it does not zoom in");
    // Commands Keyboard Focus's Z is Undo: with the window's keys on it moves the octave instead.
    h.state_mut().run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
    h.state_mut().run("track.new", json!({"kind": "audio"})).unwrap();
    let tracks = |h: &AppHarness| h.state().engine.session().tracks.len();
    let made = tracks(&h);
    tap(&mut h, Key::Z);
    assert_eq!(tracks(&h), made, "Z did not undo");
    // Shift+K still closes and opens the window.
    key(&mut h, Key::K, true, Modifiers::SHIFT);
    key(&mut h, Key::K, false, Modifiers::SHIFT);
    assert!(!h.state().ui.show_midi_keyboard, "Shift+K closed the window");
    key(&mut h, Key::K, true, Modifiers::SHIFT);
    key(&mut h, Key::K, false, Modifiers::SHIFT);
    assert!(h.state().ui.show_midi_keyboard, "Shift+K opened it again");
    // The switch is shown and hands the keys back to the shortcuts.
    h.get_by_label("Computer Keyboard").click();
    h.run_steps(2);
    assert!(!h.state().ui.midi_keyboard_computer_keys, "switched off");
    let sent = last(&h).0;
    tap(&mut h, Key::T);
    assert!(zoom(&h) < before, "T zooms in again");
    assert_eq!(last(&h).0, sent, "and plays nothing");
    tap(&mut h, Key::Z);
    assert!(tracks(&h) < made, "Z undoes again");
}

#[test]
fn held_keys_end_when_switched_off_when_the_window_closes_and_when_focus_is_lost() {
    let mut h = harness();
    down(&mut h, Key::A);
    let (_, _, a, _) = last(&h);
    h.get_by_label("Computer Keyboard").click();
    h.run_steps(2);
    assert_eq!(last(&h), (2, 0x80, a, 0), "switching off lets go");
    up(&mut h, Key::A);
    assert_eq!(last(&h).0, 2, "the key coming up later sends nothing more");
    h.get_by_label("Computer Keyboard").click();
    h.run_steps(2);
    down(&mut h, Key::A);
    key(&mut h, Key::K, true, Modifiers::SHIFT);
    assert!(!h.state().ui.show_midi_keyboard);
    assert_eq!(last(&h), (4, 0x80, a, 0), "closing the window lets go");
    key(&mut h, Key::K, false, Modifiers::SHIFT);
    up(&mut h, Key::A);
    assert_eq!(last(&h).0, 4, "the key coming up later sends nothing more");
    key(&mut h, Key::K, true, Modifiers::SHIFT);
    key(&mut h, Key::K, false, Modifiers::SHIFT);
    down(&mut h, Key::A);
    assert_eq!(last(&h).0, 5);
    h.input_mut().focused = false;
    h.run_steps(2);
    assert_eq!(last(&h), (6, 0x80, a, 0), "losing focus lets go");
    h.input_mut().focused = true;
    up(&mut h, Key::A);
    assert_eq!(last(&h).0, 6, "once");
}

/// Outside a record pass the keys step-enter, as a click does; keys held together are a chord at
/// one position, and the insertion point moves on when the last one comes up.
#[test]
fn computer_keys_step_enter_chords_outside_a_record_pass() {
    let mut h = harness();
    let track = h.state_mut().run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
    let clip = h.state_mut().run("midi.new_clip", json!({"track": track, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    // The insertion point at the clip's start on its track, the target for step input.
    h.state_mut().run("edit.select", json!({"tracks": [track], "start": 0, "end": 0})).unwrap();
    h.run_steps(2);
    down(&mut h, Key::A);
    down(&mut h, Key::D);
    let at = |h: &AppHarness| h.state().engine.session().edit.selection.start;
    assert_eq!(at(&h), 0, "held keys do not move on");
    up(&mut h, Key::A);
    up(&mut h, Key::D);
    assert!(at(&h) > 0, "the last key up moves on");
    let notes = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap();
    let notes = notes["notes"].as_array().cloned().unwrap_or_default();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(notes[0]["start"], notes[1]["start"], "a chord: {notes:?}");
}

/// The Computer Keyboard switch reads as a button whether it is on or off, says its state to
/// assistive technology, explains itself in a tooltip, and the window says when the letters go to
/// the shortcuts instead.
#[test]
fn the_computer_keyboard_switch_shows_its_state() {
    use egui::accesskit::{Role, Toggled};
    const OFF_HINT: &str = "Computer Keyboard off: keys go to shortcuts";
    let mut h = harness();
    let state = |h: &AppHarness| h.get_by_role_and_label(Role::Button, "Computer Keyboard").accesskit_node().toggled();
    assert_eq!(state(&h), Some(Toggled::True), "on when the window opens");
    assert!(h.query_by_label(OFF_HINT).is_none(), "no hint while on");
    h.get_by_role_and_label(Role::Button, "Computer Keyboard").hover();
    h.run_steps(30);
    assert!(h.query_by_label_contains("A to K play the octave").is_some(), "the tooltip says what the keys do");
    h.get_by_role_and_label(Role::Button, "Computer Keyboard").click();
    h.run_steps(2);
    assert_eq!(state(&h), Some(Toggled::False), "off after a click");
    assert!(h.query_by_label(OFF_HINT).is_some(), "the window says where the keys go now");
    h.get_by_role_and_label(Role::Button, "Computer Keyboard").click();
    h.run_steps(2);
    assert_eq!(state(&h), Some(Toggled::True));
    assert!(h.query_by_label(OFF_HINT).is_none());
}

/// No key the window uses, typed with or without Shift, with the switch on or off, opens the New
/// Tracks dialog (seen once during a hand test with rapid key presses).
#[test]
fn the_window_s_keys_never_open_new_tracks() {
    let mut h = harness();
    h.state_mut().run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
    let keys = [
        Key::A,
        Key::W,
        Key::S,
        Key::E,
        Key::D,
        Key::F,
        Key::T,
        Key::G,
        Key::Y,
        Key::H,
        Key::U,
        Key::J,
        Key::K,
        Key::Z,
        Key::X,
        Key::C,
        Key::V,
        Key::N,
    ];
    for on in [true, false] {
        h.state_mut().ui.midi_keyboard_computer_keys = on;
        for k in keys {
            for mods in [Modifiers::NONE, Modifiers::SHIFT] {
                key(&mut h, k, true, mods);
                key(&mut h, k, false, mods);
                assert_eq!(h.state().dialogs.open_name(), None, "{k:?} {mods:?} switch on: {on}");
                // Shift+K closes the window: open it again.
                h.state_mut().ui.show_midi_keyboard = true;
            }
        }
    }
}

/// Two keys can hold one pitch when the octave moves between them (K, then X, then A): the note
/// sounds until the last of them comes up, not the first.
#[test]
fn a_pitch_held_by_two_keys_ends_when_the_last_comes_up() {
    let mut h = harness();
    down(&mut h, Key::K);
    let (_, _, k, _) = last(&h);
    tap(&mut h, Key::X);
    down(&mut h, Key::A);
    let (count, status, a, _) = last(&h);
    assert_eq!((status, a), (0x90, k), "A an octave up plays K's pitch");
    up(&mut h, Key::K);
    assert_eq!(last(&h).0, count, "K up sends nothing while A holds the pitch");
    up(&mut h, Key::A);
    assert_eq!(last(&h), (count + 1, 0x80, a, 0), "A up ends it");
}

/// A key that step-entered before a record pass and comes up during it does not move the
/// transport.
#[test]
fn a_step_entered_key_let_go_during_a_record_pass_does_not_move_the_transport() {
    let mut h = harness();
    let track = h.state_mut().run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
    h.state_mut().run("midi.new_clip", json!({"track": track, "start": 0, "end": 96_000})).unwrap();
    h.state_mut().run("edit.select", json!({"tracks": [track], "start": 0, "end": 0})).unwrap();
    h.state_mut().run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
    h.run_steps(2);
    down(&mut h, Key::A);
    h.state_mut().run("transport.record", json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    let at = h.state().engine.session().edit.selection.start;
    up(&mut h, Key::A);
    assert_eq!(h.state().engine.session().edit.selection.start, at, "the insertion point stays");
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(3);
}

/// Where the white key `index` keys up from the left of the MIDI Keyboard window is drawn.
fn white_key(h: &AppHarness, index: f32) -> egui::Pos2 {
    let keys = h.get_by_label("MIDI Keyboard keys").rect();
    egui::pos2(keys.min.x + keys.width() / 28.0 * (index + 0.5), keys.max.y - 5.0)
}

fn pointer(h: &mut AppHarness, at: egui::Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// A pitch held by both a computer key and a click on the window's key sounds until both let go:
/// whichever comes up first does not end the note the other still holds.
#[test]
fn a_pitch_held_by_a_computer_key_and_a_click_sounds_until_both_let_go() {
    let mut h = harness();
    // The window starts an octave below the computer keys' octave: A plays the eighth white key.
    let at = white_key(&h, 7.0);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    down(&mut h, Key::A);
    let (_, _, a, _) = last(&h);
    pointer(&mut h, at, true);
    assert_eq!(last(&h).2, a, "the click is on the key A plays");
    pointer(&mut h, at, false);
    assert_ne!(last(&h).1, 0x80, "letting go of the click leaves the note A holds");
    up(&mut h, Key::A);
    assert_eq!((last(&h).1, last(&h).2), (0x80, a), "letting go of A ends it");
    // The other way round: the click holds the pitch when A comes up.
    pointer(&mut h, at, true);
    down(&mut h, Key::A);
    up(&mut h, Key::A);
    assert_ne!(last(&h).1, 0x80, "letting go of A leaves the note the click holds");
    pointer(&mut h, at, false);
    assert_eq!((last(&h).1, last(&h).2), (0x80, a), "letting go of the click ends it");
}

/// A pitch held by both a computer key and a click ends once when the app is hidden: the hidden
/// tick lets go of both with one note-off. As in the app, a hidden tick runs no UI pass.
#[test]
fn hiding_the_app_ends_a_pitch_held_by_a_computer_key_and_a_click_once() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    app.ui.midi_keyboard_computer_keys = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                if ui.ctx().input(|i| i.viewport().visible()) != Some(false) {
                    app.ui(ui);
                }
            },
            app,
        );
    h.run_steps(3);
    let at = white_key(&h, 7.0);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    down(&mut h, Key::A);
    let (_, _, a, _) = last(&h);
    pointer(&mut h, at, true);
    let (before, ..) = last(&h);
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().minimized = Some(true);
    h.run_steps(2);
    let (after, status, note, _) = last(&h);
    assert_eq!((status, note), (0x80, a), "hiding ends the note");
    assert_eq!(after - before, 1, "with one note-off");
}

/// The session view has the keyboard focus here, as in the app after a click in the tracks: the computer keys still
/// play, and X with everything selected in Commands Keyboard Focus cuts nothing.
#[test]
fn computer_keys_play_while_the_session_view_has_the_focus() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    app.ui.midi_keyboard_computer_keys = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "the session view has the focus");
    let app = h.state_mut();
    app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
    app.run("edit.select_all", json!({})).unwrap();
    let clips = |h: &AppHarness| h.state().engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    let before = clips(&h);
    tap(&mut h, Key::A);
    assert_eq!(last(&h).0, 2, "A plays");
    tap(&mut h, Key::X);
    assert_eq!(clips(&h), before, "X moves the octave and leaves the clips alone");
}

/// Playing along: during playback a computer key only plays. It adds no note to the clip on the
/// selected track and leaves the running playhead alone.
#[test]
fn a_computer_key_during_playback_only_plays() {
    let mut h = harness();
    let track = h.state_mut().run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
    let clip = h.state_mut().run("midi.new_clip", json!({"track": track, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    h.state_mut().run("edit.select", json!({"tracks": [track], "start": 0, "end": 0})).unwrap();
    h.state_mut().run("transport.play", json!({"from": 480_000})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.transport.playing && h.state().engine.transport.position >= 480_000);
    tap(&mut h, Key::A);
    assert_eq!(last(&h).0, 2, "the key played");
    let position = h.state().engine.transport.position;
    let notes = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().map_or(0, Vec::len);
    assert!(position >= 480_000 && notes == 0, "the playhead is at {position}, the clip has {notes} new note(s)");
}

/// Opening the window only to look at it changes no shortcut: the keys play once the Computer Keyboard switch is
/// switched on.
#[test]
fn the_window_leaves_the_shortcuts_alone_until_the_switch_is_on() {
    let mut h = harness();
    h.state_mut().ui = soundcraft_ui_egui::UiState { show_midi_keyboard: true, ..Default::default() };
    h.run_steps(2);
    let zoom = |h: &AppHarness| h.state().engine.session().edit.zoom.samples_per_px;
    let before = zoom(&h);
    tap(&mut h, Key::T);
    assert!(zoom(&h) < before, "T zooms in");
    assert_eq!(last(&h).0, 0, "and plays nothing");
    h.get_by_label("Computer Keyboard").click();
    h.run_steps(2);
    let before = zoom(&h);
    tap(&mut h, Key::T);
    assert_eq!((zoom(&h), last(&h).0), (before, 2), "switched on, T plays instead");
}

/// Typing in a text field writes letters and plays nothing, and a note held when a field takes the keyboard ends.
#[test]
fn typing_in_a_text_field_plays_nothing() {
    let mut h = harness();
    down(&mut h, Key::A);
    let (_, _, a, _) = last(&h);
    h.get_by_role_and_label(Role::TextInput, "Find clips").focus();
    h.run_steps(2);
    assert_eq!(last(&h), (2, 0x80, a, 0), "the field taking the keyboard lets go");
    up(&mut h, Key::A);
    let octave = h.state().ui.midi_keyboard_octave;
    for (k, text) in [(Key::A, "a"), (Key::S, "s"), (Key::Z, "z"), (Key::V, "v")] {
        h.event(Event::Text(text.into()));
        tap(&mut h, k);
    }
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Find clips").value().as_deref(), Some("aszv"));
    assert_eq!((last(&h).0, h.state().ui.midi_keyboard_octave), (2, octave), "nothing played, the octave stayed");
}

/// A key of the window held with the mouse ends when the app loses focus, since the button may come up in another app,
/// and the button coming up afterwards plays nothing more.
#[test]
fn a_clicked_key_ends_when_the_app_loses_focus() {
    let mut h = harness();
    let at = white_key(&h, 7.0);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    pointer(&mut h, at, true);
    let (sent, status, note, _) = last(&h);
    assert_eq!(status, 0x90, "held");
    h.event(Event::WindowFocused(false));
    h.input_mut().focused = false;
    h.run_steps(3);
    assert_eq!(last(&h), (sent + 1, 0x80, note, 0), "losing focus lets go, once");
    h.input_mut().focused = true;
    pointer(&mut h, at, false);
    assert_eq!(last(&h).0, sent + 1, "the button coming up plays nothing more");
}

/// The octave and velocity line is a polite live region: a screen reader announces Z/X and C/V
/// changes wherever the focus is.
#[test]
fn octave_and_velocity_changes_are_announced() {
    let mut h = harness();
    let shown = h.get_by_label("Octave: C3 · Velocity: 100");
    assert_eq!(shown.accesskit_node().live(), egui::accesskit::Live::Polite);
    tap(&mut h, Key::X);
    tap(&mut h, Key::V);
    let shown = h.get_by_label("Octave: C4 · Velocity: 110");
    assert_eq!(shown.accesskit_node().live(), egui::accesskit::Live::Polite);
}

/// `midi.keyboard_computer_keys` does what the switch, Z/X and C/V do, without the GUI, and the
/// computer keys then play at that octave and velocity. A refused call changes nothing.
#[test]
fn the_computer_keys_command_switches_and_sets_the_octave_and_velocity() {
    let mut h = harness();
    let run = |h: &mut AppHarness, p: serde_json::Value| h.state_mut().run("midi.keyboard_computer_keys", p);
    assert_eq!(run(&mut h, json!({"value": false})).unwrap(), json!({"value": false, "octave": 60, "velocity": 100}));
    h.run_steps(2);
    assert_eq!(h.get_by_label("Computer Keyboard").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False), "the switch shows off");
    assert_eq!(run(&mut h, json!({})).unwrap()["value"], json!(true), "no parameter toggles it");
    assert_eq!(run(&mut h, json!({"octave": 72, "velocity": 80})).unwrap(), json!({"value": true, "octave": 72, "velocity": 80}));
    h.run_steps(2);
    tap(&mut h, Key::A);
    assert_eq!(last(&h), (2, 0x80, 72, 0), "A plays C4");
    assert_eq!(h.state().midi_inputs.as_ref().unwrap().feed().activity().0, 2);
    for bad in [json!({"value": 1}), json!({"octave": 61}), json!({"octave": 132}), json!({"velocity": 0}), json!({"value": false, "velocity": 200})]
    {
        assert!(run(&mut h, bad.clone()).is_err(), "{bad} is refused");
    }
    assert_eq!((h.state().ui.midi_keyboard_computer_keys, h.state().ui.midi_keyboard_velocity), (true, 80), "a refused call changes nothing");
    assert!(soundcraft_ui_egui::menus::UI_COMMANDS.iter().any(|c| c.0 == "midi.keyboard_computer_keys"), "it is listed with the commands");
}
