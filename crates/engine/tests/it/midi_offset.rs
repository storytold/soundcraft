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
fn the_global_midi_offset_adds_to_every_tracks_own_offset() {
    let mut e = Engine::default();
    let mut tracks = Vec::new();
    for name in ["A", "B"] {
        let r = e.execute("track.new", &json!({"kind": "instrument", "name": name, "instrument": "subtractive_synth"})).unwrap();
        let track = r["tracks"][0].as_u64().unwrap();
        let r = e.execute("midi.new_clip", &json!({"track": track, "start": 12_000, "length": 96_000})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
        tracks.push((track, clip));
    }
    let baseline = render(&e);
    let r = e.execute("event.midi_track_offsets", &json!({"global": 6_000})).unwrap();
    assert_eq!(r["global"], 6_000.0);
    // Track A also has its own offset: the two add up.
    e.execute("event.midi_track_offsets", &json!({"track": tracks[0].0, "offset": 18_000})).unwrap();
    let offset = render(&e);
    assert!(offset != baseline, "the global offset must change the render");

    // The same as moving A's clip by 24000 samples and B's by 6000, without any offset.
    e.execute("event.midi_track_offsets", &json!({"global": 0})).unwrap();
    e.execute("event.midi_track_offsets", &json!({"track": tracks[0].0, "offset": 0})).unwrap();
    assert!(render(&e) == baseline, "zero offsets play as before");
    e.execute("edit.move_clips", &json!({"clip": tracks[0].1, "by": 24_000})).unwrap();
    e.execute("edit.move_clips", &json!({"clip": tracks[1].1, "by": 6_000})).unwrap();
    assert!(render(&e) == offset, "the global offset moves every track by as much as moving its clips");

    // Kept within ±10,000 samples, and listed with the track offsets.
    let r = e.execute("event.midi_track_offsets", &json!({"global": {"seconds": -60.0}})).unwrap();
    assert_eq!(r["global"], -10_000.0);
    let r = e.execute("event.midi_track_offsets", &json!({"global": 25_000})).unwrap();
    assert_eq!(r["global"], 10_000.0);
    assert_eq!(r["offsets"].as_array().unwrap().len(), 2);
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
    assert_eq!((late.start, late.length), (800, 960), "a note running past the clip end keeps its length, as it plays");

    // The same clip again right behind it: the note rings until its own pitch comes back.
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": 0, "end": 24_000})).unwrap();
    let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&e, None).unwrap()).unwrap();
    let mut held: Vec<_> = smf.tracks[0].sequence.notes.iter().filter(|n| n.pitch == 62).map(|n| (n.start, n.length)).collect();
    held.sort_unstable();
    assert_eq!(held, [(800, 960), (1760, 960)]);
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
    // The note cut by the start trim is gone; the others keep their place and their length.
    assert_eq!(notes, vec![(62, 1000, 960), (64, 2000, 960)]);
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

/// An instrument track with one note of `length` ticks at the start of a clip that is then trimmed
/// to one beat (24,000 samples). The track and the clip.
fn note_past_its_clip(e: &mut Engine, length: i64) -> (u64, u64) {
    let track = e.execute("track.new", &json!({"kind": "instrument", "instrument": "subtractive_synth"})).unwrap()["tracks"][0].as_u64().unwrap();
    let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 384_000})).unwrap()["clip"].as_u64().unwrap();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": length, "velocity": 100})).unwrap();
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().trim_end_to(24_000);
    (track, clip)
}

#[test]
fn a_bounce_and_a_commit_last_until_the_last_note_ends() {
    let mut e = Engine::default();
    // Eight seconds.
    let (track, _) = note_past_its_clip(&mut e, 15_360);
    let path = std::env::temp_dir().join(format!("soundcraft-note-past-clip-{}.wav", std::process::id()));
    let bounced = e.execute("file.bounce_mix", &json!({"path": path, "replace": true})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(bounced["frames"], 384_000);
    let bounced = e.execute("track.bounce_preview", &json!({"track": track, "path": path})).unwrap();
    assert_eq!(bounced["files"][0]["frames"], 384_000);
    e.execute("track.commit", &json!({"tracks": [track]})).unwrap();
    let audio = e.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).expect("the committed clip");
    assert!(audio.end() >= 384_000, "the note is committed to its end: {}", audio.end());
}

#[test]
fn a_note_without_a_real_end_can_still_be_exported_and_committed() {
    let mut e = Engine::default();
    let (track, _) = note_past_its_clip(&mut e, i64::MAX);
    assert_eq!(soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&e, None).unwrap()).unwrap().tracks[0].sequence.notes.len(), 1);
    // Minutes at the most, not months: a bounce and a score.
    let end = soundcraft_engine::io::sounding_end(e.session());
    assert!(end < 48_000 * 3600);
    assert!(soundcraft_engine::score::layout(e.session(), &[])[0].measures.len() < 1000);
    // The committed track is inactive now, so its note adds nothing to the end again.
    e.execute("track.commit", &json!({"tracks": [track]})).unwrap();
    let clips = e.session().content_end();
    assert!(clips >= end);
    assert_eq!(soundcraft_engine::io::sounding_end(e.session()), clips);
}

#[test]
fn a_score_writes_a_note_longer_than_its_clip_in_full() {
    let mut e = Engine::default();
    note_past_its_clip(&mut e, 3840);
    let part = &soundcraft_engine::score::layout(e.session(), &[])[0];
    let written: Vec<_> = part.measures.iter().flat_map(|m| &m.items).filter(|n| !n.pitches.is_empty()).map(|n| n.units).collect();
    assert_eq!(written, [16], "a whole note, in sixteenths");
}

#[test]
fn a_note_is_written_only_until_an_overlapping_clip_takes_over() {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"kind": "instrument", "instrument": "subtractive_synth"})).unwrap()["tracks"][0].as_u64().unwrap();
    let t = soundcraft_model::TrackId(track);
    let s = e.session_mut();
    // The second clip starts inside the first, whose note is longer than its clip.
    for (start, length) in [(0, 3840), (24_000, 240)] {
        let note = soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length };
        let clip =
            soundcraft_model::Clip::midi(s.new_clip_id(), "m", start, 48_000, soundcraft_midi::Sequence { notes: vec![note], ..Default::default() });
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let part = &soundcraft_engine::score::layout(e.session(), &[])[0];
    let written: Vec<_> = part.measures.iter().flat_map(|m| &m.items).filter(|n| !n.pitches.is_empty()).map(|n| n.units).collect();
    assert_eq!(written, [4, 1], "a quarter note, then a sixteenth");
}

#[test]
fn a_muted_track_makes_a_bounce_longer_only_through_a_send_before_its_fader() {
    let mut e = Engine::default();
    let (track, _) = note_past_its_clip(&mut e, 15_360);
    let t = soundcraft_model::TrackId(track);
    let ringing = soundcraft_engine::io::sounding_end(e.session());
    e.session_mut().track_mut(t).unwrap().mixer.mute = true;
    let muted = soundcraft_engine::io::sounding_end(e.session());
    assert!(muted < ringing);
    let bus = e.session_mut().add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    for (dest, end) in [(soundcraft_model::Route::None, muted), (soundcraft_model::Route::Bus(bus), ringing)] {
        let mut send = soundcraft_model::SendSlot::new(dest);
        send.pre_fader = true;
        e.session_mut().track_mut(t).unwrap().mixer.sends[0] = Some(send);
        assert_eq!(soundcraft_engine::io::sounding_end(e.session()), end);
    }
}

/// An instrument track with these notes `(pitch, start, length)`, in ticks, in one clip of `length` samples from 0.
fn track_with(e: &mut Engine, length: i64, notes: &[(u8, i64, i64)]) -> u64 {
    let track = e.execute("track.new", &json!({"kind": "instrument", "instrument": "subtractive_synth"})).unwrap()["tracks"][0].as_u64().unwrap();
    add_clip(e, track, length, notes);
    track
}

fn add_clip(e: &mut Engine, track: u64, length: i64, notes: &[(u8, i64, i64)]) {
    let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": length})).unwrap()["clip"].as_u64().unwrap();
    for (pitch, start, length) in notes {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length, "velocity": 100})).unwrap();
    }
}

/// The notes of the first track as a MIDI export writes them, which is as they sound.
fn exported(e: &Engine) -> Vec<(u8, i64, i64)> {
    let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(e, None).unwrap()).unwrap();
    let mut notes: Vec<_> = smf.tracks[0].sequence.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
    notes.sort_unstable();
    notes
}

// In the tests below a beat is 960 ticks and 24,000 samples, and two notes of four beats follow each other.
const HELD: [(u8, i64, i64); 2] = [(60, 0, 3840), (62, 3840, 3840)];

#[test]
fn cut_time_takes_its_part_of_a_held_note_too() {
    // Beats 3 and 4 are cut, also out of a locked clip.
    for locked in [false, true] {
        let mut e = Engine::default();
        track_with(&mut e, 192_000, &HELD);
        let id = e.session().tracks[0].clips()[0].id;
        e.session_mut().find_clip_mut(id).unwrap().edit_locked = locked;
        e.execute("event.cut_time", &json!({"start": 48_000, "end": 96_000})).unwrap();
        assert_eq!(exported(&e), [(60, 0, 1920), (62, 1920, 3840)], "locked: {locked}");
    }
}

#[test]
fn cut_time_takes_its_part_of_a_held_note_on_a_playlist_that_is_not_shown() {
    let mut e = Engine::default();
    let track = track_with(&mut e, 192_000, &HELD);
    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
    e.execute("event.cut_time", &json!({"start": 48_000, "end": 96_000})).unwrap();
    e.execute("track.playlist_select", &json!({"track": track, "index": 0})).unwrap();
    assert_eq!(exported(&e), [(60, 0, 1920), (62, 1920, 3840)]);
}

#[test]
fn deleting_a_range_ends_a_held_note_only_when_later_clips_move_up() {
    for (mode, want) in [("shuffle", [(60, 0, 1920), (62, 1920, 3840)]), ("slip", [(60, 0, 3840), (62, 3840, 3840)])] {
        let mut e = Engine::default();
        let track = track_with(&mut e, 192_000, &HELD);
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        e.execute("edit.clear", &json!({"tracks": [track], "start": 48_000, "end": 96_000})).unwrap();
        assert_eq!(exported(&e), want, "{mode}");
    }
}

#[test]
fn an_edit_keeps_a_note_that_is_too_short_to_end_at_it_and_undo_brings_its_length_back() {
    // At 1000% duration two stored ticks play as 20, so the note 20 ticks before the edit ends there. The one
    // four ticks before it gets as short as a note can be, and stays.
    for command in ["edit.clear", "event.cut_time"] {
        let mut e = Engine::default();
        let track = track_with(&mut e, 192_000, &[(60, 1900, 5), (62, 1916, 5)]);
        e.session_mut().edit.values.insert(format!("rtp.{track}.duration"), 1000.0);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute(command, &json!({"tracks": [track], "start": 48_000, "end": 96_000})).unwrap();
        assert_eq!(exported(&e), [(60, 1900, 2), (62, 1916, 1)], "{command}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(exported(&e), [(60, 1900, 5), (62, 1916, 5)], "{command}, undone");
    }
}

#[test]
fn a_part_promoted_from_another_playlist_and_what_is_around_it_ring_into_neither() {
    let mut e = Engine::default();
    let track = track_with(&mut e, 192_000, &HELD);
    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
    // One note from beat 3 that is held past the promoted part.
    add_clip(&mut e, track, 192_000, &[(72, 1920, 4800)]);
    e.execute("track.playlist_select", &json!({"track": track, "index": 0})).unwrap();
    e.execute("track.playlist_promote", &json!({"track": track, "playlist": 1, "start": 48_000, "end": 96_000})).unwrap();
    assert_eq!(exported(&e), [(60, 0, 1920), (62, 3840, 3840), (72, 1920, 1920)]);
}

#[test]
fn deleting_a_selected_clip_ends_a_held_note_only_when_later_clips_move_up() {
    for (mode, want) in [("shuffle", [(60, 480, 1440), (62, 1920, 960)]), ("slip", [(60, 480, 2880), (62, 3840, 960)])] {
        let mut e = Engine::default();
        // The first clip's note rings on after it, over the two that follow.
        let track = track_with(&mut e, 48_000, &[(60, 480, 2880)]);
        let mut next =
            |start: i64| e.execute("midi.new_clip", &json!({"track": track, "start": start, "length": 48_000})).unwrap()["clip"].as_u64().unwrap();
        let (middle, last) = (next(48_000), next(96_000));
        e.execute("midi.note_add", &json!({"clip": last, "pitch": 62, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        e.execute("edit.clear", &json!({"clips": [middle]})).unwrap();
        assert_eq!(exported(&e), want, "{mode}");
    }
}

#[test]
fn a_held_note_ends_at_an_edit_that_takes_away_the_same_note_after_it() {
    // A clip whose note is held past its end, one right behind it that starts with `second`, and a third. Whatever
    // takes the second one's place, the held note may not ring over it, also when it was the same note that ended it.
    for second in [64, 60] {
        for edit in ["cut time", "delete in Shuffle mode", "promote", "take"] {
            let mut e = Engine::default();
            let track = track_with(&mut e, 48_000, &[(60, 0, 3840)]);
            for (start, pitch) in [(48_000, second), (96_000, 62)] {
                let clip = e.execute("midi.new_clip", &json!({"track": track, "start": start, "length": 48_000})).unwrap()["clip"].clone();
                e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": 0, "length_ticks": 960, "velocity": 100})).unwrap();
            }
            match edit {
                "cut time" => drop(e.execute("event.cut_time", &json!({"start": 48_000, "end": 96_000})).unwrap()),
                "delete in Shuffle mode" => {
                    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
                    e.execute("edit.clear", &json!({"tracks": [track], "start": 48_000, "end": 96_000})).unwrap();
                }
                "promote" => {
                    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
                    add_clip(&mut e, track, 192_000, &[(72, 1920, 960)]);
                    e.execute("track.playlist_select", &json!({"track": track, "index": 0})).unwrap();
                    e.execute("track.playlist_promote", &json!({"track": track, "playlist": 1, "start": 48_000, "end": 96_000})).unwrap();
                }
                _ => {
                    let mut take = e.session().tracks[0].clips()[2].clone();
                    (take.id, take.start) = (soundcraft_model::ClipId(999), 48_000);
                    soundcraft_engine::edit::place_midi_take(e.session_mut(), soundcraft_model::TrackId(track), take);
                }
            }
            let notes = exported(&e);
            assert!(notes.iter().any(|n| n.1 == 1920 && n.0 != second), "{edit}, {second}: something else starts there: {notes:?}");
            assert_eq!(notes[0], (60, 0, 1920), "{edit}, {second}: {notes:?}");
        }
    }
}

#[test]
fn consolidate_keeps_two_overlapping_notes_of_a_trimmed_clip_as_they_sound() {
    let mut e = Engine::default();
    let track = track_with(&mut e, 192_000, &[(60, 0, 1920), (60, 480, 1920)]);
    let id = e.session().tracks[0].clips()[0].id;
    e.session_mut().find_clip_mut(id).unwrap().trim_end_to(24_000);
    let before = render(&e);
    e.execute("edit.consolidate", &json!({"tracks": [track], "start": 0, "end": 96_000})).unwrap();
    assert_eq!(e.session().tracks[0].clips()[0].length, 96_000);
    assert!(render(&e) == before, "the note rings on to the later end");
}
/// #3432: imported at `at`, a file's tempo and meter changes move with its notes, so they land
/// where the file has them counted from `at`, not from the start of the session.
#[test]
fn import_midi_at_a_position_moves_the_files_tempo_and_meter_with_its_notes() {
    const BAR: i64 = 4 * 960;
    let smf = soundcraft_midi::Smf {
        format: 1,
        tracks: vec![soundcraft_midi::SmfTrack {
            name: "Keys".into(),
            sequence: soundcraft_midi::Sequence {
                notes: vec![soundcraft_midi::Note { pitch: 60, velocity: 100, start: 0, length: 960, channel: 0, release_velocity: 64 }],
                ..Default::default()
            },
        }],
        // The file starts at the session's 120 BPM and slows to 60 in its second bar, where it also turns to 3/4.
        tempos: vec![(0, 120.0), (BAR, 60.0)],
        meters: vec![(0, 4, 4), (BAR, 3, 4)],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("soundcraft-import-midi-at-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("slows.mid");
    std::fs::write(&path, soundcraft_midi::write_smf(&smf).unwrap()).unwrap();

    let mut e = Engine::default();
    let sr = e.session().sample_rate;
    assert_eq!(e.session().tempo.tempo_at_tick(0), 120.0, "the session starts at the file's own tempo");
    // Bar 5 of the session.
    let at_tick = 4 * BAR;
    let at = e.session().tempo.tick_to_samples(at_tick, sr);
    e.execute("file.import_midi", &json!({"path": path.to_string_lossy(), "at": at})).unwrap();

    let tempo = &e.session().tempo;
    assert_eq!(tempo.samples_to_ticks(at, sr), at_tick, "the session before `at` keeps its tempo");
    assert_eq!(tempo.tempo_at_tick(BAR), 120.0, "the session doesn't slow down at the file's bar 2");
    assert_eq!(tempo.meter_at_tick(BAR).numerator, 4, "nor turn to 3/4 there");
    assert_eq!(tempo.tempo_at_tick(at_tick), 120.0, "the imported part starts at the file's first tempo");
    assert_eq!(tempo.tempo_at_tick(at_tick + BAR), 60.0, "and slows down in its own second bar");
    assert_eq!(tempo.meter_at_tick(at_tick + BAR).numerator, 3, "where it turns to 3/4");
    let clip = &e.session().tracks.last().unwrap().clips()[0];
    assert_eq!(clip.start, at, "the notes land at `at`");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3432: with `at` inside a tick and a file at another tempo, the notes and the file's tempo
/// change still start on one tick, and the clip stays within half a tick of `at`.
#[test]
fn import_midi_inside_a_tick_starts_the_notes_on_the_files_first_tempo_change() {
    let smf = soundcraft_midi::Smf {
        format: 1,
        tracks: vec![soundcraft_midi::SmfTrack {
            name: "Fast".into(),
            sequence: soundcraft_midi::Sequence {
                notes: vec![soundcraft_midi::Note { pitch: 60, velocity: 100, start: 0, length: 960, channel: 0, release_velocity: 64 }],
                ..Default::default()
            },
        }],
        tempos: vec![(0, 1000.0)],
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("soundcraft-import-midi-inside-a-tick-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fast.mid");
    std::fs::write(&path, soundcraft_midi::write_smf(&smf).unwrap()).unwrap();

    let mut e = Engine::default();
    let sr = e.session().sample_rate;
    let tick = e.session().tempo.tick_to_samples(1, sr);
    let at = e.session().tempo.tick_to_samples(9_600, sr) + tick / 2 - 1;
    assert_ne!(e.session().tempo.tick_to_samples(e.session().tempo.samples_to_ticks(at, sr), sr), at, "`at` falls inside a tick");
    e.execute("file.import_midi", &json!({"path": path.to_string_lossy(), "at": at})).unwrap();

    let s = e.session();
    let clip = &s.tracks.last().unwrap().clips()[0];
    let first = s.tempo.samples_to_ticks(clip.start, sr);
    assert_eq!(s.tempo.tempo_at_tick(first), 1000.0, "the notes start at the file's tempo");
    assert_ne!(s.tempo.tempo_at_tick(first - 1), 1000.0, "and its tempo change starts on the same tick");
    assert!(clip.start.abs_diff(at) * 2 <= tick.unsigned_abs(), "the clip stays within half a tick of `at`: {} vs {at}", clip.start);
    let _ = std::fs::remove_dir_all(&dir);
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

#[test]
fn imported_midi_markers_follow_the_file_notes_and_tempo_at_an_offset() {
    let smf = soundcraft_midi::Smf {
        format: 1,
        tracks: vec![soundcraft_midi::SmfTrack {
            name: "Keys".into(),
            sequence: soundcraft_midi::Sequence {
                notes: vec![soundcraft_midi::Note { pitch: 60, velocity: 100, start: 0, length: 960, channel: 0, release_velocity: 64 }],
                ..Default::default()
            },
        }],
        tempos: vec![(0, 60.0), (480, 90.0)],
        markers: vec![(0, "Start".into()), (480, "Middle".into()), (960, "Beat".into())],
        ..Default::default()
    };
    let bytes = soundcraft_midi::write_smf(&smf).unwrap();
    for import_tempo in [false, true] {
        for at in [24_000, 24_001] {
            let mut e = Engine::default();
            let existing = e.session_mut().add_marker("Existing", soundcraft_model::MarkerKind::Marker, 5000, 5000);
            let ids = soundcraft_engine::io::import_midi_bytes(&mut e, &bytes, at, import_tempo).unwrap();
            let s = e.session();
            let clip = &s.track(ids[0]).unwrap().clips()[0];
            let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
            for (tick, name) in &smf.markers {
                let marker = s.markers.iter().find(|m| &m.name == name).expect("MIDI marker was not imported");
                let expected = s.tempo.tick_to_samples(base + tick, s.sample_rate).max(clip.start);
                assert_eq!(marker.kind, soundcraft_model::MarkerKind::Marker);
                assert_eq!(marker.start, expected);
                assert_eq!(marker.end, marker.start);
            }
            assert_eq!(s.markers.iter().find(|m| m.id == existing).unwrap().start, 5000);
            assert_eq!(s.markers.iter().find(|m| m.name == "Beat").unwrap().start, clip.end());
            let exported = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&e, None).unwrap()).unwrap();
            assert_eq!(exported.markers.len(), 4);
            for (tick, name) in &smf.markers {
                assert!(exported.markers.contains(&(base + tick, name.clone())));
            }
        }
    }
}

#[test]
fn midi_marker_import_limits_leave_the_session_unchanged() {
    let mut e = Engine::default();
    e.session_mut().add_marker("Existing", soundcraft_model::MarkerKind::Marker, 5000, 5000);
    let before = e.session().markers.clone();
    let track_count = e.session().tracks.len();
    let tempos = e.session().tempo.tempos().to_vec();
    for markers in [(0..1001).map(|tick| (tick, "Cue".into())).collect::<Vec<_>>(), vec![(200_000_000, "Too late".into())]] {
        let smf = soundcraft_midi::Smf { format: 1, markers, tempos: vec![(0, 60.0)], ..Default::default() };
        let bytes = soundcraft_midi::write_smf(&smf).unwrap();
        assert!(soundcraft_engine::io::import_midi_bytes(&mut e, &bytes, 24_000, true).is_err());
        assert_eq!(e.session().markers, before);
        assert_eq!(e.session().tracks.len(), track_count);
        assert_eq!(e.session().tempo.tempos(), tempos.as_slice());
    }
}

#[test]
fn imported_midi_markers_do_not_reuse_the_maximum_location_number() {
    let mut e = Engine::default();
    e.execute("markers.add", &json!({"name": "Existing", "number": u32::MAX, "at": 5000})).unwrap();
    let existing = e.session().markers[0].clone();
    assert_eq!(existing.number, u32::MAX);
    let smf = soundcraft_midi::Smf { format: 1, markers: vec![(0, "First".into()), (960, "Second".into())], ..Default::default() };
    let bytes = soundcraft_midi::write_smf(&smf).unwrap();
    soundcraft_engine::io::import_midi_bytes(&mut e, &bytes, 24_000, false).unwrap();
    let s = e.session();
    assert_eq!(s.markers.iter().find(|m| m.id == existing.id).unwrap(), &existing);
    let first = s.markers.iter().find(|m| m.name == "First").unwrap();
    let second = s.markers.iter().find(|m| m.name == "Second").unwrap();
    assert_ne!(first.number, existing.number, "an imported marker reused an existing location number");
    assert_ne!(second.number, existing.number);
    assert_ne!(first.number, second.number);
    assert_eq!(first.start, 24_000);
    assert!(second.start > first.start);
    assert_eq!(first.end, first.start);
    assert_eq!(second.end, second.start);
}
