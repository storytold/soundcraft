//! Alt+C on a focused insert takes it and Alt+V on another insert pastes a copy, but only while
//! the slot taken still holds what it held: once a preset has put another instance of the same
//! plugin there, Alt+V pastes nothing.

use egui::{Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn insert(h: &Harness<SoundApp>, track: &str, slot: usize) -> Option<soundcraft_model::Insert> {
    h.state().engine.session().track_by_name(track)?.mixer.inserts.get(slot).cloned().flatten()
}

/// Alt and `key` on the insert slot named `slot`, with the keyboard on it.
fn alt_key(h: &mut Harness<SoundApp>, slot: &str, key: Key) {
    let node = h.get_by_label(slot);
    let (id, _) = node.accesskit_node().locate();
    node.focus();
    h.run_steps(2);
    assert_eq!(h.ctx.memory(|m| m.focused()).map(|id| id.accesskit_id()), Some(id), "focus on {slot}");
    h.key_press_modifiers(Modifiers::ALT, key);
    h.run_steps(4);
    if key == Key::C {
        assert!(h.state().ui.status.contains("Alt+V"), "Alt+C should take {slot}: {}", h.state().ui.status);
    }
}

#[test]
fn alt_v_rejects_an_insert_a_preset_replaced_with_the_same_plugin() {
    let info = soundcraft_dsp::plugins().iter().copied().find(|p| !p.is_instrument && !p.params.is_empty()).unwrap();
    let param = &info.params[0];
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Vox", "Gtr"] {
        engine.execute("track.new", &json!({"name": name})).unwrap();
    }
    engine.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": info.id})).unwrap();
    let set = |e: &mut soundcraft_engine::Engine, value: f32| {
        e.execute("mix.insert_param", &json!({"track": "Vox", "slot": 0, "param": param.id, "value": value})).unwrap();
    };
    // A preset of Vox with the same plugin, set otherwise.
    set(&mut engine, param.max);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-copy-preset-{}.json", std::process::id()));
    engine.execute("track.save_preset", &json!({"track": "Vox", "path": path.to_string_lossy()})).unwrap();
    set(&mut engine, param.min);
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);

    alt_key(&mut h, "Insert A for Vox", Key::C);
    alt_key(&mut h, "Insert A for Gtr", Key::V);
    let pasted = insert(&h, "Gtr", 0).expect("Alt+V pastes the insert Alt+C took");
    assert_eq!(Some(pasted), insert(&h, "Vox", 0), "with its settings");

    let loaded = h.state_mut().run("track.load_preset", json!({"path": path.to_string_lossy(), "tracks": ["Vox"]}));
    std::fs::remove_file(&path).unwrap();
    loaded.unwrap();
    h.run_steps(4);
    let replaced = insert(&h, "Vox", 0).unwrap();
    assert_eq!(replaced.plugin, info.id, "the preset put the same plugin there");
    assert_ne!(Some(replaced.params), insert(&h, "Gtr", 0).map(|i| i.params), "set otherwise than the insert taken");
    alt_key(&mut h, "Insert B for Gtr", Key::V);
    assert_eq!(insert(&h, "Gtr", 1), None, "Alt+V rejects the insert the preset replaced");
}
