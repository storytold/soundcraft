//! `ui.audio_device`: the audio device choice is kept only once the devices reopen with it.
use egui::{accesskit::Role, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn the_audio_device_choice_is_kept_only_when_it_is_applied() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let before = app.ui.audio.clone();

    let r = app.run("ui.audio_device", json!({})).unwrap();
    assert_eq!(r["config"], json!(before), "no change: just the choice and the device");

    assert!(app.run("ui.audio_device", json!({"sample_rate": 12})).is_err());
    assert_eq!(app.ui.audio, before, "an out-of-range rate changes nothing");

    app.engine.transport.recording = true;
    let err = app.run("ui.audio_device", json!({"buffer_size": 256, "output": "Elsewhere"})).unwrap_err();
    assert!(err.contains("stop recording"), "{err}");
    assert_eq!(app.ui.audio, before, "refused while recording: the saved choice stays the open device's");
    app.engine.transport.recording = false;

    // Opens the chosen device, or the default, or a silent clock without one.
    let r = app.run("ui.audio_device", json!({"buffer_size": 256})).unwrap();
    assert_eq!(app.ui.audio.buffer_size, Some(256));
    assert_eq!(r["config"]["buffer_size"], 256);
    assert!(r["device"].is_object(), "{r}");
}

#[test]
fn the_reported_latency_is_null_until_an_open_stream_reports_one() {
    // No player and no recorder: nothing is open, so nothing is reported (never a made-up zero).
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let r = app.run("ui.audio_device", json!({})).unwrap();
    assert_eq!(r["latency"], json!({"output": null, "input": null}), "{r}");
    let r = app.run("setup.playback_engine", json!({})).unwrap();
    assert_eq!(r["latency"], json!({"output": null, "input": null}), "{r}");
}

#[test]
fn the_record_offset_is_set_by_command_within_its_range_without_reopening_the_device() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let before = app.ui.audio.clone();
    let r = app.run("ui.audio_device", json!({"record_offset": -42})).unwrap();
    assert_eq!((r["record_offset"].as_i64(), app.ui.record_offset), (Some(-42), -42));
    assert_eq!(app.ui.audio, before, "the device choice is untouched");
    for bad in [json!(96_001), json!(1.5), json!("12")] {
        assert!(app.run("ui.audio_device", json!({"record_offset": bad})).is_err(), "{bad}");
    }
    assert_eq!(app.ui.record_offset, -42, "a refused value changes nothing");
    let r = app.run("setup.playback_engine", json!({"record_offset": 128})).unwrap();
    assert_eq!((r["record_offset"].as_i64(), app.ui.record_offset), (Some(128), 128));
}

#[test]
fn the_input_offsets_are_set_by_command_and_replaced_whole() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let before = app.ui.audio.clone();
    let adat = json!([{"first": 15, "last": 22, "samples": 42}]);
    let r = app.run("ui.audio_device", json!({"input_offsets": adat})).unwrap();
    assert_eq!(r["input_offsets"], adat, "{r}");
    assert_eq!(serde_json::to_value(&app.ui.input_offsets).unwrap(), adat);
    assert_eq!(app.ui.audio, before, "the device choice is untouched");
    for bad in [json!([{"first": 15, "last": 22, "samples": 96_001}]), json!([{"first": 1, "last": 8}, {"first": 8, "samples": 1}]), json!(42)] {
        assert!(app.run("ui.audio_device", json!({"input_offsets": bad})).is_err(), "{bad}");
    }
    // A refused value changes nothing, not even the record offset sent with it.
    assert!(app.run("ui.audio_device", json!({"record_offset": 5, "input_offsets": [{"first": 0, "samples": 1}]})).is_err());
    assert_eq!((serde_json::to_value(&app.ui.input_offsets).unwrap(), app.ui.record_offset), (adat, 0));
    // The Setup commands pass them on and report them; one range by `first` alone.
    let r = app.run("setup.hardware", json!({"input_offsets": [{"first": 3, "samples": -7}]})).unwrap();
    assert_eq!(r["input_offsets"], json!([{"first": 3, "last": 3, "samples": -7}]), "{r}");
    let r = app.run("setup.playback_engine", json!({"input_offsets": []})).unwrap();
    assert_eq!(r["input_offsets"], json!([]), "{r}");
    assert!(app.ui.input_offsets.is_empty());
}

fn new_app() -> SoundApp {
    SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default())
}

#[test]
fn the_reply_says_when_the_device_does_not_run_at_the_chosen_buffer() {
    // Nothing open: there is no device buffer to explain, so the note is null, never a guess (#1757).
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for command in ["ui.audio_device", "setup.playback_engine"] {
        let r = app.run(command, json!({})).unwrap();
        assert!(r.get("buffer_note").is_some_and(serde_json::Value::is_null), "{command}: {r}");
    }
}

#[test]
fn playback_engine_refuses_an_invalid_or_untimely_device_choice_without_side_effects() {
    let mut app = new_app();
    let before = app.ui.audio.clone();
    let bit_depth = app.engine.session().bit_depth;
    assert!(!app.ui.show_playback_engine);

    let r = app.run("setup.hardware", json!({})).unwrap();
    assert_eq!(r["applied"], false, "without a player there is no open device");
    assert_eq!(r["bit_depth"], json!(bit_depth));

    assert!(app.engine.session().edit.delay_compensation, "delay compensation starts on");
    let err = app.run("setup.playback_engine", json!({"buffer_size": 8, "delay_compensation": false})).unwrap_err();
    assert!(err.contains("16..=8192"), "{err}");
    assert_eq!(app.ui.audio, before, "an invalid buffer changes nothing");
    assert!(app.engine.session().edit.delay_compensation, "an invalid buffer does not apply delay compensation");

    app.engine.transport.recording = true;
    let err = app.run("setup.playback_engine", json!({"buffer_size": 256, "delay_compensation": false})).unwrap_err();
    assert!(err.contains("stop recording"), "{err}");
    assert_eq!(app.ui.audio, before);
    assert!(app.engine.session().edit.delay_compensation, "a refused device change does not apply delay compensation");
    app.engine.transport.recording = false;

    let err = app.run("setup.playback_engine", json!({"device": 42, "delay_compensation": false})).unwrap_err();
    assert!(err.contains("`device` must be a string or null"), "{err}");
    assert_eq!(app.ui.audio, before, "an invalid device changes nothing");
    assert!(app.engine.session().edit.delay_compensation, "an invalid device does not apply delay compensation");
}

#[test]
fn playback_engine_applies_the_device_choice_and_reports_the_open_device() {
    let mut app = new_app();
    let bit_depth = app.engine.session().bit_depth;
    let r = app.run("setup.playback_engine", json!({"buffer_size": 256, "delay_compensation": false})).unwrap();
    assert_eq!(app.ui.audio.buffer_size, Some(256));
    assert!(!app.engine.session().edit.delay_compensation);
    assert!(!app.ui.show_playback_engine, "a programmatic call does not open the window");
    assert_eq!(r["delay_compensation"], false);
    let player = app.player().unwrap();
    assert_eq!(r["applied"], !player.silent);
    assert_eq!(r["device"], json!(player.device_name));
    // The buffer in use: the chosen size when the device took it, else (the device runs at its
    // default, e.g. shared-mode WASAPI at its period) the size the stream runs at; null with no device.
    assert_eq!(r["buffer_size"], json!(player.device_buffer.or(player.device_buffer_running)), "{r}");
    assert_eq!(r["buffer_default"], json!(!player.silent && player.device_buffer.is_none()), "{r}");
    assert_eq!(r["sample_rate"], player.device_rate);
    assert_eq!(r["bit_depth"], json!(bit_depth));
}

#[test]
fn playback_engine_applies_the_same_device_choice_as_the_audio_command() {
    let mut app = new_app();
    app.run("setup.playback_engine", json!({"delay_compensation": false})).unwrap();

    // 300 is in range and is not rounded onto the window's power-of-two list.
    let mut via_window_command = new_app();
    via_window_command.run("ui.audio_device", json!({"buffer_size": 300, "output": "Elsewhere"})).unwrap();
    app.run("setup.hardware", json!({"buffer_size": 300, "device": "Elsewhere"})).unwrap();
    assert_eq!(app.ui.audio.buffer_size, Some(300));
    assert_eq!(app.ui.audio.buffer_size, via_window_command.ui.audio.buffer_size);
    assert_eq!(app.ui.audio.output, via_window_command.ui.audio.output);
    assert!(!app.ui.show_playback_engine);

    app.run("setup.playback_engine", json!({"buffer_size": null, "device": null})).unwrap();
    assert_eq!(app.ui.audio.buffer_size, None);
    assert_eq!(app.ui.audio.output, None);
    assert!(!app.engine.session().edit.delay_compensation, "clearing the device leaves delay compensation");

    let cfg = app.ui.audio.clone();
    soundcraft_ui_egui::menus::invoke_menu(&mut app, "setup.playback_engine", "Setup > Playback Engine...");
    assert!(app.ui.show_playback_engine, "the menu still opens the Playback Engine window");
    assert_eq!(app.ui.audio, cfg, "opening the window does not change the device");
}

/// The Playback Engine window, rendered, with the app's audio choice set to `buffer` samples.
fn playback_engine_harness(buffer: u32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.audio.buffer_size = Some(buffer);
    playback_engine_harness_for(app)
}

fn playback_engine_harness_for(mut app: SoundApp) -> Harness<'static, SoundApp> {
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

/// Whether the Buffer size selector shows `text`.
fn shows(h: &Harness<'_, SoundApp>, text: &str) -> bool {
    h.query_all_by_label("Buffer size").any(|n| n.value().is_some_and(|v| v == text))
}

/// A command (or another window) changes the audio choice while the Playback Engine is closed or
/// open: the window then shows the current choice, and Apply has nothing to apply, so it never
/// puts an earlier choice back.
#[test]
fn the_playback_engine_shows_the_current_choice_after_a_command_changes_it() {
    let mut h = playback_engine_harness(256);
    assert!(shows(&h, "256 samples"), "the window opens on the current choice");

    // Closed from the menu (not its close button), then the choice changes by command.
    h.state_mut().ui.show_playback_engine = false;
    h.run_steps(2);
    h.state_mut().ui.audio.buffer_size = Some(512);
    h.state_mut().ui.show_playback_engine = true;
    h.run_steps(3);
    assert!(shows(&h, "512 samples"), "reopened on the choice the command made");
    assert!(!shows(&h, "256 samples"), "not on the earlier one");

    // Changed while the window is open.
    h.state_mut().ui.audio.buffer_size = Some(1024);
    h.run_steps(3);
    assert!(shows(&h, "1024 samples"), "an open window follows a change made elsewhere");
    assert!(h.query_by_label("Revert").is_none(), "nothing to revert: no edit differs from the current choice");
}

/// Make an unapplied edit in the window: its buffer size set to `buffer`, as if chosen in its
/// Buffer size selector (the window keeps its edits with the choice they started from).
fn edit_buffer(h: &mut Harness<'_, SoundApp>, buffer: u32) {
    let from = h.state().ui.audio.clone();
    let draft = soundcraft_playback::AudioConfig { buffer_size: Some(buffer), ..from.clone() };
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("audio_draft"), (from, draft)));
    h.run_steps(2);
}

fn notice_counts(h: &Harness<'_, SoundApp>, note: &str) -> (usize, usize) {
    let in_window = h
        .query_by_role_and_label(Role::Window, "Playback Engine")
        .map_or(0, |window| window.query_all_by_label(note).filter(|node| node.accesskit_node().role() == Role::Label).count());
    let total = h.query_all_by_label(note).filter(|node| node.accesskit_node().role() == Role::Label).count();
    (in_window, total - in_window)
}

/// Pro Tools' Playback Engine is a modal dialog, so nothing else changes the device while it has
/// unapplied edits (Reference Guide p. 109). This window is not modal: when a command changes the
/// choice under unapplied edits, the window takes the new choice and says the edits were replaced.
#[test]
fn the_playback_engine_says_when_a_command_replaces_its_unapplied_edits() {
    const NOTE: &str = "The audio settings were changed outside this window; your unapplied changes were replaced.";
    let mut h = playback_engine_harness(256);
    edit_buffer(&mut h, 128);
    h.run_steps(2);
    assert!(shows(&h, "128 samples"), "the edit is in the window");
    assert!(h.query_by_label("Revert").is_some(), "an unapplied edit");

    // A command changes the buffer to 1024 while the edit is unapplied.
    h.state_mut().ui.audio.buffer_size = Some(1024);
    h.run_steps(3);
    assert!(shows(&h, "1024 samples"), "the window takes the current choice");
    assert_eq!(notice_counts(&h, NOTE), (1, 1), "the window and the Edit status each expose the note");
    assert!(h.state().ui.status.contains(NOTE), "the status line says it too: {}", h.state().ui.status);

    // The next edit takes the note away.
    edit_buffer(&mut h, 512);
    h.run_steps(2);
    assert_eq!(notice_counts(&h, NOTE), (0, 0), "a new edit clears both copies of the note");
    assert!(!h.state().ui.status.contains(NOTE), "and the status line too: {}", h.state().ui.status);

    // Closing also clears the status line.
    let mut h = playback_engine_harness(256);
    edit_buffer(&mut h, 128);
    h.state_mut().ui.audio.buffer_size = Some(1024);
    h.run_steps(3);
    assert!(h.state().ui.status.contains(NOTE), "the status line says it: {}", h.state().ui.status);
    h.state_mut().ui.show_playback_engine = false;
    h.run_steps(2);
    assert!(!h.state().ui.status.contains(NOTE), "closing clears the status line: {}", h.state().ui.status);
    assert_eq!(notice_counts(&h, NOTE), (0, 0), "closing clears both accessible copies");

    // A change made elsewhere with no unapplied edit replaces nothing, so nothing is said.
    let mut h = playback_engine_harness(256);
    h.state_mut().ui.audio.buffer_size = Some(1024);
    h.run_steps(3);
    assert_eq!(notice_counts(&h, NOTE), (0, 0), "no edit was replaced");
}

/// With the buffer on Device default, the window, `setup.playback_engine` and `audio.health` name
/// the size the device runs at, not just "default" (or null): on Core Audio a device-default
/// stream can run at the last size this process set (#1779).
#[test]
fn a_device_default_buffer_is_reported_at_the_size_the_device_runs_at() {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut app = new_app().with_control(rx);
    app.run("ui.audio_device", json!({"buffer_size": null})).unwrap();
    let player = app.player_mut().unwrap();
    (player.silent, player.device_buffer, player.device_buffer_running) = (false, None, Some(512));

    let r = app.run("setup.playback_engine", json!({})).unwrap();
    assert_eq!((&r["buffer_size"], &r["buffer_default"]), (&json!(512), &json!(true)), "{r}");
    let (req, reply) = soundcraft_ui_egui::ControlRequest::new("audio.health", json!({}));
    tx.send(req).unwrap();
    soundcraft_ui_egui::control::drain(&mut app, &egui::Context::default());
    let health = reply.try_recv().unwrap();
    assert_eq!((&health["result"]["buffer_frames"], &health["result"]["buffer_default"]), (&json!(512), &json!(true)), "{health}");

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
    assert!(h.query_by_label_contains("Device default (512 samples)").is_some(), "the Output row names the running size");

    // A chosen size is reported as chosen, not as the device default.
    let player = h.state_mut().player_mut().unwrap();
    (player.device_buffer, player.device_buffer_running) = (Some(64), Some(64));
    let r = h.state_mut().run("setup.playback_engine", json!({})).unwrap();
    assert_eq!((&r["buffer_size"], &r["buffer_default"]), (&json!(64), &json!(false)), "{r}");
}

/// A lost output keeps the name, rate and buffer it had. The Output row and the commands say that it is not running, for
/// as long as that lasts (#1902).
#[test]
fn a_lost_output_is_not_described_as_open() {
    const LOST: &str = "“UFX” is not running. Use Reconnect audio device.";
    for stalled in [false, true] {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = new_app().with_control(rx);
        app.run("ui.audio_device", json!({"buffer_size": 256})).unwrap();
        let mut h = playback_engine_harness_for(app);
        let lost = |h: &mut Harness<'_, SoundApp>| {
            let device = h.state_mut().run("ui.audio_device", json!({})).unwrap()["device"]["lost"].clone();
            let (req, reply) = soundcraft_ui_egui::ControlRequest::new("audio.health", json!({}));
            tx.send(req).unwrap();
            soundcraft_ui_egui::control::drain(h.state_mut(), &egui::Context::default());
            let setup = h.state_mut().run("setup.playback_engine", json!({})).unwrap();
            [device, reply.try_recv().unwrap()["result"]["lost"].clone(), setup["lost"].clone()]
        };
        assert_eq!(lost(&mut h), [false; 3].map(|lost| json!(lost)));
        assert!(h.query_by_label(LOST).is_none());

        let gone = soundcraft_playback::Player::lost_for_tests(h.state().engine.session_arc(), "UFX", stalled);
        let open = std::mem::replace(h.state_mut().player_mut().unwrap(), gone);
        // The loss itself is reported once; the row stays.
        h.run_steps(5);
        assert!(h.query_by_label(LOST).is_some(), "stalled {stalled}: the Output row says so");
        assert_eq!(lost(&mut h), [true; 3].map(|lost| json!(lost)), "stalled {stalled}");
        let setup = h.state_mut().run("setup.playback_engine", json!({})).unwrap();
        assert_eq!((&setup["applied"], &setup["buffer_note"]), (&json!(false), &json!(null)), "stalled {stalled}: {setup}");

        *h.state_mut().player_mut().unwrap() = open;
        h.run_steps(3);
        assert!(h.query_by_label(LOST).is_none(), "stalled {stalled}: gone after a reconnect");
        assert_eq!(lost(&mut h), [false; 3].map(|lost| json!(lost)));
    }
}

/// Both main windows say that the output is lost, whatever the status line has moved on to, until an output runs again: a
/// Reconnect that finds none to open is not that.
#[test]
fn a_lost_output_is_said_in_both_main_windows_until_one_runs() {
    const LOST: &str = "No sound: the audio output “UFX” is not running.";
    const NONE: &str = "No sound: no audio output is open.";
    let mut app = new_app();
    app.run("ui.audio_device", json!({"buffer_size": 256})).unwrap();
    let mut h = playback_engine_harness_for(app);
    h.state_mut().ui.show_playback_engine = false;
    h.state_mut().player_mut().unwrap().silent = true;
    h.run_steps(3);
    let said = |h: &Harness<'_, SoundApp>, text: &str| h.query_all_by_label(text).count();
    assert_eq!((said(&h, LOST), said(&h, NONE)), (0, 0), "no output was lost, there was none");

    let gone = soundcraft_playback::Player::lost_for_tests(h.state().engine.session_arc(), "UFX", false);
    let mut other = std::mem::replace(h.state_mut().player_mut().unwrap(), gone);
    h.run_steps(5);
    h.state_mut().run("track.new", json!({"kind": "audio"})).unwrap();
    h.state_mut().ui.status = "Something else".into();
    for (window, shown) in [("window.edit", 1), ("window.mix", 1), ("window.mix_separate", 2)] {
        h.state_mut().run(window, json!({"value": true})).unwrap();
        h.run_steps(4);
        assert_eq!(said(&h, LOST), shown, "{window}");
    }
    h.state_mut().run("window.mix_separate", json!({"value": false})).unwrap();
    h.state_mut().run("window.edit", json!({})).unwrap();
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Playback Engine...").click();
    h.run_steps(3);
    assert!(h.state().ui.show_playback_engine);

    other.silent = true;
    *h.state_mut().player_mut().unwrap() = other;
    h.run_steps(3);
    assert_eq!((said(&h, LOST), said(&h, NONE)), (0, 1), "nothing was found to open");
    h.state_mut().player_mut().unwrap().silent = false;
    h.run_steps(3);
    assert_eq!((said(&h, LOST), said(&h, NONE)), (0, 0), "an output runs");
}

/// The status line stops saying that the output is unavailable once one runs again. Anything else it says stays.
#[test]
fn the_status_line_lets_go_of_a_lost_output_once_one_runs() {
    for (line, left) in [("LOST", ""), ("Something else", "Something else"), ("A take. LOST A file.", "A take. A file.")] {
        let mut app = new_app();
        app.run("ui.audio_device", json!({"buffer_size": 256})).unwrap();
        let mut h = playback_engine_harness_for(app);
        let gone = soundcraft_playback::Player::lost_for_tests(h.state().engine.session_arc(), "UFX", false);
        let mut open = std::mem::replace(h.state_mut().player_mut().unwrap(), gone);
        h.run_steps(5);
        assert!(h.state().ui.status.contains("UFX"), "{}", h.state().ui.status);
        let said = line.replace("LOST", &h.state().ui.status);
        h.state_mut().ui.status = said;
        let lost = h.state().ui.status.clone();
        open.silent = true;
        *h.state_mut().player_mut().unwrap() = open;
        h.run_steps(3);
        assert_eq!(h.state().ui.status, lost, "a Reconnect that finds no output is not one");
        h.state_mut().player_mut().unwrap().silent = false;
        h.run_steps(3);
        assert_eq!(h.state().ui.status, left);
    }
}

/// The memory limit for files played from disk applies as soon as it is chosen, also by keyboard.
#[test]
fn the_playback_engine_sets_the_memory_for_files_played_from_disk() {
    let mut h = playback_engine_harness(256);
    let name = "Memory for files played from disk";
    // Not the size chosen below, which may be this computer's own default.
    h.state_mut().run("setup.disk_cache", json!({"limit_mb": 512})).unwrap();
    h.run_steps(1);
    h.get_by_role_and_label(Role::ComboBox, name).focus();
    h.run_steps(1);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    h.get_by_label("4 GB").click();
    h.run_steps(3);
    assert_eq!(soundcraft_mix::stream_cache_limit(), 4 << 30);
    assert_eq!(h.get_by_role_and_label(Role::ComboBox, name).value().as_deref(), Some("4 GB"));
    assert!(h.state().ui.status.contains("could not be saved"), "without a settings folder it says so: {}", h.state().ui.status);
    h.state_mut().run("setup.disk_cache", json!({"limit_mb": null})).unwrap();
}

/// The Playback Engine window with the audio systems it lists replaced by `systems` (one device
/// each), the way a Windows machine lists WASAPI.
fn playback_engine_on(systems: &[(&str, bool)]) -> Harness<'static, SoundApp> {
    use soundcraft_playback::devices::{AudioSystem, DeviceInfo};
    let mut h = playback_engine_harness(256);
    let device = |name: &str| DeviceInfo {
        name: name.into(),
        id: name.into(),
        is_default: true,
        max_channels: 2,
        channel_counts: vec![2],
        sample_rates: vec![48_000],
        rate_ranges: Vec::new(),
        buffer_min: None,
        buffer_max: None,
        server: false,
        name_only: false,
    };
    let list: Vec<AudioSystem> = systems
        .iter()
        .map(|&(name, is_default)| AudioSystem {
            name: name.into(),
            is_default,
            outputs: vec![device("Speakers")],
            inputs: vec![device("Microphone")],
        })
        .collect();
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("audio_systems"), std::sync::Arc::new(list)));
    h.run_steps(3);
    h
}

/// The WASAPI mode choice is offered for WASAPI only, starts on Shared (as before), and shows
/// what a command chose.
#[test]
fn the_playback_engine_offers_the_wasapi_mode_for_wasapi_only() {
    let mode = |h: &Harness<'_, SoundApp>| h.query_all_by_label("WASAPI mode").find_map(|n| n.value()).map(|v| v.to_string());
    let mut h = playback_engine_on(&[("WASAPI", true), ("ASIO", false)]);
    assert_eq!(mode(&h).as_deref(), Some("Shared"), "the default is Shared");
    h.state_mut().ui.audio.wasapi_mode = soundcraft_playback::devices::WasapiMode::Exclusive;
    h.run_steps(3);
    assert_eq!(mode(&h).as_deref(), Some("Exclusive"));
    h.state_mut().ui.audio.system = Some("ASIO".into());
    h.run_steps(3);
    assert_eq!(mode(&h), None, "ASIO has no WASAPI mode");
    let h = playback_engine_on(&[("CoreAudio", true)]);
    assert_eq!(mode(&h), None, "nor has Core Audio");
}

/// `ui.audio_device` sets and reports the mode; a value it doesn't know changes nothing, and
/// null goes back to Shared.
#[test]
fn the_audio_command_sets_the_wasapi_mode() {
    use soundcraft_playback::devices::WasapiMode;
    let mut app = new_app();
    let r = app.run("ui.audio_device", json!({})).unwrap();
    assert_eq!(r["config"]["wasapi_mode"], "shared");
    let err = app.run("ui.audio_device", json!({"wasapi_mode": "raw"})).unwrap_err();
    assert!(err.contains("wasapi_mode"), "{err}");
    assert_eq!(app.ui.audio.wasapi_mode, WasapiMode::Shared);
    let r = app.run("ui.audio_device", json!({"wasapi_mode": "exclusive"})).unwrap();
    assert_eq!((app.ui.audio.wasapi_mode, &r["config"]["wasapi_mode"]), (WasapiMode::Exclusive, &json!("exclusive")));
    app.run("ui.audio_device", json!({"wasapi_mode": null})).unwrap();
    assert_eq!(app.ui.audio.wasapi_mode, WasapiMode::Shared);
}

/// Four devices of one audio system, as Windows lists one interface with eight outputs: stereo ones, of which the
/// first can also open with `main` outputs.
fn four_pairs(system: &str, main: u16) -> std::sync::Arc<Vec<soundcraft_playback::devices::AudioSystem>> {
    let pair = |name: &str| soundcraft_playback::devices::DeviceInfo {
        name: name.into(),
        id: name.into(),
        is_default: name == "Line 1-2",
        max_channels: if name == "Line 1-2" { main } else { 2 },
        channel_counts: if name == "Line 1-2" { vec![2, main] } else { vec![2] },
        sample_rates: vec![48_000],
        rate_ranges: vec![(48_000, 48_000)],
        buffer_min: None,
        buffer_max: None,
        server: false,
        name_only: false,
    };
    let outputs = ["Line 1-2", "Line 3-4", "Line 5-6", "Line 7-8"].map(pair).to_vec();
    std::sync::Arc::new(vec![soundcraft_playback::devices::AudioSystem { name: system.into(), is_default: true, outputs, inputs: vec![] }])
}

/// The outputs each further device plays in the window's unapplied edits, from 0.
fn drafted(h: &Harness<'_, SoundApp>) -> Vec<(String, u16)> {
    type Draft = (soundcraft_playback::AudioConfig, soundcraft_playback::AudioConfig);
    let draft: Option<Draft> = h.ctx.data(|d| d.get_temp(egui::Id::unique("audio_draft")));
    draft.unwrap().1.extra_outputs.into_iter().map(|o| (o.device, o.first)).collect()
}

fn add_output(h: &mut Harness<'_, SoundApp>, device: &str) {
    h.get_by_role_and_label(Role::ComboBox, "More outputs").click();
    h.run_steps(2);
    h.get_by_label(device).click();
    h.run_steps(2);
}

#[test]
fn a_further_output_device_keeps_its_outputs_when_another_is_removed() {
    let mut h = playback_engine_harness(256);
    // Not this computer's own systems: on Windows they include WASAPI.
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("audio_systems"), four_pairs("ASIO", 2)));
    h.run_steps(2);
    assert!(h.query_by_label("More outputs").is_none(), "one device is a whole interface on this system");
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::unique("audio_systems"), four_pairs("WASAPI", 8)));
    h.run_steps(2);
    add_output(&mut h, "Line 3-4 (2 ch)");
    add_output(&mut h, "Line 5-6 (2 ch)");
    let named = |list: &[(&str, u16)]| list.iter().map(|(d, first)| (d.to_string(), *first)).collect::<Vec<_>>();
    assert_eq!(drafted(&h), named(&[("Line 3-4", 2), ("Line 5-6", 4)]));

    h.get_by_label("Remove Outputs 3–4: Line 3-4").click();
    h.run_steps(2);
    assert_eq!(drafted(&h), named(&[("Line 5-6", 4)]), "the other does not move to 3-4");

    h.get_by_role_and_label(Role::ComboBox, "More outputs").click();
    h.run_steps(2);
    assert!(h.query_by_label("Line 1-2 (8 ch)").is_none(), "the main device is not offered again");
    assert!(h.query_by_label("Line 5-6 (2 ch)").is_none(), "nor one that is in use");
}

#[test]
fn further_outputs_are_chosen_by_command() {
    let mut app = new_app();
    let line = json!([{"device": "Line 3-4", "first": 2, "channels": 2}]);
    let r = app.run("ui.audio_device", json!({"extra_outputs": line})).unwrap();
    assert_eq!(r["config"]["extra_outputs"], line);
    let kept = app.ui.audio.clone();
    for bad in [
        json!([{"device": "", "first": 2, "channels": 2}]),
        json!([{"device": "X", "first": 2, "channels": 0}]),
        json!([{"device": "X", "first": 1023, "channels": 2}]),
        json!("X"),
    ] {
        assert!(app.run("ui.audio_device", json!({"extra_outputs": bad})).is_err(), "{bad}");
        assert_eq!(app.ui.audio, kept);
    }
    app.run("ui.audio_device", json!({"extra_outputs": null})).unwrap();
    assert!(app.ui.audio.extra_outputs.is_empty());
}
