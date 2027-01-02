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

fn ctrl(tick: i64, kind: CtrlKind, value: i32) -> CtrlEvent {
    CtrlEvent { tick, channel: 0, kind, value }
}

/// The value `like`'s lane has at `tick`: that of its last event by then.
fn held(ctrls: &[CtrlEvent], like: &CtrlEvent, tick: i64) -> Option<i32> {
    let lane = ctrls.iter().filter(|c| (c.channel, c.kind) == (like.channel, like.kind));
    lane.filter(|c| c.tick <= tick).max_by_key(|c| c.tick).map(|c| c.value)
}

/// The patch that plays at `tick`: the last program change by then, in the bank selected when it came.
fn patch(ctrls: &[CtrlEvent], tick: i64) -> Option<(i32, i32, i32)> {
    let (mut bank, mut patch) = ([0, 0], None);
    for c in ctrls.iter().filter(|c| c.tick <= tick) {
        match c.kind {
            CtrlKind::Cc(0) => bank[0] = c.value,
            CtrlKind::Cc(32) => bank[1] = c.value,
            CtrlKind::Program => patch = Some((bank[0], bank[1], c.value)),
            _ => {}
        }
    }
    patch
}

/// The messages that set a registered parameter only work in their order, and All Notes Off is no value: they stay put.
#[test]
fn reversing_controllers_leaves_parameter_messages_and_note_offs_alone() {
    use CtrlKind::Cc;
    let stay = [ctrl(10, Cc(101), 0), ctrl(10, Cc(100), 0), ctrl(10, Cc(6), 12), ctrl(20, Cc(123), 0)];
    let mut ctrls = vec![ctrl(0, Cc(64), 127), ctrl(480, Cc(64), 0)];
    ctrls.extend(stay);
    reverse_ctrls(&mut ctrls, 0..1920, 3840);
    ctrls.sort_by_key(|c| c.tick);
    let (pedal, stayed): (Vec<_>, Vec<_>) = ctrls.iter().copied().partition(|c| c.kind == Cc(64));
    assert_eq!(stayed, stay);
    assert_ne!(pedal, [ctrl(0, Cc(64), 127), ctrl(480, Cc(64), 0)], "the pedal is reversed");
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

    /// At every tick of the span each lane has the value it had at the tick as far from the other end, and after the span
    /// the one it had there.
    #[test]
    fn reversed_controllers_hold_their_values_backwards(
        moves in proptest::collection::vec((0i64..40, 0u8..2, 0u8..4, 0i32..4), 0..24),
    ) {
        let kinds = [CtrlKind::Cc(64), CtrlKind::Cc(1), CtrlKind::PitchBend, CtrlKind::ChannelPressure];
        let lanes: Vec<_> = (0..2u8).flat_map(|channel| kinds.map(|kind| CtrlEvent { tick: 0, channel, kind, value: 9 })).collect();
        let moved = moves.into_iter().map(|(tick, channel, kind, value)| CtrlEvent { tick, channel, kind: kinds[usize::from(kind)], value });
        let before: Vec<_> = lanes.iter().copied().chain(moved).collect();
        let (start, end) = (10, 30);
        let mut after = before.clone();
        reverse_ctrls(&mut after, start..end, 40);
        after.sort_by_key(|c| c.tick);
        for lane in &lanes {
            for tick in 0..40 {
                let from = if (start..end).contains(&tick) { start + end - 1 - tick } else { tick };
                prop_assert_eq!(held(&after, lane, tick), held(&before, lane, from), "{:?} at {}: {:?} became {:?}", lane, tick, before, after);
            }
        }
    }

    /// The same for the patch, however far a bank select is ahead of its program change, whatever is on one tick and
    /// whichever bank waits for a program change after the span.
    #[test]
    fn reversed_program_changes_keep_their_banks(moves in proptest::collection::vec((0i64..40, 0u8..3, 0i32..3), 0..16)) {
        use CtrlKind::{Cc, Program};
        let kinds = [Cc(0), Cc(32), Program];
        let moved = moves.into_iter().map(|(tick, kind, value)| ctrl(tick, kinds[usize::from(kind)], value));
        let mut before: Vec<_> = [ctrl(0, Cc(0), 1), ctrl(0, Program, 1)].into_iter().chain(moved).collect();
        before.sort_by_key(|c| c.tick);
        let (start, end) = (10, 30);
        let mut after = before.clone();
        reverse_ctrls(&mut after, start..end, 40);
        after.sort_by_key(|c| c.tick);
        for tick in 0..40 {
            let from = if (start..end).contains(&tick) { start + end - 1 - tick } else { tick };
            prop_assert_eq!(patch(&after, tick), patch(&before, from), "at {}: {:?} became {:?}", tick, before, after);
        }
    }

    #[test]
    fn reverse_and_invert_never_panic(raw in proptest::collection::vec((any::<u8>(), any::<i64>(), any::<i64>()), 0..8)) {
        let mut notes: Vec<Note> = raw.into_iter().map(|(pitch, start, length)| n(pitch, start, length)).collect();
        let mut ctrls: Vec<_> = notes.iter().map(|n| ctrl(n.start, CtrlKind::PitchBend, 1)).collect();
        for n in &notes {
            reverse_ctrls(&mut ctrls, n.start..n.length, n.length);
        }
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
    fn halving_keeps_short_notes_of_one_pitch_apart_that_were_apart(
        raw in proptest::collection::vec((0u8..2, 0u8..2, 0i64..24, 1i64..4), 0..24),
        anchor in 0i64..8,
    ) {
        let notes: Vec<Note> = raw.into_iter().map(|(channel, pitch, start, length)| Note { channel, ..n(60 + pitch, start, length) }).collect();
        let mut halved = notes.clone();
        scale_time(&mut halved, anchor, 1, 2);
        for (i, j) in (0..notes.len()).flat_map(|i| (0..notes.len()).map(move |j| (i, j))) {
            if (notes[i].channel, notes[i].pitch) == (notes[j].channel, notes[j].pitch) && notes[i].end() <= notes[j].start {
                prop_assert!(halved[i].end() <= halved[j].start, "{:?} and {:?} became {:?} and {:?}", notes[i], notes[j], halved[i], halved[j]);
            }
        }
        prop_assert!(halved.iter().all(|n| n.length >= 1));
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
fn halving_touching_one_tick_notes_moves_the_second_later_and_says_so() {
    // Both starts round to tick 1 and the first note ends there too, so they would sound together.
    let mut notes = vec![n(60, 1, 1), n(60, 2, 1), n(62, 2, 1)];
    let moved = scale_time(&mut notes, 0, 1, 2);
    assert_eq!(moved, 1, "one note is moved later");
    assert!(notes[0].end() <= notes[1].start, "the same pitch plays one after the other: {notes:?}");
    assert_eq!(notes[2].start, 1, "a note of another pitch stays where it is scaled to");
    // Room enough: nothing moves.
    let mut roomy = vec![n(60, 0, 4), n(60, 4, 4)];
    assert_eq!(scale_time(&mut roomy, 0, 1, 2), 0);
    assert_eq!((roomy[0].start, roomy[0].length, roomy[1].start, roomy[1].length), (0, 2, 2, 2));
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

/// Velocity and length pick together: a loud staccato line comes out of a soft legato part, and
/// neither a loud long note nor a soft short one goes with it.
#[test]
fn split_by_velocity_and_length() {
    let note = |velocity, length| Note { velocity, ..n(60, 0, length) };
    let notes = vec![note(110, 100), note(40, 900), note(110, 900), note(40, 100), note(120, 120)];
    let loud_staccato = NoteFilter { velocity: (100, 127), length: (0, 240), ..NoteFilter::default() };
    let (picked, rest) = split_notes_by(&notes, &loud_staccato);
    assert!(picked.iter().all(|x| x.velocity >= 100 && x.length <= 240), "{picked:?}");
    assert_eq!(picked.len(), 2);
    assert_eq!(rest.len(), 3, "the loud long note and the soft short one stay");
}

/// A run of notes on a few pitches with gaps between repeats, velocities spread out.
fn phrase() -> Vec<Note> {
    (0..32).map(|i| Note { velocity: 20 + (i as u8 * 3), ..n(60 + (i % 4) as u8, i64::from(i) * 240, 120) }).collect()
}

#[test]
fn humanize_stays_within_its_amounts() {
    let base = phrase();
    let mut v = base.clone();
    humanize(&mut v, None, &HumanizeOptions { velocity: 10, timing: 20, duration: 0.25, ..Default::default() }, 7);
    assert_ne!(v, base, "nothing changed");
    for (a, b) in base.iter().zip(&v) {
        assert!(a.velocity.abs_diff(b.velocity) <= 10, "{a:?} -> {b:?}");
        assert!(a.start.abs_diff(b.start) <= 20 && b.start >= 0, "{a:?} -> {b:?}");
        assert!((b.length as f64 - a.length as f64).abs() <= 0.25 * a.length as f64 + 1.0 && b.length >= 1, "{a:?} -> {b:?}");
        assert_eq!((a.pitch, a.channel), (b.pitch, b.channel));
    }
}

#[test]
fn humanize_leaves_what_it_was_not_asked_to_change() {
    let base = phrase();
    let mut v = base.clone();
    humanize(&mut v, None, &HumanizeOptions { velocity: 30, ..Default::default() }, 1);
    assert_ne!(v, base);
    assert!(base.iter().zip(&v).all(|(a, b)| a.start == b.start && a.length == b.length), "velocity only");

    let mut v = base.clone();
    humanize(&mut v, None, &HumanizeOptions { duration: 0.5, ..Default::default() }, 1);
    assert_ne!(v, base);
    assert!(base.iter().zip(&v).all(|(a, b)| a.start == b.start && a.velocity == b.velocity), "duration only");

    // Repeats of one key with gaps smaller than the timing: they move, but keep their lengths.
    let line: Vec<Note> = (0..16).map(|i| n(42, i * 120, 100)).collect();
    for seed in 0..10 {
        let mut v = line.clone();
        humanize(&mut v, None, &HumanizeOptions { timing: 60, ..Default::default() }, seed);
        assert_ne!(v, line, "seed {seed}: nothing moved");
        assert!(line.iter().zip(&v).all(|(a, b)| a.length == b.length && a.velocity == b.velocity), "seed {seed}: timing only: {v:?}");
    }

    let mut v = base.clone();
    humanize(&mut v, Some(&[3, 5, 999]), &HumanizeOptions { velocity: 30, timing: 60, duration: 0.5, ..Default::default() }, 1);
    for (i, (a, b)) in base.iter().zip(&v).enumerate() {
        if i != 3 && i != 5 {
            assert_eq!(a, b, "note {i} was not a target");
        }
    }
    assert!(v[3] != base[3] || v[5] != base[5]);
}

#[test]
fn humanize_never_makes_repeated_notes_of_one_pitch_overlap() {
    // A hi-hat line: back-to-back and nearly back-to-back notes on one key, then a looser one on
    // another channel, with amounts larger than the gaps.
    let mut base: Vec<Note> = (0..64).map(|i| n(42, i * 120, if i % 2 == 0 { 120 } else { 100 })).collect();
    base.extend((0..16).map(|i| Note { channel: 9, ..n(42, i * 480, 200) }));
    for seed in 0..20 {
        let mut v = base.clone();
        humanize(&mut v, None, &HumanizeOptions { velocity: 0, timing: 90, duration: 0.5, ..Default::default() }, seed);
        for ch in [0, 9] {
            let mut line: Vec<&Note> = v.iter().filter(|x| x.channel == ch).collect();
            line.sort_by_key(|x| x.start);
            for w in line.windows(2) {
                assert!(w[0].end() <= w[1].start, "seed {seed}: {:?} runs into {:?}", w[0], w[1]);
            }
        }
        assert_ne!(v, base, "seed {seed}: nothing moved");
    }
}

#[test]
fn humanize_keeps_same_key_notes_apart_past_an_overlapping_one() {
    // One key: Z, then A overlapped by B, which holds C. Z, A and C are clear of each other, and Z
    // of B; only the overlaps A-B and B-C were there before, so only they may be there after.
    let base = vec![n(42, 0, 10), n(42, 30, 10), n(42, 35, 25), n(42, 42, 10)];
    let apart = |a: &Note, b: &Note| a.end() <= b.start || b.end() <= a.start;
    for seed in 0..40 {
        let mut v = base.clone();
        humanize(&mut v, None, &HumanizeOptions { timing: 40, duration: 1.0, ..Default::default() }, seed);
        for i in 0..base.len() {
            for j in i + 1..base.len() {
                if apart(&base[i], &base[j]) {
                    assert!(apart(&v[i], &v[j]), "seed {seed}: {:?} now overlaps {:?}", v[i], v[j]);
                }
            }
        }
    }
}

#[test]
fn humanize_keeps_notes_where_their_clip_plays_them() {
    // Different pitches, so only the clip's end bounds them: inside it, across it, and past it, and
    // one held from the start. Moved, or lengthened and shortened: as written; played at twice
    // their length (a track's duration setting); with the clip ending between ticks, so a note-off
    // on tick 1000 is cut; and with notes before tick 100 started there (a negative MIDI delay).
    let base = vec![n(60, 900, 30), n(62, 960, 40), n(64, 990, 30), n(65, 1050, 30), n(67, 0, 880), n(69, 959, 40)];
    let end = ClipEnd { at: 1000, last_off: 1000, first_on: 0, length_scale: 1.0 };
    for clip_end in [end, ClipEnd { length_scale: 2.0, ..end }, ClipEnd { last_off: 999, ..end }, ClipEnd { first_on: 100, ..end }] {
        let played_end = |x: &Note| x.start.max(clip_end.first_on) + (x.length as f64 * clip_end.length_scale) as i64;
        for (timing, duration) in [(120, 0.0), (0, 1.0)] {
            let case = format!("{clip_end:?}, timing {timing}, duration {duration}");
            let opts = HumanizeOptions { timing, duration, clip_end: Some(clip_end), ..Default::default() };
            let mut earlier = false;
            for seed in 0..40 {
                let mut v = base.clone();
                humanize(&mut v, None, &opts, seed);
                for (a, b) in base.iter().zip(&v) {
                    if played_end(a) <= clip_end.last_off {
                        assert!(played_end(b) <= clip_end.last_off, "{case}: the clip's end now cuts {a:?} short: {b:?}");
                        assert!(duration > 0.0 || b.length == a.length, "{case}: moving {a:?} changed its length: {b:?}");
                    } else if a.start < clip_end.at {
                        assert!(b.start < clip_end.at, "{case}: {a:?} now starts past the clip's end: {b:?}");
                    } else {
                        assert!((clip_end.at..=a.start).contains(&b.start), "{case}: {a:?}, past the clip's end, moved later or into it: {b:?}");
                    }
                    earlier |= b.start < a.start;
                }
            }
            assert!(duration > 0.0 || earlier, "{case}: notes still move earlier");
        }
    }
}

#[test]
fn humanize_extreme_notes_stay_in_bounds() {
    let base = vec![n(60, 0, i64::MAX), n(61, i64::MAX - 1, i64::MAX), n(62, -50, 10), n(63, i64::MIN, 1)];
    let mut v = base.clone();
    humanize(&mut v, None, &HumanizeOptions { velocity: 127, timing: i64::MAX, duration: 1.0, ..Default::default() }, 3);
    for (a, b) in base.iter().zip(&v) {
        assert!(b.length >= 1 && (1..=127).contains(&b.velocity), "{b:?}");
        assert!(b.start >= a.start.min(0), "{a:?} moved below where it may go: {b:?}");
    }
    let mut v = base.clone();
    humanize(&mut v, None, &HumanizeOptions { velocity: 0, timing: -5, duration: f32::NAN, ..Default::default() }, 3);
    assert_eq!(v, base, "negative timing and a NaN duration change nothing");
}
