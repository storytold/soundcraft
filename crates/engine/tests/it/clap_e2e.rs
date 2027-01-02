//! A hosted CLAP plugin through the whole stack: `mix.insert` / `mix.insert_param` accept a
//! `clap:` id and the mix engine renders through it. Uses the test plugin built from
//! `crates/clap-host/tests/fixture` (a gain whose param "7" is linear gain).

use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{AutoParam, AutomationLane, ChannelFormat, Clip, Insert, SourceAudio, SourceId, TrackKind};
use soundcraft_time::Range;
use std::path::Path;
use std::sync::Arc;

#[path = "../../../clap-host/tests/common/install.rs"]
mod install;

pub(crate) fn install_fixture() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(install_fixture_now);
}

fn install_fixture_now() {
    // The scans read only the fixture folder, never the machine's installed plugins.
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../clap-host/tests/fixture/Cargo.toml");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("clap-fixture-target");
    let lib = if cfg!(target_os = "macos") {
        "libclap_fixture.dylib"
    } else if cfg!(windows) {
        "clap_fixture.dll"
    } else {
        "libclap_fixture.so"
    };
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-clap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    install::build_and_copy(&manifest, &target, lib, &dir.join("Fixture.clap"), &[]);
    // The plugins it exports are checked by id below (their count belongs to the clap-host tests).
    assert!(soundcraft_clap_host::add_search_dir(&dir) > 0);
}

#[test]
fn clap_insert_renders_through_the_mix() {
    install_fixture();
    let mut e = Engine::default();
    let list = e.execute("engine.clap_plugins", &json!({})).unwrap();
    assert!(list.as_array().unwrap().iter().any(|d| d["id"] == "clap:org.soundcraft.test.gain"));

    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(77), 0, 0, 4800));
    let dry = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000];
    assert!(dry.abs() > 0.01);

    let r = e.execute("mix.insert", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.gain", "params": {"7": 2.0}})).unwrap();
    assert_eq!(r["plugin"], "clap:org.soundcraft.test.gain");
    let wet = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000];
    assert!((wet - 2.0 * dry).abs() < 1e-4, "dry {dry} wet {wet}");

    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "7", "value": 0.5})).unwrap();
    let half = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000];
    assert!((half - 0.5 * dry).abs() < 1e-4, "dry {dry} half {half}");
    // The parameter's name resolves to its id. The session stores "7", not "Gain".
    let by_name = e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "Gain", "value": 1.0})).unwrap();
    assert_eq!(by_name["id"], "7");
    let stored = e.session().track(t).and_then(|tr| tr.mixer.inserts[0].as_ref()).and_then(|ins| ins.params.get("7").copied());
    assert_eq!(stored, Some(1.0));
    assert!(e.session().track(t).and_then(|tr| tr.mixer.inserts[0].as_ref()).is_some_and(|ins| !ins.params.contains_key("Gain")));
    let unity = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000];
    assert!((unity - dry).abs() < 1e-4, "dry {dry} unity {unity}");
}

/// The plugin gets the values inside the block at their own samples, so its sound doesn't depend on
/// the block size, and a jump in the lane is heard where it is drawn.
#[test]
fn a_clap_plugin_follows_its_lane_inside_the_block() {
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(77), 0, 0, 4800));
    e.execute("mix.insert", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    for (at, value) in [(500, 0.5), (2_500, 1.5), (3_333, 1.5), (3_334, 0.5)] {
        e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:7", "at": at, "value": value})).unwrap();
    }
    let render = |block| soundcraft_mix::render_range(e.session(), Range::new(0, 4800), block).swap_remove(0);
    let whole = render(1024);
    assert!(whole[600..2_500].windows(65).step_by(64).all(|w| w[64] > w[0]), "it rises all along the ramp");
    // The fixture reports three samples of latency but doesn't delay its sound, so it comes out early.
    assert!(whole[3_330] > 2.0 * whole[3_331], "{} then {}", whole[3_330], whole[3_331]);
    for block in [64, 333] {
        assert!(render(block).iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-6), "block {block}");
    }
    // Behind a plugin that makes the sound late, the values go to the same sound.
    let tr = e.session_mut().track_mut(t).unwrap();
    let mut delay = Insert::new("compressor");
    delay.params.extend([("ratio".into(), 1.0), ("lookahead".into(), 100.0 / 48.0)]);
    tr.mixer.inserts.swap(0, 1);
    tr.mixer.inserts[0] = Some(delay);
    tr.automation[0].param = AutoParam::Plugin { slot: 1, param: "7".into() };
    for block in [64, 1024] {
        let late = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), block).swap_remove(0);
        assert!(late.iter().zip(&whole).take(4_700).all(|(a, b)| (a - b).abs() < 1e-4), "late, block {block}");
    }
}

#[test]
fn non_automatable_clap_params_are_not_automation_targets() {
    install_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("mix.insert", &json!({"track": t.0, "plugin": gain})).unwrap();

    e.execute("track.view", &json!({"track": t.0, "view": "plugin:a:7"})).unwrap();
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:7", "at": 0, "value": 1.5})).unwrap();
    assert_eq!(e.session().track(t).unwrap().view, "plugin:a:7");
    assert!(e.session().track(t).unwrap().lane(&AutoParam::Plugin { slot: 0, param: "7".into() }).is_some());

    let err = e.execute("track.view", &json!({"track": t.0, "view": "plugin:a:3"})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");
    let err = e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:3", "at": 0, "value": 1.0})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");
    let err = e.execute("automation.write_range", &json!({"track": t.0, "param": "plugin:a:3", "start": 0, "end": 100, "value": 1.0})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");

    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.view, "plugin:a:7");
    assert!(tr.lane(&AutoParam::Plugin { slot: 0, param: "3".into() }).is_none());
}

#[test]
fn non_automatable_clap_params_are_not_written_by_the_other_lane_commands() {
    install_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut e = Engine::default();
    let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    e.execute("mix.insert", &json!({"track": t.0, "plugin": gain})).unwrap();
    e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 100, "value": -6.0})).unwrap();
    e.execute("edit.copy_all_automation", &json!({"tracks": [t.0], "start": 0, "end": 1000})).unwrap();
    let mode = AutoParam::Plugin { slot: 0, param: "3".into() };

    // A forced parameter the plugin doesn't allow automating is refused; an automatable one is not.
    let err = e.execute("edit.paste_to_current_automation", &json!({"tracks": [t.0], "at": 2000, "param": "plugin:a:3"})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");
    assert!(e.session().track(t).unwrap().lane(&mode).is_none());
    e.execute("edit.paste_to_current_automation", &json!({"tracks": [t.0], "at": 2000, "param": "plugin:a:7"})).unwrap();
    assert!(!e.session().track(t).unwrap().lane(&AutoParam::Plugin { slot: 0, param: "7".into() }).unwrap().points.is_empty());

    // The track's own view (here left on a parameter by an earlier state) is checked the same way.
    e.session_mut().track_mut(t).unwrap().view = "plugin:a:3".into();
    let err = e.execute("edit.paste_to_current_automation", &json!({"tracks": [t.0], "at": 2000})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");
    e.execute("edit.select", &json!({"tracks": [t.0], "start": 0, "end": 500})).unwrap();
    let err = e.execute("automation.write_to_current", &json!({"tracks": [t.0]})).unwrap_err();
    assert!(err.to_string().contains("not automatable"), "{err}");
    assert!(e.session().track(t).unwrap().lane(&mode).is_none());
}

/// Two audio tracks with Automation Follows Edit on. The first has a clip from 0 to 1000 and automation for the parameters
/// 3 and 7 of a plugin in slot A that isn't there; the second holds the fixture, which automates 7 (Gain) but not 3 (Mode).
fn a_clip_with_plugin_automation_beside_the_fixture() -> (Engine, [soundcraft_model::TrackId; 2], soundcraft_model::ClipId) {
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let [from, to] = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
    let clip = s.new_clip_id();
    s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(77), 0, 0, 1000));
    e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
    e.execute("mix.insert", &json!({"track": to.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    for param in ["plugin:a:3", "plugin:a:7"] {
        e.execute("automation.set_point", &json!({"track": from.0, "param": param, "at": 500, "value": 1.0})).unwrap();
    }
    (e, [from, to], clip)
}

/// How many breakpoints the parameters 3 and 7 of the plugin in `slot` have.
fn mode_and_gain_points(e: &Engine, track: soundcraft_model::TrackId, slot: u8) -> [Option<usize>; 2] {
    ["3", "7"].map(|id| e.session().track(track).unwrap().lane(&AutoParam::Plugin { slot, param: id.into() }).map(|l| l.points.len()))
}

/// Gain has points on `track` and Mode has none. How many depends on the edit: outside Shuffle a curve also gets its edges.
fn assert_only_gain_came_along(e: &Engine, track: soundcraft_model::TrackId, slot: u8, what: &str) {
    let [mode, gain] = mode_and_gain_points(e, track, slot);
    assert!(mode.is_none() && gain > Some(0), "{what}: {mode:?}, {gain:?}");
}

#[test]
fn a_paste_leaves_out_automation_of_a_parameter_the_plugin_there_does_not_automate() {
    let (mut e, [from, to], _) = a_clip_with_plugin_automation_beside_the_fixture();
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 1000})).unwrap();
    let r = e.execute("edit.paste", &json!({"tracks": [to.0], "at": 2000})).unwrap();
    assert_only_gain_came_along(&e, to, 0, "paste");
    assert_eq!(r, json!({"pasted": 1, "skipped_lanes": 1}));
}

/// A lane with breakpoints only away from the clip has nothing of the clip's to leave out, in a move or a paste.
#[test]
fn a_lane_with_no_breakpoint_under_the_clip_is_not_reported_as_left_out() {
    let (mut e, [from, to], _) = a_clip_with_plugin_automation_beside_the_fixture();
    let s = e.session_mut();
    let later = s.new_clip_id();
    s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(later, "dc", SourceId(77), 0, 2000, 1000));
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 2000, "end": 3000})).unwrap();
    let r = e.execute("edit.paste", &json!({"tracks": [to.0], "at": 5000})).unwrap();
    assert_eq!(r, json!({"pasted": 1, "skipped_lanes": 0}));
    let r = e.execute("edit.move_clips", &json!({"clips": [later.0], "track": to.0, "by": 0})).unwrap();
    assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(1), &json!(0)));
    // What the plugin can't take stays on the track the clip left.
    assert_eq!(mode_and_gain_points(&e, from, 0)[0], Some(1));
}

/// The fixture's own instrument automates all it has, so the gain stands in for one here.
#[test]
fn a_paste_leaves_out_automation_of_a_parameter_the_instrument_there_does_not_automate() {
    let (mut e, [from, to], _) = a_clip_with_plugin_automation_beside_the_fixture();
    let s = e.session_mut();
    s.track_mut(to).unwrap().instrument = s.track_mut(to).unwrap().mixer.inserts[0].take();
    for lane in &mut s.track_mut(from).unwrap().automation {
        let AutoParam::Plugin { slot, .. } = &mut lane.param else { continue };
        *slot = soundcraft_model::INSTRUMENT_AUTO_SLOT;
    }
    e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": 1000})).unwrap();
    let r = e.execute("edit.paste", &json!({"tracks": [to.0], "at": 2000})).unwrap();
    assert_only_gain_came_along(&e, to, soundcraft_model::INSTRUMENT_AUTO_SLOT, "paste");
    assert_eq!(r["skipped_lanes"], 1);
}

#[test]
fn clips_moved_to_another_track_bring_no_automation_of_a_parameter_the_plugin_there_does_not_automate() {
    for (mode, copy) in [("slip", true), ("slip", false), ("shuffle", true), ("shuffle", false)] {
        let (mut e, [_, to], clip) = a_clip_with_plugin_automation_beside_the_fixture();
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        let r = e.execute("edit.move_clips", &json!({"clips": [clip.0], "track": to.0, "by": 0, "copy": copy})).unwrap();
        assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(1), &json!(1)), "{mode}, copy: {copy}");
        assert_only_gain_came_along(&e, to, 0, &format!("{mode}, copy: {copy}"));
    }
}

/// A refused parameter stays on the old track. Clips that close up keep the level of both parameters.
#[test]
fn a_clip_shuffled_to_another_track_leaves_behind_what_the_plugin_there_does_not_automate() {
    for closes in [false, true] {
        let (mut e, [from, to], clip) = a_clip_with_plugin_automation_beside_the_fixture();
        if closes {
            let s = e.session_mut();
            let next = s.new_clip_id();
            s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(next, "dc", SourceId(77), 0, 1000, 1000));
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let r = e.execute("edit.move_clips", &json!({"clips": [clip.0], "track": to.0, "by": 0})).unwrap();
        assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(1), &json!(1)), "closes up: {closes}");
        assert_eq!(mode_and_gain_points(&e, to, 0), [None, Some(1)], "closes up: {closes}");
        assert_eq!(mode_and_gain_points(&e, from, 0), [Some(1), Some(usize::from(closes))], "closes up: {closes}");
        let source = e.session().track(from).unwrap();
        for (id, at) in [("3", if closes { Some(0) } else { Some(500) }), ("7", closes.then_some(0))] {
            let lane = source.lane(&AutoParam::Plugin { slot: 0, param: id.into() }).unwrap();
            assert_eq!(lane.points.first().map(|p| (p.at, p.value)), at.map(|at| (at, 1.0)), "parameter {id}, closes up: {closes}");
        }
    }
}

/// Move to Track Below, in every Edit mode: the clip keeps its time, what the plugin there can't take stays behind.
#[test]
fn a_clip_moved_to_the_track_below_leaves_behind_what_the_plugin_there_does_not_automate() {
    for mode in ["slip", "grid", "shuffle"] {
        let (mut e, [from, to], clip) = a_clip_with_plugin_automation_beside_the_fixture();
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        let r = e.execute("edit.move_clips_down", &json!({"clips": [clip.0]})).unwrap();
        assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(1), &json!(1)), "{mode}");
        assert_only_gain_came_along(&e, to, 0, mode);
        assert_eq!(mode_and_gain_points(&e, from, 0)[0], Some(1), "{mode}");
    }
}

/// Two clips move down a row at once, so the middle track is left by one and reached by the other. What the bottom track
/// can't take stays on the middle one, unless the clip that lands there brings a curve for the same parameter.
#[test]
fn a_track_that_is_left_and_reached_at_once_keeps_what_its_clip_could_not_take_along() {
    for (brings, left) in [(false, (250, 0.0)), (true, (500, 1.0))] {
        let (mut e, [top, middle], upper) = a_clip_with_plugin_automation_beside_the_fixture();
        let s = e.session_mut();
        let bottom = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(bottom).unwrap().mixer.inserts = std::mem::take(&mut s.track_mut(middle).unwrap().mixer.inserts);
        let lower = s.new_clip_id();
        s.track_mut(middle).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(lower, "dc", SourceId(77), 0, 0, 1000));
        e.execute("automation.set_point", &json!({"track": middle.0, "param": "plugin:a:3", "at": 250, "value": 0.0})).unwrap();
        let mode = AutoParam::Plugin { slot: 0, param: "3".into() };
        if !brings {
            e.session_mut().track_mut(top).unwrap().automation.retain(|l| l.param != mode);
        }
        let r = e.execute("edit.move_clips_down", &json!({"clips": [upper.0, lower.0]})).unwrap();
        assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(2), &json!(1)), "brings: {brings}");
        let points = &e.session().track(middle).unwrap().lane(&mode).unwrap().points;
        let under: Vec<_> = points.iter().map(|p| (p.at, p.value)).filter(|(at, _)| *at < 1000).collect();
        assert!(under.contains(&left) && under.iter().all(|(_, value)| *value == left.1), "brings: {brings}: {under:?}");
        assert_eq!(mode_and_gain_points(&e, bottom, 0)[0], None, "brings: {brings}");
    }
}

/// While a plugin is switched off nobody knows where its settings stand, so there is no value to go back to around the
/// clip: an empty lane stays empty. A lane that has points gives its own.
#[test]
fn a_switched_off_plugin_gets_automation_from_another_track_only_where_it_has_some() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold};
    // Holds are for the whole process: a plugin no other test here uses.
    hold(&[Note { plugin: "Fixture Wide 49 ports".into(), format: "CLAP".into(), action: Action::SetUp }]);
    for (how, params) in [
        ("edit.paste", json!({"at": 2000})),
        ("edit.paste", json!({"at": 2000, "copied_with": "edit.copy_all_automation"})),
        ("edit.move_clips", json!({"by": 0})),
        ("edit.move_clips", json!({"by": 0, "copy": true})),
        ("edit.move_clips_down", json!({})),
    ] {
        for mode in ["slip", "shuffle"] {
            let what = format!("{how} {params} {mode}");
            let (mut e, [from, to], clip) = a_clip_with_plugin_automation_beside_the_fixture();
            let slot = &mut e.session_mut().track_mut(to).unwrap().mixer.inserts[0];
            *slot = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.wide49ports"));
            let mut lane = AutomationLane::new(AutoParam::Plugin { slot: 0, param: "7".into() });
            lane.set_point(9000, 0.25);
            e.session_mut().track_mut(to).unwrap().automation.push(lane);
            e.execute("edit.mode", &json!({"mode": mode})).unwrap();
            let mut params = params.clone();
            if how == "edit.paste" {
                let copy = params.as_object_mut().unwrap().remove("copied_with");
                let copy = copy.as_ref().and_then(|c| c.as_str()).unwrap_or("edit.copy");
                e.execute(copy, &json!({"tracks": [from.0], "start": 0, "end": 1000})).unwrap();
                params["tracks"] = json!([to.0]);
            } else {
                params["clips"] = json!([clip.0]);
                params["track"] = json!(to.0);
            }
            let r = e.execute(how, &params).unwrap();
            assert_eq!(r["skipped_lanes"], 1, "{what}");
            let [mode, gain] = mode_and_gain_points(&e, to, 0);
            assert!(mode.unwrap_or(0) == 0 && gain > Some(1), "{what}: {mode:?}, {gain:?}");
            assert!(e.session().find_clip(clip).is_some(), "{what}");
            let lane = e.session().track(to).unwrap().lane(&AutoParam::Plugin { slot: 0, param: "7".into() }).unwrap();
            assert!(lane.points.iter().all(|p| p.value == 1.0 || p.value == 0.25), "{what}: {:?}", lane.points);
        }
    }
}

/// Clips of two tracks go one track down each. What a clip brings must not be lost because the track it goes to gave its
/// own automation away in the same move.
#[test]
fn two_clips_shuffled_down_together_lose_no_automation_to_a_switched_off_plugin() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold};
    // Holds are for the whole process: a plugin no other test here uses.
    hold(&[Note { plugin: "Fixture Wide 49 ports".into(), format: "CLAP".into(), action: Action::SetUp }]);
    let (mut e, [_, to], clip) = a_clip_with_plugin_automation_beside_the_fixture();
    let gain = AutoParam::Plugin { slot: 0, param: "7".into() };
    let s = e.session_mut();
    s.edit.automation_follows_edit = true;
    let last = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Last"));
    let second = s.new_clip_id();
    let t = s.track_mut(to).unwrap();
    t.mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.wide49ports"));
    t.playlist_mut().unwrap().clips = vec![Clip::audio(second, "dc", SourceId(77), 0, 0, 1000)];
    t.automation.clear();
    t.lane_mut(&gain).set_point(500, 0.25);
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    let r = e.execute("edit.move_clips", &json!({"clips": [clip.0, second.0], "track": to.0, "by": 0})).unwrap();
    assert_eq!(r["moved"], 2);
    let values = |e: &Engine| {
        let lanes = e.session().tracks.iter().filter_map(|t| t.lane(&gain));
        lanes.flat_map(|l| l.points.iter().map(|p| p.value)).collect::<Vec<_>>()
    };
    let kept = values(&e);
    assert!(kept.contains(&1.0) && kept.contains(&0.25), "{kept:?}: {r}");
    assert!(e.session().track(last).unwrap().lane(&gain).is_some_and(|l| l.points.iter().any(|p| p.value == 0.25)));
}

/// A bounce, stems and a commit without a plugin that is switched off say so in their `warning`, as they do for one that
/// could not be loaded.
#[test]
fn a_render_without_a_switched_off_plugin_warns() {
    use soundcraft_dsp::plugin_activity::{Action, Note, hold};
    install_fixture();
    // Holds are for the whole process: a plugin no other test here uses.
    hold(&[Note { plugin: "Fixture Reporter".into(), format: "CLAP".into(), action: Action::SetUp }]);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("left-out-warning-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(77), 0, 0, 4800));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("clap:org.soundcraft.test.reporter"));
    for (command, params) in [
        ("file.bounce_mix", json!({"path": dir.join("Mix.wav"), "end": 4800})),
        ("file.bounce_stems", json!({"dir": dir, "end": 4800})),
        ("track.commit", json!({"tracks": [t.0]})),
    ] {
        let r = e.execute(command, &params).unwrap();
        assert_eq!(r["left_out"], json!(["Fixture Reporter"]), "{command}: {r}");
        assert!(r["warning"].as_str().is_some_and(|w| w.contains("Fixture Reporter, switched off after a crash")), "{command}: {r}");
        assert!(r.get("missing_plugins").is_none(), "{command}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Such automation can be there from before the plugin was, and it stays with the clip it is under.
#[test]
fn a_clip_shuffled_along_its_track_keeps_automation_of_a_parameter_the_plugin_there_does_not_automate() {
    let (mut e, [track, _], clip) = a_clip_with_plugin_automation_beside_the_fixture();
    let s = e.session_mut();
    let next = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(next, "dc", SourceId(77), 0, 1000, 1000));
    e.execute("mix.insert", &json!({"track": track.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    let r = e.execute("edit.move_clips", &json!({"clips": [clip.0], "by": 1000})).unwrap();
    assert_eq!((&r["moved"], &r["skipped_lanes"]), (&json!(1), &json!(0)));
    assert_eq!(e.session().find_clip(clip).unwrap().1.start, 1000);
    let track = e.session().track(track).unwrap();
    for id in ["3", "7"] {
        let points = &track.lane(&AutoParam::Plugin { slot: 0, param: id.into() }).unwrap().points;
        assert_eq!(points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(), [(0, 1.0), (1500, 1.0)], "parameter {id}");
    }
}

#[test]
fn a_refused_state_is_reported() {
    install_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let make = |state: Option<&[u8]>| soundcraft_mix::create_instance(gain, state, 48_000.0, 512, 2).unwrap();
    let saved = make(None).plugin.save_state().unwrap();
    assert!(!make(None).refused_state);
    assert!(!make(Some(&saved)).refused_state);
    assert!(make(Some(&[0xff; 16])).refused_state, "NaN gain");
}

#[test]
fn clap_state_is_captured_stored_and_restored_before_the_first_block() {
    install_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(78), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(78), 0, 0, 4800));
    e.execute("mix.insert", &json!({"track": t.0, "plugin": gain, "params": {"7": 2.0}})).unwrap();

    // A realtime-style engine: the instance is created "on the UI thread" from the specs and
    // adopted; its live state (gain 1.5, changed behind the session's back as a plugin GUI
    // would) is captured and stored on the insert.
    let mut eng = soundcraft_mix::MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let specs = soundcraft_mix::instance_specs(e.session());
    assert_eq!(specs.len(), 1);
    let mut p = soundcraft_mix::create_instance(&specs[0].id, None, 48_000.0, 512, specs[0].ch).unwrap().plugin;
    p.set_param("7", 1.5);
    let mut io = vec![vec![0.0f32; 64]];
    p.process(&mut io, 64);
    let mut reader = p.state_reader().unwrap();
    eng.adopt(vec![soundcraft_mix::PreparedInstance { track: t, slot: 0, id: gain.into(), ch: 1, plugin: p, values: None }]);
    eng.ensure_synced(e.session());
    let blob = reader.save_state().unwrap();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": soundcraft_model::b64::encode(&blob)})).unwrap();
    assert_eq!(eng.take_retired().len(), 0);

    // Offline render (synchronous creation): the state is restored before the first block.
    // With the gain absent from the session's params, the state's 1.5 is what plays.
    let gain_of = |s: &soundcraft_model::Session| soundcraft_mix::render_range(s, Range::new(0, 4800), 512)[0][2000];
    let mut s2 = e.session().clone();
    s2.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.remove("7");
    let restored = gain_of(&s2);
    let mut s3 = e.session().clone();
    let ins = s3.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap();
    ins.state = None;
    ins.params.insert("7".into(), 1.5);
    let reference = gain_of(&s3);
    assert!((restored - reference).abs() < 1e-5, "state {restored} vs param 1.5 {reference}");
    // Session params apply on top of the state.
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "7", "value": 0.5})).unwrap();
    let half = gain_of(e.session());
    assert!((half - reference / 3.0).abs() < 1e-5, "{half} vs {}", reference / 3.0);
}

/// #2681: a hosted plugin chosen as an insert or an instrument keeps its own initial state. The
/// session stores only the values the call gave, not the defaults the plugin reports, which a
/// plugin may report wrongly (all 0 silences it); a built-in plugin still gets its defaults.
#[test]
fn a_hosted_plugin_keeps_its_own_state_when_chosen() {
    install_fixture();
    let mut e = Engine::default();
    let fx = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    e.execute("mix.insert", &json!({"track": fx.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    e.execute("mix.insert", &json!({"track": fx.0, "plugin": "clap:org.soundcraft.test.gain", "params": {"7": 0.5}})).unwrap();
    e.execute("mix.insert", &json!({"track": fx.0, "plugin": "eq_1band"})).unwrap();
    let inserts = &e.session().track(fx).unwrap().mixer.inserts;
    let params = |slot: usize| inserts[slot].as_ref().unwrap().params.clone();
    assert!(params(0).is_empty(), "no reported defaults stored: {:?}", params(0));
    assert_eq!(params(1).keys().collect::<Vec<_>>(), ["7"], "only what was given");
    assert!(!params(2).is_empty(), "a built-in plugin still gets its defaults");

    let inst = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    e.execute("mix.instrument", &json!({"track": inst.0, "plugin": "clap:org.soundcraft.test.synth"})).unwrap();
    let ins = e.session().track(inst).unwrap().instrument.clone().unwrap();
    assert_eq!(ins.plugin, "clap:org.soundcraft.test.synth");
    assert!(ins.params.is_empty(), "{:?}", ins.params);
}

/// A lane on a hosted parameter the insert does not store is heard. The plugin's own gain is
/// not what plays, and an empty map does not silence the lane.
#[test]
fn a_lane_on_an_unstored_hosted_param_is_heard() {
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(79), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(79), 0, 0, 4800));
    let at = |s: &soundcraft_model::Session| soundcraft_mix::render_range(s, Range::new(0, 4800), 512)[0][2000];
    let dry = at(e.session());
    e.execute("mix.insert", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    let own = at(e.session());
    e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:7", "at": 0, "value": 0.5})).unwrap();
    let followed = at(e.session());
    assert!(dry.abs() > 0.01 && (own - dry).abs() < 1e-3, "own {own} dry {dry}");
    assert!((followed - 0.5 * dry).abs() < 1e-3, "followed {followed} dry {dry}");
    assert!((followed - own).abs() > dry.abs() * 0.2, "the lane was ignored: followed {followed} own {own}");
}

/// The late sample of one reused engine, past the fixture's latency, while the clip is DC.
fn live_tail(eng: &mut soundcraft_mix::MixEngine, session: &soundcraft_model::Session) -> f32 {
    let nch = soundcraft_mix::main_channels(session);
    let mut out = vec![vec![0.0f32; 512]; nch];
    let mut sample = 0.0;
    for block in 0..8 {
        eng.render(session, block * 512, 512, &mut out);
        sample = out[0][400];
    }
    sample
}

/// Undoing the first parameter edit is heard on the same live engine. A fresh bounce would load
/// the plugin again and hide a value the surviving instance kept.
#[test]
fn undoing_the_first_param_edit_is_heard_on_the_same_engine() {
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(80), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 8192]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(80), 0, 0, 8192));
    e.execute("mix.insert", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    let sr = e.session().sample_rate.as_f64() as f32;
    let mut eng = soundcraft_mix::MixEngine::new(sr, 512);
    let factory = live_tail(&mut eng, e.session());
    assert!(factory.abs() > 1e-3, "factory {factory}");
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "7", "value": 0.0})).unwrap();
    let silenced = live_tail(&mut eng, e.session());
    assert!(silenced.abs() < factory.abs() * 0.05, "silenced {silenced} factory {factory}");
    assert!(e.undo(), "the parameter edit is an undo step");
    let restored = live_tail(&mut eng, e.session());
    assert!((restored - factory).abs() < factory.abs() * 0.05, "restored {restored} factory {factory} silenced {silenced}");
    assert!((restored - silenced).abs() > factory.abs() * 0.5, "undo left the silenced value");
}

/// A song with a hosted effect and a hosted instrument sounds the same after it is saved and opened again, in either
/// format: the effect keeps the settings only the plugin knows (its saved state), the ones the session holds and its
/// automation, and the instrument is heard (and, for CLAP, keeps its Volume value).
#[test]
fn a_song_with_hosted_plugins_sounds_the_same_after_it_is_saved_and_opened() {
    use soundcraft_midi::{Note, Sequence};
    install_fixture();
    let _catalog = own_catalog();
    let vst3 = |name| format!("vst3:{}", crate::plugin_presets::class_of(name));
    for (format, gain, synth) in [
        ("CLAP", "clap:org.soundcraft.test.gain".to_string(), "clap:org.soundcraft.test.synth".to_string()),
        ("VST3", vst3("Fixture Gain"), vst3("Fixture Synth")),
    ] {
        const LEN: i64 = 9600;
        let mut e = Engine::default();
        let s = e.session_mut();
        let vox = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let noise: Vec<f32> = (0..LEN).map(|i| ((i * 7919) % 1000) as f32 / 4000.0 - 0.1).collect();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![noise.clone(), noise] };
        let source = soundcraft_engine::io::add_source(s, "noise", audio, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        s.track_mut(vox).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "noise", source, 0, 0, LEN));
        let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let mut seq = Sequence::default();
        seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 480 });
        let id = s.new_clip_id();
        s.track_mut(keys).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(id, "n", 0, LEN, seq));
        let sound = |e: &Engine| soundcraft_mix::render_range(e.session(), Range::new(0, LEN), 512);
        let without_instrument = sound(&e);
        e.execute("mix.instrument", &json!({"track": keys.0, "plugin": synth})).unwrap();
        let with_instrument = sound(&e);
        assert_ne!(with_instrument, without_instrument, "{format}: the instrument is heard");
        if format == "CLAP" {
            e.execute("mix.insert_params", &json!({"track": keys.0, "slot": "instrument", "params": {"12": 0.5}})).unwrap();
            let quieter = sound(&e);
            assert_ne!(quieter, with_instrument, "{format}: the instrument's value is heard");
        }
        for slot in 0..3 {
            e.execute("mix.insert", &json!({"track": vox.0, "slot": slot, "plugin": gain})).unwrap();
        }
        let plain = sound(&e);

        // Slot a: turned in the plugin's own window, so only its state has it. Slot b: a lane. Slot c: a value of the session.
        let mut live = soundcraft_mix::create_instance(&gain, None, 48_000.0, 512, 2).unwrap().plugin;
        assert!(live.set_param("7", 1.5));
        live.process(&mut [vec![0.0; 64], vec![0.0; 64]], 64);
        let state = live.save_state().unwrap();
        e.execute("mix.insert_state", &json!({"track": vox.0, "slot": 0, "state": soundcraft_model::b64::encode(&state)})).unwrap();
        e.session_mut().track_mut(vox).unwrap().mixer.inserts[0].as_mut().unwrap().params.clear();
        let turned = sound(&e);
        assert_ne!(turned, plain, "{format}: the state is heard");
        e.execute("automation.set_point", &json!({"track": vox.0, "param": "plugin:b:7", "at": 0, "value": 1.0})).unwrap();
        e.execute("automation.set_point", &json!({"track": vox.0, "param": "plugin:b:7", "at": LEN / 2, "value": 0.25})).unwrap();
        let automated = sound(&e);
        assert_ne!(automated, turned, "{format}: the automation is heard");
        e.execute("mix.insert_param", &json!({"track": vox.0, "slot": 2, "param": "7", "value": 0.4})).unwrap();
        let before = sound(&e);
        assert_ne!(before, automated, "{format}: the session's value is heard");

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.scraft");
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut opened = Engine::default();
        opened.execute("session.open", &json!({"path": path})).unwrap();
        assert!(sound(&opened) == before, "{format}: the opened song sounds the same, to the sample");
    }
}

/// A plugin that saves a setting another way than it takes it (the fixture's mode B) sounds the same
/// after the session is opened again: a stored value its state already holds is not sent on top.
/// One changed since is, and so is an automated one.
#[test]
fn values_a_saved_state_holds_are_not_sent_on_top_of_it() {
    install_fixture();
    let gain = "clap:org.soundcraft.test.gain";
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(81), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(81), 0, 0, 4800));
    let at = |s: &soundcraft_model::Session| soundcraft_mix::render_range(s, Range::new(0, 4800), 512)[0][2000];
    let dry = at(e.session());
    let near = |s: &soundcraft_model::Session, want: f32| {
        let got = at(s) / dry;
        assert!((got - want).abs() < 1e-3, "{got}, not {want}");
    };
    e.execute("mix.insert", &json!({"track": t.0, "plugin": gain, "params": {"7": 0.5, "3": 1.0}})).unwrap();
    near(e.session(), 0.5);

    // As the app does: a live instance plays, and its state is stored with what it said it had.
    let mut eng = soundcraft_mix::MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    let start = |eng: &mut soundcraft_mix::MixEngine, e: &Engine| {
        let spec = soundcraft_mix::instance_specs(e.session()).remove(0);
        let mut made = soundcraft_mix::create_spec_instance(&spec, e.session(), 48_000.0, 512).unwrap();
        let live = (made.plugin.state_reader().unwrap(), Arc::clone(&made.values));
        let (plugin, values) = (made.plugin, Some(made.values));
        eng.adopt(vec![soundcraft_mix::PreparedInstance { track: t, slot: 0, id: spec.id, ch: spec.ch, plugin, values }]);
        live
    };
    let store = |e: &mut Engine, live: &mut (Box<dyn soundcraft_dsp::PluginStateReader>, Arc<soundcraft_mix::LiveValues>)| {
        let values: serde_json::Map<_, _> = live.1.played().into_iter().map(|(id, v)| (id.to_string(), json!(v))).collect();
        let state = soundcraft_model::b64::encode(&live.0.save_state().unwrap());
        let generation = e.state_generation(t, 0);
        e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": state, "generation": generation, "values": values})).unwrap();
    };
    let edit = |e: &mut Engine, v: f32| e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "7", "value": v})).unwrap();
    let mut live = start(&mut eng, &e);
    live_tail(&mut eng, e.session());
    store(&mut e, &mut live);
    near(e.session(), 0.5);
    let path = std::env::temp_dir().join(format!("soundcraft-settled-{}.scraft", std::process::id()));
    std::fs::write(&path, e.session().to_json().unwrap()).unwrap();
    let reopened = soundcraft_model::Session::from_json(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(!reopened.edit.flags.is_empty());

    // The instance made from the state plays on alike, and storing its state again changes nothing.
    let mut live = start(&mut eng, &e);
    assert!((live_tail(&mut eng, e.session()) / dry - 0.5).abs() < 1e-3);
    store(&mut e, &mut live);
    near(e.session(), 0.5);

    // Another value changed while nothing plays brings nothing else back.
    e.execute("mix.insert_param", &json!({"track": t.0, "slot": 0, "param": "3", "value": 0.0})).unwrap();
    store(&mut e, &mut live);
    assert_eq!(soundcraft_mix::settled_values(e.session(), t, 0), [("7".to_string(), 0.5)]);
    assert!(e.undo());

    // Changed while nothing plays: the state read then lacks it, so it is sent on top.
    edit(&mut e, 0.75);
    store(&mut e, &mut live);
    near(e.session(), 1.5);
    // Undone, the values are again those the state holds.
    assert!(e.undo());
    near(e.session(), 0.5);

    // A lane is sent, whatever the state holds, and so is the stored value once it is gone.
    let mut automated = e.session().clone();
    let mut lane = soundcraft_model::AutomationLane::new(soundcraft_model::AutoParam::Plugin { slot: 0, param: "7".into() });
    lane.set_point(0, 0.5);
    automated.track_mut(t).unwrap().automation = vec![lane];
    near(&automated, 1.0);
}

/// Automation into a hosted plugin through the commands a user runs: a lane addressed by the
/// parameter's name drives the plugin at its breakpoint in any block size, and clearing the lane
/// gives the parameter back.
#[test]
fn a_lane_by_name_automates_a_hosted_insert() {
    install_fixture();
    const LEN: i64 = 9600;
    const HALF: i64 = LEN / 2;
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(78), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; LEN as usize]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(78), 0, 0, LEN));
    e.execute("mix.insert", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    let at = |s: &soundcraft_model::Session, block: usize, i: i64| soundcraft_mix::render_range(s, Range::new(0, LEN), block)[0][i as usize];
    let unity = at(e.session(), 512, HALF);
    assert!(unity.abs() > 0.01);

    // "Gain" resolves to the plugin's id "7"; values are the parameter's own units (linear gain).
    for (at_frame, value) in [(0, 0.5), (HALF - 1, 0.5), (HALF, 2.0)] {
        e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:a:Gain", "at": at_frame, "value": value})).unwrap();
    }
    let lanes: Vec<String> = e.session().track(t).unwrap().automation.iter().map(|l| soundcraft_model::auto_param_label(&l.param)).collect();
    assert_eq!(lanes.len(), 1, "one lane, whatever the key: {lanes:?}");

    for block in [64, 512, 1000] {
        let (low, high) = (at(e.session(), block, HALF / 2), at(e.session(), block, HALF + HALF / 2));
        assert!((low - 0.5 * unity).abs() < 1e-4, "block {block}: first half at 0.5: {low} vs {unity}");
        assert!((high - 2.0 * unity).abs() < 1e-4, "block {block}: second half at 2.0: {high} vs {unity}");
    }

    e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:a:Gain", "start": 0, "end": LEN})).unwrap();
    let after = at(e.session(), 512, HALF + HALF / 2);
    assert!((after - unity).abs() < 1e-4, "with the lane cleared the plugin is back at its own value: {after} vs {unity}");
}

/// The same through a hosted instrument: `mix.instrument` loads the CLAP synth, and a
/// `plugin:instrument:<name>` lane drives its Volume while a MIDI note plays.
#[test]
fn a_lane_by_name_automates_a_hosted_instrument() {
    use soundcraft_midi::{Note, Sequence};
    install_fixture();
    const LEN: i64 = 9600;
    const HALF: i64 = LEN / 2;
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
    let t = e.session().tracks[0].id;
    e.execute("mix.instrument", &json!({"track": t.0, "plugin": "clap:org.soundcraft.test.synth"})).unwrap();
    let mut seq = Sequence::default();
    seq.notes.push(Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 * 16 });
    let s = e.session_mut();
    let cid = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(cid, "n", 0, LEN, seq));
    let at = |s: &soundcraft_model::Session, block: usize, i: i64| soundcraft_mix::render_range(s, Range::new(0, LEN), block)[0][i as usize];
    let unity = at(e.session(), 512, HALF);
    assert!(unity.abs() > 0.01, "the note sounds through the hosted synth: {unity}");

    for (at_frame, value) in [(0, 0.5), (HALF - 1, 0.5), (HALF, 2.0)] {
        e.execute("automation.set_point", &json!({"track": t.0, "param": "plugin:instrument:Volume", "at": at_frame, "value": value})).unwrap();
    }
    for block in [64, 512, 1000] {
        let (low, high) = (at(e.session(), block, HALF / 2), at(e.session(), block, HALF + HALF / 2));
        assert!((low - 0.5 * unity).abs() < 1e-4, "block {block}: first half at 0.5: {low} vs {unity}");
        assert!((high - 2.0 * unity).abs() < 1e-4, "block {block}: second half at 2.0: {high} vs {unity}");
    }
    e.execute("automation.clear", &json!({"track": t.0, "param": "plugin:instrument:Volume", "start": 0, "end": LEN})).unwrap();
    let after = at(e.session(), 512, HALF + HALF / 2);
    assert!((after - unity).abs() < 1e-4, "with the lane cleared the synth is back at its own value: {after} vs {unity}");
}

/// Held by the tests here that empty the list of plugins, look in it without waiting for a scan, or set the saved
/// folders: the process shares them, and a scan of every file empties the list until it ends.
fn own_catalog() -> std::sync::MutexGuard<'static, ()> {
    static CATALOG: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // A test that failed holding it leaves nothing the next one needs.
    CATALOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn rescanning_one_plugin_of_a_format_switched_off_is_refused() {
    let _catalog = own_catalog();
    install_fixture();
    let dir = std::env::temp_dir().join(format!("sc-clap-off-rescan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    e.set_settings_dir(&dir);
    e.execute("plugins.set_format", &json!({"format": "clap", "on": false})).unwrap();
    let err = e.execute("plugins.scan", &json!({"plugin": "clap:org.soundcraft.test.gain"})).unwrap_err();
    assert!(err.to_string().contains("off"), "{err}");
    // A call whose roots leave the settings out still can't rescan it, and isn't told the switch it can't read.
    let elsewhere = std::env::temp_dir().join(format!("sc-clap-off-rescan-roots-{}", std::process::id()));
    std::fs::create_dir_all(&elsewhere).unwrap();
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[elsewhere.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
    let err =
        soundcraft_engine::file_access::confine(Some(&roots), || e.execute("plugins.scan", &json!({"plugin": "clap:org.soundcraft.test.gain"})))
            .unwrap_err()
            .to_string();
    assert!(!err.contains("off") && err.contains("isn't available"), "{err}");
    let _ = std::fs::remove_dir_all(&elsewhere);
    e.execute("plugins.set_format", &json!({"format": "clap", "on": true})).unwrap();
    let v = e.execute("plugins.scan", &json!({"plugin": "clap:org.soundcraft.test.gain"})).expect("with the format on it scans");
    assert!(v["scanned"].as_u64().unwrap_or(0) > 0 && v["failures"] == 0, "and reads the fixture: {v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder that is scanned holds `junk.clap` (no plugin), so a scan that walks it reports that file as a failure.
fn folder_with_junk(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-clap-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("junk.clap"), b"not a plugin").unwrap();
    dir
}

fn walked(dir: &Path) -> bool {
    soundcraft_clap_host::scan_failures().iter().any(|(p, _)| p.starts_with(dir))
}

/// Reading or setting marks never scans: a folder the settings name (saved by another window) is only read by the
/// next scan, so commands that promise not to load plugins don't.
#[test]
fn marks_and_settings_commands_never_scan_the_saved_folders() {
    let _catalog = own_catalog();
    install_fixture();
    soundcraft_clap_host::scan();
    let settings = std::env::temp_dir().join(format!("sc-clap-no-scan-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&settings);
    std::fs::create_dir_all(&settings).unwrap();
    let saved = folder_with_junk("no-scan");
    let mut other = Engine::default();
    other.set_settings_dir(&settings);
    other.execute("plugins.set_format", &json!({"format": "clap", "on": false})).unwrap();
    other.execute("plugins.add_folder", &json!({"format": "clap", "path": saved.display().to_string()})).unwrap();
    other.execute("plugins.set_format", &json!({"format": "clap", "on": true})).unwrap();
    let mut e = Engine::default();
    e.set_settings_dir(&settings);
    e.execute("plugins.settings", &json!({})).unwrap();
    e.execute("plugins.set_favorite", &json!({"plugin": "clap:org.soundcraft.test.gain", "value": true})).unwrap();
    assert!(!walked(&saved), "the saved folder isn't scanned by reading the marks");
    let _ = std::fs::remove_dir_all(&saved);
    let _ = std::fs::remove_dir_all(&settings);
}

/// Adding or removing a folder reads no plugin file, even with the format on and scanned: an added folder is read by
/// the next scan, and a removed one's plugins leave the list without one.
#[test]
fn folder_settings_read_no_plugin_file() {
    let _catalog = own_catalog();
    install_fixture();
    soundcraft_clap_host::scan();
    let settings = std::env::temp_dir().join(format!("sc-clap-folder-no-read-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&settings);
    std::fs::create_dir_all(&settings).unwrap();
    let (kept, dropped) = (folder_with_junk("folder-kept"), folder_with_junk("folder-dropped"));
    let mut e = Engine::default();
    e.set_settings_dir(&settings);
    for folder in [&kept, &dropped] {
        e.execute("plugins.add_folder", &json!({"format": "clap", "path": folder.display().to_string()})).unwrap();
    }
    let added = walked(&kept) || walked(&dropped);
    e.execute("plugins.remove_folder", &json!({"format": "clap", "path": dropped.display().to_string()})).unwrap();
    let removed = walked(&kept);
    let _ = std::fs::remove_dir_all(&kept);
    let _ = std::fs::remove_dir_all(&dropped);
    let _ = std::fs::remove_dir_all(&settings);
    assert!(!added, "adding a folder reads nothing");
    assert!(!removed, "removing one reads nothing in the others");
}

/// An agent's scan doesn't walk a saved folder outside its roots, though the settings it may read name it.
#[test]
fn an_agents_scan_skips_saved_folders_outside_its_roots() {
    let _catalog = own_catalog();
    install_fixture();
    soundcraft_clap_host::scan();
    let settings = std::env::temp_dir().join(format!("sc-clap-roots-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&settings);
    std::fs::create_dir_all(&settings).unwrap();
    let outside = folder_with_junk("outside-roots");
    let mut e = Engine::default();
    e.set_settings_dir(&settings);
    e.execute("plugins.set_format", &json!({"format": "clap", "on": false})).unwrap();
    e.execute("plugins.add_folder", &json!({"format": "clap", "path": outside.display().to_string()})).unwrap();
    e.execute("plugins.set_format", &json!({"format": "clap", "on": true})).unwrap();
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[settings.as_path()], &[settings.as_path()]).unwrap().unwrap();
    soundcraft_engine::file_access::confine(Some(&roots), || e.execute("plugins.scan", &json!({"mode": "all"}))).unwrap();
    assert!(!walked(&outside), "the folder outside the roots isn't walked");
    let _ = std::fs::remove_dir_all(&outside);
    let _ = std::fs::remove_dir_all(&settings);
}

/// A hosted plugin with a mono input and a stereo output makes a mono aux stereo, in the undo step of its insert, and
/// still hears both sides of a stereo bus (#1977).
#[test]
fn a_mono_in_clap_plugin_makes_a_mono_aux_stereo_and_hears_both_sides() {
    use soundcraft_model::Route;
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let source = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    s.pool.insert(SourceId(78), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 4800], vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(source).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "right", SourceId(78), 0, 0, 4800));
    tr.mixer.output = Route::Bus(bus);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);

    let r = e.execute("mix.insert", &json!({"track": aux.0, "plugin": "clap:org.soundcraft.test.mono_in"})).unwrap();
    assert_eq!(r["widened"], true);
    assert_eq!(e.session().track(aux).unwrap().format, ChannelFormat::Stereo);
    let out = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512);
    assert!(out[0][2000].abs() > 0.01 && out[1][2000].abs() > 0.01, "the right side of the bus is heard: {} {}", out[0][2000], out[1][2000]);
    assert!(e.undo());
    assert_eq!(e.session().track(aux).unwrap().format, ChannelFormat::Mono);
}

/// An instrument's extra outputs are in its own stem, and that of a track that monitors one in the stem of that track:
/// not in those of other tracks, and not twice (#1549).
#[test]
fn an_instruments_outputs_are_each_in_one_stem() {
    install_fixture();
    let mut e = Engine::default();
    let mut add =
        |name: &str, kind: &str| e.execute("track.new", &json!({"name": name, "kind": kind, "format": "stereo"})).unwrap()["tracks"][0].clone();
    let (kit, kick, snare, _) = (add("Kit", "instrument"), add("Kick", "aux"), add("Snare", "audio"), add("Vox", "audio"));
    // It has 16 outputs. The command wouldn't take it, as it says it is an effect.
    e.session_mut().tracks[0].instrument = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.wide16"));
    e.execute("mix.mute", &json!({"tracks": [kit], "value": true})).unwrap();
    for (track, output) in [(&kick, 1), (&snare, 2)] {
        e.execute("track.input", &json!({"tracks": [track], "input": format!("inst:Kit:{output}")})).unwrap();
    }
    e.execute("mix.solo_safe", &json!({"tracks": [kick], "value": true})).unwrap();
    e.execute("mix.input_monitor", &json!({"tracks": [snare], "value": true})).unwrap();
    // Muting the instrument leaves its extra outputs on: the mix is the two of them. It needs a stem, so not here.
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000];
    e.execute("mix.mute", &json!({"tracks": [kit], "value": false})).unwrap();
    let main = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512)[0][2000] - mix;

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("instrument-output-stems-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    e.execute("file.bounce_stems", &json!({"dir": dir.to_string_lossy(), "bit_depth": "32f", "start": 0, "end": 4800})).unwrap();
    let stem = |name: &str| {
        let file = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()).find(|p| p.to_string_lossy().contains(name)).unwrap();
        craft_audio::decode(&std::fs::read(file).unwrap(), None).unwrap().1.channels[0][2000]
    };
    let (kit, snare, vox) = (stem("Kit"), stem("Snare"), stem("Vox"));
    assert!(mix > 0.0 && main > 0.0 && snare > 0.0);
    assert!(vox.abs() < 1e-6, "the instrument is in the stem of Vox: {vox}");
    assert!((kit + snare - mix - main).abs() < 1e-4, "stems {kit} + {snare}, mix {}", mix + main);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Muting an instrument leaves its extra outputs on, so what an aux plays of them is in a stem.
#[test]
fn a_muted_instruments_stem_holds_its_extra_outputs() {
    install_fixture();
    let mut e = Engine::default();
    let mut add =
        |name: &str, kind: &str| e.execute("track.new", &json!({"name": name, "kind": kind, "format": "stereo"})).unwrap()["tracks"][0].clone();
    let (kit, kick) = (add("Kit", "instrument"), add("Kick", "aux"));
    e.session_mut().tracks[0].instrument = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.wide16"));
    e.execute("mix.mute", &json!({"tracks": [kit], "value": true})).unwrap();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("muted-instrument-stems-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut stems = |input: &str| {
        e.execute("track.input", &json!({"tracks": [kick], "input": input})).unwrap();
        let mix = soundcraft_mix::render_range(e.session(), Range::new(0, 4800), 512).swap_remove(0);
        let done = e.execute("file.bounce_stems", &json!({"dir": dir.to_string_lossy(), "bit_depth": "32f", "start": 0, "end": 4800})).unwrap();
        let read = |f: &serde_json::Value| craft_audio::decode(&std::fs::read(f.as_str().unwrap()).unwrap(), None).unwrap().1.channels.swap_remove(0);
        (mix, done["files"].as_array().unwrap().iter().map(read).collect::<Vec<_>>())
    };
    let (mix, files) = stems("inst:Kit:1");
    assert!(mix[2000] > 0.0);
    assert_eq!(files, [mix]);
    assert!(stems("none").1.is_empty(), "nothing plays the instrument");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The extra outputs leave an instrument before its fader, so a frozen aux that plays one stays frozen when it moves.
/// Once the instrument plays into the aux's bus as well, it doesn't.
#[test]
fn a_frozen_aux_on_an_instruments_output_stays_when_the_instruments_fader_moves() {
    install_fixture();
    let mut e = Engine::default();
    let mut add =
        |name: &str, kind: &str| e.execute("track.new", &json!({"name": name, "kind": kind, "format": "stereo"})).unwrap()["tracks"][0].clone();
    let (kit, kick, drums) = (add("Kit", "instrument"), add("Kick", "aux"), add("Drums", "aux"));
    let s = e.session_mut();
    let clip = Clip::midi(s.new_clip_id(), "part", 0, 4800, soundcraft_midi::Sequence::default());
    s.tracks[0].playlist_mut().unwrap().clips.push(clip);
    s.tracks[0].instrument = Some(soundcraft_model::Insert::new("clap:org.soundcraft.test.wide16"));
    e.execute("track.input", &json!({"tracks": [kick], "input": "inst:Kit:1"})).unwrap();
    e.execute("track.output", &json!({"tracks": [kick], "output": "Drum bus", "create_bus": true})).unwrap();
    e.execute("track.input", &json!({"tracks": [drums], "input": "Drum bus"})).unwrap();
    let frozen = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().frozen;
    for (output, stays) in [("none", true), ("Drum bus", false)] {
        e.execute("track.output", &json!({"tracks": [kit], "output": output})).unwrap();
        e.execute("track.freeze", &json!({"tracks": ["Kick", "Drums"], "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": kit, "db": if stays { -9.0 } else { -3.0 }})).unwrap();
        assert_eq!((frozen(&e, "Kick"), frozen(&e, "Drums")), (true, stays), "the instrument plays into {output}");
        e.execute("track.freeze", &json!({"tracks": ["Kick", "Drums"], "value": false})).unwrap();
    }
}

/// A trim of a hosted parameter starts from what the plugin plays, or is refused: never from a default nobody chose.
#[test]
fn trimming_an_unstored_hosted_param_does_not_start_from_the_reported_default() {
    install_fixture();
    let mut e = Engine::default();
    let s = e.session_mut();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.pool.insert(SourceId(81), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", SourceId(81), 0, 0, 4800));
    let at = |s: &soundcraft_model::Session| soundcraft_mix::render_range(s, Range::new(0, 4800), 512)[0][2000];
    let dry = at(e.session());
    e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "clap:org.soundcraft.test.gain"})).unwrap();
    // Its own window set the gain to 0.5, which only its state holds.
    let state: Vec<u8> = [0.5f64, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
    e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": soundcraft_model::b64::encode(&state)})).unwrap();
    let own = at(e.session());
    assert!((own - 0.5 * dry).abs() < 1e-3, "own {own} dry {dry}");
    let done = e.execute("automation.trim", &json!({"track": t.0, "param": "plugin:a:7", "delta": -0.1}));
    let trimmed = at(e.session());
    let still = done.is_err() && (trimmed - own).abs() < 1e-3;
    assert!(still || (trimmed - 0.4 * dry).abs() < 1e-3, "a trim by -0.1 took the gain from {} to {}", own / dry, trimmed / dry);
}

/// Two tracks with a clip each, the first through a hosted gain and the second through a hosted plugin
/// that only finds its latency while it runs.
fn two_hosted_tracks(len: usize) -> (Engine, [u64; 2]) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let tone = (0..len).map(|i| (i as f32 * 0.03).sin() * 0.25).collect();
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let tracks = [0, 1].map(|_| {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(77), 0, 0, len as i64));
        t.0
    });
    // (Mode C is the one with the late latency)
    for (t, mode) in tracks.into_iter().zip([0.0, 2.0]) {
        e.execute("mix.insert", &json!({"track": t, "plugin": "clap:org.soundcraft.test.gain", "params": {"7": 2.0, "3": mode}})).unwrap();
    }
    (e, tracks)
}

/// Commit on a worker thread, with the hosted plugins rendered here a slice at a time, makes the same
/// audio as at once.
#[test]
fn a_commit_through_hosted_plugins_runs_apart_with_its_plugins_here() {
    install_fixture();
    // (more blocks than may wait for the worker)
    let (mut at_once, tracks) = two_hosted_tracks(200_000);
    let mut e = Engine::new(at_once.session().clone());
    let params = json!({"tracks": tracks});
    let answer = at_once.execute("track.commit", &params).unwrap();

    let mut work = e.work("track.commit", &params).unwrap();
    let mut hosted = work.hosted().unwrap();
    let worker = std::thread::spawn(move || work.run());
    let mut slices = 0;
    while !worker.is_finished() {
        let mut blocks = 0;
        let more = hosted.step(|| {
            blocks += 1;
            blocks < 8
        });
        slices += usize::from(more);
        std::thread::yield_now();
    }
    assert!(slices > 10, "it came in {slices} slices");
    let done = worker.join().unwrap().unwrap();
    assert!(e.offer_work(done));
    assert_eq!(e.execute("track.commit", &params).unwrap(), answer);
    assert!(e.session().tracks == at_once.session().tracks && e.session().tracks.len() == 4);
    let audio = |e: &Engine| e.session().sources.iter().map(|s| e.session().pool.get(s.id).unwrap().buffer.channels.clone()).collect::<Vec<_>>();
    assert!(audio(&e) == audio(&at_once), "it sounds different");
    assert!(audio(&e).iter().all(|c| c[0].iter().any(|x| x.abs() > 0.1)));
}

/// Cancel and Quit let go of the half that renders: the worker stops, and nothing comes of it.
#[test]
fn a_commit_stops_when_its_hosted_plugins_are_dropped() {
    install_fixture();
    let (e, tracks) = two_hosted_tracks(400_000);
    for slices in [0, 1] {
        let mut work = e.work("track.commit", &json!({"tracks": tracks})).unwrap();
        let mut hosted = work.hosted().unwrap();
        let worker = std::thread::spawn(move || work.run());
        for _ in 0..slices {
            while !hosted.step(|| false) {
                std::thread::yield_now();
            }
        }
        drop(hosted);
        assert!(worker.join().unwrap().is_err_and(|e| e.to_string().contains("cancelled")), "after {slices} slices");
    }
}

const GAIN: &str = "clap:org.soundcraft.test.gain";

/// A mono track with a tone of `len` samples at 1,000 and another clip right behind it. The first is selected.
fn a_clip_for_audiosuite(len: usize) -> (Engine, soundcraft_model::TrackId, soundcraft_model::ClipId) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let tone = (0..len).map(|i| (i as f32 * 0.03).sin() * 0.25).collect();
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ids = [s.new_clip_id(), s.new_clip_id()];
    for (id, at) in ids.into_iter().zip([1_000, 1_000 + len as i64]) {
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(77), 0, at, len as i64));
    }
    s.edit.selected_clips = vec![ids[0]];
    (e, t, ids[0])
}

/// The audio of the file that clip `id` plays.
fn clip_audio(e: &Engine, id: soundcraft_model::ClipId) -> Vec<f32> {
    let (_, clip) = e.session().find_clip(id).unwrap();
    let soundcraft_model::ClipContent::Audio { source, .. } = clip.content else { panic!("no audio") };
    e.session().pool.get(source).unwrap().buffer.channels[0].clone()
}

/// `audio` is the tone of [`a_clip_for_audiosuite`] times `gain`, `early` samples ahead. The fixture says that it delays
/// its sound and doesn't, so taking out the delay it reports moves the sound ahead by exactly that much.
fn assert_tone(audio: &[f32], gain: f32, early: usize, len: usize, what: &str) {
    assert_eq!(audio.len(), len, "{what}");
    let tone = |i: usize| if i < len { (i as f32 * 0.03).sin() * 0.25 * gain } else { 0.0 };
    let off = audio.iter().enumerate().map(|(i, x)| (x - tone(i + early)).abs()).fold(0.0, f32::max);
    assert!(off < 1e-4, "{what}: off by {off}");
}

#[test]
fn audiosuite_runs_a_clip_through_an_installed_plugin_alone() {
    install_fixture();
    let (mut e, t, id) = a_clip_for_audiosuite(20_000);
    // What the track does to its sound stays on the track.
    e.execute("mix.insert", &json!({"track": t.0, "plugin": GAIN, "params": {"7": 0.25}})).unwrap();
    let mixer = &mut e.session_mut().track_mut(t).unwrap().mixer;
    (mixer.trim_db, mixer.phase_invert, mixer.mute, mixer.volume_db) = (-6.0, true, true, -20.0);
    let before = e.session().tracks.clone();
    let done = e.execute("audiosuite.process", &json!({"process": GAIN, "params": {"Gain": 2.0}})).unwrap();
    assert_eq!(done["processed"], 1);
    assert_tone(&clip_audio(&e, id), 2.0, 3, 20_000, "through the gain");
    let after = e.session().track(t).unwrap();
    assert_eq!((&after.mixer, after.clips()[0].start, after.clips()[0].length), (&before[0].mixer, 1_000, 20_000));
    assert_eq!(after.clips()[1], before[0].clips()[1], "the clip behind it stays as it was");
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().tracks == before);
}

/// The delay it reports comes out, also one it only finds while it runs (Mode C), and with the session's own compensation off.
#[test]
fn audiosuite_takes_out_the_delay_of_an_installed_plugin() {
    install_fixture();
    for (mode, delay) in [(0.0, 3), (2.0, 16)] {
        for compensation in [true, false] {
            let (mut e, _, id) = a_clip_for_audiosuite(20_000);
            e.session_mut().edit.delay_compensation = compensation;
            e.execute("audiosuite.process", &json!({"process": GAIN, "params": {"7": 1.0, "3": mode}})).unwrap();
            assert_tone(&clip_audio(&e, id), 1.0, delay, 20_000, &format!("mode {mode}, compensation {compensation}"));
        }
    }
}

#[test]
fn audiosuite_gives_an_installed_plugin_its_state_and_the_params_on_top() {
    install_fixture();
    let mut plugin = soundcraft_clap_host::create(GAIN).unwrap();
    plugin.prepare(48_000.0, 512, 1);
    plugin.set_param("7", 0.5);
    plugin.process(&mut [vec![0.0; 512]], 512);
    let state = soundcraft_model::b64::encode(&plugin.save_state().unwrap());
    drop(plugin);
    for (params, gain) in [(json!({}), 0.5), (json!({"7": 1.5}), 1.5)] {
        let (mut e, _, id) = a_clip_for_audiosuite(5_000);
        e.execute("audiosuite.process", &json!({"process": GAIN, "state": state, "params": params})).unwrap();
        assert_tone(&clip_audio(&e, id), gain, 3, 5_000, &format!("{params}"));
    }
}

#[test]
fn audiosuite_refuses_what_an_installed_plugin_cannot_do_and_leaves_the_clip() {
    install_fixture();
    let (mut e, _, _) = a_clip_for_audiosuite(1_000);
    let before = e.session_arc();
    for (params, why) in [
        (json!({"process": "clap:org.soundcraft.test.synth"}), "instrument"),
        (json!({"process": "clap:org.soundcraft.test.nothing"}), "org.soundcraft.test.nothing"),
        (json!({"process": GAIN, "params": {"Gain": "loud"}}), "number"),
        (json!({"process": GAIN, "params": {"Nope": 1.0}}), "Nope"),
        (json!({"process": GAIN, "state": "***"}), "base64"),
    ] {
        let error = e.execute("audiosuite.process", &params).unwrap_err().to_string();
        assert!(error.contains(why), "{params}: {error}");
        assert!(Arc::ptr_eq(&before, &e.session_arc()), "{params} changed the session");
    }
}

/// On a worker thread, with the plugin here, it makes the same audio as at once.
#[test]
fn audiosuite_through_an_installed_plugin_runs_apart_with_the_plugin_here() {
    install_fixture();
    let (mut at_once, _, id) = a_clip_for_audiosuite(200_000);
    let mut e = Engine::new(at_once.session().clone());
    let params = json!({"process": GAIN, "params": {"7": 1.5}});
    let answer = at_once.execute("audiosuite.process", &params).unwrap();
    assert!(e.work("audiosuite.process", &json!({"process": "reverse"})).unwrap().hosted().is_none());
    let mut work = e.work("audiosuite.process", &params).unwrap();
    let mut hosted = work.hosted().unwrap();
    let worker = std::thread::spawn(move || work.run());
    while !worker.is_finished() {
        hosted.step(|| false);
        std::thread::yield_now();
    }
    assert!(e.offer_work(worker.join().unwrap().unwrap()));
    assert_eq!(e.execute("audiosuite.process", &params).unwrap(), answer);
    assert!(clip_audio(&e, id) == clip_audio(&at_once, id), "it sounds different");
    assert_tone(&clip_audio(&e, id), 1.5, 3, 200_000, "apart");
}
