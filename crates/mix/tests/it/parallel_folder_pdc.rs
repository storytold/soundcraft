//! Synthetic impulse measurement for #2040. No third-party plug-ins or user sessions.

use craft_audio::AudioBuffer;
use soundcraft_mix::{Alignment, MixEngine, PreparedPathPdc, RangeRender, render_bus, render_range};
use soundcraft_model::{BusId, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::{Range, SampleRate};
use std::sync::Arc;

const MARKER: usize = 2048;
const FRAMES: usize = 4096;
const AMPLITUDE: f32 = 0.125;

fn click(s: &mut Session, name: &str, id: SourceId, channel: usize) -> TrackId {
    let mut channels = vec![vec![0.0f32; FRAMES]; 2];
    channels[channel][MARKER] = AMPLITUDE;
    s.pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: s.sample_rate.hz(), channels })));
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, id, 0, 0, FRAMES as i64));
    track
}

fn node(s: &mut Session, kind: TrackKind, name: &str, input: BusId, output: Route) -> TrackId {
    let id = s.add_track(kind, ChannelFormat::Stereo, Some(name));
    let mixer = &mut s.track_mut(id).unwrap().mixer;
    mixer.input = Route::Bus(input);
    mixer.output = output;
    id
}

fn send(s: &mut Session, source: TrackId, target: BusId, level_db: f32) {
    let mut slot = SendSlot::new(Route::Bus(target));
    slot.level_db = level_db;
    s.track_mut(source).unwrap().mixer.sends[0] = Some(slot);
}

fn lookahead(ms: f32) -> Insert {
    let mut ins = Insert::new("compressor");
    ins.params.insert("lookahead".into(), ms);
    ins.params.insert("ratio".into(), 1.0);
    ins
}

fn peaks(channel: &[f32], positive: bool) -> Vec<usize> {
    channel
        .iter()
        .enumerate()
        .filter_map(|(i, sample)| {
            let sample = if positive { *sample } else { -*sample };
            (sample > 1e-4).then_some(i)
        })
        .collect()
}

#[test]
fn parallel_folder_pdc_single_aux_control() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let vox = click(&mut s, "Vox", SourceId(902), 0);
    click(&mut s, "Ref", SourceId(903), 1);
    let bus = s.add_bus("Vox", ChannelFormat::Stereo);
    s.track_mut(vox).unwrap().mixer.output = Route::Bus(bus);
    let aux = node(&mut s, TrackKind::Aux, "Vox return", bus, Route::Main);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    for block in [64, 256, 1024] {
        let pcm = render_range(&s, Range::new(0, FRAMES as i64), block);
        assert_eq!(peaks(&pcm[0], true), [MARKER], "control Vox, block {block}");
        assert_eq!(peaks(&pcm[1], true), [MARKER], "control Ref, block {block}");
    }
}

#[test]
fn parallel_folder_pdc_aligns_vocal_returns_and_reference() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let vox = click(&mut s, "Vox", SourceId(902), 0);
    let reference = click(&mut s, "Ref", SourceId(903), 1);
    let folder_in = s.add_bus("Folder In", ChannelFormat::Stereo);
    let parallel_in = s.add_bus("Parallel In", ChannelFormat::Stereo);
    let fx_in = s.add_bus("FX In", ChannelFormat::Stereo);
    let submix_in = s.add_bus("Submix In", ChannelFormat::Stereo);
    let vox_mixer = &mut s.track_mut(vox).unwrap().mixer;
    vox_mixer.output = Route::Bus(folder_in);
    vox_mixer.inserts[0] = Some(Insert::new("maximizer"));
    vox_mixer.inserts[1] = Some(lookahead(1.0));
    s.track_mut(reference).unwrap().mixer.output = Route::Bus(submix_in);

    let parallel = node(&mut s, TrackKind::Aux, "Parallel return", parallel_in, Route::Bus(folder_in));
    s.track_mut(parallel).unwrap().mixer.inserts[0] = Some(lookahead(0.5));
    let folder = node(&mut s, TrackKind::Folder, "Vocal folder", folder_in, Route::Bus(submix_in));
    let mut bypassed = Insert::new("maximizer");
    bypassed.bypass = true;
    s.track_mut(folder).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    s.track_mut(folder).unwrap().mixer.inserts[1] = Some(bypassed);
    let fx = node(&mut s, TrackKind::Aux, "FX return (polarity marker)", fx_in, Route::Bus(submix_in));
    s.track_mut(fx).unwrap().mixer.phase_invert = true;
    let submix = node(&mut s, TrackKind::Aux, "Submix", submix_in, Route::Main);
    s.track_mut(submix).unwrap().mixer.inserts[0] = Some(Insert::new("maximizer"));
    send(&mut s, vox, parallel_in, -6.0);
    // Invert and attenuate the synthetic FX copy: it is detectable as a distinct negative
    // marker when late, but does not cancel the dry positive marker when aligned.
    send(&mut s, folder, fx_in, -12.0);

    // Keep every send slot and bus in the graph in all variants. Muted sends have
    // been relevant to previous PDC fallbacks, so don't conflate graph and gain.
    let mut folder_fx_muted = s.clone();
    folder_fx_muted.track_mut(folder).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    let mut both_sends_muted = folder_fx_muted.clone();
    both_sends_muted.track_mut(vox).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;

    fn roundtrip(pcm: Vec<Vec<f32>>, rate: u32) -> AudioBuffer {
        let wav = craft_audio::encode(
            &AudioBuffer { sample_rate: rate, channels: pcm },
            &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32),
        )
        .unwrap();
        let (_, decoded) = craft_audio::decode(&wav, None).unwrap();
        assert_eq!(decoded.sample_rate, rate);
        decoded
    }
    let mut measured = Vec::new();
    for block in [64, 256, 1024] {
        let pcm = roundtrip(render_range(&s, Range::new(0, FRAMES as i64), block), s.sample_rate.hz()).channels;
        assert_eq!(pcm[0].len(), FRAMES);
        measured.push((block, peaks(&pcm[0], true), peaks(&pcm[0], false), peaks(&pcm[1], true), pcm[0][MARKER]));
    }
    eprintln!("marker {MARKER}; (block, Vox+parallel, inverted FX, Ref, vocal sample at marker): {measured:?}");
    // Selected bus uses its own latency, and its range origin is not sample zero.
    let selected = roundtrip(render_bus(&s, submix_in, Range::new(1024, 3072), 177), s.sample_rate.hz());
    assert_eq!(selected.channels[0].len(), 2048);
    assert_eq!(peaks(&selected.channels[0], true), [MARKER - 1024]);
    assert_eq!(peaks(&selected.channels[1], true), [MARKER - 1024]);

    let mut no_sends = s.clone();
    no_sends.track_mut(vox).unwrap().mixer.sends[0] = None;
    no_sends.track_mut(folder).unwrap().mixer.sends[0] = None;
    let pcm = render_range(&no_sends, Range::new(0, FRAMES as i64), 256);
    assert_eq!(peaks(&pcm[0], true), [MARKER]);
    assert_eq!(peaks(&pcm[1], true), [MARKER]);
    for (block, vocal, fx, reference, full) in measured {
        assert_eq!(reference, [MARKER], "offline Ref timeline, block {block}");
        assert_eq!(vocal, [MARKER], "dry/parallel Vox alignment, block {block}");
        assert!(fx.is_empty(), "FX contributes no separate late pulse, block {block}: {fx:?}");
        let dry_parallel = render_range(&folder_fx_muted, Range::new(0, FRAMES as i64), block)[0][MARKER];
        let dry = render_range(&both_sends_muted, Range::new(0, FRAMES as i64), block)[0][MARKER];
        assert!(dry_parallel > dry + 1e-3, "the parallel return must contribute to the aligned pulse");
        assert!(full < dry_parallel - 1e-3, "the inverted FX return must contribute to the aligned pulse");
    }
}

fn serial_session(rate: SampleRate) -> (Session, TrackId, TrackId) {
    let mut s = Session::new("Synthetic serial graph", rate);
    let vox = click(&mut s, "Vox", SourceId(902), 0);
    let reference = click(&mut s, "Ref", SourceId(903), 1);
    let first = s.add_bus("First", ChannelFormat::Stereo);
    let second = s.add_bus("Second", ChannelFormat::Stereo);
    s.track_mut(vox).unwrap().mixer.output = Route::Bus(first);
    node(&mut s, TrackKind::Aux, "First return", first, Route::Bus(second));
    let latent = node(&mut s, TrackKind::Aux, "Latent return", second, Route::Main);
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    (s, reference, latent)
}

#[test]
fn parallel_folder_pdc_unused_muted_send_does_not_disable_serial_alignment() {
    for rate in [SampleRate::HZ_48000, SampleRate::HZ_44100] {
        let (mut s, reference, _) = serial_session(rate);
        for with_send in [false, true] {
            if with_send {
                let unused = s.add_bus("Unused", ChannelFormat::Stereo);
                send(&mut s, reference, unused, 0.0);
                s.track_mut(reference).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
            }
            let pcm = render_range(&s, Range::new(0, FRAMES as i64), 256);
            assert_eq!(peaks(&pcm[0], true), [MARKER], "serial, muted unused send {with_send}");
            assert_eq!(peaks(&pcm[1], true), [MARKER], "reference, muted unused send {with_send}");
        }
    }
}

#[test]
fn parallel_folder_pdc_one_layer_send_aligns_and_creative_echo_stays_late() {
    let mut s = Session::default();
    let vox = click(&mut s, "Vox", SourceId(902), 0);
    click(&mut s, "Ref", SourceId(903), 1);
    let source = s.add_bus("Folder In", ChannelFormat::Stereo);
    let fx_bus = s.add_bus("FX In", ChannelFormat::Stereo);
    s.track_mut(vox).unwrap().mixer.output = Route::Bus(source);
    let folder = node(&mut s, TrackKind::Folder, "Folder", source, Route::Main);
    s.track_mut(folder).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    send(&mut s, folder, fx_bus, -6.0);
    let fx = node(&mut s, TrackKind::Aux, "Return", fx_bus, Route::Main);
    let pcm = render_range(&s, Range::new(0, FRAMES as i64), 256);
    assert_eq!(peaks(&pcm[0], true), [MARKER]);
    assert_eq!(peaks(&pcm[1], true), [MARKER]);
    assert!(pcm[0][MARKER] > pcm[1][MARKER] + 0.01, "the zero-latency return is present");

    // This deliberate parallel offset has a tail, but no reported processing latency.
    let mut creative = Insert::new("time_shift");
    creative.params.insert("delay_samples".into(), 480.0);
    s.track_mut(fx).unwrap().mixer.inserts[0] = Some(creative);
    let pcm = render_range(&s, Range::new(0, FRAMES as i64), 256);
    let positions = peaks(&pcm[0], true);
    assert_eq!(positions.first(), Some(&MARKER));
    assert!(positions.contains(&(MARKER + 480)), "creative echo keeps its delay: {positions:?}");
    assert_eq!(peaks(&pcm[1], true), [MARKER]);
}

#[test]
fn parallel_folder_pdc_control_preparation_keeps_sustained_reference_during_edits() {
    let (mut s, reference, latent) = serial_session(SampleRate::HZ_48000);
    s.pool.insert(
        SourceId(903),
        Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; FRAMES], vec![AMPLITUDE; FRAMES]] })),
    );
    let mut audio = MixEngine::new(48_000.0, 64);
    audio.set_path_pdc_controlled();
    let prepared = PreparedPathPdc::prepare(&s, 64).unwrap();
    assert!(audio.replace_path_pdc(Some(prepared)).is_none());
    let mut out = vec![vec![0.0; 64]; 2];
    for pos in (0..1024).step_by(64) {
        audio.render(&s, pos, 64, &mut out);
    }
    assert!(out[1].iter().all(|sample| (*sample - AMPLITUDE).abs() < 1e-4));

    // A shape change adds a new unrelated edge. The existing reference ring is
    // retained across the edit, then the same ring handles a 240-frame larger tap.
    let unused = s.add_bus("Unused", ChannelFormat::Stereo);
    send(&mut s, reference, unused, 0.0);
    s.track_mut(reference).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
    let submitted = PreparedPathPdc::prepare(&s, 64).unwrap();
    let returned = audio.replace_path_pdc(Some(submitted));
    audio.render(&s, 1024, 64, &mut out);
    assert!(out[1].iter().all(|sample| (*sample - AMPLITUDE).abs() < 1e-4), "no edit silence");
    drop(returned); // imitate ownership being returned to the control thread
    let old_latency = audio.latency;
    s.track_mut(latent).unwrap().mixer.inserts[0] = Some(lookahead(10.0));
    audio.render(&s, 1088, 64, &mut out);
    assert!(audio.latency > old_latency, "fixture must increase actual lookahead");
    assert!(out[1].iter().all(|sample| (*sample - AMPLITUDE).abs() < 1e-4), "no latency-change silence");
}

#[test]
fn parallel_folder_pdc_feedback_uses_legacy_fallback() {
    let (mut s, _, latent) = serial_session(SampleRate::HZ_48000);
    let input = s
        .tracks
        .iter()
        .find_map(|t| match (&t.kind, &t.mixer.input) {
            (TrackKind::Aux, Route::Bus(bus)) => Some(*bus),
            _ => None,
        })
        .unwrap();
    send(&mut s, latent, input, -18.0);
    assert!(PreparedPathPdc::prepare(&s, 64).is_none(), "cyclic routing must not enter the DAG path");
}

/// Entering or leaving monitoring, recording or clip effects cannot empty a different
/// track's delay line or change its mix timing while transport continues.
#[test]
fn parallel_folder_pdc_no_gap_on_monitor_record_or_clip_effect_changes() {
    for edit in ["observe input", "record", "clip effect"] {
        let (mut s, _, _) = serial_session(SampleRate::HZ_48000);
        s.pool.insert(
            SourceId(903),
            Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; FRAMES], vec![AMPLITUDE; FRAMES]] })),
        );
        let monitored = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Monitored"));
        let mut audio = MixEngine::new(48_000.0, 64);
        audio.set_path_pdc_controlled();
        audio.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
        let clip = s.tracks[0].clips()[0].id.0;
        let key = format!("clip_fx.{clip}.gain");
        let mut out = vec![vec![0.0; 64]; 2];
        for pos in (0..4096).step_by(64) {
            if pos == 1024 || pos == 2048 {
                let on = pos == 1024;
                audio.recording = edit == "record" && on;
                s.track_mut(monitored).unwrap().mixer.input_monitor = edit == "observe input" && on;
                if edit == "clip effect" {
                    if on {
                        s.edit.values.insert(key.clone(), -3.0);
                    } else {
                        s.edit.values.remove(&key);
                    }
                }
            }
            audio.render(&s, pos, 64, &mut out);
            if pos >= 512 {
                assert!(out[1].iter().all(|sample| (*sample - AMPLITUDE).abs() < 1e-4), "reference interruption for {edit} at {pos}");
            }
        }
    }
}

/// A film mix with ordinary short-lookahead returns should not lose compensation
/// merely because additional empty tracks add more channels of history.
#[test]
fn parallel_folder_pdc_surround_session_keeps_parallel_alignment() {
    for tracks in [80, 90] {
        let (mut s, _, _) = serial_session(SampleRate::HZ_48000);
        s.outputs[0].format = ChannelFormat::Surround51;
        for _ in 0..tracks {
            s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        }
        let pcm = render_range(&s, Range::new(0, FRAMES as i64), 256);
        let at: std::collections::BTreeSet<_> = pcm.iter().flat_map(|c| peaks(c, true)).collect();
        assert_eq!(at, [MARKER].into_iter().collect(), "alignment with {tracks} extra tracks");
    }
}

/// Live audio buffered on the independent direct path must not leak after
/// monitoring turns off. The other routes retain their compensated histories.
#[test]
fn parallel_folder_pdc_discards_delayed_live_input_after_monitor_off() {
    let (mut s, reference, _) = serial_session(SampleRate::HZ_48000);
    let mixer = &mut s.track_mut(reference).unwrap().mixer;
    mixer.input = Route::Hardware("In 1-2".into());
    mixer.input_monitor = true;
    let mut audio = MixEngine::new(48_000.0, 64);
    audio.set_path_pdc_controlled();
    audio.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
    audio.warm_path_pdc_on_edit();
    audio.input = vec![vec![0.125; 64], vec![0.125; 64]];
    let mut out = vec![vec![0.0; 64]; 2];
    for pos in (0..1024).step_by(64) {
        audio.render(&s, pos, 64, &mut out);
    }
    assert!(out[1].iter().all(|&sample| sample > 0.1));
    s.track_mut(reference).unwrap().mixer.input_monitor = false;
    for pos in (1024..1536).step_by(64) {
        audio.render(&s, pos, 64, &mut out);
        assert!(out[1].iter().all(|&sample| sample.abs() < 1e-6), "delayed input escaped at {pos}");
    }
}

/// The folder feeds Main twice. Both copies of the same impulse must arrive together
/// even without an independent track to establish a common reference.
#[test]
fn a_folders_send_return_lines_up_without_other_tracks() {
    let mut late = Vec::new();
    for other in [false, true] {
        for ms in [5.0, 10.0] {
            let mut s = Session::default();
            s.edit.delay_compensation = true;
            let vox = click(&mut s, "Vox", SourceId(902), 0);
            if other {
                click(&mut s, "Ref", SourceId(903), 1);
            }
            let input = s.add_bus("Folder In", ChannelFormat::Stereo);
            let fx = s.add_bus("FX In", ChannelFormat::Stereo);
            s.track_mut(vox).unwrap().mixer.output = Route::Bus(input);
            let folder = node(&mut s, TrackKind::Folder, "Vocal folder", input, Route::Main);
            s.track_mut(folder).unwrap().mixer.inserts[0] = Some(lookahead(ms));
            node(&mut s, TrackKind::Aux, "FX return", fx, Route::Main);
            send(&mut s, folder, fx, -6.0);
            for block in [64, 256, 1024] {
                let pcm = render_range(&s, Range::new(0, FRAMES as i64), block);
                let found = peaks(&pcm[0], true);
                if found != [MARKER] {
                    late.push((other, ms, block, found));
                }
            }
        }
    }
    assert!(late.is_empty(), "(reference, ms, block, peaks), expected only {MARKER}: {late:?}");
}

#[test]
fn routing_edits_and_undo_keep_the_reference_clock() {
    let (mut original, _, _) = serial_session(SampleRate::HZ_48000);
    // A changing reference detects repeated or skipped samples as well as silence.
    let signal: Vec<_> = (0..FRAMES).map(|n| 0.1 + (n % 257) as f32 / 4096.0).collect();
    let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; FRAMES], signal.clone()] };
    original.pool.insert(SourceId(903), Arc::new(SourceAudio::new(buffer)));
    let effects = original.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    original.track_mut(effects).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    let mut errors = Vec::new();
    for edit in ["route", "delete", "inactive", "return inactive", "return deleted"] {
        let mut changed = original.clone();
        match edit {
            "route" => changed.tracks[0].mixer.output = Route::Main,
            "delete" => {
                changed.tracks.remove(0);
            }
            "inactive" => changed.tracks[0].inactive = true,
            "return inactive" => changed.tracks[2].inactive = true,
            _ => {
                changed.tracks.remove(2);
            }
        }
        let mut mix = MixEngine::new(48_000.0, 64);
        mix.set_path_pdc_controlled();
        let mut out = vec![vec![0.0; 64]; 2];
        for (start, session) in [(0, &original), (1024, &changed), (2048, &original)] {
            mix.replace_path_pdc(PreparedPathPdc::prepare(session, 64));
            if start != 0 {
                mix.warm_path_pdc_on_edit();
            }
            let mut silent = 0;
            let mut wrong = 0;
            for pos in (start..start + 1024).step_by(64) {
                mix.render(session, pos as i64, 64, &mut out);
                for (i, &sample) in out[1].iter().enumerate() {
                    if pos + i >= 240 {
                        silent += usize::from(sample.abs() < 1e-5);
                        wrong += usize::from((sample - signal[pos + i - 240]).abs() > 1e-5);
                    }
                }
            }
            if wrong > 0 {
                errors.push((edit, start, silent, wrong, mix.latency));
            }
        }
    }
    assert!(errors.is_empty(), "edit, start, silent, wrong, latency: {errors:?}");
}

#[test]
fn a_single_source_through_two_returns_stays_on_the_timeline() {
    let mut late = Vec::new();
    for kind in [TrackKind::Folder, TrackKind::Aux] {
        for parallel in [false, true] {
            let mut s = Session::default();
            let source = click(&mut s, "One", SourceId(902), 0);
            let input = s.add_bus("In", ChannelFormat::Stereo);
            let next = s.add_bus("Next", ChannelFormat::Stereo);
            s.track_mut(source).unwrap().mixer.output = Route::Bus(input);
            let first = node(&mut s, kind, "First", input, if parallel { Route::Main } else { Route::Bus(next) });
            s.track_mut(first).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
            node(&mut s, kind, "Second", next, Route::Main);
            if parallel {
                send(&mut s, first, next, -6.0);
            }
            let output = render_range(&s, Range::new(0, FRAMES as i64), 256);
            let at = peaks(&output[0], true);
            if at != [MARKER] {
                late.push((kind, parallel, at));
            }
        }
    }
    assert!(late.is_empty(), "kind, parallel, peaks: {late:?}");
}

#[test]
fn moving_a_send_between_slots_preserves_compensation() {
    let (mut s, reference, _) = serial_session(SampleRate::HZ_48000);
    let bus = s.busses[1].id;
    s.tracks[2].mixer.inserts[0] = Some(lookahead(5.0));
    s.tracks[3].mixer.inserts[0] = None;
    send(&mut s, reference, bus, -6.0);
    let mut mix = MixEngine::new(48_000.0, 256);
    mix.set_path_pdc_controlled();
    let key = PreparedPathPdc::session_key(&s);
    mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 256));
    let mut out = vec![vec![0.0; 256]; 2];
    let mut found = Vec::new();
    for pos in (0..FRAMES).step_by(256) {
        if pos == 1024 {
            s.track_mut(reference).unwrap().mixer.sends.swap(0, 1);
            if key != PreparedPathPdc::session_key(&s) {
                mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 256));
            }
        }
        mix.render(&s, pos as i64, 256, &mut out);
        found.extend(peaks(&out[1], true).into_iter().map(|at| pos + at));
    }
    assert_eq!(found, [MARKER + 240]);
    assert_ne!(key, PreparedPathPdc::session_key(&s));
}

#[test]
fn path_pdc_fallback_reads_recent_audio_not_an_empty_strip() {
    let (mut s, _, _) = serial_session(SampleRate::HZ_48000);
    let right = vec![AMPLITUDE; FRAMES];
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; FRAMES], right] })));
    let effects = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(effects).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    let mut mix = MixEngine::new(48_000.0, 64);
    mix.set_path_pdc_controlled();
    mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
    let mut out = vec![vec![0.0; 64]; 2];
    for pos in (0..2048).step_by(64) {
        if pos == 1024 {
            // Isolate fallback from admission policy and force a plan withdrawal.
            assert!(mix.replace_path_pdc(None).is_some());
        }
        mix.render(&s, pos, 64, &mut out);
        if pos >= 1024 {
            assert!(out[1].iter().all(|v| (*v - AMPLITUDE).abs() < 1e-5), "hole at {pos}");
        }
    }
}

#[test]
fn routes_ignored_by_the_mixer_do_not_disable_path_compensation() {
    let (mut s, _, _) = serial_session(SampleRate::HZ_48000);
    let extra = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(extra).unwrap().mixer.output = Route::Hardware("Output".into());
    s.track_mut(extra).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Main));
    assert!(PreparedPathPdc::prepare(&s, 64).is_some());
    let out = render_range(&s, Range::new(0, FRAMES as i64), 64);
    assert_eq!(peaks(&out[0], true), [MARKER]);
    assert_eq!(peaks(&out[1], true), [MARKER]);
}

#[test]
fn wrapping_and_unwrapping_a_late_return_keeps_main_on_time() {
    // MaxFairwinds' live folder edit, with a changing reference across both transitions.
    for kind in [TrackKind::Folder, TrackKind::Aux] {
        let mut s = Session::default();
        let vox = click(&mut s, "Left", SourceId(902), 0);
        click(&mut s, "Right", SourceId(903), 1);
        let signal: Vec<f32> = (0..FRAMES).map(|i| 0.125 + (i % 509) as f32 / 4096.).collect();
        let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.; FRAMES], signal.clone()] };
        s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(buffer)));
        let input = s.add_bus("Input", ChannelFormat::Stereo);
        let outer = s.add_bus("Outer", ChannelFormat::Stereo);
        s.track_mut(vox).unwrap().mixer.output = Route::Bus(input);
        let late = node(&mut s, kind, "Late", input, Route::Main);
        s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
        let original = s.clone();
        let mut mix = MixEngine::new(48_000.0, 64);
        mix.set_path_pdc_controlled();
        mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
        let mut out = vec![vec![0.0; 64]; 2];
        let mut wrong = Vec::new();
        for pos in (0..3072).step_by(64) {
            // Change the graph while the reference is still in preroll.
            if pos == 64 {
                s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            } else if pos == 128 {
                s = original.clone();
            } else if pos == 1024 {
                node(&mut s, TrackKind::Folder, "Outer", outer, Route::Main);
                s.track_mut(late).unwrap().mixer.output = Route::Bus(outer);
            } else if pos == 2048 {
                s = original.clone();
            }
            if matches!(pos, 64 | 128 | 1024 | 2048) {
                mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
                mix.warm_path_pdc_on_edit();
            }
            mix.render(&s, pos as i64, 64, &mut out);
            assert_eq!(mix.latency, 240);
            wrong.extend((pos..pos + 64).filter(|&n| (out[1][n - pos] - n.checked_sub(240).map_or(0., |at| signal[at])).abs() > 1e-5));
        }
        assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
    }
}

fn delayed_send_session() -> (Session, TrackId, Vec<f32>) {
    let mut s = Session::default();
    let bus = s.add_bus("Join", ChannelFormat::Stereo);
    let late = click(&mut s, "Lookahead", SourceId(902), 0);
    s.track_mut(late).unwrap().mixer.output = Route::Bus(bus);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead(5.));
    let reference = click(&mut s, "Changing reference", SourceId(903), 1);
    let signal: Vec<f32> = (0..FRAMES).map(|i| 0.125 + (i % 257) as f32 / 4096.).collect();
    let buffer = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.; FRAMES], signal.clone()] };
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(buffer)));
    s.track_mut(reference).unwrap().mixer.output = Route::None;
    send(&mut s, reference, bus, 0.);
    node(&mut s, TrackKind::Aux, "Return", bus, Route::Main);
    (s, late, signal)
}

#[test]
fn a_delayed_send_keeps_feeding_history_with_compensation_switched_off() {
    let (mut s, _, signal) = delayed_send_session();
    let mut mix = MixEngine::new(48_000., 64);
    let mut out = vec![vec![0.; 64]; 2];
    for pos in (0..2048).step_by(64) {
        s.edit.delay_compensation = !(1024..1088).contains(&pos);
        mix.render(&s, pos as i64, 64, &mut out);
        let delay = if s.edit.delay_compensation { 240 } else { 0 };
        assert_eq!(mix.latency, delay);
        for (i, x) in out[1].iter().enumerate() {
            let expected = (pos + i).checked_sub(delay).map_or(0., |at| signal[at]);
            assert!((x - expected).abs() < 1e-5, "frame {}: {x} vs {expected}", pos + i);
        }
    }
}

#[test]
fn expanding_the_plan_preserves_an_existing_send_when_lookahead_grows() {
    let (mut s, late, signal) = delayed_send_session();
    // 1,027 stereo edges put the uniform history just below the 4,096-frame boundary.
    let unused = s.add_bus("Unused", ChannelFormat::Stereo);
    for _ in 0..128 {
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        for slot in &mut s.track_mut(id).unwrap().mixer.sends[..7] {
            let mut send = SendSlot::new(Route::Bus(unused));
            send.mute = true;
            *slot = Some(send);
        }
    }
    let mut mix = MixEngine::new(48_000., 64);
    let mut out = vec![vec![0.; 64]; 2];
    let mut wrong = Vec::new();
    for pos in (0..FRAMES).step_by(64) {
        if pos == 3072 {
            // Removing eight edges doubles the uniform room in the same edit
            // that asks the unchanged send for 353 more frames than it used to hold.
            s.tracks.pop();
            for slot in &mut s.track_mut(late).unwrap().mixer.inserts[..5] {
                *slot = Some(lookahead(10.));
            }
        }
        mix.render(&s, pos as i64, 64, &mut out);
        let delay = if pos < 3072 { 240 } else { 2400 };
        assert_eq!(mix.latency, delay);
        for (i, x) in out[1].iter().enumerate() {
            let expected = (pos + i).checked_sub(delay).map_or(0., |at| signal[at]);
            if !x.is_finite() || (x - expected).abs() >= 1e-5 {
                wrong.push(pos + i);
            }
        }
    }
    assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
}

/// A late track and a reference with a changing signal, both into Main.
fn late_and_changing_reference() -> (Session, TrackId, Vec<f32>) {
    let mut s = Session::default();
    let late = click(&mut s, "Late", SourceId(902), 0);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    let reference = click(&mut s, "Reference", SourceId(903), 1);
    let signal: Vec<f32> = (0..FRAMES).map(|i| 0.125 + (i % 509) as f32 / 4096.).collect();
    let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.; FRAMES], signal.clone()] };
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(buffer)));
    (s, reference, signal)
}

/// Renders from the plan `prepare` gives after each edit, as playback does, and lists the frames
/// of the right channel that differ from the reference signal 240 frames late.
fn misplaced_after_edits(mut s: Session, signal: &[f32], edits: &[(usize, &dyn Fn(&mut Session))]) -> Vec<usize> {
    let mut mix = MixEngine::new(48_000.0, 64);
    mix.set_path_pdc_controlled();
    mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
    let mut out = vec![vec![0.0; 64]; 2];
    let mut wrong = Vec::new();
    for pos in (0..3072).step_by(64) {
        if let Some((_, edit)) = edits.iter().find(|(at, _)| *at == pos) {
            edit(&mut s);
            mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
            mix.warm_path_pdc_on_edit();
        }
        mix.render(&s, pos as i64, 64, &mut out);
        wrong.extend((pos..pos + 64).filter(|&n| (out[1][n - pos] - n.checked_sub(240).map_or(0., |at| signal[at])).abs() > 1e-5));
    }
    wrong
}

#[test]
fn moving_an_output_to_a_waiting_return_does_not_replay_or_drop_audio() {
    let (mut s, reference, signal) = late_and_changing_reference();
    let input = s.add_bus("Input", ChannelFormat::Stereo);
    // Another late track feeds the folder, so the reference waits when it joins there as well.
    let feeder = click(&mut s, "Feeder", SourceId(904), 0);
    s.track_mut(feeder).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    s.track_mut(feeder).unwrap().mixer.output = Route::Bus(input);
    node(&mut s, TrackKind::Folder, "Folder", input, Route::Main);
    let to_folder = move |s: &mut Session| s.track_mut(reference).unwrap().mixer.output = Route::Bus(input);
    let to_main = move |s: &mut Session| s.track_mut(reference).unwrap().mixer.output = Route::Main;
    let wrong = misplaced_after_edits(s, &signal, &[(1024, &to_folder), (2048, &to_main)]);
    assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
}

#[test]
fn leaving_the_feedback_fallback_keeps_unchanged_tracks_on_time() {
    let (mut s, _, signal) = late_and_changing_reference();
    let bus = s.add_bus("Loop", ChannelFormat::Stereo);
    let aux = node(&mut s, TrackKind::Aux, "Loop", bus, Route::Main);
    s.track_mut(aux).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
    assert!(PreparedPathPdc::prepare(&s, 64).is_none());
    let remove = move |s: &mut Session| s.track_mut(aux).unwrap().mixer.sends[0] = None;
    let restore = move |s: &mut Session| s.track_mut(aux).unwrap().mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
    let wrong = misplaced_after_edits(s, &signal, &[(1024, &remove), (2048, &restore)]);
    assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
}

/// A track's input is monitored through a folder beside a clip, while another track is slower.
/// Turning the monitor switch on or off neither plays the input a second time nor moves the clip.
#[test]
fn a_monitor_switch_repeats_no_input_and_does_not_move_a_folder() {
    // The slower track is the first one, which waits 240 frames; the second plays `signal`.
    let (mut s, _, signal) = delayed_send_session();
    let clip = s.tracks[1].id;
    let folder = s.add_bus("Folder", ChannelFormat::Stereo);
    node(&mut s, TrackKind::Folder, "Folder", folder, Route::Main);
    let mixer = &mut s.track_mut(clip).unwrap().mixer;
    mixer.sends[0] = None;
    mixer.output = Route::Bus(folder);
    let vox = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vox"));
    let mixer = &mut s.track_mut(vox).unwrap().mixer;
    mixer.input = Route::Hardware("In 1-2".into());
    mixer.output = Route::Bus(folder);
    let mut engine = MixEngine::new(48_000.0, 256);
    let mut out = vec![vec![0.0; 256]; 2];
    for block in 0..12 {
        let on = (4..8).contains(&block);
        s.track_mut(vox).unwrap().mixer.input_monitor = on;
        engine.input = vec![vec![2.0; 256]; 2];
        engine.render(&s, block as i64 * 256, 256, &mut out);
        for (i, &x) in out[1].iter().enumerate() {
            let want = (block * 256 + i).checked_sub(240).map_or(0.0, |at| signal[at]) + if on { 2.0 } else { 0.0 };
            assert!((x - want).abs() < 1e-3, "block {block}, frame {i}: {x}, want {want}");
        }
    }
}

/// A monitored track plays through one folder and moves to another, beside a slower track. The folder it
/// left plays nothing of it again.
#[test]
fn a_folder_that_loses_its_last_feed_plays_nothing_again() {
    let mut s = Session::default();
    s.edit.click = false;
    let late = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Late"));
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    let [first, second] = ["First", "Second"].map(|name| s.add_bus(name, ChannelFormat::Stereo));
    node(&mut s, TrackKind::Folder, "First", first, Route::Main);
    node(&mut s, TrackKind::Folder, "Second", second, Route::Main);
    let synth = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Synth"));
    let mixer = &mut s.track_mut(synth).unwrap().mixer;
    mixer.input = Route::Hardware("In 1-2".into());
    mixer.input_monitor = true;
    mixer.output = Route::Bus(first);
    let mut engine = MixEngine::new(48_000.0, 512);
    engine.input = vec![vec![0.5; 512]; 2];
    let mut out = vec![vec![0.0; 512]; 2];
    for block in 0..8 {
        if block == 4 {
            s.track_mut(synth).unwrap().mixer.output = Route::Bus(second);
        }
        engine.render(&s, block * 512, 512, &mut out);
        assert!(out[0].iter().all(|x| (x - 0.5).abs() < 1e-3), "block {block}: {:?}", out[0].iter().find(|x| (**x - 0.5).abs() >= 1e-3));
    }
}

#[test]
fn moving_playback_between_folders_and_main_keeps_every_sample() {
    let (mut s, reference, signal) = late_and_changing_reference();
    let [a, b] = ["A", "B"].map(|name| {
        let bus = s.add_bus(name, ChannelFormat::Stereo);
        node(&mut s, TrackKind::Folder, name, bus, Route::Main);
        bus
    });
    let route = |target: Route| move |s: &mut Session| s.track_mut(reference).unwrap().mixer.output = target.clone();
    let wrong = misplaced_after_edits(s, &signal, &[(768, &route(Route::Bus(a))), (1536, &route(Route::Bus(b))), (2304, &route(Route::Main))]);
    assert!(wrong.is_empty(), "{} misplaced samples, starting at {:?}", wrong.len(), wrong.first());
}

/// A late track whose inserts all ask for 10 ms, and a reference with a changing signal that
/// plays for `frames`, as long as the delay is.
fn very_late_session(frames: usize) -> (Session, TrackId, Vec<f32>) {
    let mut s = Session::default();
    s.edit.click = false;
    let late = click(&mut s, "Late", SourceId(902), 0);
    for slot in &mut s.track_mut(late).unwrap().mixer.inserts {
        *slot = Some(lookahead(10.0));
    }
    let reference = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Reference"));
    let signal: Vec<f32> = (0..frames).map(|i| 0.125 + (i % 509) as f32 / 4096.).collect();
    let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.; frames], signal.clone()] };
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(buffer)));
    let clip = s.new_clip_id();
    s.track_mut(reference).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "Reference", SourceId(903), 0, 0, frames as i64));
    (s, reference, signal)
}

/// A newly routed output that waits longer than a strip's delay line holds plays what the line has
/// when the delay is over, and nothing before that: not its first frames now and again later.
#[test]
fn a_newly_routed_output_that_waits_longer_than_the_strip_line_holds_does_not_replay() {
    const EDIT: usize = 8192;
    let (mut s, reference, signal) = very_late_session(16_384);
    s.track_mut(reference).unwrap().mixer.output = Route::None;
    let mut mix = MixEngine::new(48_000., 64);
    mix.set_path_pdc_controlled();
    mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
    let mut out = vec![vec![0.; 64]; 2];
    let mut delay = 0;
    let mut wrong = Vec::new();
    for pos in (0..16_384).step_by(64) {
        if pos == EDIT {
            s.track_mut(reference).unwrap().mixer.output = Route::Main;
            mix.replace_path_pdc(PreparedPathPdc::prepare(&s, 64));
            mix.warm_path_pdc_on_edit();
        }
        mix.render(&s, pos as i64, 64, &mut out);
        if pos < EDIT {
            continue;
        }
        delay = mix.latency;
        assert!(delay > 4096 && delay < 16_384, "{delay}");
        // The line holds 4,096 frames: the rest of the wait is silent.
        let silent = EDIT + delay - 4096;
        for (i, x) in out[1].iter().enumerate() {
            let n = pos + i;
            let expected = if n < silent { 0. } else { signal[n - delay] };
            if (x - expected).abs() > 1e-5 {
                wrong.push(n);
            }
        }
    }
    assert!(delay > 0);
    assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
}

/// An output that keeps the history of a smaller plan while its delay grows beyond it takes the
/// missing frames from the strip's delay line, and plays every sample.
#[test]
fn an_unchanged_output_whose_delay_outgrows_its_kept_history_plays_every_sample() {
    let (mut s, _, signal) = late_and_changing_reference();
    let late = s.tracks[0].id;
    // 1,027 stereo edges put the uniform history just below the 4,096-frame boundary. Nothing
    // here is a return, so no output has history beyond it.
    let unused = s.add_bus("Unused", ChannelFormat::Stereo);
    for _ in 0..128 {
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        for slot in &mut s.track_mut(id).unwrap().mixer.sends[..7] {
            let mut send = SendSlot::new(Route::Bus(unused));
            send.mute = true;
            *slot = Some(send);
        }
    }
    let mut mix = MixEngine::new(48_000., 64);
    let mut out = vec![vec![0.; 64]; 2];
    let mut wrong = Vec::new();
    for pos in (0..FRAMES).step_by(64) {
        if pos == 3072 {
            // The plan doubles its room and the delay asks 353 frames more than the ring kept.
            s.tracks.pop();
            for slot in &mut s.track_mut(late).unwrap().mixer.inserts[..5] {
                *slot = Some(lookahead(10.));
            }
        }
        mix.render(&s, pos as i64, 64, &mut out);
        let delay = if pos < 3072 { 240 } else { 2400 };
        assert_eq!(mix.latency, delay);
        for (i, x) in out[1].iter().enumerate() {
            let expected = (pos + i).checked_sub(delay).map_or(0., |at| signal[at]);
            if !x.is_finite() || (x - expected).abs() >= 1e-5 {
                wrong.push(pos + i);
            }
        }
    }
    assert!(wrong.is_empty(), "{} misplaced samples from {:?} to {:?}", wrong.len(), wrong.first(), wrong.last());
}

/// A stem omits the plugins on a soloed-out feeder. Its still-audible sibling must
/// wait exactly as it would with the silent feeder's plugins present, including
/// the first partial output block after the render removes the latency.
#[test]
fn a_stem_keeps_the_timing_of_a_soloed_out_feeder() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let fast = click(&mut s, "Fast", SourceId(902), 0);
    let slow = click(&mut s, "Slow", SourceId(903), 1);
    let bus = s.add_bus("Joint", ChannelFormat::Stereo);
    s.track_mut(fast).unwrap().mixer.output = Route::Bus(bus);
    let slow_mixer = &mut s.track_mut(slow).unwrap().mixer;
    slow_mixer.output = Route::Bus(bus);
    slow_mixer.inserts[0] = Some(lookahead(5.0));
    let aux = node(&mut s, TrackKind::Aux, "Joint return", bus, Route::Main);
    let range = Range::new(0, FRAMES as i64);
    let block = 1024;
    let alignment = Alignment::of(&s, range);

    s.track_mut(fast).unwrap().mixer.solo = true;
    s.track_mut(aux).unwrap().mixer.solo_safe = true;
    let render = |s: &Session, alignment: Option<Alignment>| {
        let mut render = RangeRender::new(s, None, range, block);
        if let Some(alignment) = alignment {
            render.set_alignment(alignment);
        }
        let mut first = None;
        let mut pcm = vec![Vec::new(); 2];
        while let Some((chunk, n)) = render.next_block(s) {
            first.get_or_insert(n);
            for (out, data) in pcm.iter_mut().zip(chunk) {
                out.extend_from_slice(&data[..n]);
            }
        }
        (first.unwrap(), pcm)
    };
    let with_plugins = render(&s, None);
    assert!(with_plugins.0 < block, "the original join must really wait");
    assert_eq!(peaks(&with_plugins.1[0], true), [MARKER]);
    assert!(peaks(&with_plugins.1[1], true).is_empty());
    s.track_mut(slow).unwrap().mixer.inserts[0] = None;
    let without_plugins = render(&s, Some(alignment));
    assert_eq!(without_plugins, with_plugins, "the reduced render must keep the original join timing and PCM");
}

/// Removing the sends of an omitted track must not advance the input to a shared
/// time-dependent return, or the compensated stem's wet samples will change.
#[test]
fn a_stem_keeps_the_timing_of_an_omitted_send_at_a_shared_chorus() {
    let mut s = Session::default();
    s.edit.delay_compensation = true;
    let fast = click(&mut s, "Fast", SourceId(902), 0);
    let slow = click(&mut s, "Slow", SourceId(903), 1);
    let bus = s.add_bus("Joint", ChannelFormat::Stereo);
    send(&mut s, fast, bus, -6.0);
    send(&mut s, slow, bus, -6.0);
    s.track_mut(slow).unwrap().mixer.inserts[0] = Some(lookahead(5.0));
    let aux = node(&mut s, TrackKind::Aux, "Joint return", bus, Route::Main);
    let ret = &mut s.track_mut(aux).unwrap().mixer;
    ret.inserts[0] = Some(lookahead(5.0));
    ret.inserts[1] = Some(Insert::new("chorus"));
    let range = Range::new(0, FRAMES as i64);
    let alignment = Alignment::of(&s, range);
    s.track_mut(fast).unwrap().mixer.solo = true;
    s.track_mut(aux).unwrap().mixer.solo_safe = true;
    let render = |s: &Session, alignment: Option<Alignment>| {
        let mut render = RangeRender::new(s, None, range, 1024);
        if let Some(alignment) = alignment {
            render.set_alignment(alignment);
        }
        let mut first = None;
        let mut pcm = vec![Vec::new(); 2];
        while let Some((chunk, n)) = render.next_block(s) {
            first.get_or_insert(n);
            for (out, data) in pcm.iter_mut().zip(chunk) {
                out.extend_from_slice(&data[..n]);
            }
        }
        (first.unwrap(), pcm)
    };
    let reference = render(&s, None);
    assert_eq!(reference.0, 1024 - 480);
    let muted = &mut s.track_mut(slow).unwrap().mixer;
    muted.inserts[0] = None;
    muted.sends[0] = None;
    let stem = render(&s, Some(alignment));
    assert_eq!(stem.0, reference.0, "the original Main arrival must be retained");
    assert_eq!(stem.1, reference.1, "the shared chorus must see the original input timing");
}
