//! What Export Clip Groups writes comes back whole through Import Clip Groups.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_model::{Clip, ClipContent, ClipId, Session};

/// The clips of the track called `name`.
fn clips(e: &Engine, name: &str) -> Vec<Clip> {
    e.session().track_by_name(name).unwrap().clips().to_vec()
}

/// Exports `ids` from `e` as a clip group at `path`.
fn export(e: &mut Engine, path: &std::path::Path, ids: &[ClipId]) {
    let ids: Vec<u64> = ids.iter().map(|c| c.0).collect();
    e.execute("file.export_clip_groups", &json!({"path": path, "clips": ids})).unwrap();
}

/// The clips that the import which answered `r` placed.
fn placed(e: &Engine, r: &Value) -> Vec<Clip> {
    r["clips"].as_array().unwrap().iter().map(|id| e.session().find_clip(ClipId(id.as_u64().unwrap())).unwrap().1.clone()).collect()
}

/// The ticks at which `c` starts and ends.
fn beats(s: &Session, c: &Clip) -> [f64; 2] {
    [c.start, c.end()].map(|at| s.tempo.samples_to_ticks_f(at, s.sample_rate))
}

/// The notes of `c` that start inside it, as they are played.
fn heard(s: &Session, c: &Clip) -> usize {
    let [start, end] = beats(s, c);
    match &c.content {
        ClipContent::Midi { sequence } => sequence.notes.iter().filter(|n| start + (n.start as f64) < end).count(),
        _ => 0,
    }
}

#[test]
fn a_clip_group_brings_the_clip_effects_along() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kick.scgrp");
    let mut e = demo_engine();
    let kick = clips(&e, "Kick")[0].id;
    e.execute("clip.effects_set", &json!({"clips": [kick.0], "params": {"gain": -12.0}})).unwrap();
    e.execute("clip.effects_bypass", &json!({"clips": [kick.0]})).unwrap();
    assert!(e.session().edit.flag(&format!("clip_fx.bypass.{}", kick.0)));
    export(&mut e, &path, &[kick]);

    let mut n = Engine::default();
    let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
    let id = placed(&n, &r)[0].id.0;
    assert_eq!(n.session().edit.values.get(&format!("clip_fx.{id}.gain")), Some(&-12.0));
    assert!(n.session().edit.flag(&format!("clip_fx.bypass.{id}")));
    n.execute("edit.undo", &json!({})).unwrap();
    assert!(!n.session().edit.values.keys().any(|key| key.starts_with("clip_fx.")), "Undo takes them away again");
}

#[test]
fn a_clip_group_brings_the_step_swing_along() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    let keys = clips(&e, "Keys")[0].id;
    e.execute("midi.step_swing", &json!({"clip": keys.0, "amount": 60})).unwrap();
    export(&mut e, &path, &[keys]);
    let written = std::fs::read_to_string(&path).unwrap();
    let mut file: Value = serde_json::from_str(&written).unwrap();
    // The second file has a swing that no clip can have.
    for (swing, kept) in [(60.0, 60), (900.0, 0)] {
        file["beside"][keys.0.to_string()]["step_swing"] = json!(swing);
        std::fs::write(&path, file.to_string()).unwrap();
        let mut n = Engine::default();
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        let id = placed(&n, &r)[0].id.0;
        assert_eq!(n.execute("midi.step_grid", &json!({"clip": id})).unwrap()["swing"], kept);
    }
    let first: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(first["beside"][keys.0.to_string()]["step_swing"], 60.0, "the export writes it");
}

#[test]
fn a_clip_group_brings_the_step_rows_along() {
    let rows = |e: &Engine, clip: u64| -> Vec<(String, f64)> {
        let prefix = format!("midi.step_row.{clip}.");
        e.session().edit.values.iter().filter_map(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    let keys = clips(&e, "Keys")[0].id;
    e.execute("midi.step_row", &json!({"clip": keys.0, "pitch": 36, "length": 3})).unwrap();
    export(&mut e, &path, &[keys]);
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // No such key on a keyboard, and one written another way.
    for setting in ["200.length", "036.length"] {
        file["beside"][keys.0.to_string()]["step_rows"][setting] = json!(3.0);
    }
    std::fs::write(&path, file.to_string()).unwrap();

    let mut n = Engine::default();
    let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
    let id = placed(&n, &r)[0].id.0;
    assert_eq!(rows(&n, id).len(), 3, "its length, its step width and how far it is written");
    assert_eq!(rows(&n, id), rows(&e, keys.0));
}

#[test]
fn a_clip_group_brings_the_original_midi_performance_along() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    let keys = clips(&e, "Keys")[0].id;
    let mut s = e.session().clone();
    let ClipContent::Midi { sequence } = clips(&e, "Keys")[0].content.clone() else { panic!("a MIDI clip") };
    s.midi_originals.insert(keys.0, sequence.clone());
    e.replace_session(s);
    export(&mut e, &path, &[keys]);

    let mut n = Engine::default();
    let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
    assert_eq!(n.session().midi_originals.get(&placed(&n, &r)[0].id.0), Some(&sequence));
}

#[test]
fn the_midi_of_a_clip_group_keeps_its_beats_and_all_its_notes_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    e.execute("edit.separate", &json!({"tracks": ["Keys"], "start": 600_000, "end": 600_000})).unwrap();
    let was = clips(&e, "Keys");
    assert!(was.len() > 1);
    export(&mut e, &path, &was.iter().map(|c| c.id).collect::<Vec<_>>());
    let from = e.session();
    let origin = beats(from, &was[0])[0];

    for (bpm, rate) in [(60.0, 48_000), (200.0, 48_000), (60.0, 96_000)] {
        let mut n = Engine::default();
        n.execute("session.new", &json!({"sample_rate": rate})).unwrap();
        n.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        let at = i64::from(rate) * 4;
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": at})).unwrap();
        let here = placed(&n, &r);
        assert_eq!(here.len(), was.len());
        let s = n.session();
        let start = s.tempo.samples_to_ticks_f(at, s.sample_rate);
        for (was, is) in was.iter().zip(&here) {
            assert_eq!(heard(s, is), heard(from, was), "the same notes play at {bpm} BPM");
            for (was, is) in beats(from, was).iter().zip(beats(s, is)) {
                assert!((was - origin - (is - start)).abs() < 0.2, "{was} is at {is} at {bpm} BPM and {rate} Hz");
            }
        }
        assert!(here.windows(2).all(|c| c[0].end() == c[1].start), "clips that touched still do");
    }
}

/// At the same tempo not even a sample changes, and a file from before the clips' settings were in it still comes in.
#[test]
fn a_clip_group_comes_back_the_same_and_older_files_still_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("both.scgrp");
    let mut e = demo_engine();
    let was = [clips(&e, "Kick")[0].clone(), clips(&e, "Keys")[0].clone()];
    let first = was.iter().map(|c| c.start).min().unwrap();
    export(&mut e, &path, &was.each_ref().map(|c| c.id));
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for older in [false, true] {
        if older {
            file.as_object_mut().unwrap().remove("beside").unwrap();
            std::fs::write(&path, file.to_string()).unwrap();
        }
        let at = 5_000_001;
        let r = e.execute("file.import_clip_groups", &json!({"path": path, "at": at, "track": "Kick"})).unwrap();
        let here = placed(&e, &r);
        for (was, is) in was.iter().zip(&here) {
            assert_eq!((is.start - at, is.length), (was.start - first, was.length));
        }
        e.execute("edit.undo", &json!({})).unwrap();
    }
}

/// Reported by MaxFairwinds.
#[test]
fn audio_and_midi_that_start_together_in_a_group_still_do_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hit.scgrp");
    let mut e = demo_engine();
    // The hats start the song; the kick and the keys come in together at bar 5.
    let ids = ["Hats", "Kick", "Keys"].map(|name| clips(&e, name)[0].id);
    export(&mut e, &path, &ids);

    let mut n = Engine::default();
    n.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
    let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
    let start = |name: &str| placed(&n, &r).iter().find(|c| c.name == name).unwrap().start;
    assert_eq!(start("Kick"), start("Keys"));
}

#[test]
fn midi_clips_that_touch_do_not_run_into_each_other_on_a_track_that_keeps_to_samples() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    e.execute("edit.separate", &json!({"tracks": ["Keys"], "start": 600_000, "end": 600_000})).unwrap();
    let was = clips(&e, "Keys");
    export(&mut e, &path, &was.iter().map(|c| c.id).collect::<Vec<_>>());

    for bpm in [60.0, 200.0] {
        let mut n = demo_engine();
        n.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        let mut s = n.session().clone();
        s.tracks.iter_mut().find(|t| t.name == "Keys").unwrap().ticks_timebase = false;
        n.replace_session(s);
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": "Keys"})).unwrap();
        let here = placed(&n, &r);
        assert_eq!(here.len(), was.len());
        for (was, is) in was.iter().zip(&here) {
            assert_eq!(is.start, was.start - was_start(&e), "each keeps its time at {bpm} BPM");
        }
        assert!(here.windows(2).all(|c| c[0].end() <= c[1].start), "none plays over the next at {bpm} BPM");
        let last = here.last().unwrap();
        assert_eq!(heard(n.session(), last), heard(e.session(), was.last().unwrap()), "with room, all notes play");
        // Without room, the notes at the end of a clip wait behind its end, and the import says so.
        let cut = was.iter().zip(&here).filter(|(was, is)| heard(n.session(), is) < heard(e.session(), was)).count();
        assert_eq!(cut > 0, bpm < 120.0, "{bpm} BPM");
        assert_eq!(r["shortened"].as_u64().unwrap_or(0), cut as u64);
        assert_eq!(n.messages.iter().any(|m| m.contains("no room for the last notes")), cut > 0);
    }
}

/// Where the first clip of the Keys starts.
fn was_start(e: &Engine) -> i64 {
    clips(e, "Keys")[0].start
}

/// Conform to Tempo records how fast a clip's audio is. The clip that arrives follows the song as the exported one does, and
/// one from a file without that, or with nonsense there, takes the song's tempo as its own.
#[test]
fn a_conformed_clip_of_a_clip_group_still_follows_the_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kick.scgrp");
    let conform_at = |e: &mut Engine, bpm: f64, clip: ClipId| {
        e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips": [clip]})).unwrap();
        e.session().find_clip(clip).unwrap().1.stretch
    };
    let mut e = demo_engine();
    let kick = clips(&e, "Kick")[0].id;
    conform_at(&mut e, 120.0, kick);
    assert_eq!(conform_at(&mut e, 60.0, kick), 2.0);
    export(&mut e, &path, &[kick]);

    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let import = |tempo: Value| {
        let mut file = file.clone();
        file["beside"][kick.0.to_string()]["tempo"] = tempo;
        std::fs::write(&path, file.to_string()).unwrap();
        let mut n = Engine::default();
        n.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        let clip = placed(&n, &r)[0].id;
        conform_at(&mut n, 90.0, clip)
    };
    let follows = conform_at(&mut e, 90.0, kick);
    assert_eq!(import(file["beside"][kick.0.to_string()]["tempo"].clone()), follows);
    for nonsense in [json!(null), json!(0.0), json!(-120.0)] {
        assert_ne!(import(nonsense), follows);
    }
}

/// A file edited by hand can hold any number.
#[test]
fn absurd_beats_and_performances_in_a_clip_group_do_no_harm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("keys.scgrp");
    let mut e = demo_engine();
    let was = clips(&e, "Keys")[0].clone();
    let mut s = e.session().clone();
    let ClipContent::Midi { sequence } = was.content.clone() else { panic!("a MIDI clip") };
    s.midi_originals.insert(was.id.0, sequence);
    e.replace_session(s);
    export(&mut e, &path, &[was.id]);
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let beside = &mut file["beside"][was.id.0.to_string()];
    beside["performance"]["notes"][0]["start"] = json!(i64::MAX);
    beside["performance"]["notes"][0]["length"] = json!(-5);
    for (start, end, heard) in [(-1e308, 1e308, 1.0), (0.0, 1e308, 1e308), (0.0, 1.0, 1e308)] {
        file["beside"][was.id.0.to_string()]["ticks"] = json!({"start": start, "end": end, "heard": heard});
        std::fs::write(&path, file.to_string()).unwrap();
        let mut n = Engine::default();
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
        let here = &placed(&n, &r)[0];
        assert_eq!((here.start, here.length), (0, was.length));
        let note = &n.session().midi_originals[&here.id.0].notes[0];
        assert!(note.start < i64::MAX && note.length > 0);
    }
}

/// A file edited by hand can hold any number of settings for a clip, and the mixer visits all of a clip's at every block.
#[test]
fn a_clip_group_brings_only_the_clip_effects_the_mixer_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("kick.scgrp");
    let mut e = demo_engine();
    let kick = clips(&e, "Kick")[0].id;
    export(&mut e, &path, &[kick]);
    let eq = format!("eq.{}", soundcraft_dsp::plugin_info("eq_7band").unwrap().params[0].id);
    let mut file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut effects = serde_json::Map::new();
    effects.insert("gain".into(), json!(1e9));
    effects.insert(eq.clone(), json!(1.0));
    for n in 0..5_000 {
        effects.insert(format!("other.{n}"), json!(1.0));
    }
    file["beside"][kick.0.to_string()]["effects"] = Value::Object(effects);
    std::fs::write(&path, file.to_string()).unwrap();

    let mut n = Engine::default();
    let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
    let id = placed(&n, &r)[0].id.0;
    let prefix = format!("clip_fx.{id}.");
    let kept: Vec<_> = n.session().edit.values.iter().filter_map(|(key, value)| Some((key.strip_prefix(&prefix)?, *value))).collect();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(n.session().edit.values.get(&format!("{prefix}{eq}")), Some(&1.0));
    let gain = n.session().edit.values[&format!("{prefix}gain")];
    assert!(gain > 0.0 && gain < 1e9, "the gain is capped like clip.effects_set does: {gain}");
}

/// At another tempo the copies of a loop can differ by a sample. They are still one loop.
#[test]
fn a_midi_loop_in_a_clip_group_is_still_a_loop_at_another_tempo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.scgrp");
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
    let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 96_000})).unwrap()["clip"].clone();
    e.execute("clip.loop", &json!({"clips": [clip], "count": 4})).unwrap();
    let ids: Vec<ClipId> = e.session().tracks[0].clips().iter().map(|c| c.id).collect();
    export(&mut e, &path, &ids);

    // Also where the group starts between two ticks.
    for (bpm, at) in [(60.0, 0), (97.0, 0), (133.0, 0), (60.0, 13), (133.0, 13), (90.0, 48_013)] {
        let mut n = Engine::default();
        n.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": at})).unwrap();
        let first = placed(&n, &r)[0].id.0;
        assert_eq!(n.execute("clip.unloop", &json!({"clips": [first]})).unwrap()["copies"], 3, "{bpm} BPM at {at}");
    }
}

/// Notes count from the whole tick nearest the start of their clip. A clip that starts between two ticks must still end
/// before a note that it was trimmed at.
#[test]
fn a_trimmed_midi_clip_in_a_group_plays_the_same_notes_wherever_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    for off in 0..50 {
        let path = dir.path().join(format!("{off}.scgrp"));
        let mut e = Engine::default();
        let track = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
        let clip = e.execute("midi.new_clip", &json!({"track": track, "start": 960 + off, "length": 96_000})).unwrap()["clip"].clone();
        for tick in [0, 1919, 1920] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": tick, "length_ticks": 1})).unwrap();
        }
        let s = e.session();
        let end = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(960 + off, s.sample_rate) + 1920, s.sample_rate);
        e.execute("edit.trim_clip", &json!({"clip": clip, "end": end})).unwrap();
        let first = e.session().tracks[0].clips()[0].clone();
        assert_eq!(played(e.session(), &first), 2);
        export(&mut e, &path, &[first.id]);
        for (bpm, at) in [(60.0, 0), (97.0, 13), (60.0, 31), (20.0, 0), (300.0, 7)] {
            let mut n = Engine::default();
            n.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": at})).unwrap();
            assert_eq!(played(n.session(), &placed(&n, &r)[0]), 2, "{bpm} BPM, {off} samples off, at {at}");
        }
        // One sample more, and the note at the edge is heard.
        e.execute("edit.trim_clip", &json!({"clip": clip, "end": end + 1})).unwrap();
        e.execute("file.export_clip_groups", &json!({"path": path, "clips": [clip], "replace": true})).unwrap();
        for bpm in [20.0, 97.0, 300.0] {
            let mut n = Engine::default();
            n.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0})).unwrap();
            assert_eq!(played(n.session(), &placed(&n, &r)[0]), 3, "{bpm} BPM, {off} samples off, with the note at the edge");
        }
    }
}

/// A song with two MIDI clips of a second each that touch, and a note in the first at every tick in `notes`.
fn two_that_touch(notes: &[i64]) -> (Engine, Vec<ClipId>) {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
    let first = e.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": 48_000})).unwrap()["clip"].clone();
    e.execute("midi.new_clip", &json!({"track": track, "start": 48_000, "length": 48_000})).unwrap();
    for tick in notes {
        e.execute("midi.note_add", &json!({"clip": first, "pitch": 60, "start_ticks": tick, "length_ticks": 1})).unwrap();
    }
    e.execute("edit.trim_clip", &json!({"clip": first, "end": 48_000})).unwrap();
    let ids = e.session().tracks[0].clips().iter().map(|c| c.id).collect();
    (e, ids)
}

/// Placed between two ticks, a clip's notes count from the nearest one, a few samples away from its start.
#[test]
fn midi_clips_that_touch_in_a_group_still_do_between_two_ticks() {
    // The second time with a note trimmed off right at the edge.
    for notes in [&[0][..], &[0, 1920]] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.scgrp");
        let (mut e, ids) = two_that_touch(notes);
        assert_eq!(played(e.session(), &e.session().tracks[0].clips()[0]), 1);
        export(&mut e, &path, &ids);
        for at in 0..50 {
            let mut n = Engine::default();
            n.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
            let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": at})).unwrap();
            let here = placed(&n, &r);
            assert!(here[0].end() <= here[1].start, "no overlap at {at}");
            assert!(notes.len() > 1 || here[0].end() == here[1].start, "they touch at {at}");
            assert_eq!(played(n.session(), &here[0]), 1, "what was trimmed off stays silent at {at}");
        }
    }
}

/// A track's MIDI delay moves its notes, so it decides which ones a clip has no room for.
#[test]
fn an_import_counts_the_notes_that_are_cut_after_the_tracks_midi_delay() {
    // At half the tempo the first clip has room for 960 ticks.
    for (tick, delay, cut) in [(1000, 0.0, true), (1000, -960.0, false), (900, 0.0, false), (900, 100.0, true)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("two.scgrp");
        let (mut e, ids) = two_that_touch(&[tick]);
        export(&mut e, &path, &ids);
        let mut n = Engine::default();
        n.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let track = n.execute("track.new", &json!({"kind": "midi", "name": "Here"})).unwrap()["tracks"][0].as_u64().unwrap();
        let mut s = n.session().clone();
        s.tracks.iter_mut().find(|t| t.id.0 == track).unwrap().ticks_timebase = false;
        s.edit.values.insert(format!("rtp.{track}.delay"), delay);
        n.replace_session(s);
        let r = n.execute("file.import_clip_groups", &json!({"path": path, "at": 0, "track": track})).unwrap();
        assert_eq!(r["shortened"].as_u64().unwrap_or(0), u64::from(cut), "a note at {tick} with a delay of {delay}");
    }
}

/// How many notes of a MIDI clip start inside it, placed as playback does.
fn played(s: &Session, c: &Clip) -> usize {
    let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let ClipContent::Midi { sequence } = &c.content else { panic!("a MIDI clip") };
    sequence.notes.iter().filter(|n| s.tempo.tick_to_samples(base + n.start, s.sample_rate) < c.end()).count()
}
