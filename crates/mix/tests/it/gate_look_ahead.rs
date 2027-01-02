//! The gate's look-ahead is part of delay compensation, also when it is switched while playing.

use craft_audio::AudioBuffer;
use soundcraft_mix::MixEngine;
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackKind};
use std::sync::Arc;

const BLOCK: usize = 512;
const EVERY: usize = 4_000;
const LEN: usize = 96_000;

#[test]
fn tracks_stay_together_when_look_ahead_is_switched_while_playing() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let clicks = (0..LEN).map(|i| if i % EVERY == EVERY / 2 { 0.5 } else { 0.0 }).collect();
    s.pool.insert(SourceId(902), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![clicks] })));
    // The same clicks on the left, through the gate, and on the right.
    let [gated, _] = [-1.0, 1.0].map(|pan| {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let clip = s.new_clip_id();
        let track = s.track_mut(t).unwrap();
        track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "clicks", SourceId(902), 0, 0, LEN as i64));
        track.mixer.pan = vec![pan];
        t
    });
    let mut gate = Insert::new("expander_gate");
    gate.params.insert("range".into(), 0.0);
    s.track_mut(gated).unwrap().mixer.inserts[0] = Some(gate);

    let mut engine = MixEngine::new(48_000.0, BLOCK);
    let mut out = vec![vec![0.0f32; BLOCK]; 2];
    let mut played = [Vec::new(), Vec::new()];
    let mut latency = Vec::new();
    for b in 0..LEN / BLOCK {
        let on = (60..120).contains(&b);
        s.track_mut(gated).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("lookahead".into(), f32::from(on));
        engine.render(&s, (b * BLOCK) as i64, BLOCK, &mut out);
        latency.push(engine.latency);
        for (all, block) in played.iter_mut().zip(&out) {
            all.extend_from_slice(block);
        }
    }
    assert_eq!((latency[30], latency[150]), (0, 0));
    assert!(latency[90] > 0);
    // Clicks within the fade of a switch may double, so the ones well inside each stretch count.
    for (from, to, late) in [(0, 60, 0), (62, 120, latency[90]), (122, LEN / BLOCK, 0)] {
        let clicks = |c: usize| -> Vec<usize> { (from * BLOCK..to * BLOCK).filter(|&i| played[c][i].abs() > 0.1).collect() };
        let (left, right) = (clicks(0), clicks(1));
        assert!(right.len() > 5, "{right:?}");
        assert_eq!(left, right);
        assert!(right.iter().all(|i| i % EVERY == EVERY / 2 + late), "{late}: {right:?}");
    }
}
