use soundcraft_ltc::{Decoder, Direction, Encoder, is_supported};
use soundcraft_time::{FrameRate, SampleRate, Timecode};

fn round_trip(rate: FrameRate, seconds: f64) -> Vec<soundcraft_ltc::Frame> {
    let sr = SampleRate::HZ_48000;
    let mut encoder = Encoder::new(sr, rate, -20.0).unwrap();
    encoder.start(Timecode::parse("01:00:00:00").unwrap()).unwrap();
    let mut samples = vec![0.0; (sr.as_f64() * seconds) as usize];
    encoder.fill(&mut samples);
    let mut decoder = Decoder::new(sr, rate);
    let mut frames = Vec::new();
    decoder.push(&samples, |frame| frames.push(frame));
    frames
}

#[test]
fn round_trips_every_supported_rate() {
    for rate in soundcraft_ltc::SUPPORTED_RATES {
        assert!(is_supported(rate));
        let frames = round_trip(rate, 1.0);
        assert!(frames.len() >= 20, "{rate:?}: {}", frames.len());
        assert!(frames.iter().all(|frame| frame.parity_ok), "{rate:?}");
    }
}

#[test]
fn reverse_is_reported_as_reverse() {
    let sr = SampleRate::HZ_48000;
    let mut encoder = Encoder::new(sr, FrameRate::Fps30, -20.0).unwrap();
    encoder.start(Timecode::parse("01:00:00:00").unwrap()).unwrap();
    let mut samples = vec![0.0; 48_000];
    encoder.fill(&mut samples);
    samples.reverse();
    let mut decoder = Decoder::new(sr, FrameRate::Fps30);
    let mut frames = Vec::new();
    decoder.push(&samples, |frame| frames.push(frame));
    assert!(!frames.is_empty());
    assert!(frames.iter().all(|frame| frame.direction == Direction::Reverse));
}

#[test]
fn half_speed_is_decoded_with_the_speed_hint() {
    let sr = SampleRate::HZ_48000;
    let mut encoder = Encoder::new(sr, FrameRate::Fps30, -20.0).unwrap();
    encoder.start(Timecode::parse("01:00:00:00").unwrap()).unwrap();
    let mut samples = vec![0.0; 48_000];
    encoder.fill(&mut samples);
    let stretched: Vec<f32> = samples.iter().flat_map(|&sample| [sample, sample]).collect();
    let mut decoder = Decoder::new(sr, FrameRate::Fps30);
    decoder.set_speed(0.5);
    let mut frames = Vec::new();
    decoder.push(&stretched, |frame| frames.push(frame));
    assert!(frames.len() > 20);
}
