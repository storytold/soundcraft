//! The toolbar's displays and the keys in them: what is under the pointer, clearing solos, mutes and freezes, the
//! count-off's length, looping from Play, and the switch for time code that can't be followed yet.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

const LEVEL: &str = "Level of the clip under the pointer";

fn harness(app: SoundApp) -> AppHarness {
    harness_sized(app, 1600.0)
}

fn harness_sized(app: SoundApp, width: f32) -> AppHarness {
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn demo() -> SoundApp {
    SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default())
}

fn point_at(h: &mut AppHarness, at: Pos2) {
    h.hover_at(at);
    h.run_steps(3);
}

/// What the display says about the pointer: the position and the level.
fn under_pointer(h: &AppHarness) -> (String, String) {
    let position = h.get_by_role_and_label(Role::Button, "Cursor").accesskit_node().description();
    let level = h.get_by(|n| n.role() == Role::Label && n.description().as_deref() == Some(LEVEL));
    (position.expect("a position or a dash"), level.value().expect("a level or a dash"))
}

fn decibels(level: &str) -> f32 {
    level.strip_suffix(" dB").and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("no level: {level}"))
}

fn click(h: &mut AppHarness, name: &str, button: PointerButton) {
    let at = h.get_by_label(name).rect().center();
    h.hover_at(at);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
}

#[test]
fn the_display_shows_the_position_and_the_level_under_the_pointer() {
    let mut h = harness(demo());
    let nothing = under_pointer(&h);
    let row = {
        let app = h.state();
        let kick = app.engine.session().tracks.iter().find(|t| t.name == "Kick").unwrap().id;
        app.edit_layout.rows.iter().find(|r| r.0 == kick.0).expect("the track is on screen").1
    };
    let left = h.state().edit_layout.timeline[0];
    let y = (row[1] + row[3]) / 2.0;
    // Somewhere in the clip, where the drum sounds.
    let (at, level) = (0..200)
        .find_map(|i| {
            let at = pos2(left + 2.0 + 4.0 * i as f32, y);
            point_at(&mut h, at);
            let level = under_pointer(&h).1;
            (level.ends_with(" dB") && !level.contains('∞') && decibels(&level) > -30.0).then_some((at, level))
        })
        .expect("the pointer finds the drum");
    let position = under_pointer(&h).0;

    point_at(&mut h, at + vec2(40.0, 0.0));
    assert_ne!(under_pointer(&h).0, position, "the position follows the pointer");
    assert!(decibels(&level) <= 0.1, "a clip at full scale is at 0 dB, not {level}");

    // Over the toolbar there is no position to show.
    point_at(&mut h, pos2(700.0, 60.0));
    assert_eq!(under_pointer(&h), nothing);
}

#[test]
fn a_quieter_clip_shows_a_lower_level() {
    let mut app = demo();
    let kick = app.engine.session().tracks.iter().find(|t| t.name == "Kick").unwrap();
    let (track, clips) = (kick.id, kick.clips().iter().map(|c| c.id.0).collect::<Vec<_>>());
    let gain = |app: &mut SoundApp, db: f32| app.run("clip.gain", json!({"clips": clips, "db": db})).unwrap();
    let loudest = |h: &mut AppHarness| {
        let row = h.state().edit_layout.rows.iter().find(|r| r.0 == track.0).unwrap().1;
        let left = h.state().edit_layout.timeline[0];
        (0..60)
            .map(|i| {
                point_at(h, pos2(left + 2.0 + 6.0 * i as f32, (row[1] + row[3]) / 2.0));
                under_pointer(h).1
            })
            .filter(|l| l.ends_with(" dB") && !l.contains('∞'))
            .map(|l| decibels(&l))
            .fold(f32::NEG_INFINITY, f32::max)
    };
    gain(&mut app, 0.0);
    let mut h = harness(app);
    let full = loudest(&mut h);
    gain(h.state_mut(), -6.0);
    h.run_steps(3);
    let quieter = loudest(&mut h);
    assert!((full - quieter - 6.0).abs() < 0.2, "6 dB less gain is 6 dB less level: {full} and {quieter}");
}

/// A file that goes on louder than the clip, and a second channel that a mono track doesn't play, are not in the level.
#[test]
fn the_level_counts_only_what_the_clip_plays() {
    use soundcraft_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};
    let level = |channels: Vec<Vec<f32>>, format: ChannelFormat, x: f32| {
        let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
        s.edit.zoom.samples_per_px = 48.0;
        let track = s.add_track(TrackKind::Audio, format, None);
        let clip = Clip::audio(s.new_clip_id(), "c", SourceId(900), 0, 0, 24_000);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        let audio = SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels });
        s.pool.insert(SourceId(900), std::sync::Arc::new(audio));
        let mut h = harness(SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default()));
        let (left, row) = (h.state().edit_layout.timeline[0], h.state().edit_layout.rows[0].1);
        point_at(&mut h, pos2(left + x, (row[1] + row[3]) / 2.0));
        under_pointer(&h).1
    };
    let (quiet, loud) = (vec![0.1; 48_000], vec![1.0; 48_000]);
    // The clip is 500 points wide. The loud half of the file begins where it ends.
    let louder_later = [vec![0.1; 24_000], vec![1.0; 24_000]].concat();
    assert_eq!(decibels(&level(vec![louder_later], ChannelFormat::Mono, 496.0)), -20.0);
    assert_eq!(decibels(&level(vec![quiet.clone(), loud.clone()], ChannelFormat::Mono, 250.0)), -20.0);
    assert_eq!(decibels(&level(vec![quiet, loud], ChannelFormat::Stereo, 250.0)), 0.0);
}

/// Audio played from disk has only an overview in memory, in runs that go on past the clip's edges. What is louder there
/// never counts, and the clip's own last samples do once they have been read.
#[test]
fn the_level_of_audio_played_from_disk_ends_with_the_clip() {
    use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};
    const CLIP: std::ops::Range<u64> = 1_000..25_000;
    // Full scale around the clip, and half of it in the clip's first and last ten samples.
    let sample = |frame: u64| match frame {
        f if !CLIP.contains(&f) => 1.0,
        f if !(CLIP.start + 10..CLIP.end - 10).contains(&f) => 0.5,
        _ => 0.1,
    };
    let read = move |start: u64, n: usize| Ok((start..start + n as u64).map(sample).collect());
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    s.edit.zoom.samples_per_px = 48.0;
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = Clip::audio(s.new_clip_id(), "c", SourceId(900), CLIP.start as i64, 0, (CLIP.end - CLIP.start) as i64);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.pool.insert(SourceId(900), soundcraft_mix::open_streamed_mono("t".as_ref(), 48_000, 480_000, read, None).unwrap());
    let mut h = harness(SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default()));
    let (left, row) = (h.state().edit_layout.timeline[0], h.state().edit_layout.rows[0].1);
    // The clip is 500 points wide.
    for x in [2.0, 498.0] {
        point_at(&mut h, pos2(left + x, (row[1] + row[3]) / 2.0));
        let start = std::time::Instant::now();
        loop {
            let level = decibels(&under_pointer(&h).1);
            assert!(level <= -6.0, "{level} dB at {x}: louder than the clip");
            if level == -6.0 {
                break;
            }
            assert!(start.elapsed().as_secs() < 20, "still {level} dB at {x}");
            std::thread::sleep(std::time::Duration::from_millis(5));
            h.run_steps(1);
        }
    }
}

/// The last sample of a stretched clip counts too, where dividing by the ratio comes out a hair before it.
#[test]
fn the_level_of_a_stretched_clip_played_from_disk_counts_its_last_sample() {
    use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};
    // 23,684 samples from frame 1,000 on at 1.1: the last one plays frame 22,530.
    const LAST: u64 = 22_530;
    let sample = |frame: u64| match frame {
        LAST => 0.5,
        f if f > LAST => 1.0,
        _ => 0.1,
    };
    let read = move |start: u64, n: usize| Ok((start..start + n as u64).map(sample).collect());
    let mut s = Session::new("t", soundcraft_time::SampleRate::HZ_48000);
    s.edit.zoom.samples_per_px = 48.0;
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut clip = Clip::audio(s.new_clip_id(), "c", SourceId(900), 1_000, 0, 23_684);
    clip.stretch = 1.1;
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.pool.insert(SourceId(900), soundcraft_mix::open_streamed_mono("t".as_ref(), 48_000, 480_000, read, None).unwrap());
    let mut h = harness(SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default()));
    let (left, row) = (h.state().edit_layout.timeline[0], h.state().edit_layout.rows[0].1);
    point_at(&mut h, pos2(left + 491.0, (row[1] + row[3]) / 2.0));
    let start = std::time::Instant::now();
    while decibels(&under_pointer(&h).1) != -6.0 {
        assert!(start.elapsed().as_secs() < 20, "{} at the end of the clip", under_pointer(&h).1);
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.run_steps(1);
    }
}

#[test]
fn the_mute_and_freeze_keys_light_and_clear_every_track() {
    let mut app = demo();
    app.run("mix.mute", json!({"tracks": ["Kick", "Bass"], "value": true})).unwrap();
    app.run("track.freeze", json!({"tracks": ["Kick"], "value": true})).unwrap();
    let mut h = harness(app);
    let muted = |h: &AppHarness| h.state().engine.session().tracks.iter().filter(|t| t.mixer.mute).count();
    let frozen = |h: &AppHarness| h.state().engine.session().tracks.iter().filter(|t| t.frozen).count();
    let lit = |h: &AppHarness, name: &str| h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled();
    for (name, held) in [("M, Clear All Mutes", &muted as &dyn Fn(&AppHarness) -> usize), ("Clear All Freezes", &frozen)] {
        assert!(held(&h) > 0, "{name}: there is something to clear");
        assert_eq!(lit(&h, name), Some(Toggled::True), "{name}");
        click(&mut h, name, PointerButton::Primary);
        assert_eq!((held(&h), lit(&h, name)), (0, Some(Toggled::False)), "{name}");
    }
}

#[test]
fn a_click_on_a_dark_key_leaves_no_undo_step() {
    let mut h = harness(demo());
    h.state_mut().run("mix.clear_solos", json!({})).unwrap();
    h.state_mut().run("mix.clear_mutes", json!({})).unwrap();
    let steps = h.state().engine.undo_history().len();
    for name in ["S, Solo: Clear All Solos", "M, Clear All Mutes", "Clear All Freezes"] {
        click(&mut h, name, PointerButton::Primary);
    }
    assert_eq!(h.state().engine.undo_history().len(), steps);
}

#[test]
fn the_count_offs_length_is_chosen_from_its_menu() {
    let mut h = harness(demo());
    assert_ne!(h.state().engine.session().edit.countoff_bars, 4);
    click(&mut h, "Count Off Length", PointerButton::Primary);
    click(&mut h, "4 bars", PointerButton::Primary);
    assert_eq!(h.state().engine.session().edit.countoff_bars, 4);
}

/// Play's menu is the toolbar's only switch for it, so it also works while the session plays.
#[test]
fn a_right_click_on_play_turns_looping_on_while_it_plays() {
    let mut h = harness(demo());
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(3);
    click(&mut h, "Play", PointerButton::Secondary);
    let item = h.get_by_role_and_label(Role::CheckBox, "Loop Playback").rect().center();
    h.hover_at(item);
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: item, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(3);
    assert!(h.state().engine.session().edit.loop_playback);
    assert!(h.query_by_role_and_label(Role::Button, "Play (Loop Playback)").is_some(), "Play says so");
}

/// What SoundCraft can't do yet is greyed out, with the reason.
#[test]
fn the_time_code_switch_and_the_macro_buttons_are_off_and_say_why() {
    let h = harness(demo());
    let letters = ["A", "B", "C", "D", "E", "F"].map(|l| format!("{l}, Macro Button"));
    for name in letters.iter().map(String::as_str).chain(["Transport Online"]) {
        let key = h.get_by_role_and_label(Role::Button, name);
        assert!(key.accesskit_node().is_disabled(), "{name}");
        assert!(key.accesskit_node().description().is_some_and(|why| !why.is_empty()), "{name}");
    }
}

#[test]
fn the_macro_buttons_need_no_scroll_bar() {
    let shown = |width| harness_sized(demo(), width).query_by_role_and_label(Role::Button, "A, Macro Button").is_some();
    assert!(shown(1600.0) && !shown(1470.0), "they show only in a window with room for them");
}

#[test]
fn the_solo_key_opens_the_solo_modes_by_right_click_and_by_keyboard() {
    let mut app = demo();
    app.run("mix.solo", json!({"tracks": [app.engine.session().tracks[0].id.0], "value": true})).unwrap();
    let mut h = harness(app);
    let key = "S, Solo: Clear All Solos";
    let latch = "Latch";
    let mode = |h: &AppHarness| h.state().engine.session().edit.solo_mode.clone();
    let soloed = |h: &AppHarness| h.state().engine.session().tracks.iter().any(|t| t.mixer.solo);

    assert!(h.query_by_label(latch).is_none());
    click(&mut h, key, PointerButton::Secondary);
    assert!(soloed(&h), "no solo was cleared");
    assert!(h.query_by_label(latch).is_some(), "the menu is open");
    let before = mode(&h);
    click(&mut h, "X-OR (Cancels Previous Solo)", PointerButton::Primary);
    assert_ne!(mode(&h), before);
    assert!(h.query_by_label(latch).is_none(), "a choice closes the menu");

    h.get_by_label(key).focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(3);
    assert!(h.query_by_label(latch).is_some() && soloed(&h));
}
