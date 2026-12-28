use super::tools::{MutateValues, Mutation, Slicing, pad_name, slices, stretch, tempo, variants};
use super::*;
use crate::SampleBuffer;

const SR: f32 = 48_000.0;

/// A steady sample, `frames` long.
fn flat(frames: usize, level: f32) -> Arc<dyn SampleSource> {
    Arc::new(SampleBuffer { sample_rate: SR, channels: vec![vec![level; frames]] })
}

fn mug() -> DaftMug {
    let mut m = DaftMug::new();
    m.set_offline(true);
    m.prepare(SR, 256, 2);
    assert!(m.set_param("global_limiter", 0.0));
    m
}

/// `blocks` blocks of the left channel.
fn run(m: &mut DaftMug, blocks: usize) -> Vec<f32> {
    let mut io = vec![vec![0.0; 256]; 2];
    let mut out = Vec::new();
    for _ in 0..blocks {
        m.process(&mut io, 256);
        out.extend_from_slice(&io[0]);
    }
    out
}

fn sounding(m: &DaftMug, pad: usize) -> u32 {
    m.live.pad(pad).0
}

#[test]
fn every_parameter_has_an_id_of_its_own() {
    let mut ids: Vec<&str> = INFO.params.iter().map(|p| p.id).collect();
    assert_eq!(ids.len(), PADS * params::PER_PAD + 6);
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(index_of(id), Some(i), "{id}");
    }
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), INFO.params.len());
    assert_eq!(pad_param(8, "gain").map(|p| p.id), Some("pad09_gain"));
    assert_eq!(pad_param(16, "gain"), None);
    assert_eq!(pad_of("pad16_eq4_range"), Some((15, "eq4_range")));
    for bad in ["pad00_gain", "pad17_gain", "pad1_gain", "pad01", "gain", "", "pad01_nope", "global_nope"] {
        assert_eq!(index_of(bad), None, "{bad}");
    }
    assert!(whole("pad03_note") && whole("global_maxvoices") && !whole("pad03_gain"));
    // The defaults of the plug-in.
    let m = DaftMug::new();
    assert_eq!((m.param("pad16_note"), m.param("pad01_rv_wet"), m.param("global_ceiling")), (Some(51.0), Some(30.0), Some(-0.3)));
}

#[test]
fn a_pad_plays_on_its_note_after_the_limiters_delay() {
    let mut m = mug();
    assert!(run(&mut m, 2).iter().all(|x| *x == 0.0));
    m.set_pad(3, Some(flat(4800, 0.5)));
    m.note_on(10, 38, 127);
    assert!(run(&mut m, 4).iter().all(|x| *x == 0.0), "another pad's note");
    m.note_on(10, 39, 127);
    let out = run(&mut m, 24);
    let start = out.iter().position(|x| *x != 0.0).unwrap();
    assert!((start as i64 - 10 - m.latency() as i64).abs() <= 1, "{start}");
    assert!((out[2000] - 0.5).abs() < 1.0e-3);
    assert_eq!(out[5100], 0.0, "played to its end");
    // Velocity, volume and pan.
    m.set_param("pad04_gain", -6.0206);
    m.set_param("pad04_pan", 1.0);
    run(&mut m, 200);
    m.note_on(0, 39, 64);
    let out = run(&mut m, 8);
    assert!(out[1500].abs() < 1.0e-3, "all of it on the right: {}", out[1500]);
    m.set_param("pad04_pan", 0.0);
    m.set_param("pad04_velsens", 0.0);
    run(&mut m, 200);
    m.note_on(0, 39, 1);
    assert!((run(&mut m, 8)[1500] - 0.25).abs() < 2.0e-3);
}

#[test]
fn modes_play_as_they_should() {
    let mut m = mug();
    m.set_pad(0, Some(flat(48_000, 0.5)));
    // One shot: the key does not matter.
    m.note_on(0, 36, 100);
    m.note_off(20, 36);
    run(&mut m, 20);
    assert_eq!(sounding(&m, 0), 1);
    m.all_notes_off();
    run(&mut m, 4);
    assert_eq!(sounding(&m, 0), 0, "silenced");
    // Gate: it does.
    m.set_param("pad01_mode", 1.0);
    m.note_on(0, 36, 100);
    run(&mut m, 4);
    assert_eq!(sounding(&m, 0), 1);
    m.note_off(0, 36);
    run(&mut m, 8);
    assert_eq!(sounding(&m, 0), 0);
    // Retrigger: one at a time.
    m.set_param("pad01_mode", 2.0);
    for _ in 0..3 {
        m.note_on(0, 36, 100);
        run(&mut m, 2);
    }
    assert_eq!(sounding(&m, 0), 1);
    m.all_notes_off();
    run(&mut m, 4);
    // Loop: on and on, until the key goes up.
    m.set_pad(0, Some(flat(2000, 0.5)));
    m.set_param("pad01_mode", 3.0);
    m.note_on(0, 36, 127);
    let out = run(&mut m, 100);
    assert!(out[1000..].iter().all(|x| (*x - 0.5).abs() < 0.01), "no gap at the seam");
    m.note_off(0, 36);
    run(&mut m, 8);
    assert_eq!(sounding(&m, 0), 0);
}

#[test]
fn voices_are_limited_and_choked() {
    let mut m = mug();
    for pad in 0..3 {
        m.set_pad(pad, Some(flat(480_000, 0.1)));
    }
    let hit = |m: &mut DaftMug, note: u8| {
        m.note_on(0, note, 100);
        run(m, 2);
    };
    (0..12).for_each(|_| hit(&mut m, 36));
    assert_eq!(sounding(&m, 0), 8, "eight of a pad");
    m.set_param("global_voicesperpad", 2.0);
    m.set_param("global_maxvoices", 3.0);
    m.reset();
    (0..4).for_each(|_| hit(&mut m, 36));
    (0..4).for_each(|_| hit(&mut m, 37));
    assert_eq!((sounding(&m, 0), sounding(&m, 1)), (1, 2), "the oldest went");
    m.set_param("global_steal", 2.0);
    hit(&mut m, 38);
    assert_eq!(sounding(&m, 2), 0, "the new one is ignored");
    m.reset();
    m.set_param("pad01_choke", 2.0);
    m.set_param("pad02_choke", 2.0);
    hit(&mut m, 36);
    hit(&mut m, 38);
    hit(&mut m, 37);
    assert_eq!([0, 1, 2].map(|p| sounding(&m, p)), [0, 1, 1], "the closed hat cuts the open one");
}

#[test]
fn a_chromatic_pad_plays_the_keys_no_pad_has() {
    let mut m = mug();
    let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
    m.set_pad(0, Some(Arc::new(SampleBuffer { sample_rate: SR, channels: vec![ramp] })));
    m.set_pad(1, Some(flat(48_000, 0.5)));
    m.set_param("pad01_chromatic", 1.0);
    m.note_on(0, 37, 127);
    run(&mut m, 2);
    assert_eq!((sounding(&m, 0), sounding(&m, 1)), (0, 1));
    m.reset();
    m.note_on(0, 48, 127);
    let out = run(&mut m, 20);
    let at = 4000;
    let slope = (out[at + 100] - out[at]) / 100.0 * 48_000.0;
    assert!((slope - 2.0).abs() < 0.01, "an octave up is twice as fast: {slope}");
}

#[test]
fn a_region_plays_forwards_and_backwards() {
    let mut m = mug();
    let ramp: Vec<f32> = (0..10_000).map(|i| i as f32 / 10_000.0).collect();
    m.set_pad(0, Some(Arc::new(SampleBuffer { sample_rate: SR, channels: vec![ramp] })));
    m.set_param("pad01_start", 0.5);
    m.set_param("pad01_end", 0.8);
    let late = m.latency();
    m.note_on(0, 36, 127);
    let out = run(&mut m, 16);
    assert!((out[late + 1000] - 0.6).abs() < 2.0e-3 && out[late + 3100] == 0.0);
    m.set_param("pad01_reverse", 1.0);
    run(&mut m, 200);
    m.note_on(0, 36, 127);
    let out = run(&mut m, 16);
    assert!((out[late + 1000] - 0.7).abs() < 2.0e-3, "{}", out[late + 1000]);
}

#[test]
fn the_limiter_keeps_the_ceiling_and_its_delay() {
    let mut m = mug();
    let late = m.latency();
    m.set_param("global_limiter", 1.0);
    m.set_param("global_ceiling", -3.0);
    assert_eq!(m.latency(), late);
    m.set_param("pad01_gain", 12.0);
    m.set_pad(0, Some(flat(48_000, 0.9)));
    m.note_on(0, 36, 127);
    let most = run(&mut m, 60).iter().fold(0f32, |m, x| m.max(x.abs()));
    assert!((most - db_to_gain(-3.0)).abs() < 1.0e-3, "{most}");
    assert!(m.gain_reduction_db() < -10.0);
}

#[test]
fn a_reverb_is_heard_after_the_sample_and_only_when_chosen() {
    let late_level = |kind: f32, response: bool| {
        let mut m = mug();
        m.set_pad(0, Some(flat(500, 0.8)));
        if response {
            m.set_pad_response(0, Some(flat(24_000, 0.3)));
        }
        m.set_param("pad01_rv_type", kind);
        m.set_param("pad01_rv_wet", 100.0);
        m.note_on(0, 36, 127);
        run(&mut m, 60)[5000..9000].iter().map(|x| x.abs()).sum::<f32>() / 4000.0
    };
    assert_eq!(late_level(0.0, true), 0.0);
    for (kind, name) in REVERBS.iter().enumerate().take(5).skip(1) {
        assert!(late_level(kind as f32, false) > 1.0e-4, "{name}");
    }
    assert_eq!(late_level(5.0, false), 0.0, "no response of one's own yet");
    assert!(late_level(5.0, true) > 1.0e-3);
}

#[test]
fn in_real_time_a_reverb_comes_from_the_instruments_thread() {
    let mut m = DaftMug::new();
    m.prepare(SR, 256, 2);
    m.set_track(77_001);
    assert!(live(77_001).is_some());
    m.set_pad(0, Some(flat(500, 0.8)));
    m.set_param("pad01_rv_type", 2.0);
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !run(&mut m, 1).is_empty() && std::time::Instant::now() < limit {
        m.note_on(0, 36, 127);
        if run(&mut m, 40)[5000..].iter().any(|x| x.abs() > 1.0e-4) {
            drop(m);
            assert!(live(77_001).is_none());
            return;
        }
    }
    panic!("the reverb never came");
}

#[test]
fn what_is_listened_to_is_not_set() {
    let mut m = mug();
    let ramp: Vec<f32> = (0..10_000).map(|i| i as f32 / 10_000.0).collect();
    m.set_pad(0, Some(Arc::new(SampleBuffer { sample_rate: SR, channels: vec![ramp] })));
    let live = Arc::clone(&m.live);
    live.preview_region(0, Some((0.5, 0.6)));
    m.note_on(0, 36, 127);
    let late = m.latency();
    assert!((run(&mut m, 8)[late + 500] - 0.55).abs() < 2.0e-3);
    live.preview_region(0, None);
    live.preview_variant(0, Some(&MutateValues { gain_db: -60.0, ..MutateValues::default() }));
    run(&mut m, 200);
    m.note_on(0, 36, 127);
    assert!(run(&mut m, 8).iter().all(|x| x.abs() < 1.0e-3));
    live.preview_variant(0, None);
    assert_eq!((m.param("pad01_start"), m.param("pad01_gain")), (Some(0.0), Some(0.0)));
    // A note that is learned is not played.
    m.reset();
    live.learn(Some(4));
    m.note_on(0, 36, 100);
    run(&mut m, 1);
    assert_eq!((live.take_learned(), live.take_learned(), sounding(&m, 0)), (Some((4, 36)), None, 0));
    m.note_on(0, 36, 100);
    run(&mut m, 1);
    assert_eq!(sounding(&m, 0), 1);
}

#[test]
fn slices_begin_where_the_hits_do() {
    // Four hits a quarter of a second apart.
    let frames = 48_000;
    let mut noise = 1u32;
    let x: Vec<f32> = (0..frames)
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (noise as f32 / u32::MAX as f32 * 2.0 - 1.0) * (-((i % 12_000) as f32) / 1500.0).exp()
        })
        .collect();
    let found = slices(&x, &x, 48_000.0, Slicing::Hits { sensitivity: 0.5, min_ms: 60.0, snap: true }, 16);
    assert_eq!(found[0], 0, "the first is there though nothing comes before it");
    for want in [12_000usize, 24_000, 36_000] {
        assert!(found.iter().any(|f| f.abs_diff(want) < 300), "{found:?}");
    }
    assert_eq!(found.len(), 4, "{found:?}");
    let late: Vec<f32> = std::iter::repeat_n(0.0, 6_000).chain(x.iter().copied()).collect();
    assert!(slices(&late, &late, 48_000.0, Slicing::Hits { sensitivity: 0.5, min_ms: 60.0, snap: true }, 16)[0] > 5_000, "silence is no slice");
    assert_eq!(slices(&x, &x, 48_000.0, Slicing::Even(4), 16), [0, 12_000, 24_000, 36_000]);
    assert_eq!(slices(&x, &x, 48_000.0, Slicing::Even(40), 2).len(), 2);
    assert_eq!(slices(&[], &[], 48_000.0, Slicing::Even(4), 16), [0]);
}

#[test]
fn variants_spread_and_repeat() {
    let base = MutateValues { reverb: 0.5, ..MutateValues::default() };
    let how = Mutation { amount: 1.0, ..Mutation::default() };
    let all = variants(&base, &how, 16, 7);
    assert_eq!((all.len(), all[0]), (16, base));
    assert_eq!(all, variants(&base, &how, 16, 7));
    assert_ne!(all, variants(&base, &how, 16, 8));
    for v in &all[1..] {
        assert!(v.pitch.abs() <= 1.0 && v.pan.abs() <= 0.5 && v.gain_db == 0.0 && (0.0..=40.0).contains(&v.attack_ms), "{v:?}");
    }
    let mut pitches: Vec<f32> = all[1..].iter().map(|v| v.pitch).collect();
    pitches.sort_by(f32::total_cmp);
    assert!(pitches.windows(2).all(|w| w[0] < w[1]), "no two alike");
    assert_eq!(variants(&base, &Mutation { amount: 0.0, ..how }, 4, 1), vec![base; 4]);
}

#[test]
fn a_loop_has_a_tempo_and_takes_another() {
    // 100 beats a minute for eight beats.
    let beat = 28_800;
    let mut noise = 1u32;
    let x: Vec<f32> = (0..beat * 8)
        .map(|i| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (noise as f32 / u32::MAX as f32 - 0.5) * (-((i % beat) as f32) / 900.0).exp()
        })
        .collect();
    let (bpm, _) = tempo(&x, &x, 48_000.0).unwrap();
    assert!((bpm - 100.0).abs() < 1.0, "{bpm}");
    assert_eq!(tempo(&x[..20_000], &x[..20_000], 48_000.0), None);

    let tone: Vec<f32> = (0..96_000).map(|i| (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin()).collect();
    let out = stretch(&[tone.clone(), tone], 48_000.0, 1.25).unwrap();
    assert_eq!((out.len(), out[0].len()), (2, 120_000));
    let crossings = out[0][10_000..58_000].windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    assert!((435..=445).contains(&crossings), "the pitch stays: {crossings}");
    assert_eq!(stretch(&[vec![0.0; 1000]], 48_000.0, 3.0), None);
}

#[test]
fn file_names_become_pad_names() {
    assert_eq!(pad_name("kick_heavy-01"), "Kick heavy 01");
    assert_eq!(pad_name("  été__2 "), "Été 2");
    assert_eq!(pad_name("--"), "Sample");
}

#[test]
fn a_bad_sample_does_not_stay_in_the_sound() {
    let mut m = mug();
    for (what, v) in
        [("fx_delay_mix", 100.0), ("fx_chorus_mix", 100.0), ("fx_sat_mode", 1.0), ("eq1_gain", 12.0), ("rv_type", 1.0), ("fx_crush_mix", 50.0)]
    {
        m.set_param(&format!("pad01_{what}"), v);
    }
    m.set_pad(0, Some(Arc::new(SampleBuffer { sample_rate: f32::NAN, channels: vec![vec![f32::NAN, f32::INFINITY, 1.0e30, 0.5], vec![1.0]] })));
    m.note_on(0, 36, 127);
    assert!(run(&mut m, 50).iter().all(|x| x.is_finite()));
    m.set_pad(0, Some(flat(1000, 0.5)));
    m.note_on(0, 36, 127);
    assert!(run(&mut m, 8).iter().any(|x| x.abs() > 0.1));
}
