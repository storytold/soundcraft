use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_time::Range;

fn render(e: &Engine) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(e.session(), Range::new(0, 72_000), 512)
}

#[test]
fn midi_track_offset_moves_the_notes_like_moving_the_clip() {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Timing", "instrument": "subtractive_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let r = e.execute("midi.new_clip", &json!({"track": track, "start": 12_000, "length": 96_000})).unwrap();
    let clip = r["clip"].as_u64().unwrap();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
    let baseline = render(&e);
    assert!(baseline.iter().flatten().any(|x| x.abs() > 1e-6), "the fixture must make sound");

    e.execute("event.midi_track_offsets", &json!({"track": track, "offset": 24_000})).unwrap();
    let offset = render(&e);
    assert!(offset != baseline, "the offset must change the render");

    e.execute("event.midi_track_offsets", &json!({"track": track, "offset": 0})).unwrap();
    assert!(render(&e) == baseline, "a zero offset plays as before");

    // The offset shifts playback by exactly as much as moving the clip would.
    e.execute("edit.move_clips", &json!({"clip": clip, "by": 24_000})).unwrap();
    assert!(render(&e) == offset, "the offset must match moving the clip by 24000 samples");
}

#[test]
fn export_midi_leaves_out_what_a_trimmed_clip_no_longer_plays() {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Trim", "instrument": "subtractive_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let r = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 96_000})).unwrap();
    let clip = r["clip"].as_u64().unwrap();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 62, "start_ticks": 800, "length_ticks": 960, "velocity": 100})).unwrap();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 2000, "length_ticks": 960, "velocity": 100})).unwrap();
    // 24000 samples is 960 ticks at 120 bpm.
    let id = e.session().tracks[0].clips()[0].id;
    e.session_mut().find_clip_mut(id).unwrap().trim_end_to(24_000);

    let bytes = soundcraft_engine::io::export_midi(&e, None).unwrap();
    let smf = soundcraft_midi::read_smf(&bytes).unwrap();
    let notes = &smf.tracks[0].sequence.notes;
    assert_eq!(notes.len(), 2, "only notes starting inside the clip are exported");
    let late = notes.iter().find(|n| n.pitch == 62).unwrap();
    assert_eq!(late.start + late.length, 960, "a note running past the clip end is cut at it");
}

#[test]
fn export_midi_releases_a_sustain_held_past_the_trim() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Sus", "instrument": "subtractive_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 96_000})).unwrap();
    let id = e.session().tracks[0].clips()[0].id;
    {
        let clip = e.session_mut().find_clip_mut(id).unwrap();
        if let soundcraft_model::ClipContent::Midi { sequence } = &mut clip.content {
            let cc = |tick, channel, value| CtrlEvent { tick, channel, kind: CtrlKind::Cc(64), value };
            sequence.ctrls = vec![cc(100, 0, 127), cc(200, 1, 127), cc(300, 1, 0), cc(2000, 0, 0)];
        }
        clip.trim_end_to(24_000);
    }
    let bytes = soundcraft_engine::io::export_midi(&e, None).unwrap();
    let smf = soundcraft_midi::read_smf(&bytes).unwrap();
    let ctrls = &smf.tracks[0].sequence.ctrls;
    let sus: Vec<_> = ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(64)).collect();
    assert!(sus.iter().any(|c| c.channel == 0 && c.tick == 960 && c.value == 0), "{sus:?}");
    assert!(!sus.iter().any(|c| c.channel == 1 && c.tick == 960), "released channel gets no extra event: {sus:?}");
}

#[test]
fn export_midi_keeps_the_notes_of_a_clip_trimmed_at_both_ends_in_place() {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Both", "instrument": "subtractive_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let r = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 96_000})).unwrap();
    let clip = r["clip"].as_u64().unwrap();
    for (pitch, start) in [(60, 0), (62, 1000), (64, 2000)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 960, "velocity": 100})).unwrap();
    }
    // 24000 samples is 960 ticks and 72000 samples is 2880 ticks at 120 bpm.
    e.execute("edit.trim_start_to_insertion", &json!({"tracks": [track], "at": 24_000})).unwrap();
    e.execute("edit.trim_end_to_insertion", &json!({"tracks": [track], "at": 72_000})).unwrap();

    let bytes = soundcraft_engine::io::export_midi(&e, None).unwrap();
    let smf = soundcraft_midi::read_smf(&bytes).unwrap();
    let mut notes: Vec<_> = smf.tracks[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    notes.sort_unstable();
    // The note cut by the start trim is gone; the others keep their place and the last stops at the end.
    assert_eq!(notes, vec![(62, 1000, 960), (64, 2000, 880)]);
}

/// #1702: an import that replaces the session's tempo says so, and `tempo_map: false` keeps it.
#[test]
fn import_midi_reports_when_it_replaces_the_session_tempo() {
    let smf = soundcraft_midi::Smf {
        format: 1,
        tracks: vec![soundcraft_midi::SmfTrack {
            name: "Keys".into(),
            sequence: soundcraft_midi::Sequence {
                notes: vec![soundcraft_midi::Note { pitch: 60, velocity: 100, start: 0, length: 960, channel: 0, release_velocity: 64 }],
                ..Default::default()
            },
        }],
        tempos: vec![(0, 100.0)],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("soundcraft-import-midi-tempo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("keys.mid");
    std::fs::write(&path, soundcraft_midi::write_smf(&smf).unwrap()).unwrap();
    let path = path.to_string_lossy().into_owned();

    for (tempo_map, changes) in [(None, true), (Some(false), false)] {
        let mut e = Engine::default();
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let before = e.session().tempo.clone();
        let mut params = json!({"path": path});
        if let Some(v) = tempo_map {
            params["tempo_map"] = json!(v);
        }
        let r = e.execute("file.import_midi", &params).unwrap();
        assert_eq!(e.session().tempo != before, changes, "tempo_map {tempo_map:?}");
        assert_eq!(r["tempo_map_changed"], json!(changes), "tempo_map {tempo_map:?}: {r}");
    }
    // A file whose tempo the session already has changes nothing, and says so.
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": 100.0})).unwrap();
    let r = e.execute("file.import_midi", &json!({"path": path})).unwrap();
    assert_eq!(r["tempo_map_changed"], json!(false), "{r}");

    // A meter change alone, at the session's own tempo, also counts as a replacement.
    let meter_only = soundcraft_midi::Smf { tempos: vec![(0, 60.0)], meters: vec![(0, 6, 8)], ..smf };
    let meter_path = dir.join("six-eight.mid");
    std::fs::write(&meter_path, soundcraft_midi::write_smf(&meter_only).unwrap()).unwrap();
    let mut e = Engine::default();
    e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
    let before = e.session().tempo.clone();
    let r = e.execute("file.import_midi", &json!({"path": meter_path.to_string_lossy()})).unwrap();
    assert_eq!(e.session().tempo.tempo_at_tick(0), before.tempo_at_tick(0), "the tempo itself is unchanged");
    assert_ne!(e.session().tempo, before, "the meter changed");
    assert_eq!(r["tempo_map_changed"], json!(true), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn midi_bounce_respects_tick_positions_at_different_tempos() {
    use serde_json::json;

    for bpm in [60, 120] {
        let mut e = soundcraft_engine::Engine::default();
        e.session_mut().tempo.set_tempo(0, f64::from(bpm)).unwrap();
        let sr = e.session().sample_rate.hz() as usize;
        let ticks_per_second = 960 * bpm / 60;
        let track = e.execute("track.new", &json!({"kind": "instrument", "instrument": "subtractive_synth"})).unwrap()["tracks"][0].as_u64().unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": sr * 8})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start) in [(60, 0), (67, 6 * ticks_per_second)] {
            e.execute(
                "midi.note_add",
                &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": ticks_per_second / 2, "velocity": 100}),
            )
            .unwrap();
        }
        let dir = std::env::temp_dir().join(format!("soundcraft-midi-timing-{}-{bpm}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Mix.wav");
        e.execute("file.bounce_mix", &json!({"path": path, "bit_depth": 16, "dither": false, "start": 0, "end": sr * 8})).unwrap();
        let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
        assert!(file.frames() >= sr * 8, "{bpm}: truncated bounce");
        let peak = |start: usize, end: usize| file.channels.iter().flat_map(|ch| &ch[start..end]).fold(0.0_f32, |p, x| p.max(x.abs()));
        assert!(peak(sr / 10, sr * 4 / 10) > 0.001, "{bpm}: early note");
        assert!(peak(sr * 3, sr * 4) < 0.0001, "{bpm}: quiet gap");
        assert!(peak(sr * 6 + sr / 10, sr * 6 + sr * 4 / 10) > 0.001, "{bpm}: late note");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
