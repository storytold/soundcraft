//! Escape closes the topmost floating tool window, one per press, and leaves the others open. A menu, a text field
//! or Search on top takes the Escape instead.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use soundcraft_ui_egui::{Services, SoundApp};

type AppHarness = Harness<'static, SoundApp>;

fn harness() -> AppHarness {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn escape(h: &mut AppHarness) {
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
}

/// Whether the window named `title` is on screen, as the accessibility tree reports it.
fn shown(h: &AppHarness, title: &str) -> bool {
    h.query_by_role_and_label(Role::Window, title).is_some()
}

/// Brings a window to the top by a click on its title bar.
fn raise(h: &mut AppHarness, title: &str) {
    let rect = h.get_by_role_and_label(Role::Window, title).rect();
    let pos = egui::pos2(rect.center().x, rect.top() + 8.0);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
        h.step();
    }
    h.run_steps(3);
}

fn open_two(h: &mut AppHarness) {
    h.state_mut().ui.show_transport = true;
    h.state_mut().ui.show_big_counter = true;
    h.run_steps(3);
    assert!(shown(h, "Transport") && shown(h, "Big Counter"), "both windows are up");
}

#[test]
fn escape_closes_only_the_window_on_top_one_per_press() {
    let mut h = harness();
    open_two(&mut h);
    // Each window is raised in turn, so the one that closes is the one on top, not the one drawn first or last.
    for (top, under) in [("Transport", "Big Counter"), ("Big Counter", "Transport")] {
        raise(&mut h, top);
        escape(&mut h);
        assert!(!shown(&h, top), "Escape closes {top}, the window on top");
        assert!(shown(&h, under), "{under}, under it, stays open");
        escape(&mut h);
        assert!(!shown(&h, under), "the next Escape closes {under}");
        open_two(&mut h);
    }
}

#[test]
fn search_takes_the_escape_before_the_windows() {
    let mut h = harness();
    open_two(&mut h);
    h.state_mut().ui.show_search = true;
    h.run_steps(3);
    escape(&mut h);
    assert!(!h.state().ui.show_search, "Escape closes Search");
    assert!(shown(&h, "Transport") && shown(&h, "Big Counter"), "and no window under it");
}
