//! Window › Video in Separate Window: the picture in an OS window of its own, which goes full screen and is found
//! again where it was left.
use std::cell::RefCell;

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, ViewportBuilder, ViewportId, ViewportInfo, pos2, vec2};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, UiState};

thread_local! {
    /// What the OS says of the Video window, and the keys pressed in it.
    static WINDOW: RefCell<ViewportInfo> = RefCell::new(ViewportInfo::default());
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    /// What the app last asked of the OS for it.
    static ASKED: RefCell<Option<ViewportBuilder>> = const { RefCell::new(None) };
}

fn video_id() -> ViewportId {
    ViewportId::from_hash_of("soundcraft.video")
}

fn windows() -> egui::ViewportIdMap<ViewportInfo> {
    let video = WINDOW.with(|w| ViewportInfo { parent: Some(ViewportId::ROOT), ..w.borrow().clone() });
    [(ViewportId::ROOT, ViewportInfo::default()), (video_id(), video)].into_iter().collect()
}

/// Draws the Video window as a native one: its pass runs inside the main window's, as eframe's does.
fn render(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    assert_eq!(viewport.ids.this, video_id());
    ASKED.set(Some(viewport.builder.clone()));
    let mut show = viewport.viewport_ui_cb;
    let input = RawInput {
        viewport_id: viewport.ids.this,
        viewports: windows(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(960.0, 568.0))),
        events: EVENTS.take(),
        ..Default::default()
    };
    ctx.run_ui(input, |ui| show(ui)).textures_delta.clear();
}

fn frames(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> Option<ViewportBuilder> {
    EVENTS.set(events);
    ASKED.set(None);
    for _ in 0..3 {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        ctx.run_ui(RawInput { viewports: windows(), screen_rect, ..Default::default() }, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    }
    ASKED.take()
}

fn place(outer: Rect, inner: Rect, fullscreen: bool) {
    WINDOW.with(|w| {
        let mut w = w.borrow_mut();
        w.outer_rect = Some(outer);
        w.inner_rect = Some(inner);
        w.fullscreen = Some(fullscreen);
    });
}

fn native() -> (egui::Context, SoundApp) {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render);
    (ctx, SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default()))
}

#[test]
fn the_video_window_moves_to_its_own_os_window_and_back() {
    let (ctx, mut app) = native();
    app.run("window.video", json!({})).unwrap();
    assert!(frames(&ctx, &mut app, Vec::new()).is_none(), "the Video window starts inside the main one");

    assert_eq!(app.run("window.video_separate", json!({})).unwrap(), json!({"value": true}));
    let asked = frames(&ctx, &mut app, Vec::new()).expect("an OS window for the picture");
    assert_eq!(asked.fullscreen, Some(false));
    assert_eq!(asked.position, None, "never placed: the OS chooses where");

    app.run("window.video_separate", json!({"value": false})).unwrap();
    assert!(frames(&ctx, &mut app, Vec::new()).is_none());
    assert!(app.ui.show_video, "the picture is back in the main window");

    // Asked for while the Video window is closed, it opens it.
    app.run("window.video", json!({"value": false})).unwrap();
    app.run("window.video_separate", json!({"value": true})).unwrap();
    assert!(app.ui.show_video);
    assert!(frames(&ctx, &mut app, Vec::new()).is_some());
}

#[test]
fn the_separate_video_window_goes_full_screen_and_esc_leaves_it() {
    let (ctx, mut app) = native();
    place(Rect::from_min_size(pos2(2000.0, 80.0), vec2(800.0, 500.0)), Rect::from_min_size(pos2(2000.0, 108.0), vec2(800.0, 472.0)), false);
    // Full screen asks for the separate window too.
    app.run("window.video_fullscreen", json!({})).unwrap();
    assert!(app.ui.show_video && app.ui.video_separate && app.ui.video_fullscreen);
    assert_eq!(frames(&ctx, &mut app, Vec::new()).unwrap().fullscreen, Some(true));
    place(Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    assert!(app.ui.video_fullscreen);

    let esc = [true, false].map(|pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    assert_eq!(frames(&ctx, &mut app, esc.to_vec()).unwrap().fullscreen, Some(false), "Esc leaves full screen");
    assert!(app.ui.video_separate, "and keeps the window");

    // The window's own full-screen button is followed.
    place(Rect::from_min_size(pos2(2000.0, 80.0), vec2(800.0, 500.0)), Rect::from_min_size(pos2(2000.0, 108.0), vec2(800.0, 472.0)), false);
    frames(&ctx, &mut app, Vec::new());
    place(Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    assert!(app.ui.video_fullscreen);

    // Hidden from the Window menu while full screen, it comes back as a window, like after its close box.
    app.run("window.video", json!({"value": false})).unwrap();
    assert!(!app.ui.video_fullscreen && app.ui.video_separate);
    frames(&ctx, &mut app, Vec::new());
    app.run("window.video", json!({"value": true})).unwrap();
    assert_eq!(frames(&ctx, &mut app, Vec::new()).unwrap().fullscreen, Some(false));

    // Back in the main window, nothing is full screen any more.
    app.run("window.video_separate", json!({"value": false})).unwrap();
    assert!(!app.ui.video_fullscreen);
}

#[test]
fn the_separate_video_window_is_found_where_it_was_left() {
    let (ctx, mut app) = native();
    app.run("window.video_separate", json!({"value": true})).unwrap();
    place(Rect::from_min_size(pos2(2000.0, 80.0), vec2(800.0, 500.0)), Rect::from_min_size(pos2(2000.0, 108.0), vec2(800.0, 472.0)), false);
    frames(&ctx, &mut app, Vec::new());
    assert_eq!(app.ui.video_window_rect, Some([2000.0, 80.0, 800.0, 472.0]));
    // Full screen does not replace the place to come back to.
    app.run("window.video_fullscreen", json!({"value": true})).unwrap();
    place(Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    assert_eq!(app.ui.video_window_rect, Some([2000.0, 80.0, 800.0, 472.0]));

    // The next launch: the settings come back and the window opens in the same place, full screen.
    let saved = serde_json::to_string(&app.ui).unwrap();
    let (ctx, mut app) = native();
    app.ui = serde_json::from_str::<UiState>(&saved).unwrap();
    let asked = frames(&ctx, &mut app, Vec::new()).expect("the Video window opens in its own window again");
    assert_eq!(asked.position, Some(pos2(2000.0, 80.0)));
    assert_eq!(asked.inner_size, Some(vec2(800.0, 472.0)));
    assert_eq!(asked.fullscreen, Some(true));

    // Closing the window closes Video; opening it again uses its own window.
    WINDOW.with(|w| w.borrow_mut().events.push(egui::ViewportEvent::Close));
    frames(&ctx, &mut app, Vec::new());
    assert!(!app.ui.show_video && app.ui.video_separate && !app.ui.video_fullscreen);
}

#[test]
fn a_video_window_hidden_from_the_menu_reopens_where_it_was_moved_to() {
    let (ctx, mut app) = native();
    app.ui.video_window_rect = Some([100.0, 100.0, 640.0, 360.0]);
    app.run("window.video_separate", json!({"value": true})).unwrap();
    assert_eq!(frames(&ctx, &mut app, Vec::new()).unwrap().position, Some(pos2(100.0, 100.0)));
    // Dragged elsewhere, then hidden with Window › Video and shown again.
    place(Rect::from_min_size(pos2(2000.0, 80.0), vec2(800.0, 500.0)), Rect::from_min_size(pos2(2000.0, 108.0), vec2(800.0, 472.0)), false);
    frames(&ctx, &mut app, Vec::new());
    app.run("window.video", json!({"value": false})).unwrap();
    assert!(frames(&ctx, &mut app, Vec::new()).is_none());
    app.run("window.video", json!({"value": true})).unwrap();
    let asked = frames(&ctx, &mut app, Vec::new()).unwrap();
    assert_eq!((asked.position, asked.inner_size), (Some(pos2(2000.0, 80.0)), Some(vec2(800.0, 472.0))));
}

/// Where the backend cannot open a second OS window the picture is the floating panel in the main one: the main
/// window's keys are handled once, as without it, and its place and full-screen state are not taken for the
/// picture's.
#[test]
fn an_embedded_separate_video_window_leaves_the_main_windows_input_and_place_alone() {
    let run = |video: bool| {
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        if video {
            app.run("window.video_separate", json!({"value": true})).unwrap();
        }
        let root = ViewportInfo {
            outer_rect: Some(Rect::from_min_size(pos2(40.0, 40.0), vec2(1600.0, 1028.0))),
            inner_rect: Some(Rect::from_min_size(pos2(40.0, 68.0), vec2(1600.0, 1000.0))),
            fullscreen: Some(true),
            ..Default::default()
        };
        let space =
            [true, false].map(|pressed| Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        // Settle, then one Space, then settle.
        let mut playing = Vec::new();
        for events in [Vec::new(), Vec::new(), space.to_vec(), Vec::new(), Vec::new()] {
            let input = RawInput {
                viewports: [(ViewportId::ROOT, root.clone())].into_iter().collect(),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            })
            .textures_delta
            .clear();
            playing.push(app.is_playing());
        }
        (playing, app.ui.video_window_rect, app.ui.video_fullscreen, app.ui.show_video)
    };
    let (without, ..) = run(false);
    let (with, rect, fullscreen, shown) = run(true);
    assert!(without.contains(&true), "Space starts playback: {without:?}");
    assert_eq!(with, without, "Space does with the picture embedded what it does without it");
    assert!(shown && rect.is_none() && !fullscreen);
}
