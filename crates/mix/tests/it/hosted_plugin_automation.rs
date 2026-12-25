//! Automation reaches a hosted plug-in end to end: a session with the VST3 fixture's gain plug-in
//! on an insert and a lane for its Gain parameter renders at the level the lane asks for.
#[path = "../../../vst3-host/tests/common/fixture.rs"]
mod common;

use craft_audio::AudioBuffer;
use soundcraft_mix::render_range;
use soundcraft_model::{ChannelFormat, Clip, Insert, Route, Session, SourceAudio, SourceId, TrackId, TrackKind, parse_auto_param};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: usize = 4096;
const HALF: usize = LEN / 2;
const DC: f32 = 0.25;

fn gain_id() -> String {
    let found = soundcraft_vst3_host::scan_paths(&[common::fixture_dir().to_path_buf()]);
    found.into_iter().find(|d| d.name == "Fixture Gain").expect("fixture").id
}

/// A mono track playing a constant `DC` through Fixture Gain on insert A, panned center.
fn session() -> (Session, TrackId) {
    let mut s = Session::default();
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![DC; LEN]] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Source"));
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(1), 0, 0, LEN as i64));
    tr.mixer.output = Route::Main;
    tr.mixer.inserts[0] = Some(Insert::new(gain_id()));
    (s, t)
}

fn level(out: &[Vec<f32>], at: usize) -> f32 {
    out[0][at].abs()
}

#[test]
fn a_gain_lane_drives_the_hosted_plugin() {
    let (s, _) = session();
    let flat = render_range(&s, Range::new(0, LEN as i64), 256);
    let unity = level(&flat, HALF);
    assert!(unity > 0.01, "the fixture passes audio: {unity}");

    // The engine resolves names to ids before they reach the model; the mix matches ids.
    let key = "plugin:a:7";
    let (mut s, t) = session();
    let param = parse_auto_param(key).unwrap_or_else(|| panic!("{key} parses"));
    let lane = s.track_mut(t).unwrap().lane_mut(&param);
    // Normalized 0.5 is the fixture's unity gain; 0.25 halves it.
    lane.set_point(0, 0.25);
    lane.set_point(HALF as i64 - 1, 0.25);
    lane.set_point(HALF as i64, 0.5);
    for block in [64, 256, 1000] {
        let out = render_range(&s, Range::new(0, LEN as i64), block);
        let (low, high) = (level(&out, HALF / 2), level(&out, HALF + HALF / 2));
        assert!((low - unity / 2.0).abs() < 1e-4, "block {block}: first half at half gain: {low} vs {unity}");
        assert!((high - unity).abs() < 1e-4, "block {block}: second half back at unity: {high} vs {unity}");
    }
}

/// The mono `DC` track and a "Key" bus that a second track plays 0.5 into, with `plugin` on the
/// first one's insert A.
fn keyed_session(plugin: &str) -> (Session, TrackId, soundcraft_model::BusId) {
    let mut s = Session::default();
    let bus = s.add_bus("Key", ChannelFormat::Stereo);
    let mut add = |name: &str, source: u64, x: f32| {
        s.pool.insert(SourceId(source), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![x; LEN]; 2] })));
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, SourceId(source), 0, 0, LEN as i64));
        t
    };
    let (bass, kick) = (add("Bass", 1, DC), add("Kick", 2, 0.5));
    s.track_mut(kick).unwrap().mixer.output = Route::Bus(bus);
    s.track_mut(bass).unwrap().mixer.inserts[0] = Some(Insert::new(plugin));
    (s, bass, bus)
}

#[test]
fn a_bus_keys_a_hosted_plugin_and_a_missing_one_keeps_its_key() {
    let found = soundcraft_vst3_host::scan_paths(&[common::fixture_dir().to_path_buf()]);
    let id = |name: &str| found.iter().find(|d| d.name == name).expect("fixture").id.clone();
    let play = |plugin: &str, keyed: bool| {
        let (mut s, bass, bus) = keyed_session(plugin);
        s.track_mut(bass).unwrap().mixer.inserts[0].as_mut().unwrap().key = keyed.then_some(bus);
        level(&render_range(&s, Range::new(0, LEN as i64), 256), HALF)
    };
    let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
    // The fixture halves its output while its key input is on, then takes the key's level off.
    let duck = id("Fixture Duck");
    let plain = play(&duck, false);
    assert!(plain > 0.01, "the fixture passes audio: {plain}");
    let keyed = play(&duck, true);
    assert!(keyed > 0.0 && keyed < plain / 2.0 - 1e-3, "the key ducks it: {keyed} vs {plain}");
    // No key input, or no plugin at all: a key in the session changes nothing.
    for other in [id("Fixture Gain"), "vst3:00000000000000000000000000000009".to_string(), "clap:not.installed".to_string()] {
        assert!(near(play(&other, true), play(&other, false)), "{other}");
    }

    // A stereo key input gets a surround key folded down: a kick in the centre ducks both sides.
    let surround = |x: f32| {
        let (mut s, bass, _) = keyed_session(&duck);
        let bus = s.add_bus("Surround Key", ChannelFormat::Surround51);
        let kick = s.tracks.iter().find(|t| t.name == "Kick").unwrap().id;
        let centre = ChannelFormat::Surround51.speakers().iter().position(|p| *p == soundcraft_model::Speaker::C).unwrap();
        let mut channels = vec![vec![0.0; LEN]; 6];
        channels[centre] = vec![x; LEN];
        s.pool.insert(SourceId(2), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
        let k = s.track_mut(kick).unwrap();
        k.format = ChannelFormat::Surround51;
        k.mixer.output = Route::Bus(bus);
        s.track_mut(bass).unwrap().mixer.inserts[0].as_mut().unwrap().key = Some(bus);
        render_range(&s, Range::new(0, LEN as i64), 256)
    };
    let (silent, centre) = (surround(0.0), surround(0.5));
    for side in 0..2 {
        let (a, b) = (centre[side][HALF].abs(), silent[side][HALF].abs());
        assert!(a > 0.0 && a < b - 1e-3, "side {side}: {a} vs {b}");
    }

    // An engine that is running hears the key come and go.
    let (mut s, bass, bus) = keyed_session(&duck);
    let mut eng = soundcraft_mix::MixEngine::new(48_000.0, 256);
    let mut played = Vec::new();
    for (i, key) in [None, None, Some(bus), Some(bus), None, None].into_iter().enumerate() {
        s.track_mut(bass).unwrap().mixer.inserts[0].as_mut().unwrap().key = key;
        let mut out = vec![vec![0.0; 256]; 2];
        eng.render(&s, i as i64 * 256, 256, &mut out);
        played.push(level(&out, 255));
    }
    assert!(near(played[1], plain) && near(played[3], keyed) && near(played[5], plain), "{played:?}: {plain}, then {keyed}, then {plain}");
}
