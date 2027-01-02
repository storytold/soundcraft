//! The Reverb with seven types in three sizes.

use soundcraft_dsp::biquad::{Biquad, FilterType};
use soundcraft_dsp::{Plugin, create, plugin_info, reverb_seconds};

const TYPES: usize = 7;
const SIZES: usize = 3;
const NON_LINEAR: usize = 6;

/// Every type at every size.
fn programs() -> impl Iterator<Item = (usize, usize)> {
    (0..TYPES * SIZES).map(|i| (i / SIZES, i % SIZES))
}

/// A Reverb of a type and size, all wet and without pre-delay, with `more` set on top.
fn wet((kind, size): (usize, usize), rate: usize, channels: usize, more: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create("reverb").unwrap();
    p.prepare(rate as f32, 512, channels);
    for (id, v) in [("type", kind as f32), ("size", size as f32), ("mix", 100.0), ("pre_delay", 0.0)].iter().chain(more) {
        assert!(p.set_param(id, *v), "{id}");
    }
    p
}

/// Plays `input` on every channel in blocks of `block`; `at` is called before each with its start.
fn play(p: &mut dyn Plugin, input: &[f32], channels: usize, block: usize, mut at: impl FnMut(&mut dyn Plugin, usize)) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::with_capacity(input.len()); channels];
    for (i, x) in input.chunks(block).enumerate() {
        at(p, i * block);
        let mut io = vec![x.to_vec(); channels];
        p.process(&mut io, x.len());
        out.iter_mut().zip(io).for_each(|(o, b)| o.extend(b));
    }
    out
}

fn click(len: usize) -> Vec<f32> {
    let mut x = vec![0.0; len];
    x[0] = 1.0;
    x
}

fn noise(len: usize) -> Vec<f32> {
    let mut s = 0x2545_F491u32;
    std::iter::repeat_with(|| {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s as f32 / u32::MAX as f32 - 0.5) * 0.5
    })
    .take(len)
    .collect()
}

fn tone(rate: usize, len: usize) -> Vec<f32> {
    (0..len).map(|i| 0.5 * (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin()).collect()
}

fn energy(x: &[f32]) -> f32 {
    x.iter().map(|v| v * v).sum()
}

fn peak(x: &[f32]) -> f32 {
    x.iter().fold(0.0, |m, v| m.max(v.abs()))
}

fn db(ratio: f32) -> f32 {
    10.0 * ratio.max(1e-30).log10()
}

/// Runs `f` for every item, one thread each.
fn for_all<T: Send>(items: impl Iterator<Item = T>, f: impl Fn(T) + Sync) {
    std::thread::scope(|s| items.for_each(|i| _ = s.spawn(|| f(i))));
}

/// Seconds for a fall of 60 dB around 1 kHz, from the slope between two levels of the backward
/// integral, low enough to leave out the first reflections and the way in.
fn decay_of(x: &[f32], rate: usize) -> f32 {
    let mut band = Biquad::design(FilterType::BandPass, 1000.0, 1.0, 0.0, rate as f32);
    let x: Vec<f32> = x.iter().map(|v| band.process_sample(*v)).collect();
    let mut left: Vec<f64> = x
        .iter()
        .rev()
        .scan(0.0, |e, v| {
            *e += f64::from(*v).powi(2);
            Some(*e)
        })
        .collect();
    left.reverse();
    let when = |down: f64| left.iter().position(|e| *e < left[0] * 10f64.powf(-down / 10.0)).unwrap() as f32;
    (when(50.0) - when(20.0)) * 2.0 / rate as f32
}

/// A space has its own time, so Decay is not the seconds of the fall. Past that time the fall follows
/// Decay; below it the space rings on for most of it.
#[test]
fn a_long_decay_sets_the_tail_and_a_short_one_leaves_the_space_its_own() {
    let rates = [44_100, 48_000, 96_000, 192_000];
    for_all(programs().filter(|p| p.0 != NON_LINEAR).enumerate(), |(i, program)| {
        let own = [3.4, 6.5, 1.2, 0.75, 0.75, 0.165][program.0] * [0.67, 1.0, 1.33][program.1];
        let fall = |part: f32, rate: usize| {
            let decay = (own * part).clamp(0.1, 20.0);
            let x = click(((1.0 + own * part.max(1.0) * 2.0) * rate as f32) as usize);
            decay_of(&play(wet(program, rate, 2, &[("decay", decay)]).as_mut(), &x, 2, 512, |_, _| {})[0], rate)
        };
        let (short, its_own) = (fall(0.3, rates[i % 2]), fall(1.0, rates[i % 2]));
        let (long, longer) = (fall(1.4, rates[i % 2]), fall(2.3, rates[(i + i / 3) % 4]));
        assert!(short > 0.5 * its_own && short < 1.05 * its_own, "{program:?}: {short} s, {its_own} s at its own Decay");
        assert!((longer / long / (2.3 / 1.4) - 1.0).abs() < 0.2, "{program:?}: {long} s, {longer} s for 1.6 times the Decay");
    });
}

/// HF Damping is a filter: it dulls the sound and leaves the length of its tail alone.
#[test]
fn hf_damping_dulls_but_does_not_shorten() {
    let rate = 48_000;
    for kind in 0..NON_LINEAR {
        let of = |hz: f32| {
            let out = play(wet((kind, 1), rate, 2, &[("damping", hz)]).as_mut(), &click(8 * rate), 2, 512, |_, _| {}).remove(0);
            (energy(&out), decay_of(&out, rate))
        };
        let (open, damped) = (of(20_000.0), of(1000.0));
        assert!(db(damped.0 / open.0) < -6.0, "type {kind} is not duller");
        assert!((damped.1 / open.1 - 1.0).abs() < 0.1, "type {kind}: {} s, damped {} s", open.1, damped.1);
    }
}

/// Without Diffusion the echoes are sparser, but the first one comes at the same time.
#[test]
fn diffusion_leaves_the_first_echo_in_its_place() {
    for kind in 0..TYPES {
        let first = |diffusion: f32| {
            let out = play(wet((kind, 1), 48_000, 2, &[("diffusion", diffusion)]).as_mut(), &click(24_000), 2, 512, |_, _| {}).remove(0);
            out.iter().position(|v| v.abs() > 0.05 * peak(&out)).unwrap()
        };
        assert!(first(0.0).abs_diff(first(100.0)) < 10, "type {kind}: {} and {}", first(0.0), first(100.0));
    }
}

/// A size stretches the space: with a Decay to match, its tail grows as much as its first echo comes later.
#[test]
fn a_size_stretches_echoes_and_tail_alike() {
    let rate = 48_000;
    for kind in [0, 1, 3, 4, 5] {
        let of = |size: usize| {
            let decay = 0.8 * [1.0, 1.5, 2.0][size];
            let out = play(wet((kind, size), rate, 2, &[("decay", decay)]).as_mut(), &click(8 * rate), 2, 512, |_, _| {}).remove(0);
            let first = out.iter().position(|v| v.abs() > 0.05 * peak(&out)).unwrap() as f32;
            (first, decay_of(&out, rate), energy(&out))
        };
        let (small, large) = (of(0), of(2));
        let (later, longer) = (large.0 / small.0, large.1 / small.1);
        assert!(later > 1.3 && (longer / later - 1.0).abs() < 0.2, "type {kind}: first echo {later} times later, tail {longer} times longer");
        assert!(db(large.2 / small.2).abs() < 1.0, "type {kind}: a size changes the level");
    }
}

/// The first echoes and the tail differ from ear to ear, and a hall keeps a sound on its side.
#[test]
fn the_space_is_wide() {
    let rate = 48_000;
    let left = |kind: usize| {
        let mut io = vec![click(2 * rate), vec![0.0; 2 * rate]];
        wet((kind, 1), rate, 2, &[]).process(&mut io, 2 * rate);
        io
    };
    for kind in 0..TYPES {
        let io = left(kind);
        for part in [0..rate / 10, rate / 10..2 * rate] {
            let [l, r] = [&io[0][part.clone()], &io[1][part.clone()]];
            let common: f32 = l.iter().zip(r).map(|(l, r)| l * r).sum();
            let alike = common / (energy(l) * energy(r)).sqrt();
            assert!(alike.abs() < 0.3, "type {kind}: both sides are {alike} alike in samples {part:?}");
        }
    }
    let apart = |kind: usize| {
        let io = left(kind);
        db(energy(&io[0]) / energy(&io[1]))
    };
    let (hall, church, room) = (apart(0), apart(1), apart(3));
    assert!(hall > church + 2.0 && church > room + 2.0 && room > -1.0, "{hall} {church} {room}");
}

#[test]
fn a_non_linear_burst_swells_and_then_falls() {
    let rate = 48_000;
    for size in 0..SIZES {
        for decay in [0.3, 1.0, 20.0] {
            let last = reverb_seconds(NON_LINEAR as f32, decay);
            assert!(last <= decay && (last == decay) == (decay < 1.6), "{last} s for {decay} s");
            let out = play(wet((NON_LINEAR, size), rate, 1, &[("decay", decay)]).as_mut(), &click(7 * rate), 1, 512, |_, _| {}).remove(0);
            let level = |from: f32| energy(&out[(from * rate as f32) as usize..][..(last * 0.15 * rate as f32) as usize]);
            let (start, top, end, after) = (level(0.0), level(last * 0.3), level(last), level(last * 2.5));
            assert!(top > start, "size {size}, {decay} s: does not swell, {start} {top}");
            assert!(db(end / top) < -10.0 && db(after / end) < -30.0, "size {size}, {decay} s: does not fall, {top} {end} {after}");
        }
    }
    assert_eq!(reverb_seconds(0.0, 20.0), 20.0, "every other type takes the longest decay");
}

/// Loud noise into every type with nothing damped: the level settles, and falls once the noise ends.
#[test]
fn the_longest_decay_stays_bounded() {
    let rate = 44_100;
    for_all(programs(), |program| {
        let more = [("decay", 20.0), ("damping", 20_000.0), ("diffusion", 100.0)];
        let mut x = noise(2 * rate);
        x.resize(5 * rate, 0.0);
        let out = play(wet(program, rate, 2, &more).as_mut(), &x, 2, 1024, |_, _| {}).remove(0);
        assert!(peak(&out) < 8.0 * peak(&x), "{program:?}: {}", peak(&out));
        let half = |n: usize| energy(&out[n * rate / 2..][..rate / 2]);
        assert!(half(9) < half(7) && half(7) < half(5), "{program:?} does not fall: {} {} {}", half(5), half(7), half(9));
    });
}

/// The share of each stretch of time in the sound of a click, for lows and highs.
fn fingerprint(program: (usize, usize)) -> Vec<f32> {
    let rate = 48_000;
    let out = play(wet(program, rate, 2, &[]).as_mut(), &click(rate), 2, 512, |_, _| {});
    let mut low = Biquad::design(FilterType::LowPass, 1500.0, 0.7, 0.0, rate as f32);
    let lows: Vec<f32> = out[0].iter().map(|v| low.process_sample(*v)).collect();
    let highs: Vec<f32> = out[0].iter().zip(&lows).map(|(x, l)| x - l).collect();
    let edges = [0, 5, 10, 20, 35, 60, 100, 170, 300, 600, 1000].map(|ms| ms * rate / 1000);
    let mut print: Vec<f32> = [&lows, &highs].iter().flat_map(|x| edges.windows(2).map(|e| energy(&x[e[0]..e[1]]))).collect();
    let all: f32 = print.iter().sum();
    print.iter_mut().for_each(|v| *v = (*v / all).sqrt());
    print
}

/// Same knobs, different spaces: a type or size is more than another default.
#[test]
fn every_type_and_size_sounds_different() {
    let prints: Vec<_> = programs().map(|p| (p, fingerprint(p))).collect();
    for (i, (a, x)) in prints.iter().enumerate() {
        for (b, y) in &prints[..i] {
            let apart = energy(&x.iter().zip(y).map(|(x, y)| x - y).collect::<Vec<_>>()).sqrt();
            // The next size is only a fifth larger in most types.
            let least = if a.0 == b.0 { 0.05 } else { 0.1 };
            assert!(apart > least, "{a:?} and {b:?} are {apart} apart");
        }
    }
}

/// The sharpest corner in a wave: a click has a far sharper one than a tone through a reverb.
fn sharpest(x: &[f32]) -> f32 {
    x.windows(3).fold(0.0, |m, w| m.max((w[0] - 2.0 * w[1] + w[2]).abs()))
}

/// The most a glide between levels of [`tone`] may bend: some times the bend of the tone itself.
fn as_a_tone(x: &[f32], rate: usize) -> f32 {
    5.0 * (std::f32::consts::TAU * 220.0 / rate as f32).powi(2) * peak(x)
}

#[test]
fn another_type_or_size_while_playing_does_not_click() {
    let rate = 48_000;
    for_all(programs(), |from| {
        let to = [((from.0 + 1) % TYPES, from.1), (from.0, (from.1 + 1) % SIZES), ((from.0 + 3) % TYPES, (from.1 + 2) % SIZES)];
        let mut p = wet(from, rate, 2, &[]);
        // The last change falls into the fade of the one before.
        let when = [80_128, 100_096, 101_120];
        let out = play(p.as_mut(), &tone(rate, 2 * rate + 48_000), 2, 128, |p, at| {
            for (_, (kind, size)) in when.iter().zip(to).filter(|(w, _)| **w == at) {
                p.set_param("type", kind as f32);
                p.set_param("size", size as f32);
            }
        });
        for x in &out {
            let got = sharpest(&x[60_000..]);
            assert!(got < as_a_tone(&x[60_000..], rate), "{from:?} to {to:?}: {got}");
        }
    });
}

#[test]
fn no_control_clicks_when_it_jumps() {
    let rate = 48_000;
    let info = plugin_info("reverb").unwrap();
    let moved = info.params.iter().filter(|q| !["type", "size"].contains(&q.id));
    for_all(moved.flat_map(|q| (0..TYPES).map(move |kind| (q, kind))), |(q, kind)| {
        let mut p = wet((kind, 1), rate, 2, &[(q.id, q.min)]);
        let out = play(p.as_mut(), &tone(rate, 2 * rate), 2, 256, |p, at| {
            if at == 48_128 {
                p.set_param(q.id, q.max);
            } else if at == 72_192 {
                p.set_param(q.id, q.min);
            }
        });
        let got = sharpest(&out[0][40_000..]);
        assert!(got < as_a_tone(&out[0][40_000..], rate), "{} of type {kind}: {got}", q.id);
    });
}

/// Settings that move all the time, in blocks of any size: the same sound.
#[test]
fn moving_controls_sound_the_same_at_every_block_size() {
    let rate = 48_000;
    let info = plugin_info("reverb").unwrap();
    let run = |block: usize| {
        let mut p = wet((0, 0), rate, 2, &[]);
        play(p.as_mut(), &noise(rate), 2, block, |p, at| {
            if at % 1920 == 0 {
                let step = at / 1920;
                let q = &info.params[step * 7 % info.params.len()];
                p.set_param(q.id, q.from_normalized((step * 5 % 11) as f32 / 10.0));
            }
        })
    };
    let whole = run(1920);
    assert!(peak(&whole[0]) > 0.01);
    assert!(run(64) == whole && run(480) == whole);
}

#[test]
fn every_channel_of_a_wide_track_gets_its_own_reverb() {
    let rate = 48_000;
    for kind in 0..TYPES {
        // Only the last channel plays, and all of them are heard.
        let mut p = wet((kind, 1), rate, 8, &[]);
        let mut io = vec![vec![0.0; rate]; 8];
        io[7] = noise(rate);
        for from in (0..rate).step_by(512) {
            let n = 512.min(rate - from);
            let mut part: Vec<Vec<f32>> = io.iter().map(|c| c[from..from + n].to_vec()).collect();
            p.process(&mut part, n);
            io.iter_mut().zip(part).for_each(|(c, b)| c[from..from + n].copy_from_slice(&b));
        }
        for a in 0..8 {
            assert!(energy(&io[a]) > 0.1 * energy(&io[0]), "type {kind}: channel {a} is empty");
            for b in 0..a {
                let common: f32 = io[a].iter().zip(&io[b]).map(|(x, y)| x * y).sum();
                let alike = common / (energy(&io[a]) * energy(&io[b])).sqrt();
                assert!(alike < 0.95, "type {kind}: channels {b} and {a} are {alike} alike");
            }
        }
    }
}

#[test]
fn a_mono_track_and_every_rate_get_the_same_level() {
    let level = |kind: usize, rate: usize, channels: usize| {
        let out = play(wet((kind, 1), rate, channels, &[]).as_mut(), &tone(rate, rate), channels, 512, |_, _| {}).remove(0);
        // One tone meets the peaks and dips of one space; a click meets them all.
        let clicked = play(wet((kind, 1), rate, channels, &[("lpf", 5000.0)]).as_mut(), &click(2 * rate), channels, 512, |_, _| {}).remove(0);
        assert!(peak(&out) > 0.01, "type {kind} at {rate} Hz, {channels} channels: silent");
        db(energy(&clicked) * rate as f32)
    };
    for_all((0..TYPES).flat_map(|k| [(k, 44_100, 2), (k, 96_000, 2), (k, 192_000, 2), (k, 48_000, 1)]), |(kind, rate, channels)| {
        let apart = level(kind, rate, channels) - level(kind, 48_000, 2);
        assert!(apart.abs() < 1.5, "type {kind} at {rate} Hz, {channels} channels: {apart} dB from 48 kHz stereo");
    });
}

#[test]
fn input_gain_counts_for_the_dry_sound_and_no_mix_changes_nothing() {
    let x = noise(24_000);
    let dry = |gain: f32| play(wet((0, 1), 48_000, 2, &[("mix", 0.0), ("input_gain", gain)]).as_mut(), &x, 2, 512, |_, _| {}).remove(0);
    assert!(dry(0.0) == x);
    assert!((db(energy(&dry(-12.0)) / energy(&x)) + 12.0).abs() < 0.01);
}

/// Neither a reset nor a type that comes back plays what the reverb held before.
#[test]
fn old_sound_does_not_come_back() {
    let rate = 48_000;
    for program in programs() {
        let mut used = wet(program, rate, 2, &[("decay", 20.0)]);
        let first = play(used.as_mut(), &noise(rate), 2, 512, |_, _| {});
        used.reset();
        assert!(play(used.as_mut(), &noise(rate), 2, 512, |_, _| {}) == first, "{program:?} after a reset");
        // Over to another type in silence, and back once the fade is over.
        let other = (program.0 + 1) % TYPES;
        let out = play(used.as_mut(), &vec![0.0; 2 * rate], 2, 512, |p, at| match at {
            0 => _ = p.set_param("type", other as f32),
            51_200 => _ = p.set_param("type", program.0 as f32),
            _ => {}
        });
        assert!(peak(&out[0][60_000..]) < 1e-6 + 0.02 * peak(&first[0]), "{program:?} came back with its old sound");
    }
}

#[test]
fn the_tail_is_over_when_the_reverb_says_so() {
    let rate = 44_100;
    for_all(programs().flat_map(|p| [(p, 0.1), (p, 2.0)]), |(program, decay)| {
        let mut p = wet(program, rate, 2, &[("decay", decay), ("pre_delay", 250.0), ("damping", 20_000.0)]);
        let tail = p.tail_samples();
        let out = play(p.as_mut(), &click(tail + rate), 2, 512, |_, _| {}).remove(0);
        let left = db((peak(&out[tail..]) / peak(&out)).powi(2));
        assert!(left < -60.0, "{program:?} at {decay} s: {left} dB left");
    });
}

/// Songs hold Room and Plate Reverbs: what those play must stay as it is. The numbers are what they
/// played before the Reverb came, left and right, every 4,000 samples.
#[test]
fn room_and_plate_reverb_sound_as_they_did() {
    let settings = [
        ("mix", 60.0),
        ("pre_delay", 35.0),
        ("decay", 3.0),
        ("size", 80.0),
        ("damping", 4000.0),
        ("diffusion", 40.0),
        ("width", 70.0),
        ("low_cut", 150.0),
    ];
    let room = [
        [-0.086387, -0.086387],
        [0.097054, 0.110181],
        [-0.021542, -0.047711],
        [0.006671, -0.056223],
        [-0.049407, -0.039714],
        [-0.000437, -0.019954],
        [0.009041, 0.005930],
        [-0.000962, -0.000353],
        [0.007982, 0.003390],
        [0.002447, -0.002321],
        [-0.005460, -0.003349],
        [-0.003312, -0.001952],
    ];
    let plate = [
        [-0.086387, -0.086387],
        [0.089257, 0.117939],
        [-0.066372, -0.018297],
        [0.003873, 0.034621],
        [-0.053282, -0.041641],
        [-0.004582, -0.009921],
        [-0.003072, 0.024423],
        [-0.006523, -0.012955],
        [-0.005391, -0.008340],
        [-0.002025, 0.000321],
        [-0.000074, -0.003547],
        [-0.000290, -0.005005],
    ];
    for (id, before) in [("room_reverb", room), ("plate_reverb", plate)] {
        let mut p = create(id).unwrap();
        p.prepare(48_000.0, 512, 2);
        assert!(settings.iter().all(|(id, v)| p.set_param(id, *v)));
        p.reset();
        let mut x = noise(12_000);
        x.resize(48_000, 0.0);
        let out = play(p.as_mut(), &x, 2, 512, |_, _| {});
        for (i, was) in before.iter().enumerate() {
            for (c, was) in was.iter().enumerate() {
                let now = out[c][1999 + 4000 * i];
                // Sines and powers differ in the last digit from system to system.
                assert!((now - was).abs() < 2e-5, "{id}, sample {} of channel {c}: {now}, was {was}", 1999 + 4000 * i);
            }
        }
    }
}
