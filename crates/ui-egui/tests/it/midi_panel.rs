use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, os::OperatingSystem, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp, midi_editor};

fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

/// The MIDI editor's last laid-out body rectangle, stored by the dock.
fn panel(ctx: &egui::Context) -> Rect {
    ctx.data(|data| data.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap()
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
}

#[test]
fn a_selected_video_clip_is_not_a_midi_target() {
    use soundcraft_model::{ChannelFormat, Clip, SourceId, Track, TrackKind};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let midi = midi_editor::target_clip(&app).unwrap();
    let s = app.engine.session_mut();
    let track = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
    let video = s.new_clip_id();
    let source = SourceId(s.alloc());
    s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(Clip::video(video, "picture", source, 0, 0, 48_000));

    app.run("edit.select", json!({"clips": [video.0]})).unwrap();
    assert_eq!(midi_editor::target_clip(&app), None, "a video clip alone leaves the MIDI editors without a target");
    app.run("edit.select", json!({"clips": [video.0, midi.0]})).unwrap();
    assert_eq!(midi_editor::target_clip(&app), Some(midi), "the MIDI clip after a video clip is the target");
    let (_, clip) = app.engine.session().find_clip(midi).unwrap();
    assert!(matches!(clip.content, ClipContent::Midi { .. }));
}

#[test]
fn only_pencil_inserts_notes_in_the_midi_roll() {
    use soundcraft_model::Tool;

    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let created = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap();
    let clip = created["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = panel(&ctx);
    let point = pos2(body.left() + 200.0, body.top() + 60.0);
    for tool in Tool::ALL.into_iter().filter(|tool| *tool != Tool::Pencil).chain([Tool::Pencil]) {
        app.run("edit.tool", json!({"tool": tool.id()})).unwrap();
        let mut before = app.engine.session().clone();
        frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
        frame(&ctx, &mut app, vec![button(point, true)]);
        frame(&ctx, &mut app, vec![button(point, false)]);
        let (_, edited) = app.engine.session().find_clip(soundcraft_model::ClipId(clip)).unwrap();
        let ClipContent::Midi { sequence } = &edited.content else { panic!("MIDI clip required") };
        if tool == Tool::Pencil {
            assert_eq!(sequence.notes.len(), 1);
            app.run("edit.undo", json!({})).unwrap();
        } else {
            // An empty click may move the insertion point without editing notes or clips.
            let edit = &app.engine.session().edit;
            assert!(edit.selection.is_empty());
            before.edit.selection = edit.selection;
            if before.edit.link_timeline_edit {
                assert_eq!(edit.timeline_selection, edit.selection);
                before.edit.timeline_selection = edit.timeline_selection;
            }
        }
        assert!(*app.engine.session() == before, "{tool:?} click must not change the session");
    }
}

fn midi_history_harness() -> (Harness<'static, SoundApp>, ClipId) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("track.new", json!({"name":"Keys", "kind":"midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track":"Keys", "start":0, "end":48_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips":[clip]})).unwrap();
    for (pitch, start) in [(58, 0), (62, 300), (66, 500)] {
        app.run("midi.note_add", json!({"clip":clip, "pitch":pitch, "start_ticks":start, "length_ticks":140})).unwrap();
    }
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            ctx.set_os(OperatingSystem::Windows);
            soundcraft_ui_egui::framework::install_headless(ctx);
        })
        .with_size(vec2(1600.0, 1000.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    (h, ClipId(clip))
}

fn click_note(h: &mut Harness<'_, SoundApp>, pitch: u8, start: i64) {
    let rect = panel(&h.ctx);
    let x = rect.left() + 48.0 + (start + 70) as f32 / 1920.0 * (rect.width() - 52.0);
    let y = rect.top() + 22.0 + f32::from(127 - pitch) * 9.0 - h.state().midi.scroll + 4.5;
    let point = pos2(x, y);
    h.event(Event::PointerMoved(point));
    h.event(button(point, true));
    h.step();
    h.event(button(point, false));
    h.step();
}

fn history_key(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
    }
    h.step();
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.step();
}

fn notes(app: &SoundApp, clip: ClipId) -> &[soundcraft_midi::Note] {
    let content = &app.engine.session().find_clip(clip).unwrap().1.content;
    let ClipContent::Midi { sequence } = content else { panic!("MIDI clip required") };
    &sequence.notes
}

fn note_order(app: &SoundApp, clip: ClipId) -> Vec<(u8, i64)> {
    notes(app, clip).iter().map(|note| (note.pitch, note.start)).collect()
}

fn selected_notes(app: &SoundApp, clip: ClipId) -> Vec<(u8, i64)> {
    app.midi
        .selected
        .iter()
        .map(|&i| {
            let note = notes(app, clip)[i];
            (note.pitch, note.start)
        })
        .collect()
}

const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

fn click_roll_at(h: &mut Harness<'_, SoundApp>, tick: f32, pitch: u8) {
    let rect = panel(&h.ctx);
    let point = pos2(
        rect.left() + 48.0 + tick / 1920.0 * (rect.width() - 52.0),
        rect.top() + 22.0 + f32::from(127 - pitch) * 9.0 - h.state().midi.scroll + 4.5,
    );
    h.event(Event::PointerMoved(point));
    h.event(button(point, true));
    h.step();
    h.event(button(point, false));
    h.step();
}

#[test]
fn clicking_empty_roll_places_the_edit_cursor() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().run("edit.mode", json!({"mode": "grid"})).unwrap();
    click_note(&mut h, 62, 300);
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    let before = notes(h.state(), clip).to_vec();

    click_roll_at(&mut h, 980.0, 62);
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection.start, s.tempo.tick_to_samples(960, s.sample_rate), "the cursor snaps to the grid");
    assert!(s.edit.selection.is_empty());
    assert!(s.edit.selected_clips.contains(&clip), "the edited clip stays selected");
    assert_eq!(midi_editor::target_clip(h.state()), Some(clip));
    assert_eq!(notes(h.state(), clip), before, "the click leaves notes unchanged");
}

#[test]
fn the_edit_cursor_is_visible_only_within_the_actual_clip_bounds() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("track.new", json!({"name":"Keys", "kind":"midi"})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);

    for start in [1200, 1013] {
        let end = start + 48_000;
        let clip = app.run("midi.new_clip", json!({"track":"Keys", "start":start, "end":end})).unwrap()["clip"].as_u64().unwrap();
        app.run("edit.select", json!({"clips":[clip]})).unwrap();
        for (sample, expected_fraction) in [(start - 1, None), (start, Some(0.0)), (start + 24_000, Some(0.5)), (end, Some(1.0)), (end + 1, None)] {
            app.run("edit.select", json!({"start":sample, "keep_clips":true})).unwrap();
            for _ in 0..3 {
                frame(&ctx, &mut app, vec![]);
            }
            let body = panel(&ctx);
            let roll_left = body.left() + 48.0;
            let roll_right = body.right() - 4.0;
            let cursor = drawn_midi_cursor(&ctx, &mut app, body);
            match expected_fraction {
                Some(fraction) => {
                    let cursor = cursor.unwrap_or_else(|| panic!("cursor at sample {sample} in clip {start}..{end}"));
                    let expected_x = egui::lerp(roll_left..=roll_right, fraction);
                    assert!((cursor - expected_x).abs() < 0.02, "cursor at sample {sample}: {cursor} vs {expected_x}");
                }
                None => assert!(cursor.is_none(), "cursor outside clip at sample {sample}"),
            }
        }
    }
}

fn drawn_midi_cursor(ctx: &egui::Context, app: &mut SoundApp, body: Rect) -> Option<f32> {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
    let mut output = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    output.textures_delta.clear();
    let cursors: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == soundcraft_ui_egui::theme::Tokens::current().insertion
                    && points[0].y == body.top() + 22.0
                    && points[0].x == points[1].x =>
            {
                Some(points[0].x)
            }
            _ => None,
        })
        .collect();
    assert!(cursors.len() <= 1, "the roll has at most one edit cursor");
    cursors.first().copied()
}

#[test]
fn a_fractional_clip_click_and_its_cursor_share_the_same_position() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("track.new", json!({"name":"Keys", "kind":"midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track":"Keys", "start":1013, "end":1063})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips":[clip]})).unwrap();
    app.run("edit.mode", json!({"mode":"slip", "snap_to_grid":false})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = panel(&ctx);
    let left = body.left() + 48.0;
    let width = body.width() - 52.0;
    let point = pos2(left + width * 0.25, body.top() + 60.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, vec![button(point, true)]);
    frame(&ctx, &mut app, vec![button(point, false)]);
    let sample = app.engine.session().edit.selection.start;
    let cursor = drawn_midi_cursor(&ctx, &mut app, body).unwrap();
    assert!((sample - 1026).abs() <= 1, "quarter-width click selected sample {sample}");
    assert!((cursor - point.x).abs() <= width / 100.0 + 0.02, "cursor {cursor} should be near click {}", point.x);

    app.run("event.tempo", json!({"at":1050, "bpm":60.0})).unwrap();
    for _ in 0..3 {
        frame(&ctx, &mut app, vec![]);
    }
    let point = pos2(left + width * 0.9, body.top() + 60.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, vec![button(point, true)]);
    frame(&ctx, &mut app, vec![button(point, false)]);
    let sample = app.engine.session().edit.selection.start;
    let cursor = drawn_midi_cursor(&ctx, &mut app, body).unwrap();
    assert!((sample - 1054).abs() <= 1, "click after the tempo change selected sample {sample}");
    assert!((cursor - point.x).abs() <= width / 80.0 + 0.02, "cursor after the tempo change should be near the click");
}

#[test]
fn a_snapped_roll_click_can_reach_the_clip_end() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("track.new", json!({"name":"Keys", "kind":"midi"})).unwrap();
    let clip = ClipId(app.run("midi.new_clip", json!({"track":"Keys", "start":0, "end":48000})).unwrap()["clip"].as_u64().unwrap());
    app.run("view.grid", json!({"value":"1/16"})).unwrap();
    app.run("edit.select", json!({"tracks":["Keys"], "start":0})).unwrap();
    let tracks = app.engine.session().edit.selected_tracks.clone();
    let history = app.engine.undo_history().len();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let body = panel(&ctx);
    let left = body.left() + 48.0;
    let width = body.width() - 52.0;
    for (mode, snap) in [("grid", false), ("slip", true)] {
        app.run("edit.mode", json!({"mode":mode, "snap_to_grid":snap})).unwrap();
        for (tick, expected_sample, expected_fraction) in [(970.0, 24000, 0.5), (1900.0, 48000, 1.0)] {
            let point = pos2(left + width * tick / 1920.0, body.top() + 60.0);
            frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
            frame(&ctx, &mut app, vec![button(point, true)]);
            frame(&ctx, &mut app, vec![button(point, false)]);
            let sample = app.engine.session().edit.selection.start;
            let cursor = drawn_midi_cursor(&ctx, &mut app, body).unwrap();
            assert_eq!(sample, expected_sample, "{mode} click at tick {tick}");
            assert!((cursor - (left + width * expected_fraction)).abs() < 0.02, "cursor shows the snapped position");
            assert_eq!(midi_editor::target_clip(&app), Some(clip));
            assert_eq!(app.engine.session().edit.selected_tracks, tracks);
            assert_eq!(app.engine.undo_history().len(), history);
        }
        app.run("edit.restore_last_selection", json!({})).unwrap();
        assert_eq!(app.engine.session().edit.selection.start, 24000);
        assert_eq!(app.engine.session().edit.selected_tracks, tracks);
    }
}

#[test]
fn an_empty_roll_click_in_slip_mode_keeps_the_chosen_position() {
    use soundcraft_time::TICKS_PER_QUARTER;

    let (mut h, clip) = midi_history_harness();
    h.state_mut().run("edit.mode", json!({"mode": "slip"})).unwrap();
    let before = notes(h.state(), clip).to_vec();
    click_roll_at(&mut h, 1234.5, 62);
    let s = h.state().engine.session();
    let left = s.tempo.tick_to_samples(1234, s.sample_rate);
    let right = s.tempo.tick_to_samples(1235, s.sample_rate);
    let midpoint = left + (right - left) / 2;
    assert!((s.edit.selection.start - midpoint).abs() <= 2, "Slip keeps the position between ticks");
    assert_eq!(midi_editor::target_clip(h.state()), Some(clip));
    assert_eq!(notes(h.state(), clip), before);

    h.state_mut().run("event.tempo", json!({"at": 24000, "bpm": 60.0})).unwrap();
    h.run_steps(3);
    let s = h.state().engine.session();
    let (_, c) = s.find_clip(clip).unwrap();
    let len = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let boundary = s.tempo.tick_to_samples(TICKS_PER_QUARTER, s.sample_rate);
    let rate = s.sample_rate.as_f64();
    for (delta, bpm) in [(-0.5_f64, 120.0), (0.0, 60.0), (0.5, 60.0)] {
        let tick = TICKS_PER_QUARTER as f64 + delta;
        click_roll_at(&mut h, (tick / len as f64 * 1920.0) as f32, 62);
        let actual = h.state().engine.session().edit.selection.start;
        let expected = boundary + (delta * rate * 60.0 / (bpm * TICKS_PER_QUARTER as f64)).round() as i64;
        assert!((actual - expected).abs() <= 2, "at {tick} ticks: {actual} vs {expected}");
    }
    assert_eq!(notes(h.state(), clip), before);
}

#[test]
fn moving_the_cursor_keeps_a_track_selected_midi_target() {
    use soundcraft_model::{ChannelFormat, Clip, SourceId, Track, TrackKind};

    let (mut h, _) = midi_history_harness();
    let app = h.state_mut();
    app.run("track.new", json!({"name":"Other", "kind":"midi"})).unwrap();
    let clip = ClipId(app.run("midi.new_clip", json!({"track":"Other", "start":24000, "end":72000})).unwrap()["clip"].as_u64().unwrap());
    let s = app.engine.session_mut();
    let video_track = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
    let video = s.new_clip_id();
    let source = SourceId(s.alloc());
    s.track_mut(video_track).and_then(Track::playlist_mut).unwrap().clips.push(Clip::video(video, "picture", source, 0, 0, 48000));
    app.run("edit.select", json!({"clips":[video.0]})).unwrap();
    app.run("edit.select", json!({"tracks":["Keys", "Other"], "start":60000, "keep_clips":true})).unwrap();
    assert_eq!(midi_editor::target_clip(app), Some(clip));
    let tracks = app.engine.session().edit.selected_tracks.clone();
    let selection = app.engine.session().edit.selection;
    let history = app.engine.undo_history().len();
    h.run_steps(3);

    // This position overlaps the clip on the earlier selected track.
    click_roll_at(&mut h, 480.0, 62);
    assert_eq!(midi_editor::target_clip(h.state()), Some(clip));
    assert_eq!(h.state().engine.session().edit.selected_tracks, tracks);
    assert_eq!(h.state().engine.session().edit.selected_clips, [video, clip]);
    assert_eq!(h.state().engine.undo_history().len(), history);
    h.state_mut().run("edit.restore_last_selection", json!({})).unwrap();
    let edit = &h.state().engine.session().edit;
    assert_eq!(edit.selection, selection, "restoring selection returns to before the click");
    assert_eq!(edit.selected_tracks, tracks, "restoring selection preserves the original tracks");
}

#[test]
fn reorder_does_not_select_a_different_note_on_undo_history_or_redo() {
    let (mut h, clip) = midi_history_harness();
    let before = [(58, 0), (62, 300), (66, 500)];
    let after = [(58, 0), (66, 500), (62, 540)];
    let history_row = h.state().engine.undo_history().len();
    click_note(&mut h, 62, 300);
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    history_key(&mut h, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(note_order(h.state(), clip), after);
    assert_eq!(selected_notes(h.state(), clip), [(62, 540)]);

    let scroll = h.state().midi.scroll;
    history_key(&mut h, Key::Z, CTRL);
    assert_eq!(note_order(h.state(), clip), before);
    assert!(selected_notes(h.state(), clip).is_empty());
    assert_eq!((h.state().midi.clip, h.state().midi.scroll), (Some(clip), scroll));

    click_note(&mut h, 62, 300);
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    history_key(&mut h, Key::Z, Modifiers { shift: true, ..CTRL });
    assert_eq!(note_order(h.state(), clip), after);
    assert!(selected_notes(h.state(), clip).is_empty());

    click_note(&mut h, 62, 540);
    assert_eq!(selected_notes(h.state(), clip), [(62, 540)]);
    h.state_mut().run("window.undo_history", json!({})).unwrap();
    h.run_steps(5);
    h.get_by_label(&format!("{history_row}  Add Note")).click();
    h.run_steps(3);
    assert_eq!(note_order(h.state(), clip), before);
    assert!(selected_notes(h.state(), clip).is_empty());
    assert_eq!((h.state().midi.clip, h.state().midi.scroll), (Some(clip), scroll));
}

#[test]
fn history_keeps_an_unchanged_note_and_drops_a_changed_note_without_reordering() {
    let (mut h, clip) = midi_history_harness();
    click_note(&mut h, 58, 0);
    assert!(h.state_mut().run("edit.redo", json!({})).is_err());
    // An explicit target reaches the no-op handler even when Redo is disabled.
    assert_eq!(h.state_mut().run("edit.redo", json!({"clip":clip.0})).unwrap()["redone"], false);
    assert_eq!(selected_notes(h.state(), clip), [(58, 0)]);
    let color = h.state().engine.session().track_by_name("Keys").unwrap().color;
    let changed = color.map(|component| 255 - component);
    h.state_mut().run("track.color", json!({"tracks":["Keys"], "color":changed})).unwrap();
    history_key(&mut h, Key::Z, CTRL);
    assert_eq!(h.state().engine.session().track_by_name("Keys").unwrap().color, color);
    assert_eq!(selected_notes(h.state(), clip), [(58, 0)]);
    history_key(&mut h, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(note_order(h.state(), clip), [(58, 240), (62, 300), (66, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(58, 240)]);
    history_key(&mut h, Key::Z, CTRL);
    assert_eq!(note_order(h.state(), clip), [(58, 0), (62, 300), (66, 500)]);
    assert!(selected_notes(h.state(), clip).is_empty());

    // Undo moves the unchanged C back to index 2 after B crosses it.
    click_note(&mut h, 62, 300);
    history_key(&mut h, Key::ArrowRight, Modifiers::NONE);
    click_note(&mut h, 66, 500);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);
    let origin = panel(&h.ctx).center();
    h.state_mut().midi.band = Some(origin);
    assert!(h.state_mut().run("edit.undo", json!({})).unwrap()["undone"].as_bool().unwrap());
    assert_eq!(note_order(h.state(), clip), [(58, 0), (62, 300), (66, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);
    assert!(h.state().midi.band.is_none());

    // Identical duplicates in one snapshot cannot identify the selected instance.
    h.state_mut().run("midi.note_add", json!({"clip":clip.0, "pitch":66, "start_ticks":500, "length_ticks":140})).unwrap();
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(58, 0), (62, 300), (66, 500)]);
    assert!(selected_notes(h.state(), clip).is_empty());
}
