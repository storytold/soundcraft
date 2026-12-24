//! Mix-engine verification harness, phase 1 (G-07 part).
//!
//! These cases compare the engine with an independent f64 oracle or an analytic law. They are
//! deliberately small and synthetic: no Pro Tools, no audio hardware, no hosted plugins.

use craft_audio::AudioBuffer;
use soundcraft_dsp::pan::PanLaw;
use soundcraft_mix::{MixEngine, render_range};
use soundcraft_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};
use soundcraft_time::Range;
use std::sync::{Arc, Mutex};

const SR: u32 = 48_000;
const FRAMES: usize = 9_600;
/// Phase-1 signals are static from their first sample, so compare the whole render.
const SETTLE: usize = 0;
/// Maximum RMS residual against the f64 summing oracle, in dBFS. Measured residuals are
/// about -136 to -166 dBFS; -120 leaves margin and rejects a 16-bit-rounded mix (about
/// -101 dBFS) or a one-sample timing offset (about -17 to -21 dBFS).
const SUMMING_LIMIT_DB: f64 = -120.0;
/// Relative tolerance for a constant gain check, with an absolute floor near zero.
const GAIN_RELATIVE_TOLERANCE: f64 = 1e-4;
const GAIN_ABSOLUTE_FLOOR: f64 = 1e-7;
const BLOCK_SIZE_TOLERANCE: f64 = 1e-6;
const DEFAULT_LAW: PanLaw = PanLaw::Minus3;
static REPORT: Mutex<()> = Mutex::new(());

fn session() -> Session {
    let mut session = Session::default();
    session.edit.click = false;
    session.edit.delay_compensation = true;
    session
}

fn add_mono_track(session: &mut Session, name: &str, signal: Vec<f32>, volume_db: f32, pan: f32) -> soundcraft_model::TrackId {
    let source = SourceId(session.alloc());
    session.pool.insert(source, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: SR, channels: vec![signal] })));
    let clip = session.new_clip_id();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let state = session.track_mut(track).unwrap();
    state.mixer.volume_db = volume_db;
    if let Some(panner) = state.mixer.pan.first_mut() {
        *panner = pan;
    }
    state.playlist_mut().unwrap().clips.push(Clip::audio(clip, name, source, 0, 0, FRAMES as i64));
    track
}

fn dc(level: f32) -> Vec<f32> {
    vec![level; FRAMES]
}

fn noise(seed: u32, amplitude: f32) -> Vec<f32> {
    let mut state = seed;
    (0..FRAMES)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let unit = (state >> 8) as f32 / (u32::MAX >> 8) as f32 * 2.0 - 1.0;
            unit * amplitude
        })
        .collect()
}

fn sine(level: f32, hz: f32) -> Vec<f32> {
    (0..FRAMES).map(|frame| level * (std::f32::consts::TAU * hz * frame as f32 / SR as f32).sin()).collect()
}

/// Pan gains from the documented law, implemented independently of the engine.
fn pan_gains(pan: f64, law: PanLaw) -> (f64, f64) {
    let pan = if pan.is_nan() { 0.0 } else { pan.clamp(-1.0, 1.0) };
    if law == PanLaw::Zero {
        return ((1.0 - pan).min(1.0), (1.0 + pan).min(1.0));
    }
    let theta = (pan + 1.0) * std::f64::consts::FRAC_PI_4;
    let (left, right) = (theta.cos().max(0.0), theta.sin().max(0.0));
    // The documented attenuation, kept here so a change to `PanLaw::center_db` cannot move the
    // production gains and this reference together.
    let center_db: f64 = match law {
        PanLaw::Minus3 => -3.0,
        PanLaw::Minus4_5 => -4.5,
        PanLaw::Minus6 => -6.0,
        PanLaw::Zero => 0.0,
    };
    let exponent = center_db / -3.010_3;
    let left = if pan <= -1.0 { 1.0 } else { left.powf(exponent) };
    let right = if pan >= 1.0 { 1.0 } else { right.powf(exponent) };
    (left, right)
}

fn db_gain(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn assert_render_shape(name: &str, render: &[Vec<f32>]) {
    assert_eq!(render.len(), 2, "{name}: expected two channels");
    for (channel, samples) in render.iter().enumerate() {
        assert_eq!(samples.len(), FRAMES, "{name}: channel {channel} has {} samples", samples.len());
        assert!(samples.iter().all(|sample| sample.is_finite()), "{name}: channel {channel} has a non-finite sample");
    }
}

fn residual_db(actual: &[Vec<f32>], expected: &[Vec<f64>], from: usize) -> f64 {
    let mut squares = 0.0;
    let mut count = 0usize;
    for (actual, expected) in actual.iter().zip(expected) {
        for (a, e) in actual.iter().skip(from).zip(expected.iter().skip(from)) {
            let difference = f64::from(*a) - e;
            squares += difference * difference;
            count += 1;
        }
    }
    if count == 0 || !squares.is_finite() {
        return f64::INFINITY;
    }
    let rms = (squares / count as f64).sqrt();
    if rms > 0.0 { 20.0 * rms.log10() } else { f64::NEG_INFINITY }
}

fn report_guard() -> std::sync::MutexGuard<'static, ()> {
    REPORT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn residual_db_rejects_missing_or_non_finite_data() {
    let expected = vec![vec![0.0f64; FRAMES]];
    let empty: Vec<Vec<f32>> = vec![vec![]];
    let nan = vec![vec![f32::NAN; FRAMES]];
    assert!(residual_db(&empty, &expected, 0) > 0.0, "an empty render must not pass");
    assert!(residual_db(&nan, &expected, 0) > 0.0, "a NaN render must not pass");
}

fn report(name: &str, expected: f64, actual: f64, tolerance: f64, pass: bool) {
    println!(
        "| {name} | {expected:.6} | {actual:.6} | {:.2e} | {tolerance:.2e} | {} |",
        (actual - expected).abs(),
        if pass { "pass" } else { "FAIL" }
    );
}

fn report_residual(name: &str, actual_db: f64, limit_db: f64) {
    println!(
        "| {name} | ≤ {limit_db:.1} dBFS | {actual_db:.1} dBFS | {:.1} dB | {} |",
        actual_db - limit_db,
        if actual_db <= limit_db { "pass" } else { "FAIL" }
    );
}

fn report_residual_caught(name: &str, actual_db: f64, limit_db: f64) {
    println!(
        "| {name} | > {limit_db:.1} dBFS | {actual_db:.1} dBFS | {:.1} dB | {} |",
        actual_db - limit_db,
        if actual_db > limit_db { "caught" } else { "MISSED" }
    );
}

fn sum_expected(tracks: &[(Vec<f32>, f32, f32)], law: PanLaw) -> Vec<Vec<f64>> {
    let mut left = vec![0.0; FRAMES];
    let mut right = vec![0.0; FRAMES];
    for (signal, volume_db, pan) in tracks {
        let (gl, gr) = pan_gains(f64::from(*pan), law);
        let gain = db_gain(f64::from(*volume_db));
        for (i, sample) in signal.iter().enumerate() {
            let value = f64::from(*sample) * gain;
            left[i] += value * gl;
            right[i] += value * gr;
        }
    }
    vec![left, right]
}

fn track_mix(index: usize, count: usize) -> (f32, f32) {
    let volume_db = -(index as f32 % 5.0) * 1.5;
    let pan = if count <= 1 { 0.0 } else { (index as f32 / (count - 1) as f32) * 1.5 - 0.75 };
    (volume_db, pan)
}

fn summing_session(name: &str, signals: Vec<Vec<f32>>) -> (Session, Vec<(Vec<f32>, f32, f32)>) {
    let mut session = session();
    let mut tracks = Vec::new();
    for (i, signal) in signals.iter().enumerate() {
        let (volume_db, pan) = track_mix(i, signals.len());
        add_mono_track(&mut session, &format!("{name} {i}"), signal.clone(), volume_db, pan);
        tracks.push((signal.clone(), volume_db, pan));
    }
    (session, tracks)
}

fn summing_case(name: &str, signals: Vec<Vec<f32>>, law: PanLaw) {
    let (session, tracks) = summing_session(name, signals);
    let actual = render_with_law(&session, law, 512);
    assert_render_shape(name, &actual);
    let expected = sum_expected(&tracks, law);
    let residual = residual_db(&actual, &expected, SETTLE);
    report_residual(name, residual, SUMMING_LIMIT_DB);
    assert!(residual <= SUMMING_LIMIT_DB, "{name}: residual {residual:.1} dBFS");
}

fn render_with_law(session: &Session, law: PanLaw, block: usize) -> Vec<Vec<f32>> {
    let mut engine = MixEngine::new(f64::from(SR) as f32, block);
    engine.pan_law = law;
    let mut out = vec![vec![0.0; FRAMES]; 2];
    let mut pos = 0usize;
    while pos < FRAMES {
        let frames = (FRAMES - pos).min(block);
        let mut chunk = vec![vec![0.0; frames]; 2];
        engine.render(session, pos as i64, frames, &mut chunk);
        for (o, c) in out.iter_mut().zip(chunk.iter()) {
            o[pos..pos + frames].copy_from_slice(c);
        }
        pos += frames;
    }
    out
}

fn relative_tolerance(expected: f64) -> f64 {
    GAIN_RELATIVE_TOLERANCE * expected.abs() + GAIN_ABSOLUTE_FLOOR
}

/// The sample with the largest error in each channel over the compared render, and that error.
fn settled_worst(render: &[Vec<f32>], expected: [f64; 2]) -> ([f64; 2], [f64; 2]) {
    let mut worst = [0.0f64; 2];
    let mut errors = [0.0f64; 2];
    for (channel, expected) in expected.iter().enumerate() {
        let mut worst_error = -1.0f64;
        let mut worst_value = 0.0f64;
        for &sample in render[channel].iter().skip(SETTLE) {
            let value = f64::from(sample);
            let error = (value - expected).abs();
            if error > worst_error {
                worst_error = error;
                worst_value = value;
            }
        }
        errors[channel] = worst_error.max(0.0);
        worst[channel] = worst_value;
    }
    (worst, errors)
}

struct PanResult {
    expected: [f64; 2],
    actual: [f64; 2],
    pass: bool,
}

fn pan_result(render_law: PanLaw, expected_law: PanLaw, pan: f32) -> PanResult {
    let mut session = session();
    add_mono_track(&mut session, "pan", dc(0.25), 0.0, pan);
    let render = render_with_law(&session, render_law, 512);
    assert_render_shape("pan", &render);
    let (gl, gr) = pan_gains(f64::from(pan), expected_law);
    let expected = [0.25 * gl, 0.25 * gr];
    let (actual, errors) = settled_worst(&render, expected);
    let pass = errors[0] <= relative_tolerance(expected[0]) && errors[1] <= relative_tolerance(expected[1]);
    PanResult { expected, actual, pass }
}

fn pan_case(name: &str, render_law: PanLaw, expected_law: PanLaw, pan: f32) -> bool {
    let result = pan_result(render_law, expected_law, pan);
    report(name, result.expected[0], result.actual[0], relative_tolerance(result.expected[0]), result.pass);
    report(&format!("{name} R"), result.expected[1], result.actual[1], relative_tolerance(result.expected[1]), result.pass);
    result.pass
}

fn fader_case(name: &str, volume_db: f32) -> bool {
    let mut session = session();
    add_mono_track(&mut session, name, dc(0.25), volume_db, 0.0);
    let render = render_range(&session, Range::new(0, FRAMES as i64), 512);
    assert_render_shape(name, &render);
    let (gl, gr) = pan_gains(0.0, DEFAULT_LAW);
    let gain = 0.25 * db_gain(f64::from(volume_db));
    let expected = [gain * gl, gain * gr];
    let (actual, errors) = settled_worst(&render, expected);
    let pass = errors[0] <= relative_tolerance(expected[0]) && errors[1] <= relative_tolerance(expected[1]);
    report(name, expected[0], actual[0], relative_tolerance(expected[0]), pass);
    report(&format!("{name} R"), expected[1], actual[1], relative_tolerance(expected[1]), pass);
    pass
}

fn summing_cases() -> Vec<(&'static str, Vec<Vec<f32>>)> {
    vec![
        ("sum 1 correlated", vec![dc(0.1)]),
        ("sum 10 correlated", vec![dc(0.1); 10]),
        ("sum 50 correlated", vec![dc(0.02); 50]),
        ("sum 100 correlated", vec![dc(0.01); 100]),
        ("sum 10 uncorrelated", (0..10).map(|seed| noise(0x1000 + seed, 0.1)).collect()),
        ("sum 100 uncorrelated", (0..100).map(|seed| noise(0x2000 + seed, 0.02)).collect()),
    ]
}

fn noise_cases() -> Vec<(&'static str, Vec<Vec<f32>>)> {
    vec![
        ("sum 10 uncorrelated", (0..10).map(|seed| noise(0x1000 + seed, 0.1)).collect()),
        ("sum 100 uncorrelated", (0..100).map(|seed| noise(0x2000 + seed, 0.02)).collect()),
    ]
}

#[test]
fn summing_matches_the_f64_reference() {
    let _report = report_guard();
    println!("| case | limit | residual | margin | result |");
    println!("|---|---:|---:|---:|---|");
    for (name, signals) in summing_cases() {
        summing_case(name, signals, DEFAULT_LAW);
    }
}

#[test]
fn the_harness_catches_16_bit_rounding() {
    let _report = report_guard();
    println!("| case | limit | residual | margin | result |");
    println!("|---|---:|---:|---:|---|");
    for (name, signals) in summing_cases() {
        let (session, tracks) = summing_session(name, signals);
        let expected = sum_expected(&tracks, DEFAULT_LAW);
        let actual = render_with_law(&session, DEFAULT_LAW, 512);
        assert_render_shape(name, &actual);
        let rounded: Vec<Vec<f32>> =
            actual.iter().map(|channel| channel.iter().map(|sample| (sample * 32_768.0).round() / 32_768.0).collect()).collect();
        let residual = residual_db(&rounded, &expected, SETTLE);
        report_residual_caught(&format!("{name}, 16-bit rounded"), residual, SUMMING_LIMIT_DB);
        assert!(residual > SUMMING_LIMIT_DB, "{name}: 16-bit rounding read {residual:.1} dBFS");
    }
}

#[test]
fn the_harness_catches_a_one_sample_offset() {
    let _report = report_guard();
    println!("| case | limit | residual | margin | result |");
    println!("|---|---:|---:|---:|---|");
    for (name, signals) in noise_cases() {
        let (session, tracks) = summing_session(name, signals);
        let expected = sum_expected(&tracks, DEFAULT_LAW);
        let actual = render_with_law(&session, DEFAULT_LAW, 512);
        assert_render_shape(name, &actual);
        let shifted: Vec<Vec<f32>> =
            actual.iter().map(|channel| std::iter::once(0.0).chain(channel.iter().copied().take(FRAMES - 1)).collect()).collect();
        let residual = residual_db(&shifted, &expected, SETTLE);
        report_residual_caught(&format!("{name}, one sample late"), residual, SUMMING_LIMIT_DB);
        assert!(residual > SUMMING_LIMIT_DB, "{name}: one-sample offset read {residual:.1} dBFS");
    }
}

#[test]
fn pan_laws_match_the_documented_gains() {
    let _report = report_guard();
    println!("| case | expected | actual | delta | tolerance | result |");
    println!("|---|---:|---:|---:|---:|---|");
    let mut pass = true;
    for law in [PanLaw::Minus3, PanLaw::Minus4_5, PanLaw::Minus6, PanLaw::Zero] {
        for pan in [-1.0f32, -0.5, 0.0, 0.5, 1.0] {
            pass &= pan_case(&format!("pan {law:?} {pan:+.1}"), law, law, pan);
        }
    }
    assert!(pass);
}

#[test]
fn fader_law_matches_db_to_gain() {
    let _report = report_guard();
    println!("| case | expected | actual | delta | tolerance | result |");
    println!("|---|---:|---:|---:|---:|---|");
    let mut pass = true;
    for db in [0.0f32, -6.0, -12.0, -20.0, -60.0] {
        pass &= fader_case(&format!("fader {db:+.0} dB"), db);
    }
    assert!(pass);
}

#[test]
fn block_size_does_not_change_a_static_mix() {
    let _report = report_guard();
    println!("| case | expected | actual | delta | tolerance | result |");
    println!("|---|---:|---:|---:|---:|---|");
    let mut session = session();
    add_mono_track(&mut session, "sine", sine(0.2, 440.0), 0.0, -0.5);
    add_mono_track(&mut session, "noise", noise(0x3333, 0.1), -3.0, 0.0);
    add_mono_track(&mut session, "dc", dc(0.05), -6.0, 0.5);
    let reference = render_range(&session, Range::new(0, FRAMES as i64), 1024);
    assert_render_shape("reference", &reference);
    for block in [64usize, 128, 512] {
        let other = render_range(&session, Range::new(0, FRAMES as i64), block);
        assert_render_shape(&format!("block {block}"), &other);
        let difference = reference
            .iter()
            .zip(&other)
            .flat_map(|(a, b)| a.iter().zip(b).map(|(x, y)| (f64::from(*x) - f64::from(*y)).abs()))
            .fold(0.0f64, f64::max);
        println!(
            "| block {block} | 0 | {difference:.2e} | {BLOCK_SIZE_TOLERANCE:.0e} | {} |",
            if difference <= BLOCK_SIZE_TOLERANCE { "pass" } else { "FAIL" }
        );
        assert!(difference <= BLOCK_SIZE_TOLERANCE, "block {block}: max difference {difference}");
    }
}

#[test]
fn the_harness_catches_a_wrong_pan_law() {
    let _report = report_guard();
    // The engine renders -6 dB at center; the case expects -3 dB. It must be caught.
    let result = pan_result(PanLaw::Minus6, PanLaw::Minus3, 0.0);
    println!(
        "| known bad pan law | expected FAIL | caught | {:.2e} | {:.2e} | {} |",
        (result.actual[0] - result.expected[0]).abs(),
        relative_tolerance(result.expected[0]),
        if result.pass { "MISSED" } else { "pass" }
    );
    assert!(!result.pass);
}
