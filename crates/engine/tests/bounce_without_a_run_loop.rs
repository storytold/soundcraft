//! A bounce in a program whose main thread runs no loop, as `soundcraft-cli`: an instrument that only plays after work
//! on that thread is heard, and one that such work silences is, too (`harness = false`: plugins only get that work on
//! the process main thread). Elsewhere than on macOS both just play.
#[path = "../../vst3-host/tests/common/fixture.rs"]
mod common;

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, Insert, Route, SendSlot, TrackKind};

/// A session with a track for each of the instruments, with a note from the start on.
fn session(instruments: &[&str]) -> Engine {
    let found = soundcraft_vst3_host::scan_paths(&[common::fixture_dir().to_path_buf()]);
    let mut e = Engine::default();
    let s = e.session_mut();
    for name in instruments {
        let id = found.iter().find(|d| d.name == format!("Fixture {name} Synth")).expect("fixture").id.clone();
        let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some(name));
        let clip = s.new_clip_id();
        let mut notes = soundcraft_midi::Sequence::default();
        notes.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 9600 });
        let track = s.track_mut(t).unwrap();
        track.instrument = Some(Insert::new(id));
        track.playlist_mut().unwrap().clips.push(Clip::midi(clip, "note", 0, 96_000, notes));
    }
    e
}

/// The tracks a reply says were silent.
fn silent(reply: &Value) -> Vec<&str> {
    let tracks: Vec<_> = reply["silent_instruments"].as_array().into_iter().flatten().filter_map(|i| i["track"].as_str()).collect();
    assert_eq!(tracks.is_empty(), reply.get("warning").is_none(), "{reply}");
    tracks
}

/// Whether the file at `path` has sound from its first sample to its last.
fn plays_throughout(path: &std::path::Path) -> bool {
    let (_, audio) = craft_audio::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap();
    audio.channels.iter().all(|c| !c.is_empty() && c.iter().all(|v| v.abs() > 0.01))
}

fn main() {
    soundcraft_vst3_host::register_ui_thread();
    // nextest lists custom-harness tests with `--list`; each binary here is one test.
    if std::env::args().any(|a| a == "--list") {
        println!("bounce_without_a_run_loop: test");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Mix.wav");
    let bounce = |e: &mut Engine, more: Value| {
        let mut params = json!({"path": path, "end": 48_000, "replace": true});
        params.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        e.execute("file.bounce_mix", &params).unwrap()
    };

    for one in ["Late", "Shy"] {
        for how in [json!({}), json!({"normalize": true})] {
            let reply = bounce(&mut session(&[one]), how.clone());
            assert!(silent(&reply).is_empty() && plays_throughout(&path), "{one} {how}: {reply}");
        }
    }

    // No way of bouncing has both: the one that is heard without the work stays, and the other is named.
    let mut both = session(&["Late", "Shy"]);
    let reply = bounce(&mut both, json!({}));
    let lost: &[&str] = if cfg!(target_os = "macos") { &["Late"] } else { &[] };
    assert_eq!(silent(&reply), lost);
    assert!(plays_throughout(&path), "{reply}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "the try that was not kept leaves nothing behind");

    // Each stem is bounced the way its own instrument needs.
    let reply = both.execute("file.bounce_stems", &json!({"dir": dir.path().join("stems"), "end": 48_000})).unwrap();
    let files = reply["files"].as_array().unwrap();
    assert!(silent(&reply).is_empty() && files.len() == 2, "{reply}");
    assert!(files.iter().all(|f| plays_throughout(f.as_str().unwrap().as_ref())), "{reply}");

    // So is that of a muted track, which has one only when its send is heard.
    for one in ["Late", "Shy"] {
        let mut sends = session(&[one]);
        let s = sends.session_mut();
        let bus = s.add_bus("Verb", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let t = s.tracks[0].id;
        let mixer = &mut s.track_mut(t).unwrap().mixer;
        mixer.mute = true;
        mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(bus)) });
        let reply = sends.execute("file.bounce_stems", &json!({"dir": dir.path().join(one), "end": 48_000})).unwrap();
        let files = reply["files"].as_array().unwrap();
        assert!(silent(&reply).is_empty() && files.len() == 1, "{one}: {reply}");
        assert!(plays_throughout(files[0].as_str().unwrap().as_ref()), "{one}: {reply}");

        // With its insert turned all the way down there is no stem, but the instrument did play.
        let mut down = Insert::new("gain");
        down.params.insert("gain".into(), -144.0);
        sends.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(down);
        let reply = sends.execute("file.bounce_stems", &json!({"dir": dir.path().join("down"), "end": 48_000})).unwrap();
        assert!(silent(&reply).is_empty() && reply["files"] == json!([]), "{one}: {reply}");
    }

    // A plugin that is switched off is named also when the second try is the one that is kept.
    use soundcraft_dsp::plugin_activity::{Action, Note, hold};
    hold(&[Note { plugin: "Fixture Shy Synth".into(), format: "VST3".into(), action: Action::SetUp }]);
    let reply = bounce(&mut both, json!({}));
    assert_eq!(reply["left_out"], json!(["Fixture Shy Synth"]), "{reply}");
    assert!(reply.get("silent_instruments").is_none() && plays_throughout(&path), "{reply}");
    println!("bounce_without_a_run_loop: ok");
}
