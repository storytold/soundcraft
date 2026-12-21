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

    /// (start, length) of each note, in clip order.
    fn notes(app: &SoundApp, clip: u64) -> Vec<(i64, i64)> {
        match app.engine.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| (n.start, n.length)).collect(),
            _ => panic!("MIDI clip required"),
        }
    }

    /// The Keys track's new clip in the editor with three notes on three pitches (so no trim is held
    /// back by a neighbour of the same pitch), and a trim held on the middle note's end.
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
        let rows = [(200.0, 40.0), (300.0, 60.0), (400.0, 80.0)];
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
        // The rightmost point on the middle note's row that shows the trim cursor is in its end zone.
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

    /// Holds a trim on the middle note's end, presses `key` `times` part way, releases: the note that
    /// took the trimmed note's place in the clip keeps its length (#2849).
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
        // Twice: one grid step can leave the nudged note level with the next, which keeps the order.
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
}
