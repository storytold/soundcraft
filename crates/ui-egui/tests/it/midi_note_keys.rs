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
