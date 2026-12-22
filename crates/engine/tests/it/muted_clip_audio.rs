//! A mute is a switch: what a command makes of a muted clip still has the clip's audio.

use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, TrackKind};
use soundcraft_time::Range;

/// A muted clip of a steady level on a mono track.
fn muted_clip() -> (Engine, ClipId) {
    let mut e = Engine::default();
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Take"));
    let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
    let source = soundcraft_engine::io::add_source(s, "take", buf, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip { muted: true, ..Clip::audio(id, "Take", source, 0, 0, 4_800) });
    (e, id)
}

#[test]
fn a_muted_clip_that_gets_new_audio_can_be_unmuted() {
    for (command, mut params) in
        [("clip.gain_render", json!({})), ("clip.effects_render", json!({})), ("audiosuite.process", json!({"process": "reverse"}))]
    {
        let (mut e, id) = muted_clip();
        let track = e.session().tracks[0].id;
        let old = e.session().tracks[0].clips()[0].source();
        params["clips"] = json!([id.0]);
        e.execute(command, &params).unwrap();
        let clip = &e.session().tracks[0].clips()[0];
        assert!(clip.muted && clip.source() != old, "{command}: new audio, still muted");
        e.session_mut().find_clip_mut(id).unwrap().muted = false;
        let heard = soundcraft_mix::render_clips(e.session(), track, Range::new(0, 4_800));
        assert!(heard[0].iter().all(|x| (x - 0.25).abs() < 1e-4), "{command}: {:?}", &heard[0][..4]);
    }
}

#[test]
fn a_muted_clip_is_exported_with_its_audio() {
    let (mut e, id) = muted_clip();
    let dir = std::env::temp_dir().join(format!("sc-export-muted-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    e.execute("file.export_clips", &json!({"dir": dir, "clips": [id.0]})).unwrap();
    let file = std::fs::read(dir.join("Take.wav")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let (_, audio) = craft_audio::decode(&file, None).unwrap();
    assert!(audio.channels[0].iter().all(|x| (x - 0.25).abs() < 1e-3), "{:?}", &audio.channels[0][..4]);
}
