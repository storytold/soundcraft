//! The MIDI Editor's Fretboard view writes the note a fret plays into the clip at the insertion
//! point. By keyboard, the arrows move egui's focus across strings and frets and Enter writes the
//! focused fret, which is announced; a click on a fret writes it too.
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
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 192_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("transport.locate", json!({"at": 0})).unwrap();
    app.run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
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
    let at = format!("fret {fret}");
    h.query_all_by_role(Role::Button)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains(&tag) && l.ends_with(&at)))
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
