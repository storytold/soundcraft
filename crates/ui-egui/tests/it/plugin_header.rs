//! What the header of a plugin window does with the plugin's settings: compare two sets, carry them to another insert,
//! and step through the presets.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// Two saturators and a compressor on one track, the first one's window open.
fn harness() -> Harness<'static, SoundApp> {
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    for (slot, plugin) in ["saturator", "saturator", "compressor"].into_iter().enumerate() {
        engine.execute("mix.insert", &json!({"track": "Vox", "slot": slot, "plugin": plugin})).unwrap();
    }
    let app = SoundApp::new(engine, None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    run(&mut h, "window.plugin", 0, json!({}));
    h
}

fn run(h: &mut Harness<SoundApp>, id: &str, slot: usize, more: Value) -> Value {
    let reply = try_run(h, id, slot, more).unwrap_or_else(|e| panic!("{id}: {e}"));
    h.run_steps(4);
    reply
}

fn try_run(h: &mut Harness<SoundApp>, id: &str, slot: usize, more: Value) -> Result<Value, String> {
    let mut params = json!({"track": "Vox", "slot": slot});
    params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    h.state_mut().run(id, params)
}

/// The value of the plugin's first parameter in `slot`.
fn first(h: &Harness<SoundApp>, slot: usize) -> f32 {
    let session = h.state().engine.session();
    let ins = session.track_by_name("Vox").unwrap().mixer.inserts[slot].clone().unwrap();
    let info = soundcraft_dsp::plugin_info(&ins.plugin).unwrap();
    ins.params.get(info.params[0].id).copied().unwrap_or(info.params[0].default)
}

/// Moves that parameter to its far end, and says where it then is.
fn turn(h: &mut Harness<SoundApp>, slot: usize) -> f32 {
    let info = soundcraft_dsp::plugin_info("saturator").unwrap();
    let p = &info.params[0];
    let to = if first(h, slot) == p.max { p.min } else { p.max };
    run(h, "mix.insert_params", slot, json!({"params": {p.id: to}}));
    assert_eq!(first(h, slot), to);
    to
}

#[test]
fn a_and_b_hold_two_sets_of_settings() {
    let mut h = harness();
    let a = first(&h, 0);
    assert_eq!(run(&mut h, "window.plugin_compare", 0, json!({}))["side"], "b");
    assert_eq!(first(&h, 0), a, "B starts as a copy");
    let b = turn(&mut h, 0);
    assert_eq!(run(&mut h, "window.plugin_compare", 0, json!({}))["side"], "a");
    assert_eq!(first(&h, 0), a);
    run(&mut h, "window.plugin_compare", 0, json!({"side": "b"}));
    assert_eq!(first(&h, 0), b);
    // Another plugin in the insert has no B of its own yet, so nothing of the old one reaches it.
    run(&mut h, "mix.insert", 0, json!({"plugin": "compressor"}));
    assert_eq!(run(&mut h, "window.plugin_compare", 0, json!({"side": "a"}))["side"], "a");
    assert_eq!(h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0].as_ref().unwrap().plugin, "compressor");
}

#[test]
fn settings_paste_only_into_the_same_kind_of_plugin() {
    let mut h = harness();
    assert!(try_run(&mut h, "window.plugin_paste_settings", 1, json!({})).is_err(), "nothing copied yet");
    let turned = turn(&mut h, 0);
    assert_ne!(first(&h, 1), turned);
    run(&mut h, "window.plugin_copy_settings", 0, json!({}));
    run(&mut h, "window.plugin_paste_settings", 1, json!({}));
    assert_eq!(first(&h, 1), turned);
    assert!(try_run(&mut h, "window.plugin_paste_settings", 2, json!({})).is_err(), "a compressor");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_ne!(first(&h, 1), turned, "pasting is one undo step");
}

#[test]
fn the_insert_menu_keeps_the_window_and_changes_what_it_shows() {
    let mut h = harness();
    let track = h.state().engine.session().track_by_name("Vox").unwrap().id;
    let reply = run(&mut h, "window.plugin", 2, json!({"instead_of": {"track": "Vox", "slot": 0}}));
    assert_eq!(reply["window"], "reusable", "{reply}");
    assert_eq!(h.state().ui.plugin_windows, vec![(track, 2)]);
}

#[test]
fn the_list_of_presets_opens_in_the_window() {
    let mut h = harness();
    let shown = |h: &Harness<SoundApp>| h.query_all_by_label_contains("Factory Default").count();
    let before = shown(&h);
    run(&mut h, "window.plugin_presets", 0, json!({"show": true}));
    assert!(shown(&h) > before);
    run(&mut h, "window.plugin_presets", 0, json!({}));
    assert_eq!(shown(&h), before);
    turn(&mut h, 0);
    run(&mut h, "window.plugin_preset", 0, json!({"step": "next"}));
    let info = soundcraft_dsp::plugin_info("saturator").unwrap();
    assert_eq!(first(&h, 0), info.params[0].default, "the only preset is the factory default");
}

const HOSTED: &str = "clap:org.soundcraft.test.gain";

/// What the hosted test plugin saves of itself: its gain, and a mode.
fn state(gain: f64) -> Vec<u8> {
    [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect()
}

/// The hosted plugin twice on one track, playing, the first one's window open and presets in `dir`.
fn hosted(dir: &std::path::Path) -> Harness<'static, SoundApp> {
    crate::track_preset_state::install_clap_fixture();
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"name": "Vox"})).unwrap();
    for slot in 0..2 {
        engine.execute("mix.insert", &json!({"track": "Vox", "slot": slot, "plugin": HOSTED})).unwrap();
    }
    let player = soundcraft_playback::Player::new(engine.session_arc());
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    app.preset_dir = Some(dir.to_owned());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    run(&mut h, "window.plugin", 0, json!({}));
    h
}

/// What the plugin that plays in `slot` holds now.
fn live(h: &Harness<SoundApp>, slot: usize) -> Vec<u8> {
    h.state().player().unwrap().capture_states().into_iter().find(|(_, s, _)| *s == slot).unwrap().2
}

/// Gives the plugin in `slot` a setting that isn't among the parameters SoundCraft stores.
fn set_inside(h: &mut Harness<SoundApp>, slot: usize, gain: f64) {
    run(h, "mix.insert_state", slot, json!({"state": soundcraft_model::b64::encode(&state(gain))}));
    assert_eq!(live(h, slot), state(gain));
}

#[test]
fn a_hosted_plugins_own_settings_are_compared_and_pasted_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = hosted(dir.path());
    set_inside(&mut h, 0, 0.5);
    run(&mut h, "window.plugin_compare", 0, json!({"side": "b"}));
    assert_eq!(live(&h, 0), state(0.5), "B starts as a copy");
    set_inside(&mut h, 0, 0.25);
    run(&mut h, "window.plugin_compare", 0, json!({"side": "a"}));
    assert_eq!(live(&h, 0), state(0.5));
    run(&mut h, "window.plugin_compare", 0, json!({"side": "b"}));
    assert_eq!(live(&h, 0), state(0.25));

    run(&mut h, "window.plugin_copy_settings", 0, json!({}));
    run(&mut h, "window.plugin_paste_settings", 1, json!({}));
    assert_eq!(live(&h, 1), state(0.25));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(4);
    assert_ne!(live(&h, 1), state(0.25), "pasting is one undo step");
}

#[test]
fn a_hosted_plugins_preset_brings_all_of_its_settings_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = hosted(dir.path());
    let fresh = live(&h, 0);
    set_inside(&mut h, 0, 0.25);
    h.get_by_label("Save").click();
    h.run_steps(3);
    let saves = h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Save");
    saves.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    h.run_steps(4);
    let name = h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0].as_ref().unwrap().preset.clone();
    assert!(!name.is_empty(), "saved: {}", h.state().ui.status);
    let edited = |h: &Harness<SoundApp>| h.query_by_label(&format!("{name}, edited, Presets")).is_some();
    assert!(!edited(&h));

    run(&mut h, "mix.insert_params", 0, json!({"params": {"7": 2.0}}));
    assert!(edited(&h), "a parameter the preset doesn't set");
    run(&mut h, "window.plugin_preset", 0, json!({"preset": name}));
    assert_eq!(live(&h, 0), state(0.25));
    assert!(!edited(&h));
    run(&mut h, "window.plugin_preset", 0, json!({"preset": "<factory default>"}));
    assert_eq!(live(&h, 0), fresh);

    // From before presets kept the plugin's own state: only its parameters change.
    let folder = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
    set_inside(&mut h, 0, 0.25);
    std::fs::write(folder.join("Old.json"), json!({"plugin": HOSTED, "params": {"7": 1.5}}).to_string()).unwrap();
    run(&mut h, "window.plugin_preset", 0, json!({"preset": "Old"}));
    let set = |h: &Harness<SoundApp>| h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0].as_ref().unwrap().params["7"];
    assert_eq!((set(&h), live(&h, 0)), (1.5, state(0.25)));
    let foreign = json!({"plugin": "clap:another", "params": {}, "state": soundcraft_model::b64::encode(&state(0.75))});
    std::fs::write(folder.join("Foreign.json"), foreign.to_string()).unwrap();
    assert!(try_run(&mut h, "window.plugin_preset", 0, json!({"preset": "Foreign"})).is_err());
    assert_eq!((set(&h), live(&h, 0)), (1.5, state(0.25)), "another plugin's state never reaches it");
}

/// A plugin that saves a setting another way than it takes it (the test plugin's mode B halves its gain) sounds as it did
/// after a preset, A/B and Paste: a value its own state already holds isn't sent to it again.
#[test]
fn a_hosted_plugins_saved_values_come_back_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = hosted(dir.path());
    let heard = |h: &Harness<SoundApp>, slot: usize| {
        let mut s = h.state().engine.session().clone();
        let t = s.track_by_name("Vox").unwrap().id;
        let id = s.new_clip_id();
        let dc = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] };
        s.pool.insert(soundcraft_model::SourceId(81), std::sync::Arc::new(soundcraft_model::SourceAudio::new(dc)));
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(soundcraft_model::Clip::audio(id, "dc", soundcraft_model::SourceId(81), 0, 0, 4800));
        track.mixer.inserts.iter_mut().enumerate().filter(|(i, _)| *i != slot).for_each(|(_, ins)| *ins = None);
        soundcraft_mix::render_range(&s, soundcraft_time::Range::new(0, 4800), 512)[0][2000]
    };
    run(&mut h, "mix.insert_params", 0, json!({"params": {"7": 0.5, "3": 1.0}}));
    let was = heard(&h, 0);
    let as_it_was = |h: &Harness<SoundApp>, slot: usize, after: &str| {
        let now = heard(h, slot);
        assert!((now - was).abs() < 1e-3, "{now} after {after}, {was} before");
    };
    assert!((heard(&h, 1) - was).abs() > 1e-2, "the other one is at its defaults");

    h.state_mut().player().unwrap().play(0, None, None);
    std::thread::sleep(std::time::Duration::from_millis(200));
    h.state_mut().player().unwrap().stop();
    std::thread::sleep(std::time::Duration::from_millis(100));
    run(&mut h, "window.plugin_copy_settings", 0, json!({}));
    as_it_was(&h, 0, "Copy");
    run(&mut h, "window.plugin_paste_settings", 1, json!({}));
    as_it_was(&h, 1, "Paste");

    run(&mut h, "window.plugin_compare", 0, json!({"side": "b"}));
    run(&mut h, "mix.insert_params", 0, json!({"params": {"7": 2.0, "3": 0.0}}));
    run(&mut h, "window.plugin_compare", 0, json!({"side": "a"}));
    as_it_was(&h, 0, "A/B");

    h.get_by_label("Save").click();
    h.run_steps(3);
    let saves = h.query_all_by_role_and_label(egui::accesskit::Role::Button, "Save");
    saves.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    h.run_steps(4);
    let name = h.state().engine.session().track_by_name("Vox").unwrap().mixer.inserts[0].as_ref().unwrap().preset.clone();
    run(&mut h, "window.plugin_preset", 0, json!({"preset": "<factory default>"}));
    run(&mut h, "window.plugin_preset", 0, json!({"preset": name}));
    as_it_was(&h, 0, "the preset");

    // Another song knows nothing of what that state holds but what the preset says.
    let mut other = hosted(dir.path());
    run(&mut other, "window.plugin_preset", 0, json!({"preset": name}));
    as_it_was(&other, 0, "the preset in another song");
}

#[test]
fn a_hosted_plugins_header_has_room_for_all_its_buttons() {
    let dir = tempfile::tempdir().unwrap();
    let h = hosted(dir.path());
    let names = ["Next preset", "Save", "A, Compare settings", "B, Compare settings", "Copy", "Paste", "More"];
    let rects = names.map(|name| h.get_by_role_and_label(egui::accesskit::Role::Button, name).rect());
    for (pair, name) in rects.windows(2).zip(names) {
        // Joined buttons share an edge.
        assert!(pair[1].left() >= pair[0].right() - 1.5, "{name}: {pair:?}");
    }
    assert!(rects[6].right() < h.get_by_label_contains("Close").rect().right() + 1.0, "{rects:?}");
}
