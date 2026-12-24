//! An insert that is switched back on after a bypass starts from silence: it does not play on with
//! the sound it held when it was bypassed.

use craft_audio::AudioBuffer;
use soundcraft_mix::MixEngine;
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackId, TrackKind};
use std::sync::Arc;

const BLOCK: usize = 512;
/// A loud quarter of a second, then nothing.
const SOUND: usize = 12_000;

/// The sound on a track, with `plugin` on that track or on a master fader.
fn session(plugin: &str, on_master: bool) -> (Session, TrackId) {
    let mut s = Session::default();
    let tone: Vec<f32> = (0..SOUND).map(|i| 0.5 * (i as f32 * 0.05).sin()).collect();
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Voice"));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", SourceId(903), 0, 0, SOUND as i64));
    let holder = if on_master { s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master")) } else { t };
    s.track_mut(holder).unwrap().mixer.inserts[0] = Some(Insert::new(plugin));
    (s, holder)
}

/// The loudest sample of `blocks` blocks from `pos` on, which moves along.
fn play(engine: &mut MixEngine, s: &Session, pos: &mut i64, blocks: usize) -> f32 {
    let mut peak = 0.0f32;
    for _ in 0..blocks {
        let mut out = vec![vec![0.0f32; BLOCK]; 2];
        engine.render(s, *pos, BLOCK, &mut out);
        *pos += BLOCK as i64;
        peak = out.iter().flatten().fold(peak, |m, v| m.max(v.abs()));
    }
    peak
}

#[test]
fn an_effect_switched_back_on_does_not_play_the_sound_from_before_its_bypass() {
    for plugin in ["mod_delay", "room_reverb", "chorus"] {
        for on_master in [false, true] {
            for inactive in [false, true] {
                let (mut s, holder) = session(plugin, on_master);
                let mut engine = MixEngine::new(48_000.0, BLOCK);
                let mut pos = 0;
                let switch = |s: &mut Session, off: bool| {
                    let ins = s.track_mut(holder).unwrap().mixer.inserts[0].as_mut().unwrap();
                    if inactive { ins.active = !off } else { ins.bypass = off }
                };
                let loud = play(&mut engine, &s, &mut pos, SOUND.div_ceil(BLOCK));
                assert!(loud > 0.1, "{plugin}: the sound itself plays");
                switch(&mut s, true);
                play(&mut engine, &s, &mut pos, 100);
                switch(&mut s, false);
                let back = play(&mut engine, &s, &mut pos, 100);
                assert!(back < loud * 1e-3, "{plugin}, on the master {on_master}, inactive {inactive}: old sound at {back}, the music was at {loud}");
            }
        }
    }
}
