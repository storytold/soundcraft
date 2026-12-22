//! Setup › Keyboard Shortcuts is a window of its own on the desktop, where the backend has more
//! than one (#2080): its key presses are its own, and closing it from its title bar leaves the
//! shortcuts as they were.
use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, ViewportEvent, ViewportId, ViewportInfo, vec2};
use soundcraft_ui_egui::{Services, SoundApp};
use std::cell::RefCell;

thread_local! {
    /// What the shortcuts window's next pass is given: its key presses, and a close request.
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static CLOSE: RefCell<bool> = const { RefCell::new(false) };
}

fn shortcuts_window() -> ViewportId {
    ViewportId::from_hash_of("soundcraft.shortcuts")
}

fn windows(close: bool) -> egui::ViewportIdMap<ViewportInfo> {
    let events = if close { vec![ViewportEvent::Close] } else { Vec::new() };
    let own = ViewportInfo { parent: Some(ViewportId::ROOT), events, ..Default::default() };
    [(ViewportId::ROOT, ViewportInfo::default()), (shortcuts_window(), own)].into_iter().collect()
}

/// Draws the window as a native one: its pass runs inside the main window's, as eframe's does.
fn render(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    assert_eq!(viewport.ids.this, shortcuts_window());
    let mut show = viewport.viewport_ui_cb;
    let input = RawInput {
        viewport_id: viewport.ids.this,
        viewports: windows(CLOSE.take()),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080.0, 620.0))),
        events: EVENTS.take(),
        ..Default::default()
    };
    ctx.run_ui(input, |ui| show(ui)).textures_delta.clear();
}

/// A frame of both windows, with `events` and `close` in the shortcuts window, then two to settle.
fn frames(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>, close: bool) {
    EVENTS.set(events);
    CLOSE.set(close);
    for _ in 0..3 {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        ctx.run_ui(RawInput { viewports: windows(false), screen_rect, ..Default::default() }, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    }
}

#[test]
fn the_window_takes_its_own_key_presses_and_its_close_button_cancels() {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let before = app.ui.shortcuts.shortcut_of("session.save_as");
    app.ui.show_shortcuts = true;
    frames(&ctx, &mut app, Vec::new(), false);
    assert!(app.ui.show_shortcuts);

    // Waiting for the keys of Save Session As: a press in the shortcuts window is taken there.
    app.ui.shortcut_edit.listening = Some("session.save_as");
    let press = [true, false].map(|pressed| Event::Key { key: Key::F9, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
    frames(&ctx, &mut app, press.to_vec(), false);
    assert_eq!(app.ui.shortcut_edit.listening, None);
    assert_eq!(app.ui.shortcuts.shortcut_of("session.save_as").as_deref(), Some("F9"));

    frames(&ctx, &mut app, Vec::new(), true);
    assert!(!app.ui.show_shortcuts, "the title bar's close button closes the window");
    assert_eq!(app.ui.shortcuts.shortcut_of("session.save_as"), before, "and leaves the shortcuts as they were");
}
