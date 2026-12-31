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
    let shown: Vec<_> = played.iter().map(|&(p, tick)| (p, (tick + 480) / 960 * 960)).collect();
    take(played, &shown)
}

/// The same clip, played as `played` and showing `shown`.
fn take(played: &[(u8, i64)], shown: &[(u8, i64)]) -> (Engine, TrackId, ClipId) {
    let mut s = Session::new("MIDI", SampleRate::new(48_000).unwrap());
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let id = s.new_clip_id();
    let sequence = |notes: &[(u8, i64)]| Sequence { notes: notes.iter().map(|&(p, tick)| note(p, tick)).collect(), ..Default::default() };
    let (shown, performance) = (sequence(shown), sequence(played));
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
fn a_start_trimmed_in_and_back_out_brings_the_played_notes_back() {
    let played = [(60, 20), (62, 1900), (64, 2900)];
    for mode in [EditMode::Slip, EditMode::Shuffle] {
        let (mut e, track, id) = quantized_take(&played);
        let ctrl = CtrlEvent { tick: 100, channel: 0, kind: CtrlKind::Cc(1), value: 64 };
        e.session_mut().midi_originals.get_mut(&id.0).unwrap().ctrls = vec![ctrl];
        e.session_mut().edit.edit_mode = mode;
        let trim = |e: &mut Engine, by: i64| {
            let start = e.session().find_clip(id).unwrap().1.start + by * TICK;
            e.execute("edit.trim_clip", &json!({"clip": id, "start": start})).unwrap();
        };
        // In twice, then out in three steps, with the performance restored on the way.
        for (by, first) in [(960, 1), (1440, 2), (-480, 2), (-480, 1), (-1440, 0)] {
            trim(&mut e, by);
            // Saved and opened again.
            let saved = serde_json::to_string(e.session()).unwrap();
            assert_eq!(serde_json::from_str::<Session>(&saved).unwrap().midi_originals, e.session().midi_originals);
            restore(&mut e, &[id]);
            let pitches: Vec<u8> = heard(&e, track).iter().map(|n| n.0).collect();
            assert_eq!(pitches, played[first..].iter().map(|n| n.0).collect::<Vec<_>>(), "{mode:?}, by {by}");
        }
        assert_eq!(heard(&e, track), played, "{mode:?}");
        let ClipContent::Midi { sequence } = &e.session().find_clip(id).unwrap().1.content else { panic!("not MIDI") };
        assert_eq!(sequence.ctrls, [ctrl]);
    }
}

/// What a trim cut off stays with the piece that starts where the clip does, and is in no other.
#[test]
fn notes_a_trim_cut_off_stay_hidden_through_copies_and_splits() {
    let trimmed = || {
        let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
        e.execute("edit.trim_clip", &json!({"clip": id, "start": at(960)})).unwrap();
        (e, track)
    };
    let (mut e, track) = trimmed();
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": at(960), "end": at(7680)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(62, 1900), (64, 2900), (62, 8620), (64, 9620)]);
    let (mut e, track) = trimmed();
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(2400)})).unwrap();
    let clips = clip_ids(&e, track);
    e.execute("edit.trim_clip", &json!({"clip": clips[0], "start": at(0)})).unwrap();
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(60, 20), (62, 1900), (64, 2900)]);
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
fn a_note_as_far_from_where_it_is_shown_as_quantizing_moves_one_stays_with_it() {
    let (mut e, track, _) = take(&[(60, 3000)], &[(60, 440)]);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1000)})).unwrap();
    let clips = clip_ids(&e, track);
    restore(&mut e, &clips);
    assert_eq!(heard(&e, track), [(60, 999)]);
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
fn repeats_of_a_pitch_pair_up_in_order_when_quantized_halfway() {
    // At 50% strength on the 1/4 grid the second note is shown nearer to where the first was played.
    let (mut e, track, _) = take(&[(60, 240), (60, 460)], &[(60, 120), (60, 230)]);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(200)})).unwrap();
    let right = clip_ids(&e, track)[1];
    restore(&mut e, &[right]);
    assert_eq!(heard(&e, track), [(60, 120), (60, 460)], "the right piece brings back its own note only");
}

#[test]
fn a_fast_roll_on_one_key_still_pairs_up() {
    // 1,500 hits on one key, each played just before where it is shown.
    let shown: Vec<_> = (1..=1500).map(|i| (60, i * 5)).collect();
    let played: Vec<_> = shown.iter().map(|&(pitch, tick)| (pitch, tick - 2)).collect();
    let (mut e, track, _) = take(&played, &shown);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(3500)})).unwrap();
    let left = clip_ids(&e, track)[0];
    restore(&mut e, &[left]);
    let left: Vec<_> = heard(&e, track).into_iter().filter(|&(_, tick)| tick < 3500).collect();
    assert_eq!(left.len(), 699, "the hit shown right after the cut was played before it, and stays with the piece after it");
}

#[test]
fn a_note_quantized_to_a_far_bar_line_stays_with_the_piece_that_shows_it() {
    // On a one bar grid both notes are shown well over a beat from where they were played.
    let (mut e, track, id) = take(&[(60, 1500), (62, 2500)], &[(60, 0), (62, 3840)]);
    e.execute("edit.trim_clip", &json!({"clip": id, "start": at(3000)})).unwrap();
    restore(&mut e, &[id]);
    assert_eq!(heard(&e, track), [(62, 3000)]);
    // Full swing moves a note further still.
    let (mut e, track, _) = take(&[(60, 2500)], &[(60, 0)]);
    e.execute("edit.separate", &json!({"tracks": [track], "at": at(1000)})).unwrap();
    let left = clip_ids(&e, track)[0];
    restore(&mut e, &[left]);
    assert_eq!(heard(&e, track).len(), 1, "the piece that shows the note keeps it");
}

#[test]
fn clearing_selected_clips_leaves_no_performance_behind() {
    for mode in [EditMode::Slip, EditMode::Shuffle] {
        let (mut e, track, id) = quantized_take(&[(60, 20)]);
        e.session_mut().edit.edit_mode = mode;
        e.execute("edit.clear", &json!({"tracks": [track], "clips": [id], "start": 0, "end": 0})).unwrap();
        assert!(clip_ids(&e, track).is_empty());
        assert!(e.session().midi_originals.is_empty(), "{mode:?}");
    }
}

#[test]
fn clearing_part_of_a_clip_or_all_of_it_leaves_no_performance_behind() {
    for (start, end, left) in [(960, 2400, 2), (0, 2400, 1), (0, 7680, 0)] {
        let (mut e, track, _) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
        e.execute("edit.clear", &json!({"tracks": [track], "start": at(start), "end": at(end)})).unwrap();
        let mut clips: Vec<u64> = clip_ids(&e, track).iter().map(|c| c.0).collect();
        clips.sort_unstable();
        assert_eq!(clips.len(), left);
        assert_eq!(e.session().midi_originals.keys().copied().collect::<Vec<_>>(), clips, "{start} to {end}");
        e.execute("edit.undo", &json!({})).unwrap();
        let clips = clip_ids(&e, track);
        restore(&mut e, &clips);
        assert_eq!(heard(&e, track), [(60, 20), (62, 1900), (64, 2900)], "undo brings the whole performance back");
    }
}

/// The clips `e` keeps a performance for.
fn kept(e: &Engine) -> Vec<ClipId> {
    e.session().midi_originals.keys().copied().map(ClipId).collect()
}

#[test]
fn deleting_a_track_leaves_no_performance_behind() {
    let (mut e, track, first) = quantized_take(&[(60, 20)]);
    // One clip on a playlist the track doesn't play, one on the playlist it does, and one on another track.
    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
    let s = e.session_mut();
    let other = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    let (second, stays) = (s.new_clip_id(), s.new_clip_id());
    for (t, id) in [(track, second), (other, stays)] {
        let clip = Clip::midi(id, "clip", at(0), 960 * TICK, Sequence::default());
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(clip);
        s.midi_originals.insert(id.0, Sequence::default());
    }
    assert_eq!(kept(&e), [first, second, stays]);
    e.execute("track.delete", &json!({"tracks": [track]})).unwrap();
    assert_eq!(kept(&e), [stays]);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(kept(&e), [first, second, stays], "undo brings the performances back");
}

#[test]
fn deleting_an_unused_playlist_leaves_no_performance_behind() {
    let (mut e, track, id) = quantized_take(&[(60, 20)]);
    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
    assert_eq!(kept(&e), [id], "the clip is on the playlist left");
    e.execute("track.playlist_delete_unused", &json!({"track": track})).unwrap();
    assert!(kept(&e).is_empty());
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(kept(&e), [id]);
}

#[test]
fn clearing_a_clip_in_the_clip_list_leaves_no_performance_behind() {
    let (mut e, track, id) = quantized_take(&[(60, 20)]);
    e.execute("clip.clear", &json!({"clips": [id]})).unwrap();
    assert!(clip_ids(&e, track).is_empty() && kept(&e).is_empty());
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(kept(&e), [id]);
}

#[test]
fn unlooping_leaves_no_performance_of_the_copies_behind() {
    for mode in ["remove", "flatten"] {
        let (mut e, track, id) = quantized_take(&[(60, 20)]);
        e.execute("clip.loop", &json!({"clip": id, "count": 3})).unwrap();
        let clips = clip_ids(&e, track);
        assert_eq!(clips.len(), 3);
        e.execute("event.flatten_performance", &json!({"clips": clips})).unwrap();
        assert_eq!(kept(&e), clips, "each copy has one of its own");
        e.execute("clip.unloop", &json!({"clip": id, "mode": mode})).unwrap();
        assert_eq!(kept(&e), clip_ids(&e, track), "{mode}");
        assert_eq!(kept(&e).len(), if mode == "remove" { 1 } else { 3 });
    }
}

#[test]
fn a_clip_moved_over_another_keeps_its_own_performance() {
    let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900)]);
    let s = e.session_mut();
    let under = s.new_clip_id();
    let covered = Clip::midi(under, "covered", at(9600), 960 * TICK, Sequence::default());
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(covered);
    s.midi_originals.insert(under.0, Sequence::default());
    e.execute("edit.move_clips", &json!({"clips": [id], "to": at(9600)})).unwrap();
    assert_eq!(clip_ids(&e, track), [id]);
    assert_eq!(e.session().midi_originals.keys().copied().collect::<Vec<_>>(), [id.0]);
    restore(&mut e, &[id]);
    assert_eq!(heard(&e, track), [(60, 9620), (62, 11_500)]);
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

/// Make playlist `index` the track's main one.
fn show_playlist(e: &mut Engine, track: TrackId, index: usize) {
    e.execute("track.playlist_select", &json!({"track": track, "index": index})).unwrap();
}

#[test]
fn copies_on_another_playlist_restore_the_performance() {
    let played = [(60, 20), (62, 1900), (64, 2900)];
    let commands = [
        "track.playlist_duplicate",
        "edit.copy_to_new_playlist",
        "edit.copy_to_duplicate_playlist",
        "edit.move_to_new_playlist",
        "edit.move_to_duplicate_playlist",
    ];
    for command in commands {
        let (mut e, track, id) = quantized_take(&played);
        let before = e.session().midi_originals.clone();
        e.execute(command, &json!({"tracks": [track], "start": at(0), "end": at(7680)})).unwrap();
        // Saved and opened again.
        let saved = serde_json::to_string(e.session()).unwrap();
        let mut opened: Session = serde_json::from_str(&saved).unwrap();
        opened.edit.edit_mode = EditMode::Slip;
        let mut o = Engine::new(opened);
        show_playlist(&mut o, track, 1);
        let copy = clip_ids(&o, track);
        assert!(copy.len() == 1 && copy != [id], "{command}");
        restore(&mut o, &copy);
        assert_eq!(heard(&o, track), played, "{command}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().midi_originals, before, "{command}: undo");
    }
}

#[test]
fn comping_part_of_a_take_brings_that_part_of_the_performance() {
    // The second note was played just before the line it now sits on, and the third just after it.
    let played = [(60, 20), (62, 1900), (64, 3860), (65, 5000)];
    let (mut e, track, _) = quantized_take(&played);
    e.execute("track.playlist_new", &json!({"track": track})).unwrap();
    // Two parts of the take that meet at the second note's line.
    for (start, end) in [(0, 1920), (1920, 4800)] {
        e.execute("track.playlist_promote", &json!({"track": track, "playlist": 0, "start": at(start), "end": at(end)})).unwrap();
    }
    let clips = clip_ids(&e, track);
    assert_eq!(clips.len(), 2);
    restore(&mut e, &clips);
    // Every note once, and none from past the end.
    assert_eq!(heard(&e, track), [(60, 20), (62, 1920), (64, 3860)]);
    // The take itself keeps its whole performance.
    show_playlist(&mut e, track, 0);
    let whole = clip_ids(&e, track);
    restore(&mut e, &whole);
    assert_eq!(heard(&e, track), played);
}

#[test]
fn a_copy_cut_between_two_ticks_restores_only_what_it_showed() {
    // The second note is shown past the cut, but was played before it.
    let (mut e, track, _) = quantized_take(&[(60, 20), (62, 1900)]);
    e.execute("edit.copy_to_new_playlist", &json!({"tracks": [track], "start": at(0), "end": at(1910) + 10})).unwrap();
    let copy = clip_ids(&e, track);
    assert_eq!(heard(&e, track), [(60, 0)]);
    restore(&mut e, &copy);
    assert_eq!(heard(&e, track), [(60, 20)]);
}

/// The part ends five samples after the second note starts, so its copy plays that note, also once restored.
#[test]
fn a_note_in_the_last_tick_of_a_copy_comes_back() {
    let (mut e, track, _) = quantized_take(&[(60, 20), (62, 1950)]);
    e.execute("edit.copy_to_new_playlist", &json!({"tracks": [track], "start": at(0), "end": at(1920) + 5})).unwrap();
    assert_eq!(heard(&e, track), [(60, 0), (62, 1920)]);
    let copy = clip_ids(&e, track);
    restore(&mut e, &copy);
    assert_eq!(heard(&e, track), [(60, 20), (62, 1920)]);
}

#[test]
fn trimming_a_closed_folder_keeps_the_performance_where_it_was_played() {
    let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
    let folder = e.session_mut().add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Keys"));
    let s = e.session_mut();
    s.track_mut(track).unwrap().folder = Some(folder);
    s.track_mut(folder).unwrap().folder_open = false;
    e.execute("edit.trim_block", &json!({"track": folder, "at": at(0), "start": at(960)})).unwrap();
    restore(&mut e, &[id]);
    assert_eq!(heard(&e, track), [(62, 1900), (64, 2900)]);
}

/// Delete Fades gives a crossfade's later clip a new start: its performance is counted from there too, so Restore Performance
/// puts the notes where they were played.
#[test]
fn restore_after_delete_fades_puts_the_notes_where_they_were_played() {
    let (mut e, track, id) = quantized_take(&[(60, 20), (62, 1900), (64, 2900)]);
    let s = e.session_mut();
    let before = s.new_clip_id();
    // It reaches 1920 ticks into the take, so the take gives up its first 960.
    let clip = Clip::midi(before, "before", at(-960), 2880 * TICK, Sequence::default());
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.insert(0, clip);
    e.execute("edit.fades_delete", &json!({"tracks": [track], "start": 0, "end": at(9600)})).unwrap();
    assert_eq!(e.session().find_clip(id).unwrap().1.start, at(960));
    assert_eq!(heard(&e, track), [(62, 1920), (64, 2880)]);
    restore(&mut e, &[id]);
    assert_eq!(heard(&e, track), [(62, 1900), (64, 2900)]);
}
