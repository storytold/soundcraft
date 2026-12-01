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
    let deep = format!("{}1{}", "(".repeat(400), ")".repeat(400));
    assert!(compile(&deep).is_err());
    assert!(compile(&" ".repeat(65_537)).is_err());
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
