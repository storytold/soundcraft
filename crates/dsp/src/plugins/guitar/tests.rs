use super::rigs::{AMP, CABINET, NAM_AMP, RIGS};
use super::*;

const RATE: usize = 48_000;

/// Plucked strings, 0.35 of full scale at their loudest: what an interface takes from a guitar.
fn strings(frames: usize) -> Vec<f32> {
    let note = |i: usize, hz: f64| {
        let t = i as f64 / RATE as f64;
        (1..=8).map(|h| (std::f64::consts::TAU * hz * f64::from(h) * t).sin() / f64::from(h * h) * (-t * f64::from(h)).exp()).sum::<f64>()
    };
    (0..frames).map(|i| ((note(i, 110.0) + note(i, 165.0) + note(i, 220.0)) * 0.12) as f32).collect()
}

fn made(state: Option<&str>, channels: usize) -> Guitar {
    let mut g = Guitar::new();
    g.set_offline(true);
    assert!(state.is_none_or(|s| g.load_state(s.as_bytes())));
    g.prepare(RATE as f32, 512, channels);
    g
}

fn played(g: &mut Guitar, x: &[f32], channels: usize) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); channels];
    for block in x.chunks(512) {
        let mut io = vec![block.to_vec(); channels];
        g.process(&mut io, block.len());
        out.iter_mut().zip(io).for_each(|(o, b)| o.extend(b));
    }
    out
}

fn db(x: &[f32]) -> f32 {
    10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-12).log10()
}

fn one(kind: &str, params: &[(&str, f64)]) -> Rig {
    let mut rig = Rig::default();
    let id = rig.add(kind, 0).unwrap();
    for (k, v) in params {
        assert!(rig.node_mut(id).unwrap().set(k, *v), "{k}");
    }
    rig
}

#[test]
fn every_ready_rig_plays_a_guitar_at_a_usable_level() {
    let x = strings(RATE * 2);
    for ready in &RIGS {
        let rig = ready.rig();
        for n in &rig.nodes {
            let e = n.effect().unwrap();
            for (id, v) in &n.params {
                let k = e.knob(id).unwrap_or_else(|| panic!("{} has no {id}", e.name));
                assert_eq!(k.clamp(*v), *v, "{} {id}", e.name);
            }
        }
        let mut g = made(Some(&rig.text()), 2);
        let y = played(&mut g, &x, 2);
        let level = db(&y[0][RATE / 4..]);
        let peak = y.iter().flatten().fold(0.0f32, |a, v| a.max(v.abs()));
        println!("{:14} {level:6.1} dB (in {:.1}), peak {peak:.2}, latency {}", ready.name, db(&x[RATE / 4..]), g.latency());
        assert!((-34.0..-9.0).contains(&level) && peak < 1.0, "{}: {level} dB, peak {peak}", ready.name);
    }
}

#[test]
fn every_effect_plays_and_stays_within_reason() {
    assert_eq!(catalog::effects().len(), 55);
    let x = strings(RATE / 2);
    for e in catalog::effects() {
        for channels in [1, 2] {
            let mut g = made(Some(&one(&e.kind, &[]).text()), channels);
            let y = played(&mut g, &x, channels);
            assert!(y.iter().flatten().all(|v| v.is_finite() && v.abs() < 4.0), "{}", e.name);
        }
        for k in &e.params {
            assert!(k.min < k.max && k.clamp(k.default) == k.default || !k.labels.is_empty(), "{} {}", e.name, k.id);
            assert!((k.of_travel(k.to_travel(k.default)) - k.default).abs() <= (k.max - k.min) * 0.01 + k.step, "{} {}", e.name, k.id);
        }
    }
}

#[test]
fn an_effect_turned_off_leaves_the_sound_alone() {
    let x = strings(4096);
    let mut rig = one(AMP, &[]);
    rig.nodes[0].on = false;
    assert_eq!(played(&mut made(Some(&rig.text()), 1), &x, 1)[0], x);
    assert_eq!(played(&mut made(Some(r#"{"nodes":[]}"#), 1), &x, 1)[0], x);
}

#[test]
fn changes_reach_a_playing_rig_without_a_jump() {
    let x: Vec<f32> = (0..RATE).map(|i| (std::f32::consts::TAU * 110.0 * i as f32 / RATE as f32).sin() * 0.2).collect();
    let mut rig = one(CABINET, &[]);
    let mut g = made(Some(&rig.text()), 1);
    let live = Arc::clone(g.live.as_ref().unwrap());
    let mut y = played(&mut g, &x[..RATE / 4], 1).remove(0);
    let before = db(&y[RATE / 8..]);
    rig.node_mut(1).unwrap().set("outputGain", -12.0);
    live.follow(Some(rig.text().as_bytes()));
    let turned = played(&mut g, &x[RATE / 4..RATE / 2], 1).remove(0);
    assert!((before - 12.0 - db(&turned[RATE / 8..])).abs() < 0.5, "{} then {}", before, db(&turned[RATE / 8..]));
    y.extend(turned);
    rig.add(AMP, 0);
    live.follow(Some(rig.text().as_bytes()));
    y.extend(played(&mut g, &x[RATE / 2..], 1).remove(0));
    let step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.2, "a jump of {step}");
}

#[test]
fn a_rig_that_plays_live_is_built_beside_it() {
    let mut g = Guitar::new();
    g.prepare(RATE as f32, 512, 2);
    g.set_place(808_080, 3);
    assert!(live(808_080, 2).is_none());
    let l = live(808_080, 3).unwrap();
    let x: Vec<f32> = (0..4800).map(|i| (std::f32::consts::TAU * 110.0 * i as f32 / RATE as f32).sin() * 0.2).collect();
    let mut heard = false;
    for _ in 0..600 {
        heard |= played(&mut g, &x, 2)[0].iter().any(|v| v.abs() > 1e-3);
        if heard && l.loaded(1) == Some(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(heard && l.loaded(1) == Some(true));
    assert!(l.peaks().iter().all(|p| *p > 0.0));
    let (x, rate) = l.heard();
    let hz = crate::pitch_detect::yin(&x[x.len() - 4096..], rate, 60.0, 1200.0, 0.2);
    assert!(hz.is_some_and(|hz| (hz - 110.0).abs() < 2.0), "{hz:?}");
    l.follow(Some(one(NAM_AMP, &[]).text().as_bytes()));
    for _ in 0..200 {
        if l.loaded(1) == Some(false) {
            break;
        }
        played(&mut g, &x[..512], 2);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(l.loaded(1), Some(false), "it has no capture to play");
    drop((g, l));
    assert!(live(808_080, 3).is_none());
}

#[test]
fn bad_sounds_do_not_stay_in_it() {
    let mut g = made(None, 2);
    let mut io = vec![vec![f32::NAN; 480], vec![f32::INFINITY; 480]];
    g.process(&mut io, 480);
    let mut io = vec![vec![1e9; 480], vec![-1e9; 480]];
    g.process(&mut io, 480);
    let y = played(&mut g, &strings(RATE), 2);
    assert!(y.iter().flatten().all(|v| v.is_finite()) && db(&y[0][RATE / 2..]) > -50.0);
}

#[test]
fn what_is_no_rig_is_refused() {
    let mut g = Guitar::new();
    for bad in ["", "[]", "{}", "anything", r#"{"nodes":3}"#] {
        assert!(!g.load_state(bad.as_bytes()), "{bad}");
    }
    let odd = r#"{"nodes":[{"id":1,"type":"none of ours"},{"id":1,"type":"twice"}]}"#;
    assert!(g.load_state(odd.as_bytes()));
    assert_eq!(Rig::parse(odd.as_bytes()).unwrap().nodes.len(), 1);
    let mut full = Rig::default();
    (0..rig::MOST).for_each(|_| assert!(full.add(AMP, 99).is_some()));
    assert!(full.add(AMP, 0).is_none() && Rig::default().add("none", 0).is_none());
}

#[test]
#[ignore = "measures"]
fn cost() {
    let x = strings(RATE * 4);
    let time = |rig: &Rig| {
        let mut g = made(Some(&rig.text()), 2);
        let t = std::time::Instant::now();
        played(&mut g, &x, 2);
        t.elapsed().as_secs_f64() / 4.0 * 100.0
    };
    for r in &RIGS {
        println!("{:16} {:.1} %", r.name, time(&r.rig()));
    }
    if let Ok(path) = std::env::var("NAM") {
        let mut rig = one(NAM_AMP, &[]);
        rig.nodes[0].files = vec![path];
        println!("NAM {:.1} %", time(&rig));
        let y = played(&mut made(Some(&rig.text()), 1), &x, 1);
        println!("{:.1} dB", db(&y[0]));
    }
}
