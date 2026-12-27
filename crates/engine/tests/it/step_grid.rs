//! The step grid commands edit ordinary MIDI notes; what counts is when the step sounds (#2394).
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_time::{Range, TICKS_PER_QUARTER};

const CLIP_LEN: i64 = 96_000;
const SIXTEENTH: i64 = TICKS_PER_QUARTER / 4;

fn fixture_at(start: i64, length: i64) -> (Engine, u64) {
    let mut e = Engine::default();
    let r = e.execute("track.new", &json!({"kind": "instrument", "name": "Steps", "instrument": "subtractive_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let clip = e.execute("midi.new_clip", &json!({"track": track, "start": start, "length": length})).unwrap()["clip"].as_u64().unwrap();
    (e, clip)
}

fn fixture() -> (Engine, u64) {
    fixture_at(0, CLIP_LEN)
}

fn first_sound(e: &Engine, end: i64) -> Option<usize> {
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, end), 512);
    mix.iter().filter_map(|ch| ch.iter().position(|x| x.abs() > 1e-4)).min()
}

/// Sample range of the sixteenth-note step `step` of a clip that starts at sample `start`.
fn window(e: &Engine, start: i64, step: i64) -> (usize, usize) {
    let (s, sr) = (e.session(), e.session().sample_rate);
    let base = s.tempo.samples_to_ticks(start, sr);
    let at = |n: i64| s.tempo.tick_to_samples(base + n * SIXTEENTH, sr) as usize;
    (at(step), at(step + 1))
}

fn set(e: &mut Engine, clip: u64, pitch: u8, step: i64, on: bool) -> Value {
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": pitch, "step": step, "on": on})).unwrap()
}

fn notes(e: &mut Engine, clip: u64) -> Vec<Value> {
    e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
}

fn starts(e: &mut Engine, clip: u64, pitch: u64) -> Vec<i64> {
    notes(e, clip).iter().filter(|n| n["pitch"] == pitch).map(|n| n["start"].as_i64().unwrap()).collect()
}

#[test]
fn a_set_step_sounds_inside_its_window() {
    assert_eq!(first_sound(&fixture().0, CLIP_LEN), None, "an empty clip is silent");
    for step in [0, 4, 5, 15] {
        let (mut e, clip) = fixture();
        set(&mut e, clip, 60, step, true);
        let (from, to) = window(&e, 0, step);
        let at = first_sound(&e, CLIP_LEN).expect("the step must sound");
        assert!((from..to).contains(&at), "step {step} sounded at {at}, window {from}..{to}");
    }
}

#[test]
fn steps_count_from_a_clip_that_starts_on_the_beat_and_the_grid_scales_them() {
    let start = 12_000;
    for n in [1, 3, 6] {
        let (mut fine, c1) = fixture_at(start, CLIP_LEN);
        fine.execute("midi.step_set", &json!({"clip": c1, "pitch": 60, "step": 2 * n, "on": true})).unwrap();
        let (mut coarse, c2) = fixture_at(start, CLIP_LEN);
        coarse.execute("midi.step_set", &json!({"clip": c2, "pitch": 60, "step": n, "on": true, "grid": "1/8"})).unwrap();
        let end = start + CLIP_LEN;
        let (from, to) = window(&fine, start, 2 * n);
        for (name, e) in [("1/16", &fine), ("1/8", &coarse)] {
            let at = first_sound(e, end).unwrap_or(0);
            assert!((from..to).contains(&at) && (start as usize..end as usize).contains(&at), "{name} step {n}: sound at {at}, window {from}..{to}");
        }
    }
}

#[test]
fn setting_a_step_twice_does_not_stack_notes() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 60, 4, true);
    let once = soundcraft_mix::render_range(e.session(), Range::new(0, CLIP_LEN), 512);
    set(&mut e, clip, 60, 4, true);
    assert_eq!(notes(&mut e, clip).len(), 1);
    assert!(soundcraft_mix::render_range(e.session(), Range::new(0, CLIP_LEN), 512) == once, "a repeated set must not change the sound");
    let grid = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    assert_eq!(grid["rows"][0]["steps"].as_array().unwrap().len(), 1);
}

#[test]
fn a_velocity_change_on_a_step_with_extra_notes_of_one_pitch_changes_only_the_first() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 50})).unwrap();
    for ticks in [2 * SIXTEENTH + 20, 2 * SIXTEENTH + 10] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": ticks, "velocity": 70})).unwrap();
    }
    let r = e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 90})).unwrap();
    assert_eq!((&r["added"], &r["removed"], &r["updated"]), (&json!(0), &json!(0), &json!(1)));
    let n = notes(&mut e, clip);
    let velocities: Vec<_> = n.iter().map(|n| (n["start"].clone(), n["velocity"].clone())).collect();
    assert_eq!(
        velocities,
        [(json!(2 * SIXTEENTH), json!(90)), (json!(2 * SIXTEENTH + 10), json!(70)), (json!(2 * SIXTEENTH + 20), json!(70))],
        "the earliest note gets the new velocity, the hand-placed notes stay as they were"
    );
}

#[test]
fn velocity_changes_stay_on_one_of_two_notes_that_start_together() {
    // Each sweep passes the other note's velocity, 100.
    for sweep in [[101, 99, 90, 90], [98, 110, 95, 101], [120, 120, 90, 96]] {
        let (mut e, clip) = fixture();
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 100})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 2 * SIXTEENTH, "length_ticks": SIXTEENTH, "velocity": 105}))
            .unwrap();
        for v in sweep {
            e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": v})).unwrap();
            // Setting another step in between must not swap the two either.
            set(&mut e, clip, 60, 5, v % 4 == 0);
            let mut held: Vec<_> =
                notes(&mut e, clip).iter().filter(|n| n["start"] == 2 * SIXTEENTH).map(|n| n["velocity"].as_i64().unwrap()).collect();
            held.sort_unstable();
            let mut want = vec![v, 100];
            want.sort_unstable();
            assert_eq!(held, want, "setting {v} in {sweep:?} must leave the other note at 100");
            let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
            assert_eq!(g["rows"][0]["steps"][0], json!({"step": 2, "velocity": v}), "the grid shows the note the command changes");
        }
    }
}

#[test]
fn a_note_edit_elsewhere_keeps_the_velocity_of_a_step() {
    let edits = [
        ("midi.note_add", json!({"pitch": 72, "start_ticks": 7 * SIXTEENTH})),
        ("midi.note_edit", json!({"index": 2, "velocity": 30})),
        ("midi.notes_move", json!({"indices": [2], "semitones": 2})),
        ("event.midi_note", json!({"pitch": 72})),
    ];
    for (command, mut params) in edits {
        let (mut e, clip) = fixture();
        for (velocity, step) in [(76, 2), (100, 2), (90, 5)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": step * SIXTEENTH, "velocity": velocity})).unwrap();
        }
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 40})).unwrap();
        params["clip"] = json!(clip);
        e.execute(command, &params).unwrap();
        let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
        let shown = g["rows"].as_array().unwrap().iter().flat_map(|r| r["steps"].as_array().unwrap()).find(|s| s["step"] == 2).unwrap().clone();
        assert_eq!(shown["velocity"], 40, "{command} on another note must leave the step as it was set");
    }
}

/// Merge Paste into the clip and Consolidate put its notes in order again too.
#[test]
fn merging_a_paste_and_consolidating_keep_the_velocity_of_a_step() {
    for command in ["edit.paste_merge_midi", "edit.consolidate"] {
        let (mut e, clip) = fixture();
        for (velocity, step) in [(76, 2), (100, 2), (90, 5)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": step * SIXTEENTH, "velocity": velocity})).unwrap();
        }
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 40})).unwrap();
        let (track, range) = e.session().find_clip(soundcraft_model::ClipId(clip)).map(|(t, c)| (t.0, c.range())).unwrap();
        if command == "edit.paste_merge_midi" {
            let half = range.start + (range.end - range.start) / 2;
            // The two notes of the step land on two others that start there on the same pitch.
            for velocity in [110, 120] {
                e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 10 * SIXTEENTH, "velocity": velocity})).unwrap();
            }
            e.execute("edit.copy", &json!({"tracks": [track], "start": range.start, "end": half})).unwrap();
            e.execute(command, &json!({"tracks": [track], "at": half})).unwrap();
            let together: Vec<_> = notes(&mut e, clip).iter().filter(|n| n["start"] == 10 * SIXTEENTH).map(|n| n["velocity"].clone()).collect();
            assert_eq!(together, [110, 120, 76, 40], "the pasted notes come last, in their own order");
            let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
            let steps = g["rows"][0]["steps"].as_array().unwrap();
            assert!(steps.contains(&json!({"step": 10, "velocity": 40})), "the pasted step has the velocity it was copied with: {steps:?}");
        } else {
            e.execute(command, &json!({"tracks": [track], "start": range.start, "end": range.end})).unwrap();
        }
        let now = e.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id.0;
        let g = e.execute("midi.step_grid", &json!({"clip": now})).unwrap();
        let shown = g["rows"].as_array().unwrap().iter().flat_map(|r| r["steps"].as_array().unwrap()).find(|s| s["step"] == 2).unwrap().clone();
        assert_eq!(shown["velocity"], 40, "{command} must leave the step as it was set");
    }
}

#[test]
fn of_two_notes_that_start_together_the_step_changes_the_one_that_is_heard() {
    let (mut e, clip) = fixture();
    for velocity in [100, 105] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": SIXTEENTH, "velocity": velocity})).unwrap();
    }
    let mut level = |v: i64| {
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 0, "on": true, "velocity": v})).unwrap();
        soundcraft_mix::render_range(e.session(), Range::new(0, CLIP_LEN), 512).iter().flatten().map(|x| x * x).sum::<f32>()
    };
    let (quiet, middle, loud) = (level(20), level(60), level(120));
    // Clearly louder: a change to the note underneath also moves the level, but only a little.
    assert!(quiet * 2.0 < middle && middle * 2.0 < loud, "a higher velocity must sound louder: {quiet}, {middle}, {loud}");
}

#[test]
fn the_grid_read_shows_the_earliest_note_of_a_step_even_if_the_notes_are_unsorted() {
    let (mut e, clip) = fixture();
    let make = |start: i64, velocity: u8| soundcraft_midi::Note { pitch: 60, velocity, release_velocity: 64, channel: 0, start, length: 10 };
    let id = soundcraft_model::ClipId(clip);
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        // Later note first, as a loader or a plugin may leave them.
        sequence.notes = vec![make(SIXTEENTH + 30, 40), make(SIXTEENTH + 5, 80)];
    }
    let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    assert_eq!(g["rows"][0]["steps"], json!([{"step": 1, "velocity": 80}]));
}

#[test]
fn an_existing_step_keeps_its_note_unless_a_velocity_is_given() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 50})).unwrap();
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "length_ticks": 77})).unwrap();
    set(&mut e, clip, 60, 2, true);
    let n = notes(&mut e, clip);
    assert_eq!((n.len(), &n[0]["velocity"], &n[0]["length"]), (1, &json!(50), &json!(77)), "a plain repeat leaves the note alone");
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 90})).unwrap();
    let n = notes(&mut e, clip);
    assert_eq!((n.len(), &n[0]["velocity"], &n[0]["length"]), (1, &json!(90), &json!(77)), "a velocity changes only the velocity");
}

#[test]
fn off_removes_only_that_pitch_in_that_step() {
    let (mut e, clip) = fixture();
    for (pitch, step) in [(36, 0), (36, 4), (38, 4), (36, 5), (36, 8)] {
        set(&mut e, clip, pitch, step, true);
    }
    // A hand-placed note inside step 4 counts as that step's note; the one on the next boundary is step 5's.
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": 4 * SIXTEENTH + 10})).unwrap();
    let r = set(&mut e, clip, 36, 4, false);
    assert_eq!(r["removed"], 2);
    assert_eq!(starts(&mut e, clip, 36), [0, 5 * SIXTEENTH, 8 * SIXTEENTH]);
    assert_eq!(starts(&mut e, clip, 38), [4 * SIXTEENTH]);
}

#[test]
fn a_set_that_changes_nothing_leaves_no_undo_step_and_keeps_redo() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 60, 1, true);
    set(&mut e, clip, 60, 2, true);
    e.execute("edit.undo", &json!({})).unwrap();
    let history = e.undo_history().len();
    assert!(e.can_redo());
    e.mark_clean();
    // Same note again, a velocity it already has, and off on an empty step.
    set(&mut e, clip, 60, 1, true);
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 1, "on": true, "velocity": 100})).unwrap();
    set(&mut e, clip, 61, 3, false);
    assert_eq!(e.undo_history().len(), history, "no-ops add no undo step");
    assert!(e.can_redo(), "no-ops keep redo");
    assert!(!e.is_dirty(), "no-ops do not mark the session changed");
}

#[test]
fn a_slower_tempo_leaves_fewer_steps_in_the_same_clip() {
    let (mut fast, c1) = fixture();
    let (mut slow, c2) = fixture();
    slow.session_mut().tempo.set_tempo(0, 60.0).unwrap();
    let steps = |e: &mut Engine, c| e.execute("midi.step_grid", &json!({"clip": c})).unwrap()["steps"].as_i64().unwrap();
    let (f, s) = (steps(&mut fast, c1), steps(&mut slow, c2));
    assert!(s < f, "slow {s} < fast {f}");
    let last_slow = json!({"clip": c2, "pitch": 60, "step": s, "on": true});
    assert!(slow.execute("midi.step_set", &last_slow).is_err(), "the step after the last one is outside the clip");
    assert!(fast.execute("midi.step_set", &json!({"clip": c1, "pitch": 60, "step": s, "on": true})).is_ok());
    assert!(slow.execute("midi.step_set", &json!({"clip": c2, "pitch": 60, "step": s - 1, "on": true})).is_ok());
}

#[test]
fn the_grid_read_stays_small_for_a_very_long_clip() {
    let (mut e, clip) = fixture_at(0, 1 << 40);
    let far = 1_i64 << 29;
    for step in [3, far] {
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": step, "on": true, "grid": "1/64"})).unwrap();
    }
    let g = e.execute("midi.step_grid", &json!({"clip": clip, "grid": "1/64"})).unwrap();
    assert!(g["steps"].as_i64().unwrap() > far);
    assert_eq!(g["rows"][0]["steps"].as_array().unwrap().len(), 2, "output follows the note count, not the clip length");
    assert_eq!(g["rows"][0]["steps"][1]["step"], far);
}

#[test]
fn bad_parameters_are_refused_with_an_error() {
    let (mut e, clip) = fixture();
    let ok = json!({"clip": clip, "pitch": 60, "step": 1, "on": true});
    assert!(e.execute("midi.step_set", &ok).is_ok());
    let cases = [
        ("clip", json!(99_999)),
        ("pitch", json!(128)),
        ("pitch", json!(-1)),
        ("step", json!(16)),
        ("step", json!(-1)),
        ("step", json!(i64::MAX)),
        ("grid", json!("1/3")),
        ("grid", json!(16)),
        ("velocity", json!(0)),
        ("on", json!("yes")),
    ];
    for (key, bad) in cases {
        let mut p = ok.clone();
        p[key] = bad.clone();
        assert!(e.execute("midi.step_set", &p).is_err(), "{key}={bad} must be refused");
    }
    assert_eq!(notes(&mut e, clip).len(), 1, "refused calls leave the clip alone");
    assert!(e.execute("midi.step_grid", &json!({"clip": 99_999})).is_err());

    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Audio"));
    let audio = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.1; 48_000]] };
    let source = soundcraft_engine::io::add_source(s, "tone", audio, None, soundcraft_model::FileFormat::Wav);
    let audio_clip = soundcraft_model::Clip::audio(s.new_clip_id(), "tone", source, 0, 0, 48_000);
    let id = audio_clip.id.0;
    soundcraft_engine::edit::place_clip(s, track, audio_clip);
    assert!(e.execute("midi.step_grid", &json!({"clip": id})).is_err(), "an audio clip is not a step grid");
    assert!(e.execute("midi.step_set", &json!({"clip": id, "pitch": 60, "step": 0, "on": true})).is_err());
}

/// A step edit says where every note of the clip went, as the other note commands do, so a client
/// holding note indices (the MIDI Editor's selection) can follow them (#2836).
#[test]
fn a_step_edit_maps_each_note_to_its_new_index() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 4, true);
    set(&mut e, clip, 38, 8, true);
    // Adding a note before both shifts them up by one.
    let r = set(&mut e, clip, 36, 0, true);
    assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [1, 2]}]));
    // Clearing the first one shifts them back, and the cleared note maps to nothing.
    let r = set(&mut e, clip, 36, 0, false);
    assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [null, 0, 1]}]));
    // A step edit that changes nothing has no map.
    let r = set(&mut e, clip, 36, 0, false);
    assert_eq!(r["note_map"], json!([]));
}

/// The song ticks where notes of `pitch` start, with the clip's own start.
fn heard_ticks(e: &mut Engine, clip: u64, pitch: u64) -> (i64, Vec<i64>) {
    let s = e.session();
    let (_, c) = s.find_clip(soundcraft_model::ClipId(clip)).unwrap();
    let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    (base, starts(e, clip, pitch).into_iter().map(|t| base + t).collect())
}

#[test]
fn steps_land_on_the_songs_beats_in_a_clip_that_starts_off_them() {
    // In 7/8 the second bar starts on an odd eighth.
    for (meter, early, late) in [((4, 4), 700, 7000), ((7, 8), 3400, 8000), ((3, 4), 1, 6000)] {
        for start in [early, early + 60, early + 100, early + 130, early + 200, late] {
            let mut e = Engine::default();
            e.session_mut().tempo.set_meter(0, meter.0, meter.1).unwrap();
            let at = |e: &Engine, t| e.session().tempo.tick_to_samples(t, e.session().sample_rate);
            let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Steps"})).unwrap()["tracks"][0].clone();
            let (from, to) = (at(&e, start), at(&e, start + 3840));
            let clip = e.execute("midi.new_clip", &json!({"track": track, "start": from, "length": to - from})).unwrap()["clip"].as_u64().unwrap();
            let steps = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["steps"].as_i64().unwrap();
            for step in 0..steps {
                set(&mut e, clip, 60, step, true);
            }
            let (base, heard) = heard_ticks(&mut e, clip, 60);
            assert_eq!(heard.len() as i64, steps, "every step holds its own note");
            let end = base + 3840;
            // Only the first note may be off the grid: then the step began before the clip, and the note begins with it.
            assert!(heard[0] == base || heard[0] % SIXTEENTH == 0, "{meter:?} from {start}: first note at {}", heard[0]);
            assert!(heard[1..].iter().all(|t| t % SIXTEENTH == 0), "{meter:?} from {start}: {heard:?}");
            assert!(heard.windows(2).all(|w| w[1] - w[0] >= SIXTEENTH / 2) && heard.iter().all(|t| (base..end).contains(t)));
            // The grid reads back what was set, and clears it all.
            let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
            assert_eq!(g["rows"][0]["steps"].as_array().unwrap().len() as i64, steps);
            for step in 0..steps {
                assert_eq!(set(&mut e, clip, 60, step, false)["removed"], 1);
            }
        }
    }
}

#[test]
fn a_first_step_cut_by_the_clip_start_gets_a_note_that_ends_with_the_step() {
    let s = Engine::default();
    let start = s.session().tempo.tick_to_samples(SIXTEENTH / 3, s.session().sample_rate);
    let (mut e, clip) = fixture_at(start, CLIP_LEN);
    set(&mut e, clip, 60, 0, true);
    set(&mut e, clip, 60, 1, true);
    let n = notes(&mut e, clip);
    let at = |i: usize, key: &str| n[i][key].as_i64().unwrap();
    assert_eq!(at(0, "start"), 0);
    assert!(at(0, "length") < SIXTEENTH, "the note is shorter by the part before the clip");
    assert_eq!(at(0, "length"), at(1, "start"), "it ends where the next step starts");
    assert_eq!(at(1, "length"), SIXTEENTH);
}

#[test]
fn a_coarse_grid_starts_at_the_nearest_line_in_a_bar_shorter_than_it() {
    // Meter, grid, clip start and where the first step starts, in ticks.
    let cases = [((3, 8), "1/1", 0, 0), ((3, 4), "1/2", 1950, 1920), ((7, 8), "1/4", 2900, 2880), ((7, 8), "1/4", 3300, 3360)];
    for (meter, grid, start, first) in cases {
        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(0, meter.0, meter.1).unwrap();
        let from = e.session().tempo.tick_to_samples(start, e.session().sample_rate);
        let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Steps"})).unwrap()["tracks"][0].clone();
        let clip = e.execute("midi.new_clip", &json!({"track": track, "start": from, "length": 4 * CLIP_LEN})).unwrap()["clip"].as_u64().unwrap();
        let g = e.execute("midi.step_grid", &json!({"clip": clip, "grid": grid})).unwrap();
        assert_eq!(start + g["origin_ticks"].as_i64().unwrap(), first, "{meter:?}, {grid} from {start}");
    }
}

#[test]
fn a_note_hidden_past_the_clips_end_is_no_step() {
    let (mut e, clip) = fixture();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 15 * SIXTEENTH + 200})).unwrap();
    // The clip now ends in the last step, ahead of that note.
    let end = e.session().tempo.tick_to_samples(15 * SIXTEENTH + 150, e.session().sample_rate);
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().length = end;
    assert_eq!(e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["rows"], json!([]));
    assert_eq!(set(&mut e, clip, 60, 15, true)["added"], 1, "the step gets a note that sounds");
    // As far out as a note can be.
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": i64::MAX, "length_ticks": 1})).unwrap();
    assert_eq!(set(&mut e, clip, 60, 0, true)["added"], json!(1));
    let rows = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["rows"].clone();
    assert_eq!(rows[0]["steps"].as_array().map(Vec::len), Some(2), "only the two steps set here: {rows}");
}

/// A clip that starts off the beat ends in less than half a step, which is no step of its own. A note there still sounds.
#[test]
fn a_note_after_the_last_step_belongs_to_it() {
    let s = Engine::default();
    let (mut e, clip) = fixture_at(s.session().tempo.tick_to_samples(SIXTEENTH / 3, s.session().sample_rate), CLIP_LEN);
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 16 * SIXTEENTH - 40, "length_ticks": 40, "velocity": 90})).unwrap();
    let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    let last = g["steps"].as_i64().unwrap() - 1;
    assert_eq!(g["rows"], json!([{"pitch": 60, "steps": [{"step": last, "velocity": 90}]}]));
    assert_eq!(set(&mut e, clip, 60, last, true)["added"], 0, "the step is on already");
    assert_eq!(set(&mut e, clip, 60, last, false)["removed"], 1);
}

#[test]
fn a_first_step_on_the_next_bar_line_is_that_bars_first() {
    // A quarter of a sixteenth before the second bar.
    for meter in [(7, 8), (4, 4)] {
        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(0, meter.0, meter.1).unwrap();
        let bar = e.session().tempo.bar_start_tick(2);
        let from = e.session().tempo.tick_to_samples(bar - SIXTEENTH / 4, e.session().sample_rate);
        let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Steps"})).unwrap()["tracks"][0].clone();
        let clip = e.execute("midi.new_clip", &json!({"track": track, "start": from, "length": CLIP_LEN})).unwrap()["clip"].as_u64().unwrap();
        let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
        assert_eq!((g["origin_ticks"].as_i64(), g["bar_step"].as_i64()), (Some(SIXTEENTH / 4), Some(0)), "{meter:?}");
    }
}

/// A sixteenth-note hi-hat made before, a hit on each of the 16 steps, in a clip that starts off the beat.
#[test]
fn a_pattern_from_before_keeps_one_step_per_hit() {
    let mut seen = Vec::new();
    for ticks in [0, 40, 100, 120, 130, 200, 239] {
        let s = Engine::default();
        let (mut e, clip) = fixture_at(s.session().tempo.tick_to_samples(ticks, s.session().sample_rate), CLIP_LEN);
        for k in 0..16 {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 42, "start_ticks": k * SIXTEENTH, "length_ticks": SIXTEENTH})).unwrap();
        }
        let shown = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["rows"][0]["steps"].as_array().unwrap().len();
        let removed = set(&mut e, clip, 42, 0, false)["removed"].as_i64().unwrap();
        seen.push((ticks, shown, removed));
    }
    assert!(seen.iter().all(|(_, shown, removed)| (*shown, *removed) == (16, 1)), "(clip start, steps shown, hits removed by step 1): {seen:?}");
}

#[test]
fn a_clip_with_less_than_half_a_step_has_none() {
    let s = Engine::default();
    let at = |ticks: i64| s.session().tempo.tick_to_samples(ticks, s.session().sample_rate);
    // From a third of a step in: the first step starts before the clip and ends after it.
    let (from, short, enough) = (at(SIXTEENTH / 3), at(SIXTEENTH / 5), at(SIXTEENTH * 3 / 5));
    let (mut e, clip) = fixture_at(from, short);
    assert!(e.execute("midi.step_grid", &json!({"clip": clip})).is_err());
    let (mut e, clip) = fixture_at(from, enough);
    assert_eq!(e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["steps"], 1);
}

#[test]
fn steps_do_not_depend_on_the_number_the_first_bar_has() {
    let grid = |first_bar: i64| {
        let mut e = Engine::default();
        e.session_mut().tempo.set_first_bar(first_bar);
        let from = e.session().tempo.tick_to_samples(e.session().tempo.meter_at_tick(0).ticks_per_bar() * 2 + 30, e.session().sample_rate);
        let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Steps"})).unwrap()["tracks"][0].clone();
        let clip = e.execute("midi.new_clip", &json!({"track": track, "start": from, "length": CLIP_LEN})).unwrap()["clip"].clone();
        e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()
    };
    assert_eq!(grid(i64::MAX), grid(1));
    assert_eq!(grid(-7), grid(1));
}

/// A file keeps one of the notes that start together on one pitch: at the velocity the step shows and plays here,
/// quieter or louder than the other note's.
#[test]
fn an_exported_file_has_the_velocity_of_a_step() {
    for velocity in [40, 110] {
        let (mut e, clip) = fixture();
        for other in [76, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 2 * SIXTEENTH, "velocity": other})).unwrap();
        }
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": velocity})).unwrap();
        let file = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&e, None).unwrap()).unwrap();
        let notes: Vec<u8> = file.tracks.iter().flat_map(|t| &t.sequence.notes).map(|n| n.velocity).collect();
        assert_eq!(notes, [velocity]);
    }
}

/// A pad that triggers twice: a hard hit, and a soft one 20 ticks after it.
#[test]
fn quantizing_a_double_hit_keeps_the_velocity_of_the_step() {
    let (mut e, clip) = fixture();
    for (start, velocity) in [(2 * SIXTEENTH, 110), (2 * SIXTEENTH + 20, 25)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 15, "velocity": velocity})).unwrap();
    }
    let shown = |e: &mut Engine| e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["rows"][0]["steps"][0]["velocity"].clone();
    assert_eq!(shown(&mut e), 110);
    e.execute("event.quantize", &json!({"clips": [clip], "grid": "1/16"})).unwrap();
    assert_eq!(shown(&mut e), 110, "the hard hit is still the one the step shows and plays");
}

/// Only Quantize puts the louder note last: notes that Transpose piles up on the top pitch keep their places, so the
/// later one is the one the step shows.
#[test]
fn transposing_notes_onto_the_top_pitch_keeps_their_order() {
    let (mut e, clip) = fixture();
    for (pitch, velocity) in [(126, 110), (127, 25)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": 2 * SIXTEENTH, "length_ticks": 15, "velocity": velocity}))
            .unwrap();
    }
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 1})).unwrap();
    let grid = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    assert_eq!(grid["rows"][0]["pitch"], 127);
    assert_eq!(grid["rows"][0]["steps"][0]["velocity"], 25, "the later note is the one the step shows");
}

/// The MIDI Editor's own note commands, used elsewhere in the clip, keep a step as it was set too.
#[test]
fn the_midi_editors_commands_elsewhere_keep_the_velocity_of_a_step() {
    let range = json!({"start_ticks": 1000, "end_ticks": 1500});
    let edits = [
        ("midi.notes_paste", json!({"at_ticks": 3000})),
        ("midi.notes_duplicate", json!({"indices": [2]})),
        ("midi.notes_split", json!({"indices": [2], "grid_ticks": 60})),
        ("midi.notes_join", json!({"indices": [3, 4]})),
        ("midi.notes_set", json!({"indices": [2], "velocity": 30})),
        ("midi.range_insert", json!({"at_ticks": 1000, "length_ticks": 240})),
        ("midi.range_delete", range.clone()),
        ("midi.range_cut", range),
    ];
    let mut shown = Vec::new();
    for (command, mut params) in edits {
        let (mut e, clip) = fixture();
        for (velocity, start) in [(76, 480), (100, 480), (90, 1200), (90, 2160), (90, 2300)] {
            let p = json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 200, "velocity": velocity});
            e.execute("midi.note_add", &p).unwrap();
        }
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 40})).unwrap();
        e.execute("midi.notes_copy", &json!({"clip": clip, "indices": [2]})).unwrap();
        params["clip"] = json!(clip);
        e.execute(command, &params).unwrap();
        let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
        shown.push((command, g["rows"][0]["steps"][0]["velocity"].clone()));
    }
    assert!(shown.iter().all(|(_, velocity)| *velocity == 40), "the step was set to 40: {shown:?}");
}

/// A step set to 40 over a note of 100, and a soft second hit after it: Quantize must not bring back the 100 nobody heard.
#[test]
fn quantizing_a_double_hit_leaves_a_hidden_note_hidden() {
    let (mut e, clip) = fixture();
    for (start, velocity) in [(2 * SIXTEENTH + 5, 100), (2 * SIXTEENTH + 5, 90), (2 * SIXTEENTH + 25, 25)] {
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 15, "velocity": velocity})).unwrap();
    }
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 60, "step": 2, "on": true, "velocity": 40})).unwrap();
    e.execute("event.quantize", &json!({"clips": [clip], "grid": "1/16"})).unwrap();
    let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    assert_eq!(g["rows"][0]["steps"], json!([{"step": 2, "velocity": 40}]));
    let file = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&e, None).unwrap()).unwrap();
    let written: Vec<u8> = file.tracks.iter().flat_map(|t| &t.sequence.notes).map(|n| n.velocity).collect();
    assert_eq!(written, [40]);
}

/// The steps of `pitch` that are on, read from the grid.
fn on_steps(e: &mut Engine, clip: u64, pitch: u8) -> Vec<i64> {
    let g = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    let row = g["rows"].as_array().unwrap().iter().find(|r| r["pitch"] == pitch).cloned();
    row.map(|r| r["steps"].as_array().unwrap().iter().map(|s| s["step"].as_i64().unwrap()).collect()).unwrap_or_default()
}

#[test]
fn a_fill_sets_the_whole_row_and_keeps_the_notes_of_steps_that_stay_on() {
    let (mut e, clip) = fixture();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": 0, "length_ticks": 700, "velocity": 33})).unwrap();
    set(&mut e, clip, 36, 3, true);
    set(&mut e, clip, 38, 3, true);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0, 4, 8, 12], "step 4 of the old pattern is gone");
    assert_eq!(on_steps(&mut e, clip, 38), [3], "the other row is left alone");
    let first = notes(&mut e, clip).into_iter().find(|n| n["pitch"] == 36 && n["start"] == 0).unwrap();
    assert_eq!((first["length"].as_i64(), first["velocity"].as_i64()), (Some(700), Some(33)), "a step that stays on keeps its note");
    let undo = e.undo_history().len();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(e.undo_history().len(), undo, "the same fill again changes nothing");
}

#[test]
fn an_even_spread_has_every_pulse_and_gaps_that_differ_by_at_most_one() {
    let (mut e, clip) = fixture();
    for pulses in 1..=16i64 {
        for rotation in [0, 1, 5] {
            e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "pulses": pulses, "rotation": rotation})).unwrap();
            let on = on_steps(&mut e, clip, 36);
            assert_eq!(on.len() as i64, pulses);
            assert!(on.contains(&(rotation % 16)), "the first pulse moves right by the rotation");
            let gaps: Vec<i64> = (0..on.len()).map(|i| if i + 1 < on.len() { on[i + 1] - on[i] } else { on[0] + 16 - on[i] }).collect();
            assert!(gaps.iter().max().unwrap() - gaps.iter().min().unwrap() <= 1, "{pulses} pulses: gaps {gaps:?}");
        }
    }
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "pulses": 0})).unwrap();
    assert!(on_steps(&mut e, clip, 36).is_empty(), "no pulses clear the row");
}

#[test]
fn a_seed_repeats_a_random_pattern_and_density_sets_how_full_it_is() {
    let run = |density: i64, seed: u64| {
        let (mut e, clip) = fixture_at(0, CLIP_LEN * 8);
        e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36, 38], "density": density, "seed": seed})).unwrap();
        notes(&mut e, clip)
    };
    assert_eq!(run(50, 7), run(50, 7));
    assert_ne!(run(50, 7), run(50, 8));
    assert!(run(0, 7).is_empty());
    assert_eq!(run(100, 7).len(), 2 * 16 * 8);
    assert!(run(20, 7).len() < run(50, 7).len() && run(50, 7).len() < run(80, 7).len());
}

#[test]
fn randomizing_the_velocity_alone_keeps_every_step_where_it_is() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 2})).unwrap();
    e.execute("midi.step_randomize", &json!({"clip": clip, "steps": false})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0, 2, 4, 6, 8, 10, 12, 14]);
    let mut velocities: Vec<i64> = notes(&mut e, clip).iter().map(|n| n["velocity"].as_i64().unwrap()).collect();
    velocities.dedup();
    assert!(velocities.len() > 1, "the velocities differ: {velocities:?}");
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(notes(&mut e, clip).iter().all(|n| n["velocity"] == 100), "one undo puts them back");
}

#[test]
fn fill_and_randomize_refuse_what_they_cannot_do_and_change_nothing() {
    let (mut e, clip) = fixture();
    for (id, p) in [
        ("midi.step_fill", json!({"clip": clip, "pitch": 36})),
        ("midi.step_fill", json!({"clip": clip, "pitch": 36, "every": 0})),
        ("midi.step_fill", json!({"clip": clip, "pitch": 36, "every": 2, "pulses": 3})),
        ("midi.step_fill", json!({"clip": clip, "pitch": 36, "pulses": 9, "over": 8})),
        ("midi.step_fill", json!({"clip": clip, "pitch": 36, "every": 2, "over": 8})),
        ("midi.step_fill", json!({"clip": clip, "pitch": 128, "every": 2})),
        ("midi.step_randomize", json!({"clip": clip})),
        ("midi.step_randomize", json!({"clip": clip, "pitches": [36, 200]})),
        ("midi.step_randomize", json!({"clip": clip, "pitches": [36], "density": 101})),
        ("midi.step_randomize", json!({"clip": clip, "pitches": [36], "steps": false, "velocity": false})),
    ] {
        assert!(e.execute(id, &p).is_err(), "{id} {p} should be refused");
    }
    assert!(notes(&mut e, clip).is_empty());
}

/// As pasting does. Randomize also says what is missing when the clip's notes are all outside it.
#[test]
fn step_edits_do_not_fill_a_clip_past_what_it_can_hold() {
    let (mut e, clip) = fixture();
    let far = soundcraft_midi::Note { pitch: 40, velocity: 90, release_velocity: 64, channel: 0, start: 100 * TICKS_PER_QUARTER, length: SIXTEENTH };
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) =
        e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).map(|c| &mut c.content)
    {
        sequence.notes = vec![far; soundcraft_midi::MAX_EVENTS - 1];
    }
    assert!(e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 8})).is_err(), "two more");
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 16})).unwrap();
    assert!(e.execute("midi.step_set", &json!({"clip": clip, "pitch": 38, "step": 1, "on": true})).is_err());
    e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 0, "on": false})).unwrap();
    let said = e.execute("midi.step_randomize", &json!({"clip": clip})).unwrap_err().to_string();
    assert!(said.contains("inside the clip"), "{said}");
}

/// A clip shorter than the run of a pattern, as one bar of 3/4 is, gets the part of the pattern that is in it.
#[test]
fn a_clip_shorter_than_the_pattern_gets_its_first_part() {
    let (mut e, clip) = fixture_at(0, CLIP_LEN * 12 / 16);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "pulses": 4})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0, 4, 8]);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "pulses": 16, "rotation": 15})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36).len(), 12);
    let (mut e, clip) = fixture_at(0, CLIP_LEN * 2 / 16);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0]);
}

/// Fill and Randomize say where every note went, as a step edit does.
#[test]
fn whole_row_edits_map_each_note_to_its_new_index() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    set(&mut e, clip, 38, 1, true);
    set(&mut e, clip, 36, 4, true);
    // Steps 0, 4, 8 and 12 of pitch 36: its step 1 goes, step 4 stays, the other pitch is left alone.
    let r = e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [null, 1, 2]}]));
    let r = e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(r["note_map"], json!([]), "a fill that changes nothing has no map");
    let r = e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36], "density": 0})).unwrap();
    assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [null, 0, null, null, null]}]));
}

/// A fill counts from the bar, so in a clip that begins off the beat every 4th step is still on it, and a first step that
/// starts before the clip gets its note at the clip start.
#[test]
fn a_fill_in_a_clip_off_the_beat_lands_on_the_beats() {
    let mut e = Engine::default();
    let at = |e: &Engine, tick: i64| e.session().tempo.tick_to_samples(tick, e.session().sample_rate);
    let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Late"})).unwrap()["tracks"][0].as_u64().unwrap();
    let clip_from = |e: &mut Engine, tick: i64| {
        let (from, to) = (at(e, tick), at(e, 16 * SIXTEENTH));
        e.execute("midi.new_clip", &json!({"track": track, "start": from, "length": to - from})).unwrap()["clip"].as_u64().unwrap()
    };
    let clip = clip_from(&mut e, SIXTEENTH);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(starts(&mut e, clip, 36), [3 * SIXTEENTH, 7 * SIXTEENTH, 11 * SIXTEENTH], "beats 2, 3 and 4");
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "pulses": 4, "over": 8, "rotation": 1})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0, 2, 4, 6, 8, 10, 12, 14], "the rotation counts from the bar too");

    let clip = clip_from(&mut e, SIXTEENTH / 4);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4})).unwrap();
    assert_eq!(on_steps(&mut e, clip, 36), [0, 4, 8, 12]);
    let early = SIXTEENTH / 4;
    assert_eq!(starts(&mut e, clip, 36), [0, 4 * SIXTEENTH - early, 8 * SIXTEENTH - early, 12 * SIXTEENTH - early]);
    assert_eq!(notes(&mut e, clip)[0]["length"], SIXTEENTH - early, "the first note is shorter by the part before the clip");
}

fn swing(e: &mut Engine, clip: u64, amount: i64) {
    e.execute("midi.step_swing", &json!({"clip": clip, "amount": amount})).unwrap();
}

fn read_swing(e: &mut Engine, clip: u64) -> i64 {
    e.execute("midi.step_grid", &json!({"clip": clip})).unwrap()["swing"].as_i64().unwrap()
}

#[test]
fn swing_delays_only_the_off_beat_sixteenths_and_goes_back_exactly() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
    let straight = notes(&mut e, clip);
    let straight_at = starts(&mut e, clip, 36);
    let mut before = straight_at.clone();
    for amount in [30, 70, 100] {
        swing(&mut e, clip, amount);
        let now = starts(&mut e, clip, 36);
        for (i, at) in now.iter().enumerate() {
            if i % 2 == 0 {
                assert_eq!(*at, straight_at[i], "on-beat step {i} stays");
            } else {
                assert!(*at > before[i] && *at < straight_at[i] + SIXTEENTH / 2, "off-beat step {i} at {at}");
            }
        }
        let list = notes(&mut e, clip);
        for pair in list.windows(2) {
            assert!(
                pair[0]["start"].as_i64().unwrap() + pair[0]["length"].as_i64().unwrap() <= pair[1]["start"].as_i64().unwrap(),
                "no step runs into the next"
            );
        }
        assert_eq!(on_steps(&mut e, clip, 36).len(), 16, "the grid still shows every step in its place");
        before = now;
    }
    swing(&mut e, clip, 0);
    assert_eq!(notes(&mut e, clip), straight);
}

#[test]
fn a_step_set_after_the_swing_lands_where_the_swing_puts_it() {
    let (mut e, clip) = fixture();
    swing(&mut e, clip, 60);
    assert_eq!(read_swing(&mut e, clip), 60, "an empty clip remembers it");
    set(&mut e, clip, 36, 1, true);
    set(&mut e, clip, 36, 2, true);
    let at = starts(&mut e, clip, 36);
    assert!(at[0] > SIXTEENTH && at[0] < 2 * SIXTEENTH && at[1] == 2 * SIXTEENTH, "{at:?}");
    set(&mut e, clip, 36, 1, true);
    assert_eq!(starts(&mut e, clip, 36), at, "setting the swung step again adds nothing");
    set(&mut e, clip, 36, 1, false);
    assert_eq!(starts(&mut e, clip, 36), [2 * SIXTEENTH]);
}

#[test]
fn a_duplicated_pattern_keeps_its_swing() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
    swing(&mut e, clip, 45);
    let copy = duplicate(&mut e, clip);
    assert_eq!(read_swing(&mut e, copy), 45);
    swing(&mut e, copy, 0);
    assert!(starts(&mut e, copy, 36).iter().all(|t| t % SIXTEENTH == 0), "and can be straightened");
    assert_eq!(read_swing(&mut e, clip), 45, "the original is left alone");
}

/// Duplicate `clip` as the Edit menu does and return the copy.
fn duplicate(e: &mut Engine, clip: u64) -> u64 {
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("edit.duplicate", &json!({})).unwrap();
    let ids: Vec<u64> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.id.0).filter(|id| *id != clip).collect();
    assert_eq!(ids.len(), 1, "one copy");
    ids[0]
}

#[test]
fn swing_leaves_hand_placed_notes_and_undo_takes_it_back() {
    let (mut e, clip) = fixture();
    let late = SIXTEENTH + 100;
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 40, "start_ticks": late, "length_ticks": 30})).unwrap();
    set(&mut e, clip, 36, 1, true);
    swing(&mut e, clip, 50);
    assert_eq!(starts(&mut e, clip, 40), [late]);
    assert_ne!(starts(&mut e, clip, 36), [SIXTEENTH]);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((starts(&mut e, clip, 36), read_swing(&mut e, clip)), (vec![SIXTEENTH], 0));
    assert!(e.execute("midi.step_swing", &json!({"clip": clip, "amount": 101})).is_err());
}

/// Swing can move a note past one placed by hand; the reply says so.
#[test]
fn swing_maps_each_note_to_its_new_index() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 40, "start_ticks": SIXTEENTH + 10, "length_ticks": 30})).unwrap();
    let r = e.execute("midi.step_swing", &json!({"clip": clip, "amount": 100})).unwrap();
    assert_eq!(r["note_map"], json!([{"clip": clip, "new_of": [1, 0]}]));
}

/// The off-beats count from the bar: in a clip that begins a sixteenth late, step 0 is one.
#[test]
fn swing_counts_from_the_bar_in_a_clip_that_starts_off_the_beat() {
    let (mut e, clip) = fixture_at(6_000, CLIP_LEN);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
    let straight = starts(&mut e, clip, 36);
    swing(&mut e, clip, 100);
    let late: Vec<bool> = starts(&mut e, clip, 36).iter().zip(&straight).map(|(a, b)| a > b).collect();
    assert_eq!(late[..4], [true, false, true, false]);
}

/// The clip starts 60 ticks after an off-beat sixteenth, so the first note is cut to the clip start. It comes back exactly.
#[test]
fn swing_moves_a_first_step_that_the_clip_start_cuts_and_puts_it_back() {
    let (mut e, clip) = fixture_at(7_500, CLIP_LEN);
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
    let straight = notes(&mut e, clip);
    assert_eq!(straight[0]["start"], 0);
    for amount in [100, 30, 60, 0] {
        swing(&mut e, clip, amount);
    }
    assert_eq!(notes(&mut e, clip), straight);
    swing(&mut e, clip, 100);
    assert_eq!(starts(&mut e, clip, 36)[0], SIXTEENTH / 3 - 60, "as late as the other off-beats");
}

/// A thirty-second is shorter than twice the largest delay, so the next step's start is nearer to a fully swung note.
#[test]
fn a_swung_step_stays_its_own_in_a_grid_of_thirty_seconds() {
    let (mut e, clip) = fixture();
    let grid = |e: &mut Engine| {
        let g = e.execute("midi.step_grid", &json!({"clip": clip, "grid": "1/32"})).unwrap();
        g["rows"][0]["steps"].as_array().unwrap().iter().map(|s| s["step"].as_i64().unwrap()).collect::<Vec<_>>()
    };
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1, "grid": "1/32"})).unwrap();
    let all = grid(&mut e);
    assert_eq!(all.len(), 32);
    for amount in [50, 100, 0] {
        swing(&mut e, clip, amount);
        assert_eq!(grid(&mut e), all, "{amount} %");
    }
    swing(&mut e, clip, 100);
    let r = e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 2, "on": false, "grid": "1/32"})).unwrap();
    assert_eq!(r["removed"], 1);
    assert_eq!(grid(&mut e).len(), 31);
}

/// Notes outside the clip make no sound and stay where they are, and one that sounds is not pushed out of it.
#[test]
fn swing_leaves_notes_outside_the_clip_and_keeps_the_others_in_it() {
    // The first clip begins on an off-beat and is 300 ticks long, as the second is.
    for (clip_start, note, swung) in [(6_000, 0, SIXTEENTH / 3), (0, SIXTEENTH, SIXTEENTH)] {
        let (mut e, clip) = fixture_at(clip_start, 7_500);
        let all = |inside: i64| [i64::MIN, -240, inside, 480, i64::MAX];
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) =
            e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).map(|c| &mut c.content)
        {
            sequence.notes = all(note)
                .map(|start| soundcraft_midi::Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start, length: 60 })
                .to_vec();
        }
        swing(&mut e, clip, 100);
        assert_eq!(starts(&mut e, clip, 36), all(swung), "clip at {clip_start}");
    }
}

/// Late notes a hand or a fine grid placed are no swing.
#[test]
fn late_notes_do_not_make_a_swing() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 4, "rotation": 1, "grid": "1/64"})).unwrap();
    let before = starts(&mut e, clip, 36);
    assert_eq!(read_swing(&mut e, clip), 0);
    set(&mut e, clip, 38, 1, true);
    assert_eq!(starts(&mut e, clip, 38), [SIXTEENTH]);
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 36), before);
}

/// Every way to copy or cut a clip gives the new one the swing, also when its notes would not show it.
#[test]
fn copies_and_pieces_of_a_clip_have_its_swing() {
    let (whole, half) = (json!({"start": 0, "end": CLIP_LEN}), json!({"start": 0, "end": CLIP_LEN / 2}));
    for (how, params, range) in [
        ("edit.duplicate", json!({}), &whole),
        ("edit.duplicate", json!({}), &half),
        ("edit.repeat", json!({"count": 1}), &whole),
        ("edit.repeat", json!({"count": 1}), &half),
        ("edit.separate", json!({"at": CLIP_LEN / 2}), &whole),
        ("track.duplicate", json!({}), &whole),
        ("track.extract_midi", json!({}), &whole),
        ("event.select_split_notes", json!({"action": "split"}), &whole),
    ] {
        let (mut e, clip) = fixture();
        set(&mut e, clip, 36, 1, true);
        swing(&mut e, clip, 60);
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.select", range).unwrap();
        e.execute(how, &params).unwrap_or_else(|err| panic!("{how} {range}: {err}"));
        let ids: Vec<u64> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.id.0).collect();
        assert!(ids.len() > 1, "{how} {range} made a clip");
        for id in ids {
            assert_eq!(read_swing(&mut e, id), 60, "{how} {range}");
        }
    }
}

/// Aftertouch of a note goes along with it, also when the note keeps its end, and stays in order with the rest.
#[test]
fn swing_takes_the_pressure_of_a_note_along() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    let id = soundcraft_model::ClipId(clip);
    let ctrl = |tick, kind| CtrlEvent { tick, channel: 0, kind, value: 90 };
    let (early, late) = (SIXTEENTH + 20, 2 * SIXTEENTH - 40);
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        sequence.ctrls = vec![ctrl(early, CtrlKind::PolyPressure(36)), ctrl(early + 20, CtrlKind::Cc(1)), ctrl(late, CtrlKind::PolyPressure(36))];
    }
    let ticks = |e: &Engine| match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.ctrls.iter().map(|c| (c.tick, c.kind)).collect::<Vec<_>>(),
        _ => panic!("a MIDI clip"),
    };
    swing(&mut e, clip, 100);
    // The late one stays on the note, which still ends at the next step.
    let swung = [(early + 20, CtrlKind::Cc(1)), (early + SIXTEENTH / 3, CtrlKind::PolyPressure(36)), (2 * SIXTEENTH - 1, CtrlKind::PolyPressure(36))];
    assert_eq!(ticks(&e), swung);
    swing(&mut e, clip, 0);
    let back = 2 * SIXTEENTH - 1 - SIXTEENTH / 3;
    assert_eq!(ticks(&e), [(early, CtrlKind::PolyPressure(36)), (early + 20, CtrlKind::Cc(1)), (back, CtrlKind::PolyPressure(36))]);
}

const S: i64 = SIXTEENTH;

fn row(e: &mut Engine, clip: u64, params: Value) -> Value {
    let mut p = json!({"clip": clip, "pitch": 36});
    p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
    e.execute("midi.step_row", &p).unwrap()
}

/// The row of `pitch` as `midi.step_grid` shows it.
fn read_row(e: &mut Engine, clip: u64, pitch: u64) -> Value {
    let grid = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    grid["rows"].as_array().unwrap().iter().find(|r| r["pitch"] == pitch).cloned().unwrap_or_default()
}

fn cells(row: &Value) -> Vec<i64> {
    row["steps"].as_array().unwrap().iter().map(|s| s["step"].as_i64().unwrap()).collect()
}

/// A one-bar clip whose row of pitch 36 is three sixteenths long with a hit on the first.
fn three_step_row() -> (Engine, u64) {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    (e, clip)
}

fn every_third() -> Vec<i64> {
    (0..6).map(|i| 3 * i * S).collect()
}

#[test]
fn a_row_of_three_steps_repeats_to_the_end_of_the_clip() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    set(&mut e, clip, 36, 7, true);
    set(&mut e, clip, 38, 7, true);
    let r = row(&mut e, clip, json!({"length": 3}));
    assert_eq!(starts(&mut e, clip, 36), every_third());
    assert_eq!(starts(&mut e, clip, 38), [7 * S], "another row is left alone");
    assert_eq!((&r["length"], &r["step_size"]), (&json!(3), &json!("1/16")));
    let read = read_row(&mut e, clip, 36);
    assert_eq!((&read["length"], &read["step_size"], cells(&read)), (&json!(3), &json!("1/16"), vec![0]));
}

#[test]
fn a_step_set_or_cleared_in_a_row_changes_in_every_repeat() {
    let (mut e, clip) = three_step_row();
    set(&mut e, clip, 36, 2, true);
    let both: Vec<i64> = (0..16).filter(|s| s % 3 != 1).map(|s| s * S).collect();
    assert_eq!(starts(&mut e, clip, 36), both);
    set(&mut e, clip, 36, 0, false);
    assert_eq!(starts(&mut e, clip, 36), (0..16).filter(|s| s % 3 == 2).map(|s| s * S).collect::<Vec<_>>());
    assert!(e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 3, "on": true})).is_err(), "the row has three steps");
}

#[test]
fn a_row_of_triplets_steps_by_a_third_of_an_eighth() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 3, "step_size": "1/8T"}));
    set(&mut e, clip, 36, 1, true);
    let third = TICKS_PER_QUARTER / 3;
    let hits = starts(&mut e, clip, 36);
    assert!(hits.len() > 1 && hits.iter().enumerate().all(|(i, t)| *t == third + i as i64 * 3 * third), "{hits:?}");
    assert_eq!(read_row(&mut e, clip, 36)["step_size"], "1/8T");
}

#[test]
fn a_new_step_width_keeps_the_pattern_by_step() {
    let (mut e, clip) = three_step_row();
    row(&mut e, clip, json!({"step_size": "1/8"}));
    assert_eq!(starts(&mut e, clip, 36), [0, 6 * S, 12 * S]);
    assert!(notes(&mut e, clip).iter().all(|n| n["length"] == 2 * S), "a note one step long stays one step long");
}

#[test]
fn rows_repeat_from_the_bar_in_a_clip_that_starts_off_the_beat() {
    // Half a bar after the line: step 0 of the clip is the ninth sixteenth of its bar, so cell 8 % 3.
    let start = 48_000;
    let (mut e, clip) = fixture_at(start, CLIP_LEN);
    row(&mut e, clip, json!({"length": 3}));
    set(&mut e, clip, 36, 0, true);
    assert_eq!(starts(&mut e, clip, 36)[0], S, "the next repeat starts at the bar's tenth sixteenth");
    assert_eq!(cells(&read_row(&mut e, clip, 36)), [0]);
}

#[test]
fn notes_off_the_grid_are_not_repeated_or_moved() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    let beside = 4 * S + 100;
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": beside, "length_ticks": 30})).unwrap();
    row(&mut e, clip, json!({"length": 3}));
    let mut expected = every_third();
    expected.push(beside);
    expected.sort_unstable();
    assert_eq!(starts(&mut e, clip, 36), expected);
}

#[test]
fn a_row_is_one_undo_step_and_reset_keeps_the_notes() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(starts(&mut e, clip, 36), [0]);
    assert!(read_row(&mut e, clip, 36)["length"].is_null());
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(starts(&mut e, clip, 36), every_third());
    row(&mut e, clip, json!({"reset": true}));
    assert!(read_row(&mut e, clip, 36)["length"].is_null());
    assert_eq!(starts(&mut e, clip, 36), every_third());
}

#[test]
fn a_row_survives_saving_and_loading() {
    let (e, clip) = three_step_row();
    let session: soundcraft_model::Session = serde_json::from_str(&serde_json::to_string(e.session()).unwrap()).unwrap();
    let mut loaded = Engine::default();
    *loaded.session_mut() = session;
    assert_eq!(read_row(&mut loaded, clip, 36)["length"], 3);
}

fn clip_ids(e: &Engine) -> Vec<(u64, i64)> {
    let mut ids: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| (c.id.0, c.start)).collect();
    ids.sort_by_key(|(_, start)| *start);
    ids
}

#[test]
fn whole_copies_keep_a_row_and_pieces_from_mid_clip_do_not() {
    let (whole, first, last) =
        (json!({"start": 0, "end": CLIP_LEN}), json!({"start": 0, "end": CLIP_LEN / 2}), json!({"start": CLIP_LEN / 2, "end": CLIP_LEN}));
    for (how, params, range, rows) in [
        ("edit.duplicate", json!({}), &whole, [true, true].as_slice()),
        ("edit.duplicate", json!({}), &first, &[true, true]),
        // The copy lands inside the clip: what is left behind it starts mid-clip.
        ("edit.duplicate", json!({}), &json!({"start": 0, "end": CLIP_LEN / 4}), &[true, true, false]),
        ("edit.duplicate", json!({}), &last, &[true, false]),
        ("edit.repeat", json!({"count": 1}), &whole, &[true, true]),
        ("edit.separate", json!({"at": CLIP_LEN / 2}), &whole, &[true, false]),
        ("track.duplicate", json!({}), &whole, &[true, true]),
        ("track.extract_midi", json!({}), &whole, &[true, true]),
    ] {
        let (mut e, clip) = three_step_row();
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.select", range).unwrap();
        e.execute(how, &params).unwrap_or_else(|err| panic!("{how} {range}: {err}"));
        let mut kept = Vec::new();
        for (id, _) in clip_ids(&e) {
            kept.push(!read_row(&mut e, id, 36)["length"].is_null());
        }
        assert_eq!(kept, rows, "{how} {range}, by start");
    }
}

#[test]
fn a_pasted_piece_from_mid_clip_is_an_ordinary_row() {
    for (from, kept) in [(0, true), (CLIP_LEN / 2, false)] {
        let (mut e, clip) = three_step_row();
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.select", &json!({"start": from, "end": CLIP_LEN})).unwrap();
        e.execute("edit.copy", &json!({})).unwrap();
        e.execute("edit.select", &json!({"start": 2 * CLIP_LEN, "end": 2 * CLIP_LEN})).unwrap();
        e.execute("edit.paste", &json!({})).unwrap();
        let (pasted, _) = *clip_ids(&e).last().unwrap();
        assert_ne!(pasted, clip);
        assert_eq!(!read_row(&mut e, pasted, 36)["length"].is_null(), kept, "copied from {from}");
    }
}

#[test]
fn a_clip_trimmed_at_the_front_has_ordinary_rows_and_one_trimmed_at_the_end_keeps_them() {
    for (params, kept) in [(json!({"start": CLIP_LEN / 4}), false), (json!({"end": CLIP_LEN / 2}), true)] {
        let (mut e, clip) = three_step_row();
        let mut p = params.clone();
        p["clip"] = json!(clip);
        e.execute("edit.trim_clip", &p).unwrap();
        assert_eq!(!read_row(&mut e, clip, 36)["length"].is_null(), kept, "{params}");
    }
    for command in ["edit.trim_start_to_insertion", "edit.trim_to_selection"] {
        let (mut e, clip) = three_step_row();
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.select", &json!({"start": CLIP_LEN / 4, "end": CLIP_LEN / 4 * 3})).unwrap();
        e.execute(command, &json!({})).unwrap();
        assert!(read_row(&mut e, clip, 36)["length"].is_null(), "{command}");
    }
}

#[test]
fn swing_moves_rows_of_sixteenths_and_leaves_triplets() {
    let (mut e, clip) = three_step_row();
    set(&mut e, clip, 36, 1, true);
    e.execute("midi.step_row", &json!({"clip": clip, "pitch": 38, "length": 3, "step_size": "1/8T"})).unwrap();
    set(&mut e, clip, 38, 1, true);
    let (straight, triplets) = (starts(&mut e, clip, 36), starts(&mut e, clip, 38));
    swing(&mut e, clip, 100);
    assert_ne!(starts(&mut e, clip, 36), straight);
    assert_eq!(starts(&mut e, clip, 38), triplets);
    let swung = starts(&mut e, clip, 36);
    set(&mut e, clip, 36, 1, false);
    set(&mut e, clip, 36, 1, true);
    assert_eq!(starts(&mut e, clip, 36), swung, "a step set later lands where the swing puts it");
}

#[test]
fn fill_and_randomize_stay_within_the_rows_pattern() {
    let (mut e, clip) = three_step_row();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 3, "rotation": 1})).unwrap();
    assert_eq!(starts(&mut e, clip, 36), (0..5).map(|i| (3 * i + 1) * S).collect::<Vec<_>>());
    for seed in 0..5 {
        e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36], "seed": seed})).unwrap();
        let steps: Vec<(i64, Value)> = notes(&mut e, clip).iter().map(|n| (n["start"].as_i64().unwrap() / S, n["velocity"].clone())).collect();
        for (step, velocity) in &steps {
            let repeats = (step % 3..16).step_by(3);
            assert!(repeats.into_iter().all(|r| steps.contains(&(r, velocity.clone()))), "seed {seed}: {steps:?}");
        }
    }
}

#[test]
fn a_row_refuses_what_it_cannot_hold() {
    let (mut e, clip) = three_step_row();
    for bad in [
        json!({}),
        json!({"length": 0}),
        json!({"length": 17}),
        json!({"length": 2.5}),
        json!({"step_size": "1/3"}),
        json!({"step_size": "1/16TT"}),
        json!({"reset": "yes"}),
    ] {
        let mut p = json!({"clip": clip, "pitch": 36});
        p.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        assert!(e.execute("midi.step_row", &p).is_err(), "{bad}");
    }
    assert_eq!(starts(&mut e, clip, 36), every_third());
}

#[test]
fn a_damaged_row_setting_reads_as_an_ordinary_row() {
    for (name, value) in [("length", 0.0), ("length", -3.0), ("length", 1e300), ("length", f64::NAN), ("size", 0.0), ("size", 7.0)] {
        let (mut e, clip) = three_step_row();
        e.session_mut().edit.values.insert(format!("midi.step_row.{clip}.36.{name}"), value);
        assert!(read_row(&mut e, clip, 36)["length"].is_null(), "{name} {value}");
        set(&mut e, clip, 36, 1, true);
        assert_eq!(starts(&mut e, clip, 36).len(), 7, "{name} {value}: only the one step is set");
    }
}

#[test]
fn a_range_copied_to_another_playlist_keeps_a_row_only_from_the_clips_start() {
    for (from, kept) in [(0, true), (CLIP_LEN / 2, false)] {
        let (mut e, clip) = three_step_row();
        let track = e.session().tracks.iter().find(|t| !t.clips().is_empty()).unwrap().id.0;
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.copy_to_new_playlist", &json!({"tracks": [track], "start": from, "end": CLIP_LEN})).unwrap();
        let copy = e.session().all_clips().map(|c| c.id.0).find(|id| *id != clip).unwrap();
        let prefix = format!("midi.step_row.{copy}.");
        assert_eq!(e.session().edit.values.keys().any(|k| k.starts_with(&prefix)), kept, "copied from {from}");
    }
}

fn trim(e: &mut Engine, clip: u64, edge: &str, at: i64) {
    let mut p = json!({"clip": clip});
    p[edge] = json!(at);
    e.execute("edit.trim_clip", &p).unwrap();
}

#[test]
fn a_new_length_or_width_keeps_the_step_numbers_in_a_clip_off_the_beat() {
    for change in [json!({"step_size": "1/8"}), json!({"length": 4}), json!({"length": 2})] {
        let (mut e, clip) = fixture_at(48_000, CLIP_LEN);
        row(&mut e, clip, json!({"length": 3}));
        set(&mut e, clip, 36, 0, true);
        row(&mut e, clip, change.clone());
        assert_eq!(cells(&read_row(&mut e, clip, 36)), [0], "{change}");
    }
}

#[test]
fn a_row_of_a_moved_clip_leaves_nothing_of_its_old_pattern() {
    let (mut e, clip) = three_step_row();
    // 100 ticks later.
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = 2_500;
    row(&mut e, clip, json!({"length": 4}));
    let expected: Vec<i64> = (0..16).filter(|s| s % 4 == 0 || s % 4 == 3).map(|s| s * S).collect();
    assert_eq!(starts(&mut e, clip, 36), expected);
}

#[test]
fn changes_to_a_row_reach_the_notes_a_trimmed_end_hides() {
    for change in ["step_set", "step_fill", "step_randomize", "step_row"] {
        let (mut e, clip) = three_step_row();
        trim(&mut e, clip, "end", CLIP_LEN / 2);
        match change {
            "step_set" => {
                set(&mut e, clip, 36, 0, false);
            }
            "step_row" => {
                set(&mut e, clip, 36, 1, true);
                row(&mut e, clip, json!({"length": 2}));
                set(&mut e, clip, 36, 0, false);
                set(&mut e, clip, 36, 1, false);
            }
            _ => {
                let p = json!({"clip": clip, "pitch": 36, "pitches": [36], "pulses": 0, "density": 0});
                e.execute(&format!("midi.{change}"), &p).unwrap();
            }
        }
        trim(&mut e, clip, "end", CLIP_LEN);
        assert_eq!(starts(&mut e, clip, 36), Vec::<i64>::new(), "{change}");
    }
}

#[test]
fn a_step_set_in_a_trimmed_row_is_in_the_hidden_repeats_too() {
    let (mut e, clip) = three_step_row();
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    set(&mut e, clip, 36, 1, true);
    trim(&mut e, clip, "end", CLIP_LEN);
    // Up to where the hidden repeats went: the last one at step 15.
    assert_eq!(starts(&mut e, clip, 36), (0..16).filter(|s| s % 3 != 2).map(|s| s * S).collect::<Vec<_>>());
}

#[test]
fn a_new_width_that_drops_steps_of_the_row_is_refused() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 12}));
    set(&mut e, clip, 36, 11, true);
    let before = e.session().clone();
    let err = e.execute("midi.step_row", &json!({"clip": clip, "pitch": 36, "step_size": "1/8"})).unwrap_err().to_string();
    assert!(err.contains("length"), "{err}");
    assert_eq!(*e.session(), before);
    row(&mut e, clip, json!({"step_size": "1/8", "length": 8}));
}

#[test]
fn a_clip_too_short_for_a_sixteenth_still_reads_its_rows() {
    let (mut e, clip) = fixture_at(0, 2_500);
    row(&mut e, clip, json!({"step_size": "1/32", "length": 1}));
    set(&mut e, clip, 36, 0, true);
    assert_eq!(cells(&read_row(&mut e, clip, 36)), [0]);
    e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36], "density": 0})).unwrap();
    assert_eq!(cells(&read_row(&mut e, clip, 36)), Vec::<i64>::new());
}

#[test]
fn steps_that_a_trimmed_end_hides_are_not_turned_on() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 12}));
    set(&mut e, clip, 36, 10, true);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    assert!(e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 9, "on": true})).is_err());
    e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36], "density": 100})).unwrap();
    trim(&mut e, clip, "end", CLIP_LEN);
    let expected: Vec<i64> = (0..8).chain([10]).map(|s| s * S).collect();
    assert_eq!(starts(&mut e, clip, 36), expected);
}

#[test]
fn a_length_for_an_ordinary_row_leaves_what_a_trimmed_end_hides() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    set(&mut e, clip, 36, 13, true);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    row(&mut e, clip, json!({"length": 3}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert_eq!(starts(&mut e, clip, 36), [0, 3 * S, 6 * S, 13 * S]);
}

#[test]
fn a_piece_that_a_merging_paste_puts_after_a_muted_clip_has_ordinary_rows() {
    let (mut e, clip) = three_step_row();
    let track = e.session().tracks.iter().find(|t| !t.clips().is_empty()).unwrap().id.0;
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("edit.copy", &json!({})).unwrap();
    let muted = e.execute("midi.new_clip", &json!({"track": track, "start": 2 * CLIP_LEN, "length": CLIP_LEN / 2})).unwrap()["clip"].as_u64();
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(muted.unwrap())).unwrap().muted = true;
    e.execute("edit.paste_merge_midi", &json!({"tracks": [track], "at": 2 * CLIP_LEN})).unwrap();
    let (piece, start) = *clip_ids(&e).last().unwrap();
    assert_eq!(start, 2 * CLIP_LEN + CLIP_LEN / 2, "{:?}", clip_ids(&e));
    assert!(read_row(&mut e, piece, 36)["length"].is_null());
}

#[test]
fn a_damaged_length_draws_no_more_than_the_clip_has_steps() {
    let drawn = |length: f64| {
        let (mut e, clip) = three_step_row();
        row(&mut e, clip, json!({"length": 16}));
        e.session_mut().edit.values.insert(format!("midi.step_row.{clip}.36.length"), length);
        e.execute("midi.step_randomize", &json!({"clip": clip, "pitches": [36, 38], "seed": 1})).unwrap();
        starts(&mut e, clip, 38)
    };
    assert_eq!(drawn(100_000.0), drawn(16.0));
}

#[test]
fn a_block_trim_and_a_paste_that_extends_a_clip_make_its_rows_ordinary() {
    let (mut e, clip) = three_step_row();
    let folder = e.execute("track.new", &json!({"kind": "folder", "name": "F"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.move", &json!({"track": "Steps", "to": 0, "folder": "F"})).unwrap();
    e.execute("edit.trim_block", &json!({"track": folder, "at": 10_000, "start": CLIP_LEN / 4})).unwrap();
    assert!(read_row(&mut e, clip, 36)["length"].is_null(), "block trim");

    let (mut e, clip) = fixture_at(48_000, 48_000);
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("edit.select", &json!({"start": 48_000, "end": 96_000})).unwrap();
    e.execute("edit.copy", &json!({})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"at": 24_000})).unwrap();
    assert_eq!(clip_ids(&e), [(clip, 24_000)], "the paste pulled the start out");
    assert!(read_row(&mut e, clip, 36)["length"].is_null(), "paste merge");
}

#[test]
fn a_range_promoted_from_a_playlist_keeps_a_row_only_from_the_clips_start() {
    for (from, kept) in [(0, true), (CLIP_LEN / 2, false)] {
        let (mut e, clip) = three_step_row();
        let track = e.session().tracks.iter().find(|t| !t.clips().is_empty()).unwrap().id.0;
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        e.execute("edit.copy_to_new_playlist", &json!({"tracks": [track], "start": 0, "end": CLIP_LEN})).unwrap();
        let t = e.session().tracks.iter().find(|t| t.id.0 == track).unwrap();
        // The copy's playlist is the active one now: take the range from the other.
        let playlist = (0..t.playlists.len()).find(|i| *i != t.active_playlist).unwrap();
        e.execute("track.playlist_promote", &json!({"track": track, "playlist": playlist, "start": from, "end": CLIP_LEN})).unwrap();
        let (promoted, _) = *clip_ids(&e).iter().find(|(_, start)| *start == from).unwrap();
        assert_eq!(!read_row(&mut e, promoted, 36)["length"].is_null(), kept, "promoted from {from}");
    }
}

/// Two notes of a key that start together or one within the other: what was played on the longer one after the other ended
/// goes along.
#[test]
fn swing_moves_the_pressure_of_a_note_that_outlasts_another_on_its_key() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    for (long, short, tick) in [((1, 240), (1, 120), 370), ((1, 960), (3, 120), 900)] {
        let (mut e, clip) = fixture();
        let id = soundcraft_model::ClipId(clip);
        let note = |(step, length)| Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start: step * SIXTEENTH, length };
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
            sequence.notes = vec![note(long), note(short)];
            sequence.ctrls = vec![CtrlEvent { tick, channel: 0, kind: CtrlKind::PolyPressure(36), value: 90 }];
        }
        swing(&mut e, clip, 100);
        let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
            panic!("a MIDI clip")
        };
        assert_eq!(sequence.ctrls[0].tick, tick + SIXTEENTH / 3);
    }
}

/// Moved by a sixteenth, the clip has its swung notes on the beat.
#[test]
fn swing_still_takes_hold_of_the_notes_of_a_clip_that_was_moved() {
    let (mut e, clip) = fixture();
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
    let straight = notes(&mut e, clip);
    swing(&mut e, clip, 100);
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = 6_000;
    swing(&mut e, clip, 0);
    assert_eq!(notes(&mut e, clip), straight);
}
