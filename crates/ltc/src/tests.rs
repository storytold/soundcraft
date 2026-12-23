use super::*;

const SR: SampleRate = SampleRate::HZ_48000;

fn encode(rate: FrameRate, sr: SampleRate, start: Timecode, seconds: f64) -> Vec<f32> {
    let mut encoder = Encoder::new(sr, rate, -20.0).unwrap();
    encoder.start(start).unwrap();
    let frames = (sr.as_f64() * seconds).round() as usize;
    let mut out = vec![0.0; frames];
    encoder.fill(&mut out);
    out
}

fn decode(samples: &[f32], sr: SampleRate, hint: FrameRate, speed: f64) -> Vec<Frame> {
    let mut decoder = Decoder::new(sr, hint);
    decoder.set_speed(speed);
    let mut frames = Vec::new();
    decoder.push(samples, |frame| frames.push(frame));
    frames
}

/// Resample a stream so it plays `speed` times faster, with linear interpolation.
fn resample(samples: &[f32], speed: f64) -> Vec<f32> {
    let len = (samples.len() as f64 / speed).floor() as usize;
    (0..len)
        .map(|i| {
            let position = i as f64 * speed;
            let index = (position.floor() as usize).min(samples.len() - 1);
            let next = (index + 1).min(samples.len() - 1);
            let fraction = (position - index as f64) as f32;
            samples[index] * (1.0 - fraction) + samples[next] * fraction
        })
        .collect()
}

fn start() -> Timecode {
    Timecode::parse("01:00:00:00").unwrap()
}

#[test]
fn every_supported_rate_round_trips_at_common_sample_rates() {
    for sr in [SampleRate::HZ_44100, SampleRate::HZ_48000, SampleRate::new(96_000).unwrap(), SampleRate::new(192_000).unwrap()] {
        for rate in SUPPORTED_RATES {
            let samples = encode(rate, sr, start(), 2.0);
            let frames = decode(&samples, sr, rate, 1.0);
            let expected = fps_of(rate) * 2.0;
            assert!(frames.len() as f64 >= expected - 4.0, "{rate:?} at {} Hz: {} frames, expected about {expected}", sr.hz(), frames.len());
            assert!(frames.iter().all(|frame| frame.parity_ok), "{rate:?} at {} Hz: parity", sr.hz());
            let mut previous = None;
            for frame in &frames {
                let value = frame.timecode.to_frames(rate);
                if let Some(previous) = previous {
                    assert!(
                        value > previous,
                        "{rate:?} at {} Hz: {:?} after {:?}",
                        sr.hz(),
                        frame.timecode.format(rate),
                        Timecode::from_frames(previous, rate).format(rate)
                    );
                }
                previous = Some(value);
            }
        }
    }
}

#[test]
fn drop_frame_boundaries_are_read_and_validated() {
    let rate = FrameRate::Fps29_97Drop;
    let samples = encode(rate, SR, Timecode { negative: false, hours: 0, minutes: 0, seconds: 59, frames: 28 }, 3.0);
    let frames = decode(&samples, SR, rate, 1.0);
    let labels: Vec<String> = frames.iter().map(|frame| frame.timecode.format(rate)).collect();
    assert!(labels.iter().any(|label| label == "00:01:00;02"), "{labels:?}");
    assert!(!labels.iter().any(|label| label == "00:01:00;00"), "{labels:?}");

    let samples = encode(rate, SR, Timecode { negative: false, hours: 0, minutes: 9, seconds: 59, frames: 28 }, 3.0);
    let frames = decode(&samples, SR, rate, 1.0);
    let labels: Vec<String> = frames.iter().map(|frame| frame.timecode.format(rate)).collect();
    assert!(labels.iter().any(|label| label == "00:10:00;00"), "{labels:?}");
}

#[test]
fn reverse_playback_decodes_descending_timecode() {
    let samples = encode(FrameRate::Fps30, SR, start(), 2.0);
    let reversed: Vec<f32> = samples.iter().rev().copied().collect();
    let frames = decode(&reversed, SR, FrameRate::Fps30, 1.0);
    assert!(frames.len() > 30, "{} frames", frames.len());
    assert!(frames.iter().all(|frame| frame.direction == Direction::Reverse));
    let first = frames.first().unwrap().timecode.to_frames(FrameRate::Fps30);
    let last = frames.last().unwrap().timecode.to_frames(FrameRate::Fps30);
    assert!(
        first > last,
        "{} -> {}",
        frames.first().unwrap().timecode.format(FrameRate::Fps30),
        frames.last().unwrap().timecode.format(FrameRate::Fps30)
    );
}

#[test]
fn levels_polarity_and_dc_are_tolerated() {
    for level in [-6.0, -20.0, -40.0] {
        let mut encoder = Encoder::new(SR, FrameRate::Fps30, level).unwrap();
        encoder.start(start()).unwrap();
        let mut samples = vec![0.0; 48_000];
        encoder.fill(&mut samples);
        let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
        assert!(!frames.is_empty(), "level {level}");

        let inverted: Vec<f32> = samples.iter().map(|sample| -sample).collect();
        let frames = decode(&inverted, SR, FrameRate::Fps30, 1.0);
        assert!(!frames.is_empty(), "inverted level {level}");
    }

    let samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    let biased: Vec<f32> = samples.iter().map(|sample| sample + 0.3).collect();
    let frames = decode(&biased, SR, FrameRate::Fps30, 1.0);
    assert!(!frames.is_empty());
}

#[test]
fn block_size_does_not_change_the_frames() {
    let samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    let whole = decode(&samples, SR, FrameRate::Fps30, 1.0);
    for block in [1usize, 7, 64, 1024] {
        let mut decoder = Decoder::new(SR, FrameRate::Fps30);
        let mut frames = Vec::new();
        for chunk in samples.chunks(block) {
            decoder.push(chunk, |frame| frames.push(frame));
        }
        assert_eq!(frames.len(), whole.len(), "block {block}");
        for (a, b) in frames.iter().zip(&whole) {
            assert_eq!(a.timecode, b.timecode, "block {block}");
        }
    }
}

#[test]
fn silence_noise_and_non_finite_samples_make_no_frames() {
    let silence = vec![0.0; 96_000];
    assert!(decode(&silence, SR, FrameRate::Fps30, 1.0).is_empty());

    let mut state = 0x1234_5678u32;
    let noise: Vec<f32> = (0..96_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state as f32 / u32::MAX as f32) * 2.0 - 1.0
        })
        .collect();
    assert!(decode(&noise, SR, FrameRate::Fps30, 1.0).len() < 3);

    let mut samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    for (i, sample) in samples.iter_mut().enumerate() {
        if i % 97 == 0 {
            *sample = if i % 2 == 0 { f32::NAN } else { f32::INFINITY };
        }
    }
    let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
    assert!(!frames.is_empty());
}

#[test]
fn a_dropout_resynchronises() {
    let mut samples = encode(FrameRate::Fps30, SR, start(), 2.0);
    for sample in samples.iter_mut().skip(24_000).take(4_800) {
        *sample = 0.0;
    }
    let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
    assert!(frames.len() > 30);
}

/// 10 ms missing in one frame costs that frame, not the rate of the frames after it.
#[test]
fn a_lost_frame_keeps_the_rate() {
    for rate in [FrameRate::Fps24, FrameRate::Fps30] {
        let frame = (SR.as_f64() / fps_of(rate)) as usize;
        let mut samples = encode(rate, SR, start(), 53.0 / fps_of(rate));
        samples[frame * 30 + frame / 2..][..480].fill(0.0);
        let frames = decode(&samples, SR, rate, 1.0);
        assert!(frames.len() > 40, "{rate:?}: {}", frames.len());
        assert!(frames.len() < 53, "{rate:?}: the blanked frame should be missing, got {}", frames.len());
        assert!(frames.iter().all(|f| f.rate == rate), "{rate:?}: rates {:?}", frames.iter().map(|f| f.rate).collect::<Vec<_>>());
    }
}

#[test]
fn shuttle_speeds_decode() {
    let samples = encode(FrameRate::Fps30, SR, start(), 2.0);

    let fast: Vec<f32> = samples.iter().step_by(2).copied().collect();
    let frames = decode(&fast, SR, FrameRate::Fps30, 2.0);
    assert!(frames.len() > 20, "2x: {}", frames.len());

    let slow: Vec<f32> = samples.iter().flat_map(|&sample| [sample, sample]).collect();
    let frames = decode(&slow, SR, FrameRate::Fps30, 0.5);
    assert!(frames.len() > 40, "0.5x: {}", frames.len());

    let reverse_fast: Vec<f32> = samples.iter().rev().step_by(2).copied().collect();
    let frames = decode(&reverse_fast, SR, FrameRate::Fps30, 2.0);
    assert!(frames.len() > 20, "reverse 2x: {}", frames.len());
    assert!(frames.iter().all(|frame| frame.direction == Direction::Reverse));
}

#[test]
fn shuttle_reports_the_source_rate() {
    // 24 fps at 1.25x looks like 30 fps unless the speed is taken out of the measurement.
    let samples = encode(FrameRate::Fps24, SR, start(), 2.0);
    let speed = 1.25;
    let fast = resample(&samples, speed);
    let frames = decode(&fast, SR, FrameRate::Fps24, speed);
    assert!(frames.len() > 40, "{}", frames.len());
    assert!(frames.iter().all(|frame| frame.rate == FrameRate::Fps24), "rates: {:?}", frames.iter().map(|frame| frame.rate).collect::<Vec<_>>());
}

#[test]
fn silence_does_not_poison_the_rate_estimate() {
    let mut samples = encode(FrameRate::Fps29_97, SR, start(), 2.0);
    let resume = samples.len() + (SR.as_f64() * 5.0) as usize;
    samples.resize(resume, 0.0);
    samples.extend_from_slice(&encode(FrameRate::Fps29_97, SR, Timecode::parse("01:00:02:00").unwrap(), 2.0));
    let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
    let resumed: Vec<_> = frames.iter().filter(|frame| frame.sample as usize >= resume).collect();
    assert!(resumed.len() > 40, "{}", resumed.len());
    assert!(resumed.iter().all(|frame| frame.rate == FrameRate::Fps29_97), "rates: {:?}", resumed.iter().map(|frame| frame.rate).collect::<Vec<_>>());
}

#[test]
fn lock_expires_without_valid_frames() {
    let mut samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    let tone_start = samples.len();
    // 1 kHz square: edges fall inside the decoder's long interval, so it never sees a frame.
    for i in 0..(SR.as_f64() * 0.5) as usize {
        samples.push(if (i / 24) % 2 == 0 { 0.25 } else { -0.25 });
    }
    let mut decoder = Decoder::new(SR, FrameRate::Fps30);
    let mut frames = 0usize;
    decoder.push(&samples, |_| frames += 1);
    assert!(frames > 20, "{}", frames);
    assert!(!decoder.status().locked, "still locked after {} samples of tone", samples.len() - tone_start);
}

#[test]
fn first_frame_reports_the_measured_rate() {
    let samples = encode(FrameRate::Fps25, SR, start(), 0.2);
    let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
    assert!(!frames.is_empty());
    assert_eq!(frames[0].rate, FrameRate::Fps25, "the first frame used the hint instead of its duration");
}

#[test]
fn first_reverse_frame_reports_the_measured_rate() {
    let samples = encode(FrameRate::Fps25, SR, start(), 0.5);
    let reversed: Vec<f32> = samples.iter().rev().map(|sample| -sample).collect();
    let frames = decode(&reversed, SR, FrameRate::Fps30, 1.0);
    assert!(!frames.is_empty());
    assert_eq!(frames[0].rate, FrameRate::Fps25, "the first reverse frame used the hint instead of its duration");
}

#[test]
fn trailing_silence_clears_lock_and_timing() {
    let mut samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    samples.resize(samples.len() + (SR.as_f64() * 0.2) as usize, 0.0);
    let mut decoder = Decoder::new(SR, FrameRate::Fps30);
    let mut frames = 0usize;
    decoder.push(&samples, |_| frames += 1);
    assert!(frames > 20, "{}", frames);
    assert!(!decoder.status().locked, "lock survived 0.2 s of trailing silence");
    assert!(!decoder.status().signal, "signal survived 0.2 s of trailing silence");
}

#[test]
fn silence_does_not_keep_the_old_rate() {
    let mut samples = encode(FrameRate::Fps25, SR, start(), 1.0);
    let resume = samples.len() + (SR.as_f64() * 5.0) as usize;
    samples.resize(resume, 0.0);
    samples.extend_from_slice(&encode(FrameRate::Fps29_97, SR, Timecode::parse("01:00:01:00").unwrap(), 1.0));
    let frames = decode(&samples, SR, FrameRate::Fps30, 1.0);
    let resumed: Vec<_> = frames.iter().filter(|frame| frame.sample as usize >= resume).collect();
    assert!(!resumed.is_empty(), "no frames after the silence");
    assert!(
        !resumed.iter().any(|frame| frame.rate == FrameRate::Fps25),
        "the first resumed frame kept the old 25 fps rate: {:?}",
        resumed.iter().map(|frame| frame.rate).collect::<Vec<_>>()
    );
}

#[test]
fn lock_expires_without_edges_at_shuttle_speed() {
    let samples = encode(FrameRate::Fps30, SR, start(), 1.0);
    let fast: Vec<f32> = samples.iter().step_by(4).copied().collect();
    let mut decoder = Decoder::new(SR, FrameRate::Fps30);
    decoder.set_speed(4.0);
    let mut frames = 0usize;
    decoder.push(&fast, |_| frames += 1);
    assert!(frames > 20, "{}", frames);
    assert!(decoder.status().locked);
    let zeros = vec![0.0; (SR.as_f64() * 0.04) as usize];
    decoder.push(&zeros, |_| {});
    assert!(!decoder.status().locked, "lock outlived three frames at 4x speed");
}

#[test]
fn a_wrong_hint_still_decodes_frames_above_the_hint_nominal() {
    let samples = encode(FrameRate::Fps30, SR, start(), 2.0);
    let frames = decode(&samples, SR, FrameRate::Fps24, 1.0);
    assert!(frames.len() > 40, "{}", frames.len());
    assert!(frames.iter().any(|frame| frame.timecode.frames >= 24));
    assert!(frames.iter().skip(5).all(|frame| frame.rate == FrameRate::Fps30));
}

#[test]
fn non_drop_frames_ignore_a_drop_frame_hint() {
    let samples = encode(FrameRate::Fps29_97, SR, start(), 1.0);
    let frames = decode(&samples, SR, FrameRate::Fps29_97Drop, 1.0);
    assert!(frames.len() > 20, "{}", frames.len());
    assert!(frames.iter().all(|frame| frame.rate == FrameRate::Fps29_97), "{:?}", frames.iter().map(|f| f.rate).collect::<Vec<_>>());
}

#[test]
fn measured_rate_distinguishes_pull_down() {
    let cases = [(FrameRate::Fps23_976, FrameRate::Fps24), (FrameRate::Fps29_97, FrameRate::Fps30), (FrameRate::Fps29_97Drop, FrameRate::Fps30)];
    for (actual, hint) in cases {
        let samples = encode(actual, SR, start(), 5.0);
        let frames = decode(&samples, SR, hint, 1.0);
        assert!(
            frames.iter().skip(30).any(|frame| frame.rate == actual),
            "{actual:?} with hint {hint:?}: {:?}",
            frames.iter().skip(30).map(|f| f.rate).collect::<Vec<_>>()
        );
    }
}

#[test]
fn encoder_timing_and_frame_bits_are_standard() {
    let encoder = Encoder::new(SR, FrameRate::Fps30, -20.0).unwrap();
    assert!((encoder.frame_samples() - 1_600.0).abs() < 0.01);
    let encoder = Encoder::new(SR, FrameRate::Fps25, -20.0).unwrap();
    assert!((encoder.frame_samples() - 1_920.0).abs() < 0.01);
    let encoder = Encoder::new(SR, FrameRate::Fps24, -20.0).unwrap();
    assert!((encoder.frame_samples() - 2_000.0).abs() < 0.01);
    let encoder = Encoder::new(SR, FrameRate::Fps29_97, -20.0).unwrap();
    assert!((encoder.frame_samples() - 1_601.6).abs() < 0.2);
    let encoder = Encoder::new(SR, FrameRate::Fps23_976, -20.0).unwrap();
    assert!((encoder.frame_samples() - 2_002.0).abs() < 0.2);

    let bits = build_frame(Timecode::parse("01:02:03:04").unwrap(), FrameRate::Fps30);
    assert_eq!(bits_to_u16(&bits[64..80]), SYNC_WORD);
    assert!(parity_ok(&bits, FrameRate::Fps30));
    let zeros = bits.iter().filter(|bit| !**bit).count();
    assert_eq!(zeros % 2, 0);

    let bits25 = build_frame(Timecode::parse("01:02:03:04").unwrap(), FrameRate::Fps25);
    assert!(parity_ok(&bits25, FrameRate::Fps25));
    assert_eq!(bits25.iter().filter(|bit| !**bit).count() % 2, 0);
}

#[test]
fn invalid_timecodes_are_refused() {
    let mut encoder = Encoder::new(SR, FrameRate::Fps30, -20.0).unwrap();
    assert_eq!(encoder.start(Timecode { negative: false, hours: 0, minutes: 0, seconds: 0, frames: 30 }), Err(Error::InvalidTimecode));
    assert_eq!(encoder.start(Timecode { negative: false, hours: 24, minutes: 0, seconds: 0, frames: 0 }), Err(Error::InvalidTimecode));
    assert_eq!(encoder.start(Timecode { negative: false, hours: 0, minutes: 0, seconds: 0, frames: 0 }), Ok(()));

    let mut drop = Encoder::new(SR, FrameRate::Fps29_97Drop, -20.0).unwrap();
    assert_eq!(drop.start(Timecode { negative: false, hours: 0, minutes: 1, seconds: 0, frames: 0 }), Err(Error::InvalidTimecode));
    assert_eq!(drop.start(Timecode { negative: false, hours: 0, minutes: 1, seconds: 0, frames: 2 }), Ok(()));
}

#[test]
fn invalid_bcd_is_refused() {
    let mut data = [false; 64];
    put_bcd(&mut data, 0, 4, 10);
    assert!(decode_timecode(&data, FrameRate::Fps30).is_none());
    put_bcd(&mut data, 0, 4, 0);
    put_bcd(&mut data, 16, 4, 10);
    assert!(decode_timecode(&data, FrameRate::Fps30).is_none());
}

#[test]
fn sync_word_matches_smpte() {
    // SMPTE 12M bits 64..79, first bit first.
    let standard = [false, false, true, true, true, true, true, true, true, true, true, true, true, true, false, true];
    assert_eq!(bits_to_u16(&standard), SYNC_WORD);
    assert_eq!(SYNC_WORD_REVERSE, 0x3FFD);
}

#[test]
fn standard_frame_bits_decode_forward() {
    let mut wire = [false; BITS_PER_FRAME];
    // 01:02:03:04 at 30 fps, BCD fields least significant bit first, user bits and flags zero.
    wire[2] = true; // frame units = 4 in bits 0..4
    wire[16] = true; // seconds units = 3 in bits 16..20
    wire[17] = true;
    wire[33] = true; // minutes units = 2 in bits 32..36
    wire[48] = true; // hours units = 1 in bits 48..52
    let sync = [false, false, true, true, true, true, true, true, true, true, true, true, true, true, false, true];
    wire[64..BITS_PER_FRAME].copy_from_slice(&sync);
    let zeros = wire.iter().enumerate().filter(|(i, bit)| *i != 27 && !**bit).count();
    wire[27] = zeros % 2 == 0;
    assert!(parity_ok(&wire, FrameRate::Fps30));
    let data: [bool; 64] = wire[..64].try_into().unwrap();
    assert_eq!(decode_timecode(&data, FrameRate::Fps30), Some(Timecode::parse("01:02:03:04").unwrap()));
    assert_eq!(bits_to_u16(&wire[64..BITS_PER_FRAME]), SYNC_WORD);
    assert_ne!(bits_to_u16(&wire[64..BITS_PER_FRAME]), SYNC_WORD_REVERSE);
}

#[test]
fn reverse_sync_is_the_bit_reverse_of_forward() {
    assert_eq!(SYNC_WORD_REVERSE, 0x3FFD);
}
