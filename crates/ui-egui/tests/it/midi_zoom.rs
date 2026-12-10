//! MIDI Editor zoom (#1543): its keys over the editor, the Pencil on a zoomed roll, and the sliders.
use egui::accesskit::Role;
use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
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
    pos2(b.left() + 300.0, b.top() + 60.0)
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

#[test]
fn the_header_hint_stays_left_of_the_toolbar_in_a_narrow_window() {
    let h = harness_sized(1000.0);
    let hint = h.get_by_label_contains("Pencil: add").rect();
    let fit = h.get_by_role_and_label(Role::Button, "Fit").rect();
    assert!(hint.right() <= fit.left(), "the hint {hint:?} runs under the toolbar, whose first button is {fit:?}");
}
