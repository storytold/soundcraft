//! The Transcription Lane: phrases under their clip, selected with a click and corrected with a double-click.

use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn a_phrase_is_selected_then_corrected_in_its_lane() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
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
    let s = h.state().engine.session();
    let track = s.tracks.iter().find(|t| t.name == "Bass").unwrap();
    let (id, clip, rate) = (track.id, track.clips()[0].clone(), s.sample_rate.as_f64());
    let row = |h: &Harness<'_, SoundApp>| h.state().edit_layout.rows.iter().find(|r| r.0 == id.0).unwrap().1;
    let before = row(&h);
    let said = json!([{"start": 0.5, "end": 3.0, "text": "il pleu sur la ville"}]);
    h.state_mut().run("clip.transcript_place", json!({"clip": clip.id.0, "phrases": said})).unwrap();
    h.run_steps(4);
    assert_eq!(row(&h)[3] - row(&h)[1], before[3] - before[1] + 20.0, "the lane is under the track");

    let at = h.get_by_role_and_label(Role::Button, "il pleu sur la ville").rect();
    let press = |h: &mut Harness<'_, SoundApp>, times: usize| {
        for _ in 0..times {
            for pressed in [true, false] {
                h.hover_at(at.center());
                h.event(Event::PointerButton { pos: at.center(), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.run_steps(1);
            }
        }
        h.run_steps(3);
    };
    press(&mut h, 1);
    let selected = h.state().engine.session().edit.selection;
    assert_eq!((selected.start, selected.end), (clip.start + (0.5 * rate) as i64, clip.start + (3.0 * rate) as i64));
    h.run_steps(60);
    press(&mut h, 2);
    let edit = h.get_by_label("Transcribed words");
    assert!(edit.accesskit_node().is_focused());
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(2);
    h.event(Event::Text("Il pleut sur la ville".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Il pleut sur la ville");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "il pleu sur la ville");
    h.state_mut().run("view.track_transcription_lane", json!({"value": false})).unwrap();
    h.run_steps(3);
    assert_eq!(row(&h), before);
}
