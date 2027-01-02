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
fn swing_still_goes_back_after_a_swung_note_is_scaled_in_length_where_it_starts() {
    for cmd in ["event.double_length", "event.halve_length"] {
        let (mut e, clip) = fixture();
        e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
        swing(&mut e, clip, 60);
        assert_ne!(starts(&mut e, clip, 36)[1], SIXTEENTH, "the off-beat note is late");
        // A lone selected note keeps its start with these, and only its length changes.
        e.execute(cmd, &json!({"clip": clip, "indices": [1]})).unwrap();
        swing(&mut e, clip, 0);
        assert_eq!(starts(&mut e, clip, 36)[1], SIXTEENTH, "{cmd}: the swung note goes back to its step");
    }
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

/// Aftertouch goes along with a note that moves whole and keeps its time on one that keeps its end, so it is back in place
/// without swing, and in order with the rest at any amount.
#[test]
fn swing_keeps_the_pressure_of_a_note() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    let key = CtrlKind::PolyPressure(36);
    let note = |start, length| Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let (kept, whole) = (note(SIXTEENTH, SIXTEENTH), note(SIXTEENTH, 150));
    // The notes, the events, and where the events are at 100 %.
    let cases = [
        (vec![kept], vec![(260, key, 90), (470, key, 20), (480, key, 0)], vec![(260, key, 90), (470, key, 20), (480, key, 0)]),
        // The next step follows at once on the same key.
        (vec![kept, note(480, 240)], vec![(350, key, 90), (410, key, 20)], vec![(350, key, 90), (410, key, 20)]),
        // A longer note goes on after a shorter one on its key.
        (vec![note(240, 960), note(720, 120)], vec![(900, key, 90)], vec![(900, key, 90)]),
        // The note moves whole, past another controller; its early release goes along.
        (
            vec![whole],
            vec![(250, key, 90), (280, CtrlKind::Cc(1), 5), (310, key, 0), (330, key, 80)],
            vec![(280, CtrlKind::Cc(1), 5), (330, key, 90), (390, key, 0), (410, key, 80)],
        ),
    ];
    for (notes, played, swung) in cases {
        let (mut e, clip) = fixture();
        let id = soundcraft_model::ClipId(clip);
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
            sequence.notes = notes;
            sequence.ctrls = played.iter().map(|&(tick, kind, value)| CtrlEvent { tick, channel: 0, kind, value }).collect();
        }
        for (amount, expected) in [(100, &swung), (0, &played), (100, &swung), (50, &vec![]), (0, &played)] {
            swing(&mut e, clip, amount);
            let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
                panic!("a MIDI clip")
            };
            let ctrls: Vec<_> = sequence.ctrls.iter().map(|c| (c.tick, c.kind, c.value)).collect();
            assert!(ctrls.is_sorted_by_key(|c| c.0), "{ctrls:?} at {amount} %");
            if amount != 50 {
                assert_eq!(&ctrls, expected, "at {amount} %");
            }
        }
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

/// Moved a little off the grid, either way, the clip still swings its swung notes, by the new amount.
#[test]
fn the_swing_of_a_clip_moved_off_the_grid_can_be_changed() {
    // 475 samples are 19 ticks.
    for (from, to) in [(0, 475), (12_000, 11_525)] {
        let (mut e, clip) = fixture_at(from, 48_000);
        e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap();
        let straight = notes(&mut e, clip);
        swing(&mut e, clip, 100);
        let swung = notes(&mut e, clip);
        swing(&mut e, clip, 50);
        let half = notes(&mut e, clip);
        e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = to;
        swing(&mut e, clip, 100);
        assert_eq!(notes(&mut e, clip), swung, "moved to {to}");
        swing(&mut e, clip, 50);
        assert_eq!(notes(&mut e, clip), half, "moved to {to}");
        swing(&mut e, clip, 0);
        assert_eq!(notes(&mut e, clip), straight, "moved to {to}");
    }
}

/// Moved by a sixteenth, the clip keeps its swung thirty-seconds as steps of their own, also where the next line is nearer.
#[test]
fn swung_thirty_seconds_stay_their_own_steps_after_a_move_by_a_sixteenth() {
    let (mut e, clip) = fixture();
    let grid = |e: &mut Engine| {
        let g = e.execute("midi.step_grid", &json!({"clip": clip, "grid": "1/32"})).unwrap();
        g["rows"][0]["steps"].as_array().unwrap().iter().map(|s| s["step"].as_i64().unwrap()).collect::<Vec<_>>()
    };
    e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1, "grid": "1/32"})).unwrap();
    swing(&mut e, clip, 100);
    let all = grid(&mut e);
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = 6_000;
    assert_eq!(grid(&mut e), all, "no two notes share a step");
    let r = e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 3, "on": false, "grid": "1/32"})).unwrap();
    assert_eq!(r["removed"], 1, "a step clears one note");
}

/// A clip too short for a sixteenth can still hold the delayed start of a note.
#[test]
fn swing_works_in_a_clip_too_short_for_a_sixteenth() {
    // 2 500 samples are 100 ticks, from the off-beat at tick 240.
    let (mut e, clip) = fixture_at(6_000, 2_500);
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": 0, "length_ticks": 30})).unwrap();
    swing(&mut e, clip, 100);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH / 3]);
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 36), [0]);
    assert!(e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 0, "on": true})).is_err(), "a step still needs room");
}

/// A note that keeps its end starts later with the swing, which leaves aftertouch played on it in the gap before it. That is
/// still the note's when the swing goes back, also where another note of the key overlaps it.
#[test]
fn swinging_back_gives_the_aftertouch_before_a_shortened_note_back_to_it() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    let key = CtrlKind::PolyPressure(36);
    let note = |start, length| Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let cases = [
        (87, vec![note(240, 60), note(720, 120)], vec![(244, 70), (300, 0), (758, 60), (840, 0)]),
        (100, vec![note(240, 700), note(720, 240)], vec![(750, 60)]),
    ];
    for (amount, notes, played) in cases {
        let (mut e, clip) = fixture();
        let id = soundcraft_model::ClipId(clip);
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
            sequence.notes = notes;
            sequence.ctrls = played.iter().map(|&(tick, value)| CtrlEvent { tick, channel: 0, kind: key, value }).collect();
        }
        swing(&mut e, clip, amount);
        swing(&mut e, clip, 0);
        let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
            panic!("a MIDI clip")
        };
        let ctrls: Vec<(i64, i32)> = sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
        assert_eq!(ctrls, played, "at {amount} %");
    }
}

/// Part 13: a note placed by hand exactly one swing delay after a sixteenth (on-beat or off-beat) is left alone.
#[test]
fn swing_preserves_hand_placed_notes_at_the_swing_delay() {
    let (mut e, clip) = fixture();
    // 75 % swing is 60 ticks.
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 40, "start_ticks": 60, "length_ticks": 30})).unwrap();
    set(&mut e, clip, 36, 1, true);
    swing(&mut e, clip, 75);
    assert_eq!(starts(&mut e, clip, 40), [60]);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH + 60]);
    // A hand-placed note at an off-beat plus the present swing delay also stays.
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 42, "start_ticks": 3 * SIXTEENTH + 60, "length_ticks": 30})).unwrap();
    swing(&mut e, clip, 75);
    assert_eq!(starts(&mut e, clip, 40), [60]);
    assert_eq!(starts(&mut e, clip, 42), [3 * SIXTEENTH + 60]);
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 40), [60]);
    assert_eq!(starts(&mut e, clip, 42), [3 * SIXTEENTH + 60]);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH]);
}

/// Part 13: steps added via step_set while swung are still straightened when swing returns to 0.
#[test]
fn step_set_off_beat_while_swung_straightens_back_to_zero() {
    let (mut e, clip) = fixture();
    swing(&mut e, clip, 75);
    set(&mut e, clip, 36, 1, true);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH + 60]);
    swing(&mut e, clip, 0);
    assert_eq!(
        notes(&mut e, clip),
        vec![json!({"pitch": 36, "start": SIXTEENTH, "length": SIXTEENTH, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
}

/// Part 16: a short note that kept its length keeps its original duration even if its swung end lands on a 1/32 line.
#[test]
fn resetting_swing_preserves_length_of_short_swung_notes() {
    let (mut e, clip) = fixture();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": SIXTEENTH, "length_ticks": 40})).unwrap();
    swing(&mut e, clip, 100);
    assert_eq!(
        notes(&mut e, clip),
        vec![json!({"pitch": 36, "start": SIXTEENTH + 80, "length": 40, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
    swing(&mut e, clip, 50);
    assert_eq!(
        notes(&mut e, clip),
        vec![json!({"pitch": 36, "start": SIXTEENTH + 40, "length": 40, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
    swing(&mut e, clip, 0);
    assert_eq!(
        notes(&mut e, clip),
        vec![json!({"pitch": 36, "start": SIXTEENTH, "length": 40, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
}

/// Part 14: aftertouch ownership and timing survive swing round-trips, including when a wholly moved note carries pressure
/// into the gap before the next swung note, or when a single note's swung end lands on a 1/32 line.
#[test]
fn swing_round_trips_aftertouch_for_overlapping_gap_and_short_notes() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    let key = CtrlKind::PolyPressure(36);
    let note = |start, length| Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let cases = [
        // Wholly moved note carrying aftertouch into the gap before the next swung note (t74891 regression).
        (100, vec![note(240, 430), note(720, 240)], vec![(650, 60)], vec![(730, 60)]),
        // Overlapping twin: pressure on the first note moving to tick 750.
        (100, vec![note(240, 700), note(720, 240)], vec![(670, 60)], vec![(750, 60)]),
        // Overlapping twin: pressure on the second note staying at tick 750.
        (100, vec![note(240, 700), note(720, 240)], vec![(750, 60)], vec![(750, 60)]),
        // Single note whose swung end lands on a 1/32 line (review 6532111971).
        (100, vec![note(240, 160)], vec![(260, 60)], vec![(340, 60)]),
        // Two short notes in a row (sanderdewijs case) through an intermediate amount.
        (87, vec![note(240, 60), note(720, 120)], vec![(244, 70), (300, 0), (758, 60), (840, 0)], vec![(314, 70), (370, 0), (758, 60), (840, 0)]),
    ];
    for (amount, initial_notes, played, swung) in cases {
        let (mut e, clip) = fixture();
        let id = soundcraft_model::ClipId(clip);
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
            sequence.notes = initial_notes.clone();
            sequence.ctrls = played.iter().map(|&(tick, value)| CtrlEvent { tick, channel: 0, kind: key, value }).collect();
        }
        swing(&mut e, clip, amount);
        let mid: Vec<(i64, i32)> = match e.session().find_clip(id).map(|(_, c)| &c.content) {
            Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect(),
            _ => panic!("a MIDI clip"),
        };
        assert_eq!(mid, swung, "swung at {amount} %");
        swing(&mut e, clip, 50);
        swing(&mut e, clip, 0);
        let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
            panic!("a MIDI clip")
        };
        let ctrls: Vec<(i64, i32)> = sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect();
        assert_eq!(sequence.notes, initial_notes, "notes restored from {amount} %");
        assert_eq!(ctrls, played, "ctrls restored from {amount} %");
    }
}

/// Split pieces of a swung clip keep rebased provenance so resetting swing restores a short note's length in the right half.
#[test]
fn separated_swung_clip_preserves_short_note_length_on_reset() {
    let (mut e, clip) = fixture();
    // Split halfway through the clip (beat 3) and place a short off-beat note in the second half.
    let half = CLIP_LEN / 2;
    let half_ticks = e.session().tempo.samples_to_ticks(half, e.session().sample_rate);
    let note_start = half_ticks + SIXTEENTH;
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": note_start, "length_ticks": 40})).unwrap();
    swing(&mut e, clip, 100);
    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("edit.separate", &json!({"at": half})).unwrap();
    let right = e.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.start == half).unwrap().id.0;
    assert_eq!(
        notes(&mut e, right),
        vec![json!({"pitch": 36, "start": SIXTEENTH + 80, "length": 40, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
    swing(&mut e, right, 0);
    assert_eq!(
        notes(&mut e, right),
        vec![json!({"pitch": 36, "start": SIXTEENTH, "length": 40, "velocity": 100, "channel": 0, "release_velocity": 64})]
    );
}

/// The notes of a clip as (pitch, start, length).
fn note_list(e: &mut Engine, clip: u64) -> Vec<(i64, i64, i64)> {
    notes(e, clip).iter().map(|n| (n["pitch"].as_i64().unwrap(), n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap())).collect()
}

/// A swung step with a note on pitch 36, and one with a note a step later.
fn swung_two() -> (Engine, u64) {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    set(&mut e, clip, 36, 3, true);
    swing(&mut e, clip, 100);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH + 80, 3 * SIXTEENTH + 80]);
    (e, clip)
}

/// Edits that change a swung note's pitch or length leave it a swung note: setting the swing back straightens it, and a
/// length given by hand is kept.
#[test]
fn swung_notes_stay_swung_after_a_transpose_or_a_note_edit() {
    let (mut e, clip) = swung_two();
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 1})).unwrap();
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 1, "length_ticks": 100})).unwrap();
    swing(&mut e, clip, 50);
    assert_eq!(note_list(&mut e, clip), [(37, SIXTEENTH + 40, SIXTEENTH - 40), (37, 3 * SIXTEENTH + 40, 100)]);
    swing(&mut e, clip, 0);
    assert_eq!(note_list(&mut e, clip), [(37, SIXTEENTH, SIXTEENTH), (37, 3 * SIXTEENTH, 100)]);
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "pitch": 40})).unwrap();
    swing(&mut e, clip, 100);
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "pitch": 41})).unwrap();
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 41), [SIXTEENTH]);
}

/// Every other command that changes a swung note's pitch or length in place leaves it a swung note as well.
#[test]
fn swung_notes_stay_swung_through_the_other_note_commands() {
    // Each edit, and the pitch and length the first note has once the swing is back at 0.
    let first = json!([0]);
    for (command, mut params, pitch, length) in [
        ("midi.notes_move", json!({"indices": first, "semitones": 1}), 37, SIXTEENTH),
        ("midi.notes_set", json!({"indices": first, "pitch": 40}), 40, SIXTEENTH),
        ("midi.notes_set", json!({"indices": first, "length_ticks": 100}), 36, 100),
        ("event.change_duration", json!({"set": 100}), 36, 100),
        // The first note starts at 320: each of these cuts it at 400.
        ("midi.notes_split", json!({"indices": first, "at_ticks": 400}), 36, 80),
        ("midi.range_delete", json!({"start_ticks": 400, "end_ticks": 420}), 36, 80),
        ("midi.range_insert", json!({"at_ticks": 400, "length_ticks": 20}), 36, 80),
    ] {
        let (mut e, clip) = swung_two();
        params["clip"] = json!(clip);
        params["clips"] = json!([clip]);
        e.execute(command, &params).unwrap();
        swing(&mut e, clip, 0);
        assert_eq!(note_list(&mut e, clip).first(), Some(&(pitch, SIXTEENTH, length)), "{command} {params}");
    }
}

/// Humanized lengths leave the notes swung ones.
#[test]
fn swung_notes_stay_swung_after_humanizing_their_lengths() {
    let (mut e, clip) = swung_two();
    e.execute("event.humanize", &json!({"clips": [clip], "duration": 50, "seed": 1})).unwrap();
    // The second note ends with the clip and got no longer, so only the first has a new length.
    let (_, start, length) = note_list(&mut e, clip)[0];
    assert!(start == SIXTEENTH + 80 && length != SIXTEENTH - 80, "{start} {length}");
    swing(&mut e, clip, 0);
    assert_eq!(note_list(&mut e, clip), [(36, SIXTEENTH, length), (36, 3 * SIXTEENTH, SIXTEENTH)]);
}

/// Aftertouch follows its note through steps with the arrow keys, also after one that changed the order of the events.
#[test]
fn swung_aftertouch_goes_back_after_steps_of_a_move() {
    let (mut e, clip) = fixture();
    put(&mut e, clip, &[(36, 240, 150), (50, 600, 100)], &[(36, 260, 60), (50, 610, 70)]);
    swing(&mut e, clip, 100);
    // The note on 50 goes before the one on 36 in time, and then up a key.
    for (ticks, semitones) in [(-480, 0), (0, 1)] {
        let index = notes(&mut e, clip).iter().position(|n| n["pitch"] == 50).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [index], "ticks": ticks, "semitones": semitones})).unwrap();
    }
    let index = notes(&mut e, clip).iter().position(|n| n["pitch"] == 36).unwrap();
    e.execute("midi.notes_move", &json!({"clip": clip, "indices": [index], "semitones": 2})).unwrap();
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 38), [SIXTEENTH]);
    assert!(pressure(&e, clip).contains(&(260, 60)), "{:?}", pressure(&e, clip));
}

/// A note drawn by hand where a swung one was deleted or moved away has no part in its history: it stays.
#[test]
fn a_note_drawn_where_a_swung_one_was_stays() {
    for (command, mut params) in [
        ("midi.note_delete", json!({"indices": [0]})),
        ("midi.notes_move", json!({"indices": [0], "ticks": 1000})),
        ("event.quantize", json!({"grid": "1/4"})),
    ] {
        let (mut e, clip) = swung_two();
        params["clip"] = json!(clip);
        params["clips"] = json!([clip]);
        e.execute(command, &params).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": SIXTEENTH + 80, "length_ticks": SIXTEENTH - 80})).unwrap();
        swing(&mut e, clip, 0);
        assert!(starts(&mut e, clip, 36).contains(&(SIXTEENTH + 80)), "{command}");
    }
}

/// A note that a hand edit moved is placed by hand: it stays when the swing is set again.
#[test]
fn a_swung_note_moved_by_hand_stays_where_it_was_put() {
    let (mut e, clip) = swung_two();
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": SIXTEENTH + 90})).unwrap();
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH + 90, 3 * SIXTEENTH]);
}

/// Aftertouch that goes to another key with its note goes back with it.
#[test]
fn swung_aftertouch_goes_back_after_a_transpose() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    let (mut e, clip) = fixture();
    let id = soundcraft_model::ClipId(clip);
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        sequence.notes = vec![Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start: 240, length: 150 }];
        sequence.ctrls = vec![CtrlEvent { tick: 260, channel: 0, kind: CtrlKind::PolyPressure(36), value: 60 }];
    }
    swing(&mut e, clip, 100);
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 2})).unwrap();
    swing(&mut e, clip, 0);
    let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else { panic!("a MIDI clip") };
    let ctrls: Vec<_> = sequence.ctrls.iter().map(|c| (c.tick, c.kind)).collect();
    assert_eq!(ctrls, [(260, CtrlKind::PolyPressure(38))]);
}

/// A start trim counts the ticks from the new start, and so does the state of the swing.
#[test]
fn swung_notes_stay_swung_after_a_start_trim() {
    // A cut of two sixteenths takes the first note off; one of a sixteenth keeps both, the first at the new start.
    for (cut, swung, straight) in [(2 * SIXTEENTH, vec![320], vec![240]), (SIXTEENTH, vec![80, 560], vec![0, 480])] {
        let (mut e, clip) = swung_two();
        e.execute("edit.trim_clip", &json!({"clip": clip, "start": cut * 25})).unwrap();
        assert_eq!(starts(&mut e, clip, 36), swung, "cut by {cut} ticks");
        swing(&mut e, clip, 0);
        assert_eq!(starts(&mut e, clip, 36), straight, "cut by {cut} ticks");
    }
}

/// So does the cut that Delete Fades makes at the start of a crossfade's later clip.
#[test]
fn swung_notes_stay_swung_after_delete_fades() {
    for (cut, swung, straight) in [(2 * SIXTEENTH, vec![320], vec![240]), (SIXTEENTH, vec![80, 560], vec![0, 480])] {
        let (mut e, clip) = swung_two();
        let s = e.session_mut();
        let track = s.tracks[0].id;
        // An earlier clip reaches twice as far into this one as it gives up.
        s.find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = CLIP_LEN;
        let before = s.new_clip_id();
        let earlier = soundcraft_model::Clip::midi(before, "before", CLIP_LEN - 2 * cut * 25, 4 * cut * 25, Default::default());
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.insert(0, earlier);
        e.execute("edit.fades_delete", &json!({"tracks": [track], "start": 0, "end": 3 * CLIP_LEN})).unwrap();
        assert_eq!(starts(&mut e, clip, 36), swung, "cut by {cut} ticks");
        swing(&mut e, clip, 0);
        assert_eq!(starts(&mut e, clip, 36), straight, "cut by {cut} ticks");
    }
}

/// A copy of part of a swung clip has its swing state counted from where the part begins.
#[test]
fn a_copy_of_the_end_of_a_swung_clip_stays_swung() {
    let (mut e, clip) = swung_two();
    let t = e.session().tracks[0].id.0;
    // Two sixteenths in: the bar's second half, 25 samples to a tick.
    e.execute("edit.copy", &json!({"tracks": [t], "start": 2 * SIXTEENTH * 25, "end": CLIP_LEN})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [t], "at": CLIP_LEN})).unwrap();
    let copy = e.session().tracks[0].clips().iter().map(|c| c.id.0).find(|id| *id != clip).unwrap();
    assert_eq!(starts(&mut e, copy, 36), [SIXTEENTH + 80]);
    swing(&mut e, copy, 0);
    assert_eq!(starts(&mut e, copy, 36), [SIXTEENTH]);
}

/// The notes of part 14's example, which never overlap: the first goes whole and the second keeps its end. The aftertouch
/// that the first one carried goes back with it.
#[test]
fn swing_gives_back_the_aftertouch_of_a_note_beside_one_that_keeps_its_end() {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    let key = CtrlKind::PolyPressure(36);
    let (mut e, clip) = fixture();
    let id = soundcraft_model::ClipId(clip);
    let note = |start, length| Note { pitch: 36, velocity: 100, release_velocity: 64, channel: 0, start, length };
    let played = [(680, 60), (690, 0)];
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        sequence.notes = vec![note(240, 450), note(720, 240)];
        sequence.ctrls = played.iter().map(|&(tick, value)| CtrlEvent { tick, channel: 0, kind: key, value }).collect();
    }
    swing(&mut e, clip, 100);
    swing(&mut e, clip, 0);
    let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else { panic!("a MIDI clip") };
    assert_eq!(sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(), played);
}

/// Setting the same swing again leaves a note placed by hand exactly one delay after a beat where it is.
#[test]
fn the_same_swing_again_leaves_a_hand_placed_note_at_the_swing_delay() {
    let (mut e, clip) = fixture();
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 40, "start_ticks": 60, "length_ticks": 30})).unwrap();
    for amount in [75, 75, 0] {
        swing(&mut e, clip, amount);
        assert_eq!(starts(&mut e, clip, 40), [60], "at {amount} %");
    }
}

/// Sets the notes and the aftertouch of a clip as (pitch, start, length) and (key, tick, value), all on channel 0.
fn put(e: &mut Engine, clip: u64, notes: &[(u8, i64, i64)], ctrls: &[(u8, i64, i32)]) {
    use soundcraft_midi::{CtrlEvent, CtrlKind, Note};
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) =
        e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).map(|c| &mut c.content)
    {
        sequence.notes =
            notes.iter().map(|&(pitch, start, length)| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length }).collect();
        sequence.ctrls = ctrls.iter().map(|&(key, tick, value)| CtrlEvent { tick, channel: 0, kind: CtrlKind::PolyPressure(key), value }).collect();
    }
}

fn pressure(e: &Engine, clip: u64) -> Vec<(i64, i32)> {
    match e.session().find_clip(soundcraft_model::ClipId(clip)).map(|(_, c)| &c.content) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect(),
        _ => panic!("a MIDI clip"),
    }
}

/// Aftertouch that no note had stays put when a swung note comes to sound over it.
#[test]
fn aftertouch_that_no_note_had_stays_when_the_swing_goes_back() {
    let (mut e, clip) = fixture();
    // The note ends at 350, which is no 1/32 line, so it moves whole to 320..430 and now sounds at 400.
    put(&mut e, clip, &[(60, 240, 110)], &[(60, 400, 50)]);
    swing(&mut e, clip, 100);
    assert_eq!(pressure(&e, clip), [(400, 50)]);
    swing(&mut e, clip, 0);
    assert_eq!(pressure(&e, clip), [(400, 50)]);
}

/// Aftertouch that a move held back keeps the time it was played at, for the swing that goes back.
#[test]
fn aftertouch_held_back_by_another_note_still_goes_back_to_where_it_was_played() {
    let (mut e, clip) = fixture();
    put(&mut e, clip, &[(36, 240, 230), (36, 480, 40)], &[(36, 450, 60)]);
    swing(&mut e, clip, 100);
    assert_eq!(pressure(&e, clip), [(530, 60)]);
    // At 50 % it would go to 490, where the next note sounds.
    swing(&mut e, clip, 50);
    assert_eq!(pressure(&e, clip), [(530, 60)]);
    swing(&mut e, clip, 0);
    assert_eq!(pressure(&e, clip), [(450, 60)]);
}

/// A note the clip's end hides is not brought back by setting the swing again.
#[test]
fn swing_leaves_a_note_that_a_shorter_clip_hides() {
    let (mut e, clip) = swung_two();
    // The end moves in to tick 300 (7 500 samples), between the first note's start and its delayed start.
    e.execute("edit.trim_clip", &json!({"clip": clip, "end": 300 * 25})).unwrap();
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 36), [SIXTEENTH + 80, 3 * SIXTEENTH + 80]);
}

/// A swing that cannot be remembered is refused, and the notes stay where they were.
#[test]
fn swing_refuses_what_it_could_not_put_back() {
    let (mut e, clip) = fixture_at(0, 250 * 480 * 25);
    let notes: Vec<(u8, i64, i64)> = (0..128u8).flat_map(|pitch| (0..250).map(move |bar| (pitch, SIXTEENTH + 480 * bar, 100))).collect();
    put(&mut e, clip, &notes, &[]);
    let before = starts(&mut e, clip, 36);
    assert!(e.execute("midi.step_swing", &json!({"clip": clip, "amount": 100})).is_err());
    assert_eq!(starts(&mut e, clip, 36), before);
    assert_eq!(read_swing(&mut e, clip), 0);
}

/// A clip that a duplicate over it trims keeps its id and has the swing state of what is left of it, not also its old one.
#[test]
fn a_clip_trimmed_by_a_duplicate_over_it_keeps_one_swing_state() {
    let (mut e, first) = fixture_at(0, 480 * 25);
    let track = e.session().tracks[0].id.0;
    let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 480 * 25, "length": CLIP_LEN})).unwrap()["clip"].as_u64().unwrap();
    // A note at 1200 of the clip, swung to 1280; the duplicate over its first 480 ticks moves it to 800.
    put(&mut e, clip, &[(36, 5 * SIXTEENTH, 40)], &[]);
    swing(&mut e, clip, 100);
    assert_eq!(starts(&mut e, clip, 36), [5 * SIXTEENTH + 80]);
    e.execute("edit.select", &json!({"clips": [first]})).unwrap();
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": 0, "end": 480 * 25})).unwrap();
    assert!(e.session().tracks[0].clips().iter().any(|c| c.id.0 == clip), "the clip under the duplicate keeps its id");
    let kept = clip;
    assert_eq!(starts(&mut e, kept, 36), [3 * SIXTEENTH + 80]);
    swing(&mut e, kept, 0);
    assert_eq!(starts(&mut e, kept, 36), [3 * SIXTEENTH]);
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

#[test]
fn a_row_set_in_a_swung_clip_goes_back_without_swing() {
    for change in [json!({"length": 3}), json!({"length": 4}), json!({"length": 3, "step_size": "1/32"})] {
        let play = |swung: bool| {
            let (mut e, clip) = fixture();
            set(&mut e, clip, 36, 1, true);
            if swung {
                swing(&mut e, clip, 100);
            }
            row(&mut e, clip, change.clone());
            // The end hides some of the repeats while a step is turned on.
            trim(&mut e, clip, "end", CLIP_LEN / 2);
            set(&mut e, clip, 36, 0, true);
            trim(&mut e, clip, "end", CLIP_LEN);
            (e, clip)
        };
        let (mut straight, clip) = play(false);
        let expected: Vec<(Value, Value)> = notes(&mut straight, clip).iter().map(|n| (n["start"].clone(), n["length"].clone())).collect();
        let (mut e, clip) = play(true);
        assert_ne!(starts(&mut e, clip, 36), starts(&mut straight, clip, 36), "{change}: swung");
        swing(&mut e, clip, 0);
        let back: Vec<(Value, Value)> = notes(&mut e, clip).iter().map(|n| (n["start"].clone(), n["length"].clone())).collect();
        assert_eq!(back, expected, "{change}");
        assert!(starts(&mut e, clip, 36).iter().any(|t| *t > 8 * S), "{change}: a repeat was hidden");
    }
}

fn add_note(e: &mut Engine, clip: u64, start: i64, length: i64) {
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": start, "length_ticks": length})).unwrap();
}

fn places(e: &mut Engine, clip: u64) -> Vec<(i64, i64)> {
    notes(e, clip).iter().map(|n| (n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap())).collect()
}

/// The notes after the row changed in a clip with a swing and the swing was taken off are those of a clip without one.
#[test]
fn a_row_change_keeps_what_the_swing_moved() {
    for (amount, before, (start, length), change) in [
        // Beside a step of a wide row.
        (50, Some(json!({"length": 4, "step_size": "1/4"})), (S, S), json!({"length": 2})),
        // Shorter than its step, ending on the grid and not.
        (50, None, (S, S / 2), json!({"length": 3})),
        (75, None, (S, 60), json!({"length": 3})),
    ] {
        let play = |amount: i64| {
            let (mut e, clip) = fixture();
            before.iter().for_each(|b| drop(row(&mut e, clip, b.clone())));
            add_note(&mut e, clip, start, length);
            swing(&mut e, clip, amount);
            row(&mut e, clip, change.clone());
            let swung = places(&mut e, clip);
            swing(&mut e, clip, 0);
            (swung, places(&mut e, clip))
        };
        let (_, straight) = play(0);
        let (swung, back) = play(amount);
        assert_ne!(swung, straight, "{change} at {amount} %");
        assert_eq!(back, straight, "{change} at {amount} %");
    }
}

#[test]
fn a_row_change_in_a_clip_moved_off_the_grid_keeps_what_the_swing_moved() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 4}));
    set(&mut e, clip, 36, 1, true);
    let straight = places(&mut e, clip);
    swing(&mut e, clip, 50);
    // 10 ticks later.
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = 250;
    row(&mut e, clip, json!({"length": 8}));
    swing(&mut e, clip, 0);
    assert_eq!(places(&mut e, clip), straight);
}

#[test]
fn a_row_leaves_notes_placed_by_hand_as_late_as_the_swing() {
    // 75 % is a 1/64.
    let (mut e, clip) = fixture();
    swing(&mut e, clip, 75);
    add_note(&mut e, clip, 0, 60);
    add_note(&mut e, clip, 60, 60);
    add_note(&mut e, clip, S + 60, 60);
    row(&mut e, clip, json!({"length": 4}));
    let late = |e: &mut Engine| starts(e, clip, 36).into_iter().filter(|t| [60, S + 60].contains(t)).collect::<Vec<_>>();
    assert_eq!(late(&mut e), [60, S + 60]);
    swing(&mut e, clip, 0);
    assert_eq!(late(&mut e), [60, S + 60]);
}

#[test]
fn the_same_row_again_adds_no_undo_step() {
    let (mut e, clip) = three_step_row();
    set(&mut e, clip, 36, 1, true);
    swing(&mut e, clip, 50);
    let swung = starts(&mut e, clip, 36);
    row(&mut e, clip, json!({"length": 3}));
    assert_eq!(starts(&mut e, clip, 36), swung);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_ne!(starts(&mut e, clip, 36), swung, "the undo takes the swing back, not the row that changed nothing");
}

#[test]
fn notes_a_trimmed_end_hides_go_back_after_the_swing_was_set_to_zero_twice() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    set(&mut e, clip, 36, 13, true);
    swing(&mut e, clip, 100);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    swing(&mut e, clip, 0);
    swing(&mut e, clip, 0);
    trim(&mut e, clip, "end", CLIP_LEN);
    swing(&mut e, clip, 0);
    assert_eq!(starts(&mut e, clip, 36), [S, 13 * S]);
}

/// Clip starts are in samples, 25 to a tick.
#[test]
fn the_same_row_again_leaves_swung_notes_of_a_moved_clip() {
    // Half a sixteenth later, and one whose first step the clip start cuts 40 ticks earlier.
    for (step, from, to) in [(1, 0, 3_000), (0, 7_500, 6_500)] {
        let (mut e, clip) = fixture_at(from, CLIP_LEN);
        row(&mut e, clip, json!({"length": 4}));
        set(&mut e, clip, 36, step, true);
        swing(&mut e, clip, 100);
        let swung = places(&mut e, clip);
        e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = to;
        row(&mut e, clip, json!({"length": 4}));
        assert_eq!(places(&mut e, clip), swung, "clip moved from {from} to {to}");
    }
}

#[test]
fn a_swung_note_made_longer_by_hand_keeps_its_length_in_a_row() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    swing(&mut e, clip, 100);
    e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "length_ticks": S})).unwrap();
    row(&mut e, clip, json!({"length": 4}));
    let all = |late: i64| (0..4).map(|i| ((4 * i + 1) * S + late, S)).collect::<Vec<_>>();
    assert_eq!(places(&mut e, clip), all(80));
    swing(&mut e, clip, 0);
    assert_eq!(places(&mut e, clip), all(0));
}

#[test]
fn a_repeat_the_clip_start_cuts_ends_where_the_others_do() {
    // Step 0 starts 60 ticks before the clip.
    let (mut e, clip) = fixture_at(7_500, CLIP_LEN);
    row(&mut e, clip, json!({"length": 4}));
    add_note(&mut e, clip, 4 * S - 60, S / 2);
    row(&mut e, clip, json!({"length": 4}));
    assert_eq!(places(&mut e, clip)[..2], [(0, 60), (4 * S - 60, S / 2)]);
    swing(&mut e, clip, 100);
    row(&mut e, clip, json!({"length": 4}));
    assert_eq!(places(&mut e, clip)[..2], [(20, 40), (4 * S + 20, 40)]);
}

#[test]
fn a_note_played_early_keeps_its_place_and_length_when_the_row_is_set_again() {
    let (mut e, clip) = fixture();
    // 30 ticks before step 8, which is the row's step 0: the clip start cuts its copy there.
    add_note(&mut e, clip, 8 * S - 30, S);
    row(&mut e, clip, json!({"length": 8}));
    for length in [8, 4, 8] {
        row(&mut e, clip, json!({"length": length}));
        let all = places(&mut e, clip);
        assert_eq!(all[0], (0, S - 30), "length {length}");
        assert!(all.contains(&(8 * S - 30, S)), "length {length}: {all:?}");
    }
}

#[test]
fn a_row_changed_again_leaves_a_hidden_note_that_was_there_before_it() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    set(&mut e, clip, 36, 13, true);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    for length in [3, 3, 4] {
        row(&mut e, clip, json!({"length": length}));
    }
    trim(&mut e, clip, "end", CLIP_LEN);
    // The new fourth step takes what is there: the second repeat of the three.
    assert_eq!(starts(&mut e, clip, 36), [0, 3 * S, 4 * S, 7 * S, 13 * S]);
}

fn row_of(e: &mut Engine, clip: u64, pitch: u8) -> Value {
    let grid = e.execute("midi.step_grid", &json!({"clip": clip})).unwrap();
    grid["rows"].as_array().unwrap().iter().find(|r| r["pitch"] == pitch).cloned().unwrap_or_default()
}

#[test]
fn a_transposed_clip_takes_its_rows_along() {
    let (mut e, clip) = fixture();
    for step in [0, 4, 8, 12] {
        set(&mut e, clip, 36, step, true);
    }
    set(&mut e, clip, 38, 0, true);
    e.execute("midi.step_row", &json!({"clip": clip, "pitch": 38, "length": 3})).unwrap();
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 2})).unwrap();
    assert_eq!((&row_of(&mut e, clip, 40)["length"], &row_of(&mut e, clip, 38)["length"]), (&json!(3), &Value::Null));
    set(&mut e, clip, 38, 1, false);
    assert_eq!(starts(&mut e, clip, 38), [0, 960, 1920, 2880], "the kick is no row of three steps");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(row_of(&mut e, clip, 38)["length"], 3, "one undo step");
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 100})).unwrap();
    assert!((0..=127).all(|pitch| row_of(&mut e, clip, pitch)["length"].is_null()), "none past the last key");
}

#[test]
fn a_velocity_alone_leaves_a_deleted_repeat_out() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    e.execute("midi.step_row", &json!({"clip": clip, "pitch": 36, "length": 4})).unwrap();
    e.execute("midi.note_delete", &json!({"clip": clip, "indices": [1]})).unwrap();
    let r = e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 0, "velocity": 80})).unwrap();
    assert_eq!((&r["added"], &r["updated"]), (&json!(0), &json!(3)));
    assert_eq!(starts(&mut e, clip, 36), [0, 1920, 2880]);
    assert!(e.execute("midi.step_set", &json!({"clip": clip, "pitch": 36, "step": 0})).is_err(), "one of the two is needed");
}

#[test]
fn a_row_whose_last_repeat_the_clip_end_cuts_short_keeps_it() {
    let (mut e, clip) = fixture();
    let row = |e: &mut Engine| e.execute("midi.step_row", &json!({"clip": clip, "pitch": 36, "length": 2, "step_size": "1/4"})).unwrap();
    row(&mut e);
    set(&mut e, clip, 36, 1, true);
    assert_eq!(starts(&mut e, clip, 36), [960, 2880]);
    // The end lies a third of a step after the hit at 2880.
    trim(&mut e, clip, "end", (2880 + 320) * 25);
    row(&mut e);
    assert_eq!(starts(&mut e, clip, 36), [960, 2880], "the row is as it was");
    assert_eq!(row_of(&mut e, clip, 36)["steps"], json!([{"step": 1, "velocity": 100}]));
    set(&mut e, clip, 36, 1, false);
    assert!(starts(&mut e, clip, 36).is_empty());
}

/// A key at the end of the range takes several keys' notes: a row moved there would take them for its own.
#[test]
fn a_row_pressed_onto_a_key_with_other_notes_becomes_an_ordinary_one() {
    for (row_at, other, semitones, end) in [(126, 127, 1, 127), (125, 127, 2, 127), (1, 0, -1, 0)] {
        let (mut e, clip) = fixture();
        set(&mut e, clip, row_at, 0, true);
        e.execute("midi.step_row", &json!({"clip": clip, "pitch": row_at, "length": 3})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": other, "start_ticks": S, "length_ticks": S})).unwrap();
        e.execute("event.transpose", &json!({"clips": [clip], "semitones": semitones})).unwrap();
        assert!(row_of(&mut e, clip, end)["length"].is_null(), "{row_at} by {semitones}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(row_of(&mut e, clip, row_at)["length"], 3);
    }
    // Alone on its way to the last key it stays a row.
    let (mut e, clip) = fixture();
    set(&mut e, clip, 126, 0, true);
    e.execute("midi.step_row", &json!({"clip": clip, "pitch": 126, "length": 3})).unwrap();
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 1})).unwrap();
    assert_eq!(row_of(&mut e, clip, 127)["length"], 3);
}

#[test]
fn transposing_several_clips_moves_all_their_rows_in_one_undo_step() {
    let (mut e, first) = three_step_row();
    let track = e.session().tracks.iter().find(|t| !t.clips().is_empty()).unwrap().id.0;
    let second = e.execute("midi.new_clip", &json!({"track": track, "start": CLIP_LEN, "length": CLIP_LEN})).unwrap()["clip"].as_u64().unwrap();
    set(&mut e, second, 36, 0, true);
    row(&mut e, second, json!({"length": 5}));
    e.execute("event.transpose", &json!({"clips": [first, second, first], "semitones": 2})).unwrap();
    let lengths = |e: &mut Engine, pitch| [first, second].map(|clip| read_row(e, clip, pitch)["length"].clone());
    assert_eq!(lengths(&mut e, 38), [json!(3), json!(5)]);
    assert_eq!(lengths(&mut e, 36), [Value::Null, Value::Null]);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(lengths(&mut e, 36), [json!(3), json!(5)]);
}

#[test]
fn a_transposed_swung_row_goes_back_without_swing() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    row(&mut e, clip, json!({"length": 4}));
    let straight = places(&mut e, clip);
    swing(&mut e, clip, 100);
    let swung = places(&mut e, clip);
    e.execute("event.transpose", &json!({"clips": [clip], "semitones": 2})).unwrap();
    e.execute("midi.step_row", &json!({"clip": clip, "pitch": 38, "length": 4})).unwrap();
    assert_eq!(places(&mut e, clip), swung);
    swing(&mut e, clip, 0);
    assert_eq!(places(&mut e, clip), straight);
}

/// A clip nudged off the grid shows a few ticks of the next bar's first step: a row puts no hit there.
#[test]
fn a_row_adds_no_hit_in_the_last_ticks_of_a_nudged_clip() {
    for off in [1, 10, 119] {
        let (mut e, clip) = fixture_at(off * 25, CLIP_LEN);
        set(&mut e, clip, 36, 0, true);
        row(&mut e, clip, json!({"length": 4}));
        let all = starts(&mut e, clip, 36);
        assert!(all.iter().all(|start| *start < 3840 - 120), "nudged by {off}: {all:?}");
    }
}

#[test]
fn a_longer_row_takes_nothing_from_a_note_the_clip_end_hides() {
    let play = |hidden: bool| {
        // Three quarters, from the start or after a whole bar was trimmed.
        let (mut e, clip) = fixture_at(0, if hidden { CLIP_LEN } else { 72_000 });
        row(&mut e, clip, json!({"length": 1, "step_size": "1/4"}));
        set(&mut e, clip, 36, 0, true);
        trim(&mut e, clip, "end", 72_000);
        row(&mut e, clip, json!({"length": 5, "step_size": "1/16T"}));
        starts(&mut e, clip, 36).into_iter().filter(|start| *start < 2880).collect::<Vec<_>>()
    };
    assert_eq!(play(true), play(false));
}

#[test]
fn randomize_finds_the_rows_of_a_clip_too_short_for_a_sixteenth() {
    let (mut e, clip) = fixture_at(0, 2_500);
    row(&mut e, clip, json!({"length": 1, "step_size": "1/32"}));
    set(&mut e, clip, 36, 0, true);
    let r = e.execute("midi.step_randomize", &json!({"clip": clip, "steps": false, "seed": 1})).unwrap();
    assert_eq!(r["updated"], 1);
    // With no row the refusal stays.
    row(&mut e, clip, json!({"reset": true}));
    assert!(e.execute("midi.step_randomize", &json!({"clip": clip, "seed": 1})).unwrap_err().to_string().contains("too short"));
}

#[test]
fn a_swing_record_takes_only_one_of_two_like_notes_into_a_row() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 1, true);
    swing(&mut e, clip, 100);
    let (start, length) = places(&mut e, clip)[0];
    e.execute("midi.note_add", &json!({"clip": clip, "pitch": 36, "start_ticks": start, "length_ticks": length, "velocity": 50})).unwrap();
    row(&mut e, clip, json!({"length": 4}));
    let all = starts(&mut e, clip, 36);
    assert_eq!(all.iter().filter(|s| **s == start).count(), 2, "both stay: {all:?}");
    assert_eq!(all.len(), 5, "only one of them is repeated: {all:?}");
    // The one left out keeps nothing of the record: the swing goes off the repeated one.
    swing(&mut e, clip, 0);
    assert!(starts(&mut e, clip, 36).contains(&S), "{:?}", places(&mut e, clip));
}

#[test]
fn a_step_shows_and_clears_the_same_note_in_a_row_with_hidden_ones() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 4}));
    add_note(&mut e, clip, 8 * S - 30, 60);
    add_note(&mut e, clip, 12 * S - 30, 60);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    let shown = cells(&read_row(&mut e, clip, 36));
    assert_eq!(shown.len(), 1);
    set(&mut e, clip, 36, shown[0], false);
    assert!(!starts(&mut e, clip, 36).contains(&(8 * S - 30)), "{:?}", places(&mut e, clip));
}

#[test]
fn the_same_row_again_in_a_trimmed_clip_leaves_an_early_note_alone() {
    let (mut e, clip) = fixture();
    add_note(&mut e, clip, 8 * S - 30, S);
    row(&mut e, clip, json!({"length": 8}));
    set(&mut e, clip, 36, 3, true);
    row(&mut e, clip, json!({"length": 8}));
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    let before = places(&mut e, clip);
    row(&mut e, clip, json!({"length": 8}));
    assert_eq!(places(&mut e, clip), before);
}

#[test]
fn the_same_row_again_leaves_a_swung_first_step_that_is_a_cut_copy() {
    // One sixteenth into its bar, so step 0 of the clip swings.
    let (mut e, clip) = fixture_at(6_000, CLIP_LEN);
    add_note(&mut e, clip, 8 * S - 30, S);
    row(&mut e, clip, json!({"length": 8}));
    row(&mut e, clip, json!({"length": 8}));
    swing(&mut e, clip, 100);
    let before = places(&mut e, clip);
    row(&mut e, clip, json!({"length": 8}));
    assert_eq!(places(&mut e, clip), before);
}

#[test]
fn the_same_row_again_leaves_an_early_note_after_the_last_step() {
    let (mut e, clip) = fixture();
    add_note(&mut e, clip, 16 * S - 30, 60);
    row(&mut e, clip, json!({"length": 16}));
    row(&mut e, clip, json!({"length": 16}));
    assert_eq!(places(&mut e, clip), [(16 * S - 30, 60)]);
}

#[test]
fn the_same_row_again_in_a_trimmed_clip_does_not_move_an_early_note() {
    let (mut e, clip) = fixture();
    add_note(&mut e, clip, 8 * S - 30, S);
    row(&mut e, clip, json!({"length": 8}));
    row(&mut e, clip, json!({"length": 8}));
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    let before = places(&mut e, clip);
    row(&mut e, clip, json!({"length": 8}));
    assert_eq!(places(&mut e, clip), before);
}

#[test]
fn the_same_row_again_keeps_the_swing_of_a_clip_whose_start_was_moved() {
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 1}));
    set(&mut e, clip, 36, 0, true);
    swing(&mut e, clip, 50);
    // 130 ticks later.
    e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap().start = 3_250;
    let before = places(&mut e, clip);
    row(&mut e, clip, json!({"length": 1}));
    assert_eq!(places(&mut e, clip), before);
}

fn velocity(e: &mut Engine, clip: u64, index: u64, velocity: u8) {
    e.execute("midi.note_edit", &json!({"clip": clip, "index": index, "velocity": velocity})).unwrap();
}

#[test]
fn early_notes_keep_their_place_after_one_of_them_got_another_velocity() {
    let (mut e, clip) = fixture();
    add_note(&mut e, clip, 8 * S - 30, S);
    row(&mut e, clip, json!({"length": 4}));
    row(&mut e, clip, json!({"length": 4}));
    velocity(&mut e, clip, 1, 50);
    row(&mut e, clip, json!({"length": 4}));
    let all = places(&mut e, clip);
    for step in [4, 8, 12] {
        assert!(all.contains(&(step * S - 30, S)), "step {step}: {all:?}");
    }
}

/// A row of four with a short note on step 1 and aftertouch 20 ticks into it.
fn row_with_pressure(size: &str, start: i64) -> (Engine, u64) {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let (mut e, clip) = fixture();
    row(&mut e, clip, json!({"length": 4, "step_size": size}));
    add_note(&mut e, clip, start, 60);
    let id = soundcraft_model::ClipId(clip);
    if let Some(soundcraft_model::ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        sequence.ctrls = vec![CtrlEvent { tick: start + 20, channel: 0, kind: CtrlKind::PolyPressure(36), value: 60 }];
    }
    (e, clip)
}

#[test]
fn aftertouch_goes_with_its_swung_note_to_a_new_step_width() {
    // Off the off-beat: the swung note and its aftertouch move to the wider step and stay there.
    let (mut e, clip) = row_with_pressure("1/16", S);
    swing(&mut e, clip, 100);
    row(&mut e, clip, json!({"step_size": "1/8"}));
    let start = starts(&mut e, clip, 36)[0];
    assert_eq!(pressure(&e, clip), [(start + 20, 60)]);
    swing(&mut e, clip, 0);
    assert_eq!(pressure(&e, clip), [(start + 20, 60)]);

    // Onto the off-beat: both get the swing, and give it back with it.
    let (mut e, clip) = row_with_pressure("1/8", 2 * S);
    swing(&mut e, clip, 100);
    row(&mut e, clip, json!({"step_size": "1/16"}));
    let start = starts(&mut e, clip, 36)[0];
    assert!(start > S, "swung: {start}");
    assert_eq!(pressure(&e, clip), [(start + 20, 60)]);
    swing(&mut e, clip, 0);
    assert_eq!(pressure(&e, clip), [(S + 20, 60)]);
}

fn loud(e: &mut Engine, clip: u64) -> Vec<(i64, i64, i64)> {
    notes(e, clip).iter().map(|n| (n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap(), n["velocity"].as_i64().unwrap())).collect()
}

#[test]
fn a_hidden_repeat_edited_by_hand_does_not_survive_a_new_row_length() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    velocity(&mut e, clip, 4, 50);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    row(&mut e, clip, json!({"length": 5}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert!(!starts(&mut e, clip, 36).contains(&(12 * S)), "step 12 is no step of a row of five: {:?}", loud(&mut e, clip));
}

#[test]
fn hidden_repeats_do_not_survive_a_new_length_after_the_first_step_was_edited() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    velocity(&mut e, clip, 0, 50);
    row(&mut e, clip, json!({"length": 5}));
    trim(&mut e, clip, "end", CLIP_LEN);
    let old: Vec<_> = [9, 12].into_iter().filter(|s| starts(&mut e, clip, 36).contains(&(s * S))).collect();
    assert!(old.is_empty(), "steps {old:?} are left of the row of three: {:?}", loud(&mut e, clip));
}

#[test]
fn a_hidden_note_from_before_the_row_stays_though_it_looks_like_a_repeat() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    set(&mut e, clip, 36, 12, true);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    row(&mut e, clip, json!({"length": 3}));
    row(&mut e, clip, json!({"length": 5}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert_eq!(starts(&mut e, clip, 36), [0, 3 * S, 5 * S, 12 * S]);
}

#[test]
fn a_hidden_note_stays_when_its_step_number_is_not_in_the_shorter_clip() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    set(&mut e, clip, 36, 13, true);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    row(&mut e, clip, json!({"length": 8}));
    trim(&mut e, clip, "end", 30_000);
    row(&mut e, clip, json!({"length": 4}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert_eq!(starts(&mut e, clip, 36), [0, 4 * S, 13 * S]);
}

#[test]
fn a_hidden_repeat_goes_though_its_step_also_holds_another_note() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    add_note(&mut e, clip, 12 * S + 20, 30);
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    row(&mut e, clip, json!({"length": 5}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert!(!starts(&mut e, clip, 36).contains(&(12 * S)), "{:?}", places(&mut e, clip));
}

#[test]
fn hidden_repeats_go_after_all_visible_ones_were_deleted() {
    let (mut e, clip) = fixture();
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    trim(&mut e, clip, "end", CLIP_LEN / 2);
    for _ in 0..3 {
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
    }
    row(&mut e, clip, json!({"length": 5}));
    trim(&mut e, clip, "end", CLIP_LEN);
    assert!(starts(&mut e, clip, 36).is_empty(), "{:?}", places(&mut e, clip));
}

#[test]
fn repeats_a_step_command_writes_after_the_clip_grew_go_with_the_row() {
    for fill in [false, true] {
        let (mut e, clip) = fixture();
        trim(&mut e, clip, "end", CLIP_LEN / 2);
        row(&mut e, clip, json!({"length": 3}));
        trim(&mut e, clip, "end", CLIP_LEN);
        if fill {
            e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 3})).unwrap();
        } else {
            set(&mut e, clip, 36, 0, true);
        }
        trim(&mut e, clip, "end", CLIP_LEN / 2);
        row(&mut e, clip, json!({"length": 5}));
        trim(&mut e, clip, "end", CLIP_LEN);
        assert!(!starts(&mut e, clip, 36).contains(&(12 * S)), "fill {fill}: {:?}", places(&mut e, clip));
    }
}

#[test]
fn the_same_row_again_leaves_a_hidden_note_in_a_step_the_clip_shows_in_part() {
    let (mut e, clip) = fixture();
    add_note(&mut e, clip, 0, 60);
    add_note(&mut e, clip, 840, 60);
    trim(&mut e, clip, "end", 840 * 25);
    row(&mut e, clip, json!({"length": 2, "step_size": "1/16"}));
    let first = places(&mut e, clip);
    row(&mut e, clip, json!({"length": 2, "step_size": "1/16"}));
    assert_eq!(places(&mut e, clip), first, "the same row again changes nothing");
    row(&mut e, clip, json!({"length": 2, "step_size": "1/32"}));
    assert!(places(&mut e, clip).contains(&(840, 60)), "the hidden note stays: {:?}", places(&mut e, clip));
}

#[test]
fn aftertouch_goes_with_its_note_to_a_new_width_in_a_clip_off_the_bar() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    // Where the clip starts, in ticks from the bar, and the note before and after the change.
    for (from_bar, was, now, size) in [(480, 0, 480, "1/8"), (480, 240, 960, "1/8"), (240, 0, 240, "1/8"), (1920, 240, 120, "1/32")] {
        let (mut e, clip) = fixture_at(from_bar * 25, CLIP_LEN);
        row(&mut e, clip, json!({"length": 4}));
        add_note(&mut e, clip, was, 60);
        if let Some(soundcraft_model::ClipContent::Midi { sequence }) =
            e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).map(|c| &mut c.content)
        {
            sequence.ctrls = vec![CtrlEvent { tick: was + 10, channel: 0, kind: CtrlKind::PolyPressure(36), value: 60 }];
        }
        row(&mut e, clip, json!({"step_size": size}));
        assert!(starts(&mut e, clip, 36).contains(&now), "from bar {from_bar}: {:?}", places(&mut e, clip));
        assert_eq!(pressure(&e, clip), [(now + 10, 60)], "from bar {from_bar}, note at {was}");
    }
}

#[test]
fn a_hidden_note_puts_no_hit_into_an_empty_step_the_clip_end_cuts_short() {
    for change in ["step_set", "step_fill", "step_row"] {
        let play = |hidden: bool| {
            let (mut e, clip) = fixture_at(0, 30_000);
            row(&mut e, clip, json!({"length": 2}));
            set(&mut e, clip, 36, 1, true);
            if !hidden {
                e.execute("midi.note_delete", &json!({"clip": clip, "indices": [1]})).unwrap();
            }
            // 20 ticks into the third step.
            trim(&mut e, clip, "end", 500 * 25);
            match change {
                "step_set" => drop(set(&mut e, clip, 36, 0, true)),
                "step_fill" => drop(e.execute("midi.step_fill", &json!({"clip": clip, "pitch": 36, "every": 1})).unwrap()),
                _ => drop(row(&mut e, clip, json!({"length": 3, "step_size": "1/32"}))),
            }
            starts(&mut e, clip, 36).into_iter().filter(|start| *start < 500).collect::<Vec<_>>()
        };
        assert_eq!(play(true), play(false), "{change}");
    }
}

#[test]
fn an_inverted_clip_takes_its_rows_along() {
    let (mut e, clip) = three_step_row();
    for step in [0, 4, 8, 12] {
        set(&mut e, clip, 38, step, true);
    }
    // The notes of both rows change places, and the row of three steps goes with its own.
    e.execute("event.invert_pitches", &json!({"clips": [clip]})).unwrap();
    assert_eq!(read_row(&mut e, clip, 38)["length"], 3);
    assert_eq!(read_row(&mut e, clip, 36)["length"], Value::Null);
    set(&mut e, clip, 36, 0, false);
    assert_eq!(starts(&mut e, clip, 36), [960, 1920, 2880], "only the hit that was cleared is gone");
    assert!(e.undo() && e.undo());
    assert_eq!(read_row(&mut e, clip, 36)["length"], 3, "one undo step takes the notes and the row back");
}

#[test]
fn an_inverted_row_takes_no_note_that_the_clip_end_hides() {
    let (mut e, clip) = fixture_at(0, 2 * CLIP_LEN);
    set(&mut e, clip, 36, 0, true);
    row(&mut e, clip, json!({"length": 3}));
    for step in [0, 18] {
        set(&mut e, clip, 38, step, true);
    }
    let length = |e: &mut Engine, to: i64| e.session_mut().tracks[0].playlist_mut().unwrap().clips[0].length = to;
    length(&mut e, CLIP_LEN);
    // The hit on step 18 of 38 is past the end now and keeps its pitch, where the row of three steps would come.
    e.execute("event.invert_pitches", &json!({"clips": [clip]})).unwrap();
    set(&mut e, clip, 38, 0, false);
    length(&mut e, 2 * CLIP_LEN);
    assert!(starts(&mut e, clip, 38).contains(&(18 * S)), "{:?}", starts(&mut e, clip, 38));
}

#[test]
fn a_swing_taken_off_after_another_step_width_leaves_no_note_late() {
    // The clip starts on a sixteenth inside the row's first step, so that step begins before it.
    for (from_bar, wide) in [(S, "1/8"), (3 * S, "1/8"), (S, "1/4"), (5 * S, "1/4")] {
        for size in ["1/16", "1/32", "1/4", "1/2"].into_iter().filter(|size| *size != wide) {
            let play = |amount: i64| {
                let (mut e, clip) = fixture_at(from_bar * 25, CLIP_LEN);
                row(&mut e, clip, json!({"length": 1, "step_size": wide}));
                set(&mut e, clip, 36, 0, true);
                swing(&mut e, clip, amount);
                row(&mut e, clip, json!({"length": 2, "step_size": size}));
                swing(&mut e, clip, 0);
                places(&mut e, clip)
            };
            let straight = play(0);
            assert!(!straight.is_empty());
            for amount in [50, 100] {
                assert_eq!(play(amount), straight, "{amount} %, clip {from_bar} ticks after the bar, {wide} to {size}");
            }
        }
    }
}
