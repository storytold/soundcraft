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
use soundcraft_engine::cmd::MidiEditorView;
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
const DRUMS: &str = "Drum Grid";
const STEPS: &str = "Step Sequencer";
const FRETS: &str = "Fretboard";

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn the_switch_shows_four_views_all_available() {
    let h = harness();
    let piano = h.get_by_role_and_label(Role::RadioButton, PIANO);
    assert_eq!(piano.accesskit_node().toggled(), Some(Toggled::True));
    assert!(!piano.accesskit_node().is_disabled());
    for name in [DRUMS, STEPS, FRETS] {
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
        (Key::ArrowRight, DRUMS, MidiEditorView::Drums),
        (Key::ArrowRight, STEPS, MidiEditorView::StepGrid),
        (Key::ArrowRight, FRETS, MidiEditorView::Fretboard),
        (Key::ArrowLeft, STEPS, MidiEditorView::StepGrid),
        (Key::ArrowLeft, DRUMS, MidiEditorView::Drums),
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
