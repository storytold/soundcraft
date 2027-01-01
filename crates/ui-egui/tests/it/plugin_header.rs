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
