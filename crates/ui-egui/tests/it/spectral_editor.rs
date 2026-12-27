//! The Spectral Editor: selecting in the picture, editing the sound there, and putting it in the session.
//! The harness shows windows inside the main one.

use craft_audio::AudioBuffer;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp};

const RATE: usize = 48_000;

fn tone(hz: f64, level: f64) -> Vec<f32> {
    (0..2 * RATE).map(|i| ((i as f64 * hz * std::f64::consts::TAU / RATE as f64).sin() * level) as f32).collect()
}

/// The window over a clip of two seconds with a low and a high tone.
fn harness() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let s = app.engine.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Voice"));
    let both = tone(300.0, 0.3).iter().zip(tone(4000.0, 0.3)).map(|(a, b)| a + b).collect();
    let buffer = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![both] };
    let source = soundcraft_engine::io::add_source(s, "voice.wav", buffer, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(id, "Voice", source, 0, 0, 2 * RATE as i64));
    app.run("edit.select", json!({"clips": [id.0]})).unwrap();
    app.run("window.spectral", json!({})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1700.0, 1050.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    (h, id.0)
}

fn state(h: &mut Harness<'_, SoundApp>) -> Value {
    h.state_mut().run("ui.spectral", json!({})).unwrap()
}

/// Until the worker is done.
fn settle(h: &mut Harness<'_, SoundApp>) -> Value {
    for _ in 0..2000 {
        h.run_steps(1);
        let now = state(h);
        if now["busy"] == false {
            return now;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the edit never ended");
}

/// Where a time and a frequency of the whole clip are.
fn place(h: &Harness<'_, SoundApp>, at: f64, hz: f64) -> Pos2 {
    let r: Rect = h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-spectrum"))).unwrap();
    let up = (hz / 20.0).log2() / (22_000.0_f64 / 20.0).log2();
    egui::pos2(r.min.x + r.width() * (at / 2.0) as f32, r.max.y - r.height() * up as f32)
}

fn button(h: &mut Harness<'_, SoundApp>, at: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn drag(h: &mut Harness<'_, SoundApp>, path: &[Pos2]) {
    h.hover_at(path[0]);
    h.run_steps(2);
    button(h, path[0], true);
    for p in path {
        h.hover_at(*p);
        h.run_steps(2);
    }
    button(h, path[path.len() - 1], false);
}

/// How loud a tone is in the middle second of what a track plays.
fn level(h: &Harness<'_, SoundApp>, track: usize, hz: f64) -> f64 {
    let s = h.state().engine.session();
    let t = &s.tracks[track];
    let sound = soundcraft_mix::render_clips(s, t.id, soundcraft_time::Range::new(24_000, 72_000));
    let turn = |i: usize| i as f64 * hz * std::f64::consts::TAU / RATE as f64;
    let sum = sound[0].iter().enumerate().fold((0.0, 0.0), |(a, b), (i, x)| (a + f64::from(*x) * turn(i).cos(), b + f64::from(*x) * turn(i).sin()));
    20.0 * (2.0 * sum.0.hypot(sum.1) / 48_000.0).max(1e-9).log10()
}

#[test]
fn a_tone_framed_in_the_picture_is_erased_undone_and_applied() {
    let (mut h, clip) = harness();
    let path = [place(&h, 0.02, 6000.0), place(&h, 1.0, 4500.0), place(&h, 1.98, 2500.0)];
    drag(&mut h, &path);
    let selected = state(&mut h)["selection"].clone();
    assert!((selected[0].as_f64().unwrap() - 0.02).abs() < 0.02 && (selected[1].as_f64().unwrap() - 1.98).abs() < 0.02, "{selected}");
    h.key_press(Key::Delete);
    let now = settle(&mut h);
    assert_eq!((now["edits"].as_u64(), now["unapplied"].as_bool()), (Some(1), Some(true)));
    // Delete is this window's: the clip is still in the session, and sounds as before until the edit is applied.
    assert!((level(&h, 0, 4000.0) + 10.5).abs() < 0.1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(state(&mut h)["unapplied"], false);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Apply to the Clip").click();
    h.run_steps(4);
    assert!(level(&h, 0, 4000.0) < -60.0, "{}", level(&h, 0, 4000.0));
    assert!((level(&h, 0, 300.0) + 10.5).abs() < 0.1);
    let now = state(&mut h);
    assert_eq!((now["clip"].as_u64(), now["unapplied"].as_bool(), now["edits"].as_u64()), (Some(clip), Some(false), Some(0)));
    // An undo in the session shows here as well: the tone can be taken out again.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(4);
    assert!((level(&h, 0, 4000.0) + 10.5).abs() < 0.1);
    h.state_mut().run("ui.spectral", json!({"edit": "erase"})).unwrap();
    assert_eq!(settle(&mut h)["said"], Value::Null);
}

#[test]
fn a_layer_becomes_a_track_and_the_wand_finds_a_tone() {
    let (mut h, _) = harness();
    h.state_mut().run("ui.spectral", json!({"select": [{"at": 1.0, "hz": 4000}], "edit": "layer"})).unwrap();
    assert_eq!(settle(&mut h)["layers"], json!(["Layer 1"]));
    h.get_by_role_and_label(Role::Button, "Put Back").click();
    h.run_steps(2);
    assert_eq!(state(&mut h)["layers"], json!([]));
    h.state_mut().run("ui.spectral", json!({"undo": true})).unwrap();
    assert_eq!(state(&mut h)["layers"], json!(["Layer 1"]));
    h.state_mut().run("ui.spectral", json!({"apply": true})).unwrap();
    let names: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names, ["Voice", "Voice - Layer 1"]);
    assert!(level(&h, 0, 4000.0) < -50.0 && level(&h, 1, 300.0) < -50.0);
    assert!((level(&h, 1, 4000.0) + 10.5).abs() < 0.3, "{}", level(&h, 1, 4000.0));
}

#[test]
fn closing_asks_and_saving_applies_what_was_edited() {
    let (mut h, clip) = harness();
    let edit = json!({"select": [{"low": 3000, "high": 5000}], "edit": "gain", "gain_db": -20});
    h.state_mut().run("ui.spectral", edit).unwrap();
    settle(&mut h);
    // Another clip isn't opened over the edits.
    assert!(h.state_mut().run("window.spectral", json!({})).is_ok());
    let dir = std::env::temp_dir().join(format!("spectral-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    h.state_mut().run("session.save_as", json!({"path": dir.join("a.scraft").to_str().unwrap()})).unwrap();
    h.run_steps(3);
    assert_eq!(state(&mut h)["unapplied"], false);
    assert!((level(&h, 0, 4000.0) + 30.5).abs() < 0.5, "{}", level(&h, 0, 4000.0));
    assert!(h.state().engine.session().find_clip(ClipId(clip)).is_some());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn every_tool_selects_and_the_wheel_zooms() {
    let (mut h, _) = harness();
    for (n, key) in [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5].into_iter().enumerate() {
        h.key_press(key);
        h.run_steps(2);
        let path = [place(&h, 0.5, 1000.0), place(&h, 0.9, 3000.0), place(&h, 1.0, 1000.0), place(&h, 0.8, 500.0)];
        drag(&mut h, &path);
        let s = state(&mut h)["selection"].clone();
        let (from, to) = (s[0].as_f64().unwrap(), s[1].as_f64().unwrap());
        if n == 2 {
            assert_eq!((from, to), (0.0, 2.0));
        } else {
            assert!((0.45..=0.52).contains(&from) && (0.78..=1.03).contains(&to), "tool {n}: {from} {to}");
        }
        h.key_press(Key::Escape);
        h.run_steps(2);
        assert_eq!(state(&mut h)["selection"], Value::Null);
    }
    // Zoomed in, the same two places are further apart in time.
    let at = place(&h, 1.0, 1000.0);
    h.hover_at(at);
    h.event(Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, 200.0),
        source: egui::MouseWheelSource::Wheel,
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::COMMAND,
    });
    h.run_steps(30);
    h.key_press(Key::Num1);
    h.run_steps(2);
    drag(&mut h, &[at, at + vec2(200.0, 60.0)]);
    let s = state(&mut h)["selection"].clone();
    let r: Rect = h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-spectrum"))).unwrap();
    let long = s[1].as_f64().unwrap() - s[0].as_f64().unwrap();
    assert!((s[0].as_f64().unwrap() - 1.0).abs() < 0.01, "{s}");
    assert!(long < 0.7 * 2.0 * 200.0 / f64::from(r.width()), "{long}");
}
