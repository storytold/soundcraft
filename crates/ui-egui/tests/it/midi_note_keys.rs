//! The note-editing keys of the MIDI Editor act on the selected notes and leave the clips alone.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::{Clip, ClipContent, ClipId};
use soundcraft_ui_egui::{Services, SoundApp};

/// The Keys track's MIDI clip in the editor with its first two notes selected.
fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.show_midi_editor = true;
    app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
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

fn send(h: &mut Harness<'_, SoundApp>, event: Event) {
    h.input_mut().events.push(event);
    h.step();
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key, modifiers: Modifiers) {
    h.input_mut().events.push(Event::ModifiersChanged(modifiers));
    send(h, Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    send(h, Event::ModifiersChanged(Modifiers::NONE));
}

/// The edited clip, and how many clips its track holds.
fn clip(h: &Harness<'_, SoundApp>) -> (Clip, usize) {
    let app = h.state();
    let id: ClipId = app.midi.clip.unwrap();
    let s = app.engine.session();
    let (track, clip) = s.find_clip(id).unwrap();
    (clip.clone(), s.track(track).unwrap().clips().len())
}

fn notes(clip: &Clip) -> &[soundcraft_midi::Note] {
    match &clip.content {
        ClipContent::Midi { sequence } => &sequence.notes,
        _ => panic!("not MIDI"),
    }
}

#[test]
fn duplicate_copies_the_selected_notes_not_the_clip() {
    let mut h = harness();
    let (before, clips) = clip(&h);
    press(&mut h, Key::D, Modifiers::COMMAND);
    let (after, clips_after) = clip(&h);
    assert_eq!(clips_after, clips);
    assert_eq!(notes(&after).len(), notes(&before).len() + 2);
}

#[test]
fn cut_removes_the_selected_notes_and_leaves_the_clip() {
    // The desktop reports Cut as its own event, other hosts as a key press.
    for cut in [true, false] {
        let mut h = harness();
        let (before, clips) = clip(&h);
        if cut {
            send(&mut h, Event::Cut);
        } else {
            press(&mut h, Key::X, Modifiers::COMMAND);
        }
        let (after, clips_after) = clip(&h);
        assert_eq!(clips_after, clips, "event: {cut}");
        assert_eq!(notes(&after).len(), notes(&before).len() - 2, "event: {cut}");
        assert_eq!(h.state().engine.note_clipboard.notes.len(), 2, "event: {cut}");
    }
}

/// Undo removes the duplicates the selection named. A cut after it must take nothing, not the
/// notes that moved into the duplicates' indices.
#[test]
fn a_cut_after_undoing_a_duplicate_takes_no_other_note() {
    let mut h = harness();
    let (before, _) = clip(&h);
    press(&mut h, Key::D, Modifiers::COMMAND);
    press(&mut h, Key::Z, Modifiers::COMMAND);
    assert_eq!(notes(&clip(&h).0), notes(&before), "the duplicate is undone");
    press(&mut h, Key::X, Modifiers::COMMAND);
    assert_eq!(notes(&clip(&h).0), notes(&before), "the cut took notes the selection never showed");
}

/// A paste by an agent or another caller of the command moves the notes behind it: the selection stays on its notes.
#[test]
fn a_paste_from_outside_the_roll_keeps_the_selection_on_its_notes() {
    let mut h = harness();
    let last = notes(&clip(&h).0).len() - 1;
    let id = clip(&h).0.id.0;
    let app = h.state_mut();
    app.midi.selected = vec![last];
    app.run("midi.notes_copy", json!({"clip": id, "indices": [0]})).unwrap();
    let selected = notes(&clip(&h).0)[last];
    h.state_mut().run("midi.notes_paste", json!({"clip": id, "at_ticks": 7})).unwrap();
    let now: Vec<_> = h.state().midi.selected.iter().map(|&i| notes(&clip(&h).0)[i]).collect();
    assert_eq!(now, [selected]);
}

/// On a Mac, Cmd+Ctrl+D is Fade to Start, not Duplicate.
#[test]
fn the_mac_fade_chord_duplicates_no_note() {
    let mut h = harness();
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let before = notes(&clip(&h).0).len();
    let command = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    press(&mut h, Key::D, command);
    assert_eq!(notes(&clip(&h).0).len(), before + 2, "Cmd+D duplicates");
    press(&mut h, Key::D, Modifiers { ctrl: true, ..command });
    assert_eq!(notes(&clip(&h).0).len(), before + 2, "Cmd+Ctrl+D duplicated the notes");
}

#[test]
fn alt_right_lengthens_and_plus_nudges_the_selected_notes_only() {
    let mut h = harness();
    let (before, _) = clip(&h);
    press(&mut h, Key::ArrowRight, Modifiers::ALT);
    let (longer, _) = clip(&h);
    assert!(notes(&longer)[0].length > notes(&before)[0].length);
    assert_eq!(notes(&longer)[0].start, notes(&before)[0].start);
    press(&mut h, Key::Equals, Modifiers::NONE);
    let (nudged, _) = clip(&h);
    assert_eq!(nudged.start, before.start, "the clip stays put");
    let first = h.state().midi.selected[0];
    assert!(notes(&nudged)[first].start > notes(&before)[0].start);
}

#[test]
fn alt_shift_arrows_move_a_notes_start_and_keep_its_end() {
    let mut h = harness();
    let end = |c: &Clip, i: usize| notes(c)[i].start + notes(c)[i].length;
    let (before, _) = clip(&h);
    press(&mut h, Key::ArrowRight, Modifiers::ALT | Modifiers::SHIFT);
    let (later, _) = clip(&h);
    let first = h.state().midi.selected[0];
    assert!(notes(&later)[first].start > notes(&before)[0].start);
    assert_eq!(end(&later, first), end(&before, 0));
    press(&mut h, Key::ArrowLeft, Modifiers::ALT | Modifiers::SHIFT);
    let (back, _) = clip(&h);
    assert_eq!(notes(&back), notes(&before));
}

#[test]
fn right_clicking_the_roll_opens_the_note_menu() {
    let mut h = harness();
    // A point inside the piano roll.
    let body = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
    let pos = body.center();
    send(&mut h, Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        send(&mut h, Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.step();
    h.step();
    h.get_by_label_contains("Paste Here");
}

#[test]
fn shift_f10_opens_the_note_menu_from_the_keyboard() {
    let mut h = harness();
    press(&mut h, Key::F10, Modifiers::SHIFT);
    h.step();
    h.step();
    h.get_by_label_contains("Duplicate");
}

/// The piano roll, as the editor last drew it.
fn roll(h: &Harness<'_, SoundApp>) -> egui::Rect {
    h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-midi-roll"))).unwrap()
}

#[test]
fn copying_notes_leaves_the_system_clipboard_alone_and_paste_still_works() {
    let mut h = harness();
    let (before, _) = clip(&h);
    for key in [Key::C, Key::X] {
        // Looked at on the very frame of the key.
        send(&mut h, Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
        assert!(!h.output().platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(_))), "{key:?}");
    }
    let at = roll(&h).center();
    send(&mut h, Event::PointerMoved(at));
    press(&mut h, Key::V, Modifiers::COMMAND);
    assert_eq!(notes(&clip(&h).0).len(), notes(&before).len(), "the two cut notes are back");
}

#[test]
fn notes_duplicated_past_the_clips_end_are_said() {
    let mut h = harness();
    let last = notes(&clip(&h).0).len() - 1;
    // From the first note to the last: a copy of that span starts at or past the clip's end.
    h.state_mut().midi.selected = vec![0, last];
    press(&mut h, Key::D, Modifiers::COMMAND);
    assert!(h.state().ui.status.contains("past the clip's end"), "{}", h.state().ui.status);
}

#[test]
fn an_arrow_and_an_action_key_in_one_frame_both_count() {
    let mut h = harness();
    let at = roll(&h).center();
    send(&mut h, Event::PointerMoved(at));
    let (before, _) = clip(&h);
    let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    h.input_mut().events.push(key(Key::ArrowRight, Modifiers::NONE));
    send(&mut h, key(Key::D, Modifiers::COMMAND));
    h.run_steps(2);
    let (after, _) = clip(&h);
    assert_eq!(notes(&after).len(), notes(&before).len() + 2, "duplicated");
    let missing = notes(&before).iter().filter(|n| !notes(&after).contains(n)).count();
    assert!(missing > 0, "and moved first");
}

#[test]
fn a_range_started_at_the_clips_end_keeps_the_editor_on_the_clip() {
    let mut h = harness();
    let (edited, _) = clip(&h);
    let s = h.state().engine.session();
    let track = s.find_clip(edited.id).unwrap().0;
    let start = edited.end();
    // A clip right after the edited one.
    h.state_mut().run("edit.select", json!({"clips": [edited.id.0]})).unwrap();
    let mut next = edited.clone();
    next.id = ClipId(edited.id.0 + 100_000);
    next.start = start;
    h.state_mut().engine.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips.push(next);
    h.run_steps(3);
    assert_eq!(h.state().midi.clip, Some(edited.id));
    let r = roll(&h);
    send(&mut h, Event::PointerMoved(egui::pos2(r.max.x, r.center().y)));
    press(&mut h, Key::I, Modifiers::NONE);
    h.run_steps(3);
    assert_eq!(h.state().midi.clip, Some(edited.id));
}

#[test]
fn a_focused_clip_grip_moves_its_end_by_the_arrow_keys() {
    let mut h = harness();
    let (before, _) = clip(&h);
    h.get_by_role_and_label(egui::accesskit::Role::Slider, "Clip End").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowLeft, Modifiers::NONE);
    h.run_steps(2);
    let shorter = clip(&h).0;
    assert!(shorter.end() < before.end() && shorter.start == before.start);
    press(&mut h, Key::ArrowRight, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(clip(&h).0.end(), before.end(), "the grip keeps the keyboard, and one step goes back");
    assert_eq!(notes(&clip(&h).0), notes(&before), "no note moved");
}

/// Notes stay selected when an audio clip is selected in the Edit window. The editor then has no clip, so + is Nudge.
#[test]
fn plus_nudges_an_audio_clip_after_notes_were_selected() {
    let mut h = harness();
    let kick = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    h.state_mut().run("edit.select", json!({"clips": [kick.0]})).unwrap();
    h.run_steps(2);
    let before = h.state().engine.session().find_clip(kick).unwrap().1.start;
    press(&mut h, Key::Equals, Modifiers::NONE);
    let after = h.state().engine.session().find_clip(kick).unwrap().1.start;
    assert!(after > before, "+ did not nudge the selected audio clip");
}

/// I, O, then I and O again further right: the second range starts at the second I.
#[test]
fn i_and_o_mark_a_second_range_after_the_first() {
    fn mark(h: &mut Harness<'_, SoundApp>, key: Key, part: f32) {
        let r = roll(h);
        send(h, Event::PointerMoved(egui::pos2(r.min.x + r.width() * part, r.center().y)));
        press(h, key, Modifiers::NONE);
        send(h, Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    }
    let mut h = harness();
    mark(&mut h, Key::I, 0.1);
    mark(&mut h, Key::O, 0.3);
    let first = h.state().engine.session().edit.selection;
    assert!(first.start < first.end, "the first range is there");
    mark(&mut h, Key::I, 0.6);
    let from = h.state().engine.session().edit.selection.start;
    assert!(from > first.end, "the second I is past the first range");
    mark(&mut h, Key::O, 0.8);
    let second = h.state().engine.session().edit.selection;
    assert_eq!(second.start, from, "the second range does not start where I was pressed");
    assert!(second.end > second.start);
}

/// On a Mac, Cmd+Ctrl+X is Cut Clip Gain, not Cut.
#[test]
fn the_mac_clip_gain_chord_cuts_no_note() {
    let mut h = harness();
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let before = notes(&clip(&h).0).len();
    press(&mut h, Key::X, Modifiers { mac_cmd: true, command: true, ctrl: true, ..Modifiers::NONE });
    assert_eq!(notes(&clip(&h).0).len(), before, "Cmd+Ctrl+X cut the selected notes");
}
