//! Coalesce VCA Automation keeps the level of the members, also where automation doesn't play.

use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{AutoParam, AutomationMode, ChannelFormat, Clip, FileFormat, Session, Track, TrackId, TrackKind};
use soundcraft_time::Range;

/// A track on a VCA at -6 dB, both with volume automation.
fn session(member: AutomationMode, master: AutomationMode) -> (Engine, TrackId, TrackId) {
    let mut s = Session::default();
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_096]] };
    let source = io::add_source(&mut s, "a.wav", audio, None, FileFormat::Wav);
    let clip = Clip::audio(s.new_clip_id(), "a", source, 0, 0, 4_096);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    let mut points = |t: TrackId, mode, fader, points: [(i64, f32); 2]| {
        let t: &mut Track = s.track_mut(t).unwrap();
        t.mixer.volume_db = fader;
        t.mixer.automation_mode = mode;
        points.into_iter().for_each(|(at, db)| t.lane_mut(&AutoParam::Volume).set_point(at, db));
    };
    points(vca, master, -6.0, [(0, -12.0), (3_000, -2.0)]);
    points(track, member, -3.0, [(1_000, 0.0), (2_000, -9.0)]);
    s.track_mut(track).unwrap().mixer.vca = Some(vca.0);
    (Engine::new(s), track, vca)
}

fn mix(e: &Engine) -> Vec<f32> {
    soundcraft_mix::render_range(e.session(), Range::new(0, 4_096), 512).concat()
}

fn coalesce(e: &mut Engine, vca: TrackId) -> f32 {
    let before = mix(e);
    assert!(before.iter().any(|x| x.abs() > 0.01), "the clip is heard");
    e.execute("track.coalesce_vca", &json!({"tracks": [vca.0]})).unwrap();
    before.iter().zip(&mix(e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

#[test]
fn the_members_keep_their_level() {
    for (member, master) in [
        (AutomationMode::Read, AutomationMode::Read),
        (AutomationMode::Read, AutomationMode::Off),
        (AutomationMode::Read, AutomationMode::Write),
        (AutomationMode::Off, AutomationMode::Off),
        (AutomationMode::Write, AutomationMode::Off),
    ] {
        let (mut e, _, vca) = session(member, master);
        let change = coalesce(&mut e, vca);
        assert!(change < 1e-4, "member in {member:?}, VCA in {master:?}: the level changes by {change}");
    }
}

/// Automation that doesn't play isn't folded in, so it isn't taken away either, and plays what it did once it's on again.
#[test]
fn automation_that_is_off_is_kept() {
    let (mut e, track, vca) = session(AutomationMode::Off, AutomationMode::Off);
    coalesce(&mut e, vca);
    assert_eq!(e.session().track(vca).unwrap().lane(&AutoParam::Volume).unwrap().points.len(), 2);
    let (mut before, ..) = session(AutomationMode::Off, AutomationMode::Off);
    for e in [&mut before, &mut e] {
        e.session_mut().tracks.iter_mut().for_each(|t| t.mixer.automation_mode = AutomationMode::Read);
    }
    let change = mix(&before).iter().zip(&mix(&e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(change < 1e-4, "the level changes by {change}");
    assert_eq!(e.session().track(track).unwrap().mixer.volume_db, -9.0);
}

/// A fader can't follow automation that moves: rather than change the level, the command says so and does nothing.
#[test]
fn a_member_that_cannot_follow_refuses() {
    let (mut e, track, vca) = session(AutomationMode::Off, AutomationMode::Read);
    e.session_mut().track_mut(track).unwrap().name = "Vox".into();
    let before = e.session().tracks.clone();
    let refused = e.execute("track.coalesce_vca", &json!({"tracks": [vca.0]})).unwrap_err().to_string();
    assert!(refused.contains("Vox"), "{refused}");
    e.execute("track.trim_automation_write", &json!({"tracks": [track.0], "start": 500, "end": 900, "db": -4.0})).unwrap();
    assert!(e.execute("track.coalesce_trim", &json!({"tracks": [track.0]})).is_err());
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().tracks, before);
}

/// Select All, then Assign to VCA, takes the Master along, and the mixer doesn't move it.
#[test]
fn a_master_on_the_vca_keeps_its_level() {
    for mode in [AutomationMode::Read, AutomationMode::Off] {
        let (mut e, _, vca) = session(AutomationMode::Read, mode);
        e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        e.execute("edit.select_all", &json!({})).unwrap();
        e.execute("track.vca", &json!({"vca": vca.0})).unwrap();
        let change = coalesce(&mut e, vca);
        assert!(change < 1e-4, "VCA in {mode:?}: the level changes by {change}");
    }
}

/// A fader and automation hold only so much. Rather than cut a ride flat, the command says so and does nothing.
#[test]
fn a_level_over_the_top_refuses_and_changes_nothing() {
    let refuses = |e: &mut Engine, id: &str, tracks: TrackId, name: &str| {
        e.session_mut().tracks.iter_mut().for_each(|t| t.name = format!("{:?}", t.kind));
        let before = e.session().tracks.clone();
        let refused = e.execute(id, &json!({"tracks": [tracks.0]})).unwrap_err().to_string();
        assert!(refused.contains(name) && refused.contains("dB"), "{refused}");
        assert_eq!(e.session().tracks, before);
    };
    // The VCA is off, with a low fader and a ride well above it.
    let (mut e, _, vca) = session(AutomationMode::Read, AutomationMode::Off);
    e.session_mut().track_mut(vca).unwrap().mixer.volume_db = -18.0;
    refuses(&mut e, "track.coalesce_vca", vca, "Vca");
    // The track's own automation has no room for the VCA's level, whether it plays or not.
    for member in [AutomationMode::Read, AutomationMode::Off] {
        let (mut e, track, vca) = session(member, AutomationMode::Off);
        e.session_mut().track_mut(vca).unwrap().mixer.volume_db = 6.0;
        e.session_mut().track_mut(track).unwrap().lane_mut(&AutoParam::Volume).set_point(1_000, 10.0);
        refuses(&mut e, "track.coalesce_vca", vca, "Audio");
    }
    // The automation overrides the fader, but the kept ride on the VCA turns the track down once the fader plays.
    let (mut e, track, vca) = session(AutomationMode::Read, AutomationMode::Off);
    e.session_mut().track_mut(vca).unwrap().mixer.volume_db = 6.0;
    e.session_mut().track_mut(track).unwrap().mixer.volume_db = 10.0;
    refuses(&mut e, "track.coalesce_vca", vca, "Audio");
    // The trim turns the track down again, so its fader over the top would be heard.
    {
        let (mut e, track, vca) = session(AutomationMode::Off, AutomationMode::Off);
        e.session_mut().tracks.iter_mut().for_each(|t| t.automation.clear());
        e.session_mut().track_mut(vca).unwrap().mixer.volume_db = 5.0;
        e.session_mut().track_mut(track).unwrap().mixer.volume_db = 10.0;
        let write = json!({"tracks": [track.0], "start": 0, "end": 4_096, "db": -5.0});
        e.execute("track.trim_automation_write", &write).unwrap();
        refuses(&mut e, "track.coalesce_vca", vca, "Audio");
    }
}

/// The mixer plays no trim on a VCA Master or a Master, so it must not end up in their volume.
#[test]
fn trim_the_mixer_does_not_play_is_not_coalesced() {
    for mode in [AutomationMode::Read, AutomationMode::Off] {
        let (mut e, track, vca) = session(AutomationMode::Read, mode);
        let master = e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        e.session_mut().track_mut(master).unwrap().mixer.automation_mode = mode;
        let write = json!({"tracks": [vca.0, master.0], "start": 0, "end": 4_096, "db": -6.0});
        e.execute("track.trim_automation_write", &write).unwrap();
        assert!(e.execute("track.coalesce_trim", &json!({"tracks": [vca.0, master.0]})).is_err());
        e.execute("track.trim_automation_write", &json!({"tracks": [track.0], "start": 0, "end": 4_096, "db": -3.0})).unwrap();
        let before = mix(&e);
        assert!(before.iter().any(|x| x.abs() > 0.01), "the clip is heard");
        e.execute("track.coalesce_trim", &json!({"tracks": [track.0, vca.0, master.0]})).unwrap();
        let change = before.iter().zip(&mix(&e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(change < 1e-4, "{mode:?}: the level changes by {change}");
    }
}

/// Volume automation stops at -144 dB. A fade that would go on below it, on the VCA without its fader's level or on a
/// track with it, keeps its level above that.
#[test]
fn a_fade_to_silence_keeps_its_level() {
    // On the VCA: off, with its fader up.
    let (mut e, _, vca) = session(AutomationMode::Read, AutomationMode::Off);
    let v = e.session_mut().track_mut(vca).unwrap();
    v.mixer.volume_db = 12.0;
    v.lane_mut(&AutoParam::Volume).set_point(0, -144.0);
    v.lane_mut(&AutoParam::Volume).set_point(3_000, 0.0);
    let mut before = Engine::new(e.session().clone());
    e.execute("track.coalesce_vca", &json!({"tracks": [vca.0]})).unwrap();
    for e in [&mut before, &mut e] {
        e.session_mut().track_mut(vca).unwrap().mixer.automation_mode = AutomationMode::Read;
    }
    let change = mix(&before).iter().zip(&mix(&e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(change < 1e-4, "VCA's automation: the level changes by {change}");
    // On the track, with the VCA's fader down.
    let (mut e, track, vca) = session(AutomationMode::Read, AutomationMode::Off);
    e.session_mut().track_mut(vca).unwrap().mixer.volume_db = -12.0;
    let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&AutoParam::Volume);
    lane.points.clear();
    lane.set_point(0, -144.0);
    lane.set_point(3_000, 0.0);
    let change = coalesce(&mut e, vca);
    assert!(change < 1e-4, "track's automation: the level changes by {change}");
}

/// A fader that automation overrides takes the level of a VCA's fader that plays too, and a trim that never moves, for when it is off.
#[test]
fn an_overridden_fader_keeps_the_level_when_off() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    // The modes set afterwards: the track's is Off, the VCA's is one that both sides can be compared in.
    for (master, later) in
        [(AutomationMode::Read, AutomationMode::Off), (AutomationMode::Off, AutomationMode::Off), (AutomationMode::Off, AutomationMode::Read)]
    {
        for id in ["track.coalesce_vca", "track.coalesce_trim"] {
            // The fader of a VCA that plays its automation isn't heard: see the next test.
            if id == "track.coalesce_vca" && master == AutomationMode::Read {
                continue;
            }
            let (mut e, track, vca) = session(AutomationMode::Read, master);
            e.session_mut().track_mut(track).unwrap().lane_mut(&trim).set_point(0, -4.0);
            let mut before = Engine::new(e.session().clone());
            let picked = if id == "track.coalesce_vca" { vca } else { track };
            e.execute(id, &json!({"tracks": [picked.0]})).unwrap();
            for e in [&mut before, &mut e] {
                e.session_mut().track_mut(track).unwrap().mixer.automation_mode = AutomationMode::Off;
                e.session_mut().track_mut(vca).unwrap().mixer.automation_mode = later;
            }
            let change = mix(&before).iter().zip(&mix(&e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(change < 1e-4, "{id}, VCA {master:?} then {later:?}: the level changes by {change}");
        }
    }
}

/// A VCA's fader that its automation overrides isn't heard, so what it was left at stays out of the tracks' faders.
#[test]
fn a_vca_fader_that_is_not_heard_stays_out_of_the_tracks() {
    // A ride that ended with the VCA's fader at the bottom.
    let (mut e, track, vca) = session(AutomationMode::Read, AutomationMode::Read);
    e.session_mut().track_mut(vca).unwrap().mixer.volume_db = -144.0;
    let own = e.session().track(track).unwrap().mixer.volume_db;
    assert!(coalesce(&mut e, vca) < 1e-4);
    assert_eq!(e.session().track(track).unwrap().mixer.volume_db, own);
    // Automation that stays at one level: the track plays that level in Off too.
    let (mut e, track, vca) = session(AutomationMode::Read, AutomationMode::Read);
    let v = e.session_mut().track_mut(vca).unwrap();
    v.mixer.volume_db = -20.0;
    v.lane_mut(&AutoParam::Volume).points.clear();
    v.lane_mut(&AutoParam::Volume).set_point(0, -2.0);
    let mut before = Engine::new(e.session().clone());
    e.execute("track.coalesce_vca", &json!({"tracks": [vca.0]})).unwrap();
    for e in [&mut before, &mut e] {
        e.session_mut().track_mut(track).unwrap().mixer.automation_mode = AutomationMode::Off;
    }
    let change = mix(&before).iter().zip(&mix(&e)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(change < 1e-4, "the level changes by {change}");
}

#[test]
fn coalescing_a_saved_offset_in_off_keeps_the_level() {
    let (mut e, track, _) = session(AutomationMode::Off, AutomationMode::Off);
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let t = e.session_mut().track_mut(track).unwrap();
    t.mixer.volume_db = -3.0;
    t.lane_mut(&AutoParam::Volume).set_point(0, -8.0);
    t.lane_mut(&trim).set_point(0, -4.0);
    let before = mix(&e);
    e.execute("track.coalesce_trim", &json!({"tracks":[track.0]})).unwrap();
    let t = e.session().track(track).unwrap();
    assert_eq!(t.mixer.volume_db, -7.0, "the offset was heard in Off, so the fader takes it in");
    assert!(t.lane(&trim).is_none());
    assert_eq!(t.lane(&AutoParam::Volume).unwrap().value_at(0, 0.0), -12.0);
    assert!(before.iter().zip(&mix(&e)).all(|(a, b)| (a - b).abs() < 1e-4));
}
