use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, io};
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use soundcraft_model::FileFormat;
use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, Clip, ClipContent, ClipId, EditMode, Playlist, Session, TrackId, TrackKind};
use soundcraft_time::{Range, SampleRate, TimeFormat};
use std::sync::Arc;

fn fixture(shuffle: bool, follow: bool) -> (Engine, TrackId, TrackId, TrackId) {
    let mut s = Session::default();
    let audio = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Audio"));
    let midi = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI"));
    let untouched = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
    let source = io::add_source(
        &mut s,
        "synthetic",
        AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 30_000], vec![-0.25; 30_000]] },
        None,
        FileFormat::Wav,
    );
    for (start, length) in [(1200, 400), (2400, 300), (2500, 1000), (3600, 800), (12_000, 500)] {
        let id = s.new_clip_id();
        s.track_mut(audio).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "audio", source, 100, start, length));
    }
    // No overlapping source pieces in the ordinary fixture.
    s.track_mut(audio).unwrap().playlist_mut().unwrap().clips.remove(1);
    let note = Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start: 10, length: 30 };
    let sequence =
        Sequence { notes: vec![note], ctrls: vec![CtrlEvent { tick: 0, channel: 0, kind: CtrlKind::Cc(7), value: 100 }], ..Default::default() };
    for start in [1000, 12_000] {
        let id = s.new_clip_id();
        s.track_mut(midi).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "MIDI", start, 2000, sequence.clone()));
        s.midi_originals.insert(id.0, sequence.clone());
    }
    let id = s.new_clip_id();
    s.track_mut(untouched).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "other", source, 0, 3500, 2000));
    let mut alternative = Playlist::new("Alternative");
    let id = s.new_clip_id();
    alternative.clips.push(Clip::audio(id, "alternate", source, 0, 3500, 2000));
    s.track_mut(audio).unwrap().playlists.push(alternative);
    for id in [audio, midi] {
        let t = s.track_mut(id).unwrap();
        for param in
            [AutoParam::Volume, AutoParam::Pan(0), AutoParam::Mute, AutoParam::SendLevel(0), AutoParam::Plugin { slot: 0, param: "gain".into() }]
        {
            let mut lane = AutomationLane::new(param.clone());
            if matches!(param, AutoParam::Mute) {
                for (at, value) in [(0, 0.0), (1800, 1.0), (2500, 0.0), (7000, 1.0), (14_000, 0.0)] {
                    lane.set_point(at, value);
                }
            } else {
                let scale = if matches!(param, AutoParam::Pan(_)) { 0.05 } else { 1.0 };
                for (at, value) in [(500, -2.0), (3500, -8.0), (6000, -12.0), (14_000, -6.0)] {
                    let value = if matches!(param, AutoParam::Plugin { .. }) { (value + 12.0) / 10.0 } else { value * scale };
                    lane.set_point(at, value);
                }
            }
            t.automation.push(lane);
        }
    }
    s.edit.selection = Range::new(1000, 3000);
    s.edit.timeline_selection = s.edit.selection;
    s.edit.selected_tracks = vec![audio, midi];
    s.edit.edit_mode = if shuffle { EditMode::Shuffle } else { EditMode::Slip };
    s.edit.automation_follows_edit = follow;
    (Engine::new(s), audio, midi, untouched)
}

fn assert_refused(mut e: Engine, command: &str, params: Value) {
    let before = e.session_arc();
    let revision = e.revision;
    let dirty = e.is_dirty();
    let undo = e.undo_history();
    let redo = e.can_redo();
    let journal = e.journal.clone();
    let clipboard = e.clipboard.clone();
    assert!(e.execute(command, &params).is_err(), "{command}: {params}");
    assert!(Arc::ptr_eq(&before, &e.session_arc()));
    assert_eq!(e.revision, revision);
    assert_eq!(e.is_dirty(), dirty);
    assert_eq!(e.undo_history(), undo);
    assert_eq!(e.can_redo(), redo);
    assert_eq!(e.journal, journal);
    assert_eq!(e.clipboard, clipboard);
}

#[test]
fn repeat_captures_original_curves_and_ripples_once_with_follow_enabled() {
    for shuffle in [false, true] {
        let (mut e, audio, midi, other) = fixture(shuffle, true);
        let original = e.session().clone();
        let result = e.execute("edit.repeat", &json!({"count": 3})).unwrap();
        assert_eq!(result["repeats"], 3);
        assert_eq!(result["destination"], json!({"start": 3000, "end": 9000}));
        for id in [audio, midi] {
            let before = original.track(id).unwrap();
            let after = e.session().track(id).unwrap();
            for (src, dst) in before.automation.iter().zip(&after.automation) {
                assert_eq!(src.enabled, dst.enabled);
                for k in 0..3 {
                    for offset in [0, 1, 123, 799, 800, 1499, 1500, 1998, 1999] {
                        let expected = src.value_at(1000 + offset, 0.0);
                        let actual = dst.value_at(3000 + k * 2000 + offset, 0.0);
                        assert!(
                            (actual - expected).abs() < 0.00002,
                            "{:?} shuffle={shuffle} k={k} offset={offset}: {actual} != {expected}",
                            src.param
                        );
                    }
                }
                for at in [0, 450, 999, 1000, 1999, 2999] {
                    assert!((src.value_at(at, 0.0) - dst.value_at(at, 0.0)).abs() < 0.00002);
                }
                for at in [9000, 10_000, 12_000, 14_000] {
                    let source_at = if shuffle { at - 6000 } else { at };
                    assert!((src.value_at(source_at, 0.0) - dst.value_at(at, 0.0)).abs() < 0.00002);
                }
            }
            assert!(after.clips().iter().any(|c| c.start == if shuffle { 18_000 } else { 12_000 }));
        }
        assert_eq!(e.session().track(other), original.track(other));
        assert_eq!(e.session().track(audio).unwrap().playlists[1], original.track(audio).unwrap().playlists[1]);
        assert_eq!(e.session().edit.selection, original.edit.selection);
        assert_eq!(e.undo_history(), ["Repeat..."]);
        let edited = e.session().to_json().unwrap();
        assert!(e.undo());
        assert_eq!(e.session().to_json().unwrap(), original.to_json().unwrap());
        assert!(e.redo());
        assert_eq!(e.session().to_json().unwrap(), edited);
    }
}

#[test]
fn repeated_volume_curve_reaches_the_mixer_and_matches_calculated_pcm() {
    for shuffle in [false, true] {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Rendered volume"));
        let source = io::add_source(
            &mut s,
            "DC",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1024], vec![-0.25; 1024]] },
            None,
            FileFormat::Wav,
        );
        for start in [0, 4096] {
            let id = s.new_clip_id();
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "DC", source, 0, start, 1024));
        }
        let lane = s.track_mut(track).unwrap().lane_mut(&AutoParam::Volume);
        for (at, value) in [(0, -6.0), (512, -12.0), (1023, -3.0), (1024, -20.0), (4096, -9.0), (5119, -6.0)] {
            lane.set_point(at, value);
        }
        s.edit.selection = Range::new(0, 1024);
        s.edit.selected_tracks = vec![track];
        s.edit.edit_mode = if shuffle { EditMode::Shuffle } else { EditMode::Slip };
        s.edit.automation_follows_edit = true;
        let original = s.clone();
        let mut e = Engine::new(s);
        e.execute("edit.repeat", &json!({"count": 3})).unwrap();
        let original_pcm = soundcraft_mix::render_range(&original, Range::new(0, 1024), 16);
        assert_eq!(original_pcm.len(), 2);
        assert!(original_pcm.iter().all(|channel| channel.len() == 1024));
        // Independently calculated from the declared dB ramp, DC amplitudes and documented
        // mixer gain interpolation between each block's first/last sample, with hard L/R pan.
        let db = |at: usize| if at <= 512 { -6.0 - 6.0 * at as f64 / 512.0 } else { -12.0 + 9.0 * (at - 512) as f64 / 511.0 };
        let mut expected = vec![vec![0.0f32; 1024]; 2];
        for (channel, amplitude) in expected.iter_mut().zip([0.5, -0.25]) {
            for (at, value) in channel.iter_mut().enumerate() {
                let block_start = at / 16 * 16;
                let gain0 = 10f64.powf(db(block_start) / 20.0);
                let gain1 = 10f64.powf(db(block_start + 15) / 20.0);
                let gain = gain0 + (gain1 - gain0) * ((at - block_start) as f64 / 15.0);
                *value = (amplitude * gain) as f32;
            }
        }
        for (channel, calculated) in original_pcm.iter().zip(&expected) {
            for (actual, expected) in channel.iter().zip(calculated) {
                assert!((actual - expected).abs() < 0.0001, "baseline mixer PCM {actual} != calculated {expected}");
            }
        }
        for k in 0..=3 {
            let rendered = soundcraft_mix::render_range(e.session(), Range::new(k * 1024, (k + 1) * 1024), 16);
            assert_eq!(rendered.len(), 2);
            assert!(rendered.iter().all(|channel| channel.len() == 1024));
            for (channel, baseline) in rendered.iter().zip(&original_pcm) {
                for (actual, expected) in channel.iter().zip(baseline) {
                    assert!((actual - expected).abs() < 0.000002, "shuffle={shuffle} iteration={k}: PCM {actual} != original {expected}");
                }
            }
        }
        let after = if shuffle { 7168 } else { 4096 };
        let outside_before = soundcraft_mix::render_range(&original, Range::new(4096, 5120), 16);
        let outside_after = soundcraft_mix::render_range(e.session(), Range::new(after, after + 1024), 16);
        assert_eq!(outside_before.len(), 2);
        assert!(outside_before.iter().all(|channel| channel.len() == 1024));
        assert_eq!(outside_after.len(), 2);
        assert!(outside_after.iter().all(|channel| channel.len() == 1024));
        assert_eq!(outside_after, outside_before);
    }
}

#[test]
fn follow_off_preserves_every_lane_in_slip_and_shuffle() {
    for shuffle in [false, true] {
        let (mut e, audio, midi, _) = fixture(shuffle, false);
        let lanes: Vec<_> = [audio, midi].iter().map(|id| e.session().track(*id).unwrap().automation.clone()).collect();
        e.execute("edit.repeat", &json!({"count": 3.0})).unwrap();
        for (id, expected) in [audio, midi].iter().zip(lanes) {
            assert_eq!(e.session().track(*id).unwrap().automation, expected);
        }
    }
}

#[test]
fn slip_copies_silence_and_shuffle_preserves_crossing_destination_suffix() {
    for shuffle in [false, true] {
        let (mut e, audio, _, _) = fixture(shuffle, false);
        let original = e.session().clone();
        e.execute("edit.repeat", &json!({"count": 3})).unwrap();
        let source = soundcraft_mix::render_clips(&original, audio, Range::new(1000, 3000));
        for k in 0..3 {
            let actual = soundcraft_mix::render_clips(e.session(), audio, Range::new(3000 + k * 2000, 5000 + k * 2000));
            assert_eq!(source, actual, "copied silence/audio must match for iteration {k}");
        }
        if shuffle {
            let suffix = e.session().track(audio).unwrap().clips().iter().find(|c| c.start == 9000).unwrap();
            assert_eq!(suffix.length, 500);
            assert_eq!(suffix.source_offset(), 600);
        } else {
            assert!(soundcraft_mix::render_clips(e.session(), audio, Range::new(3600, 4000)).iter().flatten().all(|v| *v == 0.0));
        }
        assert_eq!(
            soundcraft_mix::render_clips(&original, audio, Range::new(0, 3000)),
            soundcraft_mix::render_clips(e.session(), audio, Range::new(0, 3000))
        );
    }
}

#[test]
fn duplicate_repeat_one_and_extend_share_material_and_selection_policy() {
    for shuffle in [false, true] {
        for follow in [false, true] {
            let (mut duplicate, audio, midi, _) = fixture(shuffle, follow);
            let (mut repeat, _, _, _) = fixture(shuffle, follow);
            let (mut extend, _, _, _) = fixture(shuffle, follow);
            duplicate.execute("edit.duplicate", &json!({})).unwrap();
            repeat.execute("edit.repeat", &json!({"count": 1})).unwrap();
            extend.execute("edit.duplicate_extend", &json!({})).unwrap();
            for id in [audio, midi] {
                assert_eq!(duplicate.session().track(id), repeat.session().track(id));
                assert_eq!(duplicate.session().track(id), extend.session().track(id));
            }
            assert_eq!(duplicate.session().edit.selection, Range::new(3000, 5000));
            assert_eq!(repeat.session().edit.selection, Range::new(1000, 3000));
            assert_eq!(extend.session().edit.selection, Range::new(1000, 5000));
            assert_eq!(extend.session().edit.timeline_selection, extend.session().edit.selection);
            assert!(duplicate.session().edit.selected_clips.iter().all(|id| duplicate.session().find_clip(*id).is_some()));
            assert_eq!(duplicate.journal.len(), 1);
        }
    }
}

#[test]
fn copied_effect_identity_is_exact_and_survives_native_save_reopen() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gain"));
    let src = io::add_source(&mut s, "dc", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1000]] }, None, FileFormat::Wav);
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips =
        vec![Clip::audio(ClipId(12), "whole", src, 0, 0, 1000), Clip::audio(ClipId(123), "other", src, 0, 5000, 1000)];
    s.next_id = 200;
    s.edit.values.insert("clip_fx.12.gain".into(), -6.0);
    s.edit.values.insert("clip_fx.12.custom.{id}".into(), 4.0);
    s.edit.values.insert("clip_fx.123.gain".into(), -20.0);
    s.edit.flags.insert("clip_fx.bypass.123".into());
    s.edit.selected_tracks = vec![t];
    s.edit.selected_clips = vec![ClipId(12)];
    s.edit.selection = Range::new(0, 1000);
    let mut e = Engine::new(s);
    e.execute("edit.duplicate", &json!({})).unwrap();
    let new = e.session().edit.selected_clips[0];
    assert_eq!(new, ClipId(200));
    assert_eq!(e.session().edit.values.get("clip_fx.200.gain"), Some(&-6.0));
    assert_eq!(e.session().edit.values.get("clip_fx.200.custom.{id}"), Some(&4.0));
    assert!(!e.session().edit.flag("clip_fx.bypass.200"));
    assert_eq!(e.session().edit.values.get("clip_fx.123.gain"), Some(&-20.0));
    let out = soundcraft_mix::render_clips(e.session(), t, Range::new(1000, 2000));
    let expected = 0.5 * 10f32.powf(-6.0 / 20.0);
    assert!((out[0][100] - expected).abs() < 0.00001);
    let directory = std::env::temp_dir().join(format!(
        "soundcraft-repeat-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("Repeat.scraft");
    e.execute("session.save", &json!({"path": path})).unwrap();
    let mut reopened = Engine::default();
    reopened.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(reopened.session().edit.values, e.session().edit.values);
    assert_eq!(reopened.session().edit.flags, e.session().edit.flags);
    assert_eq!(reopened.session().track(t).unwrap().clips(), e.session().track(t).unwrap().clips());
    std::fs::remove_dir_all(&directory).unwrap();
}

#[test]
fn whole_midi_and_saved_performance_are_copied_without_reusing_ids() {
    let (mut e, _, midi, _) = fixture(false, true);
    let source = e.session().track(midi).unwrap().clips()[0].clone();
    let original = e.session().midi_originals.get(&source.id.0).unwrap().clone();
    e.execute("edit.repeat", &json!({"count": 3})).unwrap();
    for start in [3000, 5000, 7000] {
        let copy = e.session().track(midi).unwrap().clips().iter().find(|c| c.start == start).unwrap();
        assert_ne!(copy.id, source.id);
        assert_eq!(copy.content, source.content);
        assert_eq!(e.session().midi_originals.get(&copy.id.0), Some(&original));
    }
    let decoded = Session::from_json(&e.session().to_json().unwrap()).unwrap();
    assert_eq!(decoded.midi_originals, e.session().midi_originals);
}

#[test]
fn strict_counts_targets_and_unsupported_material_refuse_before_mutation() {
    for value in [json!(0), json!(-1), json!(1000), json!(2.5), json!("2"), json!(true), Value::Null] {
        let (e, _, _, _) = fixture(false, true);
        assert_refused(e, "edit.repeat", json!({"count": value}));
    }
    for what in ["effects", "locked", "group", "automation_view", "bad_sequence"] {
        let (mut e, audio, midi, _) = fixture(false, true);
        let s = e.session_mut();
        let c = &mut s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[0];
        match what {
            "effects" => {
                let id = c.id;
                s.edit.values.insert(format!("clip_fx.{}.gain", id.0), -6.0);
            }
            "locked" => c.edit_locked = true,
            "group" => c.group = Some(1),
            "automation_view" => s.track_mut(audio).unwrap().view = "volume".into(),
            "bad_sequence" => {
                if let ClipContent::Midi { sequence } = &mut s.track_mut(midi).unwrap().playlist_mut().unwrap().clips[0].content {
                    sequence.notes[0].length = 0;
                }
            }
            _ => unreachable!(),
        }
        // Make audio processing partial, without making the MIDI selection partial.
        if what == "effects" {
            s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[0].start = 900;
        }
        assert_refused(e, "edit.repeat", json!({"count": 1}));
    }
}

#[test]
fn hostile_positions_id_exhaustion_and_plan_products_are_atomic() {
    for what in ["selection", "clip", "offset", "id", "duplicate_id", "budget", "point", "pan_index", "curve_overflow", "sample_rate", "metadata_id"]
    {
        let (mut e, audio, _, _) = fixture(true, true);
        let s = e.session_mut();
        match what {
            "selection" => s.edit.selection = Range { start: i64::MIN, end: i64::MAX },
            "clip" => s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[0].start = i64::MAX - 1,
            "offset" => {
                if let ClipContent::Audio { offset, .. } = &mut s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[0].content {
                    *offset = i64::MAX;
                }
            }
            "id" => s.next_id = u64::MAX - 1,
            "duplicate_id" => {
                let c = s.track(audio).unwrap().clips()[0].clone();
                s.track_mut(audio).unwrap().playlists[1].clips.push(c);
            }
            "budget" => {
                s.track_mut(audio).unwrap().automation[0].points =
                    (0..2000).map(|at| soundcraft_model::AutomationPoint { at, value: -1.0 }).collect();
            }
            "point" => s.track_mut(audio).unwrap().automation[0].points[0].value = f32::NAN,
            "pan_index" => s.track_mut(audio).unwrap().automation[0].param = AutoParam::Pan(u8::MAX),
            "curve_overflow" => {
                let lane = &mut s.track_mut(audio).unwrap().automation[0];
                lane.points[0].value = f32::MIN;
                lane.points[1].value = f32::MAX;
            }
            "sample_rate" => s.sample_rate = serde_json::from_value(json!(0)).unwrap(),
            "metadata_id" => {
                s.edit.values.insert(format!("clip_fx.{}.gain", s.next_id), -2.0);
            }
            _ => unreachable!(),
        }
        assert_refused(e, "edit.repeat", json!({"count": 999}));
    }
}

#[test]
fn musical_grid_is_absolute_or_refused_without_sample_drift() {
    let (mut e, audio, _, _) = fixture(false, true);
    e.session_mut().edit.main_counter = TimeFormat::BarsBeats;
    // Without a timebase the repeat is in samples, whatever the main counter shows.
    let (mut samples, _, _, _) = fixture(false, true);
    samples.session_mut().edit.main_counter = TimeFormat::BarsBeats;
    assert_eq!(samples.execute("edit.repeat", &json!({"tracks": [audio], "count": 7})).unwrap()["musical"], false);
    // Integer samples per model tick: every destination is independently tick-derived.
    let result = e.execute("edit.repeat", &json!({"tracks": [audio], "count": 7, "timebase": "ticks"})).unwrap();
    assert_eq!(result["musical"], true);
    assert_eq!(result["destination"]["end"], 17_000);
    for tempo_change in [false, true] {
        let mut s = Session::new("Fractional", SampleRate::HZ_44100);
        s.tempo.set_tempo(0, 123.0).unwrap();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let start = s.tempo.tick_to_samples(0, s.sample_rate);
        let end = s.tempo.tick_to_samples(3840, s.sample_rate);
        s.edit.selected_tracks = vec![t];
        s.edit.selection = Range::new(start, end);
        s.edit.main_counter = TimeFormat::BarsBeats;
        if tempo_change {
            s.tempo.set_tempo(3840, 140.0).unwrap();
        }
        let absolute_last = s.tempo.tick_to_samples(3840 * 100, s.sample_rate);
        assert_ne!(absolute_last, end * 100);
        assert_refused(Engine::new(s), "edit.repeat", json!({"count": 99, "timebase": "ticks"}));
    }
}

#[test]
fn one_sample_selection_and_empty_lanes_keep_clear_boundary_semantics() {
    let (mut e, audio, _, _) = fixture(false, true);
    let empty = AutomationLane::new(AutoParam::Pan(1));
    e.session_mut().track_mut(audio).unwrap().automation.push(empty.clone());
    let before = e.session().track(audio).unwrap().automation[0].value_at(1300, 0.0);
    e.execute("edit.repeat", &json!({"tracks": [audio, audio], "start": 1300, "end": 1301, "count": 3})).unwrap();
    let t = e.session().track(audio).unwrap();
    for at in 1301..1304 {
        assert_eq!(t.automation[0].value_at(at, 0.0), before);
    }
    assert_eq!(t.automation.last().unwrap(), &empty);
    assert_eq!(t.clips().iter().filter(|c| c.start >= 1301 && c.start < 1304).count(), 3);
    assert_eq!(e.undo_history().len(), 1);
}

#[test]
fn looped_sources_and_destinations_refuse_without_consuming_redo() {
    for shuffle in [false, true] {
        for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
            for index in [0, 1, 2, 3] {
                // In Slip, the last clip is outside the destination and is retained intact.
                if !shuffle && index == 3 {
                    continue;
                }
                let (mut e, audio, _, _) = fixture(shuffle, false);
                let s = e.session_mut();
                s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[index].loop_id = Some(42);
                s.next_id = 100;
                e.execute("mix.volume", &json!({"track": audio, "db": -2.0})).unwrap();
                assert!(e.undo());
                assert!(e.can_redo());
                assert_refused(e, command, json!({"count": 1}));
            }
        }
        let (mut e, audio, _, other) = fixture(shuffle, false);
        let s = e.session_mut();
        s.next_id = 100;
        s.track_mut(other).unwrap().playlist_mut().unwrap().clips[0].loop_id = Some(42);
        s.track_mut(audio).unwrap().playlists[1].clips[0].loop_id = Some(43);
        if !shuffle {
            s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[3].loop_id = Some(44);
        }
        let other_before = s.track(other).unwrap().clone();
        let alternate = s.track(audio).unwrap().playlists[1].clone();
        let last = s.track(audio).unwrap().clips()[3].clone();
        e.execute("edit.repeat", &json!({"count": 1})).unwrap();
        assert_eq!(e.session().track(other).unwrap(), &other_before);
        assert_eq!(e.session().track(audio).unwrap().playlists[1], alternate);
        if !shuffle {
            assert_eq!(e.session().find_clip(last.id).unwrap().1, &last);
        }
    }
}

#[test]
fn untouched_loop_identity_cannot_collide_with_new_clip_ids() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        let (mut e, _, _, other) = fixture(false, false);
        let s = e.session_mut();
        let next = s.next_id;
        s.track_mut(other).unwrap().playlist_mut().unwrap().clips[0].loop_id = Some(next);
        assert_refused(e, command, json!({"count": 1}));
    }
}

#[test]
fn whole_curved_fades_copy_exactly_and_undo_as_one_command() {
    for shuffle in [false, true] {
        for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
            let mut s = Session::default();
            let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let source = io::add_source(
                &mut s,
                "curved synthetic",
                AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 128], vec![-0.25; 128]] },
                None,
                FileFormat::Wav,
            );
            let id = s.new_clip_id();
            let mut clip = Clip::audio(id, "curved", source, 0, 0, 128);
            clip.fade_in = soundcraft_model::Fade { len: 31, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.5 };
            clip.fade_out = soundcraft_model::Fade { len: 17, shape: soundcraft_model::FadeShape::EqualPower, curvature: -0.4 };
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip.clone());
            s.edit.selected_tracks = vec![track];
            s.edit.selection = Range::new(0, 128);
            s.edit.edit_mode = if shuffle { EditMode::Shuffle } else { EditMode::Slip };
            let rendered = soundcraft_mix::render_clips(&s, track, Range::new(0, 128));
            let mut e = Engine::new(s);
            let before = e.session().clone();
            e.execute(command, &json!({"count": 1})).unwrap();
            let copied = &e.session().track(track).unwrap().clips()[1];
            let mut expected = clip;
            expected.id = copied.id;
            expected.start = 128;
            assert_eq!(copied, &expected);
            assert_eq!(soundcraft_mix::render_clips(e.session(), track, Range::new(128, 256)), rendered);
            assert_eq!(e.undo_history().len(), 1);
            let after = e.session().clone();
            assert!(e.undo());
            assert_eq!(e.session(), &before);
            assert!(e.redo());
            assert_eq!(e.session(), &after);
        }
    }
}

#[test]
fn malformed_fade_curvature_refuses_before_mutation() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        for fade_in in [false, true] {
            for curvature in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.01, 1.01] {
                let (mut e, audio, _, _) = fixture(false, false);
                let clip = &mut e.session_mut().track_mut(audio).unwrap().playlist_mut().unwrap().clips[0];
                if fade_in {
                    clip.fade_in.curvature = curvature;
                } else {
                    clip.fade_out.curvature = curvature;
                }
                e.execute("mix.volume", &json!({"track": audio, "db": -2.0})).unwrap();
                assert!(e.undo());
                assert!(e.can_redo());
                assert_refused(e, command, json!({"count": 1}));
            }
        }
    }
}

#[test]
fn repeated_headroom_and_effect_metadata_preserve_pcm_without_file_delivery() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![[1.25, -2.5, -0.0, 0.25].repeat(16), [-2.5, 1.25, -0.0, -0.25].repeat(16)] };
    let pcm_bits: Vec<Vec<_>> = buffer.channels.iter().map(|ch| ch.iter().map(|x| x.to_bits()).collect()).collect();
    let source = io::add_source(&mut s, "Headroom", buffer, None, FileFormat::Wav);
    let data = Arc::clone(s.pool.get(source).unwrap());
    let left = s.new_clip_id();
    let right = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips =
        vec![Clip::audio(left, "Left", source, 0, 0, 32), Clip::audio(right, "Right", source, 32, 32, 32)];
    for id in [left, right] {
        s.edit.values.insert(format!("clip_fx.{}.gain", id.0), -6.0);
    }
    s.edit.flags.insert(format!("clip_fx.bypass.{}", right.0));
    s.edit.selected_tracks = vec![track];
    s.edit.selected_clips = vec![left, right];
    s.edit.selection = Range::new(0, 64);
    let rendered = soundcraft_mix::render_clips(&s, track, Range::new(0, 64));
    assert!(rendered.iter().flatten().any(|x| x.abs() > 1.0));
    let mut e = Engine::new(s);
    let before = e.session().clone();
    e.execute("edit.repeat", &json!({"count": 1})).unwrap();
    let copied = &e.session().track(track).unwrap().clips()[2..];
    assert_eq!(copied.len(), 2);
    for clip in copied {
        assert_ne!(clip.id, left);
        assert_ne!(clip.id, right);
        assert_eq!(clip.source(), Some(source));
        assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", clip.id.0)), Some(&-6.0));
        assert_eq!(e.session().edit.flag(&format!("clip_fx.bypass.{}", clip.id.0)), clip.start == 96);
    }
    assert_eq!(soundcraft_mix::render_clips(e.session(), track, Range::new(64, 128)), rendered);
    assert!(Arc::ptr_eq(e.session().pool.get(source).unwrap(), &data));
    assert_eq!(data.buffer.channels.iter().map(|ch| ch.iter().map(|x| x.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>(), pcm_bits);
    assert_eq!(e.undo_history().len(), 1);
    let after = e.session().clone();
    assert!(e.undo());
    assert_eq!(e.session(), &before);
    assert!(e.redo());
    assert_eq!(e.session(), &after);
    assert!(Arc::ptr_eq(e.session().pool.get(source).unwrap(), &data));
}

fn barrier_fixture(copies: i64, exact_gap: bool, follow: bool) -> (Engine, TrackId, ClipId, ClipId, Option<ClipId>) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let source = io::add_source(&mut s, "barrier", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1024]] }, None, FileFormat::Wav);
    let lock_at = if exact_gap { 100 + copies * 100 } else { 500 };
    let first = s.new_clip_id();
    let moving = (!exact_gap).then(|| s.new_clip_id());
    let locked = s.new_clip_id();
    let tail = s.new_clip_id();
    let mut clips = vec![Clip::audio(first, "source", source, 0, 0, 100)];
    if let Some(id) = moving {
        clips.push(Clip::audio(id, "moving", source, 100, 100, 100));
    }
    let mut barrier = Clip::audio(locked, "locked", source, 400, lock_at, 100);
    barrier.time_locked = true;
    clips.extend([barrier, Clip::audio(tail, "tail", source, 800, 800, 100)]);
    let target = s.track_mut(track).unwrap();
    target.playlist_mut().unwrap().clips = clips;
    for param in [AutoParam::Volume, AutoParam::Mute] {
        let mut lane = AutomationLane::new(param.clone());
        for (at, volume, mute) in [(0, -6.0, 0.0), (40, -12.0, 1.0), (99, -3.0, 0.0), (lock_at, -2.0, 0.0), (900, -9.0, 1.0)] {
            lane.set_point(at, if matches!(param, AutoParam::Mute) { mute } else { volume });
        }
        if !exact_gap {
            lane.set_point(150, if matches!(param, AutoParam::Mute) { 1.0 } else { -18.0 });
        }
        target.automation.push(lane);
    }
    s.edit.selected_tracks = vec![track];
    s.edit.selection = Range::new(0, 100);
    s.edit.edit_mode = EditMode::Shuffle;
    s.edit.automation_follows_edit = follow;
    (Engine::new(s), track, locked, tail, moving)
}

#[test]
fn shuffle_fits_before_a_locked_barrier_and_preserves_its_automation_tail() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        for exact_gap in [false, true] {
            for follow in [false, true] {
                let copies = if command == "edit.repeat" { if exact_gap { 3 } else { 2 } } else { 1 };
                let (mut e, track, locked, tail, moving) = barrier_fixture(copies, exact_gap, follow);
                let before = e.session().clone();
                let barrier = before.find_clip(locked).unwrap().1;
                let tail_clip = before.find_clip(tail).unwrap().1;
                e.execute(command, &json!({"count": copies})).unwrap();
                assert_eq!(e.session().find_clip(locked).unwrap().1, barrier);
                assert_eq!(e.session().find_clip(tail).unwrap().1, tail_clip);
                if let Some(id) = moving {
                    assert_eq!(e.session().find_clip(id).unwrap().1.start, 100 + copies * 100);
                }
                let old_lanes = &before.track(track).unwrap().automation;
                let new_lanes = &e.session().track(track).unwrap().automation;
                if follow {
                    for (old, new) in old_lanes.iter().zip(new_lanes) {
                        for point in old.points.iter().filter(|p| p.at >= barrier.start) {
                            assert!(new.points.contains(point));
                        }
                        for at in [barrier.start, barrier.start + 1, 700, 800, 900] {
                            assert!((new.value_at(at, 0.0) - old.value_at(at, 0.0)).abs() < 0.00002);
                        }
                        for k in 0..copies {
                            for offset in [0, 1, 39, 40, 98, 99] {
                                assert!((new.value_at(100 + k * 100 + offset, 0.0) - old.value_at(offset, 0.0)).abs() < 0.00002);
                            }
                        }
                        if moving.is_some() {
                            assert_eq!(new.value_at(150 + copies * 100, 0.0), old.value_at(150, 0.0));
                        }
                    }
                } else {
                    assert_eq!(new_lanes, old_lanes);
                }
                assert_eq!(e.undo_history().len(), 1);
                let after = e.session().clone();
                assert!(e.undo());
                assert_eq!(e.session(), &before);
                assert!(e.redo());
                assert_eq!(e.session(), &after);
            }
        }
    }
}

#[test]
fn shuffle_tight_gaps_crossfades_and_automation_barrier_collisions_are_atomic() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        for problem in ["gap", "crossfade"] {
            let (mut e, track, locked, _, _) = barrier_fixture(1, false, true);
            let s = e.session_mut();
            let expected = match problem {
                "gap" => {
                    s.find_clip_mut(locked).unwrap().start = 250;
                    "locked clip"
                }
                "crossfade" => {
                    let first = s.track(track).unwrap().clips()[0].id;
                    let clip = s.find_clip_mut(first).unwrap();
                    clip.length = 120;
                    clip.fade_out = soundcraft_model::Fade { len: 20, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
                    "crossfade"
                }
                _ => unreachable!(),
            };
            e.execute("mix.volume", &json!({"track": track, "db": -2.0})).unwrap();
            assert!(e.undo());
            assert!(e.can_redo());
            let params = json!({"count": 1});
            let mut diagnostic = Engine::new(e.session().clone());
            let error = diagnostic.execute(command, &params).unwrap_err().to_string();
            assert!(error.contains(expected), "{command} {problem}: {error}");
            assert_refused(e, command, params);
        }
    }
}

#[test]
fn shuffle_drops_automation_points_that_would_cross_the_barrier_and_keeps_what_the_barrier_hears() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        let (mut e, track, locked, tail, moving) = barrier_fixture(1, false, true);
        // Points at 400 and 450 land on or past the barrier (500) once moved by 100.
        for lane in &mut e.session_mut().track_mut(track).unwrap().automation {
            let (a, b) = if matches!(lane.param, AutoParam::Mute) { (1.0, 0.0) } else { (-7.0, -8.0) };
            lane.set_point(400, a);
            lane.set_point(450, b);
        }
        let before = e.session().clone();
        let barrier = before.find_clip(locked).unwrap().1;
        let tail_clip = before.find_clip(tail).unwrap().1;
        e.execute(command, &json!({"count": 1})).unwrap();
        assert_eq!(e.session().find_clip(locked).unwrap().1, barrier);
        assert_eq!(e.session().find_clip(tail).unwrap().1, tail_clip);
        assert_eq!(e.session().find_clip(moving.unwrap()).unwrap().1.start, 200);
        let old_lanes = &before.track(track).unwrap().automation;
        let new_lanes = &e.session().track(track).unwrap().automation;
        for (old, new) in old_lanes.iter().zip(new_lanes) {
            assert!(new.points.iter().all(|p| p.at != 500 || old.points.contains(p)));
            for point in old.points.iter().filter(|p| p.at >= barrier.start) {
                assert!(new.points.contains(point));
            }
            // Moved material hears what it heard before, up to the barrier.
            for at in [100, 120, 150, 250, 399] {
                assert!((new.value_at(at + 100, 0.0) - old.value_at(at, 0.0)).abs() < 0.00002, "{command} {at}");
            }
            for at in [500, 520, 700, 899, 900] {
                assert!((new.value_at(at, 0.0) - old.value_at(at, 0.0)).abs() < 0.00002);
            }
        }
        assert_eq!(e.undo_history().len(), 1);
        assert!(e.undo());
        assert_eq!(e.session(), &before);
    }
}

#[test]
fn slip_overwriting_the_start_of_a_clip_with_clip_effects_keeps_its_settings() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let source = io::add_source(&mut s, "fx", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4000]] }, None, FileFormat::Wav);
        let (a, b) = (s.new_clip_id(), s.new_clip_id());
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips =
            vec![Clip::audio(a, "a", source, 0, 0, 1000), Clip::audio(b, "b", source, 1500, 1500, 2500)];
        s.edit.values.insert(format!("clip_fx.{}.gain", b.0), -6.0);
        s.edit.selected_tracks = vec![track];
        s.edit.selection = Range::new(0, 1000);
        s.edit.edit_mode = EditMode::Slip;
        let mut e = Engine::new(s);
        let before = e.session().clone();
        e.execute(command, &json!({"count": 1})).unwrap();
        // The destination [1000, 2000) covers the start of B; what is left of it keeps its identity and settings.
        let rest = e.session().find_clip(b).unwrap().1;
        assert_eq!((rest.start, rest.end()), (2000, 4000));
        assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", b.0)), Some(&-6.0));
        assert_eq!(e.undo_history().len(), 1);
        assert!(e.undo());
        assert_eq!(e.session(), &before);
    }
}

#[test]
fn many_pieces_with_clip_effects_do_not_hit_the_work_limit() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let source = io::add_source(&mut s, "fx", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1000]] }, None, FileFormat::Wav);
        // 700 pieces with five settings each: 700 clips x 3,500 entries is past the old product limit of 2,000,000.
        let mut ids = Vec::new();
        for i in 0..700 {
            let id = s.new_clip_id();
            ids.push(id);
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "piece", source, 0, i * 20, 10));
            for setting in ["gain", "eq.a", "eq.b", "comp.a", "comp.b"] {
                s.edit.values.insert(format!("clip_fx.{}.{setting}", id.0), -3.0);
            }
        }
        s.edit.selected_tracks = vec![track];
        s.edit.selection = Range::new(0, 10);
        s.edit.edit_mode = EditMode::Slip;
        let mut e = Engine::new(s);
        let before = e.session().clone();
        e.execute(command, &json!({"count": 1})).unwrap();
        let copy = e.session().track(track).unwrap().clips().iter().find(|c| c.start == 10 && !ids.contains(&c.id)).unwrap().id;
        for setting in ["gain", "eq.a", "eq.b", "comp.a", "comp.b"] {
            assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.{setting}", copy.0)), Some(&-3.0), "{command}: {setting}");
        }
        assert!(e.undo());
        assert_eq!(e.session(), &before);
    }
}

/// A track of `clips` ten samples long, twenty apart, the first one selected.
fn pieces_fixture(clips: i64) -> (Session, TrackId, Vec<ClipId>) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let source = io::add_source(&mut s, "fx", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1000]] }, None, FileFormat::Wav);
    let mut ids = Vec::new();
    for i in 0..clips {
        let id = s.new_clip_id();
        ids.push(id);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "piece", source, 0, i * 20, 10));
    }
    s.edit.selected_tracks = vec![track];
    s.edit.selection = Range::new(0, 10);
    s.edit.edit_mode = EditMode::Slip;
    (s, track, ids)
}

#[test]
fn clip_effects_elsewhere_in_the_session_do_not_use_up_the_metadata_limit() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        // One plain clip to copy, and 13,200 pieces with five settings each on another track: 66,000 entries.
        let (mut s, track, _) = pieces_fixture(1);
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let piece = s.track(track).unwrap().clips()[0].clone();
        for i in 0..13_200 {
            let mut clip = piece.clone();
            clip.id = s.new_clip_id();
            clip.start = i * 20;
            for setting in ["gain", "eq.a", "eq.b", "comp.a", "comp.b"] {
                s.edit.values.insert(format!("clip_fx.{}.{setting}", clip.id.0), -3.0);
            }
            s.track_mut(other).unwrap().playlist_mut().unwrap().clips.push(clip);
        }
        let mut e = Engine::new(s);
        let before = e.session().clone();
        e.execute(command, &json!({"count": 1})).unwrap_or_else(|err| panic!("{command}: {err}"));
        assert_eq!(e.session().track(track).unwrap().clips().len(), 2, "{command}");
        assert_eq!(e.session().edit.values, before.edit.values);
        assert!(e.undo());
        assert_eq!(e.session(), &before);
    }
}

#[test]
fn the_metadata_limit_holds_for_what_the_copies_add() {
    // 64 copies of 1,024 entries are exactly the limit of 65,536; one more entry per copy is past it.
    for (entries, accepted) in [(1024, true), (1025, false)] {
        let (mut s, _, ids) = pieces_fixture(1);
        for i in 0..entries {
            s.edit.values.insert(format!("clip_fx.{}.setting{i}", ids[0].0), -3.0);
        }
        let mut e = Engine::new(s);
        if accepted {
            e.execute("edit.repeat", &json!({"count": 64})).unwrap();
            assert_eq!(e.session().edit.values.len(), entries + 65_536);
        } else {
            assert_refused(e, "edit.repeat", json!({"count": 64}));
        }
    }
}

#[test]
fn settings_a_clip_already_has_do_not_count_toward_the_plan_payload() {
    // The destination trims the second clip, which keeps its identity and settings: nothing of them is copied,
    // although they take more than half of the 128 MiB a plan may add.
    let (mut s, _, ids) = pieces_fixture(2);
    let name = "x".repeat(1024 * 1024);
    for i in 0..70 {
        s.edit.values.insert(format!("clip_fx.{}.{name}{i}", ids[1].0), -3.0);
    }
    // The copy lands on [12, 24), over the start of the clip at [20, 30).
    s.edit.selection = Range::new(0, 12);
    let mut e = Engine::new(s);
    e.execute("edit.duplicate", &json!({})).unwrap();
    let trimmed = e.session().find_clip(ids[1]).unwrap().1;
    assert_eq!((trimmed.start, trimmed.end()), (24, 30));
    assert_eq!(e.session().edit.values.len(), 70);
}

#[test]
fn planned_ids_reserve_nonclip_inventory_without_mutating_rejected_plans() {
    for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
        let (mut e, _, _, _) = fixture(false, false);
        let mut extra = e.session().sources[0].clone();
        extra.id = soundcraft_model::SourceId(50_000);
        e.session_mut().sources.push(extra);
        let before = e.session().clone();
        let old_ids: Vec<_> = before.all_clips().map(|c| c.id).collect();
        e.execute(command, &json!({"count": 1})).unwrap();
        let new_ids: Vec<_> = e.session().all_clips().filter(|c| !old_ids.contains(&c.id)).map(|c| c.id.0).collect();
        assert!(!new_ids.is_empty());
        assert!(new_ids.iter().all(|id| *id > 50_000));
        assert!(new_ids.iter().all(|id| *id < e.session().next_id));
        assert_eq!(e.session().sources, before.sources);
        assert!(e.undo());
        assert_eq!(e.session(), &before);
        for high in [50_000, u64::MAX - 1, u64::MAX] {
            let (mut e, audio, _, _) = fixture(false, false);
            let mut extra = e.session().sources[0].clone();
            extra.id = soundcraft_model::SourceId(high);
            e.session_mut().sources.push(extra);
            if high == 50_000 {
                e.session_mut().track_mut(audio).unwrap().playlist_mut().unwrap().clips[0].gain_db = f32::NAN;
            }
            e.execute("mix.volume", &json!({"track": audio, "db": -2.0})).unwrap();
            assert!(e.undo());
            assert!(e.can_redo());
            assert_refused(e, command, json!({"count": 1}));
        }
    }
}

#[test]
fn a_selection_through_a_processed_clip_copies_the_piece_like_copy() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let ramp: Vec<f32> = (0..4000).map(|n| (n % 251) as f32 / 251.0 - 0.5).collect();
    let source = io::add_source(&mut s, "ramp", AudioBuffer { sample_rate: 48_000, channels: vec![ramp.clone(), ramp] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    let mut clip = Clip::audio(id, "processed", source, 40, 0, 1000);
    clip.stretch = 1.5;
    clip.fade_in = soundcraft_model::Fade { len: 100, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    clip.fade_out = soundcraft_model::Fade { len: 100, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    clip.gain_env = vec![(0, 0.0), (999, -12.0)];
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.edit.selected_tracks = vec![track];
    // The middle of the clip: both edges of the piece are cuts, away from either fade.
    s.edit.selection = Range::new(300, 700);
    let mut e = Engine::new(s);
    let source_audio = soundcraft_mix::render_clips(e.session(), track, Range::new(300, 700));
    assert!(source_audio.iter().flatten().any(|x| *x != 0.0));
    e.execute("edit.duplicate", &json!({})).unwrap();
    let copy = e.session().track(track).unwrap().clips().iter().find(|c| c.start == 700 && c.id != id).unwrap().clone();
    assert_eq!(copy.length, 400);
    assert_eq!((copy.fade_in.len, copy.fade_out.len), (0, 0));
    let copied_audio = soundcraft_mix::render_clips(e.session(), track, Range::new(700, 1100));
    for (a, b) in source_audio.iter().flatten().zip(copied_audio.iter().flatten()) {
        assert!((a - b).abs() < 0.0001, "copied piece {b} != original {a}");
    }
    assert_eq!(e.undo_history().len(), 1);
}

/// Clip Gain and Playlists show the track's clips like the waveform does: the edits work there too.
#[test]
fn clip_gain_and_playlists_views_take_duplicate_and_repeat() {
    for view in ["clip_gain", "playlists"] {
        for command in ["edit.duplicate", "edit.repeat", "edit.duplicate_extend"] {
            let (mut e, audio, _, _) = fixture(false, true);
            e.execute("track.view", &json!({"tracks": [audio], "view": view})).unwrap();
            let before = e.session().track(audio).unwrap().clips().len();
            e.execute(command, &json!({})).unwrap_or_else(|err| panic!("{command} in {view}: {err}"));
            assert!(e.session().track(audio).unwrap().clips().len() > before, "{command} in {view} copied nothing");
        }
    }
}

/// Separate leaves the left piece's gain-line points past its new end; both pieces still copy, and
/// each copy sounds like its piece.
#[test]
fn pieces_left_by_separate_on_a_gain_line_still_duplicate() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ramp: Vec<f32> = (0..4000).map(|n| (n % 251) as f32 / 251.0 - 0.5).collect();
    let source = io::add_source(&mut s, "ramp", AudioBuffer { sample_rate: 48_000, channels: vec![ramp] }, None, FileFormat::Wav);
    let id = s.new_clip_id();
    let mut clip = Clip::audio(id, "lined", source, 0, 0, 1000);
    clip.gain_env = vec![(0, 0.0), (500, -6.0), (999, -12.0)];
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    s.edit.selected_tracks = vec![track];
    let mut e = Engine::new(s);
    e.execute("edit.separate", &json!({"tracks": [track], "at": 600})).unwrap();
    let left = e.session().track(track).unwrap().clips().iter().find(|c| c.start == 0).unwrap().clone();
    assert!(left.gain_env.iter().any(|&(at, _)| at > left.length), "the case under test: points past the left piece's end");
    for piece in [Range::new(0, 600), Range::new(600, 1000)] {
        let mut e = Engine::new(e.session().clone());
        e.session_mut().edit.selection = piece;
        let original = soundcraft_mix::render_clips(e.session(), track, piece);
        e.execute("edit.duplicate", &json!({})).unwrap_or_else(|err| panic!("{piece:?}: {err}"));
        let copied = soundcraft_mix::render_clips(e.session(), track, Range::new(piece.end, piece.end + piece.len()));
        for (a, b) in original.iter().flatten().zip(copied.iter().flatten()) {
            assert!((a - b).abs() < 0.0001, "{piece:?}: copy {b} != piece {a}");
        }
    }
}

#[test]
fn a_piece_that_keeps_a_clip_edge_keeps_that_edge_fade() {
    let (mut e, audio, _, _) = fixture(false, true);
    let s = e.session_mut();
    // The first audio clip runs 1200..1600; the selection keeps its start and cuts its end.
    let c = &mut s.track_mut(audio).unwrap().playlist_mut().unwrap().clips[0];
    c.fade_in = soundcraft_model::Fade { len: 50, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    c.fade_out = soundcraft_model::Fade { len: 50, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    s.edit.selection = Range::new(1100, 1400);
    s.edit.selected_tracks = vec![audio];
    e.execute("edit.duplicate", &json!({})).unwrap();
    let copy = e.session().track(audio).unwrap().clips().iter().find(|c| c.start == 1500).unwrap().clone();
    assert_eq!(copy.length, 200);
    assert_eq!((copy.fade_in.len, copy.fade_out.len), (50, 0));
}

#[test]
fn a_selected_clip_that_no_longer_exists_does_not_block_repeat() {
    let (mut e, audio, _, _) = fixture(false, true);
    let gone = e.session().track(audio).unwrap().clips()[0].id;
    e.session_mut().edit.selected_clips = vec![gone];
    e.execute("edit.clear", &json!({"tracks": [audio], "start": 1200, "end": 1600})).unwrap();
    assert!(e.session().find_clip(gone).is_none());
    e.execute("edit.repeat", &json!({"count": 2})).unwrap();
    assert!(!e.session().edit.selected_clips.contains(&gone));
}

#[test]
fn a_selection_through_a_midi_clip_copies_the_piece() {
    let (mut e, _, midi, _) = fixture(false, false);
    e.session_mut().midi_originals.clear();
    // The first MIDI clip runs 1000..3000; its one note starts at tick 10, just after the cut.
    e.execute("edit.duplicate", &json!({"tracks": [midi], "start": 1200, "end": 2800})).unwrap();
    let copy = e.session().track(midi).unwrap().clips().iter().find(|c| c.start == 2800).unwrap().clone();
    assert_eq!(copy.length, 1600);
    let ClipContent::Midi { sequence } = &copy.content else { panic!("not MIDI") };
    // The note keeps its place in time: its tick moves back by the part cut off the front.
    assert_eq!(sequence.notes.len(), 1);
    assert!(sequence.notes[0].start < 10, "note tick {} was not rebased", sequence.notes[0].start);
}

#[test]
fn a_piece_of_a_midi_clip_drops_the_events_after_it() {
    let (mut e, _, midi, _) = fixture(false, false);
    e.session_mut().midi_originals.clear();
    // Events in the second half of the first MIDI clip (1000..3000), past the piece repeated.
    let s = e.session();
    let late = s.tempo.samples_to_ticks(2500, s.sample_rate) - s.tempo.samples_to_ticks(1000, s.sample_rate);
    let clip = s.track(midi).unwrap().clips().iter().find(|c| c.start == 1000).unwrap().id;
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(clip).unwrap().content else { panic!("not MIDI") };
    sequence.notes.push(Note { pitch: 64, velocity: 90, release_velocity: 64, channel: 0, start: late, length: 30 });
    sequence.ctrls.push(CtrlEvent { tick: late, channel: 0, kind: CtrlKind::Cc(1), value: 20 });
    sequence.sysex.push(soundcraft_midi::SysExEvent { tick: late, status: 0xF0, data: vec![0x7D, 0x01, 0xF7] });
    e.execute("edit.duplicate", &json!({"tracks": [midi], "start": 1000, "end": 2000})).unwrap();
    let copy = e.session().track(midi).unwrap().clips().iter().find(|c| c.start == 2000 && c.id != clip).unwrap().clone();
    assert_eq!(copy.length, 1000);
    let ClipContent::Midi { sequence } = &copy.content else { panic!("not MIDI") };
    // The note at tick 10 and the controller at tick 0 are inside the piece; the late events are not.
    assert_eq!((sequence.notes.len(), sequence.ctrls.len(), sequence.sysex.len()), (1, 1, 0), "{sequence:?}");
}

#[test]
fn shuffle_toward_a_locked_barrier_keeps_the_automation_the_moved_clip_hears() {
    for command in ["edit.duplicate", "edit.repeat"] {
        // A clip at 100..200 moves to 200..300; its automation ramps from 150 up to the barrier at 500.
        let (mut e, track, _, _, moving) = barrier_fixture(1, false, true);
        let moving = moving.unwrap();
        let before = e.session().clone();
        e.execute(command, &json!({"count": 1})).unwrap();
        assert_eq!(e.session().find_clip(moving).unwrap().1.start, 200);
        let old_lanes = &before.track(track).unwrap().automation;
        let new_lanes = &e.session().track(track).unwrap().automation;
        for (old, new) in old_lanes.iter().zip(new_lanes) {
            for offset in [0, 1, 50, 51, 70, 99] {
                let (heard, was) = (new.value_at(200 + offset, 0.0), old.value_at(100 + offset, 0.0));
                assert!((heard - was).abs() < 0.00002, "{command} {:?} at {offset}: {heard} != {was}", old.param);
            }
            // The barrier and everything after it hear what they heard before.
            for at in [500, 501, 700, 900] {
                assert!((new.value_at(at, 0.0) - old.value_at(at, 0.0)).abs() < 0.00002, "{command} {:?} at {at}", old.param);
            }
        }
    }
}

#[test]
fn sysex_payloads_count_toward_the_plan_budget() {
    let (mut e, _, midi, _) = fixture(false, false);
    e.session_mut().midi_originals.clear();
    let clip = e.session().track(midi).unwrap().clips().iter().find(|c| c.start == 1000).unwrap().id;
    let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(clip).unwrap().content else { panic!("not MIDI") };
    // 256 KiB in one clip, copied 999 times, is far past the 128 MiB a plan may add.
    let mut data = vec![0x7D; 256 * 1024];
    data.push(0xF7);
    sequence.sysex.push(soundcraft_midi::SysExEvent { tick: 0, status: 0xF0, data });
    assert_refused(e, "edit.repeat", json!({"count": 999}));
}

/// A MIDI track holding one clip at `start..start + length` with the given notes, in a session at
/// `rate` and 120 BPM, with the clip's own span selected.
fn midi_fixture(rate: u32, start: i64, length: i64, notes: &[i64]) -> (Engine, TrackId, ClipId) {
    let mut s = Session::new("MIDI", SampleRate::new(rate).unwrap());
    let midi = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI"));
    let notes = notes.iter().map(|&tick| Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start: tick, length: 5 }).collect();
    let id = s.new_clip_id();
    s.track_mut(midi).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "MIDI", start, length, Sequence { notes, ..Default::default() }));
    s.edit.selected_tracks = vec![midi];
    s.edit.selection = Range::new(start, start + length);
    (Engine::new(s), midi, id)
}

fn copy_notes(e: &Engine, track: TrackId, at: i64) -> Vec<i64> {
    let copy = e.session().track(track).unwrap().clips().iter().find(|c| c.start == at).unwrap().clone();
    let ClipContent::Midi { sequence } = &copy.content else { panic!("not MIDI") };
    sequence.notes.iter().map(|n| n.start).collect()
}

#[test]
fn a_midi_clip_trimmed_without_cutting_its_events_still_duplicates() {
    // Trim End keeps the sequence; the hidden note past the end goes with a whole copy.
    let s = Session::new("MIDI", SampleRate::new(48_000).unwrap());
    let late = s.tempo.samples_to_ticks(1500, s.sample_rate);
    let (mut e, midi, _) = midi_fixture(48_000, 0, 1000, &[10, late]);
    e.execute("edit.duplicate", &json!({})).unwrap();
    assert_eq!(copy_notes(&e, midi, 1000), vec![10, late]);
}

/// A whole copy whose origin rounds to another tick than the original's still hides an event that
/// was hidden past the original's end (48 kHz, 120 BPM: a note at tick 4 lies past a 98-sample clip,
/// and a copy at 110 would play it at tick 8, inside the copy).
#[test]
fn a_hidden_midi_event_stays_hidden_in_a_copy_that_rounds_to_another_tick() {
    let (mut e, midi, _) = midi_fixture(48_000, 0, 98, &[4]);
    let s = e.session();
    assert!(s.tempo.tick_to_samples(4, s.sample_rate) >= 98, "the case under test: the note is hidden");
    e.execute("edit.duplicate", &json!({"start": 0, "end": 110})).unwrap();
    let s = e.session();
    let base = s.tempo.samples_to_ticks(110, s.sample_rate);
    let notes = copy_notes(&e, midi, 110);
    assert_eq!(notes.len(), 1, "the hidden note goes with the whole copy");
    for tick in notes {
        assert!(s.tempo.tick_to_samples(base + tick, s.sample_rate) >= 110 + 98, "the note plays inside the copy at tick {tick}");
    }
}

/// The saved performance of a copy, whole or of the clip's end, hides what the clip's end hid too.
#[test]
fn a_hidden_event_of_the_performance_stays_hidden_in_every_copy() {
    // Where the selection starts and ends decides how the copy's start rounds.
    for (start, end) in (0..60).flat_map(|start| (98..128).map(move |end| (start, end))) {
        let (mut e, midi, id) = midi_fixture(48_000, 0, 98, &[1]);
        let ctrl = soundcraft_midi::CtrlEvent { tick: 4, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(1), value: 1 };
        let sysex = soundcraft_midi::SysExEvent { tick: 4, status: 0xF0, data: vec![0x7D, 1, 0xF7] };
        let s = e.session_mut();
        let ClipContent::Midi { sequence } = &s.find_clip(id).unwrap().1.content else { panic!("not MIDI") };
        let mut played = sequence.clone();
        played.notes[0].start = 4;
        played.ctrls.push(ctrl);
        played.sysex.push(sysex);
        s.midi_originals.insert(id.0, played);
        assert!(s.tempo.tick_to_samples(4, s.sample_rate) >= 98, "the case under test: the events are hidden");
        e.execute("edit.duplicate", &json!({"start": start, "end": end})).unwrap();
        let s = e.session();
        let copy = s.track(midi).unwrap().clips().iter().find(|c| c.start >= end).unwrap();
        let base = s.tempo.samples_to_ticks(copy.start, s.sample_rate);
        let kept = &s.midi_originals[&copy.id.0];
        let ticks = [kept.ctrls[0].tick, kept.sysex[0].tick].into_iter().chain(kept.notes.iter().map(|n| n.start));
        for tick in ticks {
            assert!(s.tempo.tick_to_samples(base + tick, s.sample_rate) >= copy.end(), "{start} to {end}: tick {tick} would sound");
        }
    }
}

/// A note shown inside the copied piece but played after it is pulled back inside the copy, however the copy's
/// start rounds.
#[test]
fn a_note_of_the_performance_stays_inside_the_copied_piece() {
    for (start, delay) in (40..100).flat_map(|start| [-1, 0, 1].map(|delay| (start, delay))) {
        let (mut e, midi, id) = midi_fixture(44_100, 0, 20_000, &[50]);
        let s = e.session_mut();
        s.edit.values.insert(format!("rtp.{}.delay", midi.0), delay as f64);
        let ClipContent::Midi { sequence } = &s.find_clip(id).unwrap().1.content else { panic!("not MIDI") };
        let mut played = sequence.clone();
        played.notes[0].start = 600;
        s.midi_originals.insert(id.0, played);
        e.execute("edit.duplicate", &json!({"start": start, "end": 10_000 + start / 7})).unwrap();
        let s = e.session();
        let copy = s.track(midi).unwrap().clips().iter().find(|c| c.start >= 10_000 && c.id != id).unwrap();
        let notes = &s.midi_originals[&copy.id.0].notes;
        assert_eq!(notes.len(), 1);
        let base = s.tempo.samples_to_ticks(copy.start, s.sample_rate);
        let plays = base + soundcraft_mix::delayed_tick(notes[0].start, delay);
        assert!(s.tempo.tick_to_samples(plays, s.sample_rate) < copy.end(), "from {start}, delay {delay}: the note is lost");
    }
}

/// A copied piece plays a note of the performance when the original does, after the track's real-time delay, and
/// a note the clip's end hides stays hidden.
#[test]
fn a_note_of_the_performance_plays_in_the_copied_piece_as_in_the_original() {
    // The clip ends at tick 1000 and the piece at tick 950.
    for (delay, played, plays) in [(200, 900, None), (-2, 951, Some(949)), (-2, 940, Some(938))] {
        let (mut e, midi, id) = midi_fixture(48_000, 0, 25_000, &[900]);
        let s = e.session_mut();
        s.edit.values.insert(format!("rtp.{}.delay", midi.0), delay as f64);
        let ClipContent::Midi { sequence } = &s.find_clip(id).unwrap().1.content else { panic!("not MIDI") };
        let mut performance = sequence.clone();
        performance.notes[0].start = played;
        s.midi_originals.insert(id.0, performance);
        e.execute("edit.duplicate", &json!({"start": 0, "end": 23_750})).unwrap();
        let s = e.session();
        let copy = s.track(midi).unwrap().clips().iter().find(|c| c.start == 23_750).unwrap();
        let tick = soundcraft_mix::delayed_tick(s.midi_originals[&copy.id.0].notes[0].start, delay);
        let inside = tick * 25 < copy.length;
        assert_eq!(inside.then_some(tick), plays, "played at {played}, delay {delay}");
    }
}

/// The track's real-time delay decides what is hidden, as in playback: with -1 tick the note at
/// tick 4 plays inside the 98-sample clip and must still play inside the copy; with +1 the note at
/// tick 3 plays past the end and must stay past the copy's end.
#[test]
fn hidden_midi_events_in_a_copy_follow_the_tracks_real_time_delay() {
    for (delay, tick, audible) in [(-1.0, 4, true), (1.0, 3, false)] {
        let (mut e, midi, _) = midi_fixture(48_000, 0, 98, &[tick]);
        e.session_mut().edit.values.insert(format!("rtp.{}.delay", midi.0), delay);
        let plays_inside = |e: &Engine, start: i64, tick: i64| {
            let s = e.session();
            let at = s
                .tempo
                .tick_to_samples(s.tempo.samples_to_ticks(start, s.sample_rate) + soundcraft_mix::delayed_tick(tick, delay as i64), s.sample_rate);
            at < start + 98
        };
        assert_eq!(plays_inside(&e, 0, tick), audible, "the case under test, delay {delay}");
        e.execute("edit.duplicate", &json!({"start": 0, "end": 110})).unwrap();
        let notes = copy_notes(&e, midi, 110);
        assert_eq!(notes.len(), 1, "delay {delay}");
        assert_eq!(plays_inside(&e, 110, notes[0]), audible, "delay {delay}: the copy plays it as the original does");
        if audible {
            assert_eq!(notes[0], tick, "a note the original plays is not moved");
        }
    }
}

/// Playback delays SysEx, but export keeps it by its plain tick. At 48 kHz, 120 BPM, a SysEx event at tick 3 in a 98-sample clip exports;
/// with the track delayed by +1 its copy in a 110-sample duplicate must export as well.
#[test]
fn sysex_in_a_copy_is_exported_whatever_the_tracks_real_time_delay() {
    let (mut e, midi, id) = midi_fixture(48_000, 0, 98, &[]);
    e.session_mut().edit.values.insert(format!("rtp.{}.delay", midi.0), 1.0);
    let clip = e.session_mut().track_mut(midi).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == id).unwrap();
    let ClipContent::Midi { sequence } = &mut clip.content else { panic!("not MIDI") };
    sequence.sysex.push(soundcraft_midi::SysExEvent { tick: 3, status: 0xF0, data: vec![0x7D, 1, 0xF7] });
    let exported = |e: &Engine| {
        let smf = soundcraft_midi::read_smf(&io::export_midi(e, None).unwrap()).unwrap();
        smf.tracks.into_iter().map(|t| t.sequence.sysex.len()).sum::<usize>()
    };
    let before = exported(&e);
    assert_eq!(before, 1, "the original exports its SysEx");
    e.execute("edit.duplicate", &json!({"start": 0, "end": 110})).unwrap();
    assert!(exported(&e) > before, "the copy's SysEx exports too");
}

#[test]
fn midi_events_inside_the_source_piece_stay_in_its_copy() {
    // At 44.1 kHz the source piece and its copy round to different tick widths; a note that plays
    // inside the source piece plays inside the copy too.
    let s = Session::new("MIDI", SampleRate::new(44_100).unwrap());
    let tick = s.tempo.samples_to_ticks(988, s.sample_rate);
    for (length, range) in [(1100, json!({"start": 0, "end": 1000})), (1000, json!({}))] {
        let (mut e, midi, _) = midi_fixture(44_100, 0, length, &[tick]);
        e.execute("edit.duplicate", &range).unwrap();
        assert_eq!(copy_notes(&e, midi, 1000), vec![tick], "clip length {length}");
    }
}

#[test]
fn a_midi_event_inside_the_selection_stays_in_the_kept_piece_and_its_copy() {
    // At 44.1 kHz the note at tick 44 plays at sample 1011, inside [0, 1017), though the selection
    // rounds to 44 ticks. It must stay in the piece kept in place and come along in the copy.
    let s = Session::new("MIDI", SampleRate::new(44_100).unwrap());
    let (tick, end) = (44, 1017);
    assert!(s.tempo.tick_to_samples(tick, s.sample_rate) < end);
    let (mut e, midi, _) = midi_fixture(44_100, 0, 1100, &[tick]);
    e.execute("edit.duplicate", &json!({"start": 0, "end": end})).unwrap();
    assert_eq!(copy_notes(&e, midi, 0), vec![tick], "kept piece");
    assert_eq!(copy_notes(&e, midi, end), vec![tick], "copy");
}

#[test]
fn shuffle_assigns_midi_events_to_only_one_side_of_the_split() {
    // Synthetic 44.1 kHz fixture: tick 44 plays before sample 1017 even though that cut
    // rounds to tick 44. Tick 45 is also used to put an event exactly on a second cut.
    let (before, after) = (44, 45);
    let s = Session::new("MIDI", SampleRate::new(44_100).unwrap());
    let after_sample = s.tempo.tick_to_samples(after, s.sample_rate);
    assert!(s.tempo.tick_to_samples(before, s.sample_rate) < 1017 && 1017 < after_sample);
    assert_eq!(s.tempo.samples_to_ticks(1017, s.sample_rate), before);

    for (command, copies) in [("edit.duplicate", 1), ("edit.repeat", 2)] {
        for end in [1017, after_sample] {
            let (mut e, midi, id) = midi_fixture(44_100, 0, 1100, &[before, after]);
            e.session_mut().edit.edit_mode = EditMode::Shuffle;
            let clip = e.session_mut().track_mut(midi).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == id).unwrap();
            let ClipContent::Midi { sequence } = &mut clip.content else { panic!("not MIDI") };
            for (tick, value) in [(before, 20), (after, 30)] {
                sequence.ctrls.push(CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(1), value });
                sequence.sysex.push(soundcraft_midi::SysExEvent { tick, status: 0xF0, data: vec![0x7D, value as u8, 0xF7] });
            }
            e.execute(command, &json!({"start": 0, "end": end, "count": copies})).unwrap();
            let clips = e.session().track(midi).unwrap().clips();
            assert_eq!(clips.len(), copies + 2);
            for i in 0..=copies + 1 {
                let at = end * i as i64;
                let clip = clips.iter().find(|c| c.start == at).unwrap();
                let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
                let (tick, value) = if i <= copies { (before, 20) } else { (after - s.tempo.samples_to_ticks(end, s.sample_rate), 30) };
                assert_eq!(sequence.notes.iter().map(|n| n.start).collect::<Vec<_>>(), [tick], "{command} cut {end}, clip at {at}");
                assert_eq!(
                    sequence.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(),
                    [(tick, value)],
                    "{command} cut {end}, clip at {at}"
                );
                assert_eq!(
                    sequence.sysex.iter().map(|e| (e.tick, e.data.as_slice())).collect::<Vec<_>>(),
                    [(tick, [0x7D, value as u8, 0xF7].as_slice())],
                    "{command} cut {end}, clip at {at}"
                );
            }
        }
    }
}

#[test]
fn a_midi_event_at_clip_start_survives_an_off_grid_clip_split() {
    // Synthetic fixture: the uncut clip starts between ticks. Its tick-zero event
    // belongs to that clip, even when the tempo map rounds the clip origin earlier.
    let (start, end) = (100, 600);
    let (mut e, midi, _) = midi_fixture(44_100, start, 1000, &[0]);
    let s = e.session();
    let base = s.tempo.samples_to_ticks(start, s.sample_rate);
    assert!(s.tempo.tick_to_samples(base, s.sample_rate) < start);
    e.session_mut().edit.edit_mode = EditMode::Shuffle;
    e.execute("edit.duplicate", &json!({"start": start, "end": end})).unwrap();
    assert_eq!(copy_notes(&e, midi, start), [0], "kept piece");
    assert_eq!(copy_notes(&e, midi, end), [0], "copy");
    assert!(copy_notes(&e, midi, end + (end - start)).is_empty(), "moved suffix");
}

#[test]
fn a_piece_that_ends_at_the_clip_end_leaves_hidden_events_behind() {
    // A trimmed clip keeps a note hidden past its end; a piece cut from its tail is not the whole
    // clip, so the copy holds only the notes inside the piece.
    let s = Session::new("MIDI", SampleRate::new(48_000).unwrap());
    let (seen, hidden) = (s.tempo.samples_to_ticks(625, s.sample_rate), s.tempo.samples_to_ticks(1500, s.sample_rate));
    let (mut e, midi, _) = midi_fixture(48_000, 0, 1000, &[seen, hidden]);
    e.execute("edit.duplicate", &json!({"start": 500, "end": 1000})).unwrap();
    let cut = s.tempo.samples_to_ticks(500, s.sample_rate);
    assert_eq!(copy_notes(&e, midi, 1000), vec![seen - cut]);
}

#[test]
fn a_selected_folder_is_skipped_and_a_folder_alone_is_refused() {
    // Select All selects folders too; a folder can't hold clips, so the edit goes on without it.
    let (mut plain, audio, midi, _) = fixture(false, false);
    plain.execute("edit.duplicate", &json!({})).unwrap();
    let (mut e, _, _, _) = fixture(false, false);
    let folder = e.session_mut().add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
    e.session_mut().edit.selected_tracks.push(folder);
    e.execute("edit.duplicate", &json!({})).unwrap();
    // Clip ids may differ (the folder takes an id); positions and content must not.
    let shape = |e: &Engine, id| e.session().track(id).unwrap().clips().iter().map(|c| (c.start, c.length, c.content.clone())).collect::<Vec<_>>();
    for id in [audio, midi] {
        assert_eq!(shape(&e, id), shape(&plain, id));
    }
    let (mut alone, _, _, _) = fixture(false, false);
    let folder = alone.session_mut().add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
    alone.session_mut().edit.selected_tracks = vec![folder];
    assert_refused(alone, "edit.duplicate", json!({}));
}

#[test]
fn a_midi_track_in_regions_view_repeats() {
    let (mut e, midi, _) = midi_fixture(48_000, 0, 1000, &[10]);
    e.session_mut().track_mut(midi).unwrap().view = "regions".into();
    e.execute("edit.duplicate", &json!({})).unwrap();
    assert_eq!(copy_notes(&e, midi, 1000), vec![10]);
}

#[test]
fn empty_automation_lanes_do_not_use_up_the_event_budget() {
    // 334 empty lanes, each charged 3000 events for 999 copies it never makes, passed the limit.
    let mut s = Session::default();
    let tracks: Vec<TrackId> = (0..334)
        .map(|_| {
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            s.track_mut(id).unwrap().automation.push(AutomationLane::new(AutoParam::Volume));
            id
        })
        .collect();
    s.edit.selected_tracks = tracks;
    s.edit.selection = Range::new(0, 100);
    s.edit.automation_follows_edit = true;
    let mut e = Engine::new(s);
    assert_eq!(e.execute("edit.repeat", &json!({"count": 999})).unwrap()["repeats"], 999);
}

#[test]
fn a_sysex_event_before_tick_zero_is_refused_like_a_note_or_controller() {
    let sysex = || soundcraft_midi::SysExEvent { tick: -1, status: 0xF0, data: vec![0x7D, 0x01, 0xF7] };
    // A whole-clip copy and a piece copy of a clip holding the event: each is refused with nothing changed, as a
    // negative note or controller tick is. (A saved performance may hold one, which a start trim cut off.)
    for piece in [false, true] {
        let (mut e, midi, id) = midi_fixture(48_000, 0, 1000, &[10]);
        let clip = e.session_mut().track_mut(midi).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == id).unwrap();
        let ClipContent::Midi { sequence } = &mut clip.content else { panic!("not MIDI") };
        sequence.sysex.push(sysex());
        let end = if piece { 500 } else { 1000 };
        assert_refused(e, "edit.duplicate", json!({"start": 0, "end": end}));
    }
}

/// Playback delays SysEx by the track's real-time delay: a message that the clip's end hides then must not play in a copy.
#[test]
fn a_sysex_event_the_delay_hides_stays_hidden_in_every_copy() {
    for start in 0..60 {
        let (mut e, midi, id) = midi_fixture(48_000, start, 1098, &[]);
        let s = e.session_mut();
        s.edit.values.insert(format!("rtp.{}.delay", midi.0), 40.0);
        let ClipContent::Midi { sequence } = &mut s.find_clip_mut(id).unwrap().content else { panic!("not MIDI") };
        sequence.sysex.push(soundcraft_midi::SysExEvent { tick: 3 + i64::from(start % 2 == 0), status: 0xF0, data: vec![0x7D, 1, 0xF7] });
        let end = start + 1098;
        let plays = |s: &Session, c: &Clip| {
            let ClipContent::Midi { sequence } = &c.content else { panic!("not MIDI") };
            let tick = s.tempo.samples_to_ticks(c.start, s.sample_rate) + soundcraft_mix::delayed_tick(sequence.sysex[0].tick, 40);
            s.tempo.tick_to_samples(tick, s.sample_rate) < c.end()
        };
        let before = plays(e.session(), e.session().find_clip(id).unwrap().1);
        e.execute("edit.duplicate", &json!({"start": start, "end": end})).unwrap();
        let s = e.session();
        let copy = s.track(midi).unwrap().clips().iter().find(|c| c.start >= end).unwrap();
        assert!(before || !plays(s, copy), "from {start}: silent in the original, sent in the copy");
    }
}
