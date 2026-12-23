//! The performance a MIDI clip keeps for Restore Performance follows the clip through splits, trims
//! and copies of a piece of it.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use soundcraft_model::{ChannelFormat, Clip, ClipContent, ClipId, EditMode, Session, TrackId, TrackKind};
use soundcraft_time::SampleRate;

/// Samples in a tick at 48 kHz and 120 BPM.
const TICK: i64 = 25;
/// Where the take's clip starts, in ticks.
const START: i64 = 3840;

/// The session position of a tick in the take.
fn at(tick: i64) -> i64 {
    (START + tick) * TICK
}

fn note(pitch: u8, start: i64) -> Note {
    Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length: 100 }
}

/// One clip of two bars from [`START`], showing the played notes on the 1/4 grid.
fn quantized_take(played: &[(u8, i64)]) -> (Engine, TrackId, ClipId) {
    let mut s = Session::new("MIDI", SampleRate::new(48_000).unwrap());
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    let shown = Sequence { notes: played.iter().map(|&(p, tick)| note(p, (tick + 480) / 960 * 960)).collect(), ..Default::default() };
    let performance = Sequence { notes: played.iter().map(|&(p, tick)| note(p, tick)).collect(), ..Default::default() };
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "take", at(0), 7680 * TICK, shown));
    s.midi_originals.insert(id.0, performance);
    s.edit.edit_mode = EditMode::Slip;
    (Engine::new(s), track, id)
}

/// The notes heard on `track`, as (pitch, tick in the take).
fn heard(e: &Engine, track: TrackId) -> Vec<(u8, i64)> {
    let mut out = Vec::new();
    for c in e.session().track(track).unwrap().clips() {
        let ClipContent::Midi { sequence } = &c.content else { panic!("not MIDI") };
        let base = c.start / TICK - START;
        out.extend(sequence.notes.iter().map(|n| (n.pitch, base + n.start)).filter(|&(_, tick)| at(tick) < c.end()));
    }
    out.sort_by_key(|&(pitch, tick)| (tick, pitch));
    out
}

fn restore(e: &mut Engine, clips: &[ClipId]) {
    let ids: Vec<u64> = clips.iter().map(|c| c.0).collect();
    e.execute("event.restore_performance", &json!({"clips": ids})).unwrap();
}

fn clip_ids(e: &Engine, track: TrackId) -> Vec<ClipId> {
    e.session().track(track).unwrap().clips().iter().map(|c| c.id).collect()
}

#[test]
fn a_split_gives_each_piece_its_own_part_of_the_performance() {
    // The second note was played just before the line it now sits on, where the clip is cut.
    let played = [(60, 20), (62, 1900), (64, 2900)];
    let (mut e, track, _) = quantized_take(&played);
    let shown = heard(&e, track);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1920)})).unwrap();
    assert_eq!(heard(&e, track), shown, "a split changes nothing that sounds");
    let clips = clip_ids(&e, track);
    assert_eq!(clips.len(), 2);
    // Each piece restores its own notes: none is lost, and none sounds in both.
    restore(&mut e, &clips[..1]);
    assert_eq!(heard(&e, track), [(60, 20), shown[1], shown[2]]);
    restore(&mut e, &clips[1..]);
    // The early note can't start before its piece does.
    assert_eq!(heard(&e, track), [(60, 20), (62, 1920), (64, 2900)]);
}

#[test]
fn a_start_trim_keeps_the_performance_where_it_was_played() {
    let cases: [(&str, Value, EditMode); 4] = [
        ("edit.trim_clip", json!({"start": at(960)}), EditMode::Slip),
        // Shuffle keeps the clip where it starts, so the notes move back with the material.
        ("edit.trim_clip", json!({"start": at(960)}), EditMode::Shuffle),
        ("edit.trim_start_to_insertion", json!({"at": at(960)}), EditMode::Slip),
        ("edit.trim_to_selection", json!({"start": at(960), "end": at(4800)}), EditMode::Slip),
    ];
    for (command, mut params, mode) in cases {
        let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
        e.session_mut().edit.edit_mode = mode;
        params["tracks"] = json!([track]);
        params["clip"] = json!(id);
        e.execute(command, &params).unwrap();
        restore(&mut e, &[id]);
        let moved = if mode == EditMode::Shuffle { 960 } else { 0 };
        assert_eq!(heard(&e, track), [(62, 1900 - moved), (64, 2900 - moved)], "{command} in {mode:?}");
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        restore(&mut e, &[id]);
        assert_eq!(heard(&e, track), [(60, 20), (62, 1900), (64, 2900)], "{command} in {mode:?}: undo brings the whole performance back");
    }
}

#[test]
fn a_copied_piece_takes_its_part_of_the_performance() {
    for command in ["edit.duplicate", "edit.repeat"] {
        // Copy the second bar's first half over what follows it.
        let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900), (64, 2900), (65, 5000)]);
        e.execute(command, &json!({"tracks": [track], "start": at(1920), "end": at(3840)})).unwrap();
        let clips = clip_ids(&e, track);
        let copy = e.session().track(track).unwrap().clips().iter().find(|c| c.start == at(3840)).unwrap().id;
        assert_ne!(copy, id, "{command}");
        restore(&mut e, &clips);
        assert_eq!(heard(&e, track), [(60, 20), (62, 1900), (64, 2900), (62, 3840), (64, 4820)], "{command}");
    }
}

#[test]
fn a_note_played_after_the_cut_stays_with_the_piece_that_shows_it() {
    // Shown at 1920, before the cut, but played at 2200, after it.
    let (mut e, track, _) = quantized_take(&[(60, 20), (62, 2200), (64, 2900)]);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(2160)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    let notes = heard(&e, track);
    assert_eq!(notes.iter().map(|n| n.0).collect::<Vec<_>>(), [60, 62, 64], "each note is heard once");
    assert!((1920..2160).contains(&notes[1].1), "{notes:?}");
}

#[test]
fn a_piece_at_the_end_of_a_clip_keeps_a_note_quantized_onto_the_end() {
    // Played at 7600 and shown at 7680, the end of the clip, so it only sounds once restored.
    let take = || quantized_take(&[(60, 20), (62, 3000), (64, 7600)]);
    // The copy is the end of the clip.
    let (mut e, track, _) = take();
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": at(3840), "end": at(7680)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(60, 20), (62, 3000), (64, 7600), (64, 11_440)]);
    // The copy lands inside the clip, which leaves the end of it as a piece of its own.
    let (mut e, track, _) = take();
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": at(0), "end": at(960)})).unwrap();
    let clips = clip_ids(&e, track);
    assert_eq!(clips.len(), 3);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(60, 20), (60, 980), (62, 3000), (64, 7600)]);
}

#[test]
fn controllers_in_the_performance_go_with_their_piece() {
    let (mut e, track, id) = quantized_take(&[(60, 20)]);
    let ctrl = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value };
    e.session_mut().midi_originals.get_mut(&id.0).unwrap().ctrls = vec![ctrl(100, 1), ctrl(2000, 2)];
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1920)})).unwrap();
    let kept = |c: &ClipId| e.session().midi_originals[&c.0].ctrls.clone();
    let clips = clip_ids(&e, track);
    assert_eq!((kept(&clips[0]), kept(&clips[1])), (vec![ctrl(100, 1)], vec![ctrl(80, 2)]));
}

#[test]
fn repeats_of_a_pitch_keep_their_piece_after_one_is_deleted() {
    let (mut e, track, id) = quantized_take(&[(42, 0), (42, 940), (42, 1900), (42, 2860)]);
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content else { panic!("not MIDI") };
    sequence.notes.remove(1);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1920)})).unwrap();
    let right = clip_ids(&e, track)[1];
    let before = heard(&e, track);
    restore(&mut e, &[right]);
    // The hit shown on the cut comes back in the right piece, once.
    assert_eq!(heard(&e, track), [before[0], (42, 1920), (42, 2860)]);
}

/// A flam: both hits went to one line, and both are shown after the cut there.
#[test]
fn two_notes_quantized_to_one_line_both_stay_with_the_piece_that_shows_them() {
    let (mut e, track, id) = quantized_take(&[(38, 940), (38, 970), (38, 2900)]);
    e.execute("edit.trim_clip", &json!({"clip": id, "start": at(960)})).unwrap();
    restore(&mut e, &[id]);
    assert_eq!(heard(&e, track), [(38, 960), (38, 970), (38, 2900)]);
}

/// The first note is as near to the second one's line as the second, but was not quantized to it.
#[test]
fn a_note_as_near_to_a_line_as_the_one_shown_there_does_not_take_its_place() {
    let (mut e, track, id) = quantized_take(&[(60, 440), (60, 1400)]);
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content else { panic!("not MIDI") };
    sequence.notes[1].start = 920;
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1200)})).unwrap();
    let left = clip_ids(&e, track)[0];
    restore(&mut e, &[left]);
    assert_eq!(heard(&e, track), [(60, 440), (60, 1199)], "both are shown before the cut");
}

/// One of two hits at the same place was deleted, so the other shown one stands for one of them only.
#[test]
fn a_shown_note_stands_for_one_played_note() {
    let (mut e, track, id) = quantized_take(&[(38, 940), (38, 940)]);
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content else { panic!("not MIDI") };
    sequence.notes.pop();
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(960)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(38, 940), (38, 960)]);
}

/// The copied part ends one sample after a note starts, which rounds to the note's own tick.
#[test]
fn a_note_in_the_last_tick_of_a_copied_piece_is_not_moved() {
    let (mut e, track, _) = quantized_take(&[(60, 960)]);
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": at(0), "end": at(960) + 1})).unwrap();
    let clips = clip_ids(&e, track);
    let shown = heard(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), shown);
}

#[test]
fn clearing_the_middle_of_a_clip_leaves_no_performance_behind() {
    let (mut e, track, _) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
    e.execute("edit.clear", &json!({"tracks": [track], "start": at(960), "end": at(2400)})).unwrap();
    let mut clips: Vec<u64> = clip_ids(&e, track).iter().map(|c| c.0).collect();
    clips.sort_unstable();
    assert_eq!(e.session().midi_originals.keys().copied().collect::<Vec<_>>(), clips);
}

#[test]
fn a_note_edited_since_goes_by_when_it_was_played() {
    let (mut e, track, id) = quantized_take(&[(60, 20), (60, 1000)]);
    // The second note is dragged far away, past the cut; what was played before the cut stays before it.
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content else { panic!("not MIDI") };
    sequence.notes[1].start = 4000;
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(2880)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(60, 20), (60, 1000)]);
}
