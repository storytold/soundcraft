//! The player sounds the same with tracks rendered ahead on helper threads as on one thread.
use super::*;
use soundcraft_mix::{AheadConfig, leave_priority};
use soundcraft_model::{ChannelFormat, Clip, Insert, Route, Session, SourceAudio, SourceId, TrackKind};
use std::time::{Duration, Instant};

const RATE: i64 = 48_000;

fn noise(seed: u32, n: usize) -> Vec<f32> {
    let mut x = seed.wrapping_mul(2_654_435_761).max(1);
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32) - 0.5
        })
        .collect()
}

/// Four tracks with effects, some with latency and tails.
fn song() -> (Session, Vec<TrackId>) {
    let mut s = Session::default();
    let effects: [&[&str]; 4] = [&["eq_7band", "compressor"], &["maximizer"], &["plate_reverb"], &["mod_delay"]];
    let ids = effects.into_iter().enumerate().map(|(i, plugins)| {
        let src = SourceId(1000 + i as u64);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![noise(i as u32 + 1, 3 * RATE as usize)] };
        s.pool.insert(src, Arc::new(SourceAudio::new(audio)));
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        let t = s.track_mut(id).unwrap();
        t.playlist_mut().unwrap().clips.push(Clip::audio(clip, "c", src, 0, 0, 3 * RATE));
        for (slot, p) in plugins.iter().enumerate() {
            t.mixer.inserts[slot] = Some(Insert::new(*p));
        }
        id
    });
    let ids = ids.collect();
    (s, ids)
}

struct One {
    st: AudioState,
    tx: Sender<Cmd>,
    ring: Arc<record::InputRing>,
    shared: Arc<Shared>,
}

/// The same player twice, one of them with helpers.
///
/// The second field: wait for the helpers after every callback, so nothing depends on the
/// computer's speed.
struct Pair([One; 2], bool);

impl Pair {
    fn new(s: &Session) -> Pair {
        let one = |helpers| {
            let shared = Arc::new(Shared {
                position: AtomicI64::new(0),
                playing: AtomicBool::new(false),
                speed: AtomicU32::new(1000),
                meters: Mutex::new(MeterSnapshot::default()),
                output_latency: Default::default(),
                one_device: AtomicBool::new(true),
                heard: Default::default(),
                audition: Default::default(),
                preview: Default::default(),
                cores: Default::default(),
            });
            let (tx, rx) = channel();
            let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s.clone()), 48_000.0, channel().0);
            st.mix.start_ahead(AheadConfig { helpers, blocks: 6 }, leave_priority).unwrap();
            st.ahead_patience = Some(Duration::from_secs(20));
            let ring = record::InputRing::new(1, 48_000);
            tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
            One { st, tx, ring, shared }
        };
        Pair([one(0), one(2)], true)
    }

    fn each(&self, f: impl Fn(&One)) {
        self.0.iter().for_each(f);
    }

    fn send(&self, c: impl Fn() -> Cmd) {
        self.each(|p| p.tx.send(c()).unwrap());
    }

    fn settle(&self) {
        let start = Instant::now();
        while !self.0[1].st.mix.ahead_settled() {
            assert!(start.elapsed() < Duration::from_secs(60), "the helpers never finished");
            std::thread::sleep(Duration::from_micros(100));
        }
    }

    /// One device callback on both. The peak of what it played, or None when they differ.
    fn play(&mut self, frames: usize) -> Option<f32> {
        let mut outs = [vec![0.0f32; 2 * frames], vec![0.0f32; 2 * frames]];
        for (p, o) in self.0.iter_mut().zip(&mut outs) {
            p.st.fill(o, 2);
        }
        if self.1 {
            self.settle();
        }
        let same = outs[0].iter().map(|x| x.to_bits()).eq(outs[1].iter().map(|x| x.to_bits()));
        same.then(|| outs[1].iter().fold(0.0f32, |m, x| m.max(x.abs())))
    }

    fn missed(&self) -> u64 {
        self.0[1].st.mix.ahead_stats().missed
    }

    /// Nothing was lost, and the helpers did work.
    fn check(&self) {
        let st = self.0[1].st.mix.ahead_stats();
        assert!(st.missed == 0 && st.ready > st.fell_back, "{st:?}");
    }
}

#[test]
fn every_speed_with_and_without_a_loop_sounds_the_same() {
    let (s, _) = song();
    for looped in [None, Some(Range::new(9_000, 9_000 + 2_345))] {
        let mut p = Pair::new(&s);
        p.send(|| Cmd::Play { id: 0, from: 8_000, end: None, looped });
        // Changed while it plays, too.
        for speed in [1000, 500, 2000, 730, 1000] {
            p.each(|p| p.shared.speed.store(speed, Ordering::Relaxed));
            for k in 0..60 {
                assert!(p.play(256).is_some_and(|x| x > 0.01), "{looped:?}, speed {speed}, callback {k}");
            }
        }
        p.check();
    }
}

#[test]
fn a_punch_on_one_track_while_the_others_play_sounds_the_same() {
    let (mut s, ids) = song();
    let t = s.track_mut(ids[1]).unwrap();
    t.mixer.record_arm = true;
    t.mixer.input = Route::Hardware("In 1".into());
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    let mut p = Pair::new(&s);
    p.send(|| Cmd::Recording(true, 1));
    p.send(|| Cmd::Punch(Some(Range::new(3_000, 9_000))));
    p.send(|| Cmd::Play { id: 0, from: 0, end: None, looped: None });
    for k in 0..80 {
        let input = noise(500 + k, 256);
        p.each(|p| p.ring.push(&input));
        assert!(p.play(256).is_some_and(|x| x > 0.01), "callback {k}");
    }
    // The track is disarmed while playing, and goes to the helpers with the rest.
    s.track_mut(ids[1]).unwrap().mixer.record_arm = false;
    p.send(|| Cmd::Recording(false, 1));
    p.send(|| Cmd::Session(Arc::new(s.clone()), Vec::new(), None));
    for k in 0..80 {
        assert!(p.play(256).is_some(), "after disarming, callback {k}");
    }
    p.check();
}

/// Everything both players played since the last start or jump.
#[derive(Default)]
struct Since {
    heard: [Vec<f32>; 2],
    missed: u64,
}

impl Since {
    /// Play or a jump, with the position stored first, as `Player` does.
    fn start(p: &Pair, at: i64, c: impl Fn() -> Cmd) -> Since {
        p.each(|p| p.shared.position.store(at, Ordering::Relaxed));
        p.send(c);
        Since { missed: p.missed(), ..Since::default() }
    }

    /// One callback. The second player may have waited for its tracks: then it plays silence
    /// first, and after that exactly what the first one played. False when a track dropped out.
    fn play(&mut self, p: &mut Pair, what: &str) -> bool {
        for (one, h) in p.0.iter_mut().zip(&mut self.heard) {
            let at = h.len();
            h.resize(at + 256, 0.0);
            one.st.fill(&mut h[at..], 2);
        }
        if p.1 {
            p.settle();
        }
        let at = |i: usize| p.0[i].shared.position.load(Ordering::Relaxed);
        let waited = usize::try_from(at(0) - at(1)).unwrap() * 2;
        let [one, two] = &self.heard;
        let (silence, sound) = two.split_at(waited);
        let same = silence.iter().all(|x| *x == 0.0) && sound == &one[..one.len() - waited];
        // What a late helper cost is heard until the next start, and no longer.
        assert!(same || (!p.1 && p.missed() > self.missed), "{what}, {waited} samples later");
        same
    }
}

#[test]
fn starting_and_stopping_hundreds_of_times_sounds_the_same() {
    let (s, _) = song();
    // With the helpers done after every callback, and in the middle of something.
    for settle in [true, false] {
        let mut p = Pair::new(&s);
        p.1 = settle;
        if !settle {
            p.0[1].st.ahead_patience = None;
        }
        let mut compared = 0;
        for k in 0..400i64 {
            let from = (k * 7_919) % (2 * RATE);
            let mut since = Since::start(&p, from, || Cmd::Play { id: 0, from, end: None, looped: None });
            for _ in 0..k % 4 {
                compared += usize::from(since.play(&mut p, &format!("start {k}")));
            }
            match k % 3 {
                0 => {
                    let to = (from + 5_000) % RATE;
                    since = Since::start(&p, to, || Cmd::Locate(to));
                }
                1 => {
                    p.send(|| Cmd::Stop);
                    assert!(p.play(128) == Some(0.0), "stop {k}");
                    continue;
                }
                _ => {}
            }
            since.play(&mut p, &format!("after {k}"));
        }
        assert!(compared > 300, "{compared} of 600 the same");
        assert!(!settle || p.missed() == 0);
    }
}

#[test]
fn a_start_that_waits_for_the_tracks_plays_them_all_from_the_first_sample() {
    let (s, _) = song();
    let mut p = Pair::new(&s);
    // No time to get anything ready within a callback: it has to come from the helpers.
    p.0[1].st.ahead_patience = Some(Duration::ZERO);
    let mut waited = 0;
    for (round, from) in [8_000, 60_000].into_iter().cycle().take(20).enumerate() {
        if round % 3 == 1 {
            p.send(|| Cmd::Locate(from));
        } else {
            p.send(|| Cmd::Play { id: 0, from, end: None, looped: None });
        }
        let mut heard = [Vec::new(), Vec::new()];
        for _ in 0..40 {
            for (p, h) in p.0.iter_mut().zip(&mut heard) {
                let mut out = vec![0.0f32; 512];
                p.st.fill(&mut out, 2);
                h.extend(out);
            }
            p.settle();
        }
        let late = heard[1].iter().take_while(|x| **x == 0.0).count() - heard[0].iter().take_while(|x| **x == 0.0).count();
        assert!(late < 512 * 10, "start {round}: {late}");
        waited += usize::from(late > 0);
        assert!(heard[1][late..] == heard[0][..heard[0].len() - late], "start {round}, {late} later");
        assert_eq!(p.0[1].shared.position.load(Ordering::Relaxed) + late as i64 / 2, p.0[0].shared.position.load(Ordering::Relaxed));
    }
    assert!(waited > 0, "some starts found the helpers not done yet");
    assert_eq!(p.missed(), 0);
}

#[test]
fn a_bounce_while_playing_changes_neither() {
    let (s, _) = song();
    let range = Range::new(0, RATE);
    let before = soundcraft_mix::render_range(&s, range, 512);
    let mut p = Pair::new(&s);
    p.send(|| Cmd::Play { id: 0, from: 0, end: None, looped: None });
    std::thread::scope(|sc| {
        let bounce = sc.spawn(|| {
            for _ in 0..3 {
                assert!(soundcraft_mix::render_range(&s, range, 512) == before);
            }
        });
        let mut k = 0;
        // Also finished when the comparison failed: the scope then fails the test.
        while !bounce.is_finished() || k < 50 {
            assert!(p.play(256).is_some(), "callback {k}");
            k += 1;
        }
    });
    p.check();
}

#[test]
fn the_song_sounds_the_same_on_as_many_cores_as_there_are() {
    use crate::cores::{Cores, OneCore};
    let (s, _) = song();
    let play = |cores: Cores| {
        let shared = Shared::on(cores);
        let (tx, rx) = channel();
        let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s.clone()), 48_000.0, channel().0);
        st.ahead_patience = Some(Duration::from_secs(20));
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        let mut heard = Vec::new();
        for _ in 0..60 {
            let mut out = vec![0.0f32; 2 * 256];
            st.fill(&mut out, 2);
            heard.extend(out);
        }
        (heard, shared.cores.in_use(), st.mix.ahead_stats().ready)
    };
    let (one, ..) = play(Cores::with(true, (8, 4), leave_priority));
    assert!(one.iter().any(|x| x.abs() > 0.01), "something plays");
    // With helpers the start may wait for the first blocks: the same sound, a little later.
    let (several, cores, ready) = play(Cores::with(false, (8, 4), leave_priority));
    let first = |x: &[f32]| x.iter().position(|v| *v != 0.0).unwrap();
    let (a, b) = (first(&one), first(&several));
    let n = one.len() - a.max(b);
    assert!(one[a..a + n] == several[b..b + n], "{a} {b}");
    assert!(cores.is_ok_and(|n| n > 1) && ready > 0, "{cores:?} {ready}");
    let refused = || Err("no".to_string());
    for (cores, why) in [
        (Cores::with(true, (8, 4), leave_priority), OneCore::Chosen),
        (Cores::with(false, (1, 1), leave_priority), OneCore::SmallComputer),
        (Cores::with(false, (2, 2), leave_priority), OneCore::SmallComputer),
        (Cores::with(false, (8, 4), refused), OneCore::NoPriority),
    ] {
        let (heard, now, ready) = play(cores);
        assert!(heard == one, "{why:?}");
        assert_eq!((now, ready), (Err(why), 0));
    }
}

/// A synth that plays nothing by itself.
fn quiet_synth() -> (Session, TrackId) {
    let mut s = Session::default();
    s.edit.click = false;
    let id = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(id).unwrap().instrument = Some(Insert::new("subtractive_synth"));
    (s, id)
}

#[test]
fn a_note_auditioned_while_the_helpers_have_the_track_is_heard_and_ends() {
    use soundcraft_mix::{Audition, AuditionEvent};
    let (s, track) = quiet_synth();
    let mut p = Pair::new(&s);
    p.send(|| Cmd::Play { id: 0, from: 0, end: None, looped: None });
    let peaks = |p: &mut Pair, callbacks: usize| {
        let mut peak = [0.0f32; 2];
        for _ in 0..callbacks {
            for (one, peak) in p.0.iter_mut().zip(&mut peak) {
                let mut out = vec![0.0f32; 512];
                one.st.fill(&mut out, 2);
                *peak = out.iter().fold(*peak, |m, x| m.max(x.abs()));
            }
            p.settle();
        }
        peak
    };
    assert_eq!(peaks(&mut p, 20), [0.0; 2]);
    assert!(p.0[1].st.mix.ahead_stats().ready > 0, "the helpers have it");
    let send = |p: &Pair, event| p.each(|one| assert!(one.shared.audition.push(Audition { track, event })));
    send(&p, AuditionEvent::On { note: 60, velocity: 100 });
    let heard = peaks(&mut p, 40);
    assert!(heard.iter().all(|x| *x > 0.001), "{heard:?}");
    send(&p, AuditionEvent::Off { note: 60 });
    peaks(&mut p, 2_000);
    assert!(peaks(&mut p, 10).iter().all(|x| *x < 0.001), "no note hangs");
    p.each(|one| assert!(one.st.mix.audition.is_empty()));
}

#[test]
fn a_note_auditioned_before_a_jump_is_cancelled_also_when_it_still_waits() {
    use soundcraft_mix::{Audition, AuditionEvent};
    let (s, track) = quiet_synth();
    let mut p = Pair::new(&s);
    p.send(|| Cmd::Play { id: 0, from: 0, end: None, looped: None });
    (0..20).for_each(|_| assert!(p.play(256).is_some()));
    let one = &mut p.0[1];
    let mut out = vec![0.0f32; 512];
    assert!(one.shared.audition.push(Audition { track, event: AuditionEvent::On { note: 60, velocity: 100 } }));
    one.st.fill(&mut out, 2);
    assert_eq!(one.st.mix.audition.len(), 1, "it waits for the track");
    one.tx.send(Cmd::CutAuditions(one.shared.audition.end())).unwrap();
    one.tx.send(Cmd::Locate(RATE)).unwrap();
    for _ in 0..40 {
        one.st.fill(&mut out, 2);
        assert!(out.iter().all(|x| *x == 0.0));
    }
}

#[test]
fn the_last_session_is_let_go_of_without_another_edit() {
    for playing in [true, false] {
        let (s, _) = song();
        let mut p = Pair::new(&s);
        let audio = Arc::downgrade(s.pool.get(SourceId(1000)).unwrap());
        drop(s);
        p.send(|| Cmd::Play { id: 0, from: 0, end: None, looped: None });
        (0..20).for_each(|_| assert!(p.play(256).is_some()));
        if !playing {
            p.send(|| Cmd::Stop);
            (0..20).for_each(|_| assert!(p.play(256).is_some()));
        }
        let next = Arc::new(Session::default());
        p.send(|| Cmd::Session(Arc::clone(&next), Vec::new(), None));
        for _ in 0..20 {
            assert!(p.play(256).is_some());
            p.each(|one| one.shared.cores.drop_given_back());
        }
        assert_eq!(audio.strong_count(), 0, "playing: {playing}");
    }
}

#[test]
fn a_monitored_input_is_heard_while_a_start_waits_for_the_other_tracks() {
    let (mut s, _) = song();
    let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let t = s.track_mut(id).unwrap();
    t.mixer.input = Route::Hardware("In 1".into());
    t.mixer.input_monitor = true;
    let mut p = Pair::new(&s);
    let one = &mut p.0[1];
    // No time to get anything ready within a callback, so starts wait for the helpers.
    one.st.ahead_patience = Some(Duration::ZERO);
    let mut out = vec![0.0f32; 512];
    let mut fill = |one: &mut One| {
        one.ring.push(&[0.25; 256]);
        one.st.fill(&mut out, 2);
        out.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    };
    (0..20).for_each(|_| _ = fill(one));
    let mut held = 0;
    for start in 0..20 {
        let from = 8_000 + start * 1_000;
        one.shared.position.store(from, Ordering::Relaxed);
        one.tx.send(Cmd::Play { id: 0, from, end: None, looped: None }).unwrap();
        for _ in 0..10 {
            let heard = fill(one);
            if one.shared.position.load(Ordering::Relaxed) == from {
                held += 1;
                assert!(heard > 0.01, "start {start}: silent while it waits");
            }
        }
    }
    assert!(held > 0, "some starts waited");
}

/// A MIDI output plays its notes with the audio, each once, also when a start or a jump waits for the helpers.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn a_midi_output_plays_with_the_audio_when_a_start_waits() {
    use crate::sync_clock::{DeviceTiming, Publisher, View};
    use soundcraft_model::MidiOutput;
    let from = RATE;
    let (mut s, ids) = song();
    let src = SourceId(2000);
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 3 * RATE as usize]] };
    s.pool.insert(src, Arc::new(SourceAudio::new(audio)));
    for id in ids {
        let t = s.track_mut(id).unwrap();
        t.mixer.inserts.fill(None);
        t.playlist_mut().unwrap().clips.iter_mut().for_each(|c| *c = Clip::audio(c.id, "c", src, 0, 0, 3 * RATE));
    }
    let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
    // At 120 bpm a tick is 25 samples: a note at the start, and 100 and 12,000 samples after it.
    let note = |tick, pitch| soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start: tick, length: 48 };
    let notes = vec![note(from / 25, 60), note(from / 25 + 4, 62), note(from / 25 + 480, 64)];
    let clip = s.new_clip_id();
    let seq = soundcraft_midi::Sequence { notes, ..Default::default() };
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(clip, "m", 0, 3 * RATE, seq));
    MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "DIN", channel: 0 }));
    let mut waited = 0;
    for (device, frames, rolling) in [(48_000.0, 256, false), (48_000.0, 1_024, true), (44_100.0, 256, true), (44_100.0, 3_000, false)] {
        let mut p = Pair::new(&s);
        let one = &mut p.0[1];
        one.st.device_rate = device;
        let view = View::default();
        one.tx.send(Cmd::Clock(Some(Publisher::new(view.clone(), Arc::default())))).unwrap();
        let start = Instant::now();
        let mut heard: Vec<f32> = Vec::new();
        let mut fill = |one: &mut One| {
            one.st.device_timing = Some(DeviceTiming::new(start, Some(Duration::ZERO), heard.len()));
            let mut out = vec![0.0f32; 2 * frames];
            one.st.fill(&mut out, 2);
            heard.extend(out.iter().step_by(2));
            heard.len()
        };
        if rolling {
            one.tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        }
        let asked = (0..10).map(|_| fill(one)).last().unwrap();
        // No time to get anything ready within a callback, so the start waits for the helpers.
        one.st.ahead_patience = Some(Duration::ZERO);
        one.tx.send(if rolling { Cmd::Locate(from) } else { Cmd::Play { id: 1, from, end: None, looped: None } }).unwrap();
        while fill(one) < asked + (device * 0.6) as usize {
            std::thread::sleep(Duration::from_micros(300));
        }
        let sounds = asked + heard[asked..].iter().position(|x| x.abs() > 0.05).unwrap();
        waited += usize::from(sounds > asked + 8);
        let (timeline, mut encoder) = (view.lock().unwrap(), crate::track_midi::TrackMidi::boxed("DIN"));
        let (mut struck, mut at) = (Vec::new(), start);
        while at < start + Duration::from_secs_f64(heard.len() as f64 / device) {
            if let Some(b) = timeline.read(at, true, 0).0 {
                encoder.update(b, at, &s, &mut |due, m| {
                    if m[0] & 0xf0 == 0x90 && m[2] > 0 {
                        struck.push((m[1], due.saturating_duration_since(start).as_secs_f64() - sounds as f64 / device));
                    }
                });
            }
            at += Duration::from_micros(250);
        }
        let expected = [(60, 0.0), (62, 100.0 / 48_000.0), (64, 0.25)];
        let right = struck.len() == 3 && struck.iter().zip(expected).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 0.0005);
        assert!(right, "{device} Hz, {frames} frames, rolling {rolling}: notes at {struck:.4?} s from the first audio");
    }
    assert!(waited > 0, "some starts waited");
}

/// The time a start was heard, which places what is recorded, is when its audio came out, also when it waited.
#[test]
fn a_start_that_waits_is_stamped_when_it_is_heard() {
    use crate::latency::Moment;
    let (from, input) = (RATE, Duration::from_millis(3));
    let (mut s, ids) = song();
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 3 * RATE as usize]] };
    s.pool.insert(SourceId(1000), Arc::new(SourceAudio::new(audio)));
    s.tracks.retain(|t| t.id == ids[0]);
    s.track_mut(ids[0]).unwrap().mixer.inserts.fill(None);
    let mut waited = 0;
    for (device, frames, punch) in [(48_000.0, 64, false), (48_000.0, 256, true), (44_100.0, 256, false), (44_100.0, 1_024, true)] {
        let mut p = Pair::new(&s);
        let one = &mut p.0[1];
        one.st.device_rate = device;
        // No time to get anything ready within a callback, so the start waits for the helpers.
        one.st.ahead_patience = Some(Duration::ZERO);
        one.shared.output_latency.observe(Some(Duration::ZERO), 480, 48_000);
        let start = Instant::now() + Duration::from_secs(1);
        let after = |n: usize| n as f64 / device;
        let mut heard: Vec<f32> = Vec::new();
        let mut fill = |one: &mut One| {
            one.st.callback_at = Some(start + Duration::from_secs_f64(after(heard.len())));
            one.st.playback_clock = Some(after(heard.len()));
            let mut out = vec![0.0f32; 2 * frames];
            one.st.fill(&mut out, 2);
            heard.extend(out.iter().step_by(2));
            heard.len()
        };
        one.tx.send(Cmd::Play { id: 0, from, end: None, looped: None }).unwrap();
        fill(one);
        if punch {
            one.shared.heard.begin_record();
            one.tx.send(Cmd::Recording(true, 0)).unwrap();
        }
        while fill(one) < (device * 0.3) as usize {
            std::thread::sleep(Duration::from_micros(300));
        }
        let sounds = heard.iter().position(|x| x.abs() > 0.1).unwrap();
        waited += usize::from(sounds > 8);
        // A take whose first sample came in with the callback before the one that began the pass.
        let first = Moment { at: start, clock: Some(-input.as_secs_f64()) };
        let take = one.shared.heard.take_start_heard(from as f64, 48_000.0, None, Some(first), Some(input)).unwrap().0;
        for stamp in [one.shared.heard.heard_at(from as f64, 48_000.0).unwrap().0, take] {
            let off = stamp.at.saturating_duration_since(start).as_secs_f64() - after(sounds);
            assert!(off.abs() < 0.0005, "{device} Hz, {frames} frames, punch {punch}: {off:.4} s from the first audio");
        }
    }
    assert!(waited > 0, "some starts waited");
}
