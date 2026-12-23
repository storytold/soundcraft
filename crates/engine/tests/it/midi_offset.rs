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
