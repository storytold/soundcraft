//! Pinned tracks, the volume's trim, timecode, the folders of new takes, and tracks as objects: what the last View, Options and
//! Setup entries do in the window.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::AutoParam;
use soundcraft_ui_egui::{Services, SoundApp};

fn harness_with(tracks: usize, services: Services) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, services);
    for i in 0..tracks {
        app.run("track.new", json!({"name": format!("T{i}")})).unwrap();
    }
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn harness(tracks: usize) -> Harness<'static, SoundApp> {
    harness_with(tracks, Services::default())
}

fn run(h: &mut Harness<'_, SoundApp>, id: &str, params: serde_json::Value) {
    h.state_mut().run(id, params).unwrap();
    h.run_steps(3);
}

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool) {
    h.hover_at(pos);
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn row(h: &Harness<'_, SoundApp>, name: &str) -> [f32; 4] {
    let id = h.state().engine.session().tracks.iter().find(|t| t.name == name).unwrap().id.0;
    h.state().edit_layout.rows.iter().find(|r| r.0 == id).unwrap().1
}

fn texts(h: &Harness<'_, SoundApp>) -> Vec<String> {
    let text = |s: &egui::epaint::ClippedShape| match &s.shape {
        egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
        _ => None,
    };
    h.output().shapes.iter().filter_map(text).collect()
}

#[test]
fn a_pinned_track_stays_at_the_top_while_the_others_scroll_under_it() {
    let mut h = harness(20);
    run(&mut h, "view.edit_pinned_tracks", json!({"value": true}));
    let top = h.state().edit_layout.timeline[1];
    let before = row(&h, "T5");
    h.get_by_role_and_label(Role::Button, "Pin at the top, T3").click();
    h.run_steps(3);
    assert!(h.state().engine.session().tracks.iter().find(|t| t.name == "T3").unwrap().pinned);
    let pinned = row(&h, "T3");
    assert!((pinned[1] - top).abs() < 1.0, "{pinned:?} at the top, {top}");
    assert!(row(&h, "T0")[1] >= pinned[3], "the others begin below it");
    assert!((row(&h, "T5")[1] - before[1]).abs() < 1.0, "and those after its old place are where they were");
    h.state_mut().edit_layout.scroll_y = 400.0;
    h.run_steps(3);
    assert_eq!(row(&h, "T3"), pinned, "it does not scroll");
    assert!(row(&h, "T0")[1] < pinned[3], "the others do");
    // A click on it reaches it, not the track that scrolled behind it.
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(2);
    let plate = h.get_by_role_and_label(Role::Button, "T3 track name").rect().center();
    press(&mut h, plate, true);
    press(&mut h, plate, false);
    let s = h.state().engine.session();
    let id = s.tracks.iter().find(|t| t.name == "T3").unwrap().id;
    assert_eq!(s.edit.selected_tracks.to_vec(), [id]);
    // Turned off, it is in its place again.
    run(&mut h, "view.edit_pinned_tracks", json!({"value": false}));
    h.state_mut().edit_layout.scroll_y = 0.0;
    h.run_steps(3);
    assert!(row(&h, "T3")[1] > row(&h, "T2")[1]);
}

#[test]
fn the_trim_playlist_is_drawn_in_place_of_the_volume_and_composite_shows_both() {
    let mut h = harness(1);
    run(&mut h, "track.view", json!({"track": "T0", "view": "volume"}));
    run(&mut h, "automation.set_point", json!({"track": "T0", "param": "volume", "at": 0, "value": -12.0}));
    run(&mut h, "view.automation_trim_playlist", json!({"value": true}));
    run(&mut h, "edit.tool", json!({"tool": "pencil"}));
    let [_, y0, x1, y1] = row(&h, "T0");
    let x = h.state().edit_layout.timeline[0] + 200.0;
    assert!(x < x1);
    // A quarter of the way down: half way up from none to the most, +12 dB.
    let at = pos2(x, y0 + (y1 - y0) * 0.25);
    press(&mut h, at, true);
    press(&mut h, at, false);
    let t = h.state().engine.session().tracks[0].clone();
    let trim = t.lane(&soundcraft_engine::cmd::trim_param()).expect("a trim lane");
    assert!(trim.points.iter().any(|p| (p.value - 12.0).abs() < 3.0), "{:?}", trim.points);
    assert_eq!(t.lane(&AutoParam::Volume).unwrap().points.len(), 1, "the volume is left alone");
    assert!(!texts(&h).iter().any(|t| t == "Composite"));
    run(&mut h, "view.automation_composite_playlist", json!({"value": true}));
    assert!(texts(&h).iter().any(|t| t == "Composite"));
}

/// The bytes of MIDI timecode `h:m:s:f` at 25 frames.
fn quarter_frames(code: [u8; 4]) -> [u8; 8] {
    let [h, m, s, f] = code;
    [f & 15, 0x10 | f >> 4, 0x20 | s & 15, 0x30 | s >> 4, 0x40 | m & 15, 0x50 | m >> 4, 0x60 | h & 15, 0x72 | h >> 4]
}

#[test]
fn online_playback_starts_and_stops_with_the_timecode() {
    let mut h = harness(1);
    h.state_mut().midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Sync".into()]));
    h.state_mut().engine.session_mut().frame_rate = soundcraft_time::FrameRate::Fps25;
    h.state_mut().ui.show_transport = true;
    run(&mut h, "view.transport_synchronization", json!({"value": true}));
    let feed = std::sync::Arc::clone(h.state().midi_inputs.as_ref().unwrap().feed());
    let send = |code: [u8; 4]| quarter_frames(code).iter().for_each(|b| feed.receive(0, &[0xF1, *b]));
    send([0, 0, 10, 0]);
    h.run_steps(2);
    assert!(!h.state().is_playing(), "offline, it is only shown");
    assert!(h.query_by_label("00:00:10:00 · 25").is_some());
    h.get_by_label("Online").click();
    h.run_steps(1);
    send([0, 0, 10, 0]);
    h.run_steps(3);
    assert!(h.state().is_playing());
    let at = h.state().engine.transport.position;
    assert!((480_000..520_000).contains(&at), "{at}");
    // Stopped by hand, it stays stopped while the timecode goes on.
    run(&mut h, "transport.stop", json!({}));
    send([0, 0, 11, 0]);
    h.run_steps(3);
    assert!(!h.state().is_playing());
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.run_steps(3);
    send([0, 0, 20, 0]);
    h.run_steps(3);
    assert!(h.state().is_playing(), "it stopped and began again");
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.run_steps(3);
    assert!(!h.state().is_playing(), "the timecode is over");
}

#[test]
fn disk_allocation_chooses_a_folder_for_all_tracks_or_one() {
    let dir = tempfile::tempdir().unwrap();
    let picked = dir.path().to_path_buf();
    let services = Services { pick_folder: Some(Box::new(move |_| Some(picked.clone()))), ..Default::default() };
    let mut h = harness_with(2, services);
    run(&mut h, "window.disk_allocation", json!({}));
    h.get_by_role_and_label(Role::Button, "Choose…, T1").click();
    h.run_steps(3);
    let set = h.state_mut().engine.execute("setup.disk_allocation", &json!({})).unwrap();
    let path = dir.path().to_string_lossy().into_owned();
    assert_eq!((set["root"].as_str(), set["tracks"][1]["path"].as_str()), (Some("Audio Files"), Some(path.as_str())), "{set}");
    h.get_by_role_and_label(Role::Button, "Default, T1").click();
    h.run_steps(3);
    let set = h.state_mut().engine.execute("setup.disk_allocation", &json!({})).unwrap();
    assert_eq!(set["tracks"][1]["path"], "Audio Files");
}

#[test]
fn a_track_is_made_an_object_in_the_edit_and_mix_windows() {
    let mut h = harness(2);
    let object = |h: &Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        s.tracks.iter().map(|t| s.edit.flag(&format!("object.{}", t.id.0))).collect::<Vec<_>>()
    };
    run(&mut h, "view.edit_object", json!({"value": true}));
    h.get_by_role_and_label(Role::Button, "Object, T1").click();
    h.run_steps(3);
    assert_eq!(object(&h)[..2], [false, true]);
    run(&mut h, "window.mix", json!({}));
    run(&mut h, "view.mix_section", json!({"section": "object"}));
    h.get_by_role_and_label(Role::Button, "Object, T1").click();
    h.run_steps(3);
    assert_eq!(object(&h)[..2], [false, false]);
}
