//! The Track Meter and Main Meter tabs, the loudness beside the Master strip's fader, and the track header's button to the Mix
//! window.

use egui::accesskit::Role;
use egui::{Event, Modifiers, PointerButton, Pos2, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1500.0, 950.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(6);
    h
}

fn click(h: &mut Harness<'_, SoundApp>, pos: Pos2) {
    for pressed in [true, false] {
        h.hover_at(pos);
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    h.run_steps(4);
}

fn tab(h: &mut Harness<'_, SoundApp>, panel: &str) {
    h.state_mut().run("ui.dock", json!({"operation": "activate", "panel": panel})).unwrap();
    h.run_steps(4);
}

#[test]
fn the_track_meter_follows_the_selected_track() {
    let mut h = harness();
    tab(&mut h, "trackMeter");
    assert!(h.query_by_label("Highest peak: – dBFS").is_none(), "no track, no meter");
    let bass = h.state().engine.session().tracks.iter().find(|t| t.name == "Bass").unwrap().id;
    h.state_mut().run("edit.select", json!({"tracks": [bass.0]})).unwrap();
    h.state_mut().meters.entry(bass).or_default().max = 0.5;
    h.run_steps(3);
    let at = h.get_by_label("Highest peak: -6.0 dBFS").rect();
    let reset = h.get_by_role_and_label(Role::Button, "RESET").rect();
    assert!(reset.min.y >= at.max.y);
    click(&mut h, reset.center());
    h.get_by_label("Highest peak: – dBFS");
}

#[test]
fn one_measure_at_a_time_is_chosen_and_the_true_peak_stays() {
    let mut h = harness();
    tab(&mut h, "mainMeter");
    for (label, reading) in [
        ("S · Short-term", "Short-term: – LUFS"),
        ("I · Integrated", "Integrated: – LUFS"),
        ("LRA · Loudness range", "Loudness range: – LU"),
        ("M · Momentary", "Momentary: – LUFS"),
    ] {
        let list = h.get_by_role_and_label(Role::ComboBox, "Loudness measure").rect();
        click(&mut h, list.center());
        let item = h.get_by_role_and_label(Role::Button, label).rect();
        click(&mut h, item.center());
        h.get_by_label(reading);
        h.get_by_label("True Peak: – dBTP");
        h.get_by_role_and_label(Role::Button, "RESET");
    }
    assert!(h.state_mut().run("meters.measure", json!({"value": "loud"})).is_err());
}

/// The same block is in the Mix window, once, beside the Master strip's fader, and every fader stays level.
#[test]
fn the_master_strip_has_the_same_block() {
    let mut h = harness();
    h.state_mut().run("window.mix", json!({})).unwrap();
    h.state_mut().run("meters.measure", json!({"value": "integrated"})).unwrap();
    h.run_steps(6);
    let list = h.get_by_role_and_label(Role::ComboBox, "Loudness measure").rect();
    let reset = h.get_by_role_and_label(Role::Button, "RESET").rect();
    let fader = |h: &Harness<'_, SoundApp>, name: &str| h.get_by_role_and_label(Role::Slider, &format!("{name} level")).rect();
    let (master, kick) = (fader(&h, "Master 1"), fader(&h, "Kick"));
    assert_eq!(master.y_range(), kick.y_range());
    assert!(list.min.x > master.max.x && reset.max.y <= master.max.y + 1.0, "{list:?} {reset:?} {master:?}");
    h.get_by_label("Integrated: – LUFS");
}

#[test]
fn a_tracks_button_opens_the_mix_window_at_its_fader() {
    let mut h = harness();
    let button = h.get_by_role_and_label(Role::Button, "Show in the Mix window for Pad").rect();
    click(&mut h, button.center());
    assert_eq!(h.state().ui.window, MainWindow::Mix);
    let fader = h.get_by_role_and_label(Role::Slider, "Pad level").rect();
    let ring = |h: &Harness<'_, SoundApp>| {
        h.output().shapes.iter().any(|s| match &s.shape {
            egui::Shape::Rect(r) => r.stroke.width == 2.5 && r.rect.contains_rect(fader),
            _ => false,
        })
    };
    assert!(ring(&h), "its fader is marked");
    click(&mut h, fader.center_bottom() + vec2(-60.0, 20.0));
    assert!(!ring(&h), "until something is pressed there");
}

fn drag(h: &mut Harness<'_, SoundApp>, from: Pos2, by: f32) {
    h.hover_at(from);
    h.run_steps(1);
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    for k in 1..=10 {
        h.hover_at(from + vec2(0.0, by * k as f32 / 10.0));
        h.run_steps(1);
    }
    h.event(Event::PointerButton { pos: from + vec2(0.0, by), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run_steps(3);
}

#[test]
fn each_meter_tab_has_the_fader_of_what_it_measures() {
    let mut h = harness();
    let level = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().track_by_name(name).unwrap().mixer.volume_db;
    let bass = h.state().engine.session().track_by_name("Bass").unwrap().id;
    h.state_mut().run("edit.select", json!({"tracks": [bass.0]})).unwrap();
    tab(&mut h, "trackMeter");
    let before = level(&h, "Bass");
    let at = h.get_by_role_and_label(Role::Slider, "Bass level").rect();
    drag(&mut h, at.center(), 60.0);
    let after = level(&h, "Bass");
    assert!(after < before - 3.0, "{before} {after}");
    h.state_mut().engine.undo();
    assert_eq!(level(&h, "Bass"), before, "one drag is one step");

    tab(&mut h, "mainMeter");
    let name = h.state().engine.session().master().unwrap().name.clone();
    let before = level(&h, &name);
    let at = h.get_by_role_and_label(Role::Slider, &format!("{name} level")).rect();
    drag(&mut h, at.center(), 60.0);
    assert!(level(&h, &name) < before - 3.0);
}

#[test]
fn the_main_fader_makes_a_master_track_when_there_is_none() {
    let mut h = harness();
    let master = h.state().engine.session().master().unwrap().id;
    h.state_mut().engine.session_mut().tracks.retain(|t| t.id != master);
    let bass = h.state().engine.session().track_by_name("Bass").unwrap().id;
    h.state_mut().run("edit.select", json!({"tracks": [bass.0]})).unwrap();
    tab(&mut h, "mainMeter");
    let at = h.get_by_role_and_label(Role::Slider, "Main output level").rect();
    click(&mut h, at.center());
    assert!(h.state().engine.session().master().is_none(), "a click alone makes nothing");
    drag(&mut h, at.center(), 60.0);
    let s = h.state().engine.session();
    let made = s.master().unwrap();
    assert!(made.mixer.volume_db < -3.0, "{}", made.mixer.volume_db);
    assert_eq!(s.edit.selected_tracks, [bass]);
}
