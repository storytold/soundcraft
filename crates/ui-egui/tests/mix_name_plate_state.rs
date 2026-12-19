//! A Mix strip's name plate tells assistive users whether its track is selected, the way the side lists and the Edit
//! window's header controls expose their own state. Its own test binary, as `mix_folder_colours.rs` is, because the
//! Mix tests drive the shared palette.

use egui::accesskit::{Role, Toggled};
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// Keys and Bass at the top level; Drums (Kick, Snare) inside Rhythm with Bass.
fn mix() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

/// The selection state a strip's name plate reports.
///
/// A folder's name appears twice in the strip: the plate at its foot and the button above it, whose own label also
/// says whether the folder is open. The plate is the lower of the two.
fn plate_state(h: &Harness<'_, SoundApp>, name: &str) -> Option<Toggled> {
    let mut nodes: Vec<_> = h.query_all_by_role(Role::Button).filter(|n| n.accesskit_node().label().as_deref() == Some(name)).collect();
    nodes.sort_by(|a, b| b.rect().min.y.partial_cmp(&a.rect().min.y).unwrap_or(std::cmp::Ordering::Equal));
    nodes.first().and_then(|n| n.accesskit_node().toggled())
}

#[test]
fn a_strip_name_plate_exposes_whether_its_track_is_selected() {
    let mut h = mix();
    for name in ["Drums", "Kick", "Bass"] {
        assert_eq!(plate_state(&h, name), Some(Toggled::False), "{name}: an unselected plate says so");
    }
    let drums = h.state().engine.session().tracks.iter().find(|t| t.name == "Drums").map(|t| t.id).unwrap();
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![drums];
    h.run_steps(2);
    assert_eq!(plate_state(&h, "Drums"), Some(Toggled::True), "Drums: the selected plate says so");
    assert_eq!(plate_state(&h, "Kick"), Some(Toggled::False), "Kick: still unselected");
}
