//! Setup › Playback Engine lists the MIDI input devices with a switch each: the switches are
//! labelled with the device's name, work from the keyboard, are kept in the app preferences, and
//! the list follows devices that are plugged in or removed. The monitor shows what arrives.
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_playback::midi::MidiInputs;
use soundcraft_ui_egui::{Services, SoundApp, UiState};

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|n| (*n).to_string()).collect()
}

/// The app with the Playback Engine window open and two MIDI devices, none of them real.
fn harness(disabled: &[&str]) -> Harness<'static, SoundApp> {
    harness_with(disabled, &["Keys", "Drum Pad"])
}

/// The app with the Playback Engine window open and the given MIDI devices, none of them real.
fn harness_with(disabled: &[&str], devices: &[&str]) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(names(disabled), names(devices)));
    app.ui.midi_inputs_off = names(disabled);
    app.ui.show_playback_engine = true;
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

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn port(h: &Harness<'_, SoundApp>, name: &str) -> Option<(bool, bool)> {
    h.state().midi_inputs.as_ref().and_then(|m| m.ports().iter().find(|p| p.name == name).map(|p| (p.enabled, p.open)))
}

#[test]
fn every_midi_device_has_a_labelled_switch_that_shows_its_state() {
    let h = harness(&["Drum Pad"]);
    h.get_by_label("MIDI inputs");
    // A checkbox per device, named after it, so a screen reader says which device it switches.
    let keys = h.get_by_role_and_label(Role::CheckBox, "Keys");
    let pad = h.get_by_role_and_label(Role::CheckBox, "Drum Pad");
    assert_eq!(keys.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_eq!(pad.accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    // The state is also there as text, not only as a tick.
    h.get_by_label("connected");
    h.get_by_label("off");
    assert_eq!(h.query_all_by_label("Test").count(), 2, "each device has its monitor");
}

#[test]
fn a_switch_works_from_the_keyboard_and_is_kept_in_the_preferences() {
    let mut h = harness(&[]);
    assert_eq!(port(&h, "Keys"), Some((true, true)));
    h.get_by_role_and_label(Role::CheckBox, "Keys").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(port(&h, "Keys"), Some((false, false)), "Space on the focused switch turns the device off");
    assert_eq!(port(&h, "Drum Pad"), Some((true, true)), "the other device is untouched");
    assert_eq!(h.state().ui.midi_inputs_off, ["Keys"]);
    // The session's own list of devices follows the switch.
    assert!(!h.state().engine.session().edit.flags.iter().any(|f| f.starts_with("midi.input.") && f.contains("Keys")));
    // The preferences keep it: written out, read back, and used when the devices are opened again.
    let saved = serde_json::to_string(&h.state().ui).unwrap();
    let restored: UiState = serde_json::from_str(&saved).unwrap();
    assert_eq!(restored.midi_inputs_off, ["Keys"]);
    let reopened = MidiInputs::with_port_names(restored.midi_inputs_off.clone(), names(&["Keys", "Drum Pad"]));
    assert_eq!(reopened.ports().iter().map(|p| (p.name.as_str(), p.enabled)).collect::<Vec<_>>(), [("Keys", false), ("Drum Pad", true)]);
    // Preferences written before there were MIDI switches still load: every device is on.
    let mut old: serde_json::Value = serde_json::from_str(&saved).unwrap();
    old.as_object_mut().unwrap().remove("midi_inputs_off");
    assert!(serde_json::from_value::<UiState>(old).unwrap().midi_inputs_off.is_empty());
    // And on again, from the keyboard.
    h.get_by_role_and_label(Role::CheckBox, "Keys").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(port(&h, "Keys"), Some((true, true)));
    assert!(h.state().ui.midi_inputs_off.is_empty());
}

/// #399: a quick drag from the first of three switched-off devices to the third, in one pointer
/// move, passes over the second too, and every device it passed is switched on.
#[test]
fn a_quick_drag_across_the_switches_turns_on_every_device_it_crosses() {
    let devices = ["Keys", "Drum Pad", "Launchkey"];
    let mut h = harness_with(&devices, &devices);
    let from = h.get_by_role_and_label(Role::CheckBox, "Keys").rect().center();
    let to = h.get_by_role_and_label(Role::CheckBox, "Launchkey").rect().center();
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(button(from, true));
    h.run_steps(2);
    h.event(Event::PointerMoved(to));
    h.run_steps(2);
    h.event(button(to, false));
    h.run_steps(2);
    for d in devices {
        assert_eq!(port(&h, d), Some((true, true)), "{d} was crossed by the drag and is on");
    }
    assert!(h.state().ui.midi_inputs_off.is_empty(), "the preferences keep every device on");
}

#[test]
fn the_list_follows_devices_that_are_plugged_in_and_removed() {
    let mut h = harness(&[]);
    assert!(h.query_by_role_and_label(Role::CheckBox, "Launchkey").is_none());
    let rescan = |h: &mut Harness<'_, SoundApp>, list: &[&str]| {
        let m = h.state_mut().midi_inputs.as_mut().unwrap();
        m.set_port_names(names(list));
        let changed = m.rescan();
        h.run_steps(2);
        changed
    };
    assert!(rescan(&mut h, &["Keys", "Drum Pad", "Launchkey"]), "a new device is a change");
    h.get_by_role_and_label(Role::CheckBox, "Launchkey");
    assert!(!rescan(&mut h, &["Keys", "Drum Pad", "Launchkey"]), "nothing changed");
    assert!(rescan(&mut h, &["Drum Pad", "Launchkey"]));
    assert!(h.query_by_role_and_label(Role::CheckBox, "Keys").is_none(), "an unplugged device leaves the list");
    assert!(rescan(&mut h, &[]));
    h.get_by_label("No MIDI input device found. Plug one in: it shows up here by itself.");
}

#[test]
fn the_status_line_says_when_a_device_goes_away_and_when_it_is_back() {
    let mut h = harness(&[]);
    let rescan = |h: &mut Harness<'_, SoundApp>, list: &[&str]| {
        let m = h.state_mut().midi_inputs.as_mut().unwrap();
        m.set_port_names(names(list));
        m.rescan();
        h.run_steps(2);
        h.state().ui.status.clone()
    };
    let gone = rescan(&mut h, &["Drum Pad"]);
    assert!(gone.contains("“Keys”") && gone.contains("disconnected"), "{gone:?}");
    assert!(!gone.contains("Drum Pad"), "a device that stays is not named: {gone:?}");
    // Switching a device off is the user's doing: the status line stays as it was.
    h.state_mut().set_midi_input_enabled("Drum Pad", false);
    h.run_steps(2);
    assert_eq!(h.state().ui.status, gone);
    let back = rescan(&mut h, &["Keys", "Drum Pad"]);
    assert!(back.contains("“Keys”") && back.contains("connected again"), "{back:?}");
    assert!(!back.contains("disconnected"), "the message about the loss is replaced: {back:?}");
}

#[test]
fn the_monitor_shows_what_arrives_from_a_device() {
    let mut h = harness(&[]);
    h.query_all_by_label("Test").next().unwrap().click();
    h.run_steps(2);
    h.get_by_label("Last received: nothing yet");
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    feed.receive(feed.ports().assign("Keys"), &[0x92, 60, 100]);
    h.run_steps(2);
    h.get_by_label_contains("note C3 on, velocity 100, channel 3");
}

/// The app with a connected MIDI device, an instrument track and an audio track, none armed yet.
fn recording_harness() -> (Harness<'static, SoundApp>, u64, u64) {
    let mut h = harness(&[]);
    let new =
        |h: &mut Harness<'_, SoundApp>, params: serde_json::Value| h.state_mut().run("track.new", params).unwrap()["tracks"][0].as_u64().unwrap();
    let synth = new(&mut h, serde_json::json!({"name": "Synth", "kind": "instrument"}));
    let vox = new(&mut h, serde_json::json!({"name": "Vox", "format": "mono"}));
    h.state_mut().ui.show_playback_engine = false;
    h.state_mut().ui.show_transport = true;
    h.run_steps(3);
    (h, synth, vox)
}

/// A button of the Transport window, whose names the toolbar's buttons have too.
fn transport_button<'h>(h: &'h Harness<'_, SoundApp>, name: &'h str) -> egui_kittest::Node<'h> {
    h.get_by_label("Transport controls").get_by_label(name)
}

fn arm(h: &mut Harness<'_, SoundApp>, track: u64, on: bool) {
    h.state_mut().run("mix.record_arm", serde_json::json!({"tracks": [track], "value": on})).unwrap();
    h.run_steps(2);
}

#[test]
fn a_pass_with_only_midi_tracks_starts_without_an_audio_input() {
    let (mut h, synth, _) = recording_harness();
    arm(&mut h, synth, true);
    assert!(h.state().recorder.is_none(), "arming an instrument track does not open the audio input");
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    assert!(h.state().recorder.is_none());
}

#[test]
fn a_mixed_pass_whose_audio_cannot_be_recorded_is_refused_with_the_reason() {
    let (mut h, synth, vox) = recording_harness();
    arm(&mut h, synth, true);
    arm(&mut h, vox, true);
    // This app has no audio engine, so the audio track's take cannot be made. MIDI is ready,
    // but recording only the instrument track would lose the audio without a word.
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording);
    let status = h.state().ui.status.clone();
    assert!(status.starts_with("Cannot record: ") && status.contains("no audio input device"), "{status}");
    // Without the audio track in record, the same pass starts.
    arm(&mut h, vox, false);
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
}

#[test]
fn an_inactive_record_enabled_audio_track_does_not_stop_a_midi_pass() {
    let (mut h, synth, vox) = recording_harness();
    arm(&mut h, synth, true);
    arm(&mut h, vox, true);
    // The audio track keeps its record button when it is made inactive, but records nothing:
    // the pass is a MIDI one and needs no audio input.
    h.state_mut().run("track.make_inactive", serde_json::json!({"tracks": [vox], "inactive": true})).unwrap();
    h.run_steps(2);
    let s = h.state().engine.session();
    assert!(s.tracks.iter().any(|t| t.id.0 == vox && t.inactive && t.mixer.record_arm), "inactive and still record-enabled");
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    assert!(h.state().recorder.is_none());
}

/// A session with a basic folder holding an instrument track, saved and reopened. A record
/// pass with the instrument track and the folder record-enabled is a MIDI one: the folder records
/// no audio (`plan_takes` leaves it out), so it must not send the pass down the audio path, which
/// this app (no audio engine) would refuse.
#[test]
fn a_record_enabled_basic_folder_does_not_stop_a_midi_pass_after_reopening() {
    let (mut h, synth, _) = recording_harness();
    let s = h.state_mut().engine.session_mut();
    let folder = s.add_track(soundcraft_model::TrackKind::BasicFolder, soundcraft_model::ChannelFormat::Stereo, Some("Keys Folder"));
    s.track_mut(soundcraft_model::TrackId(synth)).unwrap().folder = Some(folder);
    let dir = std::env::temp_dir().join(format!("soundcraft-armed-basic-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Folder.scraft");
    let path = path.to_str().unwrap();
    h.state_mut().run("session.save_as", serde_json::json!({"path": path})).unwrap();
    h.state_mut().run("session.open", serde_json::json!({"path": path})).unwrap();
    h.run_steps(2);
    let s = h.state().engine.session();
    let folder = s.tracks.iter().find(|t| t.name == "Keys Folder").expect("the folder comes back");
    assert_eq!(folder.kind, soundcraft_model::TrackKind::BasicFolder);
    let folder = folder.id;
    assert_eq!(s.track(soundcraft_model::TrackId(synth)).and_then(|t| t.folder), Some(folder), "the instrument track is still in it");
    arm(&mut h, synth, true);
    // Record enable is live state, not saved: arm the folder as a session holding that state would.
    h.state_mut().engine.session_mut().track_mut(folder).unwrap().mixer.record_arm = true;
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    assert!(h.state().recorder.is_none(), "a MIDI pass opens no audio input");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_midi_pass_does_not_start_while_the_previous_one_is_unconfirmed() {
    let (mut h, synth, vox) = recording_harness();
    arm(&mut h, synth, true);
    // The audio engine never confirmed the end of the last pass (it stopped calling back). It
    // would write the notes of a new pass down with the old pass's state.
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    let pass = feed.end_pass();
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording);
    assert!(h.state().ui.status.contains("has not finished the previous record pass"), "{}", h.state().ui.status);
    assert!(feed.pass_owed() && !feed.captured(pass), "still waiting");
    // A pass without MIDI tracks does not wait for it (here it is refused for its own reason).
    arm(&mut h, synth, false);
    arm(&mut h, vox, true);
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    // It got past the MIDI guard to the audio setup, which refused it (this app has no audio
    // engine), and the earlier pass is still owed.
    let status = h.state().ui.status.clone();
    assert!(!h.state().engine.transport.recording);
    assert!(status.contains("no audio input device") && !status.contains("previous record pass"), "{status}");
    assert!(feed.pass_owed() && !feed.captured(pass), "the attempt did not clear the pending pass");
    // Once nothing is owed, the MIDI pass starts.
    arm(&mut h, vox, false);
    arm(&mut h, synth, true);
    feed.forgive_passes();
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
}

/// With only a basic folder record-enabled there is nothing to record, whatever is connected: the
/// refusal says so instead of blaming a missing MIDI device.
#[test]
fn a_pass_with_only_a_basic_folder_record_enabled_does_not_blame_the_midi_device() {
    let (mut h, _, _) = recording_harness();
    let s = h.state_mut().engine.session_mut();
    let folder = s.add_track(soundcraft_model::TrackKind::BasicFolder, soundcraft_model::ChannelFormat::Stereo, Some("Folder"));
    s.track_mut(folder).unwrap().mixer.record_arm = true;
    h.run_steps(2);
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    let status = &h.state().ui.status;
    assert!(!h.state().engine.transport.recording);
    assert!(status.starts_with("Cannot record: ") && status.contains("Basic Folder") && !status.contains("MIDI input device"), "{status}");
}

#[test]
fn sysex_sent_after_a_pass_that_was_not_waited_for_is_not_kept() {
    let (mut h, synth, _) = recording_harness();
    arm(&mut h, synth, true);
    // This app has no audio engine: the pass starts, and at Stop nothing is waited for, so the
    // feed is not told the pass ended (`end_pass`).
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    h.state_mut().run("transport.stop", serde_json::json!({})).unwrap();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording);
    // Stopped: a SysEx message the device begins and breaks off with a note is not kept, so it
    // is not counted as dropped either.
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    feed.receive(0, &[0xF0, 0x43, 0x10]);
    feed.receive(0, &[0x90, 60, 100]);
    assert_eq!(feed.take_sysex_dropped(), 0, "SysEx is still kept after the pass");
}

#[test]
fn a_midi_pass_without_a_connected_device_says_so() {
    let (mut h, synth, _) = recording_harness();
    arm(&mut h, synth, true);
    h.state_mut().midi_inputs.as_mut().unwrap().set_port_names(Vec::new());
    h.state_mut().midi_inputs.as_mut().unwrap().rescan();
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording);
    assert!(h.state().ui.status.contains("no MIDI input device is connected"), "{}", h.state().ui.status);
}

/// The MIDI inputs section speaks the interface's language, like the rest of the Playback Engine (#1751).
#[test]
fn the_midi_inputs_section_is_translated() {
    let mut h = harness(&[]);
    let shows = |h: &Harness<'_, SoundApp>, label: &str| h.query_all_by_label(label).count() > 0;
    assert!(shows(&h, "MIDI inputs"), "English first");
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
    h.run_steps(3);
    for shown in ["Entradas MIDI", "conectado", "Testar"] {
        assert!(shows(&h, shown), "{shown} in pt-BR");
    }
    for english in ["MIDI inputs", "connected", "Test"] {
        assert!(!shows(&h, english), "{english} left in English");
    }
}

/// When the system's MIDI cannot be opened, the section says so in the interface's language too;
/// the system's own reason is shown as it comes.
#[test]
fn the_midi_unavailable_line_is_translated() {
    let mut h = harness(&[]);
    let m = h.state_mut().midi_inputs.as_mut().unwrap();
    m.set_unavailable(Some("no MIDI service".to_string()));
    m.rescan();
    h.run_steps(3);
    let shows = |h: &Harness<'_, SoundApp>, label: &str| h.query_all_by_label(label).count() > 0;
    assert!(shows(&h, "MIDI is not available: no MIDI service"), "English first");
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
    h.run_steps(3);
    assert!(shows(&h, "MIDI não está disponível: no MIDI service"), "in pt-BR");
    assert!(!shows(&h, "MIDI is not available: no MIDI service"), "left in English");
}

/// A device's last message follows a language switch even when another device sent the newest one.
#[test]
fn a_device_readout_follows_the_language_without_a_new_message() {
    let mut h = harness(&[]);
    for n in 0..2 {
        h.query_all_by_label("Test").nth(n).unwrap().click();
        h.run_steps(2);
    }
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    feed.receive(feed.ports().assign("Keys"), &[0x92, 60, 100]);
    h.run_steps(2);
    feed.receive(feed.ports().assign("Drum Pad"), &[0xB0, 7, 64]);
    h.run_steps(2);
    h.get_by_label("Last received: note C3 on, velocity 100, channel 3 (message 1 of all devices)");
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
    h.run_steps(3);
    h.get_by_label("Último recebido: nota C3 ligada, velocidade 100, canal 3 (mensagem 1 de todos os dispositivos)");
    h.get_by_label("Último recebido: controlador 7 = 64, canal 1 (mensagem 2 de todos os dispositivos)");
}

/// The MIDI Keyboard window plays what is clicked through the live MIDI path, as a keyboard
/// would: note on while a key is held, note off when it is let go (#1752).
#[test]
fn the_midi_keyboard_window_plays_the_key_held_down() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let keys = h.get_by_label("MIDI Keyboard keys").rect();
    // The first white key (C2, note 48): half a key in from the left, low enough to miss the black keys.
    let at = egui::pos2(keys.min.x + keys.width() / 28.0 / 2.0, keys.max.y - 5.0);
    let pointer = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(at));
    h.event(pointer(true));
    h.run_steps(2);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.expect("a note on arrived");
    assert_eq!((count, last.status & 0xF0, last.data1), (1, 0x90, 48), "note on for C2");
    assert!(last.data2 > 0, "with a velocity");
    h.event(pointer(false));
    h.run_steps(2);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.unwrap();
    assert_eq!((count, last.status & 0xF0, last.data1), (2, 0x80, 48), "note off when the key is let go");
}

/// The MIDI inputs opened while the MIDI Keyboard window is open play the window's keys from the
/// start: the audio thread gets a feed that already knows the window is open (#1752).
#[test]
fn midi_inputs_opened_with_the_window_open_play_its_keys_at_once() {
    let engine = soundcraft_engine::Engine::default();
    let player = soundcraft_playback::Player::new(engine.session_arc());
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    app.midi_inputs = None;
    app.ui.show_midi_keyboard = true;
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    // One pass opens the inputs: the window's state is on the feed before any key is played.
    app.logic(&ctx);
    let feed = app.midi_inputs.as_ref().expect("the inputs are open").feed();
    assert!(feed.keyboard_open(), "the new feed plays the open window's keys");
}

/// With no MIDI device at all, the MIDI Keyboard window is a source: a MIDI pass starts while it
/// is open, and is refused, as before, once it is closed (#1752).
#[test]
fn the_midi_keyboard_window_counts_as_a_midi_source_for_recording() {
    let (mut h, synth, _) = recording_harness();
    h.state_mut().midi_inputs.as_mut().unwrap().set_port_names(Vec::new());
    h.state_mut().midi_inputs.as_mut().unwrap().rescan();
    arm(&mut h, synth, true);
    let live = |h: &Harness<'_, SoundApp>| h.state().midi_inputs.as_ref().unwrap().feed().live();
    assert!(!live(&h), "no device, window closed: no live MIDI");
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    assert!(live(&h), "the audio engine plays what the open window sends");
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    transport_button(&h, "Stop (Space)").click();
    h.run_steps(3);
    h.state_mut().ui.show_midi_keyboard = false;
    h.run_steps(3);
    assert!(!live(&h));
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(!h.state().engine.transport.recording);
    assert!(h.state().ui.status.contains("no MIDI input device is connected"), "{}", h.state().ui.status);
}

/// Where C2 (note 48), the first white key of the MIDI Keyboard window, is drawn.
fn keyboard_c2(h: &Harness<'_, SoundApp>) -> egui::Pos2 {
    let keys = h.get_by_label("MIDI Keyboard keys").rect();
    egui::pos2(keys.min.x + keys.width() / 28.0 / 2.0, keys.max.y - 5.0)
}

fn pointer(at: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

/// A key pressed and let go before the next pass (a quick click on a slow frame) still plays:
/// note on, then note off on the following pass.
#[test]
fn a_click_within_one_pass_still_plays_the_key() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    // `event` runs a pass per event: put both into the same pass.
    h.input_mut().events.extend([pointer(at, true), pointer(at, false)]);
    h.run_steps(1);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    assert_eq!((count, last.map(|m| m.status & 0xF0)), (1, Some(0x90)), "the click played");
    h.run_steps(2);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.unwrap();
    assert_eq!((count, last.status & 0xF0, last.data1), (2, 0x80, 48), "note on, then note off for C2");
}

/// Quick clicks on a key, one on each pass, each sound: a click replaces (plays again) the note a
/// quick click before it kept, rather than only letting it go.
#[test]
fn quick_clicks_on_consecutive_passes_each_play() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    for _ in 0..4 {
        h.input_mut().events.extend([pointer(at, true), pointer(at, false)]);
        h.run_steps(1);
    }
    h.run_steps(3);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.unwrap();
    assert_eq!((count, last.status & 0xF0, last.data1), (8, 0x80, 48), "four notes on and off for C2");
}

/// A press held down on the pass after a quick click on the same key sounds a new note: it does
/// not carry on the note the quick click kept.
#[test]
fn a_held_press_after_a_quick_click_plays_again() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    // Three clicks: the first plays one note (on, off); the next two, each within one pass, are
    // quick clicks, the second replacing the note the first kept (off, on).
    for _ in 0..3 {
        h.input_mut().events.extend([pointer(at, true), pointer(at, false)]);
        h.run_steps(1);
    }
    // Then press and hold on the pass after the last quick click: the kept note ends and the
    // press sounds a new one.
    h.input_mut().events.push(pointer(at, true));
    h.run_steps(3);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.unwrap();
    assert_eq!((count, last.status & 0xF0, last.data1), (7, 0x90, 48), "the held press is a new note on for C2");
    h.event(pointer(at, false));
    h.run_steps(3);
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.unwrap();
    assert_eq!((count, last.status & 0xF0, last.data1), (8, 0x80, 48), "note off when the press is let go");
}

/// During a record pass a key click is recorded as played: it does not also step-enter the note
/// into the selected clip, nor move the transport to the next step.
#[test]
fn a_key_click_during_a_record_pass_does_not_step_enter() {
    let (mut h, synth, _) = recording_harness();
    let clip = h.state_mut().run("midi.new_clip", serde_json::json!({"track": synth, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    h.state_mut().run("edit.select", serde_json::json!({"clips": [clip]})).unwrap();
    arm(&mut h, synth, true);
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    transport_button(&h, "Record (F12 or Cmd+Space)").click();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.event(pointer(at, true));
    h.run_steps(2);
    h.event(pointer(at, false));
    h.run_steps(2);
    let (count, _) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    assert!(count >= 2, "the click played");
    let notes = h.state_mut().run("midi.notes", serde_json::json!({"clip": clip})).unwrap();
    assert_eq!(notes["notes"].as_array().map_or(0, Vec::len), 0, "no step-entered note: {notes}");
    transport_button(&h, "Stop (Space)").click();
    h.run_steps(3);
}

/// Playing along with the session: a key click during playback only plays. It does not step-enter
/// the note into the selected clip, nor move the running playhead.
#[test]
fn a_key_click_during_playback_does_not_step_enter() {
    let (mut h, synth, _) = recording_harness();
    let clip = h.state_mut().run("midi.new_clip", serde_json::json!({"track": synth, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    h.state_mut().run("edit.select", serde_json::json!({"clips": [clip]})).unwrap();
    arm(&mut h, synth, true);
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    h.state_mut().run("transport.play", serde_json::json!({"from": 480_000})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.transport.playing && !h.state().engine.transport.recording);
    assert!(h.state().engine.transport.position >= 480_000, "playing from 10 s");
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.event(pointer(at, true));
    h.run_steps(2);
    h.event(pointer(at, false));
    h.run_steps(2);
    let (count, _) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    assert!(count >= 2, "the click played");
    let position = h.state().engine.transport.position;
    assert!(position >= 480_000, "the click moved the running playhead to {position}");
    let notes = h.state_mut().run("midi.notes", serde_json::json!({"clip": clip})).unwrap();
    assert_eq!(notes["notes"].as_array().map_or(0, Vec::len), 0, "no step-entered note: {notes}");
}

/// A device whose port is called exactly "MIDI Keyboard" is a source of its own, apart from the
/// MIDI Keyboard window: what the window plays comes from another port, a track that listens to
/// the device does not hear the window, and the device's events do not count as the window's.
#[test]
fn a_device_called_midi_keyboard_is_not_the_midi_keyboard_window() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), names(&["MIDI Keyboard"])));
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    h.event(pointer(at, true));
    h.run_steps(2);
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    let played = feed.activity().1.expect("the window played a note");
    let device = feed.ports().assign("MIDI Keyboard");
    assert_ne!(played.port, device, "the window plays through a port of its own");
    let window = feed.ports().name(played.port);
    assert_ne!(window, Some("MIDI Keyboard"), "the window's port is not named like a device");
    // A track saved as listening to the device ("MIDI:*:MIDI Keyboard") hears the device only.
    let route = soundcraft_model::Route::Hardware("MIDI:*:MIDI Keyboard".into());
    let listens = soundcraft_model::MidiInput::of(&route);
    assert!(listens.accepts(Some("MIDI Keyboard"), 0));
    assert!(!listens.accepts(window, 0), "a track on the device does not hear the window");
    h.event(pointer(at, false));
    h.run_steps(2);
}

/// `setup.midi_input_devices` (Setup › MIDI › MIDI Input Devices…, and what agents call) switches
/// the devices themselves, as the Playback Engine's switches do, and says what it did (#1753).
#[test]
fn the_command_switches_the_devices_like_the_window_does() {
    let mut h = harness(&[]);
    let r = h.state_mut().run("setup.midi_input_devices", serde_json::json!({"disable": ["Keys"]})).unwrap();
    h.run_steps(2);
    assert_eq!(port(&h, "Keys"), Some((false, false)), "switched off and closed: {r}");
    assert_eq!(port(&h, "Drum Pad"), Some((true, true)), "the other device is untouched");
    assert_eq!(h.state().ui.midi_inputs_off, names(&["Keys"]), "kept in the preferences, as the switch keeps it");
    assert_eq!(r["applied"], true, "{r}");
    assert!(r["ports"].as_array().is_some_and(|p| p.iter().any(|p| p["name"] == "Keys" && p["enabled"] == false)), "{r}");

    let r = h.state_mut().run("setup.midi_input_devices", serde_json::json!({"enable": ["Keys"]})).unwrap();
    h.run_steps(2);
    assert_eq!(port(&h, "Keys"), Some((true, true)), "switched back on: {r}");
    assert!(h.state().ui.midi_inputs_off.is_empty());
}

/// The app with the MIDI Keyboard window open and no MIDI device.
fn keyboard_harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    app.ui.show_midi_keyboard = true;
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

/// How many messages the window has sent, and the last one as (status, note, velocity).
fn sent(h: &Harness<'_, SoundApp>) -> (u32, Option<(u8, u8, u8)>) {
    let (count, last) = h.state().midi_inputs.as_ref().unwrap().feed().activity();
    (count, last.map(|m| (m.status & 0xF0, m.data1, m.data2)))
}

/// Only the primary button plays a key: holding the right (or middle) button on a key sends
/// nothing, so a context click does not sound or record a note.
#[test]
fn only_the_primary_button_plays_a_key() {
    let mut h = keyboard_harness();
    let at = keyboard_c2(&h);
    h.event(Event::PointerMoved(at));
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        h.event(Event::PointerButton { pos: at, button, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert_eq!(sent(&h).0, 0, "{button:?} held down plays nothing");
        h.event(Event::PointerButton { pos: at, button, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert_eq!(sent(&h).0, 0, "{button:?} let go plays nothing");
    }
    h.event(pointer(at, true));
    h.run_steps(2);
    assert_eq!(sent(&h), (1, Some((0x90, 48, 100))), "the primary button still plays");
    h.event(pointer(at, false));
    h.run_steps(2);
}

/// `midi.keyboard_send` plays the MIDI Keyboard window without the GUI, through the same port as
/// its keys, so the automation interface can do what the window does (AGENTS.md rule 14).
#[test]
fn the_keyboard_send_command_plays_the_window_without_the_gui() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), Vec::new()));
    let send = |app: &mut SoundApp, p: serde_json::Value| app.run("midi.keyboard_send", p);
    assert!(send(&mut app, serde_json::json!({"note": 60})).unwrap_err().contains("window.midi_keyboard"), "the window must be open");
    app.run("window.midi_keyboard", serde_json::json!({"value": true})).unwrap();
    let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
    let last = |feed: &soundcraft_playback::midi::MidiFeed| {
        let (count, m) = feed.activity();
        (count, m.map(|m| (m.status & 0xF0, m.data1, m.data2, feed.ports().name(m.port).map(str::to_owned))))
    };
    let port = Some(soundcraft_playback::midi::KEYBOARD_PORT.to_owned());
    assert_eq!(send(&mut app, serde_json::json!({"note": 60})).unwrap(), serde_json::json!({"note": 60, "on": true, "velocity": 100}));
    assert_eq!(last(&feed), (1, Some((0x90, 60, 100, port.clone()))), "note on, at the window's velocity, on its port");
    send(&mut app, serde_json::json!({"note": 62, "velocity": 30})).unwrap();
    assert_eq!(last(&feed), (2, Some((0x90, 62, 30, port.clone()))));
    send(&mut app, serde_json::json!({"note": 60, "on": false})).unwrap();
    assert_eq!(last(&feed), (3, Some((0x80, 60, 0, port.clone()))), "note off");
    for bad in [
        serde_json::json!({}),
        serde_json::json!({"note": 128}),
        serde_json::json!({"note": 60, "velocity": 0}),
        serde_json::json!({"note": 60, "on": "false"}),
        serde_json::json!({"note": 60, "on": 0}),
    ] {
        assert!(send(&mut app, bad.clone()).is_err(), "{bad} is refused");
    }
    assert_eq!(feed.activity().0, 3, "nothing sent for a refused call");
    // It is listed with the other commands (`engine.commands`), so a client can find it.
    assert!(soundcraft_ui_egui::menus::UI_COMMANDS.iter().any(|c| c.0 == "midi.keyboard_send"));
}

/// Each key of the MIDI Keyboard window is a node named after its note, with its pressed state.
/// One key is a tab stop; the arrows move the focus between keys, and Space or Enter plays the
/// focused key while held (AGENTS.md rule 21).
#[test]
fn each_key_is_a_node_that_plays_from_the_keyboard() {
    let mut h = keyboard_harness();
    for name in ["C2", "C#2", "B5"] {
        h.get_by_role_and_label(Role::Button, name);
    }
    h.get_by_role_and_label(Role::Button, "C3").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "C3").is_focused());
    h.event(Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(sent(&h), (1, Some((0x90, 60, 100))), "Space held plays the focused key");
    assert_eq!(h.get_by_role_and_label(Role::Button, "C3").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "shown as pressed");
    assert!(!h.state().engine.transport.playing, "Space on a key does not start the transport");
    h.event(Event::Key { key: Key::Space, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(sent(&h), (2, Some((0x80, 60, 0))), "and lets go when Space comes up");
    assert_eq!(h.get_by_role_and_label(Role::Button, "C3").accesskit_node().toggled(), Some(egui::accesskit::Toggled::False));
    press(&mut h, Key::ArrowRight);
    assert!(h.get_by_role_and_label(Role::Button, "C#3").is_focused(), "the right arrow moves to the next key");
    press(&mut h, Key::ArrowLeft);
    press(&mut h, Key::ArrowLeft);
    assert!(h.get_by_role_and_label(Role::Button, "B2").is_focused(), "the left arrow to the one before");
    // Enter pressed and let go within one pass still plays a short note.
    h.input_mut().events.extend([
        Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE },
        Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE },
    ]);
    h.run_steps(1);
    assert_eq!(sent(&h), (3, Some((0x90, 59, 100))));
    h.run_steps(2);
    assert_eq!(sent(&h), (4, Some((0x80, 59, 0))));
    press(&mut h, Key::End);
    assert!(h.get_by_role_and_label(Role::Button, "B5").is_focused(), "End moves to the last key");
    press(&mut h, Key::Home);
    assert!(h.get_by_role_and_label(Role::Button, "C2").is_focused(), "Home to the first");
    assert!(!h.state().engine.transport.playing);
}

/// While stopped, Enter on a focused key, or a screen reader's click on a key,
/// step-enters its note into the selected clip and plays it, as a mouse click does. A screen
/// reader can focus any key, not only the one Tab stops at.
#[test]
fn enter_on_a_focused_key_step_enters_as_a_click_does() {
    let (mut h, synth, _) = recording_harness();
    let clip = h.state_mut().run("midi.new_clip", serde_json::json!({"track": synth, "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    h.state_mut().run("edit.select", serde_json::json!({"clips": [clip]})).unwrap();
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "D3").focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    let notes = h.state_mut().run("midi.notes", serde_json::json!({"clip": clip})).unwrap();
    let pitches: Vec<u64> = notes["notes"].as_array().unwrap().iter().filter_map(|n| n["pitch"].as_u64()).collect();
    assert_eq!(pitches, [62], "{notes}");
    assert_eq!(sent(&h), (2, Some((0x80, 62, 0))), "Enter played D3 too");
    h.get_by_role_and_label(Role::Button, "E3").click_accesskit();
    h.run_steps(3);
    assert_eq!(sent(&h), (4, Some((0x80, 64, 0))), "a screen reader's click plays E3");
    let notes = h.state_mut().run("midi.notes", serde_json::json!({"clip": clip})).unwrap();
    let pitches: Vec<u64> = notes["notes"].as_array().unwrap().iter().filter_map(|n| n["pitch"].as_u64()).collect();
    assert_eq!(pitches, [62, 64], "{notes}");
}

/// Tab alone, from the start of the window, reaches the keyboard: the keys are one Tab stop (the
/// key that stops is C3), and from there the arrows move between keys and Space plays one.
#[test]
fn tab_from_the_window_start_reaches_a_key_that_then_plays() {
    let mut h = keyboard_harness();
    let key_focused = |h: &Harness<'_, SoundApp>| {
        h.query_by(|n: &egui_kittest::kittest::AccessKitNode<'_>| n.is_focused() && n.role() == Role::Button && n.label().is_some_and(|l| l == "C3"))
            .is_some()
    };
    let mut tabs = 0;
    while !key_focused(&h) {
        assert!(tabs < 100, "Tab did not reach the keyboard in {tabs} presses");
        h.key_press(Key::Tab);
        h.run_steps(3);
        tabs += 1;
    }
    press(&mut h, Key::ArrowRight);
    assert!(h.get_by_role_and_label(Role::Button, "C#3").is_focused(), "the right arrow moves to the next key");
    press(&mut h, Key::ArrowLeft);
    assert!(h.get_by_role_and_label(Role::Button, "C3").is_focused(), "the left arrow back");
    h.event(Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(sent(&h), (1, Some((0x90, 60, 100))), "Space plays the key Tab reached");
    h.event(Event::Key { key: Key::Space, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(sent(&h), (2, Some((0x80, 60, 0))));
    assert!(!h.state().engine.transport.playing, "Space on a key does not start the transport");
}

/// The number of Tab presses from where the focus is now to the MIDI Keyboard window's key C3.
fn tabs_to_c3(h: &mut Harness<'_, SoundApp>) -> usize {
    let key_focused = |h: &Harness<'_, SoundApp>| {
        h.query_by(|n: &egui_kittest::kittest::AccessKitNode<'_>| n.is_focused() && n.role() == Role::Button && n.label().is_some_and(|l| l == "C3"))
            .is_some()
    };
    let mut tabs = 0;
    while !key_focused(h) {
        assert!(tabs < 200, "Tab did not reach the keyboard in {tabs} presses");
        h.key_press(Key::Tab);
        h.run_steps(3);
        tabs += 1;
    }
    tabs
}

/// Whether a button (a MIDI Keyboard key, say) has the keyboard focus. Otherwise the focus is on
/// the session view or nowhere, and Space is the transport's.
fn button_focused(h: &Harness<'_, SoundApp>) -> bool {
    h.query_by(|n: &egui_kittest::kittest::AccessKitNode<'_>| n.is_focused() && n.role() == Role::Button).is_some()
}

fn space(h: &mut Harness<'_, SoundApp>, pressed: bool) {
    h.event(Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// A focused key takes Space as a click would, whether the transport is stopped or recording:
/// Space plays the key and the pass goes on, with the key focused before the pass started or
/// during it. With no key focused, Space still stops the pass and plays nothing.
#[test]
fn space_on_a_focused_key_plays_it_while_recording() {
    let (mut h, synth, _) = recording_harness();
    arm(&mut h, synth, true);
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    assert!(!button_focused(&h));
    // Focused while stopped, then the pass starts by command: the key keeps the focus.
    tabs_to_c3(&mut h);
    h.state_mut().run("transport.record", serde_json::json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    assert!(h.get_by_role_and_label(Role::Button, "C3").is_focused(), "starting the pass leaves the focus on the key");
    let before = sent(&h).0;
    space(&mut h, true);
    assert_eq!(sent(&h), (before + 1, Some((0x90, 60, 100))), "Space plays the focused key");
    assert!(h.state().engine.transport.recording, "and the pass goes on: {}", h.state().ui.status);
    space(&mut h, false);
    assert_eq!(sent(&h), (before + 2, Some((0x80, 60, 0))));
    assert!(h.state().engine.transport.recording);
    // Escape closes the window, as it closes the topmost floating window: no key has the focus,
    // the pass runs on, and Space is the transport's again and stops the pass.
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_midi_keyboard, "Escape closes the window");
    assert!(!button_focused(&h), "no key has the focus");
    assert!(h.state().engine.transport.recording, "Escape leaves the pass running");
    press(&mut h, Key::Space);
    assert!(!h.state().engine.transport.recording && !h.state().engine.transport.playing, "Space with no key focused stops the pass");
    assert_eq!(sent(&h).0, before + 2, "and plays no key");
    h.run_steps(5);
    // The pass starts with nothing focused, and Tab reaches the key of the window opened again.
    h.state_mut().ui.show_midi_keyboard = true;
    h.run_steps(3);
    assert!(!button_focused(&h));
    h.state_mut().run("transport.record", serde_json::json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().engine.transport.recording, "{}", h.state().ui.status);
    tabs_to_c3(&mut h);
    let before = sent(&h).0;
    space(&mut h, true);
    assert_eq!(sent(&h), (before + 1, Some((0x90, 60, 100))), "Space plays the key Tab reached during the pass");
    assert!(h.state().engine.transport.recording, "and the pass goes on: {}", h.state().ui.status);
    space(&mut h, false);
    assert!(h.state().engine.transport.recording);
}
