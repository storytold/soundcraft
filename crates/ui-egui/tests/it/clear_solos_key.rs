//! The counters' solo key: lit while any track is soloed, and pressing it clears every solo (#2002).

use egui::accesskit::{Role, Toggled};
use egui::{Key, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const NAME: &str = "S, Solo: Clear All Solos";

fn soloed(h: &Harness<'_, SoundApp>) -> usize {
    h.state().engine.session().tracks.iter().filter(|t| t.mixer.solo).count()
}

fn lit(h: &Harness<'_, SoundApp>) -> Option<Toggled> {
    h.get_by_role_and_label(Role::Button, NAME).accesskit_node().toggled()
}

#[test]
fn the_counters_solo_key_shows_a_solo_and_clears_every_solo_from_the_keyboard() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("mix.solo", json!({"tracks": ["Kick", "Bass"], "value": true})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    assert!(soloed(&h) > 1, "two tracks start soloed");
    assert_eq!(lit(&h), Some(Toggled::True), "the key is lit while a track is soloed");

    h.get_by_role_and_label(Role::Button, NAME).focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, NAME).is_focused(), "the key takes the keyboard");
    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(soloed(&h), 0, "Space on the focused key clears every solo");
    assert_eq!(lit(&h), Some(Toggled::False), "the key goes dark with no solo left");
    assert!(!h.state().is_playing(), "the focused key takes Space, so playback doesn't start");
    assert!(h.get_by_role_and_label(Role::Button, NAME).is_focused(), "focus stays on the key");
}

/// A solo flag stored on a basic folder solos nothing, so it doesn't light the key; a soloed audible
/// track beside it does.
#[test]
fn a_basic_folders_stored_solo_does_not_light_the_key() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let s = app.engine.session_mut();
    let folder = s.add_track(soundcraft_model::TrackKind::BasicFolder, soundcraft_model::ChannelFormat::Stereo, Some("Folder"));
    s.track_mut(folder).unwrap().mixer.solo = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    assert_eq!(lit(&h), Some(Toggled::False), "only the folder holds a solo flag");
    h.state_mut().run("mix.solo", json!({"tracks": ["Kick"], "value": true})).unwrap();
    h.run_steps(2);
    assert_eq!(lit(&h), Some(Toggled::True));
}

/// In every interface language the key's name starts with the letter it shows. The check reads the
/// name from the accessibility tree, not from drawn text, so it runs without the operating system's
/// fonts (a machine with no Han font has none for the Chinese interface): system fonts are left out
/// on every platform, and a glyph no bundled font has draws as a box instead of failing the test.
#[test]
fn the_solo_keys_name_starts_with_its_letter_in_every_language() {
    for language in soundcraft_ui_egui::localization::Language::ALL {
        let name = language.text(NAME);
        assert!(name.starts_with('S'), "{language:?}: {name}");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.ui.language = language;
        app.set_system_fonts(false);
        let mut h = Harness::builder()
            .with_context_setup(soundcraft_ui_egui::framework::install_headless)
            .allow_missing_glyphs()
            .with_size(vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, name);
    }
}
