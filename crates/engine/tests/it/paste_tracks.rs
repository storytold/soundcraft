//! Which clipboard track lands on which selected track, and pastes onto tracks that can't hold the clips.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::edit as ops;
use soundcraft_model::{AutoParam, ChannelFormat, Clip, Session, SourceId, TrackId, TrackKind};

struct Rig {
    e: Engine,
    a1: TrackId,
    a2: TrackId,
    keys: TrackId,
    aux: TrackId,
}

/// Two audio tracks with a clip at 0..48000 each, an instrument track with a MIDI clip there, and an Aux.
fn rig() -> Rig {
    let mut s = Session::default();
    let a1 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A1"));
    let a2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A2"));
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux"));
    for (t, name) in [(a1, "c1"), (a2, "c2")] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, t, Clip::audio(id, name, SourceId(1), 0, 0, 48_000));
    }
    let id = s.new_clip_id();
    ops::place_clip(&mut s, keys, Clip::midi(id, "m", 0, 48_000, soundcraft_midi::Sequence::default()));
    Rig { e: Engine::new(s), a1, a2, keys, aux }
}

fn starts(e: &Engine, t: TrackId) -> Vec<i64> {
    e.session().track(t).map(|t| t.clips().iter().map(|c| c.start).collect()).unwrap_or_default()
}

/// The names of the clips on a track that start at `at`.
fn names_at(e: &Engine, t: TrackId, at: i64) -> Vec<String> {
    e.session().track(t).map(|t| t.clips().iter().filter(|c| c.start == at).map(|c| c.name.clone()).collect()).unwrap_or_default()
}

/// Audio pasted onto an instrument track or an Aux, and MIDI pasted onto an audio track, is refused with a
/// message, and nothing changes: no clip anywhere, no undo step.
#[test]
fn a_paste_onto_a_track_that_cannot_hold_the_clips_is_refused_and_changes_nothing() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0, r.a2.0], "start": 0, "end": 48_000})).unwrap();
    let audio_targets = [vec![r.keys.0], vec![r.aux.0], vec![r.a1.0, r.keys.0]];
    for targets in audio_targets {
        let before = r.e.session().clone();
        let undo = r.e.undo_label().map(str::to_string);
        let got = r.e.execute("edit.paste", &json!({"tracks": targets, "at": 96_000}));
        assert!(got.is_err(), "audio onto {targets:?} must be refused, got {got:?}");
        assert!(!got.unwrap_err().to_string().is_empty());
        assert_eq!(r.e.session().tracks, before.tracks, "a refused paste changes no track");
        assert_eq!(r.e.undo_label().map(str::to_string), undo, "a refused paste adds no undo step");
    }
    r.e.execute("edit.copy", &json!({"tracks": [r.keys.0], "start": 0, "end": 48_000})).unwrap();
    let before = r.e.session().clone();
    let got = r.e.execute("edit.paste", &json!({"tracks": [r.a1.0], "at": 96_000}));
    assert!(got.is_err(), "MIDI onto an audio track must be refused, got {got:?}");
    assert_eq!(r.e.session().tracks, before.tracks);
}

/// Clipboard track i goes to selected track i: extra copied tracks are left out, and extra selected
/// tracks get nothing.
#[test]
fn copied_tracks_land_one_to_one_on_the_selected_tracks() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0, r.a2.0], "start": 0, "end": 48_000})).unwrap();
    r.e.execute("edit.paste", &json!({"tracks": [r.a1.0], "at": 96_000})).unwrap();
    assert_eq!(names_at(&r.e, r.a1, 96_000), ["c1"], "the first selected track gets the first copied track");
    assert!(!starts(&r.e, r.a2).contains(&96_000), "the second copied track has no selected track to go to");

    r.e.execute("edit.paste", &json!({"tracks": [r.a1.0, r.a2.0], "at": 150_000})).unwrap();
    assert_eq!(names_at(&r.e, r.a1, 150_000), ["c1"]);
    assert_eq!(names_at(&r.e, r.a2, 150_000), ["c2"], "copied track 2 goes to selected track 2");
    r.e.execute("edit.paste", &json!({"tracks": [r.a2.0, r.a1.0], "at": 250_000})).unwrap();
    assert_eq!(names_at(&r.e, r.a2, 250_000), ["c1"], "the mapping follows the order of the selected tracks");
    assert_eq!(names_at(&r.e, r.a1, 250_000), ["c2"]);

    r.e.execute("edit.copy", &json!({"tracks": [r.a2.0], "start": 0, "end": 48_000})).unwrap();
    r.e.execute("edit.paste", &json!({"tracks": [r.a1.0, r.a2.0], "at": 400_000})).unwrap();
    assert_eq!(names_at(&r.e, r.a1, 400_000), ["c2"]);
    assert!(!starts(&r.e, r.a2).contains(&400_000), "one copied track fills only the first selected track");
}

/// Paste to Fill follows the same rules as Paste.
#[test]
fn repeat_to_fill_maps_tracks_like_paste_and_refuses_the_wrong_kind() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0], "start": 0, "end": 48_000})).unwrap();
    let before = r.e.session().clone();
    let got = r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.keys.0], "start": 96_000, "end": 192_000}));
    assert!(got.is_err(), "audio repeated onto an instrument track must be refused, got {got:?}");
    assert_eq!(r.e.session().tracks, before.tracks);
    r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.a1.0, r.a2.0], "start": 96_000, "end": 192_000})).unwrap();
    assert!(starts(&r.e, r.a1).contains(&96_000));
    assert!(!starts(&r.e, r.a2).contains(&96_000));
}

/// A clip that starts past the end of the fill range is never placed, so it doesn't make the fill refuse;
/// one inside the range still does.
#[test]
fn repeat_to_fill_checks_only_the_clips_it_places() {
    let mut r = rig();
    // The MIDI clip sits at 40_000..48_000 of the copied range.
    r.e.execute("edit.clear", &json!({"tracks": [r.keys.0], "start": 0, "end": 48_000})).unwrap();
    let id = r.e.session_mut().new_clip_id();
    ops::place_clip(r.e.session_mut(), r.keys, Clip::midi(id, "m", 40_000, 8_000, soundcraft_midi::Sequence::default()));
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0, r.keys.0], "start": 0, "end": 48_000})).unwrap();
    // Filling 200_000..240_000 ends exactly where the MIDI clip would start (240_000): it isn't placed.
    r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.a1.0, r.a2.0], "start": 200_000, "end": 240_000})).unwrap();
    assert!(starts(&r.e, r.a1).contains(&200_000));
    assert_eq!(starts(&r.e, r.a2), [0], "nothing was placed on the second track");
    // One sample more and the MIDI clip is inside the range.
    let before = r.e.session().clone();
    let got = r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.a1.0, r.a2.0], "start": 300_000, "end": 340_001}));
    assert!(got.is_err(), "a MIDI clip inside the range onto an audio track must be refused, got {got:?}");
    assert_eq!(r.e.session().tracks, before.tracks);
}

/// The pause between two copied clips is part of what was copied: pasted over other material, it is silent there too. What
/// lies before the first pasted clip and after the last one stays, and so does a locked clip.
#[test]
fn a_paste_clears_the_gaps_between_its_clips() {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("B"));
    for (t, start, len) in [(a, 1_000, 1_000), (a, 4_000, 1_000), (b, 0, 100_000)] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(1), 0, start, len));
    }
    let mut e = Engine::new(s);
    let spans = |e: &Engine| e.session().track(b).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
    let whole = spans(&e);
    e.execute("edit.copy", &json!({"tracks": [a.0], "start": 0, "end": 6_000})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [b.0], "at": 10_000})).unwrap();
    assert_eq!(spans(&e), [(0, 11_000), (11_000, 12_000), (14_000, 15_000), (15_000, 100_000)]);
    assert!(e.undo());
    assert_eq!(spans(&e), whole);

    // Two repeats: silent in the pause between them, and in the one after the last clip up to the end of the range.
    e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [b.0], "start": 10_000, "end": 22_000})).unwrap();
    assert_eq!(spans(&e), [(0, 11_000), (11_000, 12_000), (14_000, 15_000), (17_000, 18_000), (20_000, 21_000), (22_000, 100_000)]);
    assert!(e.undo());

    // The range ends in the pause of the second repeat: silent up to there.
    e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [b.0], "start": 10_000, "end": 19_000})).unwrap();
    assert_eq!(spans(&e), [(0, 11_000), (11_000, 12_000), (14_000, 15_000), (17_000, 18_000), (19_000, 100_000)]);
    assert!(e.undo());

    let id = e.session().track(b).unwrap().clips()[0].id;
    e.execute("clip.time_lock", &json!({"clips": [id.0]})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [b.0], "at": 10_000})).unwrap();
    assert!(spans(&e).contains(&whole[0]), "{:?}", spans(&e));
}

/// A clip that Repeat to Fill clears out of a pause, or before the end of the range, leaves the clip selection too.
#[test]
fn repeat_to_fill_drops_the_clips_it_clears_from_the_selection() {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("B"));
    for (t, start, len) in [(a, 1_000, 1_000), (a, 4_000, 1_000), (b, 0, 100_000)] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(1), 0, start, len));
    }
    // Clips of B that lie in the pause between the repeats, and in the one after the last repeat.
    let (mid, tail) = (s.new_clip_id(), s.new_clip_id());
    ops::place_clip(&mut s, b, Clip::audio(mid, "m", SourceId(1), 0, 12_500, 500));
    ops::place_clip(&mut s, b, Clip::audio(tail, "t", SourceId(1), 0, 21_500, 100));
    let kept = s.track(b).unwrap().clips()[0].id;
    s.edit.selected_clips = vec![kept, mid, tail];
    let mut e = Engine::new(s);
    e.execute("edit.copy", &json!({"tracks": [a.0], "start": 0, "end": 6_000})).unwrap();
    e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [b.0], "start": 10_000, "end": 22_000})).unwrap();
    assert_eq!(e.session().edit.selected_clips, [kept]);
}

/// Paste Special > Merge MIDI follows the same rules as Paste, with or without a MIDI clip to merge into.
#[test]
fn merge_midi_maps_tracks_like_paste_and_refuses_the_wrong_kind() {
    let mut r = rig();
    for (from, onto) in [(r.a1, vec![r.keys.0]), (r.keys, vec![r.a1.0]), (r.keys, vec![r.aux.0])] {
        r.e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 48_000})).unwrap();
        // At 24_000 the target has a clip of its own, at 96_000 it is empty.
        for at in [24_000, 96_000] {
            let before = r.e.session_arc();
            let undo = r.e.undo_label().map(str::to_string);
            let got = r.e.execute("edit.paste_merge_midi", &json!({"tracks": onto, "at": at}));
            assert!(got.is_err(), "{from:?} onto {onto:?} at {at} must be refused, got {got:?}");
            assert!(std::sync::Arc::ptr_eq(&r.e.session_arc(), &before), "a refused paste never touches the session");
            assert_eq!(r.e.undo_label().map(str::to_string), undo, "a refused paste adds no undo step");
        }
    }

    let more = r.e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("More"));
    r.e.execute("edit.copy", &json!({"tracks": [r.keys.0], "start": 0, "end": 48_000})).unwrap();
    r.e.execute("edit.paste_merge_midi", &json!({"tracks": [r.keys.0, more.0], "at": 96_000})).unwrap();
    assert_eq!(names_at(&r.e, r.keys, 96_000), ["m"]);
    assert!(starts(&r.e, more).is_empty(), "one copied track goes only to the first selected track");
}

/// The start and pitch of every note a track plays, with starts in ticks from the session's start.
fn played(e: &Engine, t: TrackId) -> Vec<(i64, u8)> {
    let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(e, Some(&[t])).unwrap()).unwrap();
    let mut notes: Vec<_> = smf.tracks.iter().flat_map(|t| t.sequence.notes.iter().map(|n| (n.start, n.pitch))).collect();
    notes.sort_unstable();
    notes
}

/// Merge MIDI keeps the notes that were there and adds every copied one, also when the clips on the
/// track begin after the paste point, and when there is more than one of them.
#[test]
fn merge_midi_keeps_every_note_when_clips_begin_after_the_paste_point() {
    let phrase = |pitch: u8, notes: i64| {
        let mut sequence = soundcraft_midi::Sequence::default();
        for i in 0..notes {
            sequence.notes.push(soundcraft_midi::Note { start: i * 480, length: 240, pitch, velocity: 100, release_velocity: 64, channel: 0 });
        }
        sequence
    };
    // One copied note every 24,000 samples, from 0 to 192,000.
    for there in [vec![(48_000, 48_000)], vec![(48_000, 48_000), (144_000, 24_000)], vec![(0, 48_000), (96_000, 24_000)], vec![(144_000, 96_000)]] {
        for locked in [false, true] {
            let mut s = Session::default();
            let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let id = s.new_clip_id();
            ops::place_clip(&mut s, from, Clip::midi(id, "copied", 0, 192_000, phrase(60, 8)));
            for (start, length) in &there {
                let id = s.new_clip_id();
                let mut clip = Clip::midi(id, "there", *start, *length, phrase(72, length / 24_000));
                clip.time_locked = locked;
                ops::place_clip(&mut s, onto, clip);
            }
            let mut e = Engine::new(s);
            let mut want = played(&e, from);
            want.extend(played(&e, onto));
            want.sort_unstable();
            e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 192_000})).unwrap();
            e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
            assert_eq!(played(&e, onto), want, "{there:?}, locked: {locked}");
        }
    }
}

/// A clip that Merge MIDI makes longer at the front still gets its performance back in its place.
#[test]
fn restore_performance_is_in_place_after_merge_midi_moved_the_clips_start() {
    let one = |start: i64, pitch: u8| {
        let note = soundcraft_midi::Note { start, length: 240, pitch, velocity: 100, release_velocity: 64, channel: 0 };
        soundcraft_midi::Sequence { notes: vec![note], ..Default::default() }
    };
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let (copied, there) = (s.new_clip_id(), s.new_clip_id());
    ops::place_clip(&mut s, from, Clip::midi(copied, "copied", 0, 96_000, one(0, 60)));
    ops::place_clip(&mut s, onto, Clip::midi(there, "there", 48_000, 48_000, one(40, 72)));
    let mut e = Engine::new(s);
    let performance = played(&e, onto);
    e.execute("event.flatten_performance", &json!({"clips": [there.0]})).unwrap();
    e.execute("event.quantize", &json!({"clips": [there.0], "grid": "1/4"})).unwrap();
    assert_ne!(played(&e, onto), performance, "the quantize must move the note for this test to say anything");
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 96_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    e.execute("event.restore_performance", &json!({"clips": [there.0]})).unwrap();
    let restored: Vec<_> = played(&e, onto).into_iter().filter(|(_, pitch)| *pitch == 72).collect();
    assert_eq!(restored, performance);
}

/// Notes that an earlier trim hid past a clip's end stay silent when Merge MIDI makes that clip longer, and a
/// note the trim cut keeps the length it was heard with.
#[test]
fn merge_midi_leaves_notes_hidden_past_a_clips_end_silent() {
    let phrase = |pitch: u8, length: i64| {
        let note = |start| soundcraft_midi::Note { start, length, pitch, velocity: 100, release_velocity: 64, channel: 0 };
        soundcraft_midi::Sequence { notes: vec![note(0), note(960)], ..Default::default() }
    };
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let (copied, there) = (s.new_clip_id(), s.new_clip_id());
    ops::place_clip(&mut s, from, Clip::midi(copied, "copied", 0, 96_000, phrase(60, 240)));
    // The clip ends at tick 480: its first note is cut there, and its second one is hidden.
    ops::place_clip(&mut s, onto, Clip::midi(there, "there", 0, 24_000, phrase(72, 720)));
    let mut e = Engine::new(s);
    let heard = |e: &Engine| {
        let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(e, Some(&[onto])).unwrap()).unwrap();
        let notes = smf.tracks.iter().flat_map(|t| &t.sequence.notes);
        notes.filter(|n| n.pitch == 72).map(|n| (n.start, n.length)).collect::<Vec<_>>()
    };
    let before = heard(&e);
    assert_eq!(before.len(), 1, "the trim hides the second note");
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 96_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    assert_eq!(played(&e, onto).iter().filter(|(_, pitch)| *pitch == 60).count(), 2, "both copied notes are there");
    assert_eq!(heard(&e), before);
}

/// The notes that fall beside a muted clip are heard: it takes only those that fall on it. In front of it the case is
/// MaxFairwinds' (#3455).
#[test]
fn merge_midi_beside_a_muted_clip_is_heard() {
    const BAR: i64 = 96_000;
    let phrase = |pitch: u8, bars: i64| {
        let note = |i| soundcraft_midi::Note { start: i * 960, length: 480, pitch, velocity: 100, release_velocity: 64, channel: 0 };
        soundcraft_midi::Sequence { notes: (0..bars * 4).map(note).collect(), ..Default::default() }
    };
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let (copied, there) = (s.new_clip_id(), s.new_clip_id());
    // Three bars are copied. On the other track there is only a muted clip in bar 2.
    ops::place_clip(&mut s, from, Clip::midi(copied, "copied", 0, 3 * BAR, phrase(60, 3)));
    let mut muted = Clip::midi(there, "there", BAR, BAR, phrase(72, 1));
    muted.muted = true;
    ops::place_clip(&mut s, onto, muted);
    let mut e = Engine::new(s);
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 3 * BAR})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    let clips = e.session().track(onto).unwrap().clips();
    let parts: Vec<_> = clips
        .iter()
        .map(|c| {
            let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { panic!("a MIDI clip") };
            let pasted: Vec<_> = sequence.notes.iter().filter(|n| n.pitch == 60).map(|n| n.start).collect();
            (c.start / BAR, c.length / BAR, c.muted, pasted, sequence.notes.len())
        })
        .collect();
    let bar = vec![0, 960, 1920, 2880];
    assert_eq!(parts, [(0, 1, false, bar.clone(), 4), (1, 1, true, bar.clone(), 8), (2, 1, false, bar, 4)]);
}

/// The pitch and start, in ticks from the session's start, of every note a track lets you hear.
fn heard(e: &Engine, t: TrackId) -> Vec<(u8, i64)> {
    let s = e.session();
    let mut notes = Vec::new();
    for c in s.track(t).unwrap().clips().iter().filter(|c| !c.muted) {
        let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { continue };
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let ticks = sequence.notes.iter().map(|n| (n.pitch, base + n.start));
        notes.extend(ticks.filter(|(_, tick)| s.tempo.tick_to_samples(*tick, s.sample_rate) < c.end()));
    }
    notes.sort_unstable();
    notes
}

/// A track with MIDI clips from a start to an end, muted and edit-locked or not, that may lie over each other, each with
/// a note of the given pitch on every beat. The notes heard on it before and after Merge MIDI puts three bars with a
/// pitch 60 on every beat at the session's start.
type There = (i64, i64, u8, bool, bool);
fn merged_over(there: &[There]) -> (Engine, TrackId, Vec<(u8, i64)>, Vec<(u8, i64)>) {
    let phrase = |pitch: u8, length: i64| {
        let note = |i| soundcraft_midi::Note { start: i * 960, length: 480, pitch, velocity: 100, release_velocity: 64, channel: 0 };
        soundcraft_midi::Sequence { notes: (0..(length + 23_999) / 24_000).map(note).collect(), ..Default::default() }
    };
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    ops::place_clip(&mut s, from, Clip::midi(id, "copied", 0, 288_000, phrase(60, 288_000)));
    for &(start, end, pitch, muted, locked) in there {
        let mut clip = Clip::midi(s.new_clip_id(), "there", start, end - start, phrase(pitch, end - start));
        (clip.muted, clip.edit_locked) = (muted, locked);
        s.track_mut(onto).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let mut e = Engine::new(s);
    let before = heard(&e, onto);
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 288_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    let after = heard(&e, onto);
    (e, onto, before, after)
}

/// Merge MIDI leaves an edit-locked clip that lies over another one alone: all notes go into the one under it.
#[test]
fn merge_midi_leaves_an_edit_locked_clip_over_another_alone() {
    let locked = |start| (start, 48_000, 74, false, true);
    let (e, onto, before, after) = merged_over(&[(0, 96_000, 72, false, false), locked(0), locked(24_000)]);
    for c in e.session().track(onto).unwrap().clips().iter().filter(|c| c.edit_locked) {
        let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { continue };
        assert!(sequence.notes.iter().all(|n| n.pitch == 74), "the locked clip at {} got notes", c.start);
    }
    assert_eq!(after.len(), before.len() + 12, "every copied note is heard");
}

/// A longer clip under a muted one keeps the notes it plays past the muted clip's end.
#[test]
fn merge_midi_past_a_muted_clip_keeps_the_notes_of_a_clip_under_it() {
    let (_, _, before, after) = merged_over(&[(0, 288_000, 72, false, false), (96_000, 192_000, 74, true, false)]);
    assert!(before.iter().all(|n| after.contains(n)), "{after:?}");
    assert_eq!(after.len(), before.len() + 8, "all but the four that fall on the muted clip");
}

/// A short clip inside a longer muted one doesn't grow over it: the notes that fall only on the muted clip go into it.
#[test]
fn merge_midi_inside_a_muted_clip_keeps_the_notes_after_the_clip_silent() {
    let (e, onto, before, after) = merged_over(&[(0, 288_000, 72, true, false), (96_000, 192_000, 74, false, false)]);
    assert!(before.iter().all(|n| after.contains(n)), "{after:?}");
    assert_eq!(after.len(), before.len() + 4, "only the four that fall on the unmuted clip are heard: {after:?}");
    let clips = e.session().track(onto).unwrap().clips();
    let ends: Vec<_> = clips.iter().map(|c| (c.start, c.end(), c.muted)).collect();
    assert_eq!(ends, [(0, 288_000, true), (96_000, 192_000, false)]);
}

/// With three clips over each other too, the notes that fall only on a muted clip go into it, and the clips keep their
/// lengths: a clip inside another one, both inside a muted clip, and a muted clip inside a longer muted one.
#[test]
fn merge_midi_after_nested_clips_in_a_muted_one_stays_silent() {
    let muted = (0, 288_000, 72, true, false);
    let nested = [
        ([muted, (96_000, 240_000, 74, false, false), (144_000, 192_000, 76, false, false)], 6),
        ([muted, (96_000, 240_000, 74, true, false), (144_000, 192_000, 76, true, false)], 0),
        ([muted, (96_000, 240_000, 74, true, false), (144_000, 192_000, 76, false, false)], 2),
    ];
    for (there, copied) in nested {
        let (e, onto, before, after) = merged_over(&there);
        assert!(before.iter().all(|n| after.contains(n)), "{there:?}: {after:?}");
        assert_eq!(after.len(), before.len() + copied, "{there:?}: {after:?}");
        let clips: Vec<_> = e.session().track(onto).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        assert_eq!(clips, there.map(|(start, end, ..)| (start, end)));
    }
}

/// The clips Merge MIDI adds beside a muted clip carry the Clip Effects of the clip that was copied.
#[test]
fn merge_midi_beside_a_muted_clip_keeps_the_copied_clip_effects() {
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = |i| soundcraft_midi::Note { start: i * 960, length: 480, pitch: 60, velocity: 100, release_velocity: 64, channel: 0 };
    let notes = soundcraft_midi::Sequence { notes: (0..12i64).map(note).collect(), ..Default::default() };
    let id = s.new_clip_id();
    ops::place_clip(&mut s, from, Clip::midi(id, "copied", 0, 288_000, notes));
    s.edit.values.insert(format!("clip_fx.{}.gain", id.0), -6.0);
    let mut muted = Clip::midi(s.new_clip_id(), "there", 96_000, 96_000, Default::default());
    muted.muted = true;
    let there = muted.id;
    s.track_mut(onto).unwrap().playlist_mut().unwrap().clips.push(muted);
    let mut e = Engine::new(s);
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 288_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    let added: Vec<_> = e.session().track(onto).unwrap().clips().iter().filter(|c| c.id != there).map(|c| c.id).collect();
    assert!(!added.is_empty(), "the notes beside the muted clip get clips of their own");
    for clip in added {
        assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", clip.0)), Some(&-6.0), "clip {}", clip.0);
    }
}

/// A copied note just before a muted clip is heard, also when the clip starts on no tick and the nearest is the note's.
#[test]
fn merge_midi_just_before_a_muted_clip_is_heard() {
    for in_front in [None, Some((0, 48_000, 72, false, false))] {
        let there: Vec<_> = in_front.into_iter().chain([(96_001, 192_000, 74, true, false)]).collect();
        let (_, _, _, after) = merged_over(&there);
        assert!(after.contains(&(60, 3840)), "{in_front:?}: {after:?}");
    }
}

/// A copied note at or after the end of a muted clip that doesn't end on a tick is heard, and one that starts on it is not.
#[test]
fn merge_midi_at_the_end_of_a_muted_clip_is_heard_after_it() {
    // 192_000 is the tick 7680, which plays inside the muted clip, as the clip ends one sample later.
    let (_, _, _, after) = merged_over(&[(96_000, 192_001, 74, true, false)]);
    assert!(!after.contains(&(60, 7680)), "a note on the muted clip is silent: {after:?}");
    assert!(after.contains(&(60, 8640)), "the note after it is heard: {after:?}");
}

/// A note that plays on a muted clip stays out of the clip that starts where it ends, or a few samples after it.
#[test]
fn merge_midi_notes_on_a_muted_clip_stay_out_of_the_clip_after_it() {
    // The muted clip ends on no tick, and the tick 7680 plays inside it at sample 192_000.
    let (_, _, _, after) = merged_over(&[(96_000, 192_001, 74, true, false), (192_001, 288_000, 72, false, false)]);
    assert!(!after.contains(&(60, 7680)), "a note on the muted clip is silent: {after:?}");
    for next in [192_004, 192_005] {
        let (e, onto, _, _) = merged_over(&[(96_000, 192_004, 74, true, false), (next, 288_000, 72, false, false)]);
        let ticks = |muted: bool| -> usize {
            let clips = e.session().track(onto).unwrap().clips();
            let tempo = &e.session().tempo;
            let sr = e.session().sample_rate;
            clips
                .iter()
                .filter(|c| c.muted == muted)
                .map(|c| {
                    let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { return 0 };
                    let base = tempo.samples_to_ticks(c.start, sr);
                    sequence.notes.iter().filter(|n| n.pitch == 60 && base + n.start == 7680).count()
                })
                .sum()
        };
        assert_eq!((ticks(true), ticks(false)), (1, 0), "the note at tick 7680 goes into the muted clip only (next clip at {next})");
    }
}

/// A pasted note that lasts past the start of the next clip is cut there, also when the clip it starts in lies over it.
#[test]
fn merge_midi_cuts_a_note_where_the_next_clip_starts_when_they_overlap() {
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let long = soundcraft_midi::Note { start: 2880, length: 2880, pitch: 60, velocity: 100, release_velocity: 64, channel: 0 };
    let id = s.new_clip_id();
    ops::place_clip(&mut s, from, Clip::midi(id, "copied", 0, 288_000, soundcraft_midi::Sequence { notes: vec![long], ..Default::default() }));
    for (start, length) in [(0, 288_000), (96_000, 96_000)] {
        let clip = Clip::midi(s.new_clip_id(), "there", start, length, soundcraft_midi::Sequence::default());
        s.track_mut(onto).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let mut e = Engine::new(s);
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 288_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
    let clips = e.session().track(onto).unwrap().clips();
    let first = clips.iter().find(|c| c.start == 0).unwrap();
    let soundcraft_model::ClipContent::Midi { sequence } = &first.content else { panic!("a MIDI clip") };
    let lengths: Vec<_> = sequence.notes.iter().map(|n| (n.start, n.length)).collect();
    assert_eq!(lengths, [(2880, 960)], "cut at tick 3840, where the next clip starts");
}

/// A pasted note that starts in a short clip inside a longer one keeps its length, in the longer clip, and the short
/// clip doesn't get longer. Where only a muted clip goes on, it is cut at the short clip's end.
#[test]
fn merge_midi_keeps_a_held_note_that_outlasts_a_clip_inside_a_longer_one() {
    let held = 3840;
    for (there, plays) in [
        (vec![(0, 288_000, false), (96_000, 192_000, false)], held),
        (vec![(0, 288_000, false), (48_000, 216_000, false), (96_000, 192_000, false)], held),
        // At the same start, and on no tick.
        (vec![(96_001, 288_000, false), (96_001, 192_001, false)], held),
        (vec![(0, 288_000, true), (96_000, 192_000, false)], 1920),
    ] {
        for shared_start in [false, true] {
            let mut s = Session::default();
            let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
            let start = if shared_start { 3840 } else { 5760 };
            let (length, plays) = if shared_start { (held + 1920, plays + 1920) } else { (held, plays) };
            let note = soundcraft_midi::Note { start, length, pitch: 60, velocity: 100, release_velocity: 64, channel: 0 };
            let notes = soundcraft_midi::Sequence { notes: vec![note], ..Default::default() };
            let id = s.new_clip_id();
            ops::place_clip(&mut s, from, Clip::midi(id, "copied", 0, 288_000, notes));
            for &(start, end, muted) in &there {
                let mut clip = Clip::midi(s.new_clip_id(), "there", start, end - start, Default::default());
                clip.muted = muted;
                s.track_mut(onto).unwrap().playlist_mut().unwrap().clips.push(clip);
            }
            let mut e = Engine::new(s);
            e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 288_000})).unwrap();
            e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 0})).unwrap();
            let clips = e.session().track(onto).unwrap().clips();
            assert_eq!(clips.iter().map(|c| c.end()).collect::<Vec<_>>(), there.iter().map(|c| c.1).collect::<Vec<_>>(), "{there:?}");
            let s = e.session();
            let mut lengths = Vec::new();
            for c in clips.iter().filter(|c| !c.muted) {
                let soundcraft_model::ClipContent::Midi { sequence } = &c.content else { continue };
                let end = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate);
                lengths.extend(sequence.notes.iter().map(|n| n.length.min(end - n.start)));
            }
            assert_eq!(lengths, [plays], "{there:?}, note at {start}");
        }
    }
}

/// A clip that grows to the front goes before a locked one it passes: a track's clips stay in order.
#[test]
fn merge_midi_past_a_locked_clip_keeps_the_clips_in_order() {
    let (e, onto, ..) = merged_over(&[(24_000, 48_000, 74, false, true), (96_000, 192_000, 72, false, false)]);
    assert!(e.session().track(onto).unwrap().clips().is_sorted_by_key(|c| c.start));
}

/// Merge MIDI never writes into an edit-locked clip, also when it is the first or the only one there: the notes go into
/// another clip or one of their own over it. Undo takes them out again.
#[test]
fn merge_midi_never_writes_into_an_edit_locked_clip() {
    let locked = (0, 480_000, 74, false, true);
    for others in [vec![], vec![(24_000, 96_000, 72, false, false)]] {
        let there: Vec<_> = [locked].into_iter().chain(others).collect();
        let (mut e, onto, before, after) = merged_over(&there);
        let kept = |e: &Engine| e.session().track(onto).unwrap().clips().iter().find(|c| c.edit_locked).cloned().unwrap();
        let clip = kept(&e);
        assert_eq!(heard(&e, onto).iter().filter(|(pitch, _)| *pitch == 74).count(), 20);
        let soundcraft_model::ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
        assert!(sequence.notes.iter().all(|n| n.pitch == 74), "the locked clip got notes");
        assert_eq!(after.len(), before.len() + 12, "every copied note is heard");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(heard(&e, onto), before);
        assert_eq!(kept(&e), clip);
    }
}

/// Pasted at half the tempo, the notes need more room than they were copied from: they get it over an edit-locked clip.
#[test]
fn merge_midi_over_an_edit_locked_clip_at_a_slower_tempo_is_heard() {
    let mut s = Session::default();
    let from = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let onto = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let note = |i: i64| soundcraft_midi::Note { start: i * 960, length: 480, pitch: 60, velocity: 100, release_velocity: 64, channel: 0 };
    let id = s.new_clip_id();
    ops::place_clip(
        &mut s,
        from,
        Clip::midi(id, "copied", 0, 96_000, soundcraft_midi::Sequence { notes: (0..4).map(note).collect(), ..Default::default() }),
    );
    let mut clip = Clip::midi(s.new_clip_id(), "there", 96_000, 480_000, soundcraft_midi::Sequence::default());
    clip.edit_locked = true;
    ops::place_clip(&mut s, onto, clip);
    s.tempo.set_tempo(3840, 60.0).unwrap();
    let mut e = Engine::new(s);
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 96_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [onto.0], "at": 96_000})).unwrap();
    assert_eq!(heard(&e, onto).len(), 4, "every copied note is heard at half the tempo");
}

/// Clips cut by id leave the ones between them: pasted back, they clear only what each of them covers.
#[test]
fn a_paste_of_clips_cut_by_id_keeps_the_clip_between_them() {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let mut ids = Vec::new();
    for start in [1_000, 4_000, 7_000] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, a, Clip::audio(id, "c", SourceId(1), 0, start, 1_000));
        ids.push(id);
    }
    let mut e = Engine::new(s);
    let spans = |e: &Engine| e.session().track(a).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
    let whole = spans(&e);
    e.execute("edit.cut", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
    assert_eq!(spans(&e), [(4_000, 5_000)]);
    e.execute("edit.paste", &json!({"tracks": [a.0], "at": 1_000})).unwrap();
    assert_eq!(spans(&e), whole);
    assert!(e.undo());
    e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [a.0], "start": 1_000, "end": 8_000})).unwrap();
    assert_eq!(spans(&e), whole);
}

/// The clip between the ones cut by id keeps its volume too, where they came from and where another clip lies between them.
#[test]
fn a_paste_of_clips_cut_by_id_keeps_the_volume_between_them() {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let mut ids = Vec::new();
    for start in [1_000, 4_000, 7_000, 24_000] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, a, Clip::audio(id, "c", SourceId(1), 0, start, 1_000));
        ids.push(id);
    }
    let volume = s.track_mut(a).unwrap().lane_mut(&AutoParam::Volume);
    for (at, db) in [(500, 0.0), (1_500, -6.0), (4_500, -12.0), (7_500, -3.0), (20_000, 0.0), (24_500, -9.0), (30_000, 0.0)] {
        volume.set_point(at, db);
    }
    let mut e = Engine::new(s);
    let heard = |e: &Engine, r: std::ops::Range<i64>| {
        let t = e.session().track(a).unwrap();
        r.map(|at| t.lane(&AutoParam::Volume).unwrap().value_at(at, 0.0)).collect::<Vec<_>>()
    };
    let same = |was: &[f32], now: &[f32]| was.iter().zip(now).all(|(a, b)| (a - b).abs() < 0.01);
    let whole = heard(&e, 0..31_000);
    e.execute("edit.cut", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [a.0], "at": 1_000})).unwrap();
    assert!(same(&whole, &heard(&e, 0..31_000)), "back where they came from");
    e.execute("edit.paste", &json!({"tracks": [a.0], "at": 21_000})).unwrap();
    assert!(same(&whole[22_000..27_000], &heard(&e, 22_000..27_000)), "what lies between them keeps its volume");
    assert!((heard(&e, 21_500..21_501)[0] + 6.0).abs() < 0.01, "and the pasted clips bring theirs");
}

/// Clips at `spans` on one track with the volume points `points`; cut by id, all of them. The engine, the track and its
/// volume over the first second before the cut.
fn all_cut_by_id(spans: &[(i64, i64)], points: &[(i64, f32)]) -> (Engine, TrackId, Vec<f32>) {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let mut ids = Vec::new();
    for &(start, end) in spans {
        let id = s.new_clip_id();
        s.track_mut(a).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "c", SourceId(1), 0, start, end - start));
        ids.push(id.0);
    }
    for &(at, db) in points {
        s.track_mut(a).unwrap().lane_mut(&AutoParam::Volume).set_point(at, db);
    }
    let mut e = Engine::new(s);
    let whole = volume_heard(&e, a);
    e.execute("edit.cut", &json!({"clips": ids})).unwrap();
    (e, a, whole)
}

fn volume_heard(e: &Engine, track: TrackId) -> Vec<f32> {
    let t = e.session().track(track).unwrap();
    (0..48_000).map(|at| t.lane(&AutoParam::Volume).unwrap().value_at(at, 0.0)).collect()
}

/// The first place where `now` is not `was`, with both values.
fn first_difference(was: &[f32], now: &[f32]) -> Option<(usize, f32, f32)> {
    was.iter().zip(now).enumerate().find(|(_, (a, b))| (*a - *b).abs() >= 0.01).map(|(at, (a, b))| (at, *a, *b))
}

/// A crossfaded pair cut by id and pasted back has the volume it had, under the crossfade too.
#[test]
fn a_crossfaded_pair_cut_by_id_gets_its_volume_back() {
    // None lies under both clips.
    let points = [(500, 0.0), (2_000, -20.0), (7_000, -3.0), (9_000, -12.0)];
    let (mut e, a, whole) = all_cut_by_id(&[(1_000, 6_000), (4_000, 8_000)], &points);
    e.execute("edit.paste", &json!({"tracks": [a.0], "at": 1_000})).unwrap();
    assert_eq!(first_difference(&whole, &volume_heard(&e, a)), None);
}

/// A clip without a volume point of its own brings its volume too: it doesn't take the points where it lands.
#[test]
fn a_clip_cut_by_id_without_points_brings_its_volume() {
    let points = [(500, 0.0), (1_500, -6.0), (1_900, -9.0), (20_000, 0.0), (23_500, -30.0), (26_000, 0.0)];
    let (mut e, a, whole) = all_cut_by_id(&[(1_000, 2_000), (4_000, 5_000)], &points);
    e.execute("edit.paste", &json!({"tracks": [a.0], "at": 20_000})).unwrap();
    let now = volume_heard(&e, a);
    let there = |was: std::ops::Range<usize>, at: usize| first_difference(&whole[was.clone()], &now[at..at + was.len()]);
    // The clip with points, the one without, and what lies between them where they land.
    assert_eq!([there(1_000..2_000, 20_000), there(4_000..5_000, 23_000), there(21_000..23_000, 21_000)], [None; 3]);
}
