//! Odd operations on AFL/PFL listening: random operation sequences with invariants checked after
//! every block, abused session settings, limits, and changes at every offset within a block.

use super::*;
use craft_audio::AudioBuffer;
use soundcraft_model::{Insert, OutputPath, SendSlot, SourceAudio, SourceId};

/// Where the engine's render buffers are and how much room they have, the listen bus's included:
/// a render that grows or replaces one shows here (the crate's way to see that the audio thread
/// allocated, as `unsafe` for a counting allocator is not allowed here).
fn places(eng: &MixEngine) -> Vec<(usize, usize)> {
    let mut out = super::tests::places(eng);
    out.extend(eng.listen.places());
    out
}

/// A tiny deterministic generator, so every failing sequence can be run again from its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

const LEVELS: [f32; 4] = [0.1, 0.2, 0.3, 0.4];
const DEVICE: usize = 4;
const MAX_BLOCK: usize = 512;

/// Four mono tracks playing a steady level each, centre, on the main mix, and the stereo path
/// "Phones" on device channels 3-4 (or the main path when `on_main`) as the AFL/PFL path.
fn session(on_main: bool) -> Session {
    let mut s = Session::default();
    s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    let path = if on_main { "Out 1-2" } else { "Phones" };
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={path}"));
    if on_main {
        // For [`operate`]: the path it sets back is the main path.
        s.edit.flags.insert("test.on_main".into());
    }
    for (i, level) in LEVELS.iter().enumerate() {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = SourceId(500 + i as u64);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![*level; 400_000]] })));
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "dc", src, 0, 0, 400_000));
    }
    s
}

/// One rendered block: the main mix's channels and the device's.
struct Block {
    main: Vec<Vec<f32>>,
    physical: Vec<Vec<f32>>,
}

fn render(eng: &mut MixEngine, s: &Session, pos: &mut i64, frames: usize, out: &mut [Vec<f32>]) -> (Block, bool) {
    let before = places(eng);
    eng.render(s, *pos, frames, out);
    let moved = places(eng) != before;
    *pos += frames as i64;
    let main = out.iter().map(|c| c[..frames].to_vec()).collect();
    let physical = eng.hardware_output().iter().map(|c| c[..frames].to_vec()).collect();
    (Block { main, physical }, moved)
}

/// What the AFL/PFL path should carry on each side once every fade and glide is over, from the
/// four tracks' solos, mutes and faders, in the mode in effect.
fn expected_bus(s: &Session) -> f32 {
    let Some(mode) = listen_mode(s) else { return 0.0 };
    let centre = soundcraft_dsp::pan::gains(0.0, PanLaw::Minus3).0;
    let sum: f32 = s
        .tracks
        .iter()
        .zip(LEVELS)
        .filter(|(t, _)| t.mixer.solo)
        .map(|(t, level)| match mode {
            ListenMode::Afl if t.mixer.mute => 0.0,
            ListenMode::Afl => level * db_to_gain(t.mixer.volume_db),
            ListenMode::Pfl => level,
        })
        .sum();
    sum * centre * db_to_gain(listen_level_db(s, mode))
}

/// One random operation of the kind a person or a script does while playing.
fn operate(rng: &mut Rng, s: &mut Session) {
    let i = rng.below(LEVELS.len());
    let t = s.tracks[i].id;
    match rng.below(10) {
        0 | 1 => {
            let tr = s.track_mut(t).unwrap();
            tr.mixer.solo = !tr.mixer.solo;
        }
        // X-OR: this one alone.
        2 => s.tracks.iter_mut().enumerate().for_each(|(j, tr)| tr.mixer.solo = j == i),
        3 => {
            let to = ["sip", "afl", "pfl", "afl+xor", "pfl+xor"][rng.below(5)];
            // As options.solo_mode does: a switch to PFL clears the solos first.
            if to.starts_with("pfl") && listen_mode(s) != Some(ListenMode::Pfl) {
                s.tracks.iter_mut().for_each(|tr| tr.mixer.solo = false);
            }
            s.edit.solo_mode = to.into();
        }
        4 => {
            let key = [AFL_LEVEL_KEY, PFL_LEVEL_KEY][rng.below(2)];
            let db = [-200.0, -144.0, -60.0, -6.0, 0.0, 6.0, 12.0, 40.0, f64::NAN, f64::INFINITY][rng.below(10)];
            s.edit.values.insert(key.into(), db);
        }
        5 => {
            let tr = s.track_mut(t).unwrap();
            tr.mixer.mute = !tr.mixer.mute;
        }
        6 => s.track_mut(t).unwrap().mixer.volume_db = [-30.0, -6.0, 0.0, 6.0][rng.below(4)],
        // The path: none, back, renamed (followed, as the command does), or deleted and made again.
        7 => {
            s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
            let on_main = s.edit.flags.contains("test.on_main");
            if rng.chance(70)
                && let Some(p) = s.outputs.iter().find(|p| if on_main { p.name == "Out 1-2" } else { p.name.starts_with("Phones") })
            {
                let name = p.name.clone();
                s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={name}"));
            }
        }
        8 => {
            if let Some(p) = s.outputs.get_mut(1) {
                let old = p.name.clone();
                p.name = if old == "Phones" { "Phones B".into() } else { "Phones".into() };
                if afl_pfl_path(s).is_some_and(|n| n.eq_ignore_ascii_case(&old)) {
                    let new = s.outputs[1].name.clone();
                    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
                    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={new}"));
                }
            }
        }
        _ => {
            if s.outputs.len() > 1 && rng.chance(50) {
                s.outputs.truncate(1);
            } else if s.outputs.len() == 1 {
                s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
            }
        }
    }
}

/// A copy of `s` with no solo at all.
fn unsoloed(s: &Session) -> Session {
    let mut b = s.clone();
    b.tracks.iter_mut().for_each(|t| t.mixer.solo = false);
    b
}

/// Random operations, a block of random length after each. After every block: every sample is
/// finite and the render made or grew no buffer; on a path of its own the main mix is sample for sample
/// the one of the same session with no solo (while the mode listens); after a quiet stretch the path
/// carries exactly the listened tracks, and on the main path it has taken the main mix's place.
#[test]
fn random_operations_keep_the_listen_invariants() {
    let mut heard_checks = 0usize;
    for on_main in [false, true] {
        for seed in 1..=100u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut s = session(on_main);
            let (mut a, mut b) = (MixEngine::new(48_000.0, MAX_BLOCK), MixEngine::new(48_000.0, MAX_BLOCK));
            a.set_hardware_channels(DEVICE);
            b.set_hardware_channels(DEVICE);
            let (mut out_a, mut out_b) = (vec![vec![0.0; MAX_BLOCK]; 2], vec![vec![0.0; MAX_BLOCK]; 2]);
            let (mut pos_a, mut pos_b) = (0i64, 0i64);
            // Warm up: every track soloed, in both listen modes, so every buffer has its room.
            for mode in ["afl", "pfl", "sip"] {
                s.edit.solo_mode = mode.into();
                s.tracks.iter_mut().for_each(|t| t.mixer.solo = true);
                for _ in 0..2 {
                    render(&mut a, &s, &mut pos_a, MAX_BLOCK, &mut out_a);
                    render(&mut b, &unsoloed(&s), &mut pos_b, MAX_BLOCK, &mut out_b);
                }
            }
            s.tracks.iter_mut().for_each(|t| t.mixer.solo = false);
            let mut listening_for = 0usize;
            for op in 0..200 {
                operate(&mut rng, &mut s);
                let plain_s = unsoloed(&s);
                // Frames since the mode began to listen: the fades it brings (8 ms at most) are over after 1024.
                if listen_mode(&s).is_none() {
                    listening_for = 0;
                }
                let quiet = op % 20 == 19;
                let blocks: Vec<usize> = if quiet { vec![MAX_BLOCK; 3] } else { vec![1 + rng.below(MAX_BLOCK)] };
                for frames in blocks {
                    let (got, moved) = render(&mut a, &s, &mut pos_a, frames, &mut out_a);
                    let (plain, _) = render(&mut b, &plain_s, &mut pos_b, frames, &mut out_b);
                    let what = format!("main {on_main} seed {seed} op {op} frames {frames} mode {} path {:?}", s.edit.solo_mode, afl_pfl_path(&s));
                    assert!(!moved, "{what}: the render made or grew a buffer");
                    assert!(got.main.iter().chain(&got.physical).flatten().all(|x| x.is_finite()), "{what}: not finite");
                    if !on_main && listening_for >= 1024 {
                        assert_eq!(got.main, plain.main, "{what}: the main mix moved");
                    }
                    if listen_mode(&s).is_some() {
                        listening_for += frames;
                    }
                }
                if quiet {
                    let (got, _) = render(&mut a, &s, &mut pos_a, MAX_BLOCK, &mut out_a);
                    let (plain, _) = render(&mut b, &plain_s, &mut pos_b, MAX_BLOCK, &mut out_b);
                    let want = expected_bus(&s);
                    let what = format!("main {on_main} seed {seed} op {op} mode {} path {:?}", s.edit.solo_mode, afl_pfl_path(&s));
                    let listened = listen_mode(&s).is_some() && s.tracks.iter().any(|t| t.mixer.solo);
                    heard_checks += usize::from(listened);
                    // Every frame of the block, on both sides.
                    let all_near = |c: &[Vec<f32>], want: f32| c.iter().flatten().all(|x| (x - want).abs() < 1e-4);
                    if on_main && listened {
                        assert!(all_near(&got.main, want), "{what}: the main path carries {:?}, the listened tracks {want}", got.main[0].last());
                    } else if on_main && listen_mode(&s).is_some() {
                        assert_eq!(got.main, plain.main, "{what}: nothing listened, the main mix as it is");
                    } else if !on_main {
                        let want = if s.outputs.len() > 1 { want } else { 0.0 };
                        assert!(
                            all_near(&got.physical[2..4], want),
                            "{what}: the path carries {:?}, the listened tracks {want}",
                            got.physical[2].last()
                        );
                        assert!(got.physical[..2].iter().flatten().all(|x| *x == 0.0), "{what}: the main path's own channels");
                    }
                }
            }
        }
    }
    // Not vacuous: many quiet checks had listened solos to hear.
    assert!(heard_checks > 200, "only {heard_checks} quiet checks heard a solo");
}

/// A plugin that delays its input by `latency` samples, and says so.
struct Latent(Box<dyn soundcraft_dsp::Plugin>, usize, Vec<std::collections::VecDeque<f32>>);

impl soundcraft_dsp::Plugin for Latent {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
        self.2 = vec![std::iter::repeat_n(0.0, self.1).collect(); ch];
    }
    fn reset(&mut self) {
        self.0.reset();
        self.2.iter_mut().for_each(|line| line.iter_mut().for_each(|x| *x = 0.0));
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        for (c, line) in io.iter_mut().zip(&mut self.2) {
            for x in c.iter_mut().take(frames) {
                line.push_back(*x);
                *x = line.pop_front().unwrap_or(0.0);
            }
        }
    }
    fn latency(&self) -> usize {
        self.1
    }
}

/// Random routing and structure changes (folders, auxes, sends, VCAs, inserts, delay compensation,
/// the device's channels, the path's width) with solos in every mode: nothing panics, every sample
/// stays finite, and the device's channels are what it has.
#[test]
fn random_routing_and_structure_changes_stay_finite() {
    let formats = [ChannelFormat::Mono, ChannelFormat::Stereo, ChannelFormat::Surround51, ChannelFormat::Atmos916];
    for seed in 1..=60u64 {
        let mut rng = Rng(seed.wrapping_mul(0xD1B5_4A32_D192_ED03) | 1);
        let mut s = session(false);
        let bus = s.add_bus("B", ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
        let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
        let mut device = DEVICE;
        eng.set_hardware_channels(device);
        let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
        let mut pos = 0i64;
        for op in 0..150 {
            let ids: Vec<TrackId> = s.tracks.iter().map(|t| t.id).collect();
            let t = ids[rng.below(ids.len())];
            match rng.below(12) {
                0 => {
                    let to = [Route::Main, Route::Bus(bus), Route::Hardware("Phones".into()), Route::None][rng.below(4)].clone();
                    if t != aux {
                        s.track_mut(t).unwrap().mixer.output = to;
                    }
                }
                1 => {
                    let send = SendSlot { level_db: 0.0, pre_fader: rng.chance(50), ..SendSlot::new(Route::Bus(bus)) };
                    s.track_mut(t).unwrap().mixer.sends[0] = rng.chance(70).then_some(send);
                }
                2 => s.track_mut(t).unwrap().folder = rng.chance(50).then_some(folder),
                3 => s.track_mut(folder).unwrap().mixer.input = [Route::Bus(bus), Route::None, Route::Hardware("In 1".into())][rng.below(3)].clone(),
                4 => s.track_mut(t).unwrap().mixer.vca = rng.chance(50).then_some(vca.0),
                5 => {
                    let mut comp = Insert::new("compressor");
                    comp.params.insert("lookahead".into(), [0.0, 1.0, 5.0, 20.0][rng.below(4)]);
                    comp.params.insert("ratio".into(), 1.0);
                    s.track_mut(t).unwrap().mixer.inserts[0] = rng.chance(70).then_some(comp);
                }
                6 => s.edit.delay_compensation = !s.edit.delay_compensation,
                7 => {
                    device = [1, 2, 4, 8, 18, 1024][rng.below(6)];
                    eng.set_hardware_channels(device);
                }
                8 => s.outputs[1].format = formats[rng.below(formats.len())],
                9 => {
                    let added = s.add_track(
                        [TrackKind::Audio, TrackKind::Midi, TrackKind::Instrument, TrackKind::Aux][rng.below(4)],
                        ChannelFormat::Stereo,
                        None,
                    );
                    s.track_mut(added).unwrap().mixer.solo = rng.chance(50);
                }
                10 => {
                    if s.tracks.len() > 6 {
                        s.tracks.retain(|x| x.id != t || x.id == aux || x.id == folder || x.id == vca);
                    }
                }
                _ => {
                    s.edit.solo_mode = ["sip", "afl", "pfl", "afl+xor"][rng.below(4)].into();
                    s.tracks.iter_mut().for_each(|x| x.mixer.solo = rng.chance(40));
                }
            }
            for _ in 0..2 {
                let frames = 1 + rng.below(MAX_BLOCK);
                eng.render(&s, pos, frames, &mut out);
                pos += frames as i64;
                assert_eq!(eng.hardware_output().len(), device.min(MAX_HARDWARE_CHANNELS), "seed {seed} op {op}");
                let finite = out.iter().chain(eng.hardware_output()).all(|c| c[..frames].iter().all(|x| x.is_finite()));
                assert!(finite, "seed {seed} op {op}: not finite");
            }
        }
    }
}

/// Settings a hand-edited or older session can hold: a path name no output has, one wider than the
/// device, a stored mode in any spelling, levels out of range or not numbers. It opens, plays as
/// SIP or clamps, and never panics or puts out anything but finite samples.
#[test]
fn abused_session_settings_open_clamp_and_play() {
    let cases: [(&str, &str, f64); 8] = [
        ("Nowhere", "afl", 0.0),
        ("Phones", "AFL", 0.0),
        ("Phones", "afl+xor+junk", 1e300),
        ("Phones", "pfl+", -1e300),
        ("Phones", "", f64::NAN),
        ("Phones", "pfl", f64::INFINITY),
        ("", "afl", f64::NEG_INFINITY),
        ("Wide", "pfl", 12.000_001),
    ];
    for (path, mode, db) in cases {
        let mut s = session(false);
        s.outputs.push(OutputPath { name: "Wide".into(), first_channel: 0, format: ChannelFormat::Atmos916 });
        s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={path}"));
        s.edit.solo_mode = mode.into();
        s.edit.values.insert(AFL_LEVEL_KEY.into(), db);
        s.edit.values.insert(PFL_LEVEL_KEY.into(), db);
        s.tracks.iter_mut().for_each(|t| t.mixer.solo = true);
        for m in [ListenMode::Afl, ListenMode::Pfl] {
            let level = listen_level_db(&s, m);
            assert!(level.is_finite() && (LISTEN_LEVEL_RANGE_DB.0..=LISTEN_LEVEL_RANGE_DB.1).contains(&level), "{path} {mode} {db}: {level}");
        }
        let effective = listen_mode(&s);
        if path == "Nowhere" || path.is_empty() || !matches!(mode.split('+').next(), Some("afl" | "pfl")) {
            assert_eq!(effective, None, "{path} {mode}: plays as SIP");
        }
        let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
        eng.set_hardware_channels(DEVICE);
        let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
        for b in 0..4 {
            eng.render(&s, b * MAX_BLOCK as i64, MAX_BLOCK, &mut out);
            assert!(out.iter().chain(eng.hardware_output()).flatten().all(|x| x.is_finite()), "{path} {mode} {db}");
        }
    }
}

/// Every track soloed on a device of the most channels there are, with the path on its last pair
/// or 16 channels wide; and a latency longer than the delay lines' first room on a soloed track and
/// on the master. The bus stays finite, in step with the main mix, and on its channels only.
#[test]
fn every_track_soloed_at_the_limits() {
    // The path on the device's last pair, 64 tracks all soloed.
    let mut s = session(false);
    for _ in 0..60 {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().mixer.solo = true;
    }
    s.tracks.iter_mut().for_each(|t| t.mixer.solo = true);
    s.edit.solo_mode = "afl".into();
    s.outputs[1].first_channel = (MAX_HARDWARE_CHANNELS - 2) as u16;
    let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
    eng.set_hardware_channels(MAX_HARDWARE_CHANNELS);
    let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
    for b in 0..4 {
        eng.render(&s, b * MAX_BLOCK as i64, MAX_BLOCK, &mut out);
    }
    let hw = eng.hardware_output();
    let want = expected_bus(&s);
    assert!((hw[MAX_HARDWARE_CHANNELS - 2][MAX_BLOCK - 1] - want).abs() < 1e-3, "{} {want}", hw[MAX_HARDWARE_CHANNELS - 2][MAX_BLOCK - 1]);
    assert!(hw[..MAX_HARDWARE_CHANNELS - 2].iter().flatten().all(|x| *x == 0.0), "nothing on the other channels");

    // A 16-channel path, every track soloed in PFL.
    s.outputs[1] = OutputPath { name: "Phones".into(), first_channel: 0, format: ChannelFormat::Atmos916 };
    s.outputs[0].first_channel = 16;
    s.edit.solo_mode = "pfl".into();
    eng.set_hardware_channels(18);
    for b in 4..8 {
        eng.render(&s, b * MAX_BLOCK as i64, MAX_BLOCK, &mut out);
        assert!(eng.hardware_output().iter().flatten().all(|x| x.is_finite()));
    }
    assert!(eng.listen_peaks().iter().take(2).all(|p| *p > 0.1), "{:?}", eng.listen_peaks());

    // Latencies far beyond the lines' first room, on a soloed track and on the master: an impulse
    // on the path lands where it lands on the main mix.
    let mut s = Session::default();
    s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Phones"));
    s.edit.solo_mode = "afl".into();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let plain = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    let mut imp = vec![0.0; 96_000];
    imp[3000] = 1.0;
    s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![imp] })));
    for track in [t, plain] {
        let id = s.new_clip_id();
        let tr = s.track_mut(track).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "imp", SourceId(77), 0, 0, 96_000));
        tr.mixer.solo = true;
    }
    let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
    eng.set_external_instances(true);
    eng.set_hardware_channels(DEVICE);
    for (track, slot_ch, latency) in [(t, 1, 10_000), (master, 2, 7_000)] {
        s.track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:test.latent"));
        let mut latent = Latent(soundcraft_dsp::create("gain").unwrap(), latency, Vec::new());
        soundcraft_dsp::Plugin::prepare(&mut latent, 48_000.0, MAX_BLOCK, slot_ch);
        eng.adopt(vec![PreparedInstance { track, slot: 0, id: "clap:test.latent".into(), ch: slot_ch, plugin: Box::new(latent) }]);
    }
    let (mut main, mut path) = (Vec::new(), Vec::new());
    for b in 0..80 {
        eng.render(&s, b * MAX_BLOCK as i64, MAX_BLOCK, &mut out);
        main.extend_from_slice(&out[0][..MAX_BLOCK]);
        path.extend_from_slice(&eng.hardware_output()[2][..MAX_BLOCK]);
    }
    let peak = |c: &[f32]| c.iter().enumerate().fold((0, 0.0f32), |(at, top), (i, x)| if x.abs() > top { (i, x.abs()) } else { (at, top) }).0;
    assert!(peak(&main) > 3000 + 10_000, "the main mix waits for the latencies: {} (latency {})", peak(&main), eng.latency);
    assert_eq!(peak(&path), peak(&main), "the bus waits as long");
    assert!(path.iter().all(|x| x.is_finite()));
}

/// A mode switch, a path change and a level change landing at every offset within a block (blocks
/// of every length from 1 to 64 frames): the path and the main mix never step by more than a fade
/// allows, whichever frame the change comes on.
#[test]
fn changes_at_every_offset_within_a_block_never_click() {
    for frames in 1..=64usize {
        for on_main in [false, true] {
            let mut s = session(on_main);
            s.edit.solo_mode = "afl".into();
            s.tracks[0].mixer.solo = true;
            let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
            eng.set_hardware_channels(DEVICE);
            let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
            let (mut main, mut path, mut pos) = (Vec::new(), Vec::new(), 0i64);
            let mut run = |s: &Session, n: usize, eng: &mut MixEngine, main: &mut Vec<f32>, path: &mut Vec<f32>| {
                for _ in 0..n {
                    eng.render(s, pos, frames, &mut out);
                    pos += frames as i64;
                    main.extend_from_slice(&out[0][..frames]);
                    path.extend_from_slice(&eng.hardware_output()[2][..frames]);
                }
            };
            let settle = 2048 / frames + 1;
            run(&s, settle, &mut eng, &mut main, &mut path);
            for change in 0..5 {
                match change {
                    0 => s.edit.solo_mode = "sip".into(),
                    1 => s.edit.solo_mode = "afl".into(),
                    2 => {
                        s.edit.values.insert(AFL_LEVEL_KEY.into(), -12.0);
                    }
                    3 => s.tracks[1].mixer.solo = true,
                    _ => {
                        s.tracks.iter_mut().for_each(|t| t.mixer.solo = false);
                    }
                }
                run(&s, settle, &mut eng, &mut main, &mut path);
            }
            // Steady levels: a fade moves at most the whole mix's level over FADE frames.
            let full: f32 = LEVELS.iter().sum::<f32>() * 0.71 + 0.05;
            for (name, c) in [("main", &main), ("path", &path)] {
                let start = settle * frames;
                let step = c[start..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
                // SIP mutes a track in one block, as the mixer always has; that step is not ours, so
                // the path only on its own channels and the main mix only on the main path.
                if name == "main" && !on_main {
                    continue;
                }
                let allowed = if name == "main" { full } else { full / LISTEN_FADE as f32 * 4.0 };
                assert!(step <= allowed, "frames {frames} main path {on_main}: {name} steps by {step}");
            }
        }
    }
}

/// Recording, a punch, a seek and a loop while soloed: nothing panics, every sample is finite, and
/// an offline bounce and a track's pre-fader render in AFL are what they are without the solos.
#[test]
fn recording_punching_and_offline_renders_while_soloed() {
    let mut s = session(false);
    s.edit.solo_mode = "afl".into();
    let armed = s.tracks[0].id;
    let tr = s.track_mut(armed).unwrap();
    (tr.mixer.record_arm, tr.mixer.input, tr.mixer.solo) = (true, Route::Hardware("In 1".into()), true);
    s.tracks[2].mixer.solo = true;
    let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
    eng.set_hardware_channels(DEVICE);
    eng.input = vec![vec![0.25; MAX_BLOCK]];
    let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
    eng.recording = true;
    eng.punch = Some(Range::new(1000, 4000));
    for pos in [0i64, 512, 1024, 3800, 4096, 512, 0, 9000] {
        eng.render(&s, pos, MAX_BLOCK, &mut out);
        assert!(out.iter().chain(eng.hardware_output()).flatten().all(|x| x.is_finite()), "at {pos}");
        if pos == 512 {
            eng.reset();
        }
    }
    let range = Range::new(0, 4096);
    assert_eq!(render_range(&s, range, 1024), render_range(&unsoloed(&s), range, 1024), "a bounce is the full mix");
    let pre = render_track_pre_fader(&s, s.tracks[2].id, range);
    let plain = render_track_pre_fader(&unsoloed(&s), s.tracks[2].id, range);
    assert_eq!(pre.audio, plain.audio, "a track's own render doesn't hear the solos");
}

/// Switching between AFL and PFL with solos held (also back again within the fade, and with a
/// track whose alignment is longer than a fade), at blocks of every length from 1 to 512 frames,
/// on a moving signal: the path neither steps nor drops out.
#[test]
fn switches_between_afl_and_pfl_with_solos_held_never_click_or_drop_out() {
    let mut s = Session::default();
    s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Phones"));
    s.edit.solo_mode = "pfl".into();
    let tone: Vec<f32> = (0..400_000).map(|i| 0.4 * (i as f32 * 2.0 * std::f32::consts::PI * 50.0 / 48_000.0).sin()).collect();
    s.pool.insert(SourceId(61), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let bus = s.add_bus("Fx", ChannelFormat::Stereo);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(61), 0, 0, 400_000));
    (tr.mixer.volume_db, tr.mixer.solo) = (-20.0, true);
    tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(bus)) });
    // A track 20 ms late: the tone's strip waits as long, longer than a fade.
    let late = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 20.0);
    comp.params.insert("ratio".into(), 1.0);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(comp);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let a = s.track_mut(aux).unwrap();
    (a.mixer.input, a.mixer.volume_db, a.mixer.solo) = (Route::Bus(bus), -20.0, true);
    let mut eng = MixEngine::new(48_000.0, MAX_BLOCK);
    eng.set_hardware_channels(DEVICE);
    let mut out = vec![vec![0.0; MAX_BLOCK]; 2];
    let (mut path, mut pos) = (Vec::new(), 0i64);
    let lengths = [1usize, 7, 32, 100, 512, 3, 64, 333];
    let mut k = 0;
    // (frames to play first, the mode to switch to then); a switch back inside the fade, too.
    let plan = [(8000, "afl"), (100, "pfl"), (6000, "afl"), (6000, "pfl"), (40, "afl"), (6000, "pfl"), (6000, "")];
    for (play, then) in plan {
        let mut left = play;
        while left > 0 {
            let frames = lengths[k % lengths.len()].min(left);
            k += 1;
            eng.render(&s, pos, frames, &mut out);
            pos += frames as i64;
            path.extend_from_slice(&eng.hardware_output()[2][..frames]);
            left -= frames;
        }
        if !then.is_empty() {
            s.edit.solo_mode = then.into();
        }
    }
    let from = 4000;
    let step = path[from..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.02, "a step of {step}");
    // Never a dropout: every half cycle of the tone carries it, at the AFL level at least.
    let quietest =
        path[from..].chunks(480).filter(|c| c.len() == 480).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / 480.0).sqrt()).fold(f32::MAX, f32::min);
    assert!(quietest > 0.01, "a dropout: rms {quietest}");
}
