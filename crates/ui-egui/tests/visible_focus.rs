//! Tab has to show where it is: whatever has the focus looks different from when it hasn't.
//!
//! In a binary of its own because the palette is process-global: switching themes here would race the shared `it`
//! binary's tests. The tests in this file take turns.
use egui::epaint::{Primitive, WHITE_UV};
use egui::{Color32, Id, Key, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable, by};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

static PALETTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

/// The colours at `r` and a little beyond its edge, one per point and without the text, as the window shows them.
fn painted(h: &Harness<'_, SoundApp>, r: Rect) -> Vec<Color32> {
    let near = r.expand(3.0);
    let near = Rect::from_min_max(near.min.floor(), near.max.ceil());
    let size = [near.width() as usize, near.height() as usize];
    let mut seen = vec![Color32::BLACK; size[0] * size[1]];
    let shown = |s: &&egui::epaint::ClippedShape| s.clip_rect.intersect(s.shape.visual_bounding_rect()).intersects(near);
    let shapes = h.output().shapes.iter().filter(shown).cloned().collect();
    for part in h.ctx.tessellate(shapes, 1.0) {
        let Primitive::Mesh(mesh) = part.primitive else { continue };
        let area = part.clip_rect.intersect(near);
        for corners in mesh.indices.as_chunks::<3>().0 {
            let v = corners.map(|i| mesh.vertices[i as usize]);
            let bounds = Rect::from_points(&v.map(|v| v.pos)).intersect(area);
            if !bounds.is_positive() || v.iter().any(|v| v.uv != WHITE_UV) {
                continue;
            }
            let cross = |a: egui::Pos2, b: egui::Pos2, c: egui::Pos2| (b - a).rot90().dot(c - a);
            let whole = cross(v[0].pos, v[1].pos, v[2].pos);
            let first = ((bounds.min - near.min) - vec2(0.5, 0.5)).ceil();
            let last = ((bounds.max - near.min) - vec2(0.5, 0.5)).floor();
            for y in first.y as i32..=last.y as i32 {
                for x in first.x as i32..=last.x as i32 {
                    let at = near.min + vec2(x as f32 + 0.5, y as f32 + 0.5);
                    // How much each corner counts here; negative outside of the triangle.
                    let part = [(1, 2), (2, 0), (0, 1)].map(|(a, b)| cross(v[a].pos, v[b].pos, at) / whole);
                    if whole == 0.0 || part.iter().any(|w| *w < 0.0) {
                        continue;
                    }
                    let mix = |c: usize| (0..3).map(|i| part[i] * f32::from(v[i].color[c])).sum::<f32>().round() as u8;
                    let over = Color32::from_rgba_premultiplied(mix(0), mix(1), mix(2), mix(3));
                    let pixel = &mut seen[y as usize * size[0] + x as usize];
                    *pixel = pixel.blend(over);
                }
            }
        }
    }
    seen
}

/// The contrast between two colours, from 1 for none.
fn contrast(a: Color32, b: Color32) -> f32 {
    let light = |c: Color32| {
        let c = egui::Rgba::from(c);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
    };
    (light(a) / light(b)).max(light(b) / light(a))
}

/// Whether the frame can be seen: enough points change by 3:1 or more for most of the outline of `r`, or for a frame
/// around a small part of it, such as a fader's cap.
fn stands_out(with: &[Color32], without: &[Color32], r: Rect) -> bool {
    let changed = with.iter().zip(without).filter(|(a, b)| contrast(**a, **b) >= 3.0).count();
    changed as f32 >= (1.5 * (r.width() + r.height())).min(40.0)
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
/// how many controls it went through and those whose frame can't be seen.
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
            if !stands_out(&with, &painted(h, r), r) {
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

/// Walks from each of `starts`, in Dark and in Light, through more controls than its first number and no more than
/// its second, which leaves out tracks that only repeat the ones before.
fn assert_shown(h: &mut Harness<'_, SoundApp>, starts: &[(&str, usize, usize)]) {
    for mode in ["light", "dark"] {
        h.state_mut().run("ui.theme", json!({"mode": mode})).unwrap();
        h.run_steps(3);
        for &(start, least, most) in starts {
            let (walked, silent) = walk(h, start, most);
            assert!(walked > least, "{mode}: Tab from {start} only went through {walked} controls");
            assert!(silent.is_empty(), "{mode}: {} of {walked} controls don't show the focus: {silent:#?}", silent.len());
        }
    }
}

#[test]
fn every_control_tab_reaches_in_the_edit_window_shows_the_focus() {
    let _turn = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = harness(MainWindow::Edit);
    // Tall enough for every row of the headers, with the inputs, outputs and inserts beside them.
    let all: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.name.clone()).collect();
    h.state_mut().run("track.height", json!({"tracks": all, "height": "large"})).unwrap();
    for column in ["instruments", "inserts_ae", "sends_ae", "io", "comments"] {
        h.state_mut().engine.session_mut().edit.set_flag(&format!("edit_view.{column}"), true);
    }
    // Lit keys and rows, and GRID with an outline of its own.
    h.state_mut().run("edit.mode", json!({"mode": "slip", "snap_to_grid": true})).unwrap();
    h.state_mut().run("edit.select", json!({"tracks": all, "exact": true})).unwrap();
    h.run_steps(3);
    assert_shown(&mut h, &[("File", 40, 100), ("Track options for Kick", 40, 60), ("Show Kick", 20, 40), ("Kick (1)", 8, 16)]);
    // The key of an open Output window has an outline too. The window itself covers other headers.
    h.state_mut().ui.output_window = h.state().engine.session().tracks.first().map(|t| t.id);
    h.run_steps(3);
    assert_eq!(walk(&mut h, "Output window for Kick", 1), (1, vec![]));
}

#[test]
fn every_control_tab_reaches_in_the_mix_window_shows_the_focus() {
    let _turn = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = harness(MainWindow::Mix);
    assert_shown(&mut h, &[("Solo for Kick", 40, 60)]);
}

#[test]
fn a_window_shows_each_control_tab_reaches_in_view_and_with_the_focus() {
    let _turn = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // Taller than its window (the channel strip), with links (About), with sorting headings (the Plug-in Manager).
    let mut app = harness(MainWindow::Mix);
    let track = app.state().engine.session().tracks[1].id.0;
    app.state_mut().run("mix.insert", json!({"track": track, "slot": 4, "plugin": "channel_strip"})).unwrap();
    app.state_mut().run("window.plugin", json!({"track": track, "slot": 4})).unwrap();
    app.run_steps(6);
    check_window(&mut app, "Gate Thresh", 30);
    app.state_mut().run("ui.theme", json!({"mode": "light"})).unwrap();
    app.run_steps(3);
    check_window(&mut app, "Gate Thresh", 6);
    app.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
    for (command, start, least) in [("window.about", "getartcraft.com/apps/soundcraft", 2), ("window.plugins", "Name, not sorted", 20)] {
        let mut app = harness(MainWindow::Mix);
        app.state_mut().run(command, json!({})).unwrap();
        app.run_steps(6);
        check_window(&mut app, start, least);
    }
}

/// Tabs through the window the control called `start` is in: every control has to be in view and look focused.
fn check_window(h: &mut Harness<'_, SoundApp>, start: &str, least: usize) {
    h.query_all_by_label(start).next().unwrap_or_else(|| panic!("no {start}")).focus();
    h.run_steps(2);
    let (mut been, mut hidden) = (std::collections::HashSet::new(), Vec::new());
    let layer = |h: &Harness<'_, SoundApp>, id| h.ctx.read_response(id).map(|r| r.layer_id);
    let window = focused(h).and_then(|(id, ..)| layer(h, id));
    while been.len() < least {
        let Some((id, _, name)) = focused(h) else { panic!("the focus is lost after {} controls", been.len()) };
        if !been.insert(id) || layer(h, id) != window {
            break;
        }
        // The scrolling is animated.
        h.run_steps(20);
        // egui's title strip is a stop that does nothing and has no name.
        if !name.ends_with("None") {
            let seen = h.ctx.read_response(id).map(|r| r.interact_rect).filter(Rect::is_positive);
            let with = seen.map(|r| painted(h, r));
            h.ctx.memory_mut(|m| m.surrender_focus(id));
            h.run_steps(2);
            if !seen.zip(with).is_some_and(|(r, with)| stands_out(&with, &painted(h, r), r)) {
                hidden.push(name);
            }
            h.ctx.memory_mut(|m| m.request_focus(id));
            h.run_steps(1);
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    assert!(been.len() >= least, "Tab from {start} only went through {} controls", been.len());
    assert!(hidden.is_empty(), "these don't show the focus: {hidden:#?}");
}
