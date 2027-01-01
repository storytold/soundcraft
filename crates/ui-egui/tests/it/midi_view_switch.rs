//! The MIDI Editor's header holds a view switch: Piano roll, Step Sequencer and Fretboard as radio
//! buttons, all available. Choosing one by keyboard shows it and keeps the focus on the switch, and
//! a refused choice in the header is announced each time.
use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::cmd::{MidiEditorView, fret_pitch};
use soundcraft_model::{ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

const PIANO: &str = "Piano roll";
const STEPS: &str = "Step Sequencer";
const FRETS: &str = "Fretboard";

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn the_switch_shows_three_views_all_available() {
    let h = harness();
    let piano = h.get_by_role_and_label(Role::RadioButton, PIANO);
    assert_eq!(piano.accesskit_node().toggled(), Some(Toggled::True));
    assert!(!piano.accesskit_node().is_disabled());
    for name in [STEPS, FRETS] {
        let view = h.get_by_role_and_label(Role::RadioButton, name);
        assert_eq!(view.accesskit_node().toggled(), Some(Toggled::False));
        assert!(!view.accesskit_node().is_disabled(), "the {name} is available");
    }
}

#[test]
fn arrows_walk_the_switch_and_space_shows_each_view() {
    let mut h = harness();
    h.get_by_role_and_label(Role::RadioButton, PIANO).focus();
    h.run_steps(2);
    for (key, name, view) in [
        (Key::ArrowRight, STEPS, MidiEditorView::StepGrid),
        (Key::ArrowRight, FRETS, MidiEditorView::Fretboard),
        (Key::ArrowLeft, STEPS, MidiEditorView::StepGrid),
        (Key::ArrowLeft, PIANO, MidiEditorView::PianoRoll),
    ] {
        press(&mut h, key);
        assert!(h.get_by_role_and_label(Role::RadioButton, name).accesskit_node().is_focused(), "{key:?} moves to {name}");
        press(&mut h, Key::Space);
        assert_eq!(MidiEditorView::current(h.state().engine.session()), view, "Space chooses {name}");
        let chosen = h.get_by_role_and_label(Role::RadioButton, name);
        assert_eq!(chosen.accesskit_node().toggled(), Some(Toggled::True));
        assert!(chosen.accesskit_node().is_focused(), "{name} keeps the focus, so the arrows go on from it");
    }
    assert!(!h.state().is_playing(), "Space on the switch chooses a view, it does not play");
}

/// Erase has nothing to do on the neck, so choosing it there is the header's refused choice.
#[test]
fn a_refused_choice_is_announced_every_time() {
    let mut h = harness();
    h.state_mut().run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    h.run_steps(2);
    h.get_by_role_and_label(Role::RadioButton, "Erase").focus();
    h.run_steps(2);
    let before = h.state().engine.session().edit.values.clone();
    press(&mut h, Key::Space);
    assert_eq!(h.state().engine.session().edit.values, before, "a refused choice changes nothing");
    let said: Vec<String> =
        h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(said.iter().any(|w| w.contains("Erase")), "the refusal is announced through a live region: {said:?}");
    let values: Vec<String> =
        h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().value()).collect();
    assert!(values.iter().any(|w| w.contains("Erase")), "and as its value, which some screen readers speak: {values:?}");
    // The same refusal again is a new live node, so a screen reader speaks it again.
    let first = live_node(&h);
    press(&mut h, Key::Space);
    assert_ne!(live_node(&h), first, "a repeated refusal gets a node of its own");
}

/// The id of the editor's live-region node.
fn live_node(h: &Harness<'_, SoundApp>) -> String {
    let node = h.query_all_by_role(Role::Label).find(|n| n.accesskit_node().live() == Live::Polite).expect("the editor's live region");
    format!("{:?}", node.accesskit_node().id())
}

/// The pitch and start of each note of `clip`, in order.
fn notes(h: &Harness<'_, SoundApp>, clip: u64) -> Vec<(u8, i64)> {
    match h.state().engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| (n.pitch, n.start)).collect(),
        _ => Vec::new(),
    }
}

/// Shows the view named `name` with its button in the header.
fn show(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.get_by_role_and_label(Role::RadioButton, name).click();
    h.run_steps(3);
}

/// The button for `fret` on string 6. Its label says "written" when the clip has a note there.
fn fret<'a>(h: &'a Harness<'_, SoundApp>, fret: u8) -> egui_kittest::Node<'a> {
    let (end, more) = (format!("fret {fret}"), format!("fret {fret},"));
    h.query_all_by_role(Role::Button)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.contains("string 6 ") && (l.ends_with(&end) || l.contains(&more))))
        .unwrap_or_else(|| panic!("no fret {fret} on string 6"))
}

fn written(node: &egui_kittest::Node<'_>) -> bool {
    node.accesskit_node().label().is_some_and(|l| l.contains("written"))
}

/// The step grid's cell for `step` in the row of `pitch`. A row can name a drum before its note.
fn cell<'a>(h: &'a Harness<'_, SoundApp>, pitch: u8, step: usize) -> egui_kittest::Node<'a> {
    let end = format!("({}), step {step}", soundcraft_midi::note_name(pitch));
    h.query_all_by_role(Role::Cell).find(|n| n.accesskit_node().label().is_some_and(|l| l.ends_with(&end))).unwrap_or_else(|| panic!("no cell {end}"))
}

/// The three views are three ways to look at one clip: a note written in one is there in the others, and
/// can be changed there.
#[test]
fn a_note_written_in_one_view_shows_and_changes_in_the_others() {
    let mut h = harness();
    let clip = h.state_mut().run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 192_000})).unwrap()["clip"].as_u64().unwrap();
    h.state_mut().run("edit.select", json!({"clips": [clip]})).unwrap();
    h.state_mut().run("transport.locate", json!({"at": 0})).unwrap();
    h.run_steps(3);

    // The fretboard writes the open string.
    show(&mut h, FRETS);
    assert!(!written(&fret(&h, 0)), "the clip starts empty");
    fret(&h, 0).click();
    h.run_steps(3);
    let open = fret_pitch(6, 0).unwrap();
    assert_eq!(notes(&h, clip), [(open, 0)]);

    // The step grid shows it and adds another on the same row.
    show(&mut h, STEPS);
    assert_eq!(cell(&h, open, 1).accesskit_node().toggled(), Some(Toggled::True), "the fretboard's note");
    assert_eq!(cell(&h, open, 5).accesskit_node().toggled(), Some(Toggled::False));
    // The row can be scrolled out below, behind the velocity lane.
    cell(&h, open, 5).scroll_to_me();
    h.run_steps(3);
    cell(&h, open, 5).click();
    h.run_steps(3);
    let both = notes(&h, clip);
    assert!(both.len() == 2 && both.iter().all(|n| n.0 == open), "{both:?}");

    // The piano roll edits both: up a semitone.
    show(&mut h, PIANO);
    let body = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    h.hover_at(body.center());
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    press(&mut h, Key::ArrowUp);
    let moved: Vec<_> = both.iter().map(|&(pitch, start)| (pitch + 1, start)).collect();
    assert_eq!(notes(&h, clip), moved);

    // And the fretboard shows the change, in the same clip.
    show(&mut h, FRETS);
    assert!(written(&fret(&h, 1)) && !written(&fret(&h, 0)), "the notes are one fret up");
    assert_eq!(soundcraft_ui_egui::midi_editor::target_clip(h.state()), Some(ClipId(clip)));
}
