//! The MIDI Editor's Fretboard view writes the note a fret plays into the clip at the insertion
//! point. By keyboard, the arrows move egui's focus across strings and frets and Enter writes the
//! focused fret, which is announced; a click on a fret writes it too. Notes already in the clip are
//! marked on the neck, and a narrow panel scrolls the neck to the focused fret.
use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::cmd::fret_pitch;
use soundcraft_ui_egui::{Services, SoundApp};

/// The demo with an empty MIDI clip on Keys at the session start, the insertion point at its
/// start, and the editor on the Fretboard view.
fn harness() -> (Harness<'static, SoundApp>, u64) {
    harness_sized(1600.0)
}

fn harness_sized(width: f32) -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 192_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("transport.locate", json!({"at": 0})).unwrap();
    app.run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    (h, clip)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// The pitches in `clip`, in order.
fn pitches(h: &Harness<'_, SoundApp>, clip: u64) -> Vec<u8> {
    let notes = h.state().engine.session().find_clip(soundcraft_model::ClipId(clip)).map(|(_, c)| c.content.clone());
    match notes {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| n.pitch).collect(),
        _ => Vec::new(),
    }
}

/// The label of the fret button that has the focus.
fn focused_fret(h: &Harness<'_, SoundApp>) -> String {
    h.query_all_by_role(Role::Button).find(|n| n.accesskit_node().is_focused()).and_then(|n| n.accesskit_node().label()).expect("a focused fret")
}

fn fret_button<'a>(h: &'a Harness<'_, SoundApp>, string: u8, fret: u8) -> egui_kittest::Node<'a> {
    let tag = format!("string {string} ");
    let (end, more) = (format!("fret {fret}"), format!("fret {fret},"));
    h.query_all_by_role(Role::Button)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains(&tag) && (l.ends_with(&end) || l.contains(&more))))
        .unwrap_or_else(|| panic!("no button for string {string}, fret {fret}"))
}

#[test]
fn arrows_move_the_focus_along_the_neck_and_enter_writes_the_fret() {
    let (mut h, clip) = harness();
    fret_button(&h, 1, 0).focus();
    h.run_steps(2);
    assert!(focused_fret(&h).contains("string 1 "), "the cursor starts on string 1: {}", focused_fret(&h));
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::ArrowRight);
    let focused = focused_fret(&h);
    assert!(focused.contains("string 2 ") && focused.ends_with("fret 2"), "Down and Right twice reach string 2, fret 2: {focused}");
    assert!(pitches(&h, clip).is_empty(), "moving writes nothing");
    press(&mut h, Key::Enter);
    assert_eq!(pitches(&h, clip), [fret_pitch(2, 2).unwrap()], "Enter writes the focused fret's note");
    let said: Vec<String> =
        h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(said.iter().any(|w| w.starts_with("Wrote") && w.contains("fret 2")), "the written note is announced: {said:?}");
    // The focus stays on the fret, so Enter again writes the next note after it.
    press(&mut h, Key::Enter);
    assert_eq!(pitches(&h, clip).len(), 2, "a second Enter writes again, at the moved insertion point");
}

#[test]
fn a_click_on_a_fret_writes_its_note() {
    let (mut h, clip) = harness();
    fret_button(&h, 6, 3).click();
    h.run_steps(3);
    assert_eq!(pitches(&h, clip), [fret_pitch(6, 3).unwrap()]);
}

/// A clicked fret keeps the focus, but Space stays Play/Stop and Undo and Redo work, as from a step
/// of the Step Sequencer; Enter writes the focused fret.
#[test]
fn after_a_click_on_a_fret_space_plays_and_undo_takes_the_note_back() {
    let (mut h, clip) = harness();
    fret_button(&h, 2, 3).click();
    // The very next frame already gives Space to Play/Stop.
    h.run_steps(1);
    assert_eq!(pitches(&h, clip).len(), 1, "the click writes the note");
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "Space starts playback");
    press(&mut h, Key::Space);
    assert!(!h.state().is_playing(), "and stops it");
    assert_eq!(pitches(&h, clip).len(), 1, "and writes nothing");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert!(pitches(&h, clip).is_empty(), "Undo takes the note back");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(pitches(&h, clip).len(), 1, "Redo brings it again");
    assert!(focused_fret(&h).contains("string 2 "), "the fret keeps the focus: {}", focused_fret(&h));
    press(&mut h, Key::Enter);
    assert_eq!(pitches(&h, clip).len(), 2, "Enter writes the focused fret");
}

#[test]
fn written_notes_are_named_on_the_frets_that_play_them() {
    let (mut h, clip) = harness();
    assert!(!fret_button(&h, 2, 2).accesskit_node().label().unwrap_or_default().contains("written"));
    h.state_mut().run("midi.fret_write", json!({"clip": clip, "string": 2, "fret": 2})).unwrap();
    // A note added some other way shows at the lowest fret that plays it: E3 is string 4, fret 2.
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": fret_pitch(4, 2).unwrap(), "start_ticks": 1920})).unwrap();
    h.run_steps(3);
    let label = |h: &Harness<'_, SoundApp>, s, f| fret_button(h, s, f).accesskit_node().label().unwrap_or_default();
    assert!(label(&h, 4, 2).contains("written"), "{}", label(&h, 4, 2));
    assert!(!label(&h, 5, 7).contains("written"), "the same pitch elsewhere on the neck isn't marked: {}", label(&h, 5, 7));
    assert!(!label(&h, 1, 0).contains("written"), "nor is a fret with no note");
    // Both notes are in the clip, but only the first sits just before the insertion point.
    let first = label(&h, 2, 2);
    assert!(first.contains("written") && first.contains("near the insertion point"), "{first}");
    assert!(!label(&h, 4, 2).contains("near"), "the later note isn't near the insertion point: {}", label(&h, 4, 2));
    let keyboard = h.query_all_by_role(Role::Label).filter_map(|n| n.accesskit_node().label()).find(|l| l.starts_with("Keyboard"));
    assert!(keyboard.as_deref().is_some_and(|k| k.contains("written") && k.contains("E3")), "the keyboard names the written notes: {keyboard:?}");
}

#[test]
fn a_narrow_panel_scrolls_the_focused_fret_into_view() {
    let width = 1000.0;
    let (mut h, _) = harness_sized(width);
    assert!(fret_button(&h, 1, 24).rect().min.x > width, "the high frets start out of view");
    fret_button(&h, 1, 0).focus();
    h.run_steps(2);
    press(&mut h, Key::End);
    h.run_steps(4);
    let r = fret_button(&h, 1, 24).rect();
    assert!(focused_fret(&h).ends_with("fret 24"), "End goes to the last fret: {}", focused_fret(&h));
    assert!(r.min.x >= 0.0 && r.max.x <= width, "and the neck scrolls it into view: {r:?}");
}

#[test]
fn a_written_fret_keeps_the_piano_rolls_selection_on_the_same_note() {
    let (mut h, clip) = harness();
    let later = fret_pitch(4, 2).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": fret_pitch(5, 0).unwrap(), "start_ticks": 480})).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": later, "start_ticks": 960})).unwrap();
    // The piano roll opens the clip and selects the later note.
    h.state_mut().run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().midi.clip, Some(soundcraft_model::ClipId(clip)));
    h.state_mut().midi.selected = vec![1];
    h.state_mut().run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    h.run_steps(3);
    // A fret written at the clip start goes in before both notes.
    fret_button(&h, 6, 3).click();
    h.run_steps(3);
    assert_eq!(pitches(&h, clip).len(), 3);
    let selected = h.state().midi.selected.clone();
    assert_eq!(selected.len(), 1, "the selection survives the write: {selected:?}");
    assert_eq!(pitches(&h, clip)[selected[0]], later, "and still names the note that was selected");
    // A write refused for an insertion point past the clip leaves the selection alone.
    h.state_mut().run("transport.locate", json!({"at": 10_000_000})).unwrap();
    h.run_steps(2);
    fret_button(&h, 6, 3).click();
    h.run_steps(3);
    assert_eq!(pitches(&h, clip).len(), 3, "nothing was written");
    assert_eq!(h.state().midi.selected, selected);
    // A write from the control channel, which runs the command without the panel, carries the
    // selection over too.
    h.state_mut().run("midi.fret_write", json!({"clip": clip, "string": 6, "fret": 0, "start_ticks": 0})).unwrap();
    let selected = h.state().midi.selected.clone();
    assert_eq!(pitches(&h, clip).len(), 4);
    assert_eq!(selected.len(), 1, "the selection survives a control write: {selected:?}");
    assert_eq!(pitches(&h, clip)[selected[0]], later, "and still names the note that was selected");
}

/// Whether the fret's button says a note is written there.
fn written(h: &Harness<'_, SoundApp>, string: u8, fret: u8) -> bool {
    fret_button(h, string, fret).accesskit_node().label().unwrap_or_default().contains("written")
}

/// What the editor said last through its live region.
fn said(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn erase_does_not_write_a_fret_and_shows_as_unavailable_on_the_neck() {
    let (mut h, clip) = harness();
    // Erase chosen in the piano roll, then the Fretboard view.
    h.state_mut().run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    h.state_mut().run("midi.editor_tool", json!({"tool": "erase"})).unwrap();
    h.state_mut().run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::RadioButton, "Erase").accesskit_node().is_disabled(), "Erase is shown unavailable on the neck");
    assert!(!h.get_by_role_and_label(Role::RadioButton, "Draw").accesskit_node().is_disabled(), "Draw works on the neck");
    fret_button(&h, 6, 3).click();
    h.run_steps(3);
    assert!(pitches(&h, clip).is_empty(), "a click with Erase writes nothing");
    assert!(said(&h).iter().any(|w| w.contains("Erase")), "and says why: {:?}", said(&h));
    // Choosing Draw makes the neck write again.
    h.get_by_role_and_label(Role::RadioButton, "Draw").click();
    h.run_steps(3);
    fret_button(&h, 6, 3).click();
    h.run_steps(3);
    assert_eq!(pitches(&h, clip), [fret_pitch(6, 3).unwrap()]);
}

#[test]
fn an_undone_fret_note_forgets_its_string() {
    let (mut h, clip) = harness();
    // E4 on string 2, fret 5, where the open high E plays it too.
    let e4 = fret_pitch(2, 5).unwrap();
    assert_eq!(fret_pitch(1, 0), Some(e4));
    fret_button(&h, 2, 5).click();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "the note shows on the string it was written on");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    // The same pitch at the same tick, added in the piano roll's way.
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": e4, "start_ticks": 0})).unwrap();
    h.run_steps(3);
    assert!(!written(&h, 2, 5), "the undone note's string is forgotten");
    assert!(written(&h, 1, 0), "the new note shows at the lowest fret that plays it");
}

#[test]
fn redo_brings_back_a_fret_note_on_its_string() {
    let (mut h, _) = harness();
    fret_button(&h, 2, 5).click();
    h.run_steps(3);
    assert!(written(&h, 2, 5));
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(!written(&h, 2, 5) && !written(&h, 1, 0), "undone");
    h.state_mut().run("edit.redo", json!({})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "the note Redo brings back is on the string it was written on");
    assert!(!written(&h, 1, 0), "not at the lowest fret that plays it");
}

#[test]
fn a_fret_note_keeps_its_string_when_its_velocity_or_length_is_edited() {
    let (mut h, clip) = harness();
    fret_button(&h, 2, 5).click();
    h.run_steps(3);
    assert!(written(&h, 2, 5));
    h.state_mut().run("midi.note_edit", json!({"clip": clip, "index": 0, "velocity": 40})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "a softer note is still on its string");
    h.state_mut().run("midi.note_edit", json!({"clip": clip, "index": 0, "length_ticks": 1920})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "and a longer one");
    assert!(!written(&h, 1, 0));
}

#[test]
fn two_equal_fret_notes_keep_their_own_strings_when_one_is_undone() {
    let (mut h, _) = harness();
    let at_start = |h: &mut Harness<'_, SoundApp>| {
        h.state_mut().engine.session_mut().edit.selection = soundcraft_time::Range::point(0);
        h.run_steps(2);
    };
    // The same E4 at the same tick, twice: on string 2 fret 5, then on the open high E.
    at_start(&mut h);
    fret_button(&h, 2, 5).click();
    h.run_steps(3);
    at_start(&mut h);
    fret_button(&h, 1, 0).click();
    h.run_steps(3);
    assert!(written(&h, 2, 5) && written(&h, 1, 0), "each shows on its own string");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "the note that stays keeps its string");
    assert!(!written(&h, 1, 0), "and does not take the undone one's");
    h.state_mut().run("edit.redo", json!({})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5) && written(&h, 1, 0), "Redo brings both back on their strings");
}

#[test]
fn a_note_that_sorts_ahead_of_a_fret_note_leaves_it_on_its_string() {
    let (mut h, clip) = harness();
    // E4 on string 2, fret 5, then the same pitch at the same tick that sorts before it (a shorter
    // note), written on the open high E and then added without a string.
    h.state_mut().run("midi.fret_write", json!({"clip": clip, "string": 2, "fret": 5, "start_ticks": 0, "length_ticks": 480})).unwrap();
    h.state_mut().run("midi.fret_write", json!({"clip": clip, "string": 1, "fret": 0, "start_ticks": 0, "length_ticks": 240})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "the first note stays on its string");
    assert!(written(&h, 1, 0), "the second is on its own");
    let pitch = fret_pitch(1, 0).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": 0, "length_ticks": 120})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5) && written(&h, 1, 0), "a note added another way, ahead of both, takes neither string");
}

#[test]
fn near_the_insertion_point_reaches_back_a_bar_of_the_meter() {
    let (mut h, clip) = harness();
    let pitch = fret_pitch(6, 3).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": 0, "length_ticks": 240})).unwrap();
    let near_in = |h: &mut Harness<'_, SoundApp>, beats: u32| {
        h.state_mut().engine.session_mut().tempo = soundcraft_time::TempoMap::new(120.0, beats, 4).unwrap();
        // Three and a half quarter notes after the note starts: inside a 4/4 bar, past a 3/4 one.
        let at = {
            let s = h.state().engine.session();
            s.tempo.tick_to_samples(soundcraft_time::TICKS_PER_QUARTER * 7 / 2, s.sample_rate)
        };
        // The insertion point (the clip is selected in the harness, so a locate would not move it).
        h.state_mut().engine.session_mut().edit.selection = soundcraft_time::Range::point(at);
        h.run_steps(3);
        fret_button(h, 6, 3).accesskit_node().label().unwrap_or_default().contains("near the insertion point")
    };
    assert!(near_in(&mut h, 4), "a note started within the last 4/4 bar is near");
    assert!(!near_in(&mut h, 3), "the same note is more than a 3/4 bar back");
}

#[test]
fn a_fret_written_through_automation_is_marked_on_its_string() {
    let (mut h, clip) = harness();
    // E4 is string 2, fret 5, and also the open high E, where a note written some other way shows.
    assert_eq!(fret_pitch(2, 5), fret_pitch(1, 0));
    h.state_mut().run("midi.fret_write", json!({"clip": clip, "string": 2, "fret": 5})).unwrap();
    h.run_steps(3);
    assert!(written(&h, 2, 5), "the neck marks the string the command named");
    assert!(!written(&h, 1, 0), "not the open string that plays the same note");
}

#[test]
fn a_short_editor_scrolls_the_fretboard_to_its_status_line() {
    // The editor at its smallest, floating, and a little wider: at one of these widths, with most fonts, the line wraps
    // for one of the frets that pass under the pointer and not for the next.
    for width in (420..=480).step_by(5) {
        short_editor_scrolls_to_its_status_line(width);
    }
}

fn short_editor_scrolls_to_its_status_line(width: u32) {
    let (mut h, _) = harness();
    h.state_mut().run("ui.dock", json!({"operation": "float", "panel": "midi", "rect": [100, 100, width, 260]})).unwrap();
    h.run_steps(4);
    let editor = h.get_by_role_and_label(Role::TabPanel, "MIDI Editor").rect();
    let status = |h: &Harness<'_, SoundApp>| {
        h.query_all_by_role(Role::Label)
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("writes at")))
            .map(|n| n.rect())
            .expect("the status line")
    };
    let before = status(&h);
    assert!(before.bottom() > editor.bottom(), "the status line starts below a short editor: {before:?} in {editor:?}");
    // The wheel over the neck scrolls the body down to it.
    h.hover_at(fret_button(&h, 1, 1).rect().center());
    for _ in 0..10 {
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, -3.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(1);
    }
    h.run_steps(10);
    let after = status(&h);
    assert!(editor.contains_rect(after), "the status line scrolls into an editor {width} wide: {after:?} in {editor:?}");
}

#[test]
fn a_short_editor_scrolls_the_body_up_to_a_fret_focused_above_it() {
    let (mut h, _) = harness();
    // The editor at its smallest, floating, with the focus on string 2.
    h.state_mut().run("ui.dock", json!({"operation": "float", "panel": "midi", "rect": [100, 100, 420, 260]})).unwrap();
    h.run_steps(4);
    fret_button(&h, 1, 0).focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowDown);
    assert!(focused_fret(&h).contains("string 2 "), "Down reaches string 2: {}", focused_fret(&h));
    // The body's own scroll bar runs down its side: the body shows from its top.
    let body_top = |h: &Harness<'_, SoundApp>| {
        // The editor's own bars only: it floats over the Edit window, which has one too.
        let editor = h.get_by_role_and_label(Role::TabPanel, "MIDI Editor").rect();
        let bars = h.query_all_by_role(Role::ScrollBar).map(|n| n.rect());
        bars.filter(|r| r.height() > r.width() && editor.contains_rect(*r)).map(|r| r.top()).fold(f32::MIN, f32::max)
    };
    // The wheel scrolls the body down, so string 1 goes above it.
    h.hover_at(fret_button(&h, 2, 1).rect().center());
    for _ in 0..10 {
        h.event(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, -3.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(1);
    }
    h.run_steps(10);
    let before = fret_button(&h, 1, 0).rect();
    assert!(before.bottom() <= body_top(&h), "string 1 starts above the scrolled body: {before:?}, body from {}", body_top(&h));
    press(&mut h, Key::ArrowUp);
    h.run_steps(10);
    assert!(focused_fret(&h).contains("string 1 "), "Up moves the focus to string 1: {}", focused_fret(&h));
    let after = fret_button(&h, 1, 0).rect();
    let editor = h.get_by_role_and_label(Role::TabPanel, "MIDI Editor").rect();
    assert!(
        after.top() >= body_top(&h) && editor.contains_rect(after),
        "and the body scrolls it back into view: {after:?}, body from {} in {editor:?}",
        body_top(&h)
    );
}
