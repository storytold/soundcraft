//! #2233: bypass several insert plugins with one click, one drag or one key, each gesture one
//! undo step. Clicks and flip-drags flip each plugin on its own; a plain drag sets a run alike.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const CMD: Modifiers = Modifiers::COMMAND;
const CMD_SHIFT: Modifiers = Modifiers { shift: true, ..Modifiers::COMMAND };
const CMD_ALT: Modifiers = Modifiers { alt: true, ..Modifiers::COMMAND };
const CMD_ALT_SHIFT: Modifiers = Modifiers { alt: true, shift: true, ..Modifiers::COMMAND };

/// Tracks "One" and "Two" with a plugin in each listed slot; `bypassed` lists One's slots that
/// start bypassed.
fn harness(one: &[usize], two: &[usize], bypassed: &[usize]) -> Harness<'static, SoundApp> {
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
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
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

/// Press on `from` with `mods` held, pass over `over` in order, and release.
fn drag(h: &mut Harness<SoundApp>, from: &str, over: &[&str], mods: Modifiers) {
    let start = h.get_by_label(from).rect().center();
    let path: Vec<_> = over.iter().map(|l| h.get_by_label(l).rect().center()).collect();
    h.event(Event::ModifiersChanged(mods));
    h.event(Event::PointerMoved(start));
    h.run_steps(1);
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: mods });
    h.run_steps(1);
    for &p in &path {
        h.event(Event::PointerMoved(p));
        h.run_steps(1);
    }
    let end = path.last().copied().unwrap_or(start);
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: mods });
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(3);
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
fn a_drag_sets_the_slots_it_passes_alike_as_one_undo_step() {
    let mut h = harness(&[0, 1, 2], &[], &[1]);
    let before = states(&h, 0);
    let steps = undo_steps(&h);
    drag(&mut h, "Insert A for One", &["Insert B for One", "Insert C for One"], CMD);
    assert_eq!(states(&h, 0)[..3], [Some(true); 3], "A turned bypassed, and B and C took its state whatever theirs was");
    assert_eq!(undo_steps(&h), steps + 1);
    h.state_mut().engine.undo();
    assert_eq!(states(&h, 0), before);
}

#[test]
fn a_flip_drag_swaps_two_neighbours_and_again_swaps_them_back() {
    let mut h = harness(&[0, 1], &[], &[0]);
    let steps = undo_steps(&h);
    drag(&mut h, "Insert A for One", &["Insert B for One"], CMD_SHIFT);
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(true)]);
    assert_eq!(undo_steps(&h), steps + 1, "the flip-drag is one undo step");
    drag(&mut h, "Insert A for One", &["Insert B for One"], CMD_SHIFT);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(false)]);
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
    let value = |h: &Harness<SoundApp>, l| h.get_by_role_and_label(Role::Button, l).value().unwrap_or_default();
    let active = value(&h, "Insert A for One");
    h.get_by_label("Insert A for One").focus();
    h.run_steps(2);
    h.key_press_modifiers(CMD, Key::Enter);
    h.run_steps(3);
    assert_eq!(states(&h, 0)[..2], [Some(true), Some(false)]);
    assert_ne!(value(&h, "Insert A for One"), active, "the slot's accessible value changed with its state");
    assert_eq!(value(&h, "Insert B for One"), active, "B, the same plugin, still reads as active");

    h.key_press_modifiers(CMD_SHIFT, Key::Enter);
    h.run_steps(3);
    assert_eq!(states(&h, 0)[..2], [Some(false), Some(true)], "Shift reaches the slots below too");
    assert!(h.get_by_label("Insert A for One").is_focused(), "focus stays on the slot");
}
