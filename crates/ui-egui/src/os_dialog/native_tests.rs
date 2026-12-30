//! Run the child pass inside the root pass, as eframe does. Only the child gets these events.
use crate::{Services, SoundApp};
use egui::{Context, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportId, ViewportInfo, accesskit::Role, pos2, vec2};
use serde_json::json;
use std::cell::{Cell, RefCell};

thread_local! {
    static INPUT: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static FOCUSED: Cell<bool> = const { Cell::new(true) };
    static SLIDER: Cell<Rect> = const { Cell::new(Rect::NOTHING) };
    static VALUE: Cell<Rect> = const { Cell::new(Rect::NOTHING) };
    static COMMANDS: RefCell<Vec<egui::ViewportCommand>> = const { RefCell::new(Vec::new()) };
}

fn frame(ctx: &Context, app: &mut SoundApp, title: &str, events: Vec<Event>) {
    child_frame(ctx, app, title, events, vec![]);
}

fn child_frame(ctx: &Context, app: &mut SoundApp, title: &str, events: Vec<Event>, viewport_events: Vec<egui::ViewportEvent>) {
    INPUT.set(events);
    let id = ViewportId::from_hash_of(("soundcraft.dialog", title));
    let focused = FOCUSED.get();
    let root = ViewportInfo { focused: Some(!focused), ..Default::default() };
    let child = ViewportInfo { parent: Some(ViewportId::ROOT), focused: Some(focused), events: viewport_events, ..Default::default() };
    let viewports = [(ViewportId::ROOT, root), (id, child)].into_iter().collect();
    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1100.0)));
    let input = RawInput { viewports, screen_rect, focused: !focused, ..Default::default() };
    let child = input.clone();
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        assert_eq!(viewport.ids.this, id);
        let raw = RawInput { viewport_id: id, events: INPUT.take(), focused, ..child.clone() };
        let mut output = ctx.run_ui(raw, viewport.viewport_ui_cb);
        output.textures_delta.clear();
        COMMANDS.with_borrow_mut(|commands| commands.extend(output.viewport_output.remove(&id).into_iter().flat_map(|v| v.commands)));
        SLIDER.set(Rect::NOTHING);
        VALUE.set(Rect::NOTHING);
        for (_, node) in output.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes) {
            if let Some(b) = node.bounds() {
                let rect = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
                match node.role() {
                    Role::Slider if rect.top() > SLIDER.get().top() || !SLIDER.get().is_positive() => SLIDER.set(rect),
                    Role::SpinButton | Role::MultilineTextInput if rect.top() > VALUE.get().top() || !VALUE.get().is_positive() => VALUE.set(rect),
                    _ => {}
                }
            }
        }
    });
    ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
}

fn prepare(app: &mut SoundApp, title: &str) -> Context {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    FOCUSED.set(true);
    for _ in 0..5 {
        frame(&ctx, app, title, vec![]);
    }
    ctx
}

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn drag_appearance_scale() -> (SoundApp, Context, Pos2) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.extra.show_ui_customization = true;
    let ctx = prepare(&mut app, "Appearance");
    assert!(SLIDER.get().is_positive());
    let draw = |app: &mut SoundApp, events| frame(&ctx, app, "Appearance", events);
    let rail = SLIDER.get();
    let at = rail.center();
    draw(&mut app, vec![Event::PointerMoved(at), press(at, true)]);
    let first = app.extra.ui_scale;
    let end = rail.right_center() - vec2(4.0, 0.0);
    draw(&mut app, vec![Event::PointerMoved(end)]);
    let last = app.extra.ui_scale;
    assert!(last > first && last > 1.0, "{first}, {last}");
    draw(&mut app, vec![]);
    assert_eq!((app.extra.applied_scale(), ctx.zoom_factor()), (1.0, 1.0));
    (app, ctx, end)
}

#[test]
fn closing_appearance_mid_drag_applies_the_last_scale() {
    let (mut app, ctx, _) = drag_appearance_scale();
    let pending = app.extra.ui_scale;
    // The child still has focus and the button is down. Only the close request ends the drag.
    child_frame(&ctx, &mut app, "Appearance", vec![], vec![egui::ViewportEvent::Close]);
    assert!(!app.extra.show_ui_customization);
    assert_eq!(app.extra.applied_scale(), pending);
    frame(&ctx, &mut app, "Appearance", vec![]);
    assert_eq!(ctx.zoom_factor(), pending);
    app.extra.show_ui_customization = true;
    frame(&ctx, &mut app, "Appearance", vec![]);
    assert_eq!((app.extra.applied_scale(), ctx.zoom_factor()), (pending, pending));
}

#[test]
fn appearance_applies_scale_after_release_or_focus_loss() {
    let (mut app, ctx, end) = drag_appearance_scale();
    let last = app.extra.ui_scale;
    let draw = |app: &mut SoundApp, events| frame(&ctx, app, "Appearance", events);
    draw(&mut app, vec![press(end, false)]);
    draw(&mut app, vec![]);
    assert_eq!((app.extra.applied_scale(), ctx.zoom_factor()), (last, last));
    // AccessKit gives the slider's bounds in points. The root carries the zoom transform.
    let at = SLIDER.get().center();
    draw(&mut app, vec![Event::PointerMoved(at), press(at, true)]);
    assert_ne!(app.extra.ui_scale, last);
    assert_eq!(app.extra.applied_scale(), last);
    FOCUSED.set(false);
    draw(&mut app, vec![Event::WindowFocused(false)]);
    assert_eq!(app.extra.applied_scale(), app.extra.ui_scale);
}

#[test]
fn a_clip_effects_edit_across_an_idle_frame_undoes_in_one_step() -> Result<(), Box<dyn std::error::Error>> {
    for end in ["Enter", "blur", "close"] {
        check_gain(end)?;
    }
    Ok(())
}

/// Clip Effects in a window of its own for a clip with its gain at 6, and where the session keeps that gain.
fn clip_effects() -> Result<(SoundApp, Context, String), String> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let kick = app.engine.session().track_by_name("Kick").ok_or("missing Kick track")?;
    let clip = kick.clips().iter().find(|c| c.is_audio()).ok_or("missing Kick audio clip")?.id;
    app.run("edit.select", json!({"clips": [clip.0]}))?;
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"gain": 6.0}}))?;
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let ctx = prepare(&mut app, "Clip Effects");
    assert!(SLIDER.get().is_positive());
    Ok((app, ctx, format!("clip_fx.{}.gain", clip.0)))
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

/// Types 12 over the gain in its value field, an idle frame between the digits. The field stays open.
fn type_twelve(ctx: &Context, app: &mut SoundApp, gain: &str) {
    let draw = |app: &mut SoundApp, events| frame(ctx, app, "Clip Effects", events);
    let rail = SLIDER.get();
    let value = VALUE.get();
    assert!(value.left() > rail.right() && (value.center().y - rail.center().y).abs() < 4.0, "{value:?}, {rail:?}");
    let at = value.center();
    draw(app, vec![Event::PointerMoved(at)]);
    draw(app, vec![press(at, true)]);
    draw(app, vec![press(at, false)]);
    draw(app, vec![]);
    draw(app, vec![]);
    draw(app, vec![key(Key::A, Modifiers::COMMAND), Event::Text("1".into())]);
    draw(app, vec![]);
    assert_eq!(app.engine.session().edit.values[gain], 1.0);
    draw(app, vec![]);
    draw(app, vec![Event::Text("2".into())]);
    draw(app, vec![]);
}

fn check_gain(end: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (mut app, ctx, gain_key) = clip_effects()?;
    let draw = |app: &mut SoundApp, events| frame(&ctx, app, "Clip Effects", events);
    let gain = |app: &SoundApp| app.engine.session().edit.values[&gain_key];
    let original = gain(&app);
    type_twelve(&ctx, &mut app, &gain_key);
    match end {
        "Enter" => draw(&mut app, vec![key(Key::Enter, Modifiers::NONE)]),
        "blur" => {
            FOCUSED.set(false);
            draw(&mut app, vec![Event::WindowFocused(false)]);
        }
        _ => draw(&mut app, vec![key(Key::W, Modifiers::COMMAND)]),
    }
    draw(&mut app, vec![]);
    assert_eq!(gain(&app), 12.0);
    assert_eq!(app.ui.show_clip_effects, end != "close");
    assert!(app.engine.merge_key().is_none(), "{end} ends the edit");
    app.engine.execute("edit.undo", &json!({}))?;
    assert_eq!(gain(&app), original);
    app.engine.execute("edit.redo", &json!({}))?;
    assert_eq!(gain(&app), 12.0);
    Ok(())
}

/// The field of a typed value stays open through a drag of the rail. What the pointer sets is an undo step of its own
/// all the same, and so is what is typed after it, as where Clip Effects is drawn in the main window.
#[test]
fn a_drag_of_the_clip_effects_rail_after_a_typed_gain_is_a_step_of_its_own() {
    let (mut app, ctx, gain_key) = clip_effects().unwrap();
    let draw = |app: &mut SoundApp, events| frame(&ctx, app, "Clip Effects", events);
    let gain = |app: &SoundApp| app.engine.session().edit.values[&gain_key];
    type_twelve(&ctx, &mut app, &gain_key);
    let typed = gain(&app);
    let from = SLIDER.get().left_center() + vec2(12.0, 0.0);
    let to = from + vec2(30.0, 0.0);
    draw(&mut app, vec![Event::PointerMoved(from), press(from, true)]);
    draw(&mut app, vec![Event::PointerMoved(to)]);
    draw(&mut app, vec![press(to, false)]);
    draw(&mut app, vec![]);
    let dragged = gain(&app);
    assert!(dragged < typed, "the rail took the drag: {dragged}");
    draw(&mut app, vec![Event::Text("3".into())]);
    draw(&mut app, vec![]);
    assert_ne!(gain(&app), dragged, "the field is still open");
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(gain(&app), dragged, "Undo takes back what was typed after the drag");
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(gain(&app), typed, "and then the drag alone");
}

#[test]
fn control_on_a_native_host_keeps_preferences_in_the_main_window() {
    let (_sender, rx) = std::sync::mpsc::channel();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default()).with_control(rx);
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    assert!(super::native(&ctx));
    app.run("setup.preferences", json!({"value": true})).unwrap();
    for _ in 0..4 {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        output.textures_delta.clear();
        assert!(!super::native(&ctx));
        assert!(output.viewport_output.keys().all(|id| *id == ViewportId::ROOT));
    }
    assert!(app.ui.show_preferences);
    let escape = Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let input = RawInput { events: vec![escape], ..Default::default() };
    ctx.run_ui(input, |ui| {
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
    assert!(!app.ui.show_preferences);
}

fn edit_across_idle_frames(app: &mut SoundApp, title: &str, first: &str, second: &str) {
    let ctx = prepare(app, title);
    assert!(VALUE.get().is_positive());
    let at = VALUE.get().center();
    let mut draw = |events| frame(&ctx, app, title, events);
    draw(vec![Event::PointerMoved(at)]);
    draw(vec![press(at, true)]);
    draw(vec![press(at, false)]);
    draw(vec![]);
    draw(vec![key(Key::A, Modifiers::COMMAND), Event::Text(first.into())]);
    draw(vec![]);
    draw(vec![]);
    draw(vec![Event::Text(second.into())]);
    draw(vec![]);
    draw(vec![key(Key::W, Modifiers::COMMAND)]);
    draw(vec![]);
    assert!(app.engine.merge_key().is_none(), "closing {title} ends its edit");
}

#[test]
fn metadata_comments_across_an_idle_frame_undo_in_one_step() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_metadata = true;
    let before = app.engine.session().comments.clone();
    edit_across_idle_frames(&mut app, "Metadata Inspector", "a", "b");
    assert_eq!(app.engine.session().comments, "ab");
    assert!(!app.ui.show_metadata);
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(app.engine.session().comments, before);
}

#[test]
fn event_velocity_across_an_idle_frame_undoes_in_one_step() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"kind": "midi", "name": "Keys"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "velocity": 100})).unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("window.event_list", json!({})).unwrap();
    let velocity = |app: &SoundApp| {
        let soundcraft_model::ClipContent::Midi { sequence } = &app.engine.session().track_by_name("Keys").unwrap().clips()[0].content else {
            panic!("a MIDI clip")
        };
        sequence.notes[0].velocity
    };
    edit_across_idle_frames(&mut app, "MIDI Event List", "6", "4");
    assert_eq!(velocity(&app), 64);
    assert!(!app.ui.show_event_list);
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(velocity(&app), 100);
}

/// The AFL/PFL path prompt in its own OS window: Return opens I/O Setup with the path row to take the
/// focus, and ⌘W closes it as Cancel does, leaving I/O Setup shut. Either way the prompt is gone.
#[test]
fn the_afl_pfl_path_prompt_in_its_own_window_opens_io_setup_or_cancels() {
    for (event, opens) in [(key(Key::Enter, Modifiers::NONE), true), (key(Key::W, Modifiers::COMMAND), false)] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.dialogs.set(crate::dialogs::Dialog::AflPflPathPrompt);
        let ctx = prepare(&mut app, "AFL/PFL Path");
        assert!(super::native(&ctx));
        assert_eq!(app.dialogs.open_name(), Some("afl_pfl_path_prompt"));
        frame(&ctx, &mut app, "AFL/PFL Path", vec![event]);
        // (A next frame would show I/O Setup in its own window.)
        assert_eq!(app.dialogs.open_name(), None, "opens: {opens}");
        assert_eq!((app.ui.show_io_setup, app.focus_afl_pfl_path), (opens, opens), "opens: {opens}");
    }
}

/// I/O Setup already open in its own OS window (behind the main one) when the AFL/PFL prompt's OK
/// asks for the path row: the row asks the OS to bring that window forward with the keys. A pass
/// that asks for nothing leaves the window where it is.
#[test]
fn the_prompts_ok_brings_an_open_io_setup_window_forward() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_io_setup = true;
    let ctx = prepare(&mut app, "I/O Setup");
    assert!(super::native(&ctx));
    COMMANDS.take();
    frame(&ctx, &mut app, "I/O Setup", vec![]);
    assert!(!COMMANDS.take().contains(&egui::ViewportCommand::Focus), "nothing asked");
    app.focus_afl_pfl_path = true;
    frame(&ctx, &mut app, "I/O Setup", vec![]);
    assert!(!app.focus_afl_pfl_path, "the row took the request");
    assert!(COMMANDS.take().contains(&egui::ViewportCommand::Focus), "the I/O Setup window is brought forward");
}
