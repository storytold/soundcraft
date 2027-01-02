//! Pro Tools keys for commands that had none: Grid and Nudge values, Commands Focus nudging and selection
//! keys, playlists, F12, Ctrl+Tab off macOS, the window keys and the Cmd+6/7 tool keys.

use egui::os::OperatingSystem;
use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, vec2};
use serde_json::json;
use soundcraft_engine::TransportRequest;
use soundcraft_model::{ChannelFormat, ClipContent, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog, menus, shortcuts};

const MAC_CMD: Modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
const PC_CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
const OSES: [(OperatingSystem, Modifiers); 3] =
    [(OperatingSystem::Mac, MAC_CMD), (OperatingSystem::Windows, PC_CTRL), (OperatingSystem::Nix, PC_CTRL)];
const ALT_SHIFT: Modifiers = Modifiers { alt: true, shift: true, ..Modifiers::NONE };

fn keys(key: Key, modifiers: Modifiers) -> Vec<Event> {
    let presses = [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
    [Event::ModifiersChanged(modifiers)].into_iter().chain(presses).collect()
}

fn press(ctx: &egui::Context, app: &mut SoundApp, key: Key, modifiers: Modifiers) {
    ctx.run_ui(RawInput { events: keys(key, modifiers), ..Default::default() }, |ui| shortcuts::handle(app, ui.ctx())).textures_delta.clear();
}

fn rig(os: OperatingSystem) -> (egui::Context, SoundApp) {
    let ctx = egui::Context::default();
    ctx.set_os(os);
    (ctx, SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()))
}

fn start(app: &SoundApp) -> i64 {
    app.engine.session().edit.selection.start
}

#[test]
fn selection_audition_chords_queue_the_six_ranges_on_each_platform() {
    use soundcraft_time::Range;

    for (os, command) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("edit.select", json!({"start": 400, "end": 600})).unwrap();
        app.run("options.pre_roll", json!({"length": 30})).unwrap();
        app.run("options.post_roll", json!({"length": 20})).unwrap();
        let command_alt = Modifiers { alt: true, ..command };
        for (key, mods, from, to) in [
            (Key::ArrowLeft, Modifiers::ALT, 370, 400),
            (Key::ArrowRight, command, 600, 620),
            (Key::ArrowLeft, command, 400, 420),
            (Key::ArrowLeft, command_alt, 370, 420),
            (Key::ArrowRight, Modifiers::ALT, 570, 600),
            (Key::ArrowRight, command_alt, 570, 620),
        ] {
            press(&ctx, &mut app, key, mods);
            assert_eq!(
                std::mem::take(&mut app.engine.transport_requests),
                [TransportRequest::AuditionRange(Range::new(from, to))],
                "{os:?} {key:?} {mods:?}"
            );
        }
        for key in [Key::ArrowLeft, Key::ArrowRight] {
            press(&ctx, &mut app, key, Modifiers::NONE);
        }
        assert!(app.engine.transport_requests.is_empty());
        assert_eq!(app.engine.session().edit.selection, Range::new(400, 600));
    }
}

#[test]
fn selection_audition_chords_leave_a_focused_text_field_alone() {
    let (ctx, mut app) = rig(OperatingSystem::Mac);
    app.run("edit.select", json!({"start": 400, "end": 600})).unwrap();
    app.run("options.post_roll", json!({"length": 20})).unwrap();
    let id = egui::Id::unique("audition-test-field");
    let mut text = String::from("Track name");
    ctx.run_ui(RawInput::default(), |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(id)).request_focus();
    })
    .textures_delta
    .clear();

    let raw = RawInput { events: keys(Key::ArrowRight, MAC_CMD), ..Default::default() };
    ctx.run_ui(raw, |ui| {
        ui.add(egui::TextEdit::singleline(&mut text).id(id));
        shortcuts::handle(&mut app, ui.ctx());
        assert_eq!(ui.ctx().memory(|m| m.focused()), Some(id));
    })
    .textures_delta
    .clear();
    assert!(app.engine.transport_requests.is_empty());
}

#[test]
fn go_to_end_uses_option_return_on_mac_and_ctrl_enter_elsewhere() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        let end = app.engine.session().content_end();
        let (go, other) = if os == OperatingSystem::Mac { (Modifiers::ALT, Modifiers::CTRL) } else { (cmd, Modifiers::ALT) };
        app.run("transport.locate", json!({"at": 1})).unwrap();
        for mods in [other, Modifiers { shift: true, ..go }] {
            press(&ctx, &mut app, Key::Enter, mods);
            assert_eq!(start(&app), 1, "{os:?}");
        }
        press(&ctx, &mut app, Key::Enter, go);
        assert_eq!(start(&app), end, "{os:?}");
        app.run("transport.locate", json!({"at": 1})).unwrap();
        press(&ctx, &mut app, Key::End, Modifiers::NONE);
        assert_eq!(start(&app), end, "{os:?}");
        press(&ctx, &mut app, Key::Enter, Modifiers::NONE);
        assert!(matches!(app.dialogs.open, Some(Dialog::MemoryLocation(_))), "{os:?}");
    }
}

#[test]
fn control_n_toggles_insertion_only_on_mac_and_leaves_new_session_available() {
    let shortcut = menus::shortcut_for("options.insertion_follows_playback").unwrap();
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        let mac = os == OperatingSystem::Mac;
        assert_eq!(shortcuts::shortcut_label(&shortcut, mac), if mac { "Ctrl+N" } else { "" });
        app.run("options.keyboard_focus", json!({"focus": "none"})).unwrap();
        let follows = app.engine.session().edit.insertion_follows_playback;
        press(&ctx, &mut app, Key::N, Modifiers::NONE);
        assert_eq!(app.engine.session().edit.insertion_follows_playback, follows, "{os:?}");
        if mac {
            press(&ctx, &mut app, Key::N, Modifiers::CTRL);
            assert_eq!(app.engine.session().edit.insertion_follows_playback, !follows);
        }
        let before_new = app.engine.session().edit.insertion_follows_playback;
        press(&ctx, &mut app, Key::N, cmd);
        assert!(matches!(app.dialogs.open, Some(Dialog::NewSession { .. })), "{os:?}");
        assert_eq!(app.engine.session().edit.insertion_follows_playback, before_new, "{os:?}");
    }
}

#[test]
fn shift_equals_and_minus_step_the_grid_value_and_with_alt_the_nudge_value() {
    for (os, _) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("view.grid", json!({"value": "1/16"})).unwrap();
        app.run("view.nudge", json!({"value": "1/16"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        press(&ctx, &mut app, Key::Plus, Modifiers::SHIFT);
        press(&ctx, &mut app, Key::Minus, Modifiers::SHIFT);
        press(&ctx, &mut app, Key::Minus, Modifiers::SHIFT);
        let up = if os == OperatingSystem::Mac { Key::Equals } else { Key::Plus };
        press(&ctx, &mut app, up, ALT_SHIFT);
        press(&ctx, &mut app, up, ALT_SHIFT);
        press(&ctx, &mut app, Key::Minus, ALT_SHIFT);
        let edit = &app.engine.session().edit;
        assert_eq!((edit.grid.label(), edit.nudge.label()), ("1/32 note".to_string(), "1/8 note".to_string()), "{os:?}");
        assert_eq!(start(&app), 48_000, "{os:?}");
        press(&ctx, &mut app, Key::Plus, Modifiers::NONE);
        assert!(start(&app) > 48_000, "{os:?}");
    }
}

#[test]
fn commands_focus_nudges_matches_the_selections_plays_and_redoes() {
    for (os, _) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("view.nudge", json!({"value": {"samples": 100}})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        let mut at = vec![];
        for key in [Key::Period, Key::Slash, Key::Comma, Key::M] {
            press(&ctx, &mut app, key, Modifiers::NONE);
            at.push(start(&app));
        }
        assert_eq!(at, [48_100, 49_100, 49_000, 48_000], "{os:?}");
        press(&ctx, &mut app, Key::Z, Modifiers::NONE);
        assert_eq!(start(&app), 49_000, "{os:?}");
        press(&ctx, &mut app, Key::Z, Modifiers::SHIFT);
        assert_eq!(start(&app), 48_000, "{os:?}");

        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        press(&ctx, &mut app, Key::O, Modifiers::NONE);
        let edit_selection = app.engine.session().edit.selection;
        assert_eq!(app.engine.session().edit.timeline_selection, edit_selection, "{os:?}");
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 10})).unwrap();
        press(&ctx, &mut app, Key::Num0, Modifiers::NONE);
        assert_eq!(app.engine.session().edit.selection, edit_selection, "{os:?}");

        app.engine.transport_requests.clear();
        press(&ctx, &mut app, Key::OpenBracket, Modifiers::NONE);
        press(&ctx, &mut app, Key::CloseBracket, Modifiers::NONE);
        assert_eq!(
            app.engine.transport_requests,
            [
                TransportRequest::PlaySelection,
                TransportRequest::Locate(48_000),
                TransportRequest::PlayRange(soundcraft_time::Range::new(48_000, 96_000))
            ],
            "{os:?}"
        );
    }
}

#[test]
fn commands_focus_shift_p_and_semicolon_extend_the_selection_onto_shown_tracks() {
    for (os, _) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("track.move_to_new_folder", json!({"tracks": ["Bass"], "name": "Low"})).unwrap();
        app.run("track.folder_toggle", json!({"track": "Low", "open": false})).unwrap();
        app.run("track.hide", json!({"tracks": ["Hats"], "hidden": true})).unwrap();
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Snare"], "start": 48_000, "end": 96_000})).unwrap();
        press(&ctx, &mut app, Key::P, Modifiers::SHIFT);
        press(&ctx, &mut app, Key::Colon, Modifiers::SHIFT);
        press(&ctx, &mut app, Key::Semicolon, Modifiers::SHIFT);
        let s = app.engine.session();
        let names: Vec<&str> = s.edit.selected_tracks.iter().map(|t| s.track(*t).unwrap().name.as_str()).collect();
        assert_eq!(names, ["Kick", "Snare", "Low", "Pad"], "{os:?}");
        assert_eq!((s.edit.selection.start, s.edit.selection.end), (48_000, 96_000), "{os:?}");
    }
}

#[test]
fn alt_shift_and_shift_right_keys_work_the_playlists() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        let first = app.engine.session().track(kick).unwrap().clips()[0].range();
        let third = first.len() / 3;
        let select = |app: &mut SoundApp, part: i64| {
            let start = first.start + part * third;
            app.run("edit.select", json!({"tracks": ["Kick"], "start": start, "end": start + third})).unwrap();
        };
        select(&mut app, 0);
        let playlists = |app: &SoundApp| {
            let t = app.engine.session().track(kick).unwrap();
            (t.playlists.iter().map(|p| p.clips.len()).collect::<Vec<_>>(), t.active_playlist)
        };
        let main = playlists(&app).0[0];

        press(&ctx, &mut app, Key::ArrowDown, ALT_SHIFT);
        assert_eq!(playlists(&app), (vec![main, 1], 1), "{os:?}: copied to a new playlist, now shown");
        press(&ctx, &mut app, Key::ArrowRight, Modifiers { shift: true, ..cmd });
        app.run("track.playlist_select", json!({"index": 0})).unwrap();
        select(&mut app, 1);
        press(&ctx, &mut app, Key::ArrowUp, ALT_SHIFT);
        assert_eq!(playlists(&app).0[1], 2, "{os:?}: copied to the target playlist");
        select(&mut app, 2);
        press(&ctx, &mut app, Key::T, ALT_SHIFT);
        assert_eq!(playlists(&app).0[1], 3, "{os:?}: moved to the target playlist");
        select(&mut app, 0);
        press(&ctx, &mut app, Key::N, ALT_SHIFT);
        assert_eq!(playlists(&app).0.len(), 3, "{os:?}: moved to a new playlist");
        press(&ctx, &mut app, Key::ArrowRight, Modifiers::SHIFT);
        assert_eq!(playlists(&app).1, 1, "{os:?}: the target playlist is shown");
    }
}

#[test]
fn f12_records_ctrl_tab_goes_back_off_macos_and_cmd_alt_tab_toggles_tab_to_transient() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        press(&ctx, &mut app, Key::F12, Modifiers::NONE);
        assert_eq!(app.engine.transport_requests.last(), Some(&TransportRequest::Record(soundcraft_engine::io::OverEditLocked::Ask)), "{os:?}");

        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].range();
        let mid = clip.start + clip.len() / 2;
        app.run("edit.select", json!({"tracks": ["Kick"], "start": mid, "end": mid})).unwrap();
        press(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        assert_eq!(start(&app), clip.end, "{os:?}");
        let mac = os == OperatingSystem::Mac;
        press(&ctx, &mut app, Key::Tab, if mac { Modifiers::CTRL } else { cmd });
        assert_eq!(start(&app), if mac { clip.end } else { clip.start }, "{os:?}: Ctrl+Tab");
        app.run("edit.select", json!({"tracks": ["Kick"], "start": mid, "end": mid})).unwrap();
        press(&ctx, &mut app, Key::Tab, Modifiers::ALT);
        assert_eq!(start(&app), clip.start, "{os:?}: Alt+Tab");

        let transient = app.engine.session().edit.tab_to_transient;
        let at = start(&app);
        press(&ctx, &mut app, Key::Tab, Modifiers { alt: true, ..cmd });
        assert_eq!((app.engine.session().edit.tab_to_transient, start(&app)), (!transient, at), "{os:?}");
    }
}

#[test]
fn window_keys_open_their_windows() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        for key in [Key::Num7, Key::Num6, Key::Equals, Key::Quote] {
            press(&ctx, &mut app, key, Modifiers::ALT);
        }
        press(&ctx, &mut app, Key::K, Modifiers::SHIFT);
        press(&ctx, &mut app, Key::J, Modifiers { alt: true, ..cmd });
        let ui = &app.ui;
        assert!(
            ui.show_universe && ui.show_clip_effects && ui.show_event_list && ui.show_task_manager && ui.show_midi_keyboard && ui.show_configurations,
            "{os:?}"
        );
        for key in [Key::I, Key::J] {
            app.run("window.workspace_close", json!({})).unwrap();
            press(&ctx, &mut app, key, Modifiers::ALT);
            assert!(app.ui.show_workspace, "{os:?}: Alt+{key:?}");
        }
    }
}

/// With the selections unlinked, the keys that go from clip edge to clip edge move the edit insertion alone (#1925).
#[test]
fn unlinked_clip_edge_keys_leave_the_timeline_selection() {
    for (os, _) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 1})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
        let mut edges: Vec<_> =
            app.engine.session().track_by_name("Kick").unwrap().clips().iter().flat_map(|c| [c.start, c.end()]).filter(|x| *x > 1).collect();
        edges.sort_unstable();
        edges.dedup();
        let mut at = vec![];
        for key in [Key::Quote, Key::Quote, Key::L] {
            press(&ctx, &mut app, key, Modifiers::NONE);
            at.push(start(&app));
        }
        assert_eq!(at, [edges[0], edges[1], edges[0]], "{os:?}");
        assert_eq!(app.engine.session().edit.timeline_selection, soundcraft_time::Range::point(1), "{os:?}");
    }
}

/// The keys that go from clip edge to clip edge keep the selected clips, and Restore Last Selection goes back to the range
/// they started from, linked or not.
#[test]
fn clip_edge_keys_keep_the_selected_clips_and_the_way_back() {
    for linked in [true, false] {
        let (ctx, mut app) = rig(OperatingSystem::Mac);
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("options.link_timeline_edit", json!({"value": linked})).unwrap();
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].clone();
        app.run("edit.select", json!({"clips": [clip.id.0]})).unwrap();
        press(&ctx, &mut app, Key::Quote, Modifiers::NONE);
        assert_eq!(start(&app), clip.end(), "linked: {linked}");
        assert_eq!(app.engine.session().edit.selected_clips, [clip.id], "linked: {linked}");
        app.run("edit.restore_last_selection", json!({})).unwrap();
        assert_eq!(app.engine.session().edit.selection, clip.range(), "linked: {linked}");
    }
}

/// Modified arrow keys stay with the global shortcuts, while an unmodified arrow still moves the selected note.
#[test]
fn the_piano_roll_leaves_modified_arrows_to_the_shortcuts() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"], "start": 400, "end": 600})).unwrap();
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Windows);
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let frame = |app: &mut SoundApp, events: Vec<Event>| {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    };
    for _ in 0..6 {
        frame(&mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    frame(&mut app, vec![Event::PointerMoved(body.center())]);
    app.midi.selected = vec![0];
    let pitch = |app: &SoundApp| {
        let clip = soundcraft_ui_egui::midi_editor::target_clip(app).unwrap();
        match &app.engine.session().find_clip(clip).unwrap().1.content {
            ClipContent::Midi { sequence } => sequence.notes[0].pitch,
            _ => panic!("not a MIDI clip"),
        }
    };
    let notes = |app: &SoundApp| {
        let clip = soundcraft_ui_egui::midi_editor::target_clip(app).unwrap();
        match &app.engine.session().find_clip(clip).unwrap().1.content {
            ClipContent::Midi { sequence } => sequence.notes.clone(),
            _ => panic!("not a MIDI clip"),
        }
    };
    let before = pitch(&app);
    let notes_before = notes(&app);
    app.run("options.post_roll", json!({"length": 20})).unwrap();
    frame(&mut app, keys(Key::ArrowRight, PC_CTRL));
    assert_eq!(
        std::mem::take(&mut app.engine.transport_requests),
        [TransportRequest::AuditionRange(soundcraft_time::Range::new(600, 620))],
        "Ctrl+Right auditions the post-roll while the real piano roll is under the pointer"
    );
    assert!(!app.is_playing());
    assert_eq!(app.engine.session().edit.selection, soundcraft_time::Range::new(400, 600));
    assert_eq!(notes(&app), notes_before, "audition leaves every piano-roll note unchanged");
    for modifiers in [ALT_SHIFT, Modifiers::ALT, PC_CTRL, Modifiers::CTRL] {
        frame(&mut app, keys(Key::ArrowUp, modifiers));
    }
    frame(&mut app, keys(Key::ArrowRight, Modifiers::SHIFT));
    assert_eq!(pitch(&app), before);
    frame(&mut app, keys(Key::ArrowUp, Modifiers::NONE));
    assert_eq!(pitch(&app), before + 1);
}

/// The same audition chord remains available when the visible MIDI Editor shows its empty state.
#[test]
fn audition_chords_work_over_the_empty_midi_editor_without_creating_or_editing_notes() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let empty_track = app.engine.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Empty MIDI"));
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": [empty_track.0], "start": 400, "end": 600})).unwrap();
    app.run("options.post_roll", json!({"length": 20})).unwrap();
    let ctx = egui::Context::default();
    ctx.set_os(OperatingSystem::Mac);
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let frame = |app: &mut SoundApp, events: Vec<Event>| {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    };
    for _ in 0..6 {
        frame(&mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    frame(&mut app, vec![Event::PointerMoved(body.center())]);
    assert!(app.engine.session().track(empty_track).unwrap().clips().is_empty());
    frame(&mut app, keys(Key::ArrowRight, MAC_CMD));
    assert_eq!(
        app.engine.transport_requests,
        [TransportRequest::AuditionRange(soundcraft_time::Range::new(600, 620))],
        "Cmd+Right auditions the post-roll over the visible empty-state panel"
    );
    assert_eq!(app.engine.session().edit.selection, soundcraft_time::Range::new(400, 600));
    assert!(app.engine.session().track(empty_track).unwrap().clips().is_empty(), "audition does not create a MIDI clip");
}

/// Shift+Up moves the selection to the same note an octave above, past intervening notes in the chord.
#[test]
fn the_piano_roll_selection_follows_notes_the_arrows_move_past_others() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let frame = |app: &mut SoundApp, events: Vec<Event>| {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    };
    for _ in 0..6 {
        frame(&mut app, vec![]);
    }
    let body = ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    frame(&mut app, vec![Event::PointerMoved(body.center())]);
    let notes = |app: &SoundApp| {
        let clip = soundcraft_ui_egui::midi_editor::target_clip(app).unwrap();
        match &app.engine.session().find_clip(clip).unwrap().1.content {
            ClipContent::Midi { sequence } => sequence.notes.clone(),
            _ => panic!("not a MIDI clip"),
        }
    };
    // The first chord's lowest note, an octave up, sorts after the other chord notes.
    let first = notes(&app)[0];
    app.midi.selected = vec![0];
    for octaves in 1..=2u8 {
        frame(&mut app, keys(Key::ArrowUp, Modifiers::SHIFT));
        let &[i] = app.midi.selected.as_slice() else { panic!("selection {:?}", app.midi.selected) };
        assert_ne!(i, 0);
        assert_eq!((notes(&app)[i].start, notes(&app)[i].pitch), (first.start, first.pitch + 12 * octaves));
    }
}

#[test]
fn shift_tab_extends_the_selection_and_tab_to_transient_stops_on_hits() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        let sel = |app: &SoundApp| {
            let r = app.engine.session().edit.selection;
            (r.start, r.end)
        };
        let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].range();
        let mid = clip.start + clip.len() / 2;
        app.run("edit.select", json!({"tracks": ["Kick"], "start": mid, "end": mid})).unwrap();
        press(&ctx, &mut app, Key::Tab, Modifiers::SHIFT);
        assert_eq!(sel(&app), (mid, clip.end), "{os:?}");
        let back_extend = if os == OperatingSystem::Mac { ALT_SHIFT } else { Modifiers { shift: true, ..cmd } };
        press(&ctx, &mut app, Key::Tab, back_extend);
        assert_eq!(sel(&app), (clip.start, clip.end), "{os:?}");

        press(&ctx, &mut app, Key::Tab, Modifiers { alt: true, ..cmd });
        app.run("edit.select", json!({"start": clip.start})).unwrap();
        press(&ctx, &mut app, Key::Tab, Modifiers::NONE);
        let hit = start(&app);
        assert!(hit > clip.start + 480 && hit < clip.end, "{os:?}: {hit}");
        press(&ctx, &mut app, Key::Tab, if os == OperatingSystem::Mac { Modifiers::ALT } else { cmd });
        assert_eq!(start(&app), clip.start, "{os:?}");
    }
}

#[test]
fn cmd_6_and_7_choose_the_pencil_and_the_smart_tool() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
        press(&ctx, &mut app, Key::Num6, cmd);
        assert_eq!(app.engine.session().edit.tool.id(), "pencil", "{os:?}");
        if os == OperatingSystem::Mac {
            press(&ctx, &mut app, Key::Num7, Modifiers::CTRL);
            assert_eq!(app.engine.session().edit.tool.id(), "pencil", "the Mac's Control+7 is not Cmd+7");
        }
        press(&ctx, &mut app, Key::Num7, cmd);
        assert_eq!(app.engine.session().edit.tool.id(), "smart", "{os:?}");
    }
}

/// What egui-winit sends for a real press of the `key` key with Shift and Cmd (Ctrl off macOS) held: the
/// modifier keys first, each with its own `ModifiersChanged`, then the key by the name the layout gives
/// it, with its US-layout position as `physical_key`, and no `Text` while Cmd or Ctrl is down.
fn host_chord(os: OperatingSystem, cmd: Modifiers, logical: Key, physical: Key) -> Vec<Event> {
    let command_key = if os == OperatingSystem::Mac { Key::SuperLeft } else { Key::ControlLeft };
    let shift_held = Modifiers { shift: true, ..cmd };
    let key = |key, physical_key, pressed, modifiers| Event::Key { key, physical_key, pressed, repeat: false, modifiers };
    vec![
        key(command_key, Some(command_key), true, Modifiers::NONE),
        Event::ModifiersChanged(cmd),
        key(Key::ShiftLeft, Some(Key::ShiftLeft), true, cmd),
        Event::ModifiersChanged(shift_held),
        key(logical, Some(physical), true, shift_held),
        key(logical, Some(physical), false, shift_held),
    ]
}

fn host_pass(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
    ctx.run_ui(RawInput { events, ..Default::default() }, |ui| shortcuts::handle(app, ui.ctx())).textures_delta.clear();
}

/// Cmd+Shift+. is All MIDI Notes Off (Pro Tools p.1061), also under Commands Keyboard Focus, where a
/// bare `.` nudges. macOS reports the key from the layout's Cmd table as `.`; Windows and Linux report
/// `>`, which egui has no key for, so the key arrives by its position.
#[test]
fn a_host_cmd_shift_period_turns_all_notes_off_and_does_not_nudge() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        app.engine.transport_requests.clear();
        host_pass(&ctx, &mut app, host_chord(os, cmd, Key::Period, Key::Period));
        assert_eq!(app.engine.transport_requests, [TransportRequest::AllNotesOff], "{os:?}");
        assert_eq!(start(&app), 48_000, "{os:?}: the chord nudged the selection");
    }
}

/// Cmd+. (Ctrl+. off macOS) cancels the record take, also under Commands Keyboard
/// Focus, where a bare `.` nudges.
#[test]
fn cmd_period_cancels_the_take_and_does_not_nudge() {
    for (os, cmd) in OSES {
        let (ctx, mut app) = rig(os);
        app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        app.engine.transport_requests.clear();
        press(&ctx, &mut app, Key::Period, cmd);
        assert_eq!(app.engine.transport_requests, [TransportRequest::CancelTake], "{os:?}");
        assert_eq!(start(&app), 48_000, "{os:?}: the chord nudged the selection");
    }
}

/// Shift+/ is Link Timeline and Edit Selection. Every platform reports that press as `?`.
#[test]
fn a_host_shift_slash_toggles_link_timeline_and_edit_selection() {
    for (os, _) in OSES {
        let (ctx, mut app) = rig(os);
        let linked = app.engine.session().edit.link_timeline_edit;
        let shift = Modifiers::SHIFT;
        let key = |key, physical_key, pressed| Event::Key { key, physical_key, pressed, repeat: false, modifiers: shift };
        host_pass(
            &ctx,
            &mut app,
            vec![Event::ModifiersChanged(shift), key(Key::Questionmark, Some(Key::Slash), true), key(Key::Questionmark, Some(Key::Slash), false)],
        );
        assert_ne!(app.engine.session().edit.link_timeline_edit, linked, "{os:?}");
    }
}

#[test]
fn on_macos_command_comma_opens_preferences_and_elsewhere_control_comma_does_not() {
    for (os, command) in OSES {
        let (ctx, mut app) = rig(os);
        press(&ctx, &mut app, Key::Comma, command);
        assert_eq!(app.ui.show_preferences, os == OperatingSystem::Mac, "{os:?}");
    }
}
