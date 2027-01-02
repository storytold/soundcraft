use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, dialogs, menus};

fn harness() -> Harness<'static, SoundApp> {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

fn steps(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..4 {
        h.step();
    }
}

fn click(h: &mut Harness<'_, SoundApp>, label: &str) {
    h.get_by_label(label).click();
    steps(h);
}

fn close_session(h: &mut Harness<'_, SoundApp>) {
    menus::invoke_menu(h.state_mut(), "session.close", "File > Close Session");
    steps(h);
}

fn mute_kick(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().run("mix.mute", json!({"track": "Kick"})).unwrap();
}

#[test]
fn closing_a_modified_session_asks_first() {
    let mut h = harness();
    let tracks = h.state().engine.session().tracks.len();
    h.state_mut().run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000})).unwrap();
    close_session(&mut h);
    assert!(h.state().dialogs.open.is_none(), "a selection alone is not a change");
    assert!(h.state().engine.session().tracks.is_empty());

    let mut h = harness();
    mute_kick(&mut h);
    close_session(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    click(&mut h, "Cancel");
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().engine.session().tracks.len(), tracks);

    close_session(&mut h);
    click(&mut h, "Don't Save");
    assert!(h.state().engine.session().tracks.is_empty());

    let mut h = harness();
    mute_kick(&mut h);
    menus::invoke_menu(h.state_mut(), "app.quit", "");
    steps(&mut h);
    assert!(!h.state().quit_requested);
    click(&mut h, "Don't Save");
    assert!(h.state().quit_requested);
}

#[test]
fn document_command_status_clears_only_when_the_replacement_commits() {
    let mut h = harness();
    h.state_mut().run("track.view", json!({"track": "Kick", "view": "nonsense"})).unwrap_err();
    let old_status = h.state().ui.status.clone();
    assert!(old_status.contains("unknown view"), "{old_status}");
    let old_name = h.state().engine.session().name.clone();

    h.state_mut().run("track.rename", json!({"track": "Kick", "name": "Renamed"})).unwrap();
    assert_eq!(h.state().ui.status, old_status);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().engine.session().track_by_name("Kick").is_some());
    assert_eq!(h.state().ui.status, old_status);
    mute_kick(&mut h);

    let params = json!({"name": "Fresh Session"});
    dialogs::run_or_ask(h.state_mut(), "session.new", params.clone()).unwrap();
    steps(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    click(&mut h, "Cancel");
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().engine.session().name, old_name);
    assert_eq!(h.state().ui.status, old_status);

    dialogs::run_or_ask(h.state_mut(), "session.new", params).unwrap();
    steps(&mut h);
    click(&mut h, "Don't Save");
    assert_eq!(h.state().engine.session().name, "Fresh Session");
    assert!(h.state().ui.status.is_empty());

    h.state_mut().run("session.open", json!({})).unwrap_err();
    assert_eq!(h.state().engine.session().name, "Fresh Session");
    assert!(h.state().ui.status.contains("`path` required"), "{}", h.state().ui.status);
    open_bytes(&mut h);
    assert_eq!(h.state().ui.status, "Opened Other.scraft");
}

#[test]
fn localized_duplicate_track_rename_status_clears_on_committed_new() {
    let mut h = harness();
    let track = h.state().engine.session().track_by_name("Kick").unwrap().id;
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::Spanish;
    h.state_mut().dialogs.open_rename_track(track, "Kick");
    steps(&mut h);
    h.event(egui::Event::Text("Keys".into()));
    h.step();
    h.key_press(egui::Key::Enter);
    steps(&mut h);

    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().engine.session().track(track).unwrap().name, "Kick");
    let status = &h.state().ui.status;
    assert!(status.contains("ya existe una pista llamada `Keys`"), "{status}");

    dialogs::run_or_ask(h.state_mut(), "session.new", json!({"name": "Fresh Session"})).unwrap();
    steps(&mut h);
    assert_eq!(h.state().engine.session().name, "Fresh Session");
    assert!(h.state().ui.status.is_empty());
}

#[test]
fn localized_empty_clip_rename_status_clears_on_committed_new() {
    let mut h = harness();
    let clip = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::Spanish;
    h.state_mut().dialogs.open_rename_clip(clip, "");
    steps(&mut h);
    h.key_press(egui::Key::Enter);
    steps(&mut h);

    assert!(h.state().dialogs.open.is_none());
    assert!(!h.state().ui.status.is_empty());

    dialogs::run_or_ask(h.state_mut(), "session.new", json!({"name": "Fresh Session"})).unwrap();
    steps(&mut h);
    assert_eq!(h.state().engine.session().name, "Fresh Session");
    let status = &h.state().ui.status;
    assert!(status.is_empty(), "{status}");
}

#[test]
fn replacement_preserves_a_newer_device_warning_or_explicit_status() {
    let mut h = harness();
    h.state_mut().run("track.view", json!({"track": "Kick", "view": "nonsense"})).unwrap_err();
    // Stand in for watch_output without opening an audio device.
    let warning = "Audio output: Test Device is unavailable. Use Reconnect audio device.";
    h.state_mut().ui.status = warning.into();
    h.state_mut().run("session.new", json!({"template": "demo"})).unwrap();
    assert_eq!(h.state().ui.status, warning);

    h.state_mut().run("track.view", json!({"track": "Kick", "view": "nonsense"})).unwrap_err();
    let explicit_status = h.state().ui.status.clone();
    let state = h.state_mut().run("ui.set", json!({"status": explicit_status})).unwrap();
    assert_eq!(state["ui"]["status"].as_str(), Some(explicit_status.as_str()));
    h.state_mut().run("session.new", json!({})).unwrap();
    assert_eq!(h.state().ui.status, explicit_status);
}

#[test]
fn save_in_the_question_saves_before_closing() {
    let dir = std::env::temp_dir().join(format!("soundcraft-save-changes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();

    let mut h = harness();
    mute_kick(&mut h);
    close_session(&mut h);
    click(&mut h, "Save");
    match &mut h.state_mut().dialogs.open {
        Some(Dialog::PathPrompt { cmd, path: p, .. }) if cmd == "session.save_as" => p.clone_from(&path),
        other => panic!("expected Save As, got {other:?}"),
    }
    steps(&mut h);
    click(&mut h, "OK");
    assert!(h.state().engine.session().tracks.is_empty());

    h.state_mut().run("session.open", json!({"path": path})).unwrap();
    assert!(h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute);
    h.state_mut().run("mix.mute", json!({"track": "Kick"})).unwrap();
    close_session(&mut h);
    click(&mut h, "Save");
    assert!(h.state().dialogs.open.is_none());
    assert!(h.state().engine.session().tracks.is_empty());
    h.state_mut().run("session.open", json!({"path": path})).unwrap();
    assert!(!h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dont_save_lets_open_session_replace_the_modified_one() {
    let dir = std::env::temp_dir().join(format!("soundcraft-save-changes-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();

    let mut h = harness();
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    mute_kick(&mut h);
    dialogs::run_or_ask(h.state_mut(), "session.open", json!({"path": path})).unwrap();
    steps(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    click(&mut h, "Don't Save");
    // The session is read on a thread of its own, which can take a while.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while h.state().opening.busy() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
        h.step();
    }
    assert!(h.state().dialogs.open.is_none());
    assert!(!h.state().engine.is_dirty(), "the open went through and dropped the change");
    assert!(!h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn enter_on_a_focused_cancel_neither_saves_nor_closes() {
    let mut h = harness();
    let tracks = h.state().engine.session().tracks.len();
    mute_kick(&mut h);
    close_session(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    h.get_by_label("Cancel").focus();
    steps(&mut h);
    h.event(egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    steps(&mut h);
    assert!(h.state().dialogs.open.is_none(), "no Save As dialog follows");
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
    assert!(h.state().engine.is_dirty());
}

/// A session the browser read: an empty one, so opening it is easy to see.
fn session_bytes() -> Vec<u8> {
    soundcraft_engine::Engine::default().session().to_json().unwrap().into_bytes()
}

fn open_bytes(h: &mut Harness<'_, SoundApp>) {
    dialogs::open_session_bytes(h.state_mut(), "Other.scraft".into(), session_bytes());
    steps(h);
}

#[test]
fn a_session_read_in_the_browser_asks_before_replacing_a_modified_one() {
    let mut h = harness();
    open_bytes(&mut h);
    assert!(h.state().dialogs.open.is_none(), "an unmodified session is replaced without asking");
    assert!(h.state().engine.session().tracks.is_empty());

    let mut h = harness();
    let tracks = h.state().engine.session().tracks.len();
    mute_kick(&mut h);
    open_bytes(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    click(&mut h, "Cancel");
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(!h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute, "Cancel keeps the undo history");

    mute_kick(&mut h);
    open_bytes(&mut h);
    click(&mut h, "Don't Save");
    assert!(h.state().engine.session().tracks.is_empty());
}

#[test]
fn save_in_the_question_saves_before_opening_a_session_read_in_the_browser() {
    let dir = std::env::temp_dir().join(format!("soundcraft-save-changes-bytes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Song.scraft").to_string_lossy().into_owned();

    let mut h = harness();
    mute_kick(&mut h);
    open_bytes(&mut h);
    click(&mut h, "Save");
    match &mut h.state_mut().dialogs.open {
        Some(Dialog::PathPrompt { cmd, path: p, .. }) if cmd == "session.save_as" => p.clone_from(&path),
        other => panic!("expected Save As, got {other:?}"),
    }
    steps(&mut h);
    click(&mut h, "OK");
    assert!(h.state().engine.session().tracks.is_empty());
    h.state_mut().run("session.open", json!({"path": path})).unwrap();
    assert!(h.state().engine.session().track_by_name("Kick").unwrap().mixer.mute);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A question that ends without its action done (Cancel, or the action failing) is counted, so a
/// caller that queued work behind it can drop that work.
#[test]
fn the_question_counts_a_canceled_or_failed_decision() {
    let mut h = harness();
    mute_kick(&mut h);
    let gone = std::env::temp_dir().join(format!("soundcraft-save-changes-gone-{}", std::process::id())).join("Gone.scraft");
    assert!(dialogs::ask_to_save(h.state_mut(), "session.open", &json!({"path": gone})));
    steps(&mut h);
    assert_eq!(h.state().dialogs.save_declined(), 0);
    click(&mut h, "Cancel");
    assert_eq!(h.state().dialogs.save_declined(), 1);

    assert!(dialogs::ask_to_save(h.state_mut(), "session.open", &json!({"path": gone})));
    steps(&mut h);
    click(&mut h, "Don't Save");
    assert!(h.state().dialogs.open.is_none());
    assert_eq!(h.state().dialogs.save_declined(), 2, "Don't Save opened a session that is not there");
}

/// Don't Save drops a take even right after a save made while it recorded, so the question names it.
#[test]
fn the_question_names_a_recording_the_saved_session_does_not_hold() {
    const LOST: &str = "The new recording isn't saved yet. If you don't save, it will be lost.";
    let mut h = harness();
    mute_kick(&mut h);
    close_session(&mut h);
    assert!(h.query_by_label(LOST).is_none(), "only a fader move is unsaved");
    click(&mut h, "Cancel");

    let dir = std::env::temp_dir().join(format!("soundcraft-save-changes-take-{}", std::process::id()));
    let take = dir.join("Kick_01.wav");
    std::fs::create_dir_all(&dir).unwrap();
    let mut wav = craft_audio::wav_float_header(48_000, 1, 4_800).unwrap();
    wav.extend((0..4_800).flat_map(|_| 0.25_f32.to_le_bytes()));
    std::fs::write(&take, wav).unwrap();
    let kick = h.state().engine.session().track_by_name("Kick").unwrap().id;
    let clips = soundcraft_engine::io::add_recording(&mut h.state_mut().engine, 0, vec![(kick, take)], None);
    assert_eq!(clips.len(), 1);
    close_session(&mut h);
    assert!(h.query_by_label(LOST).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The song is saved, then its audio goes missing and can't be written again: only memory has it. Saving fails,
/// and from then on Close and Quit ask first and keep the song until a save has worked.
#[test]
fn close_and_quit_keep_a_song_whose_save_failed() {
    for leave in ["session.close", "app.quit"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.scraft").to_string_lossy().into_owned();
        let audio = dir.path().join("Audio Files");
        let mut h = harness();
        h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
        let tracks = h.state().engine.session().tracks.len();
        std::fs::remove_dir_all(&audio).unwrap();
        std::fs::write(&audio, b"in the way").unwrap();

        h.state_mut().run("session.save", json!({})).unwrap_err();
        for _ in 0..2 {
            menus::invoke_menu(h.state_mut(), leave, "");
            steps(&mut h);
            assert_eq!(h.state().dialogs.open_name(), Some("save_changes"), "{leave}");
            click(&mut h, "Save");
            assert!(!h.state().quit_requested, "{leave}");
            assert_eq!(h.state().engine.session().tracks.len(), tracks, "{leave}");
            assert!(h.state().engine.is_dirty(), "{leave}");
            h.state_mut().dialogs.open = None;
        }

        std::fs::remove_file(&audio).unwrap();
        menus::invoke_menu(h.state_mut(), leave, "");
        steps(&mut h);
        click(&mut h, "Save");
        let quit = leave == "app.quit";
        assert_eq!(h.state().quit_requested, quit, "{leave}: a save that worked lets it go");
        assert!(quit || h.state().engine.session().tracks.is_empty(), "{leave}: the song is closed");
        let mut e = soundcraft_engine::Engine::default();
        soundcraft_engine::io::open_session(&mut e, &path).unwrap();
        let s = e.session();
        assert!(s.sources.iter().all(|src| s.pool.get(src.id).is_some()), "{leave}: all audio is in the saved song");
    }
}

/// A session saved to `Song.scraft` in a new folder, changed here, and changed in its file by another copy of the app.
fn changed_by_another_copy() -> (Harness<'static, SoundApp>, tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let song = dir.path().join("Song.scraft");
    let mut h = harness();
    h.state_mut().run("session.save_as", json!({"path": song})).unwrap();
    let mut other = soundcraft_engine::Engine::default();
    other.execute("session.open", &json!({"path": song})).unwrap();
    other.execute("track.rename", &json!({"track": "Kick", "name": "Theirs"})).unwrap();
    other.execute("session.save", &json!({})).unwrap();
    mute_kick(&mut h);
    (h, dir, song)
}

fn holds(file: &std::path::Path, track: &str) -> bool {
    let mut e = soundcraft_engine::Engine::default();
    e.execute("session.open", &json!({"path": file})).unwrap();
    e.session().track_by_name(track).is_some()
}

fn save(h: &mut Harness<'_, SoundApp>) {
    menus::invoke_menu(h.state_mut(), "session.save", "File > Save Session");
    steps(h);
}

#[test]
fn save_asks_when_another_copy_changed_the_file() {
    let (mut h, _dir, song) = changed_by_another_copy();
    save(&mut h);
    assert_eq!(h.state().dialogs.open_name(), Some("file_changed"));
    click(&mut h, "Cancel");
    assert!(h.state().dialogs.open.is_none() && h.state().engine.is_dirty());
    assert!(holds(&song, "Theirs"));

    save(&mut h);
    click(&mut h, "Save As…");
    let beside = match &h.state().dialogs.open {
        Some(Dialog::PathPrompt { cmd, path, .. }) if cmd == "session.save_as" => std::path::PathBuf::from(path),
        other => panic!("expected Save As, got {other:?}"),
    };
    assert!(beside.parent() == song.parent() && !beside.exists(), "{}", beside.display());
    click(&mut h, "OK");
    assert!(holds(&song, "Theirs") && holds(&beside, "Kick"), "both versions are kept");
    assert!(!h.state().engine.is_dirty());

    let (mut h, _dir, song) = changed_by_another_copy();
    save(&mut h);
    click(&mut h, "Replace");
    assert!(holds(&song, "Kick") && !holds(&song, "Theirs"));
    mute_kick(&mut h);
    save(&mut h);
    assert!(h.state().dialogs.open.is_none(), "the file is this session's again");
}

#[test]
fn save_as_over_the_own_file_asks_when_another_copy_changed_it() {
    let (mut h, _dir, song) = changed_by_another_copy();
    menus::invoke_menu(h.state_mut(), "session.save_as", "File > Save Session As...");
    match &mut h.state_mut().dialogs.open {
        Some(Dialog::PathPrompt { path, .. }) => *path = song.to_string_lossy().into_owned(),
        other => panic!("expected Save As, got {other:?}"),
    }
    steps(&mut h);
    click(&mut h, "OK");
    assert_eq!(h.state().dialogs.open_name(), Some("file_changed"));
    assert!(holds(&song, "Theirs"));
    click(&mut h, "Replace");
    assert!(holds(&song, "Kick"));
}

#[test]
fn quitting_waits_until_a_session_another_copy_changed_is_saved() {
    for answer in ["Cancel", "Replace", "Save As…"] {
        let (mut h, _dir, song) = changed_by_another_copy();
        menus::invoke_menu(h.state_mut(), "app.quit", "");
        steps(&mut h);
        click(&mut h, "Save");
        assert_eq!(h.state().dialogs.open_name(), Some("file_changed"), "{answer}");
        assert!(!h.state().quit_requested, "{answer}");
        click(&mut h, answer);
        if answer == "Save As…" {
            assert!(!h.state().quit_requested, "nothing is saved yet");
            click(&mut h, "OK");
        }
        assert_eq!(h.state().quit_requested, answer != "Cancel", "{answer}");
        assert_eq!(holds(&song, "Theirs"), answer != "Replace", "{answer}");
    }
}

#[test]
fn opening_another_session_closes_file_changed_and_keeps_the_first_file() {
    let dir = tempfile::tempdir().unwrap();
    let song_a = dir.path().join("A.scraft");
    let song_b = dir.path().join("B.scraft");
    let mut other = soundcraft_engine::Engine::default();
    other.execute("track.new", &json!({"count": 1, "format": "mono", "name": "OtherTrack"})).unwrap();
    other.execute("session.save_as", &json!({"path": song_b})).unwrap();

    // Clean session A: Save As onto its own changed file opens FileChanged, then opening B replaces A.
    let mut h = harness();
    h.state_mut().run("session.save_as", json!({"path": song_a})).unwrap();
    let mut copy = soundcraft_engine::Engine::default();
    copy.execute("session.open", &json!({"path": song_a})).unwrap();
    copy.execute("track.rename", &json!({"track": "Kick", "name": "Theirs"})).unwrap();
    copy.execute("session.save", &json!({})).unwrap();

    menus::invoke_menu(h.state_mut(), "session.save_as", "File > Save Session As...");
    match &mut h.state_mut().dialogs.open {
        Some(Dialog::PathPrompt { path, .. }) => *path = song_a.to_string_lossy().into_owned(),
        other => panic!("expected Save As, got {other:?}"),
    }
    steps(&mut h);
    click(&mut h, "OK");
    assert_eq!(h.state().dialogs.open_name(), Some("file_changed"));

    h.state_mut().run("session.open", json!({"path": song_b})).unwrap();
    steps(&mut h);
    assert!(h.state().dialogs.open.is_none());
    assert!(h.state().engine.session().track_by_name("OtherTrack").is_some());
    assert!(holds(&song_a, "Theirs") && !holds(&song_a, "OtherTrack"));

    // Pending Quit waiting on FileChanged is dropped and counted in save_declined.
    let (mut h, _dir, song) = changed_by_another_copy();
    menus::invoke_menu(h.state_mut(), "app.quit", "");
    steps(&mut h);
    click(&mut h, "Save");
    assert_eq!(h.state().dialogs.open_name(), Some("file_changed"));
    assert_eq!(h.state().dialogs.save_declined(), 0);
    h.state_mut().run("session.open", json!({"path": song_b, "replace": true})).unwrap();
    steps(&mut h);
    assert!(h.state().dialogs.open.is_none());
    assert!(!h.state().quit_requested);
    assert_eq!(h.state().dialogs.save_declined(), 1);
    assert!(holds(&song, "Theirs") && !holds(&song, "OtherTrack"));
}
