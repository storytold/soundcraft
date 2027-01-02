use std::collections::HashSet;
use std::f32::consts::TAU;

use soundcraft_dsp::{Plugin, Unit, create, db_to_gain, eq1_response, eq7_response, gain_to_db, is_generator, plugin_info, plugins};

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;

fn run(p: &mut dyn Plugin, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let len = input[0].len();
    let ch = input.len();
    let mut out = vec![Vec::with_capacity(len); ch];
    let mut pos = 0;
    let mut buf = vec![vec![0.0f32; BLOCK]; ch];
    while pos < len {
        let n = BLOCK.min(len - pos);
        for c in 0..ch {
            buf[c][..n].copy_from_slice(&input[c][pos..pos + n]);
        }
        p.process(&mut buf, n);
        for c in 0..ch {
            out[c].extend_from_slice(&buf[c][..n]);
        }
        pos += n;
    }
    out
}

fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
    (0..len).map(|i| amp * (TAU * freq * i as f32 / SR).sin()).collect()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0f32, |m, v| m.max(v.abs()))
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

fn prepared(id: &str) -> Box<dyn Plugin> {
    let mut p = create(id).unwrap();
    p.prepare(SR, BLOCK, 2);
    p
}

fn is_source(id: &str) -> bool {
    plugin_info(id).unwrap().is_instrument || is_generator(id)
}

#[test]
fn params_well_formed() {
    for info in plugins() {
        let mut ids = HashSet::new();
        for p in info.params {
            assert!(ids.insert(p.id), "{}: duplicate param {}", info.id, p.id);
            assert!(p.min <= p.default && p.default <= p.max, "{}.{} default out of range", info.id, p.id);
            assert!(p.min.is_finite() && p.max.is_finite());
            if p.unit == Unit::Choice {
                assert_eq!(p.choices.len() as f32, p.max + 1.0, "{}.{}", info.id, p.id);
            }
            let n = p.to_normalized(p.default);
            assert!((p.from_normalized(n) - p.default).abs() <= 1e-3 * (1.0 + p.default.abs()), "{}.{}", info.id, p.id);
        }
        let mut plug = create(info.id).unwrap();
        for p in info.params {
            assert_eq!(plug.param(p.id), Some(p.default), "{}.{}", info.id, p.id);
            assert!(plug.set_param(p.id, p.max + 1000.0));
            assert_eq!(plug.param(p.id), Some(p.max));
        }
        assert!(!plug.set_param("definitely_not_a_param", 1.0));
        assert_eq!(plug.param("definitely_not_a_param"), None);
    }
}

#[test]
fn silence_in_silence_out() {
    for info in plugins() {
        if is_source(info.id) {
            continue;
        }
        let mut p = prepared(info.id);
        let out = run(p.as_mut(), &vec![vec![0.0; 48_000]; 2]);
        for c in &out {
            assert!(peak(c) < 1e-6, "{} made noise from silence: {}", info.id, peak(c));
        }
    }
}

#[test]
fn impulse_response_finite_and_bounded() {
    for info in plugins() {
        let mut p = prepared(info.id);
        let mut x = vec![vec![0.0; 96_000]; 2];
        x[0][100] = 1.0;
        x[1][100] = 1.0;
        p.note_on(0, 36, 100);
        let out = run(p.as_mut(), &x);
        for c in &out {
            assert!(c.iter().all(|v| v.is_finite()), "{} produced non-finite output", info.id);
            assert!(peak(c) < 8.0, "{} impulse peak {}", info.id, peak(c));
        }
    }
}

#[test]
fn hostile_params_never_break_processing() {
    let hostile = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1e30, 1e30, 0.0, -0.0];
    for info in plugins() {
        for &v in &hostile {
            let mut p = prepared(info.id);
            for param in info.params {
                assert!(p.set_param(param.id, v));
                let got = p.param(param.id).unwrap();
                assert!(got.is_finite() && got >= param.min && got <= param.max, "{}.{} = {got}", info.id, param.id);
            }
            p.note_on(3, 60, 127);
            let x = vec![sine(440.0, 0.5, 9600), sine(660.0, 0.5, 9600)];
            let out = run(p.as_mut(), &x);
            assert!(out.iter().flatten().all(|s| s.is_finite()), "{} non-finite with param value {v}", info.id);
            let _ = p.latency();
            let _ = p.tail_samples();
            assert!(p.gain_reduction_db().is_finite());
        }
    }
}

#[test]
fn odd_host_calls_do_not_panic() {
    for info in plugins() {
        let mut p = create(info.id).unwrap();
        // Unprepared-ish, weird rates, block bigger than prepared, mismatched channels.
        for (sr, block, ch) in [(0.0, 0, 0), (f32::NAN, 16, 1), (-44_100.0, 64, 2), (1e9, 64, 8), (44_100.0, 32, 2)] {
            p.prepare(sr, block, ch);
            let mut io = vec![vec![0.25f32; 300]; 3];
            p.process(&mut io, 4096);
            p.process(&mut io, 0);
            p.process(&mut [], 128);
            let mut short = vec![vec![0.1f32; 10], vec![0.1f32; 3]];
            p.process(&mut short, 100);
            p.note_on(10_000, 200, 255);
            p.note_off(0, 200);
            p.all_notes_off();
            p.process(&mut io, 300);
            p.reset();
        }
    }
}

#[test]
fn param_changes_are_smooth() {
    // Jumping gain by 24 dB mid-stream must not produce a step discontinuity.
    let mut p = prepared("gain");
    let x = vec![vec![0.5f32; 4096]; 1];
    let _ = run(p.as_mut(), &x);
    p.set_param("gain", 24.0);
    let out = run(p.as_mut(), &x);
    let max_step = out[0].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(max_step < 0.05, "zipper step {max_step}");
    let out = run(p.as_mut(), &x);
    assert!((out[0][4095] - 0.5 * db_to_gain(24.0)).abs() < 0.01);
}

#[test]
fn eq_magnitude_at_center_matches_gain() {
    let sr = SR;
    let resp = soundcraft_dsp::eq7_response(&[("mid_freq", 1000.0), ("mid_gain", 9.0), ("mid_q", 2.0)], &[1000.0, 30.0, 15_000.0], sr);
    assert!((resp[0] - 9.0).abs() < 0.05, "{resp:?}");
    assert!(resp[1].abs() < 0.2 && resp[2].abs() < 0.2, "{resp:?}");
    let r1 = soundcraft_dsp::eq1_response(&[("freq", 2500.0), ("gain", -12.0)], &[2500.0], sr);
    assert!((r1[0] + 12.0).abs() < 0.05);

    // And the real-time EQ agrees with the curve.
    let mut p = prepared("eq_7band");
    p.set_param("mid_freq", 1000.0);
    p.set_param("mid_gain", 9.0);
    p.set_param("mid_q", 2.0);
    p.reset();
    let out = run(p.as_mut(), &[sine(1000.0, 0.1, 48_000)]);
    let g = gain_to_db(rms(&out[0][24_000..]) / rms(&sine(1000.0, 0.1, 48_000)[24_000..]));
    assert!((g - 9.0).abs() < 0.2, "measured {g}");

    // HPF attenuates lows.
    let r = soundcraft_dsp::eq7_response(&[("hpf_on", 1.0), ("hpf_freq", 200.0), ("hpf_slope", 3.0)], &[50.0, 200.0, 2000.0], sr);
    assert!(r[0] < -40.0 && (r[1] + 3.0).abs() < 0.2 && r[2].abs() < 0.1, "{r:?}");
}

#[test]
fn eq_switches_and_choices_apply_to_a_running_eq() {
    // (plugin, settings, the one switch or choice changed while running, test tone)
    let cases: [(&str, &[(&str, f32)], (&str, f32), f32); 11] = [
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 3.0)], ("hpf_on", 1.0), 1000.0),
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 3.0), ("hpf_on", 1.0)], ("hpf_on", 0.0), 1000.0),
        ("eq_7band", &[("hpf_freq", 2000.0), ("hpf_slope", 0.0), ("hpf_on", 1.0)], ("hpf_slope", 3.0), 1000.0),
        ("eq_7band", &[("lpf_freq", 2000.0), ("lpf_slope", 3.0)], ("lpf_on", 1.0), 4000.0),
        ("eq_7band", &[("lpf_freq", 2000.0), ("lpf_slope", 0.0), ("lpf_on", 1.0)], ("lpf_slope", 3.0), 4000.0),
        ("eq_7band", &[("hpf_freq", 1000.0), ("hpf_on", 1.0)], ("hpf_type", 1.0), 1000.0),
        ("eq_7band", &[("lpf_freq", 1000.0), ("lpf_on", 1.0)], ("lpf_type", 1.0), 1000.0),
        ("eq_7band", &[("low_shelf_freq", 500.0), ("low_shelf_gain", 12.0)], ("low_shelf_type", 1.0), 50.0),
        ("eq_7band", &[("high_shelf_freq", 2000.0), ("high_shelf_gain", 12.0)], ("high_shelf_type", 1.0), 15_000.0),
        ("eq_1band", &[("freq", 1000.0)], ("type", 4.0), 10_000.0),
        ("channel_strip", &[("hpf_freq", 2000.0)], ("hpf_on", 1.0), 1000.0),
    ];
    let mut stale = Vec::new();
    for (id, setup, (key, value), tone) in cases {
        let x = [sine(tone, 0.5, 24_000)];
        let level = |p: &mut dyn Plugin| gain_to_db(rms(&run(p, &x)[0][12_000..]));
        let build = |settings: &[(&str, f32)]| {
            let mut p = create(id).unwrap();
            p.prepare(SR, BLOCK, 1);
            for &(k, v) in settings {
                assert!(p.set_param(k, v), "{id} {k}");
            }
            p.reset();
            p
        };
        let mut live = build(setup);
        let before = level(live.as_mut());
        assert!(live.set_param(key, value));
        let after = level(live.as_mut());
        let want = level(build(&[setup, &[(key, value)]].concat()).as_mut());
        assert!((before - want).abs() > 3.0, "{id} {key}={value}: the tone must tell the settings apart");
        if (after - want).abs() >= 0.1 {
            stale.push(format!("{id} {key}={value}: live {after:.2} dB, fresh {want:.2} dB, before {before:.2} dB"));
        }
    }
    assert!(stale.is_empty(), "{stale:#?}");
}

#[test]
fn a_band_of_the_7_band_eq_switched_off_leaves_the_sound_alone() {
    let Some(soundcraft_dsp::PluginView::Eq(view)) = soundcraft_dsp::plugin_info("eq_7band").unwrap().view() else { panic!("an equalizer") };
    let freqs = [60.0, 250.0, 1000.0, 4000.0, 12_000.0];
    for band in view.bands {
        let on = band.on.expect("every band has a switch");
        let mut set = vec![(band.freq, 1000.0), (on, 1.0)];
        set.extend(band.gain.map(|gain| (gain, 12.0)));
        let moved = |set: &[(&str, f32)]| soundcraft_dsp::eq7_response(set, &freqs, SR).iter().any(|db| db.abs() > 1.0);
        assert!(moved(&set), "{} acts while it is on", band.label);
        set.push((on, 0.0));
        assert!(!moved(&set), "{} acts while it is off", band.label);
    }
}

/// The largest bend of `x` from one sample to the next: a click bends it far more than a low tone does.
fn sharpest_bend(x: &[f32]) -> f32 {
    x.windows(3).map(|w| (w[0] - 2.0 * w[1] + w[2]).abs()).fold(0.0, f32::max)
}

#[test]
fn the_7_band_eqs_band_switches_and_types_do_not_click() {
    let boosts = [("low_shelf_gain", 12.0), ("mid_freq", 200.0), ("mid_gain", 12.0), ("high_shelf_freq", 4000.0), ("high_shelf_gain", 12.0)];
    let cuts = [("hpf_on", 1.0), ("hpf_slope", 3.0), ("lpf_on", 1.0), ("lpf_freq", 5000.0), ("lpf_slope", 3.0)];
    let bands_off = [("low_shelf_on", 0.0), ("mid_on", 0.0), ("high_shelf_on", 0.0)];
    let bells = [("low_shelf_type", 1.0), ("high_shelf_type", 1.0)];
    let notches = [("hpf_type", 1.0), ("lpf_type", 1.0)];
    let cases: [(&[(&str, f32)], &[(&str, f32)]); 6] = [
        (&boosts, &bands_off[..1]),
        (&boosts, &bands_off[1..2]),
        (&boosts, &bands_off[2..]),
        (&boosts, &bands_off),
        (&boosts, &bells),
        (&cuts, &notches),
    ];
    for (settings, switches) in cases {
        let mut p = create("eq_7band").unwrap();
        p.prepare(SR, BLOCK, 1);
        for &(id, v) in settings {
            p.set_param(id, v);
        }
        p.reset();
        // One tone in three parts, cut at its crest: as it was, switched, and switched back.
        let tone = sine(200.0, 0.25, 72_180);
        let mut parts = tone.chunks(24_060).map(|part| [part.to_vec()]);
        let mut heard = run(p.as_mut(), &parts.next().unwrap())[0][12_000..].to_vec();
        let steady = sharpest_bend(&heard);
        for back in [false, true] {
            for &(id, v) in switches {
                p.set_param(id, if back { 1.0 - v } else { v });
            }
            // With the last two samples before the switch, so a step right at it counts.
            heard.drain(..heard.len() - 2);
            heard.extend(&run(p.as_mut(), &parts.next().unwrap())[0]);
            let bend = sharpest_bend(&heard);
            assert!(bend < steady + 0.02, "{switches:?} back {back}: {bend} against {steady}");
        }
    }
}

/// A switch set while another one's fade is under way fades too, and acts in the end.
#[test]
fn a_7_band_eq_switch_during_anothers_fade_does_not_click() {
    let boosts = [("low_shelf_gain", 12.0), ("mid_freq", 200.0), ("mid_gain", 12.0)];
    let off = |p: &mut dyn Plugin, id| assert!(p.set_param(id, 0.0));
    let boosted = || {
        let mut p = create("eq_7band").unwrap();
        p.prepare(SR, BLOCK, 1);
        for (id, v) in boosts {
            p.set_param(id, v);
        }
        p.reset();
        p
    };
    let tone = sine(200.0, 0.25, 48_000);
    for apart in [60, 480, 912] {
        let mut p = boosted();
        let mut heard = run(p.as_mut(), &[tone[..24_060].to_vec()])[0][12_000..].to_vec();
        let steady = sharpest_bend(&heard);
        off(p.as_mut(), "low_shelf_on");
        heard.extend(&run(p.as_mut(), &[tone[24_060..24_060 + apart].to_vec()])[0]);
        off(p.as_mut(), "mid_on");
        heard.extend(&run(p.as_mut(), &[tone[24_060 + apart..].to_vec()])[0]);
        let bend = sharpest_bend(&heard);
        assert!(bend < steady + 0.02, "{apart} samples apart: {bend} against {steady}");
        let last = heard.iter().zip(&tone[12_000..]).skip(heard.len() - 4_800);
        assert!(last.fold(0.0f32, |most, (y, x)| most.max((y - x).abs())) < 1e-3, "{apart} samples apart: both bands are off in the end");
    }
    // A reset leaves nothing waiting.
    let mut p = boosted();
    off(p.as_mut(), "low_shelf_on");
    run(p.as_mut(), &[tone[..480].to_vec()]);
    off(p.as_mut(), "mid_on");
    p.reset();
    let out = run(p.as_mut(), std::slice::from_ref(&tone));
    assert!(out[0].iter().zip(&tone).all(|(y, x)| (y - x).abs() < 1e-3));
}

#[test]
fn phase_invert_flips_the_signal_and_glides_there() {
    for id in ["eq_1band", "eq_7band"] {
        let x = [vec![0.5; 9600]];
        let mut p = prepared(id);
        let upright = run(p.as_mut(), &x);
        p.set_param("invert", 1.0);
        let turning = run(p.as_mut(), &x);
        // From the last upright sample on, so a step right at the switch counts.
        let heard = [&upright[0][9599..], &turning[0]].concat();
        assert!(heard.windows(2).all(|w| (w[1] - w[0]).abs() < 0.05), "{id}: a click");
        let (a, b) = (upright[0][9599], turning[0][9599]);
        assert!((a + b).abs() < 1e-3 && a > 0.4, "{id}: {a} became {b}");
    }
}

#[test]
fn the_levels_in_and_out_of_an_eq_add_up_in_its_sound_and_its_curve() {
    for id in ["eq_1band", "eq_7band"] {
        let x = [sine(1000.0, 0.25, 9600)];
        let level = |settings: &[(&str, f32)]| {
            let mut p = prepared(id);
            settings.iter().for_each(|&(k, v)| assert!(p.set_param(k, v), "{id} {k}"));
            p.reset();
            gain_to_db(rms(&run(p.as_mut(), &x)[0][4800..]))
        };
        let set = [("input_gain", 6.0), ("output_gain", -2.0)];
        let louder = level(&set) - level(&[]);
        assert!((louder - 4.0).abs() < 0.05, "{id}: {louder} dB");
        let curve = if id == "eq_1band" { eq1_response } else { eq7_response };
        assert!((curve(&set, &[1000.0], SR)[0] - louder).abs() < 0.05, "{id}");
    }
}

#[test]
fn compressor_steady_state_gain_reduction() {
    let mut p = prepared("compressor");
    p.set_param("threshold", -20.0);
    p.set_param("ratio", 4.0);
    p.set_param("knee", 0.0);
    p.set_param("attack", 1.0);
    p.set_param("release", 50.0);
    // Constant level at -10 dBFS: 10 dB over → 7.5 dB of reduction.
    let level = db_to_gain(-10.0);
    let out = run(p.as_mut(), &vec![vec![level; 48_000]; 2]);
    let got = gain_to_db(out[0][47_999]) - -10.0;
    assert!((got + 7.5).abs() < 0.1, "gain change {got}");
    assert!((p.gain_reduction_db() - 7.5).abs() < 0.1);

    // A sine settles near the same reduction (peak detection).
    p.reset();
    let x = sine(1000.0, level, 48_000);
    let out = run(p.as_mut(), &[x.clone(), x]);
    let got = gain_to_db(peak(&out[0][40_000..])) + 10.0;
    assert!((got + 7.5).abs() < 1.0, "sine gain change {got}");

    // Limiter mode with lookahead reports latency.
    p.set_param("limiter", 1.0);
    p.set_param("lookahead", 5.0);
    assert_eq!(p.latency(), 240);
}

#[test]
fn gate_closes_below_threshold() {
    let mut p = prepared("expander_gate");
    p.set_param("threshold", -40.0);
    p.set_param("range", 80.0);
    p.set_param("hold", 10.0);
    p.set_param("release", 20.0);
    let quiet = sine(300.0, db_to_gain(-60.0), 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&quiet));
    let atten = gain_to_db(peak(&out[0][24_000..]) / peak(&quiet[24_000..]));
    assert!(atten < -70.0, "gate attenuation only {atten}");
    let loud = sine(300.0, db_to_gain(-10.0), 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&loud));
    let g = gain_to_db(peak(&out[0][24_000..]) / peak(&loud[24_000..]));
    assert!(g.abs() < 0.5, "open gate changed level {g}");
}

#[test]
fn maximizer_respects_ceiling_and_reports_latency() {
    let mut p = prepared("maximizer");
    p.set_param("threshold", -12.0);
    p.set_param("ceiling", -1.0);
    let x = sine(220.0, 0.9, 48_000);
    let out = run(p.as_mut(), &[x.clone(), x]);
    assert!(peak(&out[0]) <= db_to_gain(-1.0) + 1e-5, "{}", peak(&out[0]));
    assert!(p.latency() > 0 && p.latency() < 200);
    assert!(p.gain_reduction_db() > 5.0);
}

/// The highest value of `x` at 32 points per sample, away from its ends. Exact enough to judge the
/// limiter by: far more points and samples around each than the limiter itself looks at.
fn peak_between_samples(x: &[f32]) -> f32 {
    const HALF: usize = 64;
    let kernels: Vec<Vec<f64>> = (0..32)
        .map(|p| {
            (0..2 * HALF)
                .map(|i| {
                    let d = std::f64::consts::PI * (i as f64 - (HALF - 1) as f64 - f64::from(p) / 32.0);
                    let w = d / HALF as f64;
                    if d == 0.0 { 1.0 } else { d.sin() / d * (0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos()) }
                })
                .collect()
        })
        .collect();
    let mut peak = 0.0f64;
    for w in x.windows(2 * HALF) {
        for k in &kernels {
            peak = peak.max(w.iter().zip(k).map(|(x, k)| f64::from(*x) * k).sum::<f64>().abs());
        }
    }
    peak as f32
}

/// The two-tone signal of issue 1443, whose samples sit far below its real peaks.
fn between_samples(len: usize) -> Vec<f32> {
    use std::f64::consts::{FRAC_PI_4, TAU};
    (0..len)
        .map(|i| {
            let t = i as f64 / f64::from(SR);
            (0.998 * (TAU * 12_000.0 * t + FRAC_PI_4).sin() + 0.798 * (TAU * 11_000.0 * t).sin()) as f32
        })
        .collect()
}

#[test]
fn maximizer_true_peak_holds_the_ceiling_between_samples() {
    let two_tones = between_samples(9_600);
    // Short loud bursts out of quiet: each peak arrives with no gain reduction yet.
    let bursts: Vec<f32> = two_tones.iter().enumerate().map(|(i, x)| if i % 1_200 < 40 { *x } else { 0.05 * x }).collect();
    let high = sine(15_000.0, 0.9, 9_600);
    for (name, x) in [("two tones", &two_tones), ("bursts", &bursts), ("15 kHz", &high)] {
        let level = |on: f32| {
            let mut p = prepared("maximizer");
            for (id, v) in [("threshold", -6.0), ("ceiling", -1.0), ("release", 150.0), ("true_peak", on)] {
                assert!(p.set_param(id, v));
            }
            p.reset();
            let out = run(p.as_mut(), &[x.clone(), x.clone()]);
            assert!(peak(&out[0]) <= db_to_gain(-1.0) + 1e-5);
            (gain_to_db(peak_between_samples(&out[0])), p.latency())
        };
        let ((off, latency), (on, latency_on)) = (level(0.0), level(1.0));
        assert!(on <= -0.95, "{name}: {on} dBTP with true_peak on, {off} without");
        assert!(on > -2.0, "{name}: {on} dBTP is turned down more than it needs");
        assert!(name != "two tones" || off > 0.0, "{name}: {off} dBTP without true_peak, so this shows nothing");
        assert_eq!(latency, latency_on, "switching it must not move the track");
    }
}

/// `x` with silence around it, so that [`peak_between_samples`] covers all of it.
fn padded(x: &[f32]) -> Vec<f32> {
    let quiet = [0.0; 128];
    [&quiet, x, &quiet].concat()
}

/// Two samples at the ceiling have a peak above it between them. A ceiling that comes down while
/// they are on their way to the output holds for that peak too.
#[test]
fn maximizer_true_peak_follows_a_ceiling_that_comes_down() {
    for (first, last) in [(0.0, -12.0), (-3.0, -4.0)] {
        for wait in [2, 20, 60, 70] {
            let mut p = prepared("maximizer");
            p.set_param("true_peak", 1.0);
            p.set_param("ceiling", first);
            p.reset();
            let level = db_to_gain(first);
            let mut x = vec![0.0; wait];
            x[..2].fill(level);
            let mut out = run(p.as_mut(), &[x]).remove(0);
            p.set_param("ceiling", last);
            out.extend(run(p.as_mut(), &[vec![0.0; 200]]).remove(0));
            let peak = gain_to_db(peak_between_samples(&padded(&out)));
            // Before the peak has been found there is only the clamp of the samples.
            assert!(wait < 20 || peak <= last + 0.1, "{first} to {last} dB after {wait} samples: {peak} dBTP");
        }
    }
    // A signal far below the new ceiling isn't touched by the change.
    let mut p = prepared("maximizer");
    p.set_param("true_peak", 1.0);
    let x = sine(220.0, 0.05, 4_800);
    let mut out = run(p.as_mut(), &[x[..2_400].to_vec()]).remove(0);
    p.set_param("ceiling", -12.0);
    out.extend(run(p.as_mut(), &[x[2_400..].to_vec()]).remove(0));
    let late = p.latency();
    assert!(out[late..].iter().zip(&x).all(|(a, b)| (a - b).abs() < 1e-6));
}

/// A ceiling moved while the gain ramps down to a peak makes no jump to the new gain: a higher one lets the ramp go on, and a lower
/// one takes the samples before the peak down only as far along as the ramp is.
#[test]
fn maximizer_true_peak_moves_its_ceiling_without_a_jump_while_the_gain_comes_down() {
    // A quiet constant shows the gain. The peak comes in at 200.
    let mut x = vec![0.1f32; 1_000];
    x[200..240].fill(1.0);
    for last in [-12.0, 0.0] {
        for wait in [10, 20, 30] {
            let mut p = prepared("maximizer");
            p.set_param("true_peak", 1.0);
            p.set_param("ceiling", -6.0);
            p.reset();
            let (before, after) = x.split_at(200 + wait);
            let mut out = run(p.as_mut(), &[before.to_vec()]).remove(0);
            p.set_param("ceiling", last);
            out.extend(run(p.as_mut(), &[after.to_vec()]).remove(0));
            let late = p.latency();
            let gain = |i: usize| out[i] / x[i - late];
            let (then, now) = (gain(200 + wait - 1), gain(200 + wait));
            let full = db_to_gain(last.min(-6.0));
            assert!(then - now < 0.6 * (then - full), "to {last} dB after {wait}: {then} to {now}, of {full}");
            // A higher ceiling lets go only through the release.
            assert!(now < then + 0.001, "to {last} dB after {wait}: {then} up to {now}");
        }
    }
}

/// At a low sample rate the lookahead is only a few samples long.
#[test]
fn maximizer_true_peak_works_at_every_sample_rate() {
    for rate in [8_000.0, 11_025.0, 16_000.0, 22_050.0, 44_100.0, 96_000.0, 192_000.0] {
        let mut p = create("maximizer").unwrap();
        p.prepare(rate, BLOCK, 1);
        p.set_param("true_peak", 1.0);
        p.set_param("ceiling", -1.0);
        p.reset();
        let mut x = vec![0.0; 1_000];
        x[300..302].fill(db_to_gain(-1.0));
        let out = run(p.as_mut(), &[x]).remove(0);
        let peak = gain_to_db(peak_between_samples(&padded(&out)));
        // With only six samples around a peak, at 8 kHz, it is found less exactly.
        let over = if rate < 9_000.0 { 0.5 } else { 0.1 };
        assert!((-2.0..=-1.0 + over).contains(&peak), "{rate} Hz: {peak} dBTP");
    }
}

/// The gain for a peak on its way to the output isn't forgotten when it is switched.
#[test]
fn maximizer_true_peak_keeps_the_gain_of_a_waiting_peak_when_switched() {
    let play = |switch: Option<(f32, f32)>| {
        let mut p = prepared("maximizer");
        p.set_param("threshold", -20.0);
        p.set_param("ceiling", 0.0);
        p.set_param("true_peak", switch.map_or(0.0, |s| s.0));
        p.reset();
        let mut x = vec![0.0; 36];
        x[..2].copy_from_slice(&[1.0, 0.8]);
        let mut out = run(p.as_mut(), &[x]).remove(0);
        if let Some((_, to)) = switch {
            p.set_param("true_peak", to);
        }
        out.extend(run(p.as_mut(), &[vec![0.0; 200]]).remove(0));
        out[p.latency()..][..2].to_vec()
    };
    let steady = play(None);
    for switch in [(0.0, 1.0), (1.0, 0.0)] {
        let out = play(Some(switch));
        assert!(out.iter().zip(&steady).all(|(a, b)| *a <= b + 1e-3), "{switch:?}: {out:?} against {steady:?}");
    }
}

/// Sound that came in with True Peak on keeps its ceiling between the samples when that is switched off
/// while it waits: also a peak not found yet, and one the gain is still coming down for.
#[test]
fn maximizer_true_peak_holds_for_waiting_sound_when_switched_off() {
    for wait in 0..80 {
        let mut p = prepared("maximizer");
        p.set_param("ceiling", -1.0);
        p.set_param("true_peak", 1.0);
        p.reset();
        let mut x = vec![0.0; 100 + wait];
        x[98..100].fill(db_to_gain(-1.0));
        let mut out = run(p.as_mut(), &[x]).remove(0);
        p.set_param("true_peak", 0.0);
        out.extend(run(p.as_mut(), &[vec![0.0; 200]]).remove(0));
        let peak = gain_to_db(peak_between_samples(&padded(&out)));
        assert!(peak <= -0.9, "switched off {wait} samples after the peak: {peak} dBTP");
    }
}

/// Switched during playback, the limiter goes on from the gain it had.
#[test]
fn maximizer_true_peak_switches_without_a_jump() {
    let x = sine(220.0, 0.9, 48_000);
    let step = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    let mut p = prepared("maximizer");
    p.set_param("threshold", -6.0);
    let mut out = Vec::new();
    for (i, part) in x.chunks(4_800).enumerate() {
        p.set_param("true_peak", (i % 2) as f32);
        out.extend(run(p.as_mut(), &[part.to_vec(), part.to_vec()]).remove(0));
    }
    let mut p = prepared("maximizer");
    p.set_param("threshold", -6.0);
    let steady = run(p.as_mut(), &[x.clone(), x]).remove(0);
    assert!(step(&out[9_600..]) < 1.1 * step(&steady[9_600..]), "{} against {}", step(&out[9_600..]), step(&steady[9_600..]));
}

/// Nor when the gain is on its way down for a peak: the output goes on as smoothly as without the switch.
#[test]
fn maximizer_true_peak_switches_without_a_jump_while_the_gain_comes_down() {
    // A quiet level, then a loud one from sample 200 on.
    let x: Vec<f32> = (0..400).map(|i| if i < 200 { 0.1 } else { 1.0 }).collect();
    let step = |first: f32, at: Option<usize>| {
        let mut p = prepared("maximizer");
        p.set_param("ceiling", -20.0);
        p.set_param("true_peak", first);
        p.reset();
        let (a, b) = x.split_at(at.unwrap_or(200));
        let mut out = run(p.as_mut(), &[a.to_vec()]).remove(0);
        if at.is_some() {
            p.set_param("true_peak", 1.0 - first);
        }
        out.extend(run(p.as_mut(), &[b.to_vec()]).remove(0));
        // The quiet part, whose level is the gain.
        max_step(&out[100..200 + p.latency()])
    };
    let steady = step(0.0, None).max(step(1.0, None));
    for first in [0.0, 1.0] {
        for at in (200..272).step_by(6) {
            let switched = step(first, Some(at));
            assert!(switched < 2.0 * steady, "from {first} at {at}: {switched} against {steady}");
        }
    }
}

/// Silence, and what was heard before it was switched on, isn't taken for a peak at the ceiling when that comes down.
#[test]
fn maximizer_true_peak_leaves_a_quiet_signal_alone_after_silence() {
    for (first, before) in [(1.0, 0.0), (0.0, 0.0), (0.0, 0.05)] {
        let mut p = prepared("maximizer");
        p.set_param("ceiling", 0.0);
        p.set_param("true_peak", first);
        p.reset();
        run(p.as_mut(), &[vec![before; 128]]);
        p.set_param("true_peak", 1.0);
        p.set_param("ceiling", -12.0);
        let out = run(p.as_mut(), &[vec![0.05; 400]]).remove(0);
        assert!(out[p.latency()..].iter().all(|y| (y - 0.05).abs() < 1e-6), "from {first} after {before}: {:?}", &out[p.latency()..][..4]);
    }
}

#[test]
fn de_esser_reduces_sibilance_only() {
    let mut p = prepared("de_esser");
    p.set_param("threshold", -40.0);
    p.set_param("range", 20.0);
    let hi = sine(8000.0, 0.5, 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&hi));
    assert!(gain_to_db(rms(&out[0][24_000..]) / rms(&hi[24_000..])) < -6.0);
    p.reset();
    let lo = sine(200.0, 0.005, 48_000);
    let out = run(p.as_mut(), std::slice::from_ref(&lo));
    assert!(gain_to_db(rms(&out[0][24_000..]) / rms(&lo[24_000..])).abs() < 0.5);
}

#[test]
fn latency_reporting_aligns_pitch_shifter() {
    let mut p = prepared("pitch_shifter");
    let lat = p.latency();
    assert!(lat > 0);
    let mut x = vec![0.0f32; 8000];
    x[1000] = 1.0;
    let out = run(p.as_mut(), &[x]);
    let pos = out[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
    assert_eq!(pos, 1000 + lat);
}

#[test]
fn pitch_shifter_moves_pitch() {
    let mut p = prepared("pitch_shifter");
    p.set_param("semitones", 12.0);
    p.reset();
    let out = run(p.as_mut(), &[sine(440.0, 0.5, 48_000)]);
    let spec = soundcraft_dsp::spectrum::magnitude_db(&out[0][16_384..], 16_384);
    let bin = spec.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
    let hz = soundcraft_dsp::spectrum::bin_hz(bin, 16_384, SR);
    assert!((hz - 880.0).abs() < 15.0, "peak at {hz}");
}

#[test]
fn a_pitch_shifter_back_at_no_shift_plays_the_sound_as_it_was() {
    let mut rng = 1u32;
    let noise: Vec<f32> = (0..96_000)
        .map(|_| {
            rng = rng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (rng >> 16) as f32 / 65_536.0 - 0.5
        })
        .collect();
    // Shifted for different times, so that the read heads stop in different places.
    for shifted in [20, 31, 43] {
        let mut p = prepared("pitch_shifter");
        p.reset();
        p.set_param("semitones", 2.0);
        let first = shifted * BLOCK;
        let mut out = run(p.as_mut(), &[noise[..first].to_vec()]).remove(0);
        p.set_param("semitones", 0.0);
        out.extend(run(p.as_mut(), &[noise[first..].to_vec()]).remove(0));
        let late = p.latency();
        assert!(out[72_000..96_000].iter().all(|s| s.is_finite()), "after {shifted} blocks: not a number in the output");
        let off = (72_000..96_000).fold(0.0f32, |m, i| m.max((out[i] - noise[i - late]).abs()));
        assert!(off < 1e-4, "after {shifted} blocks: {off} off");
    }
}

#[test]
fn a_pitch_shifter_at_no_shift_is_clean_at_every_rate() {
    for sr in [44_100.0, 48_000.0, 88_200.0, 96_000.0] {
        let mut p = create("pitch_shifter").unwrap();
        p.prepare(sr, BLOCK, 1);
        // A tone near the top of what is heard.
        let x: Vec<f32> = (0..24_000).map(|i| 0.5 * (TAU * 15_000.0 * i as f32 / sr).sin()).collect();
        let out = run(p.as_mut(), std::slice::from_ref(&x)).remove(0);
        assert!(peak(&out[12_000..]) > 0.49, "at {sr}: a tone of 0.5 comes out at {}", peak(&out[12_000..]));
    }
}

#[test]
fn reverb_has_tail_and_decays() {
    for id in ["room_reverb", "plate_reverb"] {
        let mut p = prepared(id);
        p.set_param("mix", 100.0);
        p.set_param("decay", 1.0);
        let mut x = vec![vec![0.0; 48_000 * 4]; 2];
        x[0][0] = 1.0;
        x[1][0] = 1.0;
        let out = run(p.as_mut(), &x);
        let early = rms(&out[0][2400..24_000]);
        let late = rms(&out[0][48_000 * 3..]);
        assert!(early > 1e-3, "{id} no reverb");
        assert!(late < early * 1e-2, "{id} not decaying {early} {late}");
        assert!(p.tail_samples() > 48_000);
        // Stereo decorrelation.
        assert!(out[0][2400..4800] != out[1][2400..4800]);
    }
}

/// What `id` plays of a tone while `param` moves from 0 to its top in one go, at a block size.
fn moved_at_once(id: &str, param: &str, block: usize) -> Vec<f32> {
    let mut p = create(id).unwrap();
    p.prepare(SR, block, 1);
    p.set_param("mix", 100.0);
    p.set_param(param, 0.0);
    p.reset();
    let tone = sine(220.0, 0.5, 48_000);
    let mut out = Vec::new();
    for (i, x) in tone.chunks(block).enumerate() {
        if i * block == 24_576 {
            p.set_param(param, 100.0);
        }
        let mut io = vec![x.to_vec()];
        p.process(&mut io, x.len());
        out.extend_from_slice(&io[0]);
    }
    out
}

#[test]
fn a_reverb_size_that_moves_sounds_the_same_at_every_block_size() {
    for id in ["room_reverb", "plate_reverb"] {
        let (short, long) = (moved_at_once(id, "size", 64), moved_at_once(id, "size", 1024));
        let apart = short.iter().zip(&long).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(apart < 1e-3 * peak(&short), "{id}: {apart} apart");
    }
}

/// A bounce glides to the Size, Play starts at it. After the glide both are the same reverb.
#[test]
fn a_reverb_reaches_the_size_that_is_set() {
    for id in ["room_reverb", "plate_reverb"] {
        for rate in [48_000usize, 96_000, 192_000] {
            let click = |glide: bool| {
                let mut p = create(id).unwrap();
                p.prepare(rate as f32, BLOCK, 2);
                p.set_param("size", 100.0);
                if !glide {
                    p.reset();
                }
                // Nothing until the glide is over, then a click.
                let mut x = vec![0.0; 6 * rate];
                x[4 * rate] = 1.0;
                run(p.as_mut(), &[x.clone(), x]).remove(0)
            };
            let (bounce, play) = (click(true), click(false));
            let apart = bounce.iter().zip(&play).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
            assert!(apart < 1e-3 * peak(&play[4 * rate + 100..]), "{id} at {rate} Hz: {apart} apart");
        }
    }
}

#[test]
fn delay_repeats_at_time() {
    let mut p = prepared("mod_delay");
    p.set_param("time", 100.0);
    p.set_param("mix", 100.0);
    p.set_param("feedback", 0.0);
    p.set_param("lpf", 20_000.0);
    p.reset();
    let mut x = vec![0.0f32; 20_000];
    x[0] = 1.0;
    let out = run(p.as_mut(), &[x]);
    let pos = out[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
    assert!((pos as i64 - 4800).abs() <= 2, "echo at {pos}");
}

#[test]
fn modulation_tail_covers_feedback_echoes() {
    for (id, delay, feedback) in [("chorus", 30.0, 90.0), ("flanger", 10.0, 95.0), ("flanger", 10.0, -95.0)] {
        let mut p = prepared(id);
        for (param, v) in [("delay", delay), ("feedback", feedback), ("depth", 0.0), ("mix", 100.0)] {
            assert!(p.set_param(param, v));
        }
        p.reset();
        let mut x = vec![0.0f32; 48_000 * 5];
        x[0] = 0.5;
        let out = run(p.as_mut(), &[x]);
        let floor = peak(&out[0]) * 1e-3;
        let last = out[0].iter().rposition(|v| v.abs() > floor).unwrap();
        assert!(last < p.tail_samples(), "{id} feedback {feedback}: echo at {last}, tail {}", p.tail_samples());
    }
}

#[test]
fn trim_and_invert() {
    let mut p = prepared("invert");
    let out = run(p.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| v == -0.5));
    let mut t = prepared("trim");
    t.set_param("gain", -96.0);
    t.reset();
    let out = run(t.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| v == 0.0));
    t.set_param("gain", 0.0);
    t.set_param("invert", 1.0);
    t.reset();
    let out = run(t.as_mut(), &[vec![0.5; 16]]);
    assert!(out[0].iter().all(|&v| (v + 0.5).abs() < 1e-6));
}

#[test]
fn time_shift_delays() {
    let mut p = prepared("time_shift");
    p.set_param("delay_samples", 123.0);
    p.reset();
    let mut x = vec![0.0f32; 1000];
    x[10] = 1.0;
    let out = run(p.as_mut(), &[x]);
    assert_eq!(out[0][133], 1.0);
}

#[test]
fn a_time_shift_tail_covers_a_delay_still_fading_in() {
    let mut p = create("time_shift").unwrap();
    p.prepare(SR, 64, 1);
    p.set_param("delay_ms", 100.0);
    let mut io = vec![vec![0.0f32; 64]];
    p.process(&mut io, 64);
    // The delay is back at zero before the crossfade to 100 ms has ended.
    p.set_param("delay_ms", 0.0);
    assert!(p.tail_samples() >= (100.0 * SR / 1000.0) as usize);
}

#[test]
fn a_moving_time_shift_does_not_step() {
    let mut p = create("time_shift").unwrap();
    p.prepare(SR, 64, 1);
    let tone = sine(100.0, 0.5, 48_000);
    let mut out = Vec::new();
    for (i, block) in tone.chunks(64).enumerate() {
        // The delay grows for half a second, a little at every block.
        p.set_param("delay_ms", 100.0 + i.min(375) as f32 * 0.5);
        let mut io = vec![block.to_vec()];
        p.process(&mut io, block.len());
        out.extend_from_slice(&io[0]);
    }
    let steepest = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    assert!(steepest(&out[10_000..]) < 3.0 * steepest(&tone), "a step of {} in a tone that moves by {}", steepest(&out[10_000..]), steepest(&tone));
    // It ends at the delay that was set last.
    let delay = ((100.0 + 187.5) * SR / 1000.0) as usize;
    assert!((40_000..48_000).all(|i| (out[i] - tone[i - delay]).abs() < 1e-6));
}

#[test]
fn dc_removal_removes_dc() {
    let mut p = prepared("dc_offset_removal");
    let out = run(p.as_mut(), &[vec![0.3; 96_000]]);
    assert!(out[0][95_999].abs() < 1e-3);
}

#[test]
fn signal_generator_level() {
    let mut p = prepared("signal_generator");
    p.set_param("level", -6.0);
    p.reset();
    let out = run(p.as_mut(), &[vec![0.0; 48_000]]);
    assert!((gain_to_db(peak(&out[0])) + 6.0).abs() < 0.05);
}

#[test]
fn synth_note_on_sounds_and_note_off_decays() {
    let mut p = prepared("subtractive_synth");
    p.note_on(0, 60, 100);
    let out = run(p.as_mut(), &vec![vec![0.0; 24_000]; 2]);
    assert!(rms(&out[0][4800..]) > 0.01, "synth silent");
    assert_eq!(out[0], out[1]);
    p.note_off(0, 60);
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(peak(&out[0][72_000..]) < 1e-6, "synth did not decay");
    // Polyphony: a chord is louder than one note and stays finite.
    for n in [60, 64, 67, 71, 74, 77, 81, 84, 60, 62, 65, 69, 72, 76, 79, 83, 86, 88] {
        p.note_on(0, n, 127);
    }
    let out = run(p.as_mut(), &vec![vec![0.0; 9600]; 2]);
    assert!(out[0].iter().all(|v| v.is_finite()) && peak(&out[0]) > 0.05);
    p.all_notes_off();
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(peak(&out[0][72_000..]) < 1e-6);
}

#[test]
fn synth_follows_the_sustain_pedal_and_pitch_bend() {
    let mut p = prepared("subtractive_synth");
    p.midi(0, [0xB0, 64, 127]);
    p.note_on(0, 60, 100);
    run(p.as_mut(), &vec![vec![0.0; 4800]; 2]);
    p.note_off(0, 60);
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(rms(&out[0][72_000..]) > 0.01, "the pedal holds the note");
    p.midi(0, [0xB0, 64, 0]);
    let out = run(p.as_mut(), &vec![vec![0.0; 96_000]; 2]);
    assert!(peak(&out[0][72_000..]) < 1e-6, "lifting the pedal releases it");

    let rises = |x: &[f32]| x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64;
    let mut p = prepared("subtractive_synth");
    p.set_param("osc1_wave", 2.0);
    p.set_param("osc_mix", 0.0);
    p.note_on(0, 69, 100);
    let plain = run(p.as_mut(), &[vec![0.0; 48_000]]);
    p.midi(0, [0xE0, 0x7F, 0x7F]);
    let bent = run(p.as_mut(), &[vec![0.0; 48_000]]);
    let ratio = rises(&bent[0][4800..]) / rises(&plain[0][4800..]);
    assert!((ratio - 2f64.powf(2.0 / 12.0)).abs() < 0.01, "{ratio}");
    p.midi(0, [0xB0, 121, 0]);
    let reset = run(p.as_mut(), &[vec![0.0; 48_000]]);
    assert!((rises(&reset[0][4800..]) / rises(&plain[0][4800..]) - 1.0).abs() < 0.01);
}

#[test]
fn synth_noise_waves_are_appended_and_old_indexes_keep_their_waveform() {
    // #1312: White and Pink Noise come after the four original choices, so a saved index 0..=3
    // still means the same waveform.
    let info = plugin_info("subtractive_synth").unwrap();
    for id in ["osc1_wave", "osc2_wave"] {
        let p = info.params.iter().find(|p| p.id == id).unwrap();
        assert_eq!(p.choices, ["Saw", "Square", "Sine", "Triangle", "White Noise", "Pink Noise"], "{id}");
        assert_eq!((p.min, p.max, p.default), (0.0, 5.0, 0.0), "{id}");
    }
    let rises = |x: &[f32]| x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
    // `osc_mix` 0 plays Osc 1 alone, 100 plays Osc 2 alone.
    let render_osc = |osc: &str, wave: f32| {
        let mut p = prepared("subtractive_synth");
        p.set_param(osc, wave);
        p.set_param("osc_mix", if osc == "osc2_wave" { 100.0 } else { 0.0 });
        p.set_param("cutoff", 20_000.0);
        p.set_param("filter_env_amount", 0.0);
        p.note_on(0, 69, 100);
        run(p.as_mut(), &[vec![0.0; 48_000]]).remove(0)
    };
    let render = |wave: f32| render_osc("osc1_wave", wave);
    // The tones keep their pitch: one rising zero crossing per 440 Hz cycle.
    for wave in 0..=3 {
        let out = render(wave as f32);
        let n = rises(&out[4800..]);
        assert!((390..=400).contains(&n), "wave {wave}: {n} rising crossings in 0.9 s");
        // Each waveform's harmonic shape is its own: Saw has the only 2nd harmonic, Square and
        // Triangle are odd-only (1/n and 1/n²), Sine is alone.
        let (f, h2, h3) = (tone_level(&out[4800..], 440.0), tone_level(&out[4800..], 880.0), tone_level(&out[4800..], 1320.0));
        match wave {
            0 => assert!(h2 > f * 0.35 && h3 > f * 0.2, "saw: {f} {h2} {h3}"),
            1 => assert!(h2 < f * 0.05 && h3 > f * 0.2, "square: {f} {h2} {h3}"),
            2 => assert!(h2 < f * 0.05 && h3 < f * 0.05, "sine: {f} {h2} {h3}"),
            _ => assert!(h2 < f * 0.05 && h3 > f * 0.07 && h3 < f * 0.16, "triangle: {f} {h2} {h3}"),
        }
    }
    // The noises sound, stay bounded and finite, and are not a 440 Hz tone, on either oscillator.
    for (osc, wave) in [("osc1_wave", 4.0), ("osc1_wave", 5.0), ("osc2_wave", 4.0), ("osc2_wave", 5.0)] {
        let out = render_osc(osc, wave);
        assert!(out.iter().all(|v| v.is_finite()), "{osc} {wave} not finite");
        assert!(rms(&out[4800..]) > 0.01, "{osc} {wave} silent");
        assert!(peak(&out) <= 1.0, "{osc} {wave} peak {}", peak(&out));
        let n = rises(&out[4800..]);
        assert!(n > 1500, "{osc} {wave} looks tonal: {n} rising crossings");
        // White is spectrally flat; pink falls -3 dB/octave. The 50-400 Hz and 4-12 kHz band means
        // measure the slope at +1.1 and -14.9 dB here.
        let spec = soundcraft_dsp::spectrum::magnitude_db(&out[4800..], 8192);
        let per_hz = SR / 8192.0;
        let mean = |lo: f32, hi: f32| {
            let v = &spec[(lo / per_hz) as usize..=(hi / per_hz) as usize];
            v.iter().sum::<f32>() / v.len() as f32
        };
        let slope = mean(4000.0, 12000.0) - mean(50.0, 400.0);
        if wave == 4.0 {
            assert!(slope > -4.0, "{osc} white noise slope {slope} dB");
        } else {
            assert!(slope < -8.0, "{osc} pink noise slope {slope} dB");
        }
    }
}

#[test]
fn synth_event_offsets_are_sample_accurate() {
    let mut p = prepared("subtractive_synth");
    p.set_param("amp_attack", 0.5);
    p.note_on(300, 69, 127);
    let out = run(p.as_mut(), &[vec![0.0; 512]]);
    assert!(out[0][..300].iter().all(|&v| v == 0.0));
    assert!(out[0][300..].iter().any(|&v| v != 0.0));
}

#[test]
fn drum_kit_notes_sound_and_end() {
    for note in [36, 38, 39, 42, 46, 45, 47, 50, 49, 51] {
        let mut p = prepared("drum_synth");
        p.note_on(0, note, 120);
        let out = run(p.as_mut(), &[vec![0.0; 48_000 * 7]]);
        assert!(peak(&out[0][..4800]) > 0.01, "drum note {note} silent");
        assert!(peak(&out[0][48_000 * 6..]) < 1e-6, "drum note {note} rings forever");
    }
    let mut p = prepared("drum_synth");
    p.note_on(0, 99, 120);
    let out = run(p.as_mut(), &[vec![0.0; 4800]]);
    assert!(peak(&out[0]) == 0.0, "unmapped note should be silent");
}

#[test]
fn saturator_adds_harmonics_and_stays_bounded() {
    let mut p = prepared("saturator");
    p.set_param("drive", 30.0);
    let out = run(p.as_mut(), &[sine(1000.0, 1.0, 48_000)]);
    assert!(peak(&out[0]) <= 1.01);
    let spec = soundcraft_dsp::spectrum::magnitude_db(&out[0][8192..], 8192);
    let third = (3000.0 / (SR / 8192.0)) as usize;
    assert!(spec[third - 1..=third + 1].iter().cloned().fold(f32::MIN, f32::max) > -30.0);
}

/// Amplitude of the `freq` component of `x` (a whole number of cycles keeps it exact).
fn tone_level(x: &[f32], freq: f32) -> f32 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, v) in x.iter().enumerate() {
        let w = f64::from(TAU * freq / SR) * i as f64;
        re += f64::from(*v) * w.cos();
        im += f64::from(*v) * w.sin();
    }
    (2.0 * (re * re + im * im).sqrt() / x.len() as f64) as f32
}

/// A Subharmonic with only the wet path and wide filters, so a band's octave reaches the output.
fn subharmonic_wet() -> Box<dyn Plugin> {
    let mut p = prepared("subharmonic");
    p.set_param("mix", 100.0);
    p.set_param("hp_freq", 5.0);
    p.set_param("lp_freq", 1000.0);
    p
}

#[test]
fn subharmonic_adds_the_octave_below_each_range_band() {
    for (range, lower, upper) in [(0.0, 120.0, 180.0), (1.0, 80.0, 120.0), (2.0, 60.0, 90.0), (3.0, 40.0, 60.0)] {
        for (band, freq) in [("lower", lower), ("upper", upper)] {
            let mut p = subharmonic_wet();
            p.set_param("range", range);
            p.set_param("lower_gain", if band == "lower" { 0.0 } else { -120.0 });
            p.set_param("upper_gain", if band == "upper" { 0.0 } else { -120.0 });
            let out = run(p.as_mut(), &[sine(freq, 0.5, 96_000)]);
            // One second after the filters settle: a whole number of cycles of both tones.
            let tail = &out[0][48_000..];
            let sub = tone_level(tail, freq / 2.0);
            assert!(sub > 0.2, "range {range} {band} band: {sub} at {} Hz", freq / 2.0);
            assert!(sub > 4.0 * tone_level(tail, freq), "range {range} {band} band keeps its input tone");
        }
    }
}

#[test]
fn subharmonic_mix_keeps_one_path_at_full_level() {
    // A 1 kHz tone is far above every band, so the output is the dry path alone.
    for (mix, dry) in [(0.0, 1.0), (25.0, 1.0), (50.0, 1.0), (75.0, 0.5), (100.0, 0.0)] {
        let mut p = prepared("subharmonic");
        p.set_param("mix", mix);
        let out = run(p.as_mut(), &[sine(1000.0, 0.5, 48_000)]);
        let level = tone_level(&out[0][24_000..], 1000.0);
        assert!((level - 0.5 * dry).abs() < 0.01, "mix {mix}: dry level {level}");
    }
    // The wet path is at full level from 50 % up and at half level at 25 %.
    let wet = |mix: f32| {
        let mut p = prepared("subharmonic");
        p.set_param("mix", mix);
        p.set_param("wet_solo", 1.0);
        let out = run(p.as_mut(), &[sine(60.0, 0.5, 96_000)]);
        tone_level(&out[0][48_000..], 30.0)
    };
    let full = wet(50.0);
    assert!(full > 0.1, "wet level {full}");
    assert!((wet(100.0) - full).abs() < 0.01 * full);
    assert!((wet(25.0) - 0.5 * full).abs() < 0.01 * full);
}

#[test]
fn subharmonic_solo_plays_one_band_and_mutes_the_dry_signal() {
    let level = |solo: &str, gain: f32| {
        let mut p = prepared("subharmonic");
        p.set_param("lower_gain", gain);
        p.set_param(solo, 1.0);
        let x = sine(60.0, 0.5, 96_000).iter().zip(sine(1000.0, 0.5, 96_000)).map(|(a, b)| a + b).collect();
        let out = run(p.as_mut(), &[x]);
        let tail = &out[0][48_000..];
        (tone_level(tail, 30.0), tone_level(tail, 1000.0))
    };
    let (sub, dry) = level("lower_solo", 0.0);
    assert!(sub > 0.1 && dry < 0.01, "lower solo: sub {sub}, dry {dry}");
    // With the soloed band turned off nothing else plays, though the upper band is on.
    let (sub, dry) = level("lower_solo", -120.0);
    assert!(sub < 0.01 && dry < 0.01, "silent lower solo: sub {sub}, dry {dry}");
    let (sub, dry) = level("upper_solo", -120.0);
    assert!(sub > 0.05 && dry < 0.01, "upper solo: sub {sub}, dry {dry}");
}

#[test]
fn subharmonic_drive_keeps_every_character_bounded() {
    let driven = |character: usize, q: f32| {
        let mut p = subharmonic_wet();
        p.set_param("input", 18.0);
        p.set_param("lower_gain", 24.0);
        p.set_param("upper_gain", 24.0);
        p.set_param("drive", 18.0);
        p.set_param("character", character as f32);
        p.set_param("hp_q", q);
        p.set_param("lp_q", q);
        run(p.as_mut(), &[sine(60.0, 1.0, 48_000)])
    };
    for character in 0..6 {
        let out = driven(character, 0.707);
        let top = peak(&out[0][24_000..]);
        assert!(top > 0.5 && top < 1.5, "character {character}: peak {top}");
        // Q 5 filters after the saturator ring well above full scale, but never to infinity.
        let out = driven(character, 5.0);
        assert!(out[0].iter().all(|v| v.is_finite()), "character {character} at Q 5");
        assert!(peak(&out[0][24_000..]) > 0.5, "character {character} at Q 5 is silent");
    }
}

#[test]
fn lofi_quantizes() {
    let mut p = prepared("lofi");
    p.set_param("bits", 2.0);
    p.set_param("sample_rate", 48_000.0);
    let out = run(p.as_mut(), &[sine(100.0, 0.9, 4800)]);
    let mut levels: Vec<i32> = out[0].iter().map(|v| (v * 1000.0).round() as i32).collect();
    levels.sort();
    levels.dedup();
    assert!(levels.len() <= 5, "{levels:?}");
}

/// A plugin prepared at 48 kHz for `channels` channels with `params` set, then reset so the
/// smoothers start at the new values.
fn configured(id: &str, channels: usize, params: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create(id).unwrap();
    p.prepare(SR, BLOCK, channels);
    for &(param, v) in params {
        assert!(p.set_param(param, v), "{id}.{param}");
    }
    p.reset();
    p
}

fn ring_mod(params: &[(&str, f32)]) -> Box<dyn Plugin> {
    configured("ring_mod", 2, params)
}

/// Loudest bin within two bins of `hz` in an 8192-point spectrum.
fn band_db(spec: &[f32], hz: f32) -> f32 {
    let bin = (hz / (SR / 8192.0)).round() as usize;
    spec[bin - 2..=bin + 2].iter().cloned().fold(f32::MIN, f32::max)
}

fn zero_crossings(x: &[f32]) -> usize {
    x.windows(2).filter(|w| (w[0] < 0.0) != (w[1] < 0.0)).count()
}

#[test]
fn registry_ids_unique_and_creatable() {
    let mut ids = HashSet::new();
    for info in plugins() {
        assert!(ids.insert(info.id), "duplicate id {}", info.id);
        assert!(info.short_name.chars().count() <= 8, "{} short name too long", info.id);
        let p = create(info.id).unwrap_or_else(|| panic!("cannot create {}", info.id));
        assert_eq!(p.info().id, info.id);
        assert_eq!(plugin_info(info.id).unwrap().id, info.id);
    }
    assert!(create("nope").is_none());
    assert!(plugins().len() >= 25);
}

#[test]
fn ring_mod_makes_sum_and_difference_tones() {
    let mut p = ring_mod(&[("effect", 0.0), ("frequency", 300.0), ("mod_depth", 0.0), ("mix", 100.0)]);
    let out = run(p.as_mut(), &[sine(1000.0, 0.5, 48_000)]);
    let spec = soundcraft_dsp::spectrum::magnitude_db(&out[0][8192..], 8192);
    let (low, high, input) = (band_db(&spec, 700.0), band_db(&spec, 1300.0), band_db(&spec, 1000.0));
    // The two tones fall at different places between bins, so their bin peaks differ a little.
    assert!((low - high).abs() < 2.0, "700 Hz {low} dB, 1300 Hz {high} dB");
    assert!(low - input > 40.0, "the 1000 Hz input is left at {input} dB against {low} dB");
}

#[test]
fn ring_mod_frequency_mod_adds_sidebands() {
    let x = sine(1000.0, 0.5, 48_000);
    let dry = soundcraft_dsp::spectrum::magnitude_db(&x[8192..], 8192);
    assert!(band_db(&dry, 1000.0) - band_db(&dry, 1200.0) > 40.0);
    let mut p = ring_mod(&[("effect", 1.0), ("frequency", 200.0), ("mix", 100.0)]);
    let out = run(p.as_mut(), &[x]);
    let spec = soundcraft_dsp::spectrum::magnitude_db(&out[0][8192..], 8192);
    for hz in [800.0, 1200.0] {
        assert!(band_db(&spec, 1000.0) - band_db(&spec, hz) < 20.0, "no sideband at {hz} Hz");
    }
}

#[test]
fn ring_mod_resonators_ring_at_the_frequency_with_their_sign() {
    // 480 Hz at 48 kHz is a 100-sample period.
    for (effect, sign) in [(2.0, 1.0), (3.0, -1.0)] {
        let mut p = ring_mod(&[("effect", effect), ("frequency", 480.0), ("resonance", 90.0), ("mix", 100.0)]);
        let mut x = vec![0.0f32; 9600];
        x[0] = 1.0;
        let out = run(p.as_mut(), &[x]);
        let y = &out[0];
        assert!((y[0] - 0.1).abs() < 1e-4, "effect {effect}: direct {}", y[0]);
        assert!((y[100] - sign * 0.09).abs() < 1e-4, "effect {effect}: first echo {}", y[100]);
        assert!((y[200] - 0.081).abs() < 1e-4, "effect {effect}: second echo {}", y[200]);
        assert!(y[50].abs() < 1e-6 && y[150].abs() < 1e-6, "effect {effect}: sound between the echoes");
        let last = y.iter().rposition(|v| v.abs() > 0.1e-3).unwrap();
        assert!(last < p.tail_samples(), "effect {effect}: ringing at {last}, tail {}", p.tail_samples());
    }
}

#[test]
fn ring_mod_modulation_sources_move_the_frequency() {
    // A constant input through Ring gives the carrier itself.
    let dc = vec![1.0f32; 48_000];

    // The envelope of a full-scale input lifts 100 Hz by one octave at 50 % depth.
    let mut p = ring_mod(&[("effect", 0.0), ("frequency", 100.0), ("mod_source", 1.0), ("mod_depth", 50.0), ("mix", 100.0)]);
    let out = run(p.as_mut(), std::slice::from_ref(&dc));
    let n = zero_crossings(&out[0][24_000..]);
    assert!((195..=205).contains(&n), "envelope: {n} crossings in 0.5 s, 200 expected for 200 Hz");

    // A 1 Hz LFO raises the frequency for its first half cycle and lowers it for the second.
    let mut p = ring_mod(&[("effect", 0.0), ("frequency", 100.0), ("mod_source", 0.0), ("mod_rate", 1.0), ("mod_depth", 100.0), ("mix", 100.0)]);
    let out = run(p.as_mut(), std::slice::from_ref(&dc));
    let (up, down) = (zero_crossings(&out[0][..12_000]), zero_crossings(&out[0][24_000..36_000]));
    assert!(up > 3 * down, "LFO: {up} crossings rising, {down} falling");

    // Sample and hold at 4 Hz keeps one frequency for each 12,000-sample step.
    let mut p = ring_mod(&[("effect", 0.0), ("frequency", 100.0), ("mod_source", 2.0), ("mod_rate", 4.0), ("mod_depth", 100.0), ("mix", 100.0)]);
    let out = run(p.as_mut(), std::slice::from_ref(&dc));
    let mut steps = Vec::new();
    for s in out[0].chunks(12_000) {
        let (a, b) = (zero_crossings(&s[..6000]), zero_crossings(&s[6000..]));
        assert!(a.abs_diff(b) <= 2, "sample and hold changed within a step: {a} then {b}");
        steps.push(a);
    }
    steps.sort_unstable();
    steps.dedup_by(|a, b| a.abs_diff(*b) <= 2);
    assert!(steps.len() >= 3, "sample and hold steps: {steps:?}");
}

#[test]
fn body_resonance_gives_notes_near_body_modes_a_two_stage_decay() {
    let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
    // Early (5-40 ms) over late (300-400 ms) level of a held sine note.
    let shape = |note: u8, body: f32| {
        let mut p = prepared("subtractive_synth");
        for (id, v) in
            [("osc1_wave", 2.0), ("osc_mix", 0.0), ("cutoff", 20_000.0), ("filter_env_amount", 0.0), ("amp_sustain", 100.0), ("body", body)]
        {
            p.set_param(id, v);
        }
        p.note_on(0, note, 110);
        let out = run(p.as_mut(), &[vec![0.0; 19_200]]);
        rms(&out[0][240..1920]) / rms(&out[0][14_400..19_200])
    };
    // A2 (110 Hz) sits near the 100 Hz air mode; E4 (330 Hz) is between modes.
    let (near, far) = (shape(45, 100.0), shape(64, 100.0));
    assert!(near > 1.5, "a fast first stage near a mode: {near}");
    assert!((far - 1.0).abs() < 0.05, "one stage between modes: {far}");
    // Off by default: no change from the plain synth.
    assert!((shape(45, 0.0) - 1.0).abs() < 0.05);
}

#[test]
fn a_restrike_near_a_body_mode_ramps_in_without_a_click() {
    let step = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0_f32, f32::max);
    for offset in (0..440).step_by(11) {
        let mut p = prepared("subtractive_synth");
        for (id, v) in
            [("osc1_wave", 2.0), ("osc_mix", 0.0), ("cutoff", 20_000.0), ("filter_env_amount", 0.0), ("amp_sustain", 100.0), ("body", 100.0)]
        {
            p.set_param(id, v);
        }
        // A2: near the 100 Hz air mode, so each strike adds the body stage.
        p.note_on(0, 45, 110);
        let before = run(p.as_mut(), &[vec![0.0; 24_000 + offset]]);
        p.note_off(0, 45);
        p.note_on(0, 45, 110);
        let after = run(p.as_mut(), &[vec![0.0; 4800]]);
        // Checked per offset: the re-strike's step must stay within that same
        // offset's own within-note maximum, not a pooled bound where one
        // offset's margin could hide another's excess.
        let steady = step(&after[0][..]);
        let worst = step(&[&before[0][23_900..], &after[0][..8]].concat());
        assert!(worst <= steady * 1.05, "offset {offset}: {worst} vs {steady}");
    }
}

#[test]
fn synth_retriggering_a_sounding_note_at_a_new_velocity_does_not_click() {
    // A pure sine at full sustain, fully velocity sensitive. The re-strike is
    // tried at every point of one 440 Hz cycle (about 109 samples), so it also
    // lands near a peak, where a level jump is largest.
    let step = |x: &[f32]| x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0_f32, f32::max);
    let mut worst = 0.0_f32;
    let mut steady = 0.0_f32;
    for offset in 0..110 {
        let mut p = prepared("subtractive_synth");
        for (id, v) in [
            ("osc1_wave", 2.0),
            ("osc_mix", 0.0),
            ("cutoff", 20_000.0),
            ("filter_env_amount", 0.0),
            ("resonance", 0.0),
            ("amp_sustain", 100.0),
            ("velocity", 100.0),
        ] {
            p.set_param(id, v);
        }
        p.note_on(0, 69, 127);
        let before = run(p.as_mut(), &[vec![0.0; 9600 + offset]]);
        // Re-strike the ringing string softly, as a strum's next stroke does:
        // the note-off and the new note-on land on the same sample.
        p.note_off(0, 69);
        p.note_on(0, 69, 20);
        let after = run(p.as_mut(), &[vec![0.0; 960]]);
        steady = steady.max(step(&before[0][4800..]));
        let joined = [&before[0][9000..], &after[0][..]].concat();
        worst = worst.max(step(&joined));
    }
    assert!(worst <= steady * 1.2, "velocity step: {worst} vs {steady}");
}

/// Amplitude of the whole-hertz tone `hz` in the one second of `x` that starts at `from`, sampled
/// at `sr` (a whole number of hertz). Every whole-hertz tone completes whole cycles in that
/// window, so the single-bin DFT measures each one exactly, without window leakage.
fn tone_amplitude(x: &[f32], sr: usize, from: usize, hz: f64) -> f64 {
    let w = std::f64::consts::TAU * hz / sr as f64;
    let (re, im) = x[from..from + sr].iter().enumerate().fold((0.0f64, 0.0f64), |(re, im), (n, &v)| {
        let (s, c) = (w * n as f64).sin_cos();
        (re + f64::from(v) * c, im - f64::from(v) * s)
    });
    2.0 / sr as f64 * re.hypot(im)
}

/// Asserts the levels of whole-hertz tones in the second second of `x` (the first lets the
/// filters settle): each `(hz, amplitude)` within 0.001 dB, and each of `absent` at least
/// 100 dB below `reference`.
fn assert_tones(x: &[f32], sr: usize, tones: &[(f64, f64)], absent: &[f64], reference: f64, what: &str) {
    assert_tones_below(x, sr, tones, absent, reference, -100.0, what);
}

/// [`assert_tones`] with the level `absent` tones must stay under, in dB relative to `reference`.
fn assert_tones_below(x: &[f32], sr: usize, tones: &[(f64, f64)], absent: &[f64], reference: f64, limit_db: f64, what: &str) {
    for &(hz, want) in tones {
        let got = tone_amplitude(x, sr, sr, hz);
        let err_db = 20.0 * (got / want).log10();
        assert!(err_db.abs() < 0.001, "{what}: {hz} Hz at {got}, want {want} ({err_db:+.5} dB)");
    }
    for &hz in absent {
        let rel = 20.0 * (tone_amplitude(x, sr, sr, hz) / reference).log10();
        assert!(rel < limit_db, "{what}: {hz} Hz only {rel:.1} dB down, limit {limit_db} dB");
    }
}

/// A 0.5-amplitude sine at `hz` and `sr`, with the phase computed in `f64` so that rounding of
/// a large `f32` phase does not add jitter sidebands to the measurements.
fn pure_sine(hz: f64, sr: usize, len: usize) -> Vec<f32> {
    (0..len).map(|i| (0.5 * (std::f64::consts::TAU * hz * i as f64 / sr as f64).sin()) as f32).collect()
}

fn freq_shifter(channels: usize, params: &[(&str, f32)]) -> Box<dyn Plugin> {
    configured("freq_shifter", channels, params)
}

const FS_SR: usize = SR as usize;

#[test]
fn freq_shifter_moves_a_tone_up_or_down_by_the_frequency() {
    let x = pure_sine(1000.0, FS_SR, 2 * FS_SR);
    let mut up = freq_shifter(1, &[("frequency", 200.0), ("mode", 0.0)]);
    let out = run(up.as_mut(), std::slice::from_ref(&x));
    assert_tones(&out[0], FS_SR, &[(1200.0, 0.5)], &[800.0, 1000.0, 1400.0], 0.5, "up 200 Hz");

    let mut down = freq_shifter(1, &[("frequency", 200.0), ("mode", 1.0)]);
    let out = run(down.as_mut(), std::slice::from_ref(&x));
    assert_tones(&out[0], FS_SR, &[(800.0, 0.5)], &[600.0, 1000.0, 1200.0], 0.5, "down 200 Hz");

    // A component pushed below 0 Hz comes back mirrored: 200 Hz down by 300 Hz is 100 Hz.
    let low = pure_sine(200.0, FS_SR, 2 * FS_SR);
    let mut p = freq_shifter(1, &[("frequency", 300.0), ("mode", 1.0)]);
    let out = run(p.as_mut(), &[low]);
    assert_tones(&out[0], FS_SR, &[(100.0, 0.5)], &[200.0, 500.0], 0.5, "down past 0 Hz");
}

#[test]
fn freq_shifter_up_and_down_and_stereo_modes() {
    let x = pure_sine(1000.0, FS_SR, 2 * FS_SR);
    // Up & Down: both sidebands at half level, nothing left at the input frequency.
    let mut p = freq_shifter(2, &[("frequency", 150.0), ("mode", 2.0)]);
    let out = run(p.as_mut(), &[x.clone(), x.clone()]);
    for c in &out {
        assert_tones(c, FS_SR, &[(850.0, 0.25), (1150.0, 0.25)], &[1000.0], 0.25, "up & down");
    }

    // Stereo: the left channel goes down and the right channel up.
    let mut p = freq_shifter(2, &[("frequency", 150.0), ("mode", 3.0)]);
    let out = run(p.as_mut(), &[x.clone(), x.clone()]);
    assert_tones(&out[0], FS_SR, &[(850.0, 0.5)], &[1000.0, 1150.0], 0.5, "stereo left");
    assert_tones(&out[1], FS_SR, &[(1150.0, 0.5)], &[850.0, 1000.0], 0.5, "stereo right");

    // A mono insert has no sides, so Stereo plays both sidebands, like Up & Down.
    let mut p = freq_shifter(1, &[("frequency", 150.0), ("mode", 3.0)]);
    let out = run(p.as_mut(), std::slice::from_ref(&x));
    assert_tones(&out[0], FS_SR, &[(850.0, 0.25), (1150.0, 0.25)], &[1000.0], 0.25, "stereo on mono");
}

#[test]
fn freq_shifter_feedback_adds_one_more_shift_per_pass() {
    // Each pass through the loop shifts again and scales by the feedback: 1.2, 1.4, 1.6 and 1.8 kHz
    // at 1/2, 1/4, 1/8 and 1/16.
    let x = pure_sine(1000.0, FS_SR, 2 * FS_SR);
    let mut p = freq_shifter(1, &[("frequency", 200.0), ("feedback", 50.0)]);
    let out = run(p.as_mut(), &[x]);
    let trail = [(1200.0, 0.5), (1400.0, 0.25), (1600.0, 0.125), (1800.0, 0.0625)];
    assert_tones(&out[0], FS_SR, &trail, &[800.0, 1000.0], 0.5, "feedback 50 %");
    // Feedback stops at 70 %, the most the loop is proven stable with.
    assert!(p.set_param("feedback", 100.0));
    assert_eq!(p.param("feedback"), Some(70.0));
}

#[test]
fn freq_shifter_mix_blends_the_dry_input() {
    let x = pure_sine(1000.0, FS_SR, 2 * FS_SR);
    let mut p = freq_shifter(1, &[("frequency", 200.0), ("mix", 50.0)]);
    let out = run(p.as_mut(), &[x]);
    assert_tones(&out[0], FS_SR, &[(1000.0, 0.25), (1200.0, 0.25)], &[800.0], 0.25, "mix 50 %");
}

#[test]
fn freq_shifter_is_accurate_near_both_band_edges() {
    // 44.1 kHz: a 40 Hz tone up by 10 Hz, and a 20 kHz tone down by 1 kHz.
    let sr = 44_100usize;
    for (from, by, mode, to, image) in [(40.0f32, 10.0f32, 0.0f32, 50.0, 30.0), (20_000.0, 1_000.0, 1.0, 19_000.0, 21_000.0)] {
        let mut p = create("freq_shifter").unwrap();
        p.prepare(sr as f32, BLOCK, 1);
        p.set_param("frequency", by);
        p.set_param("mode", mode);
        p.reset();
        let x = pure_sine(f64::from(from), sr, 2 * sr);
        let out = run(p.as_mut(), &[x]);
        assert_tones(&out[0], sr, &[(to, 0.5)], &[image, f64::from(from)], 0.5, &format!("{from} Hz by {by} Hz"));
    }
}

#[test]
fn freq_shifter_output_does_not_depend_on_the_block_size_and_reset_restarts_it() {
    let x = pure_sine(440.0, FS_SR, 6000);
    let params = [("frequency", 37.0), ("mode", 3.0), ("feedback", 60.0), ("mix", 80.0)];
    let mut p = freq_shifter(2, &params);
    let whole = run(p.as_mut(), &[x.clone(), x.clone()]);
    let mut one = freq_shifter(2, &params);
    let mut by_sample = vec![Vec::new(), Vec::new()];
    for &v in &x {
        let mut buf = vec![vec![v], vec![v]];
        one.process(&mut buf, 1);
        by_sample[0].push(buf[0][0]);
        by_sample[1].push(buf[1][0]);
    }
    assert_eq!(whole, by_sample);
    p.reset();
    assert_eq!(run(p.as_mut(), &[x.clone(), x]), whole);
}

#[test]
fn freq_shifter_tail_covers_the_ringing() {
    for feedback in [0.0, 70.0] {
        let mut p = freq_shifter(1, &[("frequency", 5.0), ("feedback", feedback)]);
        let mut x = vec![0.0f32; 4 * FS_SR];
        x[0] = 1.0;
        let out = run(p.as_mut(), &[x]);
        let last = out[0].iter().rposition(|v| v.abs() > 1e-4).unwrap();
        assert!(last < p.tail_samples(), "feedback {feedback}: ringing at {last}, tail {}", p.tail_samples());
    }
}

/// A plugin prepared at `sr` for `channels` channels with `params` set, then reset.
fn freq_shifter_at(sr: usize, channels: usize, params: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create("freq_shifter").unwrap();
    p.prepare(sr as f32, BLOCK, channels);
    for &(param, v) in params {
        assert!(p.set_param(param, v), "freq_shifter.{param}");
    }
    p.reset();
    p
}

#[test]
fn freq_shifter_rejects_the_image_at_every_common_rate() {
    // A 1 kHz tone shifted up and down by 200 Hz: the shifted tone at full level within 0.001 dB,
    // and the other sideband and the input at least 100 dB down up to 96 kHz and 95 dB at 192 kHz
    // (the 20 Hz band edge is a smaller fraction of a higher rate).
    for (sr, limit) in [(22_050, -100.0), (44_100, -100.0), (48_000, -100.0), (88_200, -100.0), (96_000, -100.0), (192_000, -95.0)] {
        let x = pure_sine(1000.0, sr, 2 * sr);
        for (mode, to, image) in [(0.0, 1200.0, 800.0), (1.0, 800.0, 1200.0)] {
            let mut p = freq_shifter_at(sr, 1, &[("frequency", 200.0), ("mode", mode)]);
            let out = run(p.as_mut(), std::slice::from_ref(&x));
            assert_tones_below(&out[0], sr, &[(to, 0.5)], &[image, 1000.0], 0.5, limit, &format!("{sr} Hz, mode {mode}"));
        }
    }
}

#[test]
fn freq_shifter_processes_every_channel_of_a_multichannel_insert() {
    // A 5.1-wide insert: Up shifts all six channels. Stereo needs a known left and right, which only
    // a two-channel insert has, so on six channels it plays both sidebands everywhere.
    let x = pure_sine(1000.0, FS_SR, 2 * FS_SR);
    let input = vec![x; 6];
    let mut p = freq_shifter(6, &[("frequency", 150.0), ("mode", 0.0)]);
    for (c, out) in run(p.as_mut(), &input).iter().enumerate() {
        assert_tones(out, FS_SR, &[(1150.0, 0.5)], &[850.0, 1000.0], 0.5, &format!("up, channel {c}"));
    }
    let mut p = freq_shifter(6, &[("frequency", 150.0), ("mode", 3.0)]);
    for (c, out) in run(p.as_mut(), &input).iter().enumerate() {
        assert_tones(out, FS_SR, &[(850.0, 0.25), (1150.0, 0.25)], &[1000.0], 0.25, &format!("stereo, channel {c}"));
    }
}

/// The largest change between two neighbouring samples of `x`.
fn max_step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn freq_shifter_parameter_changes_do_not_click() {
    // Each change lands mid-block on a running 1 kHz sine, a quarter of a 200 Hz carrier cycle
    // after a whole one, where its sine is at its peak and an instant sideband switch would jump
    // the furthest. Across the change, no step between two samples may be more than 5 % larger
    // than the largest step of the settled output before or after it.
    const AT: usize = 24_060;
    let x = sine(1000.0, 0.5, 48_000);
    let changes =
        [("mode", 0.0, 1.0), ("mode", 1.0, 3.0), ("mode", 3.0, 2.0), ("frequency", 200.0, 4000.0), ("mix", 100.0, 0.0), ("feedback", 0.0, 70.0)];
    for (id, from, to) in changes {
        let mut p = freq_shifter(2, &[("frequency", 200.0), (id, from)]);
        let before = run(p.as_mut(), &[x[..AT].to_vec(), x[..AT].to_vec()]);
        assert!(p.set_param(id, to));
        let after = run(p.as_mut(), &[x[AT..].to_vec(), x[AT..].to_vec()]);
        for c in 0..2 {
            let limit = 1.05 * max_step(&before[c][12_000..]).max(max_step(&after[c][12_000..]));
            let across: Vec<f32> = before[c][12_000..].iter().chain(&after[c][..12_000]).copied().collect();
            let step = max_step(&across);
            assert!(step <= limit, "{id} {from} -> {to}, channel {c}: step {step}, limit {limit}");
        }
    }
}

#[test]
fn channel_strip_sections_switch_without_a_click() {
    // A cycle of the tone is 240 samples. A segment of half a cycle more than a whole number of
    // them, on a tone that starts a quarter cycle in, puts every switch, off as well as on, on a peak.
    const AT: usize = 24_120;
    let x = sine(200.0, 0.5, 4 * AT + 60)[60..].to_vec();
    // Settings under which each section changes the level a lot, or the EQ the phase too.
    let set = [
        ("gate_threshold", 0.0),
        ("gate_range", 30.0),
        ("comp_threshold", -40.0),
        ("comp_ratio", 10.0),
        ("comp_attack", 1.0),
        ("comp_makeup", 12.0),
        ("low_gain", 12.0),
        ("low_freq", 300.0),
        ("eq_on", 0.0),
    ];
    for section in ["gate_on", "comp_on", "eq_on"] {
        let mut p = prepared("channel_strip");
        for (id, v) in set {
            p.set_param(id, v);
        }
        p.reset();
        let mut out: Vec<f32> = Vec::new();
        // On, off, and on again, so that a section also comes back with old sound in it.
        for (on, x) in [0.0, 1.0, 0.0, 1.0].into_iter().zip(x.chunks(AT)) {
            p.set_param(section, on);
            out.extend(&run(p.as_mut(), &[x.to_vec(), x.to_vec()])[0]);
        }
        let settled = max_step(&out[12_000..AT]).max(max_step(&out[AT + 12_000..2 * AT]));
        for switch in 1..4 {
            let seam = switch * AT;
            let step = max_step(&out[seam - 1..seam + 2_000]);
            assert!(step <= 1.6 * settled, "{section}, switch {switch}: step {step}, settled {settled}");
        }
    }
}

#[test]
fn channel_strip_compressor_comes_back_no_louder_than_without_it() {
    let mut p = prepared("channel_strip");
    for (id, v) in [("comp_threshold", -30.0), ("comp_ratio", 4.0), ("comp_makeup", 12.0)] {
        p.set_param(id, v);
    }
    p.reset();
    let x = sine(1000.0, 0.5, 24_000);
    let mut play = |on: f32| {
        p.set_param("comp_on", on);
        peak(&run(p.as_mut(), &[x.clone(), x.clone()])[0])
    };
    play(1.0);
    let (without, back) = (play(0.0), play(1.0));
    assert!(back < 1.01 * without, "back on it reaches {back}, without the compressor the tone is at {without}");
}

#[test]
fn channel_strip_compressor_comes_back_the_same_at_every_block_size() {
    // The tone ends with the fade out of the compressor, in the middle of a long block.
    let mut x = sine(1000.0, 0.5, 12_288 + 480);
    x.resize(16_384, 0.0);
    x.extend(sine(1000.0, 0.5, 4096));
    let play = |block: usize| {
        let mut p = create("channel_strip").unwrap();
        p.prepare(SR, 2048, 1);
        for (id, v) in [("comp_on", 1.0), ("comp_threshold", -40.0), ("comp_release", 5.0), ("comp_makeup", 12.0)] {
            p.set_param(id, v);
        }
        p.reset();
        let mut out = Vec::new();
        for (n, x) in x.chunks(block).enumerate() {
            p.set_param("comp_on", if (12_288..16_384).contains(&(n * block)) { 0.0 } else { 1.0 });
            let mut io = vec![x.to_vec()];
            p.process(&mut io, x.len());
            out.append(&mut io[0]);
        }
        out
    };
    let long = play(2048);
    // With blocks of one sample, rounding brings the fade to silence before its last sample.
    for block in [1, 32] {
        let off = play(block).iter().zip(&long).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(off < 1e-4, "blocks of {block} and 2048 samples differ by {off}");
    }
}

/// The gain reduction a Channel Strip with these settings ends at after two seconds of `x` cycling.
fn strip_reduction(set: &[(&str, f32)], cycle: &[f32]) -> f32 {
    let mut p = prepared("channel_strip");
    for (id, v) in set {
        assert!(p.set_param(id, *v), "{id}");
    }
    p.reset();
    let x: Vec<f32> = cycle.iter().copied().cycle().take(2 * SR as usize).collect();
    run(p.as_mut(), &[x.clone(), x]);
    p.gain_reduction_db()
}

#[test]
fn the_channel_strips_compressor_hears_the_eq() {
    let comp = [("comp_on", 1.0), ("comp_threshold", -30.0), ("comp_ratio", 2.0)];
    let tone = sine(1000.0, 0.1, 48);
    let boosted = strip_reduction(&[&comp[..], &[("mid_gain", 12.0)]].concat(), &tone);
    let more = boosted - strip_reduction(&comp, &tone);
    assert!((more - 6.0).abs() < 0.3, "12 dB more at 2:1 is 6 dB more reduction, not {more}");
}

#[test]
fn the_channel_strips_gate_and_compressor_hear_the_same_sound_and_add_up() {
    // The gate closes by its range, 10 dB, which would leave the compressor less to do if it came after it.
    let gate = [("gate_on", 1.0), ("gate_threshold", 0.0), ("gate_range", 10.0)];
    let comp = [("comp_on", 1.0), ("comp_threshold", -40.0), ("comp_ratio", 4.0)];
    let tone = sine(1000.0, 0.25, 48);
    let both = strip_reduction(&[gate, comp].concat(), &tone);
    let sum = strip_reduction(&gate, &tone) + strip_reduction(&comp, &tone);
    assert!(sum > 20.0 && (both - sum).abs() < 0.1, "together {both} dB, one by one {sum} dB");
}

#[test]
fn the_channel_strips_compressor_goes_by_the_average_level_whatever_its_attack() {
    let at = |attack: f32, cycle: &[f32]| {
        strip_reduction(&[("comp_on", 1.0), ("comp_threshold", -40.0), ("comp_ratio", 10.0), ("comp_attack", attack), ("comp_release", 5.0)], cycle)
    };
    let tone = sine(1000.0, 0.5, 48);
    let square: Vec<f32> = tone.iter().map(|x| if *x < 0.0 { -0.5 } else { 0.5 }).collect();
    assert!(at(10.0, &square) > at(10.0, &tone) + 3.0, "a square wave is louder than a tone with its peak");
    assert!((at(300.0, &tone) - at(10.0, &tone)).abs() < 0.5, "a slow attack gets there too");
}

#[test]
fn a_new_channel_strip_in_the_middle_of_a_sound_does_not_click() {
    // The mixer prepares a plugin and then gives it its stored settings, so an insert that comes back
    // while the session plays starts this way.
    let mut p = prepared("channel_strip");
    p.set_param("high_gain", 12.0);
    let x = sine(200.0, 0.5, 4860)[60..].to_vec();
    let out = &run(p.as_mut(), &[x.clone(), x])[0];
    assert!((out[0] - 0.5).abs() < 0.05, "it starts at {}, the tone is at 0.5", out[0]);
    assert!(max_step(out) < 0.05, "{}", max_step(out));
}

#[test]
fn a_channel_strip_section_switched_during_a_bypass_is_as_set_when_the_strip_comes_back() {
    let set = [("gate_threshold", 0.0), ("comp_threshold", -40.0), ("comp_ratio", 10.0), ("high_gain", 12.0), ("eq_on", 0.0)];
    let x = sine(200.0, 0.5, 24_060)[60..].to_vec();
    // The bypass comes long after the last switch, or in the middle of the fade out it started.
    for into_fade in [0, 100] {
        for section in ["gate_on", "comp_on", "eq_on"] {
            let mut p = prepared("channel_strip");
            for (id, v) in set {
                p.set_param(id, v);
            }
            p.set_param(section, 1.0);
            run(p.as_mut(), &[x.clone(), x.clone()]);
            p.set_param(section, 0.0);
            if into_fade > 0 {
                run(p.as_mut(), &[x[..into_fade].to_vec(), x[..into_fade].to_vec()]);
            }
            // The mixer calls `resume` before the first block after a bypass.
            p.resume();
            let back = run(p.as_mut(), &[x.clone(), x.clone()]);
            assert!(back[0] == x, "{section}, {into_fade} samples into its fade: the strip is all off, and the sound is not as it went in");
        }
    }
}

/// Switching how a plugin plays while a tone runs through it gives no jump: the sound never moves much
/// faster than it does with either setting left alone.
#[test]
fn switches_do_not_click() {
    let tone = sine(100.0, 0.5, 24_000);
    let steepest = |x: &[f32]| x.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let play = |id: &str, set: &[(&str, f32)], switch: Option<(&str, f32)>, at: usize| {
        let mut p = create(id).unwrap();
        p.prepare(SR, 64, 2);
        for (param, value) in set {
            p.set_param(param, *value);
        }
        p.reset();
        let mut out = Vec::new();
        for (i, block) in tone.chunks(64).enumerate() {
            if let Some((param, value)) = switch.filter(|_| i == at) {
                p.set_param(param, value);
            }
            let mut io = vec![block.to_vec(); 2];
            p.process(&mut io, block.len());
            // Chorus spread moves only the second channel.
            out.extend_from_slice(&io[1]);
        }
        out
    };
    let cases: [(&str, &[(&str, f32)], &str, [f32; 2]); 18] = [
        ("phaser", &[("mix", 100.0)], "stages", [0.0, 4.0]),
        ("ring_mod", &[("frequency", 30.0)], "effect", [0.0, 1.0]),
        ("ring_mod", &[("frequency", 200.0)], "effect", [0.0, 2.0]),
        ("ring_mod", &[("frequency", 200.0)], "effect", [2.0, 3.0]),
        ("rectifier", &[], "mode", [0.0, 1.0]),
        ("saturator", &[], "tone", [1000.0, 20_000.0]),
        ("chorus", &[("mix", 100.0), ("rate", 5.0), ("depth", 100.0)], "spread", [0.0, 100.0]),
        ("de_esser", &[("freq", 2000.0)], "listen", [0.0, 1.0]),
        ("de_esser", &[("freq", 2000.0), ("threshold", -60.0)], "hf_only", [0.0, 1.0]),
        ("expander_gate", &[], "lookahead", [0.0, 1.0]),
        ("expander_gate", &[("sc_lf_on", 1.0), ("sc_lf_freq", 200.0)], "sc_listen", [0.0, 1.0]),
        ("expander_gate", &[("sc_listen", 1.0), ("sc_lf_freq", 200.0)], "sc_lf_on", [0.0, 1.0]),
        ("expander_gate", &[("sc_listen", 1.0), ("sc_hf_on", 1.0), ("sc_hf_freq", 50.0)], "sc_hf_type", [0.0, 1.0]),
        ("compressor", &[("sc_hpf_on", 1.0), ("sc_hpf_freq", 200.0)], "sc_listen", [0.0, 1.0]),
        ("compressor", &[("sc_listen", 1.0), ("sc_hpf_freq", 200.0)], "sc_hpf_on", [0.0, 1.0]),
        ("compressor", &[("sc_listen", 1.0), ("sc_hpf_on", 1.0)], "sc_hpf_freq", [100.0, 200.0]),
        ("compressor", &[("sc_listen", 1.0), ("sc_hpf_on", 1.0), ("sc_hpf_freq", 200.0)], "sc_lf_type", [0.0, 1.0]),
        ("compressor", &[("sc_listen", 1.0), ("sc_hf_on", 1.0), ("sc_hf_freq", 50.0)], "sc_hf_type", [0.0, 1.0]),
    ];
    for (id, set, param, ends) in cases {
        for [before, after] in [ends, [ends[1], ends[0]]] {
            let alone = |value: f32| steepest(&play(id, &[set, &[(param, value)]].concat(), None, 0)[4_800..]);
            let limit = 1.5 * alone(before).max(alone(after));
            let start = play(id, &[set, &[(param, before)]].concat(), None, 0);
            let target = play(id, &[set, &[(param, after)]].concat(), None, 0);
            // The switch comes at several points of the tone's cycle.
            for at in 200..208 {
                let out = play(id, &[set, &[(param, before)]].concat(), Some((param, after)), at);
                // `f32::max` skips NaN, so the comparisons below need finite renders to mean anything.
                for (what, render) in [("switched", &out), ("old", &start), ("new", &target)] {
                    assert!(
                        render.iter().all(|s| s.is_finite()),
                        "{id}: {param} from {before} to {after} has non-finite samples in the {what} render"
                    );
                }
                let step = steepest(&out[4_800..]);
                assert!(step <= limit, "{id}: {param} from {before} to {after} steps by {step}, {limit} is smooth");
                // The new setting does take over: the end of the render is the one of the setting alone.
                let gap = |x: &[f32], y: &[f32]| x.iter().zip(y).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
                let end = out.len() - 2_400..;
                let (to_new, apart) = (gap(&out[end.clone()], &target[end.clone()]), gap(&start[end.clone()], &target[end]));
                assert!(to_new < 0.1 * apart, "{id}: {param} from {before} to {after} ends {to_new} from the new setting, {apart} from the old");
            }
        }
    }
}

/// The two modes of the Rectifier have different offsets: switching leaves no slow bump of it.
#[test]
fn a_rectifier_switch_does_not_thump() {
    let mut p = create("rectifier").unwrap();
    p.prepare(SR, 64, 1);
    p.set_param("mode", 0.0);
    p.reset();
    // What is left below about 60 Hz.
    let k = 1.0 - (-TAU * 60.0 / SR).exp();
    let (mut a, mut b, mut bump) = (0.0f32, 0.0f32, 0.0f32);
    for (i, block) in sine(1000.0, 0.5, 96_000).chunks(64).enumerate() {
        if i == 750 {
            p.set_param("mode", 1.0);
        }
        let mut io = vec![block.to_vec()];
        p.process(&mut io, block.len());
        for x in &io[0] {
            // `f32::max` skips NaN, so the bump below needs finite samples to mean anything.
            assert!(x.is_finite(), "non-finite sample in block {i}");
            a += (x - a) * k;
            b += (a - b) * k;
            bump = if i < 700 { 0.0 } else { bump.max(b.abs()) };
        }
    }
    assert!(bump < 0.005, "the switch thumps by {bump}");
}

/// A second switch soon after the first leaves no step a delay later: the effect it brings in starts
/// on the input and not on the edge where the one before it stopped feeding back.
#[test]
fn a_quick_second_ring_switch_does_not_click_a_delay_later() {
    let mut p = create("ring_mod").unwrap();
    p.prepare(SR, 64, 1);
    for (param, value) in [("effect", 2.0), ("frequency", 20.0), ("resonance", 50.0), ("mod_depth", 0.0), ("mix", 100.0)] {
        p.set_param(param, value);
    }
    p.reset();
    let mut out = Vec::new();
    // 20 Hz is a 50 ms delay: switch away, and back 20 ms after the first fade has ended.
    for i in 0..300 {
        if i == 100 {
            p.set_param("effect", 3.0);
        } else if i == 115 {
            p.set_param("effect", 2.0);
        }
        let mut io = vec![vec![0.5f32; 64]];
        p.process(&mut io, 64);
        out.extend_from_slice(&io[0]);
    }
    // Everything after the second fade, which ends about 20 ms after the switch back.
    let settled = &out[115 * 64 + 2_400..];
    // `f32::max` skips NaN, so the step below needs finite samples to mean anything.
    assert!(out.iter().all(|s| s.is_finite()), "the switches give non-finite samples");
    let step = settled.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    assert!(step < 1e-3, "steps by {step} after the switches");
}

/// The tail covers the effect a switch is still fading out.
#[test]
fn ring_mod_tail_covers_a_switch_in_progress() {
    let mut p = create("ring_mod").unwrap();
    p.prepare(SR, 64, 1);
    p.set_param("effect", 2.0);
    p.reset();
    p.process(&mut [vec![0.5f32; 64]], 64);
    p.set_param("effect", 0.0);
    // The switch has not begun, and then it is running: either way the resonator is still to be heard.
    assert!(p.tail_samples() >= 480, "pending: {}", p.tail_samples());
    p.process(&mut [vec![0.0f32; 64]], 64);
    // 64 of the 480 samples of the fade have run.
    assert!(p.tail_samples() >= 480 - 64, "fading: {}", p.tail_samples());
    for _ in 0..8 {
        p.process(&mut [vec![0.0f32; 64]], 64);
    }
    assert_eq!(p.tail_samples(), 0);
}

/// A second change during a fade waits for the first fade and then fades on its own: the tail covers both.
#[test]
fn ring_mod_tail_covers_two_switches_in_a_row() {
    let mut p = create("ring_mod").unwrap();
    p.prepare(SR, 64, 1);
    p.set_param("effect", 2.0);
    p.reset();
    p.process(&mut [vec![0.5f32; 64]], 64);
    p.set_param("effect", 3.0);
    p.process(&mut [vec![0.0f32; 64]], 64);
    p.set_param("effect", 0.0);
    // What is left of the first fade (480 - 64), and the whole second one.
    let tail = p.tail_samples();
    assert!(tail >= 480 - 64 + 480, "two switches: {tail}");
    let mut left = tail;
    while left > 0 {
        p.process(&mut [vec![0.0f32; 64]], 64);
        left = p.tail_samples();
    }
    assert_eq!(p.tail_samples(), 0);
}

/// At a high sample rate the rounding of a fade's steps adds up: the tail still covers all of it.
#[test]
fn ring_mod_tail_covers_a_fade_at_a_high_sample_rate() {
    let mut p = create("ring_mod").unwrap();
    p.prepare(1_492_000.0, 64, 1);
    p.set_param("effect", 2.0);
    p.reset();
    p.process(&mut [vec![0.5f32; 64]], 64);
    p.set_param("effect", 0.0);
    let tail = p.tail_samples();
    let mut left = tail;
    while left > 0 {
        let n = left.min(64);
        p.process(&mut [vec![0.0f32; n]], n);
        left -= n;
    }
    assert_eq!(p.tail_samples(), 0, "the fade outlasts the tail of {tail}");
}
