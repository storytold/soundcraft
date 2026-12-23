//! What a plugin sounds like in the first moments: with its settings, not on the way to them.
use craft_audio::AudioBuffer;
use soundcraft_mix::{MixEngine, render_range};
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind, parse_auto_param};
use soundcraft_time::Range;
use std::sync::Arc;

const SECOND: i64 = 48_000;

/// A steady level through one Gain plugin.
fn session(gain_db: f32) -> Session {
    let mut s = Session::default();
    let src = SourceId(1);
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 2 * SECOND as usize]] };
    s.pool.insert(src, Arc::new(SourceAudio::new(buf)));
    let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let clip = s.new_clip_id();
    let t = s.track_mut(id).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(clip, "c", src, 0, 0, 2 * SECOND));
    let mut gain = Insert::new("gain");
    gain.params.insert("gain".into(), gain_db);
    t.mixer.inserts[0] = Some(gain);
    s
}

fn steady(x: &[f32]) -> bool {
    x.first().is_some_and(|a| *a != 0.0 && x.iter().all(|b| (a - b).abs() < 1.0e-6))
}

#[test]
fn a_bounce_has_a_plugins_setting_from_its_first_sample() {
    let out = render_range(&session(-12.0), Range::new(0, SECOND / 2), 512);
    assert!(steady(&out[0]), "starts at {}, settles at {}", out[0][0], out[0][20_000]);
}

#[test]
fn after_a_jump_an_automated_setting_starts_at_its_value_there() {
    let mut s = session(0.0);
    let lane = s.tracks[0].lane_mut(&parse_auto_param("plugin:a:gain").unwrap());
    lane.set_point(0, -12.0);
    lane.set_point(SECOND, -12.0);
    lane.set_point(SECOND + 1, 0.0);
    let mut e = MixEngine::new(SECOND as f32, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    for k in 0..40 {
        e.render(&s, SECOND + 256 + k * 256, 256, &mut out);
    }
    let loud = out[0][0];
    e.reset();
    let mut heard = Vec::new();
    for k in 0..40 {
        e.render(&s, k * 256, 256, &mut out);
        heard.extend_from_slice(&out[0][..256]);
    }
    assert!(steady(&heard) && heard[0] < loud / 2.0, "starts at {}, settles at {}", heard[0], heard[9_000]);
}

#[test]
fn a_plugin_that_joins_while_the_track_plays_still_glides_in() {
    // It is added, or it was there and bypassed.
    for bypassed in [false, true] {
        let with = session(-12.0);
        let mut s = with.clone();
        if bypassed {
            s.tracks[0].mixer.inserts[0].as_mut().unwrap().bypass = true;
        } else {
            s.tracks[0].mixer.inserts[0] = None;
        }
        let mut e = MixEngine::new(SECOND as f32, 512);
        let mut out = vec![vec![0.0; 512]; 2];
        for k in 0..10 {
            e.render(&s, k * 512, 512, &mut out);
        }
        let before = out[0][511];
        e.render(&with, 10 * 512, 512, &mut out);
        assert!((out[0][0] - before).abs() < before * 0.05, "{bypassed}: jumps from {before} to {}", out[0][0]);
        for k in 11..60 {
            e.render(&with, k * 512, 512, &mut out);
        }
        assert!(out[0][511] < before / 2.0, "{bypassed}: never gets there");
    }
}
