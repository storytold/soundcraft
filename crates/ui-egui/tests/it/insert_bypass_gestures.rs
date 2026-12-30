//! #2233: bypass several insert plugins with one click, one drag or one key, each gesture one
//! undo step. Clicks and flip-drags flip each plugin on its own; a plain drag sets a run alike.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::COMMAND };
const CMD_ALT: Modifiers = Modifiers { alt: true, ..Modifiers::COMMAND };
const CMD_ALT_SHIFT: Modifiers = Modifiers { alt: true, shift: true, ..Modifiers::COMMAND };

/// Tracks "One" and "Two" with a plugin in each listed slot; `bypassed` lists One's slots that
/// start bypassed.
fn harness(one: &[usize], two: &[usize], bypassed: &[usize]) -> Harness<'static, SoundApp> {
    harness_sized(one, two, bypassed, vec2(1400.0, 1000.0))
}

fn harness_sized(one: &[usize], two: &[usize], bypassed: &[usize], size: egui::Vec2) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    for (name, slots) in [("One", one), ("Two", two)] {
        engine.execute("track.new", &json!({"name": name})).unwrap();
        for &slot in slots {
            engine.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": "gain"})).unwrap();
        }
    }
    if !bypassed.is_empty() {
        engine.execute("mix.insert_bypass", &json!({"track": "One", "slots": bypassed, "value": true})).unwrap();
    }
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.window = MainWindow::Mix;
    let mut h =
        // Steps at a frame rate, not kittest's quarter second: the live region holds an announcement that long.
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_step_dt(1.0 / 60.0).with_size(size).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// Each of a track's first five slots: bypassed, active, or empty (`None`).
fn states(h: &Harness<SoundApp>, track: usize) -> Vec<Option<bool>> {
    h.state().engine.session().tracks[track].mixer.inserts[..5].iter().map(|i| i.as_ref().map(|i| i.bypass)).collect()
}

fn undo_steps(h: &Harness<SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

fn click(h: &mut Harness<SoundApp>, slot: &str, mods: Modifiers) {
    h.get_by_label(slot).click_modifiers(mods);
    h.run_steps(3);
}

fn at(h: &Harness<SoundApp>, slot: &str) -> Pos2 {
    h.get_by_label(slot).rect().center()
}

/// Add `e` to the next frame's input. Unlike `Harness::event`, which runs a frame per event,
/// everything added here arrives in one pass, as a fast pointer's events do.
fn queue(h: &mut Harness<SoundApp>, e: Event) {
    h.input_mut().events.push(e);
}

/// Add a primary press at `pos` with `mods` held to the next frame; the caller runs it.
fn press(h: &mut Harness<SoundApp>, pos: Pos2, mods: Modifiers) {
    queue(h, Event::ModifiersChanged(mods));
    queue(h, Event::PointerMoved(pos));
    queue(h, Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: mods });
}

/// Add a primary release at `pos` with `mods` held to the next frame; the caller runs it.
fn release(h: &mut Harness<SoundApp>, pos: Pos2, mods: Modifiers) {
    queue(h, Event::PointerMoved(pos));
    queue(h, Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: mods });
}

/// Press on `from` with `mods` held, move to `to` in one movement (no positions in between),
/// release there, and let go of the keys.
fn drag(h: &mut Harness<SoundApp>, from: &str, to: &str, mods: Modifiers) {
    let (a, b) = (at(h, from), at(h, to));
    press(h, a, mods);
    h.run_steps(1);
    queue(h, Event::PointerMoved(b));
    h.run_steps(1);
    release(h, b, mods);
    queue(h, Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
}

#[test]
fn a_click_below_flips_each_plugin_and_skips_empty_slots_in_one_undo_step() {
    let mut h = harness(&[0, 1, 3], &[], &[1]);
    let before = states(&h, 0);
    let steps = undo_steps(&h);
    click(&mut h, "Insert A for One", CMD_SHIFT);
    assert_eq!(states(&h, 0), [Some(true), Some(false), None, Some(true), None], "each used slot from A down flipped on its own");
    assert_eq!(undo_steps(&h), steps + 1);
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0), before);

    click(&mut h, "Insert B for One", CMD);
    assert_eq!(states(&h, 0), [Some(false), Some(false), None, Some(false), None], "a plain bypass click reaches its slot only");
    assert!(h.state().ui.plugin_windows.is_empty(), "a bypass click doesn't open the plugin");
}

#[test]
fn a_fast_drag_sets_every_slot_it_crosses_alike_as_it_reaches_them_in_one_undo_step() {
    let mut h = harness(&[0, 1, 2, 3], &[], &[1]);
    let before = states(&h, 0);
    let steps = undo_steps(&h);
    let (a, d) = (at(&h, "Insert A for One"), at(&h, "Insert D for One"));
    press(&mut h, a, CMD);
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(d));
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..4], [Some(true); 4], "B to D took A's new state as the pointer reached them, before the release");
    release(&mut h, d, CMD);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..4], [Some(true); 4]);
    assert_eq!(undo_steps(&h), steps + 1);
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0), before);
}

#[test]
fn the_gesture_starts_on_the_pressed_slot_when_the_pointer_moves_on_in_the_same_pass() {
    let mut h = harness(&[0, 1, 2, 3], &[], &[3]);
    let (a, d) = (at(&h, "Insert A for One"), at(&h, "Insert D for One"));
    press(&mut h, a, CMD);
    queue(&mut h, Event::PointerMoved(d));
    h.run_steps(1);
    release(&mut h, d, CMD);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..4], [Some(true); 4], "A, active, was pressed: the run takes its new state, bypassed");
}

#[test]
fn going_back_within_one_pass_bypasses_only_the_slots_reached() {
    let mut h = harness(&[0, 1, 2, 3], &[], &[]);
    let (a, c) = (at(&h, "Insert A for One"), at(&h, "Insert C for One"));
    press(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(c));
    release(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..4], [Some(true), Some(true), Some(true), Some(false)], "a flip-drag to C and back, not a click on A");
}

#[test]
fn keys_let_go_of_in_the_press_pass_still_pick_the_gesture() {
    let mut h = harness(&[0, 1], &[], &[]);
    let a = at(&h, "Insert A for One");
    press(&mut h, a, CMD_SHIFT);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
    release(&mut h, a, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(true)], "the press event carried Cmd+Shift: A and the slots below");
    assert!(h.state().ui.plugin_windows.is_empty());
}

#[test]
fn a_move_and_release_in_one_frame_still_reaches_the_slots_passed() {
    let mut h = harness(&[0, 1, 2], &[], &[]);
    let (a, c) = (at(&h, "Insert A for One"), at(&h, "Insert C for One"));
    press(&mut h, a, CMD);
    h.run_steps(1);
    release(&mut h, c, CMD);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..3], [Some(true); 3]);
}

#[test]
fn a_flip_drag_swaps_two_neighbours_and_again_swaps_them_back() {
    let mut h = harness(&[0, 1], &[], &[0]);
    let steps = undo_steps(&h);
    drag(&mut h, "Insert A for One", "Insert B for One", CMD_SHIFT);
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(true)]);
    assert_eq!(undo_steps(&h), steps + 1, "the flip-drag is one undo step");
    drag(&mut h, "Insert A for One", "Insert B for One", CMD_SHIFT);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(false)]);
}

#[test]
fn going_back_over_passed_slots_does_not_flip_them_again() {
    let mut h = harness(&[0, 1, 2], &[], &[0]);
    let (a, c) = (at(&h, "Insert A for One"), at(&h, "Insert C for One"));
    press(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(c));
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(a));
    h.run_steps(1);
    release(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[..3], [Some(false), Some(true), Some(true)], "each slot flipped once, on the way down");
}

#[test]
fn a_flip_drag_onto_empty_slots_still_flips_the_pressed_one() {
    let mut h = harness(&[0], &[], &[]);
    drag(&mut h, "Insert A for One", "Insert C for One", CMD_SHIFT);
    assert_eq!(states(&h, 0)[..3], [Some(true), None, None]);
}

#[test]
fn letting_go_of_the_keys_before_the_button_keeps_the_gesture_from_the_press() {
    let mut h = harness(&[0, 1], &[], &[]);
    let a = at(&h, "Insert A for One");
    press(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(1);
    release(&mut h, a, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(true)], "the click still reached A and the slots below");
    assert!(h.state().ui.plugin_windows.is_empty(), "the release didn't also open the plugin");
}

#[test]
fn a_new_press_in_the_pass_of_a_release_starts_afresh() {
    let mut h = harness(&[0, 1, 2], &[], &[]);
    let (a, c) = (at(&h, "Insert A for One"), at(&h, "Insert C for One"));
    press(&mut h, a, CMD);
    release(&mut h, a, CMD);
    press(&mut h, c, Modifiers::NONE);
    h.run_steps(1);
    release(&mut h, c, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(states(&h, 0)[..3], [Some(true), Some(false), Some(false)], "the plain press on C was not part of the bypass click on A");
    let one = h.state().engine.session().tracks[0].id;
    assert_eq!(h.state().ui.plugin_windows, vec![(one, 2)], "the plain click on C opened its plugin");
}

#[test]
fn a_drag_whose_last_move_comes_with_its_release_and_the_next_press_is_one_undo_step() {
    let mut h = harness(&[0, 1, 2, 3], &[], &[]);
    let before = states(&h, 0);
    let steps = undo_steps(&h);
    let [a, b, d] = ["A", "B", "D"].map(|l| at(&h, &format!("Insert {l} for One")));
    press(&mut h, a, CMD);
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(b));
    h.run_steps(1);
    release(&mut h, d, CMD);
    press(&mut h, d, Modifiers::NONE);
    h.run_steps(1);
    release(&mut h, d, Modifiers::NONE);
    h.run_steps(2);
    assert_eq!(states(&h, 0)[..4], [Some(true); 4]);
    assert_eq!(undo_steps(&h), steps + 1);
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0), before);
}

#[test]
fn two_flip_drags_in_a_row_are_two_undo_steps() {
    let mut h = harness(&[0, 1, 2], &[], &[0]);
    let original = states(&h, 0);
    let [a, b, c] = ["A", "B", "C"].map(|l| at(&h, &format!("Insert {l} for One")));
    for (from, to) in [(a, b), (b, c)] {
        press(&mut h, from, CMD_SHIFT);
        h.run_steps(1);
        queue(&mut h, Event::PointerMoved(to));
        h.run_steps(1);
        release(&mut h, to, CMD_SHIFT);
        h.run_steps(1);
    }
    assert_eq!(states(&h, 0)[..3], [Some(false), Some(false), Some(true)]);
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0)[..3], [Some(false), Some(true), Some(false)], "one undo takes back only the second drag");
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0), original);
}

#[test]
fn scope_clicks_reach_the_same_slot_on_every_or_the_selected_tracks() {
    let mut h = harness(&[0, 1], &[0], &[]);
    click(&mut h, "Insert A for One", CMD_ALT);
    assert_eq!([states(&h, 0)[0], states(&h, 1)[0], states(&h, 0)[1]], [Some(true), Some(true), Some(false)]);

    let two = h.state().engine.session().tracks[1].id;
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![two];
    click(&mut h, "Insert A for One", CMD_ALT_SHIFT);
    assert_eq!([states(&h, 0)[0], states(&h, 1)[0]], [Some(true), Some(false)], "only the selected track's slot A flipped");
}

#[test]
fn enter_on_a_focused_slot_bypasses_and_the_slot_reports_it() {
    let mut h = harness(&[0, 1], &[], &[]);
    let gain = soundcraft_dsp::plugins().iter().find(|p| p.id == "gain").unwrap().short_name;
    let value = |h: &Harness<SoundApp>, l| h.get_by_role_and_label(Role::Button, l).value().unwrap_or_default();
    assert_eq!(value(&h, "Insert A for One"), format!("{gain}, active"));
    h.get_by_label("Insert A for One").focus();
    h.run_steps(2);
    h.key_press_modifiers(CMD, Key::Enter);
    h.run_steps(3);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(false)]);
    assert_eq!(value(&h, "Insert A for One"), format!("{gain}, bypassed"), "the value names the plugin and its new state");
    assert_eq!(value(&h, "Insert B for One"), format!("{gain}, active"));

    h.key_press_modifiers(CMD_SHIFT, Key::Enter);
    h.run_steps(3);
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(true)], "Shift reaches the slots below too");
    assert!(h.get_by_label("Insert A for One").is_focused(), "focus stays on the slot");
}

#[test]
fn a_bypass_away_from_the_focus_is_announced() {
    let mut h = harness(&[0, 1], &[], &[]);
    h.get_by_label("Insert A for One").focus();
    h.run_steps(2);
    h.key_press_modifiers(CMD_SHIFT, Key::Enter);
    h.run_steps(2);
    let said =
        h.query_all_by_role(Role::Status).any(|n| n.accesskit_node().label().is_some_and(|l| l.contains("Insert bypass: 2 bypassed, 0 active")));
    assert!(said, "B changed away from the focus, so the result is announced");
}

#[test]
fn a_mouse_bypass_reports_in_the_interface_language() {
    let mut h = harness(&[0, 1], &[], &[]);
    // Portuguese: its letters are in egui's own fonts, so it draws on a machine without CJK fonts.
    h.state_mut().run("ui.language", json!({"language": "pt-BR"})).unwrap();
    h.run_steps(2);
    let a = at(&h, "Insert A para One");
    press(&mut h, a, CMD);
    release(&mut h, a, CMD);
    h.run_steps(2);
    // The report is the chosen language's text for its English key, so it follows whatever the
    // catalog holds for that key (English until a translation lands).
    use soundcraft_ui_egui::localization::{self, Arg, Language};
    assert_eq!(h.state().ui.language, Language::PortugueseBrazil);
    let expected = {
        let _language = localization::enter(Language::PortugueseBrazil);
        localization::format_positional("Insert bypass: {} bypassed, {} active", &[Arg::new(&1), Arg::new(&0)])
    };
    assert_eq!(h.state().ui.status, expected, "a mouse bypass reports through the translation system");
}

#[test]
fn a_press_that_loses_its_release_is_no_click_and_leaves_clicks_alone() {
    let mut h = harness(&[0, 1], &[], &[]);
    let a = at(&h, "Insert A for One");
    press(&mut h, a, CMD_SHIFT);
    h.run_steps(1);
    // What the control channel does when it cancels a synthetic press: the button is up, unseen.
    h.ctx.input_mut(|i| i.pointer = Default::default());
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(false)], "a press with no release is no click");
    click(&mut h, "Insert B for One", Modifiers::NONE);
    assert!(!h.state().ui.plugin_windows.is_empty(), "a plain click opens the plugin again");
}

#[test]
fn scope_gestures_may_start_on_an_empty_slot() {
    let mut h = harness(&[1], &[0], &[]);
    click(&mut h, "Insert A for One", CMD_SHIFT);
    assert_eq!(states(&h, 0)[..2], [None, Some(true)], "the used slot below the empty one flipped");
    assert!(!egui::Popup::is_any_open(&h.ctx), "the insert menu stays shut");
    click(&mut h, "Insert A for One", CMD_ALT);
    assert_eq!(states(&h, 1)[0], Some(true), "slot A on the other track flipped");
    assert!(!egui::Popup::is_any_open(&h.ctx));

    h.get_by_label("Insert A for One").focus();
    h.run_steps(2);
    h.key_press_modifiers(CMD_SHIFT, Key::Enter);
    h.run_steps(2);
    assert_eq!(states(&h, 0)[1], Some(false), "Enter with the same keys does the same");
    assert!(!egui::Popup::is_any_open(&h.ctx));
}

#[test]
fn slots_scrolled_out_of_view_during_a_drag_are_not_reached() {
    let mut h = harness_sized(&[0, 1, 2], &[], &[], vec2(1400.0, 300.0));
    let (a, c) = (at(&h, "Insert A for One"), at(&h, "Insert C for One"));
    press(&mut h, a, CMD);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[0], Some(true), "the press bypassed A");
    // Cmd with the wheel zooms; the gesture keeps the keys of its press.
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    for _ in 0..20 {
        queue(
            &mut h,
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -3.0),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            },
        );
        h.run_steps(1);
    }
    h.run_steps(10);
    assert!(
        h.query_by_label("Insert C for One").is_none_or(|n| n.rect().bottom() < a.y),
        "the slots scrolled up past where the drag started: C is at {:?}",
        h.query_by_label("Insert C for One").map(|n| n.rect())
    );
    queue(&mut h, Event::PointerMoved(c));
    h.run_steps(1);
    release(&mut h, c, Modifiers::NONE);
    h.run_steps(1);
    assert_eq!(states(&h, 0)[1..3], [Some(false), Some(false)], "B and C were out of view when the pointer passed their old places");
}

/// An instrument in Insert F also shows in the Instrument section, above the Inserts rows, when
/// every view is on: a drag from Insert A up across that copy reaches F too.
#[test]
fn a_drag_across_the_instrument_sections_copy_of_an_insert_reaches_it() {
    let mut h = harness(&[0], &[], &[]);
    let one = h.state().engine.session().tracks[0].id;
    let mut insert = soundcraft_model::Insert::new("sampler");
    for p in soundcraft_dsp::plugin_info("sampler").map_or(&[][..], |i| i.params) {
        insert.params.insert(p.id.to_string(), p.default);
    }
    // As a session loaded from a file can hold one: `mix.insert` refuses an instrument for an insert.
    h.state_mut().engine.session_mut().track_mut(one).unwrap().mixer.inserts[5] = Some(insert);
    h.state_mut().run("view.mix_section", json!({"section": "all"})).unwrap();
    h.run_steps(4);
    let bypassed = |h: &Harness<SoundApp>, slot: usize| h.state().engine.session().tracks[0].mixer.inserts[slot].as_ref().map(|i| i.bypass);
    // The Instrument section's copy is the higher one, above Insert A.
    let top = h.query_all_by_label("Insert F for One").map(|n| n.rect()).min_by(|a, b| a.min.y.total_cmp(&b.min.y)).unwrap();
    let a = at(&h, "Insert A for One");
    assert!(top.max.y < a.y, "the Instrument section's copy is above Insert A: {top:?}, {a:?}");
    let to = egui::pos2(a.x, top.center().y);
    assert!(top.contains(to), "straight up from Insert A crosses that copy");
    press(&mut h, a, CMD);
    h.run_steps(1);
    queue(&mut h, Event::PointerMoved(to));
    h.run_steps(1);
    release(&mut h, to, CMD);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
    assert_eq!(bypassed(&h, 0), Some(true), "the pressed slot is bypassed");
    assert_eq!(bypassed(&h, 5), Some(true), "and the drag set F alike through its other copy");
}

/// Issue 1981: on macOS, Cmd+Ctrl-click makes a plugin inactive, and a second one active again.
#[test]
fn cmd_ctrl_click_on_macos_makes_a_plugin_inactive_and_active_again() {
    const CMD_CTRL: Modifiers = Modifiers { ctrl: true, mac_cmd: true, command: true, alt: false, shift: false };
    let mut h = harness(&[0, 1], &[0], &[1]);
    h.ctx.set_os(egui::os::OperatingSystem::Mac);
    let active = |h: &Harness<SoundApp>| {
        let tracks = &h.state().engine.session().tracks;
        [&tracks[0].mixer.inserts[0], &tracks[0].mixer.inserts[1], &tracks[1].mixer.inserts[0]].map(|i| i.as_ref().unwrap().active)
    };
    let value = |h: &Harness<SoundApp>, slot: &str| h.get_by_label(slot).accesskit_node().value().unwrap_or_default();
    let steps = undo_steps(&h);
    click(&mut h, "Insert B for One", CMD_CTRL);
    assert_eq!(active(&h), [true, false, true], "only the clicked plugin");
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(true)], "and it is not bypassed or let go of the bypass");
    assert_eq!(undo_steps(&h), steps + 1);
    assert!(value(&h, "Insert B for One").contains("inactive"), "{}", value(&h, "Insert B for One"));
    assert!(h.state().ui.status.contains("inactive"), "{}", h.state().ui.status);
    // The keys that count are the ones held at the press.
    let pos = at(&h, "Insert B for One");
    press(&mut h, pos, CMD_CTRL);
    h.run_steps(1);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    release(&mut h, pos, Modifiers::NONE);
    h.run_steps(3);
    assert_eq!(active(&h), [true; 3]);
    assert!(value(&h, "Insert B for One").contains("bypassed"));
    // The slot's dot is part of the slot for this, whenever the keys go up: its plugin list stays closed.
    let pos = at(&h, "Replace Insert B for One");
    for (keys_up, after) in [(CMD_CTRL, false), (Modifiers::NONE, true)] {
        press(&mut h, pos, CMD_CTRL);
        h.run_steps(1);
        queue(&mut h, Event::ModifiersChanged(keys_up));
        release(&mut h, pos, keys_up);
        h.run_steps(3);
        assert_eq!(active(&h), [true, after, true]);
        assert!(!egui::Popup::is_any_open(&h.ctx), "no plugin list");
        if !after {
            // The plugin was bypassed before: both are said.
            let said = value(&h, "Insert B for One");
            assert!(said.contains("inactive") && said.contains("bypassed"), "{said}");
        }
    }
    // A press let go of elsewhere is over: Enter on the dot then opens its list, as ever.
    press(&mut h, pos, CMD_CTRL);
    h.run_steps(1);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    release(&mut h, egui::pos2(pos.x, 1.0), Modifiers::NONE);
    h.run_steps(3);
    h.get_by_label("Replace Insert B for One").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(active(&h), [true; 3]);
    assert!(egui::Popup::is_any_open(&h.ctx), "the plugin list");
    assert!(h.state().ui.plugin_windows.is_empty(), "and not the plugin");
    h.key_press(Key::Escape);
    h.run_steps(3);
    // So does a plain click on the dot's edge, which is past the slot's.
    press(&mut h, pos, CMD_CTRL);
    h.run_steps(1);
    queue(&mut h, Event::ModifiersChanged(Modifiers::NONE));
    release(&mut h, egui::pos2(pos.x, 1.0), Modifiers::NONE);
    h.run_steps(3);
    let (dot, slot) = (h.get_by_label("Replace Insert B for One").rect(), h.get_by_label("Insert B for One").rect());
    let edge = egui::pos2((dot.min.x + slot.min.x) / 2.0, pos.y);
    assert!(dot.contains(edge) && !slot.contains(edge), "{dot:?} against {slot:?}");
    press(&mut h, edge, Modifiers::NONE);
    h.run_steps(1);
    release(&mut h, edge, Modifiers::NONE);
    h.run_steps(3);
    assert_eq!(active(&h), [true; 3]);
    assert!(egui::Popup::is_any_open(&h.ctx), "the plugin list");
    h.key_press(Key::Escape);
    h.run_steps(3);
    // With the keys that edge is the slot's too. What is said is what the slot itself says, bypassed or not.
    for after in [false, true] {
        press(&mut h, edge, CMD_CTRL);
        h.run_steps(1);
        release(&mut h, edge, CMD_CTRL);
        h.run_steps(3);
        assert_eq!(active(&h), [true, after, true]);
        assert!(h.state().ui.plugin_windows.is_empty(), "the plugin stays closed");
        assert_eq!(h.state().ui.status, value(&h, "Insert B for One"));
        assert!(h.state().ui.status.contains("bypassed"), "{}", h.state().ui.status);
    }
    // Cmd-click alone still bypasses.
    click(&mut h, "Insert A for One", CMD);
    assert_eq!((active(&h), states(&h, 0)[0]), ([true; 3], Some(true)));
    // From the keyboard, on the focused slot.
    h.get_by_label("Insert A for One").focus();
    h.run_steps(2);
    h.key_press_modifiers(CMD_CTRL, Key::Enter);
    h.run_steps(3);
    assert_eq!(active(&h), [false, true, true]);
}

/// Where there is no such key, the slot's menu has it.
#[test]
fn the_slots_menu_makes_a_plugin_inactive_and_active_again() {
    let mut h = harness(&[0], &[], &[]);
    let active = |h: &Harness<SoundApp>| h.state().engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().active;
    for (item, after) in [("Make Inactive", false), ("Make Active", true)] {
        h.get_by_label("Insert A for One").click_secondary();
        h.run_steps(3);
        h.get_by_label(item).click();
        h.run_steps(3);
        assert_eq!(active(&h), after, "{item}");
        assert!(h.state().ui.status.ends_with(if after { ", active" } else { ", inactive" }), "{}", h.state().ui.status);
    }
}
