//! Ctrl-click on faders in the mixer selects them, and a drag on one moves them all.

use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, db) in [("A", 0.0), ("B", -6.0), ("C", -12.0), ("D", -3.0)] {
        app.run("track.new", json!({"name": name})).unwrap();
        app.run("mix.volume", json!({"tracks": [name], "db": db})).unwrap();
    }
    app.ui.window = MainWindow::Mix;
    let mut h = Harness::builder()
        .with_step_dt(0.02)
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1200.0, 900.0))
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

fn at(h: &Harness<'_, SoundApp>, track: &str) -> Pos2 {
    h.get_by_label(&format!("{track} level")).rect().center()
}

fn press(h: &mut Harness<'_, SoundApp>, pos: Pos2, pressed: bool, modifiers: Modifiers) {
    h.event(Event::ModifiersChanged(modifiers));
    h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers });
    h.run_steps(1);
}

fn click(h: &mut Harness<'_, SoundApp>, track: &str, modifiers: Modifiers) {
    let pos = at(h, track);
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
    press(h, pos, true, modifiers);
    press(h, pos, false, modifiers);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    // Not a double click with the next.
    h.run_steps(40);
}

fn drag(h: &mut Harness<'_, SoundApp>, track: &str, by: f32) {
    let pos = at(h, track);
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
    press(h, pos, true, Modifiers::NONE);
    for k in 1..=5 {
        h.event(Event::PointerMoved(pos + vec2(0.0, by * k as f32 / 5.0)));
        h.run_steps(1);
    }
    press(h, pos + vec2(0.0, by), false, Modifiers::NONE);
    h.run_steps(40);
}

fn levels(h: &Harness<'_, SoundApp>) -> [f32; 4] {
    ["A", "B", "C", "D"].map(|n| h.state().engine.session().track_by_name(n).unwrap().mixer.volume_db)
}

fn lit(h: &Harness<'_, SoundApp>) -> Vec<&'static str> {
    ["A", "B", "C", "D"].into_iter().filter(|n| h.get_by_label(&format!("{n} level")).accesskit_node().is_selected() == Some(true)).collect()
}

#[test]
fn ctrl_clicked_faders_move_together_and_keep_their_distance() {
    let mut h = harness();
    let before = levels(&h);
    click(&mut h, "A", Modifiers::NONE);
    for t in ["B", "C", "C"] {
        click(&mut h, t, CTRL);
    }
    assert_eq!(lit(&h), ["A", "B"], "a second Ctrl-click takes one out");
    assert_eq!(levels(&h), before, "choosing them moves nothing");
    drag(&mut h, "B", 60.0);
    let after = levels(&h);
    assert!(after[1] < before[1] - 3.0, "{after:?}");
    assert!((after[0] - after[1] - 6.0).abs() < 0.01, "they keep their distance: {after:?}");
    assert_eq!(after[2..], before[2..]);
    assert_eq!(lit(&h), ["A", "B"], "they stay selected");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(levels(&h), before, "one step to undo");
    // Another fader moves alone, and lets them go.
    drag(&mut h, "D", 40.0);
    let alone = levels(&h);
    assert!(alone[3] < before[3] && alone[..3] == before[..3], "{alone:?}");
    assert!(lit(&h).is_empty());
}

/// All the way down and back in one drag: the distances are there again.
#[test]
fn a_fader_held_at_the_end_comes_back_to_its_place() {
    let mut h = harness();
    let before = levels(&h);
    click(&mut h, "A", Modifiers::NONE);
    click(&mut h, "C", CTRL);
    let pos = at(&h, "A");
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
    press(&mut h, pos, true, Modifiers::NONE);
    for y in [100.0, 600.0, 100.0, 0.0] {
        h.event(Event::PointerMoved(pos + vec2(0.0, y)));
        h.run_steps(1);
    }
    let there = levels(&h);
    press(&mut h, pos, false, Modifiers::NONE);
    assert!((there[0] - there[2] - (before[0] - before[2])).abs() < 0.05, "{there:?}");
}

fn click_at(h: &mut Harness<'_, SoundApp>, pos: Pos2, modifiers: Modifiers) {
    h.event(Event::PointerMoved(pos));
    h.run_steps(1);
    press(h, pos, true, modifiers);
    press(h, pos, false, modifiers);
    h.event(Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(40);
}

/// The panel of the I/O section, under its selectors: no control is there.
fn on_strip(h: &Harness<'_, SoundApp>, track: &str) -> Pos2 {
    let r = h.get_by_label(&format!("Group for {track}")).rect();
    r.center_top() - vec2(0.0, 7.0)
}

#[test]
fn ctrl_click_anywhere_on_strips_makes_their_buttons_work_together() {
    let mut h = harness();
    let pos = on_strip(&h, "A");
    click_at(&mut h, pos, Modifiers::NONE);
    let pos = on_strip(&h, "C");
    click_at(&mut h, pos, CTRL);
    let names = |h: &Harness<'_, SoundApp>| {
        let s = h.state().engine.session();
        s.edit.selected_tracks.iter().filter_map(|t| s.track(*t)).map(|t| t.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(&h), ["A", "C"]);
    assert_eq!(lit(&h), ["A", "C"]);
    let state = |h: &Harness<'_, SoundApp>| {
        ["A", "B", "C", "D"].map(|n| {
            let m = &h.state().engine.session().track_by_name(n).unwrap().mixer;
            (m.mute, m.solo, m.input_monitor, m.record_arm)
        })
    };
    for what in ["Mute", "Solo", "Input monitoring", "Record enable"] {
        let pos = h.get_by_label(&format!("{what} for A")).rect().center();
        click_at(&mut h, pos, Modifiers::NONE);
    }
    let (on, off) = ((true, true, true, true), (false, false, false, false));
    assert_eq!(state(&h), [on, off, on, off]);
    // A strip outside the selection answers alone.
    let pos = h.get_by_label("Mute for B").rect().center();
    click_at(&mut h, pos, Modifiers::NONE);
    assert_eq!(state(&h).map(|s| s.0), [true, true, true, false]);
    // A plain click leaves one strip.
    let pos = on_strip(&h, "D");
    click_at(&mut h, pos, Modifiers::NONE);
    assert_eq!(names(&h), ["D"]);
    assert!(lit(&h).is_empty());
}

#[test]
fn double_clicking_a_track_header_goes_to_its_strip() {
    for menu in ["Track view for C", "Voice for C", "Automation mode for C"] {
        let mut h = harness();
        h.state_mut().ui.window = MainWindow::Edit;
        h.run_steps(4);
        let pos = h.get_by_label(menu).rect().center();
        h.event(Event::PointerMoved(pos));
        press(&mut h, pos, true, Modifiers::NONE);
        press(&mut h, pos, false, Modifiers::NONE);
        assert_eq!(h.state().ui.window, MainWindow::Edit, "one click opens the menu");
        press(&mut h, pos, true, Modifiers::NONE);
        press(&mut h, pos, false, Modifiers::NONE);
        h.run_steps(3);
        assert_eq!(h.state().ui.window, MainWindow::Mix, "{menu}");
        let s = h.state().engine.session();
        assert_eq!(s.edit.selected_tracks, [s.track_by_name("C").unwrap().id]);
    }
}
