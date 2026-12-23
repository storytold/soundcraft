use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp};

/// The Keys track's MIDI clip in the editor with its first two notes selected, the Rename Track dialog open or not.
fn harness(rename: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    if rename {
        app.dialogs.open_rename_track(keys, "Keys");
    }
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..3 {
        h.step();
    }
    h.state_mut().midi.selected = vec![0, 1];
    h
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    // The rename form is on the dialog host, whose edits reach the dialog's values in the pass after the key.
    h.run_steps(2);
}

#[test]
fn deleting_text_in_the_rename_field_keeps_the_selected_notes() {
    for key in [Key::Backspace, Key::Delete] {
        let mut h = harness(true);
        let before = h.state().engine.session().clone();
        press(&mut h, key);
        // The field opens with the old name selected, so the key clears it.
        assert!(matches!(&h.state().dialogs.open, Some(Dialog::RenameTrack { name, .. }) if name.is_empty()), "{key:?}");
        assert!(*h.state().engine.session() == before, "{key:?} edited the session");
    }
}

#[test]
fn deleting_in_the_editor_still_removes_the_selected_notes() {
    for key in [Key::Backspace, Key::Delete] {
        let mut h = harness(false);
        let before = h.state().engine.session().clone();
        press(&mut h, key);
        assert!(*h.state().engine.session() != before, "{key:?} left the notes");
        assert!(h.state().midi.selected.is_empty());
    }
}

/// The Step Sequencer view has no notes to delete: a note selection left from the piano roll does not swallow Delete,
/// which clears the edit selection as it does without the editor.
#[test]
fn delete_over_the_step_sequencer_clears_the_edit_selection_despite_notes_selected_in_the_piano_roll() {
    let mut h = harness(false);
    let count = |h: &Harness<'_, SoundApp>| h.state().engine.session().track_by_name("Keys").unwrap().clips().len();
    let clip = h.state().engine.session().track_by_name("Keys").unwrap().clips()[0].id;
    let clips = count(&h);
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.state_mut().run("midi.editor_view", json!({"view": "step_grid"})).unwrap();
    h.run_steps(3);
    h.state_mut().midi.selected = vec![0, 1];
    press(&mut h, Key::Delete);
    assert_eq!(count(&h), clips - 1, "Delete cleared the selected clip");
}

#[test]
fn windows_legacy_clipboard_chords_do_what_ctrl_x_c_v_do_not_delete_notes() {
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    let shift = Modifiers { shift: true, ..Modifiers::NONE };
    let run = |chords: [(Key, Modifiers); 3]| {
        let mut h = harness(false);
        h.ctx.set_os(egui::os::OperatingSystem::Windows);
        // An edit range over the clip, so Cut and Paste change the session.
        h.state_mut().run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": 48_000 * 600})).unwrap();
        for (key, modifiers) in chords {
            // Released each time: a second Insert press while the first is down is an auto-repeat.
            for pressed in [true, false] {
                h.input_mut().events.push(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
            }
            h.step();
        }
        (h.state().engine.session().clone(), h.state().midi.selected.clone())
    };
    let legacy = run([(Key::Insert, ctrl), (Key::Delete, shift), (Key::Insert, shift)]);
    let standard = run([(Key::C, ctrl), (Key::X, ctrl), (Key::V, ctrl)]);
    let untouched = run([(Key::A, shift); 3]);
    assert!(standard.0 != untouched.0, "Ctrl+X and Ctrl+V edited the session");
    assert!(legacy.0 == standard.0, "Ctrl+Insert, Shift+Delete and Shift+Insert edited the session differently");
    assert_eq!(legacy.1, standard.1, "the note selection");
}

#[test]
fn shift_and_the_arrows_move_the_piano_keys_an_octave_and_the_plain_arrows_a_semitone() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let mut h = harness(false);
    let keys_label = |h: &Harness<'_, SoundApp>| {
        h.query_all_by_role(egui::accesskit::Role::Button)
            .filter_map(|n| n.accesskit_node().label())
            .find(|l| l.starts_with("Piano keys"))
            .expect("the piano keys")
    };
    let key = |h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers| {
        h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        h.run_steps(1);
        h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers });
        h.run_steps(2);
    };
    h.query_all_by_role(egui::accesskit::Role::Button)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Piano keys")))
        .unwrap()
        .focus();
    h.run_steps(2);
    let name = |pitch| format!("Piano keys, {}:", soundcraft_midi::note_name(pitch));
    assert!(keys_label(&h).starts_with(&name(60)), "the keys start on middle C: {}", keys_label(&h));
    key(&mut h, Key::ArrowUp, Modifiers::SHIFT);
    assert!(keys_label(&h).starts_with(&name(72)), "Shift+Up goes up an octave: {}", keys_label(&h));
    key(&mut h, Key::ArrowDown, Modifiers::SHIFT);
    key(&mut h, Key::ArrowDown, Modifiers::SHIFT);
    assert!(keys_label(&h).starts_with(&name(48)), "Shift+Down goes down an octave: {}", keys_label(&h));
    key(&mut h, Key::ArrowUp, Modifiers::NONE);
    assert!(keys_label(&h).starts_with(&name(49)), "Up goes up a semitone: {}", keys_label(&h));
}

/// A click on a piano key is to hear it: the notes selected in the roll keep the keyboard, whether
/// they were selected before the click or after it.
#[test]
fn clicking_a_piano_key_leaves_the_keyboard_to_the_roll_and_the_transport() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let clicked = || {
        let mut h = harness(false);
        let keys = h
            .query_all_by_role(egui::accesskit::Role::Button)
            .find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Piano keys")))
            .expect("the piano keys")
            .rect();
        let at = keys.center();
        h.event(Event::PointerMoved(at));
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            h.run_steps(2);
        }
        assert!(h.state().ui.status.contains("not heard"), "the click reached the keys: with no audio output they say so");
        // Back over the roll, right of the keys.
        h.event(Event::PointerMoved(egui::pos2(keys.right() + 300.0, at.y)));
        h.run_steps(1);
        h.state_mut().midi.selected = vec![0, 1];
        h
    };
    let notes = |h: &Harness<'_, SoundApp>| {
        let id = h.state().midi.clip.expect("the edited clip");
        match &h.state().engine.session().find_clip(id).unwrap().1.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.clone(),
            _ => Vec::new(),
        }
    };
    let mut h = clicked();
    let before = notes(&h);
    press(&mut h, Key::ArrowUp);
    assert_eq!(notes(&h).len(), before.len());
    assert!(notes(&h) != before, "Up transposes the selected notes");
    press(&mut h, Key::Delete);
    assert_eq!(notes(&h).len(), before.len() - 2, "Delete removes them");
    let mut h = clicked();
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "Space starts playback");
}
