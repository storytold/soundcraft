use super::{Services, SoundApp, automation_step_due};
use serde_json::json;
use soundcraft_model::TrackId;

#[test]
fn new_session_stops_playback_and_the_old_clock() {
    for (command, params) in [
        ("session.new", json!({"name": "New project", "sample_rate": 96_000})),
        ("session.new", json!({"template": "demo"})),
        ("session.close", json!({})),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("transport.play", json!({"from": 48_000})).unwrap();
        app.handle_transport(0.25);
        assert!(app.is_playing());
        assert!(app.position() > 48_000);
        app.run(command, params).unwrap();
        let insertion = app.engine.session().edit.selection.start;
        app.handle_transport(0.25);
        assert!(!app.is_playing(), "{command}");
        assert_eq!(app.position(), insertion, "{command}");
        assert_eq!(app.engine.transport.position, insertion, "{command}");
        app.handle_transport(0.25);
        assert_eq!(app.engine.transport.position, insertion, "the old clock must stay stopped");
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(0.25);
        assert!(app.is_playing());
        assert_eq!(app.position(), insertion + i64::from(app.engine.session().sample_rate.hz()) / 4);
    }
}

#[test]
fn video_only_consolidate_explains_the_zero_result_without_an_edit() {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let mut engine = soundcraft_engine::Engine::default();
    let s = engine.session_mut();
    let video = s.add_track(TrackKind::Video, ChannelFormat::Mono, Some("Picture"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux"));
    s.edit.selected_tracks = vec![video];
    s.edit.selection = soundcraft_time::Range::new(0, 48_000);
    let mut app = SoundApp::new(engine, None, Services::default());
    let before = app.engine.session_arc();
    let undo_depth = app.engine.undo_history().len();

    let result = app.run("edit.consolidate", json!({})).unwrap();
    assert_eq!(result, json!({"consolidated": 0}));
    assert_eq!(app.ui.status, "Video tracks cannot be consolidated.");
    assert_eq!(app.ui.announcement, app.ui.status);
    assert_eq!(app.engine.session(), before.as_ref());
    assert_eq!(app.engine.undo_history().len(), undo_depth);

    app.ui.status.clear();
    let params = json!({"tracks": [video.0, aux.0]});
    let mut headless = soundcraft_engine::Engine::new(before.as_ref().clone());
    let mixed = app.run("edit.consolidate", params.clone()).unwrap();
    assert_eq!(mixed, json!({"consolidated": 0}));
    assert_eq!(mixed, headless.execute("edit.consolidate", &params).unwrap());
    assert!(app.ui.status.is_empty());
    assert_eq!(app.engine.session(), before.as_ref());
    // The status handling must not add history beyond the existing engine command.
    assert_eq!(app.engine.undo_history(), headless.undo_history());
}

/// Separate leaves time- and edit-locked clips whole; the status line and its live region say how many it
/// left and how to cut them, also when it cut other clips, and say nothing when none was locked.
#[test]
fn separate_says_how_many_locked_clips_it_left_whole() {
    use soundcraft_model::{ChannelFormat, Clip, SourceId, TrackKind};
    let session = |locks: &[(bool, bool)]| {
        let mut s = soundcraft_model::Session::default();
        let mut tracks = Vec::new();
        for &(time, edit) in locks {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let mut c = Clip::audio(s.new_clip_id(), "c", SourceId(1), 0, 0, 48_000);
            (c.time_locked, c.edit_locked) = (time, edit);
            s.track_mut(t).and_then(soundcraft_model::Track::playlist_mut).unwrap().clips.push(c);
            tracks.push(t);
        }
        s.edit.selected_tracks = tracks;
        s.edit.selection = soundcraft_time::Range::point(24_000);
        SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default())
    };
    let one = "Separate left 1 locked clip whole: unlock it first to cut it.";
    for (locks, want) in [
        (&[(true, false)][..], one),
        (&[(false, true)][..], one),
        (&[(true, true)][..], one),
        (&[(true, false), (false, true), (false, false)][..], "Separate left 2 locked clips whole: unlock them first to cut them."),
    ] {
        let mut app = session(locks);
        let r = app.run("edit.separate", json!({})).unwrap();
        assert_eq!(r["separated"], u64::from(locks.contains(&(false, false))), "{locks:?}");
        assert_eq!(app.ui.status, want, "{locks:?}");
        assert_eq!(app.ui.announcement, app.ui.status, "{locks:?}");
    }
    // Separate On Grid: grid lines every quarter second inside the locked clip, which counts once.
    let mut app = session(&[(true, false)]);
    app.engine.session_mut().edit.selection = soundcraft_time::Range::new(0, 48_000);
    app.run("view.grid", json!({"value": {"samples": 12_000}, "follow_main": false})).unwrap();
    app.run("edit.separate_on_grid", json!({})).unwrap();
    assert_eq!(app.ui.status, one);
    let mut app = session(&[(false, false)]);
    app.run("edit.separate", json!({})).unwrap();
    assert!(app.ui.status.is_empty(), "no locked clip, no message: {}", app.ui.status);
    // Unlocked and separated again, the clip is cut and the old message goes.
    let mut app = session(&[(true, false)]);
    app.run("edit.separate", json!({})).unwrap();
    assert_eq!(app.ui.status, one);
    let clip = app.engine.session().tracks[0].clips()[0].id;
    app.run("clip.time_lock", json!({"clips": [clip.0]})).unwrap();
    assert_eq!(app.run("edit.separate", json!({})).unwrap()["separated"], 1);
    assert!(app.ui.status.is_empty(), "the message no longer holds: {}", app.ui.status);
    // A session switch clears it too.
    let mut app = session(&[(false, true)]);
    app.run("edit.separate", json!({})).unwrap();
    assert_eq!(app.ui.status, one);
    app.run("session.new", json!({"name": "Next", "sample_rate": 48_000})).unwrap();
    assert_ne!(app.ui.status, one, "a new session drops the old session's message");
}

/// The status line says how many of the tracks have no send for the volume's curve, and screen readers hear it. When all
/// have one, it says nothing, not even what an earlier copy left out, and leaves an unrelated message alone.
#[test]
fn copy_to_send_says_how_many_tracks_it_left_out() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for (tracks, said) in [
        (json!(["Snare", "Kick"]), "1 track skipped: it has no Send A"),
        (json!(["Snare"]), ""),
        (json!(["Snare", "Kick", "Bass"]), "2 tracks skipped: they have no Send A"),
        (json!(["Kick", "Bass"]), "none of the tracks has a send in slot A"),
    ] {
        let before = app.ui.announcements;
        let _ = app.run("automation.copy_to_send", json!({"tracks": tracks}));
        assert!(app.ui.status.ends_with(said) && app.ui.status.is_empty() == said.is_empty(), "{said:?}: {}", app.ui.status);
        assert_eq!(app.ui.announcements > before, !said.is_empty(), "{said:?}: heard when there is something to say");
        if !said.is_empty() {
            assert_eq!(app.ui.announcement, app.ui.status);
        }
    }

    // A message that has nothing to do with the copy stays when no track is skipped.
    app.ui.status = "Recording stopped: the disk is full".into();
    let _ = app.run("automation.copy_to_send", json!({"tracks": ["Snare"]}));
    assert_eq!(app.ui.status, "Recording stopped: the disk is full");
}

/// Opening a session, or going back to the saved one, says how many of its files are missing or cut off, if any are
/// (#2920).
#[test]
fn opening_a_session_that_lacks_audio_says_so() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let path = dir.join("Song.scraft");
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("session.save_as", json!({"path": path})).unwrap();
    app.run("session.open", json!({"path": path})).unwrap();
    assert_eq!(app.ui.status, "Opened Song");
    let files: Vec<_> = app.engine.session().sources.iter().map(|src| dir.join(&src.path)).collect();
    let whole = [0, 1].map(|i| std::fs::read(&files[i]).unwrap());
    std::fs::remove_file(&files[0]).unwrap();
    std::fs::File::options().write(true).open(&files[1]).unwrap().set_len(1_000).unwrap();
    for (command, params) in [("session.open", json!({"path": path})), ("session.revert", json!({}))] {
        app.ui.status.clear();
        let before = app.ui.announcements;
        app.run(command, params).unwrap();
        assert_eq!(app.ui.status, "Opened Song (2 missing media)", "{command}");
        assert!(app.ui.announcements > before && app.ui.announcement == app.ui.status, "{command}: heard as well as seen");
    }
    for (file, bytes) in files.iter().zip(whole) {
        std::fs::write(file, bytes).unwrap();
    }
    let before = app.ui.announcements;
    app.run("session.revert", json!({})).unwrap();
    assert_eq!(app.ui.status, "Opened Song", "the files are back");
    assert!(app.ui.announcements > before && app.ui.announcement == app.ui.status, "the files are back: heard as well as seen");
    // As the browser opens it: a session file alone brings no audio.
    let bytes = app.engine.session().to_json().unwrap().into_bytes();
    let before = app.ui.announcements;
    crate::dialogs::open_session_bytes(&mut app, "Song.scraft".into(), bytes);
    assert_eq!(app.ui.status, format!("Opened Song.scraft ({} missing media)", files.len()));
    assert!(app.ui.announcements > before && app.ui.announcement == app.ui.status, "read in the browser: heard as well as seen");
}

/// *Import Session Data* names such a file too, but there is no recording to find for it, also when the session lacks
/// another one (#2920).
#[cfg(any(unix, windows))]
#[test]
fn importing_a_file_that_was_cut_off_leaves_a_search_of_the_media_folders_alone() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    std::fs::create_dir_all(dir.join("Media")).unwrap();
    let mut donor = soundcraft_engine::demo::demo_engine();
    let path = dir.join("Donor.scraft").to_string_lossy().into_owned();
    soundcraft_engine::io::save_session(&mut donor, &path).unwrap();
    let kick = donor.session().track_by_name("Kick").unwrap().clips()[0].source().unwrap();
    let wav = dir.join(&donor.session().source(kick).unwrap().path);
    std::fs::File::options().write(true).open(&wav).unwrap().set_len(1_000).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let mut away = donor.session().source(kick).unwrap().clone();
    away.media_identity = Some(soundcraft_model::MediaIdentity::Mxf {
        file_package_umid: [1; 32],
        aaf_source_slot: None,
        mxf_track_id: None,
        material_package_umid: None,
    });
    away.reference.location = Some(Err("not connected".into()));
    app.engine.session_mut().sources.push(away);
    app.run("media.configure", json!({"enabled": true, "folders": [dir.join("Media")]})).unwrap();
    crate::media_catalog::start(&mut app, &egui::Context::default());
    let reply = app.run("file.import_session_data", json!({"path": path, "tracks": ["Kick"]})).unwrap();
    assert_eq!(reply["missing"].as_array().unwrap().len(), 1, "{reply}");
    assert!(app.media.scanning(), "the search goes on");
}

#[test]
fn the_status_names_a_plugin_the_engine_took_out() {
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};
    let mut s = soundcraft_model::Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    s.track_mut(t).unwrap().mixer.inserts[3] = Some(Insert::new("gain"));
    let msg = super::failed_plugin_status(&s, t, 3).unwrap();
    assert!(msg.starts_with("Gain on Vox put out invalid audio"), "{msg}");
    assert_eq!(super::failed_plugin_status(&s, t, 0), None);
    assert_eq!(super::failed_plugin_status(&s, t, soundcraft_mix::INSTRUMENT_SLOT), None);
}

#[test]
fn replacing_the_session_drops_the_midi_note_selection() {
    for command in ["session.new", "session.close"] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.midi.selected = vec![0, 1];
        app.midi.clip = Some(soundcraft_model::ClipId(1));
        app.run(command, json!({})).unwrap();
        assert!(app.midi.selected.is_empty() && app.midi.clip.is_none(), "{command}");
    }
}

#[test]
fn embedded_mix_does_not_request_paste_twice() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    ctx.set_embed_viewports(true);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    let mut text = String::new();
    let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(screen_rect), ..Default::default() };

    // Install fonts and establish ordinary text focus before the clipboard chord arrives.
    for _ in 0..4 {
        let mut warm = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
            app.ui(ui);
        });
        warm.textures_delta.clear();
    }
    assert!(ctx.egui_wants_keyboard_input(), "the ordinary text field owns keyboard focus");

    let modifiers = egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE };
    let input = egui::RawInput {
        screen_rect: Some(screen_rect),
        events: vec![egui::Event::Key { key: egui::Key::V, physical_key: None, pressed: true, repeat: false, modifiers }],
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
        app.ui(ui);
    });
    let root = &output.viewport_output[&egui::ViewportId::ROOT];
    assert_eq!(
        root.commands.iter().filter(|command| **command == egui::ViewportCommand::RequestPaste).count(),
        1,
        "embedded Mix shares the root's single paste request",
    );
    output.textures_delta.clear();
}

#[test]
fn new_session_cancels_play_queued_before_the_next_frame() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("transport.play", json!({})).unwrap();
    app.run("session.new", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(!app.is_playing());
    assert_eq!(app.engine.transport.position, 0);
}

#[test]
fn play_from_starts_at_from_regardless_of_the_selection() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 7_632_000, "end": 7_680_000})).unwrap();
    app.run("transport.play", json!({"from": 4_560_000})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert_eq!(app.engine.transport.position, 4_560_000 + 12_000);

    app.run("transport.play", json!({"from": 96_000})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert_eq!(app.engine.transport.position, 96_000 + 12_000);
}

#[test]
fn play_from_while_looping_drops_the_selection_loop() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 96_000, "end": 144_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    app.run("transport.play", json!({"from": 480_000})).unwrap();
    app.handle_transport(0.25);
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert_eq!(app.engine.transport.position, 480_000 + 24_000);
}

/// Loop Playback with Pre/Post-Roll on starts at the pre-roll point, plays it once, and then
/// goes round the selection alone: no post-roll after the end and no pre-roll on each round.
#[test]
fn loop_playback_plays_the_pre_roll_once_then_loops_the_selection() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let (start, end) = (144_000, 240_000);
    // Set directly: these lengths have no UI path yet, and naming their commands here would hide that
    // from `command_reachability`.
    let edit = &mut app.engine.session_mut().edit;
    (edit.pre_roll, edit.post_roll) = (48_000, 48_000);
    app.run("options.pre_post_roll", json!({"value": true})).unwrap();
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": start, "end": end})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    let first = app.engine.transport.position;
    assert_eq!(first, start - 48_000, "playback starts at the pre-roll point");
    // Each step plays 0.1 s.
    let step = i64::from(app.engine.session().sample_rate.hz()) / 10;
    let mut wrapped = false;
    let mut last = first;
    for _ in 0..40 {
        app.handle_transport(0.1);
        let pos = app.engine.transport.position;
        assert!(pos < end, "no post-roll: the loop goes round at the selection end ({pos})");
        if pos < last {
            wrapped = true;
            assert!(last + step >= end, "each round plays up to the selection end before it goes round ({last})");
            assert!(pos >= start, "each round starts at the selection, not at the pre-roll point ({pos})");
        }
        if wrapped {
            assert!(pos >= start, "after the first round playback stays inside the selection ({pos})");
        }
        last = pos;
    }
    assert!(wrapped, "the selection loops");
}

#[test]
fn record_with_nothing_armed_says_what_to_do() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(!app.is_playing() && !app.engine.transport.recording);
    assert!(app.record_hint().is_some_and(|why| why.contains("Track › New")), "{:?}", app.record_hint());

    app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.record_hint().is_some_and(|why| why.contains("R button")), "{:?}", app.record_hint());
    assert_eq!(Some(app.ui.status.as_str()), app.record_hint());
    app.last_frame = Some(5.0);
    assert_eq!(app.record_hint(), None, "the hint shows for a few seconds");

    app.last_frame = None;
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.25);
    app.run("mix.record_arm", json!({})).unwrap();
    assert_eq!(app.record_hint(), None, "arming a track answers the hint");
}

#[test]
fn a_hidden_window_still_autosaves() {
    let dir = std::env::temp_dir().join(format!("soundcraft-hidden-autosave-{}", std::process::id()));
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.autosave_dir = Some(dir.clone());
    app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let raw = egui::RawInput { viewports: [(egui::ViewportId::ROOT, hidden)].into_iter().collect(), ..Default::default() };
    let _ = egui::Context::default().run_logic(&raw, |ctx| app.logic(ctx));
    // Written on a thread of its own, which finishes before it goes.
    drop(app.autosaver.take());
    assert!(app.latest_autosave().is_some());
    let _ = std::fs::remove_dir_all(dir);
}

/// A clean demo session with its autosave folder, and an editor gesture still open on Keys
/// when `gesture` is set (its state hasn't reached the session yet).
fn app_with_editor_gesture(name: &str, gesture: bool) -> (SoundApp, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}-{gesture}", std::process::id()));
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.autosave_dir = Some(dir.clone());
    if gesture {
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        app.editor_states.push((keys, soundcraft_mix::INSTRUMENT_SLOT));
    }
    assert!(!app.engine.is_dirty());
    (app, dir)
}

/// The new song can have a track of the same id, whose plugin nobody has touched.
#[test]
fn an_editor_gesture_does_not_follow_into_the_next_song() {
    let (mut app, _) = app_with_editor_gesture("gesture-next-song", true);
    assert!(app.has_unsaved_changes());
    app.run("session.new", json!({})).unwrap();
    assert!(!app.has_unsaved_changes());
}

#[test]
fn an_open_plugin_editor_gesture_is_autosaved() {
    for gesture in [false, true] {
        let (mut app, dir) = app_with_editor_gesture("gesture-autosave", gesture);
        app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
        app.autosave();
        drop(app.autosaver.take());
        assert_eq!(app.latest_autosave().is_some(), gesture);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn closing_during_a_plugin_editor_gesture_keeps_the_autosave() {
    for gesture in [false, true] {
        let (mut app, dir) = app_with_editor_gesture("gesture-close", gesture);
        app.close_autosave();
        assert_eq!(app.latest_autosave().is_some(), gesture);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// A value set in a plugin's own window that the session hasn't taken yet is unsaved work: leaving the session asks to
/// save it.
#[test]
fn leaving_a_session_asks_about_a_change_waiting_in_a_plugin_window() {
    for id in ["session.new", "session.close", "app.quit"] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        assert!(!crate::dialogs::ask_to_save(&mut app, id, &json!({})), "{id}: nothing changed");
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        push_queued_param(&mut app, keys, "cutoff", 44.0);
        assert!(!app.engine.is_dirty(), "the session hasn't taken the change yet");
        assert!(crate::dialogs::ask_to_save(&mut app, id, &json!({})), "{id}");
        assert_eq!(app.dialogs.open_name(), Some("save_changes"), "{id}");
    }
}

/// Quit and opening another session ask first while a plugin editor gesture still holds a state
/// the session hasn't taken: closing without the question would drop the edit with its autosave.
#[test]
fn quit_and_open_ask_during_a_plugin_editor_gesture() {
    for (gesture, id) in [(false, "app.quit"), (true, "app.quit"), (false, "session.open"), (true, "session.open")] {
        let (mut app, dir) = app_with_editor_gesture("gesture-ask", gesture);
        let gone = dir.join("Other.scraft");
        let params = if id == "session.open" { json!({"path": gone}) } else { json!({}) };
        let _ = crate::dialogs::run_or_ask(&mut app, id, params);
        assert_eq!(app.dialogs.open_name() == Some("save_changes"), gesture, "{id}");
        assert_eq!(app.quit_requested, !gesture && id == "app.quit", "{id}");
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The recovery copy kept at the end has what was changed in a plugin's editor since the last poll.
#[test]
fn the_final_autosave_includes_an_edit_waiting_in_the_editor() {
    let (mut app, dir) = app_with_editor_gesture("gesture-last-edit", true);
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    app.editor_poll_due = false;
    app.editor_poll_fixture =
        Some(Box::new(move |_| (vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".into(), 660.0)], Vec::new(), Vec::new())));
    app.close_autosave();
    let mut recovered = soundcraft_engine::Engine::default();
    soundcraft_engine::io::open_session(&mut recovered, app.latest_autosave().unwrap()).unwrap();
    let instrument = recovered.session().track(keys).unwrap().instrument.as_ref().unwrap();
    assert_eq!(instrument.params.get("cutoff"), Some(&660.0));
    let _ = std::fs::remove_dir_all(dir);
}

/// Play Edit (`transport.play_selection`) plays a range once, and plays on from an insertion
/// point instead of playing a single sample and stopping.
#[test]
fn play_selection_plays_on_from_an_insertion_point() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut session = app.engine.session().clone();
    session.edit.selection = soundcraft_time::Range::new(48_000, 48_000);
    app.engine.replace_session(session);
    app.run("transport.play_selection", json!({})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(app.sim, Some((48_000, None, None)), "an insertion point plays on");
    app.handle_transport(0.25);
    assert!(app.is_playing(), "still playing after a quarter second");

    app.stop_play();
    let mut session = app.engine.session().clone();
    session.edit.selection = soundcraft_time::Range::new(12_000, 24_000);
    app.engine.replace_session(session);
    app.run("transport.play_selection", json!({})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(app.sim, Some((12_000, Some(24_000), None)), "a range plays once to its end");
}

/// Play Timeline plays the timeline selection, or on from its insertion point, and not the edit selection while the two
/// are not linked (#1925).
#[test]
fn play_timeline_plays_the_timeline_selection() {
    for (timeline, end) in [(json!({"start": 48_000, "end": 96_000}), Some(96_000)), (json!({"start": 48_000}), None)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("edit.select", timeline).unwrap();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        app.run("edit.select", json!({"start": 12_000, "end": 24_000})).unwrap();
        app.run("edit.play_timeline", json!({})).unwrap();
        app.handle_transport(0.0);
        assert_eq!(app.sim, Some((48_000, end, None)));
    }
}

/// With the selections unlinked, what plays without naming a selection plays the timeline selection. Play Edit plays the
/// edit selection (#1925).
#[test]
fn unlinked_play_commands_play_the_timeline_selection() {
    use soundcraft_time::Range;
    let (edit, timeline) = (Range::new(12_000, 24_000), Range::new(48_000, 96_000));
    for (id, looped, expected) in [
        ("transport.play", false, (48_000, Some(96_000), None)),
        ("transport.play", true, (48_000, None, Some(timeline))),
        ("transport.toggle", false, (48_000, Some(96_000), None)),
        ("transport.half_speed", false, (48_000, Some(96_000), None)),
        ("transport.play_selection", false, (12_000, Some(24_000), None)),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let state = &mut app.engine.session_mut().edit;
        (state.selection, state.timeline_selection, state.link_timeline_edit) = (edit, timeline, false);
        state.loop_playback = looped;
        assert_eq!(app.position(), 48_000, "the stopped playhead");
        app.run(id, json!({})).unwrap();
        app.handle_transport(0.0);
        assert_eq!(app.sim, Some(expected), "{id}, loop playback: {looped}");
    }
}

/// Play Timeline while playing moves the playhead and also takes the timeline selection's end or loop.
#[test]
fn play_timeline_while_playing_takes_the_timeline_selection_end() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("transport.play", json!({"from": 12_000})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(app.sim, Some((12_000, None, None)));
    app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
    app.run("edit.play_timeline", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    assert_eq!(app.sim, Some((48_000, Some(96_000), None)));
}

#[test]
fn pause_keeps_the_playhead_and_play_resumes_from_there() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    app.handle_transport(0.5);
    assert!(app.is_playing());
    let paused_at = app.position();
    assert!(paused_at > 48_000);
    app.engine.transport.recording = true;
    app.run("transport.pause", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(!app.is_playing());
    assert!(app.engine.transport.paused);
    assert!(!app.engine.transport.recording, "pause finishes an open take");
    assert_eq!(app.position(), paused_at);
    app.handle_transport(0.25);
    assert_eq!(app.position(), paused_at, "pause must not keep the clock running");
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert!(!app.engine.transport.paused);
    assert_eq!(app.position(), paused_at + i64::from(app.engine.session().sample_rate.hz()) / 4);
}

#[test]
fn space_toggle_pauses_instead_of_stopping_to_the_selection() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"start": 0, "end": 192_000})).unwrap();
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.5);
    let paused_at = app.position();
    assert!(paused_at > 0);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(!app.is_playing());
    assert_eq!(app.position(), paused_at);
    assert_eq!(app.engine.session().edit.selection.start, 0, "pause leaves the edit selection");
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert!(app.position() > paused_at, "resume must continue from the pause, not the selection start");
}

#[test]
fn a_new_selection_after_pause_is_where_play_starts() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    app.handle_transport(0.5);
    let paused_at = app.position();
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    assert_eq!(app.position(), paused_at);
    // A click elsewhere: the counter follows it, and Play starts there.
    app.run("edit.select", json!({"start": 480_000, "end": 480_000})).unwrap();
    assert_eq!(app.position(), 480_000, "the counter follows the click");
    assert!(!app.engine.is_paused());
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing() && !app.engine.transport.paused);
    assert_eq!(app.position(), 480_000 + i64::from(app.engine.session().sample_rate.hz()) / 4);
    // A click back on the very point that was selected before the pause counts as a click too.
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    let insertion = app.engine.session().edit.selection.start;
    app.run("edit.select", json!({"start": insertion})).unwrap();
    assert_eq!(app.position(), insertion, "the counter follows a click on the same spot");
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert_eq!(app.position(), insertion + i64::from(app.engine.session().sample_rate.hz()) / 4);
    // A new range does the same.
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing() && app.position() < 144_000, "plays from the new range");
}

#[test]
fn locating_after_pause_plays_the_pre_roll() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.pre_roll", json!({"length": 48_000})).unwrap();
    if !app.engine.session().edit.pre_post_roll {
        app.run("options.pre_post_roll", json!({})).unwrap();
    }
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    app.handle_transport(0.5);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    app.run("transport.locate", json!({"at": 480_000})).unwrap();
    app.handle_transport(0.0);
    assert!(!app.engine.is_paused(), "a locate onto the selection start ends the pause");
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    assert!(app.position() < 480_000, "play starts before the located point, with the pre-roll");
    // Inside a range that stays selected, the pause goes on from the new place.
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    app.run("edit.select", json!({"start": 96_000, "end": 960_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    app.run("transport.locate", json!({"at": 480_000})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    assert_eq!(app.position(), 480_000);
}

#[test]
fn pause_follows_the_stop_options_for_the_insertion() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    app.handle_transport(0.5);
    let paused_at = app.position();
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(app.engine.session().edit.selection, soundcraft_time::Range::point(paused_at));
    // The insertion moved with the pause, which is still a pause.
    assert!(app.engine.is_paused());
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing());
    assert!(app.position() > paused_at, "resumes from the pause");
}

#[test]
fn resuming_after_the_insertion_followed_the_pause_still_loops() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
    let range = soundcraft_time::Range::new(0, 96_000);
    app.run("edit.select", json!({"start": range.start, "end": range.end})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    let paused_at = app.position();
    assert!(paused_at > 0 && paused_at < range.end);
    assert_eq!(app.engine.session().edit.selection, soundcraft_time::Range::point(paused_at));
    assert!(app.engine.is_paused());
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    assert_eq!(app.play_loop, Some(range), "the resume loops the range that was paused");
    // Well past the original end: the playhead wrapped instead of running on.
    app.handle_transport(3.0);
    assert!(app.is_playing());
    assert!(app.position() < range.end, "playback wrapped inside the loop, at {}", app.position());
}

#[test]
fn locating_inside_a_new_selection_resumes_that_selection() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    // Select All changes the selection without ending the pause; a locate inside it keeps it.
    app.run("edit.select_all", json!({})).unwrap();
    let all = app.engine.session().edit.selection;
    assert!(all.end > 480_000, "the demo session is longer than the locate point");
    app.run("transport.locate", json!({"at": 480_000})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.is_paused());
    assert_eq!(app.engine.session().edit.selection, all);
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    assert_eq!(app.play_loop, Some(all), "the resume loops the selection, not the range kept at Pause");
    assert_eq!(app.position(), 480_000);
}

#[test]
fn resuming_past_the_loop_end_keeps_the_paused_position() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.25);
    // Moved past the end of the selection while paused (a scrub keeps the selection).
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    app.engine.transport.position = 240_000;
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.is_playing());
    assert_eq!(app.play_loop, None, "a playhead outside the selection does not loop");
    assert_eq!(app.position(), 240_000);
}

#[test]
fn record_after_pause_starts_at_the_paused_playhead_unless_a_range_is_selected() {
    use soundcraft_playback::midi::MidiInputs;
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
    let synth = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [synth], "value": true})).unwrap();
    app.run("transport.play", json!({"from": 480_000})).unwrap();
    app.handle_transport(0.25);
    app.run("transport.pause", json!({})).unwrap();
    app.handle_transport(0.0);
    let paused_at = app.position();
    assert!(paused_at > 480_000);
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.transport.recording, "{}", app.ui.status);
    assert_eq!(app.record_start, paused_at, "the take starts where the counter showed");
    app.run("transport.stop", json!({})).unwrap();
    app.handle_transport(0.0);

    // With a range selected the pass punches into it, as before.
    app.run("transport.play", json!({"from": 480_000})).unwrap();
    app.handle_transport(0.25);
    app.run("transport.pause", json!({})).unwrap();
    app.handle_transport(0.0);
    app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.0);
    assert_eq!(app.record_start, 96_000);
}

/// Record, then Space: the take is finished at the pause, as Stop finished it before Pause
/// existed. Resuming and stopping afterwards neither extends it nor makes a second one.
#[test]
fn space_during_a_take_finishes_it_and_resume_then_stop_leaves_it_alone() {
    use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
    let synth = app.run("track.new", json!({"name": "Synth", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("mix.record_arm", json!({"tracks": [synth], "value": true})).unwrap();
    let clips = |app: &SoundApp| app.engine.session().track(TrackId(synth)).unwrap().clips().iter().map(|c| c.range()).collect::<Vec<_>>();

    app.run("transport.record", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(app.engine.transport.recording && app.is_playing(), "{}", app.ui.status);
    let started = app.position();
    // A key pressed early in the pass and held: what the audio engine hands over while recording.
    app.midi_take.push(RecordedMidi { at: started + 1_000, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
    app.handle_transport(0.5);
    let paused_at = app.position();
    assert!(paused_at > started + 1_000);

    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(!app.is_playing() && app.engine.transport.paused);
    assert!(!app.engine.transport.recording, "Space ends the take");
    assert!(app.take_plan.is_none() && app.midi_take_inputs.is_empty(), "no unfinished take is left behind");
    let take = soundcraft_time::Range::new(started, paused_at);
    assert_eq!(clips(&app), [take], "one take, as long as the time recorded");

    // Played after the pause: not part of any take.
    app.midi_take.push(RecordedMidi { at: paused_at + 1_000, port: 0, status: 0x90, data1: 62, data2: 100, arrived: 0, echo: false });
    app.run("transport.toggle", json!({})).unwrap();
    app.handle_transport(0.25);
    assert!(app.is_playing() && !app.engine.transport.recording, "resume plays without recording");
    assert!(app.position() > paused_at);
    app.run("transport.stop", json!({})).unwrap();
    app.handle_transport(0.0);
    assert!(!app.is_playing() && !app.engine.transport.recording && !app.engine.transport.paused);
    assert_eq!(clips(&app), [take], "resume and Stop neither extend the take nor add one");
}

#[test]
fn session_reset_does_not_apply_old_stop_edits_to_the_new_session() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("transport.play", json!({"from": 48_000})).unwrap();
    app.handle_transport(0.25);
    let mut session = soundcraft_model::Session::default();
    session.edit.selection = soundcraft_time::Range::new(12_000, 24_000);
    session.edit.insertion_follows_playback = true;
    session.edit.scrolling = "after_playback".into();
    let selection = session.edit.selection;
    app.engine.replace_session(session);
    app.handle_transport(0.25);
    assert!(!app.is_playing());
    assert_eq!(app.engine.session().edit.selection, selection);
    assert_eq!(app.position(), selection.start);
    assert_eq!(app.engine.session().edit.zoom.scroll, 0);
    assert!(app.edit_layout.stopped.is_none());
    assert!(!app.engine.is_dirty());
}

/// Stop puts the insertion point where playback was, and the timeline selection with it: Play goes on from there, also with
/// the two unlinked (#1925).
#[test]
fn insertion_follows_playback_moves_the_timeline_selection_too() {
    for linked in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": linked})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 12_000})).unwrap();
        app.run("transport.play", json!({"from": 48_000})).unwrap();
        app.handle_transport(0.25);
        app.stop_play();
        let edit = &app.engine.session().edit;
        assert!(edit.selection.is_empty() && edit.selection.start > 48_000, "{:?}", edit.selection);
        assert_eq!(edit.timeline_selection, edit.selection, "linked: {linked}");
    }
}

/// Stop pressed again, with nothing playing, leaves the selections: there is no playback for the insertion to follow.
#[test]
fn stop_while_stopped_leaves_the_selections() {
    let range = soundcraft_time::Range::new(12_000, 24_000);
    for linked in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": linked})).unwrap();
        app.run("transport.play", json!({"from": 48_000})).unwrap();
        app.handle_transport(0.25);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        for timeline in [false, true] {
            app.run("edit.select", json!({"start": range.start, "end": range.end, "timeline": timeline})).unwrap();
        }
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        let edit = &app.engine.session().edit;
        assert_eq!((edit.selection, edit.timeline_selection), (range, range), "linked: {linked}");
    }
}

/// A click on the strip of the Video Universe window moves the playhead. With the selections unlinked, the range and the clip
/// selected for editing stay (#1925).
#[test]
fn the_video_universe_strip_leaves_an_unlinked_edit_selection() {
    for linked in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.engine.session_mut().add_track(soundcraft_model::TrackKind::Video, soundcraft_model::ChannelFormat::Mono, None);
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].clone();
        app.run("options.link_timeline_edit", json!({"value": linked})).unwrap();
        app.run("edit.select", json!({"clips": [clip.id.0]})).unwrap();
        app.ui.show_video_universe = true;
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(4);
        let strip = h.ctx.memory(|m| m.area_rect(egui::Id::unique("Video Universe"))).unwrap();
        let click = egui::pos2(strip.max.x - 40.0, strip.center().y);
        h.hover_at(click);
        h.drag_at(click);
        h.drop_at(click);
        h.run_steps(2);
        let edit = &h.state().engine.session().edit;
        let at = edit.timeline_selection;
        assert!(at.is_empty() && at.start > clip.end(), "the playhead goes where the click was: {at:?}");
        let (selection, clips) = if linked { (at, vec![]) } else { (clip.range(), vec![clip.id]) };
        assert_eq!((edit.selection, &edit.selected_clips), (selection, &clips), "linked: {linked}");
    }
}

#[test]
fn clear_all_clip_indicators_clears_every_meter() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.meters.entry(kick).or_default().clip = true;
    app.main_meter.clip = true;
    app.run("track.clear_clip_indicators", json!({})).unwrap();
    assert!(!app.meters[&kick].clip && !app.main_meter.clip);
}

/// The demo session in the Edit window, with Kick's and Snare's clip lights lit; returns their ids.
fn clipped_kick_and_snare() -> (egui_kittest::Harness<'static, SoundApp>, TrackId, TrackId) {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    {
        use egui_kittest::kittest::{NodeT, Queryable};
        assert!(h.get_by_label("Kick clip light").accesskit_node().is_disabled(), "an unlit light takes no press");
    }
    for t in [kick, snare] {
        h.state_mut().meters.entry(t).or_default().clip = true;
    }
    h.run_steps(2);
    (h, kick, snare)
}

/// A lit clip light is a button: pressing it clears the clip lights, as Clear All Clip Indicators does. Screen readers
/// hear which meter it belongs to and whether it is lit; an unlit light can't be pressed.
#[test]
fn clicking_a_lit_clip_light_clears_the_clip_lights() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, kick, snare) = clipped_kick_and_snare();
    let light = h.get_by_label("Kick clip light");
    assert!(!light.accesskit_node().is_disabled());
    assert_eq!(light.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the light says it is lit");
    light.click();
    h.run_steps(2);
    assert!(!h.state().meters[&kick].clip && !h.state().meters[&snare].clip, "the press clears every clip light");
    assert_ne!(h.get_by_label("Kick clip light").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
}

/// Pressing a focused clip light by keyboard clears it and leaves the focus on it, now dark, so the screen reader hears
/// the change on the focused control and Tab carries on from the light instead of from the top of the window.
#[test]
fn pressing_a_clip_light_by_keyboard_keeps_the_focus_on_it() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let (mut h, kick, snare) = clipped_kick_and_snare();
    h.get_by_label("Kick clip light").focus();
    h.run_steps(2);
    assert!(h.get_by_label("Kick clip light").is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!h.state().meters[&kick].clip && !h.state().meters[&snare].clip, "Enter clears the clip lights");
    let light = h.get_by_label("Kick clip light");
    assert!(light.is_focused(), "the focus stays on the light it pressed");
    assert!(!light.accesskit_node().is_disabled(), "the focused light is not reported as disabled");
    assert_ne!(light.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "the focused light says it is dark");
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    assert!(!h.get_by_label("Kick clip light").is_focused());
    assert!(h.ctx.memory(|m| m.focused()).is_some(), "Tab moves on to another control");
    h.run_steps(2);
    assert!(h.get_by_label("Kick clip light").accesskit_node().is_disabled(), "once the focus leaves, the dark light is inert again");
}

#[test]
fn automation_first_pass_after_start_is_due_without_overflow() {
    // `last_write_at` starts (and resets) at `i64::MIN`: the previous
    // `(pos - last).abs()` panicked here in debug builds.
    assert!(automation_step_due(0, i64::MIN, 960));
    assert!(automation_step_due(48_000, i64::MIN, 960));
}

#[test]
fn automation_write_throttles_to_step() {
    assert!(!automation_step_due(1_000, 900, 960));
    assert!(automation_step_due(2_000, 900, 960));
}

#[test]
fn automation_write_fires_after_loop_wrap() {
    assert!(automation_step_due(0, 1_000_000, 960));
}

/// Write-mode passes replace automation only along the stretches they play; skipped jumps keep the old ride, and
/// stop writes the last point.
#[test]
fn a_write_pass_replaces_the_automation_it_plays_over() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let fader = app.engine.session().track_by_name("Kick").unwrap().mixer.volume_db;
    let q = i64::from(app.engine.session().sample_rate.hz()) / 4;
    // The old ride: a point every 10 ms for 3 s.
    for at in (0..12 * q).step_by(usize::try_from(q / 25).unwrap()) {
        app.run("automation.set_point", json!({"track": "Kick", "at": at, "value": -30.0})).unwrap();
    }
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    app.run("transport.locate", json!({"at": 0})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    // Passes a quarter second apart, sparse like a covered window's.
    let pass = |app: &mut SoundApp| {
        app.handle_transport(0.25);
        app.write_automation();
    };
    pass(&mut app);
    pass(&mut app);
    // Two jumps: the stretches they skip keep the old ride.
    app.run("transport.locate", json!({"at": 4 * q})).unwrap();
    pass(&mut app);
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 7 * q, "end": 11 * q})).unwrap();
    app.run("transport.play_selection", json!({})).unwrap();
    pass(&mut app);
    app.handle_transport(0.25);
    app.run("transport.stop", json!({})).unwrap();
    app.handle_transport(0.0);
    app.write_automation();
    let lane = app.engine.session().track_by_name("Kick").unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap();
    let values = |from, to| lane.points.iter().filter(|p| (from..=to).contains(&p.at)).map(|p| p.value).collect::<Vec<_>>();
    assert_eq!(values(q, 2 * q), [fader; 2]);
    assert_eq!(lane.value_at(3 * q, 0.0), -30.0);
    assert_eq!(lane.value_at(6 * q, 0.0), -30.0);
    // Stop writes the last point, at 9q.
    assert_eq!(values(8 * q, 9 * q), [fader; 2]);
    assert_eq!(lane.value_at(10 * q, 0.0), -30.0);
}

/// What a late plugin still holds when playback starts, comes round a loop or jumps was played before that. It gets the
/// value from there, so that is where the pass begins, and nothing before it is written.
#[test]
fn a_pass_behind_a_plugin_that_is_late_begins_where_playback_does() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    // The old ride: a point every 10 ms for 2 s.
    for at in (0..96_000).step_by(480) {
        app.run("automation.set_point", json!({"track": "Kick", "at": at, "value": -30.0})).unwrap();
    }
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 24_000, "end": 72_000})).unwrap();
    app.meter_snapshot.tracks.entry(kick).or_default().late.fader = 6_000;
    let write = |app: &mut SoundApp, at, db| {
        app.run("mix.volume", json!({"track": "Kick", "db": db})).unwrap();
        app.engine.transport.position = at;
        app.write_automation();
    };
    let level = |app: &SoundApp, at| app.engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap().value_at(at, 0.0);
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.0);
    write(&mut app, 24_500, -3.0);
    assert_eq!(level(&app, 24_000), -3.0, "started");
    write(&mut app, 71_000, -6.0);
    write(&mut app, 24_500, -9.0);
    assert_eq!(level(&app, 24_000), -9.0, "came round");
    app.run("transport.locate", json!({"at": 48_000})).unwrap();
    app.handle_transport(0.0);
    write(&mut app, 48_500, -12.0);
    assert_eq!(level(&app, 48_000), -12.0, "jumped");
    app.run("transport.play", json!({"from": 60_000})).unwrap();
    app.handle_transport(0.0);
    write(&mut app, 60_500, -15.0);
    assert_eq!(level(&app, 60_000), -15.0, "played on from elsewhere");
    assert_eq!([level(&app, 23_520), level(&app, 72_000)], [-30.0; 2], "outside the loop");
}

/// A VCA Master's fader acts on its members' sound: on the earliest where they differ. An inactive one has none.
#[test]
fn a_written_point_is_where_the_sound_is_that_the_control_acts_on() {
    use soundcraft_mix::{Late, StripMeter};
    use soundcraft_model::{AutoParam, Route, SendSlot};
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"count": 3})).unwrap();
    app.run("track.new", json!({"kind": "vca"})).unwrap();
    let s = app.engine.session_mut();
    let [vox, keys, parked, vca] = s.tracks.iter().map(|t| t.id).collect::<Vec<_>>()[..] else { panic!("four tracks") };
    s.track_mut(parked).unwrap().inactive = true;
    for (slot, pre_fader) in [(0, true), (1, false)] {
        let mut send = SendSlot::new(Route::None);
        send.pre_fader = pre_fader;
        s.track_mut(vox).unwrap().mixer.sends[slot] = Some(send);
    }
    let fader = |fader| Late { fader, ..Late::default() };
    for (track, late) in
        [(vox, Late { fader: 300, pre_fader_sends: 100, post_fader_sends: 500, ..Late::default() }), (keys, fader(200)), (parked, fader(100))]
    {
        s.track_mut(track).unwrap().mixer.vca = Some(vca.0);
        app.meter_snapshot.tracks.insert(track, StripMeter { late, ..StripMeter::default() });
    }
    app.run("mix.automation_mode", json!({"tracks": [vox.0, keys.0, vca.0], "mode": "write"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..3 {
        app.handle_transport(0.1);
        app.write_automation();
    }
    let behind = |track, param| {
        let lane = app.engine.session().track(track).unwrap().lane(&param).unwrap();
        app.engine.transport.position - lane.points.last().unwrap().at
    };
    assert_eq!(behind(vox, AutoParam::Volume), 300);
    assert_eq!(behind(vox, AutoParam::SendLevel(0)), 100);
    assert_eq!(behind(vox, AutoParam::SendLevel(1)), 500);
    assert_eq!(behind(keys, AutoParam::Volume), 200);
    assert_eq!(behind(vca, AutoParam::Volume), 200);
}

/// A member the meters don't know yet (added since the last poll) is not late, so a VCA Master is written on its sound.
#[test]
fn a_vca_master_is_written_at_a_member_the_meters_do_not_know_yet() {
    use soundcraft_mix::{Late, StripMeter};
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"count": 2})).unwrap();
    app.run("track.new", json!({"kind": "vca"})).unwrap();
    let s = app.engine.session_mut();
    let [late, new, vca] = s.tracks.iter().map(|t| t.id).collect::<Vec<_>>()[..] else { panic!("three tracks") };
    for track in [late, new] {
        s.track_mut(track).unwrap().mixer.vca = Some(vca.0);
    }
    let meter = StripMeter { late: Late { fader: 6_000, ..Late::default() }, ..StripMeter::default() };
    app.meter_snapshot.tracks.insert(late, meter);
    app.run("mix.automation_mode", json!({"tracks": [vca.0], "mode": "write"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    for _ in 0..3 {
        app.handle_transport(0.1);
        app.write_automation();
    }
    let lane = app.engine.session().track(vca).unwrap().lane(&AutoParam::Volume).unwrap();
    assert_eq!(app.engine.transport.position - lane.points.last().unwrap().at, 0);
}

/// A fader moved during playback behind plugins that make the sound late is heard at once, and comes back with the same
/// sound.
#[test]
fn a_fader_ride_behind_plugins_that_are_late_comes_back_with_the_same_sound() {
    const BLOCK: usize = 512;
    for mode in ["write", "touch"] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        let s = app.engine.session_mut();
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 60_000]] };
        let source = soundcraft_model::SourceId(902);
        s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(audio)));
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "steady", source, 0, 0, 60_000);
        let track = s.tracks.first_mut().unwrap();
        let vox = track.id;
        track.playlist_mut().unwrap().clips.push(clip);
        // Eight times 10 ms: four steps of the pass.
        for slot in &mut track.mixer.inserts[..8] {
            let mut late = soundcraft_model::Insert::new("compressor");
            late.params.insert("ratio".into(), 1.0);
            late.params.insert("lookahead".into(), 10.0);
            *slot = Some(late);
        }
        // The first frame that is quiet. A ride pulls the fader down after 20 blocks.
        let quiet_from = |app: &mut SoundApp, ride: bool| {
            let mut mixer = soundcraft_mix::MixEngine::new(48_000.0, BLOCK);
            let mut out = vec![vec![0.0; BLOCK]; 2];
            let mut heard: Vec<f32> = Vec::new();
            app.engine.transport.playing = ride;
            app.pointer_down = ride;
            app.gesture = ride.then_some(super::Gesture::Fader { track: vox, start_db: 0.0, record: false });
            for block in 0..60 {
                if ride && block == 20 {
                    app.run("mix.volume", json!({"track": vox.0, "db": -60.0})).unwrap();
                }
                mixer.render(app.engine.session(), (block * BLOCK) as i64, BLOCK, &mut out);
                heard.extend(&out[0]);
                if ride {
                    app.meter_snapshot.tracks.clone_from(&mixer.meters);
                    app.engine.transport.position = ((block + 1) * BLOCK) as i64;
                    app.write_automation();
                }
            }
            let loud = heard.iter().position(|x| *x > 0.1).unwrap();
            loud + heard[loud..].iter().position(|x| *x < 0.1).unwrap()
        };
        app.run("mix.automation_mode", json!({"tracks": ["Vox"], "mode": mode})).unwrap();
        let ridden = quiet_from(&mut app, true);
        assert!(ridden.abs_diff(20 * BLOCK) < 1_536, "{mode}: pulled down at {}, heard at {ridden}", 20 * BLOCK);
        app.run("mix.automation_mode", json!({"tracks": ["Vox"], "mode": "read"})).unwrap();
        let played = quiet_from(&mut app, false);
        assert!(ridden.abs_diff(played) < 1_024, "{mode}: ridden at {ridden}, played at {played}");
    }
}

/// Automation pass writes and the fader ride driving them collapse into one undo step.
#[test]
fn a_pass_and_the_fader_ride_driving_it_are_one_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    let steps = app.engine.undo_history().len();
    for frame in 0..60 {
        app.handle_transport(1.0 / 60.0);
        app.write_automation();
        // What the Mix window's fader sends while it is dragged.
        let db = -10.0 + frame as f32 / 10.0;
        app.engine.execute_merged("mix.volume", &json!({"track": kick.0, "db": db}), &format!("fader:{}", kick.0)).unwrap();
    }
    app.run("transport.stop", json!({})).unwrap();
    app.handle_transport(0.0);
    app.write_automation();
    assert_eq!(app.engine.undo_history().len(), steps + 1);
}

/// #1146: a send's level writes its own automation lane, by the track's mode like its fader: Touch
/// while the send is dragged, Latch from the first drag until stop, Write throughout. The track's
/// volume lane is left alone.
#[test]
fn a_dragged_send_level_writes_send_automation() {
    use soundcraft_model::AutoParam;
    let points = |app: &SoundApp, param: &AutoParam| app.engine.session().track_by_name("Lead").unwrap().lane(param).map_or(0, |l| l.points.len());
    let level = |app: &SoundApp| app.engine.session().track_by_name("Lead").unwrap().lane(&AutoParam::SendLevel(0)).map(|l| l.points.clone());
    let pass = |app: &mut SoundApp| {
        app.handle_transport(0.1);
        app.write_automation();
    };
    for mode in ["touch", "latch", "write"] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let lead = app.engine.session().track_by_name("Lead").unwrap().id;
        assert!(app.engine.session().track(lead).unwrap().mixer.sends[0].is_some(), "the demo's Lead sends to the reverb");
        let volume = points(&app, &AutoParam::Volume);
        app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": mode})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        for _ in 0..3 {
            pass(&mut app);
        }
        let before_drag = points(&app, &AutoParam::SendLevel(0));
        if mode == "write" {
            assert!(before_drag > 0, "Write writes the send without a drag");
        } else {
            assert_eq!(before_drag, 0, "{mode}: nothing written before the send is touched");
        }
        // What the send's slot and its floating window do while the level is dragged.
        app.pointer_down = true;
        app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
        for frame in 0..4 {
            pass(&mut app);
            let db = -12.0 + frame as f32;
            app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": db}), &format!("send:{}:0", lead.0)).unwrap();
        }
        let dragged = points(&app, &AutoParam::SendLevel(0));
        assert!(dragged >= before_drag + 3, "{mode}: the drag is written ({before_drag} -> {dragged})");
        assert!(level(&app).unwrap().iter().any(|p| (p.value - (-10.0)).abs() < 1e-6), "{mode}: the points follow the send level");
        // Released.
        app.pointer_down = false;
        app.gesture = None;
        for _ in 0..3 {
            pass(&mut app);
        }
        let released = points(&app, &AutoParam::SendLevel(0));
        if mode == "touch" {
            // Letting go writes the glide back to the curve from before the pass, and nothing after it.
            assert!(released <= dragged + 2, "Touch stops writing when the send is let go ({dragged} -> {released})");
            for _ in 0..3 {
                pass(&mut app);
            }
            assert_eq!(points(&app, &AutoParam::SendLevel(0)), released, "Touch writes nothing more after the glide back");
        } else {
            assert!(released > dragged, "{mode}: keeps writing after the release");
        }
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        app.write_automation();
        if mode != "write" {
            assert_eq!(points(&app, &AutoParam::Volume), volume, "{mode}: the track's volume lane is left alone");
        }
        assert!(app.touched_sends.is_empty(), "{mode}: stop ends the pass");
    }
}

/// A pass writes nothing to the lane of a parameter switched off in the Automation window, not even
/// while its fader is dragged; the other parameter is written as before.
#[test]
fn a_pass_leaves_the_lane_of_a_parameter_switched_off_alone() {
    use soundcraft_model::AutoParam;
    for mode in ["write", "touch", "latch"] {
        for (off, kept, other) in [("volume", AutoParam::Volume, AutoParam::SendLevel(0)), ("send level", AutoParam::SendLevel(0), AutoParam::Volume)]
        {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
            let lead = app.engine.session().track_by_name("Lead").unwrap().id;
            app.run("automation.enable", json!({"param": off, "value": false})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": mode})).unwrap();
            let lane = |app: &SoundApp, param: &AutoParam| app.engine.session().track(lead).unwrap().lane(param).cloned();
            let before = [lane(&app, &kept), lane(&app, &other)];
            app.run("transport.play", json!({})).unwrap();
            // The control that is switched off is held down through the whole pass.
            app.pointer_down = true;
            app.gesture = Some(match kept {
                AutoParam::Volume => super::Gesture::Fader { track: lead, start_db: app.engine.session().track(lead).unwrap().mixer.volume_db },
                _ => super::Gesture::SendFader { track: lead, slot: 0 },
            });
            for _ in 0..4 {
                app.handle_transport(0.1);
                app.write_automation();
            }
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(0.0);
            app.write_automation();
            assert_eq!(lane(&app, &kept), before[0], "{mode}: {off} is off");
            if mode == "write" {
                assert_ne!(lane(&app, &other), before[1], "{mode}: {other:?} is written while {off} is off");
            }
        }
    }
}

/// A parameter switched off while a pass writes it goes back to the curve it had, as a Touch lane that is let go.
#[test]
fn a_parameter_switched_off_during_a_pass_goes_back_to_its_curve() {
    for mode in ["write", "touch", "latch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 20);
        app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
        let off = app.engine.transport.position;
        play_frames(&mut app, 40);
        let stop = stop_pass(&mut app);
        assert!(stop > off + sec, "{mode}: {off} to {stop}");
        assert_eq!([off - 1, off + sec, stop].map(|at| kick_volume(&app, at)), [-30.0, -10.0, -10.0], "{mode}");
    }
}

/// Left in Write, the track's next pass would write over everything once the parameter is switched on again.
#[test]
fn a_write_pass_leaves_the_track_in_latch_when_what_it_wrote_was_switched_off_before_stop() {
    let (mut app, kick, _) = kick_ride("write");
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
    play_frames(&mut app, 20);
    stop_pass(&mut app);
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
}

#[test]
fn a_write_track_with_volume_off_before_play_leaves_the_next_pass_in_latch() {
    let (mut app, kick, _) = kick_ride("write");
    let volume = |app: &SoundApp| app.engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).cloned();
    let before = volume(&app);
    app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
    let steps = app.engine.undo_history().len();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    stop_pass(&mut app);
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
    assert_eq!(app.engine.undo_history().len(), steps + 1, "the mode change is undoable");

    app.run("automation.enable", json!({"param": "volume", "value": true})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    stop_pass(&mut app);
    assert_eq!(volume(&app), before);
    assert_eq!(app.engine.undo_history().len(), steps + 1, "the untouched pass adds no step");
}

/// A jump or Stop can close a lane before the next writing frame notices the switch.
#[test]
fn a_jump_after_switching_volume_off_or_a_stop_keeps_the_last_write_and_the_curve() {
    for action in ["locate", "loop", "stop"] {
        let (mut app, kick, sec) = kick_ride("write");
        let end = 2 * sec;
        let before = kick_volume(&app, end + sec);
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": sec, "end": end})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 19);
        let last = app.engine.transport.position;
        let written = kick_volume(&app, last);
        app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
        grab_fader(&mut app, kick, -30.0);
        if action == "locate" {
            app.run("transport.locate", json!({"at": sec})).unwrap();
        }
        if action != "stop" {
            play_frames(&mut app, 2);
        }
        stop_pass(&mut app);
        assert_eq!(kick_volume(&app, last), written, "{action}");
        assert_eq!(kick_volume(&app, end + sec), before, "{action}");
    }
}

/// The sound can get later between the last write and Stop (a plug-in is put on the track): the old curve still goes one
/// sample after what was written, not over it.
#[test]
fn switching_volume_off_keeps_the_last_write_when_latency_grows_before_stop() {
    let (mut app, kick, sec) = kick_ride("write");
    let before = kick_volume(&app, sec);
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 4);
    let last = app.engine.transport.position;
    let written = kick_volume(&app, last);
    assert_ne!(written, before);
    app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
    app.meter_snapshot.tracks.entry(kick).or_default().late.fader += 1;
    stop_pass(&mut app);
    assert_eq!([kick_volume(&app, last), kick_volume(&app, last + 1)], [written, before]);
}

/// The app with the Automation window open.
fn automation_window(engine: soundcraft_engine::Engine) -> egui_kittest::Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine, None, Services::default());
    app.run("window.automation", json!({})).unwrap();
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// A box under "Enabled parameters" in the Automation window switches its parameter off and on, and
/// shows what a command set.
#[test]
fn the_automation_windows_boxes_switch_the_parameters_that_are_written() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::kittest::{NodeT, Queryable};
    use soundcraft_model::AutomationKind;
    let mut h = automation_window(soundcraft_engine::Engine::default());
    let shown = |h: &egui_kittest::Harness<'_, SoundApp>, kind: AutomationKind| {
        h.get_by_role_and_label(Role::CheckBox, kind.label()).accesskit_node().toggled() == Some(Toggled::True)
    };
    for kind in AutomationKind::ALL {
        assert!(shown(&h, kind), "{kind:?} starts switched on");
        h.get_by_role_and_label(Role::CheckBox, kind.label()).click();
        h.run_steps(2);
        assert_eq!(AutomationKind::ALL.map(|k| k.enabled(&h.state().engine.session().edit)), AutomationKind::ALL.map(|k| k != kind));
        assert_eq!(h.state().engine.journal.back().map(|(id, _)| id.as_str()), Some("automation.enable"), "the box runs the command");
        assert!(!shown(&h, kind), "{kind:?}");
        h.state_mut().run("automation.enable", json!({"param": kind.label(), "value": true})).unwrap();
        h.run_steps(2);
        assert!(shown(&h, kind), "{kind:?}");
    }
}

/// A pass is one undo step, also when a box in the Automation window is clicked while it writes. Undo takes the pass
/// back and leaves the box as it is.
#[test]
fn a_box_clicked_during_a_pass_does_not_split_its_undo_step() {
    use egui_kittest::kittest::Queryable;
    use soundcraft_model::{AutoParam, AutomationKind};
    let mut h = automation_window(soundcraft_engine::demo::demo_engine());
    h.state_mut().run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "write"})).unwrap();
    let volume =
        |h: &egui_kittest::Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Lead").unwrap().lane(&AutoParam::Volume).cloned();
    let (steps, before) = (h.state().engine.undo_history(), volume(&h));
    h.state_mut().run("transport.play", json!({})).unwrap();
    for click in [true, false] {
        for _ in 0..4 {
            h.state_mut().handle_transport(0.1);
            h.state_mut().write_automation();
        }
        if click {
            h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "pan").click();
            h.run_steps(2);
        }
    }
    h.state_mut().run("transport.stop", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().engine.undo_history().len(), steps.len() + 1, "one step for the whole pass");
    assert_ne!(volume(&h), before);
    assert!(h.state_mut().engine.undo());
    assert_eq!(volume(&h), before);
    assert!(!AutomationKind::Pan.enabled(&h.state().engine.session().edit), "the box stays as it was clicked");
}

/// A latched send stops writing once it is retargeted, and returning it to the touched bus
/// does not resume the latch without a new touch.
#[test]
fn a_send_retargeted_away_and_back_stays_released() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let points = |app: &SoundApp| app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).map_or(0, |l| l.points.len());
    let pass = |app: &mut SoundApp| {
        app.handle_transport(0.1);
        app.write_automation();
    };
    let original = {
        let s = app.engine.session();
        let soundcraft_model::Route::Bus(bus) = &s.track(lead).unwrap().mixer.sends[0].as_ref().unwrap().target else { panic!("a bus send") };
        s.bus(*bus).unwrap().name.clone()
    };
    app.run("mix.new_bus", json!({"name": "Other"})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    pass(&mut app);
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
    pass(&mut app);
    app.pointer_down = false;
    app.gesture = None;
    pass(&mut app);
    assert!(points(&app) > 0, "the touch latched the send");
    app.run("mix.send", json!({"track": lead.0, "slot": 0, "bus": "Other"})).unwrap();
    pass(&mut app);
    app.run("mix.send", json!({"track": lead.0, "slot": 0, "bus": original})).unwrap();
    let returned = points(&app);
    for _ in 0..3 {
        pass(&mut app);
    }
    assert_eq!(points(&app), returned, "the latch stays released after the send returns");
}

#[test]
fn plugin_states_read_during_a_drag_keep_it_one_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "plugin": "gain", "slot": 0})).unwrap();
    let steps = app.engine.undo_history().len();
    for frame in 0..60u8 {
        // What a plugin editor reports each frame of a drag, and the state the plugin marked dirty.
        let gain = -10.0 + f32::from(frame) / 10.0;
        app.engine.execute_merged("mix.insert_param", &json!({"track": kick.0, "slot": 0, "param": "gain", "value": gain}), "param:drag").unwrap();
        let _ = app.store_plugin_states(vec![(kick, 0, vec![frame, 1])]);
    }
    assert_eq!(app.engine.undo_history().len(), steps + 1);
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes(), Some(vec![59, 1]));
}

/// One UI frame of plugin editors: the instruments edited in theirs, the plugins that said
/// their state changed, the editors closed, and the state every plugin has now. Returns the
/// plugins whose state was read.
fn editor_frame(app: &mut SoundApp, edited: &[TrackId], changed: &[(TrackId, usize)], closed: &[TrackId], now: u8) -> Vec<(TrackId, usize)> {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let edits: Vec<_> = edited.iter().map(|&t| (t, slot, "cutoff".to_string(), f32::from(now))).collect();
    let due = super::editor_states_due(&mut app.editor_states, &edits, changed.to_vec(), |(t, _)| closed.contains(&t));
    let states = due.iter().map(|&(t, slot)| (t, slot, vec![now, 1])).collect();
    app.store_editor_changes(edits, states);
    due
}

fn instrument_state(app: &SoundApp, t: TrackId) -> Option<Vec<u8>> {
    app.engine.session().track(t).unwrap().instrument.as_ref().unwrap().state_bytes()
}

#[test]
fn an_instrument_editor_drag_reads_and_stores_its_state_once() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let mut reads = Vec::new();
    let mut revisions = Vec::new();
    for now in 0..60 {
        reads.extend(editor_frame(&mut app, &[keys], &[], &[], now));
        revisions.push(app.engine.revision);
    }
    reads.extend(editor_frame(&mut app, &[], &[], &[], 59));
    revisions.push(app.engine.revision);
    assert_eq!(reads, [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    // The session goes to the audio thread on each new revision: once, not every frame.
    revisions.dedup();
    assert_eq!(revisions.len(), 2, "{revisions:?}");
    assert_eq!(instrument_state(&app, keys), Some(vec![59, 1]));
}

fn instrument_param(app: &SoundApp, t: TrackId, id: &str) -> Option<f32> {
    app.engine.session().track(t).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get(id).copied())
}

/// What a test pushes when it fills the queue directly: the session value recorded now is the
/// one the flush compares against.
fn push_queued_param(app: &mut SoundApp, track: TrackId, param: &str, value: f32) {
    app.editor_instrument_params.push(super::QueuedInstrumentParam {
        track,
        param: param.to_string(),
        value,
        session_at_queue: instrument_param(app, track, param),
        generation: app.engine.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT),
    });
}

#[test]
fn an_instrument_parameter_the_session_holds_follows_its_editor_with_the_state() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    let steps = app.engine.undo_history().len();
    for now in 40..45 {
        editor_frame(&mut app, &[keys], &[], &[], now);
    }
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(1000.0), "mid-gesture the session is left alone");
    let revision = app.engine.revision;
    editor_frame(&mut app, &[], &[], &[], 44);
    assert_eq!(app.engine.revision, revision.wrapping_add(1), "the parameter and the state share one document revision");
    let cutoff = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(44f32.clamp(cutoff.min, cutoff.max)), "stored with the state");
    assert_eq!(instrument_state(&app, keys), Some(vec![44, 1]));
    assert_eq!(app.engine.undo_history().len(), steps + 1, "one undo step for the gesture");
    assert!(app.editor_instrument_params.is_empty());

    // A parameter the session doesn't hold stays in the instrument's state only.
    app.engine.session_mut().track_mut(keys).and_then(|tr| tr.instrument.as_mut()).unwrap().params.remove("cutoff");
    editor_frame(&mut app, &[keys], &[], &[], 50);
    editor_frame(&mut app, &[], &[], &[], 50);
    assert_eq!(instrument_param(&app, keys, "cutoff"), None);
    assert_eq!(instrument_state(&app, keys), Some(vec![50, 1]));
}

#[test]
fn a_non_finite_editor_value_is_neither_queued_nor_stored() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    app.run("mix.insert", json!({"track": kick.0, "plugin": "gain", "slot": 0})).unwrap();
    let steps = app.engine.undo_history().len();
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        app.store_editor_changes(vec![(keys, slot, "cutoff".to_string(), bad), (kick, 0, "gain".to_string(), bad)], Vec::new());
    }
    assert!(app.editor_instrument_params.is_empty(), "nothing to store later");
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(1000.0));
    assert_eq!(app.engine.undo_history().len(), steps, "no insert command was sent");
    app.store_editor_changes(vec![(keys, slot, "cutoff".to_string(), 44.0)], Vec::new());
    assert_eq!(app.editor_instrument_params.len(), 1, "a finite value still queues");
}

/// `SoundApp::logic` drains control commands before it polls editor edits. A command that
/// changes a queued parameter before the gesture flushes owns that parameter.
#[test]
fn a_later_command_wins_over_a_queued_editor_value() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    // The gesture stays open, so the editor value is queued and not stored yet.
    editor_frame(&mut app, &[keys], &[], &[], 44);
    assert_eq!(app.editor_instrument_params.len(), 1);
    assert_eq!(app.editor_instrument_params[0].value, 44.0);
    assert_eq!(app.editor_instrument_params[0].session_at_queue, Some(1000.0));
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(1000.0));
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 2000})).unwrap();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(2000.0));
    // The same key again keeps the newest editor value and the first recorded session value.
    editor_frame(&mut app, &[keys], &[], &[], 50);
    assert_eq!(app.editor_instrument_params.len(), 1);
    assert_eq!(app.editor_instrument_params[0].value, 50.0);
    assert_eq!(app.editor_instrument_params[0].session_at_queue, Some(1000.0));
    // Gesture flush through the state store. The queued 50 must not replace 2000.
    app.store_plugin_states(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, vec![50, 1])]);
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(2000.0), "a later command owns the parameter");
    assert_eq!(instrument_state(&app, keys), Some(vec![50, 1]), "the plugin state is still stored");
    assert!(app.editor_instrument_params.is_empty());
}

/// An edit still waiting in a plugin's editor (not yet taken by the throttled poll) is in the
/// exported session too, not an older queued value.
#[test]
fn exporting_tracks_as_a_session_takes_an_edit_the_editor_had_not_yet_handed_over() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    push_queued_param(&mut app, keys, "cutoff", 440.0);
    let reports = Rc::new(RefCell::new(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".to_string(), 660.0)]));
    let (latest, polls, captures) = (Rc::new(Cell::new(1u8)), Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
    app.editor_poll_fixture = Some(poll_fixture(&reports, &latest, &polls, &captures));
    app.editor_poll_due = false;
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-export-tracks-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Part.scraft");
    app.run("file.export_selected_tracks_as_session", json!({"path": path, "tracks": [keys.0]})).unwrap();
    assert_eq!(polls.get(), 1, "the export polled the editors before storing");
    let mut part = soundcraft_engine::Engine::default();
    soundcraft_engine::io::open_session(&mut part, &path).unwrap();
    let cutoff = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap();
    let stored = part.session().track(keys).and_then(|t| t.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
    assert_eq!(stored, Some(660.0f32.clamp(cutoff.min, cutoff.max)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Save Copy, Bounce Mix and Bounce Stems run on a detached copy, which takes an edit still
/// waiting in a plugin's editor first, like any other save: the copy holds it, not an older
/// queued value.
#[test]
fn a_detached_export_takes_an_edit_the_editor_had_not_yet_handed_over() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-export-detached-edit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for id in ["session.save_copy", "file.bounce_mix", soundcraft_engine::io::BOUNCE_STEMS_ID, "bounce dialog"] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
        push_queued_param(&mut app, keys, "cutoff", 440.0);
        let reports = Rc::new(RefCell::new(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".to_string(), 660.0)]));
        let (latest, polls, captures) = (Rc::new(Cell::new(1u8)), Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
        app.editor_poll_fixture = Some(poll_fixture(&reports, &latest, &polls, &captures));
        app.editor_poll_due = false;
        let params = match id {
            "session.save_copy" => json!({"path": dir.join("Copy.scraft")}),
            "file.bounce_mix" => json!({"path": dir.join("Mix.wav"), "start": 0, "end": 32}),
            "bounce dialog" => json!({"path": dir.join("Dialog.wav"), "start": 0, "end": 32}),
            _ => json!({"dir": dir.join("Stems"), "start": 0, "end": 32}),
        };
        if id == "bounce dialog" {
            crate::bounce::start(&mut app, &params);
            assert!(app.bounce.is_some());
        } else {
            app.run(id, params).unwrap();
        }
        assert_eq!(polls.get(), 1, "{id} polled the editors before the copy was made");
        if id == "session.save_copy" {
            let mut copy = soundcraft_engine::Engine::default();
            soundcraft_engine::io::open_session(&mut copy, dir.join("Copy.scraft")).unwrap();
            let cutoff = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap();
            let stored = copy.session().track(keys).and_then(|t| t.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
            assert_eq!(stored, Some(660.0f32.clamp(cutoff.min, cutoff.max)));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A hosted instrument whose `save_state` returns `None` (VST3 `getState` refused) still
/// stores the parameters the session holds. The stored state blob is left as it was.
#[test]
fn held_instrument_params_persist_when_state_capture_returns_none() {
    use std::cell::Cell;
    use std::rc::Rc;

    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    app.engine.execute("mix.instrument_param", &json!({"track": lead.0, "param": "cutoff", "value": 800})).unwrap();
    app.engine.session_mut().track_mut(keys).and_then(|tr| tr.instrument.as_mut()).unwrap().set_state_bytes(b"keep");
    let kept = instrument_state(&app, keys);
    let phase = Rc::new(Cell::new(0u8));
    let phase_poll = phase.clone();
    app.editor_poll_fixture = Some(Box::new(move |pending| {
        let n = phase_poll.get();
        phase_poll.set(n + 1);
        // Frame 0: both gestures are in progress. Frame 1: Keys ends, Lead continues.
        // Frame 2: Lead ends. The capture returns no state for whatever is due.
        let edits = match n {
            0 => vec![
                (keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".to_string(), 44.0),
                (lead, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".to_string(), 55.0),
            ],
            1 => vec![(lead, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".to_string(), 56.0)],
            _ => Vec::new(),
        };
        super::editor_changes(pending, edits, Vec::new(), |_| false, |_due| Vec::new())
    }));
    let cutoff = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap();
    let clamped = |v: f32| v.clamp(cutoff.min, cutoff.max);

    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(1000.0), "mid-gesture the session is left alone");
    assert_eq!(instrument_param(&app, lead, "cutoff"), Some(800.0));
    assert_eq!(app.editor_instrument_params.len(), 2);
    assert!(app.has_unsaved_changes(), "queued parameters count as unsaved work");

    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(clamped(44.0)), "stored with mix.insert_params");
    assert_eq!(instrument_state(&app, keys), kept, "a missing state does not clear the stored bytes");
    assert_eq!(instrument_param(&app, lead, "cutoff"), Some(800.0), "a gesture still in progress stays queued");
    assert!(app.editor_instrument_params.iter().any(|e| e.track == lead));
    assert!(!app.editor_instrument_params.iter().any(|e| e.track == keys));

    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(instrument_param(&app, lead, "cutoff"), Some(clamped(56.0)));
    assert!(app.editor_instrument_params.is_empty(), "no queued entry is left behind");
}

/// Saving (or closing) with no live state reader must not drop parameters already queued.
#[test]
fn a_save_with_no_state_capture_keeps_queued_instrument_params() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    app.engine.session_mut().track_mut(keys).and_then(|tr| tr.instrument.as_mut()).unwrap().set_state_bytes(b"keep");
    let kept = instrument_state(&app, keys);
    push_queued_param(&mut app, keys, "cutoff", 44.0);
    assert!(app.player().is_none(), "this capture has no hosted instrument to ask");
    app.capture_plugin_states();
    let cutoff = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).unwrap();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(44.0f32.clamp(cutoff.min, cutoff.max)));
    assert_eq!(instrument_state(&app, keys), kept);
    assert!(app.editor_instrument_params.is_empty());

    // The player going away mid-gesture takes the same path through the editor poll.
    push_queued_param(&mut app, keys, "cutoff", 70.0);
    app.editor_states.push((keys, soundcraft_mix::INSTRUMENT_SLOT));
    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(instrument_param(&app, keys, "cutoff"), Some(70.0f32.clamp(cutoff.min, cutoff.max)));
    assert!(app.editor_states.is_empty());
    assert!(app.editor_instrument_params.is_empty());
    assert_eq!(instrument_state(&app, keys), kept);
}

/// An edit a plugin editor still holds counts as unsaved work, also for an agent.
#[test]
fn recovering_other_work_is_refused_while_an_editor_holds_an_edit() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.mark_clean();
    let open = |app: &mut SoundApp| app.run("session.recovery.open", json!({"dir": "/nowhere"})).unwrap_err();
    let clean = open(&mut app);
    push_queued_param(&mut app, keys, "cutoff", 44.0);
    assert!(!app.engine.is_dirty());
    let refused = open(&mut app);
    assert!(refused.contains("unsaved changes") && !clean.contains("unsaved changes"), "{refused}\n{clean}");
}

/// A value queued for one instrument doesn't reach the one that replaces it, whether that has the
/// parameter or not, and doesn't keep its state from being stored.
#[test]
fn a_queued_editor_value_does_not_follow_a_swapped_instrument() {
    for (plugin, shares_id) in [("drum_synth", false), ("subtractive_synth", true)] {
        assert_eq!(soundcraft_dsp::plugin_info(plugin).unwrap().param("cutoff").is_some(), shares_id, "{plugin}");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
        editor_frame(&mut app, &[keys], &[], &[], 44);
        assert_eq!(app.editor_instrument_params.len(), 1);
        app.engine.execute("mix.instrument", &json!({"track": keys.0, "plugin": plugin})).unwrap();
        let before = instrument_param(&app, keys, "cutoff");
        assert_ne!(before, Some(1000.0), "{plugin} starts with its own values");

        let failed = app.store_plugin_states(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, vec![7, 1])]);
        assert!(failed.is_empty(), "{plugin}: {failed:?}");
        assert_eq!(instrument_state(&app, keys), Some(vec![7, 1]), "{plugin}: the new instrument's state is stored");
        assert_eq!(instrument_param(&app, keys, "cutoff"), before, "{plugin}: the old instrument's value isn't");
        assert!(app.editor_instrument_params.is_empty(), "{plugin}: nothing keeps the session unsaved");
    }
}

/// The same instrument again with the same stored value: nothing in the session tells the two
/// apart but the slot's state generation. An edit from the old one's editor reaches the new one
/// neither from the queue nor when the report comes in after the swap.
#[test]
fn an_edit_from_a_replaced_instruments_editor_does_not_reach_the_new_one() {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    for queued_first in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let keys = app.engine.session().track_by_name("Keys").unwrap().id;
        let swap = json!({"track": keys.0, "plugin": "subtractive_synth", "params": {"cutoff": 1000}});
        app.engine.execute("mix.instrument", &swap).unwrap();
        app.live_generation_fixture = Some(app.engine.state_generation(keys, slot));
        let report = vec![(keys, slot, "cutoff".to_string(), 440.0)];
        if queued_first {
            app.store_editor_changes(report.clone(), Vec::new());
            assert_eq!(app.editor_instrument_params.len(), 1, "an edit of the live instrument waits for its state");
        }
        app.engine.execute("mix.instrument", &swap).unwrap();
        if !queued_first {
            app.store_editor_changes(report.clone(), Vec::new());
        }
        app.capture_plugin_states();
        assert_eq!(instrument_param(&app, keys, "cutoff"), Some(1000.0), "queued first: {queued_first}");
        assert!(app.editor_instrument_params.is_empty(), "nothing keeps the session unsaved");

        // The new instance's own editor is heard.
        app.live_generation_fixture = Some(app.engine.state_generation(keys, slot));
        app.store_editor_changes(report, Vec::new());
        app.capture_plugin_states();
        assert_eq!(instrument_param(&app, keys, "cutoff"), Some(440.0));
    }
}

#[test]
fn queued_instrument_params_are_discarded_when_the_instrument_or_document_is_gone() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    push_queued_param(&mut app, keys, "cutoff", 44.0);
    app.engine.execute("track.delete", &json!({"tracks": [keys.0]})).unwrap();
    app.capture_plugin_states();
    assert!(app.editor_instrument_params.is_empty(), "a missing instrument is not retried");

    let keys = app.engine.session().track_by_name("Lead").unwrap().id;
    push_queued_param(&mut app, keys, "cutoff", 70.0);
    app.document_replaced();
    assert!(app.editor_instrument_params.is_empty(), "a new document does not keep the old queue");
}

#[test]
fn failed_store_drops_queued_instrument_params_the_session_no_longer_holds() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    app.engine.execute("mix.instrument_param", &json!({"track": lead.0, "param": "cutoff", "value": 800})).unwrap();

    push_queued_param(&mut app, keys, "cutoff", 44.0);
    app.engine.execute("track.delete", &json!({"tracks": [keys.0]})).unwrap();
    app.store_plugin_states(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, vec![9, 1])]);
    assert!(app.editor_instrument_params.iter().all(|e| e.track != keys), "an empty slot is not retried");

    push_queued_param(&mut app, lead, "cutoff", 70.0);
    app.engine.execute("mix.instrument", &json!({"track": lead.0, "plugin": "drum_synth"})).unwrap();
    app.capture_plugin_states();
    assert!(app.editor_instrument_params.is_empty(), "a parameter the new instrument does not hold is not retried");
}

#[test]
fn a_failed_store_requeues_a_parameter_the_session_has_not_stored_yet() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    if let Some(ins) = app.engine.session_mut().track_mut(lead).and_then(|t| t.instrument.as_mut()) {
        ins.params.remove("cutoff");
    }
    let generation = app.engine.state_generation(lead, soundcraft_mix::INSTRUMENT_SLOT);
    let entry =
        |param: &str, value: f32| super::QueuedInstrumentParam { track: lead, param: param.to_string(), value, session_at_queue: None, generation };
    app.requeue_held_instrument_params(vec![entry("cutoff", 70.0), entry("no_such_param", 1.0)]);
    let kept: Vec<_> = app.editor_instrument_params.iter().map(|e| (e.track, e.param.as_str(), e.value)).collect();
    assert_eq!(kept, vec![(lead, "cutoff", 70.0)], "the plugin's own parameter is retried");
}

#[test]
fn a_player_installs_live_plugins_and_reconnect_keeps_them() {
    let engine = soundcraft_engine::Engine::default();
    assert!(!engine.has_live_plugins());
    let bare = SoundApp::new(engine, None, Services::default());
    assert!(!bare.engine.has_live_plugins());

    let engine = soundcraft_engine::Engine::default();
    let player = soundcraft_playback::Player::new(engine.session_arc());
    let mut app = SoundApp::new(engine, Some(player), Services::default());
    assert!(app.engine.has_live_plugins());
    app.reconnect_audio();
    assert!(app.engine.has_live_plugins());
}

#[test]
fn set_player_installs_live_plugins_and_none_clears_them() {
    let engine = soundcraft_engine::Engine::default();
    let mut app = super::SoundApp::new(engine, None, super::Services::default());
    assert!(app.player().is_none());
    assert!(!app.engine.has_live_plugins());

    let player = soundcraft_playback::Player::new(app.engine.session_arc());
    app.set_player(Some(player));
    assert!(app.player().is_some());
    assert!(app.engine.has_live_plugins(), "a player stored through set_player installs the live source");

    app.set_player(None);
    assert!(app.player().is_none());
    assert!(!app.engine.has_live_plugins(), "clearing the player clears the live source");
}

#[test]
fn playback_is_told_which_plugin_windows_opened_and_closed() {
    let (a, b) = (TrackId(1), TrackId(2));
    let changes = super::app::watch_changes;
    assert_eq!(changes(&[], &[(a, 0), (b, 3), (a, 2)]), [(a, 0b101), (b, 0b1000)]);
    assert_eq!(changes(&[(a, 0), (b, 3), (a, 2)], &[(b, 3), (a, 2)]), [(a, 0b100)], "one of two on a track closed");
    assert_eq!(changes(&[(a, 2), (b, 3)], &[(b, 3)]), [(a, 0)], "the track's last one closed");
    assert_eq!(changes(&[(b, 0)], &[(a, 0)]), [(b, 0), (a, 1)], "a closed one makes room first");
}

/// A device change retires the old player before it opens the new device: on ASIO the old player is
/// dropped there, too early for `set_player` to close its editors.
#[test]
fn a_retired_player_is_let_go_of_but_kept_until_it_is_replaced() {
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    app.set_player(Some(soundcraft_playback::Player::new(app.engine.session_arc())));
    app.retire_player();
    assert!(!app.engine.has_live_plugins(), "nothing asks the old player's plugins while a device opens");
    assert!(app.player().is_some(), "a device that opens beside the old one keeps it until then");

    let asio = soundcraft_playback::AudioConfig { system: Some("ASIO".into()), ..Default::default() };
    app.apply_audio_config(asio).unwrap();
    assert!(app.player().is_some() && app.engine.has_live_plugins(), "the new player is in place, with its live plugins");
}

#[test]
fn two_instrument_editor_drags_store_its_state_twice() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let mut reads = Vec::new();
    for now in 0..10 {
        reads.extend(editor_frame(&mut app, &[keys], &[], &[], now));
    }
    reads.extend(editor_frame(&mut app, &[], &[], &[], 9));
    assert_eq!(instrument_state(&app, keys), Some(vec![9, 1]));
    for now in 20..30 {
        reads.extend(editor_frame(&mut app, &[keys], &[], &[], now));
    }
    reads.extend(editor_frame(&mut app, &[], &[], &[], 29));
    assert_eq!(reads.len(), 2);
    assert_eq!(instrument_state(&app, keys), Some(vec![29, 1]));
}

#[test]
fn closing_an_instrument_editor_mid_gesture_still_stores_its_state() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let lead_before = instrument_state(&app, lead);
    for now in 0..10 {
        editor_frame(&mut app, &[keys, lead], &[], &[], now);
    }
    // Keys' editor closes on a frame it still reports a change in.
    let reads = editor_frame(&mut app, &[keys, lead], &[], &[keys], 10);
    assert_eq!(reads, [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    assert_eq!(instrument_state(&app, keys), Some(vec![10, 1]));
    assert_eq!(instrument_state(&app, lead), lead_before);
}

#[test]
fn a_plugin_that_keeps_changing_does_not_hold_back_another_ones_state() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "plugin": "gain", "slot": 0})).unwrap();
    // A plugin on Kick marks its state changed on every frame while Keys is dragged, then
    // keeps doing it after the drag.
    for now in 0..10 {
        editor_frame(&mut app, &[keys], &[(kick, 0)], &[], now);
    }
    let reads = editor_frame(&mut app, &[], &[(kick, 0)], &[], 10);
    assert_eq!(reads, [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    assert_eq!(instrument_state(&app, keys), Some(vec![10, 1]));
    assert_eq!(app.editor_states, [(kick, 0)]);
}

#[test]
fn a_preset_changed_in_an_effect_editor_is_stored_once() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "plugin": "gain", "slot": 0})).unwrap();
    // No parameter edits: the plugin only says its state changed, frame after frame.
    let mut reads = Vec::new();
    for now in 0..5 {
        reads.extend(editor_frame(&mut app, &[], &[(kick, 0)], &[], now));
    }
    reads.extend(editor_frame(&mut app, &[], &[], &[], 4));
    assert_eq!(reads, [(kick, 0)]);
    let state = app.engine.session().track(kick).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
    assert_eq!(state, Some(vec![4, 1]));
}

#[test]
fn preferences_saved_before_the_window_was_remembered_keep_full_scale() {
    let ui: super::UiState = serde_json::from_value(json!({"show_transport": true})).unwrap();
    assert_eq!((ui.window_size, ui.window_maximized, ui.ui_scale), ([1600.0, 1000.0], false, 1.0));
    assert_eq!(ui.reduce_visual_effects, crate::preferences::ReduceVisualEffects::Never);
    assert_eq!(ui.undo_levels, 64);
    assert_eq!(ui.sends_default, crate::preferences::SendsDefault::NegativeInfinity);
}

#[test]
fn a_window_bigger_than_its_screen_opens_maximized() {
    let maximizes = |w: f32, frames: usize| {
        let ctx = egui::Context::default();
        let info = egui::ViewportInfo {
            inner_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, 1000.0))),
            monitor_size: Some(egui::vec2(1728.0, 1117.0)),
            ..Default::default()
        };
        let mut maximized = false;
        for _ in 0..frames {
            let raw = egui::RawInput { viewports: [(egui::ViewportId::ROOT, info.clone())].into_iter().collect(), ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| super::fit_window_to_screen(ui.ctx()));
            out.textures_delta.clear();
            maximized = out.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Maximized(true));
        }
        maximized
    };
    assert!(maximizes(2400.0, 1));
    assert!(!maximizes(1600.0, 1));
    assert!(!maximizes(2400.0, 2));
}

#[test]
fn ordinary_play_after_stop_is_full_speed() {
    use serde_json::json;
    let engine = soundcraft_engine::Engine::default();
    let player = soundcraft_playback::Player::new(engine.session_arc());
    let mut app = super::SoundApp::new(engine, Some(player), super::Services::default());
    app.engine.execute("edit.select", &json!({"start": 0, "end": 48000})).unwrap();
    app.engine.execute("options.loop_playback", &json!({"value": true})).unwrap();
    app.engine.execute("options.pre_post_roll", &json!({"value": false})).unwrap();
    let speed = |app: &super::SoundApp| app.player().map(|p| p.speed()).unwrap_or(0.0);
    assert!((speed(&app) - 1.0).abs() < 1e-3);

    app.engine.execute("transport.half_speed", &json!({})).unwrap();
    app.handle_transport(1.0 / 60.0);
    assert!(app.is_playing());
    assert!((speed(&app) - 0.5).abs() < 1e-3, "half-speed playback");

    app.engine.execute("transport.stop", &json!({})).unwrap();
    app.handle_transport(1.0 / 60.0);
    assert!(!app.is_playing());
    assert!((speed(&app) - 1.0).abs() < 1e-3, "stop restores full speed");

    app.engine.execute("transport.play", &json!({})).unwrap();
    app.handle_transport(1.0 / 60.0);
    assert!(app.is_playing());
    assert!((speed(&app) - 1.0).abs() < 1e-3, "ordinary play stays at full speed");

    app.engine.execute("transport.stop", &json!({})).unwrap();
    app.handle_transport(1.0 / 60.0);
    app.engine.execute("options.loop_playback", &json!({"value": false})).unwrap();
    app.engine.execute("transport.half_speed", &json!({})).unwrap();
    app.handle_transport(1.0 / 60.0);
    assert!((speed(&app) - 0.5).abs() < 1e-3);
    app.player().unwrap().stop();
    app.handle_transport(1.0 / 60.0);
    assert!(!app.is_playing());
    assert!((speed(&app) - 1.0).abs() < 1e-3, "a half-speed pass that ends on its own restores full speed");
}
/// A synthetic batch survives hidden logic-only ticks and is applied exactly once by a real
/// UI pass; hidden ticks never re-inject or discard it.
#[test]
fn one_synthetic_batch_survives_hidden_ticks_and_applies_once() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let raw = |w: f32| {
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, 900.0));
        egui::RawInput { screen_rect: Some(rect), ..Default::default() }
    };
    for _ in 0..4 {
        let mut r = raw(1400.0);
        app.raw_input_hook(&ctx, &mut r);
        let mut out = ctx.run_ui(r, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    // Synthetic pointer input is delivered one event per host frame, like a real drag.
    let pos = egui::pos2(40.0, 40.0);
    app.synthetic.push(egui::Event::PointerMoved(pos));
    for _ in 0..3 {
        let mut r = raw(1400.0);
        app.raw_input_hook(&ctx, &mut r);
        let _ = ctx.run_logic(&r, |ctx| app.logic(ctx));
        assert_eq!(app.synthetic.len(), 0, "the batch was taken from the queue once");
        assert_eq!(app.synthetic_batch.as_ref().map(Vec::len), Some(1), "the batch stays pending across hidden ticks");
        assert_eq!(app.synthetic_applied_batches, 0, "hidden ticks do not acknowledge the batch");
    }
    let mut r = raw(1400.0);
    app.raw_input_hook(&ctx, &mut r);
    let mut out = ctx.run_ui(r, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.synthetic_applied_batches, 1);
    assert!(app.synthetic_batch.is_none());
}

#[derive(Debug)]
struct TestDrop(std::path::PathBuf);

impl egui::DroppedFile for TestDrop {
    /// The test drop's file path; its bytes are empty because these tests only need a name.
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    /// Test drops carry no bytes; native imports only need the path in these tests.
    #[cfg(not(target_arch = "wasm32"))]
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }
    /// Test drops carry no bytes; the browser path only needs a name in these tests.
    #[cfg(target_arch = "wasm32")]
    fn bytes_async(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + '_>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// A drop captured on the font-gated first frame survives to the first laid-out pass and is
/// handed to the shell exactly once.
#[test]
fn a_drop_before_fonts_are_ready_is_imported_once_after_layout() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    let mut first =
        egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
    first.dropped_files.push(std::sync::Arc::new(TestDrop(std::path::PathBuf::from("/tmp/soundcraft-drop.scraft"))));
    let mut out = ctx.run_ui(first, |ui| app.ui(ui));
    out.textures_delta.clear();
    assert!(app.take_dropped_files().is_empty(), "the drop is queued, not dropped on the font gate");
    for _ in 0..3 {
        let mut r =
            egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
        app.raw_input_hook(&ctx, &mut r);
        let mut out = ctx.run_ui(r, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    let dropped = app.take_dropped_files();
    assert_eq!(dropped.len(), 1, "the session file reached the shell once");
    assert!(dropped.first().is_some_and(|f| f.path().ends_with("soundcraft-drop.scraft")));
    assert!(app.take_dropped_files().is_empty(), "later ticks do not replay the drop");
}

/// eframe keeps the hook-mutated `RawInput` for the next hidden tick and appends new host
/// events to it. Re-injecting the batch must replace that copy, not add another: a restored
/// click or key must run once, not once per hidden tick.
#[test]
fn a_retained_host_input_holds_one_copy_of_a_pending_batch() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let host_input = || egui::RawInput {
        screen_rect: Some(rect),
        viewports: [(egui::ViewportId::ROOT, hidden.clone())].into_iter().collect(),
        ..Default::default()
    };
    // Let fonts install and the palette settle first: the first pass draws nothing.
    for _ in 0..3 {
        let mut r = host_input();
        app.raw_input_hook(&ctx, &mut r);
        let mut out = ctx.run_ui(r, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    // A click is three queued pointer events; each becomes one batch on its own host frame.
    let pos = egui::pos2(40.0, 40.0);
    app.synthetic.push(egui::Event::PointerMoved(pos));
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    }
    let mut retained = host_input();
    for tick in 0..5 {
        // `prepare_raw_input`: newer host input appended to the retained, hook-mutated input.
        let mut newer = host_input();
        newer.events.push(egui::Event::PointerMoved(egui::pos2(tick as f32, 0.0)));
        retained.append(newer);
        app.raw_input_hook(&ctx, &mut retained);
        let batch = app.synthetic_batch.clone().expect("the first pointer event is pending");
        assert_eq!(batch.len(), 1, "one pointer event per host frame");
        let copies = retained.events.iter().filter(|e| batch.contains(*e)).count();
        assert_eq!(copies, 2, "the pending event and its hover copy appear exactly once, not once per tick");
        let _ = ctx.run_logic(&retained, |ctx| app.logic(ctx));
        assert!(app.synthetic_batch.is_some(), "hidden ticks never apply the batch");
        assert_eq!(app.synthetic_applied_batches, 0);
    }
    // A settled UI pass applies each queued pointer event exactly once.
    for applied in 1..=3 {
        let mut raw = host_input();
        app.raw_input_hook(&ctx, &mut raw);
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        assert_eq!(app.synthetic_applied_batches, applied);
    }
    assert!(app.synthetic_batch.is_none(), "every queued event was delivered once");
    assert!(app.synthetic.is_empty());
}

/// A batch waiting for a UI pass under a hidden window asks the host for a real paint, so it is
/// delivered instead of spinning forever on logic ticks.
#[test]
fn a_pending_synthetic_batch_asks_a_hidden_window_for_a_paint() {
    let ctx = egui::Context::default();
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    app.synthetic.push(egui::Event::Text("x".into()));
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let mut raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
        viewports: [(egui::ViewportId::ROOT, hidden)].into_iter().collect(),
        ..Default::default()
    };
    app.raw_input_hook(&ctx, &mut raw);
    assert!(app.synthetic_batch.is_some());
    let out = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    let commands = out.viewport_commands.get(&egui::ViewportId::ROOT).cloned().unwrap_or_default();
    assert!(commands.contains(&egui::ViewportCommand::RequestPaintWhileHidden), "{commands:?}");
    assert_eq!(app.synthetic_applied_batches, 0, "logic alone does not apply the gesture");
}

/// A frame that discards and lays out a second pass is still one rendered frame: frame
/// statistics must not sample the extra pass's near-zero delta.
#[test]
fn frame_time_counts_a_multi_pass_frame_once() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    for _ in 0..90 {
        app.advance_test_clock(std::time::Duration::from_secs_f64(1.0 / 60.0));
        let mut discard = true;
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            if discard {
                // A widget that needs another layout pass (Grid, a timeline measurement) asks
                // for the discard during this pass, before `ui` settles.
                discard = false;
                ui.ctx().request_discard("two-pass frame test");
            }
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    let ms = app.frame_ms;
    assert!((ms - 1000.0 / 60.0).abs() < 0.5, "{ms} ms/frame across two-pass frames");
}

/// Scripted input is automation, not a user clipboard action: a synthetic copy/selection in a
/// text widget must not reach the OS clipboard or PRIMARY selection through platform output.
#[test]
fn a_synthetic_pass_does_not_publish_os_clipboard_commands() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    // Control: the same command from a pass without synthetic input still reaches the host.
    let mut out = ctx.run_ui(raw(), |ui| {
        app.logic(ui.ctx());
        ui.ctx().copy_text("real user copy".into());
        app.ui(ui);
    });
    assert!(
        out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(text) if text.as_str() == "real user copy")),
        "the host still receives real copy commands"
    );
    out.textures_delta.clear();

    app.synthetic.push(egui::Event::Text("x".into()));
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        // Stand in for a TextEdit/widget that emits clipboard commands during the pass.
        ui.ctx().copy_text("scripted copy".into());
        ui.ctx().output_mut(|o| o.commands.push(egui::OutputCommand::TextSelectionSettled("scripted selection".into())));
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.synthetic_applied_batches, 1, "the pass delivered the synthetic event");
    assert!(
        !out.platform_output.commands.iter().any(|c| matches!(
            c,
            egui::OutputCommand::CopyText(_) | egui::OutputCommand::CopyImage(_) | egui::OutputCommand::TextSelectionSettled(_)
        )),
        "scripted input must not publish clipboard or PRIMARY commands: {:?}",
        out.platform_output.commands
    );
}

/// egui rewrites a key press's `repeat` flag from the keys held in the previous pass. A scripted
/// press must still run its shortcut even while the same physical key is held, a same-frame host
/// auto-repeat with the same chord must not make it run twice, and the host's held state must
/// survive the scripted press and release.
#[test]
fn a_held_key_does_not_turn_a_scripted_press_into_a_repeat() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    for _ in 0..2 {
        app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    }
    let depth = app.engine.undo_history().len();
    assert!(depth >= 2, "the test needs two undoable edits");
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    // The user presses and holds Cmd+Z. That real press is one undo and leaves Z physically
    // down; a later same-chord press is rewritten to a repeat.
    let mut held = raw();
    held.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: false, modifiers });
    let mut out = ctx.run_ui(held, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(ctx.input(|i| i.keys_down.contains(&egui::Key::Z)), "the host is still holding Z");
    assert_eq!(app.engine.undo_history().len(), depth - 1, "the real host press ran one undo");
    let held_depth = app.engine.undo_history().len();
    // Cmd+Z from the control channel while that chord is held, with the host's same-frame
    // auto-repeat already in the raw input ahead of the appended synthetic batch. Both events
    // have the same key, physical key and modifiers; only the host one is a repeat.
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers });
    }
    let mut input = raw();
    input.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: true, modifiers });
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none(), "the pass that received the rewritten press acknowledged it");
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "the scripted release did not report the physically held key as up");
    assert_eq!(app.engine.undo_history().len(), held_depth - 1, "the scripted Cmd+Z ran exactly once despite the identical host repeat");
    // The following host frame must not replay the same key.
    let mut input = raw();
    input.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: true, modifiers });
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.engine.undo_history().len(), held_depth - 1, "a later host auto-repeat must not undo a second time");
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "the host still holds Z after the repeat");
}

/// Runs one input pass of `app` carrying host key `events` (no scripted input).
fn key_pass(ctx: &egui::Context, app: &mut SoundApp, events: Vec<egui::Event>) {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let mut input = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
    app.raw_input_hook(ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
}

/// The demo app after a few idle passes, ready for keyboard input.
fn app_for_keys() -> (egui::Context, SoundApp) {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    for _ in 0..4 {
        key_pass(&ctx, &mut app, Vec::new());
    }
    (ctx, app)
}

/// A host press of `key` and then two host auto-repeats of it, each in its own pass, as holding the key gives.
fn hold_key(ctx: &egui::Context, app: &mut SoundApp, key: egui::Key, modifiers: egui::Modifiers) {
    hold_layout_key(ctx, app, key, key, modifiers);
}

/// [`hold_key`] for the key in US `physical`'s place that types `key` on this layout.
fn hold_layout_key(ctx: &egui::Context, app: &mut SoundApp, key: egui::Key, physical: egui::Key, modifiers: egui::Modifiers) {
    for repeat in [false, true, true] {
        key_pass(ctx, app, vec![egui::Event::Key { key, physical_key: Some(physical), pressed: true, repeat, modifiers }]);
    }
    key_pass(ctx, app, vec![egui::Event::Key { key, physical_key: Some(physical), pressed: false, repeat: false, modifiers }]);
}

/// #1377: holding a zoom key keeps zooming, one step per auto-repeat.
#[test]
fn holding_t_or_r_keeps_zooming_the_timeline() {
    let (ctx, mut app) = app_for_keys();
    let start = app.engine.session().edit.zoom.samples_per_px;
    hold_key(&ctx, &mut app, egui::Key::T, egui::Modifiers::NONE);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start / 8.0, "T and two repeats zoom in three steps");
    hold_key(&ctx, &mut app, egui::Key::R, egui::Modifiers::NONE);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start, "R and two repeats zoom back out three steps");
}

/// #1377: the registry's Cmd+[ / Cmd+] and the Cmd+Alt+[ / ] waveform zoom repeat too.
#[test]
fn holding_a_zoom_chord_keeps_zooming() {
    let (ctx, mut app) = app_for_keys();
    let cmd = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    let start = app.engine.session().edit.zoom.samples_per_px;
    hold_key(&ctx, &mut app, egui::Key::OpenBracket, cmd);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start * 8.0, "Cmd+[ and two repeats zoom out three steps");
    hold_key(&ctx, &mut app, egui::Key::CloseBracket, cmd);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start, "Cmd+] and two repeats zoom in three steps");
    let waveform = app.engine.session().edit.zoom.waveform_zoom;
    hold_key(&ctx, &mut app, egui::Key::CloseBracket, egui::Modifiers { alt: true, ..cmd });
    assert_eq!(app.engine.session().edit.zoom.waveform_zoom, waveform * 8.0, "Cmd+Alt+] and two repeats raise the waveform three steps");
}

/// #1441: on German, Spanish and Italian keyboards the key in US ]'s place types +, so egui reports
/// Cmd/Ctrl++ there. It zooms in like Cmd+], one step per press or repeat, and Cmd+Alt on it steps
/// the waveform zoom. A + from elsewhere (the numeric keypad) doesn't.
#[test]
fn the_zoom_keys_work_where_the_bracket_key_types_plus() {
    let (ctx, mut app) = app_for_keys();
    let cmd = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    let start = app.engine.session().edit.zoom.samples_per_px;
    hold_layout_key(&ctx, &mut app, egui::Key::Plus, egui::Key::CloseBracket, cmd);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start / 8.0, "Cmd++ and two repeats zoom in three steps");
    let waveform = app.engine.session().edit.zoom.waveform_zoom;
    hold_layout_key(&ctx, &mut app, egui::Key::Plus, egui::Key::CloseBracket, egui::Modifiers { alt: true, ..cmd });
    assert_eq!(app.engine.session().edit.zoom.waveform_zoom, waveform * 8.0, "Cmd+Alt++ and two repeats raise the waveform three steps");
    hold_layout_key(&ctx, &mut app, egui::Key::Plus, egui::Key::Plus, cmd);
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, start / 8.0);
}

/// Only the zoom commands repeat: a held registry chord (Cmd+Z) still undoes once, and a held
/// `fixed` key (Enter) opens the new-marker dialog once without its repeats pressing OK.
#[test]
fn holding_cmd_z_or_enter_still_runs_once() {
    let (ctx, mut app) = app_for_keys();
    for _ in 0..3 {
        app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    }
    let depth = app.engine.undo_history().len();
    hold_key(&ctx, &mut app, egui::Key::Z, egui::Modifiers { command: true, ..egui::Modifiers::NONE });
    assert_eq!(app.engine.undo_history().len(), depth - 1, "auto-repeats of Cmd+Z are ignored");
    let markers = app.engine.session().markers.len();
    hold_key(&ctx, &mut app, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(app.dialogs.open_name(), Some("new_memory_location"), "Enter opens the new-marker dialog");
    assert_eq!(app.engine.session().markers.len(), markers, "auto-repeats of Enter do not press its OK");
    key_pass(
        &ctx,
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    key_pass(&ctx, &mut app, Vec::new());
    assert_eq!(app.engine.session().markers.len(), markers + 1, "a fresh Enter presses OK once");
}

/// A fresh physical Cmd+Z and an identical scripted Cmd+Z in one frame are distinct actions.
/// Matching them by value would swallow the scripted press; provenance keeps both.
#[test]
fn a_fresh_host_press_and_a_scripted_press_both_run() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    for _ in 0..2 {
        app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    }
    let depth = app.engine.undo_history().len();
    assert!(depth >= 2, "the test needs two undoable edits");
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers });
    }
    let mut input = raw();
    input.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: false, modifiers });
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none(), "the pass acknowledged the injected batch");
    assert_eq!(app.engine.undo_history().len(), depth - 2, "the physical press and the injected press are separate actions");
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "the physical press still holds Z after the injected release");
}

/// A hidden logic-only tick after the hook runs no egui input pass. Repeated hidden ticks that
/// re-hook the retained host input must leave the physical key state and one pending batch
/// untouched.
#[test]
fn a_hidden_logic_tick_after_the_hook_keeps_the_held_key_and_pending_batch() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let visible = egui::ViewportInfo { inner_rect: Some(rect), ..Default::default() };
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let raw = |viewport: egui::ViewportInfo| egui::RawInput {
        screen_rect: Some(rect),
        viewports: [(egui::ViewportId::ROOT, viewport)].into_iter().collect(),
        ..Default::default()
    };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(visible.clone()), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    let depth = app.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    // Alt+Shift+Z keeps Z physically down without firing the plain-Z Commands Focus undo. (Alt+Z alone is the menu
    // bar's access key on Windows and Linux.)
    let mut held = raw(visible.clone());
    held.events.push(egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { alt: true, shift: true, ..egui::Modifiers::NONE },
    });
    let mut out = ctx.run_ui(held, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)));
    assert_eq!(app.engine.undo_history().len(), depth, "holding Alt+Shift+Z is not a command");
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers });
    }
    // eframe retains a hook-mutated input across hidden ticks and hands it back to the hook.
    let mut retained = raw(hidden);
    for tick in 0..3 {
        app.raw_input_hook(&ctx, &mut retained);
        assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "hook tick {tick} mutated the held state");
        assert!(app.synthetic_batch.is_some(), "hook tick {tick} dropped the batch");
        assert_eq!(app.engine.undo_history().len(), depth, "hook tick {tick} ran a shortcut");
        let _ = ctx.run_logic(&retained, |ctx| app.logic(ctx));
        assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "hidden tick {tick} erased the physically held key");
        assert!(app.synthetic_batch.is_some(), "hidden tick {tick} applied or dropped the batch");
        assert_eq!(app.engine.undo_history().len(), depth, "hidden tick {tick} ran a shortcut");
    }
    // The deferred batch still reaches the next UI pass exactly once.
    let mut out = ctx.run_ui(retained, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none());
    assert_eq!(app.engine.undo_history().len(), depth - 1, "the deferred scripted Cmd+Z ran exactly once");
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "the held key survives the deferred pass too");
}

/// A frame that asks for a second layout pass receives the injected key and dispatches it in
/// the first pass. The batch must be acknowledged once, and the physically held key must still
/// be down in the settled pass rather than being cleared by the scripted release.
#[test]
fn a_multi_pass_frame_keeps_the_held_key_and_applies_the_scripted_press_once() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    let depth = app.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    let mut held = raw();
    held.events.push(egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { alt: true, shift: true, ..egui::Modifiers::NONE },
    });
    let mut out = ctx.run_ui(held, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)));
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers });
    }
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut first_pass = true;
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        if first_pass {
            first_pass = false;
            // A measurement or grid asks for another layout pass after the widgets ran.
            ui.ctx().request_discard("discard the pass that received the synthetic key");
        }
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(out.platform_output.num_completed_passes >= 2, "the frame really ran more than one pass");
    assert!(app.synthetic_batch.is_none(), "the pass that received the batch consumed it");
    assert_eq!(app.engine.undo_history().len(), depth - 1, "one scripted Cmd+Z undid exactly one edit");
    assert_eq!(app.synthetic_applied_batches, 1);
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)), "the held key survives the settled multi-pass frame");
}

/// Losing focus clears the physical key state even when a scripted key batch is in flight. The
/// injected press still runs once, and restoring the host-only state must not bring the stale
/// held key back.
#[test]
fn a_focus_loss_clears_a_held_key_with_a_pending_scripted_press() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    let depth = app.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    let mut held = raw();
    held.events.push(egui::Event::Key {
        key: egui::Key::Z,
        physical_key: Some(egui::Key::Z),
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers { alt: true, shift: true, ..egui::Modifiers::NONE },
    });
    let mut out = ctx.run_ui(held, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(ctx.input(|i| i.key_down(egui::Key::Z)));
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed, repeat: false, modifiers });
    }
    let mut input = raw();
    input.events.push(egui::Event::WindowFocused(false));
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none(), "the injected batch still ran once after focus loss");
    assert_eq!(app.engine.undo_history().len(), depth - 1);
    assert!(!ctx.input(|i| i.key_down(egui::Key::Z)), "focus loss cleared the held key and the injected release did not resurrect it");
    // The next host frame must not bring the stale key back either.
    let mut out = ctx.run_ui(raw(), |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(!ctx.input(|i| i.key_down(egui::Key::Z)));
    assert_eq!(app.engine.undo_history().len(), depth - 1);
}

/// A host key with the same signature as the pending injection does not acknowledge a batch
/// that was never actually appended. Otherwise a lookalike event could hide a lost scripted
/// action.
#[test]
fn a_host_key_with_the_same_signature_does_not_acknowledge_the_batch() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    for _ in 0..2 {
        app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    }
    let depth = app.engine.undo_history().len();
    assert!(depth >= 2, "the test needs two undoable edits");
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    // The batch is pending but this pass was not prepared by the hook, so it carries no injected
    // copy. The identical host press is a real action, not the injected one.
    app.synthetic_batch =
        Some(vec![egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: false, modifiers }]);
    let mut input = raw();
    input.events.push(egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: false, modifiers });
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_some(), "a lookalike host event must not acknowledge the batch");
    assert_eq!(app.synthetic_applied_batches, 0);
    assert_eq!(app.engine.undo_history().len(), depth - 1, "only the real host press ran");
    // The hook then appends the actual injection; that pass acknowledges and runs it once.
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none());
    assert_eq!(app.synthetic_applied_batches, 1);
    assert_eq!(app.engine.undo_history().len(), depth - 2, "the actual injected press ran in addition to the host press");
}

/// The acknowledgement compares key events without egui's rewritten `repeat` flag. Every other
/// identifying field — the logical key, physical key, press/release state and modifiers — still
/// has to match.
#[test]
fn synthetic_key_acknowledgement_ignores_only_the_rewritten_repeat_flag() {
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    let sent = egui::Event::Key { key: egui::Key::Z, physical_key: Some(egui::Key::Z), pressed: true, repeat: false, modifiers };
    let mut received = sent.clone();
    if let egui::Event::Key { repeat, .. } = &mut received {
        *repeat = true;
    }
    assert!(super::SoundApp::synthetic_event_received(&sent, &received), "egui's repeat rewrite does not hide the press");
    let mut wrong = received.clone();
    if let egui::Event::Key { key, .. } = &mut wrong {
        *key = egui::Key::X;
    }
    assert!(!super::SoundApp::synthetic_event_received(&sent, &wrong), "a different logical key is not the scripted press");
    let mut wrong = received.clone();
    if let egui::Event::Key { physical_key, .. } = &mut wrong {
        *physical_key = None;
    }
    assert!(!super::SoundApp::synthetic_event_received(&sent, &wrong), "a different physical key is not the scripted press");
    let mut wrong = received.clone();
    if let egui::Event::Key { pressed, .. } = &mut wrong {
        *pressed = false;
    }
    assert!(!super::SoundApp::synthetic_event_received(&sent, &wrong), "a release is not the scripted press");
    let mut wrong = received;
    if let egui::Event::Key { modifiers: got, .. } = &mut wrong {
        *got = egui::Modifiers::NONE;
    }
    assert!(!super::SoundApp::synthetic_event_received(&sent, &wrong), "different modifiers are not the scripted press");
    assert!(!super::SoundApp::synthetic_event_received(&sent, &egui::Event::Text("z".into())), "other variants match exactly");
}

/// A pass that receives the synthetic events and then asks for another layout pass has already
/// dispatched their widget side effects. It must acknowledge the batch: leaving it pending
/// makes the next host frame inject the same click/key again (a double undo, a toggled command,
/// a dialog action run twice).
#[test]
fn a_discarded_pass_acknowledges_the_synthetic_batch_it_received() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    app.run("track.new", json!({"count": 1, "format": "stereo"})).unwrap();
    let depth = app.engine.undo_history().len();
    assert!(depth > 0, "the test needs an undoable edit");
    // Cmd+Z, queued as egui delivers a real key: press and release together.
    let modifiers = egui::Modifiers { command: true, ..egui::Modifiers::NONE };
    for pressed in [true, false] {
        app.synthetic.push(egui::Event::Key { key: egui::Key::Z, physical_key: None, pressed, repeat: false, modifiers });
    }
    let mut first_pass = true;
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        if first_pass {
            first_pass = false;
            // A measurement or grid asks for another layout pass after the widgets ran.
            ui.ctx().request_discard("discard the pass that received the synthetic key");
        }
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_none(), "the pass that received the batch consumed it");
    assert_eq!(app.engine.undo_history().len(), depth - 1, "one Cmd+Z undid exactly one edit");
    assert_eq!(app.synthetic_applied_batches, 1);
    // The following host frame must not replay the same key.
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.engine.undo_history().len(), depth - 1, "a later frame must not undo a second time");
    assert_eq!(app.synthetic_applied_batches, 1);
}

/// The real toolbar tempo `DragValue`/`TextEdit` consumes scripted keys from
/// `InputState.events` (arrow navigation), yet each scripted edit, navigation step and cut is
/// dispatched exactly once. A post-widget acknowledgement would miss the consumed press, keep
/// the batch pending and apply it again on the next frame.
#[test]
fn real_widgets_apply_a_scripted_edit_navigation_and_cut_once_despite_consuming_the_events() {
    struct Rig {
        ctx: egui::Context,
        app: SoundApp,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl Rig {
        /// A 1600x1000 rig over a one-track session, warmed for four frames.
        fn new() -> Self {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({})).unwrap();
            let mut rig = Self { ctx: egui::Context::default(), app: SoundApp::new(engine, None, Services::default()), shapes: Vec::new() };
            crate::framework::install_headless(&rig.ctx);
            rig.frames(4);
            rig
        }

        /// A blank 1600x1000 host frame.
        fn raw(&self) -> egui::RawInput {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0));
            egui::RawInput { screen_rect: Some(rect), ..Default::default() }
        }

        /// Run one UI pass with `events`, keeping the emitted shapes for position lookups.
        fn frame(&mut self, events: Vec<egui::Event>) {
            let mut input = self.raw();
            input.events = events;
            self.app.raw_input_hook(&self.ctx, &mut input);
            let mut out = self.ctx.run_ui(input, |ui| {
                self.app.logic(ui.ctx());
                self.app.ui(ui);
            });
            out.textures_delta.clear();
            self.shapes = out.shapes;
        }

        /// Advance `n` blank frames.
        fn frames(&mut self, n: usize) {
            for _ in 0..n {
                self.frame(Vec::new());
            }
        }

        /// Queue events as scripted input and run one frame.
        fn synthetic(&mut self, events: Vec<egui::Event>) {
            self.app.synthetic.extend(events);
            self.frame(Vec::new());
        }

        /// The session tempo at tick 0.
        fn bpm(&self) -> f64 {
            self.app.engine.session().tempo.tempo_at_tick(0)
        }

        /// Centre of the toolbar tempo, which shows `bpm` with four decimals.
        fn field(&self, bpm: f64) -> egui::Pos2 {
            let text = format!("{bpm:.4}");
            self.shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
                    _ => None,
                })
                .expect("tempo not in the toolbar")
        }

        /// Send a primary press or release at `at` in its own frame.
        fn button(&mut self, at: egui::Pos2, pressed: bool) {
            self.frame(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE },
            ]);
        }

        /// Press and release at `at`, then let the UI settle for two frames.
        fn click(&mut self, at: egui::Pos2) {
            self.button(at, true);
            self.button(at, false);
            self.frames(2);
        }
    }

    let key = |key: egui::Key, modifiers: egui::Modifiers| {
        [
            egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers },
            egui::Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers },
        ]
    };
    let mut rig = Rig::new();
    let mut applied = rig.app.synthetic_applied_batches;

    // Edit: typing replaces the selected tempo, and Enter commits it once.
    let at = rig.field(120.0);
    rig.click(at);
    assert!(rig.ctx.egui_wants_keyboard_input(), "the real tempo TextEdit has focus");
    rig.synthetic(vec![egui::Event::Text("98.5".into())]);
    rig.synthetic(key(egui::Key::Enter, egui::Modifiers::NONE).to_vec());
    rig.frames(2);
    assert!((rig.bpm() - 98.5).abs() < 1e-9, "the scripted edit applied once: {}", rig.bpm());
    assert!(rig.app.synthetic_batch.is_none());
    assert_eq!(rig.app.synthetic_applied_batches, applied + 2);
    applied = rig.app.synthetic_applied_batches;

    // Navigation: the focused DragValue consumes ArrowUp out of InputState.events.
    rig.frames(6); // The scripted gesture's pointer grace must end before a real click.
    rig.click(rig.field(98.5));
    assert!(rig.ctx.egui_wants_keyboard_input(), "the real tempo DragValue is editing");
    rig.synthetic(key(egui::Key::ArrowUp, egui::Modifiers::NONE).to_vec());
    assert!(
        !rig.ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::ArrowUp, pressed: true, .. }))),
        "the real DragValue consumed the injected ArrowUp press"
    );
    assert!(rig.app.synthetic_batch.is_none(), "the pass that let DragValue consume ArrowUp still acknowledged it");
    let stepped = rig.bpm();
    assert!((stepped - 98.6).abs() < 1e-9, "one scripted navigation step: {stepped}");
    rig.frames(2);
    assert!((rig.bpm() - stepped).abs() < 1e-9, "a later frame must not step again");
    assert_eq!(rig.app.synthetic_applied_batches, applied + 1);
    applied = rig.app.synthetic_applied_batches;

    // Cut: select the tempo text and cut it once. The value only changes on commit, so cancel
    // with Escape and keep the previous tempo.
    rig.frames(6);
    rig.click(rig.field(stepped));
    assert!(rig.ctx.egui_wants_keyboard_input(), "the real tempo TextEdit is editing again");
    rig.synthetic(key(egui::Key::A, egui::Modifiers { command: true, ..egui::Modifiers::NONE }).to_vec());
    rig.synthetic(vec![egui::Event::Cut]);
    assert!(rig.app.synthetic_batch.is_none(), "the scripted cut was acknowledged");
    assert!(
        !rig.shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text() == "98.6000")),
        "the scripted cut removed the selected tempo text"
    );
    assert_eq!(rig.app.synthetic_applied_batches, applied + 2);
    rig.synthetic(key(egui::Key::Escape, egui::Modifiers::NONE).to_vec());
    rig.frames(2);
    assert!((rig.bpm() - stepped).abs() < 1e-9, "cutting the edit text and cancelling leaves the tempo unchanged");
}

/// A hidden logic-only tick has no fresh input: the last pass's pointer must not write Touch
/// automation or leave the fader gesture stuck.
#[test]
fn a_hidden_tick_does_not_write_automation_from_the_last_pass_pointer() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "touch"})).unwrap();
    app.run("transport.locate", json!({"at": 0})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.0);
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let pos = egui::pos2(700.0, 450.0);
    let press = egui::RawInput {
        screen_rect: Some(rect),
        events: vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
        ],
        ..Default::default()
    };
    let mut out = ctx.run_ui(press, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(ctx.input(|i| i.pointer.any_down()), "the visible pass left the pointer down");
    let start_db = app.engine.session().track(kick).unwrap().mixer.volume_db;
    app.gesture = Some(super::Gesture::Fader { track: kick, start_db, record: false });
    app.last_write_at = i64::MIN;
    let points = |app: &super::SoundApp| {
        app.engine.session().track(kick).and_then(|t| t.lane(&soundcraft_model::AutoParam::Volume)).map_or(0, |l| l.points.len())
    };
    let before = points(&app);
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let raw = egui::RawInput { screen_rect: Some(rect), viewports: [(egui::ViewportId::ROOT, hidden)].into_iter().collect(), ..Default::default() };
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    assert!(app.gesture.is_none(), "visibility loss drops the transient fader gesture");
    assert_eq!(points(&app), before, "a hidden tick wrote automation from the stale pointer");
    app.run("transport.stop", json!({})).unwrap();
}

/// The font-gated first pass returns before layout, so it cannot have dispatched the batch
/// and must leave it pending for the first laid-out pass.
#[test]
fn a_font_gated_pass_does_not_ack_the_pending_synthetic_batch() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    app.synthetic.push(egui::Event::Text("x".into()));
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    // The fonts load in the gated first pass, which asks for a discard pass (`craft_ui::fonts::load`); that pass
    // lays out with them but gets no input events, so neither pass acknowledges the batch.
    assert!(app.fonts_installed, "the first pass installs fonts");
    assert!(app.synthetic_batch.is_some(), "the font gate returns before the acknowledgement");
    assert_eq!(app.synthetic_applied_batches, 0);
    // The next hook offers the same batch to the first laid-out pass, which applies it once.
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.fonts_ready);
    assert!(app.synthetic_batch.is_none());
    assert_eq!(app.synthetic_applied_batches, 1);
    // And the following frame must not replay it.
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let mut out = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.synthetic_applied_batches, 1);
}

/// A settled pass that never received the injected events (for example a forced second pass
/// after a font-gated first pass) must not consume the pending batch.
#[test]
fn a_settled_pass_that_did_not_receive_the_batch_does_not_ack_it() {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        let mut out = ctx.run_ui(raw(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
    }
    app.synthetic_batch = Some(vec![egui::Event::Text("x".into())]);
    let mut out = ctx.run_ui(raw(), |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert!(app.synthetic_batch.is_some(), "a pass without the events keeps the batch pending");
    assert_eq!(app.synthetic_applied_batches, 0);
    let mut injected = raw();
    app.raw_input_hook(&ctx, &mut injected);
    let mut out = ctx.run_ui(injected, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
    assert_eq!(app.synthetic_applied_batches, 1);
    assert!(app.synthetic_batch.is_none());
}

/// The transport simulation advances by real elapsed monotonic time, not by a full frame step
/// per call and not by the stale UI input clock.
#[test]
fn transport_simulation_advances_by_monotonic_elapsed_time_only() {
    let ctx = egui::Context::default();
    let mut app = super::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
    // Freeze the app clock so only the time the test asks for passes, not how long a loaded
    // machine spent between the calls.
    app.advance_test_clock(std::time::Duration::ZERO);
    app.sim = Some((0, None, None));
    app.engine.transport.playing = true;
    let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    // Two passes of one host frame must not each advance a full predicted frame.
    let before = app.position();
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    let same_frame = app.position() - before;
    assert_eq!(same_frame, 0, "a repeated pass advanced {same_frame} samples");
    app.advance_test_clock(std::time::Duration::from_millis(200));
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    let elapsed = app.position() - before;
    let expected = (0.2 * app.engine.session().sample_rate.as_f64()) as i64;
    assert!((elapsed - expected).abs() < expected / 20, "200 ms advanced {elapsed} samples, expected about {expected}");
    app.engine.transport.playing = false;
    app.sim = None;
}
/// One host iteration: the raw-input hook, then logic and UI in a single pass.
fn run_host_frame(app: &mut SoundApp, ctx: &egui::Context, mut input: egui::RawInput) {
    app.raw_input_hook(ctx, &mut input);
    let mut output = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    output.textures_delta.clear();
}

/// Run one frame that discards its first layout pass; returns how many passes ran.
fn run_host_frame_discarding_first_pass(app: &mut SoundApp, ctx: &egui::Context, input: egui::RawInput) -> usize {
    let mut passes = 0;
    let mut output = ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        passes += 1;
        if passes == 1 {
            ui.ctx().request_discard("plugin gesture must survive a second layout pass");
        }
        app.ui(ui);
    });
    output.textures_delta.clear();
    passes
}

/// The editor-poll fixture: each poll counts itself, takes the queued edits and, for the gestures that
/// ended, captures the instrument state `latest` holds.
fn poll_fixture(
    reports: &std::rc::Rc<std::cell::RefCell<Vec<soundcraft_playback::EditorEdit>>>,
    latest: &std::rc::Rc<std::cell::Cell<u8>>,
    polls: &std::rc::Rc<std::cell::Cell<i32>>,
    captures: &std::rc::Rc<std::cell::RefCell<Vec<(soundcraft_model::TrackId, usize)>>>,
) -> super::EditorPollFixture {
    let (poll_reports, poll_latest, poll_count, poll_captures) = (reports.clone(), latest.clone(), polls.clone(), captures.clone());
    Box::new(move |pending| {
        poll_count.set(poll_count.get() + 1);
        let edits = std::mem::take(&mut *poll_reports.borrow_mut());
        super::editor_changes(
            pending,
            edits,
            Vec::new(),
            |_| false,
            |due| {
                poll_captures.borrow_mut().extend_from_slice(due);
                due.iter().map(|&(track, slot)| (track, slot, vec![poll_latest.get(), 1])).collect()
            },
        )
    })
}

/// Plugin queues are drained once per host iteration, rather than once per discarded pass.
/// The fixture replaces only native polling; the real raw hook, logic/UI, scheduler and
/// engine state/undo commands run normally.
#[test]
fn editor_gesture_polling_survives_discarded_and_hidden_host_iterations() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let raw = || egui::RawInput { screen_rect: Some(rect), ..Default::default() };
    for _ in 0..4 {
        run_host_frame(&mut app, &ctx, raw());
    }
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let original = instrument_state(&app, keys);
    let revision = app.engine.revision;
    let undo = app.engine.undo_history().len();
    let history = app.engine.undo_history();
    let journal = app.engine.journal.clone();
    let state_command = soundcraft_engine::find_command("mix.insert_state").unwrap();
    assert!(!state_command.undoable && !state_command.journal, "this fixture exercises state-only instrument persistence");
    assert!(!app.engine.is_dirty());
    let reports = Rc::new(RefCell::new(Vec::<soundcraft_playback::EditorEdit>::new()));
    let latest = Rc::new(Cell::new(1u8));
    let polls = Rc::new(Cell::new(0));
    let captures = Rc::new(RefCell::new(Vec::new()));
    app.editor_poll_fixture = Some(poll_fixture(&reports, &latest, &polls, &captures));
    reports.borrow_mut().push((keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".into(), 1.0));
    let mut input = raw();
    app.raw_input_hook(&ctx, &mut input);
    let passes = run_host_frame_discarding_first_pass(&mut app, &ctx, input);
    assert!(passes >= 2, "the regression must actually force a discarded pass");
    assert_eq!(polls.get(), 1, "the rerun cannot drain an empty editor queue");
    assert!(captures.borrow().is_empty(), "the ongoing gesture has not ended");
    assert_eq!(app.editor_states, [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    assert_eq!(instrument_state(&app, keys), original);
    assert_history_unchanged(&app, revision, undo, &history, &journal);
    assert!(app.has_unsaved_changes(), "pending editor work still needs autosave/recovery");

    // The next host hook is hidden: it still polls the continuing gesture despite a stale
    // discarded-pass index and without drawing any UI.
    latest.set(2);
    reports.borrow_mut().push((keys, soundcraft_mix::INSTRUMENT_SLOT, "cutoff".into(), 2.0));
    let mut hidden = raw();
    hidden.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
    app.raw_input_hook(&ctx, &mut hidden);
    let _ = ctx.run_logic(&hidden, |ctx| app.logic(ctx));
    let _ = ctx.run_logic(&hidden, |ctx| app.logic(ctx));
    assert_eq!(polls.get(), 2, "hidden hook rearms exactly one poll, not one per logic callback");
    assert!(captures.borrow().is_empty());
    assert_eq!(app.editor_states, [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    assert_eq!(instrument_state(&app, keys), original);
    assert_eq!(app.engine.revision, revision);

    // A genuine next-iteration empty poll ends the gesture and persists its latest state.
    app.raw_input_hook(&ctx, &mut hidden);
    let _ = ctx.run_logic(&hidden, |ctx| app.logic(ctx));
    assert_eq!(polls.get(), 3);
    assert_eq!(*captures.borrow(), [(keys, soundcraft_mix::INSTRUMENT_SLOT)]);
    assert!(app.editor_states.is_empty());
    assert_eq!(instrument_state(&app, keys), Some(vec![2, 1]));
    assert_eq!(app.engine.revision, revision.wrapping_add(1), "the completed gesture persists exactly one document revision");
    assert!(app.engine.is_dirty(), "captured instrument state is unsaved document work");
    let held = held_param_history(&history);
    assert_held_parameter_undo(&app, &held, undo + 1, &journal);
    let settled_revision = app.engine.revision;
    app.raw_input_hook(&ctx, &mut hidden);
    let _ = ctx.run_logic(&hidden, |ctx| app.logic(ctx));
    assert_eq!(polls.get(), 4, "a fresh empty host iteration is still live");
    assert_eq!(captures.borrow().len(), 1, "the completed gesture is captured once");
    assert_eq!(app.engine.revision, settled_revision);
    assert_eq!(app.engine.undo_history(), held, "a later empty poll does not store the gesture again");
    assert_eq!(app.engine.journal, journal);
}

/// The engine's revision, undo history and journal are as they were.
fn assert_history_unchanged(
    app: &SoundApp,
    revision: u64,
    undo: usize,
    history: &[String],
    journal: &std::collections::VecDeque<(String, serde_json::Value)>,
) {
    assert_eq!(app.engine.revision, revision);
    assert_eq!(app.engine.undo_history().len(), undo);
    assert_eq!(app.engine.undo_history(), history);
    assert_eq!(&app.engine.journal, journal);
}

/// A key held in the MIDI Keyboard window is let go when the window is hidden: a hidden tick runs
/// no UI pass that would see the button come up.
#[test]
fn a_hidden_tick_lets_go_of_the_midi_keyboard_key() {
    let ctx = egui::Context::default();
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), Vec::new()));
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("midi-keyboard-held"), Some(48u8)));
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0));
    let hidden = egui::ViewportInfo { minimized: Some(true), ..Default::default() };
    let raw = egui::RawInput { screen_rect: Some(rect), viewports: [(egui::ViewportId::ROOT, hidden)].into_iter().collect(), ..Default::default() };
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    let (count, last) = app.midi_inputs.as_ref().unwrap().feed().activity();
    let last = last.expect("a note off arrived");
    assert_eq!((count, last.status & 0xF0, last.data1), (1, 0x80, 48));
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx));
    assert_eq!(app.midi_inputs.as_ref().unwrap().feed().activity().0, 1, "let go once");
}

/// Merge Markers that leaves out a copied track marker says so on the status line.
#[test]
fn merge_markers_status_line_reports_skipped_track_markers() {
    let mut session = soundcraft_model::Session::default();
    let lane = session.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
    let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
    app.run("markers.add", json!({"name": "Lane", "at": 10, "track": lane.0})).unwrap();
    app.run("edit.select", json!({"tracks": [lane.0], "start": 0, "end": 20})).unwrap();
    app.run("edit.copy", json!({})).unwrap();
    app.engine.replace_session(soundcraft_model::Session::default());
    app.ui.status.clear();
    app.run("edit.paste_merge_markers", json!({"at": 100})).unwrap();
    assert!(app.ui.status.contains("skipped"), "status: {}", app.ui.status);
    assert_eq!(app.ui.announcement, app.ui.status, "screen readers hear it");
    assert_eq!(app.ui.announcements, 1);

    let track = app.run("track.new", json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("markers.add", json!({"name": "Ruler", "at": 10})).unwrap();
    app.run("edit.select", json!({"tracks": [track], "start": 0, "end": 20})).unwrap();
    app.run("edit.copy", json!({})).unwrap();
    app.run("edit.paste_merge_markers", json!({"at": 200})).unwrap();
    assert!(app.ui.status.is_empty(), "a paste that skips nothing takes the warning back: {}", app.ui.status);
}

/// The status line keeps its Merge Markers warning across `ui.set` and a recalled configuration, and so does the
/// record of whose warning it is, so a later paste that skips nothing still takes it back.
#[test]
fn merge_markers_warning_is_still_taken_back_after_the_ui_state_is_replaced() {
    let mut session = soundcraft_model::Session::default();
    let lane = session.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
    let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
    app.run("markers.add", json!({"name": "Lane", "at": 10, "track": lane.0})).unwrap();
    app.run("markers.add", json!({"name": "Ruler", "at": 10})).unwrap();
    app.run("edit.select", json!({"tracks": [lane.0], "start": 0, "end": 20})).unwrap();
    app.run("edit.copy", json!({})).unwrap();
    app.engine.replace_session(soundcraft_model::Session::default());
    app.run("edit.paste_merge_markers", json!({"at": 100})).unwrap();
    assert!(app.ui.status.contains("skipped"), "status: {}", app.ui.status);
    app.run("ui.set", json!({"undo_levels": 9})).unwrap();
    assert!(app.ui.status.contains("skipped"), "ui.set keeps the status: {}", app.ui.status);
    let saved = serde_json::to_value(&app.ui).unwrap();
    crate::panels::windows::recall_configuration(&mut app, &saved).unwrap();
    assert!(app.ui.status.contains("skipped"), "a recalled configuration keeps the status: {}", app.ui.status);

    let track = app.run("track.new", json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap();
    app.run("markers.add", json!({"name": "Ruler 2", "at": 10})).unwrap();
    app.run("edit.select", json!({"tracks": [track], "start": 0, "end": 20})).unwrap();
    app.run("edit.copy", json!({})).unwrap();
    app.run("edit.paste_merge_markers", json!({"at": 200})).unwrap();
    assert!(app.ui.status.is_empty(), "the warning is taken back: {}", app.ui.status);
}

/// A command's error leaves the status line when that command next succeeds, also after a settings
/// change. Another command's success, or a message that has replaced the error, leaves the line as
/// it is.
#[test]
fn a_commands_error_leaves_the_status_line_when_that_command_succeeds() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Keys", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 10, "length_ticks": 120})).unwrap();
    let refuse = |app: &mut SoundApp| {
        app.run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
        assert!(app.run("event.quantize", json!({})).is_err());
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
    };
    refuse(&mut app);
    let error = app.ui.status.clone();
    assert!(!error.is_empty(), "the refusal isn't shown");
    app.run("ui.set", json!({"show_automation": true})).unwrap();
    app.run("event.transpose", json!({"semitones": 1})).unwrap();
    assert_eq!(app.ui.status, error, "another command's success took the error away");
    app.run("event.quantize", json!({})).unwrap();
    assert!(app.ui.status.is_empty(), "the error stayed after the command succeeded: {}", app.ui.status);

    refuse(&mut app);
    app.ui.status = "Imported loop.wav".into();
    app.run("event.quantize", json!({})).unwrap();
    assert_eq!(app.ui.status, "Imported loop.wav", "a later message went with the error");
}

/// The whole window in a headless harness. `hold` moves the app's clock and egui's input time on
/// together, so a press can be held as long as a person would.
fn transport_harness(app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.input_mut().time = Some(0.0);
    h.run_steps(4);
    h
}

/// Press the primary button at `at`, keep it down `secs` seconds, then let go there. Returns
/// whether a pass was still recording just before the release.
fn hold(h: &mut egui_kittest::Harness<'static, SoundApp>, at: egui::Pos2, secs: f64) -> bool {
    use egui::{Event, Modifiers, PointerButton};
    let tick = 0.1;
    let step = |h: &mut egui_kittest::Harness<'static, SoundApp>, event: Option<Event>| {
        let t = h.input().time.unwrap_or(0.0) + tick;
        h.input_mut().time = Some(t);
        h.state_mut().advance_test_clock(std::time::Duration::from_secs_f64(tick));
        if let Some(e) = event {
            h.event(e);
        }
        h.step();
    };
    step(h, Some(Event::PointerMoved(at)));
    step(h, Some(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }));
    for _ in 0..(secs / tick).round() as usize {
        step(h, None);
    }
    let recording = h.state().engine.transport.recording;
    step(h, Some(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }));
    for _ in 0..3 {
        step(h, None);
    }
    recording
}

/// The centre of the toolbar key named `label`.
fn toolbar_key(h: &egui_kittest::Harness<'static, SoundApp>, label: &str) -> egui::Pos2 {
    use egui_kittest::kittest::Queryable;
    h.get_by_label(label).rect().center()
}

/// The toolbar's Rewind and Fast Forward held down for two seconds act once when let go: stopped
/// at 4 s, the insertion moves one step, and does not move again.
#[test]
fn holding_rewind_or_fast_forward_steps_once_on_release() {
    for (label, step) in [("Rewind", -48_000), ("Fast Forward", 48_000)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let mut h = transport_harness(app);
        let at = toolbar_key(&h, label);
        hold(&mut h, at, 2.0);
        assert_eq!(h.state().position(), 192_000 + step, "{label}: one step on release");
        h.run_steps(10);
        assert_eq!(h.state().position(), 192_000 + step, "{label}: no repeat");
        assert!(!h.state().is_playing());
    }
}

/// The toolbar's Rewind or Fast Forward held down during a record pass leaves the pass running
/// while held; the release ends the take there and stops a step away.
#[test]
fn holding_rewind_or_fast_forward_during_a_pass_ends_the_take_on_release() {
    use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
    for (label, step) in [("Rewind", -48_000), ("Fast Forward", 48_000)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.midi_take.push(RecordedMidi { at: 196_800, port: 0, status: 0x90, data1: 60, data2: 100, arrived: 0, echo: false });
        app.midi_take.push(RecordedMidi { at: 199_200, port: 0, status: 0x80, data1: 60, data2: 0, arrived: 0, echo: false });
        let mut h = transport_harness(app);
        assert!(h.state().engine.transport.recording);
        let at = toolbar_key(&h, label);
        assert!(hold(&mut h, at, 2.0), "{label}: the pass goes on while the key is held");
        let app = h.state();
        assert!(!app.engine.transport.recording && !app.is_playing(), "{label}: the release ends the pass and stops");
        let clips: Vec<_> = app.engine.session().tracks[0].clips().iter().map(|c| (c.range().start, c.range().end)).collect();
        assert_eq!(clips.len(), 1, "{label}: one take");
        let released = clips[0].1;
        assert!(released >= 192_000 + 96_000, "{label}: the take runs through the hold, to {released}");
        assert_eq!(app.position(), released + step, "{label}: a step from the release");
    }
}

/// #1702: a MIDI import that replaces the session's tempo says so on the status line; one that keeps it doesn't.
#[test]
fn midi_import_that_replaces_the_tempo_says_so_on_the_status_line() {
    let smf = soundcraft_midi::Smf {
        format: 1,
        tracks: vec![soundcraft_midi::SmfTrack {
            name: "Keys".into(),
            sequence: soundcraft_midi::Sequence {
                notes: vec![soundcraft_midi::Note { pitch: 60, velocity: 100, start: 0, length: 960, channel: 0, release_velocity: 64 }],
                ..Default::default()
            },
        }],
        tempos: vec![(0, 100.0)],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-import-midi-tempo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("keys.mid");
    std::fs::write(&path, soundcraft_midi::write_smf(&smf).unwrap()).unwrap();
    let path = path.to_string_lossy().into_owned();
    for (tempo_map, announced) in [(true, true), (false, false)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("event.tempo", json!({"bpm": 60.0})).unwrap();
        app.ui.status.clear();
        let heard = app.ui.announcements;
        app.run("file.import_midi", json!({"path": path, "tempo_map": tempo_map})).unwrap();
        assert_eq!(app.ui.status.contains("tempo"), announced, "tempo_map {tempo_map}: {:?}", app.ui.status);
        // The notice is also heard through the status line's live region, not only seen.
        assert_eq!(app.ui.announcements > heard, announced, "tempo_map {tempo_map}: heard as well as seen");
        if announced {
            assert_eq!(app.ui.announcement, app.ui.status);
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A short stereo tone on disk for the file-drop tests.
fn drop_tone(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-ui-file-drop-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] };
    let path = dir.join(name);
    std::fs::write(&path, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
    path
}

/// One laid-out frame of the Edit window with `events` and the files `hovering` and `dropped`.
fn drop_frame(app: &mut super::SoundApp, ctx: &egui::Context, at: Option<egui::Pos2>, hovering: &[&std::path::Path], dropped: &[&std::path::Path]) {
    drop_frame_in(app, ctx, egui::vec2(1400.0, 900.0), at, hovering, dropped);
}

/// [`drop_frame`] in a window of `size`.
fn drop_frame_in(
    app: &mut super::SoundApp,
    ctx: &egui::Context,
    size: egui::Vec2,
    at: Option<egui::Pos2>,
    hovering: &[&std::path::Path],
    dropped: &[&std::path::Path],
) {
    let mut r = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
    r.events.extend(at.map(egui::Event::PointerMoved));
    r.hovered_files.extend(hovering.iter().map(|p| egui::HoveredFile { path: Some(p.to_path_buf()), ..Default::default() }));
    r.dropped_files.extend(dropped.iter().map(|p| std::sync::Arc::new(TestDrop(p.to_path_buf())) as egui::DroppedFileHandle));
    app.raw_input_hook(ctx, &mut r);
    let mut out = ctx.run_ui(r, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    out.textures_delta.clear();
}

/// An app showing the Edit window with one stereo audio track and one aux, laid out.
fn drop_app() -> (egui::Context, super::SoundApp, soundcraft_model::TrackId) {
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    app.run("track.new", serde_json::json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
    app.run("track.new", serde_json::json!({"kind": "aux", "format": "stereo", "name": "Verb"})).unwrap();
    let audio = app.engine.session().tracks.iter().find(|t| t.name == "FX").unwrap().id;
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, None, &[], &[]);
    }
    (ctx, app, audio)
}

/// Frames until the import queue is empty.
fn drop_settle(app: &mut super::SoundApp, ctx: &egui::Context) {
    for _ in 0..2_000 {
        drop_frame(app, ctx, None, &[], &[]);
        if !app.imports.busy() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("import never finished");
}

/// A long take that is still being finished isn't drawn yet, so a file dropped on its lane would
/// cover it unseen: that drop is cancelled.
#[test]
fn a_file_drop_never_covers_a_take_that_is_still_being_finished() {
    use crate::edit_window::file_drop::landing;
    use soundcraft_engine::io::{Recording, Take};
    let (ctx, mut app, audio) = drop_app();
    let dir = std::env::temp_dir().join(format!("soundcraft-file-drop-on-finishing-take-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.autosave_dir = Some(dir.join("Autosave"));
    app.run("session.save_as", serde_json::json!({"path": dir.join("Song.scraft")})).unwrap();
    app.run("media.configure", serde_json::json!({"enabled": true, "folders": [dir], "record_to": dir})).unwrap();
    let wav = drop_tone("on-take.wav");
    let p = (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio)))
        .expect("the audio track's lane takes files");
    let take = soundcraft_engine::io::take_into(&dir, std::path::Path::new("Vox_01.wav"));
    let frames = crate::app::playback::FINISH_IN_BACKGROUND / 8;
    let header = soundcraft_engine::io::take_header(&take, 48_000, 2, frames).unwrap();
    let len = header.len() as u64 + frames * 8;
    std::fs::write(&take, header).unwrap();
    std::fs::OpenOptions::new().write(true).open(&take).unwrap().set_len(len).unwrap();
    app.take_plan = Some(Recording {
        start: 0,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: vec![Take { track: audio, path: take, channels: 2, bus: false, input_offset: 0 }],
        new_playlists: false,
        placed: Vec::new(),
    });
    app.engine.transport.recording = true;
    app.stop_play();
    assert!(app.finishing.is_some(), "the take is still being finished as the file drops");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.ui.status.contains("cancelled"), "{}", app.ui.status);
    assert!(app.take_dropped_files().is_empty(), "nor does the shell import it elsewhere");
    drop_settle(&mut app, &ctx);
    let s = app.engine.session();
    assert_eq!(s.tracks.len(), 2);
    let clips: Vec<_> = s.track(audio).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
    assert_eq!(clips, [(0, frames as i64)], "the take is whole");
    app.close_autosave();
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Issue #2234: an audio file released over an audio track's lane lands on that track at the
/// pointer, not on a new track at the edit selection.
#[test]
fn an_audio_file_dropped_on_a_lane_lands_on_that_track_at_the_pointer() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("on-lane.wav");
    // Somewhere over the track's lane, well to the right of the session start.
    let lane = (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio) && l.at > 48_000));
    let p = lane.expect("the audio track's lane takes files");
    let land = landing(&app, p, false).unwrap();
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty(), "the Edit window took the file: the shell does not import it again");
    drop_settle(&mut app, &ctx);
    let s = app.engine.session();
    assert_eq!(s.tracks.len(), 2, "no track was made");
    let clips = s.track(audio).unwrap().clips();
    assert_eq!(clips.iter().map(|c| c.start).collect::<Vec<_>>(), vec![land.at]);
}

/// Beside the question about unsaved work, a file still shows its ghost and lands where it is let go. One dragged away
/// again leaves the question as it was.
#[test]
fn an_audio_file_dropped_beside_the_recovery_question_lands_at_the_pointer() {
    use crate::edit_window::file_drop::landing;
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    let root = tempfile::tempdir().unwrap();
    let writer = soundcraft_engine::autosave::Autosaver::new(root.path().to_owned());
    writer.write(app.engine.session_arc(), None, None);
    writer.flush().unwrap();
    drop(writer);
    app.leftovers = soundcraft_engine::autosave::leftovers(root.path());
    assert_eq!(app.leftovers.len(), 1);
    let wav = drop_tone("beside-recovery.wav");
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, None, &[], &[]);
    }
    let p = (0..900)
        .rev()
        .step_by(8)
        .map(|y| egui::pos2(900.0, y as f32))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.at > 48_000))
        .expect("the timeline takes files");
    let at = landing(&app, p, false).unwrap().at;
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    }
    drop_frame(&mut app, &ctx, None, &[], &[]);
    assert!(crate::framework::modal_open(&ctx), "the file went away: the question holds the keyboard again");
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    }
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty(), "the Edit window took the file");
    drop_settle(&mut app, &ctx);
    let s = app.engine.session();
    assert_eq!(s.tracks.iter().flat_map(|t| t.clips()).map(|c| c.start).collect::<Vec<_>>(), vec![at]);
    assert_eq!(app.leftovers.len(), 1, "and the question stays");
}

/// Released below the last track, the file makes its own track and still lands at the pointer;
/// released over a track that takes no audio, it is left to the shell as before.
#[test]
fn an_audio_file_dropped_below_the_tracks_makes_a_track_at_the_pointer() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, _) = drop_app();
    let wav = drop_tone("below.wav");
    let points = || (0..1400).step_by(20).flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)));
    let below = points().find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_none() && l.at > 48_000)).expect("room below the tracks");
    // Between the audio lane and the room below lies the aux track's lane, which takes no file.
    let on_audio = points().find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some())).unwrap();
    let on_aux = (on_audio.y as i32..below.y as i32).map(|y| egui::pos2(below.x, y as f32)).find(|p| landing(&app, *p, false).is_none());
    drop_frame(&mut app, &ctx, Some(on_aux.expect("the aux lane")), &[], &[&wav]);
    assert_eq!(app.take_dropped_files().len(), 1, "left to the shell");
    let land = landing(&app, below, false).unwrap();
    drop_frame(&mut app, &ctx, Some(below), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty());
    drop_settle(&mut app, &ctx);
    let s = app.engine.session();
    assert_eq!(s.tracks.len(), 3, "the file made a track");
    let made = s.tracks.iter().find(|t| !t.clips().is_empty()).unwrap();
    assert!(made.name != "FX" && made.clips()[0].start == land.at, "{} at {}", made.name, made.clips()[0].start);
}

/// The marker lane under the last track is part of that track's row, not room for a new track: a file released on it
/// is left to the shell, as on any other track, and the new-track ghost starts below it.
#[test]
fn a_file_dropped_on_the_last_tracks_marker_lane_makes_no_new_track() {
    use crate::edit_window::file_drop::landing;
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    app.run("track.new", serde_json::json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
    app.run("view.marker_track_lane", serde_json::json!({"value": true})).unwrap();
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, None, &[], &[]);
    }
    let x = (0..1400)
        .step_by(20)
        .find(|x| (0..900).any(|y| landing(&app, egui::pos2(*x as f32, y as f32), false).is_some_and(|l| l.track.is_some() && l.at > 48_000)))
        .expect("the lane takes files");
    let at = |y: i32| landing(&app, egui::pos2(x as f32, y as f32), false);
    let lane_end = (0..900).rev().find(|y| at(*y).is_some_and(|l| l.track.is_some())).unwrap();
    let new_tracks_from = (lane_end..900).find(|y| at(*y).is_some_and(|l| l.track.is_none())).expect("room below the tracks");
    // The height of a marker lane.
    let marker_h = 18;
    assert!(new_tracks_from - lane_end >= marker_h, "the marker lane ({marker_h} px) is not room for new tracks: {lane_end} to {new_tracks_from}");
    assert!((lane_end + 1..new_tracks_from).all(|y| at(y).is_none()), "left to the shell");
}

/// Squeezed below its smallest layout, the Edit window scrolls inside its panel, and part of the timeline is laid
/// out where it is not shown. A file released over that part is not taken: what is on screen there is something
/// else.
#[test]
fn a_part_of_the_timeline_that_is_scrolled_out_of_its_panel_takes_no_file() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, _) = drop_app();
    let wav = drop_tone("unseen.wav");
    let size = egui::vec2(1400.0, 260.0);
    for _ in 0..4 {
        drop_frame_in(&mut app, &ctx, size, None, &[], &[]);
    }
    let points = || (0..1400).step_by(20).flat_map(|x| (0..900).step_by(4).map(move |y| egui::pos2(x as f32, y as f32)));
    assert!(points().any(|p| landing(&app, p, false).is_some()), "the part on screen still takes files");
    let unseen: Vec<_> = points().filter(|p| p.y > size.y && landing(&app, *p, false).is_some()).collect();
    assert!(unseen.is_empty(), "{:?}", unseen.first());
    let below = egui::pos2(700.0, size.y + 40.0);
    drop_frame_in(&mut app, &ctx, size, Some(below), &[], &[&wav]);
    assert_eq!(app.take_dropped_files().len(), 1, "left to the shell");
}

/// While a file hovers its length is worked out in the background for the ghost clip, and the
/// drop that follows places that audio at once.
#[test]
fn a_hovering_file_is_measured_and_its_drop_lands_without_a_second_read() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("hover.wav");
    let p = (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some()))
        .unwrap();
    let mut frames = None;
    for _ in 0..2_000 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
        frames = app.file_drops.hover_frames();
        if frames.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(frames, Some(9_600));
    assert!(app.engine.session().track(audio).unwrap().clips().is_empty(), "hovering places nothing");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(!app.imports.busy(), "the audio was ready: nothing is queued to be read again");
    assert_eq!(app.engine.session().track(audio).unwrap().clips().len(), 1);
    // Taking the file away instead forgets it.
    drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    drop_frame(&mut app, &ctx, Some(p), &[], &[]);
    assert_eq!(app.file_drops.hover_frames(), None);
}

/// Files dropped together are heard once, with the last one, also when the first was read while it hovered and is
/// placed before the others are in the queue.
#[test]
fn files_dropped_together_are_heard_once_when_the_first_was_ready() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, _) = drop_app();
    let (first, second) = (drop_tone("heard-first.wav"), drop_tone("heard-second.wav"));
    let p = (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some()))
        .unwrap();
    for (dropped, last) in
        [(vec![first.as_path(), second.as_path()], "Imported heard-second.wav"), (vec![first.as_path()], "Imported heard-first.wav")]
    {
        for _ in 0..2_000 {
            drop_frame(&mut app, &ctx, Some(p), &[&first], &[]);
            if app.file_drops.hover_frames().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.file_drops.hover_frames().is_some(), "the first file is ready");
        let before = app.ui.announcements;
        drop_frame(&mut app, &ctx, Some(p), &[], &dropped);
        for _ in 0..2_000 {
            if !app.imports.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            drop_frame(&mut app, &ctx, Some(p), &[], &[]);
        }
        assert_eq!((app.ui.announcement.as_str(), app.ui.announcements - before), (last, 1));
    }
}

/// A file at another rate that hovered before the drop is converted at the quality set for imports, as one picked in
/// the Import dialog is.
#[test]
fn a_file_dropped_after_hovering_is_converted_at_the_quality_set() {
    let dropped = |quality: &str| {
        let (ctx, mut app, audio) = drop_app();
        app.run("setup.src_quality", serde_json::json!({"quality": quality})).unwrap();
        let wav = drop_tone(&format!("quality-{quality}.wav"));
        let tone: Vec<f32> = (0..4_410).map(|i| (i as f32 * 0.7).sin() * 0.2).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![tone] };
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let p = drop_lane_point(&app, audio);
        for _ in 0..2_000 {
            drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
            if app.file_drops.hover_frames().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.file_drops.hover_frames().is_some(), "decoded while it hovered");
        drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
        let s = app.engine.session();
        let source = s.sources.last().unwrap().id;
        s.pool.get(source).unwrap().buffer.channels.clone()
    };
    assert_ne!(dropped("low"), dropped("best"));
}

/// A file written to while it hovered is not placed from what the hover decoded: the drop reads it again, and the
/// clip is what is on disk at the release.
#[test]
fn a_file_changed_while_it_hovered_is_read_again_when_dropped() {
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("changed.wav");
    let p = drop_lane_point(&app, audio);
    let mut frames = None;
    for _ in 0..2_000 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
        frames = app.file_drops.hover_frames();
        if frames.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(frames, Some(9_600));
    // Another program rewrites it, shorter.
    let tone: Vec<f32> = (0..4_800).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] };
    std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.imports.busy(), "the earlier decode was not used: the file waits to be read");
    drop_settle(&mut app, &ctx);
    let clips = app.engine.session().track(audio).unwrap().clips();
    assert_eq!(clips.iter().map(|c| c.end() - c.start).collect::<Vec<_>>(), vec![4_800]);
}

/// Issue #550: the files of one drop are one batch, those the window leaves to the shell too. A movie, or a MIDI file
/// that can't be read, does not replace the warning of a damaged audio file placed from the same drop.
#[test]
fn a_file_left_to_the_shell_does_not_hide_the_warning_of_a_damaged_one_dropped_with_it() {
    let movie = soundcraft_video::synth::h264_mp4(30, 10).unwrap();
    for (kind, bytes, told) in [("mp4", movie, "mixed-mp4.mp4"), ("mid", b"not MIDI".to_vec(), "Standard MIDI File")] {
        let (ctx, mut app, audio) = drop_app();
        let tone = drop_tone(&format!("mixed-{kind}.wav"));
        let buf = craft_audio::decode(&std::fs::read(&tone).unwrap(), None).unwrap().1;
        let mut flac = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        let mid = flac.len() / 2;
        flac[mid] ^= 0xFF;
        let damaged = tone.with_extension("flac");
        std::fs::write(&damaged, flac).unwrap();
        let other = tone.with_extension(kind);
        std::fs::write(&other, bytes).unwrap();
        let p = drop_lane_point(&app, audio);
        for _ in 0..2_000 {
            drop_frame(&mut app, &ctx, Some(p), &[&damaged], &[]);
            if app.file_drops.hover_frames().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop_frame(&mut app, &ctx, Some(p), &[], &[&damaged, &other]);
        assert!(!app.imports.busy() && app.ui.status.contains("damaged"), "{kind}: placed at once: {}", app.ui.status);
        // The next frame's logic runs before the shell opens what was left to it.
        drop_frame(&mut app, &ctx, None, &[], &[]);
        crate::dialogs::open_dropped_files(&mut app);
        drop_settle(&mut app, &ctx);
        let name = damaged.file_name().unwrap().to_str().unwrap();
        assert!(app.ui.status.contains(&format!("{name}: damaged")), "{kind}: {}", app.ui.status);
        assert!(app.ui.status.contains(told), "{kind}: the other file is told of too: {}", app.ui.status);
        // The drop is over: the next import starts clean.
        crate::import::start(&mut app, serde_json::json!({"path": tone}));
        drop_settle(&mut app, &ctx);
        assert_eq!(app.ui.status, format!("Imported mixed-{kind}.wav"), "{kind}");
    }
}

/// A point over the audio track's lane of [`drop_app`].
fn drop_lane_point(app: &super::SoundApp, audio: soundcraft_model::TrackId) -> egui::Pos2 {
    use crate::edit_window::file_drop::landing;
    (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(app, *p, false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio) && l.at > 48_000))
        .expect("the audio track's lane takes files")
}

/// A file released over a dialog that covers a lane was not aimed at the track underneath: it is left to the shell,
/// and no ghost decode starts for it.
#[test]
fn a_file_dropped_on_a_window_over_a_lane_is_left_to_the_shell() {
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("covered.wav");
    let p = drop_lane_point(&app, audio);
    app.ui.show_preferences = true;
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    }
    assert_eq!(app.file_drops.hover_starts, 0, "nothing would land here: nothing is decoded");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert_eq!(app.take_dropped_files().len(), 1, "left to the shell");
    assert!(!app.imports.busy());
    assert!(app.engine.session().track(audio).unwrap().clips().is_empty());
}

/// A movie released over a lane does not go onto that track: it is left to the shell, whose import reads it on a worker,
/// never on this thread, and puts its sound on a track of its own at the edit selection. It gets no ghost.
#[test]
fn a_movie_dropped_on_a_lane_is_read_in_the_background_and_its_sound_lands_at_the_selection() {
    let (ctx, mut app, audio) = drop_app();
    let sound: Vec<[i16; 2]> = (0..24_000).map(|i| [((i as f32 * 0.05).sin() * 8_000.0) as i16; 2]).collect();
    let mp4 = drop_tone("dropped-movie.wav").with_extension("mp4");
    std::fs::write(&mp4, soundcraft_video::synth::h264_mp4_with_sound(30, 10, &sound).unwrap()).unwrap();
    app.run("edit.select", serde_json::json!({"start": 4_800, "end": 4_800})).unwrap();
    let p = drop_lane_point(&app, audio);
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, Some(p), &[&mp4], &[]);
    }
    assert_eq!(app.file_drops.hover_starts, 0, "no ghost, so nothing is decoded for one");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&mp4]);
    let left = app.take_dropped_files();
    assert_eq!(left.len(), 1, "left to the shell");
    // What the shell does with it.
    crate::dialogs::open_path(&mut app, left[0].path());
    assert!(app.imports.busy() && app.engine.session().sources.is_empty(), "it waits for a worker: nothing was read here");
    drop_settle(&mut app, &ctx);
    assert_eq!(app.imports.spawned, 1, "{}", app.ui.status);
    let s = app.engine.session();
    assert!(s.track(audio).unwrap().clips().is_empty(), "not on the track it was released over");
    let sound: Vec<_> = s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Audio).flat_map(|t| t.clips()).map(|c| c.start).collect();
    assert_eq!(sound, vec![4_800], "{}", app.ui.status);
}

/// A file dropped on a track is not placed in another session opened before its audio was read, even when that
/// session has a track with the same id.
#[test]
fn a_file_dropped_on_a_track_is_not_placed_in_a_session_opened_meanwhile() {
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("other-session.wav");
    let p = drop_lane_point(&app, audio);
    // Queued, not read yet: the route runs after this frame's imports were stepped.
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty());
    assert!(app.imports.busy());
    app.document_replaced();
    drop_settle(&mut app, &ctx);
    assert!(app.engine.session().track(audio).unwrap().clips().is_empty(), "the track of the session now open is untouched");
    assert_eq!(app.imports.spawned, 0, "and the file was not read for it");
}

/// Hovering decodes one file at a time and only where the file would land; a drop made while that decode runs waits
/// for it instead of reading the file again.
#[test]
fn hover_decodes_are_bounded_and_a_drop_waits_for_the_one_under_way() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("bounded.wav");
    let p = drop_lane_point(&app, audio);
    // Over the aux lane no file lands, so none is decoded.
    let below = (0..900).map(|y| egui::pos2(p.x, y as f32)).find(|q| landing(&app, *q, false).is_some_and(|l| l.track.is_none())).unwrap();
    let aux = (p.y as i32..below.y as i32).map(|y| egui::pos2(p.x, y as f32)).find(|q| landing(&app, *q, false).is_none()).expect("the aux lane");
    drop_frame(&mut app, &ctx, Some(aux), &[&wav], &[]);
    assert_eq!(app.file_drops.hover_starts, 0);
    // While an earlier decode still runs, dragging in and out starts no other.
    let earlier = app.file_drops.hold_decoder();
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
        drop_frame(&mut app, &ctx, Some(p), &[], &[]);
    }
    assert_eq!(app.file_drops.hover_starts, 0);
    drop(earlier);
    drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    assert_eq!(app.file_drops.hover_starts, 1);
    // Released at once: ready or not, the hover's decode is the only read of the file.
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    drop_settle(&mut app, &ctx);
    assert_eq!(app.engine.session().track(audio).unwrap().clips().len(), 1);
    assert_eq!((app.file_drops.hover_starts, app.imports.spawned), (1, 0));
}

/// A file lands where its ghost was last shown, whatever the pointer does around the release; and a pointer
/// position from before the drag (a system that reports none while files are dragged) places nothing: no ghost,
/// and the drop is left to the shell.
#[test]
fn a_drop_lands_where_the_ghost_was_and_never_at_a_position_from_before_the_drag() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("release-point.wav");
    let on_lane = |app: &super::SoundApp, from: i64| {
        (0..1400)
            .step_by(20)
            .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
            .find(|p| landing(app, *p, false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio) && l.at > from))
            .unwrap()
    };
    let shown = on_lane(&app, 48_000);
    let shown_at = landing(&app, shown, false).unwrap().at;
    let later = on_lane(&app, shown_at + 48_000);
    // The ghost is at `shown`; the pointer has moved on by the time the release is handled.
    drop_frame(&mut app, &ctx, Some(shown), &[&wav], &[]);
    drop_frame(&mut app, &ctx, Some(later), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty());
    drop_settle(&mut app, &ctx);
    assert_eq!(app.engine.session().track(audio).unwrap().clips().iter().map(|c| c.start).collect::<Vec<_>>(), vec![shown_at]);

    // The pointer was over the lane before the drag, and nothing reports it during the drag.
    let (ctx, mut app, audio) = drop_app();
    let before = on_lane(&app, 48_000);
    drop_frame(&mut app, &ctx, Some(before), &[], &[]);
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, None, &[&wav], &[]);
    }
    assert_eq!(app.file_drops.hover_starts, 0, "no ghost, so nothing is decoded for one");
    drop_frame(&mut app, &ctx, None, &[], &[&wav]);
    assert_eq!(app.take_dropped_files().len(), 1, "left to the shell");
    assert!(app.engine.session().track(audio).unwrap().clips().is_empty());
}

/// Playback can turn the timeline's page in the very pass that handles the release, after the last ghost was drawn.
/// The file still lands at the time its ghost showed, not at what the same point on screen has become.
#[test]
fn a_drop_lands_at_the_ghosts_time_when_the_timeline_scrolls_as_it_is_released() {
    use crate::edit_window::file_drop::landing;
    let (ctx, mut app, audio) = drop_app();
    let wav = drop_tone("scrolled-release.wav");
    let p = (0..1400)
        .step_by(20)
        .flat_map(|x| (0..900).step_by(8).map(move |y| egui::pos2(x as f32, y as f32)))
        .find(|p| landing(&app, *p, false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio) && l.at > 48_000))
        .unwrap();
    let shown_at = landing(&app, p, false).unwrap().at;
    drop_frame(&mut app, &ctx, Some(p), &[&wav], &[]);
    app.engine.execute("view.scroll", &serde_json::json!({"to": 480_000})).unwrap();
    assert_ne!(landing(&app, p, false).unwrap().at, shown_at, "the same point is another time now");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty());
    drop_settle(&mut app, &ctx);
    assert_eq!(app.engine.session().track(audio).unwrap().clips().iter().map(|c| c.start).collect::<Vec<_>>(), vec![shown_at]);
}

/// In playlists view the alternate lanes belong to their track: a file released on one lands on that track, not on
/// a new one. It lands on the active playlist, so that is the lane the ghost is shown on, not the one under the
/// pointer.
#[test]
fn a_file_dropped_on_an_alternate_playlist_lane_lands_on_its_track() {
    use crate::edit_window::file_drop::landing;
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, super::Services::default());
    app.run("track.new", serde_json::json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
    let audio = app.engine.session().tracks[0].id;
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, None, &[], &[]);
    }
    let on_track = |app: &super::SoundApp| {
        (0..900).filter(|y| landing(app, egui::pos2(700.0, *y as f32), false).is_some_and(|l| l.track.is_some_and(|(t, _)| t == audio))).count()
    };
    let main_only = on_track(&app);
    let track = app.engine.session_mut().tracks.first_mut().unwrap();
    track.view = "playlists".into();
    track.playlists.push(soundcraft_model::Playlist::new("alt"));
    for _ in 0..4 {
        drop_frame(&mut app, &ctx, None, &[], &[]);
    }
    assert!(on_track(&app) > main_only, "the alternate lane takes files for its track: {} rows, {main_only} before", on_track(&app));
    // The lowest row of the track is the alternate lane.
    let y = (0..900).rev().find(|y| landing(&app, egui::pos2(700.0, *y as f32), false).is_some_and(|l| l.track.is_some())).unwrap();
    let over_alternate = landing(&app, egui::pos2(700.0, y as f32), false).unwrap().track.unwrap().1;
    let top = (0..900).find(|y| landing(&app, egui::pos2(700.0, *y as f32), false).is_some_and(|l| l.track.is_some())).unwrap();
    let over_active = landing(&app, egui::pos2(700.0, top as f32), false).unwrap().track.unwrap().1;
    assert!(over_active.contains(egui::pos2(700.0, top as f32)) && !over_active.contains(egui::pos2(700.0, y as f32)));
    assert_eq!(over_alternate, over_active, "the ghost is drawn where the file will land");
    let wav = drop_tone("alt-lane.wav");
    drop_frame(&mut app, &ctx, Some(egui::pos2(700.0, y as f32)), &[], &[&wav]);
    assert!(app.take_dropped_files().is_empty());
    drop_settle(&mut app, &ctx);
    let s = app.engine.session();
    assert_eq!((s.tracks.len(), s.track(audio).unwrap().clips().len()), (1, 1));
}

/// A file kept online (OneDrive, iCloud) dragged in from outside is read once it is released, not while it hovers.
/// Only Windows lets a test mark a file as kept online.
#[cfg(windows)]
#[test]
fn a_file_kept_online_is_read_when_it_is_dropped_and_not_while_it_hovers() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
    let (ctx, mut app, audio) = drop_app();
    let here = drop_tone("hover-here.wav");
    let away = here.with_file_name("hover-away.wav");
    let _ = std::fs::remove_file(&away);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).attributes(FILE_ATTRIBUTE_OFFLINE).open(&away).unwrap();
    file.write_all(&std::fs::read(&here).unwrap()).unwrap();
    drop(file);
    let p = drop_lane_point(&app, audio);
    for _ in 0..3 {
        drop_frame(&mut app, &ctx, Some(p), &[&away], &[]);
    }
    assert_eq!(app.file_drops.hover_starts, 0, "hovering doesn't read it");
    drop_frame(&mut app, &ctx, Some(p), &[], &[&away]);
    drop_settle(&mut app, &ctx);
    assert_eq!(app.engine.session().track(audio).unwrap().clips().len(), 1, "releasing it does");
}

/// A Kick track whose volume rides -10 dB from 0 to 8 s, then up to 0 dB at 16 s, in `mode`.
/// Returns the app, the track and samples per second.
fn kick_ride(mode: &str) -> (SoundApp, TrackId, i64) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    app.run("automation.clear", json!({"track": "Kick", "param": "volume"})).unwrap();
    for (at, v) in [(0, -10.0), (8 * sec, -10.0), (16 * sec, 0.0)] {
        app.run("automation.set_point", json!({"track": "Kick", "at": at, "value": v})).unwrap();
    }
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": mode})).unwrap();
    (app, kick, sec)
}

/// Plays on for `frames` UI frames of 50 ms, writing automation after each.
fn play_frames(app: &mut SoundApp, frames: usize) {
    for _ in 0..frames {
        app.handle_transport(0.05);
        app.write_automation();
    }
}

/// What the Mix window does when its fader is grabbed and moved to `db`.
fn grab_fader(app: &mut SoundApp, kick: TrackId, db: f32) {
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::Fader { track: kick, start_db: db, record: false });
    app.engine.execute_merged("mix.volume", &json!({"track": kick.0, "db": db}), &format!("fader:{}", kick.0)).unwrap();
}

fn let_go(app: &mut SoundApp) {
    app.pointer_down = false;
    app.gesture = None;
}

/// Stops and lets the pass finish; returns the stop position.
fn stop_pass(app: &mut SoundApp) -> soundcraft_time::Samples {
    app.run("transport.stop", json!({})).unwrap();
    app.handle_transport(0.0);
    app.write_automation();
    app.engine.transport.position
}

fn kick_volume(app: &SoundApp, at: soundcraft_time::Samples) -> f32 {
    app.engine.session().track_by_name("Kick").unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap().value_at(at, 0.0)
}

/// Stop cuts off what is still on its way to a fader behind a late plugin: the ride ends with the sound it was heard on
/// last, and the old curve goes on from there.
#[test]
fn a_ride_behind_a_plugin_that_is_late_ends_with_the_sound_heard_last() {
    const LATE: i64 = 4_000;
    for mode in ["latch", "touch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        app.meter_snapshot.tracks.entry(kick).or_default().late.fader = LATE;
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 40);
        let last = stop_pass(&mut app) - LATE;
        assert_eq!([kick_volume(&app, last), kick_volume(&app, last + 1)], [-30.0, -10.0], "{mode}");
    }
}

/// Stop so soon after the start that the late plugin still holds all that was played: a fader let go of before it leaves
/// what one held up to it leaves.
#[test]
fn a_ride_that_ends_before_its_sound_is_heard_leaves_the_same_let_go_or_held() {
    let left = [true, false].map(|held| {
        let (mut app, kick, sec) = kick_ride("touch");
        app.meter_snapshot.tracks.entry(kick).or_default().late.fader = sec;
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 2);
        if !held {
            let_go(&mut app);
        }
        play_frames(&mut app, 2);
        stop_pass(&mut app);
        [sec - 1, sec, sec + 1].map(|at| kick_volume(&app, at))
    });
    assert_eq!(left, [[-10.0, -30.0, -10.0]; 2]);
}

/// What is on its way to a fader behind a late plugin when a loop comes round is heard after that: the round is written
/// up to the loop's end.
#[test]
fn a_round_behind_a_plugin_that_is_late_is_written_up_to_the_loops_end() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.meter_snapshot.tracks.entry(kick).or_default().late.fader = 4_000;
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": sec, "end": 3 * sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 45);
    assert_eq!([kick_volume(&app, 3 * sec - 1), kick_volume(&app, 3 * sec)], [-30.0, -10.0]);
}

/// A steady track in `mode`, and the fader that is ridden: the track's own, that of its VCA Master, or that of its send,
/// which is the only way out of the track then. That fader has an earlier ride at -3 dB, with a point every 20 ms.
fn earlier_ride(fader: &str, mode: &str) -> (SoundApp, super::Gesture) {
    use soundcraft_model::{AutoParam, AutomationPoint, ChannelFormat, Clip, Route, SendSlot, SourceAudio, SourceId, TrackKind};
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let s = app.engine.session_mut();
    let [steady, vca, aux] = [TrackKind::Audio, TrackKind::Vca, TrackKind::Aux].map(|kind| s.add_track(kind, ChannelFormat::Stereo, None));
    let bus = s.add_bus("Bus 1", ChannelFormat::Stereo);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480_000]; 2] };
    s.pool.insert(SourceId(903), std::sync::Arc::new(SourceAudio::new(audio)));
    let clip = Clip::audio(s.new_clip_id(), "steady", SourceId(903), 0, 0, 480_000);
    let track = s.track_mut(steady).unwrap();
    track.playlist_mut().unwrap().clips.push(clip);
    track.mixer.vca = Some(vca.0);
    if fader == "send" {
        track.mixer.output = Route::None;
        track.mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
    }
    if fader == "behind late plugins" {
        // Eight times 10 ms.
        for slot in &mut track.mixer.inserts[..8] {
            let mut late = soundcraft_model::Insert::new("compressor");
            late.params.insert("ratio".into(), 1.0);
            late.params.insert("lookahead".into(), 10.0);
            *slot = Some(late);
        }
    }
    let (ridden, param, gesture) = match fader {
        "send" => (steady, AutoParam::SendLevel(0), super::Gesture::SendFader { track: steady, slot: 0 }),
        "vca" => (vca, AutoParam::Volume, super::Gesture::Fader { track: vca, start_db: -3.0, record: false }),
        _ => (steady, AutoParam::Volume, super::Gesture::Fader { track: steady, start_db: -3.0, record: false }),
    };
    s.track_mut(ridden).unwrap().lane_mut(&param).points = (0..500).map(|i| AutomationPoint { at: i * 960, value: -3.0 }).collect();
    app.run("mix.automation_mode", json!({"tracks": [ridden.0], "mode": mode})).unwrap();
    (app, gesture)
}

/// Grabs the fader of `gesture` and moves it to `db`.
fn ride_to(app: &mut SoundApp, gesture: &super::Gesture, db: f32) {
    if let super::Gesture::SendFader { track, slot } = gesture {
        app.run("mix.send_level", json!({"track": track.0, "slot": slot, "db": db})).unwrap();
    } else if let super::Gesture::Fader { track, .. } = gesture {
        app.run("mix.volume", json!({"track": track.0, "db": db})).unwrap();
    }
    app.pointer_down = true;
    app.gesture = Some(gesture.clone());
}

/// Plays on for `frames` UI frames of 50 ms, and returns the level at the end of every 10 ms in dB. As in the running app,
/// the player comes round a loop by itself, before the window knows.
fn listen(app: &mut SoundApp, mixer: &mut soundcraft_mix::MixEngine, frames: usize) -> Vec<f32> {
    let mut out = vec![vec![0.0; 480]; 2];
    let mut heard = Vec::new();
    for _ in 0..frames {
        app.handle_transport(0.05);
        let (session, mut at) = (app.session_to_play(), app.engine.transport.position);
        for _ in 0..5 {
            if let Some(round) = app.play_loop.filter(|round| at >= round.end) {
                at = round.start;
            }
            mixer.render(&session, at, 480, &mut out);
            heard.push(20.0 * out[0][479].abs().max(1e-9).log10());
            at += 480;
        }
        app.meter_snapshot.tracks.clone_from(&mixer.meters);
        app.write_automation();
    }
    heard
}

/// A plugin of a ridden track that is late no longer (bypassed, or set to another delay) lets no piece of the earlier ride
/// through until the next point is written.
#[test]
fn a_ride_stays_heard_when_the_tracks_sound_is_no_longer_late() {
    let (mut app, gesture) = earlier_ride("own", "latch");
    let super::Gesture::Fader { track, .. } = gesture else { panic!("the track's own fader") };
    app.meter_snapshot.tracks.entry(track).or_default().late.fader = 4_000;
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 5);
    ride_to(&mut app, &gesture, -30.0);
    play_frames(&mut app, 5);
    app.meter_snapshot.tracks.entry(track).or_default().late.fader = 0;
    let (played, now) = (app.session_to_play(), app.engine.transport.position);
    let lane = played.track(track).unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap();
    let heard: Vec<f32> = (now - 4_000..=now).step_by(100).map(|at| lane.value_at(at, 0.0)).collect();
    assert!(heard.iter().all(|db| *db == -30.0), "{heard:?}");
}

/// A ride over an earlier one is heard while it is made, also after a jump. Let go, Touch is back on the earlier one, and
/// Latch stays.
#[test]
fn a_ride_over_an_earlier_ride_is_heard_while_it_is_made() {
    for fader in ["own", "behind late plugins", "vca", "send"] {
        for mode in ["touch", "latch", "write"] {
            let (mut app, gesture) = earlier_ride(fader, mode);
            // Write writes the fader from the start.
            ride_to(&mut app, &gesture, -3.0);
            let_go(&mut app);
            let mut mixer = soundcraft_mix::MixEngine::new(48_000.0, 480);
            app.run("transport.play", json!({})).unwrap();
            let earlier = listen(&mut app, &mut mixer, 10)[49];
            let near = |level: f32, db: f32| (level - earlier - db).abs() < 0.1;
            ride_to(&mut app, &gesture, -30.0);
            listen(&mut app, &mut mixer, 4);
            let held = listen(&mut app, &mut mixer, 10);
            assert!(held.iter().all(|level| near(*level, -27.0)), "{fader}, {mode}: held at -27 dB from {earlier}, heard {held:?}");
            app.run("transport.locate", json!({"at": 192_000})).unwrap();
            listen(&mut app, &mut mixer, 4);
            let jumped = listen(&mut app, &mut mixer, 10);
            assert!(jumped.iter().all(|level| near(*level, -27.0)), "{fader}, {mode}: after a jump {jumped:?}");
            let_go(&mut app);
            listen(&mut app, &mut mixer, 10);
            let after = listen(&mut app, &mut mixer, 10);
            let then = if mode == "touch" { 0.0 } else { -27.0 };
            assert!(after.iter().all(|level| near(*level, then)), "{fader}, {mode}: let go {after:?}");
        }
    }
}

/// The player comes round a loop before the window knows. The next round plays the earlier ride from its first block, not
/// the fader that is still held.
#[test]
fn a_ride_held_over_a_loops_end_is_not_heard_in_the_next_round() {
    let (mut app, gesture) = earlier_ride("own", "latch");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    // The round ends 20 ms into a frame.
    app.run("edit.select", json!({"start": 48_000, "end": 48_000 + 20 * 2_400 + 960})).unwrap();
    let mut mixer = soundcraft_mix::MixEngine::new(48_000.0, 480);
    app.run("transport.play", json!({})).unwrap();
    let earlier = listen(&mut app, &mut mixer, 5)[24];
    ride_to(&mut app, &gesture, -30.0);
    let heard = listen(&mut app, &mut mixer, 20);
    let quiet = heard.iter().rposition(|level| *level < earlier - 26.0).expect("the ride is heard");
    assert_eq!(app.engine.transport.position, 48_000 + 4 * 2_400, "in the next round");
    assert_eq!(quiet, 14 * 5 + 1, "to the last block of the round and no further: {heard:?}");
}

/// Latch writes up to the stop point and then steps straight back to the curve that was there,
/// instead of ramping from the stop point to the next old breakpoint. The mode stays Latch.
#[test]
fn a_latch_pass_steps_back_to_the_old_curve_at_stop() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 4);
    let_go(&mut app);
    play_frames(&mut app, 36); // to about 5 s
    let stop = stop_pass(&mut app);
    assert!((kick_volume(&app, stop) - -30.0).abs() < 0.5, "the latched value is written up to the stop point");
    let after = kick_volume(&app, stop + sec / 10);
    assert!((after - -10.0).abs() < 0.5, "just after the stop point the old curve plays again, not a ramp from the stop point ({after})");
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
}

/// Letting go of the fader in Touch returns to the old curve over a short glide, then the old curve plays on.
#[test]
fn a_touch_release_glides_back_to_the_old_curve() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 20); // held until 4 s
    let_go(&mut app);
    let released = app.engine.transport.position;
    play_frames(&mut app, 40); // to about 6 s
    stop_pass(&mut app);
    let mid = kick_volume(&app, released + sec / 10);
    assert!(mid > -30.0 && mid < -10.0, "on the way back ({mid})");
    let back = kick_volume(&app, released + sec / 2);
    assert!((back - -10.0).abs() < 0.5, "half a second after the release the old curve plays again ({back})");
}

/// A Write pass with nothing touched writes the fader flat to the stop point, and leaves the track in
/// Latch so the next pass doesn't overwrite everything again.
#[test]
fn a_write_pass_leaves_the_track_in_latch() {
    let (mut app, kick, sec) = kick_ride("write");
    let fader = app.engine.session().track(kick).unwrap().mixer.volume_db;
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 80); // to 5 s
    let stop = stop_pass(&mut app);
    assert!((kick_volume(&app, stop) - fader).abs() < 1e-3, "a point at the stop point holds the fader");
    assert!((kick_volume(&app, 3 * sec) - fader).abs() < 1e-3, "flat up to it");
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
}

/// Switched off in a second round over the same place, a Write lane goes back to what the first round wrote there.
#[test]
fn a_write_lane_switched_off_in_the_second_round_keeps_the_first_ones_ride() {
    for frames in [0, 10] {
        let (mut app, kick, sec) = kick_ride("write");
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": sec, "end": 3 * sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 60);
        let off = app.engine.transport.position;
        app.run("automation.enable", json!({"param": "volume", "value": false})).unwrap();
        play_frames(&mut app, frames);
        stop_pass(&mut app);
        let levels: Vec<f32> = (0..20).map(|i| kick_volume(&app, off + 1 + i * sec / 40)).collect();
        assert!(levels.iter().all(|db| (db + 30.0).abs() < 0.1), "{frames} frames later: {levels:?}");
    }
}

/// Only Touch and Latch step back to the old curve there.
#[test]
fn a_write_pass_holds_its_last_level_behind_the_stop() {
    let (mut app, kick, sec) = kick_ride("write");
    let fader = app.engine.session().track(kick).unwrap().mixer.volume_db;
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 80); // to 5 s
    let stop = stop_pass(&mut app);
    let after = kick_volume(&app, stop + sec / 100);
    assert!((after - fader).abs() < 0.1, "{after} instead of {fader}");
}

/// Looping in Latch: each round writes only where it is touched; at the loop end the curve steps back
/// to what was there, and the latched value is not carried across the wrap.
#[test]
fn a_looped_latch_pass_ends_each_round_at_the_loop_end() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 6 * sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20); // round 1, 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    play_frames(&mut app, 98); // round 2, 4 s
    grab_fader(&mut app, kick, -5.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    play_frames(&mut app, 58); // round 3, 3 s
    stop_pass(&mut app);
    assert!((kick_volume(&app, 7 * sec / 2) - -30.0).abs() < 0.5, "round 1 is kept before round 2's touch");
    assert!((kick_volume(&app, 11 * sec / 2) - -5.0).abs() < 0.5, "round 2 overwrites round 1 from its touch to the loop end");
    let past_end = kick_volume(&app, 6 * sec + sec / 10);
    assert!((past_end - -10.0).abs() < 0.5, "past the loop end the old curve plays ({past_end})");
    let before_touch = kick_volume(&app, 5 * sec / 2);
    assert!((before_touch - -10.0).abs() < 0.5, "a round doesn't write before it is touched ({before_touch})");
}

/// Looping in Touch with the fader held across the wrap: nothing is written in the new round until
/// the fader is grabbed again.
#[test]
fn a_touch_held_across_the_loop_wrap_writes_nothing_after_it() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 6 * sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 60); // round 1, 5 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 40); // held into round 2, 3 s
    let_go(&mut app);
    play_frames(&mut app, 40); // 5 s
    stop_pass(&mut app);
    assert!((kick_volume(&app, 11 * sec / 2) - -30.0).abs() < 0.5, "round 1 is written while held");
    let after_wrap = kick_volume(&app, 5 * sec / 2);
    assert!((after_wrap - -10.0).abs() < 0.5, "nothing is written after the wrap while still held ({after_wrap})");
    let past_end = kick_volume(&app, 6 * sec + sec / 10);
    assert!((past_end - -10.0).abs() < 0.5, "past the loop end the old curve plays ({past_end})");
}

/// A lane with no points plays the fader level; a pass that writes into it keeps that level before
/// its first written point instead of the written value.
#[test]
fn a_pass_into_an_empty_lane_keeps_the_fader_level_before_it() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("automation.clear", json!({"track": "Kick", "param": "volume"})).unwrap();
    app.run("mix.volume", json!({"track": kick.0, "db": -10.0})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 4);
    let_go(&mut app);
    play_frames(&mut app, 36);
    stop_pass(&mut app);
    let before = kick_volume(&app, 2 * sec);
    assert!((before - -10.0).abs() < 0.5, "before the first written point the fader level plays ({before})");
}

/// Next Marker during a pass ends the ride there, in its own undo step, and says where it went.
#[test]
fn a_marker_jump_during_a_latch_pass_keeps_the_ride_before_it_whole() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("markers.add", json!({"at": 9 * sec, "name": "Verse"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 4);
    let_go(&mut app);
    play_frames(&mut app, 16); // latched to 4 s
    let left = app.engine.transport.position;
    app.run("markers.next", json!({})).unwrap();
    assert!(app.ui.status.contains("Verse"), "{}", app.ui.status);
    play_frames(&mut app, 20);
    assert!(app.engine.transport.position > 9 * sec, "playback goes on from the marker");
    stop_pass(&mut app);
    app.run("edit.undo", json!({})).unwrap();
    let ride = kick_volume(&app, left - sec / 10);
    assert!((ride - -30.0).abs() < 0.5, "one undo leaves the first ride ({ride})");
    let after = kick_volume(&app, left + sec / 10);
    assert!((after - -10.0).abs() < 0.5, "and where it ended, the old curve ({after})");
    app.run("edit.undo", json!({})).unwrap();
    let gone = kick_volume(&app, left - sec / 10);
    assert!((gone - -10.0).abs() < 0.5, "the next undo takes the whole first ride ({gone})");
    app.run("edit.select", json!({"start": 1000 * sec, "end": 1000 * sec})).unwrap();
    app.run("markers.next", json!({})).unwrap();
    assert_eq!(app.ui.status, "No next marker");
}

/// Stop and Next Marker in one frame: playback is about to stop, so the marker is brought into view.
#[test]
fn a_marker_step_right_after_stop_shows_the_marker() {
    for (scrolling, stop) in [("after_playback", "transport.stop"), ("none", "transport.stop"), ("after_playback", "transport.toggle")] {
        let (mut app, _, sec) = kick_ride("latch");
        app.run("markers.add", json!({"at": 900 * sec, "name": "Far"})).unwrap();
        app.run("transport.locate", json!({"at": 800 * sec})).unwrap();
        app.run("view.scroll", json!({"to": 0})).unwrap();
        app.engine.session_mut().edit.scrolling = scrolling.into();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 4);
        app.run("view.scroll", json!({"to": 0})).unwrap();
        app.run(stop, json!({})).unwrap();
        app.run("markers.next", json!({})).unwrap();
        play_frames(&mut app, 2);
        assert!(!app.is_playing());
        let zoom = &app.engine.session().edit.zoom;
        let x = (900 * sec - zoom.scroll) as f64 / zoom.samples_per_px;
        assert!((0.0..2_000.0).contains(&x), "{scrolling}, {stop}: the marker is in view ({x})");
    }
}

/// Stop and a jump to anything but a marker, or a click on one, in one frame: the view stays where it is.
#[test]
fn only_a_marker_step_scrolls_right_after_stop() {
    for jump in ["play_timeline", "click"] {
        let (mut app, _, sec) = kick_ride("latch");
        app.run("markers.add", json!({"at": 900 * sec, "name": "Far"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 900 * sec, "end": 910 * sec})).unwrap();
        app.engine.session_mut().edit.scrolling = "none".into();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 4);
        app.run("view.scroll", json!({"to": 0})).unwrap();
        app.run("transport.stop", json!({})).unwrap();
        if jump == "click" {
            app.recall_clicked_marker(json!({"name": "Far"})).unwrap();
        } else {
            app.run("edit.play_timeline", json!({})).unwrap();
        }
        play_frames(&mut app, 2);
        assert_eq!(app.engine.session().edit.zoom.scroll, 0, "{jump}");
    }
}

/// A looped Latch pass is one undo step, even when a round with nothing touched lets the pointer-up
/// tick run in between.
#[test]
fn a_looped_latch_pass_touched_in_two_rounds_is_one_undo_step() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 6 * sec})).unwrap();
    let undo = app.engine.undo_history().len();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20); // round 1, 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    app.end_idle_merge();
    play_frames(&mut app, 70); // round 2, 2.5 s: the wrap ended round 1's latch
    app.end_idle_merge();
    grab_fader(&mut app, kick, -5.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    app.end_idle_merge();
    play_frames(&mut app, 10);
    stop_pass(&mut app);
    assert_eq!(app.engine.undo_history().len(), undo + 1, "the pass and its touches are one undo step");
}

/// With the selections unlinked and Insertion Follows Playback on, Undo of an automation pass goes back to the range it went
/// over, so Play plays that again. After an edit, or a locate since the pass, it leaves where playback stopped.
#[test]
fn undo_of_an_unlinked_pass_goes_back_to_the_range_that_was_played() {
    let range = |sec| soundcraft_time::Range::new(2 * sec, 6 * sec);
    // After each Undo: whether the timeline selection is back at the range, or still where Stop left it.
    for (steps, back) in [
        (&["ride", "play"][..], &[true][..]),
        (&["ride", "play", "rename", "play"], &[false, true]),
        (&["ride", "play", "rename", "ride", "play"], &[true, true, true]),
        // The fader still glides back when the playhead leaves, so the pass writes once more.
        (&["ride", "locate", "play"], &[false]),
        // Nothing was written, so the step undone is the edit before the pass.
        (&[], &[false]),
    ] {
        let (mut app, kick, sec) = kick_ride("touch");
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        app.run("edit.select", json!({"start": range(sec).start, "end": range(sec).end, "timeline": true})).unwrap();
        app.run("track.rename", json!({"track": "Snare", "name": "Rim"})).unwrap();
        let before = app.engine.undo_history().len();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 10);
        for step in steps {
            match *step {
                "ride" => {
                    grab_fader(&mut app, kick, -30.0);
                    play_frames(&mut app, 2);
                    let_go(&mut app);
                }
                "rename" => drop(app.run("track.rename", json!({"track": "Rim", "name": "Snare"})).unwrap()),
                "locate" => drop(app.run("transport.locate", json!({"at": 8 * sec})).unwrap()),
                _ => play_frames(&mut app, 10),
            }
        }
        let stopped = soundcraft_time::Range::point(stop_pass(&mut app));
        assert_eq!(app.engine.undo_history().len() - before, steps.iter().filter(|s| ["ride", "rename"].contains(s)).count(), "{steps:?}");
        let played = |app: &SoundApp| soundcraft_engine::playback_range(app.engine.session());
        assert_eq!(played(&app), stopped, "{steps:?}");
        for (i, back) in back.iter().enumerate() {
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(played(&app), if *back { range(sec) } else { stopped }, "{steps:?}, undo {}", i + 1);
        }
    }
}

/// Letting go in Touch and stopping before the next write still ends the lane at the stop point
/// and steps back to the old curve just after it.
#[test]
fn a_touch_released_right_before_stop_steps_back_at_stop() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 20); // held until 4 s
    let_go(&mut app);
    let stop = stop_pass(&mut app);
    assert!((kick_volume(&app, stop) - -30.0).abs() < 0.5, "the held value is written up to the stop point");
    let after = kick_volume(&app, stop + sec / 10);
    assert!((after - -10.0).abs() < 0.5, "just after the stop point the old curve plays again ({after})");
}

/// Stop during the glide back after a Touch release cuts the glide at the stop point: the old
/// curve plays just after it, not the rest of the glide.
#[test]
fn stop_during_a_touch_glide_cuts_it_at_the_stop_point() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 20); // held until 4 s
    let_go(&mut app);
    play_frames(&mut app, 2); // 0.1 s into the 0.25 s glide
    let stop = stop_pass(&mut app);
    let after = kick_volume(&app, stop + sec / 20);
    assert!((after - -10.0).abs() < 0.5, "just after the stop point the old curve plays, not the glide ({after})");
    assert!((kick_volume(&app, 12 * sec) - -5.0).abs() < 0.5, "the old curve further on is unchanged");
}

/// The loop end cuts a Touch glide still running there, like Stop does.
#[test]
fn the_loop_end_cuts_a_touch_glide_running_past_it() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 6 * sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 70); // round 1, 5.5 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 8); // held until 5.9 s
    let_go(&mut app);
    play_frames(&mut app, 20); // round 2, about 2.9 s
    stop_pass(&mut app);
    let past_end = kick_volume(&app, 6 * sec + sec / 20);
    assert!((past_end - -10.0).abs() < 0.5, "past the loop end the old curve plays, not the glide ({past_end})");
}

/// Stop and Play handled in the same batch of transport requests: the pass ends at the Stop, so a
/// Write track is in Latch for the pass the Play starts.
#[test]
fn stop_then_play_in_one_batch_ends_the_pass_at_the_stop() {
    let (mut app, kick, sec) = kick_ride("write");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    app.run("transport.stop", json!({})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    app.handle_transport(0.0);
    app.write_automation();
    assert!(app.is_playing());
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
}

/// Grabbing a Touch fader again during its glide back cuts the glide there: the sample before the
/// new ride keeps the glide's value, and the old curve the glide had replaced comes back past the
/// stop point.
#[test]
fn a_touch_fader_grabbed_again_during_its_glide_keeps_the_glide_and_the_old_curve() {
    let (mut app, kick, sec) = kick_ride("touch");
    // A notch inside the glide back from the release written at 4.05 s, which ends at 4.3 s.
    for (at, v) in [(sec * 424 / 100, -10.0), (sec * 426 / 100, -50.0), (sec * 428 / 100, -10.0)] {
        app.run("automation.set_point", json!({"track": "Kick", "at": at, "value": v})).unwrap();
    }
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 20); // held until 4 s
    let_go(&mut app);
    play_frames(&mut app, 2); // the release is written at 4.05 s; 4.1 s
    grab_fader(&mut app, kick, -20.0);
    play_frames(&mut app, 1); // the ride starts at 4.15 s, 0.1 s into the glide
    let regrab = app.engine.transport.position;
    play_frames(&mut app, 1); // 4.2 s
    stop_pass(&mut app);
    let before = kick_volume(&app, regrab - 1);
    assert!((before - -22.0).abs() < 0.5, "the sample before the new ride keeps the glide's value ({before})");
    let notch = kick_volume(&app, sec * 426 / 100);
    assert!((notch - -50.0).abs() < 0.5, "the old notch past the stop point plays again ({notch})");
    assert!((kick_volume(&app, sec * 424 / 100) - -10.0).abs() < 0.5);
}

/// A locate back during the glide after a Touch release ends the glide where the playhead left:
/// grabbing the fader again, or stopping, before the release point keeps the ride written before
/// the locate.
#[test]
fn a_locate_back_during_a_touch_glide_keeps_the_ride_before_it() {
    for regrab in [true, false] {
        let (mut app, kick, sec) = kick_ride("touch");
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 20); // held until 4 s
        let_go(&mut app);
        play_frames(&mut app, 2); // the release is written at 4.05 s, the glide ends at 4.3 s; 4.1 s
        app.run("transport.locate", json!({"at": sec * 205 / 100})).unwrap();
        play_frames(&mut app, 1);
        if regrab {
            grab_fader(&mut app, kick, -20.0);
            play_frames(&mut app, 1);
        }
        stop_pass(&mut app);
        let ride = kick_volume(&app, sec * 35 / 10);
        assert!((ride - -30.0).abs() < 0.5, "the ride before the locate stays (regrab {regrab}: {ride})");
        let past = kick_volume(&app, sec * 45 / 10);
        assert!((past - -10.0).abs() < 0.5, "past the glide the old curve plays (regrab {regrab}: {past})");
    }
}

/// Latch, then a locate back into the ride while playing, then Stop: the lane ended where the
/// playhead left and started afresh where it landed, so Stop steps back to this pass's own ride and
/// the ride stays flat around the stop point. The pass is two undo steps, one each side of the locate.
#[test]
fn a_latch_locate_back_into_the_ride_then_stop_keeps_the_ride_flat() {
    let (mut app, kick, sec) = kick_ride("latch");
    let before = app.engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap().points.clone();
    let steps = app.engine.undo_history().len();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    play_frames(&mut app, 38); // to 5 s
    let left = app.engine.transport.position;
    app.run("transport.locate", json!({"at": sec * 35 / 10})).unwrap();
    play_frames(&mut app, 10); // to 4 s
    let stop = stop_pass(&mut app);
    for at in [stop - sec / 10, stop, stop + 1, stop + sec / 10, sec * 45 / 10, left - sec / 10] {
        let v = kick_volume(&app, at);
        assert!((v - -30.0).abs() < 0.5, "the ride reads {v} at {at} (stop {stop}, left {left})");
    }
    let past = kick_volume(&app, left + sec / 10);
    assert!((past - -10.0).abs() < 0.5, "past where the playhead left, the old curve plays ({past})");
    assert!((kick_volume(&app, sec * 25 / 10) - -10.0).abs() < 0.5, "before the first touch the old curve plays");
    assert_eq!(app.engine.undo_history().len(), steps + 2, "one undo step each side of the locate");
    app.run("edit.undo", json!({})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    let after = app.engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap().points.clone();
    assert_eq!(after, before, "two undos put the curve back");
}

/// The points that close the ride where the playhead leaves belong to the undo step before the
/// locate: undoing only the step after it leaves the first part's ride ending in a step back, not
/// sloping into the old curve.
#[test]
fn undoing_the_step_after_a_locate_keeps_the_first_rides_ending() {
    for mode in ["latch", "touch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        let steps = app.engine.undo_history().len();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 40); // to 5 s
        if mode == "latch" {
            let_go(&mut app);
        }
        let left = app.engine.transport.position;
        app.run("transport.locate", json!({"at": sec * 7})).unwrap();
        play_frames(&mut app, 10); // the ride goes on from the new place, to 7.5 s
        let_go(&mut app);
        play_frames(&mut app, 2);
        stop_pass(&mut app);
        assert_eq!(app.engine.undo_history().len(), steps + 2, "{mode}: one undo step each side of the locate");
        app.run("edit.undo", json!({})).unwrap();
        let held = kick_volume(&app, left - 1);
        assert!((held - -30.0).abs() < 0.5, "{mode}: the first ride holds to where the playhead left ({held})");
        let back = kick_volume(&app, left);
        assert!((back - -10.0).abs() < 0.5, "{mode}: and steps back there, not into a slope ({back})");
    }
}

/// As for a locate: the points that close the ride where Fast Forward or a marker recall leaves it
/// are in the undo step before the move.
#[test]
fn undoing_the_step_after_a_move_keeps_the_first_rides_ending() {
    for (mode, recall) in [("latch", false), ("touch", false), ("latch", true), ("touch", true)] {
        let case = if recall { format!("{mode}, marker recall") } else { format!("{mode}, fast forward") };
        let (mut app, kick, sec) = kick_ride(mode);
        app.run("markers.add", json!({"number": 99, "at": sec * 7})).unwrap();
        let steps = app.engine.undo_history().len();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 40); // to 5 s
        if mode == "latch" {
            let_go(&mut app);
        }
        let left = app.engine.transport.position;
        if recall {
            app.run("markers.recall", json!({"number": 99})).unwrap();
        } else {
            app.run("transport.fast_forward", json!({"seconds": 2})).unwrap();
        }
        play_frames(&mut app, 10); // the ride goes on from the new place, to 7.5 s
        let_go(&mut app);
        play_frames(&mut app, 2);
        stop_pass(&mut app);
        assert_eq!(app.engine.undo_history().len(), steps + 2, "{case}: one undo step each side of the move");
        app.run("edit.undo", json!({})).unwrap();
        let (held, back) = (kick_volume(&app, left - 1), kick_volume(&app, left));
        assert!((held - -30.0).abs() < 0.5, "{case}: the first ride holds to where the playhead left ({held})");
        assert!((back - -10.0).abs() < 0.5, "{case}: and steps back there, not into a slope ({back})");
    }
}

/// Fast Forward ends a record pass and stops: a fader ride made during the pass ends where the
/// playhead left, and nothing is written over the stretch that was skipped.
#[test]
fn a_ride_ends_where_fast_forward_ends_the_record_pass() {
    for mode in ["latch", "touch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        app.engine.transport.recording = true;
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 40); // to 5 s
        let left = app.engine.transport.position;
        app.run("transport.fast_forward", json!({"seconds": 2})).unwrap();
        app.handle_transport(0.0);
        app.write_automation();
        assert!(!app.is_playing() && !app.engine.transport.recording, "{mode}: the pass ends and the transport stops");
        assert_eq!(app.position(), left + 2 * sec, "{mode}");
        let (held, skipped) = (kick_volume(&app, left - 1), kick_volume(&app, left + sec));
        assert!((held - -30.0).abs() < 0.5, "{mode}: the ride holds to where the playhead left ({held})");
        assert!((skipped - -10.0).abs() < 0.5, "{mode}: the skipped stretch keeps its curve ({skipped})");
    }
}

/// A locate right after a writing frame: the ride holds its value to the sample before the playhead
/// leaves and steps back there, instead of ramping back from the write before.
#[test]
fn a_locate_after_a_writing_frame_steps_back_instead_of_ramping() {
    for mode in ["latch", "touch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 20); // to 4 s, the last write at the playhead
        if mode == "latch" {
            let_go(&mut app);
        }
        let left = app.engine.transport.position;
        app.run("transport.locate", json!({"at": sec * 2})).unwrap();
        app.handle_transport(0.0);
        let held = kick_volume(&app, left - 1);
        assert!((held - -30.0).abs() < 0.5, "{mode}: the ride holds to the sample before the playhead left ({held})");
        let back = kick_volume(&app, left);
        assert!((back - -10.0).abs() < 0.5, "{mode}: the old curve plays where the playhead left ({back})");
    }
}

/// Latch, then a locate forward past material never played, then Stop: the skipped span keeps the
/// old curve, and the ride picks up again where the playhead landed.
#[test]
fn a_latch_locate_forward_leaves_the_skipped_span_on_the_old_curve() {
    let (mut app, kick, sec) = kick_ride("latch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    play_frames(&mut app, 18); // to 4 s
    let left = app.engine.transport.position;
    app.run("transport.locate", json!({"at": sec * 6})).unwrap();
    play_frames(&mut app, 20); // to 7 s
    let stop = stop_pass(&mut app);
    assert!((kick_volume(&app, left - sec / 10) - -30.0).abs() < 0.5, "the ride before the locate stays");
    for at in [left + sec / 10, sec * 5, sec * 6 - sec / 10] {
        let v = kick_volume(&app, at);
        assert!((v - -10.0).abs() < 0.5, "the span skipped by the locate keeps the old curve ({v} at {at})");
    }
    assert!((kick_volume(&app, sec * 65 / 10) - -30.0).abs() < 0.5, "the latched value is written again from where it landed");
    let past = kick_volume(&app, stop + sec / 10);
    assert!((past - -10.0).abs() < 0.5, "past the stop point the old curve plays ({past})");
}

/// Touch held through a locate back: the ride ends where the playhead left and starts afresh where
/// it landed, so letting go later glides back to this pass's own ride, not to the curve before it.
/// Write keeps writing through a locate and still becomes Latch at Stop.
#[test]
fn a_locate_back_while_touch_is_held_or_in_write_keeps_the_ride() {
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, kick, -30.0);
    play_frames(&mut app, 40); // held to 5 s
    let left = app.engine.transport.position;
    app.run("transport.locate", json!({"at": sec * 35 / 10})).unwrap();
    play_frames(&mut app, 10); // still held, to 4 s
    let_go(&mut app);
    play_frames(&mut app, 12); // to 4.6 s
    stop_pass(&mut app);
    for at in [sec * 32 / 10, sec * 38 / 10, sec * 41 / 10, sec * 44 / 10, left - sec / 10] {
        let v = kick_volume(&app, at);
        assert!((v - -30.0).abs() < 0.5, "touch: the ride reads {v} at {at}");
    }
    assert!((kick_volume(&app, left + sec / 10) - -10.0).abs() < 0.5, "touch: past where the playhead left the old curve plays");

    let (mut app, kick, sec) = kick_ride("write");
    let fader = app.engine.session().track(kick).unwrap().mixer.volume_db;
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.run("transport.locate", json!({"at": sec * 2})).unwrap();
    play_frames(&mut app, 10); // to 2.5 s
    stop_pass(&mut app);
    for at in [sec * 3 / 2, sec * 9 / 4, sec * 29 / 10] {
        let v = kick_volume(&app, at);
        assert!((v - fader).abs() < 1e-3, "write: {v} at {at} instead of the fader's {fader}");
    }
    assert_eq!(app.engine.session().track(kick).unwrap().mixer.automation_mode, soundcraft_model::AutomationMode::Latch);
}

/// While another track writes automation, everything until Stop is one undo step, but each drag of a grouped fader still
/// starts from where the group is.
#[test]
fn a_grouped_fader_waits_at_the_end_for_one_drag_only_during_a_pass() {
    let (mut app, kick, _) = kick_ride("read");
    app.run("track.group", json!({"tracks": ["Kick", "Bass"], "attributes": ["volume"]})).unwrap();
    app.engine.session_mut().tracks.iter_mut().find(|t| t.name == "Bass").unwrap().mixer.volume_db = 0.0;
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "write"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 2);
    let bass = |app: &SoundApp| app.engine.session().track_by_name("Bass").unwrap().mixer.volume_db;
    // The Kick follows its automation again after each drag, so each one moves the Bass up.
    for _ in 0..2 {
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, kick, -10.0, 10.0);
        play_frames(&mut app, 1);
        let_go(&mut app);
        app.end_idle_merge();
    }
    assert_eq!(bass(&app), 12.0);
    let on_screen = crate::mix_window::mixer_display_volume_db(&app, app.engine.session().track(kick).unwrap(), kick);
    app.pointer_down = true;
    crate::mix_window::move_track_fader(&mut app, kick, on_screen, on_screen - 10.0);
    assert!((bass(&app) - 2.0).abs() < 0.01, "10 dB down from the top, not {}", bass(&app));
}

/// Writing on from another place, after a locate or a loop wrap, leaves what plays before that place
/// as it was: nobody heard it, and nothing was written over it.
#[test]
fn a_write_pass_leaves_the_curve_before_a_landing_point_alone() {
    for jump_to in [1, 12] {
        let (mut app, _, sec) = kick_ride("write");
        app.run("transport.locate", json!({"at": 3 * sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 5 s
        let skipped = [sec / 2, sec * 9 / 10, 10 * sec, sec * 119 / 10];
        let before = skipped.map(|at| kick_volume(&app, at));
        app.run("transport.locate", json!({"at": jump_to * sec})).unwrap();
        play_frames(&mut app, 20);
        stop_pass(&mut app);
        for (at, was) in skipped.into_iter().zip(before).filter(|(at, _)| *at < jump_to * sec) {
            let v = kick_volume(&app, at);
            assert!((v - was).abs() < 0.1, "a locate to {jump_to} s: {v} at {at} instead of {was}");
        }
    }

    // Switched to Write in the middle of a round: the next one starts before anything it wrote.
    let (mut app, _, sec) = kick_ride("read");
    app.run("options.loop_playback", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 2 * sec, "end": 6 * sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
    play_frames(&mut app, 80); // past the wrap, 1 s into the second round
    // The lane goes on being written in the second round: a level changed without a fader gesture is recorded.
    app.run("mix.volume", json!({"track": "Kick", "db": -3.0})).unwrap();
    play_frames(&mut app, 20);
    stop_pass(&mut app);
    let v = kick_volume(&app, sec * 19 / 10);
    assert!((v - -10.0).abs() < 0.1, "a loop wrap: {v} before the loop instead of -10 dB");
    let v = kick_volume(&app, sec * 7 / 2);
    assert!((v - -3.0).abs() < 0.1, "a loop wrap: {v} written in the second round instead of -3 dB");
}

/// Latch on a fader and a send of one track, then a locate back and Stop: both lanes keep their
/// ride flat around the stop point.
#[test]
fn a_latch_locate_back_keeps_the_fader_and_send_rides_flat() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    grab_fader(&mut app, lead, -30.0);
    play_frames(&mut app, 2);
    let_go(&mut app);
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -20.0}), &format!("send:{}:0", lead.0)).unwrap();
    play_frames(&mut app, 2);
    let_go(&mut app);
    play_frames(&mut app, 36); // to 5 s
    app.run("transport.locate", json!({"at": sec * 35 / 10})).unwrap();
    play_frames(&mut app, 10); // to 4 s
    let stop = stop_pass(&mut app);
    let lane = |p: &AutoParam, at| app.engine.session().track(lead).unwrap().lane(p).unwrap().value_at(at, 0.0);
    for at in [stop, stop + 1, stop + sec / 10, sec * 45 / 10] {
        assert!((lane(&AutoParam::Volume, at) - -30.0).abs() < 0.5, "the fader ride at {at} reads {}", lane(&AutoParam::Volume, at));
        assert!((lane(&AutoParam::SendLevel(0), at) - -20.0).abs() < 0.5, "the send ride at {at} reads {}", lane(&AutoParam::SendLevel(0), at));
    }
}

/// A send taken out during a pass takes its lane along, and Stop writes nothing more for it: a point there would be
/// a curve for whatever send comes into the slot next.
#[test]
fn stop_after_a_send_was_removed_in_the_pass_writes_no_lane_for_it() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "touch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -20.0}), &format!("send:{}:0", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    play_frames(&mut app, 1); // the glide back is running
    app.run("mix.send_remove", json!({"track": "Lead", "slot": 0})).unwrap();
    stop_pass(&mut app);
    let lane = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).cloned();
    assert!(lane.is_none_or(|l| l.points.is_empty()), "nothing of the pass is left for the emptied slot");
}

/// A send that comes into the slot of one taken out during the pass is not the one that was ridden: Stop writes
/// nothing for it, neither from the Touch glide the removed send had running nor from the Latch touch it held, whether
/// or not a write came between the removal and the new send.
#[test]
fn stop_after_a_send_was_replaced_in_the_pass_writes_no_lane_for_the_new_one() {
    use soundcraft_model::AutoParam;
    for (mode, tick_between) in [("touch", true), ("latch", true), ("touch", false), ("latch", false)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let lead = app.engine.session().track_by_name("Lead").unwrap().id;
        let sec = i64::from(app.engine.session().sample_rate.hz());
        let bus = app.engine.session().busses[0].name.clone();
        app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": mode})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        app.pointer_down = true;
        app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
        app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -20.0}), &format!("send:{}:0", lead.0)).unwrap();
        play_frames(&mut app, 4);
        let_go(&mut app);
        play_frames(&mut app, 1); // Touch: the glide back is running
        app.run("mix.send_remove", json!({"track": "Lead", "slot": 0})).unwrap();
        if tick_between {
            play_frames(&mut app, 1);
        }
        app.run("mix.send", json!({"track": "Lead", "slot": 0, "bus": bus, "level_db": -6.0})).unwrap();
        play_frames(&mut app, 2);
        stop_pass(&mut app);
        let lane = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).cloned();
        assert!(
            lane.is_none_or(|l| l.points.is_empty()),
            "{mode}, a write between: {tick_between}: nothing of the removed send's pass is written for the new one"
        );
    }
}

/// A send dragged onto a used slot (the slot is never empty) is another send there: Stop writes nothing of the ride
/// the replaced one had over the automation the moved send brought along.
#[test]
fn stop_after_a_send_was_moved_onto_a_ridden_one_writes_nothing_for_the_replaced_ride() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    let bus = app.engine.session().busses[0].name.clone();
    app.run("mix.send", json!({"track": "Lead", "slot": 1, "bus": bus, "level_db": -6.0})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 1 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 1, "db": -20.0}), &format!("send:{}:1", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    app.run("mix.send_transfer", json!({"track": "Lead", "slot": 0, "to_slot": 1})).unwrap();
    play_frames(&mut app, 2);
    stop_pass(&mut app);
    let lane = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(1)).cloned();
    assert!(lane.is_none_or(|l| l.points.is_empty()), "the ride of the send it replaced is not written over what the moved send brought");
}

/// The player gets the automation that the moved send brought along as it is, at once, and not cut off where the ride of
/// the send it replaced was.
#[test]
fn a_send_moved_onto_a_ridden_one_is_played_by_its_own_automation() {
    use soundcraft_model::{AutoParam, AutomationPoint};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    let bus = app.engine.session().busses[0].name.clone();
    app.run("mix.send", json!({"track": "Lead", "slot": 1, "bus": bus, "level_db": -6.0})).unwrap();
    let curve: Vec<_> = (0..10).map(|i| AutomationPoint { at: i * sec, value: -10.0 - i as f32 }).collect();
    app.engine.session_mut().track_mut(lead).unwrap().lane_mut(&AutoParam::SendLevel(0)).points.clone_from(&curve);
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40);
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 1 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 1, "db": -20.0}), &format!("send:{}:1", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    app.run("mix.send_transfer", json!({"track": "Lead", "slot": 0, "to_slot": 1})).unwrap();
    let played = app.session_to_play();
    let points = |s: &soundcraft_model::Session| s.track(lead).unwrap().lane(&AutoParam::SendLevel(1)).map(|l| l.points.clone());
    assert_eq!(points(app.engine.session()), Some(curve.clone()), "the send brought its automation along");
    assert_eq!(points(&played), Some(curve), "and plays it");
}

/// A send put into a slot during the pass, then ridden, plays the level it was set to before the ride and steps back to it
/// at Stop, not the ridden level.
#[test]
fn a_send_added_during_the_pass_keeps_its_own_level_before_and_after_its_ride() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    let bus = app.engine.session().busses[0].name.clone();
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.run("mix.send", json!({"track": "Lead", "slot": 1, "bus": bus, "level_db": -6.0})).unwrap();
    play_frames(&mut app, 2);
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 1 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 1, "db": -20.0}), &format!("send:{}:1", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    play_frames(&mut app, 2);
    let stop = stop_pass(&mut app);
    let value = |at| app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(1)).map(|l| l.value_at(at, 0.0));
    let (before, after) = (value(2 * sec), value(stop + sec / 10));
    assert!(before.is_some_and(|v| (v - -6.0).abs() < 0.5), "before the ride the level it was set to plays ({before:?})");
    assert!(after.is_some_and(|v| (v - -6.0).abs() < 0.5), "after the stop point it plays that level again ({after:?})");
}

/// Another send taking the slot of a ridden one, by a drag onto it or by a removal and a new send, does not end the
/// ride for good: Undo brings the ridden send back, and the pass goes on with it, so Stop steps its ride back.
#[test]
fn stop_after_undoing_another_send_taking_the_slot_of_a_ridden_one_steps_its_ride_back() {
    use soundcraft_model::AutoParam;
    for drag in [true, false] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let lead = app.engine.session().track_by_name("Lead").unwrap().id;
        let sec = i64::from(app.engine.session().sample_rate.hz());
        let bus = app.engine.session().busses[0].name.clone();
        app.run("mix.send", json!({"track": "Lead", "slot": 1, "bus": bus, "level_db": -6.0})).unwrap();
        let start = app.engine.session().track(lead).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
        app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        app.pointer_down = true;
        app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
        app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -33.0}), &format!("send:{}:0", lead.0)).unwrap();
        play_frames(&mut app, 4);
        let_go(&mut app);
        let steps = if drag {
            app.run("mix.send_transfer", json!({"track": "Lead", "slot": 1, "to_slot": 0})).unwrap();
            1
        } else {
            app.run("mix.send_remove", json!({"track": "Lead", "slot": 0})).unwrap();
            app.run("mix.send", json!({"track": "Lead", "slot": 0, "bus": bus})).unwrap();
            2
        };
        play_frames(&mut app, 2);
        for _ in 0..steps {
            assert!(app.engine.undo());
        }
        assert_eq!(app.engine.session().track(lead).unwrap().mixer.sends[0].as_ref().map(|s| s.level_db), Some(-33.0), "the send is back");
        play_frames(&mut app, 2);
        let stop = stop_pass(&mut app);
        let after = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).map(|l| l.value_at(stop + sec / 10, 0.0));
        assert!(
            after.is_some_and(|v| (v - start).abs() < 0.5),
            "drag: {drag}: the level it had plays again after the stop point ({after:?}, was {start})"
        );
    }
}

/// The send put back by Undo goes on from the last write step, as before it was set aside: the automation it has between
/// where its ride was set aside and the Undo is not a jump of a plugin's delay, and stays.
#[test]
fn undoing_another_send_taking_the_slot_of_a_ridden_one_keeps_its_automation_in_between() {
    use soundcraft_model::{AutoParam, AutomationPoint};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    let bus = app.engine.session().busses[0].name.clone();
    app.run("mix.send", json!({"track": "Lead", "slot": 1, "bus": bus, "level_db": -6.0})).unwrap();
    let curve: Vec<_> = (0..100).map(|i| AutomationPoint { at: i * sec / 10, value: -10.0 - i as f32 / 10.0 }).collect();
    app.engine.session_mut().track_mut(lead).unwrap().lane_mut(&AutoParam::SendLevel(0)).points.clone_from(&curve);
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -33.0}), &format!("send:{}:0", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    app.run("mix.send_transfer", json!({"track": "Lead", "slot": 1, "to_slot": 0})).unwrap();
    let set_aside = app.engine.transport.position;
    // Several write steps with the other send in the slot.
    play_frames(&mut app, 20);
    let undone = app.engine.transport.position;
    assert!(undone > set_aside + sec / 2, "the pass went on for a while");
    assert!(app.engine.undo());
    play_frames(&mut app, 2);
    stop_pass(&mut app);
    let lane = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).cloned().unwrap();
    let kept = |p: &&AutomationPoint| p.at > set_aside + sec / 5 && p.at < undone - sec / 5;
    let (before, after): (Vec<_>, Vec<_>) = (curve.iter().filter(kept).collect(), lane.points.iter().filter(kept).collect());
    assert!(!before.is_empty());
    assert_eq!(after, before, "the points between the set-aside and the Undo are still the ones it had");
}

/// Undo of a removal brings the send back, and the pass goes on with it: Stop steps its ride back to the curve it had.
#[test]
fn stop_after_undoing_the_removal_of_a_ridden_send_steps_its_ride_back() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let lead = app.engine.session().track_by_name("Lead").unwrap().id;
    let sec = i64::from(app.engine.session().sample_rate.hz());
    let start = app.engine.session().track(lead).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
    app.run("mix.automation_mode", json!({"tracks": ["Lead"], "mode": "latch"})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40); // to 3 s
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::SendFader { track: lead, slot: 0 });
    app.engine.execute_merged("mix.send_level", &json!({"track": lead.0, "slot": 0, "db": -33.0}), &format!("send:{}:0", lead.0)).unwrap();
    play_frames(&mut app, 4);
    let_go(&mut app);
    app.run("mix.send_remove", json!({"track": "Lead", "slot": 0})).unwrap();
    play_frames(&mut app, 1);
    assert!(app.engine.undo());
    assert!(app.engine.session().track(lead).unwrap().mixer.sends[0].is_some(), "the send is back");
    play_frames(&mut app, 1);
    let stop = stop_pass(&mut app);
    let after = app.engine.session().track(lead).unwrap().lane(&AutoParam::SendLevel(0)).map(|l| l.value_at(stop + sec / 10, 0.0));
    assert!(after.is_some_and(|v| (v - start).abs() < 0.5), "just after the stop point the level it had plays again ({after:?}, was {start})");
}

/// Play Edit while playing starts over like a locate: a Touch glide still running is cut where the
/// playhead leaves, and a Latch lane ends there.
#[test]
fn play_selection_while_playing_ends_the_lanes_where_the_playhead_leaves() {
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        grab_fader(&mut app, kick, -30.0);
        play_frames(&mut app, 20); // held until 4 s
        let_go(&mut app);
        play_frames(&mut app, 2); // 4.1 s; a Touch glide runs to 4.3 s
        let left = app.engine.transport.position;
        app.run("edit.select", json!({"tracks": ["Kick"], "start": sec * 2, "end": sec * 2})).unwrap();
        app.run("transport.play_selection", json!({})).unwrap();
        play_frames(&mut app, 4); // to 2.2 s
        stop_pass(&mut app);
        assert!((kick_volume(&app, sec * 35 / 10) - -30.0).abs() < 0.5, "{mode}: the ride before Play Edit stays");
        let past = kick_volume(&app, left + sec / 20);
        assert!((past - -10.0).abs() < 0.5, "{mode}: just past where the playhead left the old curve plays ({past})");
    }
}

/// #2230: an edit in one member's plugin window links to the group, as one undo step per gesture.
/// The members' windows then report the linked value back; that echo must not link again.
#[test]
fn plugin_window_edits_link_to_the_group_without_echoing_back() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    // A pause of the test process must not expire the echoes this test expects.
    app.advance_test_clock(std::time::Duration::ZERO);
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    for t in [kick, snare] {
        app.run("mix.insert", json!({"track": t.0, "slot": 1, "plugin": "gain"})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["insert_b_controls"]})).unwrap();
    let gain =
        |app: &SoundApp, t: soundcraft_model::TrackId| app.engine.session().track(t).unwrap().mixer.inserts[1].as_ref().unwrap().params["gain"];
    let undo = app.engine.undo_history().len();

    // One gesture on Kick's editor: two reports, merged into one undo step, both linked to Snare.
    app.store_editor_changes(vec![(kick, 1, "gain".into(), -3.0)], Vec::new());
    app.store_editor_changes(vec![(kick, 1, "gain".into(), -6.0)], Vec::new());
    assert_eq!(gain(&app, snare), -6.0, "the linked member follows the editor");
    assert_eq!(app.engine.undo_history().len(), undo + 1, "one gesture is one undo step");

    // Snare's editor echoes what the link gave it, slightly rounded by the plugin: nothing changes.
    let revision = app.engine.revision;
    app.store_editor_changes(vec![(snare, 1, "gain".into(), -6.000_01), (kick, 1, "gain".into(), -6.0)], Vec::new());
    assert_eq!(app.engine.revision, revision, "an echo of a link is not a new edit");
    assert_eq!(gain(&app, kick), -6.0);

    // A real edit on Snare's editor links back to Kick.
    app.store_editor_changes(vec![(snare, 1, "gain".into(), -2.0)], Vec::new());
    assert_eq!(gain(&app, kick), -2.0);
}

/// Kick and Snare with a Gain plugin in insert B, grouped to link its controls, on a test clock.
pub(crate) fn linked_gain_pair() -> (SoundApp, TrackId, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.advance_test_clock(std::time::Duration::ZERO);
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    for t in [kick, snare] {
        app.run("mix.insert", json!({"track": t.0, "slot": 1, "plugin": "gain"})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["insert_b_controls"]})).unwrap();
    // Editors that show the values they are given, as VST3 editors do.
    app.editor_corrections = Some(Vec::new());
    (app, kick, snare)
}

pub(crate) fn linked_gain(app: &SoundApp, t: TrackId) -> f32 {
    app.engine.session().track(t).unwrap().mixer.inserts[1].as_ref().unwrap().params["gain"]
}

/// An editor report about insert B's gain on `t`.
pub(crate) fn gain_report(app: &mut SoundApp, t: TrackId, value: f32) {
    app.store_editor_changes(vec![(t, 1, "gain".into(), value)], Vec::new());
}

/// Snare's editor reports the older of two linked values after the newer one was linked: that is
/// a late echo, and must not undo the newer edit.
#[test]
fn a_late_echo_of_an_older_link_does_not_override_a_newer_edit() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -3.0);
    gain_report(&mut app, kick, -6.0);
    gain_report(&mut app, snare, -3.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0));
    gain_report(&mut app, snare, -6.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0));
}

/// Snare's editor reports the newer linked value first and the older one late, out of order: the
/// late report is still an echo and must not take the pair back to the older value.
#[test]
fn an_out_of_order_echo_does_not_override_a_newer_edit() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -3.0);
    gain_report(&mut app, kick, -6.0);
    gain_report(&mut app, snare, -6.0);
    gain_report(&mut app, snare, -3.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0));
    // Snare's editor is shown the value the session kept, not left at the late one.
    assert_eq!(app.editor_corrections.as_ref().and_then(|c| c.last()), Some(&(snare, 1, "gain".to_string(), -6.0)));
}

/// An edit in one member's editor is shown in the other members' open editors too: setting a
/// plugin's value doesn't reach a VST3 editor's controls by itself.
#[test]
fn a_linked_edit_is_shown_in_the_siblings_editors() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -3.0);
    assert_eq!(app.editor_corrections.as_deref(), Some(&[(snare, 1, "gain".to_string(), -3.0)][..]), "only Snare's editor is told");
    // Its editor then reports the value back: an echo, which links nothing more.
    let revision = app.engine.revision;
    gain_report(&mut app, snare, -3.0);
    assert_eq!(app.engine.revision, revision);
}

#[test]
fn panel_edits_show_only_the_value_the_command_accepted() {
    let (mut app, kick, snare) = linked_gain_pair();
    assert!(app.edit_insert_param(kick, 1, "unknown", 1.0, "drag", true).is_none());
    assert!(app.editor_corrections.as_ref().unwrap().is_empty());
    let requested = 1000.0;
    app.edit_insert_param(kick, 1, "gain", requested, "drag", true).unwrap();
    let held = linked_gain(&app, kick);
    assert!(held < requested);
    for t in [kick, snare] {
        assert!(app.editor_corrections.as_ref().unwrap().contains(&(t, 1, "gain".into(), held)));
    }
}

#[test]
fn a_source_editor_can_revisit_a_recent_panel_value() {
    let (mut app, kick, snare) = linked_gain_pair();
    for value in [-3.0, -6.0] {
        app.edit_insert_param(kick, 1, "gain", value, "drag", true).unwrap();
    }
    // The same report is a late link on Snare, but a new edit on Kick.
    gain_report(&mut app, snare, -3.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0));
    gain_report(&mut app, kick, -3.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-3.0, -3.0));
    assert_eq!(app.editor_corrections.as_ref().unwrap().last(), Some(&(snare, 1, "gain".into(), -3.0)));
}

#[test]
fn a_queued_edit_reaches_the_source_again_after_a_panel_change() {
    let (mut app, kick, snare) = linked_gain_pair();
    let queued = (kick, 1, "gain".into(), -3.0);
    app.edit_insert_param(kick, 1, "gain", -6.0, "drag", true).unwrap();
    app.editor_corrections.as_mut().unwrap().clear();
    app.store_editor_changes(vec![queued], Vec::new());
    for track in [kick, snare] {
        assert_eq!(linked_gain(&app, track), -3.0);
        assert!(app.editor_corrections.as_ref().unwrap().contains(&(track, 1, "gain".into(), -3.0)));
    }

    // Even an empty poll drains the queue. Later edits only need to reach the sibling.
    app.edit_insert_param(kick, 1, "gain", -6.0, "drag", true).unwrap();
    app.store_editor_changes(Vec::new(), Vec::new());
    app.editor_corrections.as_mut().unwrap().clear();
    gain_report(&mut app, kick, -3.0);
    assert_eq!(app.editor_corrections.as_deref(), Some(&[(snare, 1, "gain".to_string(), -3.0)][..]));
}

#[test]
fn a_panel_scrub_and_its_cancel_reach_each_linked_editor() {
    check_panel_scrub_cancel(false);
}

#[test]
fn cancelling_after_the_merge_ended_shows_what_the_engine_accepted() {
    check_panel_scrub_cancel(true);
}

fn check_panel_scrub_cancel(end_merge: bool) {
    use egui::{Event, Key, Modifiers, accesskit::Role, vec2};
    use egui_kittest::kittest::Queryable;

    let (mut app, kick, snare) = linked_gain_pair();
    // The group links changes, but its members needn't start with the same gain.
    app.engine.session_mut().track_mut(snare).unwrap().mixer.inserts[1].as_mut().unwrap().params.insert("gain".into(), -6.0);
    let before = (linked_gain(&app, kick), linked_gain(&app, snare));
    let steps = app.engine.undo_history().len();
    app.ui.plugin_windows = vec![(kick, 1)];
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let from = h.get_by_role_and_label(Role::SpinButton, "Gain").rect().center();
    h.event(Event::PointerMoved(from));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for i in 1..=6 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    let moved = linked_gain(h.state(), kick);
    assert_ne!(moved, before.0);
    assert_eq!(linked_gain(h.state(), snare), moved);
    let shown = h.state_mut().editor_corrections.as_mut().unwrap();
    for t in [kick, snare] {
        assert!(shown.contains(&(t, 1, "gain".into(), moved)));
    }
    shown.clear();
    if end_merge {
        // With no open step to roll back, the field sends a compensating edit instead.
        h.state_mut().engine.end_merge();
    }
    for pressed in [true, false] {
        h.event(Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    }
    h.run_steps(2);
    let to = from + vec2(36.0, 0.0);
    h.event(Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    let app = h.state_mut();
    let held = (linked_gain(app, kick), linked_gain(app, snare));
    if end_merge {
        assert_eq!(held.0, before.0);
    } else {
        assert_eq!(held, before);
        assert_eq!(app.engine.undo_history().len(), steps);
    }
    let shown = app.editor_corrections.as_ref().unwrap();
    assert!(shown.contains(&(kick, 1, "gain".into(), held.0)));
    assert!(shown.contains(&(snare, 1, "gain".into(), held.1)));
    // The scrub's last value arrives late, after Escape. It cannot relink the pair.
    let revision = app.engine.revision;
    gain_report(app, snare, moved);
    assert_eq!(app.engine.revision, revision);
    assert_eq!(app.editor_corrections.as_ref().unwrap().last(), Some(&(snare, 1, "gain".into(), held.1)));
}

/// An editor that can't be shown a value (CLAP) keeps what it reports, so a report the guard
/// would drop as an old echo is taken as the edit instead: the plugin and the session agree.
#[test]
fn an_editor_that_cannot_be_corrected_keeps_plugin_and_session_in_step() {
    let (mut app, kick, snare) = linked_gain_pair();
    app.editor_corrections = None;
    gain_report(&mut app, kick, -3.0);
    gain_report(&mut app, kick, -6.0);
    gain_report(&mut app, snare, -6.0);
    gain_report(&mut app, snare, -3.0);
    assert_eq!(linked_gain(&app, snare), -3.0, "the session holds what Snare's plugin reports");
    assert_eq!(linked_gain(&app, kick), -3.0, "and links it as an edit");
}

/// A plugin that rounds what it is given may echo the rounded value more than once.
#[test]
fn repeated_rounded_echoes_change_nothing() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -6.0);
    let revision = app.engine.revision;
    for _ in 0..3 {
        gain_report(&mut app, snare, -6.000_01);
    }
    assert_eq!(app.engine.revision, revision, "echoes are not edits");
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0));
}

/// After an exact echo and an undo, moving Snare back to the value the link gave it is a real edit.
#[test]
fn an_edit_back_to_an_echoed_value_after_undo_is_real() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -6.0);
    gain_report(&mut app, snare, -6.0);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (0.0, 0.0));
    // Past the moment in which the plugins still report what Undo just took back, but while the
    // link's echo would still be waited for.
    app.advance_test_clock(std::time::Duration::from_secs(1));
    gain_report(&mut app, snare, -6.0);
    assert_eq!((linked_gain(&app, kick), linked_gain(&app, snare)), (-6.0, -6.0), "the edit on Snare links to Kick");
}

/// With nothing pending, a small genuine move is an edit, however close to the held value.
#[test]
fn a_small_edit_with_nothing_pending_is_real() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, snare, -6.0);
    app.advance_test_clock(std::time::Duration::from_secs(5));
    gain_report(&mut app, kick, -6.000_01);
    assert_eq!(linked_gain(&app, snare), -6.000_01);
}

/// One link to more parameters than the echo store holds forgets only the oldest, not every pending echo.
#[test]
fn a_full_echo_store_drops_only_the_oldest() {
    let start = web_time::Instant::now();
    let mut echoes = crate::app::LinkEchoes::default();
    let key = |i: usize| (TrackId(1), i, "gain".to_string());
    let count = 400;
    for i in 0..count {
        echoes.record(key(i), 1.0, start + std::time::Duration::from_micros(i as u64));
    }
    assert!(!echoes.is_echo(&key(0), 1.0), "the oldest parameter's echo went");
    assert!(echoes.is_echo(&key(count - 1), 1.0), "the newest stays pending");
    let pending = (0..count).filter(|i| echoes.is_echo(&key(*i), 1.0)).count();
    assert!(pending > count / 2, "most echoes stay pending: {pending}");
}

/// A pending echo expires: long after the link, the same value from Snare's editor is an edit.
#[test]
fn a_pending_echo_expires() {
    let (mut app, kick, snare) = linked_gain_pair();
    gain_report(&mut app, kick, -6.0);
    app.advance_test_clock(std::time::Duration::from_secs(5));
    gain_report(&mut app, snare, -6.000_01);
    assert_eq!(linked_gain(&app, kick), -6.000_01, "a report long after the link is the user's edit");
}

/// A setting changed in a plugin's own editor, not yet taken by the session's (throttled) poll,
/// goes with the plugin when a command moves it, however the command came.
#[test]
fn a_moved_plugin_takes_the_edit_its_editor_had_not_yet_handed_over() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let mut e = soundcraft_engine::Engine::default();
    for name in ["Vox", "Gtr"] {
        e.execute("track.new", &json!({"count": 1, "name": name})).unwrap();
    }
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0}})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    let vox = app.engine.session().track_by_name("Vox").unwrap().id;
    let reports = Rc::new(RefCell::new(vec![(vox, 0, "threshold".to_string(), -12.0)]));
    let (latest, polls, captures) = (Rc::new(Cell::new(1u8)), Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
    app.editor_poll_fixture = Some(poll_fixture(&reports, &latest, &polls, &captures));
    app.editor_poll_due = false;
    app.run("mix.insert_transfer", json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b"})).unwrap();
    let gtr = app.engine.session().track_by_name("Gtr").unwrap();
    let threshold = gtr.mixer.inserts[1].as_ref().and_then(|i| i.params.get("threshold").copied());
    assert_eq!(threshold, Some(-12.0));
}

/// Undo right after a knob was turned in a plugin's own editor, before the (throttled) poll took it, takes back that
/// turn and not the step before it, and Redo turns the knob again.
#[test]
fn undo_takes_back_the_edit_a_plugin_editor_had_not_yet_handed_over() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0}})).unwrap();
    e.execute("mix.volume", &json!({"track": "Vox", "db": -3.0})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    let vox = app.engine.session().track_by_name("Vox").unwrap().id;
    let held = |app: &SoundApp| {
        let mixer = &app.engine.session().track(vox).unwrap().mixer;
        (mixer.inserts[0].as_ref().and_then(|i| i.params.get("threshold").copied()), mixer.volume_db)
    };
    let before = held(&app);
    let reports = Rc::new(RefCell::new(vec![(vox, 0, "threshold".to_string(), -12.0)]));
    let (latest, polls, captures) = (Rc::new(Cell::new(1u8)), Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
    app.editor_poll_fixture = Some(poll_fixture(&reports, &latest, &polls, &captures));
    app.editor_poll_due = false;
    app.run("edit.undo", json!({})).unwrap();
    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(held(&app), before, "only the knob went back");
    app.run("edit.redo", json!({})).unwrap();
    assert_eq!(held(&app), (Some(-12.0), before.1), "Redo is still there");
}

/// A window queued to open on a slot once the player has its new plugin opens only for that
/// plugin: an Undo, or another plugin given the slot, before it opens drops it.
#[test]
fn a_deferred_window_opens_only_for_the_plugin_it_was_queued_for() {
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox"})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    let vox = app.engine.session().track_by_name("Vox").unwrap().id;
    let pick = |app: &mut SoundApp, plugin: &str| {
        app.run("mix.insert", json!({"track": "Vox", "slot": "a", "plugin": plugin})).unwrap();
        app.defer_open((vox, 0), true, false);
    };
    pick(&mut app, "compressor");
    app.open_inserted();
    assert!(app.plugin_window_role((vox, 0)).is_some(), "unchanged, it opens");
    app.close_plugin_window((vox, 0));
    pick(&mut app, "chorus");
    app.run("edit.undo", json!({})).unwrap();
    app.open_inserted();
    assert!(app.plugin_window_role((vox, 0)).is_none(), "not after an Undo");
    pick(&mut app, "chorus");
    app.run("mix.insert", json!({"track": "Vox", "slot": "a", "plugin": "compressor"})).unwrap();
    app.open_inserted();
    assert!(app.plugin_window_role((vox, 0)).is_none(), "not for a plugin given the slot since");
}

#[test]
fn an_idle_main_window_keeps_a_bypass_gesture_one_undo_step() {
    // A drag in the separate Mix window: the main window's pointer is up all along.
    let mut app = bypass_app();
    app.ui.mix_separate = true;
    let steps = app.engine.undo_history().len();
    for slot in [0, 1] {
        bypass_then_logic(&mut app, slot);
    }
    assert_eq!(app.engine.undo_history().len(), steps + 1, "both slots are one undo step");
}

#[test]
fn an_idle_main_window_keeps_a_surround_panner_drag_one_undo_step() {
    let mut app = bypass_app();
    app.ui.mix_separate = true;
    let steps = app.engine.undo_history().len();
    for x in [0.1, 0.2] {
        app.engine.execute_merged("mix.surround_pan", &json!({"track": "One", "x": x}), "span:1").unwrap();
        let _ = egui::Context::default().run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
    }
    assert_eq!(app.engine.undo_history().len(), steps + 1);
}

#[test]
fn closing_the_separate_mix_window_ends_its_bypass_gestures_undo_step() {
    let mut app = bypass_app();
    app.ui.mix_separate = true;
    bypass_then_logic(&mut app, 0);
    // Closed (by a command) while its button was still down: that window draws no more passes.
    app.ui.mix_separate = false;
    let _ = egui::Context::default().run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
    assert_eq!(app.engine.merge_key(), None, "nothing later joins the gesture's undo step");
}

/// Track "One" with plugins in A and B.
fn bypass_app() -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "One"})).unwrap();
    for slot in [0, 1] {
        app.run("mix.insert", json!({"track": "One", "slot": slot, "plugin": "gain"})).unwrap();
    }
    app
}

/// Bypass a slot of "One" as a mouse gesture's step does, then run a logic pass with the main
/// window's pointer up.
fn bypass_then_logic(app: &mut SoundApp, slot: usize) {
    let one = app.engine.session().track_by_name("One").unwrap().id;
    app.engine.execute_merged("mix.insert_bypass", &json!({"track": one.0, "slot": slot}), "insert_bypass:7").unwrap();
    let _ = egui::Context::default().run_logic(&egui::RawInput::default(), |ctx| app.logic(ctx));
}

#[test]
fn a_cancelled_synthetic_release_is_no_bypass_click() {
    use egui_kittest::kittest::Queryable;
    let mut app = bypass_app();
    app.ui.window = crate::MainWindow::Mix;
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let a = h.get_by_label("Insert A for One").rect().center();
    let mods = egui::Modifiers { shift: true, ..egui::Modifiers::COMMAND };
    let button = |pressed| egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed, modifiers: mods };
    h.input_mut().events.extend([egui::Event::ModifiersChanged(mods), egui::Event::PointerMoved(a), button(true)]);
    h.run_steps(1);
    // The release reached this pass, and then its request ran out of time.
    h.input_mut().events.push(button(false));
    h.state_mut().cancel_synthetic_pointer = true;
    h.run_steps(1);
    let bypassed: Vec<bool> = h.state().engine.session().tracks[0].mixer.inserts[..2].iter().flatten().map(|i| i.bypass).collect();
    assert_eq!(bypassed, [false, false], "the cancelled release did not run the slot-and-below click");
}

/// The demo instrument already holds cutoff, so the editor value is stored with the state as one
/// undo step. The blob itself is not journaled, and nothing earlier is replaced.
fn held_param_history(history: &[String]) -> Vec<String> {
    let mut held = history.to_vec();
    held.push("Set Plugin Parameters".to_string());
    held
}

fn assert_held_parameter_undo(app: &SoundApp, held: &[String], undo: usize, journal: &std::collections::VecDeque<(String, serde_json::Value)>) {
    assert_eq!(app.engine.undo_history(), held, "a held parameter is one undo step with the state");
    assert_eq!(app.engine.undo_history().len(), undo);
    assert_eq!(&app.engine.journal, journal, "plugin-state blobs are not journaled");
}

/// Undo of a knob turned in a plugin's own window. A plugin still on the new value reports it once
/// more after Undo: that is no new edit, so the old value stays and Redo is still there. Its window
/// is shown the old value. A later turn is an edit again.
#[test]
fn undo_takes_back_a_knob_turned_in_the_plugins_window_and_redo_stays() {
    let (mut app, kick, _) = linked_gain_pair();
    let start = linked_gain(&app, kick);
    gain_report(&mut app, kick, -6.0);
    app.editor_corrections.as_mut().unwrap().clear();
    app.run("edit.undo", json!({})).unwrap();
    assert!(app.editor_corrections.as_ref().unwrap().contains(&(kick, 1, "gain".into(), start)), "its window shows the old value");
    let steps = app.engine.undo_history();
    gain_report(&mut app, kick, -6.0);
    assert_eq!(linked_gain(&app, kick), start);
    assert_eq!(app.engine.undo_history(), steps, "the report adds no step");
    app.run("edit.redo", json!({})).unwrap();
    assert_eq!(linked_gain(&app, kick), -6.0, "Redo brings the turn back");
    gain_report(&mut app, kick, start);
    assert_eq!(linked_gain(&app, kick), -6.0, "nor does a report of the old value take it away again");
    app.advance_test_clock(std::time::Duration::from_secs(1));
    gain_report(&mut app, kick, start);
    assert_eq!(linked_gain(&app, kick), start, "a turn later on is an edit");
}

/// A CLAP window can't be shown a value: only the value just undone is taken for an echo, so the
/// session still follows a new turn at once. The plugin itself gets the old value again.
#[test]
fn a_new_turn_right_after_undo_counts_where_the_window_cannot_be_shown_a_value() {
    let (mut app, kick, _) = linked_gain_pair();
    app.editor_corrections = None;
    let start = linked_gain(&app, kick);
    gain_report(&mut app, kick, -6.0);
    app.run("edit.undo", json!({})).unwrap();
    app.resent_params.clear();
    gain_report(&mut app, kick, -6.0);
    assert_eq!(linked_gain(&app, kick), start);
    assert!(app.resent_params.contains(&(kick, 1, "gain")), "the plugin left the session's value");
    gain_report(&mut app, kick, -3.0);
    assert_eq!(linked_gain(&app, kick), -3.0);
}

/// The last report of a turn can still wait when Undo is pressed: it goes with the turn.
#[test]
fn undo_takes_back_a_report_that_was_still_waiting() {
    let (mut app, kick, _) = linked_gain_pair();
    let start = linked_gain(&app, kick);
    gain_report(&mut app, kick, -3.0);
    // Its window can't be shown a value, so a report read after Undo would count as an edit.
    app.editor_corrections = None;
    let mut waiting = vec![(kick, 1, "gain".to_string(), -6.0)];
    app.editor_poll_fixture = Some(Box::new(move |_| (std::mem::take(&mut waiting), Vec::new(), Vec::new())));
    app.run("edit.undo", json!({})).unwrap();
    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(linked_gain(&app, kick), start);
    assert!(app.engine.redo_label().is_some());
    // The player never saw the value undone, so nothing changed for it: the plugin is told anyway.
    assert!(app.resent_params.contains(&(kick, 1, "gain")));
}

/// The same for an instrument, which has its reports stored with its state a moment later.
#[test]
fn undo_takes_back_an_instruments_report_that_was_still_waiting() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let t = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let track = TrackId(t);
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let ins = app.engine.session().track(track).unwrap().instrument.clone().unwrap();
    let param = &soundcraft_dsp::plugin_info(&ins.plugin).unwrap().params[0];
    app.run("mix.insert_param", json!({"track": t, "slot": "instrument", "param": param.id, "value": param.min})).unwrap();
    app.run("track.rename", json!({"track": t, "name": "Piano"})).unwrap();
    app.editor_poll_fixture = Some(Box::new(|_| (Vec::new(), Vec::new(), Vec::new())));
    app.store_editor_changes(vec![(track, slot, param.id.into(), param.max)], Vec::new());
    app.run("edit.undo", json!({})).unwrap();
    let now = app.engine.session().track(track).unwrap();
    assert_eq!(now.name, "Piano", "Undo takes back the turn, not the step before it");
    assert_eq!(now.instrument.as_ref().unwrap().params[param.id], param.min);
    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert!(app.engine.redo_label().is_some(), "and nothing comes after it");
}

/// A knob turned in one plugin's window and, a moment later, in an instrument's are two steps.
#[test]
fn an_instruments_turn_does_not_join_another_plugins() {
    let (mut app, kick, _) = linked_gain_pair();
    let t = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let ins = app.engine.session().track(TrackId(t)).unwrap().instrument.clone().unwrap();
    let param = &soundcraft_dsp::plugin_info(&ins.plugin).unwrap().params[0];
    app.run("mix.insert_param", json!({"track": t, "slot": "instrument", "param": param.id, "value": param.min})).unwrap();
    gain_report(&mut app, kick, -6.0);
    app.store_editor_changes(vec![(TrackId(t), soundcraft_mix::INSTRUMENT_SLOT, param.id.into(), param.max)], Vec::new());
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.engine.session().track(TrackId(t)).unwrap().instrument.as_ref().unwrap().params[param.id], param.min);
    assert_eq!(linked_gain(&app, kick), -6.0, "the insert's turn stays");
}

/// Another control of the same plugin used right after Undo is an edit.
#[test]
fn another_knob_turned_right_after_undo_counts() {
    let (mut app, kick, _) = linked_gain_pair();
    app.run("mix.insert", json!({"track": kick.0, "slot": 2, "plugin": "compressor"})).unwrap();
    let params = soundcraft_dsp::plugin_info("compressor").unwrap().params;
    let held = |app: &SoundApp, i: usize| app.engine.session().track(kick).unwrap().mixer.inserts[2].as_ref().unwrap().params[params[i].id];
    let other = |app: &SoundApp, i: usize| if held(app, i) == params[i].max { params[i].min } else { params[i].max };
    let first = other(&app, 0);
    app.store_editor_changes(vec![(kick, 2, params[0].id.into(), first)], Vec::new());
    app.run("edit.undo", json!({})).unwrap();
    let second = other(&app, 1);
    app.store_editor_changes(vec![(kick, 2, params[1].id.into(), second)], Vec::new());
    assert_eq!(held(&app, 1), second);
    assert_ne!(held(&app, 0), first);
}

/// One knob can move two values, which the plugin reports in turns: one Undo takes the turn back.
/// A turn after a pause is a step of its own, also while a control in SoundCraft's window has the keyboard, as
/// one does once a plugin's window was opened with it.
#[test]
fn a_knob_that_moves_two_values_is_one_undo_step() {
    one_step_per_turn(false);
    one_step_per_turn(true);
}

fn one_step_per_turn(keyboard: bool) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.advance_test_clock(std::time::Duration::ZERO);
    app.wants_keyboard = keyboard;
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
    let held = |app: &SoundApp| app.engine.session().track(kick).unwrap().mixer.inserts[1].as_ref().unwrap().params.clone();
    let ids: Vec<String> = held(&app).keys().take(2).cloned().collect();
    let info = soundcraft_dsp::plugin_info("compressor").unwrap();
    let turn = |app: &mut SoundApp, share: f32| {
        for id in &ids {
            let p = info.param(id).unwrap();
            app.store_editor_changes(vec![(kick, 1, id.clone(), p.min + (p.max - p.min) * share)], Vec::new());
            // Every frame ends the gestures of a pointer that is up in SoundCraft's own window.
            app.end_idle_merge();
        }
    };
    let (start, steps) = (held(&app), app.engine.undo_history().len());
    turn(&mut app, 0.3);
    turn(&mut app, 0.35);
    turn(&mut app, 0.4);
    assert_eq!(app.engine.undo_history().len(), steps + 1);
    let first = held(&app);
    // No frame needs to come between two turns.
    app.advance_test_clock(std::time::Duration::from_secs(1));
    turn(&mut app, 0.6);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(held(&app), first);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(held(&app), start);
}

/// A knob turned in a plugin's window during playback, reported once a frame, is one step in every automation mode. A
/// fader dragged right after it in SoundCraft's window is another.
#[test]
fn a_turn_during_playback_is_one_step_also_with_a_track_in_touch() {
    let steps = |mode: &str, values: usize| {
        let (mut app, kick, _) = kick_ride(mode);
        app.advance_test_clock(std::time::Duration::ZERO);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
        let info = soundcraft_dsp::plugin_info("compressor").unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 2);
        let before = app.engine.undo_history().len();
        for i in 1..=10 {
            for p in info.params.iter().filter(|p| p.max - p.min > 10.0).take(values) {
                let value = p.min + (p.max - p.min) * 0.05 * i as f32;
                app.store_editor_changes(vec![(kick, 1, p.id.into(), value)], Vec::new());
            }
            app.end_idle_merge();
            app.advance_test_clock(std::time::Duration::from_millis(50));
            play_frames(&mut app, 1);
        }
        let turn = app.engine.undo_history().len() - before;
        // The pointer goes down in SoundCraft's window.
        app.end_plugin_turn();
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.engine.execute_merged("mix.pan", &json!({"tracks": [snare.0], "pan": 0.5}), "pan:drag").unwrap();
        (turn, app.engine.undo_history().len() - before)
    };
    let seen = [("read", 1), ("read", 2), ("touch", 1), ("touch", 2)].map(|(mode, values)| steps(mode, values));
    assert_eq!(seen, [(1, 2); 4]);
}

/// An instrument on a new track whose parameter the session holds.
fn keys_with_a_value(app: &mut SoundApp) -> (TrackId, &'static soundcraft_dsp::ParamInfo) {
    let t = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let ins = app.engine.session().track(TrackId(t)).unwrap().instrument.clone().unwrap();
    let param = &soundcraft_dsp::plugin_info(&ins.plugin).unwrap().params[0];
    app.run("mix.insert_param", json!({"track": t, "slot": "instrument", "param": param.id, "value": param.min})).unwrap();
    app.editor_poll_fixture = Some(Box::new(|_| (Vec::new(), Vec::new(), Vec::new())));
    (TrackId(t), param)
}

/// An instrument's values are stored at every short pause of a turn. That is still one step, however long it goes on
/// between two pauses; after a real pause the next turn is another. With a control in SoundCraft's window that has the
/// keyboard, or a track in Touch, too.
#[test]
fn an_instruments_turn_is_one_undo_step() {
    for (mode, keyboard) in [("read", false), ("read", true), ("touch", false), ("touch", true)] {
        let (mut app, kick, _) = kick_ride(mode);
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "gain"})).unwrap();
        app.advance_test_clock(std::time::Duration::ZERO);
        let (keys, param) = keys_with_a_value(&mut app);
        app.wants_keyboard = keyboard;
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 2);
        let before = app.engine.undo_history().len();
        let held = |app: &SoundApp| app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params[param.id];
        let turn = |app: &mut SoundApp, from: f32| {
            for i in 0..24 {
                let value = param.min + (param.max - param.min) * (from + 0.01 * i as f32);
                app.store_editor_changes(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, param.id.into(), value)], Vec::new());
                app.end_idle_merge();
                app.advance_test_clock(std::time::Duration::from_millis(100));
                play_frames(app, 1);
                // A frame without a report every now and then.
                if i % 8 == 7 {
                    app.take_waiting_edits();
                    app.end_idle_merge();
                }
            }
        };
        gain_report(&mut app, kick, -6.0);
        app.advance_test_clock(std::time::Duration::from_secs(1));
        turn(&mut app, 0.1);
        let first = held(&app);
        assert_eq!(app.engine.undo_history().len(), before + 2, "{mode} {keyboard}: an insert's turn and this one");
        app.advance_test_clock(std::time::Duration::from_secs(1));
        turn(&mut app, 0.5);
        assert_eq!(app.engine.undo_history().len(), before + 3, "{mode} {keyboard}");
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(held(&app), first);
    }
}

/// Two steps taken back in quick succession: a late report of the first is still no edit, nor after one of the two values
/// was turned again.
#[test]
fn a_late_report_is_no_edit_after_a_second_undo() {
    let (mut app, kick, _) = linked_gain_pair();
    app.editor_corrections = None;
    app.run("mix.insert", json!({"track": kick.0, "slot": 2, "plugin": "compressor"})).unwrap();
    let info = soundcraft_dsp::plugin_info("compressor").unwrap();
    let [a, b] = [0, 1].map(|i| &info.params[i]);
    let held = |app: &SoundApp, id: &str| app.engine.session().track(kick).unwrap().mixer.inserts[2].as_ref().unwrap().params[id];
    let start = [a, b].map(|p| held(&app, p.id));
    let turned = [a, b].map(|p| p.min + (p.max - p.min) * 0.37);
    let report = |app: &mut SoundApp, id: &str, value: f32| app.store_editor_changes(vec![(kick, 2, id.into(), value)], Vec::new());
    for (p, value) in [a, b].into_iter().zip(turned) {
        report(&mut app, p.id, value);
        app.advance_test_clock(std::time::Duration::from_secs(1));
        app.end_idle_merge();
    }
    app.run("edit.undo", json!({})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    for (p, value) in [b, a].into_iter().zip([turned[1], turned[0]]) {
        report(&mut app, p.id, value);
    }
    assert_eq!([a, b].map(|p| held(&app, p.id)), start);
    assert!(app.engine.redo_label().is_some());
    // One is turned again: only for that one the report was an edit.
    let new = a.min + (a.max - a.min) * 0.61;
    report(&mut app, a.id, new);
    report(&mut app, b.id, turned[1]);
    assert_eq!([a, b].map(|p| held(&app, p.id)), [new, start[1]]);
}

/// Drags the Kick fader over eight frames, with Mix in the main window or in a native window of its own that may cover
/// the main one, while a Touch pass plays or while stopped. With `again` it is let go, grabbed again within one frame
/// and dragged back. Returns how many undo steps that made and how many volume points it wrote.
fn drag_the_kick_fader(separate: bool, covered: bool, play: bool, again: bool) -> (usize, usize) {
    use egui::{Event, Rect, ViewportId, ViewportInfo, pos2, vec2};
    use std::cell::{Cell, RefCell};
    // The renderer of the native window is a plain function: what it needs and what it finds go through here.
    thread_local! {
        static MIX_EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
        static TIME: Cell<f64> = const { Cell::new(0.0) };
        static KICK: Cell<Option<Rect>> = const { Cell::new(None) };
        static COVERED: Cell<bool> = const { Cell::new(false) };
    }
    fn input(viewport_id: ViewportId, focused: ViewportId, events: Vec<Event>) -> egui::RawInput {
        let mix = crate::mix_window::separate_viewport();
        let info = |id, parent, occluded| ViewportInfo {
            parent,
            focused: Some(id == focused),
            minimized: Some(false),
            occluded: Some(occluded),
            ..Default::default()
        };
        egui::RawInput {
            viewport_id,
            viewports: [(ViewportId::ROOT, info(ViewportId::ROOT, None, COVERED.get())), (mix, info(mix, Some(ViewportId::ROOT), false))]
                .into_iter()
                .collect(),
            focused: viewport_id == focused,
            time: Some(TIME.get()),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1400.0, 1000.0))),
            events,
            ..Default::default()
        }
    }
    fn finish(mut output: egui::FullOutput) {
        output.textures_delta.clear();
        let nodes = output.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes);
        for (_, node) in nodes.filter(|(_, n)| n.role() == egui::accesskit::Role::Slider && n.label() == Some("Kick level")) {
            KICK.set(node.bounds().map(|b| Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32))));
        }
    }
    fn render_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
        let raw = input(viewport.ids.this, viewport.ids.this, MIX_EVENTS.with_borrow_mut(std::mem::take));
        finish(ctx.run_ui(raw, viewport.viewport_ui_cb));
    }

    KICK.set(None);
    COVERED.set(covered);
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render_mix);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.window = crate::MainWindow::Mix;
    app.run("window.mix_separate", json!({"value": separate})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "touch"})).unwrap();
    if play {
        app.run("transport.play", json!({"from": 0})).unwrap();
    }
    let frame = |app: &mut SoundApp, mut events: Vec<Event>| {
        TIME.set(TIME.get() + 0.05);
        app.advance_test_clock(std::time::Duration::from_millis(50));
        let mut focused = ViewportId::ROOT;
        if separate {
            focused = crate::mix_window::separate_viewport();
            MIX_EVENTS.set(std::mem::take(&mut events));
        }
        finish(ctx.run_ui(input(ViewportId::ROOT, focused, events), |ui| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        }));
    };
    let points = |app: &SoundApp| {
        let kick = app.engine.session().track_by_name("Kick").unwrap();
        kick.lane(&soundcraft_model::AutoParam::Volume).map_or(0, |l| l.points.len())
    };
    for _ in 0..4 {
        frame(&mut app, Vec::new());
    }
    let start = KICK.get().expect("the Kick fader is on screen").center();
    let (steps, written) = (app.engine.undo_history().len(), points(&app));
    frame(&mut app, vec![Event::PointerMoved(start)]);
    let button = |pos, pressed| Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
    frame(&mut app, vec![button(start, true)]);
    let at = |i: usize| start + vec2(0.0, 6.0 * i as f32);
    for i in 1..=8 {
        frame(&mut app, vec![Event::PointerMoved(at(i))]);
    }
    if again {
        frame(&mut app, vec![button(at(8), false), button(at(8), true)]);
        for i in (0..8).rev() {
            frame(&mut app, vec![Event::PointerMoved(at(i))]);
        }
    }
    (app.engine.undo_history().len() - steps, points(&app) - written)
}

/// The main window's pass doesn't see the pointer of a separate Mix window: a fader dragged there made an undo step for
/// every movement, and Touch wrote nothing. The same when the Mix window covers the main one, which is then hidden.
#[test]
fn a_fader_dragged_in_the_separate_mix_window_is_one_undo_step_and_writes_touch() {
    for (separate, covered) in [(false, false), (true, false), (true, true)] {
        let what = format!("separate window: {separate}, covering the main one: {covered}");
        let (steps, points) = drag_the_kick_fader(separate, covered, true, false);
        assert_eq!(steps, 1, "undo steps while playing, {what}");
        assert!(points > 0, "Touch writes the drag, {what}");
        assert_eq!(drag_the_kick_fader(separate, covered, false, false), (1, 0), "(undo steps, points) while stopped, {what}");
        assert_eq!(drag_the_kick_fader(separate, covered, false, true), (2, 0), "the same for two drags in quick succession, {what}");
    }
}

/// An export of tracks as a session holds what was last set in a plugin's own window, as a save does.
#[test]
fn exporting_tracks_as_a_session_stores_the_plugins_settings_first() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    push_queued_param(&mut app, keys, "cutoff", 440.0);
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-export-tracks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("Part.scraft");
    app.run("file.export_selected_tracks_as_session", json!({"path": path, "tracks": [keys.0]})).unwrap();
    let mut part = soundcraft_engine::Engine::default();
    soundcraft_engine::io::open_session(&mut part, &path).unwrap();
    let cutoff =
        |e: &soundcraft_engine::Engine| e.session().track(keys).and_then(|t| t.instrument.as_ref()).and_then(|i| i.params.get("cutoff").copied());
    assert_eq!(cutoff(&part), Some(440.0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin can give other settings each time it is asked, with nobody touching it.
#[test]
fn an_autosave_during_a_freeze_does_not_stop_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-freeze-autosave-{}", std::process::id()));
    let mut e = soundcraft_engine::demo::demo_engine();
    e.execute("mix.insert", &json!({"track": "Kick", "slot": "a", "plugin": "gain"})).unwrap();
    let kick = e.session().track_by_name("Kick").unwrap().id;
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let gives = |app: &SoundApp, state: &'static [u8]| {
        app.player.as_ref().unwrap().set_state_reader(kick, 0, Box::new(move || Some(state.to_vec())));
    };
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(dir.clone());
    gives(&app, b"settings");
    let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
    h.run_steps(1);
    let app = h.state_mut();
    crate::freeze::start(app, json!({"tracks": ["Kick"]}));
    assert!(app.freeze.is_some(), "{}", app.ui.status);
    gives(app, b"settings, with an automated knob elsewhere");
    app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
    for _ in 0..100_000 {
        if h.state().freeze.is_none() {
            break;
        }
        h.step();
    }
    let app = h.state();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(app.engine.session().track(kick).unwrap().frozen, "{}", app.ui.status);
}

/// What a plugin on another track changes by itself during a freeze is stored as soon as the freeze is over.
#[test]
fn an_autosave_due_during_a_freeze_follows_it() {
    for cancel in [false, true] {
        let dir = std::env::temp_dir().join(format!("soundcraft-freeze-autosave-due-{}-{cancel}", std::process::id()));
        let mut e = soundcraft_engine::demo::demo_engine();
        for track in ["Kick", "Snare"] {
            e.execute("mix.insert", &json!({"track": track, "slot": "a", "plugin": "gain"})).unwrap();
        }
        let [kick, snare] = ["Kick", "Snare"].map(|t| e.session().track_by_name(t).unwrap().id);
        let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
        let mut app = SoundApp::new(e, Some(player), Services::default());
        app.autosave_dir = Some(dir.clone());
        let gives = |app: &SoundApp, state: &'static [u8]| {
            app.player.as_ref().unwrap().set_state_reader(snare, 0, Box::new(move || Some(state.to_vec())));
        };
        gives(&app, b"settings");
        crate::freeze::start(&mut app, json!({"tracks": ["Kick"]}));
        assert!(app.freeze.is_some(), "{}", app.ui.status);
        gives(&app, b"another program");
        app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
        app.autosave();
        if cancel {
            app.freeze = None;
        }
        let mut h = egui_kittest::Harness::new_ui_state(|ui, app: &mut SoundApp| app.logic(ui.ctx()), app);
        for _ in 0..100_000 {
            if h.state().freeze.is_none() {
                break;
            }
            h.step();
        }
        h.run_steps(1);
        let s = h.state().engine.session_arc();
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
        let kept = s.track(snare).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes();
        assert_eq!((s.track(kick).unwrap().frozen, kept.as_deref()), (!cancel, Some(&b"another program"[..])));
    }
}

/// A knob turned in a plugin's window during playback with a track in Touch, and right after it a control dragged in
/// SoundCraft's own window with a real press: two steps.
#[test]
fn a_press_in_soundcrafts_window_ends_a_turn_in_a_plugins() {
    use egui::{Event, Modifiers, PointerButton, accesskit::Role, vec2};
    use egui_kittest::kittest::Queryable;
    let (mut app, kick, _) = kick_ride("touch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("mix.insert", json!({"track": snare.0, "slot": 1, "plugin": "gain"})).unwrap();
    app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "compressor"})).unwrap();
    app.advance_test_clock(std::time::Duration::ZERO);
    app.ui.plugin_windows = vec![(snare, 1)];
    let mut h =
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    let from = h.get_by_role_and_label(Role::SpinButton, "Gain").rect().center();
    h.event(Event::PointerMoved(from));
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(3);
    let before = h.state().engine.undo_history().len();
    let p = soundcraft_dsp::plugin_info("compressor").unwrap().params.iter().find(|p| p.max - p.min > 10.0).unwrap();
    for i in 1..=5 {
        h.state_mut().store_editor_changes(vec![(kick, 1, p.id.into(), p.min + (p.max - p.min) * 0.05 * i as f32)], Vec::new());
        h.run_steps(1);
    }
    assert_eq!(h.state().engine.undo_history().len(), before + 1, "the turn");
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    h.event(button(from, true));
    h.run_steps(1);
    for i in 1..=5 {
        h.event(Event::PointerMoved(from + vec2(6.0 * i as f32, 0.0)));
        h.run_steps(1);
    }
    assert_eq!(h.state().engine.undo_history().len(), before + 2, "and the drag");
}

/// Send To picks the folder itself, so the status line says where the score went.
#[test]
fn sending_the_score_says_where_the_file_is() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let path = std::env::temp_dir().join(format!("soundcraft-ui-send-score-{}.musicxml", std::process::id()));
    app.run("file.send_to_sibelius", json!({"path": path, "replace": true})).unwrap();
    assert!(app.ui.status.contains(path.to_str().unwrap()), "{}", app.ui.status);
    let _ = std::fs::remove_file(&path);
}

/// Recover replaces the open session only once its unsaved changes are in an autosave.
#[test]
fn recover_keeps_the_open_session_when_its_changes_can_not_be_autosaved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let edited = |name: &str| {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono", "name": name})).unwrap();
        app
    };
    let has = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).is_some();
    let mut earlier = edited("Earlier");
    earlier.autosave_dir = Some(root.clone());
    earlier.close_autosave();
    let left = soundcraft_engine::autosave::leftovers(&root);
    assert_eq!(left.len(), 1, "{left:?}");

    let mut app = edited("Mine");
    let blocked = dir.path().join("a file, not a folder");
    std::fs::write(&blocked, b"x").unwrap();
    app.autosave_dir = Some(blocked);
    app.recover(&left[0]);
    assert!(has(&app, "Mine") && !has(&app, "Earlier"), "{}", app.ui.status);
    assert!(app.ui.status.contains("nothing was recovered"), "{}", app.ui.status);
    assert_eq!(app.ui.announcement, app.ui.status, "heard as well as seen");
    assert_eq!(soundcraft_engine::autosave::leftovers(&root).len(), 1, "the work to recover is still there");
    assert_eq!(app.leftovers, left, "and it is offered again");
    // The autosave isn't tried again by itself: another failure would take the place of what to do now.
    // (longer than the autosaver waits between two writes)
    let refused = app.ui.status.clone();
    for _ in 0..30 {
        app.autosave_changes();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(app.ui.status, refused);

    let mut app = edited("Mine");
    let other = dir.path().join("Other");
    app.autosave_dir = Some(other.clone());
    app.recover(&left[0]);
    assert!(has(&app, "Earlier"), "{}", app.ui.status);
    drop(app);
    let kept = soundcraft_engine::autosave::leftovers(&other);
    let mine = kept.iter().any(|l| {
        let mut next = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover_with_status(&mut next, l).is_ok() && next.session().track_by_name("Mine").is_some()
    });
    assert!(mine, "{kept:?}");
}

/// A plugin's own window that says it changed for the first `.0` times it is asked.
struct ChangingWindow(u8);

impl soundcraft_dsp::PluginEditor for ChangingWindow {
    fn open(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn close(&mut self) {}
    fn is_open(&self) -> bool {
        true
    }
    fn idle(&mut self) -> Vec<(String, f32)> {
        Vec::new()
    }
    fn state_changed(&mut self) -> bool {
        let changed = self.0 > 0;
        self.0 = self.0.saturating_sub(1);
        changed
    }
}

/// An app whose Keys instrument changed in its own window without the session taking it: its settings can be read once
/// the flag is set.
pub(crate) fn app_with_an_unread_change() -> (SoundApp, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let e = soundcraft_engine::demo::demo_engine();
    let keys = e.session().track_by_name("Keys").unwrap().id;
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    // The player takes the first report itself, when it gets the window.
    player.set_editor(keys, slot, Box::new(ChangingWindow(2)));
    let readable = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let read = std::sync::Arc::clone(&readable);
    player.set_state_reader(keys, slot, Box::new(move || read.load(std::sync::atomic::Ordering::Relaxed).then(|| vec![1, 2, 3])));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    for _ in 0..2 {
        app.editor_poll_due = true;
        app.apply_editor_edits();
    }
    assert!(!app.engine.is_dirty(), "the session doesn't have the change");
    (app, readable)
}

/// A plugin said that it changed, and its settings couldn't be read when the session took them: leaving still asks.
#[test]
fn leaving_a_session_asks_about_a_change_that_could_not_be_read() {
    let (mut app, _) = app_with_an_unread_change();
    assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
}

/// A script's quit asks nobody: a plugin's change that can be read by now is kept, and the reply says so.
#[test]
fn a_quit_sent_by_a_script_keeps_a_plugin_change_that_could_not_be_read_before() {
    let dir = std::env::temp_dir().join(format!("soundcraft-script-quit-plugin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut app, readable) = app_with_an_unread_change();
    app.autosave_dir = Some(dir.clone());
    let (tx, rx) = std::sync::mpsc::channel();
    app = app.with_control(rx);
    readable.store(true, std::sync::atomic::Ordering::Relaxed);
    let (request, reply) = crate::ControlRequest::new("app.quit", json!({}));
    tx.send(request).unwrap();
    crate::control::drain(&mut app, &egui::Context::default());
    app.close_autosave();
    drop(app);
    assert_eq!(reply.recv().unwrap()["result"]["unsaved_work_kept"], true);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the next launch offers it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Recovering other work by command replaces the session too: a plugin's change that can be read by now is unsaved work.
#[test]
fn recovering_other_work_is_refused_over_a_plugin_change_that_can_be_read_by_now() {
    let (mut app, readable) = app_with_an_unread_change();
    readable.store(true, std::sync::atomic::Ordering::Relaxed);
    let refused = app.run("session.recovery.open", json!({"dir": "/nowhere"})).unwrap_err();
    assert!(refused.contains("unsaved changes"), "{refused}");
}

/// Leaving asks about the plugins that changed: one that can't be read but reported nothing isn't unsaved work.
#[test]
fn leaving_a_session_does_not_ask_about_an_unchanged_plugin_that_cannot_be_read() {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let mut e = soundcraft_engine::demo::demo_engine();
    let keys = e.session().track_by_name("Keys").unwrap().id;
    e.execute("mix.insert", &json!({"track": keys.0, "slot": 0, "plugin": "gain"})).unwrap();
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    player.set_editor(keys, slot, Box::new(ChangingWindow(u8::MAX)));
    player.set_state_reader(keys, slot, Box::new(|| Some(vec![1, 2, 3])));
    player.set_state_reader(keys, 0, Box::new(|| None));
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.capture_plugin_states();
    app.engine.mark_clean();
    assert!(!crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})), "the session holds what the changed plugin gives");
}

/// Settings that couldn't be read at the change are tried again before the session is left behind, and kept if they can
/// be read by then. Otherwise the session has no change to keep.
#[test]
fn settings_that_can_be_read_again_reach_the_autosave() {
    // Also when a script quits: nobody is asked then.
    for (again, script) in [(true, false), (true, true), (false, false)] {
        let dir = std::env::temp_dir().join(format!("soundcraft-unread-autosave-{again}-{script}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mut app, readable) = app_with_an_unread_change();
        app.autosave_dir = Some(dir.clone());
        readable.store(again, std::sync::atomic::Ordering::Relaxed);
        (app.quit_requested, app.quit_keeps_work) = (script, script);
        app.close_autosave();
        assert_eq!(app.latest_autosave().is_some(), again, "a script quits: {script}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A plugin whose change can't be read is tried again every two minutes, not on every frame: each try reads all plugins.
#[test]
fn a_plugin_that_cannot_be_read_is_not_tried_again_on_every_frame() {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let (mut app, _) = app_with_an_unread_change();
    let dir = tempfile::tempdir().unwrap();
    app.autosave_dir = Some(dir.path().to_path_buf());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&reads);
    let read = move || {
        counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        None
    };
    app.player.as_ref().unwrap().set_state_reader(keys, slot, Box::new(read));
    app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
    app.autosave();
    let once = reads.load(std::sync::atomic::Ordering::Relaxed);
    assert!(once > 0, "it is tried again");
    for _ in 0..10 {
        app.autosave();
    }
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), once);
}

/// With a take that isn't placed yet, Recover keeps the session for that take. What a plugin gives by then is in it too.
#[test]
fn recover_keeps_a_plugin_change_beside_an_unplaced_take() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let mut earlier = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    earlier.run("track.new", json!({"count": 1, "format": "mono", "name": "Earlier"})).unwrap();
    earlier.autosave_dir = Some(root.clone());
    earlier.close_autosave();
    let left = soundcraft_engine::autosave::leftovers(&root);
    let (mut app, _) = app_with_an_unread_change();
    let own = dir.path().join("Own");
    app.autosave_dir = Some(own.clone());
    app.take_plan = Some(soundcraft_engine::io::Recording {
        start: 0,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: Vec::new(),
        new_playlists: false,
        placed: Vec::new(),
    });
    // Busy once more, then it gives its settings.
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let busy = std::sync::atomic::AtomicBool::new(true);
    let read = move || (!busy.swap(false, std::sync::atomic::Ordering::Relaxed)).then(|| vec![1, 2, 3]);
    app.player.as_ref().unwrap().set_state_reader(keys, soundcraft_mix::INSTRUMENT_SLOT, Box::new(read));
    app.recover(&left[0]);
    assert!(app.engine.session().track_by_name("Earlier").is_some(), "{}", app.ui.status);
    app.release_autosave(true);
    drop(app);
    let kept = soundcraft_engine::autosave::leftovers(&own).iter().any(|l| {
        let mut next = soundcraft_engine::Engine::default();
        soundcraft_engine::autosave::recover(&mut next, l).is_ok()
            && next.session().track_by_name("Keys").and_then(|t| t.instrument.as_ref()?.state_bytes()).as_deref() == Some(&[1, 2, 3])
    });
    assert!(kept);
}

/// A change that couldn't be read when it was made, and can be now: Recover keeps it, or replaces nothing.
#[test]
fn recover_keeps_a_change_that_can_be_read_by_now() {
    for (now, folder_ok) in [(true, false), (true, true), (false, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut earlier = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        earlier.run("track.new", json!({"count": 1, "format": "mono", "name": "Earlier"})).unwrap();
        earlier.autosave_dir = Some(root.clone());
        earlier.close_autosave();
        let left = soundcraft_engine::autosave::leftovers(&root);
        let (mut app, readable) = app_with_an_unread_change();
        let own = dir.path().join("Own");
        if !folder_ok {
            std::fs::write(&own, b"x").unwrap();
        }
        app.autosave_dir = Some(own.clone());
        readable.store(now, std::sync::atomic::Ordering::Relaxed);
        app.recover(&left[0]);
        let replaced = app.engine.session().track_by_name("Earlier").is_some();
        app.release_autosave(true);
        drop(app);
        let kept = folder_ok
            && soundcraft_engine::autosave::leftovers(&own).iter().any(|l| {
                let mut next = soundcraft_engine::Engine::default();
                soundcraft_engine::autosave::recover(&mut next, l).is_ok()
                    && next.session().track_by_name("Keys").and_then(|t| t.instrument.as_ref()?.state_bytes()).as_deref() == Some(&[1, 2, 3])
            });
        // Lost only when it can't be read at all.
        assert_eq!(replaced, folder_ok || !now, "readable {now} folder {folder_ok}");
        assert_eq!(kept, now && folder_ok, "readable {now} folder {folder_ok}");
    }
}

/// An instrument's knob turned away and back right after Undo, in a window that can't be shown a value (CLAP): what it
/// was left on is stored, also when that is the value Undo gave back or the one it took away.
#[test]
fn an_instruments_knob_turned_away_and_back_right_after_undo_counts() {
    for (pause, back) in [(false, 0.0), (false, 0.4), (true, 0.0), (true, 0.4)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.advance_test_clock(std::time::Duration::ZERO);
        let (keys, param) = keys_with_a_value(&mut app);
        let at = |share: f32| param.min + (param.max - param.min) * share;
        let held = |app: &SoundApp| app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params[param.id];
        let report = |app: &mut SoundApp, share: f32| {
            app.store_editor_changes(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, param.id.into(), at(share))], Vec::new());
        };
        report(&mut app, 0.4);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(held(&app), at(0.0));
        report(&mut app, 0.7);
        if pause {
            app.take_waiting_edits();
        }
        report(&mut app, back);
        app.take_waiting_edits();
        assert_eq!(held(&app), at(back), "a frame without a report in between: {pause}");
    }
}

/// A knob turned in an instrument's window after a control in SoundCraft's window was used that still has the keyboard,
/// a text box say, is a step of its own. The values an instrument moves along with a knob in its panel are not.
#[test]
fn an_instruments_turn_leaves_the_step_of_a_control_with_the_keyboard() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.advance_test_clock(std::time::Duration::ZERO);
    let (keys, param) = keys_with_a_value(&mut app);
    let held = |app: &SoundApp| app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params[param.id];
    let turn = |app: &mut SoundApp| {
        let value = param.min + (param.max - param.min) * 0.4;
        app.store_editor_changes(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, param.id.into(), value)], Vec::new());
        app.take_waiting_edits();
    };
    app.wants_keyboard = true;
    app.store_track_comments(keys, "Soft");
    turn(&mut app);
    assert_ne!(held(&app), param.min);
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!((held(&app), app.engine.session().track(keys).unwrap().comments.as_str()), (param.min, "Soft"));

    app.advance_test_clock(std::time::Duration::from_secs(1));
    let steps = app.engine.undo_history().len();
    let other = &soundcraft_dsp::plugin_info(&app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().plugin).unwrap().params[1];
    let set = json!({"track": keys.0, "slot": "instrument", "param": other.id, "value": other.max});
    app.engine.execute_merged("mix.insert_param", &set, &format!("instrument_param:{}:{}", keys.0, other.id)).unwrap();
    turn(&mut app);
    assert_ne!(held(&app), param.min);
    assert_eq!(app.engine.undo_history().len(), steps + 1, "the panel's knob and what moved with it");
}

/// The same while a track in Touch plays, when every step has the key of the automation pass: also after a turn in the
/// instrument's window.
#[test]
fn an_instruments_panel_keeps_its_step_during_an_automation_pass() {
    let (mut app, _, _) = kick_ride("touch");
    app.advance_test_clock(std::time::Duration::ZERO);
    let (keys, param) = keys_with_a_value(&mut app);
    app.wants_keyboard = true;
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 2);
    let held = |app: &SoundApp| app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params[param.id];
    let turn = |app: &mut SoundApp, share: f32| {
        let value = param.min + (param.max - param.min) * share;
        app.store_editor_changes(vec![(keys, soundcraft_mix::INSTRUMENT_SLOT, param.id.into(), value)], Vec::new());
        app.take_waiting_edits();
        assert_eq!(held(app), value);
    };
    // As the panel's field does with a typed value.
    let other = &soundcraft_dsp::plugin_info(&app.engine.session().track(keys).unwrap().instrument.as_ref().unwrap().plugin).unwrap().params[1];
    let typed = |app: &mut SoundApp, value: f32| {
        app.engine.end_merge();
        let set = json!({"track": keys.0, "param": other.id, "value": value});
        app.engine.execute_merged("mix.instrument_param", &set, &format!("instrument_param:{}:{}", keys.0, other.id)).unwrap();
        app.instrument_value_set(keys);
    };
    turn(&mut app, 0.2);
    let steps = |app: &SoundApp| app.engine.undo_history().len();
    let before = steps(&app);
    typed(&mut app, other.max);
    turn(&mut app, 0.4);
    assert_eq!(steps(&app), before + 1, "the typed value and what moved with it");

    // A text box's step is not the panel's, though the panel was used before it.
    typed(&mut app, other.min);
    app.engine.end_merge();
    app.store_track_comments(keys, "Soft");
    let before = steps(&app);
    turn(&mut app, 0.6);
    assert_eq!(steps(&app), before + 1, "a turn in the window after typing elsewhere");
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(app.engine.session().track(keys).unwrap().comments, "Soft");
}

/// A press in the separate Mix window ends a turn in a plugin's window as one in the main window does. With a track in
/// Touch what is dragged there would otherwise join the turn's step.
#[test]
fn a_press_in_the_separate_mix_window_ends_a_turn_in_a_plugins() {
    use egui::{Event, Modifiers, PointerButton, RawInput, Rect, pos2, vec2};
    use std::cell::Cell;
    thread_local! {
        static PRESSED: Cell<bool> = const { Cell::new(false) };
    }
    fn render_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
        let button = Event::PointerButton { pos: pos2(1.0, 1.0), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
        let raw = RawInput {
            viewport_id: viewport.ids.this,
            viewports: [(viewport.ids.this, egui::ViewportInfo::default())].into_iter().collect(),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 720.0))),
            events: if PRESSED.get() { vec![button] } else { Vec::new() },
            ..Default::default()
        };
        ctx.run_ui(raw, viewport.viewport_ui_cb).textures_delta.clear();
    }
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render_mix);
    for (pressed, steps) in [(false, 1), (true, 2)] {
        let (mut app, kick, _) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.insert", json!({"track": kick.0, "slot": 1, "plugin": "gain"})).unwrap();
        app.advance_test_clock(std::time::Duration::ZERO);
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 2);
        let before = app.engine.undo_history().len();
        gain_report(&mut app, kick, -6.0);
        PRESSED.set(pressed);
        ctx.run_ui(RawInput::default(), |ui| crate::mix_window::show_separate(&mut app, ui.ctx())).textures_delta.clear();
        app.engine.execute_merged("mix.pan", &json!({"track": snare.0, "pan": 0.5}), "pan").unwrap();
        assert_eq!(app.engine.undo_history().len(), before + steps, "pressed: {pressed}");
    }
}

/// Space plays from a plugin's window with the plugin's own editor in it while a button of its rows has the keyboard,
/// as the pin does when the window opens (#2689). The button doesn't take it as a press.
#[test]
fn space_plays_from_a_button_over_a_plugins_own_editor() {
    use egui::{Event, Key, Modifiers, RawInput, Rect, vec2};
    use std::cell::{Cell, RefCell};
    thread_local! {
        static KEY: RefCell<Option<Key>> = const { RefCell::new(None) };
        static FOCUSED: Cell<bool> = const { Cell::new(false) };
    }
    fn render(ctx: &egui::Context, mut viewport: egui::ImmediateViewport<'_>) {
        let key = KEY.take();
        let press = |pressed| key.map(|key| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        let raw = RawInput {
            viewport_id: viewport.ids.this,
            viewports: [(viewport.ids.this, egui::ViewportInfo::default())].into_iter().collect(),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(560.0, 360.0))),
            events: [press(true), press(false)].into_iter().flatten().collect(),
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| {
            if !FOCUSED.get() {
                ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Next));
            }
            (viewport.viewport_ui_cb)(ui);
            FOCUSED.set(ui.memory(|m| m.focused()).is_some());
        })
        .textures_delta
        .clear();
    }
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.services.native_window = Some(Box::new(|_| None));
    app.run("mix.insert", json!({"track": "Kick", "slot": 0, "plugin": "gain"})).unwrap();
    let at = (app.engine.session().track_by_name("Kick").unwrap().id, 0);
    app.ui.plugin_windows.push(at);
    app.plugin_docks.wants(at);
    for key in [None, None, Some(Key::Space), None] {
        assert!(key.is_none() || FOCUSED.get());
        KEY.set(key);
        ctx.run_ui(RawInput::default(), |ui| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    }
    assert!(app.engine.transport.playing);
}

/// Picking a step in the Undo History window goes back to that step, also with a full history and an edit in a plugin's
/// window that wasn't stored yet, which is one more step.
#[test]
fn picking_a_step_of_a_full_undo_history_takes_a_waiting_edit_into_account() {
    use egui_kittest::kittest::Queryable;
    let (mut app, kick, _) = linked_gain_pair();
    for name in ["One", "Two", "Three", "Four"] {
        app.run("track.rename", json!({"track": kick.0, "name": name})).unwrap();
    }
    app.engine.set_history_limit(4);
    let mut waiting = Some(vec![(kick, 1, "gain".into(), -6.0)]);
    app.editor_poll_fixture = Some(Box::new(move |_| (waiting.take().unwrap_or_default(), Vec::new(), Vec::new())));
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .with_size(egui::vec2(400.0, 400.0))
        .build_ui_state(|ui, app: &mut SoundApp| crate::panels::undo_history(app, ui), app);
    h.run_steps(2);
    h.get_by_label_contains("2  ").click();
    h.run_steps(2);
    let app = h.state();
    assert_eq!((app.engine.session().track(kick).unwrap().name.as_str(), app.engine.undo_history().len()), ("Two", 2));
    assert_eq!(app.engine.history_limit, 4);
}

/// Riding one fader of a group in Touch or Latch writes the ride of every member, each from the level its own curve
/// plays, so the group keeps its balance on the next play. A member in Read keeps its curve.
#[test]
fn a_group_ride_is_written_for_every_member() {
    let volume = soundcraft_model::AutoParam::Volume;
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (snare, bass) = (id(&app, "Snare"), id(&app, "Bass"));
        for (name, mode) in [("Snare", mode), ("Bass", "read")] {
            app.run("automation.clear", json!({"track": name, "param": "volume"})).unwrap();
            // The stored fader stands somewhere else than the curve.
            app.run("mix.volume", json!({"tracks": [name], "db": 3.0})).unwrap();
            app.run("automation.set_point", json!({"track": name, "at": 0, "value": -20.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [name], "mode": mode})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0, bass.0], "attributes": ["volume"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40); // to 3 s
        app.pointer_down = true;
        for db in [-15.0, -25.0] {
            let shown = |t| crate::mix_window::mixer_display_volume_db(&app, app.engine.session().track(t).unwrap(), t);
            let start = shown(kick);
            crate::mix_window::move_track_fader(&mut app, kick, start, db);
            play_frames(&mut app, 10);
        }
        let ridden = app.engine.transport.position - sec / 10;
        let shown = crate::mix_window::mixer_display_volume_db(&app, app.engine.session().track(snare).unwrap(), snare);
        assert!((shown - -35.0).abs() < 0.5, "{mode}: the Snare's fader shows its ride ({shown})");
        let_go(&mut app);
        play_frames(&mut app, 20);
        let stop = stop_pass(&mut app);
        let level = |t, at| app.engine.session().track(t).unwrap().lane(&volume).unwrap().value_at(at, 0.0);
        for (t, at, db) in [(kick, ridden, -25.0), (snare, ridden, -35.0), (bass, ridden, -20.0), (snare, 2 * sec, -20.0), (snare, stop + sec, -20.0)]
        {
            assert!((level(t, at) - db).abs() < 0.5, "{mode}: {t:?} plays {} at {at}, not {db}", level(t, at));
        }
    }
}

/// A linked send level rides with its group as well.
#[test]
fn a_linked_send_ride_is_written_for_every_member() {
    let (mut app, kick, sec) = kick_ride("touch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
    for (t, db) in [(kick, -10.0), (snare, -20.0)] {
        app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": db})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 40);
    app.pointer_down = true;
    crate::mix_window::move_send_fader(&mut app, kick, 5, -16.0);
    play_frames(&mut app, 20);
    let ridden = app.engine.transport.position - sec / 10;
    let_go(&mut app);
    play_frames(&mut app, 20);
    stop_pass(&mut app);
    let send = soundcraft_model::AutoParam::SendLevel(5);
    for (t, db) in [(kick, -16.0), (snare, -26.0)] {
        let level = app.engine.session().track(t).unwrap().lane(&send).unwrap().value_at(ridden, 0.0);
        assert!((level - db).abs() < 0.5, "{t:?} plays {level}, not {db}");
    }
    assert!(app.engine.session().track(snare).unwrap().lane(&soundcraft_model::AutoParam::Volume).is_none_or(|l| l.points.len() < 2));
}

/// The ride of a held send belongs to that send: with it removed or replaced while the pointer is still down, the linked
/// sends are not written on, also after a stopped move and a Play.
#[test]
fn a_linked_send_ride_ends_with_the_held_send() {
    let send = soundcraft_model::AutoParam::SendLevel(5);
    for replace in [false, true] {
        let (mut app, kick, sec) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": -10.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        // Held and moved while stopped.
        app.pointer_down = true;
        crate::mix_window::move_send_fader(&mut app, kick, 5, -16.0);
        app.run("mix.send_remove", json!({"track": kick.0, "slot": 5})).unwrap();
        if replace {
            app.run("mix.send", json!({"track": kick.0, "slot": 5, "bus": "Ride", "level_db": -10.0})).unwrap();
        }
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 20);
        let_go(&mut app);
        play_frames(&mut app, 20);
        stop_pass(&mut app);
        let written = app.engine.session().track(snare).unwrap().lane(&send).is_some_and(|l| !l.points.is_empty());
        assert!(!written, "replaced: {replace}: nothing is written for the linked send");
    }
}

/// What was chosen for a send set by hand while stopped is not chosen for the send that takes its slot: that one's
/// curve still counts at the next move.
#[test]
fn a_send_that_replaces_one_set_by_hand_while_stopped_rides_from_its_curve() {
    let (mut app, kick, sec) = kick_ride("touch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
    for t in [kick, snare] {
        app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    crate::mix_window::move_send_fader(&mut app, snare, 5, -3.0); // the kick follows to -3 dB
    let_go(&mut app);
    app.run("mix.send_remove", json!({"track": snare.0, "slot": 5})).unwrap();
    app.run("mix.send", json!({"track": snare.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
    app.run("automation.set_point", json!({"track": snare.0, "param": "send_f_level", "at": 0, "value": -30.0})).unwrap();
    app.pointer_down = true;
    crate::mix_window::move_send_fader(&mut app, kick, 5, -5.0);
    let level = app.engine.session().track(snare).unwrap().mixer.sends[5].as_ref().unwrap().level_db;
    assert!((level - -32.0).abs() < 0.01, "the new send moves from its curve, not from its stored level: {level}");
}

/// A linked send whose curve plays another level than the one stored rides from its curve, so grabbing one send doesn't
/// make the others jump.
#[test]
fn a_linked_send_rides_from_the_level_its_curve_plays() {
    let send = soundcraft_model::AutoParam::SendLevel(5);
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        }
        app.run("mix.automation_mode", json!({"tracks": [snare.0], "mode": mode})).unwrap();
        app.run("automation.set_point", json!({"track": snare.0, "param": "send_f_level", "at": 0, "value": -30.0})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40);
        // Grabbed twice, from 0 dB: let go, the held send is back on its curve. The second ride goes on from where the
        // first one left a send in Latch.
        for (dbs, plays) in [([-1.0, -2.0], -32.0), ([-1.0, -2.0], if mode == "latch" { -34.0 } else { -32.0 })] {
            app.pointer_down = true;
            for db in dbs {
                crate::mix_window::move_send_fader(&mut app, kick, 5, db);
                play_frames(&mut app, 10);
            }
            let ridden = app.engine.transport.position - sec / 10;
            let_go(&mut app);
            let level = app.engine.session().track(snare).unwrap().lane(&send).unwrap().value_at(ridden, 0.0);
            assert!((level - plays).abs() < 0.5, "{mode}: the linked send plays {level}, not {plays}");
            play_frames(&mut app, 40);
        }
        stop_pass(&mut app);
    }
}

/// A VCA master ridden with its group, and a member in Write, keep the balance as well.
#[test]
fn a_group_ride_with_a_vca_master_and_a_member_in_write_keeps_the_balance() {
    let volume = soundcraft_model::AutoParam::Volume;
    let (mut app, kick, sec) = kick_ride("touch");
    app.run("track.new", json!({"count": 1, "name": "V", "kind": "vca"})).unwrap();
    let id = |name: &str| app.engine.session().track_by_name(name).unwrap().id;
    let (vca, snare) = (id("V"), id("Snare"));
    for (t, db, mode) in [(vca, -4.0, "touch"), (snare, -20.0, "write")] {
        app.run("automation.clear", json!({"track": t.0, "param": "volume"})).unwrap();
        app.run("mix.volume", json!({"tracks": [t.0], "db": db})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": mode})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, vca.0, snare.0], "attributes": ["volume"]})).unwrap();
    for (lead, start, db) in [(kick, -10.0, -16.0), (vca, -4.0, -10.0)] {
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [snare.0], "mode": "write"})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, lead, start, db);
        play_frames(&mut app, 20);
        let ridden = app.engine.transport.position - sec / 10;
        let_go(&mut app);
        stop_pass(&mut app);
        for (t, db) in [(kick, -16.0), (vca, -10.0), (snare, -26.0)] {
            let level = app.engine.session().track(t).unwrap().lane(&volume).unwrap().value_at(ridden, 0.0);
            assert!((level - db).abs() < 0.5, "with {lead:?} ridden, {t:?} plays {level}, not {db}");
        }
        app.engine.undo();
        app.engine.end_merge();
    }
}

/// A grouped fader held before Play is pressed starts the ride of every member from the level it shows.
#[test]
fn a_group_held_before_play_keeps_its_balance() {
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride(mode); // its curve plays -10 dB
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
        app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
        app.run("automation.set_point", json!({"track": "Snare", "at": 0, "value": -20.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": mode})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        // Moved once and let go, then moved again and held into Play.
        for (from, to) in [(-10.0, -12.0), (-12.0, -15.0)] {
            let_go(&mut app);
            app.pointer_down = true;
            crate::mix_window::move_track_fader(&mut app, kick, from, to);
        }
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40);
        let ridden = app.engine.transport.position - sec / 10;
        let_go(&mut app);
        stop_pass(&mut app);
        let volume = soundcraft_model::AutoParam::Volume;
        let plays = [kick, snare].map(|t| app.engine.session().track(t).unwrap().lane(&volume).unwrap().value_at(ridden, 0.0));
        assert_eq!(plays.map(|db| db.round()), [-15.0, -25.0], "{mode}");
    }
}

/// A linked send held before Play is pressed starts the ride of the others from the level their curves play.
#[test]
fn a_linked_send_held_before_play_keeps_its_balance() {
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        }
        app.run("mix.automation_mode", json!({"tracks": [snare.0], "mode": mode})).unwrap();
        app.run("automation.set_point", json!({"track": snare.0, "param": "send_f_level", "at": 0, "value": -30.0})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        // Moved once and let go, then moved again and held into Play.
        for db in [-5.0, -10.0] {
            let_go(&mut app);
            app.pointer_down = true;
            crate::mix_window::move_send_fader(&mut app, kick, 5, db);
        }
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 20);
        crate::mix_window::move_send_fader(&mut app, kick, 5, -12.0);
        play_frames(&mut app, 20);
        let ridden = app.engine.transport.position - sec / 10;
        let_go(&mut app);
        stop_pass(&mut app);
        let level = app.engine.session().track(snare).unwrap().lane(&soundcraft_model::AutoParam::SendLevel(5)).unwrap().value_at(ridden, 0.0);
        assert!((level - -42.0).abs() < 0.5, "{mode}: the linked send plays {level}");
    }
}

/// A send moved by hand while stopped goes on from there when a linked one is moved next, not from its curve.
#[test]
fn a_linked_send_moved_by_hand_while_stopped_keeps_its_level() {
    let (mut app, kick, sec) = kick_ride("touch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
    for t in [kick, snare] {
        app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        app.run("automation.set_point", json!({"track": t.0, "param": "send_f_level", "at": 0, "value": -30.0})).unwrap();
    }
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    let level = |app: &SoundApp, t| app.engine.session().track(t).unwrap().mixer.sends[5].as_ref().unwrap().level_db;
    let mut grab = |t, db| {
        let_go(&mut app);
        app.pointer_down = true;
        crate::mix_window::move_send_fader(&mut app, t, 5, db);
        (level(&app, kick), level(&app, snare))
    };
    let (kick_before, snare_before) = grab(snare, -40.0);
    let (kick_after, snare_after) = grab(kick, kick_before + 5.0);
    assert!((snare_after - snare_before - (kick_after - kick_before)).abs() < 0.01, "{snare_before} went to {snare_after}");
}

/// Undo of a move made while stopped gives the group members back to their curves: they show them, and the next move
/// starts from them, not from the level the stopped move held them at.
#[test]
fn undo_of_a_stopped_group_move_returns_the_members_to_their_curves() {
    let (mut app, kick, sec) = kick_ride("touch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
    app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
    for t in [kick, snare] {
        app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        app.run("automation.set_point", json!({"track": t.0, "param": "send_f_level", "at": 0, "value": -30.0})).unwrap();
    }
    app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
    app.run("automation.set_point", json!({"track": "Snare", "param": "volume", "at": 0, "value": -20.0})).unwrap();
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume", "send_f_level"]})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    let shown = |app: &SoundApp| {
        let track = app.engine.session().track(snare).unwrap();
        crate::mix_window::mixer_display_volume_db(app, track, snare)
    };
    let send = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[5].as_ref().unwrap().level_db;
    let volume = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.volume_db;
    let drag = |app: &mut SoundApp| {
        let_go(app);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(app, kick, -10.0, -12.0);
        // Its curve holds the send at -30 dB, so this too is a move of a few dB.
        crate::mix_window::move_send_fader(app, kick, 5, -35.0);
        let_go(app);
    };

    drag(&mut app);
    let (volume_after_drag, send_after_drag) = (volume(&app), send(&app));
    assert!((volume_after_drag - -22.0).abs() < 0.01 && (send_after_drag - -35.0).abs() < 0.01, "{volume_after_drag}, {send_after_drag}");
    // One Undo per control: the send, then the fader.
    app.run("edit.undo", json!({})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!((volume(&app), send(&app)), (3.0, 0.0), "Undo brings the stored levels back");
    assert!((shown(&app) - -20.0).abs() < 0.01, "the member shows its curve again, not {}", shown(&app));
    assert!(!app.stopped_send_overrides.contains(&(snare, 5, app.engine.send_generation(snare, 5))));

    drag(&mut app);
    assert!((volume(&app) - volume_after_drag).abs() < 0.01, "the next move starts from the curve: {}", volume(&app));
    assert!((send(&app) - send_after_drag).abs() < 0.01, "the next move starts from the curve: {}", send(&app));
}

/// A member that joins while the fader or send is held keeps its curve until the next move, which takes it on from the
/// level the curve plays, not from its stored one.
#[test]
fn a_member_that_joins_a_held_ride_starts_from_its_curve_at_the_next_move() {
    use soundcraft_model::AutoParam;
    for (param, lane) in [("volume", AutoParam::Volume), ("send_f_level", AutoParam::SendLevel(5))] {
        let send = lane == AutoParam::SendLevel(5);
        let (mut app, kick, sec) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        }
        app.run("automation.clear", json!({"track": "Snare", "param": param})).unwrap();
        app.run("automation.set_point", json!({"track": snare.0, "param": param, "at": 0, "value": -30.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [snare.0], "mode": "touch"})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 40);
        app.pointer_down = true;
        let grab = |app: &mut SoundApp, db| {
            if send {
                crate::mix_window::move_send_fader(app, kick, 5, db);
            } else {
                crate::mix_window::move_track_fader(app, kick, -10.0, db);
            }
            play_frames(app, 10);
            app.engine.transport.position - sec / 10
        };
        let plays = |app: &SoundApp, at| app.engine.session().track(snare).unwrap().lane(&lane).unwrap().value_at(at, 0.0);
        grab(&mut app, -12.0);
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": [param]})).unwrap();
        play_frames(&mut app, 10);
        let joined = app.engine.transport.position - sec / 10;
        assert!((plays(&app, joined) - -30.0).abs() < 0.5, "{param}: held still, it plays {}", plays(&app, joined));
        let moved = grab(&mut app, -15.0);
        assert!((plays(&app, moved) - -33.0).abs() < 0.5, "{param}: moved, it plays {}", plays(&app, moved));
        let_go(&mut app);
        stop_pass(&mut app);
    }
}

/// Undo of a group move made while stopped gives every member back to its curve: that is what its fader shows, and what
/// the next move starts from. A level set before that move stays, and Redo brings the moved one back.
#[test]
fn undo_of_a_stopped_group_move_gives_the_members_back_to_their_curves() {
    use soundcraft_model::AutoParam;
    for (param, send) in [("volume", false), ("send_f_level", true)] {
        let lane = if send { AutoParam::SendLevel(5) } else { AutoParam::Volume };
        let (mut app, kick, sec) = kick_ride("touch");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 3.0})).unwrap();
            app.run("mix.volume", json!({"tracks": [t.0], "db": 3.0})).unwrap();
            app.run("automation.clear", json!({"track": t.0, "param": param})).unwrap();
            app.run("automation.set_point", json!({"track": t.0, "param": param, "at": 0, "value": -20.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": [param]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        let stored = |app: &SoundApp, t| {
            let mixer = &app.engine.session().track(t).unwrap().mixer;
            if send { mixer.sends[5].as_ref().unwrap().level_db } else { mixer.volume_db }
        };
        let shown = |app: &SoundApp, t| crate::mix_window::mixer_display_volume_db(app, app.engine.session().track(t).unwrap(), t);
        let drag = |app: &mut SoundApp, t, db| {
            app.pointer_down = true;
            if send {
                crate::mix_window::move_send_fader(app, t, 5, db);
            } else {
                let start = shown(app, t);
                crate::mix_window::move_track_fader(app, t, start, db);
            }
            let_go(app);
            app.engine.end_merge();
        };
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;

        // Undone, then moved again: by the same amount as the first time, from the curve.
        drag(&mut app, kick, -22.0);
        let first = stored(&app, snare);
        app.run("edit.undo", json!({})).unwrap();
        assert!(near(stored(&app, snare), 3.0), "{param}: Undo restores the stored level");
        assert!(send || near(shown(&app, snare), -20.0), "{param}: after Undo the Snare shows {}", shown(&app, snare));
        drag(&mut app, kick, -22.0);
        assert!(near(stored(&app, snare), first), "{param}: moved again, the Snare is at {}, not {first}", stored(&app, snare));

        // Only the second move undone: the first one's levels stay, and the next move goes on from them.
        drag(&mut app, kick, -25.0);
        app.run("edit.undo", json!({})).unwrap();
        assert!(send || near(shown(&app, snare), first), "{param}: the Snare keeps the first move, not {}", shown(&app, snare));
        drag(&mut app, kick, -24.0);
        assert!(near(stored(&app, snare), first - 2.0), "{param}: from the first move, the Snare goes to {}", stored(&app, snare));

        // Undone all the way and redone: the moved levels are held again.
        for _ in 0..2 {
            app.run("edit.undo", json!({})).unwrap();
        }
        app.run("edit.redo", json!({})).unwrap();
        assert!(send || near(shown(&app, snare), first), "{param}: redone, the Snare shows {}", shown(&app, snare));
        drag(&mut app, kick, -23.0);
        assert!(near(stored(&app, snare), first - 1.0), "{param}: after Redo, the Snare goes to {}", stored(&app, snare));
        assert_eq!(app.engine.session().track(snare).unwrap().lane(&lane).unwrap().points.len(), 1, "{param}: nothing is written while stopped");
    }
}

/// Undo while a grouped fader or a linked send is still held gives the other members back to their curves, not to the
/// level stored under them, and the next move takes them on from there.
#[test]
fn undo_during_a_held_group_ride_returns_the_members_to_their_curves() {
    use soundcraft_model::AutoParam;
    for (mode, send, let_go_first) in [
        ("touch", false, false),
        ("latch", false, false),
        ("latch", false, true),
        ("touch", true, false),
        ("latch", true, false),
        ("latch", true, true),
    ] {
        let (param, lane) = if send { ("send_f_level", AutoParam::SendLevel(5)) } else { ("volume", AutoParam::Volume) };
        let (mut app, kick, sec) = kick_ride(mode);
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 3.0})).unwrap();
            app.run("mix.volume", json!({"tracks": [t.0], "db": 3.0})).unwrap();
            app.run("automation.clear", json!({"track": t.0, "param": param})).unwrap();
            app.run("automation.set_point", json!({"track": t.0, "param": param, "at": 0, "value": -20.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": mode})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": [param]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 20);
        app.pointer_down = true;
        let ride = |app: &mut SoundApp, db| {
            if send {
                crate::mix_window::move_send_fader(app, kick, 5, db);
            } else {
                crate::mix_window::move_track_fader(app, kick, -20.0, db);
            }
        };
        let curve = |app: &SoundApp| app.engine.session().track(snare).unwrap().lane(&lane).unwrap().clone();
        let case = format!("{mode} {param}, let go first: {let_go_first}");
        let before = curve(&app);
        ride(&mut app, -25.0);
        play_frames(&mut app, 10);
        assert_ne!(curve(&app), before, "{case}: ridden");
        if let_go_first {
            let_go(&mut app);
        }
        app.run("edit.undo", json!({})).unwrap();
        play_frames(&mut app, 10);
        assert_eq!(curve(&app), before, "{case}: nothing is written after Undo");
        // Undone once more right after a move, before anything of it is written.
        let stored = |app: &SoundApp| {
            let mixer = &app.engine.session().track(snare).unwrap().mixer;
            if send { mixer.sends[5].as_ref().unwrap().level_db } else { mixer.volume_db }
        };
        app.pointer_down = true;
        ride(&mut app, -25.0);
        app.run("edit.undo", json!({})).unwrap();
        play_frames(&mut app, 10);
        assert_eq!(curve(&app), before, "{case}: nor after Undo of a move alone");
        ride(&mut app, -26.0);
        let moved = stored(&app);
        play_frames(&mut app, 10);
        let ridden = app.engine.transport.position - sec / 10;
        let_go(&mut app);
        play_frames(&mut app, 20);
        let stop = stop_pass(&mut app);
        let plays = curve(&app);
        assert!(moved < -20.0 && (plays.value_at(ridden, 0.0) - moved).abs() < 0.5, "{case}: the next move rides on from the curve: {moved}");
        for at in [sec, stop + sec] {
            assert!((plays.value_at(at, 0.0) - -20.0).abs() < 0.5, "{case}: the curve around the ride stays: {}", plays.value_at(at, 0.0));
        }
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(curve(&app), before, "{case}: Undo after Stop");
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(curve(&app), plays, "{case}: and Redo");
    }
}

/// An Undo that leaves the start of the ride in the song goes on with it, so letting go still returns to the old curve.
/// Undo of the whole ride and Redo of it write nothing for the member, also with the fader held.
#[test]
fn undo_during_a_held_group_ride_ends_only_a_ride_it_takes_back() {
    let volume = soundcraft_model::AutoParam::Volume;
    let (mut app, kick, sec) = kick_ride("read"); // the held fader itself writes nothing, which keeps Redo
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
    app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
    app.run("automation.set_point", json!({"track": "Snare", "at": 0, "value": -20.0})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": "touch"})).unwrap();
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume"]})).unwrap();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    let curve = |app: &SoundApp| app.engine.session().track(snare).unwrap().lane(&volume).unwrap().clone();
    let before = curve(&app);
    app.pointer_down = true;
    crate::mix_window::move_track_fader(&mut app, kick, -10.0, -15.0);
    play_frames(&mut app, 10);
    let ridden = curve(&app);
    for (command, expected) in [("edit.undo", &before), ("edit.redo", &ridden)] {
        app.run(command, json!({})).unwrap();
        play_frames(&mut app, 10);
        assert_eq!(&curve(&app), expected, "{command}");
    }
    app.run("edit.undo", json!({})).unwrap();

    crate::mix_window::move_track_fader(&mut app, kick, -10.0, -15.0);
    play_frames(&mut app, 10);
    let level = app.engine.session().track(snare).unwrap().mixer.volume_db;
    app.run("mix.mute", json!({"tracks": ["Bass"]})).unwrap();
    play_frames(&mut app, 10);
    app.run("edit.undo", json!({})).unwrap();
    play_frames(&mut app, 10);
    let at = app.engine.transport.position - sec / 10;
    let_go(&mut app);
    play_frames(&mut app, 20);
    let stop = stop_pass(&mut app);
    assert!((curve(&app).value_at(at, 0.0) - level).abs() < 0.5, "the ride goes on: {}, not {level}", curve(&app).value_at(at, 0.0));
    assert!((curve(&app).value_at(stop, 0.0) - -20.0).abs() < 0.5, "and ends on the old curve: {}", curve(&app).value_at(stop, 0.0));
}

/// A ride that went on in the next round of a loop is one Undo step: taking it back lets the member go as well, though
/// the curve the new round started on had the first round's ride in it.
#[test]
fn undo_of_a_held_group_ride_through_a_loop_end_lets_the_member_go() {
    let volume = soundcraft_model::AutoParam::Volume;
    for (mode, let_go_first) in [("touch", false), ("latch", false), ("latch", true)] {
        let (mut app, kick, sec) = kick_ride(mode);
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
        app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
        app.run("automation.set_point", json!({"track": "Snare", "at": 0, "value": -20.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": mode})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume"]})).unwrap();
        let curve = |app: &SoundApp| app.engine.session().track(snare).unwrap().lane(&volume).unwrap().clone();
        let before = curve(&app);
        let edit = &mut app.engine.session_mut().edit;
        edit.loop_playback = true;
        edit.selection = soundcraft_time::Range::new(sec, 3 * sec);
        app.play_from_selection();
        play_frames(&mut app, 20);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, kick, -10.0, -15.0);
        play_frames(&mut app, 30);
        assert!(app.engine.transport.position < 2 * sec, "the loop is in its next round");
        let_go(&mut app);
        play_frames(&mut app, 2);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, kick, -15.0, -18.0);
        play_frames(&mut app, 5);
        if let_go_first {
            let_go(&mut app);
        }
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(curve(&app), before, "{mode}: both rounds are one step");
        play_frames(&mut app, 10);
        assert_eq!(curve(&app), before, "{mode}, let go first {let_go_first}: nothing is written after Undo");
    }
}

/// An Undo of something newer while the fader is held over a loop end leaves the member's ride from the earlier round
/// in the song, and with it the member's place in the pass: letting go and grabbing again, an Undo of the whole ride
/// gives the member back to its curve and writes nothing for it afterwards.
#[test]
fn undo_of_something_newer_over_a_loop_end_keeps_the_member_in_the_ride() {
    let volume = soundcraft_model::AutoParam::Volume;
    for mode in ["touch", "latch"] {
        let (mut app, kick, sec) = kick_ride(mode);
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
        app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
        app.run("automation.set_point", json!({"track": "Snare", "at": 0, "value": -20.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": mode})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume"]})).unwrap();
        let curve = |app: &SoundApp| app.engine.session().track(snare).unwrap().lane(&volume).unwrap().clone();
        let before = curve(&app);
        let edit = &mut app.engine.session_mut().edit;
        edit.loop_playback = true;
        edit.selection = soundcraft_time::Range::new(sec, 3 * sec);
        app.play_from_selection();
        play_frames(&mut app, 20);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, kick, -10.0, -15.0);
        play_frames(&mut app, 30);
        assert!(app.engine.transport.position < 2 * sec, "the loop is in its next round");
        // Still held over the loop end: something newer is undone.
        app.run("mix.mute", json!({"tracks": ["Bass"]})).unwrap();
        play_frames(&mut app, 2);
        app.run("edit.undo", json!({})).unwrap();
        assert_ne!(curve(&app), before, "{mode}: the earlier round's ride is still in the song");
        let key = (snare, "volume".to_string());
        assert!(app.write_pass.first.contains_key(&key), "{mode}: the member keeps the curve from before the pass");
        assert!(app.write_pass.carried.contains(&key) && app.carried.contains_key(&snare), "{mode}: and its place in the ride");
        let_go(&mut app);
        play_frames(&mut app, 2);
        app.pointer_down = true;
        crate::mix_window::move_track_fader(&mut app, kick, -15.0, -18.0);
        play_frames(&mut app, 5);
        // Undone while it is held, as far back as the start of the pass.
        for _ in 0..3 {
            if curve(&app) != before {
                app.run("edit.undo", json!({})).unwrap();
            }
        }
        assert_eq!(curve(&app), before, "{mode}: the whole ride is undone");
        play_frames(&mut app, 10);
        assert_eq!(curve(&app), before, "{mode}: nothing is written after Undo");
    }
}

/// A locate ends the undo step of a ride but not the Latch of its members. Undo of only the segment after the locate
/// leaves the first segment in the song, so the member goes on being written with the held fader.
#[test]
fn undo_of_only_the_segment_after_a_locate_keeps_the_latched_member_in_the_ride() {
    let volume = soundcraft_model::AutoParam::Volume;
    let (mut app, kick, sec) = kick_ride("latch");
    let snare = app.engine.session().track_by_name("Snare").unwrap().id;
    app.run("automation.clear", json!({"track": "Snare", "param": "volume"})).unwrap();
    app.run("mix.volume", json!({"tracks": ["Snare"], "db": 3.0})).unwrap();
    app.run("automation.set_point", json!({"track": "Snare", "at": 0, "value": -20.0})).unwrap();
    app.run("mix.automation_mode", json!({"tracks": ["Snare"], "mode": "latch"})).unwrap();
    app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["volume"]})).unwrap();
    let curve = |app: &SoundApp| app.engine.session().track(snare).unwrap().lane(&volume).unwrap().clone();
    app.run("transport.locate", json!({"at": sec})).unwrap();
    app.run("transport.play", json!({})).unwrap();
    play_frames(&mut app, 20);
    app.pointer_down = true;
    crate::mix_window::move_track_fader(&mut app, kick, -10.0, -15.0);
    play_frames(&mut app, 10);
    app.run("transport.locate", json!({"at": 4 * sec})).unwrap();
    play_frames(&mut app, 2);
    crate::mix_window::move_track_fader(&mut app, kick, -15.0, -18.0);
    play_frames(&mut app, 5);
    let_go(&mut app);
    play_frames(&mut app, 2);
    let first_segment = curve(&app);
    app.pointer_down = true;
    app.gesture = Some(super::Gesture::Fader { track: kick, start_db: -18.0, record: false });
    // Undo of the second segment only.
    app.run("edit.undo", json!({})).unwrap();
    let key = (snare, "volume".to_string());
    let kept = curve(&app);
    assert_ne!(kept, first_segment, "the second segment is taken back");
    assert!(kept.points.len() > 1, "and the first one stays");
    assert!(app.write_pass.first.contains_key(&key) && app.touched.contains(&snare), "the member stays latched");
    play_frames(&mut app, 10);
    assert_ne!(curve(&app), kept, "and goes on being written");
}

/// A linked send without a curve, ridden and let go of, then removed and brought back by Undo: its lane keeps what the
/// ride wrote until Stop, which steps it back to the level it had.
#[test]
fn a_removed_linked_send_without_a_curve_steps_back_at_stop_after_undo() {
    let lane = soundcraft_model::AutoParam::SendLevel(5);
    for mode in ["latch", "touch"] {
        let (mut app, kick, sec) = kick_ride("read");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": -20.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": mode})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
        app.run("transport.locate", json!({"at": sec})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 20);
        app.pointer_down = true;
        crate::mix_window::move_send_fader(&mut app, kick, 5, -8.0);
        play_frames(&mut app, 10);
        let_go(&mut app);
        play_frames(&mut app, 2);
        let kept = app.engine.send_generation(snare, 5);
        app.run("mix.send_remove", json!({"track": snare.0, "slot": 5})).unwrap();
        play_frames(&mut app, 5);
        let there = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[5].is_some();
        while !there(&app) || app.engine.send_generation(snare, 5) != kept {
            app.run("edit.undo", json!({})).unwrap();
        }
        play_frames(&mut app, 5);
        let stop = stop_pass(&mut app);
        let after = app.engine.session().track(snare).unwrap().lane(&lane).map_or(-20.0, |l| l.value_at(stop + sec, -20.0));
        assert!((after - -20.0).abs() < 0.5, "{mode}: after Stop the send plays {after}, not -20");
    }
}

/// A send of a linked ride that is removed or replaced while the held one is still down, and brought back by Undo: the
/// linked send goes on with the ride without a new move, and returns to its curve after it, in Touch as in Latch. With
/// another send in the held one's place, the next move takes the linked send on from its curve.
#[test]
fn undo_of_a_removed_send_takes_the_linked_sends_on_with_the_held_ride() {
    let lane = soundcraft_model::AutoParam::SendLevel(5);
    for (mode, lead_goes, replace) in
        [("touch", true, false), ("touch", true, true), ("touch", false, false), ("latch", true, false), ("latch", false, false)]
    {
        for gap in [2, 10] {
            for undo in [true, false] {
                // Without Undo: once the linked send is back on its curve.
                if !undo && !(lead_goes && replace && gap == 10) {
                    continue;
                }
                let case = format!("{mode}, held send goes: {lead_goes}, replaced: {replace}, gap {gap}, undo: {undo}");
                let (mut app, kick, sec) = kick_ride("read");
                let snare = app.engine.session().track_by_name("Snare").unwrap().id;
                app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
                for t in [kick, snare] {
                    app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 3.0})).unwrap();
                    app.run("automation.set_point", json!({"track": t.0, "param": "send_f_level", "at": 0, "value": -20.0})).unwrap();
                    app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": mode})).unwrap();
                }
                app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
                app.run("transport.locate", json!({"at": sec})).unwrap();
                app.run("transport.play", json!({})).unwrap();
                play_frames(&mut app, 20);
                app.pointer_down = true;
                crate::mix_window::move_send_fader(&mut app, kick, 5, -5.0);
                let level = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[5].as_ref().unwrap().level_db;
                let ridden = level(&app);
                play_frames(&mut app, 10);
                let goes = if lead_goes { kick } else { snare };
                let kept = app.engine.send_generation(goes, 5);
                app.run("mix.send_remove", json!({"track": goes.0, "slot": 5})).unwrap();
                if replace {
                    app.run("mix.send", json!({"track": goes.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
                }
                play_frames(&mut app, gap);
                let expected = if undo {
                    while app.engine.send_generation(goes, 5) != kept {
                        app.run("edit.undo", json!({})).unwrap();
                    }
                    ridden
                } else {
                    crate::mix_window::move_send_fader(&mut app, kick, 5, -5.0);
                    assert!((level(&app) - -25.0).abs() < 0.5, "{case}: from its curve, not from {ridden}: {}", level(&app));
                    level(&app)
                };
                play_frames(&mut app, 10);
                let at = app.engine.transport.position - sec / 10;
                let_go(&mut app);
                play_frames(&mut app, 20);
                let stop = stop_pass(&mut app);
                let plays = |at| app.engine.session().track(snare).unwrap().lane(&lane).unwrap().value_at(at, 0.0);
                assert!((plays(at) - expected).abs() < 0.5, "{case}: rides at {}, not {expected}", plays(at));
                assert!((plays(stop + sec) - -20.0).abs() < 0.5, "{case}: the curve after the ride stays: {}", plays(stop + sec));
            }
        }
    }
}

/// A linked send removed during the ride stays with it until Undo brings it back, also when the held send was moved on
/// meanwhile, or another send was in its slot for a while: it returns to its curve after the ride.
#[test]
fn undo_of_a_removed_linked_send_takes_it_on_after_a_move_or_another_send() {
    let lane = soundcraft_model::AutoParam::SendLevel(5);
    for replaced in [false, true] {
        let (mut app, kick, sec) = kick_ride("read");
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.new_bus", json!({"name": "Ride"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 5, "bus": "Ride", "level_db": 3.0})).unwrap();
            app.run("automation.set_point", json!({"track": t.0, "param": "send_f_level", "at": 0, "value": -20.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_f_level"]})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        play_frames(&mut app, 20);
        app.pointer_down = true;
        crate::mix_window::move_send_fader(&mut app, kick, 5, -5.0);
        play_frames(&mut app, 10);
        let kept = app.engine.send_generation(snare, 5);
        app.run("mix.send_remove", json!({"track": snare.0, "slot": 5})).unwrap();
        play_frames(&mut app, 4);
        if replaced {
            app.run("mix.send", json!({"track": snare.0, "slot": 5, "bus": "Ride", "level_db": 0.0})).unwrap();
        } else {
            crate::mix_window::move_send_fader(&mut app, kick, 5, -6.0);
        }
        play_frames(&mut app, 4);
        let there = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[5].is_some();
        while !there(&app) || app.engine.send_generation(snare, 5) != kept {
            app.run("edit.undo", json!({})).unwrap();
        }
        play_frames(&mut app, 10);
        let_go(&mut app);
        play_frames(&mut app, 20);
        let stop = stop_pass(&mut app);
        let after = app.engine.session().track(snare).unwrap().lane(&lane).unwrap().value_at(stop + sec, 0.0);
        assert!((after - -20.0).abs() < 0.5, "replaced: {replaced}: the curve after the ride stays at {after}");
    }
}

/// The words of the recovery offer's warning that the session file is newer.
const RECOVERY_NEWER: &str = "saved after this autosave";

/// The offer of the leftover autosave under `root`, drawn: whether it warns that its session file is newer, and whether
/// Recover is there to press.
fn recovery_offer(root: &std::path::Path) -> (bool, bool) {
    use egui_kittest::kittest::Queryable;
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.autosave_dir = None;
    app.leftovers = soundcraft_engine::autosave::leftovers(root);
    assert_eq!(app.leftovers.len(), 1, "the unsaved work is offered");
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(|ctx| {
            crate::framework::install_headless(ctx);
            crate::fonts::install(ctx, true);
        })
        .with_size(egui::vec2(1200.0, 800.0))
        .build_ui_state(|ui, app: &mut SoundApp| crate::recovery::show(app, ui.ctx()), app);
    h.run_steps(3);
    (h.query_by_label_contains(RECOVERY_NEWER).is_some(), h.query_by_label("Recover").is_some())
}

/// When the session file was saved after the autosave, the recovery offer says so before Recover can be pressed, so the
/// older copy isn't taken for the newest work. An older session file gets no such warning.
#[test]
fn the_recovery_offer_warns_when_its_session_file_was_saved_after_the_autosave() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Song.scraft");
    let root = dir.path().join("Autosave");
    let mut earlier = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    earlier.autosave_dir = Some(root.clone());
    earlier.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    earlier.run("session.save_as", json!({"path": path})).unwrap();
    earlier.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
    earlier.close_autosave();
    drop(earlier);
    let saved = soundcraft_engine::autosave::leftovers(&root)[0].saved;
    let set_time = |t| std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();

    set_time(saved - Duration::from_secs(2));
    assert_eq!(recovery_offer(&root), (false, true), "a session file older than the autosave");
    set_time(saved + Duration::from_secs(2));
    assert_eq!(recovery_offer(&root), (true, true), "a session file saved after the autosave");
}

/// A language switch reorders the CJK font fallbacks, so the fonts must be installed again rather
/// than keeping the order the first install froze. `fonts_ready` stays set through it, so the
/// interface is still laid out in the pass that reinstalls them.
#[test]
fn a_language_switch_reinstalls_the_fonts() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let ctx = egui::Context::default();
    let pass = |app: &mut SoundApp| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(ui.ctx()));
        out.textures_delta.clear();
    };
    pass(&mut app);
    pass(&mut app);
    assert!(app.fonts_ready, "fonts settle after the first two passes");
    // A face no install gives: it lasts exactly as long as the definitions it was added to.
    const MARKER: &str = "test-marker";
    let marked = || ctx.fonts(|fonts| fonts.definitions().font_data.contains_key(MARKER));
    let face = egui::FontDefinitions::default().font_data.values().next().map(|face| (**face).clone()).expect("egui's default faces");
    ctx.add_font(egui::FontInsert::new(MARKER, face, Vec::new()));
    pass(&mut app);
    assert!(marked(), "an unchanged language keeps the installed fonts");
    app.ui.language = crate::localization::Language::SimplifiedChinese;
    pass(&mut app);
    assert!(app.fonts_ready, "the interface is still drawn while the fonts are installed again");
    pass(&mut app);
    assert!(!marked(), "a language switch installs the fonts again");
}
