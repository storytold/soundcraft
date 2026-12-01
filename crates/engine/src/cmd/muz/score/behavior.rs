use super::{Voice, compile};

// Original score; reference values from muzstatic's "inspect --view notes" (authored
// basis), apage43/muz f648c867. Convert its rational quarter-note beats to 960 PPQ.
const STUDY: &str = r#"
let reed = phrase("[Db4 F4]:e. r:s B#3:q").repeat(2).transpose(12).velocity(0.5);
let reflection = seq([rest(1b/3), note("A3", 1b/3), note(72, 1b/3)]).reverse().gain(0.5);
let cut = phrase("A4:h D5:q").at(1b).slice(2b, 3.5b).fit(3b);
song({tempo: 108, meter: [7, 8], tracks: [
    track("Reed", reed, synth("glass-lead")), track("Reflection", reflection, synth("glass-lead")),
    track("Cut", cut, synth("glass-lead")), track("Bar", seq([rest(1bars), note(67, 1b)]), synth("glass-lead"))
]})
"#;

fn events(track: &Voice) -> Vec<(i64, i64, u8, u8)> {
    track.notes.iter().map(|e| (e.tick, e.duration, e.pitch, e.velocity)).collect()
}

#[test]
fn native_score_preserves_chords_rests_triplets_and_quarter_beat_bars() {
    let score = compile(STUDY).expect("valid native score");
    assert_eq!(score.tempo, Some(108.0));
    assert_eq!(score.meter, Some((7, 8)));
    let [reed, reflection, _, bar] = score.tracks.as_slice() else { panic!("expected four tracks") };
    assert_eq!(reed.name, "Reed");
    assert_eq!(events(reed), [(0, 720, 73, 64), (0, 720, 77, 64), (960, 960, 72, 64), (1920, 720, 73, 64), (1920, 720, 77, 64), (2880, 960, 72, 64)]);
    assert_eq!(reflection.span, 960, "the reversed leading rest becomes a trailing rest");
    assert_eq!(events(reflection), [(0, 320, 72, 46), (320, 320, 57, 46)]);
    assert_eq!(events(bar), [(3840, 960, 67, 91)], "a bars literal is four quarter beats even in 7/8");
}

#[test]
fn fit_tiles_the_rebased_slice_instead_of_stretching_its_notes() {
    let score = compile(STUDY).expect("valid native score");
    let cut = &score.tracks[2];
    assert_eq!(cut.span, 2880);
    assert_eq!(events(cut), [(0, 960, 69, 91), (960, 480, 74, 91), (1440, 960, 69, 91), (2400, 480, 74, 91)]);
}

#[test]
fn rejects_unsupported_programs_and_unbounded_expansion_before_applying() {
    for pattern in ["phrase(\"C4:q\").repeat(1024).repeat(1024)", "note(127, 1b).transpose(1)", "note(60, 1b/0)", "note(60, 2b).arbitrary()"] {
        let program = format!("song({{tracks:[track(\"unsafe\", {pattern}, synth(\"glass-lead\"))]}})");
        assert!(compile(&program).is_err(), "unexpected success: {pattern}");
    }
    let song = r#"song({tracks:[track("Part", note(60,1b), synth("glass-lead"))]})"#;
    let nested = |n| format!("let s = {song}; {}s{}", "(".repeat(n), ")".repeat(n));
    assert!(compile(&nested(48)).is_ok());
    assert!(compile(&nested(49)).unwrap_err().contains("expression nested too deeply"));
    let at_limit = format!("{song}{}", " ".repeat(64 * 1024 - song.len()));
    assert!(compile(&at_limit).is_ok());
    assert!(compile(&(at_limit + " ")).unwrap_err().contains("exceeds 64 KiB"));
}

#[test]
fn phrase_budget_charges_rests_and_chord_members() {
    for input in ["r r r", "[A3 C4 E4]"] {
        assert!(matches!(super::phrase(input, &mut super::Budget(2)), Err(e) if e.contains("budget")));
    }
    assert!(matches!(super::phrase(&"| ".repeat(128), &mut super::Budget(2)), Err(e) if e.contains("budget")));
}

#[test]
fn exact_numbers_and_zero_width_slices_preserve_the_score() {
    use super::Rat;
    assert_eq!(Rat::int(i64::MIN).sub(Rat::int(i64::MIN)).unwrap(), Rat::ZERO);
    assert_eq!(Rat::parse("9223372036854775807.0").unwrap(), Rat::int(i64::MAX));
    assert!(compile("note(60, 1/0b)").unwrap_err().starts_with("1:10:"));
    let score = compile(r#"song({tracks:[track("Part",seq([note(60,1b).slice(0.5b,0.5b),note(64,1b)]),synth("glass-lead"))]})"#).unwrap();
    assert_eq!(events(&score.tracks[0]), [(0, 960, 64, 91)]);
}

#[test]
fn fit_clips_a_partial_tile_and_slice_preserves_the_requested_silent_tail() {
    let score = compile(
        r#"
        let bar = stack([phrase("G3:h r:q"), note("D5", 1b).at(1b)]);
        let crop = bar.at(1b).slice(2b, 10b);
        song({tracks:[
            track("Fit", bar.fit(4b), synth("glass-lead")),
            track("Tail", seq([crop, note("C5", 1b)]), synth("glass-lead"))
        ]})
    "#,
    )
    .expect("valid native score");
    assert_eq!(events(&score.tracks[0]), [(0, 1920, 55, 91), (960, 960, 74, 91), (2880, 960, 55, 91)]);
    assert_eq!(events(&score.tracks[1]), [(0, 960, 55, 91), (0, 960, 74, 91), (7680, 960, 72, 91)]);
}

#[test]
fn a_function_transforms_its_parameter_without_mutating_the_original_binding() {
    let score = compile(
        r#"
        fn lift(p) = p.transpose(7);
        let a = phrase("D4:e r:e");
        assert(a.span == 1b);
        let b = lift(a).stretch(2);
        song({tracks:[track("Call", seq([b, a]), synth("glass-lead"))]})
    "#,
    )
    .expect("valid native score");
    assert_eq!(events(&score.tracks[0]), [(0, 960, 69, 91), (1920, 480, 62, 91)]);
    assert_eq!(score.tracks[0].span, 2880);
}
