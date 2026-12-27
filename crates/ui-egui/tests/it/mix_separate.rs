//! Window › Mix in Separate Window: Edit stays in the main window, and closing the Mix window
//! brings Mix back into it. The shortcuts run in both windows.
use std::cell::{Cell, RefCell};

use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, ViewportCommand, ViewportId, ViewportInfo, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp, mix_window};

#[test]
fn mix_in_a_separate_window_toggles_and_closing_it_returns_to_the_main_window() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert!(!app.ui.mix_separate);
    app.run("window.mix_separate", json!({})).unwrap();
    assert!(app.ui.mix_separate);
    app.run("window.toggle_mix_edit", json!({})).unwrap();
    assert_eq!(app.ui.window, MainWindow::Edit, "Mix is already on screen: the main window keeps Edit");

    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let app = h.state_mut();
    assert!(app.ui.mix_separate, "drawing both windows keeps them both");

    mix_window::separate_closed(app);
    assert!(!app.ui.mix_separate);
    assert_eq!(app.ui.window, MainWindow::Mix, "closing the Mix window shows Mix in the main one");
    h.run_steps(3);

    let app = h.state_mut();
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    app.run("window.mix_separate", json!({"value": false})).unwrap();
    assert!(!app.ui.mix_separate);
}

thread_local! {
    /// The window in front, which has the keyboard.
    static FRONT: Cell<ViewportId> = const { Cell::new(ViewportId::ROOT) };
    /// The events of the Mix window's next pass.
    static MIX_EVENTS: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    /// Whether the Mix window's last pass asked for the focus, and the comments field of Kick's strip in it.
    static MIX_ASKED: Cell<bool> = const { Cell::new(false) };
    static COMMENTS: Cell<Option<NodeId>> = const { Cell::new(None) };
}

fn mix() -> ViewportId {
    ViewportId::from_hash_of("soundcraft.mix")
}

/// The input of `window`, with both windows as the OS shows them.
fn input(window: ViewportId, events: Vec<Event>) -> RawInput {
    let info = |of| ViewportInfo { parent: (of == mix()).then_some(ViewportId::ROOT), focused: Some(of == FRONT.get()), ..Default::default() };
    RawInput {
        viewport_id: window,
        viewports: [ViewportId::ROOT, mix()].map(|of| (of, info(of))).into_iter().collect(),
        focused: window == FRONT.get(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
        events,
        ..Default::default()
    }
}

fn asks_for_focus(output: &egui::FullOutput, window: ViewportId) -> bool {
    output.viewport_output.get(&window).is_some_and(|out| out.commands.contains(&ViewportCommand::Focus))
}

/// Has `ctx` draw the Mix window as a native one: its pass runs inside the main window's, as eframe's does.
pub(crate) fn native_windows(ctx: &egui::Context) {
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let mut output = ctx.run_ui(input(viewport.ids.this, MIX_EVENTS.take()), viewport.viewport_ui_cb);
        output.textures_delta.clear();
        MIX_ASKED.set(MIX_ASKED.get() || asks_for_focus(&output, mix()));
        let nodes = output.platform_output.accesskit_update.map(|update| update.nodes).unwrap_or_default();
        let comments = nodes.iter().find(|(_, node)| node.label() == Some("Comments for Kick"));
        COMMENTS.set(comments.map(|(id, _)| *id).or(COMMENTS.get()));
    });
}

/// Edit and Mix in two windows. Keys go to the one in front, and one that asks for the focus comes to the front.
struct Windows {
    ctx: egui::Context,
    app: SoundApp,
    /// A modal dialog of egui's is up in the main window, as while a bounce runs.
    modal: bool,
    /// How often another window came to the front.
    switches: usize,
}

impl Windows {
    /// Both windows open, with Edit in front.
    fn new() -> Self {
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        ctx.enable_accesskit();
        native_windows(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("window.mix_separate", json!({"value": true})).unwrap();
        let mut windows = Windows { ctx, app, modal: false, switches: 0 };
        windows.frames(4);
        assert_eq!(FRONT.get(), mix(), "the Mix window opens in front");
        windows.click(ViewportId::ROOT);
        windows
    }

    fn frame(&mut self, events: Vec<Event>) {
        let (main, in_mix) = if FRONT.get() == ViewportId::ROOT { (events, Vec::new()) } else { (Vec::new(), events) };
        self.pass(main, in_mix);
    }

    fn pass(&mut self, main: Vec<Event>, in_mix: Vec<Event>) {
        MIX_EVENTS.set(in_mix);
        let (app, modal) = (&mut self.app, self.modal);
        let mut output = self.ctx.run_ui(input(ViewportId::ROOT, main), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
            if modal {
                egui::Modal::new(egui::Id::unique("bounce")).show(ui.ctx(), |ui| ui.label("Bouncing"));
            }
        });
        output.textures_delta.clear();
        if asks_for_focus(&output, ViewportId::ROOT) {
            self.click(ViewportId::ROOT);
        }
        if MIX_ASKED.take() {
            self.click(mix());
        }
    }

    /// Brings `window` to the front, as a click on it does.
    fn click(&mut self, window: ViewportId) {
        if FRONT.replace(window) != window {
            self.switches += 1;
            let left = vec![Event::WindowFocused(false)];
            if window == mix() { self.pass(left, Vec::new()) } else { self.pass(Vec::new(), left) }
        }
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame(Vec::new());
        }
    }

    /// `key` goes down (or, while it is down, repeats) or up in the window in front.
    fn key(&mut self, modifiers: Modifiers, key: Key, pressed: bool) {
        self.frame(vec![Event::ModifiersChanged(modifiers), Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
        self.frames(2);
    }

    fn press(&mut self, modifiers: Modifiers, key: Key) {
        self.key(modifiers, key, true);
        self.key(modifiers, key, false);
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }

    fn kick(&self) -> &soundcraft_model::Track {
        self.app.engine.session().track_by_name("Kick").unwrap()
    }

    /// Where Kick's clips start.
    fn kick_clips(&self) -> Vec<i64> {
        self.kick().clips().iter().map(|clip| clip.start).collect()
    }
}

#[test]
fn play_and_undo_work_in_a_separate_mix_window() {
    let mut w = Windows::new();
    w.click(mix());
    w.press(Modifiers::NONE, Key::Space);
    assert!(w.app.is_playing(), "Space plays");
    w.press(Modifiers::NONE, Key::Space);
    assert!(!w.app.is_playing(), "and stops");
    w.app.run("mix.volume", json!({"track": "Kick", "db": -20.0})).unwrap();
    w.app.run("mix.mute", json!({"track": "Kick", "value": true})).unwrap();
    assert!(w.kick().mixer.mute);
    w.press(Modifiers::COMMAND, Key::Z);
    assert!(!w.kick().mixer.mute, "Undo takes back the last step");
    assert_eq!(w.kick().mixer.volume_db, -20.0, "and only that one");
}

/// Edit shows the clips: the keys that change them do so there, and in the Mix window they would do it unseen.
#[test]
fn keys_that_edit_clips_work_in_edit_only() {
    let mut w = Windows::new();
    w.app.run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000 * 600})).unwrap();
    w.app.run("options.keyboard_focus", json!({"focus": "commands"})).unwrap();
    // Window › Mix brings the Mix window forward; the main window goes on showing Edit.
    w.app.run("window.mix", json!({})).unwrap();
    w.frames(2);
    assert_eq!(FRONT.get(), mix());
    let clips = w.kick_clips();
    for key in [Key::Delete, Key::Plus, Key::X, Key::B] {
        w.press(Modifiers::NONE, key);
        assert_eq!(w.kick_clips(), clips, "{key:?} in the Mix window");
    }
    w.click(ViewportId::ROOT);
    for key in [Key::Plus, Key::Delete] {
        let before = w.kick_clips();
        w.press(Modifiers::NONE, key);
        assert_ne!(w.kick_clips(), before, "{key:?} in Edit");
    }
}

/// Over the MIDI editor, Cut is about the clip open there. The pointer in the Mix window isn't, wherever it is.
#[test]
fn cut_in_the_mix_window_takes_the_clips_selected_in_edit() {
    let mut w = Windows::new();
    w.app.run("window.midi_editor", json!({"value": true})).unwrap();
    w.app.run("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000 * 600})).unwrap();
    w.frames(4);
    let editor = w.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).expect("the MIDI editor is drawn");
    w.click(mix());
    w.frame(vec![Event::PointerMoved(editor.center())]);
    w.press(Modifiers::COMMAND, Key::X);
    assert!(w.kick_clips().is_empty(), "{:?}", w.app.ui.status);
}

/// Notes selected in the MIDI editor take Cut in the main window. The editor never sees a key pressed in the Mix window.
#[test]
fn cut_in_the_mix_window_does_not_wait_for_the_midi_editor() {
    let mut w = Windows::new();
    w.app.run("window.midi_editor", json!({"value": true})).unwrap();
    w.app.run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": 48_000 * 600})).unwrap();
    w.frames(4);
    w.app.midi.selected = vec![0, 1];
    w.click(mix());
    w.press(Modifiers::COMMAND, Key::X);
    assert!(w.app.engine.session().track_by_name("Keys").unwrap().clips().is_empty(), "{:?}", w.app.ui.status);
}

#[test]
fn a_text_field_in_the_separate_mix_window_keeps_its_keys() {
    let mut w = Windows::new();
    w.app.run("view.mix_section", json!({"section": "comments"})).unwrap();
    w.app.run("mix.mute", json!({"track": "Kick", "value": true})).unwrap();
    w.click(mix());
    w.frames(3);
    let target_node = COMMENTS.get().expect("Kick's comments field");
    w.frame(vec![Event::AccessKitActionRequest(ActionRequest { action: Action::Focus, target_tree: TreeId::ROOT, target_node, data: None })]);
    w.frames(2);
    w.frame(vec![Event::Text("dry".into())]);
    w.press(Modifiers::NONE, Key::Space);
    w.press(Modifiers::COMMAND, Key::Z);
    assert!(!w.app.is_playing(), "Space is the field's");
    assert!(w.kick().mixer.mute, "so is Undo");
    w.frame(vec![Event::Text("wet".into())]);
    w.frames(2);
    assert!(w.kick().comments.contains("wet"), "the field has the keyboard: {:?}", w.kick().comments);
    // A field that is being typed in holds the keys of its own window only.
    w.click(ViewportId::ROOT);
    w.press(Modifiers::NONE, Key::Space);
    assert!(w.app.is_playing(), "Space plays from Edit");
}

#[test]
fn a_modal_dialog_holds_the_keys_of_both_windows() {
    let mut w = Windows::new();
    w.click(mix());
    w.key(Modifiers::COMMAND, Key::S, true);
    assert!(w.app.dialogs.open.is_some(), "a session that was never saved asks where to");
    w.key(Modifiers::COMMAND, Key::S, false);
    assert_eq!(FRONT.get(), ViewportId::ROOT, "the dialog comes forward with the main window");
    w.click(mix());
    w.press(Modifiers::NONE, Key::Space);
    assert!(!w.app.is_playing(), "held back by the dialog");
    w.app.dialogs.open = None;
    w.modal = true;
    w.frames(2);
    w.press(Modifiers::NONE, Key::Space);
    assert!(!w.app.is_playing(), "held back by a modal of egui's");
    w.modal = false;
    w.frames(4);
    w.press(Modifiers::NONE, Key::Space);
    assert!(w.app.is_playing(), "nothing is open any more");
}

/// This dialog is up by a flag of its own.
#[test]
fn keyboard_shortcuts_opened_from_mix_comes_forward() {
    let mut w = Windows::new();
    w.click(mix());
    w.frames(3);
    w.app.run("window.shortcuts", json!({"value": true})).unwrap();
    w.frames(4);
    assert_eq!(FRONT.get(), ViewportId::ROOT, "the main window shows it");
}

/// Another program comes to the front while the Mix/Edit key is down: egui then counts every key as released.
#[test]
fn a_mix_edit_key_held_into_another_program_stays_there() {
    let mut w = Windows::new();
    w.key(Modifiers::COMMAND, Key::Equals, true);
    let elsewhere = ViewportId::from_hash_of("another program");
    FRONT.set(elsewhere);
    w.pass(vec![Event::WindowFocused(false)], Vec::new());
    w.frames(4);
    assert_eq!(FRONT.get(), elsewhere, "SoundCraft doesn't come back by itself");
}

/// The macOS menu bar runs its items before the windows draw, whichever window is in front.
#[test]
fn a_dialog_from_the_menu_bar_comes_forward_from_mix() {
    let mut w = Windows::new();
    w.click(mix());
    w.frames(3);
    soundcraft_ui_egui::menus::invoke_menu(&mut w.app, "session.save_as", "File > Save As...");
    assert!(w.app.dialogs.open.is_some(), "the menu opened the dialog");
    w.frames(4);
    assert_eq!(FRONT.get(), ViewportId::ROOT, "the main window shows it");
    w.click(mix());
    w.frames(4);
    assert_eq!(FRONT.get(), mix(), "an open dialog doesn't take the front again");
}

#[test]
fn the_mix_edit_key_brings_the_other_window_forward() {
    let mut w = Windows::new();
    for window in [mix(), ViewportId::ROOT, mix()] {
        w.press(Modifiers::COMMAND, Key::Equals);
        assert_eq!(FRONT.get(), window);
        assert_eq!(w.app.ui.window, MainWindow::Edit, "the main window keeps Edit");
    }
    // The commands name the window they bring forward.
    for (command, name, window) in
        [("window.toggle_mix_edit", "Edit", ViewportId::ROOT), ("window.toggle_mix_edit", "Mix", mix()), ("window.edit", "edit", ViewportId::ROOT)]
    {
        assert_eq!(w.app.run(command, json!({})).unwrap(), json!({"window": name}));
        w.frames(2);
        assert_eq!(FRONT.get(), window, "{command}");
    }
}

/// The OS sends the auto-repeats of a held key to the window in front. The first would count as a new press in a window
/// that has just come forward, and switch back.
#[test]
fn a_held_mix_edit_key_switches_once() {
    let mut w = Windows::new();
    for window in [mix(), ViewportId::ROOT] {
        let before = w.switches;
        for _ in 0..5 {
            w.key(Modifiers::COMMAND, Key::Equals, true);
        }
        w.key(Modifiers::COMMAND, Key::Equals, false);
        assert_eq!((FRONT.get(), w.switches), (window, before + 1));
    }
}

/// Without native windows Mix is an egui window in the main one, whose keys the main window has already handled.
#[test]
fn a_key_runs_once_when_the_mix_window_is_embedded() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h.key_press(Key::Space);
    h.run_steps(2);
    assert!(h.state().is_playing(), "Space plays, and doesn't stop at once");
}

/// Without windows of its own, as in a browser, Mix floats over the main window.
#[test]
fn a_plugin_panel_takes_each_letter_once_while_mix_floats_over_the_main_window() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let run = |h: &mut Harness<'_, SoundApp>, id: &str, params| h.state_mut().run(id, params).unwrap();
    for (command, field) in [("window.plugin_browser", "Search plugins and presets"), ("window.plugins", "Search installed plugins")] {
        let mut h = crate::plugin_browser::harness(crate::plugin_browser::app(true));
        let typed = |h: &mut Harness<'_, SoundApp>, letter: &str| {
            h.run_steps(3);
            h.event(Event::Text(letter.to_owned()));
            h.run_steps(3);
            let app = h.state();
            if command == "window.plugins" { app.plugin_manager.search.clone() } else { app.plugin_browser.search.clone() }
        };
        run(&mut h, "window.mix_separate", json!({"value": true}));
        run(&mut h, command, json!({"value": true}));
        assert_eq!(typed(&mut h, "a"), "a", "{command}");

        let title = h.get_by_label_contains("  Mix").rect().center_top() + vec2(0.0, 12.0);
        h.drag_at(title);
        h.drop_at(title);
        h.run_steps(3);
        let app = h.state_mut();
        if command == "window.plugins" {
            app.plugin_manager.opened()
        } else {
            app.plugin_browser.opened()
        }
        h.run_steps(3);
        h.get_by_label(field).click();
        assert_eq!(typed(&mut h, "x"), "ax", "{command}: asked for again, it comes in front of Mix");

        h.drag_at(title);
        h.hover_at(title + vec2(450.0, 240.0));
        h.drop_at(title + vec2(450.0, 240.0));
        h.run_steps(3);
        h.get_by_label(field).click();
        assert_eq!(typed(&mut h, "b"), "axb", "{command}: a press on Mix covers it, and it's there again once Mix is moved aside");
    }
}

#[test]
fn plugin_panels_come_in_front_of_mix_when_both_are_asked_for_and_from_a_docked_panel() {
    let _hosts = crate::plugin_manager::stable_hosts();
    let mut h = crate::plugin_browser::harness(crate::plugin_browser::app(true));
    for (command, params) in [
        ("window.plugin_browser", json!({"value": true})),
        ("window.plugins", json!({"value": true})),
        ("ui.dock", json!({"operation": "moveFloating", "panel": "pluginBrowser", "rect": [540, 100, 800, 300]})),
        ("ui.dock", json!({"operation": "moveFloating", "panel": "plugins", "rect": [540, 420, 500, 300]})),
        ("ui.plugin_slot", json!({"slot": 0})),
        ("ui.dock", json!({"operation": "move", "panel": "pluginSlot", "target": "tracks", "zone": "tab"})),
        ("window.mix_separate", json!({"value": true})),
    ] {
        h.state_mut().run(command, params).unwrap();
        h.run_steps(3);
    }
    let title = h.get_by_label_contains("  Mix").rect().center_top() + vec2(0.0, 12.0);
    let covered = |h: &mut Harness<'_, SoundApp>| {
        h.run_steps(3);
        let layer = |at| h.ctx.layer_id_at(at);
        // The docked Insert Plugin panel, at the left, has such a field too.
        let fields = ["Search plugins and presets", "Search installed plugins"]
            .map(|field| h.get_all_by_label(field).map(|field| field.rect().center()).max_by(|a, b| a.x.total_cmp(&b.x)).unwrap());
        fields.map(|field| layer(field) == layer(title))
    };
    let cover = |h: &mut Harness<'_, SoundApp>| {
        h.drag_at(title);
        h.drop_at(title);
        assert_eq!(covered(h), [true, true], "a press on Mix covers them");
    };
    cover(&mut h);
    let app = h.state_mut();
    app.plugin_browser.opened();
    app.plugin_manager.opened();
    assert_eq!(covered(&mut h), [false, false]);
    cover(&mut h);
    h.get_by_label("Full browser").click();
    assert!(!covered(&mut h)[0], "asked for by a panel in the main window");
}
