//! Humanize in the MIDI Editor and the MIDI Operations window. The editor's popup: the keyboard
//! opens it with the focus inside, its sliders only preview, Apply changes only the selected notes,
//! announces it and closes the popup, and Escape discards the preview; either way the focus goes
//! back to its button, but only if the keyboard or an assistive technology opened it. Neither
//! place leaves its report in the status line.
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// A MIDI clip of six notes (pitches 60..=65) open in the editor, with notes 1 and 3 selected.
fn harness() -> (Harness<'static, SoundApp>, Value) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Keys", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    for i in 0..6 {
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60 + i, "start_ticks": i * 240, "length_ticks": 120})).unwrap();
    }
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
    h.state_mut().midi.selected = vec![1, 3];
    h.run_steps(2);
    (h, clip)
}

fn notes(h: &mut Harness<'_, SoundApp>, clip: &Value) -> Vec<Value> {
    h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
}

fn by_pitch(notes: &[Value], pitch: u64) -> Value {
    notes.iter().find(|n| n["pitch"] == pitch).cloned().unwrap()
}

/// What the app announced to assistive technology since the last call.
fn announced(h: &Harness<'_, SoundApp>) -> Vec<String> {
    craft_ui::runtime::frame::take_output(&h.ctx).announcements
}

#[test]
fn humanize_by_keyboard_previews_then_changes_only_the_selected_notes() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, &clip);
    let session = h.state().engine.session().clone();

    h.get_by_role_and_label(Role::Button, "Humanize…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Slider, "Velocity").is_focused(), "opening the popup moves the focus into it");
    assert!(h.query_by_label("Humanize 2 selected notes").is_some(), "the popup says what it applies to");

    // Moving a slider only previews.
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    assert_eq!(h.state().ops.humanize_velocity, 11, "the arrow moved the slider");
    assert!(*h.state().engine.session() == session, "the preview changed the session");

    let status = h.state().ui.status.clone();
    announced(&h);
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    assert_eq!(announced(&h), ["Humanized 2 notes."], "Apply announced the change");
    assert_eq!(h.state().ui.status, status, "Apply left a message in the status line, which would outlive the change");
    let after = notes(&mut h, &clip);
    for pitch in [60, 62, 64, 65] {
        assert_eq!(by_pitch(&after, pitch), by_pitch(&before, pitch), "pitch {pitch} was not selected");
    }
    assert!([61, 63].iter().any(|&p| by_pitch(&after, p) != by_pitch(&before, p)), "the selected notes changed");
    let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| after[i]["pitch"].as_u64().unwrap()).collect();
    assert_eq!(selected, [61, 63], "the humanized notes stay selected");
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Apply closed the popup");
    assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "the focus is back on the button");
}

#[test]
fn escape_discards_the_preview() {
    let (mut h, _) = harness();
    let session = h.state().engine.session().clone();
    h.get_by_role_and_label(Role::Button, "Humanize…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Escape closed the popup");
    assert!(*h.state().engine.session() == session, "nothing was applied");
    assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "the focus is back on the button");
}

/// The fretboard draws neither the preview nor which notes are selected, so Humanize isn't offered
/// there, and a popup open in the piano roll closes when the view changes.
#[test]
fn humanize_is_offered_only_in_the_view_that_previews_it() {
    let (mut h, _) = harness();
    h.get_by_role_and_label(Role::Button, "Humanize…").click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_some(), "the piano roll offers it");
    let session = h.state().engine.session().clone();
    h.state_mut().run("midi.editor_view", json!({"view": "fretboard"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Humanize…").is_none(), "the fretboard offers it without a preview");
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "the popup stayed open over the fretboard");
    assert!(!egui::Popup::is_any_open(&h.ctx), "a popup nobody sees would hold back Delete");
    h.state_mut().run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Humanize…").is_some(), "back in the piano roll it is offered again");
    assert!(h.state().engine.session().tracks == session.tracks, "changing the view humanized the notes");
}

/// Opened by an assistive technology's click, which leaves the button unfocused, the popup still
/// takes the focus, and Apply or Escape gives it to the button.
#[test]
fn a_popup_opened_by_assistive_technology_gives_the_focus_back() {
    for close in ["Apply", "Escape"] {
        let (mut h, _) = harness();
        h.get_by_role_and_label(Role::Button, "Humanize…").click_accesskit();
        h.run_steps(3);
        assert!(h.get_by_role_and_label(Role::Slider, "Velocity").is_focused(), "{close}: the popup took the focus");
        if close == "Apply" {
            h.get_by_role_and_label(Role::Button, "Apply").click_accesskit();
        } else {
            h.key_press(Key::Escape);
        }
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "{close}: closed the popup");
        assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "{close}: the focus is back on the button");
    }
}

/// Opened with the mouse, the popup leaves the focus nowhere when it closes, by Apply or by
/// Escape, so Space goes back to the transport instead of reopening it. That holds too when the
/// button still has the focus from closing a popup opened by keyboard.
#[test]
fn space_plays_after_a_popup_opened_by_mouse_closes() {
    for (close, focused) in [("Apply", false), ("Escape", false), ("Apply", true), ("Escape", true)] {
        let (mut h, _) = harness();
        if focused {
            h.get_by_role_and_label(Role::Button, "Humanize…").focus();
            h.run_steps(2);
            h.key_press(Key::Enter);
            h.run_steps(3);
            h.key_press(Key::Escape);
            h.run_steps(3);
            assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "Escape gave the button the focus back");
        }
        let case = if focused { format!("{close}, button focused") } else { close.to_owned() };
        h.get_by_role_and_label(Role::Button, "Humanize…").click();
        h.run_steps(3);
        if close == "Apply" {
            h.get_by_role_and_label(Role::Button, "Apply").click();
        } else {
            h.key_press(Key::Escape);
        }
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "{case}: closed the popup");
        assert!(!h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "{case}: gave the button the focus");
        h.key_press(Key::Space);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "{case}: Space reopened the popup");
        assert!(h.state().engine.transport.playing, "{case}: Space started playback");
    }
}

/// A clip chosen while the popup is open starts with no notes selected before Apply runs, even
/// in the frame that first shows it, so Apply acts on the new clip's notes, not on the old clip's
/// selected indices.
#[test]
fn apply_after_a_clip_change_ignores_the_old_clips_selection() {
    let (mut h, clip) = harness();
    let app = h.state_mut();
    let other = app.run("midi.new_clip", json!({"track": "Keys", "start": 96_000, "end": 192_000})).unwrap()["clip"].clone();
    for i in 0..6 {
        app.run("midi.note_add", json!({"clip": other, "pitch": 70 + i, "start_ticks": i * 240, "length_ticks": 120})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    h.run_steps(2);
    h.state_mut().midi.selected = vec![1, 3];
    h.run_steps(2);
    let before = notes(&mut h, &other);
    h.get_by_role_and_label(Role::Button, "Humanize…").click();
    h.run_steps(3);
    // Apply is pressed, the clip changes, and Apply is released in the next frame.
    let at = h.get_by_role_and_label(Role::Button, "Apply").rect().center();
    let button =
        |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() };
    h.event(egui::Event::PointerMoved(at));
    h.event(button(true));
    h.step();
    h.state_mut().run("edit.select", json!({"clips": [other]})).unwrap();
    h.event(button(false));
    h.run_steps(3);
    let after = notes(&mut h, &other);
    assert!([70, 72, 74, 75].iter().any(|&p| by_pitch(&after, p) != by_pitch(&before, p)), "Apply used the old clip's selection");
}

/// Humanize in the MIDI Operations window, after one in the editor, reports its own change, and
/// neither leaves a message in the status line that a later change or an Undo would make wrong.
#[test]
fn the_operations_window_reports_its_own_humanize() {
    let (mut h, _) = harness();
    let status = h.state().ui.status.clone();
    h.get_by_role_and_label(Role::Button, "Humanize…").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    assert_eq!(announced(&h), ["Humanized 2 notes."], "the editor announced its change");

    h.state_mut().ops.midi_op = "humanize".into();
    h.state_mut().ui.show_midi_ops = true;
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    assert_eq!(announced(&h), ["Humanized 6 notes."], "the window announced its change to the whole clip");
    assert_eq!(h.state().ui.status, status, "a Humanize left a message in the status line");
}

/// Clicks the one Apply button on screen and lets the app run.
fn apply(h: &mut Harness<'_, SoundApp>) {
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
}

/// A refused Humanize in the MIDI Operations window, with nothing selected or every amount at 0,
/// says why in the status line until Humanize next succeeds, and no longer.
#[test]
fn a_refused_humanize_leaves_the_status_line_when_humanize_succeeds() {
    let (mut h, clip) = harness();
    h.state_mut().midi.selected.clear();
    h.state_mut().run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
    h.state_mut().ops.midi_op = "humanize".into();
    h.state_mut().ui.show_midi_ops = true;
    h.run_steps(3);
    apply(&mut h);
    assert!(!h.state().ui.status.is_empty(), "the refusal with nothing selected isn't shown");
    h.state_mut().run("edit.select", json!({"clips": [clip]})).unwrap();
    h.run_steps(2);
    apply(&mut h);
    assert!(h.state().ui.status.is_empty(), "the refusal stayed after Humanize succeeded: {}", h.state().ui.status);

    let ops = &mut h.state_mut().ops;
    (ops.humanize_velocity, ops.humanize_timing, ops.humanize_duration) = (0, 0, 0);
    h.run_steps(2);
    apply(&mut h);
    assert!(!h.state().ui.status.is_empty(), "the refusal with every amount at 0 isn't shown");
    h.state_mut().ops.humanize_velocity = 10;
    h.run_steps(2);
    apply(&mut h);
    assert!(h.state().ui.status.is_empty(), "the refusal stayed after Humanize succeeded: {}", h.state().ui.status);
}

/// Apply and New Variation in the Humanize popup stay framed buttons (not frameless menu rows) and dim when every
/// amount is 0.
#[test]
fn apply_in_humanize_popup_keeps_a_button_frame_and_dims_while_disabled() {
    let (mut h, _) = harness();
    {
        let ops = &mut h.state_mut().ops;
        (ops.humanize_velocity, ops.humanize_timing, ops.humanize_duration) = (0, 0, 0);
    }
    h.get_by_role_and_label(Role::Button, "Humanize…").click();
    // Move the pointer off the popup so Apply and New Variation are idle (neither hovered nor focused).
    h.event(egui::Event::PointerMoved(egui::pos2(0.0, 0.0)));
    h.run_steps(3);

    let inspect = |h: &Harness<'_, SoundApp>, label: &str| {
        let rect = h.get_by_role_and_label(Role::Button, label).rect();
        let fill = h.output().shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r)
                if r.rect.contains(rect.center())
                    && r.rect.width() <= rect.width() + 4.0
                    && r.rect.height() <= rect.height() + 4.0
                    && (r.fill.a() > 0 || (r.stroke.width > 0.0 && r.stroke.color.a() > 0)) =>
            {
                Some(r.fill)
            }
            _ => None,
        });
        let ink = h
            .output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label && rect.contains(t.visual_bounding_rect().center()) => {
                    let section = t.galley.job.sections[0].format.color;
                    Some(t.override_text_color.unwrap_or(if section == egui::Color32::PLACEHOLDER { t.fallback_color } else { section }))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{label} paints its label"));
        (fill, ink)
    };
    let contrast = |ink: egui::Color32, bg: egui::Color32| {
        let luma = |c: egui::Color32| 0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b());
        (luma(ink) - luma(bg)).abs() * (f32::from(ink.a()) / 255.0)
    };

    let mut disabled = Vec::new();
    for label in ["Apply", "New Variation"] {
        let (fill, ink) = inspect(&h, label);
        let fill = fill.unwrap_or_else(|| panic!("disabled {label} in Humanize popup must paint a button frame"));
        disabled.push((label, fill, ink));
    }

    h.state_mut().ops.humanize_velocity = 10;
    h.run_steps(3);
    for (label, disabled_fill, disabled_ink) in disabled {
        let (enabled_fill, enabled_ink) = inspect(&h, label);
        let enabled_fill = enabled_fill.unwrap_or_else(|| panic!("enabled {label} in Humanize popup must paint a button frame"));
        assert!(
            contrast(disabled_ink, disabled_fill) < contrast(enabled_ink, enabled_fill),
            "disabled {label} must have lower ink contrast than enabled {label}: disabled={disabled_ink:?} on {disabled_fill:?}, enabled={enabled_ink:?} on {enabled_fill:?}"
        );
    }
}

/// Framed Craft buttons inside the Humanize popup answer Tab, Shift+Tab and Enter, and a held Enter
/// repeat only activates once.
#[test]
fn the_buttons_of_the_humanize_popup_answer_tab_and_enter() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, &clip);

    h.get_by_role_and_label(Role::Button, "Humanize…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Slider, "Velocity").is_focused(), "opening the popup moves focus into it");

    h.get_by_role_and_label(Role::Button, "Apply").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").is_focused(), "Apply took focus");

    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "New Variation").is_focused(), "Tab moves from Apply to New Variation");

    let seed = h.state().ops.humanize_seed;
    h.key_down(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().ops.humanize_seed, seed.wrapping_add(1), "Enter presses New Variation once");
    assert!(h.get_by_role_and_label(Role::Button, "New Variation").is_focused(), "New Variation keeps focus while popup stays open");

    h.event(egui::Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().ops.humanize_seed, seed.wrapping_add(1), "a held Enter repeat must not press New Variation again");
    h.key_up(Key::Enter);
    h.run_steps(2);

    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").is_focused(), "Shift+Tab moves back from New Variation to Apply");

    h.key_press(Key::Enter);
    h.run_steps(3);
    let after = notes(&mut h, &clip);
    assert!([61, 63].iter().any(|&p| by_pitch(&after, p) != by_pitch(&before, p)), "Enter on Apply humanized the selected notes");
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Enter on Apply closed the popup");
    assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "closing returned focus to Humanize…");
}
