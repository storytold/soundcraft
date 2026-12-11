//! A basic folder only groups tracks: a session holding one opens, plays its members through
//! their own outputs and saves back at the format version that declares it. Creating one is not
//! offered yet, so `track.new` refuses the kind.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::io::{add_source, open_session, save_session};
use soundcraft_model::{BusId, ChannelFormat, Clip, FileFormat, Route, Session, TrackId, TrackKind};
use soundcraft_time::Range;
use std::path::PathBuf;

const FRAMES: usize = 4800;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// An audio track playing a steady level for `FRAMES` samples.
fn dc_track(s: &mut Session, name: &str, level: f32) -> TrackId {
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let rate = s.sample_rate.hz();
    let source = add_source(s, name, craft_audio::AudioBuffer { sample_rate: rate, channels: vec![vec![level; FRAMES]] }, None, FileFormat::Wav);
    let clip = Clip::audio(s.new_clip_id(), name, source, 0, 0, FRAMES as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    track
}

fn declared_version(path: &std::path::Path) -> Option<u64> {
    let text = std::fs::read_to_string(path).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["format_version"].as_u64()
}

fn peak(s: &Session) -> f32 {
    soundcraft_dsp::offline::peak(&soundcraft_mix::render_range(s, Range::new(0, FRAMES as i64), 512))
}

/// A session saved with a basic folder and two members opens with the folder and its members
/// intact, plays the members through their own outputs as loud as without the folder, and
/// saves back declaring version 4.
#[test]
fn a_basic_folder_session_opens_plays_its_members_and_saves_as_v4() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let snare = dc_track(s, "Snare", 0.125);
    let without_folder = peak(s);
    assert!(without_folder > 0.0);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    for member in [kick, snare] {
        s.track_mut(member).unwrap().folder = Some(drums);
    }
    let dir = scratch("basic-folder");
    let path = dir.join("Folders.scraft");
    save_session(&mut e, path.to_str().unwrap()).unwrap();
    assert_eq!(declared_version(&path), Some(4));

    let mut opened = Engine::default();
    assert!(open_session(&mut opened, &path).unwrap().is_empty(), "every member's audio loads");
    let s = opened.session();
    let folder = s.tracks.iter().find(|t| t.name == "Drums").unwrap();
    assert_eq!(folder.kind, TrackKind::BasicFolder);
    let members: Vec<&str> = s.tracks.iter().filter(|t| t.folder == Some(folder.id)).map(|t| t.name.as_str()).collect();
    assert_eq!(members, ["Kick", "Snare"]);
    assert!(s.tracks.iter().filter(|t| t.folder == Some(folder.id)).all(|t| t.mixer.output == Route::Main));
    assert!((peak(s) - without_folder).abs() < 1e-6, "the members play through the folder unchanged");

    let again = dir.join("Folders again.scraft");
    save_session(&mut opened, again.to_str().unwrap()).unwrap();
    assert_eq!(declared_version(&again), Some(4));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Moving a track into a basic folder groups it without rerouting it, even when a session file
/// gave the folder a bus input: only a routing folder sums its members.
#[test]
fn moving_into_a_basic_folder_keeps_the_tracks_own_output() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    let bus: BusId = s.add_bus("Drums Bus", ChannelFormat::Stereo);
    s.track_mut(drums).unwrap().mixer.input = Route::Bus(bus);
    e.execute("track.move_to_folder", &json!({"folder": drums.0, "tracks": [kick.0]})).unwrap();
    let moved = e.session().track(kick).unwrap();
    assert_eq!((moved.folder, &moved.mixer.output), (Some(drums), &Route::Main));
}

/// `track.new` refuses a basic folder, by id or label, alone or in a row, and leaves the
/// session and history untouched.
#[test]
fn track_new_refuses_a_basic_folder() {
    for params in [
        json!({"kind": "basic_folder"}),
        json!({"kind": "Basic Folder Track", "count": 2}),
        json!({"rows": [{"kind": "audio"}, {"kind": "basic_folder"}]}),
    ] {
        let mut e = Engine::default();
        let before = e.session().to_json().unwrap();
        let err = e.execute("track.new", &params).unwrap_err().to_string();
        assert!(err.contains("not supported"), "{params}: {err}");
        assert_eq!(e.session().to_json().unwrap(), before, "{params}");
        assert!(!e.can_undo(), "{params}");
    }
}

/// Solo and mute skip a basic folder, which has no audio path, and refuse when it is all they
/// were given, rather than storing a flag that does nothing.
#[test]
fn solo_and_mute_skip_a_basic_folder() {
    for cmd in ["mix.solo", "mix.mute"] {
        let mut e = Engine::default();
        let s = e.session_mut();
        let kick = dc_track(s, "Kick", 0.25);
        let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
        s.track_mut(kick).unwrap().folder = Some(drums);
        let before = e.session().to_json().unwrap();
        let err = e.execute(cmd, &json!({"tracks": [drums.0]})).unwrap_err().to_string();
        assert!(err.contains("no audio path"), "{cmd}: {err}");
        assert_eq!(e.session().to_json().unwrap(), before, "{cmd}");

        e.execute(cmd, &json!({"tracks": [drums.0, kick.0], "value": true})).unwrap();
        let flag = |t: TrackId| {
            let m = &e.session().track(t).unwrap().mixer;
            if cmd == "mix.solo" { m.solo } else { m.mute }
        };
        assert!(flag(kick), "{cmd}: the member takes it");
        assert!(!flag(drums), "{cmd}: the folder does not");
    }
}
