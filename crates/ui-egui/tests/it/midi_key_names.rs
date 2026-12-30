//! Names on the MIDI Editor's piano keys: given from the keys' menu, shown on the key and on the Step Sequencer's row.
use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Rect, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

fn harness() -> AppHarness {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Drums", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Drums", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.ui.show_midi_editor = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

/// The piano keys: their accessible name, their place and whether they have the focus.
fn keys(h: &AppHarness) -> (String, Rect, bool) {
    let mut buttons = h.query_all_by_role(Role::Button);
    let keys = buttons.find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Piano keys"))).expect("the piano keys");
    (keys.accesskit_node().label().unwrap_or_default(), keys.rect(), keys.is_focused())
}

/// Where `text` is painted on the piano keys.
fn painted(h: &AppHarness, text: &str) -> Option<Rect> {
    let column = keys(h).1;
    h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()).filter(|r| column.contains_rect(*r)),
        _ => None,
    })
}

fn press(h: &mut AppHarness, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// Types `name` into the open dialog for the key `note` and presses Enter.
fn type_name(h: &mut AppHarness, note: &str, name: &str) {
    assert!(h.get_by_role_and_label(Role::TextInput, &format!("Name for {note}")).is_focused(), "ready to type");
    h.event(Event::Text(name.into()));
    h.run_steps(1);
    press(h, Modifiers::NONE, Key::Enter);
}

#[test]
fn a_key_named_from_its_menu_shows_the_name_on_the_key_and_on_its_step_row() {
    let mut h = harness();
    let (_, plain, _) = keys(&h);
    // Not the key the editor starts on, middle C.
    let (key, note) = (48, soundcraft_midi::note_name(48));
    // Its row is whole in view.
    h.state_mut().run("ui.midi_view", json!({"top_pitch": 64})).unwrap();
    h.run_steps(2);
    let pos = painted(&h, &note).expect("a C has its note on it").center();
    let menu = |h: &mut AppHarness| {
        h.event(Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(2);
        }
    };
    menu(&mut h);
    assert!(h.state().engine.journal.iter().all(|(id, _)| id != "midi.audition"), "a right-click doesn't play the key");
    h.get_by_label(&format!("Name {note}…")).click();
    h.run_steps(3);
    type_name(&mut h, &note, "Shaker");
    let (name, named, focused) = keys(&h);
    assert!(name.starts_with(&format!("Piano keys, Shaker ({note}):")), "{name}");
    assert!(!focused, "after a click, Space still plays");
    assert!(named.width() > plain.width(), "the names have room");
    let on_the_key = painted(&h, "Shaker").is_some_and(|name| name.y_range().contains(pos.y));
    assert!(on_the_key, "painted on the key that was clicked");

    let clip = h.state().midi.clip.expect("the edited clip");
    h.state_mut().run("midi.step_set", json!({"clip": clip, "pitch": key, "step": 0, "on": true})).unwrap();
    h.state_mut().run("midi.editor_view", json!({"view": "step_grid"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label(&format!("Shaker ({note}), step 1")).is_some(), "the Step Sequencer's row");
    // C1's row is in view.
    let (long, c1) = ("Shaker with both hands, near the edge", soundcraft_midi::note_name(36));
    h.state_mut().run("midi.key_names", json!({"track": "Drums", "names": {"36": long}})).unwrap();
    h.run_steps(2);
    let row = h.get_by_label(&format!("{long} ({c1}), step 1")).rect().center().y;
    let note_there = h.output().shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => {
            let place = t.visual_bounding_rect();
            let uncut = !t.galley.elided && s.clip_rect.contains_rect(place);
            uncut && place.y_range().contains(row) && t.galley.text().ends_with(&format!("({c1})"))
        }
        _ => false,
    });
    assert!(note_there, "a long name leaves its note whole");
    h.get_by_role_and_label(Role::Button, "Randomize").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, &format!("Randomize {long} ({c1})")).is_some(), "the menu of the row");
    press(&mut h, Modifiers::NONE, Key::Escape);
    h.state_mut().run("midi.key_names", json!({"track": "Drums", "names": {"36": null}})).unwrap();
    h.state_mut().run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    h.run_steps(3);

    menu(&mut h);
    h.get_by_label(&format!("Clear Name of {note}")).click();
    h.run_steps(3);
    assert_eq!(keys(&h).1, plain, "no names, no room for them");
}

#[test]
fn the_keyboard_names_the_chosen_key_and_keeps_its_place() {
    let mut h = harness();
    let node = h.query_all_by_role(Role::Button).find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Piano keys"))).unwrap();
    node.focus();
    h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::SHIFT, Key::F10);
    press(&mut h, Modifiers::NONE, Key::Enter);
    let note = soundcraft_midi::note_name(61);
    type_name(&mut h, &note, "Shaker");
    let (name, _, focused) = keys(&h);
    assert!(name.starts_with(&format!("Piano keys, Shaker ({note}):")), "a semitone over middle C: {name}");
    assert!(focused, "the keys have the focus again");
    press(&mut h, Modifiers::SHIFT, Key::F10);
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::NONE, Key::Enter);
    let (name, _, focused) = keys(&h);
    assert!(name.starts_with(&format!("Piano keys, {note}:")), "cleared: {name}");
    assert!(focused, "and again");
    for _ in 0..6 {
        press(&mut h, Modifiers::SHIFT, Key::ArrowUp);
    }
    let (name, column, _) = keys(&h);
    assert!(name.starts_with(&format!("Piano keys, {}:", soundcraft_midi::note_name(127))), "{name}");
    let ink = soundcraft_ui_egui::theme::Tokens::current().text;
    let mut rings = h.output().shapes.iter().filter_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.stroke.color == ink && column.contains_rect(r.rect) => Some((s.clip_rect, r.visual_bounding_rect())),
        _ => None,
    });
    let (clip, ring) = rings.next().expect("a ring on the chosen key");
    assert!(ring.min.y <= column.min.y, "on the top key");
    assert!(clip.contains_rect(ring) && ring.min.x > column.min.x, "whole, and off the panel's border");
}
