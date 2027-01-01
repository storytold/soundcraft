//! MIDI Editor zoom (#1543): its keys over the editor, editing on a zoomed and scrolled roll, and the sliders.
use egui::accesskit::Role;
use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp};

fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    ctx.run_ui(raw, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

/// The demo session with a new four-bar MIDI clip on Keys selected for the MIDI Editor, not drawn yet.
fn undrawn_editor() -> (SoundApp, ClipId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let created = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 384_000})).unwrap();
    let clip = ClipId(created["clip"].as_u64().unwrap());
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    (app, clip)
}

/// The demo session with a new four-bar MIDI clip on Keys open in the MIDI Editor, laid out.
fn editor() -> (egui::Context, SoundApp, ClipId) {
    let (mut app, clip) = undrawn_editor();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    (ctx, app, clip)
}

/// The MIDI editor's last laid-out body rectangle, stored by the dock.
fn body(ctx: &egui::Context) -> Rect {
    ctx.data(|data| data.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap()
}

/// A point inside the piano roll, below the editor's header and right of its keys.
fn in_roll(ctx: &egui::Context) -> Pos2 {
    let b = body(ctx);
    pos2(b.left() + 300.0, b.top() + 130.0)
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::default() }
}

#[test]
fn zoom_keys_zoom_the_midi_editor_under_the_pointer_and_the_edit_window_elsewhere() {
    let (ctx, mut app, _) = editor();
    let over = in_roll(&ctx);
    let away = pos2(body(&ctx).center().x, body(&ctx).top() - 120.0);

    let (edit, midi) = (app.engine.session().edit.zoom.samples_per_px, app.midi.view);
    frame(&ctx, &mut app, vec![Event::PointerMoved(over)]);
    frame(&ctx, &mut app, vec![key(Key::CloseBracket, Modifiers::COMMAND)]);
    assert!(app.midi.view.x_zoom > midi.x_zoom, "Cmd+] over the editor zooms its time in");
    assert_eq!(app.engine.session().edit.zoom.samples_per_px, edit, "and leaves the Edit window's zoom alone");

    frame(&ctx, &mut app, vec![key(Key::CloseBracket, Modifiers::COMMAND | Modifiers::ALT)]);
    assert!(app.midi.view.row_h > midi.row_h, "Cmd+Alt+] over the editor makes its rows taller");

    let midi = app.midi.view;
    frame(&ctx, &mut app, vec![Event::PointerMoved(away)]);
    frame(&ctx, &mut app, vec![key(Key::CloseBracket, Modifiers::COMMAND)]);
    assert!(app.engine.session().edit.zoom.samples_per_px < edit, "Cmd+] elsewhere zooms the Edit window in");
    assert_eq!(app.midi.view.x_zoom, midi.x_zoom, "and leaves the MIDI Editor's zoom alone");
}

#[test]
fn the_pencil_adds_the_note_under_the_pointer_on_a_zoomed_and_scrolled_roll() {
    let (ctx, mut app, clip) = editor();
    app.run("edit.tool", json!({"tool": "pencil"})).unwrap();
    app.run("ui.midi_zoom", json!({"x": 4.0, "y": 2.0})).unwrap();
    let len = app.midi.view.len_ticks as f64;
    let view = app.run("ui.midi_view", json!({"left_tick": len * 0.6, "top_pitch": 90})).unwrap();
    frame(&ctx, &mut app, vec![]);
    let (left, top) = (view["left_tick"].as_f64().unwrap(), view["top_pitch"].as_i64().unwrap());
    assert!(left > len / 2.0, "scrolled into the clip's second half: {view}");

    let point = in_roll(&ctx);
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    frame(&ctx, &mut app, vec![button(point, true)]);
    frame(&ctx, &mut app, vec![button(point, false)]);

    let (_, edited) = app.engine.session().find_clip(clip).unwrap();
    let ClipContent::Midi { sequence } = &edited.content else { panic!("MIDI clip required") };
    let [note] = sequence.notes.as_slice() else { panic!("one note added, got {:?}", sequence.notes) };
    let visible = len / f64::from(app.midi.view.x_zoom);
    let grid = note.length as f64;
    assert!(
        note.start as f64 >= left - grid && (note.start as f64) < left + visible,
        "the note at tick {} is not in the view ({left}..{})",
        note.start,
        left + visible
    );
    let rows = i64::from((app.midi.view.roll.y / app.midi.view.row_h) as i32);
    let pitch = i64::from(note.pitch);
    assert!(pitch <= top && pitch > top - rows, "pitch {pitch} is not on screen (top row {top})");
}

#[test]
fn view_commands_refuse_bad_numbers_and_keep_the_view() {
    let (_ctx, mut app, _) = editor();
    app.run("ui.midi_zoom", json!({"x": 2.0})).unwrap();
    let before = app.midi.view;
    for params in [json!({"x": -1.0}), json!({"y": 0.0}), json!({"x": "big"}), json!({"x": 2.0, "anchor_px": 1e300})] {
        assert!(app.run("ui.midi_zoom", params.clone()).is_err(), "{params}");
        assert_eq!(app.midi.view, before, "{params} changed the view");
    }
    assert!(app.run("ui.midi_view", json!({"row_height": -3})).is_err());
    assert_eq!(app.midi.view, before);

    // Another clip selected but not drawn yet: a refused request doesn't switch the editor to it either.
    let shown = app.midi.clip;
    let other = app.run("midi.new_clip", json!({"track": "Keys", "start": 768_000, "length": 96_000})).unwrap();
    app.run("edit.select", json!({"clips": [other["clip"]]})).unwrap();
    assert!(app.run("ui.midi_zoom", json!({"x": -1.0})).is_err());
    assert_eq!((app.midi.clip, app.midi.view), (shown, before), "a refused request switched clips");
}

#[test]
fn a_top_pitch_past_either_end_scrolls_to_that_end() {
    // A roll that was never drawn has no height, so it scrolls a row further than a drawn one.
    let (_ctx, drawn, _) = editor();
    let (undrawn, _) = undrawn_editor();
    for (roll, mut app) in [("drawn", drawn), ("never drawn", undrawn)] {
        let bottom = app.run("ui.midi_view", json!({"scroll": 1e38})).unwrap();
        let top = app.run("ui.midi_view", json!({"scroll": 0})).unwrap();
        assert!(bottom["scroll"].as_f64().unwrap() > top["scroll"].as_f64().unwrap(), "{roll}: the roll has rows to scroll: {bottom}");
        for (pitch, end) in [(-1e38, &bottom), (1e38, &top)] {
            let view = app.run("ui.midi_view", json!({"top_pitch": pitch})).unwrap();
            assert_eq!(view["scroll"], end["scroll"], "{roll}: top_pitch {pitch:e} lands on the same end as a scroll that far: {view}");
        }
    }
}

#[test]
fn a_clip_fitted_before_the_editor_is_drawn_opens_with_its_notes_in_the_middle() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let created = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 384_000})).unwrap();
    app.run("midi.note_add", json!({"clip": created["clip"], "pitch": 60, "start_ticks": 0})).unwrap();
    app.run("edit.select", json!({"clips": [created["clip"]]})).unwrap();
    app.run("ui.midi_fit", json!({})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    for _ in 0..6 {
        frame(&ctx, &mut app, vec![]);
    }
    let v = app.midi.view;
    let rows = (v.roll.y / v.row_h) as i32;
    let below_top = v.top_pitch() - 60;
    assert!(rows > 6 && below_top > rows / 3 && below_top < rows * 2 / 3, "pitch 60 is row {below_top} of {rows}: {v:?}");
}

/// The demo session's Keys clip in the MIDI Editor, in a kittest harness.
fn harness() -> Harness<'static, SoundApp> {
    harness_sized(1600.0)
}

/// [`harness`] in a window `width` points wide.
fn harness_sized(width: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    h
}

#[test]
fn both_zoom_sliders_are_named_sliders() {
    let h = harness();
    h.get_by_role_and_label(Role::Slider, "Horizontal zoom");
    h.get_by_role_and_label(Role::Slider, "Vertical zoom");
}

#[test]
fn the_focused_time_scroll_bar_moves_along_the_clip_by_keyboard() {
    let mut h = harness();
    h.state_mut().run("ui.midi_zoom", json!({"x": 4.0})).unwrap();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ScrollBar, "Time scroll").focus();
    h.run_steps(2);
    let press = |h: &mut Harness<'_, SoundApp>, key: Key| {
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        h.state().midi.view
    };
    let zoomed = h.state().midi.view;
    let end = press(&mut h, Key::End);
    let right_edge = end.left_tick + end.len_ticks as f64 / f64::from(end.x_zoom);
    assert!(end.left_tick > zoomed.left_tick && right_edge > end.len_ticks as f64 - 1.0, "End shows the clip's end: {end:?}");
    let back = press(&mut h, Key::ArrowLeft);
    assert!(back.left_tick < end.left_tick, "Left steps back");
    let start = press(&mut h, Key::Home);
    assert_eq!(start.left_tick, 0.0, "Home goes to the clip's start");
    let on = press(&mut h, Key::ArrowRight);
    assert!(on.left_tick > 0.0, "Right steps on");
    assert_eq!(on.x_zoom, end.x_zoom, "the keys move the view without zooming it");
}

/// The toolbar, Fit with it, has rows of its own under the header's hint.
#[test]
fn the_header_hint_and_the_toolbar_with_fit_never_overlap() {
    for width in [900.0, 1100.0, 1300.0, 1600.0] {
        let h = harness_sized(width);
        let hint = h.get_by_label_contains("drag: move/select").rect();
        let button = |name: &str| h.get_by_role_and_label(Role::Button, name).rect();
        let (first, fit) = (button("Actions"), button("Fit"));
        assert!(!hint.intersects(first) && !hint.intersects(fit), "{width}: the hint {hint:?} runs into {first:?} or {fit:?}");
        assert!(fit.right() <= body(&h.ctx).right(), "{width}: Fit {fit:?} is cut off");
        assert!(first.top() >= hint.bottom() && fit.top() >= hint.bottom(), "{width}: the toolbar is under the hint");
    }
}

/// The piano roll, as the editor last drew it.
fn roll(ctx: &egui::Context) -> Rect {
    ctx.data(|d| d.get_temp(Id::unique("soundcraft-midi-roll"))).unwrap()
}

/// Where `tick` and the middle of `pitch`'s row are on screen, from the view the editor reports.
fn at(ctx: &egui::Context, app: &SoundApp, tick: f64, pitch: u8) -> Pos2 {
    let (v, r) = (app.midi.view, roll(ctx));
    let per_tick = f64::from(r.width()) * f64::from(v.x_zoom) / v.len_ticks as f64;
    pos2(r.left() + ((tick - v.left_tick) * per_tick) as f32, r.top() + (f32::from(127 - pitch) + 0.5) * v.row_h - v.scroll)
}

fn notes(app: &SoundApp, clip: ClipId) -> Vec<Note> {
    let ClipContent::Midi { sequence } = &app.engine.session().find_clip(clip).unwrap().1.content else { panic!("MIDI clip required") };
    sequence.notes.clone()
}

fn add(app: &mut SoundApp, clip: ClipId, pitch: u8, start: i64, length: i64) {
    app.run("midi.note_add", json!({"clip": clip.0, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
}

/// The editor zoomed in on both axes and scrolled to the middle of its clip, and the first quarter note's tick in view,
/// with two more on screen after it.
fn zoomed_editor() -> (egui::Context, SoundApp, ClipId, i64) {
    let (ctx, mut app, clip) = editor();
    // Rows more than twice the usual height: their middle is past where a usual row would end.
    app.run("ui.midi_zoom", json!({"x": 4.0, "y": 3.0})).unwrap();
    let len = app.midi.view.len_ticks;
    app.run("ui.midi_view", json!({"left_tick": len / 2, "top_pitch": 64})).unwrap();
    frame(&ctx, &mut app, vec![]);
    let v = app.midi.view;
    assert!(v.left_tick > 0.0 && v.scroll > 0.0, "scrolled on both axes: {v:?}");
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    let tick = (v.left_tick as i64 / quarter + 1) * quarter;
    assert!(roll(&ctx).contains(at(&ctx, &app, (tick + 5 * quarter / 2) as f64, 60)));
    (ctx, app, clip, tick)
}

fn drag(ctx: &egui::Context, app: &mut SoundApp, from: Pos2, to: Pos2) {
    frame(ctx, app, vec![Event::PointerMoved(from)]);
    frame(ctx, app, vec![button(from, true)]);
    for step in 1..=8 {
        frame(ctx, app, vec![Event::PointerMoved(from.lerp(to, step as f32 / 8.0))]);
    }
    frame(ctx, app, vec![button(to, false)]);
}

#[test]
fn trims_and_moves_follow_the_pointer_on_a_zoomed_and_scrolled_roll() {
    let (ctx, mut app, clip, tick) = zoomed_editor();
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    add(&mut app, clip, 60, tick, quarter);
    frame(&ctx, &mut app, vec![]);
    let grid = quarter / 4;
    // Just inside each end, dragged half a quarter note outwards.
    for (end, by) in [(true, quarter / 2), (false, -quarter / 2)] {
        let before = notes(&app, clip)[0];
        let (edge, inside) = if end { (before.start + before.length, -2.0) } else { (before.start, 2.0) };
        let to = at(&ctx, &app, (edge + by) as f64, 60);
        let from = at(&ctx, &app, edge as f64, 60) + vec2(inside, 0.0);
        drag(&ctx, &mut app, from, to);
        let after = notes(&app, clip)[0];
        let (moved, kept) = if end {
            (after.start + after.length, after.start == before.start)
        } else {
            (after.start, after.start + after.length == before.start + before.length)
        };
        assert!(kept, "the other end stays: {before:?} -> {after:?}");
        assert!((moved - (edge + by)).abs() <= grid, "the end is dropped at tick {moved}, the pointer was at {}", edge + by);
    }
    // Moved two rows up by its middle.
    let before = notes(&app, clip)[0];
    let middle = (before.start + before.length / 2) as f64;
    let (from, to) = (at(&ctx, &app, middle, 60), at(&ctx, &app, middle, 62));
    drag(&ctx, &mut app, from, to);
    assert_eq!(notes(&app, clip)[0], Note { pitch: 62, ..before }, "the note lands on the row under the pointer");
}

#[test]
fn erase_and_the_box_take_the_notes_under_the_pointer_on_a_zoomed_and_scrolled_roll() {
    let (ctx, mut app, clip, tick) = zoomed_editor();
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    // One out of view to the left on the same row, three in a row on screen, and one two rows above them.
    add(&mut app, clip, 60, 0, quarter);
    for (pitch, start) in [(60, tick), (60, tick + quarter), (60, tick + 2 * quarter), (62, tick + quarter)] {
        add(&mut app, clip, pitch, start, quarter / 2);
    }
    frame(&ctx, &mut app, vec![]);
    let over = |app: &SoundApp, start: i64, pitch: u8| at(&ctx, app, (start + quarter / 4) as f64, pitch);
    let starts = |app: &SoundApp| notes(app, clip).iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>();

    // A box around the last two of the row, its corners half a row clear of the notes.
    let (a, b) = (over(&app, tick + quarter / 2, 60), over(&app, tick + 3 * quarter - quarter / 4, 60));
    let half = vec2(0.0, app.midi.view.row_h * 0.75);
    drag(&ctx, &mut app, a - half, b + half);
    let boxed: Vec<_> = app.midi.selected.iter().map(|&i| starts(&app)[i]).collect();
    assert_eq!(boxed, [(60, tick + quarter), (60, tick + 2 * quarter)], "the box takes the notes it surrounds");

    app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    let (first, last) = (over(&app, tick, 60), over(&app, tick + quarter, 60));
    drag(&ctx, &mut app, first, last);
    assert_eq!(starts(&app), [(60, 0), (62, tick + quarter), (60, tick + 2 * quarter)], "the drag erased the two it crossed");
    let click = over(&app, tick + quarter, 62);
    for events in [vec![Event::PointerMoved(click)], vec![button(click, true)], vec![button(click, false)]] {
        frame(&ctx, &mut app, events);
    }
    assert_eq!(starts(&app), [(60, 0), (60, tick + 2 * quarter)], "the click erased the one under it");
}

/// The range keys, Paste Here and Split Here read the tick under the pointer.
#[test]
fn the_range_keys_mark_the_time_under_the_pointer_on_a_scrolled_roll() {
    let (ctx, mut app, clip, tick) = zoomed_editor();
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    for (press, at_tick) in [(Key::I, tick), (Key::O, tick + 2 * quarter)] {
        let to = at(&ctx, &app, at_tick as f64 + 1.0, 60);
        frame(&ctx, &mut app, vec![Event::PointerMoved(to)]);
        frame(&ctx, &mut app, vec![key(press, Modifiers::NONE)]);
    }
    let s = app.engine.session();
    let base = s.tempo.samples_to_ticks(s.find_clip(clip).unwrap().1.start, s.sample_rate);
    let selected = [s.edit.selection.start, s.edit.selection.end].map(|sample| s.tempo.samples_to_ticks(sample, s.sample_rate) - base);
    for (got, want) in selected.into_iter().zip([tick, tick + 2 * quarter]) {
        assert!((got - want).abs() <= quarter / 4, "the range is {selected:?}, the pointer was at {want}");
    }
}

/// With taller rows, a clip opened next is shown whole with its own notes in view, also one opened in another view.
#[test]
fn a_clip_opened_on_a_zoomed_roll_is_whole_with_its_notes_in_view() {
    for view in ["piano_roll", "fretboard"] {
        let (ctx, mut app, clip) = editor();
        add(&mut app, clip, 30, 0, 480);
        let second = app.run("midi.new_clip", json!({"track": "Keys", "start": 768_000, "length": 384_000})).unwrap()["clip"].as_u64().unwrap();
        add(&mut app, ClipId(second), 100, 0, 480);
        app.run("ui.midi_fit", json!({})).unwrap();
        app.run("ui.midi_zoom", json!({"x": 4.0, "y": 2.0})).unwrap();
        app.run("ui.midi_view", json!({"left_tick": 1e9})).unwrap();
        frame(&ctx, &mut app, vec![]);
        app.run("midi.editor_view", json!({"view": view})).unwrap();
        app.run("edit.select", json!({"clips": [second]})).unwrap();
        frame(&ctx, &mut app, vec![]);
        app.run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
        frame(&ctx, &mut app, vec![]);
        let note = at(&ctx, &app, 240.0, 100);
        assert!(roll(&ctx).contains(note), "{view}: the note at {note:?} is out of the roll {:?}: {:?}", roll(&ctx), app.midi.view);
        assert_eq!(app.midi.view.x_zoom, 1.0, "{view}: and the clip is whole");
    }
}

/// Scrolled along the clip, notes start left of the roll: none is painted over the piano keys.
#[test]
fn notes_scrolled_out_to_the_left_are_not_painted_over_the_keys() {
    let mut h = harness();
    let len = {
        let app = h.state_mut();
        app.run("track.new", json!({"name": "Behind", "kind": "midi"})).unwrap();
        let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 960_000, "length": 384_000})).unwrap()["clip"].as_u64().unwrap();
        let behind = app.run("midi.new_clip", json!({"track": "Behind", "start": 960_000, "length": 384_000})).unwrap()["clip"].as_u64().unwrap();
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
        app.run("midi.reference_tracks", json!({"tracks": ["Behind"]})).unwrap();
        app.run("ui.midi_fit", json!({})).unwrap();
        let len = app.midi.view.len_ticks;
        for (clip, pitch) in [(clip, 60), (behind, 61)] {
            add(app, ClipId(clip), pitch, 0, len);
        }
        app.run("ui.midi_zoom", json!({"x": 4.0})).unwrap();
        app.run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
        len
    };
    h.state_mut().run("ui.midi_view", json!({"left_tick": len / 2})).unwrap();
    h.run_steps(3);
    // An Erase drag over the edited note outlines it.
    let from = at(&h.ctx, h.state(), len as f64 * 0.55, 60);
    h.event(Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    h.event(Event::PointerMoved(from + vec2(40.0, 0.0)));
    h.run_steps(2);
    let (r, row_h) = (roll(&h.ctx), h.state().midi.view.row_h);
    let across = |s: &egui::epaint::ClippedShape| match &s.shape {
        egui::Shape::Rect(rect) => {
            rect.rect.left() < r.left() - 1.0
                && rect.rect.right() > r.left() + 1.0
                && rect.rect.height() <= row_h + 1.0
                && r.contains(pos2(r.center().x, rect.rect.center().y))
        }
        _ => false,
    };
    let crossing: Vec<Rect> = h.output().shapes.iter().filter(|s| across(s)).map(|s| s.clip_rect).collect();
    assert!(crossing.len() >= 3, "the edited note, the other track's and the outline all start left of the roll: {crossing:?}");
    assert!(crossing.iter().all(|clip| clip.left() >= r.left()), "one is painted over the keys: {crossing:?}");
}

/// The chosen piano key is scrolled into view by its whole row, however tall the rows are.
#[test]
fn the_piano_key_chosen_by_keyboard_stays_in_view_with_tall_rows() {
    let mut h = harness();
    h.state_mut().run("ui.midi_zoom", json!({"y": 4.0})).unwrap();
    h.run_steps(2);
    h.get_by_label_contains("Piano keys, ").focus();
    h.run_steps(2);
    // Octaves down from middle C, then up past it.
    for (arrow, chosen) in [(Key::ArrowDown, [48, 36, 24, 12]), (Key::ArrowUp, [24, 36, 48, 60]), (Key::ArrowUp, [72, 84, 96, 108])] {
        for pitch in chosen {
            h.event(Event::Key { key: arrow, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::SHIFT });
            h.run_steps(2);
            let (r, v) = (roll(&h.ctx), h.state().midi.view);
            let middle = at(&h.ctx, h.state(), v.left_tick, pitch).y;
            assert!(middle - v.row_h / 2.0 >= r.top() - 0.5 && middle + v.row_h / 2.0 <= r.bottom() + 0.5, "{pitch} is not in view: {v:?}");
        }
    }
}

/// The grips that trim the clip are at its ends: out of view they are not offered, and one moved with the keyboard
/// stays in view with the focus.
#[test]
fn a_clip_end_has_its_grip_only_while_it_is_in_view() {
    let mut h = harness();
    h.get_by_label("Clip Start");
    h.state_mut().run("ui.midi_zoom", json!({"x": 4.0})).unwrap();
    h.run_steps(2);
    assert!(h.query_by_label("Clip Start").is_none() && h.query_by_label("Clip End").is_none(), "neither end is in view");
    h.state_mut().run("ui.midi_view", json!({"left_tick": 1e9})).unwrap();
    h.run_steps(2);
    let before = h.state().midi.view.len_ticks;
    h.get_by_label("Clip End").focus();
    h.run_steps(2);
    for _ in 0..3 {
        h.event(Event::Key { key: Key::ArrowLeft, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert!(h.get_by_label("Clip End").is_focused(), "the grip keeps the focus");
    }
    assert!(h.state().midi.view.len_ticks < before, "each press trims the clip");
}

/// Over the piano roll the MIDI zoom's keys change the height of its rows, as the waveform zoom's do, and leave the
/// notes in the Edit window as they are.
#[test]
fn the_midi_zoom_keys_are_the_rolls_over_it() {
    let (ctx, mut app, _) = editor();
    let to = in_roll(&ctx);
    frame(&ctx, &mut app, vec![Event::PointerMoved(to)]);
    for (k, taller) in [(Key::CloseBracket, true), (Key::OpenCurlyBracket, false)] {
        let rows = app.midi.view.row_h;
        frame(&ctx, &mut app, vec![key(k, Modifiers::COMMAND | Modifiers::SHIFT)]);
        assert_eq!(soundcraft_engine::midi_zoom(&app.engine.session().edit), 1.0, "{k:?}: the Edit window");
        assert!(if taller { app.midi.view.row_h > rows } else { app.midi.view.row_h < rows }, "{k:?}: the rows");
    }
}

/// The zoom keys are the Edit window's, whatever keys its zoom commands have, except over a piano roll that is on
/// screen with nothing in front.
#[test]
fn zoom_keys_reach_the_roll_only_when_it_is_what_the_pointer_is_on() {
    let edit = |app: &SoundApp| app.engine.session().edit.zoom.samples_per_px;
    let press = |ctx: &egui::Context, app: &mut SoundApp, k: Key, m: Modifiers| {
        let before = (edit(app), app.midi.view.x_zoom);
        frame(ctx, app, vec![key(k, m)]);
        (edit(app) != before.0, app.midi.view.x_zoom != before.1)
    };
    let over = |ctx: &egui::Context, app: &mut SoundApp| {
        let to = in_roll(ctx);
        frame(ctx, app, vec![Event::PointerMoved(to)]);
        to
    };
    let (none, edit_window, the_roll) = ((false, false), (true, false), (false, true));

    let (ctx, mut app, _) = editor();
    over(&ctx, &mut app);
    assert_eq!(press(&ctx, &mut app, Key::T, Modifiers::NONE), the_roll);
    // A dialog that holds the shortcuts back holds these back too.
    app.ui.show_preferences = true;
    assert_eq!(press(&ctx, &mut app, Key::T, Modifiers::NONE), none, "behind Preferences");
    app.ui.show_preferences = false;
    frame(&ctx, &mut app, vec![]);

    // The Event List floats over the editor, under the pointer.
    app.ui.show_event_list = true;
    for _ in 0..3 {
        frame(&ctx, &mut app, vec![]);
    }
    let list = |ctx: &egui::Context| ctx.memory(|m| m.area_rect(Id::unique("MIDI Event List"))).unwrap();
    let (title, to) = (list(&ctx).center_top() + vec2(0.0, 12.0), in_roll(&ctx));
    drag(&ctx, &mut app, title, to);
    frame(&ctx, &mut app, vec![]);
    assert!(list(&ctx).contains(to) && roll(&ctx).contains(to), "the list is over the roll");
    assert_eq!(press(&ctx, &mut app, Key::T, Modifiers::NONE), edit_window, "on a window over the roll");
    app.ui.show_event_list = false;
    frame(&ctx, &mut app, vec![]);

    app.run("midi.editor_view", json!({"view": "step_grid"})).unwrap();
    frame(&ctx, &mut app, vec![]);
    over(&ctx, &mut app);
    assert_eq!(press(&ctx, &mut app, Key::T, Modifiers::NONE), edit_window, "over the Step Sequencer");
    app.run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    frame(&ctx, &mut app, vec![]);

    // Zoom In given other keys zooms the roll by those, and its old ones do nothing any more.
    over(&ctx, &mut app);
    assert_eq!(press(&ctx, &mut app, Key::CloseBracket, Modifiers::COMMAND), the_roll);
    app.run("ui.shortcut", json!({"command": "view.zoom_in", "shortcut": "Cmd+Alt+Shift+F9"})).unwrap();
    assert_eq!(press(&ctx, &mut app, Key::F9, Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT), the_roll, "its new keys");
    assert_eq!(press(&ctx, &mut app, Key::CloseBracket, Modifiers::COMMAND), none, "its old keys");

    // The roll's own commands take keys too, the row height's among them.
    let rows = app.midi.view.row_h;
    app.run("ui.shortcut", json!({"command": "ui.midi_zoom_in_vertical", "shortcut": "Cmd+Alt+Shift+F8"})).unwrap();
    frame(&ctx, &mut app, vec![key(Key::F8, Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT)]);
    assert!(app.midi.view.row_h > rows, "keys given to Taller Rows");
}

/// Cmd/Ctrl+wheel zooms time and Alt+wheel pitch, both around the pointer, and a sideways swipe moves along the clip.
#[test]
fn the_wheel_zooms_around_the_pointer_and_moves_along_the_clip() {
    let (ctx, mut app, _) = editor();
    let p = in_roll(&ctx) + vec2(200.0, 20.0);
    frame(&ctx, &mut app, vec![Event::PointerMoved(p)]);
    let turn = |app: &mut SoundApp, delta: egui::Vec2, modifiers: Modifiers| {
        let before = app.midi.view;
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            modifiers,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        };
        frame(&ctx, app, vec![Event::ModifiersChanged(modifiers), wheel]);
        for _ in 0..20 {
            frame(&ctx, app, vec![]);
        }
        frame(&ctx, app, vec![Event::ModifiersChanged(Modifiers::NONE)]);
        (before, app.midi.view)
    };
    let r = roll(&ctx);
    let tick = |v: soundcraft_ui_egui::midi_editor::MidiView| v.left_tick + f64::from((p.x - r.left()) / v.px_per_tick());
    let row = |v: soundcraft_ui_egui::midi_editor::MidiView| (v.scroll + p.y - r.top()) / v.row_h;

    let (a, b) = turn(&mut app, vec2(0.0, 120.0), Modifiers::COMMAND);
    assert!(b.x_zoom > a.x_zoom && b.row_h == a.row_h, "{a:?} -> {b:?}");
    assert!(f64::from(b.px_per_tick()) * (tick(b) - tick(a)).abs() < 1.0, "the time under the pointer stays: {a:?} -> {b:?}");
    let (a, b) = turn(&mut app, vec2(0.0, 60.0), Modifiers::ALT);
    assert!(b.row_h > a.row_h && b.x_zoom == a.x_zoom, "{a:?} -> {b:?}");
    assert!((row(b) - row(a)).abs() < 0.1, "the row under the pointer stays: {a:?} -> {b:?}");
    let (a, b) = turn(&mut app, vec2(-60.0, 0.0), Modifiers::NONE);
    assert!(b.left_tick > a.left_tick && b.x_zoom == a.x_zoom && b.scroll == a.scroll, "{a:?} -> {b:?}");
}

#[test]
fn playback_follows_the_zoomed_roll() {
    let (ctx, mut app, _) = editor();
    app.run("ui.midi_zoom", json!({"x": 4.0})).unwrap();
    app.engine.session_mut().edit.scrolling = "page".into();
    app.engine.transport.playing = true;
    app.engine.transport.position = 300_000;
    let before = app.midi.view.left_tick;
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), ..Default::default() };
    ctx.run_ui(raw, |ui| app.ui(ui)).textures_delta.clear();
    assert!(app.midi.view.left_tick > before, "the roll follows playback beyond its right edge");
}

// Adapted from MaxFairwinds's regression in PR #4557.
#[test]
fn a_click_during_playback_draws_where_it_was_pressed() {
    let (ctx, mut app, clip) = editor();
    app.run("edit.tool", json!({"tool": "pencil"})).unwrap();
    app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
    app.engine.session_mut().edit.scrolling = "continuous".into();
    app.engine.transport.playing = true;
    app.engine.transport.position = 150_000;
    let at = in_roll(&ctx);
    let step = |app: &mut SoundApp, events| {
        app.engine.transport.position += 4_000;
        frame(&ctx, app, events);
        app.midi.view.left_tick
    };
    step(&mut app, vec![Event::PointerMoved(at)]);
    let pressed = step(&mut app, vec![button(at, true)]);
    let (r, view) = (roll(&ctx), app.midi.view);
    let expected_tick = pressed + f64::from((at.x - r.left()) / r.width()) * view.len_ticks as f64 / f64::from(view.x_zoom);
    let expected_pitch = 127 - ((at.y - r.top() + view.scroll) / view.row_h).floor() as u8;
    assert_eq!(step(&mut app, vec![]), pressed, "the view stays still while held");
    let released = step(&mut app, vec![button(at, false)]);
    assert_eq!(released, pressed, "the roll moved under the click");
    let ClipContent::Midi { sequence } = &app.engine.session().find_clip(clip).unwrap().1.content else { panic!("a MIDI clip") };
    let [note] = sequence.notes.as_slice() else { panic!("the click drew one note") };
    assert_eq!(note.pitch, expected_pitch, "the note is on the pressed row");
    assert!(
        (note.start as f64 - expected_tick).abs() <= soundcraft_time::TICKS_PER_QUARTER as f64,
        "the note is at the pressed tick, allowing grid snapping"
    );
    assert!(step(&mut app, vec![]) > pressed, "the roll follows again");
}

#[test]
fn follow_resumes_after_stop_and_restart_in_each_midi_view() {
    for mode in ["page", "continuous"] {
        for (view, return_before_play) in
            [("piano_roll", false), ("fretboard", false), ("fretboard", true), ("step_grid", false), ("step_grid", true)]
        {
            let (ctx, mut app, _) = editor();
            app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
            app.run("options.scrolling", json!({"mode": mode})).unwrap();
            app.engine.transport.playing = true;
            app.engine.transport.position = 150_000;
            frame(&ctx, &mut app, vec![]);
            let followed = app.midi.view.left_tick;
            assert!(followed > 0.0, "{mode}, {view}: initial follow");
            let end = app.midi.view.len_ticks;
            app.run("ui.midi_view", json!({"left_tick": end})).unwrap();
            frame(&ctx, &mut app, vec![]);
            frame(&ctx, &mut app, vec![]);
            let panned = app.midi.view.left_tick;
            assert!(panned > followed, "{mode}, {view}: pan to the end holds follow");

            app.run("midi.editor_view", json!({"view": view})).unwrap();
            frame(&ctx, &mut app, vec![]);
            app.run("transport.stop", json!({})).unwrap();
            frame(&ctx, &mut app, vec![]);
            assert!(!app.is_playing(), "{mode}, {view}: stopped");
            if return_before_play {
                app.run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
            }
            app.run("transport.play", json!({})).unwrap();
            app.run("transport.locate", json!({"at": 150_000})).unwrap();
            frame(&ctx, &mut app, vec![]);
            assert!(app.is_playing() && app.position() >= 150_000, "{mode}, {view}: restarted at the requested position");
            if !return_before_play {
                app.run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
            }
            frame(&ctx, &mut app, vec![]);
            assert!(app.midi.view.left_tick < panned, "{mode}, {view}, return before play {return_before_play}: follow resumes");
        }
    }
}

#[test]
fn reselecting_scrolling_resumes_follow_after_a_pan() {
    for mode in ["page", "continuous"] {
        let (ctx, mut app, _) = editor();
        app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
        app.run("options.scrolling", json!({"mode": mode})).unwrap();
        app.engine.transport.playing = true;
        app.engine.transport.position = 150_000;
        frame(&ctx, &mut app, vec![]);
        let followed = app.midi.view.left_tick;
        assert!(followed > 0.0);
        let end = app.midi.view.len_ticks;
        app.run("ui.midi_view", json!({"left_tick": end})).unwrap();
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        let panned = app.midi.view.left_tick;
        assert!(panned > followed, "{mode}: pan holds follow");
        app.run("options.scrolling", json!({"mode": mode})).unwrap();
        frame(&ctx, &mut app, vec![]);
        assert!(app.midi.view.left_tick < panned, "{mode}: reselecting the mode resumes follow");
    }
}

#[test]
fn pointer_events_keep_the_view_fixed_until_release() {
    let (ctx, mut app, _) = editor();
    app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
    app.engine.session_mut().edit.scrolling = "continuous".into();
    app.engine.transport.playing = true;
    app.engine.transport.position = 150_000;
    let at = in_roll(&ctx);
    let step = |app: &mut SoundApp, events| {
        app.engine.transport.position += 4_000;
        frame(&ctx, app, events);
        app.midi.view.left_tick
    };
    step(&mut app, vec![Event::PointerMoved(at)]);
    let before = app.midi.view.left_tick;
    let same_frame = step(&mut app, vec![button(at, true), button(at, false)]);
    assert_eq!(same_frame, before, "a complete click in one frame holds the view");
    step(&mut app, vec![]);
    assert!(step(&mut app, vec![]) > before, "follow resumes");

    let pressed = step(&mut app, vec![button(at, true)]);
    let outside = pos2(1.0, 1.0);
    assert_eq!(step(&mut app, vec![Event::PointerMoved(outside)]), pressed, "a press begun in the editor still owns the view");
    assert_eq!(step(&mut app, vec![]), pressed, "holding outside keeps the view fixed");
    assert_eq!(step(&mut app, vec![button(outside, false)]), pressed, "release outside keeps the view fixed");
    let resumed = step(&mut app, vec![]);
    assert!(resumed > pressed, "follow resumes after release");

    step(&mut app, vec![button(outside, true)]);
    let outside_held = step(&mut app, vec![]);
    assert!(step(&mut app, vec![]) > outside_held, "holding outside does not block follow");
    step(&mut app, vec![button(outside, false)]);
}

#[test]
fn selecting_during_playback_hits_the_pressed_note() {
    let (ctx, mut app, clip) = editor();
    app.run("midi.editor_tool", json!({"tool": "select"})).unwrap();
    app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
    app.engine.session_mut().edit.scrolling = "continuous".into();
    app.engine.transport.playing = true;
    app.engine.transport.position = 150_000;
    frame(&ctx, &mut app, vec![]);
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    let start = (app.midi.view.left_tick as i64 / quarter + 2) * quarter;
    add(&mut app, clip, 60, start, quarter / 2);
    add(&mut app, clip, 60, start + quarter, quarter / 2);
    app.midi.selected.clear();
    frame(&ctx, &mut app, vec![]);
    let point = at(&ctx, &app, (start + quarter / 4) as f64, 60);
    assert!(roll(&ctx).contains(point));
    frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
    let pressed = app.midi.view.left_tick;
    app.engine.transport.position += 4_000;
    frame(&ctx, &mut app, vec![button(point, true)]);
    app.engine.transport.position += 4_000;
    frame(&ctx, &mut app, vec![button(point, false)]);
    assert_eq!(app.midi.view.left_tick, pressed, "the view stays still through release");
    let selected: Vec<_> = app.midi.selected.iter().map(|&i| (notes(&app, clip)[i].pitch, notes(&app, clip)[i].start)).collect();
    assert_eq!(selected, [(60, start)], "the click selects the pressed note");
}

#[test]
fn touch_release_outside_the_editor_keeps_the_view_fixed() {
    let (ctx, mut app, _) = editor();
    app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
    app.engine.session_mut().edit.scrolling = "continuous".into();
    app.engine.transport.playing = true;
    app.engine.transport.position = 150_000;
    let at = in_roll(&ctx);
    let touch = |pos, phase| Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(0), phase, pos, force: None };
    let step = |app: &mut SoundApp, events| {
        app.engine.transport.position += 4_000;
        frame(&ctx, app, events);
        app.midi.view.left_tick
    };
    step(&mut app, vec![Event::PointerMoved(at)]);
    let pressed = step(&mut app, vec![Event::PointerMoved(at), button(at, true), touch(at, egui::TouchPhase::Start)]);
    let outside = pos2(1.0, 1.0);
    assert_eq!(step(&mut app, vec![Event::PointerMoved(outside), touch(outside, egui::TouchPhase::Move)]), pressed);
    assert_eq!(step(&mut app, vec![]), pressed, "the touch remains held outside");
    assert_eq!(step(&mut app, vec![button(outside, false), Event::PointerGone, touch(outside, egui::TouchPhase::End)]), pressed);
    step(&mut app, vec![]);
    assert!(step(&mut app, vec![]) > pressed, "follow resumes after the touch ends");
}

#[test]
fn follow_tracks_playback_across_tempo_changes_and_off_grid_clips() {
    for start in [0, 12_345] {
        for mode in ["page", "continuous", "none"] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
            app.ui.show_midi_editor = true;
            for (at, bpm) in [(0, 104), (128_000, 60), (256_000, 174)] {
                app.run("event.tempo", json!({"at": at, "bpm": bpm})).unwrap();
            }
            let created = app.run("midi.new_clip", json!({"track": "Keys", "start": start, "length": 384_000})).unwrap();
            let clip = ClipId(created["clip"].as_u64().unwrap());
            app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
            app.run("ui.midi_zoom", json!({"x": 8.0})).unwrap();
            app.run("options.scrolling", json!({"mode": mode})).unwrap();
            let ctx = egui::Context::default();
            soundcraft_ui_egui::framework::install_headless(&ctx);
            for _ in 0..6 {
                frame(&ctx, &mut app, vec![]);
            }
            let (clip_start, clip_end) = {
                let (_, clip) = app.engine.session().find_clip(clip).unwrap();
                (clip.start, clip.end())
            };
            let initial = app.midi.view.left_tick;
            app.engine.transport.playing = true;
            for n in 0..=16 {
                let pos = clip_start + (clip_end - clip_start - 1) * n / 16;
                app.engine.transport.position = pos;
                frame(&ctx, &mut app, vec![]);
                let s = app.engine.session();
                let tick = s.tempo.samples_to_ticks_f(pos, s.sample_rate) - s.tempo.samples_to_ticks_f(clip_start, s.sample_rate);
                let view = app.midi.view;
                let width = view.len_ticks as f64 / f64::from(view.x_zoom);
                if mode == "none" {
                    assert_eq!(view.left_tick, initial, "{mode}, start {start}, position {pos}");
                } else {
                    assert!(
                        tick >= view.left_tick - 2.0 && tick <= view.left_tick + width + 2.0,
                        "{mode}, start {start}, position {pos}: playhead outside view"
                    );
                    if mode == "continuous" {
                        let centered = (tick - width / 2.0).clamp(0.0, (view.len_ticks as f64 - width).max(0.0));
                        assert!((view.left_tick - centered).abs() <= 2.0, "continuous follow stays centered within the clip");
                    }
                }
            }
        }
    }
}
