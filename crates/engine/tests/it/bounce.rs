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
            let path = dir.join(format!("Mix-{normalize}.{extension}"));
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

// macOS creates AppleDouble sidecars for files and directories on FAT volumes.
// Count the actual bounce output and staging entries, not filesystem metadata sidecars.
fn bounce_entries(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            let entry = entry.as_ref().unwrap();
            !cfg!(target_os = "macos") || !entry.file_name().to_string_lossy().starts_with("._")
        })
        .count()
}

/// The main output carries 16 channels, so a mix in 4th to 7th order is bounced from a bus.
#[test]
fn a_higher_order_ambisonics_bus_bounces_every_channel_and_the_main_output_says_to_use_one() {
    let dir = scratch("bounce-wide-ambisonics");
    for order in 4..=7 {
        let format = soundcraft_model::ChannelFormat::Ambisonics(order);
        let mut e = soundcraft_engine::Engine::default();
        let sr = e.session().sample_rate.hz();
        let channels: Vec<Vec<f32>> = (0..format.channels()).map(|c| vec![(c + 1) as f32 / 100.0; 4_800]).collect();
        let s = e.session_mut();
        let track = s.add_track(soundcraft_model::TrackKind::Audio, format, None);
        let bus = s.add_bus("Dome", format);
        s.track_mut(track).unwrap().mixer.output = soundcraft_model::Route::Bus(bus);
        let audio = craft_audio::AudioBuffer { sample_rate: sr, channels };
        let source = soundcraft_engine::io::add_source(s, "dome", audio, None, FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "dome", source, 0, 0, 4_800);
        soundcraft_engine::edit::place_clip(s, track, clip);
        for rate in [sr, 2 * sr] {
            let path = dir.join(format!("{order}-{rate}.wav"));
            let job = serde_json::json!({"path": path, "bit_depth": "32f", "source": "Dome", "sample_rate": rate, "start": 0, "end": 4_800});
            e.execute("file.bounce_mix", &job).unwrap();
            let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
            assert_eq!(file.channels.len(), format.channels(), "order {order} at {rate} Hz");
            for (c, channel) in file.channels.iter().enumerate() {
                let (got, want) = (channel[channel.len() / 2], (c + 1) as f32 / 100.0);
                assert!((got - want).abs() < 1e-3, "order {order} at {rate} Hz, channel {}: {got} is not {want}", c + 1);
            }
        }
        // As a session file may have it; no command makes the main output this wide.
        e.session_mut().outputs[0].format = format;
        let job = serde_json::json!({"path": dir.join("main.wav"), "sample_rate": 2 * sr, "start": 0, "end": 4_800});
        let refused = e.execute("file.bounce_mix", &job).unwrap_err().to_string();
        assert!(refused.contains("bounce a bus"), "{refused}");
    }
    let _ = std::fs::remove_dir_all(&dir);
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
            let path = dir.join(format!("Mix-{}-{normalize}.wav", bus.is_some()));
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
    assert_eq!(bounce_entries(&dir), 4);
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
    e.execute("file.bounce_mix", &serde_json::json!({"path": mix, "start": start, "end": end, "replace": true})).unwrap();
    assert_eq!(stamp(&mix), Some(start));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stems_can_be_exported_again_to_the_same_folder() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-stems-refresh");
    let args = serde_json::json!({"dir": dir, "start": 0, "end": 1024});
    let first = e.execute("file.bounce_stems", &args).unwrap();
    let files = first["files"].as_array().unwrap();
    assert!(!files.is_empty());
    let first_path = files[0].as_str().unwrap();
    std::fs::write(first_path, b"old stem").unwrap();
    let second = e.execute("file.bounce_stems", &args).unwrap();
    assert_eq!(first["files"], second["files"]);
    assert_ne!(std::fs::read(first_path).unwrap(), b"old stem");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn bounce_mix_preserves_original_media_named_by_a_saved_file_url() {
    use soundcraft_engine::io::{add_source, open_session};

    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let media = dir.join("Source Take.wav");
    let mut e = soundcraft_engine::Engine::default();
    let args = |path: &std::path::Path| serde_json::json!({"path": path, "start": 0, "end": 1024, "replace": true});
    e.execute("file.bounce_mix", &args(&media)).unwrap();
    let original = std::fs::read(&media).unwrap();
    let (_, audio) = craft_audio::decode(&original, Some("wav")).unwrap();

    let document = dir.join("Session.scraft");
    let stored = format!("file://{}/Source%20Take.wav", dir.display());
    add_source(e.session_mut(), "Source Take", audio, Some(&stored), FileFormat::Wav);
    std::fs::write(&document, e.session().to_json().unwrap()).unwrap();
    let mut opened = soundcraft_engine::Engine::default();
    assert!(open_session(&mut opened, &document).unwrap().is_empty());
    let error = opened.execute("file.bounce_mix", &args(&media)).unwrap_err();
    assert!(error.to_string().contains("destination not used by session media"), "{error}");
    assert_eq!(std::fs::read(&media).unwrap(), original);
    opened.execute("file.bounce_mix", &args(&dir.join("New Mix.wav"))).unwrap();
}

#[test]
fn bounce_mix_preserves_a_relinked_source_at_its_current_location() {
    let folder = tempfile::tempdir().unwrap();
    let media = folder.path().join("Relinked.wav");
    let mut e = soundcraft_engine::Engine::default();
    let args = serde_json::json!({"path": media, "start": 0, "end": 1024, "replace": true});
    e.execute("file.bounce_mix", &args).unwrap();
    let original = std::fs::read(&media).unwrap();
    let (_, audio) = craft_audio::decode(&original, Some("wav")).unwrap();
    let session = e.session_mut();
    session.folder = Some(folder.path().to_path_buf());
    soundcraft_engine::io::add_source(session, "Take", audio, Some("Original.wav"), FileFormat::Wav);
    let source = session.sources.last_mut().unwrap();
    source.reference.external = true;
    source.reference.location = Some(Ok(media.clone()));

    let error = e.execute("file.bounce_mix", &args).unwrap_err();
    assert!(error.to_string().contains("destination not used by session media"), "{error}");
    assert_eq!(std::fs::read(&media).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn a_bounced_mix_has_the_normal_file_creation_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let mut e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-output-mode");
    let control = dir.join("normal-file");
    let mix = dir.join("mix.wav");
    std::fs::write(&control, b"control").unwrap();
    let mode = |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    e.execute("file.bounce_mix", &serde_json::json!({"path": mix, "start": 0, "end": 1024})).unwrap();
    assert_eq!(mode(&mix), mode(&control), "new mix");
    e.execute("file.bounce_mix", &serde_json::json!({"path": mix, "start": 0, "end": 1024, "replace": true})).unwrap();
    assert_eq!(mode(&mix), mode(&control), "replaced mix");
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

/// Solo Safe keeps a track playing while another is soloed. In stems it has a file of its own, so it stays out of
/// the others, in a folder or not.
#[test]
fn a_solo_safe_track_stays_out_of_the_other_stems() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize / 4;
    let samples: Vec<f32> = (0..frames).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let folder = s.add_track(soundcraft_model::TrackKind::Folder, soundcraft_model::ChannelFormat::Stereo, Some("Group"));
    let group = s.add_bus("Group", soundcraft_model::ChannelFormat::Stereo);
    s.track_mut(folder).unwrap().mixer.input = soundcraft_model::Route::Bus(group);
    s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Quiet"));
    let source = soundcraft_engine::io::add_source(s, "tone", audio, None, FileFormat::Wav);
    for name in ["Loose", "Grouped"] {
        let id = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, frames as i64);
        soundcraft_engine::edit::place_clip(s, id, clip);
        let t = s.track_mut(id).unwrap();
        t.mixer.solo_safe = true;
        if name == "Grouped" {
            t.folder = Some(folder);
            t.mixer.output = soundcraft_model::Route::Bus(group);
        }
    }
    let dir = scratch("bounce-stems-solo-safe");
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let files = bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, frames as i64), &opts).unwrap();
    let peak_of = |name: &str| {
        let path = files.iter().find(|f| f.ends_with(&format!("{name}.wav"))).unwrap();
        craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.peak()
    };
    assert_eq!(peak_of("Quiet"), 0.0);
    assert!(peak_of("Loose") > 0.01 && peak_of("Grouped") > 0.01);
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

/// A session with a track for each of `names`, every one louder than the one before.
fn louder_and_louder(names: &[&str]) -> soundcraft_engine::Engine {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let s = e.session_mut();
    for (i, &name) in names.iter().enumerate() {
        let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![vec![0.1 * (i + 1) as f32; 480]; 2] };
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
        let source = soundcraft_engine::io::add_source(s, name, audio, None, FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, 480);
        soundcraft_engine::edit::place_clip(s, track, clip);
    }
    e
}

/// Names that give the same file name, or two names for one file on a disk that ignores case or how a letter is
/// composed, still give every track a stem of its own. A second bounce replaces the files of the first.
#[test]
fn every_track_gets_a_stem_of_its_own_whatever_the_names_are() {
    // The last one has the name the second one's file gets.
    let names = ["Vox?", "Vox*", "Vox:", "Kick", "kick", "\u{ac00}", "\u{1100}\u{1161}", "Vox_-2"];
    let e = louder_and_louder(&names);
    let dir = scratch("bounce-stems-names");
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let bounce = || bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, 480), &opts).unwrap();
    let files = bounce();
    let peaks: Vec<f32> = files.iter().map(|f| peak(f)).collect();
    assert_eq!(peaks.len(), names.len());
    assert!(peaks.is_sorted_by(|a, b| a < b), "each file holds its own track, louder than the one before: {files:?} {peaks:?}");
    assert_eq!(bounce(), files, "the same tracks go to the same files again");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), names.len());
    let _ = std::fs::remove_dir_all(&dir);
}

fn peak(file: &str) -> f32 {
    craft_audio::decode(&std::fs::read(file).unwrap(), None).unwrap().1.peak()
}

/// The song's name and the track's make one file name, which holds 255 bytes on Linux: with two long ones every
/// track still has a file of its own there, with the start of both names, and a short track name is whole.
#[test]
fn stems_of_a_song_and_tracks_with_long_names_are_written() {
    let (song, long) = ("歌".repeat(100), "声".repeat(90));
    let mut e = louder_and_louder(&[&long, &format!("{long}1"), &format!("{long}2"), "Kick"]);
    e.session_mut().name = song;
    let dir = scratch("bounce-stems-long-names");
    let files = bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, 480), &EncodeOptions::default()).unwrap();
    let peaks: Vec<f32> = files.iter().map(|f| peak(f)).collect();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(peaks.len() == 4 && peaks.is_sorted_by(|a, b| a < b), "each file holds its own track: {files:?} {peaks:?}");
    let names: Vec<&str> = files.iter().map(|f| std::path::Path::new(f).file_name().unwrap().to_str().unwrap()).collect();
    assert!(names.iter().all(|n| n.len() <= 255 && n.starts_with("歌歌歌")), "{names:?}");
    assert!(names[..3].iter().all(|n| n.contains(" - 声声声")) && names[3].ends_with(" - Kick.wav"), "{names:?}");
}

/// Two songs whose long names only differ near the end can be delivered to one folder: neither takes the other's stems,
/// and bouncing a song again replaces its own.
#[test]
fn songs_with_long_names_alike_at_the_start_keep_their_own_stems() {
    let vocal = "声".repeat(60);
    for (start, track) in [("歌".repeat(60), vocal.as_str()), ("a long song ".repeat(12), "Vocal")] {
        let dir = scratch("bounce-stems-two-long-songs");
        let bounce = |song: &str, tracks: &[&str]| {
            let mut e = louder_and_louder(tracks);
            e.session_mut().name = format!("{start}{song}");
            bounce_stems(&e, &dir.to_string_lossy(), Range::new(0, 480), &EncodeOptions::default()).unwrap()
        };
        let first = bounce("一", &[track]);
        let before = peak(&first[0]);
        let second = bounce("二", &["Kick", track]);
        let (after, files) = (peak(&first[0]), std::fs::read_dir(&dir).unwrap().count());
        let again = bounce("一", &[track]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(after, before, "the first song's stem is still its own: {first:?} {second:?}");
        assert_eq!((files, again), (3, first));
    }
}

#[test]
fn dropping_an_unfinished_bounce_cancels_it_and_keeps_the_old_file() {
    let e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-cancel");
    let path = dir.join("Mix.wav");
    std::fs::write(&path, b"old").unwrap();
    let mut bounce = Bounce::new(e.session_arc(), &path, Range::new(0, 48_000), &EncodeOptions::default(), None, false, false).unwrap();
    assert_eq!(bounce.step(|| false).unwrap(), None);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    drop(bounce);
    assert_eq!(std::fs::read(&path).unwrap(), b"old");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(any(unix, windows))]
#[test]
fn an_existing_mix_is_refused_before_render_staging() {
    let e = soundcraft_engine::demo::demo_engine();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Mix.wav");
    std::fs::write(&path, b"old mix").unwrap();
    let params = serde_json::json!({"path": path, "start": 0, "end": 1024});
    assert!(soundcraft_engine::cmd::bounce_job(&e, &params).is_err());
    assert_eq!(bounce_entries(dir.path()), 1);
    assert_eq!(std::fs::read(&path).unwrap(), b"old mix");
}

#[test]
fn bounce_preserves_a_file_published_by_another_job() {
    let e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-publish");
    let path = dir.join("Mix.wav");
    let job = || Bounce::new(e.session_arc(), &path, Range::new(0, 1024), &EncodeOptions::default(), None, false, false).unwrap();
    let first = job();
    let second = job();
    assert_eq!(bounce_entries(&dir), 2);
    first.run().unwrap();
    let delivered = std::fs::read(&path).unwrap();
    assert!(second.run().is_err());
    assert_eq!(std::fs::read(&path).unwrap(), delivered);
    assert_eq!(bounce_entries(&dir), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_cancelled_second_bounce_does_not_disturb_the_first_to_the_same_path() {
    let e = soundcraft_engine::demo::demo_engine();
    let s = e.session();
    let dir = scratch("bounce-overlap");
    let (reference_dir, target_dir) = (dir.join("reference"), dir.join("target"));
    std::fs::create_dir_all(&reference_dir).unwrap();
    std::fs::create_dir_all(&target_dir).unwrap();
    let r = Range::new(s.sample_rate.samples(10.0), s.sample_rate.samples(11.0));
    let job = |path: &std::path::Path| Bounce::new(e.session_arc(), path, r, &EncodeOptions::default(), None, false, false).unwrap();
    let reference = reference_dir.join("Mix.wav");
    job(&reference).run().unwrap();
    let path = target_dir.join("Mix.wav");
    let mut first = job(&path);
    for _ in 0..4 {
        assert_eq!(first.step(|| false).unwrap(), None);
    }
    let mut second = job(&path);
    assert_eq!(second.step(|| false).unwrap(), None);
    drop(second);
    assert!(!path.exists());
    assert_eq!(bounce_entries(&target_dir), 1, "only the first bounce's staging is left");
    first.run().unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), std::fs::read(&reference).unwrap());
    assert_eq!(bounce_entries(&target_dir), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bounce_leaves_a_session_media_destination_reserved() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-reserved");
    let path = dir.join("Original.wav");
    let session = e.session_mut();
    session.folder = Some(dir.clone());
    session.sources[0].path = "Original.wav".into();
    let args = serde_json::json!({"path": path, "start": 0, "end": 1024, "replace": true});
    let error = e.execute("file.bounce_mix", &args).unwrap_err();
    assert!(error.to_string().contains("used by session media"), "{error}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bounce_reserves_missing_media_case_variants() {
    let mut e = soundcraft_engine::demo::demo_engine();
    let dir = scratch("bounce-reserved-case");
    let session = e.session_mut();
    session.folder = Some(dir.clone());
    session.sources[0].path = "Original.wav".into();
    let path = dir.join("original.wav");
    for replace in [false, true] {
        let args = serde_json::json!({"path": path, "start": 0, "end": 1024, "replace": replace});
        let error = e.execute("file.bounce_mix", &args).unwrap_err();
        assert!(error.to_string().contains("used by session media"), "{error}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// (LUFS, true peak, peak.)
const PINNED: [[u32; 3]; 2] = [[0xc19d_8226, 0xc0ad_0c20, 0xc0af_9080], [0xc164_d5bd, 0xbcae_d93a, 0xbdcc_ccc0]];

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

/// An engine whose session is one stereo track playing `samples` from 0.
fn engine_with(samples: Vec<f32>) -> soundcraft_engine::Engine {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = samples.len();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Source"));
    let source = soundcraft_engine::io::add_source(s, "source", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "source", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    e
}

fn sine(amp: f32, secs: f32) -> Vec<f32> {
    (0..(48_000.0 * secs) as usize).map(|i| amp * (std::f32::consts::TAU * 1000.0 * i as f32 / 48_000.0).sin()).collect()
}

fn bounce_to(e: &mut soundcraft_engine::Engine, path: &std::path::Path, extra: serde_json::Value) -> serde_json::Value {
    let mut p = serde_json::json!({"path": path, "bit_depth": "32f", "dither": false});
    if let (Some(o), Some(x)) = (p.as_object_mut(), extra.as_object()) {
        o.extend(x.clone());
    }
    e.execute("file.bounce_mix", &p).unwrap()
}

/// `target_lufs` brings the integrated loudness to the target when the true-peak ceiling allows it.
#[test]
fn loudness_target_is_reached_under_the_ceiling() {
    let dir = scratch("bounce-lufs-reached");
    let mut e = engine_with(sine(0.05, 3.0));
    let r = bounce_to(&mut e, &dir.join("Mix.wav"), serde_json::json!({"target_lufs": -16.0, "true_peak_ceiling_db": -1.0}));
    let lufs = r["lufs"].as_f64().unwrap();
    assert!((lufs + 16.0).abs() < 0.1, "{r}");
    assert!(r["true_peak_db"].as_f64().unwrap() <= -1.0, "{r}");
    assert!(r["gain_db"].as_f64().unwrap() > 0.0 && r.get("warning").is_none(), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// When the target would push the true peak over the ceiling, the gain stops at the ceiling and the
/// result says how loud the file came out, with a warning.
#[test]
fn loudness_target_held_by_the_true_peak_ceiling_says_so() {
    let dir = scratch("bounce-lufs-ceiling");
    // Quiet tone with sharp spikes: a peak far above its loudness.
    let mut samples = sine(0.02, 3.0);
    for i in (0..samples.len()).step_by(4800) {
        samples[i] = 0.5;
    }
    let mut e = engine_with(samples);
    let r = bounce_to(&mut e, &dir.join("Mix.wav"), serde_json::json!({"target_lufs": -10.0, "true_peak_ceiling_db": -1.0}));
    let (lufs, tp) = (r["lufs"].as_f64().unwrap(), r["true_peak_db"].as_f64().unwrap());
    assert!(lufs < -11.0, "short of the target: {r}");
    assert!((tp + 1.0).abs() < 0.05, "the true peak sits at the ceiling: {r}");
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("ceiling") && warning.contains(&format!("{lufs:.1} LUFS")), "{warning}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Silence, or audio shorter than one 400 ms gating block, has no loudness to move: the file is written
/// at unity gain, with a warning.
#[test]
fn unmeasurable_loudness_is_written_at_unity_with_a_warning() {
    let dir = scratch("bounce-lufs-unmeasured");
    for (name, samples) in [("silence", vec![0.0; 48_000]), ("short", sine(0.1, 0.2))] {
        let mut e = engine_with(samples.clone());
        let path = dir.join(format!("{name}.wav"));
        let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -16.0}));
        assert!(r["warning"].as_str().unwrap().contains("too short"), "{name}: {r}");
        assert_eq!(r["gain_db"].as_f64(), Some(0.0), "{name}: {r}");
        let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
        let mix = soundcraft_mix::render_range(e.session(), Range::new(0, samples.len() as i64), 1024);
        assert_eq!(file.channels, mix, "{name}: unity gain");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The true-peak ceiling is hard: a loud clip too short to measure is not normalized, but it is
/// lowered to the ceiling (never raised), and the warning says so.
#[test]
fn a_short_loud_clip_is_lowered_to_the_true_peak_ceiling() {
    let dir = scratch("bounce-lufs-short-loud");
    // 0.3 s near full scale: under one gating block, true peak far over -1 dBTP.
    let samples = sine(0.99, 0.3);
    let mut e = engine_with(samples.clone());
    let path = dir.join("Mix.wav");
    let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -16.0, "true_peak_ceiling_db": -1.0}));
    let tp = r["true_peak_db"].as_f64().unwrap();
    assert!(tp <= -1.0 + 1e-3, "the written true peak stays under the ceiling: {r}");
    assert!(r["gain_db"].as_f64().unwrap() < 0.0, "{r}");
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("too short") && warning.contains("-1 dBTP true-peak ceiling"), "{r}");
    // The file holds what was measured: it decodes to the mix lowered by that gain.
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    let gain = 10f32.powf(r["gain_db"].as_f64().unwrap() as f32 / 20.0);
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, samples.len() as i64), 1024);
    for (f, m) in file.channels.iter().flatten().zip(mix.iter().flatten()) {
        assert!((f - m * gain).abs() < 1e-6, "{f} vs {}", m * gain);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sound longer than a gating block whose every 400 ms block is under the -70 LUFS absolute gate has
/// no integrated loudness either: written at unity gain, with a warning that says it is too quiet
/// rather than silent or short.
#[test]
fn loudness_too_quiet_to_measure_is_written_at_unity_and_says_so() {
    let dir = scratch("bounce-lufs-too-quiet");
    // About -74 LUFS, for 2 s.
    let samples = sine(0.0002, 2.0);
    let mut e = engine_with(samples.clone());
    let path = dir.join("Mix.wav");
    let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -16.0}));
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("too quiet") && warning.contains("-70 LUFS gate"), "{r}");
    assert_eq!(r["gain_db"].as_f64(), Some(0.0), "{r}");
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, samples.len() as i64), 1024);
    assert_eq!(file.channels, mix, "unity gain");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A target near the -70 LUFS gate can take the quieter blocks under it: the written file then
/// measures louder than the target, and the result says so instead of calling the target reached.
#[test]
fn a_target_at_the_gate_that_the_file_misses_says_so() {
    let dir = scratch("bounce-lufs-at-gate");
    // 2 s at about -26 LUFS, then 2 s 6 dB quieter: both halves count before the gain.
    let mut samples = sine(0.05, 2.0);
    samples.extend(sine(0.025, 2.0));
    let mut e = engine_with(samples);
    let r = bounce_to(&mut e, &dir.join("Mix.wav"), serde_json::json!({"target_lufs": -69.0}));
    let lufs = r["lufs"].as_f64().unwrap();
    assert!(lufs > -68.5, "the quieter half fell under the gate: {r}");
    let warning = r["warning"].as_str().map(str::to_string).unwrap_or_default();
    assert!(warning.contains(&format!("{lufs:.1} LUFS, not the -69 LUFS target")), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The ceiling can hold the gain so low that every 400 ms block falls under the -70 LUFS gate: the
/// file's loudness cannot be measured, and the warning says that instead of quoting the sentinel.
#[test]
fn a_ceiling_that_takes_every_block_under_the_gate_says_so() {
    let dir = scratch("bounce-lufs-ceiling-gate");
    // A subsonic tone is nearly inaudible to the K-weighting, but its true peak is far over the ceiling.
    let samples: Vec<f32> = (0..48_000 * 4).map(|i| 1.5 * (std::f32::consts::TAU * 0.18 * i as f32 / 48_000.0).sin()).collect();
    let mut e = engine_with(samples);
    let r = bounce_to(&mut e, &dir.join("Mix.wav"), serde_json::json!({"target_lufs": -16.0, "true_peak_ceiling_db": -1.0}));
    assert!(r["lufs"].as_f64().unwrap() <= -70.0 && r["gain_db"].as_f64().unwrap() < 0.0, "{r}");
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("ceiling lowered the gain") && warning.contains("cannot be measured"), "{r}");
    assert!(!warning.contains("-144"), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// BS.1770 leaves the LFE out of loudness. A 7.1 bounce whose only sound is a low-level LFE tone
/// has nothing to measure, so it must not be raised toward the target.
#[test]
fn a_7_1_lfe_only_passage_is_not_raised() {
    let dir = scratch("bounce-lufs-lfe");
    let mut e = soundcraft_engine::Engine::default();
    e.execute("setup.main_format", &serde_json::json!({"format": "7.1"})).unwrap();
    let sr = e.session().sample_rate.hz();
    // 7.1 is L R C LFE Lrs Rrs Lss Rss: a 60 Hz tone on the LFE only, about -30 dBFS.
    let frames = 96_000;
    let mut channels = vec![vec![0.0f32; frames]; 8];
    channels[3] = (0..frames).map(|i| 0.03 * (std::f32::consts::TAU * 60.0 * i as f32 / 48_000.0).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Surround71, Some("LFE"));
    let source = soundcraft_engine::io::add_source(s, "lfe", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "lfe", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    let path = dir.join("Mix.wav");
    let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -16.0}));
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    assert_eq!(file.channels.len(), 8, "an unfolded 7.1 bounce: {r}");
    let lfe_peak = file.channels[3].iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(lfe_peak > 0.02, "the tone reaches the LFE channel: {lfe_peak}");
    assert_eq!(r["gain_db"].as_f64(), Some(0.0), "not raised: {r}");
    assert!(r["warning"].as_str().unwrap_or_default().contains("too quiet"), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A loudness target is reached by the BS.1770 weights of the bounced format's speakers. The written
/// file is measured here with those weights spelled out, so a bounce that weighs a channel wrong
/// lands off the target: 7.1's side surrounds (90 degrees) count 1.41, its rears (150 degrees) 1.
#[test]
fn a_loudness_target_is_reached_with_the_sound_in_any_speakers() {
    let dir = scratch("bounce-lufs-speakers");
    let surround_71 = [1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.41, 1.41];
    // (name, main format, track format, channels with sound, weights of the main format)
    let cases: [(&str, &str, &str, &[usize], &[f32]); 6] = [
        ("7.1 sides", "7.1", "7.1", &[6, 7], &surround_71),
        ("7.1 rears", "7.1", "7.1", &[4, 5], &surround_71),
        ("7.1 front", "7.1", "7.1", &[0, 1], &surround_71),
        ("5.1 surrounds", "5.1", "5.1", &[4, 5], &[1.0, 1.0, 1.0, 0.0, 1.41, 1.41]),
        ("stereo", "stereo", "stereo", &[0, 1], &[1.0, 1.0]),
        ("mono track", "stereo", "mono", &[0], &[1.0, 1.0]),
    ];
    for (name, main, format, sounding, weights) in cases {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("setup.main_format", &serde_json::json!({"format": main})).unwrap();
        let fmt = soundcraft_model::ChannelFormat::from_id(format).unwrap();
        let tone = sine(0.05, 3.0);
        let frames = tone.len();
        let mut channels = vec![vec![0.0f32; frames]; fmt.channels()];
        for &c in sounding {
            channels[c].clone_from(&tone);
        }
        let s = e.session_mut();
        let audio = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels };
        let track = s.add_track(soundcraft_model::TrackKind::Audio, fmt, Some(name));
        let source = soundcraft_engine::io::add_source(s, name, audio, None, FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, frames as i64);
        soundcraft_engine::edit::place_clip(s, track, clip);
        let path = dir.join(format!("{name}.wav"));
        let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -20.0}));
        let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
        assert_eq!(file.channels.len(), weights.len(), "{name}: {r}");
        let mut m = soundcraft_dsp::meter::LoudnessMeter::new(48_000.0, weights.len());
        for (c, w) in weights.iter().enumerate() {
            m.set_channel_weight(c, *w);
        }
        m.process(&file.channels, frames);
        let written = m.integrated_lufs();
        assert!((written + 20.0).abs() < 0.1, "{name}: the file measures {written} LUFS, not -20: {r}");
        assert!(r.get("warning").is_none(), "{name}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A range that ends on a transient at its last sample has inter-sample peaks past that sample.
/// The ceiling and the reported true peak must count them: measured with silence after it, the
/// written file stays at or under the ceiling and reads what the result says.
#[test]
fn a_bounce_ending_on_a_transient_keeps_its_true_peak_under_the_ceiling() {
    let dir = scratch("bounce-lufs-end-transient");
    let mut samples = sine(0.02, 1.0);
    samples.extend([0.7, 0.7, -0.7, -0.7]);
    let mut e = engine_with(samples.clone());
    let path = dir.join("Mix.wav");
    let r = bounce_to(&mut e, &path, serde_json::json!({"target_lufs": -10.0, "true_peak_ceiling_db": -1.0}));
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    assert_eq!(file.channels[0].len(), samples.len(), "the range ends on the transient: {r}");
    let mut m = soundcraft_dsp::meter::LoudnessMeter::new(48_000.0, file.channels.len());
    m.process(&file.channels, samples.len());
    m.process(&vec![vec![0.0; 32]; file.channels.len()], 32);
    let written = f64::from(m.true_peak_db());
    assert!(written <= -1.0 + 1e-3, "the file's true peak is over the ceiling: {written} dBTP, {r}");
    let reported = r["true_peak_db"].as_f64().unwrap();
    assert!((reported - written).abs() < 1e-3, "reported {reported}, written {written}: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn loudness_options_are_checked() {
    let dir = scratch("bounce-lufs-params");
    let mut e = engine_with(sine(0.1, 1.0));
    let p = |x: serde_json::Value| {
        let mut p = serde_json::json!({"path": dir.join("Mix.wav")});
        p.as_object_mut().unwrap().extend(x.as_object().unwrap().clone());
        p
    };
    for (bad, why) in [
        (serde_json::json!({"target_lufs": -16, "normalize": true}), "together"),
        (serde_json::json!({"target_lufs": 3}), "between -70 and 0"),
        (serde_json::json!({"target_lufs": -16, "true_peak_ceiling_db": 1}), "between -30 and 0"),
        (serde_json::json!({"true_peak_ceiling_db": -1}), "goes with `target_lufs`"),
        (serde_json::json!({"target_lufs": "loud"}), "must be a number"),
    ] {
        let err = e.execute("file.bounce_mix", &p(bad.clone())).unwrap_err().to_string();
        assert!(err.contains(why), "{bad}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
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
fn converted_bounce_only_replaces_when_requested_and_keeps_delivery_position() {
    let mut e = soundcraft_engine::Engine::default();
    let rate = e.session().sample_rate.hz();
    let delivery = if rate == 44_100 { 48_000 } else { 44_100 };
    e.session_mut().timecode_start = i64::from(rate) * 60;
    let from = 101i64;
    let to = 4101i64;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Mix.wav");
    let old = b"previous mix";
    std::fs::write(&path, old).unwrap();
    let mut params = serde_json::json!({
        "path": path, "sample_rate": delivery, "start": from, "end": to, "bit_depth": "32f", "dither": false,
    });
    assert!(e.execute("file.bounce_mix", &params).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), old);
    params["replace"] = serde_json::json!(true);
    e.execute("file.bounce_mix", &params).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let (_, decoded) = craft_audio::decode(&bytes, Some("wav")).unwrap();
    let info = craft_audio::probe(&bytes, Some("wav")).unwrap();
    let scale = |count: i64| u64::try_from((count * i64::from(delivery) + i64::from(rate / 2)) / i64::from(rate)).unwrap();
    assert_eq!(decoded.sample_rate, delivery);
    assert_eq!(decoded.frames() as u64, scale(to - from));
    assert_eq!(info.bwf.unwrap().time_reference, scale(i64::from(rate) * 60 + from));
    assert_eq!(e.session().sample_rate.hz(), rate);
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
    // The bounce weighs each channel by its speaker, not by the channel count alone.
    for (c, sp) in ChannelFormat::Surround60.speakers().iter().enumerate() {
        meter.set_channel_weight(c, soundcraft_mix::loudness_weight(*sp));
    }
    meter.process(&decoded.channels, decoded.frames());
    // The bounce completes the true-peak interpolation past the last sample before it reports.
    meter.flush_true_peak();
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

/// Muting a track keeps its pre-fader sends playing, so its reverb is in the mix. It gets a stem with just that; a
/// muted track that the mix plays nothing of gets none.
#[test]
fn a_muted_tracks_stem_holds_what_its_pre_fader_send_plays_in_the_mix() {
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize / 4;
    let tone = |hz: f32| {
        let samples: Vec<f32> = (0..frames).map(|i| 0.4 * (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin()).collect();
        craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] }
    };
    let s = e.session_mut();
    let verb = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let nowhere = s.add_bus("Nowhere", soundcraft_model::ChannelFormat::Stereo);
    let ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(ret).unwrap().mixer.input = soundcraft_model::Route::Bus(verb);
    let dome = s.add_bus("Dome", soundcraft_model::ChannelFormat::Ambisonics(1));
    let dome_ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Ambisonics(1), Some("Dome"));
    s.track_mut(dome_ret).unwrap().mixer.input = soundcraft_model::Route::Bus(dome);
    // Name, whether it is muted, and its send: the bus, pre-fader, the send's own mute, and its level. "Lane" ones
    // get automation of the send below.
    let tracks = [
        ("Drums", false, None),
        ("Vocal", true, Some((verb, true, false, -6.0))),
        ("Post", true, Some((verb, false, false, -6.0))),
        ("Off", true, Some((verb, true, true, -6.0))),
        ("Down", true, Some((verb, true, false, -144.0))),
        ("Unheard", true, Some((nowhere, true, false, -6.0))),
        ("Lane muted", true, Some((verb, true, false, -6.0))),
        ("Lane down", true, Some((verb, true, false, -6.0))),
        ("Lane later", true, Some((verb, true, false, -6.0))),
        ("Lane rises", true, Some((verb, true, true, -6.0))),
        ("Lane falls", true, Some((verb, true, true, -6.0))),
        ("Lane unread", true, Some((dome, true, false, -6.0))),
        ("Lane unread off", true, Some((dome, true, true, -6.0))),
        ("Plain", true, None),
    ];
    for (i, (name, mute, send)) in tracks.into_iter().enumerate() {
        let source = soundcraft_engine::io::add_source(s, name, tone(220.0 * (i + 1) as f32), None, FileFormat::Wav);
        let id = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, frames as i64);
        soundcraft_engine::edit::place_clip(s, id, clip);
        let mixer = &mut s.track_mut(id).unwrap().mixer;
        mixer.mute = mute;
        mixer.sends[0] = send.map(|(bus, pre_fader, mute, level_db)| {
            let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(bus));
            send.level_db = level_db;
            send.pre_fader = pre_fader;
            send.mute = mute;
            send
        });
    }
    let half = frames as i64 / 2;
    for (name, param, points) in [
        ("Lane muted", soundcraft_model::AutoParam::SendMute(0), vec![(0, 1.0), (half, 1.0)]),
        ("Lane down", soundcraft_model::AutoParam::SendLevel(0), vec![(0, -144.0)]),
        // It is only on after the range that is bounced.
        ("Lane later", soundcraft_model::AutoParam::SendMute(0), vec![(0, 1.0), (4 * half, 0.0)]),
        // Heard while the level rises, until the mute: neither point has it both on and turned up.
        ("Lane rises", soundcraft_model::AutoParam::SendMute(0), vec![(0, 0.0), (half, 1.0)]),
        ("Lane rises", soundcraft_model::AutoParam::SendLevel(0), vec![(0, -144.0), (half, 0.0)]),
        // It is down by the time it is on: never heard, though each happens in the range.
        ("Lane falls", soundcraft_model::AutoParam::SendMute(0), vec![(0, 1.0), (100, 0.0)]),
        ("Lane falls", soundcraft_model::AutoParam::SendLevel(0), vec![(0, 0.0), (100, -144.0)]),
        // The mixer doesn't follow mute automation of a send to an ambisonic bus, only its own mute.
        ("Lane unread", soundcraft_model::AutoParam::SendMute(0), vec![(0, 1.0)]),
        ("Lane unread off", soundcraft_model::AutoParam::SendMute(0), vec![(0, 0.0)]),
    ] {
        let track = s.tracks.iter_mut().find(|t| t.name == name).unwrap();
        let lane = track.lane_mut(&param);
        for (at, value) in points {
            lane.set_point(at, value);
        }
    }
    // A track the reverb is recorded onto plays its own clip, not its input: it is in no other stem.
    let source = soundcraft_engine::io::add_source(s, "Print", tone(5_000.0), None, FileFormat::Wav);
    let print = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Print"));
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "Print", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, print, clip);
    s.track_mut(print).unwrap().mixer.input = soundcraft_model::Route::Bus(verb);
    // Solo Safe is for playing on under a solo: it puts neither track into the other's stem.
    for track in s.tracks.iter_mut().filter(|t| ["Drums", "Vocal"].contains(&t.name.as_str())) {
        track.mixer.solo_safe = true;
    }
    let dir = scratch("bounce-stems-muted");
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let range = Range::new(0, frames as i64);
    let files = bounce_stems(&e, &dir.to_string_lossy(), range, &opts).unwrap();
    let names: Vec<&str> = files.iter().filter_map(|f| f.rsplit(" - ").next()).collect();
    assert_eq!(names, ["Drums.wav", "Vocal.wav", "Lane rises.wav", "Lane unread.wav", "Print.wav"]);

    let read = |path: &str| craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels.swap_remove(0);
    let mix = dir.join("Mix.wav").to_string_lossy().into_owned();
    Bounce::new(e.session_arc(), std::path::Path::new(&mix), range, &opts, None, false, false).unwrap().run().unwrap();
    let mut left = read(&mix);
    for file in &files {
        let stem = read(file);
        assert!(stem.iter().any(|v| v.abs() > 0.01), "{file} is silent");
        left.iter_mut().zip(&stem).for_each(|(m, v)| *m -= v);
    }
    let off = left.iter().map(|m| m.abs()).fold(0.0, f32::max);
    assert!(off < 1e-4, "the stems add up to the mix, off by {off}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Adds to `e` a stereo track `name` with two quiet seconds, a click as loud as a float can hold
/// after the first, and a Gain that turns it up by 24 dB: past what a float can hold.
fn add_overflowing_track(e: &mut soundcraft_engine::Engine, name: &str) -> soundcraft_model::TrackId {
    let mut samples = vec![0.01_f32; 96_000];
    samples[48_000..48_010].fill(3e38);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
    let source = soundcraft_engine::io::add_source(s, name, audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, 96_000);
    soundcraft_engine::edit::place_clip(s, track, clip);
    e.execute("mix.insert", &serde_json::json!({"track": track.0, "slot": 0, "plugin": "gain", "params": {"gain": 24.0}})).unwrap();
    track
}

/// #3150: a plugin that drops out of a render is named, and the render is finished without it.
#[test]
fn a_render_names_the_plugins_that_dropped_out_of_it() {
    use serde_json::{Value, json};
    let dir = scratch("bounce-failed-plugins");
    let mut e = soundcraft_engine::Engine::default();
    let vox = add_overflowing_track(&mut e, "Vox");
    let path = dir.join("Mix.wav");
    let one = json!([{"plugin": "Gain", "track": "Vox"}]);
    let says = "Gain on Vox put out invalid audio, so the rest was rendered without it";

    let fine = e.execute("file.bounce_mix", &json!({"path": path, "start": 0, "end": 40_000})).unwrap();
    assert!(fine.get("warning").is_none() && fine.get("failed_plugins").is_none(), "{fine}");
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "bit_depth": "32f", "dither": false})).unwrap();
    assert_eq!((&r["failed_plugins"], r["warning"].as_str()), (&one, Some(says)));
    let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
    let (before, after) = (file.channels[0][30_000], file.channels[0][90_000]);
    assert!(after > 0.0 && (before / after - soundcraft_dsp::db_to_gain(24.0)).abs() < 0.01, "{before} and {after}");

    // Found in the pass that measures, and once; the other warning stays in front.
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "target_lufs": -10, "true_peak_ceiling_db": -20})).unwrap();
    assert_eq!(r["failed_plugins"], one);
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("LUFS") && warning.ends_with(&format!("; {says}")), "{warning}");

    let bass = add_overflowing_track(&mut e, "Bass");
    let stems = json!({"dir": dir.join("stems")});
    let r = e.execute("file.bounce_stems", &stems).unwrap();
    assert_eq!(r["files"].as_array().map(Vec::len), Some(2));
    let file = |of: &str| format!("{} - {of}.wav", e.session().name);
    let (in_vox, in_bass) = (file("Vox"), file("Bass"));
    let both = json!([{"plugin": "Gain", "track": "Vox", "files": [in_vox]}, {"plugin": "Gain", "track": "Bass", "files": [in_bass]}]);
    assert_eq!(r["failed_plugins"], both);
    let named = format!("Gain on Vox (in {in_vox}), Gain on Bass (in {in_bass})");
    assert_eq!(r["warning"], format!("2 plugins put out invalid audio, so the rest was rendered without them: {named}"));

    // A bus has only what reaches it, and two tracks of one name are two.
    let bus = e.session_mut().add_bus("Stem", soundcraft_model::ChannelFormat::Stereo);
    e.session_mut().track_mut(bass).unwrap().mixer.output = soundcraft_model::Route::Bus(bus);
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "source": "Stem"})).unwrap();
    assert_eq!(r["failed_plugins"], json!([{"plugin": "Gain", "track": "Bass"}]));
    e.session_mut().track_mut(bass).unwrap().mixer.output = soundcraft_model::Route::Main;
    e.session_mut().track_mut(bass).unwrap().name = "Vox".into();
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true})).unwrap();
    assert_eq!(r["failed_plugins"].as_array().map(Vec::len), Some(2));

    // What nobody hears isn't missing.
    e.session_mut().track_mut(bass).unwrap().mixer.mute = true;
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true})).unwrap();
    assert_eq!(r["failed_plugins"], one);
    assert_eq!(e.execute("file.bounce_stems", &stems).unwrap()["failed_plugins"][0]["files"], json!([in_vox]));

    // Commit leaves the VCA out, however low it is.
    let s = e.session_mut();
    let vca = s.add_track(soundcraft_model::TrackKind::Vca, soundcraft_model::ChannelFormat::Stereo, None);
    s.track_mut(vca).unwrap().mixer.volume_db = -144.0;
    s.track_mut(vox).unwrap().mixer.vca = Some(vca.0);
    let r = e.execute("track.commit", &json!({"tracks": [vox.0]})).unwrap();
    assert_eq!((&r["failed_plugins"], r["warning"].as_str()), (&one, Some(says)));
    let quiet = e.execute("track.commit", &json!({"tracks": r["tracks"]})).unwrap();
    assert_eq!(quiet.get("warning"), None::<&Value>, "{quiet}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plugin on an aux that two stems go through may drop out of only one of them.
#[test]
fn a_plugin_shared_by_stems_is_named_with_the_stems_it_is_missing_from() {
    use serde_json::json;
    let dir = scratch("stems-failed-plugins");
    let mut e = soundcraft_engine::Engine::default();
    let (loud, calm) = (add_overflowing_track(&mut e, "Loud"), add_overflowing_track(&mut e, "Calm"));
    let s = e.session_mut();
    let bus = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let aux = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = soundcraft_model::Route::Bus(bus);
    for t in [loud, calm] {
        let mixer = &mut s.track_mut(t).unwrap().mixer;
        mixer.output = soundcraft_model::Route::Bus(bus);
        mixer.inserts[0] = None;
    }
    s.track_mut(calm).unwrap().mixer.volume_db = -60.0;
    e.execute("mix.insert", &json!({"track": aux.0, "slot": 0, "plugin": "gain", "params": {"gain": 24.0}})).unwrap();
    let r = e.execute("file.bounce_stems", &json!({"dir": dir})).unwrap();
    assert_eq!(r["files"].as_array().map(Vec::len), Some(2));
    let file = format!("{} - Loud.wav", e.session().name);
    assert_eq!(r["failed_plugins"], json!([{"plugin": "Gain", "track": "Verb", "files": [file]}]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A bounce, stems and Commit name a plugin that could not be loaded, and don't count as done without a word.
#[test]
fn a_render_says_which_plugins_could_not_be_loaded() {
    use serde_json::json;
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let dir = scratch("bounce-missing-plugin");
    let mut e = soundcraft_engine::Engine::default();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1_f32; 9_600]; 2] };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Vox"));
    let source = soundcraft_engine::io::add_source(s, "Vox", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "Vox", source, 0, 0, 9_600);
    soundcraft_engine::edit::place_clip(s, track, clip);
    let mix = json!({"path": dir.join("Mix.wav"), "replace": true});
    let commands =
        [("file.bounce_mix", mix), ("file.bounce_stems", json!({"dir": dir.join("stems")})), ("track.commit", json!({"tracks": [track.0]}))];
    for (command, params) in &commands {
        let reply = e.execute(command, params).unwrap();
        assert!(reply.get("missing_plugins").is_none() && reply.get("warning").is_none(), "{command}: {reply}");
    }
    assert!(e.undo(), "Commit, which leaves the track it was made from out of the mix");
    e.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.gone"));
    for (command, params) in &commands {
        let reply = e.execute(command, params).unwrap();
        let missing = &reply["missing_plugins"];
        assert_eq!(missing.as_array().map(Vec::len), Some(1), "{command}: {reply}");
        assert_eq!((&missing[0]["plugin"], &missing[0]["track"]), (&json!("clap:test.gone"), &json!("Vox")));
        assert!(reply["warning"].as_str().is_some_and(|w| w.contains("clap:test.gone on Vox")), "{command}: {reply}");
    }
    assert!(e.undo(), "Commit");
    let inserts = &mut e.session_mut().track_mut(track).unwrap().mixer.inserts;
    inserts[1] = inserts[0].clone();
    for (command, params) in &commands {
        let reply = e.execute(command, params).unwrap();
        assert_eq!(reply["missing_plugins"].as_array().map(Vec::len), Some(2), "{command}, the same plugin twice: {reply}");
    }
    assert!(e.undo(), "Commit");
    e.session_mut().track_mut(track).unwrap().mixer.inserts[1] = None;
    add_overflowing_track(&mut e, "Loud");
    let (bounce, params) = &commands[0];
    let reply = e.execute(bounce, params).unwrap();
    let named = |key: &str| (reply[key].as_array().map(Vec::len), reply[key][0]["track"].as_str().map(str::to_owned));
    assert_eq!((named("missing_plugins"), named("failed_plugins")), ((Some(1), Some("Vox".into())), (Some(1), Some("Loud".into()))));
    let warning = reply["warning"].as_str().unwrap();
    assert!(warning.contains("clap:test.gone on Vox") && warning.contains("Gain on Loud"), "neither hides the other: {warning}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A muted instrument track that sends pre-fader to an audible return is skipped when silent, and still reports its
/// missing instrument without duplicating a missing plugin on the shared return.
#[test]
fn a_silent_muted_stem_reports_a_plugin_that_could_not_be_loaded() {
    use serde_json::json;
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let dir = scratch("bounce-silent-muted-missing-plugin");
    let mut e = soundcraft_engine::Engine::default();
    let sr = e.session().sample_rate.hz();
    let frames = sr as usize / 4;
    let samples: Vec<f32> = (0..frames).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / sr as f32).sin()).collect();
    let audio = craft_audio::AudioBuffer { sample_rate: sr, channels: vec![samples.clone(), samples] };
    let s = e.session_mut();
    let bus = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let aux = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    {
        let t = s.track_mut(aux).unwrap();
        t.mixer.input = soundcraft_model::Route::Bus(bus);
        t.mixer.output = soundcraft_model::Route::Main;
        t.mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.aux-gone"));
    }
    let muted = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("SilentKeys"));
    let clip = soundcraft_model::Clip::midi(s.new_clip_id(), "Notes", 0, frames as i64, Default::default());
    soundcraft_engine::edit::place_clip(s, muted, clip);
    {
        let t = s.track_mut(muted).unwrap();
        t.mixer.mute = true;
        t.instrument = Some(soundcraft_model::Insert::new("clap:test.muted-gone"));
        let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(bus));
        send.level_db = 0.0;
        send.pre_fader = true;
        t.mixer.sends[0] = Some(send);
    }
    let audible = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Vox"));
    let source = soundcraft_engine::io::add_source(s, "Vox", audio, None, FileFormat::Wav);
    let audio_clip = soundcraft_model::Clip::audio(s.new_clip_id(), "Vox", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, audible, audio_clip);
    {
        let mut send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(bus));
        send.level_db = 0.0;
        send.pre_fader = true;
        s.track_mut(audible).unwrap().mixer.sends[0] = Some(send);
    }
    let reply = e.execute("file.bounce_stems", &json!({"dir": dir.join("stems"), "start": 0, "end": frames})).unwrap();
    let files = reply["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "only the audible audio track gets a stem: {reply}");
    assert!(files[0].as_str().unwrap().contains("Vox"), "{reply}");
    let missing = reply["missing_plugins"].as_array().unwrap();
    assert_eq!(missing.len(), 2, "missing muted instrument + deduplicated aux plugin: {reply}");
    let ids: Vec<&str> = missing.iter().filter_map(|m| m["plugin"].as_str()).collect();
    assert!(ids.contains(&"clap:test.muted-gone") && ids.contains(&"clap:test.aux-gone"), "{reply}");
    let warning = reply["warning"].as_str().unwrap();
    assert!(warning.contains("clap:test.muted-gone on SilentKeys") && warning.contains("clap:test.aux-gone on Verb"), "{warning}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved session with a clip on each of `tracks` whose file has gone away, opened again.
fn with_missing_audio(dir: &std::path::Path, tracks: &[&str]) -> soundcraft_engine::Engine {
    let mut e = soundcraft_engine::Engine::default();
    let s = e.session_mut();
    for name in tracks {
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some(name));
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
        let take = format!("{name} take");
        let source = soundcraft_engine::io::add_source(s, &take, audio, None, FileFormat::Wav);
        // Two clips of one file.
        for start in [0, 48_000] {
            let clip = soundcraft_model::Clip::audio(s.new_clip_id(), &take, source, 0, start, 48_000);
            soundcraft_engine::edit::place_clip(s, track, clip);
        }
    }
    let path = dir.join("Song.scraft");
    soundcraft_engine::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
    std::fs::remove_dir_all(dir.join("Audio Files")).unwrap();
    let mut e = soundcraft_engine::Engine::default();
    assert_eq!(soundcraft_engine::io::open_session(&mut e, &path).unwrap().len(), tracks.len());
    e
}

/// A bounce plays a clip whose file is missing as silence, and says so.
#[test]
fn a_bounce_names_the_audio_it_was_rendered_without() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox", "Bass"]);
    let (vox, bass) = (e.session().tracks[0].id, e.session().tracks[1].id);
    let named = |track: &str| json!({"audio": format!("{track} take"), "track": track});
    let path = dir.path().join("Mix.wav");
    let mix = json!({"path": path, "replace": true});

    let r = e.execute("file.bounce_mix", &mix).unwrap();
    assert_eq!(r["missing_audio"], json!([named("Vox"), named("Bass")]), "each file once");
    assert!(r["warning"].as_str().is_some_and(|w| w.contains("Vox take on Vox, Bass take on Bass")), "{r}");
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "target_lufs": -14})).unwrap();
    assert_eq!(r["missing_audio"], json!([named("Vox"), named("Bass")]), "a second pass names nothing twice");
    let r = e.execute("file.bounce_stems", &json!({"dir": dir.path().join("stems")})).unwrap();
    assert_eq!(r["missing_audio"], json!([named("Vox"), named("Bass")]));

    // What nobody hears in the file isn't missing from it.
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "start": 96_000, "end": 144_000})).unwrap();
    assert!(r.get("missing_audio").is_none() && r.get("warning").is_none_or(|w| !w.as_str().unwrap().contains("missing")), "{r}");
    e.session_mut().track_mut(vox).unwrap().mixer.mute = true;
    assert_eq!(e.execute("file.bounce_mix", &mix).unwrap()["missing_audio"], json!([named("Bass")]));
    for clip in &mut e.session_mut().track_mut(bass).unwrap().playlist_mut().unwrap().clips {
        clip.muted = true;
    }
    assert!(e.execute("file.bounce_mix", &mix).unwrap().get("missing_audio").is_none());

    // A plugin's sample counts like a clip's audio, while the plugin is on.
    let source = e.session().sources[0].id;
    e.execute("mix.insert", &json!({"track": bass.0, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    e.session_mut().track_mut(bass).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(source);
    // Its sample isn't heard while the track plays nothing: all its clips are muted.
    assert!(e.execute("file.bounce_mix", &mix).unwrap().get("missing_audio").is_none());
    for clip in &mut e.session_mut().track_mut(bass).unwrap().playlist_mut().unwrap().clips {
        clip.muted = false;
    }
    let sample = json!({"audio": "Vox take", "track": "Bass"});
    let r = e.execute("file.bounce_mix", &mix).unwrap();
    assert_eq!(r["missing_audio"], json!([named("Bass"), sample]), "while the track plays, its sample counts");
    // Nor in a range without clips of the track.
    let r = e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "start": 96_000, "end": 144_000})).unwrap();
    assert!(r.get("missing_audio").is_none(), "{r}");
    e.session_mut().track_mut(bass).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
    assert_eq!(e.execute("file.bounce_mix", &mix).unwrap()["missing_audio"], json!([named("Bass")]));

    // A plugin that could not be loaded is named beside it.
    soundcraft_clap_host::set_system_folders(false);
    e.session_mut().track_mut(bass).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test.gone"));
    for (command, params) in [("file.bounce_mix", mix), ("file.bounce_stems", json!({"dir": dir.path().join("stems")}))] {
        let r = e.execute(command, &params).unwrap();
        assert_eq!(
            (&r["missing_audio"][0]["audio"], &r["missing_plugins"][0]["plugin"]),
            (&json!("Bass take"), &json!("clap:test.gone")),
            "{command}"
        );
        let warning = r["warning"].as_str().unwrap();
        assert!(warning.contains("Bass take on Bass") && warning.contains("clap:test.gone on Bass"), "{command}: {warning}");
    }
}

/// A MIDI track plays its notes later or earlier by its MIDI Track Offset: its plugin's sample is heard there.
#[test]
fn a_plugin_sample_is_heard_where_the_midi_track_offset_puts_the_notes() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox"]);
    let vox = e.session().tracks[0].id;
    e.session_mut().track_mut(vox).unwrap().mixer.mute = true;
    let source = e.session().sources[0].id;
    let keys = e.session_mut().add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("Keys"));
    let clip = soundcraft_model::Clip::midi(e.session_mut().new_clip_id(), "Keys", 96_000, 48_000, Default::default());
    soundcraft_engine::edit::place_clip(e.session_mut(), keys, clip);
    let mut sampler = soundcraft_model::Insert::new("ir_reverb");
    sampler.sample = Some(source);
    e.session_mut().track_mut(keys).unwrap().instrument = Some(sampler);
    let path = dir.path().join("Mix.wav");
    let bounce = |e: &mut soundcraft_engine::Engine, start: i64| {
        e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "start": start, "end": start + 48_000})).unwrap()
    };
    let named = json!([{"audio": "Vox take", "track": "Keys"}]);

    assert_eq!(bounce(&mut e, 96_000)["missing_audio"], named, "no offset: the notes play where the clip is");
    assert!(bounce(&mut e, 336_000).get("missing_audio").is_none());
    e.execute("event.midi_track_offsets", &json!({"track": keys.0, "offset": 240_000})).unwrap();
    assert!(bounce(&mut e, 96_000).get("missing_audio").is_none(), "later: nothing plays where the clip is");
    assert_eq!(bounce(&mut e, 336_000)["missing_audio"], named, "later: the notes play 5 s after the clip");
    e.execute("event.midi_track_offsets", &json!({"track": keys.0, "offset": -96_000})).unwrap();
    assert!(bounce(&mut e, 96_000).get("missing_audio").is_none(), "earlier: nothing plays where the clip is");
    assert_eq!(bounce(&mut e, 0)["missing_audio"], named, "earlier: the notes play before the clip");
}

/// A note rings on after its clip ends, and with it the plugin's sample: a bounce that starts there names it.
#[test]
fn a_plugin_sample_is_heard_while_a_note_rings_past_its_clip() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox"]);
    let s = e.session_mut();
    s.tracks[0].mixer.mute = true;
    let source = s.sources[0].id;
    let keys = s.add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("Keys"));
    let mut sequence = soundcraft_midi::Sequence::default();
    // From the start of the clip to 3 s, and the clip is 1 s long.
    let length = s.tempo.samples_to_ticks(144_000, s.sample_rate);
    sequence.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length });
    let clip = soundcraft_model::Clip::midi(s.new_clip_id(), "Keys", 0, 48_000, sequence);
    soundcraft_engine::edit::place_clip(s, keys, clip);
    let mut sampler = soundcraft_model::Insert::new("ir_reverb");
    sampler.sample = Some(source);
    s.track_mut(keys).unwrap().instrument = Some(sampler);
    let path = dir.path().join("Mix.wav");
    let mut bounce =
        |start: i64| e.execute("file.bounce_mix", &json!({"path": path, "replace": true, "start": start, "end": start + 48_000})).unwrap();

    assert_eq!(bounce(96_000)["missing_audio"], json!([{"audio": "Vox take", "track": "Keys"}]), "the note still sounds");
    assert!(bounce(192_000).get("missing_audio").is_none(), "the note is over");
}

/// A muted track whose pre-fader send is in the mix gets no stem while its file is missing, so the answer names it.
#[test]
fn stems_name_the_missing_audio_of_a_muted_track_that_still_sends() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox"]);
    let s = e.session_mut();
    let verb = soundcraft_model::Route::Bus(s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo));
    let ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(ret).unwrap().mixer.input = verb.clone();
    let mut send = soundcraft_model::SendSlot::new(verb);
    (send.pre_fader, send.level_db) = (true, 0.0);
    let mixer = &mut s.tracks[0].mixer;
    mixer.mute = true;
    mixer.sends[0] = Some(send);
    let r = e.execute("file.bounce_stems", &json!({"dir": dir.path().join("stems")})).unwrap();
    assert_eq!(r["missing_audio"], json!([{"audio": "Vox take", "track": "Vox"}]), "{r}");
}

/// Two such tracks into one return whose reverb has lost its sample: neither gets a stem, and the return is named once.
#[test]
fn stems_name_the_missing_sample_of_a_return_once_for_all_muted_tracks() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox", "Bass"]);
    let source = e.session().sources[0].id;
    let s = e.session_mut();
    let verb = soundcraft_model::Route::Bus(s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo));
    for t in &mut s.tracks {
        let mut send = soundcraft_model::SendSlot::new(verb.clone());
        (send.pre_fader, send.level_db) = (true, 0.0);
        t.mixer.mute = true;
        t.mixer.sends[0] = Some(send);
    }
    let ret = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    let mut reverb = soundcraft_model::Insert::new("ir_reverb");
    reverb.sample = Some(source);
    let mixer = &mut s.track_mut(ret).unwrap().mixer;
    (mixer.input, mixer.inserts[0]) = (verb, Some(reverb));
    let r = e.execute("file.bounce_stems", &json!({"dir": dir.path().join("stems")})).unwrap();
    assert_eq!(r["files"], json!([]));
    let named: Vec<&str> = r["missing_audio"].as_array().unwrap().iter().filter_map(|m| m["track"].as_str()).collect();
    assert_eq!(named.iter().filter(|t| **t == "Verb").count(), 1, "{named:?}");
    assert!(named.contains(&"Vox") && named.contains(&"Bass"), "{named:?}");
}
/// A session copied without its audio can miss hundreds of files: the sentence stays short, the list doesn't.
#[test]
fn a_bounce_without_many_files_lists_them_all_in_a_short_warning() {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (1..=40).map(|i| format!("Track {i}")).collect();
    let mut e = with_missing_audio(dir.path(), &names.iter().map(String::as_str).collect::<Vec<_>>());
    let r = e.execute("file.bounce_mix", &serde_json::json!({"path": dir.path().join("Mix.wav")})).unwrap();
    assert_eq!(r["missing_audio"].as_array().map(Vec::len), Some(40));
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("40 audio files") && warning.contains("Track 1") && !warning.contains("Track 40"), "{warning}");
}

/// Stems without both a file and a plugin name both. An aux with a missing sample is in two stems, and is named once.
#[test]
fn stems_name_the_missing_audio_and_the_plugins_that_dropped_out() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox"]);
    let vox = e.session().tracks[0].id;
    let source = e.session().sources[0].id;
    let loud = add_overflowing_track(&mut e, "Loud");
    let s = e.session_mut();
    let bus = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let aux = s.add_track(soundcraft_model::TrackKind::Aux, soundcraft_model::ChannelFormat::Stereo, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = soundcraft_model::Route::Bus(bus);
    let mut reverb = soundcraft_model::Insert::new("ir_reverb");
    reverb.sample = Some(source);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(reverb);
    for t in [vox, loud] {
        s.track_mut(t).unwrap().mixer.sends[0] = Some(soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(bus)));
    }

    let r = e.execute("file.bounce_stems", &json!({"dir": dir.path().join("stems")})).unwrap();
    assert_eq!(r["files"].as_array().map(Vec::len), Some(2));
    assert_eq!(r["missing_audio"], json!([{"audio": "Vox take", "track": "Vox"}, {"audio": "Vox take", "track": "Verb"}]));
    let file = format!("{} - Loud.wav", e.session().name);
    assert_eq!(r["failed_plugins"], json!([{"plugin": "Gain", "track": "Loud", "files": [file]}]));
    let warning = r["warning"].as_str().unwrap();
    assert!(warning.contains("Vox take on Vox, Vox take on Verb") && warning.contains("Gain on Loud"), "{warning}");
}

/// Track Bounce and Commit would put the original away behind a silent track: they refuse, by the clip's name.
#[test]
fn track_bounce_refuses_audio_that_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox"]);
    let vox = e.session().tracks[0].id;
    let err = e.execute("track.bounce", &serde_json::json!({"tracks": [vox.0]})).unwrap_err().to_string();
    assert!(err.contains("Vox take"), "{err}");
    let old = e.session().track(vox).unwrap();
    assert!(!old.inactive && !old.hidden, "the original stays");
}

/// A track that monitors the bus that is its input plays that instead of its clips, so their files aren't missing from the
/// bounce. Its plugins run on what comes from the bus, clips or not, so their samples are.
#[test]
fn a_bounce_through_a_track_that_monitors_a_bus_names_no_clip_it_does_not_play() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let mut e = with_missing_audio(dir.path(), &["Vox", "Print"]);
    let (vox, print) = (e.session().tracks[0].id, e.session().tracks[1].id);
    e.execute("track.input", &json!({"tracks": [print.0], "input": "Mix", "create_bus": true})).unwrap();
    e.execute("track.output", &json!({"tracks": [vox.0], "output": "Mix"})).unwrap();
    e.session_mut().track_mut(print).unwrap().mixer.input_monitor = true;
    let named = |track: &str| json!({"audio": format!("{track} take"), "track": track});
    let mix = json!({"path": dir.path().join("Mix.wav"), "replace": true});

    assert_eq!(e.execute("file.bounce_mix", &mix).unwrap()["missing_audio"], json!([named("Vox")]));
    let source = e.session().sources[1].id;
    e.execute("mix.insert", &json!({"track": print.0, "slot": 0, "plugin": "ir_reverb"})).unwrap();
    let s = e.session_mut();
    s.track_mut(print).unwrap().mixer.inserts[0].as_mut().unwrap().sample = Some(source);
    s.track_mut(print).unwrap().playlist_mut().unwrap().clips.clear();
    assert_eq!(e.execute("file.bounce_mix", &mix).unwrap()["missing_audio"], json!([named("Vox"), named("Print")]));
}

/// "Vox" and "Bass" play into the return "First", which plays into "Second", by outputs or by sends. "First" is an aux
/// or folder, or an audio track monitoring its input. No return is Solo Safe, as in a song from before new auxes were.
fn two_returns_in_a_row(first: &str, by_send: bool) -> soundcraft_engine::Engine {
    use serde_json::json;
    let mut s = soundcraft_model::Session::new("Song", soundcraft_time::SampleRate::new(8_000).unwrap());
    for (n, name) in ["Vox", "Bass"].into_iter().enumerate() {
        let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some(name));
        let tone: Vec<f32> = (0..2_000).map(|i| 0.25 * (0.1 * (n + 2) as f32 * i as f32).sin()).collect();
        let audio = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![tone.clone(), tone] };
        let source = soundcraft_engine::io::add_source(&mut s, name, audio, None, FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), name, source, 0, 0, 2_000);
        soundcraft_engine::edit::place_clip(&mut s, track, clip);
    }
    let mut e = soundcraft_engine::Engine::new(s);
    let mut run = |id: &str, params: serde_json::Value| e.execute(id, &params).unwrap_or_else(|err| panic!("{id} {params}: {err}"));
    for (kind, name, bus) in [(first, "First", "A"), ("aux", "Second", "B")] {
        run("mix.new_bus", json!({"name": bus}));
        run("track.new", json!({"kind": kind, "name": name}));
        run("track.input", json!({"tracks": [name], "input": bus}));
        run("mix.solo_safe", json!({"tracks": [name], "value": false}));
    }
    for (from, to) in [("Vox", "A"), ("Bass", "A"), ("First", "B")] {
        if by_send {
            run("mix.send", json!({"track": from, "slot": 0, "bus": to, "level_db": 0.0}));
        } else {
            run("track.output", json!({"tracks": [from], "output": to}));
        }
    }
    if first == "audio" {
        let id = e.session().track_by_name("First").unwrap().id;
        e.session_mut().track_mut(id).unwrap().mixer.input_monitor = true;
    }
    e
}

/// The mix is the sum of its stems, so nothing of a track is missing from its stem and nothing is in two.
#[test]
fn stems_hold_what_comes_through_several_returns_in_a_row() {
    for first in ["aux", "folder", "audio"] {
        for by_send in [false, true] {
            let e = two_returns_in_a_row(first, by_send);
            let range = Range::new(0, 2_000);
            let mix = soundcraft_mix::render_range(e.session(), range, 1024);
            let dir = tempfile::tempdir().unwrap();
            let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
            let files = bounce_stems(&e, &dir.path().to_string_lossy(), range, &opts).unwrap();
            let stems: Vec<_> = files.iter().map(|f| craft_audio::decode(&std::fs::read(f).unwrap(), None).unwrap().1).collect();
            assert_eq!(stems.len(), if first == "audio" { 3 } else { 2 });
            assert_eq!(stems.iter().filter(|stem| stem.peak() > 0.1).count(), 2, "{first}, by send {by_send}");
            for (ch, mixed) in mix.iter().enumerate() {
                for (i, x) in mixed.iter().enumerate() {
                    let sum: f32 = stems.iter().map(|stem| stem.channels[ch][i]).sum();
                    assert!((sum - x).abs() < 1e-4, "{first}, by send {by_send}, sample {i}: {sum}, not {x}");
                }
            }
        }
    }
}

#[test]
fn a_muted_source_still_has_a_stem_through_a_monitored_bus() {
    let mut e = two_returns_in_a_row("audio", true);
    let vox = e.session().track_by_name("Vox").unwrap().id;
    let mixer = &mut e.session_mut().track_mut(vox).unwrap().mixer;
    mixer.mute = true;
    mixer.sends[0].as_mut().unwrap().pre_fader = true;
    let dir = tempfile::tempdir().unwrap();
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    let files = bounce_stems(&e, &dir.path().to_string_lossy(), Range::new(0, 2_000), &opts).unwrap();
    let path = files.iter().find(|p| p.ends_with("Vox.wav")).expect("Vox stem");
    assert!(craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.peak() > 0.1);
}

/// A return that makes a sound of its own, behind a send or return that stays silent, is in no stem. One that is
/// opened later is.
#[test]
fn stems_leave_out_a_return_that_nothing_reaches() {
    use serde_json::json;
    use soundcraft_model::AutoParam;
    /// Whether the tone of "Second" is in the stems of "Vox" and "Bass" after `change` to the track `on`: "First", or
    /// "Group", the VCA Master it is a member of.
    fn tone_in_stems(on: &str, change: impl Fn(&mut soundcraft_model::Track)) -> Vec<bool> {
        let mut e = two_returns_in_a_row("aux", true);
        let group = e.session_mut().add_track(soundcraft_model::TrackKind::Vca, soundcraft_model::ChannelFormat::Mono, Some("Group"));
        let stems = |e: &soundcraft_engine::Engine| -> Vec<_> {
            let dir = tempfile::tempdir().unwrap();
            let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
            let files = bounce_stems(e, &dir.path().to_string_lossy(), Range::new(0, 2_000), &opts).unwrap();
            files.iter().map(|f| craft_audio::decode(&std::fs::read(f).unwrap(), None).unwrap().1.channels).collect()
        };
        e.session_mut().tracks.iter_mut().find(|t| t.name == "First").unwrap().mixer.vca = Some(group.0);
        change(e.session_mut().tracks.iter_mut().find(|t| t.name == on).unwrap());
        let without = stems(&e);
        e.execute("mix.insert", &json!({"track": "Second", "slot": 0, "plugin": "signal_generator"})).unwrap();
        stems(&e).iter().zip(&without).map(|(with, without)| with != without).collect()
    }
    let send_muted = |t: &mut soundcraft_model::Track| t.mixer.sends[0].as_mut().unwrap().mute = true;
    assert_eq!(tone_in_stems("First", send_muted), [false, false], "a muted send");
    assert_eq!(tone_in_stems("First", |t| t.mixer.mute = true), [false, false], "a muted return");
    let send = AutoParam::SendMute(0);
    for (on, param, switch_muted) in
        [("First", &send, false), ("First", &send, true), ("First", &AutoParam::Mute, false), ("Group", &AutoParam::Mute, false)]
    {
        let mute = |t: &mut soundcraft_model::Track| {
            t.mixer.sends[0].iter_mut().for_each(|send| send.mute = switch_muted);
            t.lane_mut(param).set_point(0, 1.0);
        };
        let opened_later = |t: &mut soundcraft_model::Track| {
            mute(t);
            t.lane_mut(param).set_point(1_000, 0.0);
        };
        let case = format!("{param:?} of {on}, send switch muted {switch_muted}");
        assert_eq!(tone_in_stems(on, mute), [false, false], "{case}: muted all through");
        assert_eq!(tone_in_stems(on, opened_later), [true, true], "{case}: opened later");
    }
    let pre_fader = |t: &mut soundcraft_model::Track| {
        t.mixer.sends[0].as_mut().unwrap().pre_fader = true;
        t.lane_mut(&AutoParam::Mute).set_point(0, 1.0);
    };
    assert_eq!(tone_in_stems("First", pre_fader), [true, true], "a pre-fader send of a muted return");
    assert_eq!(tone_in_stems("First", |_| {}), [true, true], "an open send");
}

#[test]
fn malformed_stem_windows_are_refused_before_creating_the_folder() {
    use soundcraft_engine::{Engine, io::StemBounce};
    use soundcraft_time::MAX_POSITION;
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("Stems");
    let dir = destination.to_str().unwrap();
    let mut e = Engine::default();
    e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, None);
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav);
    for range in
        [Range { start: 2, end: 1 }, Range { start: -MAX_POSITION - 1, end: -MAX_POSITION }, Range { start: MAX_POSITION, end: MAX_POSITION + 1 }]
    {
        assert!(StemBounce::new(&e, dir, range, &opts, false).is_err(), "{range:?}");
        assert!(!destination.exists());
    }
}

#[test]
fn stem_job_checks_the_combined_start_and_length_before_creating_the_folder() {
    use soundcraft_engine::Engine;
    use soundcraft_time::MAX_POSITION;
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("Stems");
    let mut e = Engine::default();
    e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, None);
    let args = serde_json::json!({"dir": destination,"start": MAX_POSITION,"length":1});
    assert!(soundcraft_engine::cmd::stems_job(&e, &args).is_err());
    assert!(!destination.exists());
    assert!(e.execute("file.bounce_stems", &args).is_err());
    assert!(!destination.exists());
    let valid = serde_json::json!({"dir": destination,"start": MAX_POSITION - 1,"length":1});
    assert!(soundcraft_engine::cmd::stems_job(&e, &valid).is_ok());
    assert!(destination.is_dir());
}

/// A delay that goes up on the way makes the file longer by as much, at the session's rate and at another, also when
/// the bounce is normalized and so renders twice.
#[test]
fn a_bounce_goes_on_for_a_delay_that_goes_up_on_the_way() {
    let mut e = soundcraft_engine::Engine::default();
    let frames = 9_600usize;
    let mut click = vec![0.0f32; frames];
    click[9_500] = 0.5;
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![click.clone(), click] };
    let s = e.session_mut();
    let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Click"));
    s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Slow"));
    let source = soundcraft_engine::io::add_source(s, "click", audio, None, FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "click", source, 0, 0, frames as i64);
    soundcraft_engine::edit::place_clip(s, track, clip);
    e.execute("mix.insert", &serde_json::json!({"track": "Slow", "slot": 0, "plugin": "compressor"})).unwrap();
    for (at, value) in [(4_799, 0.0), (4_800, 5.0)] {
        let point = serde_json::json!({"track": "Slow", "param": "plugin:a:lookahead", "at": at, "value": value});
        e.execute("automation.set_point", &point).unwrap();
    }
    let dir = scratch("bounce-growing-delay");
    for (rate, long, at) in [(48_000, 9_840, 9_740), (96_000, 19_680, 19_480)] {
        for normalize in [false, true] {
            let path = dir.join(format!("Mix-{rate}-{normalize}.wav"));
            let params = serde_json::json!({
                "path": path, "bit_depth": "32f", "dither": false, "normalize": normalize, "sample_rate": rate, "start": 0, "end": frames,
            });
            let told = e.execute("file.bounce_mix", &params).unwrap();
            assert_eq!((&told["frames"], &told["seconds"]), (&serde_json::json!(long), &serde_json::json!(0.205)));
            let (_, file) = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap();
            let left = &file.channels[0];
            let loudest = (0..left.len()).max_by(|a, b| left[*a].abs().total_cmp(&left[*b].abs())).unwrap();
            assert_eq!((left.len(), loudest), (long, at), "{rate} Hz, normalize={normalize}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
