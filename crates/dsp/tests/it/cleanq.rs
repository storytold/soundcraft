//! CleanQ: its drawn response against the design formulas, the sound against the drawn response,
//! dynamic bands, and hostile settings.

use soundcraft_dsp::{Plugin, cleanq_band_response, cleanq_response, create};

const SR: f32 = 48_000.0;

fn tone(hz: f32, amp: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR).sin()).collect()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn db(ratio: f32) -> f32 {
    20.0 * ratio.max(1e-12).log10()
}

fn run(p: &mut dyn Plugin, io: &mut [Vec<f32>], block: usize) {
    let len = io.iter().map(Vec::len).min().unwrap_or(0);
    let mut buf: Vec<Vec<f32>> = io.iter().map(|_| vec![0.0; block]).collect();
    let mut pos = 0;
    while pos < len {
        let n = block.min(len - pos);
        for (b, c) in buf.iter_mut().zip(io.iter()) {
            b[..n].copy_from_slice(&c[pos..pos + n]);
        }
        p.process(&mut buf, n);
        for (b, c) in buf.iter().zip(io.iter_mut()) {
            c[pos..pos + n].copy_from_slice(&b[..n]);
        }
        pos += n;
    }
}

fn cleanq(params: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create("cleanq").unwrap();
    p.prepare(SR, 512, 2);
    for (id, v) in params {
        assert!(p.set_param(id, *v), "{id}");
    }
    p
}

/// The steady-state gain in dB a stereo tone gets through `p` (the last half second).
fn gain_db(p: &mut dyn Plugin, hz: f32, amp: f32) -> f32 {
    let src = tone(hz, amp, 48_000);
    let mut io = vec![src.clone(), src.clone()];
    run(p, &mut io, 256);
    db(rms(&io[0][24_000..]) / rms(&src[24_000..]))
}

fn log_sweep(lo: f32, hi: f32, n: usize) -> Vec<f32> {
    (0..n).map(|i| lo * (hi / lo).powf(i as f32 / (n - 1) as f32)).collect()
}

const BELL_6DB_1K: [(&str, f32); 4] = [("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_gain", 6.0)];

#[test]
fn all_off_is_flat() {
    let r = cleanq_response(&[], &[20.0, 1000.0, 20_000.0], SR);
    assert!(r.iter().all(|v| *v == 0.0), "{r:?}");
}

#[test]
fn a_bell_peaks_at_its_frequency_and_is_flat_far_from_it() {
    let freqs = log_sweep(20.0, 20_000.0, 400);
    let r = cleanq_response(&BELL_6DB_1K, &freqs, SR);
    let (i_max, peak) = r.iter().copied().enumerate().fold((0, f32::MIN), |m, (i, v)| if v > m.1 { (i, v) } else { m });
    assert!((peak - 6.0).abs() < 0.1, "peak {peak} dB");
    assert!((freqs[i_max] / 1000.0 - 1.0).abs() < 0.05, "peak at {} Hz", freqs[i_max]);
    let far = cleanq_response(&BELL_6DB_1K, &[30.0, 15_000.0], SR);
    assert!(far.iter().all(|v| v.abs() < 0.3), "{far:?}");
    // The analog bell the design follows: (s² + s·a/q + 1)/(s² + s/(a·q) + 1), a = 10^(dB/40).
    let a = 10f32.powf(6.0 / 40.0);
    for f in [250.0f32, 700.0, 1400.0, 4000.0] {
        let o = f / 1000.0;
        let d = (1.0 - o * o).powi(2);
        let analog = 10.0 * ((d + (a * o).powi(2)) / (d + (o / a).powi(2))).log10();
        let got = cleanq_response(&BELL_6DB_1K, &[f], SR)[0];
        assert!((got - analog).abs() < 0.2, "{f} Hz: {got} dB, the formula {analog} dB");
    }
}

#[test]
fn a_high_cut_falls_faster_at_steeper_slopes() {
    // One octave above a 2 kHz corner: each slope cuts more than the one before; at the corner
    // every slope is near -3 dB (a Butterworth cascade).
    let mut last = 0.0f32;
    for slope in 0..8 {
        let params =
            [("b01_on", 2.0), ("b01_type", 4.0), ("b01_freq", 2000.0), ("b01_q", std::f32::consts::FRAC_1_SQRT_2), ("b01_slope", slope as f32)];
        let r = cleanq_response(&params, &[2000.0, 4000.0], SR);
        assert!((r[0] + 3.01).abs() < 0.1, "slope {slope}: {} dB at the corner", r[0]);
        assert!(r[1] < last - 2.0, "slope {slope}: {} dB an octave up, not below {last}", r[1]);
        last = r[1];
    }
}

#[test]
fn bypassed_bands_draw_alone_but_do_not_count() {
    let mut params = BELL_6DB_1K.to_vec();
    params[0] = ("b01_on", 1.0);
    assert!(cleanq_response(&params, &[1000.0], SR)[0].abs() < 1e-6);
    assert!((cleanq_band_response(&params, 0, &[1000.0], SR)[0] - 6.0).abs() < 0.1);
    assert_eq!(cleanq_band_response(&params, 99, &[1000.0, 50.0], SR), [0.0, 0.0]);
    let odd = cleanq_response(&BELL_6DB_1K, &[f32::NAN, f32::INFINITY, -5.0, 0.0], f32::NAN);
    assert!(odd.iter().all(|v| v.is_finite()), "{odd:?}");
}

#[test]
fn the_sound_follows_the_drawn_curve() {
    let settings: [&[(&str, f32)]; 4] = [
        &BELL_6DB_1K,
        &[("b01_on", 2.0), ("b01_type", 1.0), ("b01_freq", 300.0), ("b01_gain", -9.0)],
        &[("b01_on", 2.0), ("b01_type", 3.0), ("b01_freq", 1500.0), ("b01_slope", 3.0)],
        &[
            ("b03_on", 2.0),
            ("b03_type", 0.0),
            ("b03_freq", 600.0),
            ("b03_gain", 12.0),
            ("b03_q", 4.0),
            ("b07_on", 2.0),
            ("b07_type", 2.0),
            ("b07_freq", 5000.0),
            ("b07_gain", 5.0),
        ],
    ];
    for params in settings {
        for hz in [200.0f32, 700.0, 3000.0] {
            let drawn = cleanq_response(params, &[hz], SR)[0];
            let heard = gain_db(cleanq(params).as_mut(), hz, 0.25);
            assert!((heard - drawn).abs() < 0.3, "{params:?} at {hz} Hz: heard {heard} dB, drawn {drawn} dB");
        }
    }
}

#[test]
fn a_dynamic_band_cuts_over_its_threshold_and_not_under() {
    // A static 0 dB bell made dynamic, pulling down by up to 9 dB above -30 dB in its band.
    let params = [("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_dyn", 1.0), ("b01_thr", -30.0), ("b01_range", -9.0)];
    let loud = gain_db(cleanq(&params).as_mut(), 1000.0, 0.5);
    let quiet = gain_db(cleanq(&params).as_mut(), 1000.0, 0.001);
    assert!(loud < -6.0, "driven over the threshold: {loud} dB");
    assert!(quiet.abs() < 0.2, "under the threshold: {quiet} dB");
    // Far from the band the detector hears little, and the bell is narrow: barely touched.
    let off_band = gain_db(cleanq(&params).as_mut(), 100.0, 0.5);
    assert!(off_band > loud + 4.0, "a loud tone away from the band: {off_band} dB vs {loud} dB in it");
}

#[test]
fn a_bad_input_sample_does_not_poison_the_bands() {
    // A bell and a dynamic bell, both active: one NaN or infinite input sample, then the EQ must
    // sound as before within a second rather than stay silent.
    let bands = [
        ("b01_on", 2.0),
        ("b01_type", 0.0),
        ("b01_freq", 1000.0),
        ("b01_gain", 6.0),
        ("b02_on", 2.0),
        ("b02_type", 0.0),
        ("b02_freq", 300.0),
        ("b02_dyn", 1.0),
        ("b02_range", -6.0),
    ];
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut p = cleanq(&bands);
        let src = tone(1000.0, 0.25, 96_000);
        let mut io = vec![src.clone(), src.clone()];
        io[0][1000] = bad;
        io[1][1000] = bad;
        run(p.as_mut(), &mut io, 256);
        assert!(io.iter().flatten().all(|v| v.is_finite()), "{bad}");
        let heard = db(rms(&io[0][48_000..]) / rms(&src[48_000..]));
        assert!((heard - 6.0).abs() < 0.3, "after a {bad} sample: {heard} dB");
    }
}

#[test]
fn stacked_boosts_and_hostile_values_stay_finite() {
    // 24 high shelves at +30 dB overflow f32 (+720 dB): the output is silenced, not infinite.
    let mut p = cleanq(&[]);
    for b in 1..=24 {
        for (field, v) in [("on", 2.0), ("type", 2.0), ("freq", 20.0), ("gain", 30.0), ("dyn", 1.0), ("range", 30.0), ("thr", -60.0)] {
            p.set_param(&format!("b{b:02}_{field}"), v);
        }
    }
    let mut io = vec![tone(5000.0, 0.9, 8192), tone(7000.0, 0.9, 8192)];
    run(p.as_mut(), &mut io, 256);
    assert!(io.iter().flatten().all(|v| v.is_finite()));

    // Hostile values on every parameter while audio runs, then sane values again: still finite,
    // and the EQ works again.
    let info = soundcraft_dsp::plugin_info("cleanq").unwrap();
    let mut p = cleanq(&BELL_6DB_1K);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30, -0.0] {
        for param in info.params {
            p.set_param(param.id, bad);
        }
        let mut io = vec![tone(1000.0, 0.9, 4096), tone(300.0, 0.9, 4096)];
        run(p.as_mut(), &mut io, 128);
        assert!(io.iter().flatten().all(|v| v.is_finite()), "value {bad}");
    }
    for param in info.params {
        p.set_param(param.id, param.default);
    }
    for (id, v) in BELL_6DB_1K {
        p.set_param(id, v);
    }
    p.reset();
    let heard = gain_db(p.as_mut(), 1000.0, 0.25);
    assert!((heard - 6.0).abs() < 0.3, "after hostile values: {heard} dB");
}
