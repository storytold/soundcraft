//! Freezing tracks (`track.freeze`): what it keeps, and what takes it back.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_engine::freeze::{FreezeJob, RenderedFreeze};
use soundcraft_mix::{frozen_source, render_range};
use soundcraft_model::{Session, SourceId, Track};
use soundcraft_time::Range;

fn track<'a>(s: &'a Session, name: &str) -> &'a Track {
    s.track_by_name(name).unwrap()
}

fn source(e: &Engine, name: &str) -> Option<SourceId> {
    frozen_source(e.session(), track(e.session(), name))
}

fn freeze(e: &mut Engine, name: &str) {
    e.execute("track.freeze", &json!({"tracks": [name], "value": true})).unwrap();
    assert!(source(e, name).is_some());
}

/// The first seconds of the mix that Kick plays in.
fn mix(e: &Engine) -> Vec<Vec<f32>> {
    let kick = e.session().tracks.iter().find(|t| t.name == "Kick" || t.name == "Boom").unwrap();
    let start = kick.clips()[0].start;
    render_range(e.session(), Range::new(start - 10_000, start + 200_000), 512)
}

fn apart(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

fn rendered(e: &Engine, tracks: &serde_json::Value) -> RenderedFreeze {
    let mut job = FreezeJob::new(e, tracks).unwrap().unwrap();
    loop {
        if let Some(r) = job.step(|| false).unwrap() {
            return r;
        }
    }
}

#[test]
fn freezing_keeps_the_sound_and_undo_takes_it_back() {
    let mut e = demo_engine();
    let before = mix(&e);
    let files = e.session().sources.len();
    freeze(&mut e, "Kick");
    assert!(apart(&before, &mix(&e)) < 1e-4);
    assert_eq!(e.session().sources.len(), files + 1);
    let render = source(&e, "Kick").and_then(|id| e.session().source(id)).unwrap();
    assert!(e.session().sources.iter().filter(|f| f.name == render.name).count() == 1, "told apart from the recording in the Clip List");

    assert!(e.undo());
    assert!(!track(e.session(), "Kick").frozen);
    assert_eq!(e.session().sources.len(), files);
    assert!(e.redo());
    assert!(source(&e, "Kick").is_some_and(|id| e.session().pool.get(id).is_some()));

    e.execute("track.freeze", &json!({"tracks": ["Kick"]})).unwrap();
    assert!(!track(e.session(), "Kick").frozen);
    assert_eq!(e.session().sources.len(), files, "the render goes with the freeze");
}

#[test]
fn an_edit_to_what_was_rendered_unfreezes_the_track_in_the_same_step() {
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    e.execute("mix.volume", &json!({"track": "Kick", "db": -9.0})).unwrap();
    e.execute("mix.pan", &json!({"track": "Kick", "pan": 0.4})).unwrap();
    e.execute("track.rename", &json!({"track": "Kick", "name": "Boom"})).unwrap();
    freeze(&mut e, "Bass");
    assert!(source(&e, "Boom").is_some(), "the fader, the pan and the name are not in the render");

    let messages = e.messages_total();
    let clip = track(e.session(), "Boom").clips()[0].id;
    e.execute("clip.gain", &json!({"clips": [clip], "db": -6.0})).unwrap();
    assert!(!track(e.session(), "Boom").frozen);
    assert!(source(&e, "Bass").is_some(), "another track stays frozen");
    assert!(e.messages_since(messages).iter().any(|m| m.contains("Boom")));
    let edited = mix(&e);
    assert!(e.undo());
    assert!(source(&e, "Boom").is_some(), "one step for both");
    assert!(apart(&edited, &mix(&e)) > 1e-3);
}

#[test]
fn removing_the_render_or_the_track_leaves_nothing_behind() {
    let mut e = demo_engine();
    let files = e.session().sources.len();
    freeze(&mut e, "Kick");
    let render = source(&e, "Kick").unwrap();
    e.execute("clip.clear", &json!({"sources": [render]})).unwrap();
    assert!(!track(e.session(), "Kick").frozen);

    freeze(&mut e, "Kick");
    e.execute("track.duplicate", &json!({"tracks": ["Kick"]})).unwrap();
    assert!(source(&e, "Kick").is_some());
    assert!(!track(e.session(), "Kick.dup").frozen, "a copy plays live");

    e.execute("track.delete", &json!({"tracks": ["Kick"]})).unwrap();
    assert_eq!(e.session().sources.len(), files);
    assert!(!e.session().edit.values.keys().any(|k| k.starts_with("freeze.")));
}

#[test]
fn a_frozen_track_opens_frozen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.scraft");
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut back = Engine::new(Session::default());
    back.execute("session.open", &json!({"path": path})).unwrap();
    assert!(source(&back, "Kick").is_some_and(|id| back.session().pool.get(id).is_some()));
    assert!(apart(&mix(&e), &mix(&back)) < 1e-4);
}

/// With delay compensation off the plugins' delay is in the render, and the fader follows the sound.
#[test]
fn a_fader_ride_behind_a_late_plugin_sounds_the_same_frozen_and_opened_again() {
    let mut e = demo_engine();
    let kick = track(e.session(), "Kick").id;
    let start = track(e.session(), "Kick").clips()[0].start;
    let s = e.session_mut();
    s.edit.delay_compensation = false;
    let t = s.track_mut(kick).unwrap();
    let mut late = soundcraft_model::Insert::new("compressor");
    late.params.extend([("ratio".to_string(), 1.0), ("lookahead".to_string(), 10.0)]);
    t.mixer.inserts[0] = Some(late);
    t.mixer.automation_mode = soundcraft_model::AutomationMode::Read;
    let lane = t.lane_mut(&soundcraft_model::AutoParam::Volume);
    lane.points.clear();
    for (i, db) in (0..40).map(|i| (i, if i % 2 == 0 { 0.0 } else { -30.0 })) {
        lane.set_point(start + i * 5_000, db);
        lane.set_point(start + i * 5_000 + 4_999, db);
    }
    let live = mix(&e);
    freeze(&mut e, "Kick");
    assert!(apart(&live, &mix(&e)) < 1e-4);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.scraft");
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut back = Engine::new(Session::default());
    back.execute("session.open", &json!({"path": path})).unwrap();
    assert!(source(&back, "Kick").is_some());
    assert!(apart(&live, &mix(&back)) < 1e-4);

    back.execute("track.freeze", &json!({"tracks": ["Kick"], "value": false})).unwrap();
    assert!(!back.session().edit.values.keys().any(|k| k.starts_with("freeze.")));
}

#[test]
fn a_mark_without_a_render_is_taken_off_when_a_session_opens() {
    let mut s = demo_engine().session().clone();
    s.tracks[0].frozen = true;
    assert!(!Engine::new(s.clone()).session().tracks[0].frozen);
    let mut e = demo_engine();
    e.replace_session(s);
    assert!(!e.session().tracks[0].frozen);
    assert!(!e.is_dirty());
}

#[test]
fn a_render_handed_over_is_used_only_while_it_is_right() {
    let mut e = demo_engine();
    let params = json!({"tracks": ["Kick"], "value": true});
    let before = mix(&e);
    let r = rendered(&e, &params);
    e.offer_freeze(r);
    let clip = track(e.session(), "Kick").clips()[0].id;
    e.execute("clip.gain", &json!({"clips": [clip], "db": -20.0})).unwrap();
    let live = mix(&e);
    assert!(apart(&before, &live) > 1e-2);
    let refused = e.execute("track.freeze", &params).unwrap_err().to_string();
    assert!(refused.contains("while it was rendering"), "{refused}");
    assert!(source(&e, "Kick").is_none());
    e.execute("track.freeze", &params).unwrap();
    assert!(source(&e, "Kick").is_some());
    assert!(apart(&live, &mix(&e)) < 1e-4, "the edit after the render is heard");
}

/// Undo gives an import's number back, so the next one, on the same spot, has it too.
#[test]
fn a_freeze_of_audio_that_was_undone_is_never_played_for_the_audio_after_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-freeze-reused-number-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "audio", "format": "mono", "name": "Part"})).unwrap();
    let id = track(e.session(), "Part").id;
    let params = json!({"tracks": ["Part"], "value": true});
    let import = |e: &mut Engine, value: f32| {
        let path = dir.join("Part.wav");
        let mut bytes = craft_audio::wav_float_header(48_000, 1, 20_000).unwrap();
        bytes.extend((0..20_000).flat_map(|_| value.to_le_bytes()));
        std::fs::write(&path, bytes).unwrap();
        e.execute("file.import_audio", &json!({"path": path.to_string_lossy(), "track": id.0, "at": 0})).unwrap();
        track(e.session(), "Part").clips()[0].source().unwrap()
    };
    let mut mixer = soundcraft_mix::MixEngine::new(48_000.0, 1_024);
    let mut played = |e: &Engine| {
        let mut out = vec![vec![0.0; 1_024]; 2];
        for _ in 0..2 {
            mixer.render(e.session(), 8_192, 1_024, &mut out);
        }
        out[0][1_000]
    };

    let first = import(&mut e, 0.5);
    let live = played(&e);
    assert!(live > 0.1);
    e.execute("track.freeze", &params).unwrap();
    assert!((played(&e) - live).abs() < 1e-4);
    e.execute("edit.undo", &json!({})).unwrap();
    // A render of the first import, handed over only once the second is there.
    let late = rendered(&e, &params);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(import(&mut e, -0.25), first, "the number is given again");
    assert!((played(&e) + live / 2.0).abs() < 1e-4, "live");
    e.offer_freeze(late);
    let refused = e.execute("track.freeze", &params);
    assert!((played(&e) + live / 2.0).abs() < 1e-4, "a render of the audio undone plays");
    assert!(refused.unwrap_err().to_string().contains("while it was rendering"));
    e.execute("track.freeze", &params).unwrap();
    assert!(source(&e, "Part").is_some());
    assert!((played(&e) + live / 2.0).abs() < 1e-4, "frozen");
    e.execute("edit.undo", &json!({})).unwrap();
    e.execute("edit.redo", &json!({})).unwrap();
    assert!((played(&e) + live / 2.0).abs() < 1e-4, "after Redo");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_cannot_be_frozen_says_why_and_changes_nothing() {
    let mut e = demo_engine();
    e.execute("track.new", &json!({"kind": "vca", "name": "Group"})).unwrap();
    e.execute("track.new", &json!({"kind": "audio", "name": "Blank"})).unwrap();
    let before = e.session_arc();
    let refused = |e: &mut Engine, name: &str| e.execute("track.freeze", &json!({"tracks": [name]})).unwrap_err().to_string();
    assert!(refused(&mut e, "Group").contains("no sound of its own"));
    assert!(refused(&mut e, "Blank").contains("nothing on"));
    assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));

    // Its sound is missing from the render, so the freeze would keep it out for good.
    let kick = track(e.session(), "Kick").id;
    e.session_mut().track_mut(kick).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:not.installed"));
    assert!(refused(&mut e, "Kick").contains("clap:not.installed"));
    e.execute("track.freeze", &json!({"tracks": ["Bass", "Blank", "Group"]})).unwrap();
    assert!(source(&e, "Bass").is_some());

    let missing = track(e.session(), "Snare").clips()[0].source().unwrap();
    e.session_mut().pool.remove(missing);
    assert!(refused(&mut e, "Snare").contains("audio unavailable"));
}

#[test]
fn a_render_that_is_used_elsewhere_stays_when_the_track_is_unfrozen() {
    let setup = || {
        let mut e = demo_engine();
        freeze(&mut e, "Kick");
        let render = source(&e, "Kick").unwrap();
        (e, render)
    };
    let unfreeze = |e: &mut Engine| e.execute("track.freeze", &json!({"tracks": ["Kick"], "value": false})).unwrap();
    // A copied clip: pasting it brings the audio back.
    let (mut e, render) = setup();
    let id = track(e.session(), "Bass").id;
    let clip = soundcraft_model::Clip::audio(soundcraft_model::ClipId(90_000), "copy", render, 0, 0, 1000);
    e.session_mut().track_mut(id).unwrap().playlist_mut().unwrap().clips = vec![clip];
    e.execute("edit.select", &json!({"tracks": ["Bass"], "start": 0, "end": 1000})).unwrap();
    e.execute("edit.cut", &json!({})).unwrap();
    unfreeze(&mut e);
    e.execute("edit.paste", &json!({})).unwrap();
    let pasted = track(e.session(), "Bass").clips()[0].source().unwrap();
    assert!(e.session().pool.get(pasted).is_some());
    // A sampler.
    let (mut e, render) = setup();
    let bass = track(e.session(), "Bass").id;
    let mut sampler = soundcraft_model::Insert::new("sampler");
    sampler.sample = Some(render);
    e.session_mut().track_mut(bass).unwrap().mixer.inserts[0] = Some(sampler);
    unfreeze(&mut e);
    assert!(e.session().source(render).is_some() && e.session().pool.get(render).is_some());
}

#[test]
fn a_plugin_without_its_audio_is_not_frozen() {
    let mut e = demo_engine();
    let bass = track(e.session(), "Bass").id;
    let mut reverb = soundcraft_model::Insert::new("ir_reverb");
    reverb.sample = Some(SourceId(77_777));
    e.session_mut().track_mut(bass).unwrap().mixer.inserts[0] = Some(reverb);
    let why = e.execute("track.freeze", &json!({"tracks": ["Bass"]})).unwrap_err().to_string();
    assert!(why.contains("audio unavailable") && why.contains("Bass"), "{why}");
}

#[test]
fn undo_does_not_bring_back_a_freeze_that_is_no_longer_right() {
    // Delay Compensation stays as it is set when an older edit is undone.
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    let clip = track(e.session(), "Kick").clips()[0].id;
    e.execute("clip.gain", &json!({"clips": [clip], "db": -6.0})).unwrap();
    let on = e.session().edit.delay_compensation;
    e.execute("options.delay_compensation", &json!({"value": !on})).unwrap();
    assert!(e.undo());
    assert!(!track(e.session(), "Kick").frozen);

    // A plugin's stored state is not undone, only the parameter that moved with it.
    let mut e = demo_engine();
    let keys = e.session().tracks.iter().find(|t| t.instrument.as_ref().is_some_and(|i| i.plugin == "subtractive_synth")).unwrap().clone();
    let state = |text: &str| soundcraft_model::b64::encode(text.as_bytes());
    let set = |e: &mut Engine, extra: serde_json::Value| {
        let mut p = json!({"track": keys.id.0, "slot": "instrument"});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        e.execute("mix.insert_state", &p).unwrap();
    };
    set(&mut e, json!({"state": state("one")}));
    freeze(&mut e, &keys.name);
    set(&mut e, json!({"state": state("two"), "params": {"cutoff": 44.0}}));
    assert!(!track(e.session(), &keys.name).frozen);
    assert!(e.undo());
    assert!(!track(e.session(), &keys.name).frozen, "its render was made with the first state");
}

#[test]
fn a_track_whose_render_is_gone_can_be_frozen_again() {
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    let old = source(&e, "Kick").unwrap();
    e.session_mut().pool.remove(old);
    let sources = e.session().sources.len();
    freeze(&mut e, "Kick");
    let new = source(&e, "Kick").unwrap();
    assert!(e.session().pool.get(new).is_some(), "it has a render again");
    assert_eq!(e.session().sources.len(), sources, "in place of the one that was gone");
}

#[test]
fn a_freeze_from_before_an_edit_in_the_plugin_does_not_stay() {
    let keys =
        |e: &Engine| e.session().tracks.iter().find(|t| t.instrument.as_ref().is_some_and(|i| i.plugin == "subtractive_synth")).unwrap().clone();
    let read = |e: &mut Engine, text: &str, edited: bool| {
        let id = keys(e).id;
        let generation = e.state_generation(id, soundcraft_mix::INSTRUMENT_SLOT);
        let state = soundcraft_model::b64::encode(text.as_bytes());
        let p = json!({"track": id.0, "slot": "instrument", "state": state, "generation": generation, "edited": edited});
        e.execute("mix.insert_state", &p).unwrap();
    };
    let step = |e: &mut Engine, color: [u8; 3]| e.execute("track.color", &json!({"tracks": ["Kick"], "color": color})).unwrap();

    let mut e = demo_engine();
    let name = keys(&e).name;
    read(&mut e, "one", false);
    freeze(&mut e, &name);
    step(&mut e, [17, 34, 51]);
    read(&mut e, "two", true);
    assert!(!keys(&e).frozen);
    // Undo takes the session back to the first state, but the plugin still holds the second.
    assert!(e.undo());
    assert!(!keys(&e).frozen);

    // Nor at another width: the instance made again for it goes on from the settings of now.
    let mut e = demo_engine();
    read(&mut e, "one", false);
    freeze(&mut e, &name);
    let format = if keys(&e).format == soundcraft_model::ChannelFormat::Mono { "stereo" } else { "mono" };
    e.execute("track.change_width", &json!({"tracks": [name.as_str()], "format": format})).unwrap();
    read(&mut e, "two", true);
    assert!(e.undo());
    assert!(!keys(&e).frozen);

    // Set back by hand to what the session holds after an undo, then a redo to the other freeze.
    let mut e = demo_engine();
    read(&mut e, "one", false);
    step(&mut e, [17, 34, 51]);
    read(&mut e, "two", true);
    freeze(&mut e, &name);
    step(&mut e, [68, 85, 102]);
    for _ in 0..3 {
        assert!(e.undo());
    }
    read(&mut e, "one", true);
    for _ in 0..3 {
        assert!(e.redo());
    }
    assert!(!keys(&e).frozen);
}

/// The settings a plugin holds can come back to ones it had before, or be older than its slot's:
/// what counts is whether they are the ones that were rendered.
#[test]
fn settings_a_plugin_had_before_are_not_taken_for_the_rendered_ones() {
    let read = |e: &mut Engine, text: &str, edited: bool| {
        let id = track(e.session(), "Kick").id;
        let generation = e.state_generation(id, 0);
        let state = soundcraft_model::b64::encode(text.as_bytes());
        let p = json!({"track": id.0, "slot": 0, "state": state, "generation": generation, "edited": edited});
        e.execute("mix.insert_state", &p).unwrap();
    };
    let insert = |e: &mut Engine, plugin: &str| e.execute("mix.insert", &json!({"track": "Kick", "slot": "a", "plugin": plugin})).unwrap();
    let step = |e: &mut Engine| e.execute("track.color", &json!({"tracks": ["Snare"], "color": [17, 34, 51]})).unwrap();

    // A knob moved in SoundCraft, then the plugin's own undo takes that back without a report.
    let mut e = demo_engine();
    insert(&mut e, "gain");
    read(&mut e, "quiet", false);
    e.execute("mix.insert_param", &json!({"track": "Kick", "slot": "a", "param": "gain", "value": 3.0})).unwrap();
    read(&mut e, "loud", false);
    freeze(&mut e, "Kick");
    read(&mut e, "loud, written differently", false);
    assert!(track(e.session(), "Kick").frozen);
    read(&mut e, "quiet", true);
    assert!(!track(e.session(), "Kick").frozen, "the render has the loud setting");

    // Another plugin was in the slot for a while, and undo went back past the edit.
    let mut e = demo_engine();
    insert(&mut e, "gain");
    read(&mut e, "one", false);
    freeze(&mut e, "Kick");
    step(&mut e);
    read(&mut e, "two", true);
    assert!(!track(e.session(), "Kick").frozen);
    insert(&mut e, "trim");
    read(&mut e, "another plugin", false);
    assert!(e.undo() && e.undo());
    assert!(!track(e.session(), "Kick").frozen, "the plugin holds the second setting");

    // A knob moved in SoundCraft and taken back is what was rendered again.
    let mut e = demo_engine();
    insert(&mut e, "gain");
    read(&mut e, "quiet", false);
    freeze(&mut e, "Kick");
    e.execute("mix.insert_param", &json!({"track": "Kick", "slot": "a", "param": "gain", "value": 3.0})).unwrap();
    read(&mut e, "loud", false);
    assert!(e.undo());
    read(&mut e, "quiet, written differently", false);
    assert!(track(e.session(), "Kick").frozen);
}

/// Undo past the plugin's own step and back makes a new instance from what that step stored.
#[test]
fn a_plugin_made_again_from_an_older_step_does_not_keep_a_later_freeze() {
    let mut e = demo_engine();
    let read = |e: &mut Engine, text: &str, edited: bool| {
        let id = track(e.session(), "Kick").id;
        let generation = e.state_generation(id, 0);
        let state = soundcraft_model::b64::encode(text.as_bytes());
        let p = json!({"track": id.0, "slot": 0, "state": state, "generation": generation, "edited": edited});
        e.execute("mix.insert_state", &p).unwrap();
    };
    e.execute("mix.insert", &json!({"track": "Kick", "slot": "a", "plugin": "gain"})).unwrap();
    read(&mut e, "one", false);
    e.execute("track.color", &json!({"tracks": ["Snare"], "color": [17, 34, 51]})).unwrap();
    read(&mut e, "two", true);
    freeze(&mut e, "Kick");
    for _ in 0..3 {
        assert!(e.undo());
    }
    assert!(track(e.session(), "Kick").mixer.inserts[0].as_ref().is_none_or(|i| i.plugin != "gain"));
    // The player makes the plugin again from "one" here, and keeps it for the steps after.
    assert!(e.redo());
    assert!(e.redo() && e.redo());
    read(&mut e, "one", false);
    assert!(!track(e.session(), "Kick").frozen, "the render has the second setting, the plugin the first");
}

#[test]
fn a_session_opened_over_another_with_a_frozen_track_opens_frozen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.scraft");
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let saved = mix(&e);
    let edit_and_freeze = |e: &mut Engine| {
        let clip = track(e.session(), "Kick").clips()[0].id;
        e.execute("clip.gain", &json!({"clips": [clip], "db": -20.0})).unwrap();
        freeze(e, "Kick");
        assert!(apart(&saved, &mix(e)) > 1e-2);
    };
    let is_as_saved = |e: &Engine| {
        assert!(source(e, "Kick").is_some_and(|id| e.session().pool.get(id).is_some()), "{:?}", e.messages_since(0));
        assert!(apart(&saved, &mix(e)) < 1e-4, "it plays the render it was saved with");
    };
    edit_and_freeze(&mut e);
    e.execute("session.open", &json!({"path": path, "replace": true})).unwrap();
    is_as_saved(&e);
    edit_and_freeze(&mut e);
    e.execute("session.revert", &json!({"replace": true})).unwrap();
    is_as_saved(&e);
    // Saving the later freeze under another name, and over the first one, leaves the earlier file and its backup alone.
    edit_and_freeze(&mut e);
    e.execute("session.save_as", &json!({"path": dir.path().join("other.scraft")})).unwrap();
    e.execute("session.open", &json!({"path": path})).unwrap();
    is_as_saved(&e);
    edit_and_freeze(&mut e);
    e.execute("session.save", &json!({})).unwrap();
    std::fs::copy(dir.path().join("Backups/song backup 1.scraft"), dir.path().join("before.scraft")).unwrap();
    e.execute("session.open", &json!({"path": dir.path().join("before.scraft")})).unwrap();
    is_as_saved(&e);
}

#[test]
fn an_autosave_holds_the_render_of_the_last_freeze() {
    let dir = tempfile::tempdir().unwrap();
    let saver = soundcraft_engine::autosave::Autosaver::new(dir.path().to_path_buf());
    let autosave = |e: &Engine| {
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
    };
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    autosave(&e);
    assert!(e.undo());
    let clip = track(e.session(), "Kick").clips()[0].id;
    e.session_mut().find_clip_mut(clip).unwrap().gain_db = -20.0;
    freeze(&mut e, "Kick");
    let now = mix(&e);
    autosave(&e);
    // As after a crash: the folder is left behind.
    saver.close(true);
    saver.flush().unwrap();
    let mut recovered = Engine::default();
    let left = soundcraft_engine::autosave::leftovers(dir.path());
    soundcraft_engine::autosave::recover(&mut recovered, &left[0]).unwrap();
    assert!(source(&recovered, "Kick").is_some());
    assert!(apart(&now, &mix(&recovered)) < 1e-4);
}

#[test]
fn undo_by_command_keeps_a_freeze_that_a_plugins_own_report_kept() {
    let mut e = demo_engine();
    let kick = track(e.session(), "Kick").id;
    e.execute("mix.insert", &json!({"track": kick.0, "slot": 4, "plugin": "gain"})).unwrap();
    freeze(&mut e, "Kick");
    e.keep_freeze_of(kick, 4);
    e.execute("mix.insert_param", &json!({"track": kick.0, "slot": 4, "param": "gain", "value": -3.0})).unwrap();
    assert!(source(&e, "Kick").is_some());
    for id in ["edit.undo", "edit.redo"] {
        e.execute(id, &json!({})).unwrap();
        assert!(source(&e, "Kick").is_some(), "{id}");
    }
}

/// A frozen track plays its render, so a file that goes away afterwards is not missing from a bounce.
#[test]
fn a_bounce_names_no_missing_file_of_a_frozen_track() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = demo_engine();
    freeze(&mut e, "Kick");
    let clip = &track(e.session(), "Kick").clips()[0];
    let (start, take) = (clip.start, clip.source().unwrap());
    e.session_mut().pool.remove(take);
    let mut named = |file: &str| {
        let mix = json!({"path": dir.path().join(file), "start": start, "end": start + 48_000});
        let r = e.execute("file.bounce_mix", &mix).unwrap();
        e.execute("track.freeze", &json!({"tracks": ["Kick"], "value": false})).unwrap();
        r["missing_audio"].to_string().contains("Kick")
    };
    assert!(!named("frozen.wav"));
    assert!(named("live.wav"));
}

/// Undo and Redo leave the MIDI Track Offset and MIDI Real-Time Properties as they are now, so a freeze they bring
/// back must not play what was rendered with others.
#[test]
fn undo_and_redo_do_not_bring_back_a_freeze_with_other_midi_settings() {
    for (command, now, as_rendered) in [
        ("event.midi_rtp", json!({"transpose": 5}), json!({"transpose": 0})),
        ("event.midi_track_offsets", json!({"offset": 480}), json!({"offset": 0})),
    ] {
        let mut e = demo_engine();
        let keys = e.session().tracks.iter().find(|t| t.instrument.as_ref().is_some_and(|i| i.plugin == "subtractive_synth")).unwrap().clone();
        let clip = keys.clips()[0].id;
        let set = |e: &mut Engine, value: &serde_json::Value| {
            let mut p = value.clone();
            p["track"] = json!(keys.id.0);
            e.execute(command, &p).unwrap();
        };
        let frozen = |e: &Engine| track(e.session(), &keys.name).frozen;

        // Set to what a track without the setting plays.
        freeze(&mut e, &keys.name);
        set(&mut e, &as_rendered);
        assert!(frozen(&e), "{command}: it changes nothing");

        // The edit takes the freeze back, and so does Undo of the edit once the setting has changed.
        e.execute("clip.gain", &json!({"clips": [clip], "db": -6.0})).unwrap();
        assert!(!frozen(&e));
        assert!(e.undo());
        assert!(frozen(&e), "{command}: nothing it was rendered with has changed");
        assert!(e.redo());
        set(&mut e, &now);
        assert!(e.undo());
        assert!(!frozen(&e), "{command}: Undo");

        // The step that froze the track, taken back and done again.
        set(&mut e, &as_rendered);
        freeze(&mut e, &keys.name);
        assert!(e.undo());
        set(&mut e, &now);
        assert!(e.redo());
        assert!(!frozen(&e), "{command}: Redo");

        // Set and put back again, it is as it was rendered.
        set(&mut e, &as_rendered);
        freeze(&mut e, &keys.name);
        assert!(e.undo());
        set(&mut e, &now);
        set(&mut e, &as_rendered);
        assert!(e.redo());
        assert!(frozen(&e), "{command}: set back");

        // Another track's settings don't matter to it, also when its own are stored without changing the sound.
        e.execute("clip.gain", &json!({"clips": [clip], "db": -3.0})).unwrap();
        let mut other = now.clone();
        other["track"] = json!(e.execute("track.new", &json!({"kind": "instrument"})).unwrap()["tracks"][0]);
        e.execute(command, &other).unwrap();
        assert!(e.undo() && e.undo());
        assert!(frozen(&e), "{command}: another track");
    }
}

/// A track in Write mode is heard at its fader, and at its volume lane while Volume is switched off in the Automation
/// window. Undo leaves the switch as it is, so it must not bring back a freeze rendered with the other one.
#[test]
fn the_volume_switch_unfreezes_a_return_that_a_writing_track_feeds() {
    use soundcraft_model::{AutoParam, AutomationMode, ChannelFormat, Route, SendSlot, TrackKind};
    for (mode, stays) in [(AutomationMode::Read, true), (AutomationMode::Write, false)] {
        let mut e = demo_engine();
        let s = e.session_mut();
        let bus = Route::Bus(s.add_bus("Kick Room", ChannelFormat::Stereo));
        let room = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Kick Room"));
        s.track_mut(room).unwrap().mixer.input = bus.clone();
        let kick = s.track_by_name("Kick").unwrap().id;
        let t = s.track_mut(kick).unwrap();
        t.mixer.sends[0] = Some(SendSlot::new(bus));
        t.mixer.automation_mode = mode;
        t.lane_mut(&AutoParam::Volume).set_point(0, -20.0);
        let clip = t.clips()[0].id;
        let frozen = |e: &Engine| track(e.session(), "Kick Room").frozen;
        let switch = |e: &mut Engine, on: bool| e.execute("automation.enable", &json!({"param": "volume", "value": on})).unwrap();

        freeze(&mut e, "Kick Room");
        let messages = e.messages_total();
        switch(&mut e, false);
        assert_eq!(frozen(&e), stays, "{mode:?}: switched off");
        assert_eq!(e.messages_since(messages).iter().any(|m| m.contains("Kick Room was unfrozen")), !stays, "{mode:?}");

        switch(&mut e, true);
        freeze(&mut e, "Kick Room");
        e.execute("clip.gain", &json!({"clips": [clip], "db": -6.0})).unwrap();
        assert!(!frozen(&e), "{mode:?}: the edit is heard in it");
        switch(&mut e, false);
        assert!(e.undo());
        assert_eq!(frozen(&e), stays, "{mode:?}: Undo");
    }
}

/// A muted track keeps its pre-fader sends in the mix, so it gets a stem with just those. Frozen, it is that same stem.
#[test]
fn the_stem_of_a_muted_track_that_still_sends_is_the_same_frozen() {
    use soundcraft_model::{ChannelFormat, Route, SendSlot, TrackKind};
    let mut e = demo_engine();
    let at = track(e.session(), "Kick").clips()[0].start;
    let s = e.session_mut();
    let bus = Route::Bus(s.add_bus("Kick Room", ChannelFormat::Stereo));
    let room = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Kick Room"));
    s.track_mut(room).unwrap().mixer.input = bus.clone();
    let kick = s.track_by_name("Kick").unwrap().id;
    let mixer = &mut s.track_mut(kick).unwrap().mixer;
    mixer.mute = true;
    let mut send = SendSlot::new(bus);
    (send.pre_fader, send.level_db) = (true, 0.0);
    mixer.sends[0] = Some(send);
    let dir = tempfile::tempdir().unwrap();
    let stem = |e: &Engine, folder: &str| {
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        let files = soundcraft_engine::io::bounce_stems(e, &dir.path().join(folder).to_string_lossy(), Range::new(at, at + 48_000), &opts).unwrap();
        let kick = files.iter().find(|f| f.ends_with(" - Kick.wav")).unwrap_or_else(|| panic!("no stem of Kick: {files:?}"));
        craft_audio::decode(&std::fs::read(kick).unwrap(), None).unwrap().1.channels
    };
    let live = stem(&e, "live");
    assert!(live.iter().flatten().any(|v| v.abs() > 0.01));
    freeze(&mut e, "Kick");
    assert!(apart(&live, &stem(&e, "frozen")) < 1e-4);
    freeze(&mut e, "Kick Room");
    assert!(apart(&live, &stem(&e, "with its return frozen")) < 1e-4);
}
