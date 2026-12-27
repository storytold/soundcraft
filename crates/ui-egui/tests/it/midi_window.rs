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

/// Two more clips beside the harness's own, on another track: one bar in the first two, one after them; all open together.
fn with_others(h: &mut Harness<'static, SoundApp>, clip: u64) -> [u64; 2] {
    let app = h.state_mut();
    let track = app.run("track.new", json!({"kind": "instrument", "name": "Bass"})).unwrap()["tracks"][0].as_u64().unwrap();
    let ids = [(0, 96_000), (192_000, 288_000)].map(|(start, end)| {
        let id = app.run("midi.new_clip", json!({"track": track, "start": start, "end": end})).unwrap()["clip"].as_u64().unwrap();
        app.run("midi.note_add", json!({"clip": id, "pitch": 55, "start_ticks": 480, "length_ticks": 480, "velocity": 80})).unwrap();
        id
    });
    app.run("edit.select", json!({"clips": [clip, ids[0], ids[1]]})).unwrap();
    h.run_steps(4);
    ids
}

/// [`on_note`] with three bars in view, from the first clip's start.
fn on_note_of_three(h: &Harness<'_, SoundApp>, pitch: u8, tick: f32) -> Pos2 {
    let r = roll(h);
    egui::pos2(r.min.x + tick / 11_520.0 * r.width(), r.min.y + (127.5 - f32::from(pitch)) * 14.0 - h.state().midi.scroll)
}

#[test]
fn a_press_on_another_clips_note_goes_on_in_that_clip() {
    let (mut h, clip) = harness();
    let [a, b] = with_others(&mut h, clip);
    assert_eq!(h.state().midi.clip, Some(ClipId(clip)));
    // Moved an eighth on and a semitone down, in the clip it is in, after the first one's end.
    let from = on_note_of_three(&h, 55, 7680.0 + 600.0);
    let to = on_note_of_three(&h, 54, 7680.0 + 600.0 + 480.0);
    drag(&mut h, &[from, from + vec2(20.0, 5.0), to]);
    assert_eq!(h.state().midi.clip, Some(ClipId(b)));
    let first = |h: &Harness<'_, SoundApp>, id| sequence(h, id).0[0];
    assert_eq!((first(&h, b).start, first(&h, b).pitch), (960, 54));
    assert_eq!((first(&h, a).start, first(&h, a).pitch), (480, 55), "the other one stays");
    assert_eq!(h.state().engine.session().edit.selected_clips.len(), 3, "all stay open");
}

#[test]
fn notes_chosen_in_several_clips_move_as_one_step() {
    let (mut h, clip) = harness();
    let [a, b] = with_others(&mut h, clip);
    let all = |h: &Harness<'_, SoundApp>| [clip, a, b].map(|id| sequence(h, id).0.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>());
    let before = all(&h);
    // A box over everything between the two pitches at the end of the first clip and in the last.
    let (p, q) = (on_note_of_three(&h, 66, 3600.0), on_note_of_three(&h, 53, 11_000.0));
    drag(&mut h, &[p, p + vec2(30.0, 30.0), q]);
    assert_eq!(h.state().midi.selected, [3], "the last note of the edited clip");
    h.get_by_role_and_label(Role::Button, "Transpose up an octave").click();
    h.run_steps(3);
    let mut up = before.clone();
    up[0][3].0 += 12;
    up[2][0].0 += 12;
    assert_eq!(all(&h), up);
    // Still chosen: dragging one takes the other along.
    let from = on_note_of_three(&h, 72, 4080.0);
    let to = on_note_of_three(&h, 72, 4080.0 + 480.0);
    drag(&mut h, &[from, from + vec2(20.0, 0.0), to]);
    up[0][3].1 += 480;
    up[2][0].1 += 480;
    assert_eq!(all(&h), up);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(all(&h), before, "two edits, two steps");
}

#[test]
fn the_drum_grid_adds_removes_and_paints_hits() {
    let (mut h, clip) = harness();
    let track = h.state().engine.session().find_clip(ClipId(clip)).unwrap().0;
    h.state_mut().run("midi.note_delete", json!({"clip": clip, "indices": [0, 1, 2, 3]})).unwrap();
    h.state_mut().run("midi.drum_row", json!({"track": track.0, "pitch": 42, "velocity": 70, "grid": 480})).unwrap();
    h.get_by_role_and_label(Role::RadioButton, "Drum Grid").click();
    h.run_steps(4);
    tool(&mut h, "draw");
    let hat = h.get_by_role_and_label(Role::Button, "Closed Hi-Hat").rect();
    let kick = h.get_by_role_and_label(Role::Button, "Bass Drum 1").rect();
    assert!(kick.min.y > hat.min.y, "the kick is below");
    let r = roll(&h);
    let at = |row: Rect, tick: f32| egui::pos2(r.min.x + 12.0 + tick / 7680.0 * (r.width() - 12.0), row.center().y);
    let hits = |h: &Harness<'_, SoundApp>| sequence(h, clip).0.iter().map(|n| (n.pitch, n.start, n.velocity)).collect::<Vec<_>>();
    click(&mut h, at(kick, 990.0));
    assert_eq!(hits(&h), [(36, 960, 100)], "on the nearest line of the editor's grid");
    drag(&mut h, &[at(hat, 1900.0), at(hat, 2500.0), at(hat, 3400.0)]);
    let painted: Vec<_> = hits(&h).into_iter().filter(|n| n.0 == 42).collect();
    assert_eq!(painted, [1920, 2400, 2880, 3360].map(|t| (42, t, 70)), "on the drum's own grid, with its velocity");
    click(&mut h, at(kick, 960.0));
    assert_eq!(hits(&h).len(), 4, "a click on a hit takes it away");
    // Its mute is the drum's own.
    h.get_by_role_and_label(Role::CheckBox, "Mute Closed Hi-Hat").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    assert_eq!(soundcraft_engine::cmd::midi_drum_rows(s, track, &[]).iter().filter(|d| d.mute).map(|d| d.pitch).collect::<Vec<_>>(), [42]);
}

#[test]
fn a_hit_goes_from_one_drum_to_another() {
    let (mut h, clip) = harness();
    h.state_mut().run("midi.note_delete", json!({"clip": clip, "indices": [0, 1, 2, 3]})).unwrap();
    h.state_mut().run("midi.hits_add", json!({"clip": clip, "pitch": 36, "starts": [960], "length_ticks": 240})).unwrap();
    h.state_mut().run("midi.editor_view", json!({"view": "drums"})).unwrap();
    h.run_steps(4);
    let row = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(Role::Button, name).rect().center().y;
    let (kick, snare) = (row(&h, "Bass Drum 1"), row(&h, "Acoustic Snare"));
    let r = roll(&h);
    let x = r.min.x + 12.0 + 960.0 / 7680.0 * (r.width() - 12.0);
    drag(&mut h, &[egui::pos2(x, kick), egui::pos2(x, kick - 8.0), egui::pos2(x, snare)]);
    assert_eq!(sequence(&h, clip).0.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(38, 960)]);
}

#[test]
fn select_all_takes_the_notes_of_every_clip_shown() {
    let (mut h, clip) = harness();
    with_others(&mut h, clip);
    let at = roll(&h).center();
    h.hover_at(at);
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::CTRL, egui::Key::A);
    h.run_steps(4);
    assert_eq!(h.state().engine.session().edit.selected_clips.len(), 3, "the clips stay open together");
    assert_eq!(h.state().midi.selected, [0, 1, 2, 3]);
    h.get_by_role_and_label(Role::Button, "Transpose up a semitone").click();
    h.run_steps(3);
    let s = h.state().engine.session();
    let first = |id: ClipId| match s.find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.notes[0].pitch,
        _ => 0,
    };
    assert_eq!(s.edit.selected_clips.iter().map(|id| first(*id)).collect::<Vec<_>>(), [61, 56, 56]);
}

#[test]
fn the_mute_tool_and_its_key_mute_notes_and_let_them_play_again() {
    let (mut h, clip) = harness();
    let muted = |h: &Harness<'_, SoundApp>| sequence(h, clip).0.iter().map(soundcraft_midi::is_muted).collect::<Vec<_>>();
    tool(&mut h, "mute");
    let at = on_note(&h, 64, 2100.0);
    click(&mut h, at);
    assert_eq!(muted(&h), [false, false, true, false]);
    click(&mut h, at);
    assert_eq!(muted(&h), [false; 4]);
    h.state_mut().midi.selected = vec![0, 1];
    h.hover_at(at);
    h.key_press_modifiers(Modifiers::SHIFT, egui::Key::M);
    h.run_steps(3);
    assert_eq!((muted(&h), h.state().midi.selected.clone()), (vec![true, true, false, false], vec![0, 1]));
}
