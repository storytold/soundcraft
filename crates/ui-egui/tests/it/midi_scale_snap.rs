use egui::accesskit::{Role, Toggled};
use egui::{Event, Id, Key, Modifiers, Rect, pos2, vec2};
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
