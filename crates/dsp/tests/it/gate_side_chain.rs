//! The gate's look-ahead and side-chain filters.

use std::f32::consts::TAU;

use soundcraft_dsp::create;

const SR: f32 = 48_000.0;

fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| amp * (TAU * freq * i as f32 / SR).sin()).collect()
}

fn mix(a: &[f32], b: &[f32]) -> Vec<f32> {
    a.iter().zip(b).map(|(a, b)| a + b).collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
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

/// A hit after silence keeps its start, because the gate opens before the hit is heard.
#[test]
fn gate_look_ahead_keeps_the_start_of_a_hit() {
    let at = 12_000;
    let mut x = vec![0.0; at];
    x.extend(sine(1000.0, 0.5, 12_000));
    let slow: &[(&str, f32)] = &[("threshold", -30.0), ("attack", 1.0)];
    let start = |ahead: f32| {
        let (out, latency) = play("expander_gate", &[slow, &[("lookahead", ahead)]].concat(), &x);
        assert!(out[..at + latency].iter().all(|v| *v == 0.0), "the sound comes when the latency says");
        (rms(&out[at + latency..][..96]) / rms(&x[at..][..96]), latency)
    };
    let ((late, none), (kept, latency)) = (start(0.0), start(1.0));
    assert_eq!(none, 0);
    assert!(latency > 0);
    assert!(late < 0.5 && kept > 0.9, "the first 2 ms: {late} without, {kept} with");
}

/// A tone that ends keeps its end: look-ahead opens the gate earlier, it doesn't shut it earlier.
#[test]
fn gate_look_ahead_keeps_the_end_of_a_sound() {
    let end = 24_000;
    let mut x = sine(1000.0, 0.5, end);
    x.extend(vec![0.0; 4_800]);
    let set = [("threshold", -7.0), ("hold", 0.0), ("release", 1.0)];
    for ahead in [0.0, 1.0] {
        let (out, latency) = play("expander_gate", &[&set[..], &[("lookahead", ahead)]].concat(), &x);
        let left = rms(&out[end + latency - 240..][..240]) / rms(&x[end - 240..end]);
        assert!(left > 0.9, "look-ahead {ahead}: {left} of the last 5 ms");
    }
}

/// A side-chain filter sent far down in one step (a double-click, a preset) doesn't blast what Listen plays.
#[test]
fn gate_side_chain_frequency_does_not_blast() {
    let x = mix(&sine(100.0, 0.2, 48_000), &sine(3000.0, 0.2, 48_000));
    let top = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    for on in ["sc_hf", "sc_lf"] {
        for kind in [0.0, 1.0] {
            let mut p = create("expander_gate").unwrap();
            p.prepare(SR, 256, 1);
            for (param, value) in [("sc_listen", 1.0), (&format!("{on}_on"), 1.0), (&format!("{on}_type"), kind), (&format!("{on}_freq"), 8000.0)] {
                assert!(p.set_param(param, value));
            }
            for (b, block) in x.chunks(256).enumerate() {
                if b == 60 {
                    p.set_param(&format!("{on}_freq"), 20.0);
                }
                let mut io = vec![block.to_vec()];
                p.process(&mut io, block.len());
                assert!(top(&io[0]) < 1.5 * top(&x), "{on}, type {kind}, block {b}: {}", top(&io[0]));
            }
        }
    }
}

/// The filters decide what opens the gate, and the sound itself passes unfiltered.
#[test]
fn gate_side_chain_filters_decide_what_opens_it() {
    let gate: &[(&str, f32)] = &[("threshold", -20.0), ("hold", 0.0), ("release", 10.0)];
    let level = |freq: f32, set: &[(&str, f32)]| {
        let x = sine(freq, 0.5, 24_000);
        let (out, _) = play("expander_gate", &[gate, set].concat(), &x);
        rms(&out[12_000..]) / rms(&x[12_000..])
    };
    let hf = |kind: f32| [("sc_hf_on", 1.0), ("sc_hf_type", kind), ("sc_hf_freq", 1000.0)];
    let lf = |kind: f32| [("sc_lf_on", 1.0), ("sc_lf_type", kind), ("sc_lf_freq", 1000.0)];
    let (cut, band) = (0.0, 1.0);
    // Which of a low, a middle and a high tone open it.
    for (what, set, opens) in [
        ("no filter", vec![], [true, true, true]),
        ("high cut", hf(cut).to_vec(), [true, true, false]),
        ("low cut", lf(cut).to_vec(), [false, true, true]),
        ("HF band", hf(band).to_vec(), [false, true, false]),
        ("LF band", lf(band).to_vec(), [false, true, false]),
        ("both cuts", [hf(cut), lf(cut)].concat(), [false, true, false]),
    ] {
        for (freq, open) in [60.0, 1000.0, 12_000.0].into_iter().zip(opens) {
            let got = level(freq, &set);
            assert!(if open { got > 0.95 } else { got < 0.05 }, "{what}, {freq} Hz: {got}");
        }
    }
}

/// Listen plays the filtered side-chain, also while the gate is shut, and as late as the latency says.
#[test]
fn gate_listen_plays_the_side_chain() {
    let x = mix(&sine(100.0, 0.01, 24_000), &sine(8000.0, 0.01, 24_000));
    let shut = ("threshold", 0.0);
    let set = [shut, ("sc_lf_on", 1.0), ("sc_lf_freq", 2000.0), ("sc_listen", 1.0)];
    let (out, _) = play("expander_gate", &set, &x);
    let (low, high) = (part(&out[12_000..], 100.0), part(&out[12_000..], 8000.0));
    assert!(high > 0.009 && low < 0.001, "low {low}, high {high}");
    let (late, latency) = play("expander_gate", &[&set[..], &[("lookahead", 1.0)]].concat(), &x);
    assert!(latency > 0);
    assert_eq!(late[latency..], out[..out.len() - latency]);
}
