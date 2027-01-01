//! A basic folder only groups tracks: a session holding one opens, plays its members through
//! their own outputs and saves back at the format version that declares it. `track.new` makes one
//! without the bus a routing folder gets.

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

/// `track.new` makes a basic folder, by id or in a row, that takes members without changing how
/// they sound: it brings no bus, unlike a routing folder. One Undo removes it.
#[test]
fn track_new_makes_a_basic_folder_that_leaves_the_mix_alone() {
    for params in [json!({"kind": "basic_folder", "name": "Drums"}), json!({"rows": [{"kind": "basic_folder", "name": "Drums"}]})] {
        let mut e = Engine::default();
        let kick = dc_track(e.session_mut(), "Kick", 0.25);
        let (alone, buses) = (peak(e.session()), e.session().busses.len());
        let made = e.execute("track.new", &params).unwrap();
        let drums = TrackId(made["tracks"][0].as_u64().unwrap());
        let folder = e.session().track(drums).unwrap();
        assert_eq!((folder.kind, folder.name.as_str(), &folder.mixer.input), (TrackKind::BasicFolder, "Drums", &Route::None), "{params}");
        assert_eq!(e.session().busses.len(), buses, "{params}: no bus");

        e.execute("track.move_to_folder", &json!({"folder": drums.0, "tracks": [kick.0]})).unwrap();
        let member = e.session().track(kick).unwrap();
        assert_eq!((member.folder, &member.mixer.output), (Some(drums), &Route::Main), "{params}");
        assert!((peak(e.session()) - alone).abs() < 1e-6, "{params}: the member sounds as before");

        assert!(e.undo() && e.undo(), "{params}: one step for the move, one for the folder");
        assert!(e.session().track(drums).is_none(), "{params}: Undo removes the folder");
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

/// A kick and its basic folder, both in one mix group that links volume, mute, solo and record.
fn grouped_folder() -> (Engine, TrackId, TrackId) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    s.track_mut(kick).unwrap().folder = Some(drums);
    e.execute("track.group", &json!({"tracks": [drums.0, kick.0]})).unwrap();
    (e, kick, drums)
}

/// In a mix group, a basic folder neither leads a change to its audible siblings nor follows one.
#[test]
fn a_grouped_basic_folder_neither_leads_nor_follows_mixer_changes() {
    let (mut e, kick, drums) = grouped_folder();
    let before = e.session().to_json().unwrap();
    for (cmd, params) in [
        ("mix.volume", json!({"tracks": [drums.0], "delta_db": -6.0})),
        ("mix.mute", json!({"tracks": [drums.0], "value": true})),
        ("mix.solo", json!({"tracks": [drums.0], "value": true})),
    ] {
        let err = e.execute(cmd, &params).unwrap_err().to_string();
        assert!(err.contains("no audio path"), "{cmd}: {err}");
    }
    assert_eq!(e.session().to_json().unwrap(), before, "the grouped kick did not move");

    e.execute("mix.volume", &json!({"tracks": [kick.0], "delta_db": -6.0})).unwrap();
    e.execute("mix.mute", &json!({"tracks": [kick.0], "value": true})).unwrap();
    let (k, d) = (&e.session().track(kick).unwrap().mixer, &e.session().track(drums).unwrap().mixer);
    assert!(k.volume_db < d.volume_db && k.mute && !d.mute, "the folder does not follow its group");
}

/// Input monitoring and record enable skip a basic folder, which has no input to hear, and refuse
/// when it is the only target, so a stored flag cannot keep the stopped engine rendering.
#[test]
fn input_monitoring_and_record_enable_skip_a_basic_folder() {
    for (cmd, flag) in
        [("mix.input_monitor", (|m: &soundcraft_model::Mixer| m.input_monitor) as fn(&_) -> bool), ("mix.record_arm", |m| m.record_arm)]
    {
        let mut e = Engine::default();
        let s = e.session_mut();
        let kick = dc_track(s, "Kick", 0.25);
        let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
        let err = e.execute(cmd, &json!({"tracks": [drums.0]})).unwrap_err().to_string();
        assert!(err.contains("no audio path"), "{cmd}: {err}");
        e.execute(cmd, &json!({"tracks": [drums.0, kick.0], "value": true})).unwrap();
        let s = e.session();
        assert!(flag(&s.track(kick).unwrap().mixer) && !flag(&s.track(drums).unwrap().mixer), "{cmd}");
    }
}

/// An exclusive solo on another track leaves a basic folder's stored flag alone: it plays no part
/// in the solo.
#[test]
fn an_exclusive_solo_leaves_a_basic_folders_stored_flag() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    s.track_mut(drums).unwrap().mixer.solo = true;
    e.execute("mix.solo", &json!({"tracks": [kick.0], "value": true, "exclusive": true})).unwrap();
    assert!(e.session().track(drums).unwrap().mixer.solo);
}

/// A basic folder has no output or sends, so it can't be routed to another track; the tracks beside it are.
#[test]
fn route_to_track_skips_a_basic_folder() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let output = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.output.clone();
    let stored = output(&e, drums);
    let err = e.execute("track.route_to_track", &json!({"track": drums.0, "destination": verb.0})).unwrap_err().to_string();
    assert!(err.contains("no audio path"), "{err}");
    e.execute("track.route_to_track", &json!({"tracks": [drums.0, kick.0], "destination": verb.0})).unwrap();
    assert_eq!(output(&e, kick), e.session().track(verb).unwrap().mixer.input);
    assert_eq!(output(&e, drums), stored);
}

/// A basic folder has no automation lane to show: `track.view` refuses an automation view on it
/// alone and skips it beside an audible track.
#[test]
fn track_view_refuses_an_automation_view_on_a_basic_folder() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    let stored = e.session().track(drums).unwrap().view.clone();
    let err = e.execute("track.view", &json!({"tracks": [drums.0], "view": "pan"})).unwrap_err().to_string();
    assert!(err.contains("no audio path"), "{err}");
    e.execute("track.view", &json!({"tracks": [drums.0, kick.0], "view": "pan"})).unwrap();
    let s = e.session();
    assert_eq!((s.track(kick).unwrap().view.as_str(), s.track(drums).unwrap().view.as_str()), ("pan", stored.as_str()));
}

/// A basic folder has nothing to automate: `mix.automation_mode` refuses it alone, changing
/// nothing, and beside an audible track sets only that track.
#[test]
fn automation_mode_refuses_a_basic_folder() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    s.track_mut(kick).unwrap().folder = Some(drums);
    let before = e.session().to_json().unwrap();
    let err = e.execute("mix.automation_mode", &json!({"tracks": [drums.0], "mode": "write"})).unwrap_err().to_string();
    assert!(err.contains("no audio path"), "{err}");
    assert_eq!(e.session().to_json().unwrap(), before);

    let stored = e.session().track(drums).unwrap().mixer.automation_mode;
    e.execute("mix.automation_mode", &json!({"tracks": [drums.0, kick.0], "mode": "write"})).unwrap();
    let s = e.session();
    assert_ne!(s.track(kick).unwrap().mixer.automation_mode, stored, "the member takes the mode");
    assert_eq!(s.track(drums).unwrap().mixer.automation_mode, stored, "the folder keeps its own");
}

/// A send on a basic folder would never play, so every command that puts one there refuses it and
/// changes nothing: a move or copy from another track, a new send, a volume lane copied to a send
/// and a track preset.
#[test]
fn sends_and_presets_refuse_a_basic_folder() {
    let mut e = Engine::default();
    let s = e.session_mut();
    let kick = dc_track(s, "Kick", 0.25);
    let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
    s.add_bus("Verb", ChannelFormat::Stereo);
    e.execute("mix.send", &json!({"track": kick.0, "slot": 0, "bus": "Verb"})).unwrap();
    let dir = scratch("basic-folder-sends");
    let preset = dir.join("kick.json");
    let preset = preset.to_str().unwrap();
    e.execute("track.save_preset", &json!({"path": preset, "track": kick.0})).unwrap();
    let before = e.session().to_json().unwrap();
    for (cmd, params) in [
        ("mix.send_transfer", json!({"track": kick.0, "slot": 0, "to_track": drums.0, "to_slot": 0})),
        ("mix.send_transfer", json!({"track": kick.0, "slot": 0, "to_track": drums.0, "to_slot": 0, "copy": true})),
        ("mix.send", json!({"track": drums.0, "bus": "Verb"})),
        ("automation.copy_to_send", json!({"tracks": [drums.0]})),
        ("track.load_preset", json!({"path": preset, "tracks": [drums.0]})),
    ] {
        let err = e.execute(cmd, &params).unwrap_err().to_string();
        assert!(err.contains("no audio path"), "{cmd} {params}: {err}");
        assert_eq!(e.session().to_json().unwrap(), before, "{cmd} {params}");
    }
    // Beside an audible track, the preset goes to that track only.
    let snare = dc_track(e.session_mut(), "Snare", 0.125);
    e.execute("track.load_preset", &json!({"path": preset, "tracks": [drums.0, snare.0]})).unwrap();
    let sends = |t: TrackId| e.session().track(t).unwrap().mixer.sends.iter().flatten().count();
    assert_eq!((sends(snare), sends(drums)), (1, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Routing folder "Drums" holding a kick on its bus and a basic folder "Close".
fn nested() -> (Engine, TrackId, TrackId, TrackId) {
    let mut e = Engine::default();
    let kick = dc_track(e.session_mut(), "Kick", 0.25);
    e.execute("track.move_to_new_folder", &json!({"tracks": [kick.0], "name": "Drums"})).unwrap();
    let s = e.session_mut();
    let drums = s.track(kick).unwrap().folder.unwrap();
    let close = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Close"));
    s.track_mut(close).unwrap().folder = Some(drums);
    (e, kick, drums, close)
}

/// However a track gets into a basic folder inside a routing folder, it plays through the routing one.
#[test]
fn a_track_moved_into_a_nested_basic_folder_still_plays_through_the_routing_folder() {
    for from_outside in [false, true] {
        for (cmd, to) in [("track.move", Some(9)), ("track.move_to_folder", None)] {
            let (mut e, mut kick, drums, close) = nested();
            if from_outside {
                e.execute("track.delete", &json!({"tracks": [kick.0]})).unwrap();
                kick = dc_track(e.session_mut(), "Kick", 0.25);
            }
            e.execute(cmd, &json!({"tracks": [kick.0], "folder": close.0, "to": to})).unwrap();
            assert!(peak(e.session()) > 0.0, "{cmd}");
            e.execute("mix.mute", &json!({"tracks": [drums.0], "value": true})).unwrap();
            assert_eq!(peak(e.session()), 0.0, "{cmd}, from outside {from_outside}: Drums is muted");
        }
    }
}

/// A basic folder's members leave a routing folder with it, and enter one with it.
#[test]
fn moving_a_basic_folder_takes_its_members_routing_along() {
    for (out, back) in [
        (("track.move", json!({"folder": null, "to": 0})), ("track.move", json!({"to": 9}))),
        (("track.remove_from_folder", json!({})), ("track.move_to_folder", json!({}))),
    ] {
        let (mut e, kick, drums, close) = nested();
        e.execute("track.move_to_folder", &json!({"tracks": [kick.0], "folder": close.0})).unwrap();
        let run = |e: &mut Engine, (cmd, mut params): (&str, Value), folder: Option<TrackId>| {
            params["tracks"] = json!([close.0]);
            if let Some(folder) = folder {
                params["folder"] = json!(folder.0);
            }
            e.execute(cmd, &params).unwrap();
        };
        run(&mut e, out.clone(), None);
        e.execute("mix.mute", &json!({"tracks": [drums.0], "value": true})).unwrap();
        assert!(peak(e.session()) > 0.0, "{}: Kick has left Drums", out.0);
        run(&mut e, back.clone(), Some(drums));
        assert_eq!(peak(e.session()), 0.0, "{}: Kick is back in Drums, which is muted", back.0);
        run(&mut e, out.clone(), None);
        e.execute("track.delete", &json!({"tracks": [drums.0]})).unwrap();
        assert!(peak(e.session()) > 0.0, "{}: Kick is silent once Drums is gone", out.0);
    }
}

/// A new routing folder made around a basic folder sums its members.
#[test]
fn a_new_folder_around_a_basic_folder_sums_its_members() {
    let (mut e, kick, _) = grouped_folder();
    let close = e.session().track(kick).unwrap().folder.unwrap();
    let new = e.execute("track.move_to_new_folder", &json!({"tracks": [close.0], "name": "All"})).unwrap();
    e.execute("mix.mute", &json!({"tracks": [new["folder"]], "value": true})).unwrap();
    assert_eq!(peak(e.session()), 0.0);
}

/// Moving a track between folders that sum through the same bus keeps an output the user put on Main.
#[test]
fn a_move_within_one_folder_bus_keeps_an_output_on_main() {
    let (mut e, kick, _, close) = nested();
    e.session_mut().track_mut(kick).unwrap().mixer.output = Route::Main;
    e.execute("track.move", &json!({"tracks": [kick.0], "folder": close.0, "to": 9})).unwrap();
    assert_eq!(e.session().track(kick).unwrap().mixer.output, Route::Main);
}
