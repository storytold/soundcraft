//! The list of captures in the Captured Amp's window: a folder chosen once, its files by type, a click that plays one,
//! a type set by hand, and a pack that is dropped on the window.

use egui::{DroppedFile, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A `.nam` file with the smallest network there is: one that multiplies.
fn nam(path: &Path, gear: &str, gain: f32) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = json!({
        "version": "0.5.4", "architecture": "Linear", "sample_rate": 48_000, "weights": [gain],
        "config": {"receptive_field": 1, "bias": false}, "metadata": {"gear_type": gear},
    });
    std::fs::write(path, file.to_string()).unwrap();
}

/// A folder with two amps and a pedal, and a harness with a Captured Amp whose window lists it.
fn harness() -> (tempfile::TempDir, Harness<'static, SoundApp>, TrackId) {
    let d = tempfile::tempdir().unwrap();
    nam(&d.path().join("Combo/Clean.nam"), "amp", 0.5);
    nam(&d.path().join("Combo/Loud.nam"), "amp", 0.9);
    nam(&d.path().join("Screamer/Mild.nam"), "pedal", 0.7);
    let picked = d.path().to_path_buf();
    let services = Services { pick_folder: Some(Box::new(move |_| Some(picked.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": "captured_amp"})).unwrap();
    app.ui.plugin_windows.push((kick, 0));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h.get_by_label("Captures Folder…").click();
    until(&mut h, |h| h.query_by_label("Clean").is_some());
    (d, h, kick)
}

/// Steps until `done`: folders are read on a thread of their own.
fn until(h: &mut Harness<'_, SoundApp>, done: impl Fn(&Harness<'_, SoundApp>) -> bool) {
    for _ in 0..500 {
        h.step();
        if done(h) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("never came; the status line says {:?}", h.state().ui.status);
}

fn press(h: &mut Harness<'_, SoundApp>, button: &str) {
    h.get_by_label(button).click();
    h.run_steps(4);
}

fn plays(h: &Harness<'_, SoundApp>, t: TrackId) -> String {
    h.state().engine.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().preset.clone()
}

#[test]
fn a_click_plays_a_capture_and_next_goes_on_from_it() {
    let (_d, mut h, kick) = harness();
    press(&mut h, "Clean");
    assert_eq!(plays(&h, kick), "Clean");
    press(&mut h, "Next Capture");
    assert_eq!(plays(&h, kick), "Loud");
    assert!(h.get_by_label("Next Capture").accesskit_node().is_disabled(), "the last one");
    press(&mut h, "Previous Capture");
    press(&mut h, "Previous Capture");
    assert_eq!(plays(&h, kick), "Mild", "pedals are listed before amps");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(plays(&h, kick), "Clean");
}

#[test]
fn a_type_of_ones_own_is_set_in_the_window_and_listed() {
    let (d, mut h, _) = harness();
    press(&mut h, "Mild");
    h.get_by_label("Own type").click();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Own type").focus();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Own type").type_text("Solo");
    h.run_steps(2);
    press(&mut h, "Set Type");
    until(&mut h, |h| h.query_all_by_label("Solo").next().is_some());
    let list = h.state_mut().run("mix.capture_list", json!({"folder": d.path(), "filter": "solo"})).unwrap();
    assert_eq!(list["captures"][0]["name"], "Mild");
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("read from its path".into())
    }
}

#[test]
fn an_amp_file_dropped_on_the_window_plays_and_is_not_imported_too() {
    let (d, mut h, kick) = harness();
    let r = h.state().impulse_drop_targets.iter().find(|(_, t, slot)| *t == kick && *slot == 0).map(|(r, ..)| *r).unwrap();
    h.state_mut().synthetic.push(egui::Event::PointerMoved(r.center()));
    h.input_mut().dropped_files.push(Arc::new(Dropped(d.path().join("Combo/Loud.nam"))));
    for _ in 0..4 {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
    assert_eq!(plays(&h, kick), "Loud");
    assert!(h.state_mut().take_dropped_files().is_empty());
}
