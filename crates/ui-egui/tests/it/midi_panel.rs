use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, TouchPhase, os::OperatingSystem, pos2, vec2};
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

/// What the piano keys, the vertical zoom slider and the margin take beside the roll.
const BESIDE_ROLL: f32 = 70.0;
/// The time scroll bar and horizontal zoom slider under the velocity lane.
const FOOTER: f32 = 20.0;

/// The MIDI editor's last laid-out body rectangle, stored by the dock.
fn panel(ctx: &egui::Context) -> Rect {
    ctx.data(|data| data.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap()
}

/// The last laid-out piano roll, below any wrapped toolbar rows.
fn roll(ctx: &egui::Context) -> Rect {
    ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-roll"))).unwrap()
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

/// With the selections unlinked, a key of the MIDI Keyboard window still enters its note behind the one before it, in the
/// selected clip, also past its end: the edit insertion moves on, and the timeline selection stays (#1925).
#[test]
fn unlinked_step_entry_moves_only_the_edit_insertion() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let [_, clip] = [(0, 96_000), (96_000, 1_000)].map(|(start, length)| {
        app.run("midi.new_clip", json!({"track": "Keys", "start": start, "length": length})).unwrap()["clip"].as_u64().unwrap()
    });
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("options.link_timeline_edit", json!({"value": false})).unwrap();
    app.ui.show_midi_keyboard = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    // The keys are painted right above the hint.
    let hint = h.get_by_label(
        "Click and hold keys, or type them with Computer Keyboard on, to play the record-enabled or monitored instruments; while stopped, a key also step-enters the note into the selected MIDI clip at the insertion point.",
    ).rect();
    let key = pos2(hint.min.x + 3.0, hint.min.y - 10.0);
    for _ in 0..2 {
        h.hover_at(key);
        h.drag_at(key);
        h.drop_at(key);
        h.run_steps(2);
    }
    let s = h.state().engine.session();
    let ClipContent::Midi { sequence } = &s.find_clip(ClipId(clip)).unwrap().1.content else { panic!("not a MIDI clip") };
    let starts: Vec<_> = sequence.notes.iter().map(|n| n.start).collect();
    assert_eq!(starts, [0, soundcraft_time::TICKS_PER_QUARTER / 2]);
    assert_eq!(s.edit.timeline_selection, soundcraft_time::Range::new(96_000, 97_000));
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
    let point = pos2(body.left() + 200.0, body.top() + 130.0);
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
    midi_harness(SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default()))
}

/// `app` with a MIDI clip of three notes open in the editor: (58, 0), (62, 300) and (66, 500).
fn midi_harness(mut app: SoundApp) -> (Harness<'static, SoundApp>, ClipId) {
    app.ui.show_midi_editor = true;
    app.run("track.new", json!({"name":"Keys", "kind":"midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track":"Keys", "start":0, "end":48_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips":[clip]})).unwrap();
    for (pitch, start) in [(58, 0), (62, 300), (66, 500)] {
        app.run("midi.note_add", json!({"clip":clip, "pitch":pitch, "start_ticks":start, "length_ticks":140})).unwrap();
    }
    (harness(app), ClipId(clip))
}

/// A 1600×1000 harness running `app`, after six frames.
fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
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
    h
}

/// The roll starts under the toolbar, whose lowest controls leave 4 points below them.
fn roll_top(h: &Harness<'_, SoundApp>) -> f32 {
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Quantize").rect().bottom() + 4.0
}

fn click_note(h: &mut Harness<'_, SoundApp>, pitch: u8, start: i64) {
    let rect = panel(&h.ctx);
    let x = rect.left() + 48.0 + (start + 70) as f32 / 1920.0 * (rect.width() - BESIDE_ROLL);
    let y = roll_top(h) + f32::from(127 - pitch) * 9.0 - h.state().midi.view.scroll + 4.5;
    let point = pos2(x, y);
    h.event(Event::PointerMoved(point));
    h.event(button(point, true));
    h.step();
    h.event(button(point, false));
    h.step();
}

/// A finger in a browser, which first reports the button alone and then again with the touch.
pub(crate) fn finger(h: &mut Harness<'_, SoundApp>, phase: TouchPhase, pos: Pos2) {
    let touch = Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos, force: None };
    let inputs = match phase {
        TouchPhase::Start => vec![vec![button(pos, true)], vec![button(pos, true), touch]],
        TouchPhase::Move => vec![vec![Event::PointerMoved(pos), touch]],
        TouchPhase::End => vec![vec![button(pos, false)], vec![button(pos, false), Event::PointerGone, touch]],
        TouchPhase::Cancel => vec![vec![touch]],
    };
    for events in inputs {
        let (ctx, mut raw) = (h.ctx.clone(), std::mem::take(h.input_mut()));
        raw.events.extend(events);
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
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
        rect.left() + 48.0 + tick / 1920.0 * (rect.width() - BESIDE_ROLL),
        rect.top() + 22.0 + f32::from(127 - pitch) * 9.0 - h.state().midi.view.scroll + 4.5,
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
            let roll_right = roll_left + body.width() - BESIDE_ROLL;
            let cursor = drawn_midi_cursor(&ctx, &mut app);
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

fn drawn_midi_cursor(ctx: &egui::Context, app: &mut SoundApp) -> Option<f32> {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
    let mut output = ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    });
    output.textures_delta.clear();
    let top = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-roll"))).unwrap().top();
    let cursors: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.color == soundcraft_ui_egui::theme::Tokens::current().insertion && points[0].y == top && points[0].x == points[1].x =>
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
fn fractional_clip_ends_keep_the_trim_grips_at_the_edges_of_the_roll() {
    let (mut h, _) = midi_history_harness();
    let app = h.state_mut();
    let clip = app.run("midi.new_clip", json!({"track":"Keys", "start":49013, "end":49063})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips":[clip]})).unwrap();
    app.run("event.tempo", json!({"at":49050, "bpm":60.0})).unwrap();
    h.run_steps(4);
    let roll = roll(&h.ctx);
    let start = h.get_by_label("Clip Start").rect().left();
    let end = h.get_by_label("Clip End").rect().right();
    assert!((start - roll.left()).abs() < 0.5 && (end - roll.right()).abs() < 0.5, "grips {start}..{end} in {roll:?}");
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
    let width = body.width() - BESIDE_ROLL;
    let point = pos2(left + width * 0.25, body.top() + 130.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, vec![button(point, true)]);
    frame(&ctx, &mut app, vec![button(point, false)]);
    let sample = app.engine.session().edit.selection.start;
    let cursor = drawn_midi_cursor(&ctx, &mut app).unwrap();
    assert!((sample - 1026).abs() <= 1, "quarter-width click selected sample {sample}");
    assert!((cursor - point.x).abs() <= width / 100.0 + 0.02, "cursor {cursor} should be near click {}", point.x);

    app.run("event.tempo", json!({"at":1050, "bpm":60.0})).unwrap();
    for _ in 0..3 {
        frame(&ctx, &mut app, vec![]);
    }
    let point = pos2(left + width * 0.9, body.top() + 130.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, vec![button(point, true)]);
    frame(&ctx, &mut app, vec![button(point, false)]);
    let sample = app.engine.session().edit.selection.start;
    let cursor = drawn_midi_cursor(&ctx, &mut app).unwrap();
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
    let width = body.width() - BESIDE_ROLL;
    for (mode, snap) in [("grid", false), ("slip", true)] {
        app.run("edit.mode", json!({"mode":mode, "snap_to_grid":snap})).unwrap();
        for (tick, expected_sample, expected_fraction) in [(970.0, 24000, 0.5), (1900.0, 48000, 1.0)] {
            let point = pos2(left + width * tick / 1920.0, body.top() + 130.0);
            frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
            frame(&ctx, &mut app, vec![button(point, true)]);
            frame(&ctx, &mut app, vec![button(point, false)]);
            let sample = app.engine.session().edit.selection.start;
            let cursor = drawn_midi_cursor(&ctx, &mut app).unwrap();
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

    let scroll = h.state().midi.view.scroll;
    history_key(&mut h, Key::Z, CTRL);
    assert_eq!(note_order(h.state(), clip), before);
    assert!(selected_notes(h.state(), clip).is_empty());
    assert_eq!((h.state().midi.clip, h.state().midi.view.scroll), (Some(clip), scroll));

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
    assert_eq!((h.state().midi.clip, h.state().midi.view.scroll), (Some(clip), scroll));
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
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "midi.note_add says where the selected note went (#2836)");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(58, 0), (62, 300), (66, 500)]);
    assert!(selected_notes(h.state(), clip).is_empty());
}

#[test]
fn a_clip_switch_in_the_velocity_click_frame_edits_neither_clip() {
    for (label, stepped) in [("Vel +10", 110), ("Vel −10", 90)] {
        a_clip_switch_in_the_click_frame_of(label, stepped);
    }
}

/// The Actions menu's velocity item `label` steps the selected note to `stepped`; a click on it that lands
/// after the editor switched clips edits neither clip.
fn a_clip_switch_in_the_click_frame_of(label: &str, stepped: u8) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_midi_editor = true;
    let mut clips = Vec::new();
    for name in ["A", "B"] {
        app.run("track.new", json!({"name": name, "kind": "midi"})).unwrap();
        let clip = app.run("midi.new_clip", json!({"track": name, "start": 0, "end": 48_000})).unwrap()["clip"].as_u64().unwrap();
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 240, "velocity": 100})).unwrap();
        clips.push(ClipId(clip));
    }
    let (a, b) = (clips[0], clips[1]);
    app.run("edit.select", json!({"clips": [a.0]})).unwrap();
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
    h.state_mut().midi.selected = vec![0];
    h.step();
    // A plain click steps A's selected note, so the click below does reach the item.
    h.get_by_label("Actions").click();
    h.run_steps(3);
    h.get_by_label(label).click();
    h.step();
    assert_eq!(notes(h.state(), a)[0].velocity, stepped, "{label}");
    let before = [notes(h.state(), a)[0].velocity, notes(h.state(), b)[0].velocity];
    h.run_steps(2);
    h.get_by_label("Actions").click();
    h.run_steps(3);
    // The control channel retargets the editor after the click arrives and before the frame that handles it.
    h.get_by_label(label).click();
    h.state_mut().run("edit.select", json!({"clips": [b.0]})).unwrap();
    h.step();
    assert_eq!(
        [notes(h.state(), a)[0].velocity, notes(h.state(), b)[0].velocity],
        before,
        "{label}: a click that lands after the switch edits neither clip"
    );
    assert!(h.state().midi.selected.is_empty(), "{label}: the old clip's selection does not carry over");
}

#[test]
fn an_undo_that_changes_the_notes_ends_the_velocity_drag() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().run("midi.note_edit", json!({"clip": clip.0, "index": 2, "start_ticks": 600})).unwrap();
    h.step();
    let grabbed = notes(h.state(), clip)[1];
    let st = &mut h.state_mut().midi;
    st.selected = vec![1];
    st.vel_drag = Some(midi_editor::VelocityDrag {
        targets: vec![1],
        start: vec![grabbed.velocity],
        press_y: 0.0,
        notes: 3,
        expect: vec![grabbed],
        ..Default::default()
    });
    // The control channel undoes an edit to another note while the button is held.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().midi.vel_drag.as_ref().is_some_and(|d| d.targets.is_empty()), "the drag ends but stays until the button comes up");
}

#[test]
fn shift_at_the_velocity_press_adds_the_stem_even_if_released_before_the_drag() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    // The second note's stem (start 300) in the velocity lane along the panel's bottom edge.
    let x = rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0;
    let press = pos2(x, rect.bottom() - FOOTER - 20.0);
    let shift = Modifiers::SHIFT;
    h.event(Event::ModifiersChanged(shift));
    h.event(Event::PointerMoved(press));
    h.event(Event::PointerButton { pos: press, button: PointerButton::Primary, pressed: true, modifiers: shift });
    h.step();
    // Shift comes up before the pointer moves far enough to start the drag.
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.step();
    for dy in [10.0, 20.0] {
        h.event(Event::PointerMoved(press - vec2(0.0, dy)));
        h.step();
    }
    assert_eq!(selected_notes(h.state(), clip), [(58, 0), (62, 300)], "the pressed stem joined the selection");
    h.event(button(press - vec2(0.0, 20.0), false));
    h.step();
}

#[test]
fn a_velocity_click_picks_the_stem_and_reads_shift_where_the_button_went_down() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    let stem = |start: f32| rect.left() + 48.0 + start / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0;
    let y = rect.bottom() - FOOTER - 20.0;
    // A click that drifts off the stem before the button comes up (still a click, not a drag)
    // picks the stem it went down on, not what lies where it came up.
    let press = pos2(stem(300.0) - 5.0, y);
    h.event(Event::PointerMoved(press));
    h.event(button(press, true));
    h.step();
    let release = press - vec2(5.0, 0.0);
    h.event(Event::PointerMoved(release));
    h.step();
    h.event(button(release, false));
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)], "the pressed stem is picked");
    // A Shift-click adds the next stem...
    let shift = Modifiers::SHIFT;
    let at = pos2(stem(0.0), y);
    h.event(Event::ModifiersChanged(shift));
    h.event(Event::PointerMoved(at));
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: shift });
    h.step();
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: false, modifiers: shift });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(58, 0), (62, 300)], "Shift adds the stem");
    // ...and a plain click pressed and released within one frame does not inherit that Shift.
    let at = pos2(stem(500.0), y);
    h.event(Event::PointerMoved(at));
    h.event(button(at, true));
    h.event(button(at, false));
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "a plain click makes the stem the only one selected");
}

#[test]
fn a_velocity_click_that_drifts_up_selects_without_changing_velocity() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    let stem = rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0;
    let press = pos2(stem, rect.bottom() - FOOTER - 20.0);
    let velocities = |h: &Harness<'_, SoundApp>| notes(h.state(), clip).iter().map(|n| n.velocity).collect::<Vec<_>>();
    let (before, history) = (velocities(&h), h.state().engine.undo_history());
    // The pointer drifts up a little between the button going down and coming up: still a click.
    h.event(Event::PointerMoved(press));
    h.event(button(press, true));
    h.step();
    let release = press - vec2(0.0, 4.0);
    h.event(Event::PointerMoved(release));
    h.step();
    h.event(button(release, false));
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)], "the click selects the stem");
    assert_eq!(velocities(&h), before, "no note's velocity changes");
    assert_eq!(h.state().engine.undo_history(), history, "and no Undo step is added");
}

#[test]
fn a_one_frame_velocity_click_takes_place_and_shift_from_its_press_event() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    let stem = |start: f32| rect.left() + 48.0 + start / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0;
    let y = rect.bottom() - FOOTER - 20.0;
    // `frame_mods` are the modifiers the frame reports; the press and release carry their own.
    let click = |h: &mut Harness<'_, SoundApp>, at: Pos2, up: Pos2, frame_mods: Modifiers, down_mods: Modifiers, up_mods: Modifiers| {
        one_frame(
            h,
            vec![
                Event::ModifiersChanged(frame_mods),
                Event::PointerMoved(at),
                Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: down_mods },
                Event::PointerButton { pos: up, button: PointerButton::Primary, pressed: false, modifiers: up_mods },
            ],
        );
        one_frame(h, vec![Event::ModifiersChanged(Modifiers::NONE)]);
    };
    // Shift held at the press and let go by the release, all in one frame: the stem joins the
    // selection. The button comes up off the stem, which must not stand in for where it went down.
    let at = pos2(stem(300.0), y);
    click(&mut h, at, at + vec2(20.0, 0.0), Modifiers::NONE, Modifiers::SHIFT, Modifiers::NONE);
    assert_eq!(selected_notes(h.state(), clip), [(58, 0), (62, 300)], "Shift at the press adds the stem");
    // Shift only arrives with the release: a plain click, which makes the stem the only one selected.
    let at = pos2(stem(500.0), y);
    click(&mut h, at, at, Modifiers::SHIFT, Modifiers::NONE, Modifiers::SHIFT);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "Shift after the press does not add");
}

/// Delivers `events` to the app in a single frame. `Harness::event` runs one frame per queued
/// event, so a press and release queued that way arrive in separate frames.
fn one_frame(h: &mut Harness<'_, SoundApp>, events: Vec<Event>) {
    h.input_mut().events.extend(events);
    h.step();
}

/// The velocities of the clip's notes and the Undo history, to check a gesture left both alone.
fn velocities_and_history(h: &Harness<'_, SoundApp>, clip: ClipId) -> (Vec<u8>, Vec<String>) {
    (notes(h.state(), clip).iter().map(|n| n.velocity).collect(), h.state().engine.undo_history())
}

#[test]
fn a_velocity_click_that_drifts_off_the_top_of_the_lane_changes_no_velocity() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    let stem = rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0;
    // Pressed just inside the lane's top edge, then drifting up out of it by less than a drag.
    let press = pos2(stem, rect.bottom() - FOOTER - 63.0);
    let before = velocities_and_history(&h, clip);
    h.event(Event::PointerMoved(press));
    h.event(button(press, true));
    h.step();
    let release = press - vec2(0.0, 5.0);
    h.event(Event::PointerMoved(release));
    h.step();
    h.event(button(release, false));
    h.step();
    assert_eq!(velocities_and_history(&h, clip), before, "a click that leaves the lane edits nothing");
}

#[test]
fn a_velocity_click_uses_up_its_press() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![0];
    h.step();
    let rect = panel(&h.ctx);
    let at = pos2(rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0, rect.bottom() - FOOTER - 20.0);
    h.event(Event::PointerMoved(at));
    h.event(button(at, true));
    h.step();
    h.event(button(at, false));
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    // Nothing is left for a later activation of the lane without a press of its own (Enter or
    // Space on the focused lane, an accessibility click) to snap the selection back to.
    assert!(h.state().midi.vel_press.is_none(), "the click used up its press");
}

#[test]
fn a_secondary_button_drag_on_the_velocity_lane_changes_nothing() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![1];
    h.step();
    let rect = panel(&h.ctx);
    let press = pos2(rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0, rect.bottom() - FOOTER - 20.0);
    let before = velocities_and_history(&h, clip);
    let right = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE };
    h.event(Event::PointerMoved(press));
    h.event(right(press, true));
    h.step();
    for dy in [10.0, 20.0, 30.0] {
        h.event(Event::PointerMoved(press - vec2(0.0, dy)));
        h.step();
    }
    h.event(right(press - vec2(0.0, 30.0), false));
    h.step();
    assert_eq!(velocities_and_history(&h, clip), before, "only the primary button edits velocity");
}

#[test]
fn a_slow_velocity_drag_that_ends_where_it_began_restores_the_velocity() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![1];
    h.step();
    let rect = panel(&h.ctx);
    let press = pos2(rect.left() + 48.0 + 300.0 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0, rect.bottom() - FOOTER - 20.0);
    let (before, history) = velocities_and_history(&h, clip);
    h.event(Event::PointerMoved(press));
    h.event(button(press, true));
    h.step();
    // Held past the longest click, so the press is a drag even though it hardly moves.
    for _ in 0..5 {
        h.step();
    }
    h.event(Event::PointerMoved(press - vec2(0.0, 4.0)));
    h.step();
    assert!(notes(h.state(), clip)[1].velocity > before[1], "the slow drag raises the note");
    // Back to where it began, and the button comes up there in the same frame.
    one_frame(&mut h, vec![Event::PointerMoved(press), button(press, false)]);
    let (after, steps) = velocities_and_history(&h, clip);
    assert_eq!(after, before, "the release lands the drag where it ended: back at the starting velocity");
    assert!(steps.len() <= history.len() + 1, "the drag is at most one Undo step: {steps:?}");
}

/// #2836: a command that did not come from the editor (a menu, a shortcut, another client) can
/// add, remove or re-sort the notes. The selection stays on the same notes, and a note that
/// can no longer be told apart is deselected, never swapped for the note now at its index.
#[test]
fn the_selection_follows_notes_changed_by_a_command_from_elsewhere() {
    let (mut h, clip) = midi_history_harness();
    click_note(&mut h, 66, 500);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);

    // A note added before the selected one moves it up an index.
    h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": 60, "start_ticks": 100, "length_ticks": 140})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(58, 0), (60, 100), (62, 300), (66, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "after midi.note_add");

    // A note deleted before it moves it down again.
    h.state_mut().run("midi.note_delete", json!({"clip": clip.0, "indices": [1]})).unwrap();
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "after midi.note_delete");

    // An edit that re-sorts another note past it.
    h.state_mut().run("midi.note_edit", json!({"clip": clip.0, "index": 0, "start_ticks": 600})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(62, 300), (66, 500), (58, 600)]);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "after midi.note_edit");

    // A velocity leaves every note at its index: the selection stays, also on the changed note.
    h.state_mut().run("midi.note_edit", json!({"clip": clip.0, "index": 1, "velocity": 40})).unwrap();
    assert_eq!(notes(h.state(), clip)[1].velocity, 40);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)], "after a velocity change");

    // The editor still draws and edits the selection it followed.
    h.step();
    history_key(&mut h, Key::ArrowRight, Modifiers::NONE);
    assert_eq!(note_order(h.state(), clip), [(62, 300), (58, 600), (66, 740)]);
    assert_eq!(selected_notes(h.state(), clip), [(66, 740)]);

    // The selected note itself deleted: nothing is selected, not the note that took its index.
    h.state_mut().midi.selected = vec![1];
    h.state_mut().run("midi.note_delete", json!({"clip": clip.0, "indices": [1]})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(62, 300), (66, 740)]);
    assert!(h.state().midi.selected.is_empty(), "the deleted note's index is not kept");

    // A command that changes every note says where each went: the selection goes with its note.
    h.state_mut().midi.selected = vec![0];
    h.state_mut().run("event.transpose", json!({"semitones": 2, "clips": [clip.0]})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(64, 300), (68, 740)]);
    assert_eq!(selected_notes(h.state(), clip), [(64, 300)], "after event.transpose");
}

/// A note can land on another note's old value. The selection follows where the command says
/// each note went, never the value it had.
#[test]
fn the_selection_stays_on_its_voice_when_another_takes_its_old_value() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": 64, "start_ticks": 500, "length_ticks": 140})).unwrap();
    click_note(&mut h, 66, 500);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);
    h.state_mut().run("event.transpose", json!({"semitones": 2, "clips": [clip.0]})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(60, 0), (64, 300), (66, 500), (68, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(68, 500)], "the top voice of the chord, not the lower one now at 66");

    // Two notes that start together swap places when the lower one goes above the other.
    let (mut h, clip) = midi_history_harness();
    for pitch in [70, 72] {
        h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": pitch, "start_ticks": 900, "length_ticks": 140})).unwrap();
    }
    let lower = notes(h.state(), clip).iter().position(|n| n.pitch == 70).unwrap();
    h.state_mut().midi.selected = vec![lower];
    h.state_mut().run("midi.note_edit", json!({"clip": clip.0, "index": lower, "pitch": 74})).unwrap();
    assert_ne!(notes(h.state(), clip)[lower].pitch, 74, "the engine re-sorted the two notes");
    assert_eq!(selected_notes(h.state(), clip), [(74, 900)], "the selection went with the edited note");

    // Two notes on one pitch keep their places when the quiet one gets louder.
    let (mut h, clip) = midi_history_harness();
    for velocity in [40, 100] {
        h.state_mut()
            .run("midi.note_add", json!({"clip": clip.0, "pitch": 70, "start_ticks": 900, "length_ticks": 140, "velocity": velocity}))
            .unwrap();
    }
    let quiet = notes(h.state(), clip).iter().position(|n| n.pitch == 70 && n.velocity == 40).unwrap();
    h.state_mut().midi.selected = vec![quiet];
    h.state_mut().run("midi.note_edit", json!({"clip": clip.0, "index": quiet, "velocity": 125})).unwrap();
    let velocities = |state: &SoundApp, at: &[usize]| at.iter().map(|&i| notes(state, clip)[i].velocity).collect::<Vec<_>>();
    assert_eq!(velocities(h.state(), &[quiet, quiet + 1]), [125, 100]);
    assert_eq!(velocities(h.state(), &h.state().midi.selected), [125], "the selection went with the edited note");

    // The two swap velocities: each now has the value the other had.
    h.state_mut().run("midi.notes_velocity", json!({"clip": clip.0, "indices": [quiet, quiet + 1], "values": [100, 125]})).unwrap();
    assert_eq!(velocities(h.state(), &[quiet, quiet + 1]), [100, 125]);
    assert_eq!(velocities(h.state(), &h.state().midi.selected), [100], "the selection stayed on the note it named");

    // A clip the selection names twice is transposed once, and the selection follows that once.
    let (mut h, clip) = midi_history_harness();
    click_note(&mut h, 62, 300);
    h.state_mut().run("edit.select", json!({"clips": [clip.0, clip.0]})).unwrap();
    h.state_mut().run("event.transpose", json!({"semitones": 2})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(60, 0), (64, 300), (68, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(64, 300)]);
}

#[test]
fn a_box_whose_finger_the_system_takes_back_adds_no_notes_to_the_next_drag() {
    let (mut h, clip) = midi_history_harness();
    let (rect, top, scroll) = (panel(&h.ctx), roll_top(&h), h.state().midi.view.scroll);
    let at =
        |pitch: u8, tick: f32| pos2(rect.left() + 48.0 + tick / 1920.0 * (rect.width() - BESIDE_ROLL), top + f32::from(127 - pitch) * 9.0 - scroll);
    let (above_the_last, below_the_second) = (at(68, 700.0), at(60, 250.0));
    for (phase, pos) in [(TouchPhase::Start, above_the_last), (TouchPhase::Move, below_the_second), (TouchPhase::Cancel, below_the_second)] {
        finger(&mut h, phase, pos);
    }
    for (phase, pos) in [(TouchPhase::Start, at(58, 70.0)), (TouchPhase::Move, at(56, 70.0)), (TouchPhase::End, at(56, 70.0))] {
        finger(&mut h, phase, pos);
    }
    assert_eq!(note_order(h.state(), clip), [(56, 0), (62, 300), (66, 500)]);
}

/// A command that changes the notes without saying where they went leaves no note identifiable:
/// the selection clears rather than guess from the values.
#[test]
fn a_note_change_without_a_map_clears_the_selection() {
    let (mut h, clip) = midi_history_harness();
    click_note(&mut h, 58, 0);
    h.state_mut().run("event.select_split_notes", json!({"clips": [clip.0], "pitch_from": 60, "pitch_to": 127, "action": "split"})).unwrap();
    assert_eq!(note_order(h.state(), clip), [(58, 0)]);
    assert!(h.state().midi.selected.is_empty());
}

#[test]
fn a_command_that_leaves_the_notes_alone_leaves_the_selection_and_gestures_alone() {
    let (mut h, clip) = midi_history_harness();
    click_note(&mut h, 62, 300);
    let origin = panel(&h.ctx).center();
    h.state_mut().midi.band = Some(origin);
    h.state_mut().midi.erasing = Some(midi_editor::EraseDrag { notes: Vec::new(), last: origin });
    h.state_mut().run("transport.locate", json!({"at": 1000})).unwrap();
    h.state_mut().run("track.new", json!({"name": "Bass", "kind": "midi"})).unwrap();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    assert_eq!(h.state().midi.band, Some(origin), "a rubber band in progress goes on");
    assert!(h.state().midi.erasing.is_some(), "so does an Erase drag");
    // One that does change them ends the gesture: it began on the old notes.
    h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": 60, "start_ticks": 100, "length_ticks": 140})).unwrap();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300)]);
    assert!(h.state().midi.band.is_none());
    assert!(h.state().midi.erasing.is_none(), "an Erase drag marked notes by their old indices");
}

#[test]
fn the_selection_follows_notes_changed_through_the_control_channel() {
    let (tx, rx) = std::sync::mpsc::channel();
    let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default()).with_control(rx);
    let (mut h, clip) = midi_harness(app);
    click_note(&mut h, 66, 500);
    let params = json!({"clip": clip.0, "pitch": 60, "start_ticks": 100, "length_ticks": 140});
    let (request, reply) = soundcraft_ui_egui::ControlRequest::new("engine.execute", json!({"command": "midi.note_add", "params": params}));
    tx.send(request).unwrap();
    h.step();
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    assert_eq!(note_order(h.state(), clip), [(58, 0), (60, 100), (62, 300), (66, 500)]);
    assert_eq!(selected_notes(h.state(), clip), [(66, 500)]);
}

/// A lifted finger is reported as a release and, in the same input, a pointer that is gone.
#[test]
fn a_box_drawn_with_a_finger_selects_the_notes_in_it() {
    let (mut h, clip) = midi_history_harness();
    let rect = roll(&h.ctx);
    let of = |h: &Harness<'_, SoundApp>, pitch: u8, start: f32| {
        let x = rect.left() + 48.0 + start / 1920.0 * (rect.width() - BESIDE_ROLL);
        pos2(x, roll_top(h) + f32::from(127 - pitch) * 9.0 - h.state().midi.view.scroll)
    };
    // Around the last two of the three notes.
    let (from, to) = (of(&h, 68, 250.0), of(&h, 60, 700.0));
    for event in [Event::PointerMoved(from), button(from, true), Event::PointerMoved(from.lerp(to, 0.5)), Event::PointerMoved(to)] {
        h.event(event);
    }
    h.step();
    assert!(h.state().midi.band.is_some(), "a box is drawn");
    h.input_mut().events.extend([button(to, false), Event::PointerGone]);
    h.step();
    assert_eq!(selected_notes(h.state(), clip), [(62, 300), (66, 500)]);
    assert!(h.state().midi.band.is_none(), "and it is gone");
}

/// Presses the velocity lane on the stem of the notes starting at `start` and drags 30 points up,
/// leaving the button down. Returns where the pointer ended.
fn drag_stem_up(h: &mut Harness<'_, SoundApp>, start: i64) -> Pos2 {
    let rect = panel(&h.ctx);
    let press = pos2(rect.left() + 48.0 + start as f32 / 1920.0 * (rect.width() - BESIDE_ROLL) + 1.0, rect.bottom() - FOOTER - 20.0);
    h.event(Event::PointerMoved(press));
    h.event(button(press, true));
    for dy in [10.0, 20.0, 30.0] {
        h.event(Event::PointerMoved(press - vec2(0.0, dy)));
    }
    h.step();
    press - vec2(0.0, 30.0)
}

#[test]
fn escape_takes_a_velocity_drag_back_and_the_rest_of_the_press_does_nothing() {
    // egui is given the Escape while the session view has the focus. While one of the framework's own widgets has it,
    // here the panel's tab, the Escape is the window's cancel instead.
    for tab_focused in [false, true] {
        let (mut h, clip) = midi_history_harness();
        // In the second note's place and louder: the drag raises the second past it, and the two keep their places.
        h.state_mut().run("midi.note_add", json!({"clip":clip.0, "pitch":62, "start_ticks":300, "length_ticks":140, "velocity":110})).unwrap();
        // Something to redo.
        h.state_mut().run("midi.note_add", json!({"clip":clip.0, "pitch":70, "start_ticks":900})).unwrap();
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.state_mut().midi.selected = vec![0, 1, 3];
        h.step();
        let state = |h: &Harness<'_, SoundApp>| (notes(h.state(), clip).to_vec(), h.state().midi.selected.clone(), h.state().engine.undo_history());
        let before = state(&h);

        let at = drag_stem_up(&mut h, 500);
        let raised = state(&h);
        assert!(
            raised.0 != before.0 && raised.1 == before.1,
            "the drag raises the selected notes and one passes its neighbour, and the selection stays"
        );
        if tab_focused {
            h.get_by_role_and_label(egui::accesskit::Role::Tab, "MIDI Editor").focus();
            h.step();
        }
        let on_view = h.ctx.memory(|m| m.focused()) == Some(soundcraft_ui_egui::framework::session_view_id(true));
        assert_ne!(on_view, tab_focused, "the press gave the session view the focus, and the tab took it");
        history_key(&mut h, Key::Escape, Modifiers::NONE);
        assert_eq!(state(&h), before, "Escape puts every velocity, the selection and the history back (tab focused: {tab_focused})");
        for dy in [10.0, -20.0] {
            h.event(Event::PointerMoved(at - vec2(0.0, dy)));
            h.step();
        }
        h.event(button(at, false));
        h.step();
        assert_eq!(state(&h), before, "and nothing more happens until the button comes up (tab focused: {tab_focused})");
        h.state_mut().run("edit.redo", json!({})).unwrap();
        assert!(note_order(h.state(), clip).contains(&(70, 900)), "Redo still has its step");
    }
}

#[test]
fn escape_takes_a_velocity_drag_back_when_the_button_comes_up_in_the_same_frame() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![1];
    h.step();
    let before = velocities_and_history(&h, clip);
    let at = drag_stem_up(&mut h, 300);
    let escape = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    one_frame(&mut h, vec![escape, button(at, false)]);
    assert_eq!(velocities_and_history(&h, clip), before);
}

#[test]
fn escape_leaves_an_earlier_velocity_drag_on_the_clip_alone() {
    let (mut h, clip) = midi_history_harness();
    h.state_mut().midi.selected = vec![1];
    h.step();
    // While a widget has the keyboard the app does not end the first drag's merge.
    h.get_by_label("Quantize").focus();
    h.step();
    let at = drag_stem_up(&mut h, 300);
    h.event(button(at, false));
    h.step();
    let first = velocities_and_history(&h, clip);
    h.state_mut().midi.selected = vec![2];
    drag_stem_up(&mut h, 500);
    assert_ne!(velocities_and_history(&h, clip).0, first.0, "the second drag raises its note");
    history_key(&mut h, Key::Escape, Modifiers::NONE);
    assert_eq!(velocities_and_history(&h, clip), first, "only the second drag is taken back");
}

#[test]
fn escape_during_a_velocity_drag_leaves_a_floating_window_open() {
    let (mut h, clip) = midi_history_harness();
    let track = h.state().engine.session().find_clip(clip).unwrap().0;
    h.state_mut().midi.selected = vec![1];
    h.state_mut().ui.output_window = Some(track);
    h.run_steps(2);
    let at = drag_stem_up(&mut h, 300);
    history_key(&mut h, Key::Escape, Modifiers::NONE);
    assert!(h.state().ui.output_window.is_some(), "this Escape was the drag's");
    h.event(button(at, false));
    h.step();
    history_key(&mut h, Key::Escape, Modifiers::NONE);
    assert!(h.state().ui.output_window.is_none(), "the next one closes the window");
}
