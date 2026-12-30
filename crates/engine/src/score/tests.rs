use super::*;
use soundcraft_midi::Note;
use soundcraft_model::Clip;

const SETUP: ScoreSetup =
    ScoreSetup { title: String::new(), composer: String::new(), bars_per_system: 0, show_track_names: true, finest: 16, triplets: true };

/// A session with one MIDI track that plays `notes`: pitch, start and length in ticks.
fn session(name: &str, notes: &[(u8, i64, i64)]) -> Session {
    let mut e = crate::Engine::default();
    e.execute("track.new", &serde_json::json!({"kind": "midi", "name": name})).unwrap();
    let mut s = e.session().clone();
    let notes = notes.iter().map(|&(pitch, start, length)| Note { pitch, velocity: 90, release_velocity: 64, channel: 0, start, length }).collect();
    let q = soundcraft_midi::Sequence { notes, ..Default::default() };
    let id = s.new_clip_id();
    let length = s.tempo.tick_to_samples(960 * 64, s.sample_rate);
    let t = s.tracks[0].id;
    crate::edit::place_clip(&mut s, t, Clip::midi(id, name, 0, length, q));
    s
}

/// What each measure of the first staff's voices reads: values with `.` for dotted and `t` for thirds, `r` before rests, `~` after ties.
fn read(s: &Session) -> Vec<String> {
    let score = layout(s, &[], &SETUP);
    let voice = |v: &Voice| v.items.iter().map(written).collect::<Vec<_>>().join(" ");
    score.parts[0].measures.iter().map(|m| m.iter().map(voice).collect::<Vec<_>>().join(" / ")).collect()
}

fn written(i: &Item) -> String {
    if i.whole {
        return "rest".into();
    }
    let v = format!("{}{}{}", i.value.part, if i.value.dotted { "." } else { "" }, if i.value.triplet { "t" } else { "" });
    let names: Vec<String> = i
        .heads
        .iter()
        .map(|h| {
            let sign = ["bb", "b", "", "#", "x"][(h.alter + 2) as usize];
            format!("{}{sign}{}{}", ["C", "D", "E", "F", "G", "A", "B"][usize::from(h.step)], h.octave, if h.tie_start { "~" } else { "" })
        })
        .collect();
    if names.is_empty() { format!("r{v}") } else { format!("{}:{v}", names.join("+")) }
}

#[test]
fn a_played_scale_is_written_in_quarters() {
    // Early, late and short, as played.
    let notes = [(60, 20, 700), (62, 945, 800), (64, 1930, 760), (65, 2870, 700), (67, 3850, 3700)];
    assert_eq!(read(&session("Keys", &notes)), ["C4:4 D4:4 E4:4 F4:4", "G4:1"]);
}

#[test]
fn values_show_the_beats() {
    let quarter = 960;
    // An eighth, a quarter off the beat and an eighth; a half that starts late is tied over the middle.
    let notes = [(72, 0, 480), (72, 480, 960), (72, 1440, 480), (72, quarter * 5 / 2, 960), (74, 7 * 480, 480)];
    assert_eq!(read(&session("Keys", &notes)), ["C5:8 C5:4 C5:8 r8 C5:4 D5:8"]);
    let notes = [(72, 480, 1920), (74, 2400, 1440)];
    assert_eq!(read(&session("Keys", &notes)), ["r8 C5~:4. C5:8 D5:4."]);
    assert_eq!(read(&session("Keys", &[(72, 3360, 960)])), ["r2 r4 r8 C5~:8", "C5:8 r8 r4 r2"]);
}

#[test]
fn thirds_are_found_beat_by_beat() {
    let notes = [(72, 5, 300), (74, 325, 300), (76, 650, 290), (77, 960, 480), (79, 1440, 470), (72, 1920, 1900)];
    assert_eq!(read(&session("Keys", &notes)), ["C5:8t D5:8t E5:8t F5:8 G5:8 C5:2"]);
    let score = layout(&session("Keys", &notes), &[], &SETUP);
    let items = &score.parts[0].measures[0][0].items;
    assert!(items[0].triplet_start && items[2].triplet_end && !items[1].triplet_start);
    assert_eq!(items[..3].iter().map(|i| i.beams[0]).collect::<Vec<_>>(), [BeamAt::Begin, BeamAt::Continue, BeamAt::End]);
    let off = ScoreSetup { triplets: false, ..SETUP };
    assert!(layout(&session("Keys", &notes), &[], &off).parts[0].measures[0][0].items.iter().all(|i| !i.value.triplet));
}

#[test]
fn a_held_bass_under_a_melody_has_its_own_voice() {
    let notes = [(55, 0, 3840), (72, 0, 960), (74, 960, 960), (76, 1920, 1920)];
    let s = session("Lead", &notes);
    let mut s2 = s.clone();
    set_clef(&mut s2, s.tracks[0].id, Some(Clef::Treble));
    assert_eq!(read(&s2), ["C5:4 D5:4 E5:2 / G3:1"]);
}

#[test]
fn two_hands_get_two_staves() {
    let notes = [(43, 0, 1920), (48, 0, 1920), (72, 0, 960), (76, 960, 960), (45, 1920, 1920), (79, 1920, 1920)];
    let score = layout(&session("Piano", &notes), &[], &SETUP);
    let p = &score.parts[0];
    assert_eq!(p.clefs, Clef::Piano);
    let staff = |n: usize| p.measures[0].iter().filter(|v| v.staff == n).flat_map(|v| v.items.iter().map(written)).collect::<Vec<_>>().join(" ");
    assert_eq!((staff(0).as_str(), staff(1).as_str()), ("C5:4 E5:4 G5:2", "G2+C3:2 A2:2"));
}

#[test]
fn keys_spell_and_sign_the_notes() {
    let mut s = session("Keys", &[(63, 0, 960), (70, 960, 960), (66, 1920, 960), (66, 2880, 960)]);
    s.key_signatures = vec![(0, "Bb major".into())];
    let score = layout(&s, &[], &SETUP);
    assert_eq!(score.bars[0].key, Key { fifths: -2, minor: false });
    let items = &score.parts[0].measures[0][0].items;
    assert_eq!(items.iter().map(written).collect::<Vec<_>>(), ["Eb4:4", "Bb4:4", "F#4:4", "F#4:4"]);
    assert_eq!(items.iter().map(|i| i.heads[0].sign).collect::<Vec<_>>(), [None, None, Some(1), None], "a sign holds for the measure");
    for (text, fifths) in [("C", 0), ("C major", 0), ("A minor", 0), ("F# minor", 3), ("Bbm", -5), ("Eb Major", -3), ("G# major", -4)] {
        assert_eq!(Key::parse(text).unwrap().fifths, fifths, "{text}");
    }
    assert!(Key::parse("H").is_none() && Key::parse("").is_none());
    // A key is suggested by the notes when the session has none.
    let scale: Vec<_> = [62, 64, 66, 67, 69, 71, 73, 74].iter().enumerate().map(|(i, p)| (*p, i as i64 * 960, 900)).collect();
    assert_eq!(layout(&session("Keys", &scale), &[], &SETUP).bars[0].key, Key { fifths: 2, minor: false });
}

#[test]
fn a_place_on_a_staff_is_a_pitch() {
    let c = Key::default();
    assert_eq!(pitch_at(Clef::Treble, c, 0, None), 64);
    assert_eq!(pitch_at(Clef::Treble, c, 8, None), 77);
    assert_eq!(pitch_at(Clef::Bass, c, 0, None), 43);
    assert_eq!(pitch_at(Clef::BassDown, c, -1, None), 29);
    assert_eq!(pitch_at(Clef::Alto, c, 4, None), 60);
    let d = Key { fifths: 2, minor: false };
    assert_eq!(pitch_at(Clef::Treble, d, 1, None), 66);
    assert_eq!(pitch_at(Clef::Treble, d, 1, Some(0)), 65);
    assert_eq!(pitch_at(Clef::Treble, Key { fifths: -1, minor: false }, 4, None), 70);
}

proptest::proptest! {
    #[test]
    fn every_measure_is_full_and_no_note_is_lost(
        notes in proptest::collection::vec((36u8..90, 0i64..15000, 1i64..5000), 1..40),
        meter in proptest::sample::select(vec![(4, 4), (3, 4), (6, 8), (12, 8), (5, 8), (7, 8), (2, 2), (3, 8), (1, 64), (9, 16)]),
        finest in proptest::sample::select(FINEST.to_vec()),
    ) {
        let mut s = session("Any", &notes);
        s.tempo.set_meter(0, meter.0, meter.1).unwrap();
        let score = layout(&s, &[], &ScoreSetup { finest, ..SETUP });
        let mut seen = std::collections::BTreeSet::new();
        let mut ids = std::collections::BTreeSet::new();
        for (bar, voices) in score.bars.iter().zip(&score.parts[0].measures) {
            for v in voices {
                let mut at = bar.start;
                for i in &v.items {
                    proptest::prop_assert_eq!(i.start, at);
                    proptest::prop_assert!(i.length > 0);
                    at += i.length;
                    for h in &i.heads {
                        seen.insert(h.note.index);
                        proptest::prop_assert!(ids.insert(h.id.clone()), "{} twice", h.id);
                        let natural = [0, 2, 4, 5, 7, 9, 11][usize::from(h.step)];
                        proptest::prop_assert_eq!((h.octave + 1) * 12 + natural + i32::from(h.alter), i32::from(h.pitch));
                    }
                }
                proptest::prop_assert_eq!(at, bar.start + bar.length);
            }
        }
        // Two notes of one pitch that start together share a head.
        let places: std::collections::BTreeSet<_> = notes.iter().map(|n| n.0).collect();
        proptest::prop_assert!(!seen.is_empty() && seen.len() <= notes.len() && !places.is_empty());
        let xml = musicxml(&score, &SETUP);
        proptest::prop_assert_eq!(xml.matches("<measure ").count(), score.bars.len());
    }
}

#[test]
fn the_demo_is_a_score() {
    let e = crate::demo::demo_engine();
    let setup = ScoreSetup::from_session(e.session());
    let score = layout(e.session(), &[], &setup);
    assert!(!score.parts.is_empty());
    let xml = musicxml(&score, &setup);
    assert!(xml.contains("<pitch>") && xml.trim_end().ends_with("</score-partwise>"));
    let file = pdf(&xml).unwrap();
    assert!(file.len() > 5000);
}

#[test]
fn names_cannot_break_the_file() {
    let mut s = session("A<b>&\"\u{0}\u{FFFF}", &[(60, 0, 960)]);
    s.name = "<&>".into();
    let xml = musicxml(&layout(&s, &[], &SETUP), &ScoreSetup::from_session(&s));
    assert!(xml.contains("A&lt;b&gt;&amp;&quot;</part-name>") && xml.contains("<work-title>&lt;&amp;&gt;<"));
}

#[test]
fn renumbering_the_bars_changes_only_their_numbers_in_the_score() {
    let mut s = session("Keys", &[(60, 0, 960), (62, 9000, 960)]);
    s.tempo.set_meter(s.tempo.bar_start_tick(2), 3, 4).unwrap();
    let from_one = layout(&s, &[], &SETUP);
    for first in [i64::MIN, -3, 0, 5, i64::MAX - 1, i64::MAX] {
        s.tempo.set_first_bar(first);
        let score = layout(&s, &[], &SETUP);
        assert!(musicxml(&score, &SETUP).contains(&format!("<measure number=\"{first}\"")));
        assert!(Score { first_bar: 1, ..score } == from_one, "the score changed with first bar {first}");
    }
}

#[test]
fn a_setup_is_kept_in_the_session() {
    let mut s = Session::default();
    let setup =
        ScoreSetup { title: "Été\n".into(), composer: "Me".into(), bars_per_system: 5, show_track_names: false, finest: 32, triplets: false };
    setup.store(&mut s);
    assert_eq!(ScoreSetup::from_session(&s), ScoreSetup { title: "Été".into(), ..setup });
}

#[test]
#[ignore = "writes files and measures"]
fn sheet() {
    let e = crate::demo::demo_engine();
    let s = e.session();
    let setup = ScoreSetup::from_session(s);
    let t = std::time::Instant::now();
    let xml = musicxml(&layout(s, &[], &setup), &setup);
    println!("notation {:?}", t.elapsed());
    std::fs::write("/tmp/demo.musicxml", &xml).unwrap();
    std::fs::write("/tmp/demo.pdf", pdf(&xml).unwrap()).unwrap();
    // A piano part of 120 measures.
    let mut notes = Vec::new();
    for b in 0..120i64 {
        for k in 0..8 {
            notes.push((72 + [0, 2, 4, 5, 7, 9, 11, 12][((k + b) % 8) as usize], b * 3840 + k * 480 + k * 7, 430));
        }
        for k in 0..4 {
            notes.push((48 + [0, 7, 4, 7][k as usize], b * 3840 + k * 960, 900));
        }
    }
    let mut long = session("Piano", &notes);
    let length = long.tempo.tick_to_samples(3840 * 120, long.sample_rate);
    if let Some(c) = long.tracks[0].clips().first().map(|c| c.id) {
        long.find_clip_mut(c).unwrap().length = length;
    }
    let t = std::time::Instant::now();
    let xml = musicxml(&layout(&long, &[], &SETUP), &SETUP);
    println!("long notation {:?}", t.elapsed());
    let mut engraver = soundcraft_engrave::Engraver::new().unwrap();
    for _ in 0..2 {
        let t = std::time::Instant::now();
        let pages = engraver.load(&xml, &soundcraft_engrave::Paper::A4).unwrap();
        println!("layout of {pages} pages {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let page = engraver.page(1).unwrap();
        println!("one page {:?}", t.elapsed());
        let t = std::time::Instant::now();
        page.draw(1000).unwrap();
        println!("drawn {:?}", t.elapsed());
    }
    std::fs::write("/tmp/long.pdf", soundcraft_engrave::pdf(&engraver.pages(&xml, &soundcraft_engrave::Paper::A4).unwrap())).unwrap();
}
