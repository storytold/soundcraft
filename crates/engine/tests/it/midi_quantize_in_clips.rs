//! Quantize in a clip that doesn't begin on a bar line, and near the ends of a clip.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::ClipContent;

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute(id, &p).unwrap_or_else(|err| panic!("{id}: {err}"))
}

/// A song in `meter` with one MIDI clip from the start, `length` ticks long, and notes at `starts`.
fn song(meter: (u32, u32), length: i64, starts: &[i64]) -> Engine {
    let mut e = Engine::default();
    let s = e.session_mut();
    s.tempo.set_meter(0, meter.0, meter.1).unwrap();
    let samples = s.tempo.tick_to_samples(length, s.sample_rate);
    let track = run(&mut e, "track.new", json!({"kind": "instrument", "name": "Keys", "instrument": "subtractive_synth"}))["tracks"][0].clone();
    let clip = run(&mut e, "midi.new_clip", json!({"track": track, "start": 0, "length": samples}))["clip"].clone();
    for start in starts {
        run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 100}));
    }
    e
}

fn split_at(e: &mut Engine, tick: i64) {
    let s = e.session_mut();
    let (track, at) = (s.tracks[0].id, s.tempo.tick_to_samples(tick, s.sample_rate));
    soundcraft_engine::edit::separate_at(s, track, at);
}

fn quantize(e: &mut Engine, grid: &str) -> Value {
    let clips: Vec<u64> = e.session().tracks[0].clips().iter().map(|c| c.id.0).collect();
    run(e, "event.quantize", json!({"clips": clips, "grid": grid}))
}

/// The ticks in the song where a note is heard, over all the clips.
fn heard(e: &Engine) -> Vec<i64> {
    let s = e.session();
    let mut out = Vec::new();
    for c in s.tracks[0].clips() {
        let ClipContent::Midi { sequence } = &c.content else { continue };
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let end = s.tempo.samples_to_ticks(c.end(), s.sample_rate);
        out.extend(sequence.notes.iter().filter(|n| n.start >= 0 && base + n.start < end).map(|n| base + n.start));
    }
    out.sort_unstable();
    out
}

#[test]
fn notes_on_the_beat_stay_there_in_a_clip_that_starts_off_it() {
    // In 7/8 the second bar starts half a beat off the beats of the first, and the second clip starts in it.
    // The last one starts just ahead of the third bar.
    let cases: [_; 5] = [
        ((4, 4), 480, [0, 960, 1920, 3840, 4800]),
        ((4, 4), 4000, [0, 960, 1920, 3840, 4800]),
        ((3, 4), 3500, [0, 960, 1920, 2880, 3840]),
        ((7, 8), 3800, [0, 960, 1920, 4320, 5280]),
        ((7, 8), 6715, [0, 960, 1920, 6720, 7680]),
    ];
    for (meter, split, beats) in cases {
        let mut e = song(meter, 9600, &beats);
        split_at(&mut e, split);
        quantize(&mut e, "1/4");
        assert_eq!(heard(&e), beats, "{meter:?}, split at {split}");
    }
}

#[test]
fn a_grid_longer_than_the_bar_still_counts_from_the_clips_own_bar() {
    let mut e = song((3, 8), 5760, &[0, 1440]);
    quantize(&mut e, "1/1");
    assert_eq!(heard(&e), [0, 0]);
}

#[test]
fn half_strength_goes_half_the_way_in_a_clip_that_starts_just_ahead_of_a_bar() {
    let mut e = song((4, 4), 7680, &[3750, 4800]);
    split_at(&mut e, 3740);
    let clip = e.session().tracks[0].clips()[1].id.0;
    run(&mut e, "event.quantize", json!({"clips": [clip], "grid": "1/4", "strength": 50}));
    let first = heard(&e)[0];
    assert!((3790..=3800).contains(&first), "halfway from 3750 to 3840: {first}");
}

#[test]
fn a_split_does_not_change_where_quantize_puts_the_notes() {
    let played = [30, 940, 1000, 1890, 2900, 3800, 5000, 5700];
    let mut whole = song((4, 4), 7680, &played);
    let mut split = song((4, 4), 7680, &played);
    split_at(&mut split, 1300);
    quantize(&mut whole, "1/8");
    quantize(&mut split, "1/8");
    assert_ne!(heard(&whole), played);
    assert_eq!(heard(&split), heard(&whole));
}

#[test]
fn quantize_never_silences_a_note_near_an_end_of_its_clip() {
    // The nearest lines to the first and last note of the second clip are outside it.
    let played = [10, 1000, 1200, 2000, 3700];
    let mut e = song((4, 4), 3840, &played);
    split_at(&mut e, 1100);
    let reply = quantize(&mut e, "1/4");
    let after = heard(&e);
    assert_eq!(after.len(), played.len(), "every note is still heard: {after:?}");
    assert_eq!(after, [0, 960, 1200, 1920, 3700], "those two stay where they were played");
    assert_eq!(reply["left_in_place"], 2, "and the reply says so");
}

#[test]
fn quantize_does_not_bring_back_a_note_the_clip_hides() {
    // The line nearest to the note past the end is inside the clip.
    let mut e = song((4, 4), 3900, &[950, 3950]);
    assert_eq!(heard(&e), [950]);
    quantize(&mut e, "1/4");
    assert_eq!(heard(&e), [960]);
}

#[test]
fn quantize_keeps_a_note_heard_that_the_track_plays_late() {
    let mut e = song((4, 4), 3840, &[3700]);
    let track = e.session().tracks[0].id.0;
    run(&mut e, "event.midi_rtp", json!({"track": track, "delay": 130}));
    let sounds = |e: &Engine| {
        let end = e.session().tracks[0].clips()[0].end();
        soundcraft_mix::render_range(e.session(), soundcraft_time::Range::new(0, end), 512).iter().flatten().any(|x| x.abs() > 1e-6)
    };
    assert!(sounds(&e));
    // The line at 3720 is inside the clip, but played 130 ticks late it is past the end.
    quantize(&mut e, "1/32");
    assert!(sounds(&e));
}
