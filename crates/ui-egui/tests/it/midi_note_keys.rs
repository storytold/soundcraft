//! The note-editing keys of the MIDI Editor act on the selected notes and leave the clips alone.

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::{Clip, ClipContent, ClipId};
use soundcraft_ui_egui::dialogs::Dialog;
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

/// Alt+Right lengthens the selected notes and nothing else: it must not also audition the selection's end.
#[test]
fn alt_right_with_notes_selected_lengthens_them_and_starts_no_audition() {
    let auditions = |h: &Harness<'_, SoundApp>| h.state().engine.journal.iter().filter(|(id, _)| id == "transport.audition").count();
    let mut h = harness();
    h.state_mut().run("options.pre_roll", json!({"length": 30})).unwrap();
    h.state_mut().run("edit.select", json!({"start": 400, "end": 600})).unwrap();
    h.state_mut().midi.selected = vec![0, 1];
    let (before, _) = clip(&h);
    press(&mut h, Key::ArrowRight, Modifiers::ALT);
    assert!(notes(&clip(&h).0)[0].length > notes(&before)[0].length, "the notes get longer");
    assert_eq!(auditions(&h), 0, "and no audition starts");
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

/// Preferences and a dialog that does not float leave no widget with the keyboard, yet the notes are behind them.
#[test]
fn note_keys_edit_nothing_behind_a_dialog() {
    for preferences in [true, false] {
        let mut h = harness();
        let before = notes(&clip(&h).0).to_vec();
        if preferences {
            h.state_mut().ui.show_preferences = true;
        } else {
            let id = h.state().engine.session().tracks[0].id;
            h.state_mut().dialogs.open = Some(Dialog::RenameTrack { id, name: "Kick".into() });
        }
        h.run_steps(3);
        h.ctx.memory_mut(|m| m.focused().into_iter().for_each(|id| m.surrender_focus(id)));
        h.step();
        for (key, modifiers) in [
            (Key::ArrowRight, Modifiers::ALT | Modifiers::SHIFT),
            (Key::ArrowRight, Modifiers::ALT),
            (Key::Equals, Modifiers::NONE),
            (Key::D, Modifiers::COMMAND),
            (Key::Delete, Modifiers::NONE),
        ] {
            press(&mut h, key, modifiers);
            assert_eq!(notes(&clip(&h).0), before, "Preferences: {preferences}, {key:?} with {modifiers:?}");
        }
    }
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

/// Opened by either key, the menu has the keyboard on its first enabled item, and gives it back when it closes.
#[test]
fn the_keyboards_note_menu_focuses_its_first_enabled_item() {
    for (key, modifiers) in [(Key::F10, Modifiers::SHIFT), (Key::Menu, Modifiers::NONE)] {
        let mut h = harness();
        let before = notes(&clip(&h).0).len();
        press(&mut h, key, modifiers);
        h.run_steps(3);
        assert!(h.get_by_label_contains("Cut").is_focused(), "{key:?}");
        press(&mut h, Key::Enter, Modifiers::NONE);
        h.run_steps(3);
        assert_eq!(notes(&clip(&h).0).len(), before - 2, "{key:?}: Enter chooses Cut");
        assert!(h.state().dialogs.open.is_none(), "{key:?}: Enter reached the add-marker shortcut");

        // With nothing selected Cut to Delete are off, and Paste Here is the first left on.
        press(&mut h, key, modifiers);
        h.run_steps(3);
        assert!(h.get_by_label_contains("Paste Here").is_focused(), "{key:?}");
        press(&mut h, Key::Escape, Modifiers::NONE);
        h.run_steps(3);
        h.state_mut().midi.selected = vec![0];
        press(&mut h, Key::Delete, Modifiers::NONE);
        assert_eq!(notes(&clip(&h).0).len(), before - 3, "{key:?}: the note keys are back after Escape");
    }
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

/// A window that changes size on the very frame of a key: the key goes by where the roll is now, not where it was. Split
/// with the pointer on the roll is the notes', and off it the clip's; so is Paste.
#[test]
fn a_key_on_the_frame_the_roll_moves_goes_by_its_new_place() {
    let (small, large) = (vec2(1300.0, 800.0), vec2(1600.0, 1000.0));
    let resized = |h: &mut Harness<'_, SoundApp>, size| {
        h.set_size(size);
        h.run_steps(3);
        roll(h)
    };
    for (from, to) in [(small, large), (large, small)] {
        // One place decides for every key: Paste need not go both ways.
        for key in if from == small { [Some(Key::E), Some(Key::V)] } else { [Some(Key::E), None] }.into_iter().flatten() {
            for on_roll in [true, false] {
                let mut h = harness();
                let (new, old) = (resized(&mut h, to), resized(&mut h, from));
                // On the roll in only one of the two sizes, at the height the two share.
                let (inside, outside) = if on_roll { (new, old) } else { (old, new) };
                let y = inside.intersect(outside).center().y;
                let at = [egui::pos2(inside.max.x - 2.0, y), egui::pos2(inside.min.x + 2.0, y), inside.center_bottom(), inside.center_top()]
                    .into_iter()
                    .map(|p| inside.shrink(2.0).clamp(p))
                    .find(|p| !outside.contains(*p))
                    .expect("the roll moved");
                let (before, clips) = clip(&h);
                // The insertion point inside the clip, where the Edit window's Split cuts it.
                let middle = before.start + (before.end() - before.start) / 2;
                h.state_mut().run("edit.select", json!({"clips": [before.id.0]})).unwrap();
                h.state_mut().run("edit.copy", json!({})).unwrap();
                h.state_mut().run("midi.notes_copy", json!({"clip": before.id.0, "indices": [0]})).unwrap();
                h.state_mut().run("edit.select", json!({"tracks": ["Keys"], "start": middle, "end": middle})).unwrap();
                h.run_steps(2);
                // A long note under the pointer, wherever that is on the roll.
                h.state_mut().run("midi.notes_set", json!({"clip": before.id.0, "indices": [0], "length_ticks": 1_000_000})).unwrap();
                h.state_mut().midi.selected = vec![0];
                send(&mut h, Event::PointerMoved(at));
                let count = notes(&clip(&h).0).len();
                let undo = h.state().engine.undo_history();
                h.set_size(to);
                press(&mut h, key, Modifiers::COMMAND);
                let case = format!("{key:?} from {from:?} to {to:?}, on the roll: {on_roll}");
                let steps = h.state().engine.undo_history();
                assert_ne!(steps, undo, "{case}: something happened");
                let edited = h.state().engine.session().find_clip(before.id).map(|(_, c)| notes(c).len());
                if on_roll {
                    assert_eq!((clip(&h).1, edited), (clips, Some(count + 1)), "{case}: the notes only");
                } else {
                    assert_ne!(edited, Some(count + 1), "{case}: not the notes");
                    assert!(key != Key::E || clip(&h).1 == clips + 1, "{case}: the clip is cut");
                }
            }
        }
    }
}

/// An Edit command given other keys works on the selected notes by those, as it did by its own, and its own do nothing.
#[test]
fn keys_given_to_an_edit_command_work_on_the_notes() {
    let commands = [
        (Key::X, "edit.cut"),
        (Key::C, "edit.copy"),
        (Key::V, "edit.paste"),
        (Key::D, "edit.duplicate"),
        (Key::E, "edit.separate"),
        (Key::H, "edit.heal"),
    ];
    for (own, command) in commands {
        // The clip selected, and in it two long notes that overlap on one pitch. One is copied, and the pointer is on the roll.
        let after = |given: bool, key: Option<(Modifiers, Key)>| {
            let mut h = harness();
            let id = clip(&h).0.id.0;
            // As after a click on the clip in the Edit window.
            h.state_mut().run("edit.select", json!({"clips": [id]})).unwrap();
            h.run_steps(2);
            let app = h.state_mut();
            app.run("midi.notes_copy", json!({"clip": id, "indices": [0]})).unwrap();
            app.run("midi.notes_set", json!({"clip": id, "indices": [0], "length_ticks": 1_000_000})).unwrap();
            let copy = app.run("midi.notes_duplicate", json!({"clip": id, "indices": [0], "ticks": 10})).unwrap()["indices"][0].as_u64().unwrap();
            app.midi.selected = vec![0, copy as usize];
            if given {
                app.run("ui.shortcut", json!({"command": command, "shortcut": "Cmd+Alt+K"})).unwrap();
            }
            let at = roll(&h).center();
            send(&mut h, Event::PointerMoved(at));
            if let Some((modifiers, key)) = key {
                press(&mut h, key, modifiers);
            }
            (clip(&h), h.state().engine.note_clipboard.notes.clone())
        };
        let before = after(true, None);
        let by_default = after(false, Some((Modifiers::COMMAND, own)));
        assert_ne!(by_default, before, "{command} does something to the notes");
        assert_eq!(after(true, Some((Modifiers { alt: true, ..Modifiers::COMMAND }, Key::K))), by_default, "{command} by the keys it was given");
        assert_eq!(after(true, Some((Modifiers::COMMAND, own))), before, "{command} by the keys it no longer has");
    }
}

fn button(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

/// Escape reaches the grip whichever widget has the focus, also when the button comes up in the same frame.
#[test]
fn escape_drops_a_clip_grip_drag() {
    for focus in ["none", "tab", "as is"] {
        for (escape, together) in [(false, false), (true, false), (true, true)] {
            let mut h = harness();
            let (before, _) = clip(&h);
            let grip = h.get_by_role_and_label(egui::accesskit::Role::Slider, "Clip End").rect().center();
            send(&mut h, Event::PointerMoved(grip));
            send(&mut h, button(grip, true));
            for step in 1..=10 {
                send(&mut h, Event::PointerMoved(grip - vec2(step as f32 * 20.0, 0.0)));
            }
            match focus {
                "tab" => h.get_by_role_and_label(egui::accesskit::Role::Tab, "MIDI Editor").focus(),
                "none" => h.ctx.memory_mut(|m| m.focused().into_iter().for_each(|id| m.surrender_focus(id))),
                _ => {}
            }
            h.step();
            assert!(h.state().midi.edge_drag.is_some(), "the drag under test is held");
            let release = button(grip - vec2(200.0, 0.0), false);
            if escape {
                h.input_mut().events.push(Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
                if !together {
                    h.step();
                }
            }
            send(&mut h, release);
            h.step();
            assert_eq!(clip(&h).0.end() == before.end(), escape, "focus: {focus}, escape: {escape}, with the release: {together}");
        }
    }
}

/// While the panel's tab has the focus the framework takes Escape, so egui never sees it.
#[test]
fn escape_closes_note_properties_with_the_tab_focused() {
    let mut h = harness();
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().ui.output_window = Some(track);
    press(&mut h, Key::F10, Modifiers::SHIFT);
    h.run_steps(2);
    h.get_by_label("Note Properties").click();
    h.run_steps(2);
    assert!(h.state().midi.properties.is_some());
    h.get_by_role_and_label(egui::accesskit::Role::Tab, "MIDI Editor").focus();
    h.step();
    press(&mut h, Key::Escape, Modifiers::NONE);
    assert!(h.state().midi.properties.is_none(), "Escape closes Note Properties");
    assert!(h.state().ui.output_window.is_some(), "and only that");
    send(&mut h, Event::Key { key: Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    press(&mut h, Key::Escape, Modifiers::NONE);
    assert!(h.state().ui.output_window.is_none(), "the next one is the floating window's");
}

/// One Escape closes Note Properties and discards pending changes while one of its Craft number fields has focus,
/// without also closing a floating window behind it.
#[test]
fn escape_closes_note_properties_from_velocity_and_discards_changes() {
    let mut h = harness();
    let track = h.state().engine.session().tracks[0].id;
    h.state_mut().ui.output_window = Some(track);
    let velocity_before = notes(&clip(&h).0)[0].velocity;
    press(&mut h, Key::F10, Modifiers::SHIFT);
    h.run_steps(2);
    h.get_by_label("Note Properties").click();
    h.run_steps(2);
    assert!(h.state().midi.properties.is_some());
    h.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Velocity").focus();
    h.run_steps(3);
    h.event(Event::Text("42".into()));
    h.run_steps(2);
    press(&mut h, Key::Escape, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.state().midi.properties.is_none(), "Escape closes Note Properties from Velocity");
    assert_eq!(notes(&clip(&h).0)[0].velocity, velocity_before, "pending changes are discarded");
    assert!(h.state().ui.output_window.is_some(), "a floating window behind it stays open");
    send(&mut h, Event::Key { key: Key::Escape, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    press(&mut h, Key::Escape, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.state().ui.output_window.is_none(), "the next Escape closes the floating window");
}

#[test]
fn delete_during_a_held_note_trim_changes_no_other_note() {
    let mut h = harness();
    let (edited, _) = clip(&h);
    h.state_mut().run("midi.editor_tool", json!({"tool": "select"})).unwrap();
    h.state_mut().run("edit.tool", json!({"tool": "grabber"})).unwrap();
    h.run_steps(2);
    let s = h.state().engine.session();
    let ticks = |at| s.tempo.samples_to_ticks(at, s.sample_rate);
    let length = (ticks(edited.end()) - ticks(edited.start)) as f32;
    let r = roll(&h);
    // A note's end is known across the roll; the resize cursor finds its row, if that is in view.
    let ends = notes(&edited).iter().map(|n| r.min.x + (n.start + n.length) as f32 * r.width() / length - 1.0);
    let from = ends
        .flat_map(|x| (r.min.y as i32..r.max.y as i32).step_by(4).map(move |y| egui::pos2(x, y as f32)))
        .find(|p| {
            send(&mut h, Event::PointerMoved(*p));
            h.output().platform_output.cursor_icon == egui::CursorIcon::ResizeHorizontal
        })
        .expect("a note's end is on the roll");
    send(&mut h, button(from, true));
    for step in 1..=10 {
        send(&mut h, Event::PointerMoved(from + vec2(step as f32 * 10.0, 0.0)));
    }
    let held = h.state().midi.drag.as_ref().filter(|d| d.trim.is_some()).map(|d| d.index).expect("a trim is held");
    h.state_mut().midi.selected = vec![held];
    let before = notes(&clip(&h).0).to_vec();
    press(&mut h, Key::Delete, Modifiers::NONE);
    send(&mut h, button(from + vec2(100.0, 0.0), false));
    h.step();
    let after = notes(&clip(&h).0).to_vec();
    let others: Vec<_> = before.iter().enumerate().filter(|(i, _)| *i != held).map(|(_, n)| *n).collect();
    assert!(others.iter().all(|n| after.contains(n)), "a note that was not dragged changed");
    assert_eq!(after.len(), before.len(), "and Delete waits for the drag to end");
}

/// The keys that wait to see whether the pointer is over the roll run a command they were given at once: with the pointer
/// over the roll as well as elsewhere.
#[test]
fn a_changed_shortcut_runs_with_the_pointer_over_the_roll() {
    for (keys, key, mods) in
        [("I", Key::I, Modifiers::NONE), ("O", Key::O, Modifiers::NONE), ("Cmd+E", Key::E, Modifiers::COMMAND), ("Cmd+V", Key::V, Modifiers::COMMAND)]
    {
        for over in [false, true] {
            let mut h = harness();
            let id = clip(&h).0.id.0;
            // Paste is the roll's only with notes copied.
            h.state_mut().run("midi.notes_copy", json!({"clip": id, "indices": [0]})).unwrap();
            h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": keys})).unwrap();
            let r = roll(&h);
            let at = if over { r.center() } else { r.left_top() - vec2(20.0, 20.0) };
            send(&mut h, Event::PointerMoved(at));
            press(&mut h, key, mods);
            h.run_steps(2);
            assert!(h.state().ui.show_shortcuts, "{keys} runs its command, pointer over the roll: {over}");
        }
    }
}

/// Each key the roll acts on by itself, given to a command: the command runs, and the notes and their selection stay.
#[test]
fn a_key_given_to_a_command_leaves_the_notes_alone() {
    let (none, cmd, alt) = (Modifiers::NONE, Modifiers::COMMAND, Modifiers::ALT);
    for (keys, key, mods) in [
        ("Cmd+V", Key::V, cmd),
        ("Cmd+X", Key::X, cmd),
        ("Cmd+D", Key::D, cmd),
        ("Cmd+A", Key::A, cmd),
        ("Up", Key::ArrowUp, none),
        ("Alt+Left", Key::ArrowLeft, alt),
        ("Alt+Shift+Left", Key::ArrowLeft, Modifiers { shift: true, ..alt }),
        ("Plus", Key::Plus, none),
        ("Delete", Key::Delete, none),
    ] {
        let mut h = harness();
        let id = clip(&h).0.id.0;
        h.state_mut().run("midi.notes_copy", json!({"clip": id, "indices": [0]})).unwrap();
        h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": keys})).unwrap();
        let at = roll(&h).center();
        send(&mut h, Event::PointerMoved(at));
        let (before, selected) = (notes(&clip(&h).0).to_vec(), h.state().midi.selected.clone());
        press(&mut h, key, mods);
        h.run_steps(2);
        assert!(h.state().ui.show_shortcuts, "{keys} runs its command");
        assert_eq!(notes(&clip(&h).0), before, "{keys} changed notes");
        assert_eq!(h.state().midi.selected, selected, "{keys} changed which notes are selected");
    }
}

/// Cmd+A is Select All's: with that shortcut taken away it selects no notes either.
#[test]
fn select_all_without_its_shortcut_selects_no_notes() {
    let mut h = harness();
    let at = roll(&h).center();
    send(&mut h, Event::PointerMoved(at));
    for (cleared, selects) in [(false, notes(&clip(&h).0).len()), (true, 0)] {
        if cleared {
            h.state_mut().run("ui.shortcut", json!({"command": "edit.select_all", "shortcut": null})).unwrap();
        }
        h.state_mut().midi.selected.clear();
        press(&mut h, Key::A, Modifiers::COMMAND);
        assert_eq!(h.state().midi.selected.len(), selects, "shortcut taken away: {cleared}");
    }
}

/// Delete given to Clear, which it does for the notes anyway: the selected notes go, and the clip stays.
#[test]
fn delete_given_to_clear_still_deletes_the_notes() {
    let mut h = harness();
    h.state_mut().run("ui.shortcut", json!({"command": "edit.clear", "shortcut": "Delete"})).unwrap();
    let (before, clips) = clip(&h);
    press(&mut h, Key::Delete, Modifiers::NONE);
    let (after, clips_after) = clip(&h);
    assert_eq!(clips_after, clips);
    assert_eq!(notes(&after).len(), notes(&before).len() - 2);
}

/// A quick Shift+Up can let go of Shift before the frame ends: it is still Shift+Up, also with Up given to a command.
#[test]
fn a_shift_let_go_in_the_same_frame_still_counts() {
    for given in [false, true] {
        let mut h = harness();
        if given {
            h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Up"})).unwrap();
        }
        let at = roll(&h).center();
        send(&mut h, Event::PointerMoved(at));
        let selected = |h: &Harness<'_, SoundApp>| -> Vec<_> { h.state().midi.selected.iter().map(|&i| notes(&clip(h).0)[i].pitch).collect() };
        let before = selected(&h);
        h.input_mut().events.push(Event::ModifiersChanged(Modifiers::SHIFT));
        h.input_mut().events.push(Event::Key { key: Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::SHIFT });
        send(&mut h, Event::ModifiersChanged(Modifiers::NONE));
        h.run_steps(2);
        let octave: Vec<_> = before.iter().map(|p| p + 12).collect();
        assert_eq!(selected(&h), octave, "Up given to a command: {given}");
        assert!(!h.state().ui.show_shortcuts);
    }
}

/// The browser reports Cmd+X as a Cut event besides the key press: given to a command, neither cuts the notes.
#[test]
fn a_cut_event_of_keys_given_to_a_command_leaves_the_notes_alone() {
    let mut h = harness();
    h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Cmd+X"})).unwrap();
    let (before, _) = clip(&h);
    h.input_mut().events.push(Event::Cut);
    press(&mut h, Key::X, Modifiers::COMMAND);
    assert!(h.state().ui.show_shortcuts, "the command runs");
    assert_eq!(notes(&clip(&h).0), notes(&before));
}

/// Arrows and Tab walk through every enabled row of the Shift+F10 note menu, across rows both with
/// and without shortcut text, and Enter activates whichever row is focused.
#[test]
fn the_arrows_and_tab_go_through_the_keyboards_note_menu() {
    let mut h = harness();
    let before = notes(&clip(&h).0).len();
    press(&mut h, Key::F10, Modifiers::SHIFT);
    h.run_steps(3);
    assert!(h.get_by_label_contains("Cut").is_focused(), "menu opens on Cut");

    press(&mut h, Key::ArrowDown, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label_contains("Copy").is_focused(), "ArrowDown moves Cut -> Copy");

    press(&mut h, Key::ArrowDown, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label_contains("Duplicate").is_focused(), "ArrowDown skips disabled Paste Here -> Duplicate");

    press(&mut h, Key::Tab, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label("Delete").is_focused(), "Tab moves Duplicate (shortcut) -> Delete (no shortcut)");

    press(&mut h, Key::Tab, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label_contains("Split Here").is_focused(), "Tab moves Delete (no shortcut) -> Split Here (shortcut)");

    press(&mut h, Key::ArrowDown, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label("Split on Grid").is_focused(), "ArrowDown moves Split Here -> Split on Grid");

    press(&mut h, Key::ArrowUp, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label_contains("Split Here").is_focused(), "ArrowUp moves Split on Grid -> Split Here");

    press(&mut h, Key::ArrowUp, Modifiers::NONE);
    h.run_steps(2);
    assert!(h.get_by_label("Delete").is_focused(), "ArrowUp moves Split Here -> Delete");

    press(&mut h, Key::Tab, Modifiers::SHIFT);
    h.run_steps(2);
    assert!(h.get_by_label_contains("Duplicate").is_focused(), "Shift+Tab moves Delete -> Duplicate");

    press(&mut h, Key::Enter, Modifiers::NONE);
    h.run_steps(3);
    assert_eq!(notes(&clip(&h).0).len(), before + 2, "Enter activates the focused shortcut row (Duplicate)");
    assert!(h.query_by_label_contains("Duplicate").is_none(), "Duplicate closed the menu");

    // Reopen and verify Enter also activates a non-shortcut row reached by keys.
    press(&mut h, Key::F10, Modifiers::SHIFT);
    h.run_steps(3);
    assert!(h.get_by_label_contains("Cut").is_focused());
    for (key, mods) in [(Key::ArrowDown, Modifiers::NONE), (Key::ArrowDown, Modifiers::NONE), (Key::Tab, Modifiers::NONE)] {
        press(&mut h, key, mods);
        h.run_steps(2);
    }
    assert!(h.get_by_label("Delete").is_focused(), "reached Delete by keyboard");
    press(&mut h, Key::Enter, Modifiers::NONE);
    h.run_steps(3);
    assert_eq!(notes(&clip(&h).0).len(), before, "Enter activates the focused non-shortcut row (Delete)");
    assert!(h.query_by_label("Delete").is_none(), "Delete closed the menu");
}
