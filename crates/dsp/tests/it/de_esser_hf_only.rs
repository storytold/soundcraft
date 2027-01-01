//! The de-esser's HF Only.

use std::f32::consts::TAU;

use soundcraft_dsp::create;

const SR: f32 = 48_000.0;

fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| amp * (TAU * freq * i as f32 / SR).sin()).collect()
}

fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
}

/// How much of `freq` is in `x`.
fn part(x: &[f32], freq: f32) -> f32 {
    let (s, c) = x.iter().enumerate().fold((0.0, 0.0), |(s, c), (i, v)| {
        let at = TAU * freq * i as f32 / SR;
        (s + v * at.sin(), c + v * at.cos())
    });
    2.0 * f32::hypot(s, c) / x.len() as f32
}

/// `x` through the plugin, on two channels; returns the second, and the latency.
fn play(id: &str, set: &[(&str, f32)], x: &[f32]) -> (Vec<f32>, usize) {
    let mut p = create(id).unwrap();
    p.prepare(SR, 256, 2);
    for (param, value) in set {
        assert!(p.set_param(param, *value), "{param}");
    }
    let mut out = Vec::new();
    for block in x.chunks(256) {
        let mut io = vec![block.to_vec(); 2];
        p.process(&mut io, block.len());
        assert_eq!(io[0], io[1]);
        out.append(&mut io[1]);
    }
    (out, p.latency())
}

/// With HF Only the lows stay while the highs dip; without it both dip alike, by no more than Range.
#[test]
fn de_esser_turns_down_the_highs_or_everything() {
    let (low, high) = (200.0, 9000.0);
    let x = mix(&sine(low, 0.2, 48_000), &sine(high, 0.3, 48_000));
    let left = |set: &[(&str, f32)]| {
        let (out, _) = play("de_esser", &[&[("threshold", -40.0), ("range", 12.0)], set].concat(), &x);
        let end = 24_000;
        [low, high].map(|f| 20.0 * (part(&out[end..], f) / part(&x[end..], f)).log10())
    };
    let [lows, highs] = left(&[]);
    assert!(lows > -0.5 && highs < -6.0, "highs only: {lows} dB and {highs} dB");
    let [lows, highs] = left(&[("hf_only", 0.0)]);
    assert!(lows < -6.0 && (lows - highs).abs() < 0.2, "everything: {lows} dB and {highs} dB");
    assert!(lows > -12.2, "never more than Range: {lows} dB");
}
