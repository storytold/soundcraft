use std::f32::consts::TAU;

use soundcraft_dsp::{Plugin, Transport, create, linked_sides, mod_delay_times, plugin_info};

const SR: f32 = 48_000.0;
const BLOCK: usize = 512;

fn song(tempo: f64, numerator: u32, denominator: u32) -> Transport {
    Transport { playing: true, tempo, numerator, denominator, ..Transport::default() }
}

/// A Mod Delay with only its repeats heard and a bright low-pass, then `params`.
fn delay(channels: usize, params: &[(&str, f32)]) -> Box<dyn Plugin> {
    let mut p = create("mod_delay").unwrap();
    p.prepare(SR, BLOCK, channels);
    for (id, v) in [("mix", 100.0), ("right_mix", 100.0), ("lpf", 20_000.0), ("right_lpf", 20_000.0)].iter().chain(params) {
        assert!(p.set_param(id, *v), "{id}");
    }
    p.reset();
    p
}

/// Plays `input` in host-sized blocks at `transport`'s tempo, on every channel.
fn play(p: &mut dyn Plugin, transport: &Transport, input: &[f32], channels: usize) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); channels];
    for block in input.chunks(BLOCK) {
        let mut io = vec![block.to_vec(); channels];
        p.set_transport(transport);
        p.process(&mut io, block.len());
        for (o, b) in out.iter_mut().zip(io) {
            o.extend(b);
        }
    }
    out
}

fn click(len: usize) -> Vec<f32> {
    let mut x = vec![0.0; len];
    x[0] = 1.0;
    x
}

fn tone(len: usize) -> Vec<f32> {
    (0..len).map(|i| 0.5 * (TAU * 220.0 * i as f32 / SR).sin()).collect()
}

/// Where the loudest sample is, in milliseconds.
fn echo_ms(x: &[f32]) -> f32 {
    x.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0 as f32 / SR * 1000.0
}

fn near(got: f32, want: f32, what: &str) {
    assert!((got - want).abs() < 0.1, "{what}: {got} ms, not {want}");
}

/// The biggest jump between neighbouring samples.
fn step(x: &[f32]) -> f32 {
    x.windows(2).fold(0.0, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn linked_sides_play_the_left_settings_and_unlinked_ones_their_own() {
    let sides = [("time", 100.0), ("feedback", 0.0), ("right_time", 300.0), ("right_feedback", 0.0)];
    let echoes = |channels: usize, link: f32| {
        let mut p = delay(channels, &[&sides[..], &[("link", link)]].concat());
        play(p.as_mut(), &song(120.0, 4, 4), &click(24_000), channels).iter().map(|c| echo_ms(c)).collect::<Vec<_>>()
    };
    for (channels, link, want) in
        [(2, 1.0, &[100.0, 100.0][..]), (2, 0.0, &[100.0, 300.0]), (1, 0.0, &[100.0]), (6, 0.0, &[100.0, 300.0, 100.0, 100.0, 100.0, 100.0])]
    {
        for (got, want) in echoes(channels, link).iter().zip(want) {
            near(*got, *want, &format!("{channels} channels, link {link}"));
        }
    }
}

#[test]
fn a_note_repeats_at_the_songs_tempo_from_the_first_block() {
    let notes = [("link", 0.0), ("sync", 1.0), ("feedback", 0.0), ("note", 4.0), ("note_type", 2.0), ("right_note", 3.0), ("right_note_type", 1.0)];
    for (tempo, left, right) in [(120.0, 375.0, 1000.0 / 3.0), (90.0, 500.0, 4000.0 / 9.0)] {
        let mut p = delay(2, &notes);
        let out = play(p.as_mut(), &song(tempo, 4, 4), &click(48_000), 2);
        near(echo_ms(&out[0]), left, "dotted eighth");
        near(echo_ms(&out[1]), right, "quarter triplet");
        // What the window shows is what plays.
        let [l, r] = mod_delay_times(&notes, tempo, 4);
        near(l, left, "shown left");
        near(r, right, "shown right");
    }
    // Without Sync the song's tempo doesn't count, and without a note neither tempo does.
    let own = [("note", 3.0), ("tempo", 60.0)];
    near(mod_delay_times(&own, 120.0, 4)[1], 1000.0, "own tempo");
    near(mod_delay_times(&[("sync", 1.0), ("time", 123.0)], 120.0, 4)[0], 123.0, "no note");
}

#[test]
fn groove_is_a_share_of_the_beat_and_long_notes_stay_on_it() {
    let grooved = |unit| mod_delay_times(&[("note", 3.0), ("groove", 50.0), ("sync", 1.0)], 120.0, unit)[0] - 500.0;
    assert!(grooved(4) > 0.0);
    near(grooved(4), 2.0 * grooved(8), "a beat in 6/8 is half as long");
    // A dotted whole note at 30 bpm is far longer than the delay can hold.
    let long = mod_delay_times(&[("note", 1.0), ("note_type", 2.0), ("tempo", 30.0)], 0.0, 0)[0];
    let half = mod_delay_times(&[("note", 2.0), ("note_type", 2.0), ("tempo", 60.0)], 0.0, 0)[0];
    near(long, half, "halved until it fits");
    let mut p = delay(1, &[("note", 1.0), ("note_type", 2.0), ("tempo", 30.0), ("feedback", 0.0)]);
    near(echo_ms(&play(p.as_mut(), &song(120.0, 4, 4), &click(5 * 48_000), 1)[0]), long, "and it plays");
}

#[test]
fn groove_near_the_five_second_limit_moves_smoothly_without_flipping_halving() {
    let at = |tempo: f64, groove: f32| mod_delay_times(&[("note", 1.0), ("groove", groove), ("sync", 1.0)], tempo, 4)[0];
    // Whole note at 50 bpm is 4800 ms (fits): late groove pushes up and caps at 5000 ms instead of halving to 2550 ms.
    near(at(50.0, 0.0), 4800.0, "50 bpm ungrooved");
    near(at(50.0, 60.0), 4980.0, "50 bpm +60%");
    near(at(50.0, 100.0), 5000.0, "50 bpm +100% capped");
    // Whole note at 47 bpm is ~5106 ms (halved once to ~2553 ms): early groove scales by the same 0.5 instead of jumping to ~4787 ms.
    let quarter_beat_ms = 60_000.0 / 47.0 / 4.0;
    let base = 4.0 * 60_000.0 / 47.0 * 0.5;
    near(at(47.0, 0.0), base as f32, "47 bpm ungrooved");
    near(at(47.0, -100.0), (base - quarter_beat_ms * 0.5) as f32, "47 bpm -100% scaled");
    near(at(47.0, 100.0), (base + quarter_beat_ms * 0.5) as f32, "47 bpm +100% scaled");
}

#[test]
fn linking_again_brings_the_modulation_back_in_step_without_a_click() {
    let modulated = [("time", 20.0), ("right_time", 20.0), ("mod_depth", 100.0), ("right_mod_depth", 100.0), ("mod_rate", 1.0)];
    let x = tone(3 * 48_000);
    let mut always = delay(2, &modulated);
    let want = play(always.as_mut(), &song(120.0, 4, 4), &x, 2);
    let mut p = delay(2, &[&modulated[..], &[("link", 0.0), ("right_mod_rate", 1.4)]].concat());
    let mut got = play(p.as_mut(), &song(120.0, 4, 4), &x[..48_000], 2);
    let apart = |got: &[f32], from: usize| got.iter().zip(&want[1][from..]).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(apart(&got[1][40_000..], 40_000) > 0.05, "its own rate moves the right side on its own");
    p.set_param("link", 1.0);
    let rest = play(p.as_mut(), &song(120.0, 4, 4), &x[48_000..], 2);
    assert!(apart(&rest[1][90_000..], 138_000) < 1e-3, "in step again");
    got[1].extend(&rest[1]);
    assert!(step(&got[1][5000..]) < 1.3 * step(&want[1][5000..]), "no click");
}

#[test]
fn polarity_and_gain_change_their_own_side_without_a_click() {
    let x = tone(48_000);
    let mut plain = delay(2, &[("mix", 50.0)]);
    let want = play(plain.as_mut(), &song(120.0, 4, 4), &x, 2);
    let mut p = delay(2, &[("mix", 50.0), ("polarity_left", 1.0), ("gain_right", 6.0)]);
    let out = play(p.as_mut(), &song(120.0, 4, 4), &x, 2);
    let gain = soundcraft_dsp::db_to_gain(6.0);
    for i in 0..x.len() {
        assert_eq!(out[0][i], -want[0][i]);
        assert!((out[1][i] - gain * want[1][i]).abs() < 1e-5);
    }
    let mut p = delay(2, &[("mix", 0.0)]);
    let mut out = play(p.as_mut(), &song(120.0, 4, 4), &x[..24_100], 1);
    p.set_param("polarity_left", 1.0);
    p.set_param("gain_left", -24.0);
    out[0].extend(&play(p.as_mut(), &song(120.0, 4, 4), &x[24_100..], 1)[0]);
    assert!(step(&out[0]) < 1.1 * step(&x));
}

#[test]
fn the_tail_covers_the_slower_side() {
    let params = [("link", 0.0), ("time", 50.0), ("feedback", 0.0), ("right_note", 2.0), ("sync", 1.0), ("right_feedback", 40.0)];
    let mut p = delay(2, &params);
    let out = play(p.as_mut(), &song(100.0, 4, 4), &click(20 * 48_000), 2);
    let last = out[1].iter().rposition(|v| v.abs() > 1e-3).unwrap();
    assert!(last < p.tail_samples(), "a repeat at {last}, tail {}", p.tail_samples());
    let mono = delay(1, &params);
    assert!(mono.tail_samples() < p.tail_samples(), "a mono track has no right side");
}

#[test]
fn linked_settings_move_together_and_unlinking_keeps_the_sound() {
    let mut held: Vec<(String, f32)> = vec![("time".into(), 400.0), ("feedback".into(), 60.0)];
    let mut set = |changes: &[(&str, f32)]| {
        let changes: Vec<(String, f32)> = changes.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let also = linked_sides("mod_delay", &changes, |id| held.iter().rev().find(|(k, _)| k == id).map(|(_, v)| *v));
        held.extend(changes);
        held.extend(also);
        let info = plugin_info("mod_delay").unwrap();
        let held = held.clone();
        move |id: &str| held.iter().rev().find(|(k, _)| k == id).map_or(info.param(id).unwrap().default, |(_, v)| *v)
    };
    // An old song has no right side stored.
    let v = set(&[("link", 0.0)]);
    assert_eq!((v("right_time"), v("right_feedback"), v("right_mix")), (400.0, 60.0, v("mix")));
    let v = set(&[("right_time", 100.0)]);
    assert_eq!((v("time"), v("right_time")), (400.0, 100.0));
    let v = set(&[("link", 1.0)]);
    assert_eq!((v("time"), v("right_time")), (400.0, 400.0));
    let v = set(&[("right_lpf", 900.0)]);
    assert_eq!((v("lpf"), v("right_lpf")), (900.0, 900.0));
    // A preset with the sides apart keeps both.
    let v = set(&[("time", 10.0), ("right_time", 20.0), ("link", 0.0)]);
    assert_eq!((v("time"), v("right_time")), (10.0, 20.0));
}
