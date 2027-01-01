//! An insert that is switched back on after a bypass starts from silence: it does not play on with
//! the sound it held when it was bypassed.

use craft_audio::AudioBuffer;
use soundcraft_mix::MixEngine;
use soundcraft_model::{ChannelFormat, Clip, Insert, Session, SourceAudio, SourceId, TrackId, TrackKind};
use std::sync::Arc;

const BLOCK: usize = 512;
/// A loud quarter of a second, then nothing.
const SOUND: usize = 12_000;

/// `len` samples of a tone on a track, with `plugin` on that track or on a master fader.
fn session(plugin: &str, on_master: bool, len: usize) -> (Session, TrackId) {
    let mut s = Session::default();
    let tone: Vec<f32> = (0..len).map(|i| 0.5 * (i as f32 * 0.05).sin()).collect();
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Voice"));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "tone", SourceId(903), 0, 0, len as i64));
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
                let (mut s, holder) = session(plugin, on_master, SOUND);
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

#[test]
fn a_compressor_or_gate_switched_back_on_keeps_the_gain_it_held() {
    let compressor: &[(&str, f32)] = &[("threshold", -40.0), ("ratio", 10.0), ("attack", 100.0), ("makeup", 12.0)];
    let gate: &[(&str, f32)] = &[("threshold", 0.0), ("range", 40.0), ("release", 1000.0)];
    let strip: &[(&str, f32)] = &[("comp_on", 1.0), ("comp_threshold", -40.0), ("comp_ratio", 10.0), ("comp_attack", 100.0), ("comp_makeup", 12.0)];
    for (plugin, params) in [("compressor", compressor), ("expander_gate", gate), ("channel_strip", strip)] {
        let (mut s, holder) = session(plugin, false, 5 * 48_000);
        let bypass = |s: &mut Session, on: bool| s.track_mut(holder).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = on;
        for (id, v) in params {
            s.track_mut(holder).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert((*id).into(), *v);
        }
        let mut engine = MixEngine::new(48_000.0, BLOCK);
        let mut pos = 0;
        play(&mut engine, &s, &mut pos, 350);
        let held = play(&mut engine, &s, &mut pos, 20);
        bypass(&mut s, true);
        play(&mut engine, &s, &mut pos, 20);
        bypass(&mut s, false);
        let back = play(&mut engine, &s, &mut pos, 20);
        assert!(back < 1.1 * held, "{plugin}: back on it reaches {back}, before the bypass it held the tone at {held}");
    }
}

/// A plugin as a host sees one: it can only be reset as a whole.
struct Hosted(Box<dyn soundcraft_dsp::Plugin>, &'static soundcraft_dsp::PluginInfo);

/// An engine with the built-in `plugin` on `track`, hosted and filed under `category`.
fn hosting(track: TrackId, id: &str, plugin: &str, params: &[(&str, f32)], category: soundcraft_dsp::Category) -> MixEngine {
    let mut plugin = soundcraft_dsp::create(plugin).unwrap();
    for (id, v) in params {
        plugin.set_param(id, *v);
    }
    plugin.prepare(48_000.0, BLOCK, 2);
    let info = Box::leak(Box::new(soundcraft_dsp::PluginInfo { category, ..plugin.info().clone() }));
    let mut engine = MixEngine::new(48_000.0, BLOCK);
    engine.set_external_instances(true);
    engine.adopt(vec![soundcraft_mix::PreparedInstance {
        track,
        slot: 0,
        id: id.into(),
        ch: 2,
        plugin: Box::new(Hosted(plugin, info)),
        values: None,
    }]);
    engine
}

impl soundcraft_dsp::Plugin for Hosted {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.1
    }
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        self.0.prepare(sample_rate, max_block, channels);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.0.set_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        self.0.process(io, frames);
    }
}

#[test]
fn a_hosted_compressor_switched_back_on_does_not_jump_out() {
    use soundcraft_dsp::Category::{Dynamics, Eq, Other};
    let params = [("threshold", -40.0), ("ratio", 10.0), ("attack", 100.0), ("makeup", 12.0)];
    // One with an EQ in it is filed under EQ, and one without a tag under Other.
    for category in [Dynamics, Eq, Other] {
        let id = "clap:test.compressor";
        let (mut s, track) = session(id, false, 5 * 48_000);
        let mut engine = hosting(track, id, "compressor", &params, category);
        let bypass = |s: &mut Session, on: bool| s.track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = on;
        let mut pos = 0;
        play(&mut engine, &s, &mut pos, 200);
        bypass(&mut s, true);
        let without = play(&mut engine, &s, &mut pos, 20);
        bypass(&mut s, false);
        let back = play(&mut engine, &s, &mut pos, 20);
        assert!(back <= without, "{category:?}: back on it reaches {back}, without the compressor the tone is at {without}");
    }
}

#[test]
fn a_hosted_delay_or_reverb_switched_back_on_starts_from_silence() {
    use soundcraft_dsp::Category::{Delay, Reverb};
    for (plugin, category) in [("mod_delay", Delay), ("room_reverb", Reverb)] {
        let id = "clap:test.effect";
        let (mut s, track) = session(id, false, SOUND);
        let mut engine = hosting(track, id, plugin, &[], category);
        let bypass = |s: &mut Session, on: bool| s.track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = on;
        let mut pos = 0;
        let loud = play(&mut engine, &s, &mut pos, SOUND.div_ceil(BLOCK));
        bypass(&mut s, true);
        play(&mut engine, &s, &mut pos, 100);
        bypass(&mut s, false);
        let back = play(&mut engine, &s, &mut pos, 100);
        assert!(back < loud * 1e-3, "{plugin}: old sound at {back}, the music was at {loud}");
    }
}
