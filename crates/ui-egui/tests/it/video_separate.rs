//! Window › Video in Separate Window: the picture in an OS window of its own, which goes full screen and is found
//! again where it was left.
use std::cell::RefCell;

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, ViewportBuilder, ViewportId, ViewportInfo, pos2, vec2};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, UiState, video_window};

thread_local! {
    /// What the OS says of the Video window, and the keys pressed in it.
    static WINDOW: RefCell<ViewportInfo> = RefCell::new(ViewportInfo::default());
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    /// What the app last asked of the OS for it.
    static ASKED: RefCell<Option<ViewportBuilder>> = const { RefCell::new(None) };
    /// Whether a menu was open in the Video window when it was last drawn.
    static MENU: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether anything in the Video window had the keyboard when it was last drawn.
    static FOCUS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The connected monitors the desktop app hands over when it is asked, and where the main window is.
    static MONITORS: RefCell<Option<Vec<Rect>>> = const { RefCell::new(None) };
    static MAIN: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
    /// Where the Video window was told to go since this was last read.
    static MOVED: RefCell<Vec<Pos2>> = const { RefCell::new(Vec::new()) };
}

/// The scale of the monitors in these tests.
const SCALE: f32 = 1.5;

fn video_id() -> ViewportId {
    ViewportId::from_hash_of("soundcraft.video")
}

fn windows() -> egui::ViewportIdMap<ViewportInfo> {
    let video = WINDOW.with(|w| ViewportInfo { parent: Some(ViewportId::ROOT), ..w.borrow().clone() });
    let main = ViewportInfo { outer_rect: MAIN.get(), native_pixels_per_point: Some(SCALE), ..Default::default() };
    [(ViewportId::ROOT, main), (video_id(), video)].into_iter().collect()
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
    let mut out = ctx.run_ui(input, |ui| {
        show(ui);
        MENU.set(egui::Popup::is_any_open(ui.ctx()));
        FOCUS.set(ui.ctx().memory(|m| m.focused().is_some()));
    });
    for cmd in out.viewport_output.get(&video_id()).into_iter().flat_map(|v| &v.commands) {
        if let egui::ViewportCommand::OuterPosition(to) = cmd {
            MOVED.with(|m| m.borrow_mut().push(*to));
        }
    }
    out.textures_delta.clear();
}

fn frames(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> Option<ViewportBuilder> {
    EVENTS.set(events);
    ASKED.set(None);
    for _ in 0..3 {
        if video_window::wants_monitors(app)
            && let Some(monitors) = MONITORS.with(|m| m.borrow().clone())
        {
            video_window::set_monitors(app, monitors);
        }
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
        w.native_pixels_per_point = Some(SCALE);
    });
}

/// Has `ctx` draw the Video window as a native one, for a test of another window that wants it there.
pub(crate) fn native_windows(ctx: &egui::Context) {
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render);
}

fn native() -> (egui::Context, SoundApp) {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    native_windows(&ctx);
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

/// The place it was left in can be on a monitor that is not there any more, where nobody could see or move it.
#[test]
fn a_video_window_on_a_monitor_that_is_gone_comes_back_beside_the_main_window() {
    let connected = |all: &[[f32; 4]]| {
        MONITORS.set(Some(all.iter().map(|[x, y, w, h]| video_window::monitor([*x, *y], [*w, *h], SCALE)).collect()));
    };
    let at = |x: f32, y: f32| {
        place(Rect::from_min_size(pos2(x, y), vec2(800.0, 500.0)), Rect::from_min_size(pos2(x, y + 28.0), vec2(800.0, 472.0)), false)
    };
    let (ctx, mut app) = native();
    // Two monitors of 1920 x 1080 points; the window was left on the second.
    MAIN.set(Some(Rect::from_min_size(pos2(100.0, 50.0), vec2(1600.0, 1000.0))));
    connected(&[[0.0, 0.0, 2880.0, 1620.0], [2880.0, 0.0, 2880.0, 1620.0]]);
    app.ui.video_window_rect = Some([2000.0, 80.0, 800.0, 472.0]);
    at(2000.0, 80.0);
    app.run("window.video_separate", json!({"value": true})).unwrap();
    assert_eq!(frames(&ctx, &mut app, Vec::new()).unwrap().position, Some(pos2(2000.0, 80.0)));
    assert!(MOVED.take().is_empty(), "both monitors are there: it stays");

    // The second is unplugged while the window is closed.
    app.run("window.video", json!({"value": false})).unwrap();
    frames(&ctx, &mut app, Vec::new());
    connected(&[[0.0, 0.0, 2880.0, 1620.0]]);
    app.run("window.video", json!({"value": true})).unwrap();
    frames(&ctx, &mut app, Vec::new());
    assert_eq!(MOVED.take(), [pos2(140.0, 90.0)], "moved once, beside the main window");
    at(140.0, 90.0);
    frames(&ctx, &mut app, Vec::new());
    assert_eq!(app.ui.video_window_rect, Some([140.0, 90.0, 800.0, 472.0]), "and found there the next time");

    // Dragged nearly off the screen, it is left where the user put it.
    at(1915.0, 80.0);
    frames(&ctx, &mut app, Vec::new());
    assert!(MOVED.take().is_empty());

    // Full screen is on a monitor by itself. The place it goes back to is looked at when it ends.
    app.run("window.video_fullscreen", json!({"value": true})).unwrap();
    place(Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)), Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    assert!(!video_window::wants_monitors(&app) && MOVED.take().is_empty());
    app.run("window.video_fullscreen", json!({"value": false})).unwrap();
    at(2000.0, 80.0);
    frames(&ctx, &mut app, Vec::new());
    assert_eq!(MOVED.take(), [pos2(140.0, 90.0)]);
    assert!(!video_window::wants_monitors(&app), "asked for no longer than needed");
}

/// Where the backend cannot open a second OS window the picture stays the floating panel in the main one, and the
/// app says so: the setting does not stay on, the commands answer "not supported", and the main window's keys,
/// place and full-screen state are not taken for the picture's.
#[test]
fn a_backend_without_os_windows_keeps_the_picture_in_the_main_window_and_says_so() {
    let run = |video: bool| {
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        if video {
            // Before the first frame nothing is known of the backend (and a settings file may say the same).
            app.run("window.video_separate", json!({"value": true})).unwrap();
            app.ui.video_fullscreen = true;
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
        (playing, app)
    };
    let (without, _) = run(false);
    let (with, mut app) = run(true);
    assert!(without.contains(&true), "Space starts playback: {without:?}");
    assert_eq!(with, without, "Space does with the picture embedded what it does without it");
    assert!(app.ui.show_video && app.ui.video_window_rect.is_none());
    assert!(!app.ui.video_separate && !app.ui.video_fullscreen, "the settings say what is on screen");
    for cmd in ["window.video_separate", "window.video_fullscreen"] {
        let err = app.run(cmd, json!({"value": true})).unwrap_err().to_string();
        assert!(err.contains("not supported here"), "{cmd}: {err}");
        assert!(!app.ui.video_separate && !app.ui.video_fullscreen);
        // Turning off what is off is no error.
        assert_eq!(app.run(cmd, json!({"value": false})).unwrap(), json!({"value": false}));
    }
}

/// The picture has a menu of its own (secondary click) with Full Screen on it, so that leaving full screen by mouse
/// does not depend on knowing the double-click.
#[test]
fn a_secondary_click_on_the_picture_opens_its_menu() {
    let (ctx, mut app) = native();
    app.run("window.video_fullscreen", json!({})).unwrap();
    place(Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    assert!(app.ui.video_fullscreen);
    assert!(!MENU.get());
    let at = pos2(480.0, 300.0);
    let mut click = vec![Event::PointerMoved(at)];
    click.extend([true, false].map(|pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    }));
    frames(&ctx, &mut app, click);
    assert!(MENU.get(), "a secondary click on the picture opens its menu");
    assert!(app.ui.video_fullscreen, "and changes nothing by itself");
}

/// The picture takes clicks (double-click for full screen, secondary click for its menu) but never the keyboard:
/// neither a click on it nor Tab gives it focus, so the shortcuts keep working while it fills the screen.
#[test]
fn the_picture_takes_clicks_but_never_the_keyboard() {
    let (ctx, mut app) = native();
    app.run("window.video_fullscreen", json!({})).unwrap();
    place(Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), Rect::from_min_size(pos2(1920.0, 0.0), vec2(1920.0, 1080.0)), true);
    frames(&ctx, &mut app, Vec::new());
    let at = pos2(480.0, 300.0);
    let mut click = vec![Event::PointerMoved(at)];
    click.extend([true, false].map(|pressed| Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }));
    frames(&ctx, &mut app, click);
    assert!(!FOCUS.get(), "a click on the picture does not give it the keyboard");
    // Full screen shows nothing but the picture, so Tab has nowhere to stop.
    let tab = |pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    frames(&ctx, &mut app, vec![tab(true), tab(false)]);
    assert!(!FOCUS.get(), "Tab does not stop on the picture");
    assert!(app.ui.video_fullscreen);
}

/// Before the first frame the app has not asked its backend. A desktop build takes the request then (the browser
/// build, which has no windows to give, refuses it from the start).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_desktop_build_takes_the_request_before_its_first_frame() {
    let (ctx, mut app) = native();
    app.run("window.video", json!({})).unwrap();
    assert_eq!(app.run("window.video_separate", json!({"value": true})).unwrap(), json!({"value": true}));
    assert!(frames(&ctx, &mut app, Vec::new()).is_some(), "the first frame opens the OS window that was asked for");
}
