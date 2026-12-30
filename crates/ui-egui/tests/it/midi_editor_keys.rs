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

mod during_a_trim {
    use egui::{CursorIcon, Event, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
    use serde_json::json;
    use soundcraft_model::{ClipContent, ClipId};
    use soundcraft_ui_egui::{Services, SoundApp};

    fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) -> CursorIcon {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        out.textures_delta.clear();
        out.platform_output.cursor_icon
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
    }

    fn notes(app: &SoundApp, clip: u64) -> Vec<(i64, i64)> {
        match app.engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| (n.start, n.length)).collect(),
            _ => panic!("MIDI clip required"),
        }
    }

    fn holding_a_trim() -> (egui::Context, SoundApp, u64, Pos2) {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.ui.show_midi_editor = true;
        let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
        app.run("edit.select", json!({"clips": [clip]})).unwrap();
        app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
        app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        for _ in 0..6 {
            frame(&ctx, &mut app, vec![]);
        }
        let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap();
        // Below the header and the toolbar's row, which sits under the header when the editor is too narrow for it.
        let rows = [(200.0, 120.0), (300.0, 140.0), (400.0, 160.0)];
        for (x, y) in rows {
            let at = pos2(body.left() + x, body.top() + y);
            frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
            frame(&ctx, &mut app, vec![button(at, true)]);
            frame(&ctx, &mut app, vec![button(at, false)]);
        }
        assert_eq!(notes(&app, clip).len(), 3, "Draw adds a note per click");
        app.run("midi.editor_tool", json!({"tool": "select"})).unwrap();
        app.midi.selected.clear();
        frame(&ctx, &mut app, vec![]);
        let y = body.top() + rows[1].1;
        let end = (0..200)
            .map(|dx| pos2(body.left() + rows[1].0 + dx as f32, y))
            .filter(|&p| frame(&ctx, &mut app, vec![Event::PointerMoved(p)]) == CursorIcon::ResizeHorizontal)
            .last()
            .expect("the middle note has a trim zone");
        frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
        frame(&ctx, &mut app, vec![button(end, true)]);
        for step in 1..=8 {
            frame(&ctx, &mut app, vec![Event::PointerMoved(end + vec2(step as f32 * 10.0, 0.0))]);
        }
        assert!(app.midi.drag.as_ref().is_some_and(|d| d.trim.is_some() && d.index == 1), "a trim on the middle note is held");
        (ctx, app, clip, end + vec2(80.0, 0.0))
    }

    fn press(ctx: &egui::Context, app: &mut SoundApp, key: Key, times: usize) {
        for pressed in [true, false].repeat(times) {
            frame(ctx, app, vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }]);
        }
    }

    fn trim_with(key: Key, times: usize) {
        let (ctx, mut app, clip, at) = holding_a_trim();
        let before = notes(&app, clip);
        press(&ctx, &mut app, key, times);
        frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
        frame(&ctx, &mut app, vec![button(at, false)]);
        frame(&ctx, &mut app, vec![]);
        let after = notes(&app, clip);
        for (i, n) in before.iter().enumerate() {
            if i == 1 {
                continue;
            }
            let kept = after.iter().any(|a| a == n);
            assert!(kept, "{key:?}: note {n:?} changed; before {before:?}, after {after:?}");
        }
    }

    #[test]
    fn delete_while_trimming_changes_no_other_note() {
        trim_with(Key::Delete, 1);
    }

    #[test]
    fn an_arrow_nudge_while_trimming_changes_no_other_note() {
        trim_with(Key::ArrowRight, 2);
    }

    #[test]
    fn a_trim_released_while_the_editor_is_hidden_leaves_delete_working() {
        let (ctx, mut app, clip, at) = holding_a_trim();
        app.run("window.midi_back", json!({})).unwrap();
        frame(&ctx, &mut app, vec![button(at, false)]);
        frame(&ctx, &mut app, vec![]);
        app.ui.show_midi_editor = true;
        frame(&ctx, &mut app, vec![]);
        assert!(app.midi.drag.is_none(), "a drag that ended while the editor was hidden is dropped");
        app.midi.selected = vec![1];
        press(&ctx, &mut app, Key::Delete, 1);
        assert_eq!(notes(&app, clip).len(), 2, "Delete removes the selected note again");
    }

    #[test]
    fn a_selection_box_let_go_over_the_mix_window_takes_no_note_along_later() {
        let (ctx, mut app, clip, at) = holding_a_trim();
        frame(&ctx, &mut app, vec![button(at, false)]);
        let before = notes(&app, clip);
        let body = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-body"))).unwrap().min;
        let drag = |app: &mut SoundApp, from: Pos2, to: Pos2| {
            for event in [Event::PointerMoved(from), button(from, true), Event::PointerMoved(from.lerp(to, 0.5)), Event::PointerMoved(to)] {
                frame(&ctx, app, vec![event]);
            }
        };
        let roll = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-roll"))).unwrap();
        let corner = pos2(body.x + 150.0, roll.bottom() - 10.0);
        drag(&mut app, corner, corner + vec2(100.0, -40.0));
        assert!(app.midi.band.is_some(), "a box is held");
        app.run("window.mix", json!({"value": true})).unwrap();
        frame(&ctx, &mut app, vec![button(corner, false)]);
        app.run("window.edit", json!({"value": true})).unwrap();
        frame(&ctx, &mut app, vec![]);
        let roll = ctx.data(|d| d.get_temp::<Rect>(Id::unique("soundcraft-midi-roll"))).unwrap();
        let ClipContent::Midi { sequence } = &app.engine.session().find_clip(ClipId(clip)).unwrap().1.content else { panic!("MIDI clip required") };
        let (note, view) = (sequence.notes[0], app.midi.view);
        let tick = note.start as f64 + note.length as f64 / 2.0;
        let x = roll.left() + ((tick - view.left_tick) / view.len_ticks as f64) as f32 * roll.width() * view.x_zoom;
        let y = roll.top() + (f32::from(127 - note.pitch) + 0.5) * view.row_h - view.scroll;
        let first = pos2(x, y);
        let to = first + vec2(250.0, 0.0);
        drag(&mut app, first, to);
        assert!(app.midi.drag.as_ref().is_some_and(|d| d.trim.is_none() && d.index == 0), "the first note is held, not its end");
        frame(&ctx, &mut app, vec![button(to, false)]);
        let after = notes(&app, clip);
        assert!(!after.contains(&before[0]), "the note that is dragged moves");
        assert!(before[1..].iter().all(|n| after.contains(n)), "no other note does: {before:?} to {after:?}");
    }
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
