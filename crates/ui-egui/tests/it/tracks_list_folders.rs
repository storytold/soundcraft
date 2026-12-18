//! The Tracks list's folder arrow from the keyboard, and what it tells assistive technology.

use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn step(h: &mut Harness<'_, SoundApp>) {
    let mut raw = std::mem::take(h.input_mut());
    let ctx = h.ctx.clone();
    h.state_mut().raw_input_hook(&ctx, &mut raw);
    *h.input_mut() = raw;
    h.step();
}

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    for _ in 0..6 {
        step(&mut h);
    }
    h
}

fn drums_open(h: &Harness<'_, SoundApp>) -> bool {
    h.state().engine.session().track_by_name("Drums").unwrap().folder_open
}

/// Whether `n` is the Tracks list's arrow for `folder`: the button whose description is the
/// folder's name. The Edit window's folder button shares its name and description, and is the
/// one that reports whether the folder is expanded.
fn is_arrow(n: &egui_kittest::Node<'_>, folder: &str) -> bool {
    n.accesskit_node().description().as_deref() == Some(folder) && n.accesskit_node().data().is_expanded().is_none()
}

/// The Tracks list's arrow for `folder`.
fn arrow_toggled(h: &Harness<'_, SoundApp>, action: &str, folder: &str) -> Option<bool> {
    h.query_all_by_label(action)
        .find(|n| is_arrow(n, folder))
        .map(|n| n.accesskit_node().is_selected() == Some(true) || n.accesskit_node().toggled().is_some_and(|t| t != egui::accesskit::Toggled::False))
}

#[test]
fn the_tracks_list_folder_arrow_works_from_the_keyboard_and_says_what_it_does() {
    let mut h = harness();
    assert!(drums_open(&h));
    assert_eq!(arrow_toggled(&h, "Close folder", "Drums"), Some(true), "the open folder's arrow offers to close it, and reads as on");
    h.query_all_by_label("Close folder").find(|n| is_arrow(n, "Drums")).unwrap().focus();
    step(&mut h);
    h.key_press(Key::Enter);
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(!drums_open(&h), "Enter on the focused arrow closed the folder");
    assert_eq!(arrow_toggled(&h, "Open folder", "Drums"), Some(false), "it now offers to open it, and reads as off");
    h.key_press(Key::Space);
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(drums_open(&h), "Space opened it again");
}
