//! Daft Mug's window: pads are chosen, loaded from files dropped on them and swapped by dragging; every page draws, and
//! every control in it has a name.

use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use egui::{DroppedFile, Event, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use serde_json::json;
use soundcraft_mix::pads::Pads;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Four generated hits (no recorded sound) as a mono WAV.
fn hits(path: &Path) -> String {
    let one = (0..48_000).map(|i| ((i * 7919 % 2003) as f32 / 1001.5 - 1.0) * (-((i % 12_000) as f32) / 1500.0).exp()).collect();
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
    std::fs::write(path, craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![one] }, &options).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sc-daft-window-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn harness() -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "instrument", "name": "Beats", "format": "stereo"})).unwrap();
    let t = app.engine.session().track_by_name("Beats").unwrap().id;
    app.run("mix.instrument", json!({"track": t.0, "plugin": "daft_mug"})).unwrap();
    app.run("window.plugin", json!({"track": t.0, "slot": "instrument"})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1700.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(8);
    (h, t)
}

fn pads(h: &Harness<'_, SoundApp>, t: TrackId) -> Pads {
    Pads::read(h.state().engine.session().track(t).unwrap().instrument.as_ref().unwrap())
}

fn param(h: &Harness<'_, SoundApp>, t: TrackId, id: &str) -> Option<f32> {
    h.state().engine.session().track(t).unwrap().instrument.as_ref().unwrap().params.get(id).copied()
}

fn button(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    h.event(Event::PointerMoved(at));
    h.run_steps(1);
    button(h, at, true);
    button(h, at, false);
}

/// One frame through the raw-input hook, so a dropped file and scripted input are handled.
fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

fn drop_files(h: &mut Harness<'_, SoundApp>, at: Pos2, paths: &[String]) {
    h.state_mut().synthetic.push(Event::PointerMoved(at));
    (0..3).for_each(|_| step(h));
    h.input_mut().dropped_files.extend(paths.iter().map(|p| Arc::new(Dropped(PathBuf::from(p))) as egui::DroppedFileHandle));
    (0..4).for_each(|_| step(h));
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
fn pads_take_dropped_files_and_change_places() {
    let d = folder("drop");
    let [one, two, three] = ["kick_01.wav", "snare.wav", "hat.wav"].map(|f| hits(&d.join(f)));
    let (mut h, t) = harness();
    let fifth = h.get_by_label("Pad 5, empty").rect().center();
    drop_files(&mut h, fifth, &[one, two]);
    let now = pads(&h, t);
    assert_eq!((now.0[4].name.as_str(), now.0[5].name.as_str()), ("Kick 01", "Snare"));
    assert_eq!(h.state().engine.undo_label(), Some("Load Pad Sample"), "one step for both");

    let (from, to) = (h.get_by_label("Pad 5, Kick 01").rect().center(), h.get_by_label("Pad 12, empty").rect().center());
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    button(&mut h, from, true);
    for k in 1..=6 {
        h.event(Event::PointerMoved(from + (to - from) * (k as f32 / 6.0)));
        h.run_steps(1);
    }
    button(&mut h, to, false);
    let now = pads(&h, t);
    assert_eq!((now.0[4].source, now.0[11].name.as_str()), (None, "Kick 01"));

    // A file dropped on the track itself goes to a free pad, and the instrument stays.
    let lane = h.state().sample_drop_targets.iter().find(|(_, of)| *of == t).map(|(r, _)| pos2(r.min.x + 20.0, r.center().y)).unwrap();
    drop_files(&mut h, lane, &[three]);
    assert_eq!(pads(&h, t).0[0].name, "Hat");
    let _ = std::fs::remove_dir_all(d);
}

/// Where the control `name` is, the one that is lowest in the window if there are more.
fn place(h: &Harness<'_, SoundApp>, name: &str) -> Pos2 {
    h.get_all_by_label(name).map(|n| n.rect().center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap()
}

fn press(h: &mut Harness<'_, SoundApp>, name: &str) {
    let at = place(h, name);
    click(h, at);
    h.run_steps(3);
}

fn named(h: &Harness<'_, SoundApp>, page: &str) {
    let unnamed = h.unnamed_widgets();
    assert!(unnamed.is_empty(), "{page}: {unnamed:?}");
}

#[test]
fn every_page_draws_and_names_its_controls() {
    let d = folder("tabs");
    let one = hits(&d.join("beat.wav"));
    let (mut h, t) = harness();
    h.state_mut().run("mix.pad_load", json!({"track": t.0, "pad": 1, "path": one})).unwrap();
    for (id, v) in [("pad01_mode", 3.0), ("pad01_eq1_dyn", 1.0), ("pad01_fadein", 100.0), ("pad01_fadeout", 50.0), ("pad01_rv_type", 5.0)] {
        h.state_mut().run("mix.instrument_param", json!({"track": t.0, "param": id, "value": v})).unwrap();
    }
    h.run_steps(3);
    named(&h, "pads");
    press(&mut h, "Edit This Pad");
    // Down the page of the editor, card after card.
    let mut wanted =
        vec!["Export as WAV...", "Session Tempo", "Zoom to Part", "MIDI Learn", "Fade-out", "Band on", "Bits", "Import a Response..."];
    let middle = pos2(850.0, 700.0);
    for _ in 0..60 {
        named(&h, "editor");
        wanted.retain(|w| h.query_all_by_label(w).next().is_none());
        h.event(Event::PointerMoved(middle));
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -80.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(4);
    }
    assert!(wanted.is_empty(), "never seen: {wanted:?}");
    press(&mut h, "Back");
    for (button, holds) in [("Options", "Limiter ceiling"), ("Terms of Use...", "Back")] {
        press(&mut h, button);
        assert!(h.query_all_by_label_contains(holds).next().is_some(), "{button} shows {holds}");
        named(&h, button);
    }
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn slices_and_variants_go_to_the_pads() {
    let d = folder("tools");
    let one = hits(&d.join("beat.wav"));
    let (mut h, t) = harness();
    h.state_mut().run("mix.pad_load", json!({"track": t.0, "pad": 1, "path": one})).unwrap();
    h.run_steps(3);
    press(&mut h, "Edit This Pad");
    press(&mut h, "Slice to Pads...");
    named(&h, "slices");
    press(&mut h, "Spread over the Pads");
    assert_eq!(pads(&h, t).0.iter().filter(|p| p.source.is_some()).count(), 4);
    assert!((param(&h, t, "pad03_start").unwrap() - 0.5).abs() < 0.01);
    press(&mut h, "Undo the Slicing");
    assert_eq!(pads(&h, t).0.iter().filter(|p| p.source.is_some()).count(), 1);

    press(&mut h, "Back");
    press(&mut h, "Edit This Pad");
    press(&mut h, "Mutate...");
    named(&h, "variants");
    press(&mut h, "Variant 4");
    assert_eq!(param(&h, t, "pad01_pitch"), None, "only listened to");
    press(&mut h, "Apply the Chosen Variant");
    assert!(param(&h, t, "pad01_pitch").is_some_and(|p| p != 0.0));
    let _ = std::fs::remove_dir_all(d);
}
