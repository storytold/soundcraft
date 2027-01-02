use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{Services, SoundApp, menus};

/// Selects the whole Kick track and opens Edit > Strip Silence from the menu.
fn strip_silence_dialog() -> (Harness<'static, SoundApp>, TrackId, Vec<(i64, i64)>) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    // (the command is done when the click is handled, however busy the computer is)
    app.work.wait = std::time::Duration::from_secs(60);
    let track = app.engine.session().track_by_name("Kick").unwrap().id;
    let end = app.engine.session().content_end();
    app.run("edit.select", json!({"tracks": [track.0], "start": 0, "end": end})).unwrap();
    let before = app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
    menus::invoke_menu(&mut app, "edit.strip_silence", "Edit > Strip Silence");
    assert_eq!(app.dialogs.open_name(), Some("strip_silence"));
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    (h, track, before)
}

fn clips(h: &Harness<'_, SoundApp>, track: TrackId) -> Vec<(i64, i64)> {
    h.state().engine.session().track(track).map(|t| t.clips().iter().map(|c| (c.start, c.end())).collect()).unwrap_or_default()
}

fn covered(clips: &[(i64, i64)]) -> i64 {
    clips.iter().map(|(a, b)| b - a).sum()
}

/// Strip on the same selection, run as a command, for comparison.
fn stripped(track: TrackId) -> Vec<(i64, i64)> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let end = app.engine.session().content_end();
    app.run("edit.select", json!({"tracks": [track.0], "start": 0, "end": end})).unwrap();
    app.run("edit.strip_silence", json!({})).unwrap();
    app.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.end())).collect()
}

/// Transport Space must never press a focused edit button as a side effect.
#[test]
fn space_only_runs_transport_with_a_strip_silence_action_focused() {
    let (mut h, track, before) = strip_silence_dialog();
    let history = h.state().engine.undo_history();
    for label in ["Extract", "Separate", "Rename…", "Cancel", "Strip Silence"] {
        h.get_by_role_and_label(Role::Button, label).focus();
        h.run_steps(2);
        assert!(h.get_by_role_and_label(Role::Button, label).is_focused());
        for playing in [true, false] {
            h.key_press(Key::Space);
            h.run_steps(2);
            assert_eq!(clips(&h, track), before, "Space on {label} changed the clips");
            assert_eq!(h.state().engine.undo_history(), history, "{label}");
            assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "{label}");
            assert_eq!(h.state().is_playing(), playing, "{label}");
        }
    }
}

#[test]
fn strip_silence_extract_keeps_what_strip_removes() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Extract").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open after its action");
    let extracted = clips(&h, track);
    let strip = stripped(track);
    assert!(!extracted.is_empty() && !strip.is_empty());
    assert_eq!(covered(&extracted) + covered(&strip), covered(&before));
}

#[test]
fn strip_silence_separate_cuts_the_clips_and_removes_nothing() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Separate").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open after its action");
    let separated = clips(&h, track);
    assert!(separated.len() > before.len());
    assert_eq!(covered(&separated), covered(&before));
}

/// A key the control gets (which may put the focus in a value box that is a text edit at once), then a clipboard chord,
/// in one pass: the chord is not the session's.
#[test]
fn a_clipboard_chord_right_after_a_key_the_window_control_got_stays_off_the_clips() {
    for chord in [Key::X, Key::C, Key::V] {
        let (mut h, track, before) = strip_silence_dialog();
        // A clipboard holding the whole track, and a narrower selection: Copy from the session would replace the
        // clipboard, Paste would add clips, and Cut would remove them.
        h.state_mut().run("edit.copy", json!({})).unwrap();
        h.state_mut().run("edit.select", json!({"tracks": [track.0], "start": before[0].0, "end": before[0].1})).unwrap();
        let clipboard = h.state().engine.clipboard.clone();
        assert!(clipboard.tracks.iter().map(Vec::len).sum::<usize>() > 1);
        let history = h.state().engine.undo_history();
        h.get_by_role_and_label(Role::Button, "Strip Silence").focus();
        h.run_steps(2);
        for (key, modifiers) in [(Key::ArrowDown, Modifiers::NONE), (chord, Modifiers::COMMAND)] {
            h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        }
        h.run_steps(2);
        assert_eq!(clips(&h, track), before, "{chord:?}");
        assert_eq!(h.state().engine.undo_history(), history, "{chord:?}");
        assert_eq!(h.state().engine.clipboard, clipboard, "{chord:?}");
    }
}

/// The same on Windows with its older clipboard chords: Shift+Delete, Ctrl+Insert and Shift+Insert.
#[test]
fn a_windows_clipboard_chord_right_after_a_key_the_window_control_got_stays_off_the_clips() {
    let shift = Modifiers { shift: true, ..Modifiers::NONE };
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    for (chord, modifiers) in [(Key::Delete, shift), (Key::Insert, ctrl), (Key::Insert, shift)] {
        let (mut h, track, before) = strip_silence_dialog();
        h.ctx.set_os(egui::os::OperatingSystem::Windows);
        h.state_mut().run("edit.copy", json!({})).unwrap();
        h.state_mut().run("edit.select", json!({"tracks": [track.0], "start": before[0].0, "end": before[0].1})).unwrap();
        let clipboard = h.state().engine.clipboard.clone();
        assert!(clipboard.tracks.iter().map(Vec::len).sum::<usize>() > 1);
        let history = h.state().engine.undo_history();
        h.get_by_role_and_label(Role::Button, "Strip Silence").focus();
        h.run_steps(2);
        for (key, modifiers) in [(Key::ArrowDown, Modifiers::NONE), (chord, modifiers)] {
            h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        }
        h.run_steps(2);
        assert_eq!(clips(&h, track), before, "{chord:?}");
        assert_eq!(h.state().engine.undo_history(), history, "{chord:?}");
        assert_eq!(h.state().engine.clipboard, clipboard, "{chord:?}");
    }
}

/// Space plays and never reaches the window's focused control, so it holds back no clipboard chord after it.
#[test]
fn a_cut_right_after_space_played_still_cuts_the_clips() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Strip Silence").focus();
    h.run_steps(2);
    for (key, modifiers) in [(Key::Space, Modifiers::NONE), (Key::X, Modifiers::COMMAND)] {
        h.input_mut().events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
    }
    h.run_steps(2);
    assert_ne!(clips(&h, track), before);
}

#[test]
fn go_to_end_neither_strips_audio_nor_moves_the_transport_behind_strip_silence() {
    use egui::os::OperatingSystem;

    let (mut h, track, before) = strip_silence_dialog();
    let selection = h.state().engine.session().edit.selection;
    let position = h.state().engine.transport.position;
    let history = h.state().engine.undo_history();
    let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
    if let Some(id) = h.ctx.memory(|m| m.focused()) {
        h.ctx.memory_mut(|m| m.surrender_focus(id));
    }
    for focused in [false, true] {
        if focused {
            h.get_by_role_and_label(Role::Button, "Strip Silence").focus();
            h.run_steps(2);
        }
        for (os, modifiers) in [(OperatingSystem::Mac, Modifiers::ALT), (OperatingSystem::Windows, ctrl), (OperatingSystem::Nix, ctrl)] {
            h.ctx.set_os(os);
            if focused {
                assert!(h.get_by_role_and_label(Role::Button, "Strip Silence").is_focused());
            } else {
                assert!(h.ctx.memory(|m| m.focused()).is_none());
            }
            for pressed in [true, false] {
                h.event(Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers });
            }
            h.run_steps(2);
            assert_eq!(clips(&h, track), before, "{os:?} focused={focused}");
            assert_eq!(h.state().engine.undo_history(), history);
            assert_eq!(h.state().engine.session().edit.selection, selection);
            assert_eq!(h.state().engine.transport.position, position);
            assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"));
        }
    }
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(clips(&h, track), stripped(track), "plain Enter still presses the focused button");
}

#[test]
fn enter_on_a_focused_separate_separates_and_does_not_strip() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Separate").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open after its action");
    let separated = clips(&h, track);
    assert!(separated.len() > before.len());
    assert_eq!(covered(&separated), covered(&before), "Enter on Separate keeps all the audio");
}

#[test]
fn enter_on_a_focused_cancel_closes_the_dialog_and_strips_nothing() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Cancel").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), None);
    assert_eq!(clips(&h, track), before, "Cancel leaves the clips as they were");
}

#[test]
fn enter_right_after_switching_between_strip_silence_and_rename_presses_the_new_default_button() {
    let (mut h, track, before) = strip_silence_dialog();
    let enter = |h: &mut Harness<'static, SoundApp>| {
        for pressed in [true, false] {
            h.event(Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        }
    };
    h.get_by_role_and_label(Role::Button, "Rename…").focus();
    h.run_steps(2);
    enter(&mut h);
    h.run_steps(1);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence_rename"));
    enter(&mut h);
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "the next Enter presses OK in Rename Selected Clips");
    h.get_by_role_and_label(Role::Button, "Rename…").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "OK").focus();
    h.run_steps(2);
    enter(&mut h);
    h.run_steps(1);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"));
    enter(&mut h);
    h.run_steps(2);
    assert_ne!(clips(&h, track), before, "the next Enter presses Strip in Strip Silence");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "which stays open after it");
}

#[test]
fn strip_silence_strip_removes_the_silence() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Strip Silence").click();
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open after its action");
    let strip = clips(&h, track);
    assert_eq!(strip, stripped(track));
    assert!(covered(&strip) < covered(&before));
}

/// A Strip that fails (no track selected any more) says why on the status line and leaves the floating window open,
/// so the selection or the settings can be put right and Strip pressed again.
#[test]
fn a_failed_strip_keeps_the_window_open_and_says_why() {
    let (mut h, track, before) = strip_silence_dialog();
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    let status = h.state().ui.status.clone();
    h.get_by_role_and_label(Role::Button, "Strip Silence").click();
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "with no track selected, Strip changes nothing");
    assert_ne!(h.state().ui.status, status, "the status line says why Strip failed");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open after the failure");
}

/// Values other than the ones Strip Silence first opens with.
const CHANGED: [f64; 4] = [-30.0, 120.0, 12.0, 40.0];

/// Sets the open Strip Silence window's values, as dragging its sliders would.
fn set_values(h: &mut Harness<'_, SoundApp>, values: [f64; 4]) {
    let Some(Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms }) = &mut h.state_mut().dialogs.open else {
        panic!("Strip Silence is not open")
    };
    [*threshold, *min_ms, *pre_ms, *post_ms] = values;
    h.run_steps(2);
}

/// Opens Edit > Strip Silence again from the menu and returns the values it shows.
fn reopen(h: &mut Harness<'_, SoundApp>) -> [f64; 4] {
    assert_eq!(h.state().dialogs.open_name(), None, "Strip Silence is closed before it opens again");
    menus::invoke_menu(h.state_mut(), "edit.strip_silence", "Edit > Strip Silence");
    h.run_steps(2);
    let Some(Dialog::StripSilence { threshold, min_ms, pre_ms, post_ms }) = h.state().dialogs.open.clone() else {
        panic!("Strip Silence did not open again")
    };
    [threshold, min_ms, pre_ms, post_ms]
}

#[test]
fn strip_silence_opens_with_the_values_escape_closed_it_with() {
    let (mut h, _, _) = strip_silence_dialog();
    set_values(&mut h, CHANGED);
    h.event(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(reopen(&mut h), CHANGED);
}

#[test]
fn strip_silence_opens_with_the_values_strip_used() {
    let (mut h, _, _) = strip_silence_dialog();
    set_values(&mut h, CHANGED);
    h.get_by_role_and_label(Role::Button, "Strip Silence").click();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(reopen(&mut h), CHANGED);
}

#[test]
fn strip_silence_keeps_its_values_through_rename_and_cancel() {
    let (mut h, _, _) = strip_silence_dialog();
    set_values(&mut h, CHANGED);
    h.get_by_role_and_label(Role::Button, "Rename…").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Cancel in Rename goes back to Strip Silence");
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(2);
    assert_eq!(reopen(&mut h), CHANGED);
}

/// A focused slider rail yields to the zoom keys instead of blocking them (#1380).
#[test]
fn zoom_keys_work_while_a_strip_silence_slider_has_focus() {
    let (mut h, _, _) = strip_silence_dialog();
    let spp = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.zoom.samples_per_px;
    let before = spp(&h);
    {
        let sliders: Vec<_> = h.get_all_by_role(Role::Slider).collect();
        assert!(!sliders.is_empty(), "Strip Silence shows its sliders");
        sliders[0].focus();
    }
    h.run_steps(2);
    assert!(h.get_all_by_role(Role::Slider).any(|s| s.is_focused()), "a slider rail has focus");
    h.key_press(Key::T);
    h.run_steps(2);
    assert!(spp(&h) < before, "T zooms in while a slider rail has focus");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// An arrow key on a focused slider rail moves that slider and leaves the timeline alone: the
/// floating window keeps the arrows for the control that has the focus (#1380).
#[test]
fn arrow_keys_move_a_focused_strip_silence_slider() {
    let (mut h, _, _) = strip_silence_dialog();
    let threshold = |h: &Harness<'_, SoundApp>| match h.state().dialogs.open {
        Some(Dialog::StripSilence { threshold, .. }) => threshold,
        _ => panic!("Strip Silence is not open"),
    };
    let selection = |h: &Harness<'_, SoundApp>| {
        let e = &h.state().engine.session().edit;
        (e.selection.start, e.selection.end, e.zoom.scroll)
    };
    h.get_by_role_and_label(Role::Slider, "Threshold dB").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Slider, "Threshold dB").is_focused(), "the Threshold rail has focus");
    let (before, view) = (threshold(&h), selection(&h));
    h.key_press(Key::ArrowRight);
    h.run_steps(2);
    assert!(threshold(&h) > before, "Right moves the focused slider");
    assert!(h.get_by_role_and_label(Role::Slider, "Threshold dB").is_focused(), "and the rail keeps the focus");
    assert_eq!(selection(&h), view, "the arrow does not also move the selection or the view");
}

/// The zoom keys still work while the number beside a slider is being typed in: the letters are
/// no part of a number (#1380).
#[test]
fn zoom_keys_work_while_a_strip_silence_number_is_being_edited() {
    let (mut h, _, _) = strip_silence_dialog();
    let spp = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.zoom.samples_per_px;
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is open for typing");
    let before = spp(&h);
    h.key_press(Key::T);
    h.run_steps(2);
    assert!(spp(&h) < before, "T zooms in while a value box is being edited");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// The caret keys with Cmd, Ctrl or Alt move the caret in a value box being typed in: no audition shortcut takes them.
#[test]
fn caret_chords_in_a_strip_silence_number_box_start_no_audition() {
    let (mut h, _, _) = strip_silence_dialog();
    h.state_mut().run("options.post_roll", json!({"length": 20})).unwrap();
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is open for typing");
    let caret = |h: &Harness<'_, SoundApp>| {
        let id = h.ctx.memory(|m| m.focused()).unwrap();
        egui::TextEdit::load_state(&h.ctx, id).and_then(|s| s.cursor.char_range()).map(|r| r.primary.index)
    };
    let end = caret(&h).expect("a caret");
    h.key_press_modifiers(Modifiers::COMMAND, Key::ArrowLeft);
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the box is still being typed in");
    assert!(caret(&h).is_some_and(|c| c < end), "the caret moved left");
    h.key_press_modifiers(Modifiers::ALT, Key::ArrowRight);
    h.run_steps(2);
    assert!(h.state().engine.transport_requests.is_empty(), "no transport request is queued");
    assert!(h.state().engine.journal.iter().all(|(id, _)| id != "transport.audition"), "no audition ran");
}

/// A key that no shortcut uses leaves the focus where it was, so a following Enter still presses
/// the focused Separate instead of the default Strip Silence, which would remove audio.
#[test]
fn an_unbound_key_leaves_separate_focused_for_enter() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Separate").focus();
    h.run_steps(2);
    h.key_press(Key::F11);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Separate").is_focused(), "Separate keeps the focus");
    h.key_press(Key::Enter);
    h.run_steps(2);
    let separated = clips(&h, track);
    assert!(separated.len() > before.len(), "Enter separated");
    assert_eq!(covered(&separated), covered(&before), "and removed no audio");
}

/// Holding Enter on a focused button runs its action once: the key's repeats don't rerun the scan.
#[test]
fn holding_enter_on_a_focused_button_runs_it_once() {
    let (mut h, _, _) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Extract").focus();
    h.run_steps(2);
    let steps = h.state().engine.undo_history().len();
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    for _ in 0..3 {
        h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(1);
    assert_eq!(h.state().engine.undo_history().len(), steps + 1, "one Extract, not one per repeat");
}

/// A shortcut with Ctrl on a focused slider rail still runs: the rail keeps only its plain arrows.
#[test]
fn ctrl_arrow_shortcuts_work_while_a_strip_silence_slider_has_focus() {
    let (mut h, track, _) = strip_silence_dialog();
    let height = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().height;
    h.get_by_role_and_label(Role::Slider, "Threshold dB").focus();
    h.run_steps(2);
    let before = height(&h);
    h.event(Event::Key { key: Key::ArrowUp, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL });
    h.run_steps(2);
    assert_ne!(height(&h), before, "Ctrl+Up makes the selected track taller");
}

/// Enter in another panel's field is that field's: it never confirms Strip Silence, which would
/// remove audio.
#[test]
fn enter_in_another_panels_field_does_not_strip() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.accesskit_node().placeholder().is_some_and(|p| p.contains("Find clips")))
        .expect("the Clips panel's find field")
        .click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the find field has the focus");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "Enter in the find field strips nothing");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// The same with the picture in an OS window of its own: that window handles the keys too, and what
/// it finds of its own (empty) keyboard focus must not replace what the main window found.
#[test]
fn enter_in_another_panels_field_does_not_strip_with_video_in_its_own_window() {
    let (mut h, track, before) = strip_silence_dialog();
    crate::video_separate::native_windows(&h.ctx);
    // A pass, for the app to see that this backend has windows of its own.
    h.run_steps(2);
    h.state_mut().run("window.video_separate", json!({"value": true})).unwrap();
    h.run_steps(3);
    assert!(h.state().ui.show_video && h.state().ui.video_separate, "the picture is in a window of its own");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"));
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.accesskit_node().placeholder().is_some_and(|p| p.contains("Find clips")))
        .expect("the Clips panel's find field")
        .click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the find field has the focus");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "Enter in the find field strips nothing");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// With Strip Silence's own control focused, a click into another panel's text field and an Enter
/// in the same input pass: the field takes the focus and gives it back on Enter before Strip
/// Silence draws, so the window cannot see it was ever focused. The Enter is still the field's; the clips and the undo history stay as they
/// were.
#[test]
fn enter_with_a_click_into_another_panels_field_in_the_same_pass_does_not_strip() {
    let (mut h, track, before) = strip_silence_dialog();
    let history = h.state().engine.undo_history();
    let at = h
        .get_all_by_role(Role::TextInput)
        .find(|n| n.accesskit_node().placeholder().is_some_and(|p| p.contains("Find clips")))
        .expect("the Clips panel's find field")
        .rect()
        .center();
    // The keyboard is in Strip Silence (its Threshold rail), and the pointer rests on the field.
    h.get_by_role_and_label(Role::Slider, "Threshold dB").focus();
    h.event(Event::PointerMoved(at));
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Slider, "Threshold dB").is_focused());
    // Press, release and Enter, all in one input pass.
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false), enter]);
    h.step();
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "the Enter strips nothing");
    assert_eq!(h.state().engine.undo_history(), history, "and adds no undo step");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// Enter in another panel's field, with Mix in a window of its own: its pass handles keys too, and that nothing has the
/// focus there says nothing about the Enter.
#[test]
fn enter_in_another_panels_field_does_not_strip_beside_a_separate_mix_window() {
    let (mut h, track, before) = strip_silence_dialog();
    crate::mix_separate::native_windows(&h.ctx);
    h.state_mut().run("window.mix_separate", json!({"value": true})).unwrap();
    h.run_steps(3);
    h.get_all_by_role(Role::TextInput)
        .find(|n| n.accesskit_node().placeholder().is_some_and(|p| p.contains("Find clips")))
        .expect("the Clips panel's find field")
        .click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the find field has the focus");
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "Enter in the find field strips nothing");
    assert_eq!(h.state().dialogs.open_name(), Some("strip_silence"), "Strip Silence stays open");
}

/// With nothing focused, a click on a bare part of the app outside Strip Silence (the empty end of
/// the menu bar) and an Enter in the same input pass: no widget takes the focus or the key, so
/// whose Enter it was is unclear, and Strip Silence does nothing rather than remove audio.
#[test]
fn enter_with_a_click_outside_the_window_in_the_same_pass_does_not_strip() {
    let (mut h, track, before) = strip_silence_dialog();
    let history = h.state().engine.undo_history();
    let at = egui::pos2(1590.0, 8.0);
    if let Some(id) = h.ctx.memory(|m| m.focused()) {
        h.ctx.memory_mut(|m| m.surrender_focus(id));
    }
    h.event(Event::PointerMoved(at));
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.focused()).is_none(), "nothing has the keyboard focus");
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false), enter]);
    h.step();
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "the Enter strips nothing");
    assert_eq!(h.state().engine.undo_history(), history, "and adds no undo step");
}

/// With the Strip Silence button itself focused, a click on a bare part of the app outside the
/// window and an Enter in the same input pass: egui would take the Enter as a click on the focused
/// button before the outside press clears its focus, so the window drops the key instead.
#[test]
fn enter_on_the_focused_strip_button_with_a_click_outside_in_the_same_pass_does_not_strip() {
    let (mut h, track, before) = strip_silence_dialog();
    let history = h.state().engine.undo_history();
    let at = egui::pos2(1590.0, 8.0);
    h.get_by_role_and_label(Role::Button, "Strip Silence").focus();
    h.event(Event::PointerMoved(at));
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Strip Silence").is_focused());
    let button = |pressed| Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    h.input_mut().events.extend([button(true), button(false), enter]);
    h.step();
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "the Enter strips nothing");
    assert_eq!(h.state().engine.undo_history(), history, "and adds no undo step");
}

/// Enter on a focused button in another window drawn after Strip Silence (the session data import
/// window's Cancel) still presses that button: Strip Silence drops only keys aimed at its own controls.
#[test]
fn enter_on_a_focused_button_in_a_later_window_still_presses_it() {
    let (mut h, track, before) = strip_silence_dialog();
    h.state_mut().aaf_import.open = true;
    h.run_steps(3);
    let in_import_window = |n: &egui_kittest::Node<'_>| {
        let mut up = n.accesskit_node().parent();
        while let Some(p) = up {
            if p.label().is_some_and(|l| l.contains("Import Session Data")) {
                return true;
            }
            up = p.parent();
        }
        false
    };
    h.get_all_by_role_and_label(Role::Button, "Cancel").find(|n| in_import_window(n)).expect("the import window's Cancel").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(!h.state().aaf_import.open, "Enter pressed the import window's Cancel");
    assert_eq!(clips(&h, track), before, "and Strip Silence stripped nothing");
}

/// The control: an Enter with one of Strip Silence's own value boxes focused presses Strip.
#[test]
fn enter_in_a_strip_silence_value_box_strips() {
    let (mut h, track, before) = strip_silence_dialog();
    let history = h.state().engine.undo_history();
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(clips(&h, track), stripped(track), "Enter presses Strip");
    assert!(covered(&clips(&h, track)) < covered(&before), "which removed the silence");
    assert_ne!(h.state().engine.undo_history(), history, "as one undo step");
}

/// Ctrl+Tab (Tab back to the previous clip boundary off macOS) still moves the edit cursor while
/// Strip Silence is open: only plain Tab and Shift+Tab move the focus in its window.
#[test]
fn ctrl_tab_moves_to_the_previous_boundary_while_strip_silence_is_open() {
    let (mut h, track, before) = strip_silence_dialog();
    let at = before[0].1 + 1000;
    h.state_mut().run("edit.select", json!({"tracks": [track.0], "start": at, "end": at})).unwrap();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL });
    h.run_steps(2);
    assert!(h.state().engine.session().edit.selection.start < at, "Ctrl+Tab moved the cursor back");
}

/// A control outside the window with the focus (a track's volume readout) keeps the shortcuts
/// off, as with no window open: Delete must not clear the selected audio behind Strip Silence.
#[test]
fn delete_with_a_control_outside_the_window_focused_removes_nothing() {
    let (mut h, track, before) = strip_silence_dialog();
    h.state_mut().run("view.edit_io", json!({})).unwrap();
    h.run_steps(2);
    h.get_all_by_role(Role::Button)
        .find(|n| n.accesskit_node().label().is_some_and(|l| l.starts_with("Kick volume")))
        .expect("Kick's volume readout")
        .focus();
    h.run_steps(2);
    assert!(h.ctx.memory(|m| m.focused().is_some()) && !h.ctx.text_edit_focused(), "the readout has the focus");
    h.key_press(Key::Delete);
    h.run_steps(2);
    assert_eq!(clips(&h, track), before, "Delete cleared nothing");
}

/// Space runs play/stop while a value box is being edited, and its typed space stays out of the box.
#[test]
fn space_in_a_strip_silence_value_box_plays_without_typing_a_space() {
    let (mut h, ..) = strip_silence_dialog();
    let value = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::SpinButton, "Threshold dB").accesskit_node().value().map(|v| v.to_string());
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is being edited");
    let typed = value(&h);
    let playing = h.state().engine.transport.playing;
    // A keyboard sends the key and the text it types in the same pass (`event` would give each its own).
    let events = &mut h.input_mut().events;
    events.push(Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    events.push(Event::Text(" ".into()));
    h.run_steps(2);
    assert_ne!(h.state().engine.transport.playing, playing, "Space ran play/stop");
    assert_eq!(value(&h), typed, "no space was typed into the box");
}

/// Holding Space in a value box: an auto-repeat runs no shortcut (play/stop toggles once, on the
/// first press), and the space each repeat types stays out of the box too.
#[test]
fn a_repeated_space_in_a_strip_silence_value_box_types_no_space() {
    let (mut h, ..) = strip_silence_dialog();
    let value = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::SpinButton, "Threshold dB").accesskit_node().value().map(|v| v.to_string());
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is being edited");
    let typed = value(&h);
    let playing = h.state().engine.transport.playing;
    // egui marks a press as a repeat only while the key is already held, so press Space first and
    // keep it down. Each press comes with the space it types in the same pass, as from a keyboard.
    for repeat in [false, true, true] {
        let events = &mut h.input_mut().events;
        events.push(Event::Key { key: Key::Space, physical_key: None, pressed: true, repeat, modifiers: Modifiers::NONE });
        events.push(Event::Text(" ".into()));
        h.run_steps(1);
    }
    h.run_steps(1);
    assert_ne!(h.state().engine.transport.playing, playing, "the first press ran play/stop, and the repeats didn't undo it");
    assert_eq!(value(&h), typed, "no space was typed into the box");
}

/// While a value box is being edited, only its own chords (copy, cut, paste, select all, undo,
/// redo) stay with it: Ctrl+Tab still moves the edit cursor back to the previous clip boundary.
#[test]
fn ctrl_tab_works_while_a_strip_silence_value_box_is_being_edited() {
    let (mut h, track, before) = strip_silence_dialog();
    let at = before[0].1 + 1000;
    h.state_mut().run("edit.select", json!({"tracks": [track.0], "start": at, "end": at})).unwrap();
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is being edited");
    h.event(Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::CTRL });
    h.run_steps(2);
    assert!(h.state().engine.session().edit.selection.start < at, "Ctrl+Tab moved the cursor back");
}

/// Ctrl+S saves while a value box is being edited, as it does anywhere else.
#[test]
fn ctrl_s_saves_while_a_strip_silence_value_box_is_being_edited() {
    let (mut h, ..) = strip_silence_dialog();
    h.get_by_role_and_label(Role::SpinButton, "Threshold dB").click();
    h.run_steps(2);
    assert!(h.ctx.text_edit_focused(), "the value box is being edited");
    h.event(Event::Key { key: Key::S, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    h.run_steps(2);
    assert_ne!(h.state().dialogs.open_name(), Some("strip_silence"), "Ctrl+S asked where to save the new session");
}

/// Presses Ctrl+S and then Delete in one input pass while Extract has the focus.
fn ctrl_s_then_delete_in_one_pass(h: &mut Harness<'static, SoundApp>) {
    let events = &mut h.input_mut().events;
    events.push(Event::Key { key: Key::S, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    events.push(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
}

/// Ctrl+S on an unsaved session opens Save Session As, which holds back the shortcuts: a Delete
/// later in the same input pass belongs to that prompt, so it must not clear the selected audio
/// behind it.
#[test]
fn delete_after_ctrl_s_in_the_same_pass_clears_nothing_behind_the_save_prompt() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Extract").focus();
    h.run_steps(2);
    let history = h.state().engine.undo_history();
    ctrl_s_then_delete_in_one_pass(&mut h);
    h.run_steps(2);
    let open = h.state().dialogs.open_name();
    assert!(open.is_some_and(|d| d != "strip_silence"), "Ctrl+S asked where to save: {open:?}");
    assert_eq!(clips(&h, track), before, "Delete cleared nothing");
    assert_eq!(h.state().engine.undo_history(), history, "and added no undo step");
}

/// The control: with Extract focused and no prompt opened first, Delete clears the selection.
#[test]
fn delete_with_strip_silence_focused_clears_the_selection() {
    let (mut h, track, before) = strip_silence_dialog();
    h.get_by_role_and_label(Role::Button, "Extract").focus();
    h.run_steps(2);
    h.event(Event::Key { key: Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert!(covered(&clips(&h, track)) < covered(&before), "Delete cleared the selected audio");
}
