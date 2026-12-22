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
}

fn frame(ctx: &Context, app: &mut SoundApp, title: &str, events: Vec<Event>) {
    INPUT.set(events);
    let id = ViewportId::from_hash_of(("soundcraft.dialog", title));
    let focused = FOCUSED.get();
    let root = ViewportInfo { focused: Some(!focused), ..Default::default() };
    let child = ViewportInfo { parent: Some(ViewportId::ROOT), focused: Some(focused), ..Default::default() };
    let viewports = [(ViewportId::ROOT, root), (id, child)].into_iter().collect();
    let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1100.0)));
    let input = RawInput { viewports, screen_rect, focused: !focused, ..Default::default() };
    let child = input.clone();
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        assert_eq!(viewport.ids.this, id);
        let raw = RawInput { viewport_id: id, events: INPUT.take(), focused, ..child.clone() };
        let mut output = ctx.run_ui(raw, viewport.viewport_ui_cb);
        output.textures_delta.clear();
        SLIDER.set(Rect::NOTHING);
        VALUE.set(Rect::NOTHING);
        for (_, node) in output.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes) {
            if let Some(b) = node.bounds() {
                let rect = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
                match node.role() {
                    Role::Slider if rect.top() > SLIDER.get().top() || !SLIDER.get().is_positive() => SLIDER.set(rect),
                    Role::SpinButton if rect.top() > VALUE.get().top() || !VALUE.get().is_positive() => VALUE.set(rect),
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
    assert!(SLIDER.get().is_positive());
    ctx
}

fn press(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

#[test]
fn appearance_applies_scale_after_release_or_focus_loss() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.extra.show_ui_customization = true;
    let ctx = prepare(&mut app, "Appearance");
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
    draw(&mut app, vec![press(end, false)]);
    draw(&mut app, vec![]);
    assert_eq!((app.extra.applied_scale(), ctx.zoom_factor()), (last, last));
    let at = SLIDER.get().center() / last;
    draw(&mut app, vec![Event::PointerMoved(at), press(at, true)]);
    assert_ne!(app.extra.ui_scale, last);
    assert_eq!(app.extra.applied_scale(), last);
    FOCUSED.set(false);
    draw(&mut app, vec![Event::WindowFocused(false)]);
    assert_eq!(app.extra.applied_scale(), app.extra.ui_scale);
}

#[test]
fn a_clip_effects_edit_across_an_idle_frame_undoes_in_one_step() {
    for end in ["Enter", "blur", "close"] {
        check_gain(end);
    }
}

fn check_gain(end: &str) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips().iter().find(|c| c.is_audio()).unwrap().id;
    app.run("edit.select", json!({"clips": [clip.0]})).unwrap();
    app.run("clip.effects_set", json!({"clips": [clip.0], "params": {"gain": 6.0}})).unwrap();
    app.engine.end_merge();
    app.ui.show_clip_effects = true;
    let ctx = prepare(&mut app, "Clip Effects");
    let draw = |app: &mut SoundApp, events| frame(&ctx, app, "Clip Effects", events);
    let key = format!("clip_fx.{}.gain", clip.0);
    let gain = |app: &SoundApp| app.engine.session().edit.values[&key];
    let original = gain(&app);
    let rail = SLIDER.get();
    let value = VALUE.get();
    assert!(value.left() > rail.right() && (value.center().y - rail.center().y).abs() < 4.0, "{value:?}, {rail:?}");
    let at = value.center();
    draw(&mut app, vec![Event::PointerMoved(at)]);
    draw(&mut app, vec![press(at, true)]);
    draw(&mut app, vec![press(at, false)]);
    draw(&mut app, vec![]);
    draw(&mut app, vec![]);
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    draw(&mut app, vec![key(Key::A, Modifiers::COMMAND), Event::Text("1".into())]);
    draw(&mut app, vec![]);
    assert_eq!(gain(&app), 1.0);
    draw(&mut app, vec![]);
    draw(&mut app, vec![Event::Text("2".into())]);
    draw(&mut app, vec![]);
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
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(gain(&app), original);
    app.engine.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(gain(&app), 12.0);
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
