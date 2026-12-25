//! Window › Mix in Separate Window: Edit stays in the main window, and closing the Mix window
//! brings Mix back into it.
use std::cell::RefCell;

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, TouchPhase, ViewportId, ViewportInfo, pos2, vec2};
use egui_kittest::Harness;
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
    static MIX_INPUT: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static SHOWN_IN_MIX: RefCell<Vec<(String, Pos2)>> = const { RefCell::new(Vec::new()) };
}

/// The input of one window's pass, which names all windows, as eframe's does.
fn input_of(viewport_id: ViewportId, events: Vec<Event>) -> RawInput {
    let mix = ViewportInfo { parent: Some(ViewportId::ROOT), ..Default::default() };
    RawInput {
        viewport_id,
        viewports: [(ViewportId::ROOT, ViewportInfo::default()), (ViewportId::from_hash_of("soundcraft.mix"), mix)].into_iter().collect(),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 720.0))),
        events,
        ..Default::default()
    }
}

/// The middle of everything with a label.
fn shown(mut output: egui::FullOutput) -> Vec<(String, Pos2)> {
    output.textures_delta.clear();
    let nodes = output.platform_output.accesskit_update.map(|update| update.nodes).unwrap_or_default();
    let middle = |b: egui::accesskit::Rect| pos2((b.x0 + b.x1) as f32 / 2.0, (b.y0 + b.y1) as f32 / 2.0);
    nodes.iter().filter_map(|(_, node)| Some((node.label()?.to_owned(), middle(node.bounds()?)))).collect()
}

/// Draws the Mix window as a native one: its pass runs inside the main window's, as eframe's does.
fn native_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
    SHOWN_IN_MIX.set(shown(ctx.run_ui(input_of(viewport.ids.this, MIX_INPUT.take()), viewport.viewport_ui_cb)));
}

/// The input of each pass, and which window gets it. The main one shows Edit.
type Inputs = Vec<(MainWindow, Vec<Event>)>;

fn tracks_and_panels(inputs: &dyn Fn(&dyn Fn(MainWindow, &str) -> Pos2) -> Inputs) -> [serde_json::Value; 3] {
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    ctx.set_embed_viewports(false);
    egui::Context::set_immediate_viewport_renderer(native_mix);
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("window.mix_separate", json!({"value": true})).unwrap();
    let pass = |app: &mut SoundApp, (window, events)| {
        let [in_main, in_mix] = if window == MainWindow::Edit { [events, Vec::new()] } else { [Vec::new(), events] };
        MIX_INPUT.set(in_mix);
        shown(ctx.run_ui(input_of(ViewportId::ROOT, in_main), |ui| {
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
    for input in inputs(&at).into_iter().chain([nothing(), nothing(), nothing()]) {
        pass(&mut app, input);
    }
    [json!(app.engine.session().tracks), json!(app.ui.mix_docking), json!(app.ui.docking)]
}

/// The system takes a finger back for a gesture of its own, as Wayland can, and no release comes.
#[test]
fn a_drag_whose_finger_the_system_takes_back_drops_nothing_in_the_separate_window() {
    use MainWindow::{Edit, Mix};
    use TouchPhase::{Cancel, End, Move, Start};
    let moved = Event::PointerMoved;
    let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let finger = |id, phase, pos| {
        let touch = Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None };
        let events = match phase {
            Start => vec![touch, moved(pos), button(pos, true)],
            Move => vec![touch, moved(pos)],
            End => vec![touch, button(pos, false), Event::PointerGone],
            Cancel => vec![touch, Event::PointerGone],
        };
        (Mix, events)
    };
    let drag = |id, from, to| vec![finger(id, Start, from), finger(id, Move, to), finger(id, Move, to)];
    for (window, changes, [what, to, next]) in [
        (Mix, 0, ["Insert A for Kick", "Insert C for Snare", "Insert C for Hats"]),
        (Mix, 1, ["Move tab group", "Insert C for Snare", "Kick level"]),
        (Edit, 0, ["Kick track name", "Hats track name", "Insert C for Hats"]),
        (Edit, 2, ["Move tab group", "Hats track name", "Insert C for Hats"]),
    ] {
        let after = |inputs: &dyn Fn(Pos2, Pos2, Pos2) -> Inputs| {
            tracks_and_panels(&|at| inputs(at(window, what), at(window, to), at(Mix, next)))[changes].take()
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
        for slow in [false, true] {
            let taken_back = after(&|from, to, next| {
                let next_press = [finger(1, Cancel, to), finger(2, Start, next)];
                let next_press = if slow { vec![(Mix, next_press.map(|(_, events)| events).concat())] } else { next_press.to_vec() };
                [drag(1, from, to), next_press, vec![finger(2, End, next)]].concat()
            });
            assert!(taken_back == untouched, "{what}: the next tap drops nothing, pressed in the input of the cancel: {slow}");
        }
        let again = after(&|from, to, _| [drag(1, from, to), vec![finger(1, Cancel, to)], drag(2, from, to), vec![finger(2, End, to)]].concat());
        assert!(again == by_mouse, "{what}: the next finger can drag it again");
    }
}
