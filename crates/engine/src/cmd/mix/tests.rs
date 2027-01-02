use super::*;
use craft_audio::AudioBuffer;
use soundcraft_dsp::Plugin;
use soundcraft_model::{ChannelFormat, Clip, INSTRUMENT_AUTO_SLOT, Route, SourceAudio, SourceId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

fn rms_db(before: &[f32], after: &[f32]) -> f32 {
    let energy = |xs: &[f32]| xs.iter().map(|x| x * x).sum::<f32>() / xs.len().max(1) as f32;
    10.0 * (energy(after).max(1e-20) / energy(before).max(1e-20)).log10()
}

fn tone_session(points: &[(i64, f32)]) -> (Engine, TrackId) {
    let mut s = Session::default();
    let n = 8192;
    let tone: Vec<f32> = (0..n).map(|i| (i as f32 * 0.07).sin() * 0.25).collect();
    s.pool.insert(SourceId(910), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(910), 0, 0, n));
    s.track_mut(t).unwrap().mixer.volume_db = -3.0;
    for &(at, value) in points {
        s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, value);
    }
    s.edit.selected_tracks = vec![t];
    s.edit.selection = Range::new(2048, 6144);
    (Engine::new(s), t)
}

fn rendered(s: &Session) -> Vec<f32> {
    soundcraft_mix::render_range(s, Range::new(0, 8192), 1024).into_iter().next().unwrap_or_default()
}

fn convert(e: &mut Engine, t: TrackId, start: i64, end: i64) {
    e.session_mut().edit.selection = Range::new(start, end);
    e.execute("automation.volume_to_clip_gain", &json!({"track": t.0, "start": start, "end": end})).unwrap();
}

#[test]
fn partial_volume_to_clip_gain_keeps_each_region() {
    let points = [(0, -6.0), (2048, -6.0), (4096, -6.0), (6144, -6.0), (8192, -6.0)];
    let (mut e, t) = tone_session(&points);
    let before = rendered(e.session());
    convert(&mut e, t, 2048, 6144);
    let after = rendered(e.session());
    for (start, end) in [(0, 2048), (2048, 6144), (6144, 8192)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.02, "constant {start}..{end} changed by {delta} dB");
    }
    let tr = e.session().track(t).unwrap();
    assert!((tr.mixer.volume_db + 3.0).abs() < 1e-5);
    let lane = tr.lane(&AutoParam::Volume).unwrap();
    assert!((lane.value_at(100, 0.0) + 6.0).abs() < 1e-3);
    assert!((lane.value_at(3000, 0.0) + 3.0).abs() < 1e-3);
    assert!((lane.value_at(7000, 0.0) + 6.0).abs() < 1e-3);

    let (mut e, t) = tone_session(&[]);
    let before = rendered(e.session());
    convert(&mut e, t, 2048, 6144);
    let after = rendered(e.session());
    let diff = before.iter().zip(&after).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-5, "no lane changed a sample by {diff}");

    let (mut e, t) = tone_session(&points);
    let before = rendered(e.session());
    convert(&mut e, t, 0, 8193);
    let after = rendered(e.session());
    let diff = before.iter().zip(&after).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-4, "full selection changed a sample by {diff}");
    assert!(e.session().track(t).unwrap().lane(&AutoParam::Volume).is_none_or(|l| l.points.is_empty()));

    for points in
        [[(0, -12.0), (2048, -9.0), (4096, -6.0), (6144, -3.0), (8192, 0.0)], [(0, -12.0), (2048, -6.0), (4096, -12.0), (6144, -6.0), (8192, -12.0)]]
    {
        let (mut e, t) = tone_session(&points);
        let before = rendered(e.session());
        convert(&mut e, t, 2048, 6144);
        let after = rendered(e.session());
        for (start, end) in [(0, 2048), (6144, 8192)] {
            let delta = rms_db(&before[start..end], &after[start..end]);
            assert!(delta.abs() < 0.02, "outside {start}..{end} changed by {delta} dB for {points:?}");
        }
        let delta = rms_db(&before[2048..6144], &after[2048..6144]);
        assert!(delta.abs() < 0.15, "inside changed by {delta} dB for {points:?}");
    }
}

#[test]
fn lane_points_all_inside_the_selection_keep_the_outside_level() {
    let (mut e, t) = tone_session(&[(2048, -9.0), (6143, -9.0)]);
    let before = rendered(e.session());
    convert(&mut e, t, 2048, 6144);
    let after = rendered(e.session());
    for (start, end) in [(0, 2000), (2048, 6144), (6200, 8192)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.05, "{start}..{end} changed by {delta} dB");
    }
}

#[test]
fn set_point_from_drops_the_points_in_between() {
    let (mut e, t) = tone_session(&[(100, -20.0), (150, -20.0), (200, -20.0), (250, -20.0), (300, -20.0)]);
    e.execute("automation.set_point", &json!({"track": t.0, "from": 100, "at": 250, "value": 0.0})).unwrap();
    // A loop wrap: `from` lies after `at`, so nothing goes.
    e.execute("automation.set_point", &json!({"track": t.0, "from": 400, "at": 50, "value": -6.0})).unwrap();
    let lane = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    let points: Vec<(i64, f32)> = lane.points.iter().map(|p| (p.at, p.value)).collect();
    assert_eq!(points, [(50, -6.0), (100, -20.0), (250, 0.0), (300, -20.0)]);
}

#[test]
fn clip_gain_points_inside_the_selection_are_kept() {
    let (mut e, t) = tone_session(&[(0, -6.0), (8192, -6.0)]);
    let clip = e.session().track(t).unwrap().clips()[0].id;
    e.session_mut().find_clip_mut(clip).unwrap().gain_env = vec![(3000, 0.0), (4000, -20.0), (5000, 0.0)];
    let before = rendered(e.session());
    convert(&mut e, t, 2048, 6144);
    let after = rendered(e.session());
    for (start, end) in [(2048, 3000), (3500, 4500), (5000, 6144)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.2, "{start}..{end} changed by {delta} dB");
    }
}

#[test]
fn clip_gain_to_volume_keeps_the_existing_lane() {
    let clip_gain_to_volume = |points: &[(i64, f32)], env: Vec<(i64, f32)>| {
        let (mut e, t) = tone_session(points);
        let clip = e.session().track(t).unwrap().clips()[0].id;
        let c = e.session_mut().find_clip_mut(clip).unwrap();
        c.gain_db = 6.0;
        c.gain_env = env;
        let before = rendered(e.session());
        e.execute("automation.clip_gain_to_volume", &json!({"track": t.0, "start": 0, "end": 8192})).unwrap();
        let after = rendered(e.session());
        assert!(e.session().find_clip(clip).unwrap().1.gain_db == 0.0);
        (before, after)
    };
    let (before, after) = clip_gain_to_volume(&[(0, -6.0), (8192, -6.0)], Vec::new());
    let delta = rms_db(&before, &after);
    assert!(delta.abs() < 0.02, "level changed by {delta} dB");

    // A moving lane keeps its shape, and its points inside the clip carry the gain.
    let (before, after) = clip_gain_to_volume(&[(0, -12.0), (4096, -6.0), (8192, -12.0)], Vec::new());
    for (start, end) in [(0, 2048), (2048, 4096), (4096, 6144), (6144, 8192)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.1, "{start}..{end} changed by {delta} dB");
    }

    // The clip's own gain envelope rides on the lane value as well.
    let (before, after) = clip_gain_to_volume(&[(0, -6.0), (8192, -6.0)], vec![(2000, 0.0), (6000, -10.0)]);
    for (start, end) in [(3900, 4100), (5000, 5200)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.2, "{start}..{end} changed by {delta} dB");
    }
}

#[test]
fn clip_gain_to_volume_holds_the_envelope_ends_out_to_the_clip_edges() {
    let (mut e, t) = tone_session(&[(0, -6.0), (8192, -6.0)]);
    let clip = e.session().track(t).unwrap().clips()[0].id;
    let c = e.session_mut().find_clip_mut(clip).unwrap();
    c.gain_db = 6.0;
    c.gain_env = vec![(2000, 0.0), (6000, -10.0)];
    let before = rendered(e.session());
    e.execute("automation.clip_gain_to_volume", &json!({"track": t.0, "start": 0, "end": 8192})).unwrap();
    let after = rendered(e.session());
    for (start, end) in [(0, 1000), (1000, 2000), (6000, 7000), (7000, 8192)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.2, "{start}..{end} changed by {delta} dB");
    }
}

#[test]
fn clip_gain_to_volume_leaves_audio_outside_the_clip_alone() {
    // Three clips in a row; only the middle one is converted, and the lane extends past it on both sides.
    let (mut e, t) = tone_session(&[(0, -6.0), (16384, -6.0)]);
    let (middle, last) = (e.session_mut().new_clip_id(), e.session_mut().new_clip_id());
    let pl = e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap();
    if let Some(c) = pl.clips.first_mut() {
        c.length = 2048;
    }
    pl.clips.push(Clip::audio(middle, "mid", SourceId(910), 2048, 2048, 4096));
    pl.clips.push(Clip::audio(last, "end", SourceId(910), 6144, 6144, 2048));
    e.session_mut().find_clip_mut(middle).unwrap().gain_db = 6.0;
    let before = rendered(e.session());
    e.execute("automation.clip_gain_to_volume", &json!({"track": t.0, "start": 2048, "end": 6144})).unwrap();
    let after = rendered(e.session());
    assert!(e.session().find_clip(middle).unwrap().1.gain_db == 0.0);
    for (start, end) in [(0, 2040), (2056, 6136), (6152, 8192)] {
        let delta = rms_db(&before[start..end], &after[start..end]);
        assert!(delta.abs() < 0.1, "{start}..{end} changed by {delta} dB");
    }
}

#[test]
fn insert_params_rejects_unknown_and_non_numeric_keys() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "gain"})).unwrap();
    fn gain(e: &Engine) -> f32 {
        e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params["gain"]
    }

    // A typo names no parameter: the call fails and says which key.
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain_db": -14.0}})).unwrap_err();
    assert!(err.to_string().contains("gain_db"), "{err}");

    // Mixed keys fail as a whole and change nothing.
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": -14.0, "width": 1.0}})).unwrap_err();
    assert!(err.to_string().contains("width"), "{err}");
    assert_eq!(gain(&e), 0.0);

    // Non-numeric and non-finite values are rejected too.
    assert!(e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": "loud"}})).is_err());
    assert!(e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": null}})).is_err());
    assert_eq!(gain(&e), 0.0);

    // Correct keys still apply, clamped to the parameter range.
    let r = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": -14.0}})).unwrap();
    assert_eq!(r["set"], 1);
    assert_eq!(gain(&e), -14.0);
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": 999.0}})).unwrap();
    assert_eq!(gain(&e), 24.0);

    // Empty params with a preset name still recall (the rename path).
    e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {}, "preset": "Saved"})).unwrap();
    assert_eq!(e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, "Saved");
}

#[test]
fn automation_writes_reject_a_parameter_the_plugin_does_not_have() {
    for cmd in ["automation.set_point", "automation.write_range"] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        let (t, other) = (e.session().tracks[0].id, e.session().tracks[1].id);
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
        e.execute("mix.insert", &json!({"track": other.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
        let lane = |e: &Engine, track: TrackId, id: &str| e.session().track(track).and_then(|tr| tr.lane(&AutoParam::parse(id)?)).cloned();
        let p = |tracks: &[TrackId], id: &str| json!({"tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>(), "param": id, "at": 0, "start": 0, "end": 48_000, "value": -6.0});

        // A typo names no parameter of the plug-in in that slot: the call fails and says which id.
        let err = e.execute(cmd, &p(&[t], "plugin:a:gain_db")).unwrap_err();
        assert!(err.to_string().contains("gain_db"), "{cmd}: {err}");
        assert!(lane(&e, t, "plugin:a:gain_db").is_none(), "{cmd}: a refused write makes no lane");

        // One track without the parameter fails the whole call: the track before it is not written.
        let err = e.execute(cmd, &p(&[t, other], "plugin:a:gain")).unwrap_err();
        assert!(err.to_string().contains("eq_7band"), "{cmd}: {err}");
        assert!(lane(&e, t, "plugin:a:gain").is_none(), "{cmd}: nothing is written when one track is refused");

        // A parameter the plug-in has is still written.
        e.execute(cmd, &p(&[t], "plugin:a:gain")).unwrap();
        assert_eq!(lane(&e, t, "plugin:a:gain").map(|l| l.value_at(0, 0.0)), Some(-6.0), "{cmd}");
    }
}

#[test]
fn write_to_all_enabled_writes_every_panner_the_track_has() {
    let mut e = Engine::default();
    for (format, panners) in [("mono", 1), ("stereo", 2)] {
        e.execute("track.new", &json!({"format": format})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        let pans = &[0.25, -0.5][..panners];
        for (index, pan) in pans.iter().enumerate() {
            e.execute("mix.pan", &json!({"track": t.0, "index": index, "pan": pan})).unwrap();
        }
        e.execute("edit.select", &json!({"start": 0, "end": 48_000})).unwrap();
        e.execute("automation.write_to_all", &json!({"track": t.0})).unwrap();
        let tr = e.session().track(t).unwrap();
        let written: Vec<_> = (0..2).map(|i| tr.lane(&AutoParam::Pan(i)).map(|l| l.value_at(24_000, 0.0))).collect();
        let expected: Vec<_> = (0..2).map(|i| pans.get(i).copied()).collect();
        assert_eq!(written, expected, "{format}");
    }
}

#[test]
fn write_to_all_enabled_adds_no_right_panner_lane_to_a_track_the_mix_does_not_pan() {
    for kind in ["master", "vca"] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": kind, "format": "stereo"})).unwrap();
        let t = e.session().tracks.last().unwrap().id;
        e.execute("edit.select", &json!({"start": 0, "end": 48_000})).unwrap();
        e.execute("automation.write_to_all", &json!({"track": t.0})).unwrap();
        assert!(e.session().track(t).unwrap().lane(&AutoParam::Pan(1)).is_none(), "{kind}");
    }
}

#[test]
fn copy_to_send_rejects_an_invalid_send_slot() {
    let mut e = crate::demo::demo_engine();
    let history = e.undo_history().len();
    let lanes = |e: &Engine| e.session().tracks.iter().filter(|t| t.lane(&AutoParam::SendLevel(0)).is_some_and(|l| !l.points.is_empty())).count();
    let before = lanes(&e);
    for bad_params in [json!({"track": "Snare", "send": 99}), json!({"track": "Snare", "send": "zz"})] {
        let r = e.execute("automation.copy_to_send", &bad_params);
        assert!(r.is_err(), "{bad_params} accepted: {r:?}");
        assert_eq!(e.undo_history().len(), history, "{bad_params} pushed an undo step");
        assert_eq!(lanes(&e), before, "{bad_params} edited Send A");
    }
    // No `send` (the menu item's call) still means Send A.
    e.execute("automation.copy_to_send", &json!({"track": "Snare"})).unwrap();
    assert_eq!(lanes(&e), before + 1);
    // A valid slot still copies.
    e.execute("automation.copy_to_send", &json!({"track": "Snare", "send": "a"})).unwrap();
    assert_eq!(lanes(&e), before + 1);
}

/// The send follows the volume from then on: nothing of the curve it had stays in between.
#[test]
fn copy_to_send_replaces_the_curve_of_the_send() {
    let mut e = crate::demo::demo_engine();
    let t = e.session().track_by_name("Snare").unwrap().id;
    e.execute("automation.set_point", &json!({"track": t.0, "param": "send_a_level", "at": 200, "value": -40.0})).unwrap();
    let send = |e: &Engine| e.session().track(t).unwrap().lane(&AutoParam::SendLevel(0)).unwrap().points.clone();
    e.execute("automation.copy_to_send", &json!({"track": t.0})).unwrap();
    let fader = e.session().track(t).unwrap().mixer.volume_db;
    assert_eq!(send(&e).iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0, fader)], "without volume automation");

    for (at, value) in [(100, -10.0), (300, -2.0)] {
        e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": at, "value": value})).unwrap();
    }
    e.execute("automation.copy_to_send", &json!({"track": t.0})).unwrap();
    assert_eq!(send(&e), e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().points);
}

/// A curve for an empty slot would show nowhere, and take over a send put there later.
#[test]
fn copy_to_send_leaves_a_track_without_that_send_alone() {
    let mut e = crate::demo::demo_engine();
    let r = e.execute("automation.copy_to_send", &json!({"tracks": ["Kick", "Snare"]})).unwrap();
    let id = |name: &str| e.session().track_by_name(name).unwrap().id;
    assert_eq!(r, json!({"tracks": [id("Snare")], "slot": 0, "skipped": [id("Kick")]}));
    assert!(e.session().track_by_name("Kick").unwrap().lane(&AutoParam::SendLevel(0)).is_none());

    let (before, steps) = (e.session_arc(), e.undo_history().len());
    let err = e.execute("automation.copy_to_send", &json!({"track": "Snare", "send": "c"})).unwrap_err().to_string();
    assert!(err.contains("slot C"), "{err}");
    assert_eq!((e.session_arc(), e.undo_history().len()), (before, steps));
}

#[test]
fn retargeting_a_send_keeps_its_settings() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    e.execute("mix.send", &json!({"track": "Gtr", "slot": 0, "bus": "Verb", "level_db": -9.0, "pre_fader": true})).unwrap();
    e.execute("mix.send_level", &json!({"track": "Gtr", "slot": 0, "pan": 0.5, "mute": true})).unwrap();
    e.execute("mix.new_bus", &json!({"name": "Delay"})).unwrap();
    e.execute("mix.send", &json!({"track": "Gtr", "slot": 0, "bus": "Delay"})).unwrap();
    let sl = e.session().tracks[0].mixer.sends[0].clone().unwrap();
    let delay = e.session().busses.iter().find(|b| b.name == "Delay").unwrap().id;
    assert_eq!(sl.target, soundcraft_model::Route::Bus(delay));
    assert_eq!((sl.level_db, sl.pan, sl.mute, sl.pre_fader), (-9.0, 0.5, true, true));
}

#[test]
fn a_new_bus_refuses_names_routing_reads_as_built_in_routes() {
    let mut e = Engine::default();
    let before = serde_json::to_value(e.session()).unwrap();
    for word in ["None", "no input", "NO OUTPUT", "Main", "out 1-2", "MASTER", " Main "] {
        let err = e.execute("mix.new_bus", &json!({"name": word})).unwrap_err().to_string();
        assert!(err.contains(word.trim()) && err.contains("reserved"), "{word}: {err}");
    }
    assert_eq!(serde_json::to_value(e.session()).unwrap(), before, "a refused name changes nothing");
    e.execute("mix.new_bus", &json!({"name": "Main 2"})).unwrap();
    let bus = e.session().bus_by_name("Main 2").unwrap().id;
    assert_eq!(super::super::track::parse_route(e.session(), "Main 2"), soundcraft_model::Route::Bus(bus));
}

#[test]
fn a_new_send_starts_at_the_documented_level() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "mono"})).unwrap();
    e.execute("mix.new_bus", &json!({"name": "Rev"})).unwrap();
    e.execute("mix.send", &json!({"track": "Vox", "bus": "Rev"})).unwrap();
    let level = e.session().tracks[0].mixer.sends[0].as_ref().unwrap().level_db;
    assert_eq!(level, -144.0);
    let doc = crate::cmd::command_specs().iter().find(|c| c.id == "mix.send").unwrap().params;
    assert!(doc.contains("level_db?: -144..12, default -144 (silent;"), "{doc}");
}

fn grouped_demo() -> Engine {
    let mut e = crate::demo::demo_engine();
    e.execute("mix.volume", &json!({"tracks": [3], "db": 0.0})).unwrap();
    e.execute("mix.volume", &json!({"tracks": [6], "db": 0.0})).unwrap();
    e.execute("track.group", &json!({"tracks": [3, 6]})).unwrap();
    e
}

fn volumes(e: &Engine) -> Vec<f32> {
    [3, 6].iter().map(|id| e.session().track(TrackId(*id)).unwrap().mixer.volume_db).collect()
}

#[test]
fn volume_delta_on_a_whole_group_applies_once() {
    let mut e = grouped_demo();
    e.execute("mix.volume", &json!({"tracks": [3, 6], "delta_db": -3.0})).unwrap();
    assert_eq!(volumes(&e), [-3.0, -3.0]);

    let mut e = grouped_demo();
    e.execute("mix.volume", &json!({"tracks": [3], "delta_db": -3.0})).unwrap();
    assert_eq!(volumes(&e), [-3.0, -3.0]);
}

#[test]
fn volume_absolute_on_a_whole_group_keeps_offsets() {
    let mut e = grouped_demo();
    e.session_mut().track_mut(TrackId(6)).unwrap().mixer.volume_db = -2.0;
    e.execute("mix.volume", &json!({"tracks": [3, 6], "db": -10.0})).unwrap();
    assert_eq!(volumes(&e), [-10.0, -12.0]);
}

/// The fader stops at +12 dB; the reply says what each track got, and when a value was held at a stop.
#[test]
fn volume_held_at_the_fader_stop_is_reported() {
    let mut e = grouped_demo();
    let r = e.execute("mix.volume", &json!({"tracks": [3], "db": -6.0})).unwrap();
    assert_eq!((r["volumes"].clone(), r["clamped"].clone()), (json!([{"track": 3, "db": -6.0, "level": "play"}]), json!(false)));
    let r = e.execute("mix.volume", &json!({"tracks": [3], "db": 15.0})).unwrap();
    assert_eq!((r["volumes"].clone(), r["clamped"].clone()), (json!([{"track": 3, "db": 12.0, "level": "play"}]), json!(true)));
    assert_eq!(volumes(&e), [12.0, 12.0]);
    // A group member held at the stop counts too.
    let mut e = grouped_demo();
    e.session_mut().track_mut(TrackId(6)).unwrap().mixer.volume_db = 6.0;
    let r = e.execute("mix.volume", &json!({"tracks": [3], "db": 10.0})).unwrap();
    assert_eq!(r["clamped"], json!(true));
    assert_eq!(volumes(&e), [10.0, 12.0]);
    // Both grouped targets are listed, each at the value it ended with.
    let mut e = grouped_demo();
    e.session_mut().track_mut(TrackId(6)).unwrap().mixer.volume_db = -2.0;
    let r = e.execute("mix.volume", &json!({"tracks": [3, 6], "db": -10.0})).unwrap();
    assert_eq!(r["volumes"], json!([{"track": 3, "db": -10.0, "level": "play"}, {"track": 6, "db": -12.0, "level": "play"}]));
}

#[test]
fn clear_with_unknown_param_keeps_lanes() {
    let (mut e, t) = tone_session(&[(0, -6.0), (100, -3.0)]);
    e.session_mut().track_mut(t).unwrap().lane_mut(&AutoParam::Pan(0)).set_point(0, 0.5);
    e.session_mut().edit.selection = Range::new(0, 0);
    let count = |e: &Engine| e.session().track(t).unwrap().automation.iter().map(|l| l.points.len()).sum::<usize>();
    let r = e.execute("automation.clear", &json!({"track": t.0, "param": "volum"}));
    assert!(r.is_err(), "unknown param succeeded: {r:?}");
    assert_eq!(count(&e), 3, "unknown param changed the lanes");
    e.execute("automation.clear", &json!({"track": t.0, "param": "volume"})).unwrap();
    assert_eq!(count(&e), 1, "named param cleared the wrong lanes");
    e.execute("automation.clear", &json!({"track": t.0})).unwrap();
    assert_eq!(count(&e), 0, "absent param must still clear every lane");
}

#[test]
fn removing_an_automation_point_keeps_other_points_and_is_undoable() {
    let (mut e, t) = tone_session(&[
        (-soundcraft_time::MAX_POSITION, -30.0),
        (-1, -24.0),
        (0, -18.0),
        (10, -12.0),
        (20, -6.0),
        (soundcraft_time::MAX_POSITION, -3.0),
    ]);
    let points = |e: &Engine| {
        e.session()
            .track(t)
            .and_then(|track| track.lane(&AutoParam::Volume))
            .map(|lane| lane.points.iter().map(|point| (point.at, point.value)).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let before = points(&e);
    let without_middle = before.iter().copied().filter(|(at, _)| *at != 20).collect::<Vec<_>>();

    e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": 20})).unwrap();
    assert_eq!(points(&e), without_middle);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&e), before, "undo restores the removed point and preserves its neighbors");
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(points(&e), without_middle);

    let without_zero = without_middle.iter().copied().filter(|(at, _)| *at != 0).collect::<Vec<_>>();
    e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": 0})).unwrap();
    assert_eq!(points(&e), without_zero, "position zero is removable");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&e), without_middle);
    let without_negative = without_middle.iter().copied().filter(|(at, _)| *at != -1).collect::<Vec<_>>();
    e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": -1})).unwrap();
    assert_eq!(points(&e), without_negative, "a negative position removes only the point stored there");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&e), without_middle);
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(points(&e), without_negative);

    let without_min = without_negative.iter().copied().filter(|(at, _)| *at != -soundcraft_time::MAX_POSITION).collect::<Vec<_>>();
    e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": -soundcraft_time::MAX_POSITION})).unwrap();
    assert_eq!(points(&e), without_min, "the negative position limit is removed exactly");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&e), without_negative);
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(points(&e), without_min);

    let after_max = soundcraft_time::MAX_POSITION + 1;
    let before_missing = e.session_arc();
    let missing = e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": after_max})).unwrap();
    assert_eq!(missing["removed"], 0, "an absent out-of-range position does not redirect to MAX_POSITION");
    assert!(std::sync::Arc::ptr_eq(&before_missing, &e.session_arc()), "a missing point leaves the document unchanged");
    assert_eq!(points(&e), without_min);

    let without_last = without_min.iter().copied().filter(|(at, _)| *at != soundcraft_time::MAX_POSITION).collect::<Vec<_>>();
    e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": soundcraft_time::MAX_POSITION})).unwrap();
    assert_eq!(points(&e), without_last, "the point at MAX_POSITION is removed without affecting its neighbors");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(points(&e), without_min, "undo restores the last possible point and its value");
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(points(&e), without_last, "redo removes only the last possible point again");

    let other = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
    e.session_mut().track_mut(other).unwrap().lane_mut(&AutoParam::Volume).set_point(11, -9.0);
    e.session_mut().edit.selected_tracks = vec![t, other];
    e.execute("automation.remove_point", &json!({"param": "volume", "at": 10})).unwrap();
    assert!(e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().points.iter().all(|point| point.at != 10));
    let other_points = &e.session().track(other).unwrap().lane(&AutoParam::Volume).unwrap().points;
    assert!(other_points.iter().any(|point| point.at == 11), "a selected track without the point keeps its own points");
    assert!(other_points.iter().all(|point| point.at != 10));
}

#[test]
fn removing_a_missing_point_preserves_redo() {
    let check = |existing_points: &[(i64, f32)]| {
        let (mut e, t) = tone_session(existing_points);
        e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 20, "value": -6.0})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();

        let result = e.execute("automation.remove_point", &json!({"track": t.0, "param": "volume", "at": 20})).unwrap();
        assert_eq!(result["removed"], 0);

        e.execute("edit.redo", &json!({})).unwrap();
        assert!(
            e.session().track(t).unwrap().lane(&AutoParam::Volume).is_some_and(|lane| lane.points.iter().any(|point| point.at == 20)),
            "redo restores the point for initial lane state {existing_points:?}"
        );
    };

    check(&[]);
    check(&[(10, -12.0)]);
}

#[test]
fn send_rejects_unknown_bus() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    let err = e.execute("mix.send", &json!({"track": "Gtr", "bus": "Nowhere"})).unwrap_err();
    assert!(err.to_string().contains("no bus named \"Nowhere\""), "{err}");
    assert_eq!(e.session().busses.len(), 1);
    assert!(e.session().tracks[0].mixer.sends.iter().all(Option::is_none));
    e.execute("mix.send", &json!({"track": "Gtr", "bus": "verb"})).unwrap();
    assert_eq!(e.session().busses.len(), 1);
}

#[test]
fn insert_and_send_reject_invalid_slot() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    // Past the last insert slot, whatever `INSERT_SLOTS` is: a number, and "z", past any letter.
    for slot in [json!(INSERT_SLOTS), json!("z"), json!("x1")] {
        let r = e.execute("mix.insert", &json!({"track": "Gtr", "slot": slot, "plugin": "compressor"}));
        assert!(r.is_err(), "insert slot {slot} accepted: {r:?}");
    }
    for slot in [json!(12), json!("k")] {
        let r = e.execute("mix.send", &json!({"track": "Gtr", "slot": slot, "bus": "Verb"}));
        assert!(r.is_err(), "send slot {slot} accepted: {r:?}");
    }
    let mixer = &e.session().tracks[0].mixer;
    assert!(mixer.inserts.iter().all(Option::is_none));
    assert!(mixer.sends.iter().all(Option::is_none));

    // Leaving `slot` out still picks the first free slot.
    let r = e.execute("mix.insert", &json!({"track": "Gtr", "plugin": "compressor"})).unwrap();
    assert_eq!(r["slot"], 0);
    let r = e.execute("mix.send", &json!({"track": "Gtr", "bus": "Verb"})).unwrap();
    assert_eq!(r["slot"], 0);
}

#[test]
fn indexed_envelope_lookup_matches_the_walk() {
    let envs: [Vec<(i64, f32)>; 5] = [
        Vec::new(),
        vec![(100, -3.0)],
        vec![(0, 0.0), (100, -6.0), (100, 3.0), (250, -12.0), (900, 1.0)],
        // Out of order, as a hand-edited session file may hold.
        vec![(500, -1.0), (100, -6.0), (700, 4.0), (300, 2.0), (700, -9.0), (50, 0.5)],
        (0..200).map(|i| ((i * 37) % 1000, (i as f32 * 0.7).sin() * 12.0)).collect(),
    ];
    for env in &envs {
        let lookup = EnvLookup::new(env);
        for at in -20..1100 {
            assert_eq!(lookup.db(at).to_bits(), env_db(env, at).to_bits(), "{env:?} at {at}");
        }
    }
}

#[test]
fn clip_gain_to_volume_with_a_large_envelope_stays_fast() {
    let (mut e, t) = tone_session(&[]);
    let clip = e.session().track(t).unwrap().clips()[0].id;
    let n = 200_000i64;
    let c = e.session_mut().find_clip_mut(clip).unwrap();
    c.length = n * 5 + 10;
    c.gain_env = (0..n).map(|i| (i * 5, if i % 2 == 0 { -6.0 } else { 0.0 })).collect();
    let start = std::time::Instant::now();
    e.execute("automation.clip_gain_to_volume", &json!({"track": t.0, "start": 0, "end": n * 5 + 10})).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(10), "{:?}", start.elapsed());
    let lane = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    assert!(lane.points.len() as i64 >= n);
}

/// A stereo track has a panner per channel. `mix.pan` without `index` used to move only the left
/// one, which folded the left channel into the right.
#[test]
fn panning_a_stereo_track_names_the_channel() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Pad", "format": "stereo"})).unwrap();
    e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
    let pans = |e: &Engine, name: &str| e.session().tracks.iter().find(|t| t.name == name).map(|t| t.mixer.pan.clone());
    assert!(e.execute("mix.pan", &json!({"tracks": ["Pad"], "pan": -0.3})).is_err());
    assert_eq!(pans(&e, "Pad"), Some(vec![-1.0, 1.0]), "a refused pan leaves the track alone");
    e.execute("mix.pan", &json!({"tracks": ["Pad"], "pan": -0.3, "index": 1})).unwrap();
    assert_eq!(pans(&e, "Pad"), Some(vec![-1.0, -0.3]));
    // A whole number written as a float counts; a fraction is an error (1.4 used to round to 1).
    assert!(e.execute("mix.pan", &json!({"tracks": ["Pad"], "pan": 0.9, "index": 1.4})).is_err());
    assert_eq!(pans(&e, "Pad"), Some(vec![-1.0, -0.3]));
    e.execute("mix.pan", &json!({"tracks": ["Pad"], "pan": 0.9, "index": 1.0})).unwrap();
    assert_eq!(pans(&e, "Pad"), Some(vec![-1.0, 0.9]));
    // `null` means no index, as with `slot`, so a stereo track still needs one.
    assert!(e.execute("mix.pan", &json!({"tracks": ["Pad"], "pan": 0.0, "index": null})).is_err());
    // A mono track has one panner: no index needed, and any other index is an error, not a no-op.
    e.execute("mix.pan", &json!({"tracks": ["Vox"], "pan": 0.25, "index": null})).unwrap();
    assert_eq!(pans(&e, "Vox"), Some(vec![0.25]));
    e.execute("mix.pan", &json!({"tracks": ["Vox"], "pan": 0.5})).unwrap();
    assert_eq!(pans(&e, "Vox"), Some(vec![0.5]));
    for index in [json!(1), json!(2), json!(-1), json!("1"), json!(0.4)] {
        assert!(e.execute("mix.pan", &json!({"tracks": ["Vox"], "pan": 0.0, "index": index})).is_err(), "index {index}");
    }
    // One stereo track without an index stops the whole command.
    assert!(e.execute("mix.pan", &json!({"tracks": ["Vox", "Pad"], "pan": 0.2})).is_err());
    assert_eq!(pans(&e, "Vox"), Some(vec![0.5]));
}

/// Live input toggles stay outside document history in both enabled and disabled states.
#[test]
fn live_input_states_are_transient_and_survive_document_history() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let track = e.session().tracks[0].id;
    e.mark_clean();
    let history = e.undo_history();

    e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
    e.execute("track.set_record_to_input_only", &json!({})).unwrap();
    let mixer = &e.session().track(track).unwrap().mixer;
    assert!(mixer.record_arm && mixer.input_monitor);
    assert!(!e.is_dirty(), "live input state is not a document change");
    assert_eq!(e.undo_history(), history, "live input state has no Undo entry");

    // A later document edit captures a full Session snapshot. Undoing or redoing it must not
    // resurrect the live state that happened to be present when that snapshot was taken.
    e.execute("mix.volume", &json!({"tracks": [track.0], "db": -6.0})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": false})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [track.0], "value": false})).unwrap();
    assert!(e.is_dirty());

    assert!(e.undo());
    let mixer = &e.session().track(track).unwrap().mixer;
    assert!(!mixer.record_arm && !mixer.input_monitor);
    assert!(!e.is_dirty(), "undo returned to the saved document");

    assert!(e.redo());
    let mixer = &e.session().track(track).unwrap().mixer;
    assert!(!mixer.record_arm && !mixer.input_monitor);
    assert!(e.is_dirty());

    // Live states that are enabled after another document edit survive both directions too.
    e.execute("mix.volume", &json!({"tracks": [track.0], "db": -12.0})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [track.0], "value": true})).unwrap();

    assert!(e.undo());
    let mixer = &e.session().track(track).unwrap().mixer;
    assert!(mixer.record_arm && mixer.input_monitor);

    assert!(e.redo());
    let mixer = &e.session().track(track).unwrap().mixer;
    assert!(mixer.record_arm && mixer.input_monitor);
}

/// Record Enable and Record both answer over the command line and MCP: a track that can't be recorded is named there.
#[test]
fn arming_and_recording_name_a_track_that_would_record_its_own_output() {
    let mut e = Engine::default();
    let tracks = json!([e.execute("track.new", &json!({"name": "Vox"})).unwrap()["tracks"][0]]);
    e.execute("track.input", &json!({"tracks": tracks, "input": "Mix", "create_bus": true})).unwrap();
    let mut answers = |value: bool| {
        let arm = e.execute("mix.record_arm", &json!({"tracks": tracks, "value": value})).unwrap();
        let answers = [arm, e.execute("transport.record", &json!({})).unwrap()];
        e.execute("track.output", &json!({"tracks": tracks, "output": "Mix"})).unwrap();
        answers
    };
    let kept = json!({"over_edit_locked": "keep"});
    assert_eq!(answers(true), [json!({"value": true, "record_safe": []}), kept.clone()]);
    let why = json!(["“Vox” can't record “Mix”: its output or a send leads back into that bus"]);
    assert_eq!(answers(true), [json!({"value": true, "record_safe": [], "warnings": why}), json!({"over_edit_locked": "keep", "warnings": why})]);
    assert_eq!(answers(false), [json!({"value": false, "record_safe": []}), kept]);
}

/// Returning to a saved point stays clean with independently enabled live flags on each track.
#[test]
fn live_input_states_keep_saved_history_points_clean() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 2})).unwrap();
    let (a, b) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.mark_clean();
    e.execute("mix.volume", &json!({"tracks": [a.0], "db": -6.0})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [a.0], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [b.0], "value": true})).unwrap();
    assert!(e.undo());
    assert!(!e.is_dirty(), "live flags cannot dirty the saved point reached by Undo");
    for redo in [true, false, true] {
        assert!(if redo { e.redo() } else { e.undo() });
        let a = &e.session().track(a).unwrap().mixer;
        let b = &e.session().track(b).unwrap().mixer;
        assert!(a.record_arm && !a.input_monitor);
        assert!(!b.record_arm && b.input_monitor);
        assert_eq!(e.is_dirty(), redo);
    }
    e.mark_clean();
    e.execute("mix.record_arm", &json!({"tracks": [a.0], "value": false})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [b.0], "value": false})).unwrap();
    assert!(!e.is_dirty());
    assert!(e.undo());
    assert!(e.is_dirty());
    assert!(e.redo());
    assert!(!e.is_dirty(), "Redo to a saved armed snapshot stays clean after disarming");
}

/// Restoring a missing track never resurrects its historical arm or monitoring flags.
#[test]
fn live_input_states_of_restored_tracks_start_disabled() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 2})).unwrap();
    let (a, b) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.execute("mix.record_arm", &json!({"tracks": [a.0], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [b.0], "value": true})).unwrap();
    e.execute("track.delete", &json!({"tracks": [a.0]})).unwrap();
    assert!(e.undo());
    let mixer = &e.session().track(a).unwrap().mixer;
    assert!(!mixer.record_arm && !mixer.input_monitor);
    assert!(e.session().track(b).unwrap().mixer.input_monitor);
    assert!(e.redo());
    assert!(e.undo());
    assert!(!e.session().track(a).unwrap().mixer.record_arm);

    e.execute("track.new", &json!({})).unwrap();
    let c = e.session().tracks.last().unwrap().id;
    e.execute("mix.record_arm", &json!({"tracks": [c.0], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [c.0], "value": true})).unwrap();
    assert!(e.undo());
    assert!(e.session().track(c).is_none());
    assert!(e.redo());
    let mixer = &e.session().track(c).unwrap().mixer;
    assert!(!mixer.record_arm && !mixer.input_monitor);
    assert!(e.session().track(b).unwrap().mixer.input_monitor);
}

fn two_tracks() -> (Engine, TrackId, TrackId) {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("B"));
    s.edit.selected_tracks = vec![a];
    (Engine::new(s), a, b)
}

fn copied_insert_at(e: &Engine, t: TrackId, slot: usize) -> Option<Insert> {
    e.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot).cloned().flatten())
}

#[test]
fn a_copied_insert_brings_its_settings_and_the_original_stays() {
    let (mut e, a, b) = two_tracks();
    let info = soundcraft_dsp::plugins().iter().copied().find(|p| !p.is_instrument && !p.params.is_empty()).unwrap();
    let param = &info.params[0];
    e.execute("mix.insert", &json!({"track": a.0, "slot": 0, "plugin": info.id})).unwrap();
    e.execute("mix.insert_param", &json!({"track": a.0, "slot": 0, "param": param.id, "value": param.max})).unwrap();
    e.execute("mix.insert_bypass", &json!({"track": a.0, "slot": 0, "value": true})).unwrap();
    e.session_mut().track_mut(a).unwrap().mixer.inserts[0].as_mut().unwrap().set_state_bytes(&[7, 8, 9]);
    let original = copied_insert_at(&e, a, 0).unwrap();

    let r = e.execute("mix.insert_copy", &json!({"track": a.0, "from": 0, "to_track": b.0, "to": 2})).unwrap();
    assert_eq!((r["track"].as_u64(), r["slot"].as_u64()), (Some(b.0), Some(2)));
    let copy = copied_insert_at(&e, b, 2).expect("the copy is in the target slot");
    assert_eq!(copy.plugin, original.plugin);
    assert_eq!(copy.params, original.params, "parameters come along");
    assert_eq!(copy.bypass, original.bypass, "bypass comes along");
    assert_eq!(copy.state_bytes(), original.state_bytes(), "a hosted plugin's stored state comes along");
    assert!(copied_insert_at(&e, a, 0).is_some(), "the original stays");
    assert!(copied_insert_at(&e, b, 0).is_none(), "nothing lands elsewhere");
}

#[test]
fn a_copied_insert_replaces_the_one_in_the_slot_and_defaults_to_the_first_free_slot() {
    let (mut e, a, b) = two_tracks();
    let mut plugins = soundcraft_dsp::plugins().iter().copied().filter(|p| !p.is_instrument);
    let (first, second) = (plugins.next().unwrap(), plugins.next().unwrap());
    e.execute("mix.insert", &json!({"track": a.0, "slot": 0, "plugin": first.id})).unwrap();
    e.execute("mix.insert", &json!({"track": b.0, "slot": 0, "plugin": second.id})).unwrap();
    e.execute("mix.insert_copy", &json!({"track": a.0, "from": 0, "to_track": b.0, "to": 0})).unwrap();
    assert_eq!(copied_insert_at(&e, b, 0).unwrap().plugin, first.id, "the plugin that was there is replaced");
    e.execute("mix.insert_copy", &json!({"track": a.0, "from": 0, "to_track": b.0})).unwrap();
    assert!(copied_insert_at(&e, b, 1).is_some(), "without `to` the copy takes the first free slot");
}

#[test]
fn an_insert_cannot_be_copied_onto_itself_or_from_an_empty_slot() {
    let (mut e, a, b) = two_tracks();
    let info = soundcraft_dsp::plugins().iter().copied().find(|p| !p.is_instrument).unwrap();
    e.execute("mix.insert", &json!({"track": a.0, "slot": 0, "plugin": info.id})).unwrap();
    assert!(e.execute("mix.insert_copy", &json!({"track": a.0, "from": 0, "to": 0})).is_err());
    assert!(e.execute("mix.insert_copy", &json!({"track": a.0, "from": 3, "to_track": b.0})).is_err());
    assert!(e.execute("mix.insert_copy", &json!({"track": a.0, "from": 0, "to_track": b.0, "to": 40})).is_err());
    assert!(copied_insert_at(&e, b, 0).is_none(), "a refused copy changes nothing");
}

#[test]
fn a_copied_send_brings_its_level_pan_and_mute() {
    let (mut e, a, b) = two_tracks();
    e.session_mut().add_bus("Verb", ChannelFormat::Stereo);
    e.execute("mix.send", &json!({"track": a.0, "slot": 0, "bus": "Verb", "level_db": -6.0, "pre_fader": true})).unwrap();
    e.execute("mix.send_level", &json!({"track": a.0, "slot": 0, "pan": 0.5, "mute": true})).unwrap();
    let sends = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.sends.clone();
    let original = sends(&e, a)[0].clone().unwrap();

    e.execute("mix.send_copy", &json!({"track": a.0, "from": 0, "to_track": b.0, "to": 3})).unwrap();
    let copy = sends(&e, b)[3].clone().expect("the copy is in the target slot");
    assert_eq!(copy.target, original.target, "same destination");
    assert_eq!((copy.level_db, copy.pan, copy.mute, copy.pre_fader), (original.level_db, original.pan, original.mute, original.pre_fader));
    assert!(sends(&e, a)[0].is_some(), "the original stays");
    assert!(e.execute("mix.send_copy", &json!({"track": a.0, "from": 0, "to": 0})).is_err(), "not onto itself");
}

/// During a record pass an audio track keeps its record enable, and a record-enabled one its input
/// (its take file is open); a MIDI or instrument track changes both. A call that also names a MIDI
/// track changes that one and lists the audio tracks it left.
#[test]
fn a_record_pass_keeps_the_audio_tracks_arm_and_input() {
    let mut e = Engine::default();
    let new = |e: &mut Engine, kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
    let (mic, spare, keys) = (new(&mut e, "audio"), new(&mut e, "audio"), new(&mut e, "instrument"));
    e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": true})).unwrap();
    e.transport.recording = true;
    let arm = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.record_arm;
    let refused = |r: Result<Value>| matches!(r, Err(EngineError::Disabled(..)));
    assert!(refused(e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": false}))), "taking the recording track out");
    assert!(refused(e.execute("mix.record_arm", &json!({"tracks": [spare.0], "value": true}))), "putting another audio track in");
    assert!(arm(&e, mic) && !arm(&e, spare));
    assert!(refused(e.execute("track.input", &json!({"tracks": [mic.0], "input": "In 2"}))), "the recording track's input");
    assert_ne!(e.session().track(mic).unwrap().mixer.input, soundcraft_model::Route::Hardware("In 2".into()));
    // A MIDI track changes; an audio track named with it stays as it was.
    let r = e.execute("mix.record_arm", &json!({"tracks": [spare.0, keys.0], "value": true})).unwrap();
    assert_eq!(r["unchanged"], json!([spare.0]));
    assert!(arm(&e, keys) && !arm(&e, spare));
    e.execute("track.input", &json!({"tracks": [keys.0], "input": "MIDI:2:*"})).unwrap();
    e.execute("track.input", &json!({"tracks": [spare.0], "input": "In 3"})).unwrap();
    // After the pass all of it changes again.
    e.transport.recording = false;
    e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": false})).unwrap();
    e.execute("track.input", &json!({"tracks": [mic.0], "input": "In 2"})).unwrap();
    assert!(!arm(&e, mic));
}

/// During a pass, R on a selection that holds an audio track decides by the tracks it can change:
/// an unarmed audio track left as it was does not keep a second press from taking the MIDI track
/// out again.
#[test]
fn a_toggle_during_a_pass_goes_by_the_tracks_it_can_change() {
    let mut e = Engine::default();
    let new = |e: &mut Engine, kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
    let (mic, keys) = (new(&mut e, "audio"), new(&mut e, "instrument"));
    e.transport.recording = true;
    let arm = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.record_arm;
    let r = e.execute("mix.record_arm", &json!({"tracks": [mic.0, keys.0]})).unwrap();
    assert_eq!((r["value"].clone(), r["unchanged"].clone()), (json!(true), json!([mic.0])));
    assert!(arm(&e, keys) && !arm(&e, mic));
    let r = e.execute("mix.record_arm", &json!({"tracks": [mic.0, keys.0]})).unwrap();
    assert_eq!(r["value"], json!(false), "the second press takes the MIDI track out");
    assert!(!arm(&e, keys) && !arm(&e, mic));
    // Only audio tracks named: still refused, whichever way the toggle would go.
    assert!(matches!(e.execute("mix.record_arm", &json!({"tracks": [mic.0]})), Err(EngineError::Disabled(..))));
}

/// During a pass, R on an audio track grouped with a MIDI track goes by the MIDI track its group
/// reaches: a second press takes that track out again.
#[test]
fn a_toggle_during_a_pass_goes_by_the_midi_tracks_a_group_reaches() {
    let mut e = Engine::default();
    let new = |e: &mut Engine, kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
    let (mic, keys) = (new(&mut e, "audio"), new(&mut e, "instrument"));
    e.execute("track.group", &json!({"tracks": [mic.0, keys.0]})).unwrap();
    e.transport.recording = true;
    let arm = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.record_arm;
    let r = e.execute("mix.record_arm", &json!({"tracks": [mic.0]})).unwrap();
    assert_eq!((r["value"].clone(), r["unchanged"].clone()), (json!(true), json!([mic.0])));
    assert!(arm(&e, keys) && !arm(&e, mic));
    let r = e.execute("mix.record_arm", &json!({"tracks": [mic.0]})).unwrap();
    assert_eq!(r["value"], json!(false), "the second press takes the grouped MIDI track out");
    assert_eq!(r["unchanged"], json!([mic.0]), "the audio track that was clicked is still left as it was");
    assert!(!arm(&e, keys) && !arm(&e, mic));
}

/// During a pass, `unchanged` lists an audio track once however many named tracks reach it, and a
/// call naming a MIDI track that already is as asked is not refused over the audio track with it.
#[test]
fn a_record_pass_lists_a_left_audio_track_once_and_accepts_a_midi_track_already_as_asked() {
    let mut e = Engine::default();
    let new = |e: &mut Engine, kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
    let (mic, keys, pad) = (new(&mut e, "audio"), new(&mut e, "instrument"), new(&mut e, "instrument"));
    e.execute("track.group", &json!({"tracks": [mic.0, keys.0, pad.0]})).unwrap();
    e.transport.recording = true;
    for tracks in [[mic.0, keys.0], [keys.0, pad.0]] {
        let r = e.execute("mix.record_arm", &json!({"tracks": tracks, "value": true})).unwrap();
        assert_eq!(r["unchanged"], json!([mic.0]), "{tracks:?}");
    }
    let r = e.execute("mix.record_arm", &json!({"tracks": [keys.0], "value": true})).unwrap();
    assert_eq!(r["unchanged"], json!([mic.0]));
    // Naming only the audio track asks for what cannot be done.
    assert!(matches!(e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": true})), Err(EngineError::Disabled(..))));
}

/// Undo and Redo during a pass leave a recording audio track's input (and the bus it is) as it is;
/// other tracks' inputs follow the history, and after the pass so does that one, whether or not
/// the steps undone during the pass were redone in it.
#[test]
fn undo_and_redo_during_a_pass_keep_the_recording_audio_tracks_input() {
    use soundcraft_model::Route;
    for (in_use, redo_in_pass) in [("In 2", true), ("In 2", false), ("Talkback", true), ("Talkback", false)] {
        let case = format!("{in_use}, redone in the pass: {redo_in_pass}");
        let mut e = Engine::default();
        let new = |e: &mut Engine| TrackId(e.execute("track.new", &json!({})).unwrap()["tracks"][0].as_u64().unwrap());
        let (mic, spare) = (new(&mut e), new(&mut e));
        let input = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.input.clone();
        let first = input(&e, mic);
        let spare_first = input(&e, spare);
        e.execute("track.input", &json!({"tracks": [mic.0], "input": in_use, "create_bus": true})).unwrap();
        e.execute("track.input", &json!({"tracks": [spare.0], "input": "In 3"})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": true})).unwrap();
        e.transport.recording = true;
        let recorded = input(&e, mic);
        for _ in 0..2 {
            assert!(e.undo());
            assert_eq!(input(&e, mic), recorded, "{case}: undo");
        }
        assert_eq!(input(&e, spare), spare_first, "{case}: a track not in record follows Undo");
        if let Route::Bus(bus) = recorded {
            assert!(e.session().bus(bus).is_some(), "{case}: the bus it records from stays");
            assert!(e.session().next_id > bus.0, "{case}: and its id is not handed out again");
        }
        let redo_both = |e: &mut Engine| {
            for _ in 0..2 {
                assert!(e.redo());
                assert_eq!(input(e, mic), recorded, "{case}: redo");
            }
        };
        if redo_in_pass {
            redo_both(&mut e);
        }
        e.transport.recording = false;
        if !redo_in_pass {
            redo_both(&mut e);
        }
        for _ in 0..2 {
            assert!(e.undo());
        }
        assert_eq!(input(&e, mic), first, "{case}: after the pass Undo restores the input");
        assert!(e.session().bus_by_name("Talkback").is_none(), "{case}");
    }
}

/// Undo and Redo during a pass keep the bus a recording track listens to without leaving its id in
/// the history: after the pass, undoing the input change takes the session back to the saved one.
#[test]
fn undoing_a_bus_input_changed_before_a_pass_leaves_the_session_clean_after_it() {
    for redo_in_pass in [false, true] {
        let mut e = Engine::default();
        let mic = TrackId(e.execute("track.new", &json!({})).unwrap()["tracks"][0].as_u64().unwrap());
        e.mark_clean();
        e.execute("track.input", &json!({"tracks": [mic.0], "input": "Talkback", "create_bus": true})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [mic.0], "value": true})).unwrap();
        e.transport.recording = true;
        assert!(e.undo());
        if redo_in_pass {
            assert!(e.redo());
        }
        e.transport.recording = false;
        if !redo_in_pass {
            assert!(e.redo());
        }
        assert!(e.undo());
        assert!(!e.is_dirty(), "redone in the pass: {redo_in_pass}");
    }
}

/// Sends go to output paths as well as busses: `mix.send` with `output` names the main
/// path or a path in I/O Setup; an interface pair's default name ("Out 9-10") with no path of that
/// name is refused and makes no path. One undo takes back the send; a renamed path keeps its sends;
/// the session saves and reopens them.
#[test]
fn a_send_targets_an_output_path() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
    let sends = |e: &Engine| e.session().track_by_name("Vox").unwrap().mixer.sends.clone();
    assert!(e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "output": "out 9-10"})).is_err(), "no path of that name");
    assert_eq!(e.session().outputs.len(), 1, "no path is made");
    assert!(sends(&e)[0].is_none());
    e.execute("setup.io", &json!({"action": "create_output", "name": "Out 9-10", "first_channel": 8})).unwrap();
    let r = e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "output": "out 9-10", "level_db": -6.0})).unwrap();
    assert_eq!(r["slot"], 0);
    let send = sends(&e)[0].clone().expect("send A");
    assert_eq!(send.target, Route::Hardware("Out 9-10".into()));
    assert_eq!(send.level_db, -6.0);
    assert!(e.session().busses.is_empty(), "no bus is made for an output");

    e.execute("edit.undo", &json!({})).unwrap();
    assert!(sends(&e)[0].is_none());
    assert_eq!(e.session().outputs.len(), 2, "one undo takes back the send, not the path");
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(sends(&e)[0].as_ref().map(|send| send.target.clone()), Some(Route::Hardware("Out 9-10".into())));

    // The main path, by its name or as `main`; re-targeting keeps the level.
    for main in ["Out 1-2", "main"] {
        e.execute("mix.send", &json!({"track": "Vox", "slot": 1, "output": main})).unwrap();
        assert_eq!(sends(&e)[1].as_ref().map(|send| send.target.clone()), Some(Route::Main), "{main}");
    }
    e.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "format": "mono", "first_channel": 4})).unwrap();
    e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "output": "CUE"})).unwrap();
    let send = sends(&e)[0].clone().unwrap();
    assert_eq!((send.target, send.level_db), (Route::Hardware("Cue".into()), -6.0));
    assert!(e.execute("mix.send", &json!({"track": "Vox", "slot": 2, "output": "Nowhere"})).is_err());
    assert!(e.execute("mix.send", &json!({"track": "Vox", "slot": 2})).is_err(), "a bus or an output is required");
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    assert!(e.execute("mix.send", &json!({"track": "Vox", "slot": 2, "bus": "Verb", "output": "CUE"})).is_err(), "a bus or an output, not both");
    assert!(sends(&e)[2].is_none());

    e.execute("setup.io", &json!({"action": "rename_output", "name": "Cue", "new_name": "Phones"})).unwrap();
    assert_eq!(sends(&e)[0].as_ref().map(|send| send.target.clone()), Some(Route::Hardware("Phones".into())));

    let dir = std::env::temp_dir().join(format!("sc-send-output-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sends.scraft");
    crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
    let mut reopened = Engine::default();
    reopened.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
    let vox = reopened.session().track_by_name("Vox").unwrap().mixer.sends.clone();
    assert_eq!(vox[0].as_ref().map(|send| send.target.clone()), Some(Route::Hardware("Phones".into())));
    assert_eq!(vox[1].as_ref().map(|send| send.target.clone()), Some(Route::Main));
    assert!(reopened.session().outputs.iter().any(|path| path.name == "Phones" && path.first_channel == 4));
    let _ = std::fs::remove_dir_all(&dir);
}

fn instrument_params(e: &Engine, t: TrackId) -> std::collections::BTreeMap<String, f32> {
    e.session().track(t).and_then(|tr| tr.instrument.as_ref()).map(|i| i.params.clone()).unwrap_or_default()
}

#[test]
fn the_instrument_slot_takes_parameters_like_an_insert() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    let r = e.execute("mix.insert_param", &json!({"track": t.0, "slot": "Instrument", "param": "cutoff", "value": 5000})).unwrap();
    assert_eq!(r["value"], 5000.0);
    assert_eq!(instrument_params(&e, t).get("cutoff"), Some(&5000.0));
    let r = e.execute("mix.insert_params", &json!({"track": t.0, "slot": "instrument", "params": {"cutoff": 1.0e9, "level": -12}})).unwrap();
    assert_eq!(r["set"], 2);
    assert_eq!(instrument_params(&e, t).get("cutoff"), Some(&20_000.0), "clamped");
    assert_eq!(instrument_params(&e, t).get("level"), Some(&-12.0));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(instrument_params(&e, t).get("cutoff"), Some(&5000.0));

    // Same checks as on an insert: unknown ids and bad values change nothing.
    for bad in [
        json!({"track": t.0, "slot": "instrument", "param": "nope", "value": 1}),
        json!({"track": t.0, "slot": "instrument", "param": "cutoff", "value": "open"}),
        json!({"track": t.0, "slot": "instrument", "param": -3, "value": 1}),
        json!({"track": t.0, "slot": "instrument", "param": 1.5, "value": 1}),
        json!({"track": t.0, "slot": "instruments", "param": "cutoff", "value": 1}),
    ] {
        assert!(e.execute("mix.insert_param", &bad).is_err(), "{bad}");
    }
    assert!(e.execute("mix.insert_params", &json!({"track": t.0, "slot": "instrument", "params": {"nope": 1}})).is_err());
    assert_eq!(instrument_params(&e, t).get("cutoff"), Some(&5000.0));

    // An audio track has no instrument; other insert commands keep refusing the name.
    e.execute("track.new", &json!({})).unwrap();
    let audio = e.session().tracks[1].id.0;
    let err = e.execute("mix.insert_param", &json!({"track": audio, "slot": "instrument", "param": "cutoff", "value": 1})).unwrap_err();
    assert!(err.to_string().contains("no instrument"), "{err}");
    assert!(e.execute("mix.insert_remove", &json!({"track": t.0, "slot": "instrument"})).is_err());
    assert!(e.execute("mix.insert_bypass", &json!({"track": t.0, "slot": "instrument"})).is_err());
}

#[test]
fn instrument_automation_lanes_take_the_stored_value() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.instrument_param", &json!({"track": t.0, "param": "cutoff", "value": 800})).unwrap();
    let param = soundcraft_model::parse_auto_param("plugin:instrument:cutoff").unwrap();
    let tr = e.session().track(t).unwrap();
    assert_eq!(current_value(tr, &param), 800.0);
    e.execute("automation.set_point", &json!({"tracks": [t.0], "param": "plugin:instrument:cutoff", "at": 0, "value": 300})).unwrap();
    let lane = e.session().track(t).and_then(|tr| tr.lane(&param)).map(|l| l.value_at(0, 0.0));
    assert_eq!(lane, Some(300.0));
}

#[test]
fn an_instrument_lane_without_an_instrument_or_parameter_is_refused() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    e.execute("track.new", &json!({})).unwrap();
    let (synth, audio) = (e.session().tracks[0].id, e.session().tracks[1].id);
    for cmd in ["automation.set_point", "automation.write_range"] {
        let p = |t: TrackId, param: &str| json!({"tracks": [t.0], "param": param, "at": 0, "start": 0, "end": 48_000, "value": 300});
        let err = e.execute(cmd, &p(audio, "plugin:instrument:cutoff")).unwrap_err();
        assert!(err.to_string().contains("no instrument"), "{cmd}: {err}");
        let err = e.execute(cmd, &p(synth, "plugin:instrument:no_such_param")).unwrap_err();
        assert!(err.to_string().contains("no_such_param is not a parameter"), "{cmd}: {err}");
        e.execute(cmd, &p(synth, "plugin:instrument:cutoff")).unwrap();
    }
    let param = soundcraft_model::parse_auto_param("plugin:instrument:cutoff").unwrap();
    assert!(e.session().track(audio).and_then(|tr| tr.lane(&param)).is_none(), "a refused lane is not written");
}

#[test]
fn toggles_and_choices_are_rounded_like_instrument_param() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "eq_7band", "params": {"hpf_on": 0.7}})).unwrap();
    let stored = |e: &Engine, k: &str| e.session().track(t).and_then(|tr| tr.mixer.inserts[0].as_ref()).and_then(|i| i.params.get(k).copied());
    assert_eq!(stored(&e, "hpf_on"), Some(1.0), "mix.insert");
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "hpf_on", "value": 0.3})).unwrap();
    assert_eq!(stored(&e, "hpf_on"), Some(0.0), "mix.insert_param");
    e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"hpf_slope": 1.6}})).unwrap();
    assert_eq!(stored(&e, "hpf_slope"), Some(2.0), "mix.insert_params");
}

#[test]
fn a_lane_written_on_an_unstored_instrument_parameter_starts_from_its_default() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    if let Some(ins) = e.session_mut().track_mut(t).and_then(|tr| tr.instrument.as_mut()) {
        ins.params.clear();
    }
    let default = soundcraft_dsp::plugin_info("subtractive_synth").and_then(|i| i.param("cutoff")).map(|p| p.default).unwrap();
    e.execute("automation.write_range", &json!({"tracks": [t.0], "param": "plugin:instrument:cutoff", "start": 48_000, "end": 96_000, "value": 300}))
        .unwrap();
    let param = soundcraft_model::parse_auto_param("plugin:instrument:cutoff").unwrap();
    let lane = e.session().track(t).and_then(|tr| tr.lane(&param)).cloned().unwrap();
    assert_eq!(lane.value_at(0, f32::NAN), default, "before the range: the default, not 0");
    assert_eq!(lane.value_at(72_000, f32::NAN), 300.0);
}

fn insert_param_value(e: &Engine, track: u64, id: &str) -> f32 {
    e.session()
        .track(TrackId(track))
        .and_then(|tr| tr.mixer.inserts.first())
        .and_then(|slot| slot.as_ref())
        .and_then(|ins| ins.params.get(id).copied())
        .unwrap_or(f32::NAN)
}

#[test]
fn text_sets_toggle_and_choice_parameters() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    // mix.insert accepts both kinds of label in one call.
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "eq_7band", "params": {"hpf_on": "On", "hpf_slope": "24 dB/oct"}})).unwrap();
    assert_eq!(insert_param_value(&e, t, "hpf_on"), 1.0);
    assert_eq!(insert_param_value(&e, t, "hpf_slope"), 3.0);

    for (text, expected) in [("off", 0.0), ("true", 1.0), ("FALSE", 0.0), ("On", 1.0)] {
        let r = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "hpf_on", "value": text})).unwrap();
        assert_eq!(r["value"], expected, "{text}");
        assert_eq!(insert_param_value(&e, t, "hpf_on"), expected, "{text}");
    }
    let r = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"hpf_slope": "18 db/oct"}})).unwrap();
    assert_eq!(r["set"], 1);
    assert_eq!(insert_param_value(&e, t, "hpf_slope"), 2.0, "choice labels are matched case-insensitively");
}

#[test]
fn instrument_slot_accepts_cutoff_as_text() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    let r = e.execute("mix.insert_param", &json!({"track": t.0, "slot": "instrument", "param": "cutoff", "value": "5000"})).unwrap();
    assert_eq!(r["value"], 5000.0);
    assert_eq!(instrument_params(&e, t).get("cutoff"), Some(&5000.0));
}

#[test]
fn bad_parameter_text_includes_examples() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "gain"})).unwrap();
    let gain = soundcraft_dsp::plugin_info("gain").unwrap().param("gain").unwrap();
    let examples = format!("{}, {}, {}", gain.format(gain.min), gain.format(gain.default), gain.format(gain.max));

    let err = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "gain", "value": "loud"})).unwrap_err().to_string();
    assert!(err.contains("examples"), "{err}");
    assert!(err.contains("loud") && err.contains("Gain (gain)"), "{err}");
    assert!(err.contains(&examples), "{err}");
    assert_eq!(insert_param_value(&e, t, "gain"), 0.0);

    let huge = "x".repeat(257);
    let err = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "gain", "value": huge})).unwrap_err().to_string();
    assert!(err.contains("examples") && err.contains(&examples), "{err}");
    assert_eq!(insert_param_value(&e, t, "gain"), 0.0);

    // A bad string on mix.insert stores nothing: the slot stays empty.
    let depth = e.revision;
    let err = e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": "gain", "params": {"gain": "loud"}})).unwrap_err().to_string();
    assert!(err.contains("examples"), "{err}");
    assert!(e.session().tracks[0].mixer.inserts[1].is_none());
    assert_eq!(e.revision, depth);
}

#[test]
fn insert_params_applies_nothing_when_one_text_value_is_bad() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "trim"})).unwrap();
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "gain", "value": -6.0})).unwrap();
    let depth = e.revision;
    let preset = e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset.clone();

    // "gain" parses; "invert" does not. Neither value, nor the preset name, is stored.
    let err = e
        .execute("mix.insert_params", &json!({"track": t, "slot": 0, "preset": "Broken", "params": {"gain": "-3", "invert": "maybe"}}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("examples"), "{err}");
    assert!(err.contains("maybe"), "{err}");
    assert_eq!(insert_param_value(&e, t, "gain"), -6.0);
    assert_eq!(insert_param_value(&e, t, "invert"), 0.0);
    assert_eq!(e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().preset, preset);
    assert_eq!(e.revision, depth);

    let r = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"gain": "-3", "invert": "On"}})).unwrap();
    assert_eq!(r["set"], 2);
    assert_eq!(insert_param_value(&e, t, "gain"), -3.0);
    assert_eq!(insert_param_value(&e, t, "invert"), 1.0);
}

/// Apple's Delay unit ships with macOS. A parameter is set from the text that unit itself
/// produces, and the stored number round-trips.
/// Ignored, not skipped: a green run must not claim AU text conversion was exercised.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "no Apple Audio Unit converts parameter text (all 26 checked); run with --ignored against a unit that does"]
fn apple_au_parameter_text_round_trips() {
    let id = "au:aufx:dely:appl";
    assert!(super::super::clap::plugin_info(id).is_some(), "{id} ships with macOS");
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": id})).unwrap();
    let rate = e.session().sample_rate.as_f64() as f32;
    let insert = e.session().tracks[0].mixer.inserts[0].clone().expect("inserted");
    let state = insert.state_bytes();
    let mut probe = soundcraft_mix::create_instance(id, state.as_deref(), rate, 512, 2).expect("Apple Delay instantiates");
    for (pid, value) in &insert.params {
        probe.plugin.set_param(pid, *value);
    }
    let info = probe.plugin.info();
    let mut fallback = None;
    let mut chosen = None;
    for param in info.params.iter().filter(|param| !matches!(param.unit, soundcraft_dsp::Unit::Toggle | soundcraft_dsp::Unit::Choice)) {
        let current = insert.params.get(param.id).copied().unwrap_or(param.default);
        let span = (param.max - param.min).abs();
        let mid = param.min + span / 2.0;
        for candidate in [param.max, param.min, mid, param.default] {
            if !candidate.is_finite() {
                continue;
            }
            let Some(text) = probe.plugin.value_text(param.id, candidate) else { continue };
            if text.is_empty() || text.chars().nth(256).is_some() {
                continue;
            }
            let Some(parsed) = probe.plugin.value_from_text(param.id, &text) else { continue };
            let tolerance = span.max(1.0) * 1e-4;
            if !parsed.is_finite() || (parsed - candidate).abs() > tolerance {
                continue;
            }
            let hit = (param.id, candidate, text, tolerance);
            if (candidate - current).abs() > tolerance {
                chosen = Some(hit);
                break;
            }
            fallback = Some(hit);
        }
        if chosen.is_some() {
            break;
        }
    }
    let Some((pid, candidate, text, tolerance)) = chosen.or(fallback) else {
        panic!("{id} exposes no parameter string conversion");
    };
    let result = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": pid, "value": text})).unwrap();
    let stored = insert_param_value(&e, t, pid);
    assert!((stored - candidate).abs() <= tolerance, "{candidate} -> {text:?} -> {stored}");
    let reported = result["value"].as_f64().unwrap_or(f64::NAN) as f32;
    assert!((reported - candidate).abs() <= tolerance, "{result}");
}

#[test]
fn parameter_text_matches_the_plugins_display() {
    // Equal after trim, Unicode case fold and collapsed whitespace.
    assert!(plugin_text_matches("29", "29"));
    assert!(plugin_text_matches("  29  ", "29"));
    assert!(plugin_text_matches("29 MS", "29 ms"));
    assert!(plugin_text_matches("29   ms", "29 ms"));
    // One trailing unit or label on the display, including a glued one.
    assert!(plugin_text_matches("29", "29 ms"));
    assert!(plugin_text_matches("50", "50%"));
    // A suffix may not continue the number, and two display tokens are not one unit.
    // "29" vs "29 ms extra" still agrees on the leading number, which is rule (b).
    assert!(!plugin_text_matches("29", "290"));
    assert!(!plugin_text_matches("1", "10 ms"));
    assert!(plugin_text_matches("29", "29 ms extra"));
    // The display's last digit sets the slack: no decimals → half of 1; one decimal → half of 0.1.
    assert!(plugin_text_matches("29.0", "29"));
    assert!(plugin_text_matches("30.4", "30"));
    assert!(!plugin_text_matches("30.6", "30"));
    assert!(plugin_text_matches("-6.04", "−6.0 dB"));
    assert!(!plugin_text_matches("-6.06", "−6.0 dB"));
    // 0.5% of the displayed 1000.00 is 5, which is wider than half of 0.01.
    assert!(plugin_text_matches("1003", "1000.00"));
    assert!(!plugin_text_matches("1006", "1000.00"));
    // ASCII hyphen and Unicode minus U+2212 are the same number.
    assert!(plugin_text_matches("-6", "−6.0 dB"));
    assert!(plugin_text_matches("−6", "-6.0 dB"));
    assert!(plugin_text_matches("−6.0", "−6.0 dB"));
    // Garbage has no reading that lands on the displayed number.
    assert!(!plugin_text_matches("twintig", "0"));
    assert!(!plugin_text_matches("twintig", "0.0 dB"));
    assert!(!plugin_text_matches("loud", "0.0 dB"));
}

#[test]
fn parameter_text_outside_the_displayed_range_is_flagged() {
    assert!(!text_outside_display_range("29", "0", "100"));
    assert!(!text_outside_display_range("  29  ", "0 ms", "100 ms"));
    assert!(!text_outside_display_range("30.4", "0", "30"), "half of a no-decimal step still counts as 30");
    assert!(text_outside_display_range("30.6", "0", "30"));
    assert!(!text_outside_display_range("100.4", "0", "100"));
    assert!(text_outside_display_range("100.6", "0", "100"));
    assert!(text_outside_display_range("500", "0", "100"));
    assert!(text_outside_display_range("-30", "-24.0 dB", "12.0 dB"));
    assert!(!text_outside_display_range("-6", "−24.0 dB", "12.0 dB"));
    assert!(!text_outside_display_range("−6", "-24.0 dB", "12.0 dB"));
    // Not a bare number, or an endpoint that is not numeric: no range error.
    assert!(!text_outside_display_range("twintig", "0", "100"));
    assert!(!text_outside_display_range("29 ms", "0", "100"));
    assert!(!text_outside_display_range("500", "-inf dB", "24.0 dB"));
    assert!(!text_outside_display_range("1", "Off", "On"));
    // Endpoints are an interval even when the plugin lists the larger one first.
    assert!(!text_outside_display_range("-3", "12.0 dB", "-24.0 dB"));
    assert!(text_outside_display_range("30", "12.0 dB", "-24.0 dB"));
}

/// A hosted filter shows `20.0 Hz` at its low end and `20.00 kHz` at its high end.
#[test]
fn a_display_that_changes_unit_takes_the_numbers_between_its_ends() {
    let (min, max) = ("20.0 Hz", "20.00 kHz");
    let accepted = |text: &str, rendered: &str| {
        !text_outside_display_range(text, min, max) && (plugin_text_matches(text, rendered) || text_matches_across_units(text, rendered, min, max))
    };
    assert!(accepted("500", "500.0 Hz"));
    assert!(accepted("5000", "5.00 kHz"));
    assert!(accepted("5000 Hz", "5.00 kHz"));
    assert!(accepted("0.5 kHz", "500.0 Hz"));
    assert!(accepted("5 kHz", "5.00 kHz"));
    assert!(accepted("20000", "20.00 kHz"));
    // Outside, or shown as another value than the one typed.
    assert!(text_outside_display_range("5", min, max));
    assert!(text_outside_display_range("20050", min, max), "not clamped to 20 kHz without a word");
    assert!(!accepted("5000", "6.00 kHz"));
    // Milliseconds to seconds, a bare number to `k`, and the larger end first.
    assert!(!text_outside_display_range("1500", "10 ms", "2.00 s"));
    assert!(text_matches_across_units("1500", "1.50 s", "10 ms", "2.00 s"));
    assert!(!text_outside_display_range("500", "20", "20.0k"));
    assert!(text_matches_across_units("5000", "5.0k", "20", "20.0k"));
    assert!(!text_outside_display_range("500", max, min));
    assert!(text_outside_display_range("30000", max, min));
    // Unrelated units give no range; one end without its unit still does.
    assert!(!text_outside_display_range("500", "1 beat", "4 bars"));
    assert!(text_outside_display_range("150", "0", "100 %"));
}

/// A parser that answers 0 for every unknown string, the Ample Guitar failure mode.
struct GarbageParsesAsZero;

impl Plugin for GarbageParsesAsZero {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        &soundcraft_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, _value: f32) -> bool {
        true
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        if id != "gain" {
            return None;
        }
        // Display numbers become a plain value; 29 is the scaled control from the report.
        // Everything else, including words, is reported as success with 0.
        if let Some(n) = entire_number(text) {
            if (n - 29.0).abs() <= 1e-9 {
                return Some(0.028);
            }
            let clamped = n.clamp(0.0, 100.0);
            return Some((clamped / 100.0) as f32);
        }
        Some(0.0)
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        if id != "gain" {
            return None;
        }
        let param = self.info().params.iter().find(|param| param.id == id)?;
        if (value - 0.028).abs() <= 1e-5 {
            return Some("29 ms".to_string());
        }
        if (value - param.min).abs() <= 1e-3 {
            return Some("0".to_string());
        }
        if (value - param.max).abs() <= 1e-3 {
            return Some("100".to_string());
        }
        if value.abs() <= 1e-6 {
            return Some("0".to_string());
        }
        Some(format!("{:.0}", f64::from(value) * 100.0))
    }
}

/// A live instance that renders text for its plugin's parameters but refuses every string. It
/// records what it was asked to parse, and its display names the parameter and the value.
#[derive(Default)]
struct RefusingLive {
    parsed: Vec<(String, String)>,
}

impl crate::LivePlugins for RefusingLive {
    fn plugin_id(&mut self, _track: TrackId, _slot: usize) -> Option<String> {
        Some("clap:not.installed".to_string())
    }
    fn value_text(&mut self, at: crate::LiveSlot<'_>, id: &str, value: f32) -> Option<String> {
        (at.plugin == "clap:not.installed").then(|| format!("{id} {value:.1} live"))
    }
    fn value_from_text(&mut self, _at: crate::LiveSlot<'_>, id: &str, text: &str) -> Option<f32> {
        self.parsed.push((id.to_string(), text.to_string()));
        None
    }
    fn value(&mut self, _at: crate::LiveSlot<'_>, _id: &str) -> Option<f32> {
        None
    }
}

#[test]
fn text_the_live_instance_refuses_does_not_load_a_temporary_plugin() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let mut live = RefusingLive::default();
    let insert = Insert::new("clap:not.installed");
    let mut resolver = ParameterValueResolver::new(
        "mix.insert_param",
        insert,
        48_000.0,
        TrackId(0),
        0,
        crate::PluginSources { live: Some(&mut live), temporary: true },
    );
    let err = resolver.resolve(gain, &json!("loud")).unwrap_err().to_string();
    assert!(!resolver.tried_instance, "no temporary instance for refused text");
    drop(resolver);
    let examples = format!("gain {:.1} live, gain {:.1} live, gain {:.1} live", gain.min, gain.default, gain.max);
    assert!(
        err.contains(&format!("`loud` is not a value of Gain (gain); examples: {examples}")),
        "examples are the live text at min, default, max: {err}"
    );
    assert_eq!(live.parsed, [("gain".to_string(), "loud".to_string())], "the live instance was asked once, for this parameter and text");
}

/// With temporary plugins off (the desktop app), text for a hosted plugin that has no live
/// instance is refused with an error that says why, instead of loading the plugin.
#[test]
fn without_temporary_plugins_text_for_a_plugin_that_is_not_running_is_refused() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let sources = crate::PluginSources { live: None, temporary: false };
    // An Audio Unit reads text on any thread, so this reaches the temporary-instance step on a
    // test thread too (CLAP and VST3 stop at the main-thread check first).
    let mut resolver = ParameterValueResolver::new("mix.insert_param", Insert::new("au:aufx:none:test"), 48_000.0, TrackId(0), 0, sources);
    let err = resolver.resolve(gain, &json!("-6 dB")).unwrap_err().to_string();
    assert!(err.contains("is not running in this slot yet") && err.contains("pass a number"), "{err}");
    assert!(!resolver.tried_instance, "no temporary instance was loaded");
    assert_eq!(resolver.resolve(gain, &json!(0.5)).unwrap(), 0.5, "a number still works");

    let mut e = Engine::default();
    e.set_temporary_plugins(false);
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
    // A built-in reads its own text without an instance, so it is unaffected.
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "gain", "value": "-6 dB"})).unwrap();
}

/// A filter whose text switches from Hz to kHz, clamping what it parses as hosted plugins do.
struct HzThenKhz;

impl Plugin for HzThenKhz {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        soundcraft_dsp::plugin_info("subtractive_synth").unwrap()
    }
    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, _value: f32) -> bool {
        true
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        let param = self.info().param(id)?;
        let number = leading_float(text)?.value as f32;
        Some((if text.to_lowercase().contains('k') { number * 1000.0 } else { number }).clamp(param.min, param.max))
    }

    fn value_text(&mut self, _id: &str, value: f32) -> Option<String> {
        Some(if value < 1000.0 { format!("{value:.1} Hz") } else { format!("{:.2} kHz", value / 1000.0) })
    }
}

#[test]
fn a_number_is_accepted_when_the_plugin_shows_it_in_another_unit() {
    let info = soundcraft_dsp::plugin_info("subtractive_synth").unwrap();
    let cutoff = info.param("cutoff").unwrap();
    assert!(cutoff.min < 500.0 && cutoff.max > 5000.0, "the range spans both units");
    let mut resolver = ParameterValueResolver::with_instance("mix.insert_param", &Insert::new(info.id), 48_000.0, Box::new(HzThenKhz));
    for (text, hz) in [("500", 500.0), ("5000", 5000.0), ("5000 Hz", 5000.0), ("5 kHz", 5000.0), ("0.5 kHz", 500.0)] {
        assert_eq!(resolver.resolve(cutoff, &json!(text)).unwrap(), hz, "{text}");
    }
    for text in ["1", "90000"] {
        let e = resolver.resolve(cutoff, &json!(text)).unwrap_err().to_string();
        assert!(e.contains("out of range"), "{e}");
    }
}

#[test]
fn a_plugin_that_parses_garbage_as_zero_is_rejected() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let mut resolver = ParameterValueResolver::with_instance("mix.insert_param", &Insert::new("gain"), 48_000.0, Box::new(GarbageParsesAsZero));

    let zero = resolver.resolve(gain, &json!("0")).unwrap();
    assert_eq!(zero, 0.0, "a displayed zero is a real value");
    let twenty_nine = resolver.resolve(gain, &json!("29")).unwrap();
    assert!((twenty_nine - 0.028).abs() < 1e-6, "{twenty_nine}");
    let rounded = resolver.resolve(gain, &json!("30.4")).unwrap();
    assert!((rounded - 0.304).abs() < 1e-4, "30.4 displays as 30, {rounded}");

    let garbage = resolver.resolve(gain, &json!("twintig")).unwrap_err().to_string();
    assert!(garbage.contains("`twintig` is not a value of Gain (gain); examples:"), "{garbage}");
    assert!(garbage.contains("examples"), "{garbage}");
    assert!(!garbage.contains("out of range"), "{garbage}");

    let high = resolver.resolve(gain, &json!("500")).unwrap_err().to_string();
    assert!(high.contains("`500` is out of range for Gain (gain) (0 … 100)"), "{high}");
    let low = resolver.resolve(gain, &json!("-1")).unwrap_err().to_string();
    assert!(low.contains("out of range") && low.contains("(0 … 100)"), "{low}");
    let edge = resolver.resolve(gain, &json!("100.6")).unwrap_err().to_string();
    assert!(edge.contains("out of range"), "{edge}");
    let just_inside = resolver.resolve(gain, &json!("100.4")).unwrap();
    assert!((just_inside - 1.0).abs() < 1e-5, "{just_inside}");
}

/// CLAP and VST3 parse text on the main thread only, and test threads are not the main thread
/// where editors are hosted. The error says so instead of calling the text "not a value".
#[test]
fn hosted_text_off_the_main_thread_says_the_main_thread_is_needed() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    for id in ["vst3:00112233445566778899AABBCCDDEEFF", "clap:com.example.gain"] {
        let mut resolver = ParameterValueResolver::with_instance("mix.insert_param", &Insert::new(id), 48_000.0, Box::new(GarbageParsesAsZero));
        let r = resolver.resolve(gain, &json!("29"));
        if cfg!(any(target_os = "macos", windows, unix)) {
            let err = r.unwrap_err().to_string();
            assert!(err.contains("only on the main thread") && err.contains("pass a number"), "{id}: {err}");
            assert!(!err.contains("is not a value"), "{id}: {err}");
        } else {
            assert!(r.is_ok(), "{id}");
        }
        assert_eq!(resolver.resolve(gain, &json!(0.5)).unwrap(), 0.5, "{id}: a number still works");
    }
}

/// A plugin whose display text is long and carries control characters. It parses nothing.
struct NoisyDisplay;

impl Plugin for NoisyDisplay {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        &soundcraft_dsp::plugins::utility::GAIN_INFO
    }
    fn prepare(&mut self, _sample_rate: f32, _max_block: usize, _channels: usize) {}
    fn reset(&mut self) {}
    fn set_param(&mut self, _id: &str, _value: f32) -> bool {
        true
    }
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _io: &mut [Vec<f32>], _frames: usize) {}
    fn value_text(&mut self, _id: &str, _value: f32) -> Option<String> {
        Some(format!("dB\nERROR forged line\u{1b}[2J{}", "x".repeat(500)))
    }
}

#[test]
fn plugin_display_text_in_an_error_is_bounded_and_has_no_control_characters() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let mut resolver = ParameterValueResolver::with_instance("mix.insert_param", &Insert::new("gain"), 48_000.0, Box::new(NoisyDisplay));
    let err = resolver.resolve(gain, &json!("loud")).unwrap_err().to_string();
    assert!(err.contains("examples"), "{err}");
    assert!(!err.chars().any(char::is_control), "{err:?}");
    assert!(err.chars().count() < 3 * (MAX_PARAM_TEXT_CHARS + 4) + 200, "three capped examples: {}", err.chars().count());
}

#[test]
fn text_for_a_built_in_never_loads_a_temporary_instance() {
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let mut resolver = ParameterValueResolver::new(
        "mix.insert_param",
        Insert::new("gain"),
        48_000.0,
        TrackId(0),
        0,
        crate::PluginSources { live: None, temporary: true },
    );

    assert_eq!(resolver.resolve(gain, &json!(" -3 ")).unwrap(), -3.0);
    let err = resolver.resolve(gain, &json!("loud")).unwrap_err().to_string();
    assert!(err.contains("`loud` is not a value of Gain (gain)") && err.contains("examples"), "{err}");
    assert!(!resolver.tried_instance, "a built-in parses and formats its own numbers");
}

#[test]
fn a_built_in_reads_back_the_text_its_display_shows() {
    // Every built-in parameter: the text `display` shows for min, default and max resolves to
    // that value again, within the display's precision. So text means the displayed units for
    // built-ins as it does for hosted plugins, and error examples are valid input.
    for info in soundcraft_dsp::plugins() {
        let mut resolver = ParameterValueResolver::new(
            "mix.insert_param",
            Insert::new(info.id),
            48_000.0,
            TrackId(0),
            0,
            crate::PluginSources { live: None, temporary: true },
        );
        for param in info.params {
            for value in [param.min, param.default, param.max] {
                let shown = param.format(value);
                let back = resolver.resolve(param, &json!(shown)).unwrap_or_else(|err| panic!("{}.{}: `{shown}`: {err}", info.id, param.id));
                assert_eq!(param.format(back), shown, "{}.{}: `{shown}` read back as {back}", info.id, param.id);
            }
        }
        assert!(!resolver.tried_instance, "{}: a built-in reads its own display", info.id);
    }
    let gain = soundcraft_dsp::plugin_info("gain").and_then(|info| info.param("gain")).unwrap();
    let mut resolver = ParameterValueResolver::new(
        "mix.insert_param",
        Insert::new("gain"),
        48_000.0,
        TrackId(0),
        0,
        crate::PluginSources { live: None, temporary: true },
    );
    assert_eq!(resolver.resolve(gain, &json!("-3 dB")).unwrap(), -3.0);
    assert_eq!(resolver.resolve(gain, &json!("-3 db")).unwrap(), -3.0, "units ignore case");
    let err = resolver.resolve(gain, &json!("-3 ms")).unwrap_err().to_string();
    assert!(err.contains("not a value of Gain (gain)"), "another unit's suffix is refused: {err}");
    let hz =
        soundcraft_dsp::plugins().iter().flat_map(|info| info.params.iter()).find(|p| p.unit == soundcraft_dsp::Unit::Hz && p.max >= 2000.0).unwrap();
    assert_eq!(resolver.resolve(hz, &json!("1.2 kHz")).unwrap(), 1200.0, "kHz is scaled, not read as 1.2 Hz");
}

/// The same Apple Delay unit rejects a string that is not one of its parameter values.
#[cfg(target_os = "macos")]
#[test]
fn apple_au_garbage_parameter_text_is_rejected() {
    let id = "au:aufx:dely:appl";
    let info = super::super::clap::plugin_info(id).expect("Apple Delay ships with macOS");
    let param = info
        .params
        .iter()
        .find(|param| !matches!(param.unit, soundcraft_dsp::Unit::Toggle | soundcraft_dsp::Unit::Choice))
        .expect("Apple Delay has continuous parameters");
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": id})).unwrap();
    let marker = [param.max, param.min, param.default].into_iter().find(|value| value.is_finite() && *value != 0.0).unwrap_or(param.default);
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": param.id, "value": marker})).unwrap();
    let before = insert_param_value(&e, t, param.id);
    let err = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": param.id, "value": "twintig"})).unwrap_err().to_string();
    assert!(err.contains("twintig") && err.contains(&format!("{} ({})", param.name, param.id)), "{err}");
    assert!(err.contains("is not a value of") || err.contains("out of range"), "{err}");
    assert_eq!(insert_param_value(&e, t, param.id), before, "garbage must not be stored as 0");
}

/// Apple's DLS synth ships with every Mac: a hosted instrument's parameters can be set by
/// numeric id on its slot, which used to answer "not a built-in instrument".
#[cfg(target_os = "macos")]
#[test]
fn a_hosted_instruments_parameters_are_set_by_numeric_id() {
    let id = "au:aumu:dls :appl";
    let pi = super::super::clap::plugin_info(id)
        .and_then(|i| i.params.iter().find(|p| p.unit != soundcraft_dsp::Unit::Choice))
        .expect("Apple DLS ships with macOS and reports parameters");
    let n: u32 = pi.id.parse().unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "instrument": id})).unwrap();
    let t = e.session().tracks[0].id;
    let v = (pi.min + pi.max) / 2.0;
    e.execute("mix.instrument_param", &json!({"track": t.0, "param": n, "value": v})).unwrap();
    assert_eq!(instrument_params(&e, t).get(pi.id), Some(&v));
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": "instrument", "param": n, "value": pi.max})).unwrap();
    assert_eq!(instrument_params(&e, t).get(pi.id), Some(&pi.max));
    let auto = format!("plugin:instrument:{n}");
    e.execute("automation.set_point", &json!({"tracks": [t.0], "param": auto, "at": 0, "value": pi.min})).unwrap();
}

fn plugin_lanes(e: &Engine, t: TrackId) -> Vec<(u8, String)> {
    e.session()
        .track(t)
        .map(|tr| {
            tr.automation
                .iter()
                .filter_map(|lane| match &lane.param {
                    AutoParam::Plugin { slot, param } => Some((*slot, param.clone())),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `MF Gain` is eq_7band's name for `mid_gain`. Ids, numbers and that name all store the id.
#[test]
fn insert_parameters_are_set_by_name() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "eq_7band", "params": {"MF Gain": -3.0, "mid_freq": 2500.0}})).unwrap();
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -3.0);
    assert_eq!(insert_param_value(&e, t, "mid_freq"), 2500.0);
    assert!(!e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.contains_key("MF Gain"));

    let r = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "  mf   gain ", "value": -6.0})).unwrap();
    assert_eq!(r["value"], -6.0);
    assert_eq!(r["param"], "mid_gain");
    assert_eq!(r["id"], "mid_gain");
    assert_eq!(r["name"], "MF Gain");
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -6.0);

    // The id still addresses the same parameter.
    e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": "mid_gain", "value": -1.5})).unwrap();
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -1.5);

    let r = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"MF Gain": -4.0, "mid_freq": 1500.0}})).unwrap();
    assert_eq!(r["set"], 2);
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -4.0);
    assert_eq!(insert_param_value(&e, t, "mid_freq"), 1500.0);

    // Two keys, one parameter: nothing is stored.
    let depth = e.revision;
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"mid_gain": 1.0, "MF Gain": 2.0}})).unwrap_err().to_string();
    assert!(err.contains("both set") && err.contains("MF Gain (mid_gain)"), "{err}");
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -4.0);
    assert_eq!(e.revision, depth);

    // A later unknown key does not keep the earlier name.
    let err = e.execute("mix.insert_params", &json!({"track": t, "slot": 0, "params": {"MF Gain": -9.0, "nope": 1.0}})).unwrap_err().to_string();
    assert!(err.contains("nope is not a parameter of EQ 7-Band"), "{err}");
    assert_eq!(insert_param_value(&e, t, "mid_gain"), -4.0);
    assert_eq!(e.revision, depth);

    // mix.insert resolves every key before it writes the slot.
    let err = e
        .execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": "eq_7band", "params": {"MF Gain": -3.0, "nope": 1.0}}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("nope"), "{err}");
    assert!(e.session().tracks[0].mixer.inserts[1].is_none());
    assert_eq!(e.revision, depth);
}

#[test]
fn automation_lanes_store_the_parameter_id_for_a_name() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    // "Cutoff" lowercases to the id. "Filter Env" does not, so it has to match the name.
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:instrument:Cutoff", "at": 0, "value": 400.0})).unwrap();
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:instrument:Filter Env", "at": 100, "value": -10.0})).unwrap();
    assert!(plugin_lanes(&e, t).contains(&(INSTRUMENT_AUTO_SLOT, "cutoff".to_string())));
    assert!(plugin_lanes(&e, t).contains(&(INSTRUMENT_AUTO_SLOT, "filter_env_amount".to_string())));
    assert!(!plugin_lanes(&e, t).iter().any(|(_, param)| param == "filter env" || param == "Cutoff"));

    e.execute("track.new", &json!({})).unwrap();
    let audio = e.session().tracks[1].id;
    e.execute("mix.insert", &json!({"track": audio.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    e.execute("automation.set_point", &json!({"track": audio.0, "param": "plugin:a:MF Gain", "at": 10, "value": -4.0})).unwrap();
    e.execute("automation.write_range", &json!({"track": audio.0, "param": "plugin:a:MF   Gain", "start": 0, "end": 48_000, "value": -6.0})).unwrap();
    let lane = AutoParam::Plugin { slot: 0, param: "mid_gain".into() };
    let written = e.session().track(audio).and_then(|tr| tr.lane(&lane)).unwrap();
    assert_eq!(written.value_at(1000, f32::NAN), -6.0);
    assert!(!plugin_lanes(&e, audio).iter().any(|(_, param)| param.to_ascii_lowercase().contains("mf")));
    let cleared = e.execute("automation.clear", &json!({"track": audio.0, "param": "plugin:a:mf gain", "start": 0, "end": 48_000})).unwrap();
    assert!(cleared["removed"].as_u64().unwrap_or(0) > 0);
    assert_eq!(plugin_lanes(&e, audio), vec![(0, "mid_gain".to_string())]);

    // Slot B is empty, so the parsed key is stored as AutoParam::parse left it.
    e.execute("automation.set_point", &json!({"track": audio.0, "param": "plugin:b:MF   Gain", "at": 20, "value": 1.0})).unwrap();
    assert!(plugin_lanes(&e, audio).contains(&(0, "mid_gain".to_string())));
    assert!(plugin_lanes(&e, audio).contains(&(1, "MF   Gain".to_string())));

    let depth = e.revision;
    let before = plugin_lanes(&e, audio);
    let err =
        e.execute("automation.set_point", &json!({"track": audio.0, "param": "plugin:a:not-a-real-param", "at": 30, "value": 1.0})).unwrap_err();
    assert!(err.to_string().contains("not-a-real-param is not a parameter of EQ 7-Band"), "{err}");
    assert_eq!(plugin_lanes(&e, audio), before);
    assert_eq!(e.revision, depth);
}

#[test]
fn automation_names_resolve_per_track_before_anything_is_stored() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    e.execute("track.new", &json!({})).unwrap();
    let (eq, empty) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.execute("mix.insert", &json!({"track": eq.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    e.execute("automation.set_point", &json!({"tracks": [eq.0, empty.0], "param": "plugin:a:MF Gain", "at": 10, "value": -4.0})).unwrap();
    assert_eq!(plugin_lanes(&e, eq), vec![(0, "mid_gain".to_string())]);
    assert_eq!(plugin_lanes(&e, empty), vec![(0, "MF Gain".to_string())]);

    e.execute("track.new", &json!({})).unwrap();
    e.execute("track.new", &json!({})).unwrap();
    let (eq, gain) = (e.session().tracks[2].id, e.session().tracks[3].id);
    e.execute("mix.insert", &json!({"track": eq.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    e.execute("mix.insert", &json!({"track": gain.0, "slot": 0, "plugin": "gain"})).unwrap();
    let depth = e.revision;
    let err =
        e.execute("automation.set_point", &json!({"tracks": [eq.0, gain.0], "param": "plugin:a:MF Gain", "at": 10, "value": -4.0})).unwrap_err();
    assert!(err.to_string().contains("is not a parameter of Gain"), "{err}");
    assert!(plugin_lanes(&e, eq).is_empty());
    assert!(plugin_lanes(&e, gain).is_empty());
    assert_eq!(e.revision, depth);
}

/// A view set by a parameter's name shows the lane that edits by name write to.
#[test]
fn a_view_by_parameter_name_shows_the_lane_that_is_written() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    let synth = soundcraft_dsp::plugin_info("subtractive_synth").unwrap().params.iter().find(|p| !p.name.eq_ignore_ascii_case(p.id)).unwrap();
    for view in ["plugin:a:MF Gain".to_string(), format!("plugin:instrument:{}", synth.name)] {
        e.execute("track.view", &json!({"track": t.0, "view": view})).unwrap();
        e.execute("automation.set_point", &json!({"track": t.0, "param": view, "at": 0, "value": 0.5})).unwrap();
        let tr = e.session().track(t).unwrap();
        let shown = soundcraft_model::parse_auto_param(&tr.view).unwrap();
        assert!(tr.lane(&shown).is_some_and(|l| !l.points.is_empty()), "{view} is shown as {}", tr.view);
    }

    let before = e.session().track(t).unwrap().view.clone();
    assert!(e.execute("track.view", &json!({"track": t.0, "view": "plugin:a:no such parameter"})).is_err());
    assert_eq!(e.session().track(t).unwrap().view, before);

    // A lane whose parameter the plugin now in the slot lacks, as older versions left one behind, can still be shown.
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
    let left = AutoParam::Plugin { slot: 0, param: "mid_gain".into() };
    e.session_mut().track_mut(t).unwrap().lane_mut(&left).set_point(0, 1.0);
    e.execute("track.view", &json!({"track": t.0, "view": "plugin:a:mid_gain"})).unwrap();
    assert_eq!(e.session().track(t).unwrap().view, "plugin:a:mid_gain");
}

/// Apple's Delay unit: a parameter is set by the name `plugin_info` reports.
#[cfg(target_os = "macos")]
#[test]
fn apple_au_parameter_is_set_by_name() {
    let id = "au:aufx:dely:appl";
    let info = super::super::clap::plugin_info(id).expect("Apple Delay ships with macOS");
    let norm = super::super::param_key::normalize_key;
    let param = info
        .params
        .iter()
        .find(|param| {
            let name = norm(param.name);
            !name.is_empty() && name != norm(param.id) && info.params.iter().filter(|other| norm(other.name) == name).count() == 1
        })
        .expect("Apple Delay has a uniquely named parameter");
    let target = [param.max, param.min]
        .into_iter()
        .find(|value| value.is_finite() && (*value - param.default).abs() > 1e-4)
        .expect("the parameter has a finite value other than its default");
    let expected = param.clamp(target);
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id.0;
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": id})).unwrap();
    let result = e.execute("mix.insert_param", &json!({"track": t, "slot": 0, "param": param.name, "value": target})).unwrap();
    assert_eq!(result["id"], param.id);
    assert_eq!(result["param"], param.id);
    assert_eq!(result["name"], param.name);
    assert_eq!(insert_param_value(&e, t, param.id), expected);
    assert!(!e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.contains_key(param.name));
}

#[test]
fn an_empty_slot_rejects_an_oversized_automation_key() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    let key = "x".repeat(201);
    let depth = e.revision;
    let err =
        e.execute("automation.set_point", &json!({"track": t.0, "param": format!("plugin:b:{key}"), "at": 0, "value": 1.0})).unwrap_err().to_string();
    assert!(err.contains("at most 200"), "{err}");
    assert!(!err.contains(&key), "{err}");
    assert!(plugin_lanes(&e, t).is_empty());
    assert_eq!(e.revision, depth);
}

#[test]
fn a_missing_plugins_lane_is_edited_by_its_id() {
    // An unknown hosted id is scanned for: never in the machine's installed plugins.
    crate::cmd::clap::leave_out_system_plugin_folders();
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    let stored = AutoParam::Plugin { slot: 0, param: "7".into() };
    {
        let tr = e.session_mut().track_mut(t).unwrap();
        let mut missing = Insert::new("clap:vendor.missing");
        // Write to Current writes the value the session holds; without one it skips the lane.
        missing.params.insert("7".into(), 0.75);
        tr.mixer.inserts[0] = Some(missing);
        tr.lane_mut(&stored).set_point(0, 0.5);
    }
    let points =
        |e: &Engine| e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>());
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:7", "at": 10, "value": 1.0})).unwrap();
    assert_eq!(points(&e), Some(vec![(0, 0.5), (10, 1.0)]));
    e.execute("automation.write_range", &json!({"track": t.0, "param": "plugin:a:7", "start": 20, "end": 30, "value": 0.25})).unwrap();
    let written = points(&e).unwrap();
    assert!(written.contains(&(20, 0.25)) && written.contains(&(30, 0.25)), "{written:?}");

    // The shown lane: what the app draws on, Write to Current and Paste go to the same lane.
    e.session_mut().track_mut(t).unwrap().view = "plugin:a:7".into();
    e.execute("automation.write_to_current", &json!({"track": t.0, "start": 40, "end": 50})).unwrap();
    e.execute("edit.copy", &json!({"tracks": [t.0], "start": 0, "end": 15})).unwrap();
    let pasted = e.execute("edit.paste_to_current_automation", &json!({"tracks": [t.0], "at": 100})).unwrap();
    assert!(pasted["points"].as_u64().unwrap() > 0, "{pasted}");
    let all = points(&e).unwrap();
    assert!(all.contains(&(40, 0.75)) && all.iter().any(|p| p.0 >= 100), "{all:?}");
    assert_eq!(plugin_lanes(&e, t), vec![(0, "7".to_string())], "no other lane is made");

    // A name is not resolved without metadata, so it does not clear the id lane.
    let missed = e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:Gain"})).unwrap();
    assert_eq!(missed["removed"], 0);

    let cleared = e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:7"})).unwrap();
    assert!(cleared["removed"].as_u64().unwrap_or(0) > 0, "{cleared}");
    let points = e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len());
    assert_eq!(points, Some(0));
    assert!(!plugin_lanes(&e, t).iter().any(|(_, param)| param == "gain"));
}

#[test]
fn clear_keeps_an_uppercase_id_when_the_plugin_has_no_metadata() {
    // An unknown hosted id is scanned for: never in the machine's installed plugins.
    crate::cmd::clap::leave_out_system_plugin_folders();
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    let stored = AutoParam::Plugin { slot: 0, param: "Gain".into() };
    {
        let tr = e.session_mut().track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(Insert::new("clap:vendor.missing"));
        tr.lane_mut(&stored).set_point(0, 0.25);
    }
    // The lowercased id is a different parameter. It clears nothing.
    let missed = e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:gain"})).unwrap();
    assert_eq!(missed["removed"], 0);
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len()), Some(1));

    // The prefix may be any case. The id text is the caller's.
    let cleared = e.execute("automation.clear", &json!({"track": t.0, "param": "PLUGIN:A:Gain"})).unwrap();
    assert!(cleared["removed"].as_u64().unwrap_or(0) > 0, "{cleared}");
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len()), Some(0));

    // Writing keeps the caller's case too.
    e.execute("automation.set_point", &json!({"track": t.0, "param": "Plugin:a:Gain", "at": 5, "value": 1.0})).unwrap();
    assert_eq!(plugin_lanes(&e, t), vec![(0, "Gain".to_string())]);

    // The 200-character cap still applies to an exact clear.
    let key = "G".repeat(201);
    let err = e.execute("automation.clear", &json!({"track": t.0, "param": format!("plugin:a:{key}")})).unwrap_err().to_string();
    assert!(err.contains("at most 200"), "{err}");
    assert!(!err.contains(&key), "{err}");
}

#[test]
fn clear_removes_a_lane_left_behind_by_a_replaced_plugin() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    let stored = AutoParam::Plugin { slot: 0, param: "LegacyParam".into() };
    e.session_mut().track_mut(t).unwrap().lane_mut(&stored).set_point(10, 0.5);
    let depth = e.revision;

    // A different case is not that stored id, and the new plugin does not know the name.
    let err = e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:legacyparam"})).unwrap_err().to_string();
    assert!(err.contains("not a parameter of EQ 7-Band"), "{err}");
    assert_eq!(e.revision, depth);
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len()), Some(1));

    let cleared = e.execute("automation.clear", &json!({"track": t.0, "param": "Plugin:a:LegacyParam"})).unwrap();
    assert!(cleared["removed"].as_u64().unwrap_or(0) > 0, "{cleared}");
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len()), Some(0));

    // A key the current plugin does know still resolves, so clear removes that lane.
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:MF Gain", "at": 0, "value": -3.0})).unwrap();
    let cleared = e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:mf gain"})).unwrap();
    assert!(cleared["removed"].as_u64().unwrap_or(0) > 0, "{cleared}");
    let mid = AutoParam::Plugin { slot: 0, param: "mid_gain".into() };
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&mid)).map(|lane| lane.points.len()), Some(0));
    assert_eq!(e.session().track(t).and_then(|tr| tr.lane(&stored)).map(|lane| lane.points.len()), Some(0));
}

/// Two mono tracks, each with a Gain insert and a send in every slot, grouped with `attributes`.
fn linked_pair(attributes: &[&str]) -> Engine {
    let mut e = Engine::default();
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    for name in ["A", "B"] {
        e.execute("track.new", &json!({"count": 1, "name": name, "format": "mono"})).unwrap();
        for slot in 0..INSERT_SLOTS {
            e.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": "gain"})).unwrap();
        }
        for slot in 0..SEND_SLOTS {
            e.execute("mix.send", &json!({"track": name, "slot": slot, "bus": "Verb", "level_db": -10.0})).unwrap();
        }
    }
    e.execute("track.group", &json!({"tracks": ["A", "B"], "attributes": attributes})).unwrap();
    e
}

/// `mix.send` with `level_db` on an existing send moves linked sends in the same slot by the same amount.
#[test]
fn mix_send_level_on_an_existing_send_moves_linked_sends() {
    let mut e = linked_pair(&["send_a_level"]);
    e.execute("mix.send", &json!({"track": "A", "slot": 0, "bus": "Verb", "level_db": -4.0})).unwrap();
    let level = |e: &Engine, n: &str, slot: usize| e.session().track_by_name(n).unwrap().mixer.sends[slot].as_ref().unwrap().level_db;
    assert_eq!(level(&e, "A", 0), -4.0);
    assert_eq!(level(&e, "B", 0), -4.0, "B moved by the same 6 dB");
    assert_eq!(level(&e, "B", 1), -10.0, "another slot is not linked");
}

/// Grouped tracks in one `mix.insert_bypass` call with no `value`: each plugin flips once. A
/// partner reached through the group must not flip the other back.
#[test]
fn grouped_tracks_in_one_bypass_call_each_flip_once() {
    let mut e = linked_pair(&["insert_a_bypass"]);
    let bypass = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().mixer.inserts[0].as_ref().unwrap().bypass;
    e.execute("mix.insert_bypass", &json!({"tracks": ["A", "B"], "slot": 0})).unwrap();
    assert!(bypass(&e, "A") && bypass(&e, "B"), "both were active, so both are bypassed");
    // Mixed states: each requested plugin swaps its own.
    let b = e.session().track_by_name("B").unwrap().id;
    e.session_mut().track_mut(b).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = false;
    e.execute("mix.insert_bypass", &json!({"tracks": ["A", "B"], "slot": 0})).unwrap();
    assert_eq!((bypass(&e, "A"), bypass(&e, "B")), (false, true));
    // One requested track: its partner follows it.
    e.execute("mix.insert_bypass", &json!({"track": "A", "slot": 0})).unwrap();
    assert_eq!((bypass(&e, "A"), bypass(&e, "B")), (true, true));
}

/// `insert_c_bypass` is ("insert_bypass", slot 2); `mute` is ("mute", 0).
fn kind_and_slot(a: &GroupAttribute) -> (String, usize) {
    match a.slot {
        Some(slot) => {
            let mut parts = a.id.split('_');
            let (kind, _, control) = (parts.next().unwrap(), parts.next(), parts.next().unwrap());
            (format!("{kind}_{control}"), slot)
        }
        None => (a.id.to_string(), 0),
    }
}

/// The state of track `name` that `a` links, as text so every control compares alike.
fn linked_state(e: &Engine, name: &str, a: &GroupAttribute) -> String {
    let m = &e.session().track_by_name(name).unwrap().mixer;
    let (kind, slot) = kind_and_slot(a);
    let ins = m.inserts[slot].as_ref().unwrap();
    let send = m.sends[slot].as_ref().unwrap();
    match kind.as_str() {
        "volume" => format!("{}", m.volume_db),
        "mute" => format!("{}", m.mute),
        "pan" => format!("{:?}", m.pan),
        "insert_controls" => format!("{:?}", ins.params),
        "insert_bypass" => format!("{}", ins.bypass),
        "send_level" => format!("{}", send.level_db),
        "send_mute" => format!("{}", send.mute),
        "send_pan" => format!("{}", send.pan),
        "record" => format!("{}", m.record_arm),
        "input_monitor" => format!("{}", m.input_monitor),
        "solo" => format!("{}", m.solo),
        "automation_mode" => format!("{:?}", m.automation_mode),
        other => panic!("no test for group attribute `{other}`"),
    }
}

/// The command that changes `a` on track A.
fn change_on_a(a: &GroupAttribute) -> (&'static str, Value) {
    let (kind, slot) = kind_and_slot(a);
    match kind.as_str() {
        "volume" => ("mix.volume", json!({"tracks": ["A"], "db": -6.0})),
        "mute" => ("mix.mute", json!({"tracks": ["A"], "value": true})),
        "pan" => ("mix.pan", json!({"tracks": ["A"], "pan": 0.5})),
        "insert_controls" => ("mix.insert_param", json!({"track": "A", "slot": slot, "param": "gain", "value": -6.0})),
        "insert_bypass" => ("mix.insert_bypass", json!({"track": "A", "slot": slot, "value": true})),
        "send_level" => ("mix.send_level", json!({"track": "A", "slot": slot, "db": -4.0})),
        "send_mute" => ("mix.send_level", json!({"track": "A", "slot": slot, "mute": true})),
        "send_pan" => ("mix.send_level", json!({"track": "A", "slot": slot, "pan": -0.5})),
        "record" => ("mix.record_arm", json!({"tracks": ["A"], "value": true})),
        "input_monitor" => ("mix.input_monitor", json!({"tracks": ["A"], "value": true})),
        "solo" => ("mix.solo", json!({"tracks": ["A"], "value": true})),
        "automation_mode" => ("mix.automation_mode", json!({"tracks": ["A"], "mode": "write"})),
        other => panic!("no test for group attribute `{other}`"),
    }
}

#[test]
fn each_group_attribute_links_only_when_the_group_has_it() {
    for a in GROUP_ATTRIBUTES {
        let (cmd, params) = change_on_a(a);
        // Linked: B follows A.
        let mut e = linked_pair(&[a.id]);
        let before = linked_state(&e, "B", a);
        e.execute(cmd, &params).unwrap();
        assert_ne!(linked_state(&e, "A", a), before, "`{cmd}` did not change `{}` on A", a.id);
        assert_ne!(linked_state(&e, "B", a), before, "`{}` is linked, but B did not move with A", a.id);
        // Every other attribute linked, this one not, also the same control in other slots: B stays put.
        let others: Vec<&str> = GROUP_ATTRIBUTES.iter().map(|x| x.id).filter(|id| *id != a.id).collect();
        let mut e = linked_pair(&others);
        e.execute(cmd, &params).unwrap();
        assert_eq!(linked_state(&e, "B", a), before, "`{}` is not linked, but B moved with A", a.id);
    }
}

/// Six vocals with the same plugin in insert A: one key change reaches every one of them, but
/// never a different plugin or an empty slot, and the reply counts those skips.
#[test]
fn linked_plugin_controls_reach_only_the_same_plugin_in_the_same_slot() {
    let mut e = Engine::default();
    let names = ["V1", "V2", "V3", "V4", "Other", "Empty"];
    for name in names {
        e.execute("track.new", &json!({"count": 1, "name": name, "format": "mono"})).unwrap();
    }
    for name in &names[..4] {
        e.execute("mix.insert", &json!({"track": name, "slot": 0, "plugin": "gain"})).unwrap();
    }
    e.execute("mix.insert", &json!({"track": "Other", "slot": 0, "plugin": "compressor"})).unwrap();
    e.execute("track.group", &json!({"tracks": names, "attributes": ["insert_a_controls"]})).unwrap();
    let other = e.session().track_by_name("Other").unwrap().mixer.inserts[0].clone();
    let undo = e.undo_history().len();

    let r = e.execute("mix.insert_param", &json!({"track": "V1", "slot": 0, "param": "gain", "value": -6.0})).unwrap();
    assert_eq!(r["linked"].as_array().map(Vec::len), Some(3), "{r}");
    assert_eq!(r["skipped"], 2, "the compressor and the empty slot are skipped: {r}");
    for name in &names[..4] {
        assert_eq!(e.session().track_by_name(name).unwrap().mixer.inserts[0].as_ref().unwrap().params["gain"], -6.0, "{name}");
    }
    assert_eq!(e.session().track_by_name("Other").unwrap().mixer.inserts[0], other, "another plugin keeps its controls");
    assert!(e.session().track_by_name("Empty").unwrap().mixer.inserts[0].is_none(), "an empty slot stays empty");
    assert_eq!(e.undo_history().len(), undo + 1, "one change and its links are one undo step");
    e.execute("edit.undo", &json!({})).unwrap();
    for name in &names[..4] {
        assert_eq!(e.session().track_by_name(name).unwrap().mixer.inserts[0].as_ref().unwrap().params["gain"], 0.0, "{name}");
    }

    // Preset recall links its values too.
    let r = e.execute("mix.insert_params", &json!({"track": "V2", "slot": 0, "params": {"gain": 3.0}})).unwrap();
    assert_eq!((r["linked"].as_array().map(Vec::len), r["skipped"].as_u64()), (Some(3), Some(2)));
    assert_eq!(e.session().track_by_name("V4").unwrap().mixer.inserts[0].as_ref().unwrap().params["gain"], 3.0);

    // Saving a preset only names it on the insert it was saved from: the others may hold other settings.
    let r = e.execute("mix.insert_params", &json!({"track": "V1", "slot": 0, "params": {}, "preset": "Bright"})).unwrap();
    assert_eq!((r["linked"].as_array().map(Vec::len), r["skipped"].as_u64()), (Some(0), Some(0)), "{r}");
    assert_eq!(e.session().track_by_name("V1").unwrap().mixer.inserts[0].as_ref().unwrap().preset, "Bright");
    for name in &names[1..4] {
        assert_ne!(e.session().track_by_name(name).unwrap().mixer.inserts[0].as_ref().unwrap().preset, "Bright", "{name}");
    }
    // Recalling it sets values, so the members that took them take the name too.
    e.execute("mix.insert_params", &json!({"track": "V1", "slot": 0, "params": {"gain": 1.0}, "preset": "Bright"})).unwrap();
    assert_eq!(e.session().track_by_name("V3").unwrap().mixer.inserts[0].as_ref().unwrap().preset, "Bright");
}

#[test]
fn group_attributes_are_validated_and_reported() {
    let mut e = linked_pair(&["volume"]);
    let err = e.execute("track.group", &json!({"tracks": ["A"], "attributes": ["volume", "fader_flip", "colour"]})).unwrap_err().to_string();
    assert!(err.contains("fader_flip") && err.contains("colour"), "the error names each unknown attribute: {err}");
    assert_eq!(e.session().groups.len(), 1, "a refused group is not made");
    assert!(e.execute("track.group", &json!({"tracks": ["A"], "attributes": "volume"})).is_err(), "a bare string is not a list");

    let r = e.execute("track.group", &json!({"tracks": ["A"]})).unwrap();
    assert_eq!(r["attributes"], json!(DEFAULT_GROUP_ATTRIBUTES), "a group made without `attributes` links the defaults");

    let g = e.session().groups[0].id.0;
    let err = e.execute("track.group_modify", &json!({"group": g, "attributes": ["pan", "nope"]})).unwrap_err().to_string();
    assert!(err.contains("nope"), "{err}");
    assert_eq!(e.session().groups[0].attributes, ["volume"], "a refused modify changes nothing");
    let r = e.execute("track.group_modify", &json!({"group": g, "attributes": ["solo", "pan", "solo"]})).unwrap();
    assert_eq!(r["attributes"], json!(["pan", "solo"]));
}

#[test]
fn attributes_changed_on_a_group_that_followed_the_session_defaults_are_saved() {
    let mut e = linked_pair(&["volume"]);
    let s = e.session_mut();
    s.group_attribute_defaults = Some(vec!["volume".into()]);
    s.groups[0].use_defaults = true;
    let g = s.groups[0].id.0;
    // A new name alone leaves the group following the defaults, also when the dialog sends its attributes along.
    e.execute("track.group_modify", &json!({"group": g, "name": "Pair", "attributes": ["volume"]})).unwrap();
    assert!(e.session().groups[0].use_defaults);
    e.execute("track.group_duplicate", &json!({"group": g, "attributes": ["pan"]})).unwrap();
    e.execute("track.group_modify", &json!({"group": g, "attributes": ["mute"]})).unwrap();
    let reopened = soundcraft_model::Session::from_json(&e.session().to_json().unwrap()).unwrap();
    let attributes: Vec<_> = reopened.groups.iter().map(|g| g.attributes.clone()).collect();
    assert_eq!(attributes, [["mute"], ["pan"]]);
}

#[test]
fn modifying_a_group_without_attributes_keeps_its_saved_ones() {
    let mut e = linked_pair(&["volume"]);
    // A session saved by another build can hold names this one does not link.
    e.session_mut().groups[0].attributes = vec!["volume".into(), "future_control".into()];
    let g = e.session().groups[0].id.0;
    let r = e.execute("track.group_modify", &json!({"group": g, "name": "Pair"})).unwrap();
    assert_eq!(r["attributes"], json!(["volume", "future_control"]));
}

#[test]
fn linked_pan_skips_a_member_with_a_different_channel_count() {
    let mut e = linked_pair(&["pan"]);
    e.execute("track.new", &json!({"count": 1, "name": "S", "format": "stereo"})).unwrap();
    let g = e.session().groups[0].id.0;
    e.execute("track.group_modify", &json!({"group": g, "tracks": ["A", "B", "S"]})).unwrap();
    let stereo = e.session().track_by_name("S").unwrap().mixer.pan.clone();
    e.execute("mix.pan", &json!({"tracks": ["A"], "pan": 0.5})).unwrap();
    assert_eq!(e.session().track_by_name("B").unwrap().mixer.pan, [0.5]);
    assert_eq!(e.session().track_by_name("S").unwrap().mixer.pan, stereo, "a mono pan must not move one side of a stereo pair");
}

/// A, B and C (mono), each with a Gain insert and a send to "Verb" in slots A and B, in two
/// overlapping groups {A, B} and {B, C} that both link `attributes`.
fn overlapping_groups(attributes: &[&str]) -> Engine {
    let mut e = Engine::default();
    e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
    for name in ["A", "B", "C"] {
        e.execute("track.new", &json!({"count": 1, "name": name, "format": "mono"})).unwrap();
        for slot in 0..2 {
            e.execute("mix.insert", &json!({"track": name, "slot": slot, "plugin": "gain"})).unwrap();
            e.execute("mix.send", &json!({"track": name, "slot": slot, "bus": "Verb", "level_db": -10.0})).unwrap();
        }
        e.execute("mix.volume", &json!({"tracks": [name], "db": 0.0})).unwrap();
    }
    e.execute("track.group", &json!({"tracks": ["A", "B"], "attributes": attributes})).unwrap();
    e.execute("track.group", &json!({"tracks": ["B", "C"], "attributes": attributes})).unwrap();
    e
}

fn track<'a>(e: &'a Engine, name: &str) -> &'a soundcraft_model::Track {
    e.session().track_by_name(name).unwrap()
}

/// With groups {A, B} and {B, C}, targeting A and B moves C too, in either order: B's move reaches
/// its other group even when B already moved as A's sibling.
#[test]
fn overlapping_groups_move_the_same_whatever_the_target_order() {
    let positions = |e: &Engine| ["A", "B", "C"].map(|n| (track(e, n).mixer.volume_db, track(e, n).mixer.pan[0]));
    let mut results = Vec::new();
    for order in [["A", "B"], ["B", "A"]] {
        let mut e = overlapping_groups(&["pan", "volume"]);
        let c = e.session().track_by_name("C").unwrap().id;
        let tc = e.session_mut().track_mut(c).unwrap();
        tc.mixer.volume_db = -6.0;
        tc.mixer.pan[0] = -0.2;
        e.execute("mix.volume", &json!({"tracks": order, "db": -3.0})).unwrap();
        e.execute("mix.pan", &json!({"tracks": order, "pan": 0.4})).unwrap();
        results.push(positions(&e));
    }
    assert_eq!(results[0], results[1], "the target order changed the result");
    let [a, b, c] = results[0];
    assert_eq!((a, b), ((-3.0, 0.4), (-3.0, 0.4)), "A and B start level, so both end at the value asked for");
    assert_eq!(c.0, -9.0, "C follows B's 3 dB move from its own level");
    assert!((c.1 - 0.2).abs() < 1e-6, "C follows B's pan move from its own position: {}", c.1);
}

/// A track in two groups moves once when both its groups' targets move, not once per group.
#[test]
fn overlapping_groups_move_a_shared_member_once() {
    let mut e = overlapping_groups(&["pan", "volume"]);
    e.execute("mix.pan", &json!({"tracks": ["A", "C"], "pan": 0.4})).unwrap();
    assert_eq!([track(&e, "A").mixer.pan[0], track(&e, "B").mixer.pan[0], track(&e, "C").mixer.pan[0]], [0.4, 0.4, 0.4]);
    e.execute("mix.volume", &json!({"tracks": ["A", "C"], "delta_db": -3.0})).unwrap();
    assert_eq!([track(&e, "A").mixer.volume_db, track(&e, "B").mixer.volume_db, track(&e, "C").mixer.volume_db], [-3.0, -3.0, -3.0]);
}

/// Relative links keep each member's offset, stop at the control's end, and leave other slots alone.
#[test]
fn relative_links_keep_offsets_clamp_and_stay_in_their_slot() {
    let mut e = linked_pair(&["pan", "send_a_level", "send_a_pan"]);
    // Unequal starts, set past the link.
    let b = e.session().track_by_name("B").unwrap().id;
    let tb = e.session_mut().track_mut(b).unwrap();
    tb.mixer.pan[0] = 0.8;
    // B's send A sits 5 dB above A's (-10) and left of it (A's is centred).
    let sb = tb.mixer.sends[0].as_mut().unwrap();
    sb.level_db = -5.0;
    sb.pan = -0.5;
    e.execute("mix.pan", &json!({"tracks": ["A"], "pan": 0.5})).unwrap();
    assert_eq!(track(&e, "B").mixer.pan[0], 1.0, "0.8 moved by +0.5 stops at the right end");
    e.execute("mix.pan", &json!({"tracks": ["A"], "pan": 0.0})).unwrap();
    assert_eq!(track(&e, "B").mixer.pan[0], 0.5, "the move back is by the same amount, from where B stopped");

    let send_b = |e: &Engine| track(e, "B").mixer.sends[0].clone().unwrap();
    e.execute("mix.send_level", &json!({"track": "A", "slot": 0, "db": -4.0, "pan": 0.25})).unwrap();
    assert_eq!(track(&e, "A").mixer.sends[0].as_ref().unwrap().level_db, -4.0);
    assert_eq!((send_b(&e).level_db, send_b(&e).pan), (1.0, -0.25), "B keeps its offsets from A: +5 dB and 0.5 to the left");
    e.execute("mix.send_level", &json!({"track": "A", "slot": 0, "db": 12.0, "pan": 1.0})).unwrap();
    assert_eq!((send_b(&e).level_db, send_b(&e).pan), (12.0, 0.5), "B's send stops at +12 dB, 5 dB short of its offset");
    e.execute("mix.send_level", &json!({"track": "A", "slot": 0, "db": -144.0, "pan": -1.0})).unwrap();
    assert_eq!((send_b(&e).level_db, send_b(&e).pan), (-144.0, -1.0), "a send stops at silence and at the left end");
    for name in ["A", "B"] {
        let other = track(&e, name).mixer.sends[1].clone().unwrap();
        assert_eq!((other.level_db, other.pan), (-10.0, 0.0), "send B of {name} is not linked");
    }

    let mut e = linked_pair(&["insert_a_controls"]);
    e.execute("mix.insert_param", &json!({"track": "A", "slot": 0, "param": "gain", "value": -6.0})).unwrap();
    assert_eq!(track(&e, "B").mixer.inserts[0].as_ref().unwrap().params["gain"], -6.0);
    assert_eq!(track(&e, "B").mixer.inserts[1].as_ref().unwrap().params["gain"], 0.0, "insert B of B is not linked");
}

/// A save that replaced a preset in place and stopped halfway (the app quit mid-write) leaves the
/// preset cut short, but opening it again puts the old preset back from the synced copy, and the
/// next save goes through.
#[cfg(unix)]
#[test]
fn an_interrupted_in_place_preset_save_is_recovered_when_it_is_opened() {
    use std::io::Write as _;
    let dir = std::env::temp_dir().join(format!("sc-attr-preset-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vox.json");
    let path = file.to_string_lossy().into_owned();
    let mut e = linked_pair(&["volume"]);
    e.execute("track.group_attributes_save_preset", &json!({"path": path, "name": "Vox", "attributes": ["pan"]})).unwrap();
    let saved = std::fs::read(&file).unwrap();

    let quit_halfway = std::panic::catch_unwind(|| {
        crate::io::write_in_place(&file, b"{\"format\": \"a preset that never lands\"}", |f, bytes| {
            f.write_all(&bytes[..bytes.len() / 2])?;
            panic!("the app quit during the save")
        })
    });
    assert!(quit_halfway.is_err());
    assert_ne!(std::fs::read(&file).unwrap(), saved, "the preset itself was left cut short");

    let r = e.execute("track.group_attributes_load_preset", &json!({"path": path})).unwrap();
    assert_eq!((r["name"].as_str(), &r["attributes"]), (Some("Vox"), &json!(["pan"])), "the old preset came back");
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the copy was removed once it was put back");

    let _ = std::panic::catch_unwind(|| {
        crate::io::write_in_place(&file, b"cut", |f, _| -> std::io::Result<()> {
            f.write_all(b"cu")?;
            panic!("quit again")
        })
    });
    crate::io::write_in_place(&file, b"new", |f, bytes| f.write_all(bytes)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"new", "a save after an interrupted one goes through");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A copy an interrupted save left behind never overwrites a newer preset: not after the preset
/// was deleted and saved again, not after it was replaced by another file, and not when the save
/// had finished writing and only stopped before removing the copy. A preset reached through a link
/// is put back like any other.
#[cfg(unix)]
#[test]
fn a_stale_copy_from_an_interrupted_save_never_overwrites_a_newer_preset() {
    use std::io::Write as _;
    let dir = std::env::temp_dir().join(format!("sc-attr-preset-stale-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vox.json");
    let path = file.to_string_lossy().into_owned();
    let mut e = linked_pair(&["volume"]);
    let save = |e: &mut Engine, name: &str| {
        e.execute("track.group_attributes_save_preset", &json!({"path": path, "name": name, "attributes": ["pan"], "replace": true})).unwrap();
    };
    let loaded = |e: &mut Engine, at: &str| {
        e.execute("track.group_attributes_load_preset", &json!({"path": at})).unwrap()["name"].as_str().map(str::to_string)
    };
    let quit_after = |stop: usize| {
        let interrupted = std::panic::catch_unwind(|| {
            crate::io::write_in_place(&file, b"{\"format\": \"a preset that never lands\"}", |f, bytes| {
                f.write_all(&bytes[..stop.min(bytes.len())])?;
                panic!("the app quit during the save")
            })
        });
        assert!(interrupted.is_err());
    };
    let left_beside = |dir: &std::path::Path| std::fs::read_dir(dir).unwrap().count();

    // Deleted after the interruption and saved again.
    save(&mut e, "Old");
    quit_after(5);
    std::fs::remove_file(&file).unwrap();
    save(&mut e, "Fresh");
    assert_eq!(loaded(&mut e, &path).as_deref(), Some("Fresh"), "the new preset stays");
    assert_eq!(left_beside(&dir), 1, "the stale copy went with the save");

    // Replaced by another file (as a save by rename does), then opened.
    let fresh = std::fs::read(&file).unwrap();
    quit_after(5);
    let other = dir.join("other.json");
    std::fs::write(&other, &fresh).unwrap();
    std::fs::rename(&other, &file).unwrap();
    assert_eq!(loaded(&mut e, &path).as_deref(), Some("Fresh"), "the file that replaced it stays");
    assert_eq!(left_beside(&dir), 1);

    // The save wrote everything and stopped only before removing its copy.
    let mut done = linked_pair(&["volume"]);
    let keys = dir.join("keys.json");
    done.execute("track.group_attributes_save_preset", &json!({"path": keys.to_string_lossy(), "name": "Keys", "attributes": ["pan"]})).unwrap();
    let keys_bytes = std::fs::read(&keys).unwrap();
    std::fs::remove_file(&keys).unwrap();
    let interrupted = std::panic::catch_unwind(|| {
        crate::io::write_in_place(&file, &keys_bytes, |f, bytes| {
            f.write_all(bytes)?;
            panic!("the app quit before the copy was removed")
        })
    });
    assert!(interrupted.is_err());
    assert_eq!(loaded(&mut e, &path).as_deref(), Some("Keys"), "a whole new preset is kept, not rolled back");
    assert_eq!(left_beside(&dir), 1);

    // Opened through a link: the file the link names is put back.
    let link = dir.join("link.json");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    quit_after(5);
    assert_eq!(loaded(&mut e, &link.to_string_lossy()).as_deref(), Some("Keys"), "the old preset came back through the link");
    assert_eq!(std::fs::read(&file).unwrap(), keys_bytes);
    assert_eq!(left_beside(&dir), 2, "the preset and the link, no copy");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Group attribute presets: what is saved loads back the same, from a list or from a group, and a
/// file this build can't use is refused with the reason.
#[test]
fn group_attribute_presets_round_trip_and_refuse_bad_files() {
    let dir = std::env::temp_dir().join(format!("sc-attr-presets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |n: &str| dir.join(n).to_string_lossy().into_owned();
    let mut e = linked_pair(&["volume", "send_c_level"]);

    let r = e
        .execute("track.group_attributes_save_preset", &json!({"path": path("vox.json"), "name": "Vox", "attributes": ["pan", "insert_a_controls"]}))
        .unwrap();
    assert_eq!(r["attributes"], json!(["pan", "insert_a_controls"]));
    let r = e.execute("track.group_attributes_load_preset", &json!({"path": path("vox.json")})).unwrap();
    assert_eq!((r["name"].as_str(), &r["attributes"]), (Some("Vox"), &json!(["pan", "insert_a_controls"])));

    // From a group, named after the file when no name is given.
    let g = e.session().groups[0].id.0;
    e.execute("track.group_attributes_save_preset", &json!({"path": path("pair.json"), "group": g})).unwrap();
    let r = e.execute("track.group_attributes_load_preset", &json!({"path": path("pair.json")})).unwrap();
    assert_eq!((r["name"].as_str(), &r["attributes"]), (Some("pair"), &json!(["volume", "send_c_level"])));

    // Loading changes no group: applying is track.group_modify's job.
    assert_eq!(e.session().groups[0].attributes, ["volume", "send_c_level"]);

    let err = e.execute("track.group_attributes_save_preset", &json!({"path": path("bad.json"), "attributes": ["warp"]})).unwrap_err().to_string();
    assert!(err.contains("warp"), "{err}");
    assert!(!dir.join("bad.json").exists(), "a refused preset writes nothing");
    std::fs::write(dir.join("future.json"), r#"{"format":"soundcraft-group-attributes","version":1,"name":"F","attributes":["volume","warp"]}"#)
        .unwrap();
    let err = e.execute("track.group_attributes_load_preset", &json!({"path": path("future.json")})).unwrap_err().to_string();
    assert!(err.contains("warp"), "a name this build can't link is named: {err}");
    std::fs::write(dir.join("other.json"), r#"{"format":"soundcraft-plugin-preset"}"#).unwrap();
    assert!(e.execute("track.group_attributes_load_preset", &json!({"path": path("other.json")})).is_err());
    for (version, why) in [("999", "newer"), ("0", "older than any"), ("null", "missing")] {
        let text = format!(r#"{{"format":"soundcraft-group-attributes","version":{version},"name":"V","attributes":["volume"]}}"#);
        std::fs::write(dir.join("versioned.json"), text).unwrap();
        assert!(e.execute("track.group_attributes_load_preset", &json!({"path": path("versioned.json")})).is_err(), "a {why} version is refused");
    }

    // "Vox/Lead" and "Vox_Lead" share a file name: the second save keeps the first preset
    // unless told to replace it. Saving a preset under its own name again updates it.
    let save = |e: &mut Engine, name: &str, attributes: &[&str], replace: bool| {
        e.execute(
            "track.group_attributes_save_preset",
            &json!({"path": path("Vox_Lead.json"), "name": name, "attributes": attributes, "replace": replace}),
        )
    };
    let loaded = |e: &mut Engine| e.execute("track.group_attributes_load_preset", &json!({"path": path("Vox_Lead.json")})).unwrap();
    save(&mut e, "Vox/Lead", &["volume"], false).unwrap();
    let err = save(&mut e, "Vox_Lead", &["mute"], false).unwrap_err().to_string();
    assert!(err.contains("Vox/Lead"), "the refusal names the preset it keeps: {err}");
    assert_eq!(loaded(&mut e)["attributes"], json!(["volume"]));
    save(&mut e, "Vox/Lead", &["pan"], false).unwrap();
    assert_eq!(loaded(&mut e)["attributes"], json!(["pan"]), "the same name updates its preset");
    save(&mut e, "Vox_Lead", &["mute"], true).unwrap();
    assert_eq!((loaded(&mut e)["name"].as_str(), loaded(&mut e)["attributes"].clone()), (Some("Vox_Lead"), json!(["mute"])));

    // A file the check can't read, or a preset of a version this build doesn't write, is kept too.
    std::fs::write(dir.join("Vox_Lead.json"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(save(&mut e, "Vox_Lead", &["mute"], false).is_err(), "an unreadable file is not written over");
    assert_eq!(std::fs::read(dir.join("Vox_Lead.json")).unwrap(), [0xff, 0xfe, 0x00]);
    let newer = r#"{"format":"soundcraft-group-attributes","version":2,"name":"Vox_Lead","attributes":["volume"]}"#;
    std::fs::write(dir.join("Vox_Lead.json"), newer).unwrap();
    assert!(save(&mut e, "Vox_Lead", &["mute"], false).is_err(), "a newer version under the same name is kept");
    assert_eq!(std::fs::read_to_string(dir.join("Vox_Lead.json")).unwrap(), newer);

    // A group holding a name this build can't link (saved by a newer build) saves no preset it
    // couldn't load again.
    e.session_mut().groups[0].attributes.push("future_control".into());
    let err = e.execute("track.group_attributes_save_preset", &json!({"path": path("future_group.json"), "group": g})).unwrap_err().to_string();
    assert!(err.contains("future_control"), "{err}");
    assert!(!dir.join("future_group.json").exists(), "a refused preset writes nothing");

    // A file the write root holds but the read root doesn't is still a file: the check can't
    // read it, so it is kept, not taken for a free name.
    let elsewhere = dir.join("read-root");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(dir.join("hidden.json"), b"keep me").unwrap();
    let roots = crate::file_access::AutomationRoots::new(&[&elsewhere], &[&dir]).unwrap();
    let saved = crate::file_access::confine(roots.as_ref(), || {
        e.execute("track.group_attributes_save_preset", &json!({"path": path("hidden.json"), "name": "hidden", "attributes": ["volume"]}))
    });
    assert!(saved.is_err(), "a file outside the read root is not written over");
    assert_eq!(std::fs::read(dir.join("hidden.json")).unwrap(), b"keep me");

    // Files already at the names a save writes through first are someone else's: kept as they are.
    save(&mut e, "Vox_Lead", &["mute"], true).unwrap();
    let temps: Vec<_> = crate::io::temp_names(&dir.join("Vox_Lead.json")).collect();
    std::fs::write(dir.join("Vox_Lead.json.tmp"), b"not ours").unwrap();
    std::fs::write(&temps[0], b"not ours either").unwrap();
    save(&mut e, "Vox_Lead", &["volume"], true).unwrap();
    assert_eq!(loaded(&mut e)["attributes"], json!(["volume"]));
    assert_eq!(std::fs::read(dir.join("Vox_Lead.json.tmp")).unwrap(), b"not ours");
    assert_eq!(std::fs::read(&temps[0]).unwrap(), b"not ours either");

    // A save that fails partway (here: every name it could write through is taken) keeps the
    // preset it was replacing.
    for t in &temps[1..] {
        std::fs::create_dir_all(t).unwrap();
    }
    assert!(save(&mut e, "Vox_Lead", &["pan"], true).is_err(), "the new preset could not be written");
    assert_eq!(loaded(&mut e)["attributes"], json!(["volume"]), "the old preset is whole");
    assert_eq!(std::fs::read(&temps[0]).unwrap(), b"not ours either");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Replacing a preset keeps the old file's permissions: a private preset stays private, and one
/// shared with its group stays shared, rather than taking the default mode. Unix only; the
/// Windows test below checks the swap that keeps a preset's access list there.
#[cfg(unix)]
#[test]
fn replacing_a_preset_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("sc-attr-preset-mode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vox.json");
    let path = file.to_string_lossy().into_owned();
    let mut e = linked_pair(&["volume"]);
    let save = |e: &mut Engine, attributes: &[&str]| {
        e.execute("track.group_attributes_save_preset", &json!({"path": path, "name": "vox", "attributes": attributes, "replace": true}))
    };
    let mode = || std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    save(&mut e, &["volume"]).unwrap();
    assert_eq!(mode(), 0o600, "a new preset is created private");
    for (kept, attributes) in [(0o600, ["pan"]), (0o640, ["mute"])] {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(kept)).unwrap();
        save(&mut e, &attributes).unwrap();
        let loaded = e.execute("track.group_attributes_load_preset", &json!({"path": path})).unwrap();
        assert_eq!(loaded["attributes"], json!(attributes), "the new preset replaced the old one");
        assert_eq!(mode(), kept, "the replaced preset kept its permissions");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// On Windows, replacing a preset swaps the files rather than renaming over the old one, so the
/// preset keeps what it held beyond its bytes: its access list, and attributes such as hidden.
/// The hidden flag stands in for the access list here, as it is easy to set and read back.
#[cfg(windows)]
#[test]
fn replacing_a_preset_keeps_its_attributes() {
    use std::os::windows::fs::MetadataExt as _;
    let dir = std::env::temp_dir().join(format!("sc-attr-preset-attrs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("vox.json");
    let path = file.to_string_lossy().into_owned();
    let mut e = linked_pair(&["volume"]);
    let save = |e: &mut Engine, attributes: &[&str]| {
        e.execute("track.group_attributes_save_preset", &json!({"path": path, "name": "vox", "attributes": attributes, "replace": true}))
    };
    save(&mut e, &["volume"]).unwrap();
    let hidden = winsafe::co::FILE_ATTRIBUTE::HIDDEN;
    winsafe::SetFileAttributes(&path, winsafe::GetFileAttributes(&path).unwrap() | hidden).unwrap();
    save(&mut e, &["pan"]).unwrap();
    let loaded = e.execute("track.group_attributes_load_preset", &json!({"path": path})).unwrap();
    assert_eq!(loaded["attributes"], json!(["pan"]), "the new preset replaced the old one");
    let attributes = std::fs::metadata(&file).unwrap().file_attributes();
    assert_ne!(attributes & u32::from(hidden), 0, "the replaced preset kept its attributes");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `mix.pan` reports where each target ended. A target in the same group as an earlier one keeps
/// its offset, so it doesn't end at the value asked for.
#[test]
fn pan_reports_each_targets_final_position() {
    let mut e = linked_pair(&["pan"]);
    let (a, b) = (e.session().track_by_name("A").unwrap().id.0, e.session().track_by_name("B").unwrap().id.0);
    e.session_mut().track_mut(TrackId(b)).unwrap().mixer.pan[0] = -0.5;
    let r = e.execute("mix.pan", &json!({"tracks": ["A", "B"], "pan": 0.5})).unwrap();
    let held = |e: &Engine, n: &str| e.session().track_by_name(n).unwrap().mixer.pan[0];
    assert_eq!(r["pans"], json!([{"track": a, "pan": held(&e, "A")}, {"track": b, "pan": held(&e, "B")}]));
    assert!(held(&e, "B") < 0.5, "B kept its offset below A");
}

/// Vox has a compressor on A (state "SA", threshold automated); Gtr has another compressor
/// on B with its own settings, state "SB" and automation on two parameters.
fn two_compressors() -> (Engine, Insert, Insert) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "Vox", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "Gtr", "format": "mono"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "compressor", "params": {"threshold": -30.0, "ratio": 8.0}})).unwrap();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor", "params": {"threshold": -10.0, "ratio": 2.0}})).unwrap();
    e.execute("mix.insert_bypass", &json!({"track": "Gtr", "slot": "b", "value": true})).unwrap();
    e.execute("mix.insert_state", &json!({"track": "Vox", "slot": "a", "state": soundcraft_model::b64::encode(b"SA")})).unwrap();
    e.execute("mix.insert_state", &json!({"track": "Gtr", "slot": "b", "state": soundcraft_model::b64::encode(b"SB")})).unwrap();
    let s = e.session_mut();
    let vox = s.track_by_name("Vox").unwrap().id;
    let gtr = s.track_by_name("Gtr").unwrap().id;
    s.track_mut(vox).unwrap().lane_mut(&AutoParam::Plugin { slot: 0, param: "threshold".into() }).set_point(100, -40.0);
    let g = s.track_mut(gtr).unwrap();
    g.lane_mut(&AutoParam::Plugin { slot: 1, param: "threshold".into() }).set_point(200, -5.0);
    g.lane_mut(&AutoParam::Plugin { slot: 1, param: "ratio".into() }).set_point(300, 3.0);
    let a = insert_at(&e, "Vox", 0).unwrap();
    let b = insert_at(&e, "Gtr", 1).unwrap();
    assert_ne!(a, b);
    (e, a, b)
}

fn insert_at(e: &Engine, track: &str, slot: usize) -> Option<Insert> {
    e.session().track_by_name(track).and_then(|t| t.mixer.inserts[slot].clone())
}

/// The plugin lanes of `slot` on `track`, as (param, points).
fn lanes(e: &Engine, track: &str, slot: u8) -> Vec<(String, Vec<(i64, f32)>)> {
    let t = e.session().track_by_name(track).unwrap();
    t.automation
        .iter()
        .filter_map(|l| match &l.param {
            AutoParam::Plugin { slot: s, param } if *s == slot => Some((param.clone(), l.points.iter().map(|p| (p.at, p.value)).collect())),
            _ => None,
        })
        .collect()
}

#[test]
fn moving_an_insert_to_another_track_takes_its_settings_and_automation() {
    let (mut e, a, _) = two_compressors();
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b"})).unwrap();
    assert_eq!(insert_at(&e, "Vox", 0), None);
    assert!(lanes(&e, "Vox", 0).is_empty());
    assert_eq!(insert_at(&e, "Gtr", 1), Some(a), "params, state and the rest replace what B held");
    assert_eq!(lanes(&e, "Gtr", 1), vec![("threshold".to_string(), vec![(100, -40.0)])], "the replaced plugin's lanes go with it");
}

#[test]
fn the_shown_lane_follows_a_moved_insert() {
    let (mut e, _, _) = two_compressors();
    e.execute("track.view", &json!({"tracks": ["Vox", "Gtr"], "view": "plugin:a:threshold"})).unwrap();
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    let view = |e: &Engine, t: &str| e.session().track_by_name(t).unwrap().view.clone();
    assert_eq!(view(&e, "Vox"), "plugin:a:threshold", "a copy leaves the original's lane shown");
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "c"})).unwrap();
    assert_eq!(view(&e, "Vox"), "volume", "the emptied slot's lane is no longer shown");
    assert_eq!(view(&e, "Gtr"), "plugin:c:threshold");
}

#[test]
fn copying_an_insert_leaves_the_original_in_place() {
    let (mut e, a, _) = two_compressors();
    let vox_lanes = lanes(&e, "Vox", 0);
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    assert_eq!(insert_at(&e, "Vox", 0), Some(a.clone()));
    assert_eq!(lanes(&e, "Vox", 0), vox_lanes);
    assert_eq!(insert_at(&e, "Gtr", 1), Some(a));
    assert_eq!(lanes(&e, "Gtr", 1), vox_lanes);
}

#[test]
fn moving_within_a_track_renames_the_lanes() {
    let (mut e, _, b) = two_compressors();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "e", "plugin": "gain", "params": {"gain": -6.0}})).unwrap();
    e.execute("mix.insert_transfer", &json!({"track": "Gtr", "slot": "b", "to_slot": "e"})).unwrap();
    assert_eq!(insert_at(&e, "Gtr", 1), None);
    assert_eq!(insert_at(&e, "Gtr", 4), Some(b));
    assert!(lanes(&e, "Gtr", 1).is_empty());
    assert_eq!(lanes(&e, "Gtr", 4).len(), 2);
}

#[test]
fn a_move_is_one_undo_step_for_both_tracks() {
    let (mut e, a, b) = two_compressors();
    let (vox, gtr) = (lanes(&e, "Vox", 0), lanes(&e, "Gtr", 1));
    let steps = e.undo_history().len();
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b"})).unwrap();
    assert_eq!(e.undo_history().len(), steps + 1);
    assert!(e.undo());
    assert_eq!((insert_at(&e, "Vox", 0), insert_at(&e, "Gtr", 1)), (Some(a.clone()), Some(b)));
    assert_eq!((lanes(&e, "Vox", 0), lanes(&e, "Gtr", 1)), (vox.clone(), gtr));
    assert!(e.redo());
    assert_eq!((insert_at(&e, "Vox", 0), insert_at(&e, "Gtr", 1)), (None, Some(a)));
    assert_eq!(lanes(&e, "Gtr", 1), vox);
}

/// An instrument plugin gets no MIDI in an insert slot, whatever the track (a MIDI track included,
/// which the transfer rule once allowed), so no transfer puts one there.
#[test]
fn an_instrument_insert_only_goes_to_a_midi_track() {
    let mut e = many_track_session();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
    let synth_id = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap().id;
    let id = e.session().track_by_name("A").unwrap().id;
    e.session_mut().track_mut(id).unwrap().mixer.inserts[0] = Some(Insert::new(synth_id));
    let steps = e.undo_history().len();
    // A host reads the state of the plugins a command names as moving before it runs: none for a
    // transfer the command refuses, so the refusal it reports is the real one.
    for to in ["Keys", "C", "Synth"] {
        let p = json!({"track": "A", "slot": "a", "to_track": to, "to_slot": "d", "copy": true});
        assert!(e.plugin_slots_moved("mix.insert_transfer", &p).is_empty(), "{to}");
        let err = e.execute("mix.insert_transfer", &p).unwrap_err();
        let why = if to == "Keys" { "no inserts on this kind of track" } else { "instrument slot" };
        assert!(err.to_string().contains(why), "{to}: {err}");
    }
    assert_eq!(insert_at(&e, "C", 3), None);
    assert_eq!(insert_at(&e, "Keys", 3), None);
    assert_eq!(insert_at(&e, "Synth", 3), None);
    assert_eq!(e.undo_history().len(), steps);
}

#[test]
fn a_transfer_only_goes_to_a_track_that_takes_inserts() {
    let mut e = many_track_session();
    let steps = e.undo_history().len();
    // The effect (B's slot c) can't go to a MIDI or VCA track, which take no inserts.
    for (to, copy) in [("Keys", false), ("V", true)] {
        let p = json!({"track": "B", "slot": "c", "to_track": to, "to_slot": "d", "copy": copy});
        assert!(e.plugin_slots_moved("mix.insert_transfer", &p).is_empty(), "{to}");
        let err = e.execute("mix.insert_transfer", &p).unwrap_err();
        assert!(err.to_string().contains("no inserts on this kind of track"), "{to}: {err}");
    }
    assert_eq!(e.undo_history().len(), steps);
    e.execute("mix.insert_transfer", &json!({"track": "B", "slot": "c", "to_track": "C", "to_slot": "d", "copy": true})).unwrap();
    assert!(insert_at(&e, "C", 3).is_some());
}

#[test]
fn a_transfer_needs_a_plugin_and_another_slot() {
    let (mut e, _, _) = two_compressors();
    let steps = e.undo_history().len();
    for p in [
        json!({"track": "Vox", "slot": "a", "to_slot": "a"}),
        json!({"track": "Vox", "slot": "a", "to_track": "Vox", "to_slot": "a", "copy": true}),
        json!({"track": "Vox", "slot": "c", "to_track": "Gtr", "to_slot": "a"}),
        json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "z"}),
        json!({"track": "Vox", "slot": "a", "to_track": "Nobody", "to_slot": "a"}),
    ] {
        assert!(e.execute("mix.insert_transfer", &p).is_err(), "{p}");
    }
    assert_eq!(e.undo_history().len(), steps);
}

/// A copy dropped on a slot is a state given on purpose: the slot's state generation changes, so
/// the player replaces its live instance, and Undo and Redo bring back the generation that went
/// with each document.
#[test]
fn a_transfer_gives_the_destination_a_new_state_generation_that_undo_restores() {
    let (mut e, _, _) = two_compressors();
    let gtr = e.session().track_by_name("Gtr").unwrap().id;
    let before = e.state_generation(gtr, 1);
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    let copied = e.state_generation(gtr, 1);
    assert_ne!(copied, before);
    assert!(e.undo());
    assert_eq!(e.state_generation(gtr, 1), before);
    assert!(e.redo());
    assert_eq!(e.state_generation(gtr, 1), copied);
}

/// A state read back from the live instance keeps the slot's generation; one read from an
/// instance the slot has since been given another state for is not stored; a state stored without
/// a generation replaces the slot's, even with the bytes it already holds.
#[test]
fn a_state_read_back_is_told_from_a_state_given_on_purpose() {
    let (mut e, _, _) = two_compressors();
    let gtr = e.session().track_by_name("Gtr").unwrap().id;
    let state = |e: &Engine| e.session().track(gtr).unwrap().mixer.inserts[1].as_ref().unwrap().state_bytes();
    let g = e.state_generation(gtr, 1);

    let r = e.execute("mix.insert_state", &json!({"track": "Gtr", "slot": "b", "state": soundcraft_model::b64::encode(b"SB2"), "generation": g}));
    assert_eq!(r.unwrap()["stored"], true);
    assert_eq!((state(&e).as_deref(), e.state_generation(gtr, 1)), (Some(&b"SB2"[..]), g), "its own state read back");

    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    let r = e.execute("mix.insert_state", &json!({"track": "Gtr", "slot": "b", "state": soundcraft_model::b64::encode(b"SB2"), "generation": g}));
    assert_eq!(r.unwrap()["stored"], false);
    assert_eq!(state(&e).as_deref(), Some(&b"SA"[..]), "a read from the replaced instance does not undo the copy");

    let copied = e.state_generation(gtr, 1);
    e.execute("mix.insert_state", &json!({"track": "Gtr", "slot": "b", "state": soundcraft_model::b64::encode(b"SA")})).unwrap();
    assert_ne!(e.state_generation(gtr, 1), copied, "a caller's state is loaded even when the slot already stores those bytes");
}

/// The receiving track showed a lane of the plugin a transfer replaces: the plugin moved in may
/// not have that parameter, so the track goes back to its volume lane; one that has it keeps it.
#[test]
fn a_transfer_leaves_no_lane_on_show_for_a_parameter_the_new_plugin_lacks() {
    let mut e = Engine::default();
    for name in ["Vox", "Gtr"] {
        e.execute("track.new", &json!({"count": 1, "name": name})).unwrap();
    }
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "a", "plugin": "chorus"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Vox", "slot": "c", "plugin": "compressor"})).unwrap();
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor"})).unwrap();
    let gtr = e.session().track_by_name("Gtr").unwrap().id;
    let view = |e: &Engine| e.session().track(gtr).unwrap().view.clone();
    e.session_mut().track_mut(gtr).unwrap().view = "plugin:b:ratio".into();
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "c", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    assert_eq!(view(&e), "plugin:b:ratio", "a compressor has a ratio too");
    e.execute("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": true})).unwrap();
    assert_ne!(view(&e), "plugin:b:ratio", "a chorus has none");
}

fn view_of(e: &Engine, track: &str) -> String {
    e.session().track_by_name(track).unwrap().view.clone()
}

#[test]
fn a_removed_insert_takes_its_automation_along() {
    let (mut e, _, b) = two_compressors();
    let (vox, gtr) = (lanes(&e, "Vox", 0), lanes(&e, "Gtr", 1));
    e.execute("track.view", &json!({"tracks": ["Vox"], "view": "plugin:a:threshold"})).unwrap();
    e.execute("track.view", &json!({"tracks": ["Gtr"], "view": "plugin:b:threshold"})).unwrap();
    e.execute("mix.insert_remove", &json!({"track": "Gtr", "slot": "b"})).unwrap();
    assert!(lanes(&e, "Gtr", 1).is_empty(), "the next plugin in the slot would follow them");
    assert_eq!(view_of(&e, "Gtr"), "volume", "the emptied slot's lane is no longer shown");
    assert_eq!((lanes(&e, "Vox", 0), view_of(&e, "Vox").as_str()), (vox, "plugin:a:threshold"), "another track's insert keeps its own");
    assert!(e.undo());
    assert_eq!((insert_at(&e, "Gtr", 1), lanes(&e, "Gtr", 1)), (Some(b), gtr));
}

#[test]
fn another_plugin_in_a_slot_does_not_follow_the_automation_of_the_one_it_replaces() {
    let (mut e, _, _) = two_compressors();
    let gtr = lanes(&e, "Gtr", 1);
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "compressor"})).unwrap();
    assert_eq!(lanes(&e, "Gtr", 1), gtr, "the same plugin again has the same parameters");
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "b", "plugin": "expander_gate"})).unwrap();
    assert!(lanes(&e, "Gtr", 1).is_empty(), "a gate has a threshold too, but not this one");
}

#[test]
fn inserts_that_change_places_keep_their_automation() {
    let (mut e, _, b) = two_compressors();
    let gtr = lanes(&e, "Gtr", 1);
    e.execute("mix.insert", &json!({"track": "Gtr", "slot": "e", "plugin": "expander_gate"})).unwrap();
    let id = e.session().track_by_name("Gtr").unwrap().id;
    e.session_mut().track_mut(id).unwrap().lane_mut(&AutoParam::Plugin { slot: 4, param: "threshold".into() }).set_point(400, -50.0);
    let gate = lanes(&e, "Gtr", 4);
    e.execute("track.view", &json!({"tracks": ["Gtr"], "view": "plugin:b:ratio"})).unwrap();
    let seen = [1, 4].map(|k| e.lanes_moved(id, k));
    e.execute("mix.insert_move", &json!({"track": "Gtr", "from": "b", "to": "e"})).unwrap();
    assert_eq!(insert_at(&e, "Gtr", 4), Some(b));
    assert_eq!((lanes(&e, "Gtr", 4), lanes(&e, "Gtr", 1)), (gtr, gate));
    assert_eq!(view_of(&e, "Gtr"), "plugin:e:ratio", "the shown lane follows its insert");
    let moved = [1, 4].map(|k| e.lanes_moved(id, k));
    assert!(moved[0] != seen[0] && moved[1] != seen[1], "a ride written before belongs to neither slot now");
    e.execute("mix.insert_move", &json!({"track": "Gtr", "from": "c", "to": "d"})).unwrap();
    assert_eq!([2, 3].map(|k| e.lanes_moved(id, k)), [0, 0], "nothing moved between empty slots");
}

/// Nothing is taken out of a slot that is empty: a curve a script wrote for it stays.
#[test]
fn removing_from_an_empty_slot_keeps_the_curves_written_for_it() {
    let (mut e, _, _) = two_compressors();
    let id = e.session().track_by_name("Gtr").unwrap().id;
    e.session_mut().track_mut(id).unwrap().lane_mut(&AutoParam::Plugin { slot: 2, param: "threshold".into() }).set_point(400, -50.0);
    e.session_mut().track_mut(id).unwrap().lane_mut(&AutoParam::SendLevel(2)).set_point(400, -9.0);
    let (insert, send) = (lanes(&e, "Gtr", 2), e.session().track(id).unwrap().automation.len());
    assert_eq!(insert.len(), 1);
    e.execute("mix.insert_remove", &json!({"track": "Gtr", "slot": "c"})).unwrap();
    e.execute("mix.send_remove", &json!({"track": "Gtr", "slot": "c"})).unwrap();
    assert_eq!((lanes(&e, "Gtr", 2), e.session().track(id).unwrap().automation.len()), (insert, send));
}

/// A move hands a plugin's curves to its new slot. A slot with no plugin has none to hand over: the curves written for
/// it are replaced by the moved plugin's, and when both slots are empty they stay where they are.
#[test]
fn an_insert_moved_with_an_empty_slot_takes_only_its_own_automation() {
    let (mut e, _, b) = two_compressors();
    let id = e.session().track_by_name("Gtr").unwrap().id;
    let gtr = lanes(&e, "Gtr", 1);
    let threshold = |slot| AutoParam::Plugin { slot, param: "threshold".into() };
    e.session_mut().track_mut(id).unwrap().lane_mut(&threshold(4)).set_point(400, -50.0);
    e.session_mut().track_mut(id).unwrap().lane_mut(&threshold(2)).set_point(500, -40.0);
    let empty = lanes(&e, "Gtr", 2);
    e.execute("mix.insert_move", &json!({"track": "Gtr", "from": "c", "to": "d"})).unwrap();
    assert_eq!(lanes(&e, "Gtr", 2), empty, "no plugin moved");
    e.execute("mix.insert_move", &json!({"track": "Gtr", "from": "b", "to": "e"})).unwrap();
    assert_eq!(insert_at(&e, "Gtr", 4), Some(b));
    assert_eq!((lanes(&e, "Gtr", 4), lanes(&e, "Gtr", 1)), (gtr, vec![]), "the plugin's own curves, and none for the slot it left");
    assert_eq!(lanes(&e, "Gtr", 2), empty, "other slots keep theirs");
}

#[test]
fn a_removed_send_takes_its_automation_along() {
    let (mut e, vox, _, _) = send_session();
    let send = |e: &Engine, k: u8| {
        let of = |a: &AutoParam| matches!(a, AutoParam::SendLevel(i) | AutoParam::SendPan(i) | AutoParam::SendMute(i) if *i == k);
        e.session().track(vox).unwrap().automation.iter().filter(|l| of(&l.param)).count()
    };
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_slot": "b", "copy": true})).unwrap();
    let tr = e.session_mut().track_mut(vox).unwrap();
    tr.lane_mut(&AutoParam::SendPan(0)).set_point(100, 0.5);
    tr.lane_mut(&AutoParam::SendMute(0)).set_point(100, 1.0);
    e.execute("mix.send_remove", &json!({"track": vox.0, "slot": "a"})).unwrap();
    assert_eq!((send(&e, 0), send(&e, 1)), (0, 1), "the send in the other slot keeps its own");
    assert_eq!(view_of(&e, "Vox"), "volume", "the emptied slot's lane is no longer shown");
    assert!(e.undo());
    assert_eq!((send(&e, 0), view_of(&e, "Vox").as_str()), (3, "send_a_level"));
}

/// A host that follows a send over time tells it from one that takes its slot by the slot's generation: it changes
/// when the send is taken out or replaced, not when the same send is set or re-targeted, and Undo brings it back.
#[test]
fn a_send_slot_has_another_generation_when_another_send_takes_it() {
    let (mut e, vox, gtr, _) = send_session();
    e.execute("mix.new_bus", &json!({"name": "Delay"})).unwrap();
    let at = |e: &Engine, t: TrackId, slot: usize| e.send_generation(t, slot);
    let start = at(&e, vox, 0);
    e.execute("mix.send_level", &json!({"track": vox.0, "slot": "a", "db": -9.0})).unwrap();
    e.execute("mix.send", &json!({"track": vox.0, "slot": "a", "bus": "Delay"})).unwrap();
    assert_eq!(at(&e, vox, 0), start, "the same send, set or given another destination");

    e.execute("mix.send_remove", &json!({"track": vox.0, "slot": "a"})).unwrap();
    let removed = at(&e, vox, 0);
    assert_ne!(removed, start);
    assert!(e.undo());
    assert_eq!(at(&e, vox, 0), start, "Undo brings the send back with its generation");
    e.execute("mix.send_remove", &json!({"track": vox.0, "slot": "b"})).unwrap();
    assert_eq!(at(&e, vox, 1), 0, "nothing was taken out of an empty slot");

    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "c", "copy": true})).unwrap();
    let copied = at(&e, gtr, 2);
    assert_ne!(copied, 0);
    assert_eq!(at(&e, vox, 0), start, "a copy leaves the send in its slot");
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "c"})).unwrap();
    assert_ne!((at(&e, gtr, 2), at(&e, vox, 0)), (copied, start), "the send replaced there, and the one moved out of its slot");

    e.execute("mix.send", &json!({"track": gtr.0, "slot": "d", "bus": "Delay"})).unwrap();
    let before_delete = at(&e, gtr, 3);
    e.execute("setup.io", &json!({"action": "delete_bus", "name": "Delay"})).unwrap();
    assert_ne!(at(&e, gtr, 3), before_delete, "a deleted bus takes its sends");
}

/// A deleted bus empties the sends that used it. The next send in such a slot plays as it is set.
#[test]
fn the_sends_to_a_deleted_bus_take_their_automation_along() {
    let (mut e, vox, _, _) = send_session();
    e.execute("mix.new_bus", &json!({"name": "Delay"})).unwrap();
    e.execute("mix.send", &json!({"track": vox.0, "slot": "b", "bus": "Delay"})).unwrap();
    for param in ["send_b_level", "volume"] {
        e.execute("automation.set_point", &json!({"track": vox.0, "param": param, "at": 100, "value": -3.0})).unwrap();
    }
    let lanes = |e: &Engine| e.session().track(vox).unwrap().automation.iter().map(|l| l.param.clone()).collect::<Vec<_>>();
    let before = (lanes(&e), view_of(&e, "Vox"));
    e.execute("setup.io", &json!({"action": "delete_bus", "name": "Verb"})).unwrap();
    assert_eq!(lanes(&e), [AutoParam::SendLevel(1), AutoParam::Volume], "the other send and the fader keep theirs");
    assert_eq!(view_of(&e, "Vox"), "volume", "the emptied slot's lane is no longer shown");
    assert!(e.undo());
    assert_eq!((lanes(&e), view_of(&e, "Vox")), before);
}

/// The automation of the inserts or the sends stays with them when a track is copied without them.
#[test]
fn a_track_copied_without_its_inserts_or_sends_has_no_automation_for_them() {
    let (mut e, vox, _, _) = send_session();
    e.execute("mix.insert", &json!({"track": vox.0, "slot": "a", "plugin": "gain"})).unwrap();
    // The track's trim is stored like a plugin's parameter, of no slot.
    for param in ["plugin:a:gain", "volume", "plugin:255:trim"] {
        e.execute("automation.set_point", &json!({"track": vox.0, "param": param, "at": 100, "value": 0.5})).unwrap();
    }
    let lanes = |t: &soundcraft_model::Track| t.automation.iter().map(|l| l.param.clone()).collect::<Vec<_>>();
    let all = lanes(e.session().track(vox).unwrap());
    let of_a_send = |a: &AutoParam| matches!(a, AutoParam::SendLevel(_));
    let of_an_insert = |a: &AutoParam| matches!(a, AutoParam::Plugin { slot: 0, .. });
    for (inserts, sends) in [(true, true), (false, true), (true, false), (false, false)] {
        e.execute("track.duplicate", &json!({"tracks": [vox.0], "inserts": inserts, "sends": sends})).unwrap();
        let copy = e.session().track(e.session().edit.selected_tracks[0]).unwrap();
        let mut kept = all.clone();
        kept.retain(|a| (inserts || !of_an_insert(a)) && (sends || !of_a_send(a)));
        assert_eq!(lanes(copy), kept, "inserts: {inserts}, sends: {sends}");
        assert_eq!(copy.view, if sends { "send_a_level" } else { "volume" });
    }
    assert_eq!(lanes(e.session().track(vox).unwrap()), all);
}

/// Vox sends to Reverb (bus "Verb", read by the Verb aux) at -6 dB, panned left, pre-fader, muted,
/// with a level lane; Gtr has no sends.
fn send_session() -> (Engine, TrackId, TrackId, TrackId) {
    use soundcraft_model::Route;
    let mut s = Session::default();
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let gtr = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Gtr"));
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.track_mut(verb).unwrap().mixer.input = Route::Bus(bus);
    let tr = s.track_mut(vox).unwrap();
    tr.mixer.sends[0] = Some(SendSlot { level_db: -6.0, pan: -0.5, pre_fader: true, mute: true, ..SendSlot::new(Route::Bus(bus)) });
    tr.lane_mut(&AutoParam::SendLevel(0)).set_point(100, -12.0);
    tr.view = "send_a_level".into();
    (Engine::new(s), vox, gtr, verb)
}

#[test]
fn moving_a_send_to_another_track_takes_its_settings_and_lane_in_one_undo_step() {
    let (mut e, vox, gtr, _) = send_session();
    let before = e.session().track(vox).unwrap().mixer.sends[0].clone();
    let steps = e.undo_history().len();
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "c"})).unwrap();
    let (v, g) = (e.session().track(vox).unwrap(), e.session().track(gtr).unwrap());
    assert_eq!(g.mixer.sends[2], before, "bus, level, pan, pre/post and mute go with it");
    assert!(v.mixer.sends[0].is_none());
    assert!(g.automation.iter().any(|l| l.param == AutoParam::SendLevel(2) && !l.points.is_empty()));
    assert!(!v.automation.iter().any(|l| l.param == AutoParam::SendLevel(0)));
    assert_eq!((v.view.as_str(), g.view.as_str()), ("volume", "send_c_level"), "the shown lane follows the send");
    assert_eq!(e.undo_history().len(), steps + 1);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().track(vox).unwrap().mixer.sends[0], before);
    assert!(e.session().track(gtr).unwrap().mixer.sends[2].is_none());
}

#[test]
fn copying_a_send_keeps_the_original_and_replaces_what_the_slot_held() {
    let (mut e, vox, _, _) = send_session();
    let before = e.session().track(vox).unwrap().mixer.sends[0].clone();
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": vox.0, "to_slot": "b", "copy": true})).unwrap();
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "b", "to_slot": "a", "copy": true})).unwrap();
    let v = e.session().track(vox).unwrap();
    assert_eq!((v.mixer.sends[0].clone(), v.mixer.sends[1].clone()), (before.clone(), before));
    assert_eq!(v.automation.iter().filter(|l| matches!(l.param, AutoParam::SendLevel(_))).count(), 2, "each copy has its own lane");
    assert_eq!(v.view, "send_a_level", "a copy leaves the shown lane where it is");
}

#[test]
fn a_send_that_would_feed_its_track_back_into_itself_is_refused() {
    use soundcraft_model::Route;
    let (mut e, vox, _, verb) = send_session();
    let bus = e.session().bus_by_name("Verb").unwrap().id;
    // The Verb aux reads the Verb bus: a send to it from Verb would loop.
    let err = e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": verb.0, "to_slot": "a", "copy": true})).unwrap_err();
    assert!(err.to_string().contains("back into itself"), "{err}");
    // Through another aux too: Verb sends on to a Delay bus whose aux Vox would now feed...
    let delay_bus = e.session_mut().add_bus("Delay", ChannelFormat::Stereo);
    let delay = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Delay"));
    e.session_mut().track_mut(delay).unwrap().mixer.input = Route::Bus(delay_bus);
    e.session_mut().track_mut(verb).unwrap().mixer.output = Route::Bus(delay_bus);
    assert!(e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": delay.0, "to_slot": "b"})).is_err());
    let s = e.session();
    assert!(s.track(vox).unwrap().mixer.sends[0].as_ref().is_some_and(|x| x.target == Route::Bus(bus)), "a refused move changes nothing");
    assert!(s.track(delay).unwrap().mixer.sends[1].is_none());
    // A feedback delay: Delay sends to its own bus, which the mix allows. Moving that send to
    // another slot of Delay changes no routing, so it isn't refused; copying it would add a route.
    e.session_mut().track_mut(delay).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(delay_bus)));
    assert!(e.execute("mix.send_transfer", &json!({"track": delay.0, "slot": "a", "to_slot": "c", "copy": true})).is_err());
    e.execute("mix.send_transfer", &json!({"track": delay.0, "slot": "a", "to_slot": "c"})).unwrap();
    assert!(e.session().track(delay).unwrap().mixer.sends[2].is_some());
}

/// The audio track doesn't hear its input now, but it can at any time.
#[test]
fn a_send_copy_and_a_route_that_would_feed_an_audio_track_its_own_input_are_refused() {
    let (mut e, vox, gtr, verb) = send_session();
    e.execute("track.input", &json!({"tracks": [gtr.0], "input": "Verb"})).unwrap();
    let copy = json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "b", "copy": true});
    let err = e.execute("mix.send_transfer", &copy).unwrap_err();
    assert!(err.to_string().contains("back into itself"), "{err}");
    let err = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": verb.0})).unwrap_err();
    assert!(err.to_string().contains("loop"), "{err}");
}

/// A hardware input can have the same name as the send's bus.
#[test]
fn a_track_that_reads_no_bus_does_not_loop() {
    let (mut e, vox, gtr, _) = send_session();
    e.execute("setup.io", &json!({"action": "rename_bus", "name": "Verb", "new_name": "In 4"})).unwrap();
    e.execute("track.input", &json!({"tracks": [gtr.0], "input": "In 4", "hardware": true})).unwrap();
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "b", "copy": true})).unwrap();
    assert!(e.session().track(gtr).unwrap().mixer.sends[1].is_some());
}

/// Across tracks onto a slot that holds a send: a copy flag that isn't true or false is refused
/// before anything changes (both sends, their lanes, the undo history), and `true` copies.
#[test]
fn a_malformed_copy_flag_leaves_both_sends_and_true_copies() {
    use soundcraft_model::Route;
    let (mut e, vox, gtr, _) = send_session();
    let bus = e.session().bus_by_name("Verb").unwrap().id;
    let g = e.session_mut().track_mut(gtr).unwrap();
    g.mixer.sends[1] = Some(SendSlot { level_db: -20.0, ..SendSlot::new(Route::Bus(bus)) });
    g.lane_mut(&AutoParam::SendLevel(1)).set_point(50, -30.0);
    let state = |e: &Engine| {
        let (v, g) = (e.session().track(vox).unwrap(), e.session().track(gtr).unwrap());
        let lanes = serde_json::to_value((&v.automation, &g.automation)).unwrap();
        (v.mixer.sends[0].clone(), g.mixer.sends[1].clone(), lanes, e.undo_history())
    };
    let before = state(&e);
    for flag in [json!("true"), json!("false"), json!(1), Value::Null] {
        let p = json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "b", "copy": flag});
        assert!(e.execute("mix.send_transfer", &p).is_err(), "{flag} is refused");
        assert_eq!(state(&e), before, "{flag} changes nothing");
    }
    e.execute("mix.send_transfer", &json!({"track": vox.0, "slot": "a", "to_track": gtr.0, "to_slot": "b", "copy": true})).unwrap();
    let (v, g) = (e.session().track(vox).unwrap(), e.session().track(gtr).unwrap());
    assert_eq!(v.mixer.sends[0], before.0, "a copy keeps the original");
    assert_eq!(g.mixer.sends[1], before.0, "and replaces what the destination held");
}

#[test]
fn a_send_transfer_needs_a_send_and_another_slot() {
    let (mut e, vox, gtr, _) = send_session();
    for bad in [
        json!({"track": gtr.0, "slot": "a", "to_slot": "b"}),
        json!({"track": vox.0, "slot": "a", "to_slot": "a"}),
        json!({"track": vox.0, "slot": "a", "to_slot": "z"}),
        json!({"track": vox.0, "slot": "a", "to_track": 9999, "to_slot": "b"}),
    ] {
        assert!(e.execute("mix.send_transfer", &bad).is_err(), "{bad}");
    }
}

/// A transfer the command would refuse for its destination names no plugin it would move, so a
/// caller checking those first reports the real refusal.
#[test]
fn a_transfer_to_a_bad_destination_moves_no_plugin() {
    let (e, _, _) = two_compressors();
    let moved = |to: Value| e.plugin_slots_moved("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": to}));
    assert!(!moved(json!("b")).is_empty(), "a good destination names the source");
    assert!(moved(json!("z")).is_empty(), "no such slot");
    let same = e.plugin_slots_moved("mix.insert_transfer", &json!({"track": "Vox", "slot": "a", "to_slot": "a"}));
    assert!(same.is_empty(), "the slot it is already in");
}

#[test]
fn cleanq_bands_are_set_through_the_parameter_commands() {
    // The tone is about 535 Hz. With every band off CleanQ is transparent; one bell set through
    // `mix.insert_param`, in units, boosts it by its gain.
    let (mut e, t) = tone_session(&[]);
    let dry = rendered(e.session());
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "cleanq"})).unwrap();
    let off = rms_db(&dry, &rendered(e.session()));
    assert!(off.abs() < 0.1, "every band off: {off} dB");
    for (param, value) in [("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 535.0), ("b01_gain", 12.0)] {
        e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": param, "value": value})).unwrap();
    }
    let boosted = rms_db(&dry, &rendered(e.session()));
    assert!((boosted - 12.0).abs() < 1.0, "a +12 dB bell on the tone: {boosted} dB");
}

/// A value an insert only passed through between two reads is still listed, and once the oldest
/// unread edit has been dropped the list says it can't tell.
#[test]
fn insert_edits_keep_values_passed_through_and_say_when_some_were_dropped() {
    let (mut e, t) = tone_session(&[]);
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "cleanq"})).unwrap();
    let (seen, _) = e.insert_edits_since(t, 0, 0);
    e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"b01_on": 2.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"b01_on": 0.0}})).unwrap();
    e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"b01_on": 2.0}})).unwrap();
    let (newest, list) = e.insert_edits_since(t, 0, seen);
    assert!(list.unwrap().contains(&("b01_on", 0.0)), "the freed band is listed");
    assert!(e.insert_edits_since(t, 1, seen).1.unwrap().is_empty(), "another slot's edits are not");
    for i in 0..=crate::MAX_INSERT_EDITS {
        e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "output_gain", "value": -(i as f64 % 7.0) - 1.0})).unwrap();
    }
    assert!(e.insert_edits_since(t, 0, newest).1.is_none(), "too many to tell");
}

/// An insert moved onto one set exactly like it is still another insert: a view working on either
/// slot learns that its insert is gone.
#[test]
fn moving_an_insert_onto_one_set_alike_retakes_the_slot() {
    let (mut e, t) = tone_session(&[]);
    for slot in [0, 1] {
        e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": "cleanq"})).unwrap();
    }
    let seen = [0, 1].map(|s| e.inserts_retaken(t, s));
    e.execute("mix.insert_move", &json!({"track": t.0, "from": 0, "to": 1})).unwrap();
    let swapped = [0, 1].map(|s| e.inserts_retaken(t, s));
    assert!(swapped[0] != seen[0] && swapped[1] != seen[1], "both slots swapped");
    e.execute("mix.insert_transfer", &json!({"track": t.0, "slot": 0, "to_slot": 1, "copy": true})).unwrap();
    assert_ne!(e.inserts_retaken(t, 1), swapped[1], "the slot dropped on");
}

/// Three tracks; `used[t]` lists the slots that hold a plugin on track `t`.
fn bypass_session(used: [&[usize]; 3]) -> (Engine, Vec<TrackId>) {
    let mut s = Session::default();
    let ids: Vec<TrackId> = ["One", "Two", "Three"].iter().map(|n| s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(n))).collect();
    let mut e = Engine::new(s);
    for (t, slots) in ids.iter().zip(used) {
        for &slot in slots {
            e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": "gain"})).unwrap();
        }
    }
    (e, ids)
}

fn bypassed(e: &Engine, t: TrackId) -> Vec<Option<bool>> {
    e.session().track(t).unwrap().mixer.inserts.iter().map(|i| i.as_ref().map(|i| i.bypass)).collect()
}

#[test]
fn bypass_without_a_value_flips_each_slot_and_with_one_sets_them_alike() {
    let (mut e, t) = bypass_session([&[0, 1, 3], &[], &[]]);
    e.execute("mix.insert_bypass", &json!({"track": t[0].0, "slot": "a"})).unwrap();
    // A mixed run swaps its states; the empty slot between is skipped, not an error.
    e.execute("mix.insert_bypass", &json!({"track": t[0].0, "slots": ["a", "b", "c", "d"]})).unwrap();
    assert_eq!(&bypassed(&e, t[0])[..4], [Some(false), Some(true), None, Some(true)]);
    let r = e.execute("mix.insert_bypass", &json!({"track": t[0].0, "slots": [0, 1, 2, 3], "value": false})).unwrap();
    assert_eq!(&bypassed(&e, t[0])[..4], [Some(false), Some(false), None, Some(false)]);
    assert_eq!(r["changed"].as_array().map(Vec::len), Some(3));
}

#[test]
fn bypass_reaches_all_tracks_or_only_the_selected_ones() {
    let (mut e, t) = bypass_session([&[2], &[2], &[1]]);
    e.session_mut().edit.selected_tracks = vec![t[1]];
    e.execute("mix.insert_bypass", &json!({"tracks": "selected", "slot": "c"})).unwrap();
    assert_eq!([bypassed(&e, t[0])[2], bypassed(&e, t[1])[2]], [Some(false), Some(true)]);
    e.execute("mix.insert_bypass", &json!({"tracks": "all", "slot": "c"})).unwrap();
    assert_eq!([bypassed(&e, t[0])[2], bypassed(&e, t[1])[2]], [Some(true), Some(false)], "each flips on its own");
    assert_eq!(bypassed(&e, t[2])[1], Some(false), "another slot letter is left alone");
}

#[test]
fn a_bypass_across_tracks_and_slots_is_one_undo_step() {
    let (mut e, t) = bypass_session([&[0, 1], &[0], &[0]]);
    let before: Vec<_> = t.iter().map(|&t| bypassed(&e, t)).collect();
    e.execute("mix.insert_bypass", &json!({"tracks": "all", "slots": ["a", "b"], "value": true})).unwrap();
    assert!(t.iter().all(|&t| bypassed(&e, t).iter().flatten().all(|b| *b)));
    assert!(e.undo());
    assert_eq!(t.iter().map(|&t| bypassed(&e, t)).collect::<Vec<_>>(), before);
}

#[test]
fn bypass_refuses_bad_targets_and_reaching_no_plugin() {
    let (mut e, t) = bypass_session([&[0], &[], &[]]);
    let one = t[0].0;
    // A slot past the last one is refused for its range, not as an empty slot.
    let range = slot_range(INSERT_SLOTS);
    for p in [json!({"track": one, "slot": "z"}), json!({"track": one, "slots": ["a", INSERT_SLOTS]})] {
        let err = e.execute("mix.insert_bypass", &p).unwrap_err().to_string();
        assert!(err.contains(&range), "{p}: {err}");
    }
    for p in [
        json!({"track": one, "slots": []}),
        json!({"track": one, "slot": "a", "slots": ["a"]}),
        json!({"track": one}),
        json!({"tracks": "some", "slot": "a"}),
        json!({"tracks": 3, "slot": "a"}),
        json!({"track": one, "tracks": [one], "slot": "a"}),
        json!({"track": one, "slot": "a", "value": "yes"}),
        json!({"tracks": "selected", "slot": "a"}),
        json!({"track": one, "slot": "b"}),
        json!({"tracks": [t[1].0, t[2].0], "slots": ["a", "b"]}),
    ] {
        assert!(e.execute("mix.insert_bypass", &p).is_err(), "{p} should be refused");
    }
    assert_eq!(bypassed(&e, t[0])[0], Some(false), "a refused call changes nothing");
}

/// With several tracks selected, a call without `tracks` keeps the single-track behaviour it always
/// had: the first selected track, and its singular `bypass` result. Several tracks only when asked.
#[test]
fn a_bypass_without_tracks_reaches_only_the_first_selected_track() {
    let (mut e, t) = bypass_session([&[0], &[0], &[0]]);
    e.session_mut().edit.selected_tracks = vec![t[1], t[2]];
    let r = e.execute("mix.insert_bypass", &json!({"slot": 0})).unwrap();
    assert_eq!(r["bypass"], true, "the singular result is kept");
    assert_eq!([bypassed(&e, t[1])[0], bypassed(&e, t[2])[0]], [Some(true), Some(false)], "only the first selected track flips");
    let r = e.execute("mix.insert_bypass", &json!({"slot": 0, "value": false})).unwrap();
    assert_eq!(r["bypass"], false);
    assert_eq!(bypassed(&e, t[2])[0], Some(false));
    // Opting in reaches every selected track, by name or as a list.
    e.execute("mix.insert_bypass", &json!({"tracks": "selected", "slot": 0})).unwrap();
    assert_eq!([bypassed(&e, t[1])[0], bypassed(&e, t[2])[0]], [Some(true), Some(true)]);
    e.execute("mix.insert_bypass", &json!({"tracks": [t[1].0, t[2].0], "slot": 0})).unwrap();
    assert_eq!([bypassed(&e, t[1])[0], bypassed(&e, t[2])[0]], [Some(false), Some(false)]);
    assert_eq!(bypassed(&e, t[0])[0], Some(false), "an unselected track is left alone");
}

/// Clear All Solos with no track soloed leaves no undo step behind and keeps Redo (#2002).
#[test]
fn clearing_solos_with_none_soloed_keeps_redo() {
    let (mut e, t) = tone_session(&[]);
    e.execute("track.rename", &json!({"track": t.0, "name": "Lead"})).unwrap();
    assert!(e.undo());
    assert!(e.can_redo(), "the rename can be redone");
    assert!(!e.session().tracks.iter().any(|t| t.mixer.solo), "nothing is soloed");
    e.execute("mix.clear_solos", &json!({})).unwrap();
    assert!(e.can_redo(), "a clear with nothing soloed keeps Redo");
}

/// Clear All Solos with a track soloed clears it.
#[test]
fn clearing_solos_clears_a_solo() {
    let (mut e, t) = tone_session(&[]);
    e.execute("mix.solo", &json!({"tracks": [t.0], "value": true})).unwrap();
    e.execute("mix.clear_solos", &json!({})).unwrap();
    assert!(!e.session().tracks.iter().any(|t| t.mixer.solo));
}

/// Audio tracks A (mono), B (stereo, slot c taken), C (mono), a MIDI track and a VCA.
fn many_track_session() -> Engine {
    let mut s = Session::default();
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
    let b = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("B"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("C"));
    s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Keys"));
    s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("V"));
    s.track_mut(b).unwrap().mixer.inserts[2] = Some(Insert::new("gain"));
    s.edit.selected_tracks = vec![a, b];
    Engine::new(s)
}

fn plugin_in(e: &Engine, name: &str, slot: usize) -> Option<String> {
    e.session().track_by_name(name).and_then(|t| t.mixer.inserts[slot].as_ref()).map(|i| i.plugin.clone())
}

#[test]
fn insert_on_selected_tracks_skips_a_used_slot() {
    let mut e = many_track_session();
    let r = e.execute("mix.insert", &json!({"tracks": "selected", "slot": "c", "plugin": "compressor"})).unwrap();
    assert_eq!(plugin_in(&e, "A", 2).as_deref(), Some("compressor"));
    assert_eq!(plugin_in(&e, "B", 2).as_deref(), Some("gain"), "an occupied slot was overwritten");
    assert_eq!(plugin_in(&e, "C", 2), None, "an unselected track was filled");
    assert_eq!(r["inserted"].as_array().unwrap().len(), 1);
    assert_eq!(r["skipped"][0]["name"], "B");
    assert_eq!(r["skipped"][0]["reason"], "slot in use");
}

#[test]
fn insert_on_all_tracks_skips_tracks_without_inserts_and_is_one_undo_step() {
    let mut e = many_track_session();
    let r = e.execute("mix.insert", &json!({"tracks": "all", "slot": 2, "plugin": "compressor"})).unwrap();
    let inserted: Vec<&str> = r["inserted"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(inserted, ["A", "C"]);
    let skipped: Vec<&str> = r["skipped"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(skipped, ["B", "Keys", "V"]);
    assert!(e.session().track_by_name("Keys").unwrap().mixer.inserts.iter().all(Option::is_none));
    assert!(e.undo());
    assert_eq!(plugin_in(&e, "A", 2), None, "undo left an insert behind");
    assert_eq!(plugin_in(&e, "C", 2), None, "undo left an insert behind");
    assert_eq!(plugin_in(&e, "B", 2).as_deref(), Some("gain"));
}

#[test]
fn insert_on_many_tracks_uses_one_slot_and_reports_each_width() {
    let mut e = many_track_session();
    // No slot: the first free slot on the first track (A: slot a), the same letter on the rest.
    let r = e.execute("mix.insert", &json!({"tracks": ["B", "A"], "plugin": "compressor"})).unwrap();
    assert_eq!(r["slot"], 0);
    assert_eq!(plugin_in(&e, "A", 0).as_deref(), Some("compressor"));
    assert_eq!(plugin_in(&e, "B", 0).as_deref(), Some("compressor"));
    let formats: Vec<&str> = r["inserted"].as_array().unwrap().iter().map(|t| t["format"].as_str().unwrap()).collect();
    assert_ne!(formats[0], formats[1], "each track reports its own width");
}

#[test]
fn insert_on_many_tracks_rejects_bad_targets_without_changes() {
    let mut e = many_track_session();
    let before = e.session().clone();
    let undo_before = e.undo_history().len();
    // `track` with `tracks` is ambiguous: neither target is guessed.
    for tracks in [json!(["B"]), json!("all"), json!("selected")] {
        let r = e.execute("mix.insert", &json!({"track": "A", "tracks": tracks, "slot": 0, "plugin": "compressor"}));
        assert!(r.is_err(), "`track` with `tracks: {tracks}` was accepted: {r:?}");
    }
    assert!(e.execute("mix.insert", &json!({"tracks": "some", "slot": 0, "plugin": "compressor"})).is_err());
    assert!(e.execute("mix.insert", &json!({"tracks": "all", "slot": 0, "plugin": "compressor", "params": {"nope": 1}})).is_err());
    e.session_mut().edit.selected_tracks.clear();
    assert!(e.execute("mix.insert", &json!({"tracks": "selected", "slot": 0, "plugin": "compressor"})).is_err());
    assert!(e.session().tracks.iter().zip(&before.tracks).all(|(a, b)| a.mixer.inserts == b.mixer.inserts));
    assert_eq!(e.undo_history().len(), undo_before);
}

#[test]
fn an_instrument_goes_in_no_insert_when_inserting_on_many() {
    // Inserts get no MIDI, so a synth there would silence even an instrument track.
    let mut e = many_track_session();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
    let synth = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap().id;
    let r = e.execute("mix.insert", &json!({"tracks": "all", "slot": 5, "plugin": synth})).unwrap();
    assert!(r["inserted"].as_array().unwrap().is_empty(), "{r}");
    let synth_reason = r["skipped"].as_array().unwrap().iter().find(|t| t["name"] == "Synth").map(|t| t["reason"].clone());
    assert_eq!(synth_reason, Some(json!("an instrument goes in the instrument slot, not an insert")));
    assert_eq!(plugin_in(&e, "Synth", 5), None);
}

#[test]
fn inserting_where_every_track_is_skipped_leaves_no_undo_step() {
    let mut e = many_track_session();
    let undo_before = e.undo_history().len();
    let r = e.execute("mix.insert", &json!({"tracks": ["B"], "slot": "c", "plugin": "compressor"})).unwrap();
    assert!(r["inserted"].as_array().unwrap().is_empty());
    assert_eq!(e.undo_history().len(), undo_before);
}

/// No `slot`: the slot is chosen over every track that can take the plugin, not from the first
/// one or the first with room. OnlyA's single free slot (a) is free on fewer tracks than b.
#[test]
fn an_omitted_slot_is_chosen_over_every_eligible_track() {
    let mut s = Session::default();
    let ids: Vec<TrackId> = ["Full", "OnlyA", "Half1", "Half2"].iter().map(|n| s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(n))).collect();
    for (t, keep_free) in ids.iter().zip([None, Some(0), Some(1), Some(1)]) {
        for (k, slot) in s.track_mut(*t).unwrap().mixer.inserts.iter_mut().enumerate() {
            // Half tracks keep b onward free; OnlyA only a; Full nothing.
            let free = match keep_free {
                Some(0) => k == 0,
                Some(_) => k >= 1,
                None => false,
            };
            *slot = (!free).then(|| Insert::new("gain"));
        }
    }
    let mut e = Engine::new(s);
    let r = e.execute("mix.insert", &json!({"tracks": ["Full", "OnlyA", "Half1", "Half2"], "plugin": "compressor"})).unwrap();
    assert_eq!(r["slot"], 1);
    let inserted: Vec<(&str, &Value)> = r["inserted"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), &t["slot"])).collect();
    assert_eq!(inserted, [("Half1", &json!(1)), ("Half2", &json!(1))], "each entry names the slot it filled");
    let skipped: Vec<(&str, &str)> =
        r["skipped"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["reason"].as_str().unwrap())).collect();
    assert_eq!(skipped, [("Full", "no free insert slot"), ("OnlyA", "slot in use")]);
    // The plugin went where the reply says: b on the half tracks, and OnlyA's free a stays free.
    let plugin_at = |name: &str, k: usize| e.session().track_by_name(name).unwrap().mixer.inserts[k].as_ref().map(|i| i.plugin.clone());
    for name in ["Half1", "Half2"] {
        assert_eq!(plugin_at(name, 1).as_deref(), Some("compressor"), "{name}");
    }
    assert_eq!(plugin_at("OnlyA", 0), None);
}

/// No `slot` and no track that can take the plugin: no slot is chosen, and every track keeps its
/// own reason, no error.
#[test]
fn an_omitted_slot_with_no_eligible_track_still_gives_each_reason() {
    let mut e = many_track_session();
    let r = e.execute("mix.insert", &json!({"tracks": ["Keys", "V"], "plugin": "compressor"})).unwrap();
    assert!(r["slot"].is_null(), "a slot was chosen: {}", r["slot"]);
    assert!(r["inserted"].as_array().unwrap().is_empty());
    let reasons: Vec<&str> = r["skipped"].as_array().unwrap().iter().map(|t| t["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["no inserts on this kind of track"; 2]);
}

/// One named track that can't take inserts is refused, as it is among many: nothing is stored that processes nothing.
#[test]
fn an_insert_on_a_track_without_inserts_is_refused() {
    let mut e = many_track_session();
    let before = e.session().clone();
    for track in ["Keys", "V"] {
        let err = e.execute("mix.insert", &json!({"track": track, "plugin": "compressor"})).unwrap_err().to_string();
        assert!(err.contains("no inserts on this kind of track"), "{track}: {err}");
    }
    assert_eq!(e.session(), &before, "nothing changed");
}

#[test]
fn a_send_only_goes_to_a_track_that_has_sends() {
    let mut e = many_track_session();
    e.execute("track.new", &json!({"kind": "master", "name": "Main"})).unwrap();
    e.session_mut().add_bus("Verb", ChannelFormat::Stereo);
    e.execute("mix.send", &json!({"track": "A", "slot": 0, "bus": "Verb"})).unwrap();
    let before = e.session().clone();
    for track in ["Main", "V"] {
        for (command, p) in [
            ("mix.send", json!({"track": track, "slot": 0, "bus": "Verb"})),
            ("mix.send_transfer", json!({"track": "A", "slot": 0, "to_track": track, "to_slot": 0, "copy": true})),
        ] {
            let err = e.execute(command, &p).unwrap_err().to_string();
            assert!(err.contains("no sends on this kind of track"), "{command} to {track}: {err}");
        }
    }
    assert_eq!(e.session(), &before, "nothing changed");
}

/// Among other tracks a master or a VCA is passed over, so a stereo master asks for no `index`.
#[test]
fn a_pan_only_goes_to_a_track_that_has_one() {
    let mut e = many_track_session();
    e.execute("track.new", &json!({"kind": "master", "name": "Main", "format": "stereo"})).unwrap();
    let before = e.session().clone();
    for track in ["Main", "V"] {
        let err = e.execute("mix.pan", &json!({"track": track, "pan": 0.5, "index": 0})).unwrap_err().to_string();
        assert!(err.contains("no pan on this kind of track"), "{track}: {err}");
    }
    assert_eq!(e.session(), &before, "nothing changed");
    e.execute("mix.pan", &json!({"tracks": ["A", "Main", "V"], "pan": 0.5})).unwrap();
    let pan = |s: &Session, name: &str| s.track_by_name(name).unwrap().mixer.pan.clone();
    assert_eq!(pan(e.session(), "A"), [0.5]);
    for track in ["Main", "V"] {
        assert_eq!(pan(e.session(), track), pan(&before, track), "{track}");
    }
}

/// The reply gives the width the strip processes: a mono instrument track renders in stereo, a
/// mono audio track in mono.
#[test]
fn the_reply_reports_the_width_the_strip_processes() {
    let mut s = Session::default();
    s.add_track(TrackKind::Instrument, ChannelFormat::Mono, Some("Synth"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let mut e = Engine::new(s);
    let r = e.execute("mix.insert", &json!({"tracks": ["Synth", "Vox"], "slot": 0, "plugin": "compressor"})).unwrap();
    let format = |name: &str| r["inserted"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap()["format"].as_str().unwrap().to_string();
    assert_eq!(format("Synth"), ChannelFormat::Stereo.label());
    assert_eq!(format("Vox"), ChannelFormat::Mono.label());
}

/// Anchors around a write on a plugin parameter come from the insert. A key the insert does not
/// store uses the default the plugin reports, which is not 0 for this generator, and a stored
/// value still wins over that default. Nothing here is written onto the plugin.
#[test]
fn an_unstored_plugin_param_anchors_a_write_at_its_reported_default() {
    let info = soundcraft_dsp::plugin_info("signal_generator").unwrap();
    let reported = info.params.iter().find(|p| p.id == "level").unwrap().default;
    let stored = reported * 0.5;
    assert!((reported - 0.0).abs() > 1.0 && (stored - reported).abs() > 1.0 && (stored - 0.0).abs() > 1.0, "{reported}");
    let mut s = Session::default();
    let open = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let held = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(open).unwrap().mixer.inserts[0] = Some(Insert::new("signal_generator"));
    let mut with = Insert::new("signal_generator");
    with.params.insert("level".into(), stored);
    s.track_mut(held).unwrap().mixer.inserts[0] = Some(with);
    s.edit.selection = Range::new(100, 200);
    let mut e = Engine::new(s);
    let anchors = |e: &Engine, t: TrackId| {
        let param = AutoParam::parse("plugin:a:level").unwrap();
        let lane = e.session().track(t).unwrap().lane(&param).unwrap();
        let before = lane.points.iter().find(|p| p.at < 100).unwrap().value;
        let after = lane.points.iter().find(|p| p.at > 200).unwrap().value;
        (before, after)
    };
    e.execute("automation.write_range", &json!({ "track": open.0, "param": "plugin:a:level", "start": 100, "end": 200, "value": stored })).unwrap();
    let (before, after) = anchors(&e, open);
    assert!((before - reported).abs() < 1e-3 && (after - reported).abs() < 1e-3, "unstored anchors {before} {after}, reported {reported}");
    e.execute("automation.write_range", &json!({ "track": held.0, "param": "plugin:a:level", "start": 100, "end": 200, "value": reported })).unwrap();
    let (before, after) = anchors(&e, held);
    assert!((before - stored).abs() < 1e-3 && (after - stored).abs() < 1e-3, "stored anchors {before} {after}, stored {stored}, reported {reported}");
}

/// Write, Trim and Glide to Current leave a lane on a plugin parameter the insert doesn't store
/// alone: its current value is the plugin's own setting, not the default the plugin reports
/// (#2917). A stored value is still written.
#[test]
fn to_current_commands_skip_a_plugin_param_the_insert_does_not_store() {
    const TO_CURRENT: [&str; 5] = [
        "automation.write_to_current",
        "edit.automation_trim_to_current",
        "edit.automation_glide_to_current",
        "edit.automation_trim_to_all",
        "edit.automation_glide_to_all",
    ];
    let stored = 0.3;
    let hosted = "clap:test.not.installed";
    let mut s = Session::default();
    let open = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let held = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(open).unwrap().mixer.inserts[0] = Some(Insert::new(hosted));
    let mut with = Insert::new(hosted);
    with.params.insert("level".into(), stored);
    s.track_mut(held).unwrap().mixer.inserts[0] = Some(with);
    for t in [open, held] {
        s.track_mut(t).unwrap().view = "plugin:a:level".into();
    }
    s.edit.selection = Range::new(100, 200);
    let mut e = Engine::new(s);
    let param = AutoParam::parse("plugin:a:level").unwrap();
    let lane = |e: &Engine, t: TrackId| e.session().track(t).unwrap().lane(&param).map(|l| l.points.clone()).unwrap_or_default();

    let r = e.execute("automation.write_to_current", &json!({"tracks": [open.0, held.0]})).unwrap();
    assert_eq!((&r["lanes"], &r["skipped"]), (&json!(1), &json!(1)), "the reply says a lane was skipped");
    assert!(lane(&e, open).is_empty(), "nothing written for the unstored key: {:?}", lane(&e, open));
    assert!(lane(&e, held).iter().any(|p| (p.value - stored).abs() < 1e-3), "the stored value is written: {:?}", lane(&e, held));

    // A lane the user drew on the unstored key stays as drawn through Trim and Glide to Current.
    e.execute("automation.write_range", &json!({"track": open.0, "param": "plugin:a:level", "start": 100, "end": 200, "value": stored})).unwrap();
    let drawn = lane(&e, open);
    // An edit to redo: a call that skips every lane changes nothing, so it adds no undo step and
    // keeps Redo.
    e.execute("mix.mute", &json!({"track": open.0})).unwrap();
    assert!(e.undo());
    let steps = e.undo_history().len();
    for id in TO_CURRENT {
        let r = e.execute(id, &json!({"tracks": [open.0], "start": 100, "end": 200})).unwrap();
        assert_eq!((&r["lanes"], &r["skipped"]), (&json!(0), &json!(1)), "{id} counts it as skipped");
        assert_eq!(lane(&e, open), drawn, "{id} leaves the lane alone");
        assert_eq!(e.undo_history().len(), steps, "{id} adds no undo step");
    }
    assert!(e.redo(), "the mute can still be redone");

    // A lane left on an empty slot has no current value either: no zeroes are written into it.
    e.session_mut().track_mut(open).unwrap().mixer.inserts[0] = None;
    for id in TO_CURRENT {
        e.execute(id, &json!({"tracks": [open.0], "start": 100, "end": 200})).unwrap();
        assert_eq!(lane(&e, open), drawn, "{id} leaves the lane of an empty slot alone");
    }
}

/// The track trim lane has a slot address past the inserts and no plugin behind it. The "All"
/// commands take it to its neutral 0 dB, as they did before plugin lanes were checked.
#[test]
fn write_and_trim_to_all_take_the_track_trim_lane_to_zero_db() {
    let trim = crate::cmd::track_more::trim_param();
    for id in ["automation.write_to_all", "edit.automation_trim_to_all", "edit.automation_glide_to_all"] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(t).unwrap().lane_mut(&trim).set_point(0, -6.0);
        s.edit.selection = Range::new(100, 200);
        let mut e = Engine::new(s);
        let r = e.execute(id, &json!({"tracks": [t.0], "start": 100, "end": 200})).unwrap();
        assert_eq!(r["skipped"], 0, "{id}: the trim lane is not skipped");
        // A glide ramps to 0 dB at the end of the selection; the others hold it throughout.
        let at = if id == "edit.automation_glide_to_all" { 200 } else { 150 };
        let v = e.session().track(t).unwrap().lane(&trim).map(|l| l.value_at(at, f32::NAN)).unwrap();
        assert!(v.abs() < 1e-3, "{id}: trim is {v} dB at {at}, not 0");
    }
}

/// Write to Current still writes a lane whose current value is known: a value stored for the
/// track's instrument, and a built-in plugin's default, which is what it plays with.
#[test]
fn write_to_current_takes_an_instruments_stored_value_and_a_built_in_default() {
    let reported = soundcraft_dsp::plugin_info("signal_generator").unwrap().param("level").unwrap().default;
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = s.track_mut(t).unwrap();
    tr.mixer.inserts[0] = Some(Insert::new("signal_generator"));
    let mut inst = Insert::new("clap:test.not.installed");
    inst.params.insert("7".into(), 0.3);
    tr.instrument = Some(inst);
    let mut e = Engine::new(s);
    for (view, want) in [("plugin:instrument:7", 0.3), ("plugin:a:level", reported)] {
        e.session_mut().track_mut(t).unwrap().view = view.into();
        let r = e.execute("automation.write_to_current", &json!({"tracks": [t.0], "start": 100, "end": 200})).unwrap();
        assert_eq!(r["lanes"], 1, "{view}");
        let param = soundcraft_model::parse_auto_param(view).unwrap();
        let v = e.session().track(t).unwrap().lane(&param).map(|l| l.value_at(150, f32::NAN)).unwrap();
        assert!((v - want).abs() < 1e-3, "{view}: {v}, not {want}");
    }
}

/// Trim and Glide to Current change the lane the track shows, also when that is a parameter of its
/// instrument, and leave the volume alone. One the session doesn't store is skipped.
#[test]
fn trim_and_glide_to_current_take_the_instrument_lane_on_show() {
    let shown = soundcraft_model::parse_auto_param("plugin:instrument:7").unwrap();
    for id in ["edit.automation_trim_to_current", "edit.automation_glide_to_current"] {
        for stored in [true, false] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
            let tr = s.track_mut(t).unwrap();
            let mut inst = Insert::new("clap:test.not.installed");
            if stored {
                inst.params.insert("7".into(), 0.3);
            }
            tr.instrument = Some(inst);
            tr.view = "plugin:instrument:7".into();
            tr.mixer.volume_db = 0.0;
            tr.lane_mut(&AutoParam::Volume).set_point(0, -10.0);
            tr.lane_mut(&shown).set_point(0, 0.9);
            let volume = tr.lane(&AutoParam::Volume).cloned();
            let drawn = tr.lane(&shown).cloned();
            let mut e = Engine::new(s);
            let r = e.execute(id, &json!({"tracks": [t.0], "start": 100, "end": 200})).unwrap();
            let tr = e.session().track(t).unwrap();
            assert_eq!(tr.lane(&AutoParam::Volume).cloned(), volume, "{id}, stored {stored}: the volume lane is not on show");
            assert_eq!(tr.lane(&shown).cloned() != drawn, stored, "{id}, stored {stored}: the lane on show changes when it has a value to go to");
            let counts = if stored { (json!(1), json!(0)) } else { (json!(0), json!(1)) };
            assert_eq!((r["lanes"].clone(), r["skipped"].clone()), counts, "{id}, stored {stored}");
        }
    }
}

/// Inserting on many tracks takes parameter text like a single insert, and refuses `params` that
/// is not an object instead of ignoring it.
#[test]
fn inserting_on_many_tracks_takes_parameter_text() {
    let mut e = many_track_session();
    e.execute("mix.insert", &json!({"tracks": ["A", "C"], "slot": 0, "plugin": "eq_7band", "params": {"hpf_on": "On"}})).unwrap();
    for name in ["A", "C"] {
        let on = e.session().track_by_name(name).and_then(|t| t.mixer.inserts[0].as_ref()).and_then(|i| i.params.get("hpf_on").copied());
        assert_eq!(on, Some(1.0), "{name}");
    }
    let undo_before = e.undo_history().len();
    assert!(e.execute("mix.insert", &json!({"tracks": "all", "slot": 1, "plugin": "eq_7band", "params": {"hpf_on": "maybe"}})).is_err());
    assert!(e.execute("mix.insert", &json!({"tracks": "all", "slot": 1, "plugin": "eq_7band", "params": [1]})).is_err());
    assert_eq!(e.undo_history().len(), undo_before, "a refused call changes nothing");
}

/// A plugin inserted on many tracks at once is a new instance on each, as on one track.
#[test]
fn inserting_on_many_tracks_gives_each_slot_a_new_state_generation() {
    let mut e = many_track_session();
    let before: Vec<_> = e.session().tracks.iter().map(|t| (t.id, e.state_generation(t.id, 3))).collect();
    let r = e.execute("mix.insert", &json!({"tracks": "all", "slot": 3, "plugin": "gain"})).unwrap();
    let took: Vec<u64> = r["inserted"].as_array().unwrap().iter().filter_map(|t| t["track"].as_u64()).collect();
    assert!(!took.is_empty());
    for (t, g) in before {
        assert_eq!(e.state_generation(t, 3) != g, took.contains(&t.0), "only the tracks that took it change");
    }
}

/// A copy flag that isn't true or false (a string, a number, null) is refused before anything
/// changes: neither slot, nor their automation, nor the undo history.
#[test]
fn a_malformed_copy_flag_moves_and_copies_nothing() {
    let (mut e, a, b) = two_compressors();
    let lanes_before = (lanes(&e, "Vox", 0), lanes(&e, "Gtr", 1));
    let undo_before = e.undo_history();
    for flag in [json!("true"), json!("false"), json!(1), Value::Null] {
        let p = json!({"track": "Vox", "slot": "a", "to_track": "Gtr", "to_slot": "b", "copy": flag});
        assert!(e.plugin_slots_moved("mix.insert_transfer", &p).is_empty(), "no plugin is named as moving for {flag}");
        assert!(e.execute("mix.insert_transfer", &p).is_err(), "{flag} is refused");
        assert_eq!((insert_at(&e, "Vox", 0), insert_at(&e, "Gtr", 1)), (Some(a.clone()), Some(b.clone())));
        assert_eq!((lanes(&e, "Vox", 0), lanes(&e, "Gtr", 1)), lanes_before);
        assert_eq!(e.undo_history(), undo_before);
    }
}

/// Undo, Redo and a cancelled gesture retake only the inserts they change: a view working on
/// another slot is left alone.
#[test]
fn undo_and_redo_retake_only_the_inserts_they_change() {
    let (mut e, t) = tone_session(&[]);
    for slot in [0, 1] {
        e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": "cleanq"})).unwrap();
    }
    let seen = [0, 1].map(|s| e.inserts_retaken(t, s));
    e.execute("mix.pan", &json!({"track": t.0, "pan": 0.25})).unwrap();
    assert!(e.undo());
    assert!(e.redo());
    assert_eq!([0, 1].map(|s| e.inserts_retaken(t, s)), seen, "a pan change taken back and made again touches no insert");
    e.execute("mix.insert_remove", &json!({"track": t.0, "slot": 1})).unwrap();
    let removed = [0, 1].map(|s| e.inserts_retaken(t, s));
    assert!(removed[1] != seen[1] && removed[0] == seen[0]);
    assert!(e.undo());
    let undone = [0, 1].map(|s| e.inserts_retaken(t, s));
    assert!(undone[1] != removed[1], "the removed insert came back: slot 1 is retaken");
    assert_eq!(undone[0], removed[0], "slot 0 is not");
    assert!(e.redo());
    assert!(e.inserts_retaken(t, 1) != undone[1]);
    assert_eq!(e.inserts_retaken(t, 0), undone[0]);
}

/// A mono aux with a reverb plays the reverb in stereo, in the undo step of the insert (#1977).
#[test]
fn a_mono_aux_becomes_stereo_with_a_mono_in_stereo_out_plugin() {
    let mut e = Engine::new(Session::default());
    let s = e.session_mut();
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    let audio = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let lcr = s.add_track(TrackKind::Aux, ChannelFormat::Lcr, Some("Wide"));
    let format = |e: &Engine, t: TrackId| e.session().track(t).unwrap().format;

    let r = e.execute("mix.insert", &json!({"track": aux, "plugin": "compressor"})).unwrap();
    assert_eq!((format(&e, aux), &r["widened"]), (ChannelFormat::Mono, &json!(false)), "a compressor keeps the width");
    let pan = e.session().track(aux).unwrap().mixer.pan.clone();
    let r = e.execute("mix.insert", &json!({"track": aux, "plugin": "room_reverb"})).unwrap();
    assert_eq!((format(&e, aux), &r["widened"]), (ChannelFormat::Stereo, &json!(true)));
    assert_eq!(e.session().track(aux).unwrap().mixer.pan, soundcraft_model::Mixer::new(ChannelFormat::Stereo).pan);
    assert!(e.undo());
    let tr = e.session().track(aux).unwrap();
    assert_eq!((tr.format, &tr.mixer.pan), (ChannelFormat::Mono, &pan), "one undo takes back the width and the pan");
    assert!(tr.mixer.inserts[1].is_none(), "and the insert");

    let r = e.execute("mix.insert", &json!({"tracks": "all", "slot": 4, "plugin": "plate_reverb"})).unwrap();
    assert_eq!(format(&e, aux), ChannelFormat::Stereo);
    assert_eq!(r["inserted"][0]["format"], ChannelFormat::Stereo.label(), "the reply gives the new width");
    assert_eq!((format(&e, audio), format(&e, lcr)), (ChannelFormat::Mono, ChannelFormat::Lcr), "only a mono aux changes");

    let other = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb 2"));
    let r = e.execute("mix.insert_transfer", &json!({"track": aux, "slot": 4, "to_track": other, "to_slot": 0})).unwrap();
    assert_eq!((format(&e, other), &r["widened"]), (ChannelFormat::Stereo, &json!(true)), "one dragged onto a mono aux too");
}

/// The Convolution Reverb is a reverb like the others: on a mono aux a room recorded in stereo comes out in stereo.
#[test]
fn a_mono_aux_becomes_stereo_with_the_ir_reverb() {
    let mut e = Engine::new(Session::default());
    let aux = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    let audio = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let format = |e: &Engine, t: TrackId| e.session().track(t).unwrap().format;
    let r = e.execute("mix.insert", &json!({"track": aux, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    assert_eq!((format(&e, aux), &r["widened"]), (ChannelFormat::Stereo, &json!(true)));
    assert!(e.undo());
    assert_eq!(format(&e, aux), ChannelFormat::Mono, "one undo takes back the width too");
    let r = e.execute("mix.insert", &json!({"track": audio, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    assert_eq!((format(&e, audio), &r["widened"]), (ChannelFormat::Mono, &json!(false)), "an audio track keeps its width");
}

/// Making a mono aux stereo makes its other plugins again from their stored state, so a host must hear of them first.
#[test]
fn widening_a_mono_aux_names_the_plugins_made_again() {
    let mut e = Engine::default();
    let aux = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    let other = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Other"));
    e.execute("mix.insert", &json!({"track": aux, "slot": 2, "plugin": "gain"})).unwrap();
    let insert = |plugin: &str| json!({"track": aux, "slot": 5, "plugin": plugin});
    assert_eq!(e.plugin_slots_moved("mix.insert", &insert("plate_reverb")), [(aux, 2)]);
    assert!(e.plugin_slots_moved("mix.insert", &insert("gain")).is_empty(), "this one keeps the width");

    // An insert on many tracks skips one whose slot is in use, so its plugins stay as they are.
    let many = |slot: usize| json!({"tracks": [aux, other], "slot": slot, "plugin": "plate_reverb"});
    assert!(e.plugin_slots_moved("mix.insert", &many(2)).is_empty(), "only the empty track takes it");
    assert_eq!(e.plugin_slots_moved("mix.insert", &many(5)), [(aux, 2)]);
    let known = super::super::clap::plugin_info("plate_reverb").unwrap().params[0].id;
    for params in [json!(42), json!({"no such parameter": 1}), json!({ known: true }), json!({ known: null })] {
        let mut refused = many(5);
        refused["params"] = params;
        assert!(e.plugin_slots_moved("mix.insert", &refused).is_empty(), "a call the insert refuses: {refused}");
        assert!(e.execute("mix.insert", &refused).is_err());
    }

    e.execute("mix.insert", &json!({"track": other, "slot": 0, "plugin": "plate_reverb"})).unwrap();
    let drag = json!({"track": other, "slot": 0, "to_track": aux, "to_slot": 5});
    assert_eq!(e.plugin_slots_moved("mix.insert_transfer", &drag), [(other, 0), (aux, 2)]);
    e.execute("mix.insert", &insert("plate_reverb")).unwrap();
    assert!(e.plugin_slots_moved("mix.insert", &insert("plate_reverb")).is_empty(), "it is stereo already");
}

#[test]
fn record_tracks_switch_between_auto_input_and_input_only() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 2})).unwrap();
    let (armed, other) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.execute("mix.record_arm", &json!({"tracks": [armed.0], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [other.0], "value": true})).unwrap();
    e.mark_clean();
    let history = e.undo_history();
    let input_only = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.input_monitor;

    e.execute("track.toggle_record_input_mode", &json!({})).unwrap();
    assert!(input_only(&e, armed), "from Auto Input the toggle goes to Input Only");
    e.execute("track.toggle_record_input_mode", &json!({})).unwrap();
    assert!(!input_only(&e, armed), "and back to Auto Input");

    e.execute("track.set_record_to_input_only", &json!({})).unwrap();
    e.execute("track.set_record_to_auto_input", &json!({})).unwrap();
    assert!(!input_only(&e, armed));
    assert!(input_only(&e, other), "a track that is not record-enabled keeps its TrackInput");
    assert!(!e.is_dirty());
    assert_eq!(e.undo_history(), history);
}

#[test]
fn live_toggles_can_leave_mix_groups_out() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 3})).unwrap();
    let ids: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
    let all: Vec<u64> = ids.iter().map(|t| t.0).collect();
    e.execute("track.group", &json!({"tracks": all, "attributes": ["record", "input_monitor"]})).unwrap();
    let on = |e: &Engine, f: fn(&soundcraft_model::Mixer) -> bool| ids.iter().map(|t| f(&e.session().track(*t).unwrap().mixer)).collect::<Vec<_>>();
    for cmd in ["mix.record_arm", "mix.input_monitor"] {
        let f: fn(&soundcraft_model::Mixer) -> bool = if cmd == "mix.record_arm" { |m| m.record_arm } else { |m| m.input_monitor };
        e.execute(cmd, &json!({"tracks": [ids[0].0, ids[1].0], "value": true, "follow_groups": false})).unwrap();
        assert_eq!(on(&e, f), [true, true, false], "{cmd}: only the listed tracks");
        e.execute(cmd, &json!({"tracks": [ids[0].0], "value": false})).unwrap();
        assert_eq!(on(&e, f), [false, false, false], "{cmd}: by default the group follows");
        for malformed in [json!("false"), json!(0), json!(null)] {
            assert!(e.execute(cmd, &json!({"tracks": [ids[0].0], "value": true, "follow_groups": malformed})).is_err(), "{cmd}: {malformed}");
            assert_eq!(on(&e, f), [false, false, false], "{cmd}: refused before any track changed");
        }
    }
}

/// The commands that change every enabled parameter, and whether they change mute lanes.
const TO_ALL_ENABLED: [(&str, bool); 3] =
    [("automation.write_to_all", true), ("edit.automation_trim_to_all", false), ("edit.automation_glide_to_all", false)];

/// A mono audio track with a lane of every kind, and the lanes.
fn track_with_every_kind_of_lane() -> (Engine, TrackId, [(AutomationKind, &'static str); 8]) {
    let lanes = [
        (AutomationKind::Volume, "volume"),
        // Track trim: an offset to the volume.
        (AutomationKind::Volume, "plugin:255:trim"),
        (AutomationKind::Pan, "pan"),
        (AutomationKind::Mute, "mute"),
        (AutomationKind::SendLevel, "send_a_level"),
        (AutomationKind::SendPan, "send_a_pan"),
        (AutomationKind::SendMute, "send_a_mute"),
        (AutomationKind::Plugin, "plugin:a:level"),
    ];
    assert_eq!(AutoParam::parse(lanes[1].1), Some(crate::cmd::track_more::trim_param()));
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    // A lane on an empty slot would be skipped: it has no current value.
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("signal_generator"));
    for (_, id) in lanes {
        e.execute("automation.set_point", &json!({"track": t.0, "param": id, "at": 1500, "value": 0.5})).unwrap();
    }
    (e, t, lanes)
}

fn lane_of(e: &Engine, t: TrackId, id: &str) -> Option<AutomationLane> {
    e.session().track(t).unwrap().lane(&AutoParam::parse(id).unwrap()).cloned()
}

/// *Write*, *Trim* and *Glide to All Enabled* leave the lanes of a parameter switched off in the
/// Automation window as they are and change the others.
#[test]
fn to_all_enabled_leaves_the_lanes_of_a_parameter_switched_off_alone() {
    for (command, mutes) in TO_ALL_ENABLED {
        for off in AutomationKind::ALL {
            let (mut e, t, lanes) = track_with_every_kind_of_lane();
            let before = lanes.map(|(_, id)| lane_of(&e, t, id));
            e.execute("automation.enable", &json!({"param": off.label(), "value": false})).unwrap();
            e.execute(command, &json!({"tracks": [t.0], "start": 1000, "end": 2000})).unwrap();
            for ((kind, id), before) in lanes.into_iter().zip(before) {
                let changes = kind != off && (mutes || !matches!(kind, AutomationKind::Mute | AutomationKind::SendMute));
                assert_eq!(lane_of(&e, t, id) != before, changes, "{command}, {off:?} off: {id}");
            }
        }
    }
}

/// *Write to Current* writes the lane shown and *Glide Pan Only* the pan, whatever the switches say:
/// both name what they write.
#[test]
fn a_command_that_names_its_parameter_writes_it_although_it_is_switched_off() {
    let (mut e, t, lanes) = track_with_every_kind_of_lane();
    for kind in AutomationKind::ALL {
        e.execute("automation.enable", &json!({"param": kind.label(), "value": false})).unwrap();
    }
    let range = json!({"tracks": [t.0], "start": 1000, "end": 2000});
    let glided = lane_of(&e, t, "pan");
    e.execute("edit.automation_glide_pan", &range).unwrap();
    assert_ne!(lane_of(&e, t, "pan"), glided);
    for (kind, id) in lanes {
        let before = lane_of(&e, t, id);
        e.session_mut().track_mut(t).unwrap().view = id.into();
        e.execute("automation.write_to_current", &range).unwrap();
        assert_ne!(lane_of(&e, t, id), before, "{kind:?}: {id}");
    }
}

/// With everything it could change switched off, a command says so instead of reporting success and
/// leaving an Undo step that undoes nothing, also for a track without automation.
#[test]
fn to_all_enabled_with_every_parameter_switched_off_is_refused() {
    let (mut e, t, lanes) = track_with_every_kind_of_lane();
    let bare = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for kind in AutomationKind::ALL {
        e.execute("automation.enable", &json!({"param": kind.label(), "value": false})).unwrap();
    }
    let (steps, before) = (e.undo_history().len(), lanes.map(|(_, id)| lane_of(&e, t, id)));
    for (command, _) in TO_ALL_ENABLED {
        for track in [t, bare] {
            assert!(e.execute(command, &json!({"tracks": [track.0], "start": 1000, "end": 2000})).is_err(), "{command}");
        }
        assert_eq!(e.undo_history().len(), steps, "{command}");
        assert_eq!(lanes.map(|(_, id)| lane_of(&e, t, id)), before, "{command}");
    }
}

/// A lane whose parameter is switched off isn't counted as skipped, which is said of a plugin parameter without a stored
/// value. Where only such a parameter is left, the answer is 0 lanes and not that everything is switched off.
#[test]
fn to_all_enabled_tells_a_switched_off_lane_from_one_without_a_stored_value() {
    for (command, _) in TO_ALL_ENABLED {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tr = s.track_mut(t).unwrap();
        tr.mixer.inserts[0] = Some(Insert::new("clap:test.not.installed"));
        for id in ["volume", "plugin:a:level"] {
            tr.lane_mut(&AutoParam::parse(id).unwrap()).set_point(1500, 0.5);
        }
        let mut e = Engine::new(s);
        for (on, lanes, skipped) in [(AutomationKind::Plugin, 0, 1), (AutomationKind::Volume, 1, 0)] {
            for kind in AutomationKind::ALL {
                e.execute("automation.enable", &json!({"param": kind.label(), "value": kind == on})).unwrap();
            }
            let before = ["volume", "plugin:a:level"].map(|id| lane_of(&e, t, id));
            let r = e.execute(command, &json!({"tracks": [t.0], "start": 1000, "end": 2000})).unwrap();
            assert_eq!((&r["lanes"], &r["skipped"]), (&json!(lanes), &json!(skipped)), "{command}, only {on:?} on");
            assert_eq!(lane_of(&e, t, "volume") != before[0], on == AutomationKind::Volume, "{command}, only {on:?} on");
            assert_eq!(lane_of(&e, t, "plugin:a:level"), before[1], "{command}, only {on:?} on");
        }
    }
}

/// Whether one Undo takes back a whole automation pass during which `command` ran on `target`, whose answer goes to `check`.
fn pass_stays_one_step(e: &mut Engine, command: &str, target: TrackId, check: fn(Result<Value>)) -> bool {
    let send = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let before = lane_of(e, send, "send_a_level");
    let write = |e: &mut Engine, at: i64| {
        let point = json!({"track": send.0, "param": "send_a_level", "at": at, "value": -20.0});
        e.execute_merged("automation.set_point", &point, "pass").unwrap();
    };
    write(e, 1000);
    check(e.execute(command, &json!({"tracks": [target.0], "start": 1000, "end": 2000})));
    write(e, 2000);
    e.undo() && lane_of(e, send, "send_a_level") == before
}

/// Trim or Glide that finds only switched-off lanes changes nothing, so the pass that is written meanwhile stays one step.
#[test]
fn a_refused_trim_or_glide_keeps_a_send_pass_one_undo_step() {
    for command in ["edit.automation_trim_to_all", "edit.automation_glide_to_all"] {
        let mut e = Engine::default();
        let target = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        e.execute("automation.set_point", &json!({"track": target.0, "param": "volume", "at": 1000, "value": -10.0})).unwrap();
        e.execute("automation.enable", &json!({"param": "volume", "value": false})).unwrap();
        assert!(pass_stays_one_step(&mut e, command, target, |answer| assert!(answer.is_err())), "{command}");
    }
}

/// So does one that finds no lane at all, which is no error.
#[test]
fn a_trim_or_glide_without_a_lane_keeps_a_send_pass_one_undo_step() {
    for command in ["trim_to_all", "glide_to_all", "trim_to_current", "glide_to_current"].map(|c| format!("edit.automation_{c}")) {
        let mut e = Engine::default();
        let target = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(pass_stays_one_step(&mut e, &command, target, |answer| assert_eq!(answer.unwrap()["lanes"], 0)), "{command}");
    }
}

/// A misspelled parameter, or a `value` that isn't true or false, switches nothing, and the error
/// names the parameters there are.
#[test]
fn automation_enable_refuses_an_unknown_parameter_and_a_malformed_value() {
    let mut e = Engine::default();
    let err = e.execute("automation.enable", &json!({"param": "volumes"})).unwrap_err().to_string();
    for kind in AutomationKind::ALL {
        assert!(err.contains(kind.label()), "{err}");
    }
    assert!(e.execute("automation.enable", &json!({"param": "volume", "value": "false"})).is_err());
    assert!(AutomationKind::ALL.into_iter().all(|k| k.enabled(&e.session().edit)));
}

/// While a plugin is tried nobody knows its parameters: automation goes on in the lanes it has, and starts none that
/// may turn out to be another parameter's.
#[test]
fn a_plugin_being_tried_gets_no_new_lanes() {
    crate::cmd::clap::leave_out_system_plugin_folders();
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    let id = "clap:test.tried-for-automation";
    let write = |e: &mut Engine, param: &str| {
        e.execute("automation.write_range", &json!({"track": t.0, "param": format!("plugin:a:{param}"), "start": 0, "end": 50, "value": 0.5}))
    };
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
    e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().plugin = id.into();
    write(&mut e, "7").unwrap();
    let lanes = |e: &Engine| e.session().track(t).unwrap().automation.len();
    let before = lanes(&e);

    soundcraft_dsp::load_turn::put_off(id);
    write(&mut e, "7").unwrap();
    assert!(write(&mut e, "Cutoff").unwrap_err().to_string().contains("yet"));
    let all = json!({"track": t.0, "start": 0, "end": 50});
    let refused = e.execute("automation.write_to_all", &all).unwrap_err().to_string();
    assert!(refused.contains("yet"), "its value isn't in the session: {refused}");
    e.session_mut().track_mut(t).unwrap().view = "plugin:a:7".into();
    assert!(e.execute("automation.write_to_current", &all).unwrap_err().to_string().contains("yet"));
    assert_eq!(lanes(&e), before);
    soundcraft_dsp::load_turn::done(id);
    e.execute("automation.write_to_all", &all).unwrap();
}

/// One drag to an end of the range and back leaves the balance of the group as it was; one Undo takes it all back.
#[test]
fn a_drag_to_the_end_and_back_keeps_the_balance_of_the_group() {
    let mut e = linked_pair(&["volume", "pan", "send_a_level", "send_a_pan"]);
    let b = e.session().track_by_name("B").unwrap().id;
    let tb = e.session_mut().track_mut(b).unwrap();
    tb.mixer.volume_db = -14.0;
    tb.mixer.pan[0] = 0.8;
    let send = tb.mixer.sends[0].as_mut().unwrap();
    (send.level_db, send.pan) = (-5.0, -0.5);
    let a = e.session().track_by_name("A").unwrap().id;
    e.session_mut().track_mut(a).unwrap().mixer.sends[4] = None;
    let state = |e: &Engine| {
        ["A", "B"].map(|n| {
            let m = &track(e, n).mixer;
            let send = m.sends[0].clone().unwrap();
            [m.volume_db, m.pan[0], send.level_db, send.pan]
        })
    };
    let near = |x: [[f32; 4]; 2], y: [[f32; 4]; 2]| x.iter().flatten().zip(y.iter().flatten()).all(|(x, y)| (x - y).abs() < 1e-3);
    let start = state(&e);
    let a = start[0];
    let drags = [
        ("mix.volume", "db", [-60.0, -144.0, 12.0, a[0]]),
        ("mix.pan", "pan", [0.5, 1.0, -1.0, a[1]]),
        ("mix.send_level", "db", [-60.0, -144.0, 12.0, a[2]]),
        ("mix.send_level", "pan", [-0.7, -1.0, 1.0, a[3]]),
    ];
    for (cmd, field, ticks) in drags {
        for v in ticks {
            let target = if cmd == "mix.send_level" { json!({"track": "A", "slot": 0, field: v}) } else { json!({"tracks": ["A"], field: v}) };
            e.execute_merged(cmd, &target, "drag").unwrap();
            // A move that is refused changes nothing, also for the drag it is part of.
            let refused = if cmd == "mix.send_level" { json!({"track": "A", "slot": 4}) } else { json!({"tracks": ["A"], "index": 1, "pan": 0.0}) };
            assert!(e.execute_merged(cmd, &refused, "drag").is_err());
        }
        e.end_merge();
        assert!(near(state(&e), start), "{cmd} {field}: {:?}, started at {start:?}", state(&e));
    }

    // A new drag starts from what is there: the wait is over once the first one ends.
    e.execute_merged("mix.volume", &json!({"tracks": ["A"], "db": -144.0}), "drag").unwrap();
    e.end_merge();
    assert_eq!(track(&e, "B").mixer.volume_db, -144.0);
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(near(state(&e), start), "one Undo takes the whole drag back");
}

/// A member set by something else during the drag moves on from its new value.
#[test]
fn a_member_changed_during_the_drag_moves_from_its_new_value() {
    let mut e = linked_pair(&["volume"]);
    let ids = ["A", "B"].map(|n| e.session().track_by_name(n).unwrap().id);
    for (id, db) in ids.into_iter().zip([-6.0, -20.0]) {
        e.session_mut().track_mut(id).unwrap().mixer.volume_db = db;
    }
    e.execute_merged("mix.volume", &json!({"tracks": ["A"], "db": -144.0}), "drag").unwrap();
    e.session_mut().track_mut(ids[1]).unwrap().mixer.volume_db = -100.0;
    e.execute_merged("mix.volume", &json!({"tracks": ["A"], "db": -134.0}), "drag").unwrap();
    assert_eq!(track(&e, "B").mixer.volume_db, -90.0);
}

/// What a plain command or an earlier drag held at an end of the range is not waited for by the drag going on, nor is
/// what a replaced send left behind.
#[test]
fn a_drag_does_not_wait_for_what_another_drag_or_send_left_at_the_end() {
    let mut e = linked_pair(&["volume", "send_a_level"]);
    let ids = ["A", "B"].map(|n| e.session().track_by_name(n).unwrap().id);
    let reset = |e: &mut Engine| {
        for (id, db) in ids.into_iter().zip([-100.0, -114.0]) {
            e.session_mut().track_mut(id).unwrap().mixer.volume_db = db;
        }
    };
    let down = json!({"tracks": ["A"], "db": -144.0});
    let up = json!({"tracks": ["A"], "db": -134.0});
    let point = json!({"track": "A", "at": 0, "value": -6.0});

    // A plain command while a step is held, as during an automation pass.
    reset(&mut e);
    e.hold_merge(Some("pass"));
    e.execute("mix.volume", &down).unwrap();
    e.execute_merged("automation.set_point", &point, "pass").unwrap();
    e.execute_merged("mix.volume", &up, "drag").unwrap();
    assert_eq!(track(&e, "B").mixer.volume_db, -134.0);
    e.hold_merge(None);

    // An ended drag, then a step of the same key that something else opens.
    reset(&mut e);
    e.execute_merged("mix.volume", &down, "drag").unwrap();
    e.end_merge();
    e.execute_merged("automation.set_point", &point, "drag").unwrap();
    e.execute_merged("mix.volume", &up, "drag").unwrap();
    assert_eq!(track(&e, "B").mixer.volume_db, -134.0);

    // Another gesture's refused call leaves the drag going on as it was.
    e.end_merge();
    reset(&mut e);
    e.execute_merged("mix.volume", &down, "drag").unwrap();
    assert!(e.execute_merged("mix.volume", &json!({"tracks": ["A"]}), "other").is_err());
    e.execute_merged("mix.volume", &up, "drag").unwrap();
    assert_eq!(track(&e, "B").mixer.volume_db, -144.0);

    // The send that waited is taken out and another one put in its slot.
    e.end_merge();
    e.session_mut().track_mut(ids[1]).unwrap().mixer.sends[0].as_mut().unwrap().level_db = -24.0;
    e.execute_merged("mix.send_level", &json!({"track": "A", "slot": 0, "db": -144.0}), "drag").unwrap();
    e.execute_merged("mix.send_remove", &json!({"track": "B", "slot": 0}), "drag").unwrap();
    e.execute_merged("mix.send", &json!({"track": "B", "slot": 0, "bus": "Verb", "level_db": -144.0}), "drag").unwrap();
    e.execute_merged("mix.send_level", &json!({"track": "A", "slot": 0, "db": -134.0}), "drag").unwrap();
    assert_eq!(track(&e, "B").mixer.sends[0].as_ref().unwrap().level_db, -134.0);
}

/// A VCA master in the group waits at the end of the range like any other member.
#[test]
fn a_drag_to_the_end_and_back_keeps_a_grouped_vca_master() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"count": 1, "name": "A", "format": "mono"})).unwrap();
    e.execute("track.new", &json!({"count": 1, "name": "V", "kind": "vca"})).unwrap();
    e.execute("mix.volume", &json!({"tracks": ["V"], "db": -20.0})).unwrap();
    e.execute("track.group", &json!({"tracks": ["A", "V"], "attributes": ["volume"]})).unwrap();
    for db in [-144.0, 0.0] {
        e.execute_merged("mix.volume", &json!({"tracks": ["A"], "db": db}), "drag").unwrap();
    }
    e.end_merge();
    assert_eq!([track(&e, "A").mixer.volume_db, track(&e, "V").mixer.volume_db], [0.0, -20.0]);
}

#[test]
fn remove_point_takes_a_plugin_parameter_by_name_like_the_other_lane_commands() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:MF Gain", "at": 10, "value": -4.0})).unwrap();
    let removed = e.execute("automation.remove_point", &json!({"track": t.0, "param": "plugin:a:MF Gain", "at": 10})).unwrap();
    assert_eq!(removed["removed"], 1, "the name that set the point doesn't remove it: {removed}");
}

#[test]
fn remove_point_preserves_legacy_lanes_when_another_track_cannot_resolve() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({})).unwrap();
    e.execute("track.new", &json!({})).unwrap();
    let a = e.session().tracks[0].id;
    let b = e.session().tracks[1].id;
    e.execute("mix.insert", &json!({"track": a.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    e.execute("mix.insert", &json!({"track": b.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
    let stored = AutoParam::Plugin { slot: 0, param: "LegacyParam".into() };
    e.session_mut().track_mut(a).unwrap().lane_mut(&stored).set_point(10, 0.5);
    let before = e.session_arc();
    assert!(e.execute("automation.remove_point", &json!({"tracks": [a.0, b.0], "param": "plugin:a:LegacyParam", "at": 10})).is_err());
    assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()), "a later resolution error leaves earlier tracks unchanged");
    let removed = e.execute("automation.remove_point", &json!({"track": a.0, "param": "plugin:a:LegacyParam", "at": 10})).unwrap();
    assert_eq!(removed["removed"], 1);
    assert_eq!(e.session().track(a).and_then(|tr| tr.lane(&stored)).map(|l| l.points.len()), Some(0));
}

/// Two takes that overlap from 3000 to 5000, with the crossfade between them on their gain lines, as an edit that cuts
/// a crossfade leaves it.
fn crossfade_on_the_gain_lines() -> (Engine, TrackId) {
    let (mut e, t) = tone_session(&[]);
    let id = e.session_mut().new_clip_id();
    let clips = &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips;
    let mut second = Clip::audio(id, "second", SourceId(910), 3000, 3000, 5192);
    second.gain_env = vec![(0, -60.0), (1000, -6.0), (2000, 0.0)];
    clips[0].length = 5000;
    clips[0].gain_env = vec![(3000, 0.0), (4000, -6.0), (4999, -60.0)];
    clips.push(second);
    (e, t)
}

#[test]
fn clip_gain_to_volume_keeps_the_sound_of_a_crossfade() {
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        let (mut e, t) = crossfade_on_the_gain_lines();
        e.session_mut().edit.selection = Range::new(0, 8192);
        let before = rendered(e.session());
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let after = rendered(e.session());
        assert!(e.session().track(t).unwrap().lane(&AutoParam::Volume).is_some_and(|l| !l.points.is_empty()), "{command}");
        for start in (0..8192).step_by(512) {
            let delta = rms_db(&before[start..start + 512], &after[start..start + 512]);
            assert!(delta.abs() < 0.2, "{command}: {start} changed by {delta} dB");
        }
    }
}

#[test]
fn clip_gain_to_volume_of_one_clip_leaves_its_neighbour_in_the_crossfade_alone() {
    for (start, end) in [(0, 1000), (6000, 8192)] {
        let (mut e, t) = crossfade_on_the_gain_lines();
        e.session_mut().edit.selection = Range::new(start, end);
        let before = rendered(e.session());
        e.execute("automation.clip_gain_to_volume", &json!({"track": t.0, "start": start, "end": end})).unwrap();
        let after = rendered(e.session());
        for at in (0..8192).step_by(512) {
            let delta = rms_db(&before[at..at + 512], &after[at..at + 512]);
            assert!(delta.abs() < 0.2, "{start}..{end}: {at} changed by {delta} dB");
        }
    }
}

#[test]
fn clip_gain_to_volume_keeps_the_level_of_overlapping_clips_with_the_same_gain() {
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        let (mut e, t) = crossfade_on_the_gain_lines();
        for c in &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips {
            c.gain_db = -6.0;
            c.gain_env.clear();
        }
        e.session_mut().edit.selection = Range::new(0, 8192);
        let before = rendered(e.session());
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let after = rendered(e.session());
        assert!(e.session().track(t).unwrap().clips().iter().all(|c| c.gain_db == 0.0 && c.gain_env.is_empty()), "{command}");
        for start in (0..8192).step_by(512) {
            let delta = rms_db(&before[start..start + 512], &after[start..start + 512]);
            assert!(delta.abs() < 0.2, "{command}: {start} changed by {delta} dB");
        }
    }
}

#[test]
fn clip_gain_to_volume_does_not_boost_a_clip_that_comes_up_after_the_first_one_has_gone() {
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        let (mut e, t) = crossfade_on_the_gain_lines();
        let clips = &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips;
        clips[0].gain_env = vec![(1500, 0.0), (2900, -60.0)];
        clips[1].gain_env = vec![(0, -60.0), (500, 0.0)];
        e.session_mut().edit.selection = Range::new(0, 8192);
        let before = rendered(e.session());
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let after = rendered(e.session());
        // What a clip keeps goes to the plugins and the pre-fader sends.
        let most = e.session().track(t).unwrap().clips().iter().flat_map(|c| &c.gain_env).map(|p| p.1).fold(0.0, f32::max);
        assert!(most < 24.1, "{command}: a clip keeps {most} dB");
        for start in (0..8192).step_by(512) {
            let delta = rms_db(&before[start..start + 512], &after[start..start + 512]);
            assert!(delta.abs() < 0.5, "{command}: {start} changed by {delta} dB");
        }
    }
}

#[test]
fn clip_gain_to_volume_keeps_an_overlap_louder_than_the_volume_line_can_play() {
    // Playback holds the fader, the trim line and the VCA together at +12 dB. A trim of 3 dB leaves room on the volume
    // line for part of the loud clip's gain, one of 12 dB leaves none.
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        for trim in [3.0, 12.0] {
            let (mut e, t) = crossfade_on_the_gain_lines();
            let vca = e.session_mut().add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Master"));
            e.session_mut().track_mut(vca).unwrap().mixer.volume_db = 3.0;
            let tr = e.session_mut().track_mut(t).unwrap();
            tr.mixer.volume_db = 3.0;
            tr.mixer.vca = Some(vca.0);
            tr.lane_mut(&AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }).set_point(0, trim);
            tr.playlist_mut().unwrap().clips[0].gain_db = 12.0;
            e.session_mut().edit.selection = Range::new(0, 8192);
            let before = rendered(e.session());
            e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
            let after = rendered(e.session());
            // Before the overlap the loud clip has only the volume line, which can't play all of its gain.
            for start in (3072..8192).step_by(512) {
                let delta = rms_db(&before[start..start + 512], &after[start..start + 512]);
                assert!(delta.abs() < 0.2, "{command}, trim {trim}: {start} changed by {delta} dB");
            }
        }
    }
}

const CLIP_GAIN_TO_VOLUME: [&str; 2] = ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"];

#[test]
fn clip_gain_to_volume_keeps_what_the_volume_line_cannot_play_as_clip_gain() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    // The clip's gain and gain line, the volume line, the trim line and the VCA's level.
    type Case<'a> = (f32, &'a [(i64, f32)], &'a [(i64, f32)], &'a [(i64, f32)], f32);
    let cases: [Case; 8] = [
        (18.0, &[], &[], &[], 0.0),
        (18.0, &[(1000, 0.0), (5000, -20.0), (7000, 0.0)], &[], &[], 0.0),
        (9.0, &[], &[(0, -20.0), (8191, 9.0)], &[], 0.0),
        // The trim takes the fader past its stop halfway, and back.
        (9.0, &[], &[], &[(0, -6.0), (4000, 30.0), (8191, -6.0)], 0.0),
        (-9.0, &[], &[], &[(0, 0.0), (8191, 30.0)], 0.0),
        // The VCA leaves room, but a point of the line holds no more than 12 dB.
        (24.0, &[], &[], &[], -20.0),
        // A clip's own gain stops at 48 dB.
        (36.0, &[], &[(0, -40.0)], &[], 0.0),
        (36.0, &[(1000, 0.0), (7000, 36.0)], &[(0, -40.0)], &[], 0.0),
    ];
    for command in CLIP_GAIN_TO_VOLUME {
        for (i, (gain, env, volume, trims, vca_db)) in cases.into_iter().enumerate() {
            let (mut e, t) = tone_session(volume);
            let vca = e.session_mut().add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Master"));
            e.session_mut().track_mut(vca).unwrap().mixer.volume_db = vca_db;
            let tr = e.session_mut().track_mut(t).unwrap();
            tr.mixer.vca = Some(vca.0);
            for &(at, db) in trims {
                tr.lane_mut(&trim).set_point(at, db);
            }
            let c = &mut tr.playlist_mut().unwrap().clips[0];
            c.gain_db = gain;
            c.gain_env = env.to_vec();
            e.session_mut().edit.selection = Range::new(0, 8192);
            let before = rendered(e.session());
            e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
            let after = rendered(e.session());
            for start in (0..8192).step_by(512) {
                let delta = rms_db(&before[start..start + 512], &after[start..start + 512]);
                assert!(delta.abs() < 0.2, "{command}, case {i}: {start} changed by {delta} dB");
            }
        }
    }
}

#[test]
fn clip_gain_to_volume_keeps_an_overlap_where_one_clip_reaches_the_most_a_clip_plays() {
    for command in CLIP_GAIN_TO_VOLUME {
        let (mut e, t) = crossfade_on_the_gain_lines();
        let tr = e.session_mut().track_mut(t).unwrap();
        tr.lane_mut(&AutoParam::Volume).set_point(0, -60.0);
        let clips = &mut tr.playlist_mut().unwrap().clips;
        // The first is the loud one, the second goes past 48 dB halfway up and would reach 72.
        (clips[0].gain_db, clips[1].gain_db) = (36.0, 36.0);
        clips[0].gain_env = vec![(0, 12.0)];
        clips[1].gain_env = vec![(0, -12.0), (1999, 36.0)];
        e.session_mut().edit.selection = Range::new(0, 8192);
        let before = rendered(e.session());
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let after = rendered(e.session());
        for start in (3072..4992).step_by(128) {
            let delta = rms_db(&before[start..start + 128], &after[start..start + 128]);
            assert!(delta.abs() < 0.2, "{command}: {start} changed by {delta} dB");
        }
    }
}

/// Two clips that both play 48 dB, one set to just that and one to more: the volume line gets the 48 dB they play.
#[test]
fn clip_gain_to_volume_keeps_an_overlap_of_two_clips_at_the_most_a_clip_plays() {
    for command in CLIP_GAIN_TO_VOLUME {
        let (mut e, t) = crossfade_on_the_gain_lines();
        let tr = e.session_mut().track_mut(t).unwrap();
        tr.lane_mut(&AutoParam::Volume).set_point(0, -60.0);
        let clips = &mut tr.playlist_mut().unwrap().clips;
        (clips[0].gain_db, clips[1].gain_db) = (36.0, 36.0);
        (clips[0].gain_env, clips[1].gain_env) = (vec![(0, 12.0)], vec![(0, 27.0)]);
        e.session_mut().edit.selection = Range::new(0, 8192);
        let before = rendered(e.session());
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let delta = rms_db(&before[3072..4992], &rendered(e.session())[3072..4992]);
        assert!(delta.abs() < 0.2, "{command}: changed by {delta} dB");
    }
}

/// What a clip keeps can be more than its gain can be set to: turning it down by 1 dB then still takes 1 dB.
#[test]
fn a_clip_that_keeps_a_lot_after_clip_gain_to_volume_can_still_be_turned_down() {
    for command in CLIP_GAIN_TO_VOLUME {
        let (mut e, t) = tone_session(&[(0, 12.0)]);
        let c = &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips[0];
        (c.gain_db, c.gain_env) = (36.0, vec![(0, 12.0), (8192, 12.0)]);
        let id = c.id;
        e.session_mut().edit.selection = Range::new(0, 8192);
        e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
        let before = rendered(e.session());
        e.execute("clip.gain", &json!({"clips": [id.0], "delta_db": -1.0})).unwrap();
        let delta = rms_db(&before, &rendered(e.session()));
        assert!((delta + 1.0).abs() < 0.05, "{command}: changed by {delta} dB");
    }
}

/// A muted clip over one that plays: the volume line is the one's that plays, whichever comes first on the track.
#[test]
fn clip_gain_to_volume_of_a_muted_clip_leaves_the_one_that_plays_under_it_alone() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    for command in CLIP_GAIN_TO_VOLUME {
        for muted_first in [false, true] {
            let (mut e, t) = crossfade_on_the_gain_lines();
            let tr = e.session_mut().track_mut(t).unwrap();
            tr.lane_mut(&trim).set_point(0, -12.0);
            let clips = &mut tr.playlist_mut().unwrap().clips;
            clips.iter_mut().for_each(|c| c.gain_env.clear());
            (clips[0].length, clips[0].gain_db) = (8192, 3.0);
            (clips[1].length, clips[1].gain_db, clips[1].muted) = (2000, 18.0, true);
            if muted_first {
                clips.swap(0, 1);
            }
            e.session_mut().edit.selection = Range::new(0, 8192);
            let before = rendered(e.session());
            e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
            let after = rendered(e.session());
            for start in (0..8192).step_by(256) {
                let delta = rms_db(&before[start..start + 256], &after[start..start + 256]);
                assert!(delta.abs() < 0.2, "{command}, muted first {muted_first}: {start} changed by {delta} dB");
            }
        }
    }
}

#[test]
fn clip_gain_to_volume_leaves_a_plain_clip_gain_for_the_rest_also_on_muted_and_overlapping_clips() {
    for command in CLIP_GAIN_TO_VOLUME {
        for muted in [false, true] {
            let (mut e, t) = crossfade_on_the_gain_lines();
            for c in &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips {
                (c.gain_db, c.muted) = (18.0, muted);
                c.gain_env.clear();
            }
            e.session_mut().edit.selection = Range::new(0, 8192);
            e.execute(command, &json!({"track": t.0, "tracks": [t.0], "start": 0, "end": 8192})).unwrap();
            for c in e.session().track(t).unwrap().clips() {
                // The fader is at -3 dB, so 15 dB fit on the volume line.
                assert!((c.gain_db - 3.0).abs() < 0.01 && c.gain_env.is_empty(), "{command}, muted {muted}: {} dB, {:?}", c.gain_db, c.gain_env);
            }
        }
    }
}

#[test]
fn clip_gain_to_volume_is_refused_while_the_track_does_not_play_its_volume_line() {
    use soundcraft_model::AutomationMode;
    for command in CLIP_GAIN_TO_VOLUME {
        for (mode, plays) in
            [(AutomationMode::Off, false), (AutomationMode::Write, false), (AutomationMode::Read, true), (AutomationMode::Touch, true)]
        {
            let (mut e, t) = tone_session(&[]);
            let reading = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Reading"));
            let id = e.session_mut().new_clip_id();
            let mut clip = Clip::audio(id, "other", SourceId(910), 0, 0, 8192);
            clip.gain_db = 6.0;
            e.session_mut().track_mut(reading).unwrap().playlist_mut().unwrap().clips.push(clip);
            let tr = e.session_mut().track_mut(t).unwrap();
            tr.mixer.automation_mode = mode;
            tr.playlist_mut().unwrap().clips[0].gain_db = 6.0;
            e.session_mut().edit.selection = Range::new(0, 8192);
            let (session, before) = (e.session_arc(), rendered(e.session()));
            let result = e.execute(command, &json!({"tracks": [reading.0, t.0], "start": 0, "end": 8192}));
            assert_eq!(result.is_ok(), plays, "{command}, {mode:?}: {result:?}");
            let delta = rms_db(&before, &rendered(e.session()));
            assert!(delta.abs() < 0.05, "{command}, {mode:?}: changed by {delta} dB");
            if let Err(error) = result {
                assert!(error.to_string().contains("Tone"), "{error}");
                assert!(std::sync::Arc::ptr_eq(&session, &e.session_arc()), "{command}, {mode:?}: something changed");
            }
        }
    }
}

#[test]
fn moving_gain_between_clips_and_volume_leaves_instruments_and_buses_at_their_level() {
    let commands = [
        "automation.clip_gain_to_volume",
        "automation.volume_to_clip_gain",
        "edit.automation_coalesce_clip_gain_to_volume",
        "edit.automation_coalesce_volume_to_clip_gain",
    ];
    for command in commands {
        let (mut e, audio) = tone_session(&[]);
        let s = e.session_mut();
        let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Mono, Some("Synth"));
        let id = s.new_clip_id();
        let mut clip = Clip::midi(id, "notes", 0, 8192, Default::default());
        clip.gain_db = 12.0;
        clip.gain_env = vec![(0, 0.0), (8000, 6.0)];
        let tr = s.track_mut(synth).unwrap();
        tr.playlist_mut().unwrap().clips.push(clip);
        tr.lane_mut(&AutoParam::Volume).set_point(0, -12.0);
        let bus = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Bus"));
        s.track_mut(bus).unwrap().lane_mut(&AutoParam::Volume).set_point(0, -12.0);
        let level = |e: &Engine| {
            [synth, bus].map(|id| {
                let t = e.session().track(id).unwrap();
                t.lane(&AutoParam::Volume).map(|l| [0, 4000, 8191].map(|at| l.value_at(at, t.mixer.volume_db)))
            })
        };
        let before = level(&e);
        // Together with an audio track the others are passed over; on their own the Convert commands say why not.
        e.execute(command, &json!({"tracks": [synth.0, bus.0, audio.0], "start": 0, "end": 8192})).unwrap();
        assert_eq!(level(&e), before, "{command}");
        for track in [synth, bus] {
            let alone = e.execute(command, &json!({"tracks": [track.0], "start": 0, "end": 8192}));
            assert_eq!(alone.is_err(), command.starts_with("automation."), "{command}: {alone:?}");
            assert_eq!(level(&e), before, "{command}");
        }
    }
}

fn volume_curve(e: &Engine, t: TrackId) -> Vec<(i64, f32)> {
    e.session().track(t).unwrap().lane(&AutoParam::Volume).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

/// #1261: a trim moves the whole line, or only what lies between two places, with breakpoints at both.
#[test]
fn trimming_automation_moves_the_line_or_a_part_of_it() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let trim = |e: &mut Engine, p: Value| {
        let mut all = json!({"track": t.0, "param": "volume"});
        for (k, v) in p.as_object().unwrap() {
            all[k] = v.clone();
        }
        e.execute("automation.trim", &all)
    };
    for (at, value) in [(1000, -10.0), (3000, -20.0)] {
        e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": at, "value": value})).unwrap();
    }
    let before = e.session().clone();
    // Whatever is selected, the whole line moves without a start and an end.
    e.execute("edit.select", &json!({"tracks": [t.0], "start": 1500, "end": 2000})).unwrap();
    trim(&mut e, json!({"delta": 4.0})).unwrap();
    assert_eq!(volume_curve(&e, t), [(1000, -6.0), (3000, -16.0)]);
    assert!(e.undo());
    trim(&mut e, json!({"delta": -5.0, "start": 1500, "end": 2000})).unwrap();
    let points = volume_curve(&e, t);
    assert_eq!(points.iter().map(|p| p.0).collect::<Vec<_>>(), [1000, 1499, 1500, 2000, 2001, 3000]);
    let old = before.track(t).unwrap().lane(&AutoParam::Volume).unwrap();
    for at in [0, 1000, 1200, 1499, 1500, 1750, 2000, 2001, 2500, 3000, 5000] {
        let now = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().value_at(at, 0.0);
        let want = old.value_at(at, 0.0) - if (1500..=2000).contains(&at) { 5.0 } else { 0.0 };
        assert!((now - want).abs() < 1e-3, "at {at}: {now}, not {want}");
    }
    assert!(e.undo());
    // Held to the range, and back from there without a jump.
    trim(&mut e, json!({"delta": 100.0})).unwrap();
    assert_eq!(volume_curve(&e, t), [(1000, 12.0), (3000, 12.0)]);
    for bad in [json!({}), json!({"delta": 1.0, "start": 5}), json!({"delta": 1.0, "start": 9, "end": 5}), json!({"delta": 1.0, "param": "mute"})] {
        assert!(trim(&mut e, bad.clone()).is_err(), "{bad}");
    }
}

/// A lane with no breakpoints runs at the fader: a trim starts from there.
#[test]
fn trimming_an_empty_lane_starts_from_the_control() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.session_mut().track_mut(t).unwrap().mixer.volume_db = -8.0;
    e.execute("automation.trim", &json!({"track": t.0, "param": "volume", "delta": 3.0})).unwrap();
    assert_eq!(volume_curve(&e, t), [(0, -5.0)]);
    assert!(e.undo());
    e.execute("automation.trim", &json!({"track": t.0, "param": "volume", "delta": 3.0, "start": 0, "end": 100})).unwrap();
    assert_eq!(volume_curve(&e, t), [(0, -5.0), (100, -5.0), (101, -8.0)]);
    // A range from before the song's start is cut there; one that ends there has nothing to trim.
    assert!(e.undo());
    e.execute("automation.trim", &json!({"track": t.0, "param": "volume", "delta": 3.0, "start": -50, "end": 100})).unwrap();
    assert_eq!(volume_curve(&e, t), [(0, -5.0), (100, -5.0), (101, -8.0)]);
    assert!(e.undo());
    for end in [-10, 0] {
        assert!(e.execute("automation.trim", &json!({"track": t.0, "param": "volume", "delta": 3.0, "start": -50, "end": end})).is_err());
    }
    assert_eq!(volume_curve(&e, t), []);
}

/// A host shows a trim only where `automation.trim` writes the lane it names.
#[test]
fn only_a_lane_the_trim_writes_is_trimmable() {
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
    let gain = soundcraft_dsp::plugin_info("gain").unwrap().params[0].id;
    let lanes = [
        ("volume".to_string(), true),
        (format!("plugin:a:{gain}"), true),
        ("plugin:a:gone".to_string(), false),
        ("plugin:instrument:cutoff".to_string(), false),
        ("mute".to_string(), false),
    ];
    for (name, takes) in lanes {
        let param = soundcraft_model::parse_auto_param(&name).unwrap();
        assert_eq!(super::trimmable(&e, t, &param), takes, "{name}");
        assert_eq!(e.execute("automation.trim", &json!({"track": t.0, "param": name, "delta": 1.0})).is_ok(), takes, "{name}");
    }
}

/// Issue 871: a track named in the command, but outside the edit selection, lost only the points
/// inside the selection. The one left at its end then set the level of the whole track.
#[test]
fn automation_clear_applies_the_edit_selection_only_to_its_own_tracks() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "audio", "name": "Tone"})).unwrap();
    e.execute("track.new", &json!({"kind": "master"})).unwrap();
    e.execute("edit.select", &json!({"tracks": ["Tone"], "start": 0, "end": 96_000})).unwrap();
    let set = |e: &mut Engine| {
        for track in ["Tone", "Master 1"] {
            for (at, value) in [(0, -80.0), (24_000, 0.0), (72_000, 0.0), (96_000, -80.0)] {
                e.execute("automation.set_point", &json!({"track": track, "param": "volume", "at": at, "value": value})).unwrap();
            }
        }
    };
    let mut clear = |params: serde_json::Value| {
        set(&mut e);
        e.execute("automation.clear", &params).unwrap()["removed"].as_u64().unwrap()
    };
    assert_eq!(clear(json!({"track": "Master 1"})), 4, "the selection isn't on the master");
    assert_eq!(clear(json!({"track": "Tone"})), 3, "the selection is on this track, and ends before its last point");
    assert_eq!(clear(json!({"tracks": ["Tone", "Master 1"]})), 7);
    assert_eq!(clear(json!({"track": "Master 1", "start": 0, "end": 48_000})), 2, "a range that is given holds on any track");
    assert_eq!(clear(json!({"track": "Master 1", "end": 48_000})), 2);
}

/// Issue 1981: an inactive plugin keeps everything it holds, its bypass state too.
#[test]
fn insert_active_flips_or_sets_one_plugin_and_keeps_the_rest_of_it() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "audio", "name": "Vox"})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.insert", &json!({"track": "Vox", "slot": 1, "plugin": "gain", "params": {"gain": -20.0}})).unwrap();
    e.execute("mix.insert_bypass", &json!({"track": "Vox", "slot": 1, "value": true})).unwrap();
    let held = |e: &Engine| e.session().tracks[0].mixer.inserts[1].clone().unwrap();
    let before = held(&e);
    let done = e.execute("mix.insert_active", &json!({"track": "Vox", "slot": "b"})).unwrap();
    assert_eq!(done, json!({"track": t.0, "slot": 1, "active": false}));
    assert_eq!(held(&e), soundcraft_model::Insert { active: false, ..before.clone() });
    e.execute("mix.insert_active", &json!({"track": "Vox", "slot": 1, "value": false})).unwrap();
    assert!(!held(&e).active, "set to what it is, it stays");
    e.execute("mix.insert_active", &json!({"track": "Vox", "slot": 1})).unwrap();
    assert_eq!(held(&e), before);
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(!held(&e).active);
    for bad in [json!({"track": "Vox", "slot": 0}), json!({"track": "Vox"}), json!({"track": "Vox", "slot": 1, "value": "no"})] {
        assert!(e.execute("mix.insert_active", &bad).is_err(), "{bad}");
    }
    // Several tracks are refused rather than all but one left out unsaid.
    e.execute("track.new", &json!({"kind": "audio", "name": "Bass"})).unwrap();
    for tracks in [json!({"tracks": ["Vox", "Bass"]}), json!({"tracks": "all"}), json!({"track": "Bass", "tracks": ["Vox"]})] {
        let mut p = tracks.clone();
        (p["slot"], p["value"]) = (json!(1), json!(true));
        assert!(e.execute("mix.insert_active", &p).is_err(), "{tracks}");
    }
    assert!(!held(&e).active);
    e.execute("mix.insert_active", &json!({"tracks": ["Vox"], "slot": 1, "value": true})).unwrap();
}

#[test]
fn a_linked_delay_moves_both_sides_and_unlinks_without_a_change() {
    let mut e = Engine::new(Session::default());
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Delay"));
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "mod_delay"})).unwrap();
    // As an old song has it: only the settings there were.
    let ins = e.session_mut().track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap();
    ins.params = [("time".to_string(), 400.0)].into();
    let value = |e: &Engine, id: &str| e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.get(id).copied();
    let r = e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": {"feedback": 60}})).unwrap();
    assert_eq!((r["set"].as_u64(), value(&e, "right_feedback")), (Some(1), Some(60.0)));
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "link", "value": "Off"})).unwrap();
    assert_eq!((value(&e, "right_time"), value(&e, "right_feedback")), (Some(400.0), Some(60.0)));
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "right_time", "value": 100})).unwrap();
    assert_eq!((value(&e, "time"), value(&e, "right_time")), (Some(400.0), Some(100.0)));
    e.execute("edit.undo", &json!({})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!((value(&e, "link"), value(&e, "right_time")), (None, None), "one step for both sides");
}

#[test]
fn a_reverb_type_or_size_brings_its_starting_knobs_in_one_undo_step() {
    let mut e = Engine::new(Session::default());
    let t = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let held = |e: &Engine| e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params.clone();
    let set = |e: &mut Engine, params: Value| e.execute("mix.insert_params", &json!({"track": t.0, "slot": 0, "params": params})).unwrap();
    let plugin = |params: Value| json!({"track": t.0, "slot": 0, "plugin": "reverb", "params": params});
    let brought = ["decay", "pre_delay", "damping", "lpf"];

    // Back at the type and size a new Reverb has, its knobs are the ones it was added with.
    e.execute("mix.insert", &plugin(json!({}))).unwrap();
    let new = held(&e);
    set(&mut e, json!({"type": "Church"}));
    let church = held(&e);
    assert!(brought.iter().all(|id| church[*id] != new[*id]), "{church:?}");
    set(&mut e, json!({"type": "Hall"}));
    assert_eq!(held(&e), new);

    // The knobs dialed in come back with one Undo, and the others never move.
    let mine =
        json!({"decay": 9, "pre_delay": 33, "damping": 3000, "lpf": 4000, "input_gain": -3, "diffusion": 20, "low_cut": 90, "width": 40, "mix": 60});
    set(&mut e, mine);
    let dialed = held(&e);
    for (param, value) in [("type", "Plate"), ("size", "Large")] {
        e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": param, "value": value})).unwrap();
        let now = held(&e);
        assert!(now.iter().all(|(id, v)| id == param || (dialed[id] == *v) != brought.contains(&id.as_str())), "{param}: {now:?}");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(held(&e), dialed, "{param}");
    }

    // The same type again changes nothing, and neither does opening the song.
    set(&mut e, json!({"type": "Hall", "size": "Medium"}));
    assert_eq!(held(&e), dialed);
    let reopened = Session::from_json(&e.session().to_json().unwrap()).unwrap();
    assert_eq!(reopened.track(t).unwrap().mixer.inserts[0].as_ref().unwrap().params, dialed);

    // Values given with the type win over its own, as in a preset or a new insert.
    set(&mut e, json!({"type": "Ambient", "decay": 5}));
    assert_eq!((held(&e)["decay"], held(&e)["lpf"] != dialed["lpf"]), (5.0, true));
    e.execute("mix.insert", &plugin(json!({"type": "Church", "lpf": 9000}))).unwrap();
    assert_eq!((held(&e)["decay"], held(&e)["lpf"]), (church["decay"], 9000.0));
}

#[test]
fn a_linked_delay_is_inserted_with_both_sides_alike() {
    let mut e = Engine::new(Session::default());
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Delay"));
    let mut times = |params: Value| {
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "mod_delay", "params": params})).unwrap();
        let ins = e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap();
        (ins.params["time"], ins.params["right_time"])
    };
    assert_eq!(times(json!({"time": 500})), (500.0, 500.0));
    assert_eq!(times(json!({"right_time": 500})), (500.0, 500.0));
    assert_eq!(times(json!({"time": 500, "link": 0})), (500.0, 500.0));
    assert_eq!(times(json!({"time": 500, "right_time": 100, "link": 0})), (500.0, 100.0));
}

#[test]
fn a_grouped_delay_keeps_its_own_right_side_unless_it_is_linked_itself() {
    let mut e = Engine::new(Session::default());
    let tracks = [0, 1].map(|_| e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, None));
    for (t, params) in tracks.iter().zip([json!({}), json!({"link": 0, "right_time": 100})]) {
        e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "mod_delay", "params": params})).unwrap();
    }
    e.execute("track.group", &json!({"tracks": [tracks[0].0, tracks[1].0], "attributes": ["insert_a_controls"]})).unwrap();
    e.execute("mix.insert_param", &json!({"track": tracks[0].0, "slot": 0, "param": "time", "value": 500})).unwrap();
    let times = tracks.map(|t| {
        let ins = e.session().track(t).unwrap().mixer.inserts[0].as_ref().unwrap();
        (ins.params["time"], ins.params["right_time"])
    });
    assert_eq!(times, [(500.0, 500.0), (500.0, 100.0)]);
}

#[test]
fn opening_a_legacy_mod_delay_fills_in_missing_right_settings() {
    let legacy_session = || {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Delay"));
        let mut ins = soundcraft_model::Insert::new("mod_delay");
        ins.params = [("time".to_string(), 400.0)].into();
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        // An insert that already stores `link` is not a pre-PR insert and is left alone.
        let mut unlinked = soundcraft_model::Insert::new("mod_delay");
        unlinked.params = [("time".to_string(), 400.0), ("link".to_string(), 0.0)].into();
        s.track_mut(t).unwrap().mixer.inserts[1] = Some(unlinked);
        // A missing right id is filled while an existing right id is preserved.
        let mut partial = soundcraft_model::Insert::new("mod_delay");
        partial.params = [("time".to_string(), 400.0), ("feedback".to_string(), 55.0), ("right_time".to_string(), 125.0)].into();
        s.track_mut(t).unwrap().mixer.inserts[2] = Some(partial);
        (s, t)
    };
    let check = |e: &Engine, t: TrackId| {
        let val = |slot: usize, id: &str| e.session().track(t).unwrap().mixer.inserts[slot].as_ref().unwrap().params.get(id).copied();
        assert_eq!((val(0, "time"), val(0, "right_time"), val(0, "link")), (Some(400.0), Some(400.0), None));
        assert_eq!((val(1, "time"), val(1, "right_time"), val(1, "link")), (Some(400.0), None, Some(0.0)));
        assert_eq!((val(2, "right_time"), val(2, "right_feedback")), (Some(125.0), Some(55.0)));
    };
    // Engine::new
    let (s, t) = legacy_session();
    let mut e = Engine::new(s);
    check(&e, t);
    // Engine::replace_session
    let (s2, t2) = legacy_session();
    e.replace_session(s2);
    check(&e, t2);
    // file.import_session_data
    let (donor, _) = legacy_session();
    let dir = std::env::temp_dir().join(format!("soundcraft-legacy-mod-delay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("donor.json");
    std::fs::write(&path, serde_json::to_string(&donor).unwrap()).unwrap();
    let mut target = Engine::new(Session::default());
    target.execute("file.import_session_data", &json!({"path": path.to_string_lossy()})).unwrap();
    let imported = target.session().track_by_name("Delay").unwrap().id;
    check(&target, imported);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A new EQ 1-Band has the newer filters. One from a session saved before them has no `shape`, and keeps the sound it had.
#[test]
fn a_new_eq_1_band_has_the_analog_filters_and_an_older_sessions_keeps_its_own() {
    let mut e = Engine::default();
    let t = e.execute("track.new", &json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("mix.insert", &json!({"track": t, "slot": 0, "plugin": "eq_1band", "params": {"type": "Low Pass", "freq": 12000.0}})).unwrap();
    let shape = |e: &Engine| {
        let ins = e.session().track(soundcraft_model::TrackId(t)).unwrap().mixer.inserts[0].clone().unwrap();
        let curve = |params: &[(&str, f32)]| soundcraft_dsp::eq1_response(params, &[19_000.0], 48_000.0)[0];
        curve(&ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect::<Vec<_>>())
    };
    let new = shape(&e);
    let ins = e.session_mut().track_mut(soundcraft_model::TrackId(t)).unwrap().mixer.inserts[0].as_mut().unwrap();
    ins.params.remove("shape");
    ins.params.remove("slope");
    assert!(shape(&e) < new - 3.0, "squeezed: {} against {new}", shape(&e));
}
