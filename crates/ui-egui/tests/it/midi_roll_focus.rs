//! The MIDI Editor's piano roll by keyboard: a note takes egui's focus, the keys act on it wherever the pointer is, and
//! assistive technology reads the notes and what an edit did to them.
use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_midi::Note;
use soundcraft_ui_egui::{Services, SoundApp};

const STEP: i64 = soundcraft_time::TICKS_PER_QUARTER;

/// An editor on a clip holding a note at each of `pitches`, a beat apart. The pointer is never over the window.
fn harness(pitches: &[u8]) -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 480_000})).unwrap()["clip"].as_u64().unwrap();
    for (i, pitch) in pitches.iter().enumerate() {
        let start = STEP * i64::try_from(i).unwrap();
        app.run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": STEP / 2})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    (h, clip)
}

fn press_with(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        h.event_modifiers(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }, modifiers);
        h.run_steps(2);
    }
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    press_with(h, key, Modifiers::NONE);
}

fn notes(h: &Harness<'_, SoundApp>, clip: u64) -> Vec<Note> {
    match h.state().engine.session().find_clip(soundcraft_model::ClipId(clip)).map(|(_, c)| c.content.clone()) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.notes,
        _ => Vec::new(),
    }
}

/// The published notes: each one's name and whether it is selected.
fn published(h: &Harness<'_, SoundApp>) -> Vec<(String, bool)> {
    h.query_all_by_role(Role::ListBoxOption)
        .map(|n| (n.accesskit_node().label().unwrap_or_default(), n.accesskit_node().is_selected() == Some(true)))
        .filter(|(name, _)| name.contains("velocity"))
        .collect()
}

/// The name of the note that has the focus.
fn focused(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_all_by_role(Role::ListBoxOption).find(|n| n.accesskit_node().is_focused()).and_then(|n| n.accesskit_node().label())
}

/// Reach the roll with Tab alone.
fn tab_to_roll(h: &mut Harness<'_, SoundApp>) {
    for _ in 0..400 {
        press(h, Key::Tab);
        if focused(h).is_some_and(|name| name.contains("velocity")) {
            return;
        }
    }
    panic!("Tab never reached a note");
}

/// Give the current note the focus as assistive technology would.
fn focus_roll(h: &mut Harness<'_, SoundApp>) {
    let first = published(h).first().expect("a published note").0.clone();
    h.get_by_role_and_label(Role::ListBoxOption, &first).focus();
    h.run_steps(2);
    assert!(focused(h).is_some(), "the note took no focus");
}

#[test]
fn tab_reaches_a_note_the_keys_edit_it_and_tab_leaves_it() {
    let (mut h, clip) = harness(&[60, 64, 67]);
    tab_to_roll(&mut h);
    let before = notes(&h, clip);
    assert!(published(&h).iter().all(|(_, selected)| !selected), "reaching the roll selects nothing");
    press_with(&mut h, Key::ArrowRight, Modifiers::COMMAND);
    press(&mut h, Key::ArrowUp);
    let after = notes(&h, clip);
    assert_eq!(after[1].pitch, before[1].pitch + 1, "Up transposes the second note");
    assert_eq!((after[0], after[2]), (before[0], before[2]), "and no other");
    assert!(focused(&h).unwrap().starts_with(&soundcraft_midi::note_name(after[1].pitch)), "the focus names the note's new pitch");
    press(&mut h, Key::Tab);
    assert!(focused(&h).is_none(), "the roll is no keyboard trap");
}

/// Keys that arrive one a frame, as a held arrow sends them, never take the focus out while it goes from note to note.
#[test]
fn a_held_arrow_keeps_the_focus_in_the_roll() {
    let (mut h, clip) = harness(&[60, 72, 64, 67]);
    focus_roll(&mut h);
    let mut key = |key, modifiers| {
        // `event_modifiers` would put frames without a key between these.
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: true, modifiers });
        h.step();
        assert!(focused(&h).is_some(), "{key:?} took the focus out of the roll");
    };
    for _ in 0..40 {
        key(Key::ArrowRight, Modifiers::NONE);
    }
    for _ in 0..3 {
        key(Key::ArrowLeft, Modifiers::COMMAND);
        key(Key::ArrowUp, Modifiers::NONE);
    }
    assert_eq!(notes(&h, clip).last().map(|n| n.pitch), Some(60), "the held arrow moved the first note past the others");
}

/// With nothing selected the keys edit the focused note, so it has to stay the same note whatever changes the others.
#[test]
fn the_focus_stays_with_its_note_through_undo_and_outside_edits() {
    let (mut h, clip) = harness(&[60, 72, 64]);
    focus_roll(&mut h);
    let on = |h: &Harness<'_, SoundApp>, pitch: u8, after: &str| {
        let name = focused(h).unwrap_or_default();
        assert!(name.starts_with(&format!("{},", soundcraft_midi::note_name(pitch))), "after {after} the focus is on {name}");
    };
    // A note added before it.
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 40, "start_ticks": 0, "length_ticks": STEP / 4})).unwrap();
    h.run_steps(2);
    on(&h, 60, "an added note");
    // It moved past the others, and Undo brought it back.
    let at = notes(&h, clip).iter().position(|n| n.pitch == 60).unwrap();
    h.state_mut().run("midi.notes_move", json!({"clip": clip, "indices": [at], "ticks": STEP * 5, "semitones": 1})).unwrap();
    h.run_steps(2);
    on(&h, 61, "a move");
    press_with(&mut h, Key::Z, Modifiers::COMMAND);
    on(&h, 60, "Undo");
    h.state_mut().midi.selected.clear();
    press(&mut h, Key::Delete);
    let mut left: Vec<u8> = notes(&h, clip).iter().map(|n| n.pitch).collect();
    left.sort_unstable();
    assert_eq!(left, [40, 64, 72], "Delete took the focused note");
}

#[test]
fn a_held_delete_takes_one_note_and_the_next_one_is_scrolled_to() {
    let (mut h, clip) = harness(&[10, 120, 118]);
    focus_roll(&mut h);
    for _ in 0..5 {
        h.event(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(2);
    let left: Vec<u8> = notes(&h, clip).iter().map(|n| n.pitch).collect();
    assert_eq!(left, [120, 118]);
    focused_note_is_in_view(&h);
}

/// Screen readers find the notes inside their list, and may put the focus on any of them.
#[test]
fn the_notes_are_in_a_list_and_any_of_them_takes_the_focus() {
    let (mut h, clip) = harness(&[60, 64, 67]);
    let list = h.query_all_by_role(Role::ListBox).find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Notes, "))).expect("the list");
    let inside = list.children_recursive().filter(|n| n.accesskit_node().role() == Role::ListBoxOption).count();
    assert_eq!(inside, notes(&h, clip).len(), "the notes are not inside the list");
    let last = published(&h).last().unwrap().0.clone();
    h.get_by_role_and_label(Role::ListBoxOption, &last).focus();
    h.run_steps(2);
    assert_eq!(focused(&h), Some(last));
    press_with(&mut h, Key::Tab, Modifiers::SHIFT);
    assert!(focused(&h).is_none(), "Shift+Tab leaves the roll");
}

/// Moving past a neighbour re-sorts the notes: the focus and the next key stay with the moved note.
#[test]
fn the_focus_follows_a_note_moved_past_another() {
    let (mut h, clip) = harness(&[60, 72]);
    focus_roll(&mut h);
    while notes(&h, clip)[0].pitch == 60 {
        press(&mut h, Key::ArrowRight);
        assert!(focused(&h).unwrap().starts_with(&soundcraft_midi::note_name(60)), "the focus left the moved note");
    }
    press(&mut h, Key::ArrowDown);
    let pitches: Vec<u8> = notes(&h, clip).iter().map(|n| n.pitch).collect();
    assert_eq!(pitches, [72, 59], "Down edits the moved note");
}

/// Of several notes moved past another, the focus stays on the one it was on.
#[test]
fn the_focus_keeps_its_note_among_several_moved_past_another() {
    let (mut h, clip) = harness(&[60, 72, 64]);
    focus_roll(&mut h);
    press_with(&mut h, Key::Home, Modifiers::NONE);
    press_with(&mut h, Key::ArrowRight, Modifiers::COMMAND | Modifiers::SHIFT);
    while notes(&h, clip)[2].pitch == 64 {
        press(&mut h, Key::ArrowRight);
        assert!(focused(&h).unwrap().starts_with(&soundcraft_midi::note_name(72)), "the focus left its note: {:?}", focused(&h));
    }
}

#[test]
fn shift_extends_the_selection_and_delete_leaves_the_focus_on_a_note_left() {
    let (mut h, clip) = harness(&[60, 62, 64, 65]);
    focus_roll(&mut h);
    press_with(&mut h, Key::ArrowRight, Modifiers::COMMAND);
    press_with(&mut h, Key::ArrowRight, Modifiers::COMMAND | Modifiers::SHIFT);
    let selected: Vec<bool> = published(&h).iter().map(|(_, s)| *s).collect();
    assert_eq!(selected, [false, true, true, false], "the second and third notes are selected");
    press(&mut h, Key::Delete);
    let pitches: Vec<u8> = notes(&h, clip).iter().map(|n| n.pitch).collect();
    assert_eq!(pitches, [60, 65]);
    assert!(focused(&h).unwrap().starts_with(&soundcraft_midi::note_name(65)), "the note after the deleted ones has the focus");
    // The last note deleted leaves the roll itself focused, not nothing.
    press_with(&mut h, Key::A, Modifiers::COMMAND);
    press(&mut h, Key::Delete);
    assert!(notes(&h, clip).is_empty());
    assert!(h.query_all_by_role(Role::Canvas).any(|n| n.accesskit_node().is_focused()), "the empty roll has the focus");
}

#[test]
fn an_edit_by_key_is_announced() {
    let (mut h, _) = harness(&[60, 64]);
    focus_roll(&mut h);
    let said = |h: &Harness<'_, SoundApp>| -> Vec<String> {
        h.root().children_recursive().filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect()
    };
    press(&mut h, Key::ArrowUp);
    let name = focused(&h).unwrap();
    assert!(said(&h).contains(&name), "the moved note was not announced: {:?}", said(&h));
}

/// Space plays and Undo works from a focused note, as from a fret or a step.
#[test]
fn space_and_undo_reach_the_session_from_a_focused_note() {
    let (mut h, clip) = harness(&[60, 64]);
    focus_roll(&mut h);
    let before = notes(&h, clip);
    press(&mut h, Key::ArrowUp);
    assert_ne!(notes(&h, clip), before);
    press_with(&mut h, Key::Z, Modifiers::COMMAND);
    assert_eq!(notes(&h, clip), before, "Undo took the move back");
    assert!(focused(&h).is_some(), "the focus stays in the roll");
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "Space plays");
}

/// A note off the rows in view is scrolled to when the focus reaches it.
#[test]
fn a_focused_note_is_scrolled_into_view() {
    let (mut h, _) = harness(&[10, 120]);
    focus_roll(&mut h);
    for key in [Key::End, Key::Home] {
        press(&mut h, key);
        focused_note_is_in_view(&h);
    }
}

fn focused_note_is_in_view(h: &Harness<'_, SoundApp>) {
    let roll = h.query_all_by_role(Role::Canvas).find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("MIDI Editor"))).unwrap().rect();
    let note = h.query_all_by_role(Role::ListBoxOption).find(|n| n.accesskit_node().is_focused()).unwrap().rect();
    assert!(roll.y_range().contains(note.center().y), "the note at {note:?} is outside the roll {roll:?}");
}

/// A long clip publishes a bounded number of notes, and stepping still goes through all of them.
#[test]
fn a_long_clip_publishes_only_the_notes_near_the_current_one() {
    let (mut h, clip) = harness(&[60; 600]);
    let first = published(&h);
    assert!(first.len() < notes(&h, clip).len(), "every note was published");
    focus_roll(&mut h);
    press(&mut h, Key::End);
    assert_ne!(published(&h).last(), first.last(), "the published notes did not follow the focus");
    assert!(published(&h).last().unwrap().1, "the last note is published and selected");
}
