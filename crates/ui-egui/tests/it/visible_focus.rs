//! Tab has to show where it is: whatever has the focus looks different from when it hasn't.
use egui::{Id, Key, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness(window: MainWindow) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.ui.window = window;
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1600.0, 1000.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

/// What is painted at `r`, a little beyond its edge included.
fn painted(h: &Harness<'_, SoundApp>, r: Rect) -> Vec<Shape> {
    let near = r.expand(3.0);
    let shown = |s: &&egui::epaint::ClippedShape| s.clip_rect.intersect(s.shape.visual_bounding_rect()).intersects(near);
    h.output().shapes.iter().filter(shown).map(|s| s.shape.clone()).collect()
}

/// The focused control: its id, where it is, and its role and name. `None` where all of it is scrolled out of view.
fn focused(h: &Harness<'_, SoundApp>) -> Option<(Id, Option<Rect>, String)> {
    let id = h.ctx.memory(|m| m.focused())?;
    let seen = h.ctx.read_response(id).map(|r| r.interact_rect).filter(Rect::is_positive);
    let node = h.query_all(by().predicate(|n| n.is_focused())).next();
    let name = node.map(|n| format!("{:?} {:?}", n.accesskit_node().role(), n.accesskit_node().label()));
    Some((id, seen, name.unwrap_or_default()))
}

/// Tabs from the control called `start` until Tab comes back to one it has been on, `most` times at the most. Returns
/// how many controls it went through and those that look the same with the focus as without.
fn walk(h: &mut Harness<'_, SoundApp>, start: &str, most: usize) -> (usize, Vec<String>) {
    h.query_all_by_label(start).next().unwrap_or_else(|| panic!("no {start}")).focus();
    h.run_steps(2);
    let (mut been, mut silent) = (std::collections::HashSet::new(), Vec::new());
    while been.len() < most {
        let Some((id, seen, name)) = focused(h) else { panic!("the focus is lost after {} controls", been.len()) };
        // On the timeline Tab moves the cursor through the clips instead: that is where the walk ends.
        if !been.insert(id) || name.starts_with("Canvas") {
            break;
        }
        if let Some(r) = seen {
            let with = painted(h, r);
            h.ctx.memory_mut(|m| m.surrender_focus(id));
            h.run_steps(2);
            if with == painted(h, r) {
                silent.push(name);
            }
            h.ctx.memory_mut(|m| m.request_focus(id));
            h.run_steps(1);
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    (been.len(), silent)
}

#[test]
fn every_control_tab_reaches_in_the_edit_window_shows_the_focus() {
    let mut h = harness(MainWindow::Edit);
    // Tall enough for every row of the headers, with the inputs, outputs and inserts beside them.
    let all: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect();
    h.state_mut().run("track.height", json!({"tracks": all, "height": "large"})).unwrap();
    for column in ["instruments", "inserts_ae", "sends_ae", "io", "comments"] {
        h.state_mut().engine.session_mut().edit.set_flag(&format!("edit_view.{column}"), true);
    }
    h.run_steps(3);
    for (start, least) in [("File", 40), ("Track options for Kick", 60)] {
        let (walked, silent) = walk(&mut h, start, 400);
        assert!(walked > least, "Tab from {start} only went through {walked} controls");
        assert!(silent.is_empty(), "{} of {walked} controls don't show the focus: {silent:#?}", silent.len());
    }
}

#[test]
fn every_control_tab_reaches_in_the_mix_window_shows_the_focus() {
    let mut h = harness(MainWindow::Mix);
    let (walked, silent) = walk(&mut h, "Solo for Kick", 400);
    assert!(walked > 60, "Tab only went through {walked} controls");
    assert!(silent.is_empty(), "{} of {walked} controls don't show the focus: {silent:#?}", silent.len());
}
