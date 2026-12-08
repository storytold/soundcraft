use proptest::prelude::*;
use soundcraft_midi::ops::*;
use soundcraft_midi::*;

fn n(pitch: u8, start: i64, length: i64) -> Note {
    Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }
}

fn starts(notes: &[Note]) -> Vec<i64> {
    notes.iter().map(|n| n.start).collect()
}

#[test]
fn quantize_full_strength() {
    let mut notes = vec![n(60, 10, 200), n(60, 230, 100), n(60, 365, 50), n(60, -20, 40)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, ..Default::default() });
    assert_eq!(starts(&notes), vec![0, 240, 480, 0]);
    // Durations preserved by default.
    assert_eq!(notes.iter().map(|n| n.length).collect::<Vec<_>>(), vec![200, 100, 50, 40]);
}

#[test]
fn quantize_half_strength() {
    let mut notes = vec![n(60, 20, 100), n(60, 220, 100)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, strength: 0.5, ..Default::default() });
    assert_eq!(starts(&notes), vec![10, 230]);
}

#[test]
fn quantize_swing() {
    // 100% swing on a 1/8 (480) grid moves odd lines by 480/3 = 160 (triplet feel).
    let mut notes = vec![n(60, 0, 10), n(60, 470, 10), n(60, 650, 10), n(60, 950, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 480, swing: 1.0, ..Default::default() });
    assert_eq!(starts(&notes), vec![0, 640, 640, 960]);
    let mut notes = vec![n(60, 480, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 480, swing: 0.5, ..Default::default() });
    assert_eq!(starts(&notes), vec![560]);
}

#[test]
fn quantize_include_exclude() {
    let opts = QuantizeOptions { grid_ticks: 240, include_within: 0.5, ..Default::default() };
    // Half grid = 120; include within 60 ticks.
    let mut notes = vec![n(60, 50, 10), n(60, 100, 10)];
    quantize(&mut notes, &opts);
    assert_eq!(starts(&notes), vec![0, 100]);

    let opts = QuantizeOptions { grid_ticks: 240, exclude_within: 0.25, ..Default::default() };
    // Exclude closer than 30 ticks.
    let mut notes = vec![n(60, 20, 10), n(60, 50, 10)];
    quantize(&mut notes, &opts);
    assert_eq!(starts(&notes), vec![20, 0]);
}

#[test]
fn quantize_ends_and_duration() {
    let mut notes = vec![n(60, 10, 220)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, quantize_ends: true, ..Default::default() });
    assert_eq!((notes[0].start, notes[0].length), (0, 240));

    let mut notes = vec![n(60, 10, 220)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, preserve_duration: false, ..Default::default() });
    assert_eq!((notes[0].start, notes[0].length), (0, 230));

    // Ends quantized onto the start line still keep a length of at least 1.
    let mut notes = vec![n(60, 10, 5)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, quantize_ends: true, ..Default::default() });
    assert_eq!(notes[0].length, 1);
}

#[test]
fn quantize_random_is_deterministic_and_bounded() {
    let opts = QuantizeOptions { grid_ticks: 240, random: 0.5, ..Default::default() };
    let mut a: Vec<Note> = (0..50).map(|i| n(60, i * 240 + 7, 10)).collect();
    let mut b = a.clone();
    quantize(&mut a, &opts);
    quantize(&mut b, &opts);
    assert_eq!(a, b);
    for (i, note) in a.iter().enumerate() {
        assert!((note.start - i as i64 * 240).abs() <= 60);
    }
    let mut c: Vec<Note> = (0..50).map(|i| n(60, i * 240 + 7, 10)).collect();
    quantize_with_seed(&mut c, &opts, 42);
    assert_ne!(a, c);
}

#[test]
fn quantize_degenerate_options() {
    let mut notes = vec![n(60, 17, 10)];
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 0, ..Default::default() });
    quantize(&mut notes, &QuantizeOptions { grid_ticks: -5, ..Default::default() });
    assert_eq!(notes[0].start, 17);
    quantize(&mut notes, &QuantizeOptions { grid_ticks: 240, strength: f32::NAN, swing: f32::INFINITY, ..Default::default() });
    assert_eq!(notes[0].start, 17);
    let mut extreme = vec![n(60, i64::MAX - 10, 1), n(60, i64::MIN + 10, 1)];
    quantize(&mut extreme, &QuantizeOptions { grid_ticks: i64::MAX, random: 1.0, ..Default::default() });
}

#[test]
fn transpose_clamps() {
    let mut notes = vec![n(0, 0, 1), n(60, 0, 1), n(127, 0, 1)];
    transpose(&mut notes, 12);
    assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![12, 72, 127]);
    transpose(&mut notes, -100);
    assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![0, 0, 27]);
    transpose(&mut notes, i32::MAX);
    assert!(notes.iter().all(|n| n.pitch == 127));
}

/// Pitches in the order the notes start.
fn pitches_by_start(notes: &[Note]) -> Vec<u8> {
    let mut by_start = notes.to_vec();
    by_start.sort_by_key(|n| n.start);
    by_start.iter().map(|n| n.pitch).collect()
}

/// The earliest start and the latest end.
fn span(notes: &[Note]) -> (i64, i64) {
    (notes.iter().map(|n| n.start).min().unwrap(), notes.iter().map(Note::end).max().unwrap())
}

#[test]
fn reverse_plays_the_notes_backwards_within_their_span() {
    // A gap before the first note and between the last two, and three different lengths.
    let before = vec![n(60, 480, 240), n(62, 720, 480), n(64, 1440, 120)];
    let mut after = before.clone();
    reverse(&mut after);
    let mut backwards = pitches_by_start(&before);
    backwards.reverse();
    assert_eq!(pitches_by_start(&after), backwards);
    assert_eq!(span(&after), span(&before), "the notes stay where they were");
    for b in &before {
        let a = after.iter().find(|a| a.pitch == b.pitch).unwrap();
        assert_eq!(a.length, b.length, "each note keeps its length");
    }
}

#[test]
fn invert_swaps_the_highest_and_lowest_pitch() {
    let before = vec![n(60, 0, 1), n(64, 1, 1), n(67, 2, 1), n(64, 3, 1)];
    let mut after = before.clone();
    invert(&mut after);
    let range = |notes: &[Note]| (notes.iter().map(|n| n.pitch).min(), notes.iter().map(|n| n.pitch).max());
    assert_eq!(range(&after), range(&before), "the notes keep their range");
    for (i, j) in (0..before.len()).flat_map(|i| (0..before.len()).map(move |j| (i, j))) {
        assert_eq!(before[i].pitch.cmp(&before[j].pitch), after[j].pitch.cmp(&after[i].pitch), "notes {i} and {j} swap places");
    }
}

fn any_realistic_note() -> impl Strategy<Value = Note> {
    (0u8..=127, -1_000_000i64..1_000_000, 1i64..100_000, 1u8..=127, 0u8..16).prop_map(|(pitch, start, length, velocity, channel)| Note {
        pitch,
        velocity,
        release_velocity: 64,
        channel,
        start,
        length,
    })
}

proptest! {
    #[test]
    fn reverse_and_invert_undo_themselves(notes in proptest::collection::vec(any_realistic_note(), 0..32)) {
        let mut reversed = notes.clone();
        reverse(&mut reversed);
        reverse(&mut reversed);
        prop_assert_eq!(&reversed, &notes);
        let mut inverted = notes.clone();
        invert(&mut inverted);
        invert(&mut inverted);
        prop_assert_eq!(&inverted, &notes);
    }

    #[test]
    fn reverse_and_invert_never_panic(raw in proptest::collection::vec((any::<u8>(), any::<i64>(), any::<i64>()), 0..8)) {
        let mut notes: Vec<Note> = raw.into_iter().map(|(pitch, start, length)| n(pitch, start, length)).collect();
        reverse(&mut notes);
        invert(&mut notes);
    }

    #[test]
    fn doubling_then_halving_restores_the_notes(notes in proptest::collection::vec(any_realistic_note(), 0..32), anchor in -1_000_000i64..1_000_000) {
        let mut scaled = notes.clone();
        scale_time(&mut scaled, anchor, 2, 1);
        scale_time(&mut scaled, anchor, 1, 2);
        prop_assert_eq!(&scaled, &notes);
    }

    #[test]
    fn halving_makes_no_note_overlap_one_it_did_not(
        notes in proptest::collection::vec(any_realistic_note().prop_map(|n| Note { length: n.length.max(2), ..n }), 0..32),
        anchor in -1_000_000i64..1_000_000,
    ) {
        let mut halved = notes.clone();
        scale_time(&mut halved, anchor, 1, 2);
        for (i, j) in (0..notes.len()).flat_map(|i| (0..notes.len()).map(move |j| (i, j))) {
            if notes[i].end() <= notes[j].start {
                prop_assert!(halved[i].end() <= halved[j].start, "{:?} and {:?} became {:?} and {:?}", notes[i], notes[j], halved[i], halved[j]);
            }
        }
    }

    #[test]
    fn scale_time_never_panics(
        raw in proptest::collection::vec((any::<i64>(), any::<i64>()), 0..8),
        anchor in any::<i64>(),
        num in any::<i64>(),
        den in any::<i64>(),
    ) {
        let mut notes: Vec<Note> = raw.into_iter().map(|(start, length)| n(60, start, length)).collect();
        scale_time(&mut notes, anchor, num, den);
        prop_assert!(notes.iter().all(|n| n.length >= 1));
    }
}

#[test]
fn doubling_makes_the_notes_take_twice_as_long_from_the_anchor() {
    let before = vec![n(60, 480, 240), n(62, 720, 480), n(64, 1440, 120)];
    let mut after = before.clone();
    scale_time(&mut after, 480, 2, 1);
    assert_eq!(after[0].start, 480, "the note at the anchor stays put");
    let (b, a) = (span(&before), span(&after));
    assert_eq!(a.1 - a.0, 2 * (b.1 - b.0), "the span doubles");
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(a.length, 2 * b.length);
    }
}

#[test]
fn ramp_full_tick_range() {
    let mut notes = vec![n(60, i64::MIN, 1), n(60, 0, 1), n(60, i64::MAX, 1)];
    change_velocity(&mut notes, VelocityOp::Ramp { from: 1, to: 127 });
    assert_eq!(notes.iter().map(|n| n.velocity).collect::<Vec<_>>(), vec![1, 64, 127]);
}

#[test]
fn velocity_ops() {
    let base = vec![n(60, 0, 1), n(60, 100, 1), n(60, 200, 1)];
    let vels = |v: &[Note]| v.iter().map(|n| n.velocity).collect::<Vec<_>>();

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Set(0));
    assert_eq!(vels(&v), vec![1, 1, 1]);
    change_velocity(&mut v, VelocityOp::Set(200));
    assert_eq!(vels(&v), vec![127, 127, 127]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Add(50));
    assert_eq!(vels(&v), vec![127; 3]);
    change_velocity(&mut v, VelocityOp::Add(-500));
    assert_eq!(vels(&v), vec![1; 3]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Scale(0.5));
    assert_eq!(vels(&v), vec![50; 3]);
    change_velocity(&mut v, VelocityOp::Scale(f32::NAN));
    assert_eq!(vels(&v), vec![50; 3]);

    let mut v = vec![n(60, 0, 1), n(60, 0, 1)];
    v[0].velocity = 10;
    v[1].velocity = 120;
    change_velocity(&mut v, VelocityOp::Limit { min: 100, max: 30 });
    assert_eq!(vels(&v), vec![30, 100]);

    let mut v = base.clone();
    change_velocity(&mut v, VelocityOp::Ramp { from: 20, to: 120 });
    assert_eq!(vels(&v), vec![20, 70, 120]);

    let mut a = base.clone();
    let mut b = base.clone();
    change_velocity(&mut a, VelocityOp::Humanize(10));
    change_velocity(&mut b, VelocityOp::Humanize(10));
    assert_eq!(a, b);
    assert!(a.iter().all(|n| (90..=110).contains(&n.velocity)));
}

#[test]
fn duration_ops() {
    let lens = |v: &[Note]| v.iter().map(|n| n.length).collect::<Vec<_>>();
    let base = vec![n(60, 0, 100), n(62, 480, 100), n(64, 480, 50), n(60, 960, 100)];

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Set(0));
    assert_eq!(lens(&v), vec![1; 4]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Add(-75));
    assert_eq!(lens(&v), vec![25, 25, 1, 25]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Scale(2.0));
    assert_eq!(lens(&v), vec![200, 200, 100, 200]);

    let mut v = base.clone();
    change_duration(&mut v, DurationOp::Legato { gap: 10 });
    assert_eq!(lens(&v), vec![470, 470, 470, 100]);

    let mut v = vec![n(60, 0, 500), n(60, 200, 500), n(61, 100, 500), Note { channel: 1, ..n(60, 100, 500) }];
    change_duration(&mut v, DurationOp::RemoveOverlap);
    assert_eq!(lens(&v), vec![200, 500, 500, 500]);
}

#[test]
fn split_by_pitch() {
    let notes = vec![n(36, 0, 1), n(60, 1, 1), n(72, 2, 1), n(48, 3, 1)];
    let (inside, outside) = split_notes(&notes, 60, 40);
    assert_eq!(inside.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![60, 48]);
    assert_eq!(outside.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![36, 72]);
}
