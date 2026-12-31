//! The session view as a Tab stop: it takes the keyboard when it opens and when it is pressed, keeps Tab while Tab has
//! a stop to go to, and leaves every other key to the shortcuts, as with nothing focused.

use std::cell::{Cell, RefCell};

use egui::accesskit::Role;
use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, ViewportId, ViewportInfo, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_model::{ClipId, Tool};
use soundcraft_ui_egui::framework::session_view_id;
use soundcraft_ui_egui::{Services, SoundApp, edit_window, menus};

type AppHarness = Harness<'static, SoundApp>;

fn harness() -> AppHarness {
    harness_of(soundcraft_engine::demo::demo_engine())
}

fn harness_of(engine: soundcraft_engine::Engine) -> AppHarness {
    let app = SoundApp::new(engine, None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn focused(h: &AppHarness) -> Option<Id> {
    h.ctx.memory(|m| m.focused())
}

fn edit_view() -> Option<Id> {
    Some(session_view_id(true))
}

fn press(h: &mut AppHarness, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

fn select(h: &mut AppHarness, params: serde_json::Value) {
    h.state_mut().run("edit.select", params).unwrap();
    h.run_steps(2);
}

fn insertion(h: &AppHarness) -> i64 {
    h.state().engine.session().edit.selection.start
}

/// Where each of Kick's clips starts and ends.
fn kick_clips(h: &AppHarness) -> Vec<(ClipId, i64, i64)> {
    h.state().engine.session().track_by_name("Kick").unwrap().clips().iter().map(|c| (c.id, c.start, c.end())).collect()
}

/// A point in the Edit window's timeline.
fn in_timeline(h: &AppHarness) -> Pos2 {
    edit_window::rect(h.state().edit_layout.timeline).left_top() + vec2(300.0, 20.0)
}

fn button(h: &mut AppHarness, pos: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn tab_and_shift_tab_pass_through_a_session_view_with_no_stop_ahead() {
    let mut h = harness();
    select(&mut h, json!({"start": 1_000_000_000}));
    assert_eq!(focused(&h), edit_view(), "the opened session view has the focus");
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    let before = focused(&h);
    assert!(before.is_some() && before != edit_view(), "Shift+Tab leaves the view");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), edit_view(), "Tab from the stop before the view");
    for _ in 0..3 {
        press(&mut h, Modifiers::NONE, Key::Tab);
        let after = focused(&h);
        assert!(after.is_some() && after != edit_view() && after != before, "Tab goes on through the stops after the view");
    }
    for _ in 0..3 {
        press(&mut h, Modifiers::SHIFT, Key::Tab);
    }
    assert_eq!(focused(&h), edit_view(), "Shift+Tab walks back to the view");
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(focused(&h), before, "and past it");
    assert_eq!(insertion(&h), 1_000_000_000);
}

#[test]
fn the_focused_session_view_keeps_tab_until_the_last_stop() {
    let mut h = harness();
    let (_, start, end) = kick_clips(&h).into_iter().max_by_key(|clip| clip.2).unwrap();
    select(&mut h, json!({"tracks": ["Kick"], "start": start, "exact": true}));
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!((insertion(&h), focused(&h)), (start, edit_view()), "Shift+Tab extends the selection");
    assert!(h.state().engine.session().edit.selection.end > start);
    select(&mut h, json!({"tracks": ["Kick"], "start": start, "exact": true}));
    while insertion(&h) < end {
        let at = insertion(&h);
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert!(insertion(&h) > at, "Tab goes to the next stop");
        assert_eq!(focused(&h), edit_view());
    }
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(insertion(&h), end);
    assert!(focused(&h).is_some() && focused(&h) != edit_view(), "past the last stop Tab moves on");
}

/// Shift+Tab grows the selection stop by stop and leaves its start alone, so only the end tells when it is done.
#[test]
fn shift_tab_leaves_the_session_view_once_the_selection_reaches_the_last_stop() {
    let mut h = harness();
    let stops = kick_clips(&h).len() * 2;
    select(&mut h, json!({"tracks": ["Kick"], "start": 0, "exact": true}));
    let mut presses = 0;
    while focused(&h) == edit_view() {
        press(&mut h, Modifiers::SHIFT, Key::Tab);
        presses += 1;
        assert!(presses <= stops + 1, "Shift+Tab is stuck in the view");
    }
    let selection = h.state().engine.session().edit.selection;
    assert_eq!((selection.start, Some(selection.end)), (0, kick_clips(&h).into_iter().map(|clip| clip.2).max()));
}

#[test]
fn a_held_tab_that_reaches_the_last_stop_stays_in_the_session_view() {
    let mut h = harness();
    let end = kick_clips(&h).into_iter().map(|clip| clip.2).max().unwrap();
    select(&mut h, json!({"tracks": ["Kick"], "start": end - 1, "exact": true}));
    let tab = |h: &mut AppHarness, pressed: bool, repeat: bool| {
        h.event(Event::Key { key: Key::Tab, physical_key: None, pressed, repeat, modifiers: Modifiers::NONE });
        h.run_steps(1);
    };
    tab(&mut h, true, false);
    assert_eq!((insertion(&h), focused(&h)), (end, edit_view()), "the press reaches the last stop");
    for _ in 0..3 {
        tab(&mut h, true, true);
        assert_eq!(focused(&h), edit_view(), "a repeat");
    }
    tab(&mut h, false, false);
    h.run_steps(2);
    assert_eq!(focused(&h), edit_view());
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert!(focused(&h).is_some() && focused(&h) != edit_view(), "the next press moves on");
}

#[test]
fn a_press_in_the_session_view_takes_the_keyboard_from_a_toolbar_button() {
    let mut h = harness();
    let tool = h.state().engine.session().edit.tool;
    assert_ne!(tool, Tool::Trim);
    h.get_by_label("Trim (F6)").focus();
    h.run_steps(2);
    assert!(h.get_by_label("Trim (F6)").is_focused());
    let at = in_timeline(&h);
    h.hover_at(at);
    button(&mut h, at, true);
    assert_eq!(focused(&h), edit_view(), "the press");
    button(&mut h, at, false);
    assert_eq!(focused(&h), edit_view(), "the click");
    let markers = h.state().engine.session().markers.len();
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "Enter opens the new-marker dialog");
    assert_eq!(h.state().engine.session().edit.tool, tool, "and leaves the button alone");
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(h.state().engine.session().markers.len(), markers, "the cancelled dialog adds nothing");
    button(&mut h, at, true);
    button(&mut h, at, false);
    assert_eq!(focused(&h), edit_view(), "a press in the focused view");

    h.get_by_label("Trim (F6)").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().edit.tool, Tool::Trim);
    select(&mut h, json!({"tracks": ["Kick"], "start": 0}));
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert!(insertion(&h) > 0, "a click on a toolbar button leaves Tab to the session view");
}

#[test]
fn a_session_view_that_opens_takes_the_focus() {
    let mut h = harness();
    h.state_mut().run("window.toggle_mix_edit", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(focused(&h), Some(session_view_id(false)), "the Mix window's");
    h.state_mut().run("window.toggle_mix_edit", json!({})).unwrap();
    h.run_steps(3);
    assert_eq!(focused(&h), edit_view());
}

#[test]
fn a_closed_search_gives_the_focus_back_to_the_session_view() {
    let mut h = harness();
    for (typed, key) in [("", Key::Escape), ("Zoom In", Key::Enter)] {
        h.state_mut().run("window.search", json!({})).unwrap();
        h.run_steps(3);
        assert!(h.ctx.text_edit_focused(), "the search field");
        h.event(Event::Text(typed.into()));
        press(&mut h, Modifiers::NONE, key);
        h.run_steps(2);
        assert!(!h.state().ui.show_search);
        assert_eq!(focused(&h), edit_view(), "{key:?}");
        select(&mut h, json!({"tracks": ["Kick"], "start": 0}));
        press(&mut h, Modifiers::NONE, Key::Tab);
        assert!(insertion(&h) > 0, "{key:?}: Tab moves the insertion point");
    }
}

#[test]
fn a_session_made_from_a_dialog_takes_the_focus() {
    let mut h = harness_of(soundcraft_engine::Engine::default());
    h.get_by_label("Trim (F6)").focus();
    h.run_steps(2);
    assert_ne!(focused(&h), edit_view());
    menus::invoke_menu(h.state_mut(), "session.new", "File > New Session...");
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("new_session"));
    h.get_by_role_and_label(Role::Button, "Create").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    h.run_steps(2);
    assert_eq!((h.state().dialogs.open_name(), focused(&h)), (None, edit_view()));
}

thread_local! {
    /// The events of the Mix window's next pass, and the widget that had its focus in the last one.
    static MIX_EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static MIX_FOCUS: Cell<Option<Id>> = const { Cell::new(None) };
}

/// The open windows, as eframe lists them in the input of each: the runtime drops what it keeps of a window that the
/// input leaves out.
fn windows() -> egui::ViewportIdMap<ViewportInfo> {
    let mix = ViewportInfo { parent: Some(ViewportId::ROOT), ..Default::default() };
    [(ViewportId::ROOT, ViewportInfo::default()), (ViewportId::from_hash_of("soundcraft.mix"), mix)].into_iter().collect()
}

/// Draws the Mix window as a native one: its pass runs inside the main window's, as eframe's does.
fn render_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    let mut show = viewport.viewport_ui_cb;
    let input = RawInput {
        viewport_id: viewport.ids.this,
        viewports: windows(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 720.0))),
        events: MIX_EVENTS.take(),
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        show(ui);
        MIX_FOCUS.set(ui.ctx().memory(|m| m.focused()));
    });
    output.textures_delta.clear();
}

/// Runs a frame of both windows with `events` in the Mix window, then settles.
fn mix_frames(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> Option<Id> {
    MIX_EVENTS.set(events);
    for _ in 0..4 {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        ctx.run_ui(RawInput { viewports: windows(), screen_rect, ..Default::default() }, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        })
        .textures_delta
        .clear();
    }
    MIX_FOCUS.get()
}

#[test]
fn tab_and_shift_tab_leave_the_session_view_of_a_separate_mix_window() {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(render_mix);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("edit.select", json!({"tracks": ["Kick"], "start": 0})).unwrap();
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    let view = Some(session_view_id(false));
    assert_eq!(mix_frames(&ctx, &mut app, Vec::new()), view, "the opened Mix window's session view has its focus");
    let tab = |modifiers: Modifiers| -> Vec<Event> {
        let key = [true, false].map(|pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers });
        [Event::ModifiersChanged(modifiers)].into_iter().chain(key).chain([Event::ModifiersChanged(Modifiers::NONE)]).collect()
    };
    let after = mix_frames(&ctx, &mut app, tab(Modifiers::NONE));
    assert!(after.is_some() && after != view, "Tab goes on to the strips: {after:?}, the view is {view:?}");
    assert_eq!(mix_frames(&ctx, &mut app, tab(Modifiers::SHIFT)), view, "Shift+Tab walks back");
    let before = mix_frames(&ctx, &mut app, tab(Modifiers::SHIFT));
    assert!(before.is_some() && before != view, "and past the view: {before:?}");
    assert_eq!(app.engine.session().edit.selection.start, 0);
}

#[test]
fn the_shortcuts_run_with_the_session_view_focused() {
    let mut h = harness();
    let zoom = |h: &AppHarness| h.state().engine.session().edit.zoom.samples_per_px;
    let before = zoom(&h);
    press(&mut h, Modifiers::NONE, Key::T);
    assert!(zoom(&h) < before, "T zooms in");

    let (clip, ..) = kick_clips(&h)[0];
    select(&mut h, json!({"clips": [clip.0]}));
    press(&mut h, Modifiers::NONE, Key::Delete);
    assert!(h.state().engine.session().find_clip(clip).is_none(), "Delete clears the clip");
    press(&mut h, Modifiers::COMMAND, Key::Z);
    assert!(h.state().engine.session().find_clip(clip).is_some(), "Ctrl+Z brings it back");

    press(&mut h, Modifiers::NONE, Key::Home);
    assert_eq!(h.state().engine.session().edit.playhead, 0, "Home returns to zero");
    press(&mut h, Modifiers::NONE, Key::ArrowDown);
    press(&mut h, Modifiers::NONE, Key::Escape);
    assert_eq!(focused(&h), edit_view(), "the arrows and Escape leave the focus in the view");
}

#[test]
fn home_reveals_the_session_start_without_changing_zoom_or_undo() {
    let mut h = harness();
    let scroll = 480_000;
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 20.0})).unwrap();
    h.state_mut().run("view.scroll", json!({"to": scroll})).unwrap();
    select(&mut h, json!({"tracks": ["Kick"], "start": scroll + 1000, "end": scroll + 2000, "exact": true}));
    let engine = &h.state().engine;
    let zoom = engine.session().edit.zoom.samples_per_px;
    let tracks = engine.session().edit.selected_tracks.clone();
    let undo = engine.undo_history();
    let dirty = engine.is_dirty();
    let start_on_screen = |h: &AppHarness| {
        let app = h.state();
        let timeline = edit_window::rect(app.edit_layout.timeline);
        let x = edit_window::x_of(app.engine.session(), timeline, 0);
        timeline.is_positive() && (timeline.min.x..=timeline.max.x).contains(&x)
    };
    assert!(!start_on_screen(&h), "the fixture puts session start off-screen");

    press(&mut h, Modifiers::NONE, Key::Home);
    let engine = &h.state().engine;
    let edit = &engine.session().edit;
    assert!(start_on_screen(&h), "Home reveals session start in the Edit timeline");
    assert_eq!(edit.playhead, 0);
    assert_eq!((edit.selection.start, edit.selection.end), (0, 0));
    assert_eq!(edit.selected_tracks, tracks);
    assert_eq!(edit.zoom.samples_per_px, zoom);
    assert_eq!(engine.undo_history(), undo);
    assert_eq!(engine.is_dirty(), dirty);
    assert_eq!(focused(&h), edit_view());

    select(&mut h, json!({"start": 100, "exact": true}));
    press(&mut h, Modifiers::NONE, Key::Home);
    let edit = &h.state().engine.session().edit;
    assert_eq!((edit.playhead, edit.zoom.scroll, edit.zoom.samples_per_px), (0, 0, zoom), "Home keeps the view when zero is already visible");

    h.state_mut().run("view.scroll", json!({"to": scroll})).unwrap();
    h.state_mut().run("transport.locate", json!({"at": scroll + 1000})).unwrap();
    h.state_mut().run("transport.locate", json!({"at": 0})).unwrap();
    h.run_steps(3);
    let edit = &h.state().engine.session().edit;
    assert_eq!((edit.playhead, edit.zoom.scroll), (0, scroll), "ordinary Locate still leaves the view in place");
}

#[test]
fn space_then_home_in_one_pass_reveals_the_start_only_once_the_transport_has_stopped() {
    let mut h = harness();
    let scroll = 480_000;
    // No Scrolling: playback itself never moves the view, so any scroll below is Return to Zero's.
    h.state_mut().run("options.scrolling", json!({"mode": "none"})).unwrap();
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 20.0})).unwrap();
    h.state_mut().run("view.scroll", json!({"to": scroll})).unwrap();
    select(&mut h, json!({"tracks": ["Kick"], "start": scroll + 1000, "exact": true}));
    let zoom = h.state().engine.session().edit.zoom.samples_per_px;
    let undo = h.state().engine.undo_history();
    // Both presses go in one raw input, so the shortcuts see them in the same pass; the harness's
    // own key presses would give each its own frame.
    let space_then_home = |h: &mut AppHarness| {
        for key in [Key::Space, Key::Home] {
            for pressed in [true, false] {
                h.input_mut().events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
            }
        }
        h.run_steps(3);
    };

    space_then_home(&mut h);
    let app = h.state();
    assert!(app.is_playing(), "Space starts playback before Home is applied");
    assert_eq!(app.engine.session().edit.playhead, 0);
    assert_eq!(app.engine.session().edit.zoom.scroll, scroll, "a Return to Zero that finds the transport playing keeps the view");

    space_then_home(&mut h);
    let app = h.state();
    let edit = &app.engine.session().edit;
    assert!(!app.is_playing(), "Space stops playback before Home is applied");
    assert_eq!(edit.playhead, 0);
    assert_eq!(edit.zoom.scroll, 0, "a Return to Zero that finds the transport stopped reveals the start");
    assert_eq!(edit.zoom.samples_per_px, zoom);
    assert_eq!(app.engine.undo_history(), undo);
    assert_eq!(focused(&h), edit_view());
}

/// Whether the view keeps a Tab goes by the Shift of that press, also when Shift changed in the same frame.
#[test]
fn a_shift_that_changes_in_the_frame_of_the_tab_counts() {
    let (shift, none) = (Modifiers::SHIFT, Modifiers::NONE);
    let tab = |modifiers| [true, false].map(|pressed| Event::Key { key: Key::Tab, physical_key: None, pressed, repeat: false, modifiers });
    let stays = |shift_before: bool, modifiers: Modifiers| {
        let mut h = harness();
        let end = kick_clips(&h).into_iter().map(|clip| clip.2).max().unwrap();
        select(&mut h, json!({"tracks": ["Kick"], "start": 0, "end": end, "exact": true}));
        if shift_before {
            h.input_mut().events.push(Event::ModifiersChanged(shift));
            h.run_steps(3);
        }
        h.input_mut().events.push(Event::ModifiersChanged(modifiers));
        h.input_mut().events.extend(tab(modifiers));
        h.run_steps(3);
        focused(&h) == edit_view()
    };
    assert_eq!((stays(false, shift), stays(true, none)), (false, true), "Shift+Tab leaves the tracks, Tab stays");
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use soundcraft_ui_egui::dialogs::Dialog;

    thread_local! {
        static FRONT: Cell<ViewportId> = const { Cell::new(ViewportId::ROOT) };
        static OPEN: RefCell<Vec<ViewportId>> = const { RefCell::new(Vec::new()) };
        static KEYS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
        static FIELD: Cell<Option<Id>> = const { Cell::new(None) };
        static PASTES: Cell<usize> = const { Cell::new(0) };
        static COPIED: Cell<String> = const { Cell::new(String::new()) };
    }

    /// One window's pass, as eframe runs it: the window that last asked for the focus gets the keys.
    fn window_pass(ctx: &egui::Context, id: ViewportId, show: &mut dyn FnMut(&mut egui::Ui)) {
        let info = |v: &ViewportId| (*v, ViewportInfo { parent: (*v != ViewportId::ROOT).then_some(ViewportId::ROOT), ..Default::default() });
        let viewports = OPEN.with_borrow(|open| open.iter().chain([&ViewportId::ROOT, &id]).map(info).collect());
        let events = if FRONT.get() == id { KEYS.take() } else { Vec::new() };
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        let mut out = ctx.run_ui(RawInput { viewport_id: id, viewports, screen_rect, events, ..Default::default() }, |ui| {
            if FRONT.get() == id
                && let Some(field) = FIELD.take()
            {
                ui.ctx().memory_mut(|m| m.request_focus(field));
            }
            show(ui);
        });
        for command in out.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                COPIED.set(text);
            }
        }
        for (window, output) in &out.viewport_output {
            for command in &output.commands {
                match command {
                    egui::ViewportCommand::Focus => FRONT.set(*window),
                    egui::ViewportCommand::RequestPaste => PASTES.set(PASTES.get() + 1),
                    _ => {}
                }
            }
        }
        if id == ViewportId::ROOT {
            OPEN.set(out.viewport_output.keys().copied().collect());
        }
        out.textures_delta.clear();
    }

    fn frames(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
        KEYS.set(events);
        for _ in 0..4 {
            window_pass(ctx, ViewportId::ROOT, &mut |ui| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            });
        }
    }

    fn desktop() -> (egui::Context, SoundApp) {
        // A test thread that ran another case starts from the main window again.
        FRONT.set(ViewportId::ROOT);
        OPEN.take();
        FIELD.set(None);
        PASTES.set(0);
        COPIED.take();
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(|ctx, mut v| window_pass(ctx, v.ids.this, &mut *v.viewport_ui_cb));
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        frames(&ctx, &mut app, Vec::new());
        (ctx, app)
    }

    fn key_down(key: Key, modifiers: Modifiers) -> Vec<Event> {
        vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]
    }

    /// A key pressed and let go.
    fn key_tap(key: Key, modifiers: Modifiers) -> Vec<Event> {
        [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }).to_vec()
    }

    #[test]
    fn in_front_of_the_edit_window_a_tool_window_leaves_space_to_the_transport() {
        let (ctx, mut app) = desktop();
        app.run("window.automation", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        assert!(app.ui.show_automation);
        frames(&ctx, &mut app, key_down(Key::Space, Modifiers::NONE));
        assert!(app.engine.transport.playing, "Space started nothing; window in front: {:?}, main: {}", FRONT.get(), FRONT.get() == ViewportId::ROOT);
    }

    #[test]
    fn in_front_of_the_edit_window_tools_relay_held_function_keys_for_one_pass() {
        let (ctx, mut app) = desktop();
        app.run("window.automation", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        assert_ne!(FRONT.get(), ViewportId::ROOT);
        for (held, tapped) in [(Key::F6, Key::F7), (Key::F4, Key::F1)] {
            frames(&ctx, &mut app, key_down(held, Modifiers::NONE));
            frames(&ctx, &mut app, key_tap(tapped, Modifiers::NONE));
            if held == Key::F6 {
                assert_eq!(app.engine.session().edit.tool.id(), "smart");
            } else {
                assert!(app.engine.session().edit.flag(soundcraft_engine::edit::SNAP_TO_GRID));
            }
            assert!(!ctx.input_for(ViewportId::ROOT, |i| i.key_down(held)));
            frames(&ctx, &mut app, vec![key_tap(held, Modifiers::NONE).pop().unwrap()]);
        }
        frames(&ctx, &mut app, key_tap(Key::F7, Modifiers::NONE));
        assert_eq!(app.engine.session().edit.tool.id(), "selector");
    }

    #[test]
    fn save_changes_stays_in_the_edit_window_on_a_native_host() {
        let (ctx, mut app) = desktop();
        app.dialogs.open = Some(Dialog::SaveChanges { then: ("session.close".into(), json!({})) });
        frames(&ctx, &mut app, Vec::new());
        assert!(matches!(app.dialogs.open, Some(Dialog::SaveChanges { .. })));
        assert_eq!(FRONT.get(), ViewportId::ROOT);
        assert!(OPEN.with_borrow(|ids| ids.iter().all(|id| *id == ViewportId::ROOT)));
        frames(&ctx, &mut app, key_tap(Key::Escape, Modifiers::NONE));
        assert!(app.dialogs.open.is_none());
    }

    #[test]
    fn native_recovery_keeps_bounce_out_until_escape() {
        let (ctx, _) = desktop();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let enabled = |app: &SoundApp| menus::item_state(app, "File > Bounce Mix...", Some("file.bounce_mix")).0;
        assert!(enabled(&app));
        let dir = tempfile::tempdir().unwrap();
        let writer = soundcraft_engine::autosave::Autosaver::new(dir.path().to_path_buf());
        writer.write(app.engine.session_arc(), None, None);
        writer.close(true);
        writer.flush().unwrap();
        drop(writer);
        app.leftovers.extend(soundcraft_engine::autosave::leftovers(dir.path()));
        assert_eq!(app.leftovers.len(), 1);
        frames(&ctx, &mut app, vec![]);
        assert_ne!(FRONT.get(), ViewportId::ROOT);
        assert!(!enabled(&app));
        frames(&ctx, &mut app, key_tap(Key::Escape, Modifiers::NONE));
        assert!(app.leftovers.is_empty());
        assert!(enabled(&app));
    }

    #[test]
    fn in_front_of_the_edit_window_a_dialogs_field_takes_a_paste() {
        let (ctx, mut app) = desktop();
        app.run("setup.preferences", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        assert!(app.ui.show_preferences);
        FIELD.set(Some(Id::unique("preferences_search")));
        frames(&ctx, &mut app, Vec::new());
        frames(&ctx, &mut app, key_down(Key::V, Modifiers::COMMAND));
        assert!(PASTES.get() > 0, "Cmd+V asked for no paste; the main window in front: {}", FRONT.get() == ViewportId::ROOT);
        frames(&ctx, &mut app, vec![Event::Paste("transport".into())]);
        for key in [Key::C, Key::X] {
            frames(&ctx, &mut app, key_tap(Key::A, Modifiers::COMMAND));
            frames(&ctx, &mut app, key_tap(key, Modifiers::COMMAND));
            assert_eq!(COPIED.take(), "transport");
        }
    }

    #[test]
    fn in_front_of_the_edit_window_the_file_path_takes_a_paste() {
        for command in ["session.open", "session.save_as"] {
            let (ctx, mut app) = desktop();
            assert!(app.dialogs.open_for_command(&app.engine, command));
            frames(&ctx, &mut app, Vec::new());
            for _ in 0..60 {
                frames(&ctx, &mut app, key_tap(Key::Tab, Modifiers::NONE));
                if soundcraft_ui_egui::dialog_text_focused(&ctx) {
                    break;
                }
            }
            frames(&ctx, &mut app, key_tap(Key::A, Modifiers::COMMAND));
            frames(&ctx, &mut app, key_tap(Key::V, Modifiers::COMMAND));
            assert_eq!(PASTES.get(), 1, "{command} should request a single paste");
            frames(&ctx, &mut app, vec![Event::Paste("pasted.scraft".into())]);
            assert!(matches!(&app.dialogs.open, Some(Dialog::PathPrompt { path, .. }) if path == "pasted.scraft"), "{command}");
        }
    }

    #[test]
    fn in_front_of_the_edit_window_undo_and_save_reach_the_session_once() {
        let (ctx, mut app) = desktop();
        let before = app.engine.undo_history();
        app.run("track.rename", json!({"track": "Kick", "name": "Kick In"})).unwrap();
        assert_ne!(app.engine.undo_history(), before);
        app.run("window.automation", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        frames(&ctx, &mut app, key_tap(Key::Z, Modifiers::COMMAND));
        assert_eq!(app.engine.undo_history(), before);
        frames(&ctx, &mut app, key_tap(Key::S, Modifiers::COMMAND));
        assert!(matches!(&app.dialogs.open, Some(Dialog::PathPrompt { cmd, .. }) if cmd == "session.save_as"));
    }

    /// The keys that open a tool window close it again from that window, as they do where it is drawn in the main one.
    #[test]
    fn in_front_of_the_edit_window_a_tool_window_closes_by_the_keys_that_open_it() {
        let (ctx, mut app) = desktop();
        let keys = soundcraft_ui_egui::keymap::default_of("window.automation").expect("Automation has a shortcut");
        let (modifiers, key) = soundcraft_ui_egui::shortcuts::parse(keys).unwrap();
        frames(&ctx, &mut app, key_tap(key, modifiers));
        assert!(app.ui.show_automation, "{keys} opens it from the Edit window");
        frames(&ctx, &mut app, key_tap(key, modifiers));
        assert!(!app.ui.show_automation, "{keys} closed nothing; window in front: {:?}", FRONT.get());
    }

    #[test]
    fn in_front_of_the_edit_window_escape_closes_a_tool_window() {
        let (ctx, mut app) = desktop();
        app.run("window.automation", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        frames(&ctx, &mut app, key_tap(Key::Escape, Modifiers::NONE));
        assert!(!app.ui.show_automation, "Escape closed nothing; window in front: {:?}", FRONT.get());
    }

    #[test]
    fn in_front_of_the_edit_window_a_modal_dialog_keeps_its_keys_from_the_session() {
        let (ctx, mut app) = desktop();
        app.run("setup.preferences", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        frames(&ctx, &mut app, key_tap(Key::Space, Modifiers::NONE));
        assert!(app.ui.show_preferences);
        assert!(!app.engine.transport.playing, "Space started the transport from under Preferences");
    }

    #[test]
    fn in_front_of_the_edit_window_one_held_escape_closes_only_one_tool() {
        let (ctx, mut app) = desktop();
        app.ui.show_system_usage = true;
        frames(&ctx, &mut app, Vec::new());
        let behind = FRONT.get();
        app.ui.show_automation = true;
        frames(&ctx, &mut app, Vec::new());
        assert_ne!(FRONT.get(), behind);
        frames(&ctx, &mut app, key_down(Key::Escape, Modifiers::NONE));
        assert!(!app.ui.show_automation);
        FRONT.set(behind);
        frames(&ctx, &mut app, key_down(Key::Escape, Modifiers::NONE));
        assert!(app.ui.show_system_usage, "the repeat reached the newly focused window");
        let mut keys = key_tap(Key::Escape, Modifiers::NONE);
        keys.reverse();
        frames(&ctx, &mut app, keys);
        assert!(!app.ui.show_system_usage, "a release and a new press in one pass close it");
    }

    /// A dialog's keys are read in the window it is drawn in.
    #[test]
    fn in_front_of_the_edit_window_escape_cancels_a_dialog() {
        let (ctx, mut app) = desktop();
        assert!(app.dialogs.open_for_command(&app.engine, "session.open"));
        frames(&ctx, &mut app, Vec::new());
        frames(&ctx, &mut app, key_tap(Key::Escape, Modifiers::NONE));
        assert!(app.dialogs.open.is_none(), "Escape closed nothing; window in front: {:?}", FRONT.get());
    }

    /// Where the main window's control named `name` is, from the accessibility tree of its passes.
    fn in_edit_window(ctx: &egui::Context, app: &mut SoundApp, name: &str) -> Pos2 {
        ctx.enable_accesskit();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        let mut bounds = None;
        // The tree comes with the pass after the one that asks for it.
        for _ in 0..2 {
            let mut out = ctx.run_ui(RawInput { screen_rect, ..Default::default() }, |ui| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            });
            let nodes = out.platform_output.accesskit_update.iter().flat_map(|update| &update.nodes);
            bounds = nodes.filter(|(_, node)| node.label() == Some(name)).find_map(|(_, node)| node.bounds()).or(bounds);
            out.textures_delta.clear();
        }
        let bounds = bounds.unwrap_or_else(|| panic!("no `{name}` in the Edit window"));
        Pos2::new(((bounds.x0 + bounds.x1) / 2.0) as f32, ((bounds.y0 + bounds.y1) / 2.0) as f32)
    }

    /// egui keeps a focus for each window, so a text field of the Edit window still has its own while a tool window is in
    /// front. The keys that window leaves to the session are not the field's, nor the session's while the field has it.
    /// Only where the tool window is a window of its own: drawn in the main window, it shares that window's keys.
    #[test]
    fn in_front_of_the_edit_window_a_tool_window_leaves_a_field_behind_it_alone() {
        let (ctx, mut app) = desktop();
        let at = in_edit_window(&ctx, &mut app, "Find clips");
        let button = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frames(&ctx, &mut app, vec![Event::PointerMoved(at), button(true)]);
        frames(&ctx, &mut app, vec![button(false)]);
        frames(&ctx, &mut app, vec![Event::Text("kick".into())]);
        let filter = || ctx.memory(|m| m.data.get_temp::<String>(Id::unique("clip_filter"))).unwrap_or_default();
        let typed = filter();
        assert!(!typed.is_empty(), "the Clips filter takes the text");
        let undo = app.engine.undo_history();
        app.run("window.automation", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        assert_ne!(FRONT.get(), ViewportId::ROOT, "Automation is a window of its own");
        assert!(ctx.text_edit_focused(), "the Clips filter still has the main window's focus");
        for key in [Key::Backspace, Key::ArrowLeft, Key::Delete] {
            frames(&ctx, &mut app, key_tap(key, Modifiers::NONE));
        }
        assert_eq!(filter(), typed, "the field behind keeps its text");
        assert_eq!(app.engine.undo_history(), undo, "and the session is as it was");
    }

    /// The main window cannot see the focus of a dialog's own window: the dialog says when one of its text fields has the
    /// keyboard, for the menu bar to leave it the Edit keys.
    #[test]
    fn in_front_of_the_edit_window_a_dialogs_field_is_known_to_the_menu_bar() {
        let (ctx, mut app) = desktop();
        app.run("setup.preferences", json!({"value": true})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        FIELD.set(Some(Id::unique("preferences_search")));
        frames(&ctx, &mut app, Vec::new());
        let own_window = FRONT.get() != ViewportId::ROOT;
        assert_eq!(soundcraft_ui_egui::dialog_text_focused(&ctx), own_window, "the search field has the keyboard");
        app.run("setup.preferences", json!({"value": false})).unwrap();
        frames(&ctx, &mut app, Vec::new());
        assert!(!soundcraft_ui_egui::dialog_text_focused(&ctx), "the dialog is gone");
    }
}
