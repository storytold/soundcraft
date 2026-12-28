use super::*;
use std::f64::consts::TAU;

const RATE: u32 = 48_000;

fn made(set: &[(&str, f32)], channels: usize) -> Valvra {
    let mut v = Valvra::new();
    set.iter().for_each(|(id, x)| assert!(v.set_param(id, *x), "{id}"));
    v.set_offline(true);
    v.prepare(RATE as f32, 512, channels);
    v
}

fn sine(i: usize, hz: f64, level: f64) -> f32 {
    (level * (TAU * hz * i as f64 / f64::from(RATE)).sin()) as f32
}

/// `seconds` of a sine through it, in blocks; the last second.
fn played(v: &mut Valvra, hz: f64, level: f64, seconds: usize) -> Vec<f64> {
    let mut out = Vec::new();
    for b in 0..seconds * RATE as usize / 480 {
        let mut io = vec![(0..480).map(|i| sine(b * 480 + i, hz, level)).collect::<Vec<_>>()];
        v.process(&mut io, 480);
        out.extend(io[0].iter().map(|x| f64::from(*x)));
    }
    out.split_off(out.len() - RATE as usize)
}

/// How loud `hz` is in a second of sound.
fn part(x: &[f64], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let a = TAU * hz * i as f64 / f64::from(RATE);
        c += v * a.cos();
        s += v * a.sin();
    }
    2.0 * c.hypot(s) / x.len() as f64
}

/// The harmonics 2 to 5 beside the first, in per cent.
fn distortion(set: &[(&str, f32)]) -> f64 {
    let x = played(&mut made(set, 1), 220.0, 0.126, 2);
    assert!(x.iter().all(|v| v.is_finite()));
    let first = part(&x, 220.0);
    assert!(first > 1e-3, "{set:?} is silent: {first}");
    100.0 * (2..=5).map(|n| part(&x, 220.0 * f64::from(n)).powi(2)).sum::<f64>().sqrt() / first
}

#[test]
fn every_mode_plays_and_the_drive_adds_harmonics() {
    for (mode, name) in MODES.iter().enumerate() {
        let at = |drive: f32| distortion(&[("mode", mode as f32), ("drive", drive)]);
        let (low, high) = (at(0.3), at(2.5));
        println!("{}: {low:.3} % at 0.3, {high:.3} % at 2.5", name);
        assert!(high > 0.1 && (mode == 2 || high > low * 1.2), "{}: {low} to {high}", name);
    }
}

#[test]
fn the_dry_sound_is_held_back_as_much_as_it_says() {
    for (quality, engine, limiter) in [(0, 0, 0), (1, 0, 0), (2, 3, 0), (3, 0, 0)] {
        let set =
            [("mix", 0.0), ("realism", 0.0), ("match", 0.0), ("quality", quality as f32), ("engine", engine as f32), ("limiter", limiter as f32)];
        let mut v = made(&set, 2);
        let late = v.latency();
        assert_eq!(late == 0, quality == 0, "a preamp at the session's rate adds no delay");
        let given: Vec<f32> = (0..2048).map(|i| sine(i, 997.0, 0.5)).collect();
        let mut io = vec![given.clone(), given.clone()];
        v.process(&mut io, 2048);
        for ch in &io {
            for (i, y) in ch.iter().enumerate().skip(late) {
                assert!((y - given[i - late]).abs() < 1e-6, "sample {i} at quality {quality}");
            }
        }
    }
    assert!(made(&[("limiter", 2.0)], 2).latency() > 0);
}

#[test]
fn a_change_of_circuit_while_it_plays_makes_no_click() {
    let mut v = made(&[], 2);
    let mut last = 0.0f32;
    let mut step = 0.0f32;
    for b in 0..300 {
        match b {
            60 => assert!(v.set_param("mode", 2.0)),
            120 => assert!(v.set_param("tube1", 4.0) && v.set_param("drive1", 6.0)),
            180 => assert!(v.set_param("quality", 2.0)),
            240 => assert!(v.set_param("engine", 1.0) && v.set_param("routing", 1.0)),
            _ => {}
        }
        let block: Vec<f32> = (0..480).map(|i| sine(b * 480 + i, 110.0, 0.1)).collect();
        let mut io = vec![block.clone(), block];
        v.process(&mut io, 480);
        for y in &io[0] {
            assert!(y.is_finite() && y.abs() < 1.0, "{y} in block {b}");
            if b > 10 {
                step = step.max((y - last).abs());
            }
            last = *y;
        }
    }
    assert!(step < 0.2, "a jump of {step}");
}

#[test]
fn a_render_starts_with_the_circuit_it_is_set_to() {
    let play = |v: &mut Valvra| {
        let mut io = vec![(0..480).map(|i| sine(i, 220.0, 0.1)).collect::<Vec<_>>()];
        v.process(&mut io, 480);
        io.remove(0)
    };
    let mut late = made(&[], 1);
    assert!(late.set_param("mode", 1.0) && late.set_param("quality", 1.0));
    assert_eq!(play(&mut late), play(&mut made(&[("mode", 1.0), ("quality", 1.0)], 1)));
}

#[test]
fn bad_sounds_do_not_stay_in_it() {
    let mut v = made(&[], 2);
    let mut io = vec![vec![f32::NAN; 480], vec![f32::INFINITY; 480]];
    v.process(&mut io, 480);
    let mut io = vec![vec![1e9; 480], vec![-1e9; 480]];
    v.process(&mut io, 480);
    let x = played(&mut v, 220.0, 0.1, 2);
    assert!(x.iter().all(|y| y.is_finite()) && part(&x, 220.0) > 1e-3);
}

#[test]
fn the_window_reads_what_plays_on_its_track() {
    let mut v = Valvra::new();
    v.prepare(RATE as f32, 512, 1);
    v.set_track(909_090);
    played(&mut v, 220.0, 0.126, 1);
    let l = live(909_090).unwrap();
    let m = l.meters();
    assert!((m.input_db + 21.0).abs() < 1.5, "{m:?}");
    assert!(l.scope().iter().any(|x| x.abs() > 0.01) && m.warmup > 0.5);
    drop(v);
    drop(l);
    assert!(live(909_090).is_none());
}

#[test]
fn a_mono_and_a_surround_track_have_it_too() {
    for channels in [1, 2, 6, 8] {
        let mut v = made(&[], channels);
        let mut io = vec![(0..4800).map(|i| sine(i, 220.0, 0.1)).collect::<Vec<_>>(); channels];
        v.process(&mut io, 4800);
        assert!(io.iter().all(|c| c[2400..].iter().any(|x| x.abs() > 1e-3)), "{channels} channels");
    }
}

#[test]
#[ignore = "a measurement: run with --release -- --ignored --nocapture"]
fn how_much_of_a_core_a_stereo_track_takes() {
    for (mode, name) in MODES.iter().enumerate() {
        for quality in 0..4 {
            let mut v = made(&[("mode", mode as f32), ("quality", quality as f32)], 2);
            let start = std::time::Instant::now();
            for b in 0..200 {
                let block: Vec<f32> = (0..480).map(|i| sine(b * 480 + i, 220.0, 0.1)).collect();
                v.process(&mut [block.clone(), block].to_vec(), 480);
            }
            let took = start.elapsed();
            let built = std::time::Instant::now();
            made(&[("mode", mode as f32), ("quality", quality as f32), ("seed", 5.0)], 2);
            println!(
                "{} at {}x: {:.0} %, circuit built in {:.0} ms",
                name,
                1 << quality,
                took.as_secs_f64() * 50.0,
                built.elapsed().as_secs_f64() * 1e3
            );
        }
    }
}

#[test]
fn the_level_stays_whatever_the_mode_and_the_drive() {
    for (mode, name) in MODES.iter().enumerate() {
        for drive in [0.3, 1.0, 2.0, 3.0] {
            let x = played(&mut made(&[("mode", mode as f32), ("drive", drive)], 1), 1000.0, 0.125 * std::f64::consts::SQRT_2, 2);
            let db = 20.0 * ((x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt() / 0.125).log10();
            println!("{} at {drive}: {db:+.2} dB", name);
            assert!(db.abs() < if mode == 2 { 5.0 } else { 1.5 }, "{} at {drive}: {db:+.1} dB", name);
        }
    }
}

#[test]
fn while_it_plays_a_circuit_is_built_beside_it() {
    let mut v = Valvra::new();
    v.prepare(RATE as f32, 512, 2);
    let play = |v: &mut Valvra| v.process(&mut [vec![0.01; 480], vec![0.01; 480]], 480);
    play(&mut v);
    assert_eq!(v.latency(), 0);
    assert!(v.set_param("quality", 1.0));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while v.latency() == 0 {
        assert!(std::time::Instant::now() < end, "the circuit never came");
        play(&mut v);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
