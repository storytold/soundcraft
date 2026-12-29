//! The list of captures in the windows of the Captured Amp and the IR Reverb: a folder chosen once, its files by type, a click that plays one,
//! a type set by hand, and a pack that is dropped on the window.

use craft_audio::{AudioBuffer, EncodeOptions};
use egui::{DroppedFile, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT as _, Queryable as _};
use serde_json::json;
use soundcraft_engine::file_access::{self, AutomationRoots};
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::io::Write as _;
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
    let (mut h, kick) = window("captured_amp", d.path());
    h.get_by_label("Captures Folder…").click();
    until(&mut h, |h| h.query_by_label("Clean").is_some());
    (d, h, kick)
}

/// The window of `plugin` in the Kick's first insert slot. The folder chooser answers `folder`.
fn window(plugin: &str, folder: &Path) -> (Harness<'static, SoundApp>, TrackId) {
    let picked = folder.to_path_buf();
    let services = Services { pick_folder: Some(Box::new(move |_| Some(picked.clone()))), ..Services::default() };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": plugin})).unwrap();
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
    (h, kick)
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

/// Drops `file` on the window of the first insert of `t`.
fn drop_file(h: &mut Harness<'_, SoundApp>, t: TrackId, file: PathBuf) {
    let r = h.state().impulse_drop_targets.iter().find(|(_, on, slot)| *on == t && *slot == 0).map(|(r, ..)| *r).unwrap();
    h.state_mut().synthetic.push(egui::Event::PointerMoved(r.center()));
    h.input_mut().dropped_files.push(Arc::new(Dropped(file)));
    for _ in 0..4 {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
}

#[test]
fn an_amp_file_dropped_on_the_window_plays_and_is_not_imported_too() {
    let (d, mut h, kick) = harness();
    drop_file(&mut h, kick, d.path().join("Combo/Loud.nam"));
    assert_eq!(plays(&h, kick), "Loud");
    assert!(h.state_mut().take_dropped_files().is_empty());
}

/// Two packs with a file of the same name: the window knows which one plays, however it was loaded and after Undo.
#[test]
fn the_capture_that_plays_is_told_from_one_with_the_same_name() {
    let (d, mut h, kick) = harness();
    nam(&d.path().join("Stack/Clean.nam"), "amp", 0.2);
    press(&mut h, "Read Folder Again");
    until(&mut h, |h| h.query_all_by_label("Clean").count() == 2);
    // The rows are listed by pack: Combo, then Stack.
    let marked = |h: &Harness<'_, SoundApp>| -> Vec<bool> {
        // (the window says the name elsewhere too)
        h.query_all_by_label("Clean").filter_map(|row| row.accesskit_node().toggled()).map(|on| on == egui::accesskit::Toggled::True).collect()
    };
    let first = h.query_all_by_label("Clean").next().unwrap();
    first.click();
    h.run_steps(4);
    assert_eq!(marked(&h), [true, false]);
    drop_file(&mut h, kick, d.path().join("Stack/Clean.nam"));
    h.run_steps(2);
    assert_eq!(marked(&h), [false, true]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(marked(&h), [true, false]);
    // The very same file from elsewhere: nothing tells which of the two plays.
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::copy(d.path().join("Combo/Clean.nam"), elsewhere.path().join("Clean.nam")).unwrap();
    drop_file(&mut h, kick, elsewhere.path().join("Clean.nam"));
    h.run_steps(2);
    assert_eq!(marked(&h), [false, false]);
}

/// What the person's folder holds is not shown to an agent that may not read it, and is there again for the person.
#[test]
fn an_agent_sees_no_captures_outside_its_folders() {
    let (_d, mut h, _) = harness();
    let elsewhere = tempfile::tempdir().unwrap();
    let agent = AutomationRoots::new(&[elsewhere.path()], &[]).unwrap();
    file_access::confine(agent.as_ref(), || {
        h.get_by_label("Read Folder Again").click();
        h.run_steps(4);
    });
    for _ in 0..20 {
        h.step();
        assert!(h.query_by_label("Clean").is_none());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.get_by_label("Read Folder Again").click();
    until(&mut h, |h| h.query_by_label("Clean").is_some());
}

#[test]
fn a_dropped_pack_is_added_to_the_folder_and_listed() {
    let (d, mut h, kick) = harness();
    let from = tempfile::tempdir().unwrap();
    let pack = from.path().join("New Pack.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&pack).unwrap());
    zip.start_file("Crunch.nam", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(&std::fs::read(d.path().join("Combo/Clean.nam")).unwrap()).unwrap();
    zip.finish().unwrap();
    drop_file(&mut h, kick, pack);
    until(&mut h, |h| h.query_by_label("Crunch").is_some());
    assert!(d.path().join("New Pack/Crunch.nam").is_file());
}

/// Writes a generated click as an impulse response with `channels` channels.
fn response(path: &Path, channels: usize) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut one = vec![0.0_f32; 480];
    one[0] = 0.8;
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![one; channels] };
    std::fs::write(path, craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
}

/// The IR Reverb's window with `folder` listed, once `row` is there.
fn reverb(folder: &Path, row: &str) -> (Harness<'static, SoundApp>, TrackId) {
    let (mut h, kick) = window("ir_reverb", folder);
    h.state_mut().ui.impulse_folder = folder.to_str().unwrap().to_string();
    until(&mut h, |h| h.query_all_by_label(row).next().is_some());
    (h, kick)
}

fn response_name(h: &Harness<'_, SoundApp>, t: TrackId) -> String {
    let s = h.state().engine.session();
    let sample = s.track(t).unwrap().mixer.inserts[0].as_ref().unwrap().sample.unwrap();
    s.source(sample).unwrap().name.clone()
}

/// The pack of the row that is marked as playing.
fn marked_pack(h: &Harness<'_, SoundApp>, name: &str) -> Vec<String> {
    let rows = h.query_all_by_label(name).filter(|row| row.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True));
    rows.map(|row| row.accesskit_node().description().unwrap_or_default()).collect()
}

/// Going through responses in the list leaves one in the session, as Next Response does, and one Undo step.
#[test]
fn responses_tried_in_the_list_leave_one_and_a_save_keeps_the_place() {
    let d = tempfile::tempdir().unwrap();
    for file in ["Cellar/Close.wav", "Cellar/Far.wav", "Hall/Close.wav", "Hall/Far.wav"] {
        response(&d.path().join(file), 2);
    }
    let (mut h, kick) = reverb(d.path(), "Close");
    let (undo, sources) = (h.state().engine.undo_history().len(), h.state().engine.session().sources.len());
    for _ in 0..3 {
        press(&mut h, "Next Capture");
    }
    let now = (h.state().engine.undo_history().len(), h.state().engine.session().sources.len());
    assert_eq!((response_name(&h, kick).as_str(), now), ("Hall/Close", (undo + 1, sources + 1)));
    let saved = tempfile::tempdir().unwrap();
    h.state_mut().run("session.save_as", json!({"path": saved.path().join("song.scraft")})).unwrap();
    h.run_steps(4);
    assert_eq!(marked_pack(&h, "Close"), ["Hall"]);
    press(&mut h, "Next Capture");
    assert_eq!(response_name(&h, kick), "Hall/Far");
}

/// One is known not to load from its header, the other only once it is read.
#[test]
fn next_goes_past_a_response_that_does_not_load() {
    let d = tempfile::tempdir().unwrap();
    for (file, channels) in [("a.wav", 2), ("b.wav", 4), ("c.wav", 1), ("d.wav", 2)] {
        response(&d.path().join(file), channels);
    }
    let (mut h, kick) = reverb(d.path(), "a");
    // Gone since the folder was read.
    std::fs::remove_file(d.path().join("c.wav")).unwrap();
    press(&mut h, "Next Capture");
    press(&mut h, "Next Capture");
    assert_eq!(response_name(&h, kick), "d");
    assert!(h.state().ui.status.starts_with("Skipped"), "{}", h.state().ui.status);
}

/// Also past the most rows that are drawn at once.
#[test]
fn the_response_that_plays_is_scrolled_to() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..230 {
        response(&d.path().join(format!("r{i:03}.wav")), 1);
    }
    let (mut h, kick) = reverb(d.path(), "r000");
    for name in ["r060", "r220", "r003"] {
        let path = d.path().join(format!("{name}.wav"));
        h.state_mut().run("mix.impulse_step", json!({"track": kick.0, "slot": 0, "folder": d.path(), "path": path})).unwrap();
        h.run_steps(30);
        let row = h.query_all_by_label(name).find(|row| row.accesskit_node().toggled().is_some()).unwrap().rect();
        let list = h.get_by_label("Next Capture").rect().bottom();
        assert!(row.top() >= list && row.bottom() < list + 260.0, "{name}: {row:?}, below {list}");
    }
}

/// A list of types that can't be read hides no capture, and a type that can't be set stays in its field.
#[test]
fn a_damaged_list_of_types_hides_no_capture_and_keeps_a_typed_one() {
    let (d, mut h, _) = harness();
    press(&mut h, "Mild");
    std::fs::write(d.path().join("soundcraft-captures.json"), "{").unwrap();
    press(&mut h, "Read Folder Again");
    until(&mut h, |h| h.query_all_by_label_contains("the list of capture types can't be read").next().is_some());
    assert!(h.query_by_label("Loud").is_some());
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Own type").focus();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Own type").type_text("Solo");
    h.run_steps(2);
    press(&mut h, "Set Type");
    assert_eq!(h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Own type").accesskit_node().value().as_deref(), Some("Solo"));
}
