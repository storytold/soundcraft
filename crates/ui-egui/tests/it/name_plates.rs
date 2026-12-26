//! A long track name shortens to fit its name plate in the Edit and the Mix window, keeping its
//! trailing number, while hover and the accessible name keep the full name.

use egui::{Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::dialogs::Dialog;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

const NAME: &str = "Background Vocal 12";

fn harness() -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &serde_json::json!({"name": NAME})).unwrap();
    let app = SoundApp::new(engine, None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, 900.0))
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

/// The name drawn on the plate named for `NAME` (its accessible name keeps the full name): shortened, inside it, and
/// still ending in its number.
fn assert_shortened_inside_plate(h: &Harness<SoundApp>, view: &str) {
    let plate = h.get_by_label(&format!("{NAME} track name")).rect();
    let drawn: Vec<_> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if plate.contains(t.visual_bounding_rect().center()) && t.galley.job.text.ends_with("12") => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(drawn.len(), 1, "{view}: one name on the plate");
    let text = &drawn[0].galley.job.text;
    assert_ne!(text, NAME, "{view}: the plate is too narrow for the full name");
    assert!(text.ends_with(" 12"), "{view}: {text:?} keeps its number");
    let glyphs = drawn[0].visual_bounding_rect();
    // Across only: the Edit plate is a little shorter than a text row, as it was before.
    let inside = glyphs.min.x >= plate.min.x - 0.5 && glyphs.max.x <= plate.max.x + 0.5;
    assert!(inside, "{view}: {text:?} at {glyphs:?} runs past its plate {plate:?}");
}

#[test]
fn a_long_name_shortens_inside_the_edit_window_name_plate() {
    let h = harness();
    assert_shortened_inside_plate(&h, "Edit window");
}

#[test]
fn a_long_name_shortens_inside_a_narrow_mix_strip_name_plate() {
    let mut h = harness();
    h.state_mut().ui.window = MainWindow::Mix;
    h.state_mut().ui.narrow_mix = true;
    h.run_steps(4);
    assert_shortened_inside_plate(&h, "narrow Mix strip");
}

/// Hovering the plate shows the full name, which is otherwise on screen only in the Tracks list.
fn assert_hover_shows_the_full_name(h: &mut Harness<SoundApp>, view: &str) {
    let plate = h.get_by_label(&format!("{NAME} track name")).rect();
    let before = h.query_all_by_label(NAME).count();
    h.hover_at(plate.center());
    h.run_steps(60);
    assert!(h.query_all_by_label(NAME).count() > before, "{view}: hovering the shortened name shows {NAME:?}");
}

#[test]
fn hovering_a_shortened_name_shows_the_full_name_in_the_edit_window() {
    let mut h = harness();
    assert_hover_shows_the_full_name(&mut h, "Edit window");
}

#[test]
fn hovering_a_shortened_name_shows_the_full_name_in_the_mix_window() {
    let mut h = harness();
    h.state_mut().ui.window = MainWindow::Mix;
    h.state_mut().ui.narrow_mix = true;
    h.run_steps(4);
    assert_hover_shows_the_full_name(&mut h, "narrow Mix strip");
}

/// The harness with a second track, "Kick", selected, in the Edit window or a narrow Mix window.
fn kick_selected(mix: bool) -> Harness<'static, SoundApp> {
    let mut h = harness();
    h.state_mut().engine.execute("track.new", &serde_json::json!({"name": "Kick"})).unwrap();
    h.state_mut().run("edit.select", serde_json::json!({"tracks": ["Kick"]})).unwrap();
    if mix {
        h.state_mut().ui.window = MainWindow::Mix;
        h.state_mut().ui.narrow_mix = true;
    }
    h.run_steps(4);
    h
}

fn only_plate_track_selected(h: &Harness<SoundApp>) -> bool {
    let session = h.state().engine.session();
    let id = session.track_by_name(NAME).unwrap().id;
    session.edit.selected_tracks.iter().eq([&id])
}

/// The plate's default action, as assistive technology sends it, and Enter with the plate focused each select
/// its track, as a click does.
fn assert_activation_selects(mix: bool, view: &str) {
    let label = format!("{NAME} track name");
    let mut h = kick_selected(mix);
    assert!(!only_plate_track_selected(&h), "{view}: Kick starts selected");
    h.get_by_label(&label).click_accesskit();
    h.run_steps(2);
    assert!(only_plate_track_selected(&h), "{view}: the accessibility action selects {NAME:?}");

    let mut h = kick_selected(mix);
    h.get_by_label(&label).focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(only_plate_track_selected(&h), "{view}: Enter on the focused plate selects {NAME:?}");
}

#[test]
fn activating_the_edit_window_name_plate_selects_its_track() {
    assert_activation_selects(false, "Edit window");
}

#[test]
fn activating_the_mix_strip_name_plate_selects_its_track() {
    assert_activation_selects(true, "narrow Mix strip");
}

/// A double click on the plate still opens Rename Track for its track, not for the selected one.
fn assert_double_click_renames(mix: bool, view: &str) {
    let mut h = kick_selected(mix);
    let label = format!("{NAME} track name");
    let plate = h.get_by_label(&label);
    plate.click();
    plate.click();
    h.run_steps(2);
    let plate_track = h.state().engine.session().track_by_name(NAME).unwrap().id;
    match &h.state().dialogs.open {
        Some(Dialog::RenameTrack { id, name }) => {
            assert_eq!((*id, name.as_str()), (plate_track, NAME), "{view}: Rename Track is for the double-clicked track, not Kick")
        }
        _ => panic!("{view}: double click opens Rename Track"),
    }
}

#[test]
fn double_clicking_the_edit_window_name_plate_opens_rename() {
    assert_double_click_renames(false, "Edit window");
}

#[test]
fn double_clicking_the_mix_strip_name_plate_opens_rename() {
    assert_double_click_renames(true, "narrow Mix strip");
}
