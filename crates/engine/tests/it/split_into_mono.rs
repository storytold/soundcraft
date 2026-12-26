//! Split tracks into mono without replacing the right/surround channels with channel zero.

use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::FileFormat;
use soundcraft_model::{AutoParam, ChannelFormat, Clip, Route, SendSlot, Session, SourceAudio, SourceId, SurroundPan, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

fn fixture(format: ChannelFormat, channels: usize) -> (Engine, TrackId, SourceId) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, format, Some("Original"));
    let channels = (0..channels).map(|ch| (0..256).map(|i| (ch + 1) as f32 * 0.1 + i as f32 * 0.0001).collect()).collect();
    let source = io::add_source(&mut s, "Original.wav", AudioBuffer { sample_rate: 48_000, channels }, None, FileFormat::Wav);
    s.sources[0].time_reference = 123_456;
    let mut clip = Clip::audio(s.new_clip_id(), "Edited", source, 7, 13, 47);
    clip.gain_db = -6.0;
    clip.gain_env = vec![(0, -3.0), (20, 0.0), (46, -9.0)];
    clip.fade_in.len = 5;
    clip.fade_out.len = 9;
    clip.stretch = 1.25;
    let mut second = clip.clone();
    second.id = s.new_clip_id();
    second.start = 100;
    second.content = soundcraft_model::ClipContent::Audio { source, offset: 90 };
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip, second];
    (Engine::new(s), track, source)
}

fn split(e: &mut Engine, track: TrackId) -> Vec<TrackId> {
    let result = e.execute("track.split_into_mono", &json!({"track": track.0})).unwrap();
    result["tracks"].as_array().unwrap().iter().map(|id| TrackId(id.as_u64().unwrap())).collect()
}

#[test]
fn split_into_mono_preserves_every_channel_and_clip_edit() {
    for (format, channels) in [(ChannelFormat::Stereo, 2), (ChannelFormat::Surround51, 6)] {
        let (mut e, track, source) = fixture(format, channels);
        let original = e.session().track(track).unwrap().clone();
        let audio = Arc::clone(e.session().pool.get(source).unwrap());
        let expected = soundcraft_mix::render_clips(e.session(), track, Range::new(0, 192));
        let tracks = split(&mut e, track);
        assert_eq!(tracks.len(), channels);
        assert_eq!(e.session().track(track).unwrap(), &original);
        assert!(Arc::ptr_eq(e.session().pool.get(source).unwrap(), &audio));
        // Two clips referencing the same source share one extracted source per channel.
        assert_eq!(e.session().sources.len(), 1 + channels);
        for (ch, &id) in tracks.iter().enumerate() {
            let mono = e.session().track(id).unwrap();
            assert_eq!(mono.format, ChannelFormat::Mono);
            let actual = soundcraft_mix::render_clips(e.session(), id, Range::new(0, 192));
            assert_eq!(actual[0], expected[ch], "{format:?} channel {ch}");
            let mono_source = mono.clips()[0].source().unwrap();
            assert_ne!(mono_source, source);
            assert!(mono.clips().iter().all(|clip| clip.source() == Some(mono_source)));
            let data = e.session().pool.get(mono_source).unwrap();
            assert_eq!(data.buffer.channels, vec![audio.buffer.channels[ch].clone()]);
            assert_eq!(data.peaks.len(), 1);
            let metadata = e.session().source(mono_source).unwrap();
            assert_eq!((metadata.channels, metadata.time_reference), (1, 123_456));
            assert!(metadata.unsaved);
            for (clip, original) in mono.clips().iter().zip(original.clips()) {
                let mut expected_clip = original.clone();
                expected_clip.id = clip.id;
                expected_clip.name = clip.name.clone();
                expected_clip.content = soundcraft_model::ClipContent::Audio { source: mono_source, offset: original.source_offset() };
                assert_eq!(clip, &expected_clip);
            }
        }
    }
}

#[test]
fn split_stereo_matches_the_original_mix_in_playback_and_bounce_blocks() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    let original = e.session().clone();
    let tracks = split(&mut e, track);
    assert_eq!(e.session().track(tracks[0]).unwrap().name, "Original.L");
    assert_eq!(e.session().track(tracks[1]).unwrap().name, "Original.R");
    e.session_mut().track_mut(track).unwrap().inactive = true;
    for block in [37, 512, 1024] {
        let expected = soundcraft_mix::render_range(&original, Range::new(0, 192), block);
        let actual = soundcraft_mix::render_range(e.session(), Range::new(0, 192), block);
        assert_eq!(actual, expected, "block {block}");
    }
}

#[test]
fn split_stereo_preserves_distinct_left_and_right_levels() {
    let (mut e, track, source) = fixture(ChannelFormat::Stereo, 2);
    let s = e.session_mut();
    s.pool.insert(source, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 256], vec![0.7; 256]] })));
    let clip = Clip::audio(s.new_clip_id(), "Distinct channels", source, 0, 0, 256);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
    split(&mut e, track);
    e.session_mut().track_mut(track).unwrap().inactive = true;
    let audio = soundcraft_mix::render_range(e.session(), Range::new(0, 128), 64);
    eprintln!("Split into Mono output: L={}, R={}", audio[0][64], audio[1][64]);
    assert_eq!(audio[0][64], 0.2);
    assert_eq!(audio[1][64], 0.7);
}

#[test]
fn split_sources_survive_save_and_reopen_with_distinct_audio_files() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    let tracks = split(&mut e, track);
    let (bytes, saved) = io::session_bundle(e.session()).unwrap();
    let paths: std::collections::BTreeSet<_> = saved.sources.iter().map(|source| &source.path).collect();
    assert_eq!(paths.len(), 3);
    let mut reopened = Engine::default();
    assert!(io::open_session_bytes(&mut reopened, "split.scraftz", &bytes).unwrap().is_empty());
    for id in tracks {
        let expected = soundcraft_mix::render_clips(e.session(), id, Range::new(0, 192));
        let actual = soundcraft_mix::render_clips(reopened.session(), id, Range::new(0, 192));
        assert_eq!(actual, expected);
    }
}

#[test]
fn split_tracks_and_sources_undo_and_redo_together() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    let before = e.session().clone();
    split(&mut e, track);
    let after = e.session().clone();
    assert_eq!(e.undo_history().len(), 1);
    assert!(e.undo());
    assert_eq!(e.session(), &before);
    assert!(e.redo());
    assert_eq!(e.session(), &after);
}

#[test]
fn split_reuses_a_mono_source_on_a_stereo_track() {
    let (mut e, track, source) = fixture(ChannelFormat::Stereo, 1);
    let expected = soundcraft_mix::render_clips(e.session(), track, Range::new(0, 192));
    for id in split(&mut e, track) {
        assert!(e.session().track(id).unwrap().clips().iter().all(|clip| clip.source() == Some(source)));
        assert_eq!(soundcraft_mix::render_clips(e.session(), id, Range::new(0, 192))[0], expected[0]);
    }
    assert_eq!(e.session().sources.len(), 1);
}

#[test]
fn missing_or_empty_media_refuses_the_split_without_partial_changes() {
    for empty in [false, true] {
        let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
        let missing = SourceId(9999);
        if empty {
            e.session_mut().pool.insert(missing, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![] })));
        }
        let clip = Clip::audio(e.session_mut().new_clip_id(), "Unavailable", missing, 0, 160, 16);
        e.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        let before = e.session().clone();
        let error = e.execute("track.split_into_mono", &json!({"track": track.0})).unwrap_err();
        assert!(matches!(error, soundcraft_engine::EngineError::BadParams(..)), "{error}");
        assert_eq!(e.session(), &before);
        assert!(e.undo_history().is_empty());
    }
}

/// A stereo track with a strip and automation of its own: the mix is the same after the split, with the original off.
#[test]
fn split_stereo_keeps_the_mix_of_the_track() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    e.execute("mix.new_bus", &json!({"name": "Verb", "format": "stereo"})).unwrap();
    e.execute("track.new", &json!({"kind": "aux", "format": "stereo", "name": "Return"})).unwrap();
    let aux = e.session().tracks.last().unwrap().id;
    e.execute("track.input", &json!({"tracks": [aux.0], "input": "Verb"})).unwrap();
    e.execute("mix.volume", &json!({"tracks": [track.0], "db": -12.0})).unwrap();
    e.execute("mix.send", &json!({"track": track.0, "slot": 0, "bus": "Verb", "level_db": -9.0})).unwrap();
    for (param, at, value) in
        [("volume", 0, -12.0), ("volume", 120, -3.0), ("send_a_level", 0, -20.0), ("send_a_level", 120, -5.0), ("mute", 0, 0.0), ("mute", 150, 1.0)]
    {
        e.execute("automation.set_point", &json!({"track": track.0, "param": param, "at": at, "value": value})).unwrap();
    }
    let range = Range::new(0, 192);
    let before = soundcraft_mix::render_range(e.session(), range, 64);
    assert!(before[0].iter().any(|v| v.abs() > 0.001));
    split(&mut e, track);
    e.session_mut().track_mut(track).unwrap().inactive = true;
    let after = soundcraft_mix::render_range(e.session(), range, 64);
    for (before, after) in before.iter().zip(&after) {
        assert!(before.iter().zip(after).all(|(a, b)| (a - b).abs() < 1e-5));
    }
}

/// Each side keeps its own panner and that panner's automation.
#[test]
fn split_stereo_keeps_the_pan_of_each_side() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    e.execute("mix.pan", &json!({"tracks": [track.0], "pan": -0.4, "index": 0})).unwrap();
    e.execute("automation.set_point", &json!({"track": track.0, "param": "pan2", "at": 120, "value": 0.2})).unwrap();
    let tracks = split(&mut e, track);
    let side = |i: usize| e.session().track(tracks[i]).unwrap();
    assert_eq!(side(0).mixer.pan, [-0.4]);
    assert!(side(0).automation.iter().all(|lane| lane.points.is_empty()));
    assert_eq!(side(1).mixer.pan, [1.0]);
    let lane = side(1).automation.iter().find(|lane| lane.param == AutoParam::Pan(0)).unwrap();
    assert_eq!(lane.points.last().map(|p| (p.at, p.value)), Some((120, 0.2)));
}

#[test]
fn split_tracks_stay_with_the_folder_and_vca_and_leave_plugins_behind() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    e.execute("track.move_to_new_folder", &json!({"tracks": [track.0], "name": "Keys"})).unwrap();
    let vca = e.session_mut().add_track(TrackKind::Vca, ChannelFormat::Mono, None);
    e.session_mut().track_mut(track).unwrap().mixer.vca = Some(vca.0);
    e.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "gain"})).unwrap();
    let result = e.execute("track.split_into_mono", &json!({"track": track.0})).unwrap();
    assert_eq!(result["plugins_left_out"], 1);
    let original = e.session().track(track).unwrap();
    assert!(original.folder.is_some() && original.mixer.inserts.iter().flatten().count() == 1);
    for id in result["tracks"].as_array().unwrap() {
        let mono = e.session().track(TrackId(id.as_u64().unwrap())).unwrap();
        assert_eq!((mono.folder, mono.mixer.vca, &mono.mixer.output), (original.folder, Some(vca.0), &original.mixer.output));
        assert!(mono.mixer.inserts.iter().all(Option::is_none));
    }
}

/// In a 5.1 mix the mono tracks stand where the two sides of the stereo track stood, with their share of its LFE send.
#[test]
fn split_stereo_keeps_the_surround_position() {
    for place in [json!({"y": -1.0, "lfe_db": -10.0}), json!({"x": 0.4, "y": -0.3, "lfe_db": 0.0})] {
        let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        let mut params = place.clone();
        params["tracks"] = json!([track.0]);
        e.execute("mix.surround_pan", &params).unwrap();
        // A send with a place of its own, into a 5.1 reverb bus.
        let bus = e.session_mut().add_bus("Rear Verb", ChannelFormat::Surround51);
        let aux = e.session_mut().add_track(TrackKind::Aux, ChannelFormat::Surround51, None);
        e.session_mut().track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let mixer = &mut e.session_mut().track_mut(track).unwrap().mixer;
        let mut send = SendSlot::new(Route::Bus(bus));
        send.level_db = -6.0;
        send.surround = mixer.surround.map(|p| SurroundPan { y: 0.5, ..p });
        mixer.sends[0] = Some(send);
        let range = Range::new(0, 192);
        let before = soundcraft_mix::render_range(e.session(), range, 64);
        split(&mut e, track);
        e.session_mut().track_mut(track).unwrap().inactive = true;
        let after = soundcraft_mix::render_range(e.session(), range, 64);
        assert_eq!(before.len(), 6);
        for (ch, (before, after)) in before.iter().zip(&after).enumerate() {
            assert!(before.iter().zip(after).all(|(a, b)| (a - b).abs() < 1e-4), "{place}: channel {ch}");
        }
    }
}

/// The channels of a surround track must not all reach a send's bus on the right: their sends are left out.
#[test]
fn split_surround_leaves_the_sends_behind() {
    let (mut e, track, _) = fixture(ChannelFormat::Surround51, 6);
    let bus = e.session_mut().add_bus("Verb", ChannelFormat::Stereo);
    e.session_mut().track_mut(track).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
    e.execute("automation.set_point", &json!({"track": track.0, "param": "send_a_level", "at": 120, "value": -3.0})).unwrap();
    for id in split(&mut e, track) {
        let mono = e.session().track(id).unwrap();
        assert!(mono.mixer.sends.iter().all(Option::is_none));
        assert!(mono.automation.iter().all(|lane| !matches!(lane.param, AutoParam::SendLevel(_)) || lane.points.is_empty()));
    }
}

#[test]
fn split_of_an_inactive_track_stays_silent() {
    let (mut e, track, _) = fixture(ChannelFormat::Stereo, 2);
    e.execute("track.make_inactive", &json!({"tracks": [track.0], "inactive": true})).unwrap();
    split(&mut e, track);
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, 192), 64);
    assert!(mix.iter().flatten().all(|x| *x == 0.0));
}
