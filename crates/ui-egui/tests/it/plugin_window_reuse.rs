//! #2242: a click on a used insert shows its plugin in one reusable window, replacing what it
//! showed; a second click on that insert closes it; Shift-click keeps an extra window; a kept
//! window's insert brings it to the front; a toggle in each window swaps the roles; and the
//! `window.plugin*` commands do what the clicks do.

use egui::{Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// Vox and Gtr, each with a built-in effect in inserts A and B.
fn engine() -> soundcraft_engine::Engine {
    let fx = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
    let mut engine = soundcraft_engine::Engine::default();
    for name in ["Vox", "Gtr"] {
        engine.execute("track.new", &json!({"name": name})).unwrap();
        for slot in 0..2 {
            engine.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": fx})).unwrap();
        }
    }
    engine
}

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(engine(), None, Services::default());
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

fn track(h: &Harness<SoundApp>, name: &str) -> TrackId {
    h.state().engine.session().track_by_name(name).unwrap().id
}

fn click(h: &mut Harness<SoundApp>, slot: &str, mods: Modifiers) {
    h.get_by_label(slot).click_modifiers(mods);
    h.run_steps(4);
}

fn open(h: &Harness<SoundApp>) -> Vec<(TrackId, usize)> {
    h.state().ui.plugin_windows.clone()
}

/// The open plugin window whose title names this track and slot, and its title.
fn title(h: &Harness<SoundApp>, place: &str) -> Option<String> {
    h.query_all_by_label_contains(place).filter_map(|n| n.accesskit_node().label()).find(|l| l.contains(" window"))
}

/// Plugin windows in stacking order, bottom first.
fn stack(h: &Harness<SoundApp>) -> Vec<egui::Id> {
    h.ctx.memory(|m| m.layer_ids().filter(|l| l.order == egui::Order::Middle).map(|l| l.id).collect())
}

fn window_id(t: TrackId, slot: usize) -> egui::Id {
    egui::Id::unique(("plugin", t.0, slot))
}

/// A click shows the plugin in one window: the next click on another insert, on this track or
/// another, shows that plugin in the same window instead of opening another.
#[test]
fn a_click_shows_the_plugin_in_the_one_reusable_window() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert_eq!(open(&h), vec![(vox, 0)]);
    let first = h.ctx.memory(|m| m.area_rect(window_id(vox, 0))).unwrap();
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    assert_eq!(open(&h), vec![(vox, 1)], "the window shows B instead of A");
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert_eq!(open(&h), vec![(gtr, 0)], "and then Gtr's A");
    let now = h.ctx.memory(|m| m.area_rect(window_id(gtr, 0))).unwrap();
    assert_eq!(now.min, first.min, "the window stays where it stood");
    let t = title(&h, "Gtr · Insert A").expect("the title names the track and slot");
    assert!(t.contains("reusable"), "{t}");
}

/// Clicking the insert the reusable window shows closes it, and focus is back on that insert.
#[test]
fn a_second_click_on_the_shown_insert_closes_it() {
    let mut h = harness();
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(h.get_by_label("Keep this window, Vox · Insert A").is_focused(), "focus moved into the window");
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    assert!(open(&h).is_empty());
    assert!(h.get_by_label("Insert A for Vox").is_focused(), "focus went back to the insert");
}

/// Shift-click opens a kept window, which later plain clicks leave alone.
#[test]
fn shift_click_keeps_an_extra_window() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    let mut windows = open(&h);
    windows.sort_by_key(|w| (w.0.0, w.1));
    let mut want = vec![(gtr, 0), (vox, 1)];
    want.sort_by_key(|w| (w.0.0, w.1));
    assert_eq!(windows, want, "Gtr's kept window stayed while the reusable one moved to Vox B");
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("kept"));
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert!(open(&h).contains(&(gtr, 0)), "a plain click doesn't close a kept window");
}

/// A click on a kept window's insert brings that window to the front and focus into it.
#[test]
fn clicking_a_kept_insert_brings_its_window_forward() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    let above = |h: &Harness<SoundApp>, a: egui::Id, b: egui::Id| {
        let s = stack(h);
        s.iter().position(|l| *l == a) > s.iter().position(|l| *l == b)
    };
    assert!(above(&h, window_id(vox, 0), window_id(gtr, 0)), "the newer window is in front");
    click(&mut h, "Insert A for Gtr", Modifiers::NONE);
    assert_eq!(open(&h).len(), 2, "nothing was replaced or closed");
    assert!(above(&h, window_id(gtr, 0), window_id(vox, 0)), "the kept window came to the front");
    assert!(h.get_by_label("Keep this window, Gtr · Insert A").is_focused());
}

/// The toggle in a kept window makes it the reusable one, and the old reusable window kept.
#[test]
fn the_keep_toggle_swaps_the_roles() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    click(&mut h, "Insert A for Vox", Modifiers::NONE);
    click(&mut h, "Insert A for Gtr", Modifiers::SHIFT);
    h.get_by_label("Keep this window, Gtr · Insert A").click();
    h.run_steps(4);
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("reusable"));
    assert!(title(&h, "Vox · Insert A").unwrap().contains("kept"));
    click(&mut h, "Insert B for Vox", Modifiers::NONE);
    let windows = open(&h);
    assert!(windows.contains(&(vox, 0)) && windows.contains(&(vox, 1)) && !windows.contains(&(gtr, 0)), "{windows:?}");
}

/// The commands do what the clicks do and say each window's role.
#[test]
fn the_commands_match_the_clicks() {
    let mut h = harness();
    let (vox, gtr) = (track(&h, "Vox"), track(&h, "Gtr"));
    let run = |h: &mut Harness<SoundApp>, id: &str, p: Value| {
        let r = h.state_mut().run(id, p);
        h.run_steps(3);
        r
    };
    let r = run(&mut h, "window.plugin", json!({"track": "Vox", "slot": "a"})).unwrap();
    assert_eq!(r["window"], "reusable");
    let r = run(&mut h, "window.plugin", json!({"track": "Gtr", "slot": 0})).unwrap();
    assert_eq!((r["window"].as_str(), r["replaced"]["track"].as_u64()), (Some("reusable"), Some(vox.0)));
    assert_eq!(open(&h), vec![(gtr, 0)]);
    let r = run(&mut h, "window.plugin", json!({"track": "Vox", "slot": 1, "keep": true})).unwrap();
    assert_eq!(r["window"], "kept");
    assert_eq!(r["windows"].as_array().map(Vec::len), Some(2));
    let r = run(&mut h, "window.plugin_keep", json!({"track": "Vox", "slot": "b", "kept": false})).unwrap();
    assert_eq!(r["window"], "reusable");
    assert!(title(&h, "Gtr · Insert A").unwrap().contains("kept"), "the window shows the command's change");
    let r = run(&mut h, "window.plugin_close", json!({"track": "Gtr", "slot": 0})).unwrap();
    assert_eq!(r["closed"], true);
    assert_eq!(open(&h), vec![(vox, 1)]);
    assert!(run(&mut h, "window.plugin", json!({"track": "Vox", "slot": 5})).is_err(), "an empty slot has no window");
    assert!(run(&mut h, "window.plugin_keep", json!({"track": "Gtr", "slot": 0, "kept": true})).is_err(), "nor a closed one a role");
}
