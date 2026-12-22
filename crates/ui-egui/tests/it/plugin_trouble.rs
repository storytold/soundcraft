//! The status line names third-party plugins that don't play as the session has them.

use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Insert, TrackKind};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp};

const NOT_INSTALLED: &str = "clap:org.soundcraft.test.not-installed";

/// The gain plugin with settings that it refuses.
fn refusing() -> Insert {
    let mut insert = Insert::new("clap:org.soundcraft.test.gain");
    insert.set_state_bytes(&[0xff; 16]);
    insert
}

/// The app with a real player, after the session called `name` was opened: a track for each of `inserts`, with that plugin.
fn opened(name: &str, inserts: &[(&str, Insert)]) -> Harness<'static, SoundApp> {
    crate::track_preset_state::install_clap_fixture();
    let _hosts = crate::plugin_manager::scanning_hosts();
    let mut saved = Engine::default();
    for (track, insert) in inserts {
        let id = saved.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(track));
        saved.session_mut().track_mut(id).unwrap().mixer.inserts[0] = Some(insert.clone());
    }
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-trouble-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.scraft"));
    saved.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();

    let e = Engine::default();
    let player = Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            SoundApp::new(e, Some(player), Services::default()),
        );
    h.run_steps(2);
    h.state_mut().run("session.open", json!({"path": path.to_string_lossy()})).unwrap();
    h.run_steps(2);
    let _ = std::fs::remove_dir_all(&dir);
    h
}

/// Shown, and heard by a screen reader.
#[track_caller]
fn assert_said(h: &Harness<'_, SoundApp>, message: &str) {
    assert_eq!(h.state().ui.status, message);
    assert!(h.query_by_role_and_label(Role::Status, message).is_some(), "announced");
}

#[test]
fn an_opened_session_names_a_plugin_that_is_not_installed() {
    let h = opened("one", &[("Kick", Insert::new("compressor")), ("Vox", Insert::new(NOT_INSTALLED))]);
    assert_said(&h, &format!("{NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

#[test]
fn an_opened_session_names_a_plugin_that_refuses_its_saved_settings() {
    let h = opened("refusing", &[("Vox", refusing())]);
    assert_said(&h, "Fixture Gain on Vox didn't accept its saved settings and plays with its defaults.");
}

#[test]
fn an_opened_session_counts_several_plugins_that_do_not_play_as_saved() {
    let tracks = ["Kick", "Snare", "Bass", "Keys"];
    let mut inserts: Vec<_> = tracks.map(|t| (t, Insert::new(NOT_INSTALLED))).into();
    inserts.extend(["Vox", "Choir"].map(|t| (t, refusing())));
    let h = opened("several", &inserts);
    assert_said(
        &h,
        &format!(
            "The session plays without 4 plugins that aren't installed or didn't load \
             ({NOT_INSTALLED} on Kick, {NOT_INSTALLED} on Snare, {NOT_INSTALLED} on Bass, …). \
             2 plugins didn't accept their saved settings and play with their defaults (Fixture Gain on Vox, Fixture Gain on Choir)."
        ),
    );
}
