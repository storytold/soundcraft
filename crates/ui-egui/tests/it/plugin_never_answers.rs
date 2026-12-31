//! A plugin that doesn't come back from giving its settings: the work is in a recovery copy meanwhile.

use serde_json::json;
use soundcraft_model::{ChannelFormat, Session, TrackKind, b64};
use soundcraft_ui_egui::{Services, SoundApp};
use std::time::Duration;

const PLUGIN: &str = "clap:org.soundcraft.test.gain";

/// Save waits for a plugin, and a recovery copy is written beside the song meanwhile, naming the plugin. Once the plugin
/// answers, Save goes on as if nothing had been, and the copy is gone.
#[test]
fn a_save_held_up_by_a_plugin_has_a_recovery_copy_until_it_goes_on() {
    crate::track_preset_state::install_clap_fixture();
    let dir = std::env::temp_dir().join(format!("sc-held-up-{}", std::process::id()));
    let (root, song) = (dir.join("Autosave"), dir.join("Song.scraft"));
    std::fs::create_dir_all(&dir).unwrap();
    // (the plugin's gain, then its mode)
    let settings = |gain: f64| [gain, 0.0].into_iter().flat_map(f64::to_le_bytes).collect::<Vec<u8>>();
    let mut e = soundcraft_engine::Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    for (slot, live) in [(0, 2.0), (1, 0.3125)] {
        e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": PLUGIN})).unwrap();
        e.execute("mix.insert_state", &json!({"track": t.0, "slot": slot, "state": b64::encode(&settings(live))})).unwrap();
    }
    let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
    // The session has older settings than the plugins play with.
    for insert in e.session_mut().track_mut(t).unwrap().mixer.inserts.iter_mut().flatten() {
        insert.set_state_bytes(&settings(0.5));
    }
    let mut app = SoundApp::new(e, Some(player), Services::default());
    app.autosave_dir = Some(root.clone());
    app.set_plugin_answer_time(Duration::from_millis(50));
    let stored = |s: &Session| s.track(t).unwrap().mixer.inserts.iter().flatten().map(|i| i.state_bytes().unwrap()).collect::<Vec<_>>();

    // The second plugin is held until the copy is there, and what is on the disk then has been looked at.
    let hold = std::env::temp_dir().join(format!("soundcraft-clap-hold-{}", std::process::id()));
    std::fs::write(&hold, "0.3125").unwrap();
    let looks = std::thread::spawn({
        let (root, song) = (root.clone(), song.clone());
        move || {
            let folders = || std::fs::read_dir(&root).into_iter().flatten().flatten().map(|d| d.path());
            let found = (0..4_000).find_map(|_| {
                std::thread::sleep(Duration::from_millis(5));
                let folder = folders().find(|d| d.join("unanswered-plugin.json").is_file())?;
                let named = std::fs::read_to_string(folder.join("unanswered-plugin.json")).ok()?;
                // (the name is there first, then the copy)
                let copy = Session::from_json(&std::fs::read_to_string(folder.join("session.scraft")).ok()?).ok()?;
                Some((named, copy, folder))
            });
            let saved = song.exists();
            std::fs::remove_file(hold).unwrap();
            (found, saved)
        }
    });
    app.run("session.save_as", json!({"path": song})).unwrap();
    let (found, saved) = looks.join().unwrap();
    let (named, copy, folder) = found.expect("a recovery copy");
    assert!(named.contains("Vox"), "{named}");
    let kept = stored(&copy);
    // Slots are asked in no fixed order: the first has its live settings when it was asked before the one that hangs.
    assert!(kept[0] == settings(2.0) || kept[0] == settings(0.5), "{kept:?}");
    assert_eq!(kept[1], settings(0.5), "the last known settings, not none");
    assert!(!saved, "the song isn't written before every plugin has answered");

    let song = Session::from_json(&std::fs::read_to_string(&song).unwrap()).unwrap();
    assert_eq!(stored(&song), [settings(2.0), settings(0.3125)]);
    drop(app);
    // (one that only holds what the song holds isn't offered: the files themselves are gone)
    assert!(!folder.join("session.scraft").exists(), "the copy is still there");
    let _ = std::fs::remove_dir_all(&dir);
}
