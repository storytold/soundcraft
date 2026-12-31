//! Wait for Note: with it on, Record from stop waits, and the first MIDI event a record-enabled
//! MIDI or instrument track listens to starts the pass, in place of Play, without the pre-roll.
//! It cannot be on with Count Off. F11 turns it on and off when the MIDI preference says so.
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_playback::midi::MidiInputs;
use soundcraft_ui_egui::{Services, SoundApp};

const RATE: i64 = 48_000;

/// The app with two connected (simulated) MIDI devices, the Transport window with its MIDI
/// controls open, and an instrument track record-enabled.
fn armed() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string(), "Pad".to_string()]));
    app.ui.show_transport = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    let synth = h.state_mut().run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    h.state_mut().run("mix.record_arm", json!({"tracks": [synth], "value": true})).unwrap();
    h.state_mut().engine.session_mut().edit.set_flag("view.transport.midi_controls", true);
    h.run_steps(3);
    (h, synth)
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    // The Play buttons (the toolbar's and the Transport window's) are named by what they do.
    // The others by the Transport window's names, which are the toolbar's tooltips: Record arms
    // the transport (Record Ready).
    let named = match label {
        "transport.record_ready" => Some("Record Ready"),
        "transport.stop" => Some("Stop"),
        "transport.rtz" => Some("Return to Zero"),
        _ => None,
    };
    if label == "transport.play" {
        h.query_all_by_label("Play").next().expect("a Play button").click();
    } else if let Some(name) = named {
        h.get_by_label("Transport controls").get_by_label_contains(name).click();
    } else {
        h.get_by_label(label).click();
    }
    h.run_steps(3);
}

/// Sends `bytes` from the device `name`.
fn play(h: &mut Harness<'_, SoundApp>, name: &str, bytes: &[u8]) {
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    feed.receive(feed.ports().assign(name), bytes);
    h.run_steps(3);
}

/// (record ready, waiting for a note, recording) as `transport.status` reports them.
fn state(h: &mut Harness<'_, SoundApp>) -> (bool, bool, bool) {
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    (s["record_ready"].as_bool().unwrap(), s["waiting_for_note"].as_bool().unwrap(), s["recording"].as_bool().unwrap())
}

fn wait_for_note(h: &Harness<'_, SoundApp>) -> bool {
    h.state().wait_for_note()
}

#[test]
fn the_wait_for_note_buttons_switch_it_and_count_off_off() {
    let (mut h, _) = armed();
    // One in the Transport window's MIDI controls, one in the toolbar's.
    assert_eq!(h.query_all_by_label("Wait for Note").count(), 2);
    h.state_mut().run("options.countoff", json!({"value": true})).unwrap();
    h.run_steps(2);
    h.query_all_by_label("Wait for Note").next().unwrap().click();
    h.run_steps(3);
    assert!(wait_for_note(&h));
    assert!(!h.state().engine.session().edit.countoff, "Count Off is switched off");
    for node in h.query_all_by_label("Wait for Note") {
        assert_eq!(node.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "it says that it is on");
    }
    // Count Off on switches it off again; the toolbar key switches it too.
    h.state_mut().run("options.countoff", json!({})).unwrap();
    h.run_steps(2);
    assert!(!wait_for_note(&h));
    h.query_all_by_label("Wait for Note").last().unwrap().click();
    h.run_steps(3);
    assert!(wait_for_note(&h) && !h.state().engine.session().edit.countoff);
}

#[test]
fn record_waits_and_the_first_note_starts_the_pass_at_the_start_without_pre_roll() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    // A pre-roll of a second: Wait for Note ignores it.
    h.state_mut().run("options.pre_roll", json!({"length": RATE})).unwrap();
    h.state_mut().run("options.pre_post_roll", json!({"value": true})).unwrap();
    h.state_mut().run("transport.locate", json!({"at": 2 * RATE})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, true, false), "waiting, nothing rolls: {}", h.state().ui.status);
    assert!(h.state().ui.status.starts_with("Wait for Note"), "{}", h.state().ui.status);
    h.run_steps(10);
    assert_eq!(h.state().position(), 2 * RATE, "the counter stands at the start point");
    // The release of a key held from before is not the start of anything.
    play(&mut h, "Keys", &[0x80, 60, 0]);
    play(&mut h, "Keys", &[0x90, 60, 0]);
    assert_eq!(state(&mut h), (true, true, false));
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, true), "the note starts the pass: {}", h.state().ui.status);
    let at = h.state().position();
    assert!((2 * RATE..2 * RATE + RATE / 2).contains(&at), "from the start point, not a second before it: {at}");
    assert!(!h.state().ui.status.starts_with("Wait for Note"), "{}", h.state().ui.status);
}

#[test]
fn only_what_the_track_would_record_starts_the_pass() {
    let (mut h, synth) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    // The track listens to Keys on channel 2, and the MIDI Input Filter keeps controllers out.
    h.state_mut().run("track.input", json!({"tracks": [synth], "input": "MIDI:2:Keys"})).unwrap();
    h.state_mut().run("setup.midi_input_filter", json!({"filter": ["cc"]})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    play(&mut h, "Pad", &[0x91, 60, 100]);
    play(&mut h, "Keys", &[0x90, 60, 100]);
    play(&mut h, "Keys", &[0xB1, 1, 64]);
    assert_eq!(state(&mut h), (true, true, false), "another device, another channel, a filtered kind");
    // Not only a note: a controller, pitch bend or other recorded message starts the pass too.
    play(&mut h, "Keys", &[0xE1, 0, 70]);
    assert_eq!(state(&mut h), (false, false, true), "{}", h.state().ui.status);
}

#[test]
fn stop_or_record_again_while_waiting_records_nothing_and_a_later_note_starts_nothing() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    let undo = h.state().engine.undo_label().map(str::to_owned);
    for cancel in ["transport.record_ready", "transport.stop"] {
        click(&mut h, "transport.record_ready");
        assert_eq!(state(&mut h), (true, true, false));
        click(&mut h, cancel);
        assert_eq!(state(&mut h), (false, false, false), "{cancel} cancels the wait");
        // The wait is part of Record Ready, so ending it says so (#1820), never an empty status line.
        assert!(h.state().ui.status.starts_with("Record Ready off: "), "{cancel}: {}", h.state().ui.status);
        play(&mut h, "Keys", &[0x90, 60, 100]);
        assert_eq!(state(&mut h), (false, false, false), "{cancel}: the note after it starts nothing");
    }
    assert!(h.state().engine.session().tracks[0].clips().is_empty());
    assert_eq!(h.state().engine.undo_label().map(str::to_owned), undo, "no undo step");
}

#[test]
fn f12_waits_too_and_play_still_starts_the_pass_at_once() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.run_steps(2);
    key(&mut h, Key::F12);
    assert_eq!(state(&mut h), (true, true, false), "F12 waits for the note as Record does");
    key(&mut h, Key::F12);
    assert_eq!(state(&mut h), (false, false, false), "and again cancels");
    click(&mut h, "transport.record_ready");
    click(&mut h, "transport.play");
    assert_eq!(state(&mut h), (false, false, true), "Play does not wait");
}

#[test]
fn with_only_audio_tracks_record_does_not_wait_and_says_why() {
    let (mut h, synth) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut().run("mix.record_arm", json!({"tracks": [synth], "value": false})).unwrap();
    let vox = h.state_mut().run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
    h.state_mut().run("mix.record_arm", json!({"tracks": [vox], "value": true})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, false, false), "Record Ready, not waiting");
    assert!(h.state().ui.status.contains("Wait for Note waits only for MIDI"), "{}", h.state().ui.status);
    // Play starts the pass at once, and the Record Ready message goes with Record Ready. The
    // session is saved first, so the take goes beside it, into a folder the test removes.
    let dir = std::env::temp_dir().join(format!("soundcraft-wait-audio-only-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    h.state_mut().run("session.save_as", json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
    h.state_mut().recorder = Some(soundcraft_playback::record::Recorder::without_device(48_000, 1));
    click(&mut h, "transport.play");
    assert_eq!(state(&mut h), (false, false, true), "recording: {}", h.state().ui.status);
    assert!(!h.state().ui.status.contains("Record Ready"), "{}", h.state().ui.status);
    click(&mut h, "transport.stop");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A wait that ends while the transport stays in Record Ready (Wait for Note or Count Off
/// switched, or the last MIDI track disarmed) gives the status line back to Record Ready's
/// message, never a blank one; with Wait for Note still on and only audio tracks armed, the
/// message says it waits only for MIDI.
#[test]
fn a_wait_that_ends_while_still_armed_says_record_ready_again() {
    const READY: &str = "Record Ready: press Play or Space to record. Record again or Stop cancels.";
    let ends: [(&str, fn(&mut Harness<'_, SoundApp>, u64)); 3] = [
        ("Wait for Note off", |h, _| {
            h.state_mut().run("options.wait_for_note", json!({"value": false})).unwrap();
        }),
        ("Count Off on", |h, _| {
            h.state_mut().run("options.countoff", json!({"value": true})).unwrap();
        }),
        ("the MIDI track disarmed", |h, synth| {
            h.state_mut().run("mix.record_arm", json!({"tracks": [synth], "value": false})).unwrap();
        }),
    ];
    for (what, end) in ends {
        let (mut h, synth) = armed();
        let vox = h.state_mut().run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        h.state_mut().run("mix.record_arm", json!({"tracks": [vox], "value": true})).unwrap();
        h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
        h.run_steps(2);
        click(&mut h, "transport.record_ready");
        assert_eq!(state(&mut h), (true, true, false), "{what}: waiting");
        end(&mut h, synth);
        h.run_steps(3);
        assert_eq!(state(&mut h), (true, false, false), "{what}: still Record Ready, not waiting");
        let status = h.state().ui.status.clone();
        if wait_for_note(&h) {
            assert!(status.contains("Wait for Note waits only for MIDI"), "{what}: {status}");
        } else {
            assert_eq!(status, READY, "{what}");
        }
        // Wait for Note switched off after that: plain Record Ready again.
        h.state_mut().run("options.wait_for_note", json!({"value": false})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().ui.status, READY, "{what}, then Wait for Note off");
    }
}

#[test]
fn no_device_to_wait_for_says_so_and_a_device_unplugged_while_waiting_cancels_the_wait() {
    let (mut h, synth) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    // The track listens to a device that is not connected.
    h.state_mut().run("track.input", json!({"tracks": [synth], "input": "MIDI:*:Gone"})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (false, false, false));
    assert!(h.state().ui.status.starts_with("Cannot wait for a note"), "{}", h.state().ui.status);
    // Waiting for Keys, which goes away.
    h.state_mut().run("track.input", json!({"tracks": [synth], "input": "MIDI:*:Keys"})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, true, false));
    h.state_mut().midi_inputs.as_mut().unwrap().set_port_names(vec!["Pad".to_string()]);
    h.state_mut().midi_inputs.as_mut().unwrap().rescan();
    h.run_steps(3);
    assert_eq!(state(&mut h), (false, false, false), "not left waiting for a device that is gone");
    assert!(h.state().ui.status.starts_with("Wait for Note cancelled"), "{}", h.state().ui.status);
}

#[test]
fn f11_switches_wait_for_note_only_when_the_preference_is_on() {
    let (mut h, _) = armed();
    key(&mut h, Key::F11);
    assert!(!wait_for_note(&h), "off by default (on a Mac F11 is Show Desktop)");
    // The preference is a working checkbox now, not a placeholder.
    h.state_mut().ui.show_preferences = true;
    h.state_mut().ui.preferences_page = soundcraft_ui_egui::preferences::PreferencesPage::Midi;
    h.run_steps(3);
    let check = h.get_by_label("Use F11 for Wait for Note");
    assert!(!check.accesskit_node().is_disabled());
    check.click();
    h.run_steps(2);
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert!(h.state().ui.f11_wait_for_note);
    key(&mut h, Key::F11);
    assert!(wait_for_note(&h));
    key(&mut h, Key::F11);
    assert!(!wait_for_note(&h));
}

#[test]
fn while_waiting_the_transport_reports_the_start_point_the_pass_will_start_at() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    // A selection made without locating: the transport's own position is still elsewhere.
    h.state_mut().run("edit.select", json!({"start": 3 * RATE, "end": 3 * RATE})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["waiting_for_note"], true);
    assert_eq!(s["position"], 3 * RATE, "the counter and the status stand where the note will land");
    play(&mut h, "Keys", &[0x90, 60, 100]);
    let at = h.state().position();
    assert!((3 * RATE..3 * RATE + RATE / 2).contains(&at), "{at}");
}

/// With the timeline and edit selections unlinked, Record from stop records into the timeline
/// selection: the wait stands at its start, a Record and Return to Zero in one frame keep the one
/// it was asked with, and a new timeline selection while waiting moves the start point there.
#[test]
fn an_unlinked_timeline_selection_is_where_the_wait_stands() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut().run("options.link_timeline_edit", json!({"value": false})).unwrap();
    h.state_mut().run("edit.select", json!({"start": RATE, "end": RATE})).unwrap();
    h.state_mut().run("edit.select", json!({"start": 3 * RATE, "end": 3 * RATE, "timeline": true})).unwrap();
    h.run_steps(2);
    h.state_mut().run("transport.record", json!({})).unwrap();
    h.state_mut().run("transport.rtz", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, true, false), "{}", h.state().ui.status);
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["position"], 3 * RATE, "at the timeline selection the Record was asked with");
    h.state_mut().run("edit.select", json!({"start": 5 * RATE, "end": 5 * RATE, "timeline": true})).unwrap();
    h.run_steps(3);
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["position"], 5 * RATE, "a new timeline selection moves the start point");
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, true));
    let at = h.state().position();
    assert!((5 * RATE..5 * RATE + RATE / 2).contains(&at), "{at}");
}

/// Stop and Record again in one frame (a script, or two quick keys): the new wait needs a new
/// event. A note played during the cancelled wait does not start it.
#[test]
fn a_wait_cancelled_and_armed_again_in_one_frame_waits_for_a_new_event() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, true, false));
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    feed.receive(feed.ports().assign("Keys"), &[0x90, 60, 100]);
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.state_mut().run("transport.record_ready", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, true, false), "still waiting: {}", h.state().ui.status);
    // The status line says it waits for a note, not that Play starts the pass.
    assert!(h.state().ui.status.starts_with("Wait for Note:"), "{}", h.state().ui.status);
    play(&mut h, "Keys", &[0x90, 62, 100]);
    assert_eq!(state(&mut h), (false, false, true), "a new note starts it");
}

/// With Wait for Note on, F12 and Ctrl+Space (Cmd+Space) wait for the note too: the Record
/// button's tooltip does not promise that they record at once.
#[test]
fn the_record_tooltip_says_the_keys_wait_too_with_wait_for_note_on() {
    let (mut h, _) = armed();
    // The toolbar's Record key and the Transport window's Record button.
    assert_eq!(h.query_all_by_label("Record Ready (record at once: F12 or Ctrl+Space)").count(), 2);
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.run_steps(2);
    assert_eq!(h.query_all_by_label("Record Ready (F12 or Ctrl+Space too, with Wait for Note on)").count(), 2);
    key(&mut h, Key::F12);
    assert_eq!(state(&mut h), (true, true, false), "F12 waits");
}

/// A question about unsaved changes (here from New Session) disarms a waiting transport: a note
/// played while the question is open starts no pass, so no take is recorded behind it and then
/// dropped with the session.
#[test]
fn a_save_changes_question_ends_the_wait_and_a_note_then_records_nothing() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, true, false));
    assert!(h.state().engine.is_dirty(), "the new track is an unsaved change");
    assert!(soundcraft_ui_egui::dialogs::ask_to_save(h.state_mut(), "session.new", &json!({})));
    h.run_steps(3);
    assert!(matches!(h.state().dialogs.open, Some(soundcraft_ui_egui::dialogs::Dialog::SaveChanges { .. })));
    assert_eq!(state(&mut h), (false, false, false), "disarmed: {}", h.state().ui.status);
    assert!(h.state().ui.status.starts_with("Record Ready off"), "{}", h.state().ui.status);
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, false), "the note starts nothing");
}

/// A MIDI Input Filter that keeps out every kind of message is named as the reason nothing can
/// start the pass, not the devices.
#[test]
fn a_filter_that_keeps_everything_out_is_named_as_the_reason() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut()
        .run("setup.midi_input_filter", json!({"filter": ["notes", "poly_aftertouch", "cc", "program", "mono_aftertouch", "pitch_bend"]}))
        .unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (false, false, false));
    let status = h.state().ui.status.clone();
    assert!(status.starts_with("Cannot wait for a note") && status.contains("MIDI Input Filter"), "{status}");
    assert!(!status.contains("Playback Engine"), "{status}");
}

/// Record and Return to Zero in one frame (a script, or two quick keys): the Record was asked with
/// the selection before the Return to Zero moved it, and with Wait for Note on the pass that a note
/// starts records there, as a pass started at once does.
#[test]
fn a_record_that_waits_keeps_the_selection_it_was_asked_with() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut().run("edit.select", json!({"start": 3 * RATE, "end": 3 * RATE})).unwrap();
    h.run_steps(2);
    h.state_mut().run("transport.record", json!({})).unwrap();
    h.state_mut().run("transport.rtz", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, true, false), "{}", h.state().ui.status);
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["position"], 3 * RATE, "it waits at the selection it was asked with");
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, true));
    let at = h.state().position();
    assert!((3 * RATE..3 * RATE + RATE / 2).contains(&at), "{at}");
}

/// A dialog that opens while the transport waits for a note (New Session or Open from the keys,
/// which replace the session) disarms it and says so: a note played while the dialog is open,
/// or after it is closed, starts no pass.
#[test]
fn a_dialog_opened_while_waiting_disarms_and_a_note_then_records_nothing() {
    for letter in [Key::N, Key::O] {
        let (mut h, _) = armed();
        h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
        h.state_mut()
            .run("session.save_as", json!({"path": std::env::temp_dir().join(format!("wfn-dialog-{}-{letter:?}.scraft", std::process::id()))}))
            .ok();
        h.run_steps(2);
        click(&mut h, "transport.record_ready");
        assert_eq!(state(&mut h), (true, true, false), "{letter:?}");
        h.event(Event::Key { key: letter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
        h.run_steps(1);
        h.event(Event::Key { key: letter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::COMMAND });
        h.run_steps(3);
        assert!(h.state().dialogs.open.is_some(), "{letter:?}: a dialog is open");
        assert_eq!(state(&mut h), (false, false, false), "{letter:?}: disarmed: {}", h.state().ui.status);
        assert!(h.state().ui.status.starts_with("Record Ready off"), "{letter:?}: {}", h.state().ui.status);
        play(&mut h, "Keys", &[0x90, 60, 100]);
        assert_eq!(state(&mut h), (false, false, false), "{letter:?}: the note starts nothing behind the dialog");
        h.key_press(Key::Escape);
        h.run_steps(3);
        play(&mut h, "Keys", &[0x90, 62, 100]);
        assert_eq!(state(&mut h), (false, false, false), "{letter:?}: nor after it closed");
    }
}

/// Return to Zero pressed while the transport already waits for a note moves the start point
/// there, as any move of the insertion point does: the note then records from zero. Also when
/// the wait kept the selection of a Record and Return to Zero handled in one frame.
#[test]
fn return_to_zero_while_waiting_moves_the_start_point() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut().run("edit.select", json!({"start": 3 * RATE, "end": 3 * RATE})).unwrap();
    h.run_steps(2);
    h.state_mut().run("transport.record", json!({})).unwrap();
    h.state_mut().run("transport.rtz", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, true, false));
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["position"], 3 * RATE, "the Record's own selection");
    h.state_mut().run("transport.rtz", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, true, false), "still waiting");
    let s = h.state_mut().run("transport.status", json!({})).unwrap();
    assert_eq!(s["position"], 0, "it waits at zero now");
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, true));
    assert!((0..RATE / 2).contains(&h.state().position()), "{}", h.state().position());
}

/// Play from a script or a control surface while a dialog is open (Wait for Note off, plain
/// Record Ready) starts no pass behind it either.
#[test]
fn play_after_a_dialog_opened_in_record_ready_starts_nothing() {
    let (mut h, _) = armed();
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, false, false));
    // A dialog opened by a click, after this frame's wait was looked at; the Play comes next.
    h.state_mut().dialogs.open = Some(soundcraft_ui_egui::dialogs::Dialog::SaveChanges { then: ("session.new".into(), json!({})) });
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(2);
    // Disarmed first: the Play only plays, it records nothing.
    assert_eq!(state(&mut h), (false, false, false), "{}", h.state().ui.status);
}

/// The selection a Record kept (Return to Zero in its frame) gives way to a selection made later,
/// as the insertion point moved while waiting does; and a Stop, Record and Return to Zero in one
/// frame of an armed transport keep the Record's selection.
#[test]
fn a_new_selection_while_waiting_moves_the_start_point() {
    let (mut h, _) = armed();
    h.state_mut().run("options.wait_for_note", json!({"value": true})).unwrap();
    h.state_mut().run("edit.select", json!({"start": 3 * RATE, "end": 3 * RATE})).unwrap();
    h.run_steps(2);
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, true, false));
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.state_mut().run("transport.record", json!({})).unwrap();
    h.state_mut().run("transport.rtz", json!({})).unwrap();
    h.run_steps(3);
    let at = |h: &mut Harness<'_, SoundApp>| h.state_mut().run("transport.status", json!({})).unwrap()["position"].clone();
    assert_eq!(state(&mut h), (true, true, false), "{}", h.state().ui.status);
    assert_eq!(at(&mut h), 3 * RATE, "the Record's own selection");
    h.state_mut().run("edit.select", json!({"start": 5 * RATE, "end": 5 * RATE})).unwrap();
    h.run_steps(3);
    assert_eq!(at(&mut h), 5 * RATE, "the new selection");
    play(&mut h, "Keys", &[0x90, 60, 100]);
    assert_eq!(state(&mut h), (false, false, true));
    assert!((5 * RATE..5 * RATE + RATE / 2).contains(&h.state().position()), "{}", h.state().position());
}

/// With Wait for Note off, Record Ready stays through a dialog that changes the setup (New
/// Tracks); one that replaces the session ends it.
#[test]
fn plain_record_ready_stays_through_a_setup_dialog() {
    let (mut h, _) = armed();
    click(&mut h, "transport.record_ready");
    assert_eq!(state(&mut h), (true, false, false));
    h.state_mut().dialogs.open = Some(soundcraft_ui_egui::dialogs::Dialog::NewTracks(Default::default()));
    h.run_steps(3);
    assert_eq!(state(&mut h), (true, false, false), "still armed: {}", h.state().ui.status);
    h.state_mut().dialogs.open = None;
    h.state_mut().dialogs.open = Some(soundcraft_ui_egui::dialogs::Dialog::SaveChanges { then: ("session.close".into(), json!({})) });
    h.run_steps(3);
    assert_eq!(state(&mut h), (false, false, false), "{}", h.state().ui.status);
}
