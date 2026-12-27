//! A built-in plugin follows its automation inside the block, so what a lane does to the sound
//! doesn't depend on the block size: playback at any buffer size and a bounce sound the same.

use craft_audio::AudioBuffer;
use soundcraft_midi::{Note, Sequence};
use soundcraft_mix::render_range;
use soundcraft_model::{
    AutoParam, AutomationPoint, ChannelFormat, Clip, INSTRUMENT_AUTO_SLOT, Insert, Session, SourceAudio, SourceId, TrackId, TrackKind,
};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: i64 = 12_000;

/// Everything the lane does, in one: a ramp, a hold, and a jump that is on no grid.
fn moves(from: f32, to: f32) -> [(i64, f32); 4] {
    [(1_000, from), (5_030, to), (8_001, to), (8_002, from)]
}

fn automate(s: &mut Session, t: TrackId, slot: u8, param: &str, points: &[(i64, f32)]) {
    let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Plugin { slot, param: param.into() });
    lane.points = points.iter().map(|&(at, value)| AutomationPoint { at, value }).collect();
}

/// A stereo track that plays a constant through `plugin` on insert A.
fn with_insert(plugin: &str) -> (Session, TrackId) {
    let mut s = Session::default();
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; LEN as usize]; 2] };
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(audio)));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(1), 0, 0, LEN));
    tr.mixer.inserts[0] = Some(Insert::new(plugin));
    (s, t)
}

/// Asserts that the session renders the same in small, odd and large blocks, and returns it.
fn same_in_any_block(s: &Session) -> Vec<Vec<f32>> {
    let whole = render_range(s, Range::new(0, LEN), 1024);
    for block in [16, 100, 256] {
        let out = render_range(s, Range::new(0, LEN), block);
        for (i, (a, b)) in whole.iter().zip(&out).flat_map(|(a, b)| a.iter().zip(b).enumerate()) {
            assert!((a - b).abs() < 1e-5, "block {block}, sample {i}: {b} vs {a}");
        }
    }
    whole
}

#[test]
fn an_insert_follows_its_lane_inside_the_block() {
    let (mut s, t) = with_insert("gain");
    automate(&mut s, t, 0, "gain", &moves(-24.0, 0.0));
    let out = same_in_any_block(&s);
    let left = &out[0];
    assert!(left[3_000..5_000].windows(65).step_by(64).all(|w| w[64] > w[0]), "the level rises all along the ramp");
    assert!(left[8_000] < left[8_001] && left[8_004] < left[8_001], "the jump begins on its own sample");
}

#[test]
fn a_tempo_synced_plugin_keeps_its_place_in_the_song() {
    let (mut s, t) = with_insert("auto_pan");
    // On the beat clock, where it is in its cycle comes from the song's position.
    let params = &mut s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params;
    params.extend([("trigger".into(), 2.0), ("link_tempo".into(), 1.0), ("duration".into(), 0.0)]);
    automate(&mut s, t, 0, "width", &moves(0.0, 100.0));
    same_in_any_block(&s);
}

#[test]
fn a_master_insert_follows_its_lane_inside_the_block() {
    let (mut s, _) = with_insert("trim");
    let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(m).unwrap().mixer.inserts[0] = Some(Insert::new("gain"));
    automate(&mut s, m, 0, "gain", &moves(-24.0, 0.0));
    same_in_any_block(&s);
}

#[test]
fn an_instrument_follows_its_lane_and_keeps_its_notes_in_place() {
    // A mono MIDI track renders its instrument in stereo and folds it.
    for format in [ChannelFormat::Stereo, ChannelFormat::Mono] {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Instrument, format, None);
        let mut seq = Sequence::default();
        for (i, pitch) in [60, 64, 67, 72].into_iter().enumerate() {
            seq.notes.push(Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start: i as i64 * 97, length: 90 });
        }
        let clip = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::midi(clip, "notes", 0, LEN, seq));
        tr.instrument = Some(Insert::new("subtractive_synth"));
        automate(&mut s, t, INSTRUMENT_AUTO_SLOT, "level", &moves(-24.0, 0.0));
        let out = same_in_any_block(&s);
        assert!(out[0].iter().any(|x| x.abs() > 0.01), "the notes sound");
    }
}

/// The steps are those of the sound, not of the playhead: a plugin that makes it late, by no whole number
/// of blocks or steps, moves nothing.
#[test]
fn a_lane_acts_on_the_same_sound_behind_a_plugin_that_is_late() {
    for on_master in [false, true] {
        let (mut s, mut t) = with_insert("trim");
        if on_master {
            t = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        }
        s.track_mut(t).unwrap().mixer.inserts[1] = Some(Insert::new("gain"));
        // From the gain's default, or it would still glide there at the start, with or without sound.
        automate(&mut s, t, 1, "gain", &moves(0.0, -24.0));
        let prompt = same_in_any_block(&s);
        let mut delay = Insert::new("compressor");
        delay.params.extend([("ratio".into(), 1.0), ("lookahead".into(), 100.0 / 48.0)]);
        s.track_mut(t).unwrap().mixer.inserts[0] = Some(delay);
        let late = same_in_any_block(&s);
        for (i, (a, b)) in prompt.iter().zip(&late).flat_map(|(a, b)| a.iter().zip(b).enumerate()) {
            assert!((a - b).abs() < 1e-4, "on the Master: {on_master}, sample {i}: {b} vs {a}");
        }
    }
}

/// Delay compensation follows a plugin's latency from block to block, so a lane that moves it may
/// not move it inside one.
#[test]
fn a_moving_latency_stays_in_time_with_the_rest_of_the_mix() {
    let (mut s, t) = with_insert("compressor");
    let wave = |i: i64| ((i * i) as f32 * 1e-6).sin() * 0.25;
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![(0..LEN).map(wave).collect(); 2] };
    s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(audio)));
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().params.insert("ratio".into(), 1.0);
    automate(&mut s, t, 0, "lookahead", &[(0, 10.0), (8_001, 10.0), (8_002, 0.0)]);
    let dry = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let tr = s.track_mut(dry).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "dry", SourceId(1), 0, 0, LEN));
    tr.mixer.phase_invert = true;
    let out = render_range(&s, Range::new(0, LEN), 1024);
    assert!(out[0][3_000..11_000].iter().all(|x| x.abs() < 1e-4), "the dry copy still cancels it");
}
