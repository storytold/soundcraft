//! Window › Mix in Separate Window: Edit stays in the main window, and closing the Mix window
//! brings Mix back into it. The shortcuts run in both windows.
use std::cell::{Cell, RefCell};

use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, TouchPhase, ViewportCommand, ViewportId, ViewportInfo, pos2, vec2};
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
    /// Kick's fader in it, and its middle.
    static MIX_FADER: Cell<Option<(NodeId, Pos2)>> = const { Cell::new(None) };
    /// Live AccessKit tree snapshot for the native Mix viewport (nodes by id, root id, focused id).
    static MIX_TREE: RefCell<(std::collections::HashMap<NodeId, egui::accesskit::Node>, Option<NodeId>, Option<NodeId>)> =
        RefCell::new((std::collections::HashMap::new(), None, None));
}

fn mix() -> ViewportId {
    ViewportId::from_hash_of("soundcraft.mix")
}

/// The input of Edit, Mix, or a dialog in its own window.
fn input(window: ViewportId, events: Vec<Event>) -> RawInput {
    let info =
        |of| ViewportInfo { parent: (of != ViewportId::ROOT).then_some(ViewportId::ROOT), focused: Some(of == FRONT.get()), ..Default::default() };
    RawInput {
        viewport_id: window,
        viewports: [ViewportId::ROOT, mix(), window].map(|of| (of, info(of))).into_iter().collect(),
        focused: window == FRONT.get(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))),
        events,
        ..Default::default()
    }
}

fn asks_for_focus(output: &egui::FullOutput, window: ViewportId) -> bool {
    output.viewport_output.get(&window).is_some_and(|out| out.commands.contains(&ViewportCommand::Focus))
}

/// Has `ctx` draw the Mix window as a native one: its pass runs inside the main window's, as eframe's does, after the hook
/// that eframe gives the input of every window.
pub(crate) fn native_windows(ctx: &egui::Context) {
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(|ctx, viewport| {
        let id = viewport.ids.this;
        let events = if id == mix() { MIX_EVENTS.take() } else { Vec::new() };
        let mut raw = input(id, events);
        mix_window::separate_raw_input(ctx, &mut raw);
        let mut output = ctx.run_ui(raw, viewport.viewport_ui_cb);
        output.textures_delta.clear();
        MIX_ASKED.set(MIX_ASKED.get() || asks_for_focus(&output, mix()));
        let update = output.platform_output.accesskit_update;
        if let Some(update) = update {
            let comments = update.nodes.iter().find(|(_, node)| node.label() == Some("Comments for Kick"));
            COMMENTS.set(comments.map(|(id, _)| *id).or(COMMENTS.get()));
            let fader = update.nodes.iter().find(|(_, node)| node.label() == Some("Kick level"));
            let fader = fader.and_then(|(id, node)| Some((*id, node.bounds()?)));
            let middle = |r: egui::accesskit::Rect| pos2((r.x0 + r.x1) as f32 / 2.0, (r.y0 + r.y1) as f32 / 2.0);
            MIX_FADER.set(fader.map(|(id, r)| (id, middle(r))).or(MIX_FADER.get()));
            if id == mix() {
                MIX_TREE.with(|tree| {
                    let (nodes, root, focus) = &mut *tree.borrow_mut();
                    if let Some(t) = update.tree {
                        *root = Some(t.root);
                    }
                    *focus = Some(update.focus);
                    for (node_id, node) in update.nodes {
                        nodes.insert(node_id, node);
                    }
                });
            }
        }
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

/// A focused control loses the press of a chord that ran a shortcut. The key is held all the same, and its auto-repeats
/// must not reach the main window.
#[test]
fn a_dialog_asked_for_from_a_focused_control_waits_for_the_key() {
    let mut w = Windows::new();
    w.click(mix());
    w.press(Modifiers::NONE, Key::Tab);
    w.key(Modifiers::COMMAND, Key::S, true);
    assert!(w.app.dialogs.open.is_some(), "a session that was never saved asks where to");
    assert_eq!(FRONT.get(), mix(), "the key is still down");
    w.key(Modifiers::COMMAND, Key::S, false);
    assert_eq!(FRONT.get(), ViewportId::ROOT, "the dialog comes forward");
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

/// The MIDI Keyboard window plays from the main window's keys. In the Mix window the letters keep their shortcuts,
/// also with its Computer Keyboard switch on: T zooms there.
#[test]
fn the_midi_keyboard_window_s_computer_keys_leave_the_mix_window_s_shortcuts_alone() {
    let mut w = Windows::new();
    w.app.ui.show_midi_keyboard = true;
    w.app.ui.midi_keyboard_computer_keys = true;
    w.frames(2);
    let zoom = |w: &Windows| w.app.engine.session().edit.zoom.samples_per_px;
    let before = zoom(&w);
    w.press(Modifiers::NONE, Key::T);
    assert_eq!(zoom(&w), before, "in the main window T plays, it does not zoom in");
    w.click(mix());
    w.press(Modifiers::NONE, Key::T);
    assert_eq!(FRONT.get(), mix());
    assert!(zoom(&w) < before, "in the Mix window T zooms in");
}

thread_local! {
    static SHOWN_IN_MIX: RefCell<Vec<(String, Pos2)>> = const { RefCell::new(Vec::new()) };
}

/// The middle of everything with a label.
fn shown(mut output: egui::FullOutput) -> Vec<(String, Pos2)> {
    output.textures_delta.clear();
    let nodes = output.platform_output.accesskit_update.map(|update| update.nodes).unwrap_or_default();
    let middle = |b: egui::accesskit::Rect| pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0);
    nodes.iter().filter_map(|(_, node)| Some((node.label()?.to_owned(), middle(node.bounds()?)))).collect()
}

/// Draws the Mix window as a native one: its pass runs inside the main window's, as eframe's does, after the hook that
/// eframe gives the input of every window.
fn native_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    let mut raw = input(viewport.ids.this, MIX_EVENTS.take());
    mix_window::separate_raw_input(ctx, &mut raw);
    SHOWN_IN_MIX.set(shown(ctx.run_ui(raw, viewport.viewport_ui_cb)));
}

/// The input of each pass, and which window gets it. The main one shows Edit.
type Inputs = Vec<(MainWindow, Vec<Event>)>;

/// One finger in the Mix window. The system can take it back, as Wayland does for a gesture of its own: no release comes then.
fn finger(id: u64, phase: TouchPhase, pos: Pos2) -> (MainWindow, Vec<Event>) {
    let touch = Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None };
    let events = match phase {
        TouchPhase::Start => vec![touch, Event::PointerMoved(pos), button(pos, true)],
        TouchPhase::Move => vec![touch, Event::PointerMoved(pos)],
        TouchPhase::End => vec![touch, button(pos, false), Event::PointerGone],
        TouchPhase::Cancel => vec![touch, Event::PointerGone],
    };
    (MainWindow::Mix, events)
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

fn finger_drag(id: u64, from: Pos2, to: Pos2) -> Inputs {
    vec![finger(id, TouchPhase::Start, from), finger(id, TouchPhase::Move, to), finger(id, TouchPhase::Move, to)]
}

fn tracks_and_panels(commands: &[(&str, serde_json::Value)], inputs: &dyn Fn(&dyn Fn(MainWindow, &str) -> Pos2) -> Inputs) -> [serde_json::Value; 3] {
    passes(commands, &|_| {}, inputs).0
}

/// What `tracks_and_panels` ends with, and after each input whether a gesture is held. `before` runs before each input.
fn passes(
    commands: &[(&str, serde_json::Value)],
    before: &dyn Fn(&mut SoundApp),
    inputs: &dyn Fn(&dyn Fn(MainWindow, &str) -> Pos2) -> Inputs,
) -> ([serde_json::Value; 3], Vec<bool>) {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(native_mix);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    for (command, params) in commands {
        app.run(command, params.clone()).unwrap();
    }
    let pass = |app: &mut SoundApp, (window, events)| {
        app.advance_test_clock(std::time::Duration::from_millis(50));
        let [in_main, in_mix] = if window == MainWindow::Edit { [events, Vec::new()] } else { [Vec::new(), events] };
        MIX_EVENTS.set(in_mix);
        shown(ctx.run_ui(input(ViewportId::ROOT, in_main), |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        }))
    };
    let nothing = || (MainWindow::Edit, Vec::new());
    let in_main = (0..4).map(|_| pass(&mut app, nothing())).last().unwrap();
    let in_mix = SHOWN_IN_MIX.take();
    let at = |window, label: &str| {
        let shown = if window == MainWindow::Edit { &in_main } else { &in_mix };
        shown.iter().find(|(shown, _)| shown == label).unwrap_or_else(|| panic!("{label} is shown")).1
    };
    let mut gestures = Vec::new();
    for input in inputs(&at).into_iter().chain([nothing(), nothing(), nothing()]) {
        before(&mut app);
        pass(&mut app, input);
        gestures.push(app.gesture.is_some());
    }
    ([json!(app.engine.session().tracks), json!(app.ui.mix_docking), json!(app.ui.docking)], gestures)
}

#[test]
fn a_drag_whose_finger_the_system_takes_back_drops_nothing_in_the_separate_window() {
    use MainWindow::{Edit, Mix};
    use TouchPhase::{Cancel, End, Start};
    let moved = Event::PointerMoved;
    for (window, changes, [what, to, next]) in [
        (Mix, 0, ["Insert A for Kick", "Insert C for Snare", "Insert C for Hats"]),
        (Mix, 1, ["Move tab group", "Insert C for Snare", "Kick level"]),
        (Edit, 0, ["Kick track name", "Hats track name", "Insert C for Hats"]),
        (Edit, 2, ["Move tab group", "Hats track name", "Insert C for Hats"]),
    ] {
        let after = |inputs: &dyn Fn(Pos2, Pos2, Pos2) -> Inputs| {
            tracks_and_panels(&[], &|at| inputs(at(window, what), at(window, to), at(Mix, next)))[changes].take()
        };
        let untouched = after(&|_, _, _| Vec::new());
        let dropped = |palm: bool| {
            after(&|from, to, elsewhere| {
                let palm = if palm { vec![finger(1, Start, elsewhere), finger(1, Cancel, elsewhere)] } else { Vec::new() };
                let mouse = |events| (window, events);
                let start = vec![mouse(vec![moved(from), button(from, true)]), mouse(vec![moved(to)])];
                [start, palm, vec![mouse(vec![moved(to)]), mouse(vec![button(to, false)])]].concat()
            })
        };
        let by_mouse = dropped(false);
        assert!(by_mouse != untouched, "{what}, {window:?}: the mouse drops it");
        assert!(dropped(true) == by_mouse, "{what}, {window:?}: a palm that is taken back leaves the mouse's drag alone");
        if window == Edit {
            continue;
        }
        // How many inputs come at once, from the cancel on or, without a drag, from the first finger's press on.
        for (dragged, together) in [(true, 1), (true, 2), (true, 3), (false, 2), (false, 4)] {
            let taken_back = after(&|from, to, next| {
                let mut at_once = vec![finger(1, Cancel, to), finger(2, Start, next), finger(2, End, next)];
                let mut inputs = if dragged { finger_drag(1, from, to) } else { Vec::new() };
                if !dragged {
                    at_once.insert(0, finger(1, Start, from));
                }
                let after = at_once.split_off(together);
                inputs.push((Mix, at_once.into_iter().flat_map(|(_, events)| events).collect()));
                [inputs, after].concat()
            });
            assert!(taken_back == untouched, "{what}: the next tap drops nothing, dragged: {dragged}, {together} at once");
        }
        let again = after(&|from, to, _| {
            [finger_drag(1, from, to), vec![finger(1, Cancel, to)], finger_drag(2, from, to), vec![finger(2, End, to)]].concat()
        });
        assert!(again == by_mouse, "{what}: the next finger can drag it again");
    }
}

/// Touch writes a fader while it is held.
#[test]
fn touch_writes_no_more_for_a_fader_whose_finger_the_system_takes_back() {
    let written = |end, mouse_held: bool| {
        let ride = [("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "touch"})), ("transport.play", json!({"from": 0}))];
        let [tracks, ..] = tracks_and_panels(&ride, &|at| {
            let (fader, mute) = (at(MainWindow::Mix, "Kick level"), at(MainWindow::Mix, "Mute for Snare"));
            let down = fader + vec2(0.0, 40.0);
            let next = [vec![finger(1, end, down), finger(2, TouchPhase::Start, mute)], vec![(MainWindow::Mix, Vec::new()); 10]].concat();
            let (beside, moved) = (at(MainWindow::Edit, "Hats track name"), Event::PointerMoved);
            let mouse = if mouse_held { vec![(MainWindow::Edit, vec![moved(beside), button(beside, true)])] } else { Vec::new() };
            [mouse, finger_drag(1, fader, down), next].concat()
        });
        let kick = serde_json::from_value::<Vec<soundcraft_model::Track>>(tracks).unwrap().remove(0);
        kick.lane(&soundcraft_model::AutoParam::Volume).expect("Touch writes the drag").points.len()
    };
    let lifted = written(TouchPhase::End, false);
    assert_eq!(written(TouchPhase::Cancel, false), lifted, "the next finger holds Snare's Mute");
    assert_eq!(written(TouchPhase::Cancel, true), lifted, "the mouse holds a track in the main window");
}

/// The next finger's press can come in the input of the cancel: it waits for the pass after, and its tap is not lost.
#[test]
fn the_tap_that_comes_with_the_cancel_of_a_finger_the_system_takes_back_still_mutes() {
    use TouchPhase::{Cancel, End, Start};
    let muted = |tap: bool| {
        let [tracks, ..] = tracks_and_panels(&[], &|at| {
            let (from, to, mute) =
                (at(MainWindow::Mix, "Insert A for Kick"), at(MainWindow::Mix, "Insert C for Snare"), at(MainWindow::Mix, "Mute for Snare"));
            let both = [finger(1, Cancel, to), finger(2, Start, mute)].into_iter().flat_map(|(_, events)| events).collect();
            let tap = if tap { vec![(MainWindow::Mix, both), (MainWindow::Mix, Vec::new()), finger(2, End, mute)] } else { Vec::new() };
            [finger_drag(1, from, to), tap].concat()
        });
        let tracks = serde_json::from_value::<Vec<soundcraft_model::Track>>(tracks).unwrap();
        tracks.iter().find(|track| track.name == "Snare").unwrap().mixer.mute
    };
    assert!(!muted(false), "Snare starts unmuted");
    assert!(muted(true), "the next finger's tap, which came in the input of the cancel, mutes it");
}

/// The mouse holds a fader in Edit: a finger that the system takes back on a control in the Mix window leaves it.
#[test]
fn a_finger_the_system_takes_back_in_the_mix_window_leaves_a_fader_held_in_edit() {
    use TouchPhase::{Cancel, Start};
    let kick = soundcraft_model::TrackId(0);
    let held = |app: &mut SoundApp| app.gesture = Some(soundcraft_ui_egui::Gesture::Fader { track: kick, start_db: 0.0, record: false });
    let (_, gestures) = passes(&[], &held, &|at| {
        let (mute, beside) = (at(MainWindow::Mix, "Mute for Snare"), at(MainWindow::Edit, "Hats track name"));
        let mouse = (MainWindow::Edit, vec![Event::PointerMoved(beside), button(beside, true)]);
        vec![mouse, finger(1, Start, mute), finger(1, Cancel, mute), (MainWindow::Mix, Vec::new())]
    });
    assert!(gestures[2] && gestures[3], "the cancel and the pass after it: {gestures:?}");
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
    let mix = h.ctx.layer_id_at(title);
    let covered = |h: &mut Harness<'_, SoundApp>| {
        h.run_steps(3);
        let layer = |at| h.ctx.layer_id_at(at);
        // The docked Insert Plugin panel, at the left, has such a field too.
        let fields = ["Search plugins and presets", "Search installed plugins"]
            .map(|field| h.get_all_by_label(field).map(|field| field.rect().center()).max_by(|a, b| a.x.total_cmp(&b.x)).unwrap());
        fields.map(|field| layer(field) == mix)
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
    cover(&mut h);
    for command in ["window.mix", "window.arrange_cascade"] {
        h.state_mut().run(command, json!({})).unwrap();
    }
    h.run_steps(3);
    for panel in &h.state().ui.docking.layout().floating {
        // Mix, which comes under the menus, reaches their lower part.
        assert_ne!(h.ctx.layer_id_at(panel.rect.center_bottom() - vec2(0.0, 10.0)), mix, "arranged from Mix: {panel:?}");
    }
}

/// The main window can't see the focus in the Mix window, yet the arrow keys pressed there on one fader are one undo step,
/// and a drag of that fader between two visits is another.
#[test]
fn a_visit_to_a_fader_in_a_separate_mix_window_is_one_undo_step() {
    let mut w = Windows::new();
    w.click(mix());
    let (level, at) = MIX_FADER.get().expect("Kick's fader is in the Mix window");
    let db = |w: &Windows| w.kick().mixer.volume_db;
    let steps = |w: &Windows| w.app.engine.undo_history().len();
    let (start, before) = (db(&w), steps(&w));
    let mut seen = vec![start];
    for part in 0..3 {
        if part == 1 {
            w.frame(vec![Event::PointerMoved(at)]);
            w.frame(vec![button(at, true)]);
            for dy in [10.0, 20.0, 30.0] {
                w.frame(vec![Event::PointerMoved(at + vec2(0.0, dy))]);
            }
            w.frame(vec![button(at + vec2(0.0, 30.0), false)]);
        } else {
            let request = ActionRequest { action: Action::Focus, target_tree: TreeId::ROOT, target_node: level, data: None };
            w.frame(vec![Event::AccessKitActionRequest(request)]);
            w.frames(3);
            for _ in 0..3 {
                w.press(Modifiers::NONE, Key::ArrowDown);
                w.frames(3);
            }
        }
        assert!(db(&w) < seen[part], "part {part} moves the fader");
        assert_eq!(steps(&w), before + part + 1, "part {part} is one undo step");
        seen.push(db(&w));
    }
    for was in seen.iter().rev().skip(1) {
        w.press(Modifiers::COMMAND, Key::Z);
        assert_eq!(db(&w), *was);
    }
}

/// Live nodes reachable from the Mix viewport's AccessKit root, and its currently focused node id.
fn mix_live_nodes() -> (Vec<(NodeId, egui::accesskit::Node)>, Option<NodeId>) {
    MIX_TREE.with(|tree| {
        let (nodes, root, focus) = &*tree.borrow();
        let mut live = Vec::new();
        let mut stack: Vec<NodeId> = (*root).into_iter().collect();
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            if let Some(node) = nodes.get(&id) {
                for &child in node.children() {
                    stack.push(child);
                }
                live.push((id, node.clone()));
            }
        }
        (live, *focus)
    })
}

fn mix_node(role: egui::accesskit::Role, label: &str) -> Option<(NodeId, egui::accesskit::Node, bool)> {
    let (live, focus) = mix_live_nodes();
    live.into_iter().find(|(_, node)| node.role() == role && node.label() == Some(label)).map(|(id, node)| (id, node, focus == Some(id)))
}

fn mix_center(node: &egui::accesskit::Node) -> Pos2 {
    let b = node.bounds().expect("node bounds");
    pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0)
}

/// In a separate native Mix window, the Plugin Browser's preset rename popup can open Craft's right-click edit menu
/// on `New name`: Down + Enter runs `Select All` without closing the preset popup, and one Escape closes only the
/// edit menu while keeping the popup and typed name intact (and a second Escape closes the preset popup).
#[test]
fn edit_menu_in_separate_mix_windows_plugin_browser_handles_down_enter_and_escape() {
    use egui::accesskit::Role;
    let _hosts = crate::plugin_manager::stable_hosts();
    MIX_TREE.with(|tree| *tree.borrow_mut() = (std::collections::HashMap::new(), None, None));
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join(soundcraft_ui_egui::preset_folder_name("trim"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("Quiet.json"), br#"{"params":{}}"#).unwrap();

    let mut w = Windows::new();
    w.app.preset_dir = Some(dir.path().to_path_buf());
    w.app.plugin_browser.side = soundcraft_ui_egui::plugin_browser::Side::All;
    w.app.run("window.plugin_browser", json!({"value": true})).unwrap();
    w.click(mix());
    w.frames(4);

    // Search for "trim" and select it in the Mix window's Plugin Browser so "Quiet, preset" is listed.
    let (_, search_node, _) = mix_node(Role::TextInput, "Search plugins and presets").expect("Plugin Browser search in Mix window");
    let search_pos = mix_center(&search_node);
    w.frame(vec![Event::PointerMoved(search_pos)]);
    w.frame(vec![Event::PointerButton { pos: search_pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    w.frame(vec![Event::PointerButton { pos: search_pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
    w.frames(2);
    w.frame(vec![Event::Text("trim".into())]);
    w.frames(3);
    w.press(Modifiers::NONE, Key::ArrowDown);
    w.frames(4);

    let right_click = |w: &mut Windows, pos: Pos2| {
        w.frame(vec![Event::PointerMoved(pos)]);
        w.frames(1);
        w.frame(vec![Event::PointerButton { pos, button: PointerButton::Secondary, pressed: true, modifiers: Modifiers::NONE }]);
        w.frames(1);
        w.frame(vec![Event::PointerButton { pos, button: PointerButton::Secondary, pressed: false, modifiers: Modifiers::NONE }]);
        w.frames(1);
    };

    let open_rename_and_type = |w: &mut Windows, typed: &str| {
        let (_, preset, _) = mix_node(Role::ListBoxOption, "Quiet, preset").expect("Quiet preset row in Mix window");
        right_click(w, mix_center(&preset));
        let (_, field, _) = mix_node(Role::TextInput, "New name").expect("New name field in Mix window");
        assert!(mix_center(&field).is_finite());
        // Select all and type a new name.
        w.press(Modifiers::COMMAND, Key::A);
        w.frame(vec![Event::Text(typed.into())]);
        w.frames(3);
        let (_, field, _) = mix_node(Role::TextInput, "New name").expect("New name stays open after typing");
        assert_eq!(field.value(), Some(typed));
        right_click(w, mix_center(&field));
        assert!(mix_node(Role::MenuItem, "Select All").is_some(), "EditMenu opened in Mix window");
    };

    // 1) Down to Select All + Enter runs Select All, closes EditMenu, keeps popup open, and returns focus to New name.
    open_rename_and_type(&mut w, "DraftRename");
    let mut reached = false;
    for _ in 0..16 {
        if mix_node(Role::MenuItem, "Select All").is_some_and(|(_, _, focused)| focused) {
            reached = true;
            break;
        }
        w.press(Modifiers::NONE, Key::ArrowDown);
    }
    assert!(reached, "ArrowDown should reach Select All in the Mix window's EditMenu");
    w.press(Modifiers::NONE, Key::Enter);
    w.frames(4);
    assert!(mix_node(Role::MenuItem, "Select All").is_none(), "Enter closed EditMenu in Mix window");
    let (_, field, focused) = mix_node(Role::TextInput, "New name").expect("preset popup stayed open after Enter on Select All");
    assert!(focused, "focus returned to New name in Mix window");
    assert_eq!(field.value(), Some("DraftRename"));
    w.frame(vec![Event::Text("Bright".into())]);
    w.frames(3);
    assert_eq!(
        mix_node(Role::TextInput, "New name").expect("New name still open").1.value(),
        Some("Bright"),
        "Select All actually ran in Mix window so typing replaced the whole draft"
    );
    w.press(Modifiers::NONE, Key::Escape);
    w.frames(3);
    assert!(mix_node(Role::TextInput, "New name").is_none(), "Escape closed preset popup before part 2");

    // 2) One Escape (including held-Escape repeats) closes ONLY EditMenu and preserves the typed name; a second closes the popup.
    open_rename_and_type(&mut w, "KeptName");
    w.key(Modifiers::NONE, Key::Escape, true);
    // Simulate a held Escape repeat before releasing.
    w.frame(vec![Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE }]);
    w.frames(2);
    w.key(Modifiers::NONE, Key::Escape, false);
    w.frames(3);
    assert!(mix_node(Role::MenuItem, "Select All").is_none(), "1st Escape closed EditMenu in Mix window");
    let (_, field, focused) = mix_node(Role::TextInput, "New name").expect("1st Escape kept the preset popup open in Mix window");
    assert_eq!(field.value(), Some("KeptName"), "1st Escape preserved the typed name");
    assert!(focused, "1st Escape returned focus to New name");

    // Second Escape closes the preset popup.
    w.press(Modifiers::NONE, Key::Escape);
    w.frames(3);
    assert!(mix_node(Role::TextInput, "New name").is_none(), "2nd Escape closed the preset popup in Mix window");
}
