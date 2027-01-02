//! Window › Plugins in Separate Windows: a plugin window is a native window, which works as one inside the main window.
use std::cell::{Cell, RefCell};

use egui::accesskit::{Role, TreeUpdate};
use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, ViewportEvent, ViewportId, ViewportInfo, vec2};
use serde_json::json;
use soundcraft_dsp::plugin_activity::{Action, Note};
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{Services, SoundApp, video_window};

thread_local! {
    /// The native windows the last frame drew: each one's id, title and the names of its controls.
    static DRAWN: RefCell<Vec<(ViewportId, String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    /// The bounds of the controls the last native window drew, with their roles and names.
    static NODES: RefCell<Vec<(Role, String, Rect)>> = const { RefCell::new(Vec::new()) };
    /// The last native window's accessibility tree, with the controls' IDs and focus.
    static ACCESSKIT: RefCell<Option<TreeUpdate>> = const { RefCell::new(None) };
    /// The next frame's events in the native windows, and whether their close button was pressed.
    static EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static CLOSE: Cell<bool> = const { Cell::new(false) };
    /// Where the native window stands, and where it was last moved to.
    static PLACE: Cell<Option<Rect>> = const { Cell::new(None) };
    static MOVED: Cell<Option<Pos2>> = const { Cell::new(None) };
    /// The size the last native window was asked to open with, and whether it gets that size and no more.
    static SIZE: Cell<Option<egui::Vec2>> = const { Cell::new(None) };
    static TIGHT: Cell<bool> = const { Cell::new(false) };
    /// Where the last native window was asked to open.
    static STARTED: Cell<Option<Pos2>> = const { Cell::new(None) };
    /// Whether the native window is minimised, and whether it was asked to come back.
    static MINIMIZED: Cell<bool> = const { Cell::new(false) };
    static RESTORED: Cell<bool> = const { Cell::new(false) };
    /// Whether the main window was given the keyboard.
    static MAIN_FOCUSED: Cell<bool> = const { Cell::new(false) };
    /// The dialogs in windows of their own, as on macOS: whether one was given the keyboard, and the level the last one asked for.
    static DIALOG_FOCUSED: Cell<bool> = const { Cell::new(false) };
    static DIALOG: Cell<Option<ViewportId>> = const { Cell::new(None) };
    static DIALOG_LEVEL: Cell<Option<egui::WindowLevel>> = const { Cell::new(None) };
    /// Whether a native window asked for the keyboard for itself.
    static PLUGIN_FOCUSED: Cell<bool> = const { Cell::new(false) };
    /// Whether the main window shows an egui modal, and the level the last native window asked for.
    static MODAL: Cell<bool> = const { Cell::new(false) };
    static LEVEL: Cell<Option<egui::WindowLevel>> = const { Cell::new(None) };
    /// The level the window system has for it, which it takes once the window has drawn, and what that was each time a
    /// system file dialog opened.
    static TAKEN: Cell<Option<egui::WindowLevel>> = const { Cell::new(None) };
    static OPENED_AT: RefCell<Vec<Option<egui::WindowLevel>>> = const { RefCell::new(Vec::new()) };
}

fn input(window: ViewportId, front: bool, events: Vec<Event>, close: bool) -> RawInput {
    let info = ViewportInfo { focused: Some(front), events: close.then_some(ViewportEvent::Close).into_iter().collect(), ..Default::default() };
    RawInput {
        viewport_id: window,
        viewports: [(window, info)].into_iter().collect(),
        focused: front,
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
        events,
        ..Default::default()
    }
}

fn see_main_focus(output: &egui::FullOutput) {
    if output.viewport_output.get(&ViewportId::ROOT).is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Focus)) {
        MAIN_FOCUSED.set(true);
    }
}

/// Whether `id` is a dialog's window of its own, not a plugin's.
fn is_dialog(id: ViewportId) -> bool {
    ["SoundCraft Preferences", "Appearance"].iter().any(|title| id == ViewportId::from_hash_of(("soundcraft.dialog", *title)))
}

fn see_dialog_focus(output: &egui::FullOutput) {
    if output.viewport_output.iter().any(|(id, v)| is_dialog(*id) && v.commands.contains(&egui::ViewportCommand::Focus)) {
        DIALOG_FOCUSED.set(true);
    }
}

struct Windows {
    ctx: egui::Context,
    app: SoundApp,
    track: TrackId,
}

impl Windows {
    fn new() -> Self {
        Self::with(Services::default())
    }

    fn with(services: Services) -> Self {
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        ctx.enable_accesskit();
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, viewport| {
            if is_dialog(viewport.ids.this) {
                DIALOG.set(Some(viewport.ids.this));
                DIALOG_LEVEL.set(viewport.builder.window_level);
                let mut output = ctx.run_ui(input(viewport.ids.this, false, Vec::new(), false), viewport.viewport_ui_cb);
                output.textures_delta.clear();
                see_dialog_focus(&output);
                return;
            }
            let mut raw = input(viewport.ids.this, true, EVENTS.take(), CLOSE.take());
            for info in raw.viewports.values_mut() {
                info.outer_rect = PLACE.get();
                (info.minimized, info.occluded) = (Some(MINIMIZED.get()), Some(false));
            }
            // As from a window system, every window's input lists the others.
            raw.viewports.insert(ViewportId::ROOT, ViewportInfo { focused: Some(false), ..Default::default() });
            SIZE.set(viewport.builder.inner_size);
            if TIGHT.get() {
                raw.screen_rect = viewport.builder.inner_size.map(|size| Rect::from_min_size(Pos2::ZERO, size));
            }
            LEVEL.set(viewport.builder.window_level);
            STARTED.set(viewport.builder.position);
            let mut output = ctx.run_ui(raw, viewport.viewport_ui_cb);
            output.textures_delta.clear();
            TAKEN.set(viewport.builder.window_level);
            see_main_focus(&output);
            see_dialog_focus(&output);
            if output.viewport_output.get(&viewport.ids.this).is_some_and(|v| v.commands.contains(&egui::ViewportCommand::Focus)) {
                PLUGIN_FOCUSED.set(true);
            }
            for command in output.viewport_output.values().flat_map(|v| &v.commands) {
                if let egui::ViewportCommand::OuterPosition(to) = command {
                    MOVED.set(Some(*to));
                }
                if *command == egui::ViewportCommand::Minimized(false) {
                    RESTORED.set(true);
                }
            }
            let accesskit = output.platform_output.accesskit_update;
            let nodes = accesskit.as_ref().map(|tree| tree.nodes.as_slice()).unwrap_or_default();
            let bounds = nodes.iter().filter_map(|(_, node)| {
                let r = node.bounds()?;
                Some((
                    node.role(),
                    node.label()?.to_owned(),
                    Rect::from_min_max(egui::pos2(r.x0 as f32, r.y0 as f32), egui::pos2(r.x1 as f32, r.y1 as f32)),
                ))
            });
            NODES.set(bounds.collect());
            let names = nodes.iter().filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned)).collect();
            ACCESSKIT.set(accesskit);
            DRAWN.with_borrow_mut(|drawn| drawn.push((viewport.ids.this, viewport.builder.title.clone().unwrap_or_default(), names)));
        });
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
        let track = app.engine.session().tracks[0].id;
        for (slot, plugin) in [(3, "mod_delay"), (4, "compressor")] {
            app.engine.execute("mix.insert", &json!({"track": track.0, "slot": slot, "plugin": plugin})).unwrap();
        }
        let mut w = Windows { ctx, app, track };
        w.frames(2);
        w.app.run("window.plugins_separate", json!({"value": true})).unwrap();
        w
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            let mut raw = input(ViewportId::ROOT, false, Vec::new(), false);
            for (id, ..) in DRAWN.take() {
                raw.viewports.insert(id, ViewportInfo { focused: Some(true), ..Default::default() });
            }
            if let Some(id) = DIALOG.take() {
                raw.viewports.insert(id, ViewportInfo { focused: Some(false), ..Default::default() });
            }
            let app = &mut self.app;
            let mut output = self.ctx.run_ui(raw, |ui| {
                if MODAL.get() {
                    egui::Modal::new(egui::Id::unique("test_modal")).show(ui.ctx(), |ui| ui.label("Waiting for an answer"));
                }
                app.logic(ui.ctx());
                app.ui(ui);
            });
            output.textures_delta.clear();
            see_main_focus(&output);
            see_dialog_focus(&output);
        }
    }

    fn open(&mut self, slot: usize) {
        self.app.run("window.plugin", json!({"track": self.track.0, "slot": slot})).unwrap();
        self.frames(3);
    }

    fn press(&mut self, key: Key) {
        for pressed in [true, false] {
            EVENTS.set(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }]);
            self.frames(2);
        }
    }

    /// The one native window there is: its id, title and controls.
    fn only(&self) -> (ViewportId, String, Vec<String>) {
        let drawn = DRAWN.with_borrow(Clone::clone);
        assert_eq!(drawn.len(), 1, "one native window: {drawn:?}");
        drawn[0].clone()
    }
}

/// The reusable window stays the same native window, where the user put it, when it shows another insert.
#[test]
fn another_plugin_shows_in_the_same_native_window() {
    let mut w = Windows::new();
    w.open(3);
    let (id, title, _) = w.only();
    assert!(title.contains("Delay"), "{title}");
    w.open(4);
    let (now, title, names) = w.only();
    assert_eq!(now, id);
    assert!(title.contains("Compressor") && names.iter().any(|n| n == "Release"), "{title}: {names:?}");
    assert!(w.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", w.track.0, 4_usize)))).is_none(), "and not in the main window too");
}

/// Space plays from a native plugin window, whose first control has the focus; Escape and the close button close it.
#[test]
fn a_native_plugin_window_takes_the_transport_keys_and_closes() {
    let mut w = Windows::new();
    w.open(4);
    w.press(Key::Space);
    assert!(w.app.is_playing());
    w.press(Key::Space);
    assert!(!w.app.is_playing());
    w.press(Key::Escape);
    assert!(w.app.ui.plugin_windows.is_empty(), "Escape closes it");
    w.open(4);
    w.only();
    CLOSE.set(true);
    w.frames(2);
    assert!(w.app.ui.plugin_windows.is_empty(), "and so does its close button");
}

/// Arrow keys on a slider are one undo step, as they are in a plugin window inside the main one.
#[test]
fn arrow_keys_on_a_slider_in_a_native_window_make_one_undo_step() {
    let mut w = Windows::new();
    w.open(4);
    // The parameter list labels its slider with a caption. The compressor panel names its knob directly.
    let tree = ACCESSKIT.take().expect("the native plugin window's accessibility tree");
    let name = Some("Threshold");
    let caption = tree.nodes.iter().find(|(_, node)| node.role() == Role::Label && node.value() == name).map(|(id, _)| id);
    let &(target_node, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Slider && (node.label() == name || caption.is_some_and(|id| node.labelled_by().contains(id))))
        .expect("the compressor's Threshold slider");
    let focused = || ACCESSKIT.with_borrow(|tree| tree.as_ref().map(|tree| tree.focus));
    for _ in 0..tree.nodes.len() {
        w.press(Key::Tab);
        if focused() == Some(target_node) {
            break;
        }
    }
    assert_eq!(focused(), Some(target_node), "Tab reaches the Threshold slider");
    let threshold = |w: &Windows| w.app.engine.session().track(w.track).unwrap().mixer.inserts[4].as_ref().unwrap().params.get("threshold").copied();
    let (before, steps) = (threshold(&w), w.app.engine.undo_history().len());
    for _ in 0..5 {
        w.press(Key::ArrowRight);
    }
    assert_ne!(threshold(&w), before);
    assert_eq!(w.app.engine.undo_history().len(), steps + 1);
}

/// The OS gives a minimised window no focus, so a click on an insert brings the window back first.
#[test]
fn a_minimised_plugin_window_comes_back_when_it_is_shown_again() {
    let mut w = Windows::new();
    w.open(3);
    assert!(!RESTORED.get());
    MINIMIZED.set(true);
    w.open(4);
    assert!(RESTORED.get());
}

/// Closed and opened for an insert that had no window yet, the reusable window is where it stood, not where a
/// minimised one is said to be.
#[test]
fn the_reusable_window_opens_where_it_last_stood() {
    let mut w = Windows::new();
    let stood = egui::pos2(700.0, 400.0);
    PLACE.set(Some(Rect::from_min_size(stood, vec2(500.0, 400.0))));
    w.open(3);
    MINIMIZED.set(true);
    PLACE.set(Some(Rect::from_min_size(egui::pos2(-32_000.0, -32_000.0), vec2(160.0, 28.0))));
    w.frames(2);
    MINIMIZED.set(false);
    PLACE.set(None);
    CLOSE.set(true);
    w.frames(2);
    assert!(w.app.ui.plugin_windows.is_empty());
    w.open(4);
    assert_eq!(STARTED.get(), Some(stood));
}

/// Turned off, the open windows go back into the main one.
#[test]
fn turned_off_the_plugin_windows_return_to_the_main_window() {
    let mut w = Windows::new();
    w.open(4);
    w.app.run("window.plugins_separate", json!({"value": false})).unwrap();
    w.frames(3);
    assert!(DRAWN.with_borrow(Vec::is_empty));
    assert!(w.ctx.memory(|m| m.area_rect(egui::Id::unique(("plugin", w.track.0, 4_usize)))).is_some());
}

/// A window that opens again where a monitor was that is gone comes back to one that is there, and stays on one that is.
#[test]
fn a_plugin_window_on_a_monitor_that_is_gone_comes_back() {
    let first = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
    let second = first.translate(vec2(1920.0, 0.0));
    let mut w = Windows::new();
    PLACE.set(Some(Rect::from_min_size(second.min + vec2(200.0, 200.0), vec2(500.0, 400.0))));
    for (monitors, moved) in [(vec![first, second], false), (vec![first], true)] {
        w.open(4);
        assert!(video_window::wants_monitors(&w.app));
        video_window::set_monitors(&mut w.app, monitors);
        w.frames(1);
        assert!(!video_window::wants_monitors(&w.app));
        let to = MOVED.take();
        assert_eq!(to.is_some(), moved, "{to:?}");
        assert!(to.is_none_or(|to| first.contains(to)), "{to:?}");
        CLOSE.set(true);
        w.frames(2);
    }
}

/// Search opens in the main window, which gets the keyboard once the shortcut's key is up: a held one would close it again.
#[test]
fn search_opened_from_a_native_plugin_window_gets_the_keyboard() {
    let mut w = Windows::new();
    w.open(4);
    MAIN_FOCUSED.set(false);
    let mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { ctrl: !mac, mac_cmd: mac, command: true, ..Modifiers::NONE };
    let key = |pressed| vec![Event::Key { key: Key::S, physical_key: None, pressed, repeat: false, modifiers }];
    w.app.run("ui.shortcut", json!({"command": "window.search", "shortcut": "Cmd+S"})).unwrap();
    EVENTS.set(key(true));
    w.frames(2);
    assert!(w.app.ui.show_search);
    assert!(!MAIN_FOCUSED.get(), "not while the key is down");
    EVENTS.set(key(false));
    w.frames(2);
    assert!(MAIN_FOCUSED.get());
}

/// The Mix/Edit key in a native plugin window shows Mix inside the main window, so that window gets the keyboard.
#[test]
fn mix_shown_from_a_native_plugin_window_gets_the_keyboard() {
    let mut w = Windows::new();
    w.open(4);
    MAIN_FOCUSED.set(false);
    let mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { ctrl: !mac, mac_cmd: mac, command: true, ..Modifiers::NONE };
    for pressed in [true, false] {
        EVENTS.set(vec![Event::Key { key: Key::Equals, physical_key: None, pressed, repeat: false, modifiers }]);
        w.frames(2);
    }
    assert_eq!(w.app.ui.window, soundcraft_ui_egui::MainWindow::Mix);
    assert!(MAIN_FOCUSED.get());
}

/// Alt held on a CleanQ node in a native window solos its band until the button comes up, though the main window sees no button.
#[test]
fn a_band_held_in_a_native_plugin_window_stays_soloed() {
    let mut w = Windows::new();
    let track = w.track.0;
    w.app.engine.execute("mix.insert", &json!({"track": track, "slot": 5, "plugin": "cleanq"})).unwrap();
    w.app.engine.execute("mix.insert_params", &json!({"track": track, "slot": 5, "params": {"b01_on": 2.0}})).unwrap();
    w.open(5);
    let at = NODES.with_borrow(|nodes| nodes.iter().find(|(_, name, _)| name == "Band 1").map(|(.., r)| r.center())).unwrap();
    let modifiers = Modifiers::ALT;
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers };
    let soloed = |w: &Windows| w.app.engine.auditions().iter().flatten().count();
    EVENTS.set(vec![Event::PointerMoved(at)]);
    w.frames(2);
    EVENTS.set(vec![Event::ModifiersChanged(modifiers), button(true)]);
    w.frames(4);
    assert_eq!(soloed(&w), 1, "held");
    EVENTS.set(vec![button(false)]);
    w.frames(2);
    assert_eq!(soloed(&w), 0, "let go");
}

/// What a window said about a refused entry belongs to that window: one that opens later on the same slot has not refused it.
#[test]
fn a_refused_entry_is_gone_when_the_window_opens_again() {
    let mut w = Windows::new();
    let refused = |w: &Windows| w.only().2.iter().any(|n| n.contains("Not a value for this parameter"));
    w.open(4);
    // Longer open than the next window will be.
    w.frames(20);
    let field = NODES
        .with_borrow(|nodes| nodes.iter().find(|(role, name, _)| *role == Role::SpinButton && name == "Release").map(|(.., r)| r.center()))
        .unwrap();
    let button = |pressed| Event::PointerButton { pos: field, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(field)], vec![button(true)], vec![button(false)]] {
        EVENTS.set(events);
        w.frames(2);
    }
    w.press(Key::Enter);
    EVENTS.set(vec![Event::Text("loud".into())]);
    w.frames(2);
    w.press(Key::Enter);
    assert!(refused(&w), "{:?}", w.only());
    CLOSE.set(true);
    w.frames(2);
    w.open(4);
    assert!(!refused(&w));
}

/// What is up in the main window takes Escape before a plugin window does.
#[test]
fn escape_leaves_a_native_plugin_window_open_under_a_dialog() {
    let mut w = Windows::new();
    w.open(4);
    w.app.ui.show_preferences = true;
    w.frames(2);
    w.press(Key::Escape);
    w.only();
    w.app.ui.show_preferences = false;
    w.frames(2);
    w.press(Key::Escape);
    assert!(w.app.ui.plugin_windows.is_empty());
}

/// A modal in the main window holds back the controls of a native plugin window, whose own layers it does not reach.
#[test]
fn a_modal_in_the_main_window_holds_back_a_native_plugin_windows_controls() {
    let mut w = Windows::new();
    w.open(4);
    let bypassed = |w: &Windows| w.app.engine.session().track(w.track).and_then(|t| t.mixer.inserts[4].as_ref()).is_some_and(|i| i.bypass);
    let click = |w: &mut Windows| {
        let at = NODES.with_borrow(|nodes| nodes.iter().find(|(role, name, _)| *role == Role::Button && name == "Bypass").map(|(.., r)| r.center()));
        let at = at.expect("a Bypass button");
        let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
            EVENTS.set(events);
            w.frames(2);
        }
    };
    MODAL.set(true);
    w.frames(3);
    click(&mut w);
    assert!(!bypassed(&w), "held under the modal");
    MODAL.set(false);
    w.frames(3);
    click(&mut w);
    assert!(bypassed(&w), "and free again without it");
}

/// A native plugin window stays over the main window while SoundCraft is in use, but not over a dialog or the notice of a
/// crash to be answered there.
#[test]
fn a_native_plugin_window_leaves_a_dialog_in_the_main_window_uncovered() {
    let mut w = Windows::new();
    w.open(4);
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::AlwaysOnTop));
    w.app.ui.show_preferences = true;
    w.frames(2);
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::Normal));
    w.app.ui.show_preferences = false;
    w.frames(2);
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::AlwaysOnTop));
    w.app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
    w.frames(2);
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::Normal));
    PLUGIN_FOCUSED.set(false);
    w.open(4);
    assert!(!PLUGIN_FOCUSED.get(), "shown again, it leaves the keyboard to the notice");
    w.app.plugin_crash_notices.clear();
    w.frames(2);
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::AlwaysOnTop));
}

/// A system file dialog blocks the pass that opens it, so it opens only once the plugin window has the normal level.
#[test]
fn a_file_dialog_from_a_native_plugin_window_opens_with_the_window_lowered() {
    let pick = |_: &str, _: &[&str]| {
        OPENED_AT.with_borrow_mut(|opened| opened.push(TAKEN.get()));
        None
    };
    let mut w = Windows::with(Services { pick_open: Some(Box::new(pick)), ..Services::default() });
    w.app.engine.execute("mix.insert", &json!({"track": w.track.0, "slot": 5, "plugin": "ir_reverb"})).unwrap();
    w.open(5);
    let at = NODES.with_borrow(|nodes| nodes.iter().find(|(_, name, _)| name == "Load Impulse Response…").map(|(.., r)| r.center())).unwrap();
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
        EVENTS.set(events);
        w.frames(2);
    }
    w.frames(3);
    assert_eq!(OPENED_AT.take(), [Some(egui::WindowLevel::Normal)], "once, uncovered");
    assert_eq!(LEVEL.get(), Some(egui::WindowLevel::AlwaysOnTop), "and over the main window again");
}

/// Showing a plugin window that is open already raises it, but not while a dialog in the main window has the keyboard.
#[test]
fn a_plugin_window_shown_again_leaves_the_keyboard_to_a_dialog() {
    let mut w = Windows::new();
    w.open(4);
    PLUGIN_FOCUSED.set(false);
    w.app.ui.show_preferences = true;
    w.open(4);
    assert!(!PLUGIN_FOCUSED.get());
    w.app.ui.show_preferences = false;
    w.open(4);
    assert!(PLUGIN_FOCUSED.get());
}

/// The main window gets the keyboard for a dialog only while the dialog is up: Search closed with the key still down leaves it.
#[test]
fn search_closed_before_its_key_is_up_leaves_the_keyboard_in_the_plugin_window() {
    let mut w = Windows::new();
    w.open(4);
    MAIN_FOCUSED.set(false);
    let mac = cfg!(target_os = "macos");
    let modifiers = Modifiers { ctrl: !mac, mac_cmd: mac, command: true, ..Modifiers::NONE };
    let key = |pressed| vec![Event::Key { key: Key::S, physical_key: None, pressed, repeat: false, modifiers }];
    w.app.run("ui.shortcut", json!({"command": "window.search", "shortcut": "Cmd+S"})).unwrap();
    EVENTS.set(key(true));
    w.frames(2);
    assert!(w.app.ui.show_search);
    w.app.run("window.search", json!({"value": false})).unwrap();
    w.frames(2);
    EVENTS.set(key(false));
    w.frames(2);
    assert!(!MAIN_FOCUSED.get());
}

/// The main window's dialog gets the Escape pressed in a native plugin window over it, once, with the main window's next input.
#[test]
fn escape_in_a_native_plugin_window_reaches_a_dialog_in_the_main_window() {
    let mut w = Windows::new();
    w.open(4);
    let escapes = |w: &mut Windows| {
        let mut raw = input(ViewportId::ROOT, false, Vec::new(), false);
        w.app.raw_input_hook(&w.ctx, &mut raw);
        raw.events.iter().filter(|e| matches!(e, Event::Key { key: Key::Escape, pressed: true, .. })).count()
    };
    w.press(Key::Escape);
    assert_eq!(escapes(&mut w), 0, "nothing is up: the window takes it and closes");
    w.open(4);
    w.app.ui.show_preferences = true;
    w.frames(2);
    w.press(Key::Escape);
    w.only();
    assert_eq!(escapes(&mut w), 1, "the dialog gets it");
    assert_eq!(escapes(&mut w), 0, "once");
}

/// Where no native windows are possible the setting can't be turned on, but it can be turned off.
#[test]
fn separate_plugin_windows_can_be_turned_off_where_none_are_possible() {
    let mut w = Windows::new();
    w.ctx.set_embed_viewports(true);
    w.app.run("window.plugins_separate", json!({"value": false})).unwrap();
    assert!(!w.app.ui.plugins_separate);
    assert!(w.app.run("window.plugins_separate", json!({"value": true})).is_err());
    assert!(!w.app.ui.plugins_separate);
}

/// On macOS a dialog asked for in a plugin window has a window of its own, which gets the keyboard and not the main one.
#[cfg(target_os = "macos")]
#[test]
fn a_dialog_in_a_window_of_its_own_gets_the_keyboard_from_a_plugin_window() {
    let mut w = Windows::new();
    w.open(4);
    let modifiers = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let key = |pressed| vec![Event::Key { key: Key::S, physical_key: None, pressed, repeat: false, modifiers }];
    w.app.run("ui.shortcut", json!({"command": "setup.preferences", "shortcut": "Cmd+S"})).unwrap();
    EVENTS.set(key(true));
    w.frames(3);
    assert!(w.app.ui.show_preferences);
    MAIN_FOCUSED.set(false);
    DIALOG_FOCUSED.set(false);
    w.frames(2);
    assert!(!DIALOG_FOCUSED.get(), "not while the key is down");
    EVENTS.set(key(false));
    w.frames(2);
    assert!(DIALOG_FOCUSED.get() && !MAIN_FOCUSED.get());
}

/// On macOS a tool window opens level with the plugin windows, not underneath one that stands in its place.
#[cfg(target_os = "macos")]
#[test]
fn a_tool_window_stands_level_with_the_native_plugin_windows() {
    let mut w = Windows::new();
    w.app.run("window.ui_customization", json!({"value": true})).unwrap();
    w.open(4);
    w.frames(2);
    assert_eq!(DIALOG_LEVEL.get(), LEVEL.get());
    assert_eq!(DIALOG_LEVEL.get(), Some(egui::WindowLevel::AlwaysOnTop));
    CLOSE.set(true);
    w.frames(3);
    assert!(w.app.ui.plugin_windows.is_empty());
    assert_eq!(DIALOG_LEVEL.get(), Some(egui::WindowLevel::Normal));
}

/// The preset file entry of the More menu opens its file chooser, though the menu closes on the click and the chooser waits for
/// the windows to come down.
#[test]
fn a_preset_file_from_the_more_menu_of_a_native_window_is_asked_for() {
    let pick = |_: &str, _: &[&str]| {
        OPENED_AT.with_borrow_mut(|opened| opened.push(TAKEN.get()));
        None
    };
    let mut w = Windows::with(Services { pick_open: Some(Box::new(pick)), ..Services::default() });
    w.app.engine.execute("mix.insert", &json!({"track": w.track.0, "slot": 5, "plugin": "captured_amp"})).unwrap();
    w.open(5);
    for name in ["More", "Load Amp File…"] {
        let found = NODES.with_borrow(|nodes| nodes.iter().rfind(|(_, label, _)| label == name).map(|(.., r)| r.center()));
        let at = found.unwrap_or_else(|| panic!("{name}"));
        let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for events in [vec![Event::PointerMoved(at)], vec![button(true)], vec![button(false)]] {
            EVENTS.set(events);
            w.frames(2);
        }
    }
    w.frames(3);
    assert_eq!(OPENED_AT.take(), [Some(egui::WindowLevel::Normal)]);
}

/// A native window opens with room for its plugin: no control stands outside it.
#[test]
fn a_native_window_opens_large_enough_for_its_plugin() {
    let mut w = Windows::new();
    TIGHT.set(true);
    let mut cut = Vec::new();
    for plugin in [
        "eq_7band",
        "eq_1band",
        "compressor",
        "expander_gate",
        "de_esser",
        "mod_delay",
        "cleanq",
        "channel_strip",
        "ir_reverb",
        "captured_amp",
        "gain",
        "plate_reverb",
        "lofi",
    ] {
        if w.app.engine.execute("mix.insert", &json!({"track": w.track.0, "slot": 5, "plugin": plugin})).is_err() {
            cut.push(format!("no plugin {plugin}"));
            continue;
        }
        w.open(5);
        let size = SIZE.get().unwrap();
        let inside = Rect::from_min_size(Pos2::ZERO, size).expand(0.5);
        let outside = NODES.with_borrow(|nodes| {
            nodes
                .iter()
                .filter(|(.., r)| r.is_positive() && !inside.contains_rect(*r))
                .map(|(role, name, r)| format!("{role:?} {name} {r:?}"))
                .collect::<Vec<_>>()
        });
        if !outside.is_empty() {
            cut.push(format!("{plugin} {size:?}: {outside:?}"));
        }
    }
    assert!(cut.is_empty(), "{cut:#?}");
}
