//! Undo History lists the undo steps oldest first, numbered, with the latest one selected. Picking a step by click,
//! or by Enter on the keyboard, undoes every step after it; the step a redo would bring back shows under the list.
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// The app with three new tracks to undo and the Undo History window open.
fn harness() -> Harness<'static, SoundApp> {
    harness_with(3)
}

/// The app with `tracks` new tracks to undo and the Undo History window open.
fn harness_with(tracks: usize) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for _ in 0..tracks {
        app.run("track.new", json!({})).unwrap();
    }
    app.ui.show_undo_history = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn steps(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.undo_history().len()
}

/// The name of the row of the `n`th step, counted from 1.
fn row(h: &Harness<'_, SoundApp>, n: usize) -> String {
    format!("{n}  {}", h.state().engine.undo_history()[n - 1])
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

#[test]
fn the_latest_step_is_selected_and_a_click_undoes_back_to_the_picked_one() {
    let mut h = harness();
    assert_eq!(steps(&h), 3);
    let names: Vec<String> = (1..=3).map(|n| row(&h, n)).collect();
    let selected: Vec<bool> = names.iter().map(|name| h.get_by_label(name).accesskit_node().is_selected() == Some(true)).collect();
    assert_eq!(selected, [false, false, true], "only the latest step reads as selected");
    h.get_by_label(&names[0]).click();
    h.run_steps(3);
    assert_eq!(steps(&h), 1, "picking the first step undoes the two after it");
    assert!(h.query_by_label(&names[1]).is_none(), "the undone steps leave the list");
    assert!(h.get_by_label(&names[0]).accesskit_node().is_selected() == Some(true), "the picked step is now the latest");
    assert!(h.query_all_by_label_contains("(redo)").count() == 1, "the step a redo brings back shows under the list");
}

#[test]
fn enter_on_the_keyboard_lead_undoes_back_to_that_step() {
    let mut h = harness();
    let latest = row(&h, 3);
    h.get_by_label(&latest).focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::Enter);
    assert_eq!(steps(&h), 2, "Up then Enter undoes the latest step only");
}

/// In a history longer than the window, moving the keyboard lead to a step out of view scrolls the window to it, so
/// Enter never undoes back to a step the user cannot see.
#[test]
fn moving_the_keyboard_lead_in_a_long_history_scrolls_the_window_to_it() {
    let mut h = harness_with(64);
    let n = steps(&h);
    let (first, target) = (row(&h, 1), row(&h, n - 1));
    assert!(h.query_by_label(&target).is_none(), "the window opens at the top, with the newer steps out of view");
    h.get_by_label(&first).focus();
    h.run_steps(2);
    press(&mut h, Key::End);
    press(&mut h, Key::ArrowUp);
    let lead = h.query_by_label(&target).expect("the window scrolled to the step the keyboard is on");
    assert!(lead.accesskit_node().is_focused());
    assert!(h.query_by_label(&first).is_none(), "the oldest steps scrolled out of view");
    press(&mut h, Key::Enter);
    assert_eq!(steps(&h), n - 1, "Enter undoes back to the step in view");
}
