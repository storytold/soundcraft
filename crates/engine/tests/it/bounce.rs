//! Bounces stream the main mix or a bus to their file, exactly as rendered in memory.

use craft_audio::{BitDepth, EncodeOptions};

use soundcraft_engine::io::{Bounce, bounce_stems};
use soundcraft_model::FileFormat;
use soundcraft_time::Range;
use std::path::PathBuf;

#[test]
fn float_bounce_preserves_headroom_and_reports_the_written_levels() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize + 17;
    let samples: Vec<f32> = (0..frames).map(|i| 1.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    // A new track has no inserts, so no limiter can mask encoder clipping.
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Headroom"));
    let source = soundcraft_engine::io::add_source(s, "headroom", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "headroom", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, frames as i64), 1024);
    assert!(soundcraft_dsp::offline::peak(&mix) > 1.0);
    let dir = scratch("bounce-float-headroom");
    for extension in ["wav", "aiff"] {
        for normalize in [false, true] {
            let path = dir.join(format!("Mix.{extension}"));
            let result = e
                .execute(
                    "file.bounce_mix",
                    &serde_json::json!({
                        "path": path, "bit_depth": "32f", "dither": false, "normalize": normalize,
                        "start": 0, "end": frames,
                    }),
                )
                .unwrap();
            let bytes = std::fs::read(&path).unwrap();
            let (_, file) = craft_audio::decode(&bytes, None).unwrap();
            let mut expected = mix.clone();
            if normalize {
                soundcraft_dsp::offline::normalize(&mut expected, -0.1, false);
                assert!(file.peak() < 1.0);
            } else {
                assert!(file.peak() > 1.0, "{extension}: headroom was clipped");
            }
            assert_eq!(file.channels, expected, "{extension}, normalize={normalize}");
            let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(sr as f32, file.channels.len());
            meter.process(&file.channels, file.frames());
            for (key, value) in [
                ("peak_db", soundcraft_dsp::offline::peak_db(&file.channels)),
                ("lufs", meter.integrated_lufs()),
                ("true_peak_db", meter.true_peak_db()),
            ] {
                assert_eq!(result[key].as_f64(), Some(f64::from(value)), "{extension}, normalize={normalize}, {key}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn an_integer_bounce_reports_the_levels_of_the_clipped_file() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize;
    let samples: Vec<f32> = (0..frames).map(|i| 1.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Hot"));
    let source = soundcraft_engine::io::add_source(s, "hot", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "hot", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, frames as i64), 1024);
    assert!(soundcraft_dsp::offline::peak(&mix) > 1.0);
    let dir = scratch("bounce-int-clipped");
    let path = dir.join("Mix.wav");
    let r = e.execute("file.bounce_mix", &serde_json::json!({"path": path, "bit_depth": 16, "dither": false, "start": 0, "end": frames})).unwrap();
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    assert!(file.peak() <= 1.0);
    let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(sr as f32, file.channels.len());
    meter.process(&file.channels, file.frames());
    for (key, value, tolerance) in [
        ("peak_db", soundcraft_dsp::offline::peak_db(&file.channels), 0.01),
        ("lufs", meter.integrated_lufs(), 0.05),
        ("true_peak_db", meter.true_peak_db(), 0.05),
    ] {
        let reported = r[key].as_f64().unwrap();
        assert!((reported - f64::from(value)).abs() < tolerance, "{key}: reported {reported}, file {value}");
    }
    assert!(r["peak_db"].as_f64().unwrap() <= 0.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bounces_write_exactly_the_mix_and_report_its_levels() {
    let e = soundcraft_engine::demo::demo_engine();
    let s = e.session();
    let dir = scratch("bounce-exact");
    let path = dir.join("Mix.wav");
    let r = Range::new(s.sample_rate.samples(10.0) + 7, s.sample_rate.samples(13.0));
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let verb = s.bus_by_name("Verb").unwrap().id;
    for bus in [None, Some(verb)] {
        let mut mix = match bus {
            Some(b) => soundcraft_mix::render_bus(s, b, r, 1024),
            None => soundcraft_mix::render_range(s, r, 1024),
        };
        assert!(mix.iter().flatten().any(|v| v.abs() > 1e-3), "{bus:?}");
        for normalize in [false, true] {
            let mut bounce = Bounce::new(e.session_arc(), &path, r, &opts, bus, normalize, false).unwrap();
            let mut progress = vec![bounce.progress()];
            let done = loop {
                if let Some(done) = bounce.step(|| false).unwrap() {
                    break done;
                }
                progress.push(bounce.progress());
            };
            let last = progress[progress.len() - 1];
            assert!(progress.len() > 100 && progress.is_sorted() && progress[0] < 0.01 && last > 0.99 && last <= 1.0, "{progress:?}");
            if normalize {
                soundcraft_dsp::offline::normalize(&mut mix, -0.1, false);
            }
            let bytes = std::fs::read(&path).unwrap();
            let (_, file) = craft_audio::decode(&bytes, None).unwrap();
            assert_eq!(file.channels, mix, "{bus:?} normalize: {normalize}");
            let mut lm = soundcraft_dsp::meter::LoudnessMeter::new(s.sample_rate.as_f64() as f32, mix.len());
            lm.process(&mix, mix[0].len());
            let levels = (soundcraft_dsp::offline::peak_db(&mix), lm.integrated_lufs(), lm.true_peak_db());
            assert_eq!((done.bytes, (done.peak_db, done.lufs, done.true_peak_db)), (bytes.len() as u64, levels));
        }
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bounce_too_big_for_its_format_fails_and_keeps_the_old_file() {
    let e = soundcraft_engine::demo::demo_engine();
    let s = e.session();
    let dir = scratch("bounce-too-big");
    let path = dir.join("Mix.aif");
    std::fs::write(&path, b"old").unwrap();
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Float32);
    let err = Bounce::new(e.session_arc(), &path, Range::new(0, s.sample_rate.samples(3.9 * 3600.0)), &opts, None, false, false).err().unwrap();
    assert!(err.to_string().contains("4 GiB"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let err = bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, s.sample_rate.samples(4.1 * 3600.0)), &opts).unwrap_err();
    assert!(err.to_string().contains("4 hours"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A WAV bounce is a Broadcast Wave stamped with where it starts on the session's timecode (`bext`
/// TimeReference, samples since midnight), as other DAWs write it, so post tools can place it.
#[test]
fn wav_bounces_carry_their_timecode_position_as_a_bwf_time_reference() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let sr = u64::from(e.session().sample_rate.hz());
    // The session starts at 01:00:00:00; the bounce at 2 s into it.
    e.session_mut().timecode_start = (3600 * sr) as i64;
    let (start, end) = (2 * sr, 3 * sr);
    let dir = scratch("bounce-bext");
    let stamp = |path: &std::path::Path| {
        let ext = path.extension().and_then(|x| x.to_str());
        craft_audio::probe(&std::fs::read(path).unwrap(), ext).unwrap().bwf.map(|b| b.time_reference)
    };
    let mix = dir.join("Mix.wav");
    e.execute("file.bounce_mix", &serde_json::json!({"path": mix, "start": start, "end": end})).unwrap();
    assert_eq!(stamp(&mix), Some(3600 * sr + start), "mix");
    let stems = dir.join("stems");
    let files = e.execute("file.bounce_stems", &serde_json::json!({"dir": stems, "start": start, "end": end})).unwrap();
    let files = files["files"].as_array().unwrap();
    assert!(!files.is_empty());
    for f in files {
        let f = std::path::PathBuf::from(f.as_str().unwrap());
        assert_eq!(stamp(&f), Some(3600 * sr + start), "{}", f.display());
    }
    // A session that starts at zero still says where the bounce starts.
    e.session_mut().timecode_start = 0;
    e.execute("file.bounce_mix", &serde_json::json!({"path": mix, "start": start, "end": end})).unwrap();
    assert_eq!(stamp(&mix), Some(start));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A pre-fader send keeps sending when its track is soloed out, so a stem must not pick up what
/// another track sends to a return it shares: a silent track's stem stays silent.
#[test]
fn a_silent_tracks_stem_stays_silent_when_another_track_sends_pre_fader_to_a_shared_return() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize / 4;
    let samples: Vec<f32> = (0..frames).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let drums = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Drums"));
    let vocal = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Vocal"));
    let source = soundcraft_engine::io::add_source(s, "drums", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "drums", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, drums, clip);
    let verb = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    let ret = s.track_mut(ret).unwrap();
    ret.mixer.input = soundcraft_model::Route::Bus(verb);
    ret.mixer.output = soundcraft_model::Route::Main;
    for id in [drums, vocal] {
        let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(verb));
        send.level_db = 0.0;
        send.pre_fader = true;
        s.track_mut(id).unwrap().mixer.sends[0] = Some(send);
    }
    let dir = scratch("bounce-stems-shared-return");
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let files = bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, frames as i64), &opts).unwrap();
    let peak_of = |name: &str| {
        let path = files.iter().find(|f| f.ends_with(&format!("{name}.wav"))).unwrap();
        craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.peak()
    };
    assert!(peak_of("Drums") > 0.01, "the Drums stem has its audio");
    assert_eq!(peak_of("Vocal"), 0.0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An aux that makes sound of its own (a Signal Generator insert) and sends pre-fader to a return
/// is solo-muted in every stem that does not feed it, so it must not put its signal into them.
#[test]
fn a_stem_does_not_pick_up_the_pre_fader_send_of_a_solo_muted_aux() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize / 4;
    let samples: Vec<f32> = (0..frames).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let drums = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Drums"));
    let vocal = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Vocal"));
    let source = soundcraft_engine::io::add_source(s, "drums", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "drums", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, drums, clip);
    let verb = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    let ret = s.track_mut(ret).unwrap();
    ret.mixer.input = soundcraft_model::Route::Bus(verb);
    ret.mixer.output = soundcraft_model::Route::Main;
    let tone = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Tone"));
    let tone = s.track_mut(tone).unwrap();
    tone.mixer.inserts[0] = Some(soundcraft_model::Insert::new("signal_generator"));
    tone.mixer.output = soundcraft_model::Route::None;
    let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(verb));
    send.level_db = 0.0;
    send.pre_fader = true;
    tone.mixer.sends[0] = Some(send.clone());
    // The silent Vocal track also feeds the return, so the return sounds in its stem.
    for id in [drums, vocal] {
        s.track_mut(id).unwrap().mixer.sends[0] = Some(send.clone());
    }
    let dir = scratch("bounce-stems-aux-send");
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let files = bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, frames as i64), &opts).unwrap();
    let peak_of = |name: &str| {
        let path = files.iter().find(|f| f.ends_with(&format!("{name}.wav"))).unwrap();
        craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.peak()
    };
    assert!(peak_of("Drums") > 0.01, "the Drums stem has its audio");
    assert_eq!(peak_of("Vocal"), 0.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropping_an_unfinished_bounce_cancels_it_and_keeps_the_old_file() {
    let e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-cancel");
    let path = dir.join("Mix.wav");
    std::fs::write(&path, b"old").unwrap();
    let mut bounce = Bounce::new(e.session_arc(), &path, Range::new(0, 48_000), &EncodeOptions::default(), None, false, false).unwrap();
    assert_eq!(bounce.step(|| false).unwrap(), None);
    assert!(dir.join("Mix.wav.part").exists());
    drop(bounce);
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

const PINNED: [[u32; 3]; 2] = [[0xc195_6706, 0xc093_0031, 0xc093_0031], [0xc162_e790, 0xbdcc_ccbf, 0xbdcc_ccbf]];

#[test]
fn demo_bounce_levels_are_pinned() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-demo-pinned");
    let mut got = Vec::new();
    for (name, extra) in [("Mix.wav", serde_json::json!({})), ("Norm.wav", serde_json::json!({"normalize": true, "bit_depth": 16}))] {
        let path = dir.join(name);
        let mut p = serde_json::json!({"path": path, "start": 1_296_000, "end": 1_440_000});
        if let (Some(m), Some(x)) = (p.as_object_mut(), extra.as_object()) {
            m.extend(x.clone());
        }
        let r = e.execute("file.bounce_mix", &p).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 44, "{name} has audio");
        let level = |k: &str| r[k].as_f64().unwrap() as f32;
        got.push([level("lufs"), level("true_peak_db"), level("peak_db")]);
    }
    let _ = std::fs::remove_dir_all(&dir);
    for (g, pin) in got.iter().zip(PINNED) {
        assert!(g.iter().zip(pin).all(|(v, p)| (v - f32::from_bits(p)).abs() < 1e-3), "{got:?}");
    }
}

/// The loudness a playback engine measures while it plays a range (issue #1633) is the loudness
/// the bounce of that range reports, whatever the device's block size.
#[test]
fn loudness_measured_while_playing_matches_the_bounce_report() {
    let e = soundcraft_engine::demo::demo_engine();
    let s = e.session();
    let dir = scratch("bounce-live-loudness");
    let r = Range::new(s.sample_rate.samples(10.0), s.sample_rate.samples(16.0));
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let mut bounce = Bounce::new(e.session_arc(), &dir.join("Mix.wav"), r, &opts, None, false, false).unwrap();
    let done = loop {
        if let Some(done) = bounce.step(|| false).unwrap() {
            break done;
        }
    };
    assert!(done.lufs > -60.0 && done.true_peak_db > -60.0, "the range is not silent: {} LUFS, {} dBTP", done.lufs, done.true_peak_db);
    for block in [64usize, 480, 512] {
        let mut live = soundcraft_mix::MixEngine::new(s.sample_rate.as_f64() as f32, 512);
        live.measure_loudness(true);
        let mut out = vec![vec![0.0f32; 512]; soundcraft_mix::main_channels(s)];
        let mut pos = r.start;
        while pos < r.end {
            let n = block.min(usize::try_from(r.end - pos).unwrap());
            live.render(s, pos, n, &mut out);
            pos += n as i64;
        }
        let l = live.main_loudness;
        assert!((l.integrated_lufs - done.lufs).abs() < 0.05, "block {block}: integrated {} against the bounce's {}", l.integrated_lufs, done.lufs);
        assert!(
            (l.true_peak_db - done.true_peak_db).abs() < 0.05,
            "block {block}: true peak {} against the bounce's {}",
            l.true_peak_db,
            done.true_peak_db
        );
        assert!(l.max_momentary_lufs >= l.momentary_lufs && l.short_term_lufs > -60.0, "{l:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A main format with as many channels in another layout (7.1.2 to 5.1.4) is another programme: the live
/// measurement starts again, as it does when the channel count changes.
#[test]
fn loudness_starts_again_when_the_main_format_changes_at_the_same_channel_count() {
    let mut e = soundcraft_engine::demo::demo_engine();
    e.execute("setup.main_format", &serde_json::json!({"format": "7.1.2"})).unwrap();
    let rate = e.session().sample_rate;
    let mut live = soundcraft_mix::MixEngine::new(rate.as_f64() as f32, 512);
    live.measure_loudness(true);
    let mut out = vec![vec![0.0f32; 512]; soundcraft_mix::main_channels(e.session())];
    assert_eq!(out.len(), 10);
    let mut pos = rate.samples(10.0);
    for _ in 0..100 {
        live.render(e.session(), pos, 512, &mut out);
        pos += 512;
    }
    assert!(live.main_loudness.integrated_lufs > -60.0, "{:?}", live.main_loudness);
    // An edit that keeps the format keeps the measurement.
    live.sync(e.session());
    assert!(live.main_loudness.integrated_lufs > -60.0);
    e.execute("setup.main_format", &serde_json::json!({"format": "5.1.4"})).unwrap();
    assert_eq!(soundcraft_mix::main_channels(e.session()), 10);
    live.sync(e.session());
    assert_eq!(live.main_loudness, soundcraft_mix::Loudness::default());
}

#[test]
fn bounce_delivery_rate_leaves_default_and_session_unchanged() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let sr = e.session().sample_rate.hz();
    let before = e.session_arc();
    let dir = scratch("bounce-delivery-rate");
    for normalize in [false, true] {
        let mut outcomes = Vec::new();
        for explicit in [false, true] {
            let path = dir.join(format!("default-{normalize}-{explicit}.wav"));
            let mut p = serde_json::json!({
                "path": path, "bit_depth": "32f", "dither": false,
                "normalize": normalize, "start": 1001, "end": 14003,
            });
            if explicit {
                p["sample_rate"] = serde_json::json!(sr);
            }
            let mut result = e.execute("file.bounce_mix", &p).unwrap();
            result.as_object_mut().unwrap().remove("path");
            outcomes.push((std::fs::read(&path).unwrap(), result));
        }
        assert_eq!(outcomes[0], outcomes[1]);
    }
    assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn converted_bounce_preserves_channels_output_meter_and_timecode() {
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    let rate = 48_000u32;
    let mut e = soundcraft_engine::Engine::default();
    let s = e.session_mut();
    s.timecode_start = i64::from(rate) * 60;
    s.outputs[0].format = ChannelFormat::Surround60;
    let n = rate as usize + 7;
    let channels: Vec<Vec<f32>> = (0..6)
        .map(|ch| {
            (0..n).map(|i| (std::f32::consts::TAU * (220.0 + ch as f32 * 71.0) * i as f32 / rate as f32).sin() * (ch + 1) as f32 / 24.0).collect()
        })
        .collect();
    let id = soundcraft_engine::io::add_source(s, "synthetic", craft_audio::AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Surround60, Some("Test"));
    let c = Clip::audio(s.new_clip_id(), "Test", id, 0, 0, i64::try_from(n).unwrap());
    soundcraft_engine::edit::place_clip(s, t, c);
    let dir = scratch("bounce-converted-surround");
    let path = dir.join("Converted.wav");
    let delivery = 44_100;
    let from = 1001i64;
    let to = 46_813i64;
    let result = e
        .execute(
            "file.bounce_mix",
            &serde_json::json!({
                "path":path, "sample_rate":delivery, "start":from, "end":to, "bit_depth":"32f", "dither":false, "normalize":true,
            }),
        )
        .unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let (_, decoded) = craft_audio::decode(&bytes, Some("wav")).unwrap();
    let info = craft_audio::probe(&bytes, Some("wav")).unwrap();
    let convert = |count: i64| u64::try_from((count * i64::from(delivery) + i64::from(rate / 2)) / i64::from(rate)).unwrap();
    assert_eq!(decoded.sample_rate, delivery);
    assert_eq!(decoded.frames() as u64, convert(to - from));
    assert_eq!(result["frames"].as_u64(), Some(decoded.frames() as u64));
    assert_eq!(info.bwf.unwrap().time_reference, convert(i64::from(rate) * 60 + from));
    assert_eq!(decoded.channels.len(), 6);
    let peaks: Vec<_> = decoded.channels.iter().map(|ch| ch.iter().fold(0.0f32, |m, v| m.max(v.abs()))).collect();
    assert!(peaks.windows(2).all(|p| p[1] > p[0]));
    assert!((peaks.last().unwrap() - soundcraft_dsp::db_to_gain(-0.1)).abs() < 1e-6);
    let mut meter = soundcraft_dsp::meter::LoudnessMeter::new(delivery as f32, 6);
    meter.process(&decoded.channels, decoded.frames());
    assert_eq!(result["lufs"].as_f64(), Some(f64::from(meter.integrated_lufs())));
    assert_eq!(result["true_peak_db"].as_f64(), Some(f64::from(meter.true_peak_db())));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cancel_converted_bounce_preserves_destination() {
    let e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-conversion-cancel");
    let path = dir.join("Mix.wav");
    std::fs::write(&path, b"existing file").unwrap();
    let opts = EncodeOptions::default().with_bit_depth(BitDepth::Float32);
    let delivery = soundcraft_engine::io::BounceDelivery {
        sample_rate: soundcraft_time::SampleRate::new(96_000).unwrap(),
        normalize: false,
        fold_stereo: false,
    };
    let mut job = Bounce::new_at_rate(e.session_arc(), &path, Range::new(0, 12_003), &opts, None, delivery).unwrap();
    while job.progress() <= 0.36 {
        assert!(job.step(|| false).unwrap().is_none());
    }
    assert!(job.progress() < 0.85);
    drop(job);
    assert_eq!(std::fs::read(&path).unwrap(), b"existing file");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_render_windows_leave_existing_output_and_directory_untouched() {
    use craft_audio::EncodeFormat;
    use soundcraft_engine::Engine;
    use soundcraft_time::MAX_POSITION;

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("delivery.wav");
    std::fs::write(&path, b"previous delivery").unwrap();
    let engine = Engine::default();
    let opts = EncodeOptions::new(EncodeFormat::Wav);
    for range in [Range { start: 2, end: 1 }, Range { start: i64::MIN, end: i64::MAX }, Range { start: MAX_POSITION, end: MAX_POSITION + 1 }] {
        assert!(Bounce::new(engine.session_arc(), &path, range, &opts, None, false, false).is_err(), "{range:?}");
        assert_eq!(std::fs::read(&path).unwrap(), b"previous delivery");
        assert_eq!(folder.path().read_dir().unwrap().count(), 1, "no staging file");
    }
}

/// A session of four seconds, silent but for a note in the last one, whose edit selection, from 1 s to 3 s, no bounce
/// with a `start` of its own may use.
fn four_seconds() -> soundcraft_engine::Engine {
    let mut e = soundcraft_engine::Engine::default();
    for (id, p) in [
        ("track.new", serde_json::json!({"kind": "instrument", "name": "Keys"})),
        ("mix.instrument", serde_json::json!({"track": "Keys", "plugin": "subtractive_synth"})),
        ("midi.new_clip", serde_json::json!({"track": "Keys", "start": 0, "end": {"seconds": 4}})),
        ("edit.select", serde_json::json!({"start": {"seconds": 1}, "end": {"seconds": 3}})),
    ] {
        e.execute(id, &p).unwrap();
    }
    let clip = e.session().track_by_name("Keys").unwrap().clips()[0].id.0;
    // 120 beats a minute, 960 ticks a beat.
    e.execute("midi.note_add", &serde_json::json!({"clip": clip, "pitch": 60, "start_ticks": 5760, "length_ticks": 960})).unwrap();
    e
}

#[test]
fn a_bounce_with_only_a_start_goes_on_to_the_end_of_the_session() {
    let mut e = four_seconds();
    let dir = scratch("bounce-start-only");
    let start = serde_json::json!({"seconds": 3});
    let mix = e.execute("file.bounce_mix", &serde_json::json!({"path": dir.join("Mix.wav"), "start": start})).unwrap();
    assert_eq!(mix["seconds"], 1.0);
    let stems = e.execute("file.bounce_stems", &serde_json::json!({"dir": dir.join("Stems"), "start": start})).unwrap();
    for file in [dir.join("Mix.wav"), stems["files"][0].as_str().unwrap().into()] {
        let (_, audio) = craft_audio::decode(&std::fs::read(&file).unwrap(), None).unwrap();
        assert_eq!(audio.frames(), e.session().sample_rate.hz() as usize, "{}", file.display());
        assert!(audio.channels.iter().flatten().any(|x| x.abs() > 0.01), "{}: the second with the note", file.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_bounce_that_would_start_where_the_session_ends_is_refused() {
    let mut e = four_seconds();
    let dir = scratch("bounce-start-late");
    for (id, key, name) in [("file.bounce_mix", "path", "Mix.wav"), ("file.bounce_stems", "dir", "Stems")] {
        let mut params = serde_json::json!({"start": {"seconds": 4}});
        params[key] = serde_json::json!(dir.join(name));
        let err = e.execute(id, &params).unwrap_err().to_string();
        assert!(err.contains("`start` is at or after the end of the session"), "{id}: {err}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing is written");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn long_converted_bounce_can_start_without_allocating_the_whole_mix() {
    let e = soundcraft_engine::demo::demo_engine();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("long.wav");
    let opts = EncodeOptions::default().with_bit_depth(BitDepth::Float32);
    let delivery =
        soundcraft_engine::io::BounceDelivery { sample_rate: soundcraft_time::SampleRate::new(44_100).unwrap(), normalize: true, fold_stereo: true };
    let range = Range::new(0, e.session().sample_rate.samples(3600.0));
    let mut bounce = Bounce::new_at_rate(e.session_arc(), &path, range, &opts, None, delivery).unwrap();
    assert_eq!(bounce.frames(), 44_100 * 3600);
    assert!(bounce.step(|| false).unwrap().is_none());
    drop(bounce);
    assert_eq!(folder.path().read_dir().unwrap().count(), 0);
}
