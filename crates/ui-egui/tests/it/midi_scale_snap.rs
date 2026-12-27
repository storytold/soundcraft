use egui::accesskit::{Role, Toggled};
use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_engine::cmd::midi_editor_scale_snap;
use soundcraft_midi::KeyScale;
use soundcraft_model::ClipContent;
use soundcraft_ui_egui::{Services, SoundApp, midi_editor};

/// The Keys track's MIDI clip in the editor, with the scale given (`None`: no highlighting).
fn harness(scale: Option<&str>) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    match scale {
        Some(root) => app.run("midi.scale", json!({"scale": "major", "root": root})).unwrap(),
        None => app.run("midi.scale", json!({"scale": "none"})).unwrap(),
    };
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run();
    h
}

/// The pitches of the selected notes, lowest first.
fn selected_pitches(h: &Harness<'_, SoundApp>) -> Vec<i64> {
    let app = h.state();
    let cid = midi_editor::target_clip(app).unwrap();
    let Some((_, clip)) = app.engine.session().find_clip(cid) else { return Vec::new() };
    let ClipContent::Midi { sequence } = &clip.content else { return Vec::new() };
    let mut p: Vec<i64> = app.midi.selected.iter().map(|i| i64::from(sequence.notes[*i].pitch)).collect();
    p.sort_unstable();
    p
}

/// Select the first two notes, hover the roll and press Up.
fn select_and_press_up(h: &mut Harness<'_, SoundApp>) -> (Vec<i64>, Vec<i64>) {
    h.state_mut().midi.selected = vec![0, 1];
    let body = h.ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
    h.input_mut().events.push(Event::PointerMoved(pos2(body.left() + 200.0, body.top() + 60.0)));
    h.run();
    let before = selected_pitches(h);
    h.input_mut().events.push(Event::Key { key: Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run();
    (before, selected_pitches(h))
}

#[test]
fn the_toggle_turns_snapping_on_from_the_keyboard() {
    let mut h = harness(Some("C"));
    let toggle = h.get_by_label("Snap to Scale");
    assert_eq!(toggle.accesskit_node().role(), Role::Button);
    assert_eq!(toggle.accesskit_node().toggled(), Some(Toggled::False));
    toggle.focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(midi_editor_scale_snap(h.state().engine.session()));
    assert_eq!(h.get_by_label("Snap to Scale").accesskit_node().toggled(), Some(Toggled::True));
}

/// The toggle switched with the mouse leaves the keyboard to the roll, also when it had the focus
/// before the click; switched with Enter it keeps the focus.
#[test]
fn the_toggle_clicked_with_the_mouse_leaves_the_arrows_to_the_roll() {
    for focused in [false, true] {
        let mut h = harness(Some("C"));
        let toggle = h.get_by_label("Snap to Scale");
        let at = toggle.rect().center();
        if focused {
            toggle.focus();
            h.run();
            h.key_press(Key::Enter);
            h.run();
            assert!(h.get_by_label("Snap to Scale").is_focused(), "Enter leaves the focus on the toggle");
        }
        let before = midi_editor_scale_snap(h.state().engine.session());
        h.event(Event::PointerMoved(at));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(2);
        }
        assert_ne!(midi_editor_scale_snap(h.state().engine.session()), before, "the click switches snapping");
        let (before, after) = select_and_press_up(&mut h);
        assert_ne!(after, before, "Up reaches the roll (toggle focused before the click: {focused})");
    }
}

#[test]
fn up_moves_the_selection_by_a_scale_step_while_snapping() {
    let mut h = harness(Some("C"));
    h.state_mut().run("midi.scale_snap", json!({"on": true})).unwrap();
    let (before, after) = select_and_press_up(&mut h);
    let c = KeyScale::parse("C major").unwrap();
    let mut expected: Vec<i64> = before.iter().map(|p| i64::from(c.clamp_midi(c.step(*p, 1)))).collect();
    expected.sort_unstable();
    assert_eq!(after, expected, "each note moved one C-major step");
    assert!(after.iter().all(|p| c.contains(*p as i32)));
}

#[test]
fn with_no_scale_the_toggle_is_disabled_and_up_moves_a_semitone() {
    let mut h = harness(None);
    h.state_mut().run("midi.scale_snap", json!({"on": true})).unwrap();
    h.run();
    assert!(h.get_by_label("Snap to Scale").accesskit_node().is_disabled());
    let (before, after) = select_and_press_up(&mut h);
    assert_eq!(after, before.iter().map(|p| p + 1).collect::<Vec<_>>());
}

/// The toggle counts in the toolbar's width: at every editor width the toolbar, from the toggle to
/// its last control, ends inside the editor, and a click on the toggle works.
#[test]
fn the_toggle_and_the_controls_after_it_stay_whole_at_every_editor_width() {
    for width in [420.0, 560.0, 700.0, 850.0, 1000.0, 1100.0, 1400.0] {
        let editor = Rect::from_min_size(Pos2::ZERO, vec2(width, 320.0));
        let setup = |ctx: &egui::Context| {
            soundcraft_ui_egui::framework::install_headless(ctx);
            soundcraft_ui_egui::fonts::install(ctx, false);
        };
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
        app.run("midi.scale", json!({"scale": "major", "root": "C"})).unwrap();
        let mut h = Harness::builder().with_context_setup(setup).with_size(editor.size()).build_ui_state(
            move |ui, app: &mut SoundApp| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(editor), |ui| midi_editor::show(app, ui));
            },
            app,
        );
        h.run_steps(4);
        let toggle = h.get_by_label("Snap to Scale").rect();
        let last = h.get_by_label("Quantize options").rect();
        for (name, r) in [("toggle", toggle), ("last control", last)] {
            assert!(editor.contains_rect(r), "{width}: the {name} lies inside the editor: {r:?}");
        }
        assert!(!toggle.shrink(0.5).intersects(last.shrink(0.5)));
        h.get_by_label("Snap to Scale").click();
        h.run_steps(2);
        assert!(midi_editor_scale_snap(h.state().engine.session()), "{width}: a click turns snapping on");
    }
}
