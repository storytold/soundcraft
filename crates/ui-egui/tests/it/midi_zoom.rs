//! The piano roll's zoom and scrolling with the wheel, its buttons, a clip made longer with the pencil and the close cross.

use egui::accesskit::Role;
use egui::{Modifiers, Pos2, Rect, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_model::ClipId;
use soundcraft_ui_egui::{Services, SoundApp};

/// The editor over a MIDI clip of one bar with a note on its first beat.
fn harness() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let track = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    let clip = app.run("midi.new_clip", json!({"track": track, "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 240})).unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("window.midi_editor", json!({"value": true})).unwrap();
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
    (h, clip)
}

fn roll(h: &Harness<'_, SoundApp>) -> Rect {
    h.ctx.data(|d| d.get_temp(egui::Id::unique("soundcraft-midi-roll"))).unwrap()
}

fn zoom(h: &mut Harness<'_, SoundApp>) -> (Option<f64>, f64, f64) {
    let v: Value = h.state_mut().run("ui.midi_zoom", json!({})).unwrap();
    (v["quarter"].as_f64(), v["left"].as_f64().unwrap(), v["row"].as_f64().unwrap())
}

fn wheel(h: &mut Harness<'_, SoundApp>, at: Pos2, y: f32, modifiers: Modifiers) {
    h.hover_at(at);
    h.event(egui::Event::ModifiersChanged(modifiers));
    for _ in 0..5 {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, y),
            modifiers,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(8);
    }
    // egui spreads a notch over the next frames.
    h.run_steps(60);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
    h.run_steps(2);
}

#[test]
fn the_wheel_zooms_and_scrolls_with_its_modifiers() {
    let (mut h, _) = harness();
    let at = roll(&h).center();
    assert_eq!(zoom(&mut h), (None, 0.0, 9.0));
    wheel(&mut h, at, 1.0, Modifiers::COMMAND | Modifiers::CTRL);
    let (quarter, left, row) = zoom(&mut h);
    assert!(quarter.is_some_and(|q| q > f64::from(roll(&h).width()) / 4.0) && left > 0.0 && row == 9.0, "{quarter:?} {left} {row}");
    let rows = h.state().midi.scroll;
    wheel(&mut h, at, -1.0, Modifiers::SHIFT);
    assert!(zoom(&mut h).1 > left, "Shift goes along the bars");
    assert_eq!(h.state().midi.scroll, rows, "and leaves the pitches where they are");
    wheel(&mut h, at, 1.0, Modifiers::ALT);
    let now = zoom(&mut h);
    assert!(now.2 > 9.0 && now.0 == quarter, "Alt makes the rows higher: {now:?}");
}

#[test]
fn the_buttons_zoom_and_show_everything_again() {
    let (mut h, _) = harness();
    for (name, wider) in [("Zoom in in time (Ctrl+wheel)", true), ("Show the whole clip", false)] {
        h.get_by_role_and_label(Role::Button, name).click();
        h.run_steps(3);
        assert_eq!(zoom(&mut h).0.is_some(), wider, "{name}");
    }
}

#[test]
fn the_pencil_past_the_end_makes_the_clip_longer() {
    let (mut h, clip) = harness();
    h.state_mut().run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
    h.state_mut().run("ui.midi_zoom", json!({"time": 0.25})).unwrap();
    h.run_steps(3);
    let r = roll(&h);
    // Four bars are in view: the middle of the third.
    let at = egui::pos2(r.min.x + r.width() * 0.63, r.center().y);
    h.hover_at(at);
    h.run_steps(2);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(2);
    }
    let s = h.state().engine.session();
    let (_, c) = s.find_clip(ClipId(clip)).unwrap();
    assert_eq!(c.length, 3 * 96_000, "to the end of the third bar");
    let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { panic!("a MIDI clip") };
    let bar = soundcraft_time::TICKS_PER_QUARTER * 4;
    assert!(sequence.notes.iter().any(|n| (bar * 2..bar * 3).contains(&n.start)), "with the note in it");
}

#[test]
fn the_cross_closes_the_editor() {
    for selected in [true, false] {
        let (mut h, _) = harness();
        if !selected {
            h.state_mut().run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
            h.run_steps(3);
        }
        h.get_by_role_and_label(Role::Button, "Close the MIDI Editor").click();
        h.run_steps(3);
        assert!(!h.state().ui.show_midi_editor, "clip selected: {selected}");
    }
}
