//! The clip list tells clips of one name apart: each row of a repeated name reads differently, starts with the clip's
//! name, and is a list option a screen reader can name and see selected.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn clip_rows_of_one_name_read_differently_and_name_themselves() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    // Two more clips of the first file: three clips now share its name.
    let (source, name) = {
        let s = h.state().engine.session();
        (s.sources[0].id.0, s.sources[0].name.clone())
    };
    for _ in 0..2 {
        h.state_mut().run("clip.place_source", json!({"source": source})).unwrap();
    }
    h.run_steps(5);
    let rows: Vec<String> = h
        .query_all_by_role(Role::ListBoxOption)
        .filter_map(|n| n.accesskit_node().label())
        .filter(|label| label.starts_with(&name) && !label.ends_with("ch)"))
        .collect();
    assert!(rows.len() >= 3, "the clip list shows each clip of {name}: {rows:?}");
    let distinct: std::collections::HashSet<&String> = rows.iter().collect();
    assert_eq!(distinct.len(), rows.len(), "no two clip rows of {name} read the same: {rows:?}");

    let first = rows[0].clone();
    h.get_by_role_and_label(Role::ListBoxOption, &first).click();
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::ListBoxOption, &first).accesskit_node().is_selected(), Some(true), "a clicked row reads as selected");

    // The rows sit in one list a screen reader names.
    h.get_by_role_and_label(Role::ListBox, "Clips");
    let row = h.get_by_role_and_label(Role::ListBoxOption, &first);
    let mut parent = row.accesskit_node().parent();
    while let Some(p) = parent.filter(|p| p.role() != Role::ListBox) {
        parent = p.parent();
    }
    assert_eq!(parent.and_then(|p| p.label()).as_deref(), Some("Clips"), "a clip row is an option of the Clips list");
}
