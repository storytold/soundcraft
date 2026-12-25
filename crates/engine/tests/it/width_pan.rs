//! A track that changes between mono and stereo keeps its place between left and right.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{AutoParam, AutomationPoint, ChannelFormat, Session, Track, TrackId, TrackKind};

fn track(kind: TrackKind, format: ChannelFormat) -> (Engine, TrackId) {
    let mut s = Session::default();
    let t = s.add_track(kind, format, None);
    (Engine::new(s), t)
}

fn width(e: &mut Engine, t: TrackId, format: &str) {
    e.execute("track.change_width", &json!({"tracks": [t.0], "format": format})).unwrap();
}

fn point(e: &mut Engine, t: TrackId, param: &str, at: i64, value: f64) {
    e.execute("automation.set_point", &json!({"track": t.0, "param": param, "at": at, "value": value})).unwrap();
}

fn lane(tr: &Track, index: u8) -> &[AutomationPoint] {
    tr.automation.iter().find(|lane| lane.param == AutoParam::Pan(index)).map_or(&[], |lane| &lane.points)
}

fn pan_at(tr: &Track, index: u8, at: i64) -> f32 {
    tr.automation.iter().find(|lane| lane.param == AutoParam::Pan(index)).unwrap().value_at(at, 9.0)
}

#[test]
fn a_panned_mono_track_stays_on_its_side_in_stereo_and_back() {
    for pan in [-1.0, -0.5, 0.0, 0.75] {
        let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Mono);
        e.execute("mix.pan", &json!({"tracks": [t.0], "pan": pan})).unwrap();
        width(&mut e, t, "stereo");
        let [left, right] = e.session().track(t).unwrap().mixer.pan[..] else { panic!("two panners") };
        assert!(left <= right && (f64::from(left + right) / 2.0 - pan).abs() < 1e-6, "{pan}: {left} {right}");
        width(&mut e, t, "mono");
        assert_eq!(e.session().track(t).unwrap().mixer.pan, [pan as f32]);
    }
}

#[test]
fn pan_automation_moves_both_sides_of_a_track_made_stereo_and_comes_back() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Mono);
    point(&mut e, t, "pan", 0, -0.8);
    point(&mut e, t, "pan", 9_000, 0.6);
    point(&mut e, t, "pan", 20_000, 0.0);
    let mono = e.session().track(t).unwrap().clone();
    width(&mut e, t, "stereo");
    let stereo = e.session().track(t).unwrap().clone();
    for at in (0..20_000).step_by(250) {
        let (left, right) = (pan_at(&stereo, 0, at), pan_at(&stereo, 1, at));
        assert!((f32::midpoint(left, right) - pan_at(&mono, 0, at)).abs() < 1e-3, "at {at}: {left} {right}");
        assert!((left + 1.0).abs() < 1e-3 || (right - 1.0).abs() < 1e-3, "at {at}: the near side stays put");
    }
    width(&mut e, t, "mono");
    let back = e.session().track(t).unwrap();
    assert!(lane(back, 1).is_empty());
    assert!((0..20_000).step_by(250).all(|at| (pan_at(back, 0, at) - pan_at(&mono, 0, at)).abs() < 1e-3));
}

/// The automation of one panner alone: the other one stands still at its own pan.
#[test]
fn a_stereo_track_made_mono_doesnt_jump_to_the_left() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
    point(&mut e, t, "pan", 0, -1.0);
    point(&mut e, t, "pan", 9_000, 1.0);
    width(&mut e, t, "mono");
    let mono = e.session().track(t).unwrap();
    assert_eq!((pan_at(mono, 0, 0), pan_at(mono, 0, 9_000)), (0.0, 1.0));
}

#[test]
fn a_mono_aux_that_a_plugin_makes_stereo_stays_on_its_side() {
    let (mut e, t) = track(TrackKind::Aux, ChannelFormat::Mono);
    e.execute("mix.pan", &json!({"tracks": [t.0], "pan": 0.5})).unwrap();
    point(&mut e, t, "pan", 0, 0.5);
    let r = e.execute("mix.insert", &json!({"track": t.0, "slot": 0, "plugin": "plate_reverb"})).unwrap();
    assert_eq!(r["widened"], true);
    let tr = e.session().track(t).unwrap();
    assert_eq!(tr.mixer.pan, [0.0, 1.0]);
    assert_eq!((pan_at(tr, 0, 0), pan_at(tr, 1, 0)), (0.0, 1.0));
}

#[test]
fn the_width_a_track_already_has_changes_nothing() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
    e.execute("mix.pan", &json!({"tracks": [t.0], "pan": -0.2, "index": 0})).unwrap();
    let before = e.session().track(t).unwrap().clone();
    width(&mut e, t, "stereo");
    assert_eq!(e.session().track(t).unwrap(), &before);
}

#[test]
fn the_width_a_track_already_has_adds_no_undo_step() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
    width(&mut e, t, "stereo");
    assert!(!e.can_undo());
    width(&mut e, t, "mono");
    assert!(e.can_undo());
}

/// The lane of the right panner is gone with it: the view moves to the joined pan.
#[test]
fn a_track_that_shows_its_right_panner_shows_the_joined_pan_in_mono() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
    point(&mut e, t, "pan2", 0, 0.5);
    e.session_mut().track_mut(t).unwrap().view = "pan2".into();
    width(&mut e, t, "mono");
    assert_eq!(e.session().track(t).unwrap().view, "pan");
}

/// Two points at the first time of a lane are a jump; the mono curve goes on from the second one.
#[test]
fn a_jump_at_the_first_point_of_a_lane_is_kept_in_mono() {
    let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
    {
        let tr = e.session_mut().track_mut(t).unwrap();
        let points = [(100, -1.0), (100, 1.0), (200, 1.0)].map(|(at, value)| AutomationPoint { at, value });
        tr.automation.push(soundcraft_model::AutomationLane { param: AutoParam::Pan(0), points: points.to_vec(), enabled: true });
    }
    width(&mut e, t, "mono");
    let mono = e.session().track(t).unwrap();
    let values: Vec<_> = lane(mono, 0).iter().map(|p| (p.at, p.value)).collect();
    // The right panner stands at 1.0: the middle jumps from 0.0 to 1.0 at 100.
    assert_eq!(values, [(100, 0.0), (100, 1.0), (200, 1.0)]);
}

/// A jump at the first time of one lane, with the other lane starting earlier: the mixer reads the value before the jump
/// at that sample, and the joined lane gives the same there. The jump follows at the next sample, or goes on from a point
/// the other lane has there. A jump of the other lane at the same time keeps the ramp that leads into it.
#[test]
fn a_jump_at_the_first_time_of_a_lane_that_starts_later_reads_the_same_in_mono() {
    let cases: [(&[(i64, f32)], &[(i64, f32)]); 3] = [
        (&[(0, 1.0)], &[(0, 0.0), (64, 0.0), (65, 1.0), (128, 1.0)]),
        (&[(0, 1.0), (65, 1.0)], &[(0, 0.0), (64, 0.0), (65, 1.0), (128, 1.0)]),
        (&[(0, 1.0), (64, 1.0), (64, 0.0), (128, 0.0)], &[(0, 0.0), (64, 0.0), (64, -0.5), (65, 0.5), (128, 0.5)]),
    ];
    for (right, joined) in cases {
        let (mut e, t) = track(TrackKind::Audio, ChannelFormat::Stereo);
        {
            let tr = e.session_mut().track_mut(t).unwrap();
            for (index, points) in [(0, &[(64, -1.0), (64, 1.0), (128, 1.0)][..]), (1, right)] {
                let points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
                tr.automation.push(soundcraft_model::AutomationLane { param: AutoParam::Pan(index), points, enabled: true });
            }
        }
        let stereo = e.session().track(t).unwrap().clone();
        width(&mut e, t, "mono");
        let mono = e.session().track(t).unwrap();
        let values: Vec<_> = lane(mono, 0).iter().map(|p| (p.at, p.value)).collect();
        assert_eq!(values, joined);
        for at in [32, 64, 65, 128] {
            assert_eq!(pan_at(mono, 0, at), f32::midpoint(pan_at(&stereo, 0, at), pan_at(&stereo, 1, at)), "{right:?} at {at}");
        }
    }
}
