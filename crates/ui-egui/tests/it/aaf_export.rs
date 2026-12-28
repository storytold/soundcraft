//! File › Export › Selected Tracks as New AAF/OMF.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};
use std::sync::{Arc, Mutex};

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

#[test]
fn the_window_writes_the_selected_tracks_in_the_chosen_format() {
    let dir = std::env::temp_dir().join(format!("orion-aaf-window-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (seen, folder) = (asked.clone(), dir.clone());
    let services = Services {
        pick_save: Some(Box::new(move |purpose: &str, first: &std::path::Path| {
            seen.lock().unwrap().push((purpose.to_owned(), first.to_owned()));
            Some(folder.join("montage"))
        })),
        ..Services::default()
    };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, services);
    app.run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
    app.run("window.export_aaf", json!({})).unwrap();
    let mut h = harness(app);
    h.get_by_label("2 selected audio tracks");
    h.get_by_label("OMF").click();
    h.run_steps(2);
    h.get_by_label("Export…").click();
    let file = dir.join("montage.omf");
    for _ in 0..500 {
        h.run_steps(1);
        if h.state().ui.status.starts_with("Exported montage.omf") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(h.state().ui.status.starts_with("Exported montage.omf: "), "{}", h.state().ui.status);
    assert!(h.query_by_label("OMF").is_none(), "the window closes");
    let (purpose, first) = asked.lock().unwrap()[0].clone();
    assert_eq!(purpose, "file.export_aaf");
    assert_eq!(first.extension().unwrap(), "omf");
    let mut again = soundcraft_engine::Engine::default();
    let media = dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let found = again.execute("file.preview_aaf", &json!({"path": file, "media_dir": media})).unwrap();
    assert!(found.to_string().contains("Kick") && found.to_string().contains("Snare"), "{found}");
    std::fs::remove_dir_all(&dir).unwrap();
}
