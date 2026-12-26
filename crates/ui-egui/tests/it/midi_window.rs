//! The MIDI Editor in its own window: how it opens, its ruler, its values and settings, its tools and controller lanes.
//! The harness shows windows inside the main one.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp};

/// The window over a clip of two bars with three notes of one pitch, the last one apart, and one of another.
fn harness() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let track = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let clip = app.run("midi.new_clip", json!({"track": track, "start": 0, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
    for (pitch, start) in [(60, 0), (60, 960), (60, 3840), (64, 1920)] {
        app.run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 480, "velocity": 80})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("window.midi_editor_window", json!({"value": true})).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1700.0, 1050.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(10);
    (h, clip)
}

fn roll(h: &Harness<'_, SoundApp>) -> Rect {
    h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-midi-roll"))).unwrap()
}

fn sequence(h: &Harness<'_, SoundApp>, clip: u64) -> (Vec<Note>, Vec<CtrlEvent>) {
    match h.state().engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => (sequence.notes.clone(), sequence.ctrls.clone()),
        _ => panic!("a MIDI clip"),
    }
}

/// On the note `pitch` at `tick`, by the roll's geometry: the clip fills its width.
fn on_note(h: &Harness<'_, SoundApp>, pitch: u8, tick: f32) -> Pos2 {
    let r = roll(h);
    egui::pos2(r.min.x + tick / 7680.0 * r.width(), r.min.y + (127.5 - f32::from(pitch)) * 14.0 - h.state().midi.scroll)
}

fn button(h: &mut Harness<'_, SoundApp>, at: Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

fn drag(h: &mut Harness<'_, SoundApp>, path: &[Pos2]) {
    h.hover_at(path[0]);
    h.run_steps(2);
    button(h, path[0], true);
    for p in path {
        h.hover_at(*p);
        h.run_steps(2);
    }
    button(h, path[path.len() - 1], false);
}

fn click(h: &mut Harness<'_, SoundApp>, at: Pos2) {
    h.hover_at(at);
    h.run_steps(2);
    button(h, at, true);
    button(h, at, false);
}

fn tool(h: &mut Harness<'_, SoundApp>, id: &str) {
    h.state_mut().run("midi.editor_tool", json!({"tool": id})).unwrap();
    h.run_steps(2);
}

#[test]
fn the_window_and_the_docked_editor_take_each_others_place() {
    let (mut h, _) = harness();
    assert!(h.state().ui.midi_window && !h.state().ui.show_midi_editor);
    h.get_by_role_and_label(Role::Button, "Dock Below the Tracks").click();
    h.run_steps(4);
    assert!(!h.state().ui.midi_window && h.state().ui.show_midi_editor);
    h.get_by_role_and_label(Role::Button, "Open in Its Own Window").click();
    h.run_steps(4);
    assert!(h.state().ui.midi_window && !h.state().ui.show_midi_editor);
}

#[test]
fn the_scissors_cut_and_the_glue_joins_in_one_step() {
    let (mut h, clip) = harness();
    let starts = |h: &Harness<'_, SoundApp>| sequence(h, clip).0.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>();
    let before = starts(&h);
    tool(&mut h, "split");
    let at = on_note(&h, 64, 1920.0 + 250.0);
    click(&mut h, at);
    assert_eq!(starts(&h), [(60, 0, 480), (60, 960, 480), (64, 1920, 240), (64, 2160, 240), (60, 3840, 480)]);
    tool(&mut h, "join");
    let at = on_note(&h, 64, 2000.0);
    click(&mut h, at);
    assert_eq!(starts(&h), before);
    // Apart: the first goes on to the second.
    let at = on_note(&h, 60, 1100.0);
    click(&mut h, at);
    assert_eq!(starts(&h), [(60, 0, 480), (60, 960, 3360), (64, 1920, 480)]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(starts(&h), before, "both in one step");
}

#[test]
fn the_velocity_tool_pulls_the_selected_notes_together() {
    let (mut h, clip) = harness();
    h.state_mut().run("midi.notes_velocity", json!({"clip": clip, "indices": [1], "set": 120})).unwrap();
    tool(&mut h, "velocity");
    h.state_mut().midi.selected = vec![0, 1];
    let at = on_note(&h, 60, 200.0);
    drag(&mut h, &[at, at - vec2(0.0, 15.0), at - vec2(0.0, 30.0)]);
    let velocities: Vec<u8> = sequence(&h, clip).0.iter().map(|n| n.velocity).collect();
    assert_eq!(velocities, [100, 127, 80, 80]);
    assert_eq!(h.state().midi.selected, [0, 1]);
}

#[test]
fn the_settings_work_on_the_selected_notes_or_on_all() {
    let (mut h, clip) = harness();
    h.get_by_role_and_label(Role::Button, "Transpose up an octave").click();
    h.run_steps(3);
    assert_eq!(sequence(&h, clip).0.iter().map(|n| n.pitch).collect::<Vec<_>>(), [72, 72, 76, 72]);
    h.state_mut().midi.selected = vec![2];
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Transpose down a semitone").click();
    h.run_steps(3);
    assert_eq!(sequence(&h, clip).0.iter().map(|n| n.pitch).collect::<Vec<_>>(), [72, 72, 75, 72]);
    assert_eq!(h.state().midi.selected, [2]);
}

#[test]
fn a_drag_on_the_ruler_selects_a_range() {
    let (mut h, _) = harness();
    let r = roll(&h);
    let at = |bar: f32| egui::pos2(r.min.x + r.width() * bar / 2.0, r.min.y - 27.0);
    drag(&mut h, &[at(0.5), at(0.7), at(1.0)]);
    let sel = h.state().engine.session().edit.selection;
    assert_eq!((sel.start, sel.end), (48_000, 96_000));
}

#[test]
fn a_controller_is_drawn_in_its_lane() {
    let (mut h, clip) = harness();
    let least = roll(&h).height();
    h.get_by_role_and_label(Role::Button, "+ CC").click();
    h.run_steps(4);
    h.get_by_role_and_label(Role::CheckBox, "Modulation Wheel (CC 1)").click();
    h.run_steps(4);
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(roll(&h).height() < least, "the lane takes its room from the notes");
    let lane = h.get_by_role_and_label(Role::Canvas, "Modulation Wheel (CC 1)").rect();
    let at = |x: f32, y: f32| egui::pos2(lane.min.x + lane.width() * x, lane.min.y + lane.height() * y);
    drag(&mut h, &[at(0.1, 0.9), at(0.3, 0.5), at(0.5, 0.1)]);
    let ctrls = sequence(&h, clip).1;
    assert!(ctrls.len() > 20 && ctrls.iter().all(|c| c.kind == CtrlKind::Cc(1)), "{}", ctrls.len());
    assert!(ctrls.is_sorted_by_key(|c| (c.tick, c.value)), "it rises all along");
    assert!(ctrls[0].value < 20 && ctrls[ctrls.len() - 1].value > 110);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(sequence(&h, clip).1.is_empty(), "one drawing, one step");
}

#[test]
fn the_chord_tool_adds_the_keys_chord_and_the_row_names_it() {
    let (mut h, clip) = harness();
    h.state_mut().run("midi.note_delete", json!({"clip": clip, "indices": [0, 1, 2, 3]})).unwrap();
    h.state_mut().run("midi.editor_scale", json!({"root": 7, "scale": "major"})).unwrap();
    h.get_by_role_and_label(Role::Button, "Chord Tool").click();
    h.run_steps(3);
    // On the C#: the nearest pitch of G major is C, and its triad there is C major.
    let at = on_note(&h, 61, 3900.0);
    click(&mut h, at);
    let notes = |h: &Harness<'_, SoundApp>| sequence(h, clip).0.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>();
    assert_eq!(notes(&h), [(60, 3840, 3840), (64, 3840, 3840), (67, 3840, 3840)]);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Chords: C").is_some(), "the row names it");
    h.get_by_role_and_label(Role::Button, "Invert the selected chords upwards").click();
    h.run_steps(3);
    assert_eq!(notes(&h).iter().map(|n| n.0).collect::<Vec<_>>(), [64, 67, 72]);
    assert_eq!(h.state().midi.selected, [0, 1, 2], "the whole chord stays selected");
    assert!(h.query_by_role_and_label(Role::Button, "Chords: C/E").is_some());
}

#[test]
fn notes_drawn_and_moved_stay_in_the_scale() {
    let (mut h, clip) = harness();
    h.state_mut().run("midi.editor_scale", json!({"root": 0, "scale": "major", "hold": true})).unwrap();
    tool(&mut h, "draw");
    let at = on_note(&h, 66, 5760.0 + 100.0);
    click(&mut h, at);
    let pitches = |h: &Harness<'_, SoundApp>| sequence(h, clip).0.iter().map(|n| n.pitch).collect::<Vec<_>>();
    assert_eq!(pitches(&h), [60, 60, 64, 60, 65]);
    // A semitone up from C, C# is out: it goes on to D.
    tool(&mut h, "select");
    let from = on_note(&h, 60, 200.0);
    drag(&mut h, &[from, from - vec2(0.0, 10.0), from - vec2(0.0, 14.0)]);
    assert_eq!(pitches(&h), [62, 60, 64, 60, 65]);
}

#[test]
fn humanizing_and_a_groove_change_the_notes() {
    let (mut h, clip) = harness();
    let before = sequence(&h, clip).0;
    for part in ["Humanize", "Groove"] {
        h.state_mut().midi.selected.clear();
        h.query_all_by_label(part).next().unwrap().click_accesskit();
        h.run_steps(30);
        let name = if part == "Groove" { "Apply the Groove" } else { "Humanize" };
        // Maybe further down the column than is in view.
        h.query_all_by_role(Role::Button).rfind(|n| n.accesskit_node().label().as_deref() == Some(name)).unwrap().click_accesskit();
        h.run_steps(4);
        assert_ne!(sequence(&h, clip).0, before, "{part}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(sequence(&h, clip).0, before, "{part} is one step");
    }
}
