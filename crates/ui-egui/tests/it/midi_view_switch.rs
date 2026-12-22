//! The MIDI Editor's header holds a view switch: Piano roll, Step Sequencer and Fretboard as radio
//! buttons. The fretboard doesn't exist yet, so it says so in its name and reports disabled, and
//! choosing it by keyboard leaves the editor on the view it shows.
use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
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
const FRETS: &str = "Fretboard (not available yet)";

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn the_switch_shows_three_views_with_only_the_fretboard_unavailable() {
    let h = harness();
    let piano = h.get_by_role_and_label(Role::RadioButton, PIANO);
    assert_eq!(piano.accesskit_node().toggled(), Some(Toggled::True));
    assert!(!piano.accesskit_node().is_disabled());
    let steps = h.get_by_role_and_label(Role::RadioButton, STEPS);
    assert_eq!(steps.accesskit_node().toggled(), Some(Toggled::False));
    assert!(!steps.accesskit_node().is_disabled(), "the Step Sequencer is available");
    let frets = h.get_by_role_and_label(Role::RadioButton, FRETS);
    assert_eq!(frets.accesskit_node().toggled(), Some(Toggled::False));
    assert!(frets.accesskit_node().is_disabled(), "the fretboard should report that it is not available");
}

#[test]
fn arrows_walk_the_switch_and_an_unavailable_view_is_refused() {
    let mut h = harness();
    h.get_by_role_and_label(Role::RadioButton, PIANO).focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::RadioButton, PIANO).accesskit_node().is_focused());
    press(&mut h, Key::ArrowRight);
    assert!(h.get_by_role_and_label(Role::RadioButton, STEPS).accesskit_node().is_focused(), "Right moves to the next view");
    press(&mut h, Key::ArrowRight);
    assert!(h.get_by_role_and_label(Role::RadioButton, FRETS).accesskit_node().is_focused(), "and on to the fretboard");
    let before = h.state().engine.session().edit.values.clone();
    press(&mut h, Key::Space);
    assert_eq!(h.state().engine.session().edit.values, before, "choosing an unavailable view changes nothing");
    let said: Vec<String> =
        h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(said.iter().any(|w| w.contains("not available")), "the refusal is announced through a live region: {said:?}");
    let values: Vec<String> =
        h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().value()).collect();
    assert!(values.iter().any(|w| w.contains("not available")), "and as its value, which some screen readers speak: {values:?}");
    // The same refusal again is a new live node, so a screen reader speaks it again.
    let first = live_node(&h);
    press(&mut h, Key::Space);
    assert_ne!(live_node(&h), first, "a repeated refusal gets a node of its own");
    assert_eq!(h.get_by_role_and_label(Role::RadioButton, PIANO).accesskit_node().toggled(), Some(Toggled::True));
}

/// The id of the editor's live-region node.
fn live_node(h: &Harness<'_, SoundApp>) -> String {
    let node = h.query_all_by_role(Role::Label).find(|n| n.accesskit_node().live() == Live::Polite).expect("the editor's live region");
    format!("{:?}", node.accesskit_node().id())
}
