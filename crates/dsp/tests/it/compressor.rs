//! How fast the Compressor turns a sound down and lets it go again.

use soundcraft_dsp::{Plugin, create, db_to_gain, gain_to_db};

const SR: f32 = 48_000.0;

fn compressor(set: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create("compressor").unwrap();
    p.prepare(SR, 1, 1);
    for (id, v) in set {
        assert!(p.set_param(id, *v), "{id}");
    }
    p.reset();
    p
}

/// Plays a steady level, `db` for `ms`, and gives the gain reduction at each sample.
fn hold(p: &mut dyn Plugin, db: f32, ms: f32) -> Vec<f32> {
    let mut io = [vec![0.0]];
    (0..(ms * SR / 1000.0) as usize)
        .map(|_| {
            io[0][0] = db_to_gain(db);
            p.process(&mut io, 1);
            p.gain_reduction_db()
        })
        .collect()
}

const SET: [(&str, f32); 5] = [("threshold", -40.0), ("ratio", 100.0), ("knee", 0.0), ("attack", 20.0), ("release", 100.0)];

/// From silence the level covers 90 % of the way to a sound in the attack time.
#[test]
fn the_level_gets_to_nine_tenths_in_the_attack_time() {
    let mut p = compressor(&SET);
    let gr = hold(p.as_mut(), 0.0, 20.0);
    let level = -40.0 + gr.last().unwrap() / 0.99;
    assert!((db_to_gain(level) - 0.9).abs() < 0.01, "{}", db_to_gain(level));
}

/// The reduction lets go in a straight line, 20 dB of level in the release time, however long the sound was and whatever is
/// under it, and ends at nothing.
#[test]
fn the_reduction_lets_go_in_a_straight_line() {
    for (long, under) in [(50.0, -100.0), (1000.0, -100.0), (1000.0, -45.0)] {
        let mut p = compressor(&SET);
        let start = *hold(p.as_mut(), 0.0, long).last().unwrap();
        let gr = hold(p.as_mut(), under, 250.0);
        for ms in [25.0f32, 50.0, 100.0, 150.0] {
            let gone = start - gr[(ms * SR / 1000.0) as usize - 1];
            assert!((gone - 0.99 * 20.0 * ms / 100.0).abs() < 0.05, "after {long} ms, over {under} dB, {gone} dB have gone in {ms} ms");
        }
        assert_eq!(*gr.last().unwrap(), 0.0);
    }
}

/// A knob that is turned moves the gain without a step.
#[test]
fn settings_change_the_reduction_without_a_step() {
    let changes = [("threshold", -10.0), ("ratio", 1.5), ("knee", 30.0), ("limiter", 1.0)];
    for knee in [0.0, 12.0] {
        for (id, to) in changes {
            let mut p = compressor(&[("threshold", -30.0), ("ratio", 4.0), ("knee", knee), ("attack", 30.0)]);
            let mut last = *hold(p.as_mut(), -20.0, 500.0).last().unwrap();
            p.set_param(id, to);
            for gr in hold(p.as_mut(), -20.0, 20.0) {
                assert!((gr - last).abs() < 0.05, "knee {knee}, {id}: from {last} to {gr} dB in one sample");
                last = gr;
            }
        }
    }
}

/// Settings that arrive before any sound, as when a song is opened, are there for its first sample.
#[test]
fn the_first_sound_gets_the_settings_as_they_are() {
    let set = [("threshold", -50.0), ("ratio", 10.0), ("knee", 12.0)];
    let mut before = compressor(&set);
    let mut after = compressor(&[]);
    for (id, v) in set {
        after.set_param(id, v);
    }
    assert_eq!(hold(before.as_mut(), -10.0, 50.0), hold(after.as_mut(), -10.0, 50.0));
}

/// A steady tone is turned down as the curve says for a level a little under its peak, at every frequency alike.
#[test]
fn a_tone_is_turned_down_alike_at_every_frequency() {
    let taken = |hz: f32| {
        let mut p = compressor(&[("threshold", -30.0), ("ratio", 4.0), ("knee", 0.0)]);
        let mut io = [vec![0.0]];
        let mut sum = 0.0;
        for n in 0..48_000 {
            io[0][0] = 0.5 * (std::f32::consts::TAU * (hz * n as f32 / SR).fract()).sin();
            p.process(&mut io, 1);
            if n >= 24_000 {
                sum += p.gain_reduction_db() / 24_000.0;
            }
        }
        sum
    };
    let (low, mid, high) = (taken(60.0), taken(1000.0), taken(10_000.0));
    let most = 0.75 * (gain_to_db(0.5) + 30.0);
    assert!(mid < most && mid > most - 3.0, "{mid} of {most}");
    assert!((low - mid).abs() < 0.2 && (high - mid).abs() < 0.2, "{low}, {mid}, {high}");
}

/// With Limit a level that stays keeps its reduction, also with an attack shorter than a sample.
#[test]
fn a_steady_level_has_a_steady_limit() {
    for attack in [0.01, 1.0] {
        let mut p = compressor(&[("threshold", -20.0), ("limiter", 1.0), ("attack", attack), ("release", 5.0)]);
        let gr = hold(p.as_mut(), -6.0, 100.0);
        let last = &gr[gr.len() - 1000..];
        assert!(last.iter().all(|g| (g - last[0]).abs() < 1.0e-4), "attack {attack}: {last:?}");
    }
}

/// With Limit the reduction a sound asked for is still there when that sound comes out of the lookahead, also when it is the
/// lower of two close together.
#[test]
fn what_comes_out_of_the_lookahead_is_under_the_limit() {
    for lookahead in [0.0, 1.0, 5.0, 10.0] {
        let set = [("threshold", -6.0), ("limiter", 1.0), ("attack", 0.01), ("release", 50.0), ("lookahead", lookahead)];
        let mut p = compressor(&set);
        let mut io = [vec![0.0]];
        let mut loudest = 0.0f32;
        for n in 0..4800 {
            // Two sounds that come up in 1 ms and then stop, the second one 4 ms later and a little lower.
            let sound = |from: usize| if (from..from + 48).contains(&n) { (n - from) as f32 / 47.0 } else { 0.0 };
            io[0][0] = sound(0) + 0.95 * sound(192);
            p.process(&mut io, 1);
            loudest = loudest.max(io[0][0]);
        }
        assert!(gain_to_db(loudest) < -5.9, "{lookahead} ms: {} dB", gain_to_db(loudest));
    }
}

/// A filter for what it listens to takes its share of a tone's level away: 3 dB at the frequency of a cut, and nothing at
/// that of a band, which is 3 dB down at about half and twice of it. The sound itself passes as it is.
#[test]
fn the_side_chain_filters_shape_what_it_hears_and_not_the_sound() {
    let play = |set: &[(&str, f32)], hz: f32| {
        let mut p = compressor(&[&[("threshold", -50.0), ("ratio", 2.0), ("release", 300.0)], set].concat());
        let tone: Vec<f32> = (0..48_000).map(|n| 0.5 * (std::f32::consts::TAU * (hz * n as f32 / SR).fract()).sin()).collect();
        let mut io = [tone.clone()];
        p.process(&mut io, 48_000);
        let last = io[0].iter().zip(&tone).skip(47_000).fold((0.0f32, 0.0f32), |(a, b), (x, y)| (a.max(x.abs()), b.max(y.abs())));
        gain_to_db(last.0 / last.1)
    };
    // At 2:1 each dB it doesn't hear leaves half a dB more.
    let unheard = |set: &[(&str, f32)], hz: f32| 2.0 * (play(set, hz) - play(&[], hz));
    let high = |kind: f32| [("sc_hf_on", 1.0), ("sc_hf_type", kind), ("sc_hf_freq", 1000.0)];
    let low = |kind: f32| [("sc_hpf_on", 1.0), ("sc_lf_type", kind), ("sc_hpf_freq", 1000.0)];
    for (what, set, want) in [
        ("high cut", high(0.0), [0.0, 3.0, 12.3]),
        ("low cut", low(0.0), [12.3, 3.0, 0.0]),
        ("high band", high(1.0), [3.3, 0.0, 3.3]),
        ("low band", low(1.0), [3.3, 0.0, 3.3]),
    ] {
        for (hz, want) in [500.0, 1000.0, 2000.0].into_iter().zip(want) {
            let got = unheard(&set, hz);
            assert!((got - want).abs() < 0.5, "{what} at {hz} Hz: {got} dB, not {want}");
        }
    }
    let both = unheard(&[high(0.0), low(0.0)].concat(), 1000.0);
    assert!((both - 6.0).abs() < 0.5, "both at once: {both} dB");
}

/// A frequency that jumps doesn't make a filter ring, which would be heard as a hole in the sound.
#[test]
fn a_jump_of_a_side_chain_frequency_takes_nothing_away() {
    for (on, freq, from, to) in [("sc_hf_on", "sc_hf_freq", 20_000.0, 50.0), ("sc_hpf_on", "sc_hpf_freq", 20_000.0, 20.0)] {
        // The quiet tone stays under the threshold, whatever a filter lets through of it.
        let mut p = compressor(&[("threshold", -14.0), ("attack", 0.1), ("ratio", 100.0), (on, 1.0), (freq, from)]);
        let mut most = 0.0f32;
        for block in 0..100 {
            if block == 50 {
                p.set_param(freq, to);
            }
            let mut io = [(0..480).map(|n| 0.1 * (std::f32::consts::TAU * 1000.0 * (block * 480 + n) as f32 / SR).sin()).collect()];
            p.process(&mut io, 480);
            most = most.max(p.gain_reduction_db());
        }
        assert!(most < 0.5, "{freq} from {from} to {to}: {most} dB");
    }
}

/// Listen plays what the filters leave, not turned down, as late as the sound.
#[test]
fn listen_plays_what_it_hears() {
    let play = |set: &[(&str, f32)]| {
        let filters = [("sc_hf_on", 1.0), ("sc_hf_freq", 400.0), ("threshold", -50.0), ("lookahead", 5.0), ("makeup", 6.0)];
        let mut p = compressor(&[&filters, set].concat());
        let tone = |hz: f32, n: usize| 0.3 * (std::f32::consts::TAU * (hz * n as f32 / SR).fract()).sin();
        let mut io = [(0..24_000).map(|n| tone(100.0, n) + tone(8000.0, n)).collect::<Vec<f32>>()];
        p.process(&mut io, 24_000);
        let late = p.latency();
        // How far from the low tone alone.
        let off = io[0].iter().enumerate().skip(12_000).map(|(n, x)| (x - tone(100.0, n - late)).abs()).fold(0.0, f32::max);
        (off, late)
    };
    let ((off, late), (usual, _)) = (play(&[("sc_listen", 1.0)]), play(&[]));
    assert!(late > 0);
    // The cut turns the phase of the low tone by about 20 degrees.
    assert!(off < 0.13, "{off}");
    assert!(usual > 0.2, "{usual}");
}
