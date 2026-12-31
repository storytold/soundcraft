//! Commit through a hosted plugin goes on behind the progress window, with the plugin on the UI thread.

use craft_audio::AudioBuffer;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind, b64};
use soundcraft_ui_egui::{Services, SoundApp};
use std::time::{Duration, Instant};

#[test]
fn a_commit_through_a_hosted_plugin_leaves_the_window_working() {
    crate::track_preset_state::install_clap_fixture();
    let len = 48_000 * 180;
    let mut e = soundcraft_engine::Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let tone = vec![vec![0.25; len]];
    let src = soundcraft_engine::io::add_source(s, "Vox", AudioBuffer { sample_rate: 48_000, channels: tone }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Vox", src, 0, 0, len as i64));
    s.edit.selected_tracks = vec![t];
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    // The plugin plays at one gain (then comes its mode) while the session holds an older one.
    let settings = |gain: f64| b64::encode(&[gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>());
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": settings(2.0)})).unwrap();
    let hold = |e: &mut soundcraft_engine::Engine, gain: f64| {
        let plugin = e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap();
        plugin.params.clear();
        plugin.state = Some(settings(gain));
    };
    hold(&mut e, 2.0);
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    hold(&mut e, 0.5);
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.work.wait = Duration::ZERO;
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(egui::vec2(1400.0, 900.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    let commit = |h: &mut egui_kittest::Harness<SoundApp>| {
        h.key_press_modifiers(egui::Modifiers::ALT | egui::Modifiers::SHIFT, egui::Key::C);
        h.run_steps(3);
        assert!(h.state().work.busy(), "{}", h.state().ui.status);
        assert_eq!(h.state().engine.session().tracks.len(), 1);
    };
    commit(&mut h);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(!h.state().work.busy() && h.state().engine.session().tracks.len() == 1);

    let finish = |h: &mut egui_kittest::Harness<SoundApp>| {
        let started = Instant::now();
        while h.state().work.busy() {
            h.step();
            assert!(started.elapsed() < Duration::from_secs(120), "{}", h.state().ui.status);
        }
    };
    // Settings that move while it runs wouldn't be heard in the new track, so it isn't made.
    commit(&mut h);
    hold(&mut h.state_mut().engine, 0.5);
    finish(&mut h);
    assert_eq!(h.state().engine.session().tracks.len(), 1);
    assert!(h.state().ui.status.contains("changed while"), "{}", h.state().ui.status);

    commit(&mut h);
    finish(&mut h);
    let s = h.state().engine.session();
    assert_eq!(s.tracks.len(), 2, "{}", h.state().ui.status);
    let made = s.pool.get(s.sources.last().unwrap().id).unwrap();
    let level = made.buffer.channels[0][len / 2];
    assert!((level - 0.5).abs() < 0.01, "it went through the plugin as it played: {level}");
}
