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
