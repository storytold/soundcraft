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
    assert_eq!(r, vec![0.0; 3], "one flat value for each frequency asked");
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

#[test]
fn the_response_at_0_hz_is_the_filter_at_dc() {
    let cut = [("b01_on", 2.0), ("b01_type", 3.0), ("b01_freq", 100.0)];
    let shelf = [("b01_on", 2.0), ("b01_type", 1.0), ("b01_freq", 200.0), ("b01_gain", 6.0)];
    let dc_cut = cleanq_response(&cut, &[0.0], SR)[0];
    let dc_shelf = cleanq_band_response(&shelf, 0, &[0.0], SR)[0];
    assert!(dc_cut < -60.0, "a low cut passes DC at {dc_cut} dB");
    assert!((dc_shelf - 6.0).abs() < 0.1, "a +6 dB low shelf shows {dc_shelf} dB at DC");
    // Below zero and not a number stay flat.
    assert_eq!(cleanq_response(&cut, &[-1.0, f32::NAN], SR), vec![0.0, 0.0]);
}

#[test]
fn soloing_a_band_before_it_is_switched_on_still_plays_its_region() {
    // Band 1 soloed while Off, then switched on at the defaults (a 1 kHz bell, Q 1).
    let mut p = cleanq(&[("solo", 1.0)]);
    let mut io = vec![tone(1000.0, 0.5, 4800), tone(1000.0, 0.5, 4800)];
    run(p.as_mut(), &mut io, 256);
    assert!(p.set_param("b01_on", 2.0));
    let g = gain_db(p.as_mut(), 1000.0, 0.5);
    assert!(g > -1.0, "the soloed band's own centre plays at {g} dB");
    // And it is the solo filter, not the dry 0 dB bell: a tone far from the band is cut.
    let low = gain_db(p.as_mut(), 100.0, 0.5);
    assert!(low < -10.0, "100 Hz, outside the soloed band, plays at {low} dB");
}

/// A new insert plays its settings from its first sample, as one that has already played does
/// after a reset: its first block doesn't pass through at the defaults until the first control tick.
#[test]
fn a_new_insert_plays_its_settings_from_the_first_sample() {
    for channels in [1, 2] {
        let mut p = create("cleanq").unwrap();
        p.prepare(SR, 512, channels);
        assert!(p.set_param("output_gain", 12.0));
        let mut io: Vec<Vec<f32>> = (0..channels).map(|_| vec![0.25; 64]).collect();
        p.process(&mut io, 64);
        let first = db(io[0][0] / 0.25);
        assert!(first > 11.0, "{channels} channel(s): the first sample is at {first} dB");
    }
}

#[test]
fn freeing_the_soloed_band_lets_every_band_play() {
    // Band 1 a narrow 1 kHz bell, band 2 a 100 Hz shelf; band 1 soloed hides 100 Hz.
    let mut p = cleanq(&[
        ("b01_on", 2.0),
        ("b01_freq", 1000.0),
        ("b01_q", 4.0),
        ("b02_on", 2.0),
        ("b02_type", 1.0),
        ("b02_freq", 100.0),
        ("b02_gain", 6.0),
        ("solo", 1.0),
    ]);
    assert!(gain_db(p.as_mut(), 100.0, 0.25) < -20.0, "100 Hz is outside the solo");
    // Band 1 freed (the off state any path can set) with the solo left on it.
    assert!(p.set_param("b01_on", 0.0));
    let mut both = cleanq(&[("b02_on", 2.0), ("b02_type", 1.0), ("b02_freq", 100.0), ("b02_gain", 6.0)]);
    let (freed, want) = (gain_db(p.as_mut(), 100.0, 0.25), gain_db(both.as_mut(), 100.0, 0.25));
    assert!((freed - want).abs() < 0.1, "band 2 plays as if nothing were soloed: {freed} dB, not {want} dB");
}

/// The steady-state gain in dB a tone gets through `p` prepared for one channel (the last half
/// second).
fn mono_gain_db(p: &mut dyn Plugin, hz: f32) -> f32 {
    p.prepare(SR, 512, 1);
    let src = tone(hz, 0.25, 48_000);
    let mut io = vec![src.clone()];
    run(p, &mut io, 256);
    db(rms(&io[0][24_000..]) / rms(&src[24_000..]))
}

/// On a mono track the one channel is both sides: a band placed Left or Right acts on it, and
/// soloing it plays its region instead of silence.
#[test]
fn a_one_sided_band_acts_on_a_mono_track() {
    for place in [1.0, 2.0] {
        let bell = [("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_gain", 12.0), ("b01_place", place)];
        let g = mono_gain_db(cleanq(&bell).as_mut(), 1000.0);
        assert!((g - 12.0).abs() < 0.5, "place {place}: the bell gives {g} dB on mono");
        let heard = mono_gain_db(cleanq(&[&bell[..], &[("solo", 1.0)]].concat()).as_mut(), 1000.0);
        assert!(heard > -1.0, "place {place}: the soloed band's centre plays at {heard} dB, not silence");
    }
}

/// On one channel the side signal is silent: Auto Gain does not compensate for a Side band.
#[test]
fn auto_gain_on_mono_ignores_side_bands() {
    let shelf = [("b01_on", 2.0), ("b01_type", 2.0), ("b01_freq", 200.0), ("b01_gain", 24.0), ("b01_place", 4.0), ("auto_gain", 1.0)];
    let g = mono_gain_db(cleanq(&shelf).as_mut(), 1000.0);
    assert!(g.abs() < 0.5, "a Side shelf moved a mono track by {g} dB");
}

/// An insert that played in stereo and is prepared again for mono plays its first mono block as a
/// fresh mono one does: a band placed Right acts on it from the first sample.
#[test]
fn a_played_insert_prepared_for_mono_decodes_its_bands_at_once() {
    let bell = [("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_gain", 12.0), ("b01_q", 0.3), ("b01_place", 2.0)];
    let mut impulse = vec![0.0f32; 64];
    impulse[0] = 0.5;
    let mut fresh = cleanq(&bell);
    fresh.prepare(SR, 512, 1);
    let mut want = vec![impulse.clone()];
    fresh.process(&mut want, 64);
    let mut played = cleanq(&bell);
    run(played.as_mut(), &mut [tone(1000.0, 0.25, 512), tone(1000.0, 0.25, 512)], 256);
    played.prepare(SR, 512, 1);
    let mut got = vec![impulse];
    played.process(&mut got, 64);
    assert!((want[0][0] - 0.5).abs() > 0.01, "the band acts on the first sample: {}", want[0][0]);
    let worst = want[0][..16].iter().zip(&got[0][..16]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
    assert!(worst < 1e-4, "the played insert's first mono samples differ by {worst}: {:?} vs {:?}", &want[0][..16], &got[0][..16]);
}

#[test]
fn output_gain_reaches_every_channel_of_a_surround_strip() {
    let mut p = create("cleanq").unwrap();
    p.prepare(SR, 512, 6);
    assert!(p.set_param("output_gain", 6.0));
    let src = tone(1000.0, 0.25, 48_000);
    let mut io = vec![src.clone(); 6];
    run(p.as_mut(), &mut io, 256);
    for (ch, out) in io.iter().enumerate() {
        let g = db(rms(&out[24_000..]) / rms(&src[24_000..]));
        assert!((g - 6.0).abs() < 0.05, "channel {ch} got {g} dB");
    }
}

#[test]
fn a_shorter_channel_does_not_stop_the_longer_one() {
    let mut p = cleanq(&[("output_gain", 6.0)]);
    let mut warm = vec![tone(1000.0, 0.25, 4800), tone(1000.0, 0.25, 4800)];
    run(p.as_mut(), &mut warm, 256);
    let mut io = vec![vec![0.25f32; 32], vec![0.25f32; 16]];
    p.process(&mut io, 32);
    let want = 0.25 * 10f32.powf(6.0 / 20.0);
    assert!(io[0].iter().all(|v| (v - want).abs() < 1e-3), "left {:?}", io[0]);
    assert!(io[1].iter().all(|v| (v - want).abs() < 1e-3), "right {:?}", io[1]);
}

#[test]
fn reselecting_a_solo_does_not_ring_the_old_signal_into_silence() {
    // A narrow band soloed over a tone, unsoloed until the fade ends, then soloed again over silence.
    let mut p = cleanq(&[("b01_on", 2.0), ("b01_q", 40.0), ("solo", 1.0)]);
    let mut io = vec![tone(1000.0, 0.5, 4800), tone(1000.0, 0.5, 4800)];
    run(p.as_mut(), &mut io, 256);
    assert!(p.set_param("solo", 0.0));
    let mut io = vec![tone(1000.0, 0.5, 4800), tone(1000.0, 0.5, 4800)];
    run(p.as_mut(), &mut io, 256);
    assert!(p.set_param("solo", 1.0));
    let mut io = vec![vec![0.0f32; 4800], vec![0.0f32; 4800]];
    run(p.as_mut(), &mut io, 256);
    let peak = io.iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak < 1e-6, "silence came out at peak {peak}");
}

// A clean-room reference: the expected gains below come from the textbook transfer functions,
// written out here and evaluated directly, not from CleanQ's own design or response code. Each
// setting is heard as settled tones through the plugin.

/// The analog bell (s² + s·a/q + 1)/(s² + s/(a·q) + 1), a = 10^(dB/40), in dB at `f`.
fn ref_bell(f0: f64, db: f64, q: f64, f: f64) -> f64 {
    let a = 10f64.powf(db / 40.0);
    let o = f / f0;
    let d = (1.0 - o * o).powi(2);
    10.0 * ((d + (a * o / q).powi(2)) / (d + (o / (a * q)).powi(2))).log10()
}

/// The analog shelf, in dB at `f`: low A·(s² + s·√A/q + A)/(A·s² + s·√A/q + 1), high
/// A·(A·s² + s·√A/q + 1)/(s² + s·√A/q + A), A = 10^(dB/40).
fn ref_shelf(low: bool, f0: f64, db: f64, q: f64, f: f64) -> f64 {
    let a = 10f64.powf(db / 40.0);
    let o = f / f0;
    let mid = (a.sqrt() * o / q).powi(2);
    let (num, den) = ((a - o * o).powi(2) + mid, (1.0 - a * o * o).powi(2) + mid);
    let ratio = if low { num / den } else { den / num };
    20.0 * a.log10() + 10.0 * ratio.log10()
}

/// The Butterworth cut of order `n` through the bilinear transform warped at its corner, in dB
/// at `f`: 1/(1 + (Ω/Ωc)^2n) for a high cut, Ω = tan(π·f/fs), and the inverse ratio for a low
/// cut.
fn ref_cut(low: bool, n: i32, fc: f64, f: f64) -> f64 {
    let w = |x: f64| (std::f64::consts::PI * x / f64::from(SR)).tan();
    let r = if low { w(fc) / w(f) } else { w(f) / w(fc) };
    -10.0 * (1.0 + r.powi(2 * n)).log10()
}

#[test]
fn settled_tones_match_the_textbook_filters() {
    let q = std::f32::consts::FRAC_1_SQRT_2;
    // (setting, reference gain in dB at a frequency)
    type Setup = (Vec<(&'static str, f32)>, Box<dyn Fn(f64) -> f64>);
    let setups: Vec<Setup> = vec![
        (
            vec![("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_gain", 9.0), ("b01_q", 2.0)],
            Box::new(|f| ref_bell(1000.0, 9.0, 2.0, f)),
        ),
        (
            vec![("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 250.0), ("b01_gain", -12.0), ("b01_q", 0.7)],
            Box::new(|f| ref_bell(250.0, -12.0, 0.7, f)),
        ),
        (
            vec![("b01_on", 2.0), ("b01_type", 1.0), ("b01_freq", 200.0), ("b01_gain", 8.0), ("b01_q", q)],
            Box::new(move |f| ref_shelf(true, 200.0, 8.0, f64::from(q), f)),
        ),
        (
            vec![("b01_on", 2.0), ("b01_type", 2.0), ("b01_freq", 3000.0), ("b01_gain", -6.0), ("b01_q", q)],
            Box::new(move |f| ref_shelf(false, 3000.0, -6.0, f64::from(q), f)),
        ),
        (vec![("b01_on", 2.0), ("b01_type", 3.0), ("b01_freq", 300.0), ("b01_q", q), ("b01_slope", 1.0)], Box::new(|f| ref_cut(true, 2, 300.0, f))),
        (
            vec![("b01_on", 2.0), ("b01_type", 4.0), ("b01_freq", 2000.0), ("b01_q", q), ("b01_slope", 3.0)],
            Box::new(|f| ref_cut(false, 4, 2000.0, f)),
        ),
    ];
    for (params, reference) in &setups {
        for hz in [100.0f32, 250.0, 600.0, 1000.0, 2000.0, 4000.0] {
            let want = reference(f64::from(hz)) as f32;
            if want < -40.0 {
                continue; // too far down to measure against the tone's own precision
            }
            let heard = gain_db(cleanq(params).as_mut(), hz, 0.25);
            assert!((heard - want).abs() < 0.25, "{params:?} at {hz} Hz: heard {heard:.2} dB, the textbook filter {want:.2} dB");
        }
    }
}

#[test]
fn the_output_level_is_the_input_level_moved_by_the_output_gain() {
    // A neutral EQ (every band off, and a 0 dB bell switched on) passes a tone at its level; the
    // output gain then moves it by the set amount.
    for neutral in [vec![], vec![("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_gain", 0.0)]] {
        for out in [-12.0f32, 0.0, 9.0] {
            let mut params = neutral.clone();
            params.push(("output_gain", out));
            for hz in [100.0f32, 1000.0, 8000.0] {
                let heard = gain_db(cleanq(&params).as_mut(), hz, 0.25);
                assert!((heard - out).abs() < 0.02, "{neutral:?}, output {out} dB at {hz} Hz: heard {heard:.3} dB");
            }
        }
    }
}

#[test]
fn the_first_block_keeps_the_input_s_polarity() {
    // A fresh instance, Invert off: an impulse and a step come out with their own sign from the
    // first sample, through an active bell as well as through a neutral EQ.
    for params in [vec![], BELL_6DB_1K.to_vec()] {
        let mut imp = vec![0.0f32; 256];
        imp[0] = 0.5;
        let mut io = vec![imp.clone(), imp];
        run(cleanq(&params).as_mut(), &mut io, 256);
        assert!(io[0][0] > 0.25 && io[1][0] > 0.25, "{params:?}: impulse came out as {} / {}", io[0][0], io[1][0]);

        let step = vec![0.5f32; 256];
        let mut io = vec![step.clone(), step];
        run(cleanq(&params).as_mut(), &mut io, 256);
        for ch in &io {
            assert!(ch[..64].iter().all(|v| *v > 0.0), "{params:?}: a step turned negative in the first block: {:?}", &ch[..64]);
        }
    }
    // Invert on: a fresh instance starts at its settings, so the output is inverted from the
    // first sample (deliberately unlike the original, which glides into it).
    let step = vec![0.5f32; 512];
    let mut io = vec![step.clone(), step];
    run(cleanq(&[("invert", 1.0)]).as_mut(), &mut io, 512);
    assert!(io.iter().flatten().all(|v| *v < -0.45), "not inverted from the first sample: {:?}", &io[0][..16]);
}

/// A 1 kHz, 24 dB/oct high cut: an impulse comes out a small fraction of itself at first.
const HIGH_CUT_1K: [(&str, f32); 5] = [("b01_on", 2.0), ("b01_type", 4.0), ("b01_freq", 1000.0), ("b01_slope", 3.0), ("output_gain", -6.0)];

fn impulse(len: usize) -> Vec<Vec<f32>> {
    let mut x = vec![0.0f32; len];
    x[0] = 0.5;
    vec![x.clone(), x]
}

/// The first `len` samples of an impulse through `p`, in 8-frame blocks (shorter than the
/// engine's 16-sample control step).
fn impulse_through(p: &mut dyn Plugin, len: usize) -> Vec<Vec<f32>> {
    let mut io = impulse(len);
    run(p, &mut io, 8);
    io
}

fn worst_difference(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max)
}

/// `HIGH_CUT_1K` played for a while and reset: it then starts at its settings.
fn played_and_reset() -> Box<dyn Plugin> {
    let mut p = cleanq(&HIGH_CUT_1K);
    let src = tone(300.0, 0.5, 4800);
    run(p.as_mut(), &mut [src.clone(), src], 256);
    p.reset();
    p
}

#[test]
fn a_fresh_instance_filters_from_the_first_sample() {
    // A fresh instance's first block, shorter than a control step, already goes through the high
    // cut and the output gain: it renders as an instance reset after playback does.
    let fresh = impulse_through(cleanq(&HIGH_CUT_1K).as_mut(), 64);
    let reset = impulse_through(played_and_reset().as_mut(), 64);
    assert!(fresh[0][0].abs() < 0.05 && fresh[1][0].abs() < 0.05, "the first sample passed dry: {} / {}", fresh[0][0], fresh[1][0]);
    let worst = worst_difference(&fresh, &reset);
    assert!(worst < 1e-6, "a fresh instance's first samples differ from a reset one's by {worst}: {:?}", &fresh[0][..16]);
}

#[test]
fn an_empty_block_does_not_use_up_the_first_block() {
    // Empty blocks before the first audio (no frames, or no samples), then the settings: the
    // first block with audio still starts at them.
    let mut p = cleanq(&[]);
    p.process(&mut impulse(8), 0);
    p.process(&mut [Vec::new(), Vec::new()], 8);
    for (id, v) in HIGH_CUT_1K {
        assert!(p.set_param(id, v), "{id}");
    }
    let after_empty = impulse_through(p.as_mut(), 64);
    let fresh = impulse_through(cleanq(&HIGH_CUT_1K).as_mut(), 64);
    let worst = worst_difference(&after_empty, &fresh);
    assert!(worst < 1e-6, "an empty block changed the first block with audio by {worst}: {:?}", &after_empty[0][..16]);
}

#[test]
fn an_empty_callback_between_stereo_blocks_keeps_the_filter_tail() {
    // The same two stereo blocks, straight through and with an empty callback between them (mono
    // or stereo, no frames or no samples): the second block, mostly the high cut's tail, matches.
    let a = vec![tone(300.0, 0.5, 512), tone(700.0, 0.5, 512)];
    let b = impulse(256);
    let through = |empty: &mut dyn FnMut(&mut dyn Plugin)| {
        let mut p = cleanq(&HIGH_CUT_1K);
        p.process(&mut a.clone(), 512);
        empty(p.as_mut());
        let mut out = b.clone();
        p.process(&mut out, 256);
        out
    };
    let want = through(&mut |_| {});
    assert!(want[0][128..].iter().any(|v| v.abs() > 1e-6), "block B carries no tail to compare");
    let cases: [(&str, fn(&mut dyn Plugin)); 4] = [
        ("mono, no frames", |p| p.process(&mut [vec![0.0f32; 8]], 0)),
        ("mono, no samples", |p| p.process(&mut [Vec::new()], 8)),
        ("stereo, no frames", |p| p.process(&mut [vec![0.0f32; 8], vec![0.0f32; 8]], 0)),
        ("none at all", |p| p.process(&mut [], 0)),
    ];
    for (name, empty) in cases {
        let got = through(&mut |p| empty(p));
        let worst = worst_difference(&want, &got);
        assert!(worst < 1e-7, "{name}: an empty callback changed the next block by {worst}");
    }
}

#[test]
fn after_the_first_block_changes_glide_and_resets_start_at_the_settings() {
    // After the first block, a change still takes effect at the next control step and glides, as
    // before: Invert switched on mid-stream leaves the next block's first sample positive.
    let mut p = cleanq(&[]);
    run(p.as_mut(), &mut [vec![0.5f32; 8], vec![0.5f32; 8]], 8);
    assert!(p.set_param("invert", 1.0));
    let mut io = vec![vec![0.5f32; 512], vec![0.5f32; 512]];
    run(p.as_mut(), &mut io, 512);
    assert!(io[0][0] > 0.0, "a change after the first block jumped instead of gliding: {}", io[0][0]);
    assert!(io[0][256..].iter().all(|v| *v < -0.45), "inverted within the block");

    // A reset and a prepare after audio start at the settings, from the first sample.
    p.reset();
    let mut io = vec![vec![0.5f32; 64], vec![0.5f32; 64]];
    run(p.as_mut(), &mut io, 8);
    assert!(io.iter().flatten().all(|v| *v < -0.45), "a reset glided: {:?}", &io[0][..16]);
    p.prepare(SR, 512, 2);
    let mut io = vec![vec![0.5f32; 64], vec![0.5f32; 64]];
    run(p.as_mut(), &mut io, 8);
    assert!(io.iter().flatten().all(|v| *v < -0.45), "a prepare after audio glided: {:?}", &io[0][..16]);

    // A filter set after the first block reaches its target over the control steps: its first
    // sample is not yet the seated filter's.
    let mut p = cleanq(&[]);
    run(p.as_mut(), &mut [vec![0.0f32; 8], vec![0.0f32; 8]], 8);
    for (id, v) in HIGH_CUT_1K {
        assert!(p.set_param(id, v), "{id}");
    }
    let later = impulse_through(p.as_mut(), 64);
    assert!(later[0][0] > 0.4, "a change after the first block reached the sample before the control step: {}", later[0][0]);
}

#[test]
fn dynamics_switched_off_and_on_again_start_afresh() {
    // A 0 dB bell made dynamic, pulling down by up to 12 dB above -30 dB in its band.
    let mut p = cleanq(&[("b01_on", 2.0), ("b01_type", 0.0), ("b01_freq", 1000.0), ("b01_dyn", 1.0), ("b01_thr", -30.0), ("b01_range", -12.0)]);
    let loud = tone(1000.0, 0.5, 24_000);
    let mut io = vec![loud.clone(), loud];
    run(p.as_mut(), &mut io, 256);
    assert!(db(rms(&io[0][12_000..]) / rms(&tone(1000.0, 0.5, 12_000))) < -9.0, "the loud tone is pulled down");

    // Dynamics off while a quiet tone (well under the threshold) plays, then on again.
    let quiet = tone(1000.0, 0.003, 48_000);
    assert!(p.set_param("b01_dyn", 0.0));
    let mut io = vec![quiet[..24_000].to_vec(), quiet[..24_000].to_vec()];
    run(p.as_mut(), &mut io, 256);
    assert!(p.set_param("b01_dyn", 1.0));
    let mut io = vec![quiet[24_000..].to_vec(), quiet[24_000..].to_vec()];
    run(p.as_mut(), &mut io, 256);

    // Back on, the band hears only the quiet tone: no gain left over from the loud one, and no
    // jump in level.
    let first = &io[0][..960];
    let g = db(rms(first) / rms(&quiet[24_000..24_960]));
    assert!(g.abs() < 0.2, "the first 20 ms after dynamics come back on: {g:.2} dB, not 0 dB");
    let peak = first.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(peak < 0.0031, "no click when dynamics come back on: peak {peak}");
}
