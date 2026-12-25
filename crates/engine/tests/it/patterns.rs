//! The pattern commands list, switch, add and duplicate the MIDI clips of a track (#2394).
use serde_json::{Value, json};
use soundcraft_engine::Engine;

/// One 4/4 bar at the default 120 bpm and 48 kHz.
const BAR: i64 = 96_000;

/// A drum track with a pattern per `(first bar, bars, name)`, bars counted from 0, and the first one selected.
fn song(patterns: &[(i64, i64, &str)]) -> (Engine, Vec<u64>) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "midi", "name": "Drums"})).unwrap();
    let ids: Vec<u64> = patterns
        .iter()
        .map(|(at, bars, name)| {
            let made = e.execute("midi.new_clip", &json!({"track": "Drums", "start": at * BAR, "length": bars * BAR})).unwrap();
            e.execute("clip.rename", &json!({"clip": made["clip"], "name": name})).unwrap();
            made["clip"].as_u64().unwrap()
        })
        .collect();
    e.execute("edit.select", &json!({"clips": [ids[0]]})).unwrap();
    (e, ids)
}

fn run(e: &mut Engine, id: &str, p: Value) -> Value {
    e.execute(id, &p).unwrap()
}

/// `(name, first bar, last bar)` of every pattern on the track.
fn listed(e: &mut Engine) -> Vec<(String, i64, i64)> {
    let v = run(e, "midi.patterns", json!({"track": "Drums"}));
    let row = |p: &Value| (p["name"].as_str().unwrap().to_string(), p["bars"]["first"].as_i64().unwrap(), p["bars"]["last"].as_i64().unwrap());
    v["patterns"].as_array().unwrap().iter().map(row).collect()
}

fn named(rows: &[(&str, i64, i64)]) -> Vec<(String, i64, i64)> {
    rows.iter().map(|(n, a, b)| (n.to_string(), *a, *b)).collect()
}

fn pitches(e: &mut Engine, clip: &Value) -> Vec<u64> {
    run(e, "midi.notes", json!({"clip": clip}))["notes"].as_array().unwrap().iter().map(|n| n["pitch"].as_u64().unwrap()).collect()
}

#[test]
fn patterns_are_listed_in_timeline_order_by_the_bars_they_cover() {
    let (mut e, ids) = song(&[(8, 1, "Fill"), (0, 4, "Verse")]);
    // Ends half-way through its second bar, so it reaches into that bar.
    let half = run(&mut e, "midi.new_clip", json!({"track": "Drums", "start": 12 * BAR, "length": BAR + BAR / 2}));
    run(&mut e, "clip.rename", json!({"clip": half["clip"], "name": "Outro"}));
    run(&mut e, "edit.select", json!({"clips": [ids[0]]}));
    assert_eq!(listed(&mut e), named(&[("Verse", 1, 4), ("Fill", 9, 9), ("Outro", 13, 14)]));
    assert_eq!(run(&mut e, "midi.patterns", json!({}))["current"], ids[0], "the pattern the editor shows is named");
}

#[test]
fn a_new_pattern_takes_the_first_space_it_fits_and_touches_no_other() {
    // One free bar after the verse, too small for it; four after the chorus.
    let (mut e, ids) = song(&[(0, 4, "Verse"), (5, 4, "Chorus"), (13, 2, "Outro")]);
    let before = listed(&mut e);
    let made = run(&mut e, "midi.pattern_new", json!({"clip": ids[0]}));
    assert_eq!((made["bars"]["first"].as_i64(), made["bars"]["last"].as_i64()), (Some(10), Some(13)), "{made}");
    let after = listed(&mut e);
    assert_eq!(after.len(), before.len() + 1);
    assert!(before.iter().all(|p| after.contains(p)), "nothing else moved or was cut: {after:?}");
    assert_eq!(run(&mut e, "midi.patterns", json!({}))["current"], made["clip"], "the editor goes to the new pattern");
    run(&mut e, "edit.undo", json!({}));
    assert_eq!(listed(&mut e), before, "one Undo takes it back");
}

#[test]
fn past_a_ragged_neighbour_a_new_pattern_still_starts_on_a_bar() {
    let (mut e, ids) = song(&[(0, 2, "Verse")]);
    run(&mut e, "midi.new_clip", json!({"track": "Drums", "start": 2 * BAR, "length": BAR + 12_345}));
    let made = run(&mut e, "midi.pattern_new", json!({"clip": ids[0]}));
    assert_eq!(made["start"], 4 * BAR, "{made}");
}

#[test]
fn a_duplicate_is_independent_of_its_original() {
    let (mut e, ids) = song(&[(0, 1, "Verse"), (8, 1, "Fill")]);
    run(&mut e, "midi.note_add", json!({"clip": ids[0], "pitch": 36}));
    // Looped, grouped and locked: none of it may tie the duplicate to the original.
    run(&mut e, "clip.loop", json!({"clip": ids[0], "count": 2}));
    run(&mut e, "clip.group", json!({"clips": ids}));
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0]]}));
    let made = run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
    assert_eq!(made["name"], "Verse 2", "its name tells it from the original");
    let copy = e.session().find_clip(soundcraft_model::ClipId(made["clip"].as_u64().unwrap())).unwrap().1.clone();
    assert!(copy.loop_id.is_none() && copy.group.is_none() && !copy.edit_locked, "{copy:?}");
    run(&mut e, "midi.note_add", json!({"clip": made["clip"], "pitch": 38}));
    assert_eq!(pitches(&mut e, &made["clip"]), [36, 38]);
    assert_eq!(pitches(&mut e, &json!(ids[0])), [36], "editing the duplicate leaves the original alone");
}

#[test]
fn a_duplicate_keeps_its_bars_where_the_tempo_changes() {
    let (mut e, ids) = song(&[(0, 4, "Verse")]);
    // From bar 5 on, a bar takes twice as long.
    let bar_5 = e.session().tempo.bar_start_tick(5);
    e.session_mut().tempo.set_tempo(bar_5, 60.0).unwrap();
    let made = run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
    assert_eq!((made["bars"]["first"].as_i64(), made["bars"]["last"].as_i64()), (Some(5), Some(8)), "{made}");
}

#[test]
fn with_automation_follows_edit_a_duplicate_takes_its_automation_along() {
    let (mut e, ids) = song(&[(0, 1, "Verse")]);
    let track = e.session().tracks[0].id;
    let param = soundcraft_model::AutoParam::Volume;
    e.session_mut().track_mut(track).unwrap().lane_mut(&param).set_point(BAR / 2, -12.0);
    for (follows, copied) in [(false, false), (true, true)] {
        e.session_mut().edit.automation_follows_edit = follows;
        run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
        let has = e.session().track(track).unwrap().lane(&param).unwrap().points.iter().any(|p| p.at == BAR + BAR / 2);
        assert_eq!(has, copied, "automation follows edit: {follows}");
        run(&mut e, "edit.undo", json!({}));
    }
}

#[test]
fn a_duplicate_says_when_it_replaced_automation() {
    let param = soundcraft_model::AutoParam::Volume;
    // Automation in the bar the duplicate goes to, from its first moment, and from its end on, where nothing is touched.
    for (at, replaced) in [(BAR, true), (BAR + BAR / 4, true), (2 * BAR, false), (3 * BAR, false)] {
        let (mut e, ids) = song(&[(0, 1, "Verse")]);
        let track = e.session().tracks[0].id;
        e.session_mut().edit.automation_follows_edit = true;
        let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&param);
        lane.set_point(BAR / 2, -12.0);
        lane.set_point(at, -3.0);
        let made = run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
        let kept = e.session().track(track).unwrap().lane(&param).unwrap().points.iter().any(|p| p.at == at);
        assert_eq!((made["replaced_automation"].as_bool(), kept), (Some(replaced), !replaced), "{made}");
    }
}

#[test]
fn a_duplicate_counts_on_from_the_number_of_its_original() {
    let (mut e, ids) = song(&[(0, 1, "Verse 3"), (8, 1, "Verse 4")]);
    assert_eq!(run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}))["name"], "Verse 5", "past the one that is taken");
}

#[test]
fn a_duplicate_at_another_tempo_keeps_its_automation_on_the_beat() {
    let param = soundcraft_model::AutoParam::Volume;
    // The tempo from a bar on: twice as fast from bar 5, or another way through the same length of time.
    for tempos in [&[(5, 240.0)][..], &[(3, 240.0), (5, 160.0)]] {
        let (mut e, ids) = song(&[(0, 4, "Verse")]);
        let track = e.session().tracks[0].id;
        for (bar, bpm) in tempos {
            let tick = e.session().tempo.bar_start_tick(*bar);
            e.session_mut().tempo.set_tempo(tick, *bpm).unwrap();
        }
        let s = e.session_mut();
        // The clip is still four bars long, and the point is at the start of its third.
        let (at, end) =
            (s.tempo.tick_to_samples(s.tempo.bar_start_tick(3), s.sample_rate), s.tempo.tick_to_samples(s.tempo.bar_start_tick(5), s.sample_rate));
        let clip = soundcraft_model::ClipId(ids[0]);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.iter_mut().filter(|c| c.id == clip).for_each(|c| c.length = end);
        s.track_mut(track).unwrap().lane_mut(&param).set_point(at, -12.0);
        e.session_mut().edit.automation_follows_edit = true;
        let made = run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
        let (start, end) = (made["start"].as_i64().unwrap(), made["end"].as_i64().unwrap());
        let s = e.session();
        let copied: Vec<i64> = s.track(track).unwrap().lane(&param).unwrap().points.iter().map(|p| p.at).filter(|at| *at >= start).collect();
        assert_eq!(copied.len(), 1, "{copied:?}");
        assert!(copied[0] < end, "the copy stays inside the duplicate: {copied:?} of {start}..{end}");
        let into = |at, from| s.tempo.samples_to_ticks(at, s.sample_rate) - s.tempo.samples_to_ticks(from, s.sample_rate);
        assert!((into(copied[0], start) - into(at, 0)).abs() <= 1, "the same beat of the pattern: {copied:?}");
    }
}

#[test]
fn a_duplicate_at_a_slightly_faster_tempo_keeps_its_last_automation_inside_it() {
    let (mut e, ids) = song(&[(0, 1, "Verse")]);
    let bar_2 = e.session().tempo.bar_start_tick(2);
    e.session_mut().tempo.set_tempo(bar_2, 120.05).unwrap();
    let track = e.session().tracks[0].id;
    let param = soundcraft_model::AutoParam::Volume;
    e.session_mut().track_mut(track).unwrap().lane_mut(&param).set_point(BAR - 1, -12.0);
    e.session_mut().edit.automation_follows_edit = true;
    let made = run(&mut e, "midi.pattern_duplicate", json!({"clip": ids[0]}));
    let last = e.session().track(track).unwrap().lane(&param).unwrap().points.iter().map(|p| p.at).max().unwrap();
    assert!(last >= BAR && last < made["end"].as_i64().unwrap(), "{last} in {made}");
}

#[test]
fn next_and_previous_walk_the_track_and_stop_at_its_ends() {
    let (mut e, ids) = song(&[(8, 1, "Fill"), (0, 4, "Verse"), (4, 4, "Chorus")]);
    let current = |e: &mut Engine, id: &str| {
        let v = run(e, id, json!({}));
        (v["clip"].as_u64().unwrap(), v["moved"].as_bool().unwrap())
    };
    let (fill, verse, chorus) = (ids[0], ids[1], ids[2]);
    assert_eq!(current(&mut e, "midi.pattern_next"), (fill, false));
    assert_eq!(current(&mut e, "midi.pattern_previous"), (chorus, true));
    assert_eq!(current(&mut e, "midi.pattern_previous"), (verse, true));
    assert_eq!(current(&mut e, "midi.pattern_previous"), (verse, false));
    assert_eq!(current(&mut e, "midi.pattern_next"), (chorus, true));
    assert_eq!(e.session().edit.selected_clips, [soundcraft_model::ClipId(chorus)], "the timeline selection goes with it");
}
