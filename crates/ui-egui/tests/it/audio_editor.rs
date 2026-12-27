//! The Audio Editor: opening it on a clip, selecting and editing the sound with the pointer and the keys, fades, volume
//! points, zoom and alignment. The harness shows windows inside the main one.

use craft_audio::AudioBuffer;
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp};

const RATE: usize = 48_000;

/// The window over a clip of four seconds with a hit near each half second.
fn harness() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let s = app.engine.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Drums"));
    let mut sound = vec![0.0_f32; 4 * RATE];
    for n in 0..8 {
        let at = n * RATE / 2 + if n % 2 == 1 { 1400 } else { 0 };
        for i in 0..8000 {
            sound[at + i] += (i as f32 * 0.03).sin() * 0.6 * (-(i as f32) / 1500.0).exp();
        }
    }
    let buffer = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![sound] };
    let source = soundcraft_engine::io::add_source(s, "drums.wav", buffer, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(id, "Drums", source, 0, 0, 4 * RATE as i64));
    app.run("edit.select", json!({"clips": [id.0]})).unwrap();
    app.run("view.grid", json!({"value": "1/4"})).unwrap();
    app.run("window.audio_editor", json!({})).unwrap();
    app.run("ui.audio_editor", json!({"zero": false})).unwrap();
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
    h.run_steps(8);
    (h, id.0)
}

fn state(h: &mut Harness<'_, SoundApp>) -> Value {
    h.state_mut().run("ui.audio_editor", json!({})).unwrap()
}

fn clip(h: &Harness<'_, SoundApp>, id: u64) -> Clip {
    h.state().engine.session().find_clip(ClipId(id)).unwrap().1.clone()
}

/// A place in the waveform: seconds into the session, and 0 (the bottom) to 1.
fn place(h: &mut Harness<'_, SoundApp>, at: f64, up: f32) -> Pos2 {
    let r: Rect = h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-audio-wave"))).unwrap();
    let view = state(h)["view"].clone();
    let (from, to) = (view[0].as_f64().unwrap(), view[1].as_f64().unwrap());
    egui::pos2(r.min.x + r.width() * ((at * RATE as f64 - from) / (to - from)) as f32, r.max.y - r.height() * up)
}

fn button(h: &mut Harness<'_, SoundApp>, at: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers });
    h.run_steps(2);
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.run_steps(2);
    button(h, from, true, Modifiers::NONE);
    for k in 1..=4 {
        h.hover_at(from + (to - from) * (k as f32 / 4.0));
        h.run_steps(2);
    }
    button(h, to, false, Modifiers::NONE);
}

fn click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    h.hover_at(at);
    h.run_steps(2);
    button(h, at, true, Modifiers::NONE);
    button(h, at, false, Modifiers::NONE);
    // Not a double-click with the next one.
    h.run_steps(40);
}

/// Until a warp being made is in the clip.
fn settle(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..2000 {
        h.run_steps(1);
        if state(h)["busy"] == false {
            h.run_steps(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the warp was never done");
}

fn near(value: &Value, seconds: f64) -> bool {
    (value.as_f64().unwrap() / RATE as f64 - seconds).abs() < 0.01
}

#[test]
fn a_part_is_selected_cut_pasted_and_taken_back() {
    let (mut h, id) = harness();
    let (a, b) = (place(&mut h, 1.0, 0.5), place(&mut h, 2.0, 0.5));
    drag(&mut h, a, b);
    let s = state(&mut h)["selection"].clone();
    assert!(near(&s[0], 1.0) && near(&s[1], 2.0), "{s}");
    h.key_press_modifiers(Modifiers::COMMAND, Key::X);
    h.run_steps(3);
    let cut = clip(&h, id).length;
    assert!((cut - 3 * RATE as i64).abs() < 500, "{cut}");
    let end = place(&mut h, 2.5, 0.5);
    click(&mut h, end);
    h.key_press_modifiers(Modifiers::COMMAND, Key::V);
    h.run_steps(3);
    assert_eq!(clip(&h, id).length, 4 * RATE as i64);
    let s = state(&mut h)["selection"].clone();
    assert!(near(&s[0], 2.5) && near(&s[1], 3.5), "{s}");
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run_steps(3);
    }
    let c = clip(&h, id);
    assert_eq!((c.length, c.name.as_str()), (4 * RATE as i64, "Drums"));
    // Delete takes the selected sound, never the clip.
    let (a, b) = (place(&mut h, 0.5, 0.5), place(&mut h, 1.0, 0.5));
    drag(&mut h, a, b);
    h.key_press(Key::Delete);
    h.run_steps(3);
    assert!((clip(&h, id).length - 7 * RATE as i64 / 2).abs() < 500);
}

#[test]
fn fades_and_volume_points_are_drawn_with_the_pointer() {
    let (mut h, id) = harness();
    let r: Rect = h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-audio-wave"))).unwrap();
    let top = |p: Pos2| egui::pos2(p.x, r.min.y + 6.0);
    let (a, b) = (place(&mut h, 0.0, 1.0), place(&mut h, 0.5, 1.0));
    drag(&mut h, top(a), top(b));
    let (a, b) = (place(&mut h, 4.0, 1.0), place(&mut h, 3.0, 1.0));
    drag(&mut h, top(a), top(b));
    let c = clip(&h, id);
    assert!((c.fade_in.len - 24_000).abs() < 500 && (c.fade_out.len - 48_000).abs() < 500, "{} {}", c.fade_in.len, c.fade_out.len);
    h.key_press(Key::Num2);
    h.run_steps(2);
    let (one, two) = (place(&mut h, 1.5, 0.35), place(&mut h, 2.2, 0.35));
    click(&mut h, one);
    click(&mut h, two);
    let points = clip(&h, id).gain_env.len();
    assert!(points >= 4, "two points and the clip's ends: {points}");
    let to = place(&mut h, 2.5, 0.2);
    drag(&mut h, two, to);
    let c = clip(&h, id);
    assert_eq!(c.gain_env.len(), points);
    assert!(c.gain_env.iter().any(|(at, db)| (at - 120_000).abs() < 600 && *db < -15.0), "{:?}", c.gain_env);
    h.hover_at(one);
    h.run_steps(2);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    button(&mut h, one, true, Modifiers::ALT);
    button(&mut h, one, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(clip(&h, id).gain_env.len(), points - 1);
}

#[test]
fn the_wheel_zooms_both_ways_and_tab_goes_to_the_attacks() {
    let (mut h, id) = harness();
    let at = place(&mut h, 2.0, 0.5);
    h.hover_at(at);
    h.run_steps(2);
    let wheel = |h: &mut Harness<'_, SoundApp>, modifiers: Modifiers| {
        h.event(Event::ModifiersChanged(modifiers));
        let (unit, phase, source) = (egui::MouseWheelUnit::Point, egui::TouchPhase::Move, egui::MouseWheelSource::Wheel);
        h.event(Event::MouseWheel { unit, delta: vec2(0.0, 200.0), phase, source, modifiers });
        h.run_steps(30);
        h.event(Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
    };
    let wide = |s: &Value| s["view"][1].as_f64().unwrap() - s["view"][0].as_f64().unwrap();
    let before = state(&mut h);
    wheel(&mut h, Modifiers::COMMAND);
    let zoomed = state(&mut h);
    assert!(wide(&zoomed) < wide(&before) * 0.7);
    let still = place(&mut h, 2.0, 0.5);
    assert!((still.x - at.x).abs() < 2.0, "{} {}", still.x, at.x);
    wheel(&mut h, Modifiers::ALT);
    let high = state(&mut h)["height"].as_f64().unwrap();
    assert!(high > 1.5, "{high}");
    assert_eq!(h.state().engine.session().edit.zoom.waveform_zoom, 1.0, "the Edit window's zoom is its own");
    for _ in 0..200 {
        if state(&mut h)["attacks"] == 8 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run_steps(1);
    }
    assert_eq!(state(&mut h)["attacks"], 8);
    let start = place(&mut h, 2.2, 0.5);
    click(&mut h, start);
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(near(&state(&mut h)["selection"][0], 2.5 + 1400.0 / 48_000.0), "{}", state(&mut h));
    assert_eq!(clip(&h, id).length, 4 * RATE as i64);
}

#[test]
fn aligning_keeps_the_window_on_what_the_clip_became() {
    let (mut h, _) = harness();
    assert!(h.query_by_role_and_label(Role::Button, "Quantize by Dividing").is_some());
    h.state_mut().run("ui.audio_editor", json!({"do": "align"})).unwrap();
    h.run_steps(4);
    let s = h.state().engine.session();
    let starts: Vec<i64> = s.tracks[0].clips().iter().map(|c| c.start + c.sync_point).collect();
    assert_eq!(starts, (0..8).map(|n| n * 24_000).collect::<Vec<_>>());
    assert!(state(&mut h)["clip"].is_u64());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(4);
    assert_eq!(h.state().engine.session().tracks[0].clips().len(), 1);
}

#[test]
fn an_attack_is_dragged_elsewhere_and_the_others_stay() {
    let (mut h, id) = harness();
    let attacks = |h: &mut Harness<'_, SoundApp>| {
        for _ in 0..200 {
            if state(h)["attacks"] == 8 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.run_steps(1);
        }
        panic!("no attacks");
    };
    attacks(&mut h);
    let sound = |h: &Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        soundcraft_mix::render_clips(s, s.tracks[0].id, soundcraft_time::Range::new(0, 4 * RATE as i64)).swap_remove(0)
    };
    // The first loud sample from a time on.
    let next =
        |sound: &[f32], from: f64| (from * RATE as f64) as usize + sound[(from * RATE as f64) as usize..].iter().position(|x| x.abs() > 0.1).unwrap();
    let before = sound(&h);
    h.key_press(Key::Num3);
    h.run_steps(2);
    // The second hit is 1,400 samples late: dragged onto its beat with the grid on.
    h.state_mut().run("ui.audio_editor", json!({"grid": true})).unwrap();
    let (a, b) = (place(&mut h, 0.5 + 1400.0 / 48_000.0, 0.5), place(&mut h, 0.505, 0.5));
    drag(&mut h, a, b);
    settle(&mut h);
    let after = sound(&h);
    assert_eq!(clip(&h, id).length, 4 * RATE as i64);
    assert!(next(&after, 0.4).abs_diff(24_000) < 200, "{}", next(&after, 0.4));
    assert!(after[48_000..] == before[48_000..], "what is past the next attack is untouched");
    assert_eq!(state(&mut h)["points"], 2, "the one moved and the next; the first is at the start");
    // The rest at once, then back to how it was played.
    h.state_mut().run("ui.audio_editor", json!({"do": "stretch"})).unwrap();
    settle(&mut h);
    let all = sound(&h);
    for n in 1..8 {
        let at = next(&all, f64::from(n) * 0.5 - 0.1);
        assert!(at.abs_diff(n as usize * 24_000) < 200, "hit {n} at {at}");
    }
    assert_eq!(h.state().engine.session().tracks[0].clips().len(), 1);
    // Alt+click lets one go.
    let points = state(&mut h)["points"].as_u64().unwrap();
    let third = place(&mut h, 1.5, 0.5);
    h.event(Event::ModifiersChanged(Modifiers::ALT));
    h.hover_at(third);
    h.run_steps(2);
    button(&mut h, third, true, Modifiers::ALT);
    button(&mut h, third, false, Modifiers::ALT);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    settle(&mut h);
    assert_eq!(state(&mut h)["points"].as_u64().unwrap(), points - 1);
    // Another method, with the points where they are.
    let was = sound(&h);
    h.state_mut().run("ui.audio_editor", json!({"method": "polyphonic"})).unwrap();
    settle(&mut h);
    let now = state(&mut h);
    assert_eq!((now["method"].as_str(), now["points"].as_u64()), (Some("polyphonic"), Some(points - 1)));
    assert!(sound(&h) != was);
    h.get_by_role_and_label(Role::Button, "Remove Warp").click();
    h.run_steps(3);
    assert!(sound(&h) == before, "the clip plays as it was recorded");
}

#[test]
fn the_magnet_takes_a_selection_to_a_near_line_and_q_quantizes() {
    let (mut h, id) = harness();
    h.state_mut().run("ui.audio_editor", json!({"grid": true})).unwrap();
    // A second is hundreds of points wide: 0.01 s is near a line, 0.2 s is not.
    let (a, b) = (place(&mut h, 1.01, 0.5), place(&mut h, 2.2, 0.5));
    drag(&mut h, a, b);
    let chosen = state(&mut h)["selection"].clone();
    assert!(near(&chosen[0], 1.0) && near(&chosen[1], 2.2), "{chosen}");
    assert_eq!(chosen[0], json!(RATE), "just on the line");
    h.key_press(Key::J);
    h.run_steps(3);
    drag(&mut h, a, b);
    assert_ne!(state(&mut h)["selection"][0], json!(RATE), "J lets go");
    h.key_press(Key::Q);
    h.run_steps(3);
    settle(&mut h);
    assert_eq!(state(&mut h)["points"], json!(7), "each attack after the first has its place on the grid");
    assert_eq!(clip(&h, id).length, 4 * RATE as i64);
    assert!(h.query_all_by_role_and_label(Role::Button, "Quantize").count() >= 1);
}

#[test]
fn the_song_tempo_window_finds_the_tempo_and_puts_the_session_on_it() {
    let (mut h, id) = harness();
    let app = h.state_mut();
    app.run("ui.audio_editor", json!({"close": true})).unwrap();
    let s = app.engine.session_mut();
    // 104 beats a minute from 0.4 s on, the first of four lower and louder.
    let beat = 60.0 / 104.0 * RATE as f64;
    let mut sound = vec![0.0_f32; 24 * RATE];
    for n in 0..38 {
        let at = (0.4 * RATE as f64 + beat * f64::from(n)) as usize;
        let (step, loud) = if n % 4 == 0 { (0.008, 0.9) } else { (0.05, 0.4) };
        for i in 0..7000 {
            sound[at + i] += (i as f32 * step).sin() * loud * (-(i as f32) / 1500.0).exp();
        }
    }
    let buffer = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![sound] };
    let source = soundcraft_engine::io::add_source(s, "song.wav", buffer, None, FileFormat::Wav);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Song"));
    let song = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(song, "Song", source, 0, 0, 24 * RATE as i64));
    app.run("edit.select", json!({"clips": [song.0]})).unwrap();
    app.run("window.song_tempo", json!({})).unwrap();
    let look = |h: &mut Harness<'_, SoundApp>| h.state_mut().run("ui.song_tempo", json!({})).unwrap();
    for _ in 0..4000 {
        h.run_steps(1);
        if look(&mut h)["busy"] == false {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    h.run_steps(3);
    let found = look(&mut h);
    assert_eq!((found["bpm"].as_f64(), found["steady"].as_bool()), (Some(104.0), Some(true)), "{found}");
    let bars = (found["first"].as_f64().unwrap() / RATE as f64 - 0.4) / (240.0 / 104.0);
    assert!((bars - bars.round()).abs() < 0.01, "{found}");
    h.get_by_role_and_label(Role::Button, "Put the Session on This Tempo").click();
    h.run_steps(4);
    let s = h.state().engine.session();
    assert_eq!(s.tempo.tempo_at_tick(0), 104.0);
    let begins = s.find_clip(song).unwrap().1.start as f64 + 0.4 * RATE as f64;
    let bars = begins / (beat * 4.0);
    assert!((bars - bars.round()).abs() * beat * 4.0 < 200.0, "the first bar begins at {begins}");
    // Again without moving: the beats are where the clip is now, so nothing changes.
    let tempos = s.tempo.tempos().len();
    h.state_mut().run("ui.song_tempo", json!({"do": "apply"})).unwrap();
    assert_eq!((h.state().engine.session().tempo.tempos().len(), tempos), (tempos, tempos));
    assert!((h.state().engine.session().find_clip(song).unwrap().1.start as f64 + 0.4 * RATE as f64 - begins).abs() < 3.0);
    let _ = id;
}
