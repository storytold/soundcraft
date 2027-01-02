//! Presets of hosted plugins, listed and loaded by command: the VST3 test plugin, and a system Audio Unit on macOS.

#[path = "../../../vst3-host/tests/common/fixture.rs"]
mod fixture;
#[path = "../../../vst3-host/tests/common/preset.rs"]
mod preset;

use craft_audio::AudioBuffer;
use preset::vst3_preset;
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::file_access::{AutomationRoots, confine};
use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId, TrackKind};
use soundcraft_time::Range;
use std::path::Path;
use std::sync::Arc;

/// A track playing a tone of `hz` through `plugin`.
fn engine_with(plugin: &str, hz: f32) -> Engine {
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tone = (0..9600).map(|i| (i as f32 * hz * std::f32::consts::TAU / 48_000.0).cos() * 0.25).collect();
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(77), 0, 0, 9600));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": plugin})).unwrap();
    e
}

fn peak(e: &Engine) -> f32 {
    soundcraft_mix::render_range(e.session(), Range::new(0, 9600), 512)[0][4800..].iter().fold(0.0, |m, x| x.abs().max(m))
}

fn run(e: &mut Engine, id: &str, mut params: Value) -> Result<Value, String> {
    params["track"] = json!(e.session().tracks[0].id.0);
    params["slot"] = json!(0);
    e.execute(id, &params).map_err(|e| e.to_string())
}

/// The class id of the VST3 test plugin called `name`, built and installed for this test process.
pub fn class_of(name: &str) -> String {
    fixture::fixture_dir();
    soundcraft_vst3_host::scan().into_iter().find(|d| d.name == name).unwrap().class_id
}

#[test]
fn a_vst3_preset_is_found_and_changes_the_sound_until_undone() {
    let class = class_of("Fixture Gain");
    let mut e = engine_with(&format!("vst3:{class}"), 200.0);
    let dir = tempfile::tempdir().unwrap();
    let bank = dir.path().join("Maker/Any Name");
    std::fs::create_dir_all(&bank).unwrap();
    std::fs::write(bank.join("Quiet.vstpreset"), vst3_preset(&class, 0.125)).unwrap();
    std::fs::write(bank.join("Other.vstpreset"), vst3_preset(&"AB".repeat(16), 0.125)).unwrap();
    std::fs::write(bank.join("Broken.vstpreset"), b"VST3").unwrap();
    // The test plugin refuses a gain above 1.
    std::fs::write(dir.path().join("Refused.vstpreset"), vst3_preset(&class, 2.0)).unwrap();

    let found = run(&mut e, "mix.plugin_presets", json!({"folder": bank})).unwrap();
    assert_eq!((found["total"].clone(), found["presets"][0]["name"].clone()), (json!(1), json!("Quiet")), "only this plugin's: {found}");
    let none = run(&mut e, "mix.plugin_presets", json!({"folder": bank, "filter": "loud"})).unwrap();
    assert_eq!(none["total"], 0);

    let before = peak(&e);
    let loaded = run(&mut e, "mix.load_plugin_preset", json!({"path": found["presets"][0]["path"]})).unwrap();
    assert_eq!(loaded["preset"], "Quiet");
    let stored = |e: &Engine| e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.clone();
    assert!(stored(&e).is_empty(), "the values stay in the plugin's state: {:?}", stored(&e));
    assert!(peak(&e) < before * 0.75, "before {before}, with the preset {}", peak(&e));
    for bad in ["Other.vstpreset", "Broken.vstpreset", "Missing.vstpreset", "../../Refused.vstpreset"] {
        let revision = e.revision;
        assert!(run(&mut e, "mix.load_plugin_preset", json!({"path": bank.join(bad)})).is_err(), "{bad}");
        assert_eq!(e.revision, revision, "{bad} changes nothing");
    }
    e.execute("edit.undo", &json!({})).unwrap();
    assert!((peak(&e) - before).abs() < 1e-6);

    // A value the session stores has to become the preset's.
    run(&mut e, "mix.insert_params", json!({"params": {"7": 1.0}})).unwrap();
    run(&mut e, "mix.load_plugin_preset", json!({"path": found["presets"][0]["path"]})).unwrap();
    assert_eq!(stored(&e)["7"], 0.25, "the values shown are the preset's");
    let track = e.session().tracks[0].id;
    assert_eq!(soundcraft_mix::settled_values(e.session(), track, 0), [("7".to_string(), 0.25)], "and aren't sent on top of it");
    assert!(peak(&e) < before * 0.75, "before {before}, with the preset over a stored value {}", peak(&e));
}

#[test]
fn presets_outside_the_read_roots_are_neither_listed_nor_loaded() {
    let class = class_of("Fixture Gain");
    let mut e = engine_with(&format!("vst3:{class}"), 200.0);
    let (inside, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let file = outside.path().join("Quiet.vstpreset");
    std::fs::write(&file, vst3_preset(&class, 0.125)).unwrap();
    let roots = AutomationRoots::new(&[inside.path()], &[] as &[&Path]).unwrap();
    confine(roots.as_ref(), || {
        assert!(run(&mut e, "mix.load_plugin_preset", json!({"path": file})).is_err());
        assert!(run(&mut e, "mix.plugin_presets", json!({"folder": outside.path()})).is_err());
        let standard = run(&mut e, "mix.plugin_presets", json!({})).unwrap();
        assert_eq!(standard["folders"], json!([]));
        assert!(!standard["skipped"].as_array().unwrap().is_empty(), "says what it left out: {standard}");
    });
}

#[test]
fn a_plugin_without_preset_files_says_so() {
    let mut e = engine_with("gain", 200.0);
    assert!(run(&mut e, "mix.plugin_presets", json!({})).unwrap_err().contains("built in"));
    let load = json!({"track": e.session().tracks[0].id.0, "slot": 0, "path": "a.vstpreset"});
    assert!(e.plugin_slots_moved("mix.load_plugin_preset", &load).is_empty(), "a refused load names no slot");
    let mut e = engine_with(&format!("vst3:{}", class_of("Fixture Gain")), 200.0);
    assert!(run(&mut e, "mix.plugin_presets", json!({"factory": true})).unwrap_err().contains("only for Audio Units"));
}

#[cfg(target_os = "macos")]
#[test]
fn an_audio_unit_preset_changes_the_sound() {
    let preset = |subtype: &[u8; 4]| {
        let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
        let data: Vec<u8> = [0u32, 0, 1, 0, 300f32.to_bits()].iter().flat_map(|v| v.to_be_bytes()).collect();
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>version</key><integer>0</integer><key>type</key><integer>{}</integer><key>subtype</key><integer>{}</integer><key>manufacturer</key><integer>{}</integer><key>name</key><string>Dark</string><key>data</key><data>{}</data></dict></plist>"#,
            code(b"aufx"),
            code(subtype),
            code(b"appl"),
            soundcraft_model::b64::encode(&data)
        )
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Dark.aupreset"), preset(b"lpas")).unwrap();
    std::fs::write(dir.path().join("Bright.aupreset"), preset(b"hpas")).unwrap();
    let mut e = engine_with("au:aufx:lpas:appl", 5000.0);
    let found = run(&mut e, "mix.plugin_presets", json!({"folder": dir.path()})).unwrap();
    assert_eq!((found["total"].clone(), found["presets"][0]["name"].clone()), (json!(1), json!("Dark")), "{found}");
    let before = peak(&e);
    run(&mut e, "mix.load_plugin_preset", json!({"path": dir.path().join("Dark.aupreset")})).unwrap();
    assert!(peak(&e) < before * 0.1, "before {before}, with the preset {}", peak(&e));
    assert!(run(&mut e, "mix.load_plugin_preset", json!({"path": dir.path().join("Bright.aupreset")})).is_err());
}

/// The system's reverb: its own presets differ in how long it rings, and the one loaded is what the session keeps.
#[cfg(target_os = "macos")]
#[test]
fn an_audio_units_own_presets_are_listed_and_loaded() {
    let mut e = engine_with("au:aufx:rvb2:appl", 200.0);
    let all = run(&mut e, "mix.plugin_presets", json!({"factory": true})).unwrap();
    let number =
        |part: &str| all["presets"].as_array().unwrap().iter().find(|p| p["name"].as_str().unwrap().contains(part)).unwrap()["factory"].clone();
    let filtered = run(&mut e, "mix.plugin_presets", json!({"factory": true, "filter": "cathedral"})).unwrap();
    assert_eq!(filtered["presets"][0]["factory"], number("Cathedral"), "{filtered}");
    // A value set by hand before must not be sent over the preset.
    let decay = soundcraft_au_host::plugin_info("au:aufx:rvb2:appl").unwrap().params.iter().find(|p| p.name.contains("Decay")).unwrap().id;
    run(&mut e, "mix.insert_param", json!({"param": decay, "value": 0.01})).unwrap();
    let mut heard = |name: &str| {
        let loaded = run(&mut e, "mix.load_plugin_preset", json!({"factory": number(name)})).unwrap();
        assert!(loaded["preset"].as_str().unwrap().contains(name), "{loaded}");
        let ins = e.session().tracks[0].mixer.inserts[0].clone().unwrap();
        let reopened = soundcraft_mix::create_instance(&ins.plugin, ins.state_bytes().as_deref(), 48_000.0, 512, 2).unwrap().plugin;
        assert_eq!(reopened.param(decay), ins.params.get(decay).copied().or(reopened.param(decay)), "the stored values are the preset's");
        reopened.param(decay).unwrap()
    };
    let (small, large) = (heard("Small Room"), heard("Cathedral"));
    assert!(large > 2.0 * small && small > 0.01, "{small} s in the small room, {large} s in the cathedral");
    for wrong in [json!({"factory": 9_999}), json!({"factory": "Cathedral"}), json!({"factory": number("Cathedral"), "path": "a.aupreset"})] {
        assert!(run(&mut e, "mix.load_plugin_preset", wrong.clone()).is_err(), "{wrong}");
    }
    let moved = |mut p: Value| {
        p["track"] = json!(e.session().tracks[0].id.0);
        p["slot"] = json!(0);
        e.plugin_slots_moved("mix.load_plugin_preset", &p).len()
    };
    assert_eq!(moved(json!({"factory": 1})), 1);
    assert_eq!([moved(json!({"factory": "1"})), moved(json!({"path": 42}))], [0, 0], "a refused load names no slot");
}

#[test]
fn an_insert_linked_to_it_takes_the_preset_too() {
    let class = class_of("Fixture Gain");
    let plugin = format!("vst3:{class}");
    let mut e = engine_with(&plugin, 200.0);
    let s = e.session_mut();
    let ids: Vec<u64> =
        std::iter::once(s.tracks[0].id).chain((0..2).map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None))).map(|t| t.0).collect();
    e.execute("mix.insert", &json!({"track": ids[1], "slot": 0, "plugin": plugin})).unwrap();
    e.execute("mix.insert", &json!({"track": ids[2], "slot": 0, "plugin": "gain"})).unwrap();
    e.execute("track.group", &json!({"tracks": ids, "attributes": ["insert_a_controls"]})).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Quiet.vstpreset");
    std::fs::write(&file, vst3_preset(&class, 0.125)).unwrap();
    let params = json!({"path": file, "track": ids[0], "slot": 0});
    let replaced = e.plugin_slots_moved("mix.load_plugin_preset", &params);
    assert_eq!(replaced.len(), 2, "the app stores both live states first: {replaced:?}");
    let loaded = run(&mut e, "mix.load_plugin_preset", params).unwrap();
    assert_eq!((&loaded["linked"], &loaded["skipped"]), (&json!([ids[1]]), &json!(1)));
    let insert = |i: usize| e.session().tracks[i].mixer.inserts[0].clone().unwrap();
    assert_eq!((insert(0).state, insert(0).params), (insert(1).state, insert(1).params));
}

/// What the CLAP test plugin saves of itself: its gain, and a mode.
fn clap_state(gain: f64) -> String {
    let bytes: Vec<u8> = [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect();
    soundcraft_model::b64::encode(&bytes)
}

#[test]
fn settings_kept_elsewhere_replace_all_of_a_hosted_plugins_in_one_undo_step() {
    const SET: &str = "mix.set_plugin_settings";
    let gain = "clap:org.soundcraft.test.gain";
    crate::clap_e2e::install_fixture();
    let mut e = engine_with(gain, 200.0);
    let start = peak(&e);
    run(&mut e, "mix.insert_params", json!({"params": {"7": 2.0}})).unwrap();
    let loud = peak(&e);
    run(&mut e, SET, json!({"plugin": gain, "state": clap_state(0.25), "params": {}, "preset": "Quiet"})).unwrap();
    assert!(peak(&e) < start * 0.75, "the old value isn't sent over the state: {} of {start}", peak(&e));
    assert_eq!(e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, "Quiet");
    e.execute("edit.undo", &json!({})).unwrap();
    assert!((peak(&e) - loud).abs() < 1e-6);
    run(&mut e, SET, json!({"plugin": gain, "state": null, "params": {}})).unwrap();
    assert!((peak(&e) - start).abs() < 1e-6, "no state is what the plugin starts with");

    let revision = e.revision;
    for bad in [
        json!({"plugin": "clap:another", "state": null, "params": {}}),
        json!({"plugin": gain, "params": {}}),
        json!({"plugin": gain, "state": "not base64!", "params": {}}),
        json!({"plugin": gain, "state": null, "params": {"no such": 1.0}}),
        json!({"plugin": gain, "state": null, "params": {"7": "loud"}}),
    ] {
        assert!(run(&mut e, SET, bad.clone()).is_err(), "{bad}");
        assert!(e.plugin_slots_moved(SET, &bad).is_empty(), "{bad}");
    }
    assert_eq!(e.revision, revision, "a refused one changes nothing");
}

/// A plugin that saves a setting another way than it takes it (the test plugin's mode B halves its gain) plays settings
/// kept elsewhere as it did: a value its state already holds isn't sent on top, and one changed since is.
#[test]
fn a_value_the_kept_state_holds_is_not_sent_on_top_of_it() {
    const SET: &str = "mix.set_plugin_settings";
    let gain = "clap:org.soundcraft.test.gain";
    crate::clap_e2e::install_fixture();
    let mut e = engine_with(gain, 200.0);
    let start = peak(&e);
    run(&mut e, "mix.insert_params", json!({"params": {"7": 0.5, "3": 1.0}})).unwrap();
    let (mut mix, _, mut reader) = live(&e);
    play(&mut mix, &e);
    let state = soundcraft_model::b64::encode(&reader.save_state().unwrap());
    let was = peak(&e);
    assert!(was < start * 0.75, "{was} of {start}");

    let mut kept = json!({"plugin": gain, "state": state, "params": {"7": 0.5, "3": 1.0}, "held": ["7", "3"]});
    run(&mut e, "mix.insert_params", json!({"params": {"7": 2.0, "3": 0.0}})).unwrap();
    run(&mut e, SET, kept.clone()).unwrap();
    assert!((peak(&e) - was).abs() < 1e-3, "{} as kept, {was} before", peak(&e));
    assert_eq!(e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params["7"], 0.5, "the window still shows it");
    run(&mut e, "mix.insert_params", json!({"params": {"7": 0.75}})).unwrap();
    assert!(peak(&e) > was * 1.1, "a knob turned since is heard");

    let revision = e.revision;
    kept["held"] = json!([7]);
    assert!(run(&mut e, SET, kept).is_err());
    assert_eq!(e.revision, revision);
}

#[cfg(unix)]
#[test]
fn a_linked_folder_is_named_among_the_skipped() {
    let mut e = engine_with(&format!("vst3:{}", class_of("Fixture Gain")), 200.0);
    let (dir, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let link = dir.path().join("Bank");
    std::os::unix::fs::symlink(elsewhere.path(), &link).unwrap();
    let found = run(&mut e, "mix.plugin_presets", json!({"folder": dir.path()})).unwrap();
    assert_eq!(found["skipped"][0]["path"], json!(link), "{found}");
}

/// An engine that plays the live instance of the one hosted plugin in `e`, as the app does, its editor and its state.
fn live(e: &Engine) -> (soundcraft_mix::MixEngine, Box<dyn soundcraft_dsp::PluginEditor>, Box<dyn soundcraft_dsp::PluginStateReader>) {
    let spec = soundcraft_mix::instance_specs(e.session()).remove(0);
    let mut plugin = soundcraft_mix::create_spec_instance(&spec, e.session(), 48_000.0, 512).unwrap().plugin;
    let (editor, state) = (plugin.editor().unwrap(), plugin.state_reader().unwrap());
    let mut mix = soundcraft_mix::MixEngine::new(48_000.0, 512);
    mix.set_external_instances(true);
    mix.adopt(vec![soundcraft_mix::PreparedInstance { track: spec.track, slot: spec.slot, id: spec.id, ch: spec.ch, plugin, values: None }]);
    (mix, editor, state)
}

/// Play from the top: the peak heard.
fn play(mix: &mut soundcraft_mix::MixEngine, e: &Engine) -> f32 {
    mix.reset();
    let mut out = vec![vec![0.0f32; 512]; soundcraft_mix::main_channels(e.session())];
    (0..8).fold(0.0, |peak, b| {
        mix.render(e.session(), b * 512, 512, &mut out);
        if b < 4 { peak } else { out[0].iter().fold(peak, |m: f32, x| m.max(x.abs())) }
    })
}

/// Undo of a knob turned in a VST3 insert's own window while stopped is heard at the next Play.
#[test]
fn undo_of_an_edit_in_a_stopped_vst3_inserts_own_window_is_heard() {
    let mut e = engine_with(&format!("vst3:{}", class_of("Fixture Gain")), 200.0);
    run(&mut e, "mix.insert_param", json!({"param": "7", "value": 1.0})).unwrap();
    let (mut mix, mut editor, _) = live(&e);
    let before = play(&mut mix, &e);
    // The fixture's controller reports an edit of its gain to 1.8 when it is set up.
    assert_eq!(editor.idle(), [("7".to_string(), 1.8)]);
    run(&mut e, "mix.insert_param", json!({"param": "7", "value": 1.8})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    let after = play(&mut mix, &e);
    assert!((after - before).abs() < 1e-3, "{before} before the edit, {after} after Undo");
}

/// A stopped instrument gets no block. A knob turned in its own window still has to be in the state that is saved.
#[test]
fn an_edit_in_a_stopped_vst3_instruments_own_window_is_in_its_state() {
    let mut e = Engine::default();
    let plugin = format!("vst3:{}", class_of("Fixture Gain"));
    let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    e.session_mut().track_mut(t).unwrap().instrument = Some(soundcraft_model::Insert::new(&plugin));
    let (mut mix, mut editor, mut state) = live(&e);
    play(&mut mix, &e);
    mix.monitor_only = true;
    assert_eq!(editor.idle(), [("7".to_string(), 1.8)]);
    // The session doesn't store it, so the app passes it on.
    editor.pass_on("7", 1.8);
    mix.render(e.session(), 0, 512, &mut vec![vec![0.0; 512]; 2]);
    let mut reopened = soundcraft_mix::create_instance(&plugin, state.save_state().as_deref(), 48_000.0, 512, 2).unwrap().plugin;
    let mut io = vec![vec![0.25f32; 512]; 2];
    reopened.process(&mut io, 512);
    assert_eq!(io[0][400], 0.25 * 1.8);
}

/// A `.nam` file whose network only passes the signal on, at `gain`.
fn amp_file(gain: f32) -> String {
    let config = r#"{"receptive_field":1,"bias":false}"#;
    format!(r#"{{"version":"0.5.4","architecture":"Linear","config":{config},"weights":[{gain}],"sample_rate":48000}}"#)
}

/// The Captured Amp plays a file at the levels it has, and the session holds the file.
#[test]
fn a_captured_amp_plays_its_file_until_undone_and_after_a_save() {
    let mut e = engine_with("captured_amp", 200.0);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Loud.nam");
    std::fs::write(&file, amp_file(2.0)).unwrap();
    std::fs::write(dir.path().join("Broken.nam"), "{}").unwrap();
    let before = peak(&e);
    run(&mut e, "mix.insert_params", json!({"params": {"output": -12.0}})).unwrap();
    assert_eq!(peak(&e), before, "without a file the track passes unchanged");

    let loaded = run(&mut e, "mix.load_plugin_preset", json!({"path": file})).unwrap();
    assert_eq!(loaded["preset"], "Loud");
    let played = peak(&e);
    assert!(played < 0.7 * before && played > 0.3 * before, "{before} before, {played} through the amp, turned down");

    let why = run(&mut e, "mix.load_plugin_preset", json!({"path": dir.path().join("Broken.nam")})).unwrap_err();
    assert!(why.contains("can't be played"), "{why}");
    assert_eq!(peak(&e), played, "the amp plays on");

    run(&mut e, "mix.insert_params", json!({"params": {"bass": 5.0}, "preset": "<factory default>"})).unwrap();
    assert_eq!(e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, "Loud", "still what plays");

    let saved = dir.path().join("song.scraft");
    e.execute("session.save_as", &json!({"path": saved})).unwrap();
    std::fs::remove_file(&file).unwrap();
    let mut again = Engine::default();
    again.execute("session.open", &json!({"path": saved})).unwrap();
    // The amp alone: the tone was never a file.
    let insert = |e: &Engine| e.session().tracks[0].mixer.inserts[0].clone();
    assert!(insert(&again).is_some_and(|i| i.state.is_some()) && insert(&again) == insert(&e));

    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(peak(&e), before);
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(peak(&e), played);
}

/// An amp without its file would pass the clip unchanged and call it processed.
#[test]
fn audiosuite_refuses_a_plugin_that_plays_a_file() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let before = e.session().clone();
    let clip = before.tracks.iter().find_map(|t| t.clips().first()).unwrap().id.0;
    let why = e.execute("audiosuite.process", &json!({"process": "captured_amp", "clips": [clip]})).unwrap_err().to_string();
    assert!(why.contains("insert"), "{why}");
    assert!(e.session().tracks == before.tracks);
}

/// Of two linked amps where one plays a file, a preset of knob values names only the other, whichever of them it is
/// loaded on.
#[test]
fn a_preset_of_knob_values_names_only_the_linked_amp_without_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Loud.nam");
    std::fs::write(&file, amp_file(2.0)).unwrap();
    for on in 0..2 {
        let mut e = engine_with("captured_amp", 200.0);
        let s = e.session_mut();
        let ids = [s.tracks[0].id.0, s.add_track(TrackKind::Audio, ChannelFormat::Mono, None).0];
        e.execute("mix.insert", &json!({"track": ids[1], "slot": 0, "plugin": "captured_amp"})).unwrap();
        run(&mut e, "mix.load_plugin_preset", json!({"track": ids[0], "slot": 0, "path": file})).unwrap();
        e.execute("track.group", &json!({"tracks": ids, "attributes": ["insert_a_controls"]})).unwrap();
        // Not through `run`, which always names the first track.
        e.execute("mix.insert_params", &json!({"track": ids[on], "slot": 0, "params": {"bass": 7.0}, "preset": "Warm"})).unwrap();
        let named = ids.map(|id| {
            let insert = e.session().tracks.iter().find(|t| t.id.0 == id).unwrap().mixer.inserts[0].clone().unwrap();
            (insert.preset, insert.params["bass"])
        });
        assert_eq!(named, [("Loud".to_string(), 7.0), ("Warm".to_string(), 7.0)], "loaded on track {on}");
    }
}
