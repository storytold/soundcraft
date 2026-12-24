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
fn export_midi_holds_the_sustain_pedal_across_clips_that_touch() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let pedal = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
    // One clip with the pedal down from tick 10 to `up`, or left down.
    let song = |up: Option<i64>| {
        let mut e = Engine::default();
        let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Pedal", "instrument": "subtractive_synth"})).unwrap()["tracks"][0]
            .as_u64()
            .unwrap();
        e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 96_000})).unwrap();
        let id = e.session().tracks[0].clips()[0].id;
        if let soundcraft_model::ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content {
            sequence.ctrls = [Some(pedal(10, 127)), up.map(|tick| pedal(tick, 0))].into_iter().flatten().collect();
        }
        e
    };
    let split = |e: &mut Engine, at| {
        let track = e.session().tracks[0].id;
        assert_eq!(soundcraft_engine::edit::separate_at(e.session_mut(), track, at), 1);
    };
    let exported = |e: &Engine| -> Vec<(i64, bool)> {
        let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(e, None).unwrap()).unwrap();
        smf.tracks[0].sequence.ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(64)).map(|c| (c.tick, c.value >= 64)).collect()
    };

    let mut e = song(Some(3500));
    split(&mut e, 48_000);
    assert_eq!(exported(&e), [(10, true), (3500, false)], "the pedal stays down over the cut");

    // Left down, it is let go where the last piece ends, even when that piece has no pedal of its own.
    let mut e = song(None);
    split(&mut e, 48_000);
    split(&mut e, 72_000);
    assert_eq!(exported(&e), [(10, true), (3840, false)]);

    // Over a gap it stays down too, as it does when the song plays.
    let mut e = song(Some(3500));
    split(&mut e, 48_000);
    let second = e.session().tracks[0].clips()[1].id;
    e.execute("edit.move_clips", &json!({"clip": second.0, "by": 24_000})).unwrap();
    assert_eq!(exported(&e), [(10, true), (4460, false)]);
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

#[test]
fn the_exported_file_plays_the_pedal_after_a_gap() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let mut e = Engine::default();
    let made = e.execute("track.new", &json!({"kind": "instrument", "name": "Pedal", "instrument": "subtractive_synth"})).unwrap();
    let clip = e.execute("midi.new_clip", &json!({"track": made["tracks"][0], "start": 0, "length": 96_000})).unwrap()["clip"].clone();
    for (pitch, start) in [(60, 100), (67, 2500)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 200})).unwrap();
    }
    let (track, id) = (e.session().tracks[0].id, e.session().tracks[0].clips()[0].id);
    if let soundcraft_model::ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content {
        sequence.ctrls = [(10, 127), (3700, 0)].map(|(tick, value)| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value }).to_vec();
    }
    // Cut between the notes, and the second piece a second later: its note is at 4420 to 4620, the pedal goes up at 5620.
    soundcraft_engine::edit::separate_at(e.session_mut(), track, 48_000);
    let second = e.session().tracks[0].clips()[1].id;
    e.execute("edit.move_clips", &json!({"clip": second.0, "by": 48_000})).unwrap();

    let mut file = Engine::default();
    let bytes = soundcraft_engine::io::export_midi(&e, None).unwrap();
    soundcraft_engine::io::import_midi_bytes(&mut file, &bytes, 0, true).unwrap();
    let loud = |e: &Engine| {
        let out = soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, 5600 * 25), 512);
        out[0][4700 * 25..].iter().fold(0.0f32, |a, x| a.max(x.abs()))
    };
    let (song, file) = (loud(&e), loud(&file));
    assert!(file > 0.5 * song, "after the second note: song {song}, file {file}");
}
