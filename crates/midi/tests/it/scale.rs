use proptest::prelude::*;
use soundcraft_midi::{KeyScale, Scale};

#[test]
fn key_text_reads_with_sharps_flats_case_and_spacing() {
    let k = |s: &str| KeyScale::parse(s);
    assert_eq!(k("Db major"), k("C# major"));
    assert_eq!(k("Db major"), k("D♭ major"));
    assert_eq!(k("  d   MINOR "), k("D minor"));
    assert_eq!(k("D minor"), k("D natural minor"));
    assert_eq!(k("A harmonic_minor"), k("a Harmonic Minor"));
    // Flats and sharps wrap around the octave.
    assert_eq!(k("Cb major"), k("B major"));
    assert_eq!(k("B# minor"), k("C minor"));
    assert_ne!(k("D minor"), k("D major"));
}

#[test]
fn unreadable_key_text_is_no_key() {
    for text in ["", "   ", "C", "major", "H major", "C majorish", "Cbb major", "C# ", "C minor major", "Do majeur"] {
        assert_eq!(KeyScale::parse(text), None, "{text:?}");
    }
}

#[test]
fn the_stored_form_reads_back_for_every_root_and_scale() {
    for root in 0..12 {
        for scale in Scale::ALL {
            let k = KeyScale::new(root, scale);
            assert_eq!(KeyScale::parse(&k.storage()), Some(k));
            assert_eq!(Scale::from_id(scale.id()), Some(scale));
        }
    }
}

#[test]
fn every_scale_contains_its_root_once_per_octave() {
    for scale in Scale::ALL {
        let iv = scale.intervals();
        assert!(iv.windows(2).all(|w| w[0] < w[1]) && iv.iter().all(|i| *i < 12), "{scale:?}");
        for root in 0..12 {
            let k = KeyScale::new(root, scale);
            for pitch in 0..128 {
                if k.is_root(pitch) {
                    assert!(k.contains(pitch), "{scale:?} root {root}: {pitch}");
                }
            }
            assert_eq!((0..12).filter(|p| k.contains(*p)).count(), iv.len());
        }
    }
}

#[test]
fn a_mode_shares_its_notes_with_its_relative_major() {
    // D Dorian, A natural minor and C major are the white keys.
    let white = |p: i32| !matches!(p.rem_euclid(12), 1 | 3 | 6 | 8 | 10);
    for k in ["C major", "D dorian", "A minor", "G mixolydian", "B locrian"] {
        let k = KeyScale::parse(k).unwrap();
        assert!((0..128).all(|p| k.contains(p) == white(p)), "{k:?}");
    }
}

proptest! {
    #[test]
    fn any_text_parses_without_panicking(text in any::<String>()) {
        let _ = KeyScale::parse(&text);
    }
}

#[test]
fn a_scale_step_lands_in_the_scale_and_steps_back() {
    for root in 0..12 {
        for scale in Scale::ALL {
            let k = KeyScale::new(root, scale);
            let len = scale.intervals().len() as i64;
            for p in (0..128).filter(|p| k.contains(*p)) {
                let p = i64::from(p);
                for n in [-9, -1, 1, 2, 9] {
                    let q = k.step(p, n);
                    assert!(k.contains(q as i32), "{k:?} {p} {n}");
                    assert_eq!((q - p).signum(), n.signum(), "{k:?} {p} {n}");
                    assert_eq!(k.step(q, -n), p, "{k:?} {p} {n}");
                }
                assert_eq!(k.step(p, len), p + 12, "a scale's length in steps is an octave");
            }
        }
    }
}

#[test]
fn a_chord_moved_by_a_scale_step_stays_in_key() {
    let c = KeyScale::parse("C major").unwrap();
    let chord: Vec<i64> = [60, 64, 67].iter().map(|p| c.step(*p, 1)).collect();
    assert_eq!(chord, [62, 65, 69], "C–E–G up one step is D–F–A");
    // From outside the scale, the first step reaches the next scale note in that direction.
    assert_eq!(c.step(61, 1), 62);
    assert_eq!(c.step(61, -1), 60);
}

#[test]
fn the_nearest_scale_note_is_in_the_scale_and_no_other_is_closer() {
    for root in 0..12 {
        for scale in Scale::ALL {
            let k = KeyScale::new(root, scale);
            for p in -12i64..140 {
                let q = k.nearest(p);
                assert!(k.contains(q as i32), "{k:?} {p}");
                let closest = (p - 12..=p + 12).filter(|r| k.contains(*r as i32)).map(|r| (r - p).abs()).min().unwrap();
                assert_eq!((q - p).abs(), closest, "{k:?} {p}");
                let m = k.clamp_midi(p);
                assert!(m <= 127 && k.contains(i32::from(m)), "{k:?} {p} -> {m}");
            }
        }
    }
    // Halfway between two scale notes, the lower one.
    assert_eq!(KeyScale::parse("C major").unwrap().nearest(61), 60);
}

#[test]
fn at_the_ends_of_i64_the_maths_stays_in_the_scale() {
    for root in 0..12 {
        for scale in Scale::ALL {
            let k = KeyScale::new(root, scale);
            // A pitch and its class 0–11 are in the scale together.
            let in_key = |p: i64| k.contains(p.rem_euclid(12) as i32);
            for p in (i64::MIN..=i64::MIN + 12).chain(i64::MAX - 12..=i64::MAX) {
                let q = k.nearest(p);
                assert!(in_key(q), "{k:?} {p} -> {q}");
                let closest =
                    (0..=12).flat_map(|d| [p.checked_sub(d), p.checked_add(d)]).flatten().filter(|r| in_key(*r)).map(|r| r.abs_diff(p)).min();
                assert_eq!(Some(q.abs_diff(p)), closest, "{k:?} {p} -> {q}");
                for n in [i64::MIN, -1, 1, i64::MAX] {
                    let s = k.step(p, n);
                    assert!(in_key(s), "{k:?} {p} {n} -> {s}");
                }
                assert!(in_key(k.pitch_of_degree(k.degree_floor(p))), "{k:?} {p}");
            }
        }
    }
}

proptest! {
    #[test]
    fn scale_arithmetic_never_panics(root in 0u8..12, scale in 0usize..12, pitch in any::<i32>(), steps in any::<i64>()) {
        let k = KeyScale::new(root, Scale::ALL[scale]);
        let p = i64::from(pitch);
        let _ = (k.contains(pitch), k.step(p, steps), k.nearest(p), k.clamp_midi(k.step(p, steps)));
    }
}
