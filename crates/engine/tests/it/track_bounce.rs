#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

use craft_audio::{AudioBuffer, decode};
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, Clip, FileFormat, Insert, TrackId, TrackKind};
use std::sync::Arc;

fn track(e: &mut Engine, name: &str, level: f32) -> TrackId {
    let s = e.session_mut();
    let sample_rate = s.sample_rate.hz();
    let source = io::add_source(s, name, AudioBuffer { sample_rate, channels: vec![vec![level; 256]] }, None, FileFormat::Wav);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let clip = Clip::audio(s.new_clip_id(), name, source, 0, 0, 256);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    track
}

#[test]
fn bounce_single_roundtrips_audio_and_keeps_current_document_and_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("track.wav");
    let mut e = Engine::default();
    let id = track(&mut e, "Vocal", 0.25);
    let snapshot = e.session_arc();
    let revision = e.revision;
    let undo = e.undo_label().map(str::to_string);
    let params = json!({"track": id, "path": path, "render_pan": false, "bit_depth": "32f", "start": 32, "end": 128});
    let (manifest, result) = (e.execute("track.bounce_preview", &params).unwrap(), e.execute("track.bounce", &params).unwrap());
    assert_eq!(manifest["ready"], true);
    assert_eq!(result["delivered"], true);
    let (_, decoded) = decode(&std::fs::read(path).unwrap(), None).unwrap();
    assert_eq!(decoded.channels, [vec![0.25; 96]]);
    assert!(Arc::ptr_eq(&snapshot, &e.session_arc()));
    assert_eq!(e.revision, revision);
    assert_eq!(e.undo_label(), undo.as_deref());
    assert!(e.path.is_none());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn a_bus_input_keeps_the_source_clip_at_its_own_position_across_bounce_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("print.wav");
    let mut e = Engine::default();
    let s = e.session_mut();
    let sample_rate = s.sample_rate.hz();
    let ramp: Vec<f32> = (0..4096).map(|i| i as f32 / 8192.0).collect();
    let source = io::add_source(s, "Print", AudioBuffer { sample_rate, channels: vec![ramp.clone()] }, None, FileFormat::Wav);
    let bus = s.add_bus("Mix", ChannelFormat::Mono);
    let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Print"));
    let clip = Clip::audio(s.new_clip_id(), "Print", source, 0, 0, 4096);
    let track = s.track_mut(id).unwrap();
    track.mixer.input = soundcraft_model::Route::Bus(bus);
    track.playlist_mut().unwrap().clips.push(clip);
    let params = json!({"track": id, "path": path, "render_pan": false, "bit_depth": "32f", "start": 317, "end": 3801});
    e.execute("track.bounce", &params).unwrap();
    let (_, decoded) = decode(&std::fs::read(path).unwrap(), None).unwrap();
    assert_eq!(decoded.channels.len(), 1);
    assert_eq!(decoded.channels[0], ramp[317..3801]);
}

#[test]
fn render_volume_changes_only_fader_gain_not_inserts_or_mute() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::default();
    let id = track(&mut e, "Processed vocal", 0.25);
    let mixer = &mut e.session_mut().track_mut(id).unwrap().mixer;
    mixer.inserts[0] = Some(Insert::new("invert"));
    mixer.volume_db = -6.0;

    for (name, render_volume, muted, expected) in [
        ("no-fader", false, false, -0.25),
        ("with-fader", true, false, -0.25 * 10.0_f32.powf(-6.0 / 20.0)),
        ("muted-no-fader", false, true, 0.0),
        ("muted-with-fader", true, true, 0.0),
    ] {
        e.session_mut().track_mut(id).unwrap().mixer.mute = muted;
        let path = dir.path().join(format!("{name}.wav"));
        let params = json!({"track": id, "path": path, "render_pan": false, "render_volume": render_volume, "bit_depth": "32f"});
        assert_eq!(e.execute("track.bounce", &params).unwrap()["delivered"], true);
        let (_, actual) = decode(&std::fs::read(path).unwrap(), None).unwrap();
        assert_eq!(actual.channels.len(), 1);
        assert_eq!(actual.frames(), 256);
        assert!(actual.channels[0].iter().all(|sample| (*sample - expected).abs() < 1e-6), "{name}: {:?}", actual.channels[0]);
    }
}

#[test]
fn track_bounce_delivery_respects_the_checked_write_root() {
    let dir = tempfile::tempdir().unwrap();
    let allowed = dir.path().join("allowed");
    std::fs::create_dir(&allowed).unwrap();
    let mut e = Engine::default();
    let id = track(&mut e, "Vocal", 0.25);
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[], &[&allowed]).unwrap();
    let outside = dir.path().join("outside.wav");
    let inside = allowed.join("inside.wav");
    soundcraft_engine::file_access::confine(roots.as_ref(), || {
        let denied = e.execute("track.bounce", &json!({"track": id, "path": outside})).unwrap_err();
        assert!(denied.to_string().contains("outside the"), "{denied}");
        assert_eq!(e.execute("track.bounce", &json!({"track": id, "path": inside})).unwrap()["delivered"], true);
    });
    assert!(!outside.exists());
    assert!(inside.is_file());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(allowed).unwrap().count(), 1);
}

#[test]
fn batch_delivers_new_folder_and_cannot_replace_existing_file_or_directory() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("delivery");
    let mut e = Engine::default();
    let a = track(&mut e, "same name", 0.25);
    let b = track(&mut e, "same name", 0.5);
    let params = json!({"tracks": [a, b], "dir": target, "format": "flac", "render_pan": false, "dither": false});
    assert_eq!(e.execute("track.bounce", &params).unwrap()["files"].as_array().unwrap().len(), 2);
    let mut levels: Vec<_> = std::fs::read_dir(&target)
        .unwrap()
        .map(|file| {
            let path = file.unwrap().path();
            assert_eq!(path.extension().unwrap(), "flac");
            decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels[0][0]
        })
        .collect();
    levels.sort_by(f32::total_cmp);
    assert_eq!(levels, [0.25, 0.5]);
    assert!(e.execute("track.bounce", &params).is_err());
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 2);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    let existing = dir.path().join("existing.wav");
    std::fs::write(&existing, b"keep").unwrap();
    assert!(e.execute("track.bounce", &json!({"track": a, "path": existing})).is_err());
    assert_eq!(std::fs::read(existing).unwrap(), b"keep");
}

#[test]
fn stale_format_path_and_cancellation_errors_leave_destination_clean() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("delivery");
    let mut e = Engine::default();
    let a = track(&mut e, "Voice", 0.25);
    let b = track(&mut e, "Other", 0.5);
    let p = json!({"tracks": [a, b], "dir": target, "render_pan": false});
    let snapshot = e.session_arc();
    let calls = std::cell::Cell::new(0);
    let err = soundcraft_engine::cmd::track_bounce_job(&e, &p)
        .unwrap()
        .deliver(|| {
            calls.set(calls.get() + 1);
            // The first file has been fully staged by the next track's first check.
            calls.get() >= 6
        })
        .unwrap_err();
    assert!(err.to_string().contains("cancel"));
    assert!(!target.exists());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(Arc::ptr_eq(&snapshot, &e.session_arc()));

    for params in [
        json!({"track": a, "path": dir.path().join("bad.aif"), "format": "wav"}),
        json!({"track": a, "path": dir.path().join("bad.flac"), "bit_depth": "32f"}),
        json!({"track": a, "path": dir.path().join("missing/bad.wav")}),
        json!({"track": a, "path": dir.path().join("stale.wav"), "expected_revision": e.revision + 1}),
    ] {
        assert!(e.execute("track.bounce", &params).is_err());
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn commit_remains_a_separate_undoable_edit() {
    let mut e = Engine::default();
    let a = track(&mut e, "Voice", 0.25);
    let tracks = e.session().tracks.len();
    e.execute("track.commit", &json!({"track": a})).unwrap();
    assert_eq!(e.session().tracks.len(), tracks + 1);
    assert_eq!(e.undo_label(), Some("Commit..."));
}

// The files are encoded in sequence. Their combined estimate is not the peak.
#[test]
fn preview_accepts_ten_minute_long_parts_and_one_eight_minute_track() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::default();
    let ids: Vec<_> = (0..10).map(|i| track(&mut e, &format!("Part {i}"), 0.25)).collect();
    let minute = i64::from(e.session().sample_rate.hz()) * 60;
    for params in [
        json!({"tracks":ids,"dir":dir.path().join("Parts"),"start":0,"end":minute,"render_pan":true}),
        json!({"track":ids[0],"path":dir.path().join("Long.wav"),"start":0,"end":minute*8,"render_pan":true}),
    ] {
        let preview = e.execute("track.bounce_preview", &params).unwrap();
        assert_eq!(preview["ready"], true, "{}", preview["issues"]);
        assert_eq!(preview["files"].as_array().unwrap().len(), if params.get("dir").is_some() { 10 } else { 1 });
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
