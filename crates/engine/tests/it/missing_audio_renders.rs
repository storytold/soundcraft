//! A clip whose file is missing plays silence until the file is back. No command turns that silence
//! into the clip's audio: the clip would stay silent after the file is back.

use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, TrackKind};
use std::path::Path;

/// A saved session with a clip whose file has gone away, opened again.
fn with_missing_audio(dir: &Path) -> (Engine, u64, ClipId) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
    let source = io::add_source(s, "Take", buf, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(id, "Take", source, 0, 0, 48_000));
    let path = dir.join("Song.scraft");
    io::save_session(&mut e, &path.to_string_lossy()).unwrap();
    std::fs::remove_file(dir.join("Audio Files/Take.wav")).unwrap();
    let mut e = Engine::default();
    assert_eq!(io::open_session(&mut e, &path).unwrap().len(), 1);
    (e, track.0, id)
}

#[test]
fn commands_that_make_new_audio_refuse_a_clip_whose_file_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut e, track, clip) = with_missing_audio(dir.path());
    let out = dir.path().join("clips");
    let range = json!({"tracks": [track], "start": 0, "end": 48_000});
    let clips = |mut p: Value| {
        p["clips"] = json!([clip.0]);
        p
    };
    let commands = [
        ("edit.consolidate", range.clone()),
        ("edit.strip_silence", range),
        ("track.commit", json!({"tracks": [track]})),
        ("clip.gain_render", clips(json!({}))),
        ("clip.effects_render", clips(json!({}))),
        ("audiosuite.process", clips(json!({"process": "reverse"}))),
        ("file.export_clips", clips(json!({"dir": out}))),
        ("file.export_clip_groups", clips(json!({"path": out.join("Group.scgrp")}))),
    ];
    let before = e.session().clone();
    for (command, params) in commands {
        let result = e.execute(command, &params);
        assert!(result.as_ref().is_err_and(|err| err.to_string().contains("`Take`")), "{command}: {result:?}");
        assert_eq!(e.session().tracks, before.tracks, "{command}");
    }
    assert!(!out.exists(), "nothing was exported");
}

#[test]
fn consolidate_still_works_beside_a_clip_whose_file_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut e, track, _) = with_missing_audio(dir.path());
    let range = json!({"tracks": [track], "start": 48_000, "end": 96_000});
    assert_eq!(e.execute("edit.consolidate", &range).unwrap()["consolidated"], 1);
}

/// Commit needs the impulse response of an IR Reverb that is on. One that is bypassed isn't heard.
#[test]
fn commit_refuses_a_missing_sample_only_where_it_is_heard() {
    let dir = tempfile::tempdir().unwrap();
    let (mut e, _, _) = with_missing_audio(dir.path());
    let s = e.session_mut();
    let gone = s.sources[0].id;
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Guitar"));
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
    let source = io::add_source(s, "Riff", buf, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(id, "Riff", source, 0, 0, 4_800));
    e.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    for bypass in [false, true] {
        let reverb = e.session_mut().track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap();
        (reverb.sample, reverb.bypass) = (Some(gone), bypass);
        assert_eq!(e.execute("track.commit", &json!({"tracks": [track.0]})).is_ok(), bypass);
    }
}
