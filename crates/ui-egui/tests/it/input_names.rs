use egui::vec2;
use egui_kittest::Harness;
use serde_json::json;
use soundcraft_ui_egui::preferences::PreferencesPage;
use soundcraft_ui_egui::{Services, SoundApp, menus};

/// The demo session with an audio clip selected, which some windows are about.
fn demo_app() -> SoundApp {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app
}

fn harness() -> Harness<'static, SoundApp> {
    Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        demo_app(),
    )
}

/// A screen reader says the name of the input that has the keyboard, so every input of every window has one.
#[test]
fn every_input_of_every_window_has_a_name() {
    let mut unnamed = Vec::new();
    // One harness for all of them: setting one up takes longer than drawing the window.
    let mut h = harness();
    for (id, ..) in menus::UI_COMMANDS.iter().filter(|c| c.0.starts_with("window.") || c.0.starts_with("ui.")) {
        *h.state_mut() = demo_app();
        match *id {
            // They need a plugin on a track, or a value.
            "window.plugin"
            | "window.plugin_close"
            | "window.plugin_keep"
            | "window.plugin_compare"
            | "window.plugin_copy_settings"
            | "window.plugin_paste_settings"
            | "window.plugin_presets"
            | "window.plugin_preset"
            | "window.plugin_ask_again"
            | "ui.plugin_thumbnail"
            | "ui.plugin_display"
            | "ui.dock"
            | "ui.agent_settings"
            | "ui.shortcut" => continue,
            "ui.theme.color" | "ui.theme.export" | "ui.theme.import" => continue,
            "ui.theme.adjust" => {
                assert_eq!(h.state_mut().run(id, json!({"setting": "timeline_mix", "value": 35})).err(), None, "{id}");
            }
            // Only the menu opens these dialogs.
            "ui.clip_gain_dialog" | "ui.new_tracks_dialog" | "ui.bounce_dialog" => {
                menus::invoke_menu(h.state_mut(), id, "");
                assert!(h.state().dialogs.open_name().is_some(), "{id} opened no dialog: {}", h.state().ui.status);
            }
            // They act on the clip the MIDI Editor shows.
            "ui.midi_view"
            | "ui.midi_zoom"
            | "ui.midi_fit"
            | "ui.midi_zoom_in"
            | "ui.midi_zoom_out"
            | "ui.midi_zoom_in_vertical"
            | "ui.midi_zoom_out_vertical" => {
                let app = h.state_mut();
                app.ui.show_midi_editor = true;
                app.run("edit.select", json!({"tracks": ["Keys"]})).unwrap();
                assert_eq!(app.run(id, json!({})).err(), None, "{id}");
            }
            _ => assert_eq!(h.state_mut().run(id, json!({})).err(), None, "{id}"),
        }
        h.run_steps(2);
        unnamed.extend(h.unnamed_widgets().into_iter().map(|w| format!("{id}: {w}")));
    }
    *h.state_mut() = demo_app();
    h.state_mut().ui.show_preferences = true;
    for page in PreferencesPage::ALL {
        h.state_mut().ui.preferences_page = page;
        h.run_steps(2);
        unnamed.extend(h.unnamed_widgets().into_iter().map(|w| format!("Preferences, {page:?}: {w}")));
    }
    assert!(unnamed.is_empty(), "{}", unnamed.join("\n"));
}
