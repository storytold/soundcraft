//! The Workspace window: its list, with what is known of each file, and listening to a file
//! before importing it, by mouse and keyboard.

use egui::accesskit::Role;
use egui::{Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_ui_egui::{Services, SoundApp};
use std::time::{Duration, Instant};

/// The window open on a folder with a folder and three files, over the default audio device, or
/// the silent clock standing in for one. The audio in the files is silence.
fn workspace(seconds: usize) -> (Harness<'static, SoundApp>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Drums")).unwrap();
    let silence = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; 8_000 * seconds]] };
    let wav = craft_audio::encode(&silence, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    std::fs::write(dir.path().join("Bass.wav"), &wav).unwrap();
    std::fs::write(dir.path().join("Keys.wav"), &wav).unwrap();
    std::fs::write(dir.path().join("Song.mid"), b"MThd").unwrap();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let session = std::sync::Arc::new(app.engine.session().clone());
    app.set_player(Some(soundcraft_playback::Player::new(session)));
    app.player_mut().unwrap().silent = false;
    app.ui.show_workspace = true;
    app.ui.workspace_dir = dir.path().to_str().unwrap().to_owned();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    until(&mut h, |h| h.query_by_label("Reading the folder…").is_none() && h.query_by_label("Bass.wav").is_some());
    (h, dir)
}

/// Goes on until `done`: folders, details and waveforms are read on threads of their own.
fn until(h: &mut Harness<'_, SoundApp>, done: impl Fn(&Harness<'_, SoundApp>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done(h) {
        assert!(Instant::now() < deadline, "it never came");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
}

fn row_top(h: &Harness<'_, SoundApp>, name: &str) -> f32 {
    h.get_by_role_and_label(Role::ListBoxOption, name).rect().top()
}

/// Whether the waveform of the chosen file takes clicks: how long the file is, is known.
fn waveform_ready(h: &Harness<'_, SoundApp>) -> bool {
    !h.get_by_role_and_label(Role::Slider, "Preview position").accesskit_node().is_disabled()
}

fn preview_position(h: &Harness<'_, SoundApp>) -> f64 {
    h.state().player().unwrap().preview_status().unwrap().position
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(2);
}

fn click(h: &mut Harness<'_, SoundApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).click();
    h.run_steps(3);
}

fn focused_name(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

fn sounding(h: &Harness<'_, SoundApp>) -> bool {
    h.state().player().unwrap().preview_status().is_some()
}

fn preview(h: &mut Harness<'_, SoundApp>, name: &str) {
    click(h, Role::ListBoxOption, name);
    click(h, Role::Button, "Preview");
    assert!(sounding(h), "{}", h.state().ui.status);
}

#[test]
fn a_file_plays_without_touching_the_session_until_something_ends_it() {
    let (mut h, _dir) = workspace(60);
    let (before, revision, at) = (h.state().engine.session().clone(), h.state().engine.revision, h.state().engine.transport.position);
    preview(&mut h, "Bass.wav");
    assert!(h.state().ui.announcement.contains("Bass.wav"));
    click(&mut h, Role::Button, "Stop Preview");
    assert!(!sounding(&h), "the button stops it");
    preview(&mut h, "Bass.wav");
    click(&mut h, Role::ListBoxOption, "Keys.wav");
    assert!(!sounding(&h), "choosing another file stops it");
    preview(&mut h, "Keys.wav");
    let e = &h.state().engine;
    assert!(*e.session() == before && e.revision == revision && !e.can_undo(), "nothing of the session changed");
    assert!(!e.transport.playing && e.transport.position == at, "the transport stood still");
    h.state_mut().ui.show_workspace = false;
    h.run_steps(3);
    assert!(!sounding(&h), "closing the window stops it");
    h.state_mut().ui.show_workspace = true;
    h.run_steps(3);
    preview(&mut h, "Bass.wav");
    h.state_mut().run("transport.play", serde_json::json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().is_playing() && !sounding(&h), "playback stops it");
    assert!(h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled(), "and no other starts meanwhile");
}

#[test]
fn a_preview_ends_by_itself_and_a_damaged_file_says_so() {
    let (mut h, dir) = workspace(3);
    preview(&mut h, "Bass.wav");
    let deadline = Instant::now() + Duration::from_secs(60);
    while h.query_by_role_and_label(Role::Button, "Stop Preview").is_some() {
        assert!(Instant::now() < deadline, "it never ended");
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    std::fs::write(dir.path().join("Keys.wav"), "not audio").unwrap();
    click(&mut h, Role::ListBoxOption, "Keys.wav");
    click(&mut h, Role::Button, "Preview");
    // It is read on a thread of its own, which finds out.
    while sounding(&h) {
        assert!(Instant::now() < deadline, "it never failed");
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(2);
    let ui = &h.state().ui;
    assert!(ui.status.contains("Keys.wav") && ui.announcement == ui.status, "{}", ui.status);
}

#[test]
fn the_list_is_worked_from_the_keyboard() {
    let (mut h, dir) = workspace(60);
    h.get_by_role_and_label(Role::ListBoxOption, "Drums, folder").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_name(&h).as_deref(), Some("Bass.wav"));
    // One Tab stop for the list: Tab goes on to the button, and Enter presses it.
    press(&mut h, Key::Tab);
    assert_eq!(focused_name(&h).as_deref(), Some("Preview position"));
    press(&mut h, Key::Tab);
    assert_eq!(focused_name(&h).as_deref(), Some("Preview"));
    press(&mut h, Key::Enter);
    h.run_steps(2);
    assert!(sounding(&h), "{}", h.state().ui.status);
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
        h.run_steps(2);
    }
    assert_eq!(focused_name(&h).as_deref(), Some("Bass.wav"));
    press(&mut h, Key::End);
    assert_eq!(focused_name(&h).as_deref(), Some("Song.mid"));
    h.run_steps(2);
    assert!(!sounding(&h), "another file was chosen");
    assert!(h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled(), "a MIDI file isn't audio");
    press(&mut h, Key::Home);
    press(&mut h, Key::Enter);
    assert_eq!(std::path::Path::new(&h.state().ui.workspace_dir), dir.path().join("Drums"));
    until(&mut h, |h| h.query_by_label("Reading the folder…").is_none());
    h.run_steps(2);
    assert_eq!(focused_name(&h).as_deref(), Some("Parent folder"), "an empty folder leaves the way back");
    click(&mut h, Role::Button, "Parent folder");
    assert_eq!(std::path::Path::new(&h.state().ui.workspace_dir), dir.path());
}

/// A click gives the list the keyboard, and the session keeps its own keys: Space plays, and doesn't import the file.
#[test]
fn space_and_undo_still_reach_the_session_after_a_click_on_a_file() {
    let (mut h, _dir) = workspace(60);
    h.state_mut().run("track.new", serde_json::json!({"kind": "audio"})).unwrap();
    let tracks = h.state().engine.session().tracks.len();
    click(&mut h, Role::ListBoxOption, "Bass.wav");
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "Space plays the session");
    press(&mut h, Key::Space);
    assert!(!h.state().is_playing(), "and stops it");
    assert!(!h.state().ui.status.contains("Import"), "{}", h.state().ui.status);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(h.state().engine.session().tracks.len(), tracks - 1, "Undo reached the session");
}

/// A click anywhere on a file's line chooses it, and the list keeps the keyboard while another
/// application is in front, for keys sent through the control channel.
#[test]
fn a_click_beside_a_name_chooses_the_file_also_behind_another_app() {
    let (mut h, _dir) = workspace(60);
    let line = h.get_by_role_and_label(Role::ListBoxOption, "Bass.wav").rect();
    let end = line.right_center() - vec2(12.0, 0.0);
    h.event(egui::Event::WindowFocused(false));
    h.input_mut().focused = false;
    h.event(egui::Event::PointerMoved(end));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    assert!(!h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled(), "the file was chosen");
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "{}", h.state().ui.status);
}

#[test]
fn the_list_is_searched_and_sorted_by_what_the_files_say() {
    let (mut h, dir) = workspace(4);
    let short = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; 8_000]; 2] };
    let wav = craft_audio::encode(&short, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    std::fs::write(dir.path().join("Keys.wav"), wav).unwrap();
    assert!(row_top(&h, "Bass.wav") < row_top(&h, "Keys.wav"));
    click(&mut h, Role::Button, "Length, not sorted");
    // Keys.wav is the shorter one now. Folders stay first, and what has no length last.
    until(&mut h, |h| row_top(h, "Keys.wav") < row_top(h, "Bass.wav"));
    assert!(row_top(&h, "Drums, folder") < row_top(&h, "Keys.wav") && row_top(&h, "Bass.wav") < row_top(&h, "Song.mid"));
    let said = h.get_by_role_and_label(Role::ListBoxOption, "Keys.wav").accesskit_node().description().unwrap_or_default();
    assert!(said.contains("Stereo") && said.contains("8 k"), "a screen reader hears the details: {said}");
    click(&mut h, Role::Button, "Length, sorted ascending");
    assert!(row_top(&h, "Bass.wav") < row_top(&h, "Keys.wav"));
    h.get_by_role_and_label(Role::TextInput, "Search this folder").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("KEY".to_owned()));
    h.run_steps(2);
    assert!(h.query_by_label("Keys.wav").is_some() && h.query_by_label("Bass.wav").is_none() && h.query_by_label("Drums, folder").is_none());
    assert!(!h.state().is_playing(), "letters typed there are no shortcuts");
    h.event(egui::Event::Text("x".to_owned()));
    h.run_steps(2);
    assert!(h.query_by_label("No file here has that in its name.").is_some());
}

/// Another file under the pointer at the second click of a double-click would be imported instead.
#[test]
fn the_list_stays_in_order_when_the_person_goes_on_after_a_script() {
    use soundcraft_engine::file_access::{self, AutomationRoots};
    let (mut h, dir) = workspace(4);
    let short = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; 8_000]] };
    let wav = craft_audio::encode(&short, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    std::fs::write(dir.path().join("Keys.wav"), wav).unwrap();
    click(&mut h, Role::Button, "Length, not sorted");
    let known = |h: &Harness<'_, SoundApp>, name: &str| {
        h.get_by_role_and_label(Role::ListBoxOption, name).accesskit_node().description().is_some_and(|d| d.contains("8 k"))
    };
    let in_order = |h: &Harness<'_, SoundApp>| row_top(h, "Keys.wav") < row_top(h, "Bass.wav");
    let described = |h: &Harness<'_, SoundApp>| known(h, "Keys.wav") && known(h, "Bass.wav");
    until(&mut h, |h| described(h) && in_order(h));
    click(&mut h, Role::ListBoxOption, "Bass.wav");
    until(&mut h, waveform_ready);
    let agent = AutomationRoots::new(&[dir.path()], &[]).unwrap();
    // The person's own script, an agent that may read this folder, and the script after the agent.
    for (roots, reads_anew) in [(Some(AutomationRoots::local()), false), (agent, true), (Some(AutomationRoots::local()), false)] {
        file_access::confine(roots.as_ref(), || h.state_mut().run("ui.set", serde_json::json!({"workspace_volume": -6.0}))).unwrap();
        if reads_anew {
            h.run_steps(1);
            until(&mut h, |h| described(h) && in_order(h) && waveform_ready(h));
        }
        for _ in 0..3 {
            h.run_steps(1);
            assert!(described(&h) && in_order(&h) && waveform_ready(&h), "after the script");
        }
        h.get_by_role_and_label(Role::ListBoxOption, "Keys.wav").click();
        // After a takeover the files are read again: until then the rows keep their places, without details.
        for _ in 0..3 {
            h.run_steps(1);
            assert!(row_top(&h, "Keys.wav") < row_top(&h, "Bass.wav"), "after the person's click");
        }
        // Both descriptions must return under the person's scope.
        until(&mut h, |h| {
            assert!(in_order(h), "while the descriptions reload");
            described(h)
        });
        click(&mut h, Role::ListBoxOption, "Bass.wav");
        until(&mut h, waveform_ready);
    }
}

/// Links to files an agent may not read have no length while it uses the window, and are out of sight at the end.
#[cfg(unix)]
#[test]
fn files_an_agent_could_not_read_find_their_place_when_the_person_goes_on() {
    use soundcraft_engine::file_access::{self, AutomationRoots};
    let (mut h, dir) = workspace(1);
    let elsewhere = tempfile::tempdir().unwrap();
    let long = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; 24_000]] };
    let wav = craft_audio::encode(&long, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
    std::fs::write(elsewhere.path().join("Long.wav"), wav).unwrap();
    // In a folder of its own, listed with all its files: more of them than fit in the window.
    let folder = dir.path().join("Drums");
    for i in 0..80 {
        std::fs::copy(dir.path().join("Bass.wav"), folder.join(format!("Hit {i:02}.wav"))).unwrap();
    }
    std::os::unix::fs::symlink(elsewhere.path().join("Long.wav"), folder.join("Linked.wav")).unwrap();
    h.state_mut().run("ui.set", serde_json::json!({"workspace_dir": folder.to_str().unwrap()})).unwrap();
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Hit 00.wav").is_some());
    click(&mut h, Role::Button, "Length, not sorted");
    click(&mut h, Role::Button, "Length, sorted ascending");
    // Only the rows in sight are there at all.
    let linked = |h: &Harness<'_, SoundApp>| h.query_by_role_and_label(Role::ListBoxOption, "Linked.wav").is_some();
    until(&mut h, linked);
    let agent = AutomationRoots::new(&[folder.as_path()], &[]).unwrap();
    file_access::confine(agent.as_ref(), || h.state_mut().run("window.workspace", serde_json::json!({}))).unwrap();
    until(&mut h, |h| !linked(h) && h.query_by_role_and_label(Role::ListBoxOption, "Hit 03.wav").is_some());
    click(&mut h, Role::ListBoxOption, "Hit 03.wav");
    until(&mut h, linked);
}

#[test]
fn a_click_on_the_waveform_plays_from_there_and_the_keys_move_on() {
    let (mut h, _dir) = workspace(60);
    click(&mut h, Role::ListBoxOption, "Bass.wav");
    until(&mut h, waveform_ready);
    assert!(!sounding(&h), "choosing a file alone plays nothing");
    let rect = h.get_by_role_and_label(Role::Slider, "Preview position").rect();
    let at = rect.center();
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    let middle = preview_position(&h);
    assert!((25.0..35.0).contains(&middle), "{middle} of 60 seconds");
    press(&mut h, Key::ArrowLeft);
    assert!(preview_position(&h) < middle, "back");
    press(&mut h, Key::Home);
    assert!(preview_position(&h) < 5.0, "from the start");
}

#[test]
fn auto_play_plays_what_is_chosen_but_not_what_a_folder_begins_with() {
    let (mut h, dir) = workspace(60);
    std::fs::copy(dir.path().join("Bass.wav"), dir.path().join("Drums/Kick.wav")).unwrap();
    click(&mut h, Role::Button, "Auto Play");
    click(&mut h, Role::ListBoxOption, "Bass.wav");
    assert!(sounding(&h), "{}", h.state().ui.status);
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.state().ui.announcement.contains("Keys.wav"), sounding(&h), "the next one plays instead");
    assert!(sounding(&h));
    press(&mut h, Key::Home);
    assert!(!sounding(&h), "a folder makes no sound");
    press(&mut h, Key::Enter);
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Kick.wav").is_some());
    h.run_steps(3);
    assert!(!sounding(&h), "going into a folder plays nothing");
}

#[test]
fn a_folder_named_like_a_file_is_no_file() {
    let (mut h, dir) = workspace(1);
    std::fs::create_dir(dir.path().join("Loops.wav")).unwrap();
    until(&mut h, |h| h.query_by_label("Loops.wav, folder").is_some());
    click(&mut h, Role::Button, "Auto Play");
    let said = h.state().ui.status.clone();
    click(&mut h, Role::ListBoxOption, "Loops.wav, folder");
    assert!(!sounding(&h) && h.state().ui.status == said, "{}", h.state().ui.status);
    assert!(h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled());
}

#[test]
fn a_command_that_turns_to_another_folder_ends_the_preview_and_the_search() {
    let (mut h, dir) = workspace(60);
    std::fs::copy(dir.path().join("Bass.wav"), dir.path().join("Drums/Kick.wav")).unwrap();
    preview(&mut h, "Bass.wav");
    h.get_by_role_and_label(Role::TextInput, "Search this folder").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("bass".to_owned()));
    h.run_steps(2);
    let drums = dir.path().join("Drums");
    h.state_mut().run("ui.set", serde_json::json!({"workspace_dir": drums})).unwrap();
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Kick.wav").is_some());
    assert!(!sounding(&h));
    assert!(h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled(), "nothing is chosen there yet");
    // One asked for right after the change plays.
    let app = h.state_mut();
    app.run("ui.set", serde_json::json!({"workspace_dir": dir.path()})).unwrap();
    app.run("file.preview_audio", serde_json::json!({"path": dir.path().join("Bass.wav")})).unwrap();
    h.run_steps(3);
    assert!(sounding(&h), "{}", h.state().ui.status);
    // One asked for right before it doesn't.
    let app = h.state_mut();
    app.run("file.preview_stop", serde_json::json!({})).unwrap();
    app.run("file.preview_audio", serde_json::json!({"path": dir.path().join("Bass.wav")})).unwrap();
    app.run("ui.set", serde_json::json!({"workspace_dir": drums})).unwrap();
    h.run_steps(3);
    assert!(!sounding(&h));
}

/// Hidden, the app draws no windows, and closes this one all the same.
#[test]
fn a_command_that_closes_the_window_ends_the_preview_also_while_the_app_is_hidden() {
    let (mut h, dir) = workspace(60);
    for reopened in [false, true] {
        h.state_mut().run("window.workspace", serde_json::json!({})).unwrap();
        h.run_steps(2);
        let bass = dir.path().join("Bass.wav");
        h.state_mut().run("file.preview_audio", serde_json::json!({"path": bass})).unwrap();
        h.run_steps(2);
        assert!(sounding(&h), "{}", h.state().ui.status);
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        app.run("window.workspace_close", serde_json::json!({})).unwrap();
        if reopened {
            app.run("window.workspace", serde_json::json!({})).unwrap();
        }
        app.logic(&ctx);
        assert!(!sounding(&h));
    }
}

/// One script can open the window, ask for a preview and close the window again before anything is drawn.
#[test]
fn a_window_closed_before_it_was_drawn_leaves_no_preview_playing() {
    let (mut h, dir) = workspace(60);
    h.state_mut().run("window.workspace_close", serde_json::json!({})).unwrap();
    h.run_steps(2);
    let app = h.state_mut();
    app.run("window.workspace", serde_json::json!({})).unwrap();
    app.run("file.preview_audio", serde_json::json!({"path": dir.path().join("Bass.wav")})).unwrap();
    app.run("window.workspace_close", serde_json::json!({})).unwrap();
    h.run_steps(3);
    assert!(!sounding(&h), "{}", h.state().ui.status);
}

/// Thousands of files don't slow the window: only the rows on screen are drawn, and the last one is reached all the same.
#[test]
fn a_folder_of_thousands_draws_only_what_shows() {
    let (mut h, dir) = workspace(1);
    for i in 0..5_000 {
        std::fs::write(dir.path().join(format!("Take {i:04}.mid")), b"").unwrap();
    }
    h.state_mut().ui.show_workspace = false;
    h.run_steps(2);
    h.state_mut().ui.show_workspace = true;
    until(&mut h, |h| h.query_by_label("Take 0000.mid").is_some());
    assert!(h.query_all_by_role(Role::ListBoxOption).count() < 200);
    h.get_by_role_and_label(Role::ListBoxOption, "Drums, folder").focus();
    h.run_steps(2);
    press(&mut h, Key::End);
    h.run_steps(2);
    assert_eq!(focused_name(&h).as_deref(), Some("Take 4999.mid"));
}

/// The window keeps the size the user gives it, wide or narrow, with every control in it.
#[test]
fn the_window_keeps_its_size() {
    let (mut h, _dir) = workspace(4);
    click(&mut h, Role::ListBoxOption, "Bass.wav");
    let window = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Window, "Workspace").rect();
    let corner = window(&h).max;
    h.run_steps(20);
    assert_eq!(window(&h).max, corner, "it grew by itself");
    for name in ["Loop", "Auto Play", "Loop", "Auto Play"] {
        click(&mut h, Role::Button, name);
        assert_eq!(window(&h).max, corner, "{name} made it grow");
    }
    h.drag_at(corner - vec2(2.0, 2.0));
    h.run_steps(1);
    let to = corner - vec2(360.0, 40.0);
    h.event(egui::Event::PointerMoved(to));
    h.run_steps(5);
    h.drop_at(to);
    h.run_steps(3);
    let narrow = window(&h);
    assert!(narrow.max.x < corner.x - 200.0, "{narrow:?}");
    h.run_steps(20);
    assert_eq!(window(&h), narrow, "it grew by itself");
    for (role, name) in [(Role::Button, "Preview"), (Role::Button, "Loop"), (Role::Button, "Auto Play"), (Role::Slider, "Volume")] {
        assert!(narrow.contains_rect(h.get_by_role_and_label(role, name).rect()), "{name}");
    }
}

#[test]
fn a_folder_kept_as_a_favorite_is_one_click_away() {
    let (mut h, dir) = workspace(4);
    let before = serde_json::to_value(&h.state().ui).unwrap();
    click(&mut h, Role::Button, "Favorite folder");
    assert_eq!(h.state().ui.workspace_favorites, [dir.path()]);
    soundcraft_ui_egui::panels::windows::recall_configuration(h.state_mut(), &before).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().ui.workspace_favorites, [dir.path()], "a window configuration from before doesn't take it away");
    h.get_by_role_and_label(Role::ListBoxOption, "Drums, folder").focus();
    h.run_steps(2);
    press(&mut h, Key::Home);
    press(&mut h, Key::Enter);
    assert_eq!(std::path::Path::new(&h.state().ui.workspace_dir), dir.path().join("Drums"));
    let name = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
    click(&mut h, Role::Button, &name);
    assert_eq!(std::path::Path::new(&h.state().ui.workspace_dir), dir.path());
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Bass.wav").is_some());
    click(&mut h, Role::Button, "Favorite folder");
    assert!(h.state().ui.workspace_favorites.is_empty() && h.query_by_role_and_label(Role::Button, &name).is_none());
}

/// Drags the row of `name` to `to`, without letting go.
fn drag_row(h: &mut Harness<'_, SoundApp>, name: &str, to: egui::Pos2) {
    let from = h.get_by_role_and_label(Role::ListBoxOption, name).rect().center();
    h.drag_at(from);
    h.run_steps(1);
    for part in [0.3, 0.7, 1.0] {
        h.hover_at(from.lerp(to, part));
        h.run_steps(1);
    }
}

#[test]
fn a_file_dragged_onto_a_track_lands_there_and_nowhere_else() {
    let (mut h, _dir) = workspace(1);
    let window = h.get_by_role_and_label(Role::ListBoxOption, "Bass.wav").rect();
    // The lowest audio track in view, clear of the window.
    let (track, lane) = {
        let app = h.state();
        let tl = app.edit_layout.timeline;
        let audio = |id: &u64| app.engine.session().tracks.iter().any(|t| t.id.0 == *id && t.kind == soundcraft_model::TrackKind::Audio);
        let mut rows = app.edit_layout.rows.iter().filter(|(id, r)| audio(id) && r[3] <= tl[3]);
        let (id, r) = rows.next_back().unwrap();
        (*id, egui::pos2(tl[2] - 60.0, f32::midpoint(r[1], r[3])))
    };
    assert!(lane.x > window.right() || lane.y > window.bottom() + 300.0, "{lane:?} is under the window {window:?}");
    let clips = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().map(|t| (t.id.0, t.clips().len())).collect::<Vec<_>>();
    let before = clips(&h);
    let undo = h.state().engine.undo_history().len();

    // Let go over the window, or after Escape, it goes nowhere.
    drag_row(&mut h, "Bass.wav", window.center() + vec2(0.0, 40.0));
    h.drop_at(window.center() + vec2(0.0, 40.0));
    h.run_steps(3);
    drag_row(&mut h, "Bass.wav", lane);
    press(&mut h, Key::Escape);
    h.drop_at(lane);
    h.run_steps(3);
    assert!(h.state().ui.show_workspace, "Escape only ends the drag");
    assert_eq!((clips(&h), h.state().engine.undo_history().len()), (before.clone(), undo));

    drag_row(&mut h, "Bass.wav", lane);
    h.drop_at(lane);
    until(&mut h, |h| clips(h) != before);
    let grown: Vec<_> = clips(&h).iter().zip(&before).filter(|(a, b)| a != b).map(|(a, _)| a.0).collect();
    assert_eq!(grown, [track]);
    assert_eq!(h.state().engine.undo_history().len(), undo + 1);
}

/// A new favorite is saved at once, as a new recent session is, and not only when the app is closed.
#[test]
fn a_new_favorite_is_saved_at_once() {
    let (mut h, _dir) = workspace(1);
    h.state_mut().take_recent_changed();
    click(&mut h, Role::Button, "Favorite folder");
    assert_eq!(h.state().ui.workspace_favorites.len(), 1);
    assert!(h.state_mut().take_recent_changed());
}

/// A spot on the lowest audio track in view, clear of the window.
fn lane(h: &Harness<'_, SoundApp>) -> egui::Pos2 {
    let app = h.state();
    let tl = app.edit_layout.timeline;
    let audio = |id: u64| app.engine.session().tracks.iter().any(|t| t.id.0 == id && t.kind == soundcraft_model::TrackKind::Audio);
    let (_, r) = app.edit_layout.rows.iter().rev().find(|(id, r)| audio(*id) && r[3] <= tl[3]).unwrap();
    egui::pos2(tl[2] - 60.0, f32::midpoint(r[1], r[3]))
}

/// Every clip's track and place.
fn clips_of(h: &Harness<'_, SoundApp>) -> Vec<(u64, i64)> {
    let tracks = &h.state().engine.session().tracks;
    tracks.iter().flat_map(|t| t.clips().iter().map(|c| (t.id.0, c.start))).collect()
}

/// The clips of every track after "Bass.wav" was dragged onto a lane and let go there, with what `then` gives for that
/// spot in the same input as the release.
fn clips_after(then: impl Fn(egui::Pos2) -> Option<egui::Event>) -> Vec<(u64, i64)> {
    let (mut h, _dir) = workspace(1);
    let clips = clips_of;
    let lane = lane(&h);
    let before = clips(&h);
    drag_row(&mut h, "Bass.wav", lane);
    let up = egui::Event::PointerButton { pos: lane, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend(std::iter::once(up).chain(then(lane)));
    for _ in 0..150 {
        h.run_steps(1);
        if clips(&h) != before {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    clips(&h)
}

#[test]
fn a_dragged_file_lands_where_it_was_let_go() {
    use egui::{Event, PointerButton::Primary};
    let there = clips_after(|_| None);
    assert_ne!(there, clips_of(&workspace(1).0), "it landed");
    assert_eq!(clips_after(|p| Some(Event::PointerMoved(p - vec2(200.0, 0.0)))), there, "the mouse moved on");
    let again = |p| Event::PointerButton { pos: p - vec2(200.0, 0.0), button: Primary, pressed: true, modifiers: Modifiers::NONE };
    assert_eq!(clips_after(|p| Some(again(p))), there, "the button is down again");
    assert_eq!(clips_after(|_| Some(Event::PointerGone)), there, "a finger or a pen");
}

/// A finger that goes up the list scrolls it, one that goes sideways takes the file along.
#[test]
fn a_swipe_over_the_files_scrolls_them() {
    let (mut h, dir) = workspace(1);
    for i in 0..60 {
        std::fs::copy(dir.path().join("Bass.wav"), dir.path().join(format!("Take {i:02}.wav"))).unwrap();
    }
    let row = |h: &Harness<'_, SoundApp>| h.query_by_role_and_label(Role::ListBoxOption, "Take 03.wav").map(|n| n.rect());
    until(&mut h, |h| row(h).is_some());
    let at = row(&h).unwrap().center();
    let touch = |h: &mut Harness<'_, SoundApp>, phase, pos: egui::Pos2| {
        let (device_id, id) = (egui::TouchDeviceId(1), egui::TouchId(1));
        h.event(egui::Event::Touch { device_id, id, phase, pos, force: None });
        h.event(egui::Event::PointerMoved(pos));
        if let egui::TouchPhase::Start | egui::TouchPhase::End = phase {
            let pressed = phase == egui::TouchPhase::Start;
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(2);
    };
    let clips = |h: &Harness<'_, SoundApp>| h.state().engine.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
    let lane = lane(&h);
    let before = clips(&h);
    let swipe = |h: &mut Harness<'_, SoundApp>, way: egui::Vec2| {
        touch(h, egui::TouchPhase::Start, at);
        for part in [0.3, 0.6, 1.0] {
            touch(h, egui::TouchPhase::Move, at + way * part);
        }
        h.run_steps(3);
        let y = row(h).map(|r| r.center().y);
        touch(h, egui::TouchPhase::End, at + way);
        y
    };
    let y = swipe(&mut h, vec2(0.0, -40.0));
    assert!(y.is_some_and(|y| y < at.y - 30.0), "{y:?} from {}", at.y);
    assert_eq!(clips(&h), before);
    // Back down, for the same file to be under the finger again.
    swipe(&mut h, vec2(0.0, 60.0));
    assert_eq!(swipe(&mut h, lane - at), Some(at.y), "the list stays where it is");
    until(&mut h, |h| clips(h) > before);
    // The system takes the touch away: the file isn't dragged any more, and the next tap lets go of nothing.
    let before = clips(&h);
    touch(&mut h, egui::TouchPhase::Start, at);
    touch(&mut h, egui::TouchPhase::Move, lane);
    h.event(egui::Event::Touch { device_id: egui::TouchDeviceId(1), id: egui::TouchId(1), phase: egui::TouchPhase::Cancel, pos: lane, force: None });
    h.event(egui::Event::PointerGone);
    h.run_steps(2);
    touch(&mut h, egui::TouchPhase::Start, lane);
    touch(&mut h, egui::TouchPhase::End, lane);
    for _ in 0..30 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(clips(&h), before);
}

/// Going to a favorite opens nothing of the folder that is left, and the list there takes the keyboard.
#[test]
fn a_favorite_opens_nothing_of_the_folder_before() {
    let (mut h, dir) = workspace(1);
    std::fs::copy(dir.path().join("Bass.wav"), dir.path().join("Drums/Kick.wav")).unwrap();
    click(&mut h, Role::Button, "Favorite folder");
    click(&mut h, Role::ListBoxOption, "Drums, folder");
    press(&mut h, Key::Enter);
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Kick.wav").is_some());
    let tracks = h.state().engine.session().tracks.len();
    let name = dir.path().file_name().unwrap().to_str().unwrap();
    h.get_by_role_and_label(Role::Button, name).focus();
    h.run_steps(2);
    press(&mut h, Key::Enter);
    until(&mut h, |h| h.query_by_role_and_label(Role::ListBoxOption, "Bass.wav").is_some());
    for _ in 0..50 {
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().engine.session().tracks.len(), tracks, "{}", h.state().ui.status);
    assert_eq!(focused_name(&h).as_deref(), Some("Drums, folder"));
}
