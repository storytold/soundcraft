//! A CleanQ solo left on a band that a command frees is no solo: every band plays again.

use serde_json::json;
use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};
use soundcraft_time::Range;

/// A stereo track playing a 100 Hz tone through a CleanQ in slot 0; the rendered mix's level over
/// its second half, in dB, after `edit` runs.
fn level_after(params: serde_json::Value, edit: Option<serde_json::Value>) -> f32 {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize;
    let tone: Vec<f32> = (0..frames).map(|i| 0.25 * (std::f32::consts::TAU * 100.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![tone.clone(), tone] };
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Tone"));
    let source = soundcraft_engine::io::add_source(s, "tone", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "tone", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    e.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "cleanq", "params": params})).unwrap();
    if let Some(edit) = edit {
        e.execute("mix.insert_params", &json!({"track": track.0, "slot": 0, "params": edit})).unwrap();
    }
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, frames as i64), 1024);
    let tail = &mix[0][frames / 2..];
    20.0 * (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt().max(1e-9).log10()
}

#[test]
fn freeing_the_soloed_band_by_command_lets_every_band_play() {
    let bands = json!({"b01_on": 2.0, "b01_freq": 1000.0, "b01_q": 4.0, "b02_on": 2.0, "b02_type": 1.0, "b02_freq": 100.0, "b02_gain": 6.0});
    let mut soloed = bands.clone();
    soloed["solo"] = json!(1.0);
    let open = level_after(bands.clone(), None);
    assert!(level_after(soloed.clone(), None) < open - 20.0, "band 1's solo hides 100 Hz");
    let freed = level_after(soloed, Some(json!({"b01_on": 0.0})));
    let mut unsoloed_free = bands;
    unsoloed_free["b01_on"] = json!(0.0);
    let want = level_after(unsoloed_free, None);
    assert!((freed - want).abs() < 0.1, "with band 1 freed, band 2 plays as if nothing were soloed: {freed} dB, not {want} dB");
}

/// A mono track playing a `hz` tone through a CleanQ in slot 0, with `band` held soloed by
/// `mix.insert_audition` (what the editor's Alt and Sweep start); the level of the mix's second
/// half against the tone's, in dB.
fn mono_level(params: serde_json::Value, band: Option<f32>, hz: f32) -> f32 {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize;
    let tone: Vec<f32> = (0..frames).map(|i| 0.25 * (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![tone.clone()] };
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Tone"));
    let source = soundcraft_engine::io::add_source(s, "tone", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "tone", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    e.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "cleanq", "params": params})).unwrap();
    if let Some(band) = band {
        e.execute("mix.insert_audition", &json!({"track": track.0, "insert": 0, "band": band})).unwrap();
    }
    let block = 512;
    let mut mix = soundcraft_mix::MixEngine::new(sr as f32, block);
    mix.set_offline(true);
    mix.set_auditions(e.auditions());
    let mut out = vec![vec![0.0f32; block]; 2];
    let mut left = Vec::with_capacity(frames);
    for pos in (0..frames).step_by(block) {
        let n = block.min(frames - pos);
        mix.render(e.session(), pos as i64, n, &mut out);
        left.extend_from_slice(&out[0][..n]);
    }
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt().max(1e-9);
    20.0 * (rms(&left[frames / 2..]) / rms(&tone[frames / 2..])).log10()
}

/// On a mono track a band placed Left or Right acts on the one channel, so holding it soloed
/// from the editor plays its region, not silence, and still hides what lies outside it.
#[test]
fn auditioning_a_one_sided_band_on_a_mono_track_plays_its_region() {
    for place in [1.0, 2.0] {
        let bell = json!({"b01_on": 2.0, "b01_freq": 1000.0, "b01_gain": 6.0, "b01_q": 2.0, "b01_place": place});
        let open = mono_level(bell.clone(), None, 100.0);
        let centre = mono_level(bell.clone(), Some(1.0), 1000.0);
        let outside = mono_level(bell, Some(1.0), 100.0);
        assert!(centre > -3.0, "place {place}: the auditioned band's centre plays at {centre} dB");
        assert!(outside < open - 20.0, "place {place}: the audition leaves 100 Hz at {outside} dB (open {open} dB)");
    }
}
