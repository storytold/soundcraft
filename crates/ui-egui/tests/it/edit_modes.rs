use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::edit::{RELATIVE_GRID, SHUFFLE_LOCK, SNAP_TO_GRID};
use soundcraft_model::{Clip, ClipId, EditMode, Source, SourceId, TrackId};
use soundcraft_ui_egui::{Services, SoundApp, edit_window};

const SEC: i64 = 48_000;

fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn key(key: Key) -> Vec<Event> {
    chord(key, Modifiers::NONE)
}

fn chord(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false].map(|pressed| key_event(key, pressed, modifiers)).to_vec()
}

fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
}

fn app(mode: &str, tool: &str, spans: &[(i64, i64)]) -> (SoundApp, egui::Context, TrackId, Vec<ClipId>) {
    let (app, ctx, tracks, ids) = tracks(mode, tool, &[spans]);
    (app, ctx, tracks[0], ids)
}

fn tracks(mode: &str, tool: &str, lanes: &[&[(i64, i64)]]) -> (SoundApp, egui::Context, Vec<TrackId>, Vec<ClipId>) {
    let mut e = Engine::default();
    let made = e.execute("track.new", &json!({"count": lanes.len()})).unwrap()["tracks"].clone();
    let tracks: Vec<TrackId> = (0..lanes.len()).map(|i| TrackId(made[i].as_u64().unwrap())).collect();
    let s = e.session_mut();
    s.sources.push(Source {
        id: SourceId(7),
        name: "src".into(),
        path: "src.wav".into(),
        channels: 1,
        frames: 20 * SEC as u64,
        sample_rate: 48_000,
        format: soundcraft_model::FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    });
    let mut ids = Vec::new();
    for (t, spans) in tracks.iter().zip(lanes) {
        for &(start, len) in *spans {
            let id = s.new_clip_id();
            s.track_mut(*t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(id, "c", SourceId(7), start, start, len));
            ids.push(id);
        }
    }
    e.execute("edit.mode", &json!({"mode": mode})).unwrap();
    e.execute("edit.tool", &json!({"tool": tool})).unwrap();
    e.execute("view.zoom_set", &json!({"samples_per_px": 400.0})).unwrap();
    let mut app = SoundApp::new(e, None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    (app, ctx, tracks, ids)
}

fn point(app: &SoundApp, t: TrackId, at: i64) -> Pos2 {
    let s = app.engine.session();
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == t.0).unwrap().1;
    let x = edit_window::x_of(s, Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), at);
    pos2(x, row[1] + s.track(t).unwrap().height.points() * 0.75)
}

fn drag(ctx: &egui::Context, app: &mut SoundApp, t: TrackId, from: i64, to: i64) {
    let (from, to) = (point(app, t, from), point(app, t, to));
    drag_between(ctx, app, from, to);
}

fn drag_between(ctx: &egui::Context, app: &mut SoundApp, from: Pos2, to: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(from)]);
    frame(ctx, app, vec![button(from, true)]);
    let started = from + vec2(7.0_f32.copysign(to.x - from.x), 0.0);
    for k in 0..=5 {
        frame(ctx, app, vec![Event::PointerMoved(started + (to - started) * (k as f32 / 5.0))]);
    }
    frame(ctx, app, vec![button(to, false)]);
    frame(ctx, app, vec![]);
}

fn click(ctx: &egui::Context, app: &mut SoundApp, at: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(at)]);
    frame(ctx, app, vec![button(at, true)]);
    frame(ctx, app, vec![button(at, false)]);
}

fn starts(app: &SoundApp, ids: &[ClipId]) -> Vec<i64> {
    ids.iter().map(|id| app.engine.session().find_clip(*id).unwrap().1.start).collect()
}

#[test]
fn shuffle_drags_swap_clips() {
    let (mut app, ctx, t, ids) = app("shuffle", "grabber", &[(0, SEC), (SEC, SEC)]);
    drag(&ctx, &mut app, t, SEC * 3 / 2, SEC / 2 - 2000);
    assert_eq!(starts(&app, &ids), vec![SEC, 0]);
}

#[test]
fn grid_drags_snap_the_dragged_clip_not_the_one_under_the_pointer() {
    let (mut app, ctx, t, ids) = app("grid", "grabber", &[(1000, SEC), (3 * SEC + 777, SEC)]);
    let s = app.engine.session();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    drag(&ctx, &mut app, t, SEC / 2, 3 * SEC + SEC / 2);
    assert_eq!(starts(&app, &ids[..1])[0] % step, 0);
}

#[test]
fn spot_clicks_open_the_spot_dialog() {
    let (mut app, ctx, t, ids) = app("spot", "grabber", &[(SEC, SEC)]);
    let at = point(&app, t, SEC * 3 / 2);
    click(&ctx, &mut app, at);
    frame(&ctx, &mut app, vec![]);
    assert_eq!(app.dialogs.open_name(), Some("spot"));
    frame(&ctx, &mut app, vec![Event::Text("4.5".into())]);
    frame(&ctx, &mut app, key(Key::Enter));
    assert!(app.dialogs.open.is_none());
    assert_eq!(starts(&app, &ids), vec![SEC * 9 / 2]);
}

#[test]
fn spot_drags_ask_where_before_moving() {
    let (mut app, ctx, t, ids) = app("spot", "grabber", &[(SEC, SEC)]);
    drag(&ctx, &mut app, t, SEC * 3 / 2, SEC * 5 / 2);
    assert_eq!(starts(&app, &ids), vec![SEC]);
    assert_eq!(app.dialogs.open_name(), Some("spot"));
    frame(&ctx, &mut app, key(Key::Enter));
    assert!((starts(&app, &ids)[0] - 2 * SEC).abs() < 4000);
}

#[test]
fn a_spot_dialog_that_replaces_an_open_dialog_ignores_the_enter_of_its_first_frame() {
    let (mut app, ctx, t, ids) = app("spot", "grabber", &[(SEC, SEC)]);
    // A dialog in SoundCraft's own window, which leaves the timeline behind it live.
    assert!(app.dialogs.open_clear(&app.engine, ids.clone(), vec![]));
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    let (from, to) = (point(&app, t, SEC * 3 / 2), point(&app, t, SEC * 5 / 2));
    frame(&ctx, &mut app, vec![Event::PointerMoved(from)]);
    frame(&ctx, &mut app, vec![button(from, true)]);
    let started = from + vec2(7.0, 0.0);
    for k in 0..=5 {
        frame(&ctx, &mut app, vec![Event::PointerMoved(started + (to - started) * (k as f32 / 5.0))]);
    }
    frame(&ctx, &mut app, vec![button(to, false), key_event(Key::Enter, true, Modifiers::NONE)]);
    assert_eq!(app.dialogs.open_name(), Some("spot"), "the Enter of the Spot dialog's first frame leaves it open");
    assert_eq!(starts(&app, &ids), vec![SEC]);
}

#[test]
fn a_spot_dialog_that_a_click_opens_over_an_open_dialog_ignores_the_enter_of_its_first_frame() {
    for (tool, at) in [("grabber", SEC * 3 / 2), ("trim", SEC + SEC / 8)] {
        let (mut app, ctx, t, ids) = app("spot", tool, &[(SEC, SEC)]);
        // A dialog in SoundCraft's own window, which leaves the timeline behind it live.
        assert!(app.dialogs.open_clear(&app.engine, ids.clone(), vec![]));
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        let at = point(&app, t, at);
        frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
        frame(&ctx, &mut app, vec![button(at, true)]);
        frame(&ctx, &mut app, vec![button(at, false), key_event(Key::Enter, true, Modifiers::NONE)]);
        assert_eq!(app.dialogs.open_name(), Some("spot"), "{tool}: the Enter of the Spot dialog's first frame leaves it open");
        assert_eq!(starts(&app, &ids), vec![SEC], "{tool}");
    }
}

#[test]
fn slip_trims_stop_at_the_next_clip() {
    let (mut app, ctx, t, ids) = app("slip", "trim", &[(0, SEC), (2 * SEC, SEC)]);
    drag(&ctx, &mut app, t, SEC * 3 / 4, 4 * SEC);
    let s = app.engine.session();
    assert_eq!(s.find_clip(ids[0]).unwrap().1.end(), 2 * SEC);
    assert_eq!(starts(&app, &ids), vec![0, 2 * SEC]);
}

#[test]
fn f4_toggles_absolute_and_relative_grid_and_comes_back_to_the_last_one() {
    let (mut app, ctx, _, _) = app("slip", "grabber", &[]);
    let mode = |app: &SoundApp| app.engine.session().edit.edit_mode;
    let mut seen = Vec::new();
    for k in [Key::F4, Key::F4, Key::F4, Key::F4, Key::F2, Key::F4, Key::F1, Key::Backtick, Key::Backtick, Key::Backtick] {
        frame(&ctx, &mut app, key(k));
        seen.push(mode(&app));
    }
    use EditMode::*;
    assert_eq!(seen, [Grid, GridRelative, Grid, GridRelative, Slip, GridRelative, Shuffle, Slip, Spot, GridRelative]);
    app.engine.execute("options.keyboard_lock", &json!({})).unwrap();
    frame(&ctx, &mut app, key(Key::F4));
    frame(&ctx, &mut app, chord(Key::Num4, Modifiers::ALT));
    assert_eq!(mode(&app), GridRelative);
}

#[test]
fn snap_to_grid_snaps_the_edit_cursor_while_slip_moves_stay_free() {
    let (mut app, ctx, t, ids) = app("slip", "grabber", &[(1000, SEC)]);
    app.engine.execute("edit.snap_to_grid", &json!({})).unwrap();
    let s = app.engine.session();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    drag(&ctx, &mut app, t, SEC / 2, SEC / 2 + 10_000);
    let moved = starts(&app, &ids)[0];
    assert!(moved > 1000 && moved % step != 0, "{moved}");
    app.engine.execute("edit.tool", &json!({"tool": "selector"})).unwrap();
    let at = point(&app, t, 3 * SEC + 1234);
    click(&ctx, &mut app, at);
    assert_eq!(app.engine.session().edit.selection.start % step, 0);
}

#[test]
fn mode_keys_add_snap_to_grid_and_cycle_past_a_locked_shuffle() {
    let (mut app, ctx, _, _) = app("slip", "grabber", &[]);
    let state = |app: &SoundApp| (app.engine.session().edit.edit_mode, app.engine.session().edit.flag(SNAP_TO_GRID));
    frame(&ctx, &mut app, chord(Key::F4, Modifiers::SHIFT));
    assert_eq!(state(&app), (EditMode::Slip, true));
    let f4 = |pressed| key_event(Key::F4, pressed, Modifiers::NONE);
    frame(&ctx, &mut app, vec![f4(true)]);
    assert_eq!(state(&app), (EditMode::Grid, false));
    frame(&ctx, &mut app, key(Key::F1));
    frame(&ctx, &mut app, vec![f4(false)]);
    assert_eq!(state(&app), (EditMode::Shuffle, true));
    frame(&ctx, &mut app, chord(Key::Num3, Modifiers::ALT));
    assert_eq!(state(&app), (EditMode::Spot, false));
    app.engine.execute("edit.shuffle_lock", &json!({})).unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        frame(&ctx, &mut app, key(Key::Backtick));
        seen.push(state(&app).0);
    }
    assert_eq!(seen, [EditMode::Grid, EditMode::Slip, EditMode::Spot, EditMode::Grid]);
    frame(&ctx, &mut app, key(Key::F1));
    assert_eq!(state(&app).0, EditMode::Grid);
}

#[test]
fn toolbar_clicks_add_snap_to_grid_lock_shuffle_and_switch_grid_modes_despite_the_keyboard_lock() {
    let mut e = Engine::default();
    e.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    let app = SoundApp::new(e, None, Services::default());
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let click = |h: &mut egui_kittest::Harness<'_, SoundApp>, label: &str, modifiers: Modifiers| {
        h.get_by_label(label).click_modifiers(modifiers);
        h.step();
    };
    let state = |h: &egui_kittest::Harness<'_, SoundApp>| {
        let ed = &h.state().engine.session().edit;
        (ed.edit_mode, ed.flag(SNAP_TO_GRID), ed.flag(SHUFFLE_LOCK))
    };
    // One of four to a screen reader, not four switches.
    for mode in ["SHUFFLE", "SPOT", "SLIP", "GRID"] {
        let node = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, mode);
        assert_eq!(node.accesskit_node().toggled(), Some((mode == "SLIP").into()), "{mode}");
    }
    click(&mut h, "GRID", Modifiers::SHIFT);
    assert_eq!(state(&h), (EditMode::Slip, true, false));
    click(&mut h, "SPOT", Modifiers::NONE);
    assert_eq!(state(&h), (EditMode::Spot, false, false));
    click(&mut h, "SHUFFLE", Modifiers::COMMAND);
    click(&mut h, "SHUFFLE", Modifiers::NONE);
    assert_eq!(state(&h), (EditMode::Spot, false, true));
    assert!(h.state().ui.status.contains("locked"), "{}", h.state().ui.status);
    click(&mut h, "SLIP", Modifiers::SHIFT);
    assert_eq!(state(&h), (EditMode::Slip, true, true));
    h.state_mut().engine.execute("options.keyboard_lock", &json!({})).unwrap();
    for (label, want) in [("GRID", EditMode::Grid), ("GRID", EditMode::GridRelative), ("SLIP", EditMode::Slip), ("GRID", EditMode::GridRelative)] {
        click(&mut h, label, Modifiers::NONE);
        assert_eq!(state(&h).0, want, "{label}");
    }
}

#[test]
fn dragging_clips_on_two_tracks_moves_both_down_a_track() {
    let (mut app, ctx, t, ids) = tracks("slip", "grabber", &[&[(0, SEC)], &[(2 * SEC, SEC)], &[]]);
    app.engine.execute("edit.select", &json!({"clips": [ids[0].0, ids[1].0]})).unwrap();
    let (from, to) = (point(&app, t[0], SEC / 2), point(&app, t[1], SEC / 2));
    drag_between(&ctx, &mut app, from, to);
    let s = app.engine.session();
    assert_eq!(s.find_clip(ids[0]).map(|(t, _)| t), Some(t[1]));
    assert_eq!(s.find_clip(ids[1]).map(|(t, _)| t), Some(t[2]));
}

#[test]
fn shuffle_drags_of_clips_on_two_tracks_land_on_the_grabbed_tracks_boundaries() {
    let lanes: [&[(i64, i64)]; 2] = [&[(4 * SEC, SEC), (5 * SEC, 3 * SEC), (17 * SEC / 2, SEC / 2)], &[(0, SEC), (SEC, 6 * SEC)]];
    let (mut app, ctx, t, ids) = tracks("shuffle", "grabber", &lanes);
    app.engine.execute("edit.select", &json!({"clips": [ids[0].0, ids[3].0]})).unwrap();
    let before = starts(&app, &ids);
    drag(&ctx, &mut app, t[0], 9 * SEC / 2, 9 * SEC / 2 + 3 * SEC / 10);
    assert_eq!(starts(&app, &ids), before);
}

#[test]
fn shuffle_drags_leave_locked_clips_in_the_selection_out_of_it() {
    let (mut app, ctx, t, ids) = app("shuffle", "grabber", &[(0, SEC), (3 * SEC, SEC)]);
    app.engine.session_mut().find_clip_mut(ids[0]).unwrap().time_locked = true;
    app.engine.execute("edit.select", &json!({"clips": [ids[0].0, ids[1].0]})).unwrap();
    drag(&ctx, &mut app, t, 7 * SEC / 2, 2 * SEC);
    assert_eq!(starts(&app, &ids), vec![0, SEC]);
}

#[test]
fn f6_f7_and_f7_f8_in_either_order_choose_the_smart_tool() {
    let (mut app, ctx, _, _) = app("slip", "grabber", &[]);
    let tool = |app: &SoundApp| app.engine.session().edit.tool.id();
    for (first, second) in [(Key::F6, Key::F7), (Key::F7, Key::F6), (Key::F7, Key::F8), (Key::F8, Key::F7)] {
        frame(&ctx, &mut app, key(Key::F5));
        frame(&ctx, &mut app, vec![key_event(first, true, Modifiers::NONE)]);
        frame(&ctx, &mut app, key(second));
        frame(&ctx, &mut app, vec![key_event(first, false, Modifiers::NONE)]);
        assert_eq!(tool(&app), "smart", "{first:?}+{second:?}");
    }
    let alone = [(Key::F5, "zoom"), (Key::F6, "trim"), (Key::F7, "selector"), (Key::F8, "grabber"), (Key::F9, "scrubber")];
    for (k, want) in alone {
        frame(&ctx, &mut app, key(k));
        assert_eq!(tool(&app), want, "{k:?} alone");
    }
    // F10 is the menu bar's key on Windows and Linux (#2164), so it picks no tool.
    frame(&ctx, &mut app, key(Key::F10));
    assert_eq!(tool(&app), "scrubber", "F10 changed the tool");
}

#[test]
fn f4_pressed_before_f1_leaves_the_kind_of_grid_alone() {
    let (mut app, ctx, _, _) = app("grid", "grabber", &[]);
    let f4 = |pressed| key_event(Key::F4, pressed, Modifiers::NONE);
    frame(&ctx, &mut app, vec![f4(true)]);
    frame(&ctx, &mut app, key(Key::F1));
    frame(&ctx, &mut app, vec![f4(false)]);
    let ed = &app.engine.session().edit;
    assert_eq!((ed.edit_mode, ed.flag(SNAP_TO_GRID), ed.flag(RELATIVE_GRID)), (EditMode::Shuffle, true, false));
}

#[test]
fn macos_ctrl_click_snaps_clip_start_and_ctrl_cmd_click_snaps_clip_end_to_insertion() {
    let (mut app, ctx, track_id, ids) = app("slip", "smart", &[(4 * SEC, 2 * SEC)]);
    ctx.set_os(egui::os::OperatingSystem::Mac);
    let step = |ctx: &egui::Context, app: &mut SoundApp, mut events: Vec<Event>, modifiers: Modifiers| {
        events.insert(0, Event::ModifiersChanged(modifiers));
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    };
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);

    // Place insertion point at 1 second.
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": SEC, "end": SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);

    let row = app.edit_layout.rows.iter().find(|(i, _)| *i == track_id.0).unwrap().1;
    let tl = edit_window::rect(app.edit_layout.timeline);
    let bot_y = row[1] + (row[3] - row[1]) * 0.75;
    let clip_pos = pos2(edit_window::x_of(app.engine.session(), tl, 5 * SEC), bot_y);
    let ctrl = Modifiers { ctrl: true, ..Modifiers::NONE };

    // Control + Click on bottom half of clip (delivered as Secondary by craft-ui's ControlClick) snaps clip start to 1s.
    step(&ctx, &mut app, vec![Event::PointerMoved(clip_pos)], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: clip_pos, button: PointerButton::Secondary, pressed: true, modifiers: ctrl }], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: clip_pos, button: PointerButton::Secondary, pressed: false, modifiers: ctrl }], ctrl);
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    assert_eq!(app.engine.session().find_clip(ids[0]).unwrap().1.start, SEC, "Ctrl+click should snap clip start to insertion");
    assert!(!egui::Popup::is_any_open(&ctx), "Ctrl+click on clip must not open context menu");

    // Move insertion point to 6 seconds, then Control + Command + Click on bottom half snaps clip end to 6s (start = 4s).
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 6 * SEC, "end": 6 * SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let moved_pos = pos2(edit_window::x_of(app.engine.session(), tl, 2 * SEC), bot_y);
    let ctrl_cmd = Modifiers { ctrl: true, command: true, mac_cmd: true, ..Modifiers::NONE };
    step(&ctx, &mut app, vec![Event::PointerMoved(moved_pos)], ctrl_cmd);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: moved_pos, button: PointerButton::Primary, pressed: true, modifiers: ctrl_cmd }], ctrl_cmd);
    step(
        &ctx,
        &mut app,
        vec![Event::PointerButton { pos: moved_pos, button: PointerButton::Primary, pressed: false, modifiers: ctrl_cmd }],
        ctrl_cmd,
    );
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let c = app.engine.session().find_clip(ids[0]).unwrap().1;
    assert_eq!(c.end(), 6 * SEC, "Ctrl+Cmd+click should snap clip end to insertion");
    assert_eq!(c.start, 4 * SEC);
    assert!(!egui::Popup::is_any_open(&ctx));

    // Releasing Control before releasing the mouse button still snaps clip start and suppresses context menu.
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 2 * SEC, "end": 2 * SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let pos_early = pos2(edit_window::x_of(app.engine.session(), tl, 5 * SEC), bot_y);
    step(&ctx, &mut app, vec![Event::PointerMoved(pos_early)], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_early, button: PointerButton::Secondary, pressed: true, modifiers: ctrl }], ctrl);
    step(
        &ctx,
        &mut app,
        vec![Event::PointerButton { pos: pos_early, button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE }],
        Modifiers::NONE,
    );
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    assert_eq!(app.engine.session().find_clip(ids[0]).unwrap().1.start, 2 * SEC, "early Control release should still snap clip start");
    assert!(!egui::Popup::is_any_open(&ctx));

    // In Shuffle mode, snapping a lone clip places it at the insertion point instead of shuffling to 0.
    app.engine.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 5 * SEC, "end": 5 * SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let pos_shuffle = pos2(edit_window::x_of(app.engine.session(), tl, 3 * SEC), bot_y);
    step(&ctx, &mut app, vec![Event::PointerMoved(pos_shuffle)], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_shuffle, button: PointerButton::Secondary, pressed: true, modifiers: ctrl }], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_shuffle, button: PointerButton::Secondary, pressed: false, modifiers: ctrl }], ctrl);
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    assert_eq!(app.engine.session().find_clip(ids[0]).unwrap().1.start, 5 * SEC, "Shuffle-mode snap should align clip start to insertion");

    // With the Clip Gain view and line shown, Control + Command + click snaps clip end instead of adding a gain breakpoint,
    // even if both Control and Command are released before releasing the mouse button.
    app.engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    app.engine.session_mut().edit.flags.insert("view.clip.gain_line".into());
    app.engine.session_mut().track_mut(track_id).unwrap().view = "clip_gain".into();
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 3 * SEC, "end": 3 * SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let pos_gain = pos2(edit_window::x_of(app.engine.session(), tl, 6 * SEC), bot_y);
    step(&ctx, &mut app, vec![Event::PointerMoved(pos_gain)], ctrl_cmd);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_gain, button: PointerButton::Primary, pressed: true, modifiers: ctrl_cmd }], ctrl_cmd);
    step(
        &ctx,
        &mut app,
        vec![Event::PointerButton { pos: pos_gain, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }],
        Modifiers::NONE,
    );
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let c = app.engine.session().find_clip(ids[0]).unwrap().1;
    assert_eq!(c.end(), 3 * SEC, "Ctrl+Cmd+click with Clip Gain line visible should snap clip end even when both modifiers release early");
    assert!(c.gain_env.is_empty(), "Ctrl+Cmd+click must not insert a clip gain breakpoint");

    // If a Control-click's release shares a frame with a subsequent plain right-click press,
    // the completed click still snaps and the trailing plain press opens the menu on its release.
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 4 * SEC, "end": 4 * SEC})).unwrap();
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    let pos_same = pos2(edit_window::x_of(app.engine.session(), tl, 2 * SEC), bot_y);
    step(&ctx, &mut app, vec![Event::PointerMoved(pos_same)], ctrl);
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_same, button: PointerButton::Secondary, pressed: true, modifiers: ctrl }], ctrl);
    step(
        &ctx,
        &mut app,
        vec![
            Event::PointerButton { pos: pos_same, button: PointerButton::Secondary, pressed: false, modifiers: ctrl },
            Event::PointerButton { pos: pos_same, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE },
        ],
        Modifiers::NONE,
    );
    assert_eq!(app.engine.session().find_clip(ids[0]).unwrap().1.start, 4 * SEC, "release sharing a frame with a plain press must still snap");
    assert!(!egui::Popup::is_any_open(&ctx));

    // Releasing the trailing plain press opens the context menu and does not snap even if Control is pressed before release.
    app.engine.execute("edit.select", &json!({"tracks": [track_id.0], "start": 7 * SEC, "end": 7 * SEC})).unwrap();
    step(&ctx, &mut app, vec![Event::PointerButton { pos: pos_same, button: PointerButton::Secondary, pressed: false, modifiers: ctrl }], ctrl);
    step(&ctx, &mut app, Vec::new(), Modifiers::NONE);
    assert_eq!(app.engine.session().find_clip(ids[0]).unwrap().1.start, 4 * SEC, "plain right-click must not snap clip");
    assert!(egui::Popup::is_any_open(&ctx), "plain right-click must still open context menu");
}
