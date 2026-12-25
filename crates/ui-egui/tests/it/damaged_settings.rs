//! A settings file (`ui.json`) with damaged values and a damaged theme file are refused, or the window draws with
//! what they hold.

use crate::damaged_sessions::{draw, numbers};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, UiState};
use std::panic::{AssertUnwindSafe, catch_unwind};

fn app() -> SoundApp {
    SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default())
}

#[test]
fn damaged_settings_values_draw() {
    // Every window open, so the values behind each are used.
    let mut good = serde_json::to_value(UiState::default()).unwrap();
    for (key, value) in good.as_object_mut().unwrap() {
        if key.starts_with("show_") && value.is_boolean() {
            *value = json!(true);
        }
    }
    good["preferences_window_pos"] = json!([100.0, 100.0]);
    assert!(serde_json::from_value::<UiState>(good.clone()).is_ok(), "the settings read before they're damaged");
    let mut paths = Vec::new();
    numbers(&good, String::new(), &mut paths);

    let (mut read, mut failed) = (0, Vec::new());
    for path in &paths {
        for value in [json!(i64::MAX), json!(3e38), json!(-3e38)] {
            let mut damaged = good.clone();
            *damaged.pointer_mut(path).unwrap() = value.clone();
            // A value its field can't hold makes the file unreadable, which is an error, not a crash.
            let Ok(ui) = serde_json::from_value::<UiState>(damaged) else { continue };
            read += 1;
            let drawn = catch_unwind(AssertUnwindSafe(|| {
                // A context of its own: a panic while drawing leaves one unusable for the next case.
                let ctx = egui::Context::default();
                soundcraft_ui_egui::framework::install_headless(&ctx);
                let mut app = app();
                // The app sets the scale apart from the rest (`main.rs`).
                app.extra.ui_scale = ui.ui_scale;
                app.ui = ui;
                draw(&ctx, &mut app);
                draw(&ctx, &mut app);
            }));
            if drawn.is_err() {
                failed.push(format!("{path} = {value}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
    assert!(read > paths.len(), "most damaged settings should still be read: {read} from {} values", paths.len());
}

/// `text` cut short at many places. The text is taken without its final newline: a file that lacks only that is whole.
fn cut(text: &str) -> Vec<Vec<u8>> {
    let text = text.trim_end();
    let step = (text.len() / 64).max(1);
    (0..text.len()).step_by(step).map(|n| text.as_bytes()[..n].to_vec()).collect()
}

/// `text` with single bytes changed, at many places.
fn changed(text: &str) -> Vec<Vec<u8>> {
    let step = (text.len() / 64).max(1);
    (0..text.len())
        .step_by(step)
        .flat_map(|n| {
            [b'9', b'"', b'}', 0xff].map(|byte| {
                let mut bytes = text.as_bytes().to_vec();
                bytes[n] = byte;
                bytes
            })
        })
        .collect()
}

#[test]
fn damaged_theme_files_import_or_leave_the_look_alone() {
    let dir = std::env::temp_dir().join(format!("soundcraft-damaged-theme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("theme.json");
    let file = json!({"path": path.display().to_string()});
    let mut app = app();
    app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#c04000", "mode": "dark"})).unwrap();
    app.run("ui.theme.export", file.clone()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    app.run("ui.theme.color", json!({"token": "accent.solid", "color": "#00c040", "mode": "dark"})).unwrap();
    let before = app.ui.custom_look.clone();
    // The whole file is imported: without this, every file could be refused.
    std::fs::write(&path, &text).unwrap();
    app.run("ui.theme.import", file.clone()).unwrap();
    assert_ne!(app.ui.custom_look, before, "the whole file is imported");

    // A file cut short is always refused, and leaves the look alone.
    let cut = cut(&text);
    for bytes in &cut {
        app.ui.custom_look = before.clone();
        std::fs::write(&path, bytes).unwrap();
        assert!(app.run("ui.theme.import", file.clone()).is_err(), "a cut file is refused: {}", String::from_utf8_lossy(bytes));
        assert_eq!(app.ui.custom_look, before, "a refused file leaves the look alone");
    }

    // A file with a byte changed is refused, or it is imported and the window still draws with it.
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    let (mut refused, mut accepted) = (0, 0);
    for bytes in changed(&text) {
        app.ui.custom_look = before.clone();
        std::fs::write(&path, &bytes).unwrap();
        if app.run("ui.theme.import", file.clone()).is_err() {
            refused += 1;
            assert_eq!(app.ui.custom_look, before, "a refused file leaves the look alone");
        } else {
            accepted += 1;
            draw(&ctx, &mut app);
        }
    }
    // Back to the built-in look: the palette is shared by every test in this process.
    app.ui.custom_look = Default::default();
    draw(&ctx, &mut app);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(refused > 0 && accepted > 0, "some damaged files are refused and some are not: {refused} refused, {accepted} imported");
}
