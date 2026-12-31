//! The status line names third-party plugins that don't play as the session has them.

use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, FileFormat, Insert, TrackKind};
use soundcraft_playback::Player;
use soundcraft_ui_egui::{Services, SoundApp, dialogs};

const NOT_INSTALLED: &str = "clap:org.soundcraft.test.not-installed";

/// The gain plugin with settings that it refuses.
fn refusing() -> Insert {
    let mut insert = Insert::new("clap:org.soundcraft.test.gain");
    insert.set_state_bytes(&[0xff; 16]);
    insert
}

/// The app with a real player.
fn app() -> Harness<'static, SoundApp> {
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
    h
}

/// A session with a track for each of `inserts`, with that plugin.
fn with_plugins(inserts: &[(&str, Insert)]) -> Engine {
    let mut e = Engine::default();
    for (track, insert) in inserts {
        let id = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(track));
        e.session_mut().track_mut(id).unwrap().mixer.inserts[0] = Some(insert.clone());
    }
    e
}

/// The app after such a session, called `name`, was opened.
fn opened(name: &str, inserts: &[(&str, Insert)]) -> Harness<'static, SoundApp> {
    let mut h = app();
    open(&mut h, name, inserts, "");
    h
}

/// Opens such a session, called `name`, in `h`. Before the next frame, `status`, if any, is said on the status line.
fn open(h: &mut Harness<'_, SoundApp>, name: &str, inserts: &[(&str, Insert)], status: &str) {
    open_and(h, name, inserts, |app| {
        if !status.is_empty() {
            app.ui.say(status.into());
        }
    });
}

/// Opens such a session, called `name`, in `h`, and does `meanwhile` before the next frame.
fn open_and(h: &mut Harness<'_, SoundApp>, name: &str, inserts: &[(&str, Insert)], meanwhile: impl FnOnce(&mut SoundApp)) {
    open_saved(h, name, with_plugins(inserts), meanwhile);
}

/// Saves the session of `saved` as `name`, opens it in `h`, and does `meanwhile` before the next frame.
fn open_saved(h: &mut Harness<'_, SoundApp>, name: &str, mut saved: Engine, meanwhile: impl FnOnce(&mut SoundApp)) {
    crate::track_preset_state::install_clap_fixture();
    let _hosts = crate::plugin_manager::scanning_hosts();
    let dir = std::env::temp_dir().join(format!("soundcraft-plugin-trouble-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.scraft"));
    saved.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
    h.state_mut().run("session.open", json!({"path": path.to_string_lossy()})).unwrap();
    meanwhile(h.state_mut());
    h.run_steps(2);
    let _ = std::fs::remove_dir_all(&dir);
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
    assert_said(&h, &format!("Opened one. {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

#[test]
fn an_opened_session_names_a_plugin_that_refuses_its_saved_settings() {
    let h = opened("refusing", &[("Vox", refusing())]);
    assert_said(&h, "Opened refusing. Fixture Gain on Vox didn't accept its saved settings and plays with its defaults.");
}

/// The plugin loads, but has more ports than SoundCraft offers, so it isn't started.
#[test]
fn an_opened_session_names_a_plugin_that_does_not_start() {
    let h = opened("inert", &[("Vox", Insert::new("clap:org.soundcraft.test.wide65ports"))]);
    assert_said(&h, "Opened inert. Fixture Wide 65 ports on Vox isn't installed or didn't load, so the session plays without it.");
}

/// In the browser, opening a session says how much of its media is missing.
#[test]
fn the_plugins_of_an_opened_session_are_named_behind_its_missing_media() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    let mut saved = with_plugins(&[("Vox", Insert::new(NOT_INSTALLED))]);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]] };
    soundcraft_engine::io::add_source(saved.session_mut(), "take", audio, None, FileFormat::Wav);
    let bytes = saved.session().to_json().unwrap().into_bytes();
    let mut h = app();
    dialogs::open_session_bytes(h.state_mut(), "Song.scraft".into(), bytes);
    h.run_steps(2);
    assert_said(
        &h,
        &format!("Opened Song.scraft (1 missing media). {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."),
    );
}

/// It may be said only once, too: that an audio device is gone, say.
#[test]
fn the_plugins_are_named_behind_what_else_the_status_line_was_just_given() {
    let mut h = app();
    open(&mut h, "meanwhile", &[("Vox", Insert::new(NOT_INSTALLED))], "Audio input: it is gone.");
    assert_said(&h, &format!("Audio input: it is gone. {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

/// A session that needs the audio input tries it again, which can fail as it did for the last one.
#[test]
fn the_plugins_are_named_behind_a_warning_given_again_in_the_same_words() {
    let mut h = app();
    open(&mut h, "before", &[], "Audio input: it is gone.");
    open(&mut h, "again", &[("Vox", Insert::new(NOT_INSTALLED))], "Audio input: it is gone.");
    assert_said(&h, &format!("Audio input: it is gone. {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

#[test]
fn the_plugins_are_named_in_place_of_what_the_status_line_said_before() {
    let mut h = app();
    open(&mut h, "before", &[], "Audio input: it is gone.");
    open(&mut h, "after", &[("Vox", Insert::new(NOT_INSTALLED))], "");
    assert_said(&h, &format!("Opened after. {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

#[test]
fn the_plugins_of_the_next_session_are_named_in_place_of_the_last_ones() {
    for said_with_the_last_ones in ["", "Audio input: it is gone."] {
        let mut h = app();
        open(&mut h, "first", &[("Vox", Insert::new(NOT_INSTALLED))], said_with_the_last_ones);
        open(&mut h, "second", &[("Bass", Insert::new("clap:org.soundcraft.test.not-here"))], "");
        assert_said(&h, "Opened second. clap:org.soundcraft.test.not-here on Bass isn't installed or didn't load, so the session plays without it.");
    }
}

/// A session saved from another one has the same plugin in the same slot. It is started anew, so it is named again.
#[test]
fn a_plugin_that_the_next_session_has_in_the_same_slot_is_named_again() {
    let mut h = app();
    for name in ["version-1", "version-2"] {
        open(&mut h, name, &[("Vox", Insert::new(NOT_INSTALLED))], "");
        assert_said(&h, &format!("Opened {name}. {NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
    }
}

/// On an inactive track, the plugin wouldn't play anyway.
#[test]
fn a_plugin_on_an_inactive_track_is_named_once_the_track_is_active() {
    let _hosts = crate::plugin_manager::scanning_hosts();
    let mut saved = with_plugins(&[("Vox", Insert::new(NOT_INSTALLED))]);
    saved.execute("track.make_inactive", &json!({"tracks": ["Vox"], "inactive": true})).unwrap();
    let mut h = app();
    dialogs::open_session_bytes(h.state_mut(), "Song.scraft".into(), saved.session().to_json().unwrap().into_bytes());
    h.run_steps(2);
    assert!(!h.state().ui.status.contains(NOT_INSTALLED), "{}", h.state().ui.status);
    h.state_mut().run("track.make_inactive", json!({"tracks": ["Vox"], "inactive": false})).unwrap();
    h.run_steps(2);
    assert_said(&h, &format!("{NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

/// A frozen track is heard with the plugins it was rendered with, on another computer say.
#[test]
fn a_plugin_on_a_frozen_track_is_named_once_the_track_is_unfrozen() {
    let mut saved = with_plugins(&[("Vox", Insert::new(NOT_INSTALLED))]);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]; 2] };
    let render = soundcraft_engine::io::add_source(saved.session_mut(), "Vox frozen", audio, None, FileFormat::Wav);
    let vox = saved.session().track_by_name("Vox").unwrap().id;
    soundcraft_mix::set_frozen_source(saved.session_mut(), vox, Some(render));
    let mut h = app();
    open_saved(&mut h, "frozen", saved, |_| ());
    assert!(h.state().engine.session().track_by_name("Vox").unwrap().frozen);
    assert_said(&h, "Opened frozen");
    h.state_mut().run("track.freeze", json!({"tracks": ["Vox"], "value": false})).unwrap();
    h.run_steps(2);
    assert_said(&h, &format!("{NOT_INSTALLED} on Vox isn't installed or didn't load, so the session plays without it."));
}

/// The next session may have nothing to say, so nothing would take the message's place.
#[test]
fn what_was_said_about_the_plugins_goes_with_their_session() {
    for (newer, kept) in [("", "Opened outgoing."), ("Audio input: it is gone.", "Audio input: it is gone.")] {
        let mut h = app();
        open(&mut h, "outgoing", &[("Vox", Insert::new(NOT_INSTALLED))], newer);
        assert!(h.state().ui.status.contains(NOT_INSTALLED));
        h.state_mut().run("session.new", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().ui.status, kept);
    }
}

/// The plugins are named behind the reason, which is about the same session.
#[test]
fn the_reason_of_a_refused_edit_goes_with_its_session_too() {
    let mut h = app();
    let mut reason = String::new();
    open_and(&mut h, "refused", &[("Vox", Insert::new(NOT_INSTALLED))], |app| {
        app.run("track.view", json!({"track": "Vox", "view": "nonsense"})).unwrap_err();
        reason.clone_from(&app.ui.status);
    });
    let status = &h.state().ui.status;
    assert!(!reason.is_empty() && status.starts_with(&reason) && status.contains(NOT_INSTALLED), "{status}");
    h.state_mut().run("session.new", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().ui.status, "");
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
            "Opened several. The session plays without 4 plugins that aren't installed or didn't load \
             ({NOT_INSTALLED} on Kick, {NOT_INSTALLED} on Snare, {NOT_INSTALLED} on Bass, …). \
             2 plugins didn't accept their saved settings and play with their defaults (Fixture Gain on Vox, Fixture Gain on Choir)."
        ),
    );
}
