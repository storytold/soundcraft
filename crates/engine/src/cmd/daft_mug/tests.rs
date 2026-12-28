use super::*;
use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::Clip;
use soundcraft_time::{Range, TICKS_PER_QUARTER};
use std::path::PathBuf;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sc-pads-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A tone that dies away, as a WAV.
fn wav(path: &Path, freq: f32, secs: f32) -> String {
    let n = (48_000.0 * secs) as usize;
    let one: Vec<f32> = (0..n).map(|i| 0.5 * (1.0 - i as f32 / n as f32) * (std::f32::consts::TAU * freq * i as f32 / 48_000.0).sin()).collect();
    let options = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
    std::fs::write(path, craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![one] }, &options).unwrap()).unwrap();
    path.to_string_lossy().into_owned()
}

fn instrument_track(e: &mut Engine) -> TrackId {
    e.execute("track.new", &json!({"kind": "instrument", "format": "stereo"})).unwrap();
    e.session().tracks.last().unwrap().id
}

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute(id, &p).unwrap_or_else(|err| panic!("{id} {p}: {err}"))
}

fn pads(e: &Engine, t: TrackId) -> Pads {
    Pads::read(held(e, "test", t).unwrap())
}

fn param(e: &Engine, t: TrackId, pad: usize, what: &str) -> f32 {
    value(held(e, "test", t).unwrap(), pad - 1, what)
}

/// How loud one hit of `note` is, over its first half second.
fn heard(e: &mut Engine, t: TrackId, note: u8) -> f32 {
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: note, velocity: 127, release_velocity: 64, channel: 0, start: 0, length: TICKS_PER_QUARTER });
    let s = e.session_mut();
    let clip = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips = vec![Clip::midi(clip, "hit", 0, 48_000, seq)];
    let out = soundcraft_mix::render_range(e.session(), Range::new(0, 24_000), 512);
    out[0].iter().map(|x| x.abs()).sum::<f32>() / 24_000.0
}

#[test]
fn pads_play_undo_and_come_back_with_the_session() {
    let d = dir("play");
    let (kick, hat) = (wav(&d.join("kick_01.wav"), 80.0, 0.4), wav(&d.join("hat.wav"), 4000.0, 0.2));
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    let r = run(&mut e, "mix.pad_load", json!({"track": t, "pad": 1, "paths": [kick, hat]}));
    assert_eq!((r["pads"][0]["name"].as_str(), r["pads"][1]["pad"].as_u64()), (Some("Kick 01"), Some(2)));
    assert_eq!(e.session().sources.len(), 2);
    assert!(e.session().track(t).unwrap().instrument.as_ref().unwrap().params.is_empty(), "only what is not at its default is kept");
    let (one, two) = (heard(&mut e, t, 36), heard(&mut e, t, 37));
    assert!(one > 0.05 && two > 0.02 && heard(&mut e, t, 38) == 0.0, "{one} {two}");

    run(&mut e, "mix.instrument_param", json!({"track": t, "param": "pad01_gain", "value": -12.0}));
    let quieter = heard(&mut e, t, 36);
    assert!((quieter / one - 0.25).abs() < 0.03, "{}", quieter / one);

    // A copy of the track, and the session saved and opened again, have the pads too.
    run(&mut e, "track.duplicate", json!({"track": t}));
    let copy = e.session().tracks.last().unwrap().id;
    assert_ne!(copy, t);
    assert_eq!(pads(&e, copy), pads(&e, t));
    let both = heard(&mut e, t, 36);
    assert!((both / quieter - 2.0).abs() < 0.01, "both tracks play it");
    let file = d.join("Song").join("Song.scraft").to_string_lossy().into_owned();
    std::fs::create_dir_all(d.join("Song")).unwrap();
    run(&mut e, "session.save_as", json!({"path": file}));
    let mut back = Engine::default();
    run(&mut back, "session.open", json!({"path": file}));
    assert!((heard(&mut back, t, 36) - both).abs() < 1.0e-3);
    assert_eq!(pads(&back, t).0[0].name, "Kick 01");

    // Clearing, and taking that back.
    let mut e = back;
    run(&mut e, "mix.pad_clear", json!({"track": t, "pad": 1}));
    assert_eq!(pads(&e, t).0[0].source, None);
    e.undo();
    assert!(pads(&e, t).0[0].source.is_some());
    for bad in [json!({"pad": 0}), json!({"pad": 17}), json!({"pad": "x"}), json!({})] {
        assert!(e.execute("mix.pad_clear", &bad).is_err());
    }
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_source_the_pads_play_is_used() {
    let d = dir("used");
    let kick = wav(&d.join("kick.wav"), 80.0, 0.4);
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 5, "path": kick}));
    let source = pads(&e, t).0[4].source.unwrap();
    let tr = e.session().track(t).unwrap();
    assert_eq!(crate::plugin_sources(tr).collect::<Vec<_>>(), [source]);
    assert!(e.execute("clip.clear", &json!({"sources": [source]})).is_err(), "a plugin plays it");
    run(&mut e, "clip.clear", json!({"sources": [source], "with_clips": true}));
    assert_eq!(pads(&e, t).0[4].source, None);

    // Another session's sources have other ids.
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 5, "path": kick}));
    let preset = d.join("drums.json").to_string_lossy().into_owned();
    run(&mut e, "track.save_preset", json!({"track": t, "path": preset}));
    let mut other = Engine::default();
    let u = instrument_track(&mut other);
    let r = run(&mut other, "track.load_preset", json!({"track": u, "path": preset}));
    assert_eq!(r["missing_samples"], json!(["kick"]));
    assert_eq!(pads(&other, u).0[4].source, None);
    run(&mut other, "file.import_audio", json!({"paths": [kick]}));
    run(&mut other, "track.load_preset", json!({"track": u, "path": preset}));
    assert!(pads(&other, u).0[4].source.is_some());
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn slices_share_the_sample() {
    let d = dir("slice");
    let beat = wav(&d.join("beat.wav"), 200.0, 1.0);
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 1, "path": beat}));
    let r = run(&mut e, "mix.pad_slice", json!({"track": t, "pad": 1, "to": 5, "mode": "even", "parts": 4}));
    assert_eq!(r["pads"], json!([5, 6, 7, 8]));
    let all = pads(&e, t);
    assert!(all.0[4..8].iter().all(|p| p.source == all.0[0].source));
    assert_eq!(all.0[5].name, "Beat 2");
    assert_eq!((param(&e, t, 6, "start"), param(&e, t, 6, "end")), (0.25, 0.5));
    assert_eq!(e.session().sources.len(), 1);
    // By hand, in place.
    run(&mut e, "mix.pad_slice", json!({"track": t, "pad": 1, "points": [0.0, 0.3, 0.9]}));
    assert!((param(&e, t, 2, "start") - 0.3).abs() < 1.0e-4 && param(&e, t, 3, "end") == 1.0);
    assert!(e.execute("mix.pad_slice", &json!({"track": t, "pad": 1, "points": [2.0]})).is_err());
    assert!(e.execute("mix.pad_slice", &json!({"track": t, "pad": 16})).is_err(), "nothing to cut");
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn a_clip_goes_to_a_pad_as_the_part_it_plays() {
    let d = dir("clip");
    let beat = wav(&d.join("beat.wav"), 200.0, 1.0);
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "file.import_audio", json!({"paths": [beat]}));
    let source = e.session().sources[0].id;
    let clip = e.session_mut().new_clip_id();
    let audio = e.session().tracks.iter().find(|x| x.kind == soundcraft_model::TrackKind::Audio).map(|x| x.id);
    let audio = audio.unwrap_or_else(|| {
        run(&mut e, "track.new", json!({"kind": "audio"}));
        e.session().tracks.last().unwrap().id
    });
    e.session_mut().track_mut(audio).unwrap().playlist_mut().unwrap().clips = vec![Clip::audio(clip, "Snare", source, 24_000, 9_000, 12_000)];
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 2, "clip": clip}));
    assert_eq!(pads(&e, t).0[1].source, Some(source));
    assert_eq!((param(&e, t, 2, "start"), param(&e, t, 2, "end")), (0.5, 0.75));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn pads_are_copied_named_mutated_and_retuned() {
    let d = dir("edit");
    let beat = wav(&d.join("beat.wav"), 200.0, 1.0);
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 1, "path": beat}));
    run(&mut e, "mix.pad_set", json!({"track": t, "pad": 1, "name": "Boum", "color": "#102030"}));
    run(&mut e, "mix.instrument_param", json!({"track": t, "param": "pad01_pitch", "value": 5}));
    run(&mut e, "mix.pad_copy", json!({"track": t, "pad": 1, "to": 9}));
    let all = pads(&e, t);
    assert_eq!((all.0[8].name.as_str(), all.colour(8), param(&e, t, 9, "pitch"), param(&e, t, 9, "note")), ("Boum", 0x10_2030, 5.0, 44.0));
    run(&mut e, "mix.pad_copy", json!({"track": t, "pad": 9, "to": 2, "swap": true}));
    assert_eq!((pads(&e, t).0[8].source, param(&e, t, 9, "pitch")), (None, 0.0));
    run(&mut e, "mix.pad_set", json!({"track": t, "pad": 1, "name": ""}));
    assert_eq!((pads(&e, t).0[0].name.as_str(), pads(&e, t).0[0].renamed), ("Beat", false));

    run(&mut e, "mix.pad_mutate", json!({"track": t, "pad": 1, "seed": 4, "variant": 0}));
    assert_eq!(param(&e, t, 1, "pitch"), 5.0, "the first is the sound as it is");
    run(&mut e, "mix.pad_mutate", json!({"track": t, "pad": 1, "seed": 4, "variant": 3, "amount": 1.0, "pan": false}));
    assert!(param(&e, t, 1, "pitch") != 5.0 && param(&e, t, 1, "pan") == 0.0);

    let own = pads(&e, t).0[0].source;
    assert!(e.execute("mix.pad_tempo", &json!({"track": t, "pad": 1, "target": 120})).is_err(), "its own tempo is not known");
    run(&mut e, "mix.pad_tempo", json!({"track": t, "pad": 1, "bpm": 100, "target": 125}));
    let now = pads(&e, t).0[0].clone();
    assert_eq!((now.original, now.target_bpm), (own, 125.0));
    assert_eq!(e.session().pool.get(now.source.unwrap()).unwrap().frames(), 38_400);
    assert!(e.execute("mix.pad_tempo", &json!({"track": t, "pad": 1, "target": 300})).is_err());
    run(&mut e, "mix.pad_tempo", json!({"track": t, "pad": 1, "target": 0}));
    assert_eq!((pads(&e, t).0[0].source, pads(&e, t).0[0].original), (own, None));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn kits_and_presets_are_the_plug_ins() {
    let d = dir("kit");
    let (kick, room) = (wav(&d.join("kick.wav"), 80.0, 0.4), wav(&d.join("room.wav"), 700.0, 0.5));
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 3, "path": kick}));
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 4, "path": kick}));
    run(&mut e, "mix.pad_response", json!({"track": t, "pad": 3, "path": room}));
    assert_eq!(param(&e, t, 3, "rv_type"), 5.0);
    run(&mut e, "mix.pad_set", json!({"track": t, "pad": 3, "name": "A & \"B\"", "color": "#ff0000"}));
    for (k, v) in [("pad03_eq2_gain", 7.5), ("pad03_note", 60.0), ("global_master", -3.0), ("pad16_mode", 3.0)] {
        run(&mut e, "mix.instrument_param", json!({"track": t, "param": k, "value": v}));
    }
    let kit = d.join("Mon kit.dmkit").to_string_lossy().into_owned();
    run(&mut e, "mix.kit_save", json!({"track": t, "path": kit}));
    assert!(e.execute("mix.kit_save", &json!({"track": t, "path": kit})).is_err(), "it is there already");
    // Moved elsewhere with its samples, into a session of its own.
    let moved = d.join("moved");
    std::fs::rename(d.join("Mon kit Samples"), {
        std::fs::create_dir_all(&moved).unwrap();
        moved.join("Mon kit Samples")
    })
    .unwrap();
    std::fs::rename(&kit, moved.join("Mon kit.dmkit")).unwrap();
    let mut other = Engine::default();
    let u = instrument_track(&mut other);
    let r = run(&mut other, "mix.kit_open", json!({"track": u, "path": moved.join("Mon kit.dmkit").to_string_lossy()}));
    assert_eq!(r["missing"], json!([]));
    let (a, b) = (pads(&e, t), pads(&other, u));
    assert_eq!((a.0[2].name.as_str(), a.colour(2)), (b.0[2].name.as_str(), b.colour(2)));
    assert!(b.0[2].response.is_some() && b.0[3].source.is_some());
    let settings = |e: &Engine, t| held(e, "test", t).unwrap().params.clone();
    assert_eq!(settings(&e, t), settings(&other, u));

    // A preset has the sound, not the note.
    let preset = d.join("snare.dmpad").to_string_lossy().into_owned();
    run(&mut e, "mix.pad_save", json!({"track": t, "pad": 3, "path": preset}));
    run(&mut e, "mix.pad_open", json!({"track": t, "pad": 10, "path": preset}));
    assert_eq!((param(&e, t, 10, "eq2_gain"), param(&e, t, 10, "note")), (7.5, 45.0));
    assert!(e.execute("mix.kit_open", &json!({"track": t, "path": preset})).is_err());

    // As the plug-in writes one, with a file that is on another computer.
    let theirs = d.join("theirs.dmkit").to_string_lossy().into_owned();
    std::fs::write(
        &theirs,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<DAFTMUG_KIT schema=\"1\" name=\"X\" category=\"\">\n  <PARAM id=\"master\" value=\"-6.0\"/>\n  <PAD index=\"0\" name=\"Kick\" renamed=\"0\" colour=\"ff22e4f4\" file=\"C:\\Sons\\kick.wav\" ir=\"\">\n    <PARAM id=\"gain\" value=\"-4.25\"/>\n    <PARAM id=\"new_one\" value=\"1\"/>\n  </PAD>\n  <PAD index=\"1\" name=\"Gone\" renamed=\"1\" colour=\"ff18c4ff\" file=\"C:\\Sons\\gone.wav\" ir=\"\"/>\n</DAFTMUG_KIT>\n",
    )
    .unwrap();
    let r = run(&mut e, "mix.kit_open", json!({"track": t, "path": theirs}));
    assert_eq!(r["missing"], json!(["gone.wav"]));
    let now = pads(&e, t);
    assert!(now.0[0].source.is_some() && now.0[0].colour.is_none() && now.0[2].source.is_none());
    assert_eq!((param(&e, t, 1, "gain"), now.0[1].name.as_str()), (-4.25, "Gone"));
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn pads_are_written_as_they_sound() {
    let d = dir("export");
    let kick = wav(&d.join("kick.wav"), 80.0, 0.4);
    let mut e = Engine::default();
    let t = instrument_track(&mut e);
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 1, "path": kick}));
    run(&mut e, "mix.pad_load", json!({"track": t, "pad": 2, "path": kick}));
    for (k, v) in [("pad01_mode", 3.0), ("pad02_pitch", 12.0), ("pad02_gain", 6.0)] {
        run(&mut e, "mix.instrument_param", json!({"track": t, "param": k, "value": v}));
    }
    let folder = d.join("out").to_string_lossy().into_owned();
    let r = run(&mut e, "mix.pad_export", json!({"track": t, "folder": folder}));
    let files: Vec<&str> = r["files"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
    assert!(files.len() == 2 && files[1].ends_with("02 Kick.wav"), "{files:?}");
    let read = |f: &str| craft_audio::decode(&std::fs::read(f).unwrap(), Some("wav")).unwrap().1;
    let (one, two) = (read(files[0]), read(files[1]));
    assert!((one.frames() as i64 - 19_200).abs() < 400 && (two.frames() as i64 - 9_600).abs() < 400, "{} {}", one.frames(), two.frames());
    assert!(one.channels[0][..200].iter().any(|x| x.abs() > 0.01), "no silence before it");
    // Nothing is written over.
    run(&mut e, "mix.pad_export", json!({"track": t, "pad": 1, "folder": folder}));
    assert!(d.join("out").join("01 Kick 2.wav").exists());
    std::fs::remove_dir_all(&d).unwrap();
}
