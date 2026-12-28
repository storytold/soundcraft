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

#[test]
fn the_pedalboard_adds_switches_moves_and_removes_the_tracks_inserts() {
    let (d, mut h, kick) = harness();
    h.state_mut().ui.plugin_windows.clear();
    h.state_mut().run("mix.insert_remove", json!({"track": kick.0, "slot": 0})).unwrap();
    h.state_mut().run("edit.select", json!({"tracks": [kick.0]})).unwrap();
    h.state_mut().run("window.pedalboard", json!({})).unwrap();
    h.run_steps(3);
    let chain = |h: &Harness<'_, SoundApp>| -> Vec<(String, bool)> {
        let track = h.state().engine.session().track(kick).unwrap();
        track.mixer.inserts.iter().flatten().map(|i| (i.preset.clone(), i.bypass)).collect()
    };
    let had = chain(&h).len();
    press(&mut h, "+ Add Capture");
    until(&mut h, |h| h.query_by_label("Mild").is_some());
    press(&mut h, "Mild");
    press(&mut h, "Loud");
    let on = |name: &str| (name.to_string(), false);
    assert_eq!(chain(&h)[had..], [on("Mild"), on("Loud")]);
    press(&mut h, "On: Mild");
    assert_eq!(chain(&h)[had], ("Mild".to_string(), true));
    press(&mut h, "Off: Mild");
    press(&mut h, "> Move Right: Mild");
    assert_eq!(chain(&h)[had..], [on("Loud"), on("Mild")]);
    // The list goes on with the one that is changed, in its place.
    press(&mut h, "Change: Loud");
    press(&mut h, "Clean");
    assert_eq!(chain(&h)[had..], [on("Clean"), on("Mild")]);
    press(&mut h, "× Remove: Mild");
    assert_eq!(chain(&h)[had..], [on("Clean")]);
    drop(d);
}

/// The list opened with Change replaces the effect it was opened for, wherever that is by then, and never another's.
#[test]
fn a_change_follows_its_effect_and_ends_on_another_track() {
    let (_d, mut h, kick) = harness();
    h.state_mut().ui.plugin_windows.clear();
    let bass = h.state().engine.session().track_by_name("Bass").unwrap().id;
    for slot in 0..5 {
        h.state_mut().run("mix.insert_remove", json!({"track": kick.0, "slot": slot})).unwrap();
    }
    h.state_mut().run("mix.insert", json!({"track": kick.0, "slot": 0, "plugin": "gain"})).unwrap();
    h.state_mut().run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
    h.state_mut().run("mix.insert", json!({"track": bass.0, "slot": 0, "plugin": "compressor"})).unwrap();
    h.state_mut().run("edit.select", json!({"tracks": [kick.0]})).unwrap();
    h.state_mut().run("window.pedalboard", json!({})).unwrap();
    h.run_steps(3);
    let gain = soundcraft_dsp::plugin_info("gain").unwrap().name;
    press(&mut h, &format!("Change: {gain}"));
    h.state_mut().run("mix.insert_move", json!({"track": kick.0, "from": 0, "to": 1})).unwrap();
    h.run_steps(2);
    press(&mut h, "Clean");
    let on = |h: &Harness<'_, SoundApp>, t: TrackId| -> Vec<String> {
        h.state().engine.session().track(t).unwrap().mixer.inserts.iter().flatten().map(|i| i.plugin.clone()).collect()
    };
    assert_eq!(on(&h, kick), ["compressor", "captured_amp"]);
    let before = on(&h, bass);
    h.state_mut().run("edit.select", json!({"tracks": [bass.0]})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Loud").is_none(), "the list is closed");
    assert_eq!(on(&h, bass), before);
    // Two that are alike: when one of them moves, nothing tells which it was.
    h.state_mut().run("edit.select", json!({"tracks": [kick.0]})).unwrap();
    for slot in [4, 5] {
        h.state_mut().run("mix.insert", json!({"track": kick.0, "slot": slot, "plugin": "gain"})).unwrap();
    }
    h.run_steps(3);
    let change = format!("Change: {gain}");
    h.query_all_by_label(&change).next().unwrap().click();
    h.run_steps(3);
    assert!(h.query_by_label("Loud").is_some());
    h.state_mut().run("mix.insert_move", json!({"track": kick.0, "from": 4, "to": 7})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Loud").is_none(), "the list is closed");
    // Their knobs tell, when they change places. A knob that is turned closes nothing.
    h.query_all_by_label(&change).next().unwrap().click();
    h.run_steps(3);
    h.state_mut().run("mix.insert_param", json!({"track": kick.0, "slot": 5, "param": "gain", "value": -6.0})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Loud").is_some(), "the same effect");
    h.state_mut().run("mix.insert_move", json!({"track": kick.0, "from": 5, "to": 7})).unwrap();
    h.run_steps(2);
    h.get_by_label("Loud").click();
    h.run_steps(3);
    let slots = &h.state().engine.session().track(kick).unwrap().mixer.inserts;
    assert_eq!([5, 7].map(|slot| slots[slot].as_ref().unwrap().plugin == "gain"), [true, false], "the one that moved");
}

/// A box dragged past the others takes its place among them, in one step. Escape, or a drop away from the board, moves
/// nothing.
#[test]
fn a_box_dragged_along_the_pedalboard_moves_there() {
    let (d, mut h, kick) = harness();
    h.state_mut().ui.plugin_windows.clear();
    for slot in 0..5 {
        h.state_mut().run("mix.insert_remove", json!({"track": kick.0, "slot": slot})).unwrap();
    }
    for (slot, plugin) in [(0, "gain"), (2, "compressor"), (3, "expander_gate")] {
        h.state_mut().run("mix.insert", json!({"track": kick.0, "slot": slot, "plugin": plugin})).unwrap();
    }
    h.state_mut().run("edit.select", json!({"tracks": [kick.0]})).unwrap();
    h.state_mut().run("window.pedalboard", json!({})).unwrap();
    h.run_steps(3);
    let chain = |h: &Harness<'_, SoundApp>| -> Vec<String> {
        h.state().engine.session().track(kick).unwrap().mixer.inserts.iter().flatten().map(|i| i.plugin.clone()).collect()
    };
    // The switches stand in the middle at the foot of each box; beside one there is only the box.
    let switch = |h: &Harness<'_, SoundApp>, n: usize| {
        let mut all: Vec<egui::Rect> = h.query_all_by_label_contains("On: ").map(|s| s.rect()).collect();
        all.sort_by(|a, b| a.top().total_cmp(&b.top()).then(a.left().total_cmp(&b.left())));
        all[n].center()
    };
    let drag = |h: &mut Harness<'_, SoundApp>, from: egui::Pos2, to: egui::Pos2, escape: bool| {
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for event in [
            egui::Event::PointerMoved(from),
            button(from, true),
            egui::Event::PointerMoved(from + egui::vec2(20.0, 0.0)),
            egui::Event::PointerMoved(to),
        ] {
            h.event(event);
            h.run_steps(2);
        }
        if escape {
            for pressed in [true, false] {
                h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
                h.run_steps(1);
            }
        }
        h.event(button(to, false));
        h.run_steps(3);
    };
    let beside = egui::vec2(-50.0, 0.0);
    let (first, last) = (switch(&h, 0) + beside, switch(&h, 2) + egui::vec2(50.0, 0.0));
    let before = chain(&h);
    drag(&mut h, first, last, true);
    assert_eq!(chain(&h), before, "Escape");
    assert!(h.state().ui.show_pedalboard, "which leaves the window open");
    drag(&mut h, first, egui::pos2(last.x, 998.0), false);
    assert_eq!(chain(&h), before, "away from the board");
    drag(&mut h, first, last, false);
    assert_eq!(chain(&h), ["compressor", "expander_gate", "gain"]);
    let back = switch(&h, 0) + beside;
    drag(&mut h, last - egui::vec2(100.0, 0.0), back, false);
    assert_eq!(chain(&h), ["gain", "compressor", "expander_gate"]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(chain(&h), ["compressor", "expander_gate", "gain"], "one step each");
    // With every slot in use the board goes on in a second row, and a box goes from one row to the other.
    for slot in 0..10 {
        let plugin = if slot == 0 { "gain" } else { "compressor" };
        h.state_mut().run("mix.insert", json!({"track": kick.0, "slot": slot, "plugin": plugin})).unwrap();
    }
    h.run_steps(5);
    let (first, last) = (switch(&h, 0), switch(&h, 9));
    assert!(last.y > first.y + 200.0 && h.ctx.content_rect().contains(last), "{last:?}");
    drag(&mut h, first + beside, last + egui::vec2(50.0, 0.0), false);
    assert_eq!(chain(&h).iter().position(|p| p == "gain"), Some(9));
    drop(d);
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

/// Also on the Pedalboard, where the list replaces one capture with another.
#[test]
fn responses_tried_on_the_pedalboard_leave_one() {
    let d = tempfile::tempdir().unwrap();
    for file in ["Cellar/Close.wav", "Cellar/Far.wav", "Hall/Close.wav", "Hall/Far.wav"] {
        response(&d.path().join(file), 2);
    }
    let (mut h, kick) = window("ir_reverb", d.path());
    h.state_mut().ui.plugin_windows.clear();
    h.state_mut().ui.capture_folder = d.path().to_str().unwrap().to_string();
    h.state_mut().run("edit.select", json!({"tracks": [kick.0]})).unwrap();
    h.state_mut().run("window.pedalboard", json!({})).unwrap();
    h.run_steps(3);
    press(&mut h, "Change: IR");
    until(&mut h, |h| h.query_all_by_label("Far").next().is_some());
    let (undo, sources) = (h.state().engine.undo_history().len(), h.state().engine.session().sources.len());
    for _ in 0..3 {
        press(&mut h, "Next Capture");
    }
    let now = (h.state().engine.undo_history().len(), h.state().engine.session().sources.len());
    assert_eq!((response_name(&h, kick).as_str(), now), ("Hall/Close", (undo + 1, sources + 1)));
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
