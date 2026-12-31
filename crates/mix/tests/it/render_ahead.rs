//! Tracks rendered ahead on helper threads sound exactly like tracks rendered on one thread, what
//! has to be heard at once is, and a helper that hangs costs one track and never the block.
use craft_audio::AudioBuffer;
use soundcraft_dsp::Plugin;
use soundcraft_midi::{Note, Sequence};
use soundcraft_mix::{AheadConfig, Audition, AuditionEvent, MixEngine, PreparedInstance, Raised, leave_priority, mark_audio_thread, open_streamed};
use soundcraft_model::{ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind, parse_auto_param};
use soundcraft_time::Range;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const RATE: i64 = 48_000;
const DEPTH: usize = 3;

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

fn audio_track(s: &mut Session, seed: u32, plugins: &[&str]) -> TrackId {
    let src = SourceId(1000 + u64::from(seed));
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![noise(seed, 2 * RATE as usize)] })));
    let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let t = s.track_mut(id).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::audio(clip, "c", src, 0, 0, 2 * RATE));
    for (slot, p) in plugins.iter().enumerate() {
        t.mixer.inserts[slot] = Some(Insert::new(*p));
    }
    id
}

/// A pitch shifter glides from the setting it had when playback stopped, on `main` too, and that is
/// a little further on when it was rendered ahead. So what comes after a stop is compared without it.
fn song_without_glide() -> Session {
    let mut s = song();
    s.tracks.iter_mut().for_each(|t| t.automation.retain(|l| !matches!(l.param, soundcraft_model::AutoParam::Plugin { .. })));
    s
}

/// Everything a mix is made of: effects, plug-ins with latency, an instrument, automation of the
/// volume, the mute and a plug-in, pre- and post-fader sends to a reverb, and an uneven mix.
fn song() -> Session {
    let mut s = Session::default();
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let r = s.track_mut(verb).unwrap();
    r.mixer.input = Route::Bus(bus);
    r.mixer.output = Route::Main;
    r.mixer.inserts[0] = Some(Insert::new("room_reverb"));
    let effects: [&[&str]; 5] = [&["eq_7band", "compressor", "plate_reverb"], &["maximizer"], &["pitch_shifter", "chorus"], &["mod_delay"], &[]];
    for (i, plugins) in effects.into_iter().enumerate() {
        let id = audio_track(&mut s, 1 + i as u32, plugins);
        let t = s.track_mut(id).unwrap();
        t.mixer.volume_db = -3.0 * i as f32;
        let mut send = SendSlot::new(Route::Bus(bus));
        send.level_db = -6.0;
        send.pre_fader = i % 2 == 0;
        t.mixer.sends[0] = Some(send);
        let lane = ["volume", "mute", "plugin:a:semitones"].get(i).and_then(|k| parse_auto_param(k));
        if let Some(p) = lane {
            let l = t.lane_mut(&p);
            l.set_point(0, 0.0);
            l.set_point(RATE / 5, 1.0);
            l.set_point(RATE / 2, 0.0);
        }
    }
    let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let mut seq = Sequence::default();
    for (i, pitch) in [48u8, 55, 60, 64].into_iter().enumerate() {
        seq.notes.push(Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start: 300 * i as i64, length: 700 });
    }
    let t = s.track_mut(synth).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::midi(clip, "n", 0, 2 * RATE, seq));
    t.instrument = Some(Insert::new("subtractive_synth"));
    s
}

/// The same playback on one thread and with helpers.
struct Pair {
    plain: MixEngine,
    ahead: MixEngine,
    outs: [Vec<Vec<f32>>; 2],
}

impl Pair {
    fn new() -> Pair {
        mark_audio_thread();
        let mut ahead = MixEngine::new(RATE as f32, 1024);
        ahead.start_ahead(AheadConfig { helpers: 2, blocks: DEPTH }, leave_priority).unwrap();
        // What is compared does not depend on the computer's speed.
        ahead.set_ahead_patience(Duration::from_secs(20));
        let out = || vec![vec![0.0; 1024]; 2];
        Pair { plain: MixEngine::new(RATE as f32, 1024), ahead, outs: [out(), out()] }
    }

    /// Lets the helpers get as far ahead as they go, so what is compared does not depend on the
    /// computer's speed.
    fn settle(&self) {
        let start = Instant::now();
        while !self.ahead.ahead_settled() {
            assert!(start.elapsed() < Duration::from_secs(60), "the helpers never finished");
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Renders the block both ways; true when they are the same, bit for bit.
    fn same(&mut self, s: &Arc<Session>, pos: i64, frames: usize) -> bool {
        self.plain.render(s, pos, frames, &mut self.outs[0]);
        self.ahead.render_shared(s, pos, frames, &mut self.outs[1]);
        self.settle();
        let bits = |o: &Vec<Vec<f32>>| o.iter().flat_map(|c| c[..frames].iter().map(|x| x.to_bits())).collect::<Vec<_>>();
        bits(&self.outs[0]) == bits(&self.outs[1])
    }

    fn peak_of(&self, frames: usize) -> f32 {
        self.outs[1].iter().flat_map(|c| &c[..frames]).fold(0.0f32, |m, x| m.max(x.abs()))
    }

    fn peak(&self) -> f32 {
        self.outs[1].iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
    }
}

/// Gives the first helper that asks its priority, and refuses the others.
fn only_one() -> Result<Raised, String> {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    if ASKED.fetch_add(1, Ordering::Relaxed) == 0 { leave_priority() } else { Err("no more".into()) }
}

#[test]
fn a_refused_priority_leaves_the_song_to_one_thread() {
    let s = Arc::new(song());
    let mut p = Pair::new();
    assert_eq!(p.ahead.start_ahead(AheadConfig { helpers: 3, blocks: DEPTH }, only_one), Err("no more".into()));
    for i in 0..40 {
        assert!(p.same(&s, i * 256, 256), "block {i}");
    }
    assert!(p.peak() > 0.01, "something plays");
    assert_eq!(p.ahead.ahead_stats(), Default::default(), "no helper is left, not even the one that got its priority");
}

#[test]
fn a_song_sounds_the_same_bit_for_bit() {
    let s = Arc::new(song());
    for frames in [16usize, 32, 64, 256, 1024] {
        let mut p = Pair::new();
        let mut pos = 0;
        while pos < RATE {
            assert!(p.same(&s, pos, frames), "{frames} samples a block, at {pos}");
            pos += frames as i64;
        }
        assert!(p.peak() > 0.01, "something plays");
        let st = p.ahead.ahead_stats();
        assert!(st.missed == 0 && st.ready > 10 * st.fell_back.max(1), "most of it came from the helpers: {st:?}");
    }
}

#[test]
fn a_loop_and_a_jump_sound_the_same() {
    let s = Arc::new(song_without_glide());
    let mut p = Pair::new();
    let l = Range::new(5_000, 5_000 + 3 * 256 + 100);
    p.ahead.set_ahead_plan(Some(l), None);
    let mut pos = 4_000;
    for _ in 0..200 {
        if pos >= l.end {
            pos = l.start;
        }
        let n = (l.end - pos).min(256);
        assert!(p.same(&s, pos, n as usize), "at {pos}");
        pos += n;
    }
    let st = p.ahead.ahead_stats();
    assert!(st.ready > 10 * st.fell_back, "a short loop is still rendered ahead: {st:?}");
    // Locate, as the player does it: a reset, then somewhere else.
    p.ahead.set_ahead_plan(None, None);
    for start in [20_000, 1_000] {
        p.plain.reset();
        p.ahead.reset();
        for k in 0..40 {
            assert!(p.same(&s, start + k * 256, 256), "block {k} after the jump to {start}");
        }
    }
}

/// Plays four tracks, then changes the session. For each block after that: whether it is what one
/// thread plays of the changed session, and whether it is still what the old session would play.
fn after_edit(edit: impl Fn(&mut Session)) -> Vec<(bool, bool)> {
    let mut s = Session::default();
    for i in 0..4 {
        audio_track(&mut s, 1 + i, &["eq_1band"]);
    }
    let (mut p, mut old) = (Pair::new(), MixEngine::new(RATE as f32, 1024));
    let before = Arc::new(s.clone());
    let mut unchanged = vec![vec![0.0; 1024]; 2];
    for k in 0..20 {
        assert!(p.same(&before, k * 128, 128));
        old.render(&before, k * 128, 128, &mut unchanged);
    }
    edit(&mut s);
    let after = Arc::new(s);
    let blocks = (20..40).map(|k| {
        let same = p.same(&after, k * 128, 128);
        old.render(&before, k * 128, 128, &mut unchanged);
        (same, unchanged.iter().zip(&p.outs[1]).all(|(a, b)| a[..128] == b[..128]))
    });
    blocks.collect()
}

#[test]
fn the_mixer_is_heard_at_once_and_a_plugin_knob_after_what_was_ready() {
    fn mixer(s: &mut Session) -> &mut soundcraft_model::Mixer {
        &mut s.tracks[1].mixer
    }
    let fader = after_edit(|s| mixer(s).volume_db = -20.0);
    let mute = after_edit(|s| mixer(s).mute = true);
    let solo = after_edit(|s| mixer(s).solo = true);
    let pan = after_edit(|s| mixer(s).pan = vec![0.7, 0.7]);
    for (what, blocks) in [("fader", fader), ("mute", mute), ("solo", solo), ("pan", pan)] {
        assert!(blocks.iter().all(|b| *b == (true, false)), "{what}: the same block as today: {blocks:?}");
    }
    let knob = after_edit(|s| {
        if let Some(i) = &mut mixer(s).inserts[0] {
            i.params.insert("output_gain".into(), -12.0);
        }
    });
    let clip = after_edit(|s| s.tracks[1].playlist_mut().unwrap().clips[0].muted = true);
    for (what, blocks) in [("knob", knob), ("clip", clip)] {
        let ready = blocks.iter().take_while(|(_, old)| *old).count();
        assert!((1..=DEPTH).contains(&ready), "{what}: heard once the blocks already made have played: {blocks:?}");
        assert!(blocks[ready..].iter().all(|(_, old)| !old), "{what}: {blocks:?}");
    }
}

#[test]
fn a_track_and_a_plugin_can_come_and_go_while_playing() {
    let mut p = Pair::new();
    let mut s = song_without_glide();
    for step in 0..4 {
        match step {
            1 => drop(audio_track(&mut s, 40, &["maximizer"])),
            2 => s.tracks[1].mixer.inserts[4] = Some(Insert::new("lofi")),
            3 => drop(s.tracks.remove(2)),
            _ => {}
        }
        let now = Arc::new(s.clone());
        for k in 0..30 {
            p.same(&now, (step * 30 + k) * 128, 128);
        }
        assert!(p.peak() > 0.01);
        let st = p.ahead.ahead_stats();
        assert_eq!(st.missed, 0, "step {step}");
    }
    // From a fresh start both have the same tracks and plug-ins.
    let now = Arc::new(s);
    p.plain.reset();
    p.ahead.reset();
    let same: Vec<bool> = (0..40).map(|k| p.same(&now, k * 128, 128)).collect();
    assert!(same.iter().all(|x| *x), "{same:?}");
}

#[test]
fn an_input_monitored_track_comes_back_to_the_audio_thread() {
    let mut s = Session::default();
    let a = audio_track(&mut s, 1, &["eq_1band"]);
    audio_track(&mut s, 2, &["eq_1band"]);
    let mut p = Pair::new();
    let before = Arc::new(s.clone());
    for k in 0..20 {
        assert!(p.same(&before, k * 128, 128));
    }
    let t = s.track_mut(a).unwrap();
    t.mixer.input_monitor = true;
    t.mixer.input = Route::Hardware("In 1".into());
    let after = Arc::new(s);
    let mut same = Vec::new();
    for k in 20..40 {
        // Other input in every block: hearing it a block late would not be the same.
        let input = vec![noise(k as u32, 128)];
        p.plain.input.clone_from(&input);
        p.ahead.input = input;
        same.push(p.same(&after, k * 128, 128));
    }
    assert!(same[DEPTH + 1..].iter().all(|x| *x), "then its input is heard without delay: {same:?}");
}

#[test]
fn a_track_lines_up_again_once_its_input_is_no_longer_monitored() {
    let mut s = Session::default();
    let a = audio_track(&mut s, 1, &["eq_1band"]);
    // The other track is late, so the first one waits for it, but not while it plays its input.
    audio_track(&mut s, 2, &["maximizer"]);
    let clips = Arc::new(s.clone());
    let t = s.track_mut(a).unwrap();
    t.mixer.input_monitor = true;
    t.mixer.input = Route::Hardware("In 1".into());
    let input = Arc::new(s);
    let mut p = Pair::new();
    for k in 0..20 {
        let block = vec![noise(k as u32, 128)];
        p.plain.input.clone_from(&block);
        p.ahead.input = block;
        p.same(&input, k * 128, 128);
    }
    assert!(p.ahead.latency > 0, "nothing waits in this song");
    let same: Vec<bool> = (20..60).map(|k| p.same(&clips, k * 128, 128)).collect();
    assert!(same[DEPTH + 1..].iter().all(|x| *x), "its clips wait for the late track again: {same:?}");
}

/// Lets the helper go when a test ends, however it ends: the engine waits for its threads.
struct Open(Arc<(AtomicBool, AtomicBool)>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.0.store(false, Ordering::Release);
    }
}

/// Passes audio on, but not while the gate is shut.
struct Gate(Box<dyn Plugin>, Arc<(AtomicBool, AtomicBool)>);

impl Plugin for Gate {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        while self.1.0.load(Ordering::Acquire) {
            self.1.1.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_micros(200));
        }
    }
}

/// Two tracks, one through a [`Gate`] in the engine that renders ahead, played for a while.
fn gated() -> (Pair, Session, TrackId, Open, i64) {
    let mut s = Session::default();
    let stuck = audio_track(&mut s, 1, &["clap:test.gate"]);
    audio_track(&mut s, 2, &["eq_1band"]);
    let mut p = Pair::new();
    let gate = Arc::new((AtomicBool::new(false), AtomicBool::new(false)));
    let instance = |gate: &Arc<_>| {
        let plugin = Box::new(Gate(soundcraft_dsp::create("eq_1band").unwrap(), Arc::clone(gate)));
        vec![PreparedInstance { track: stuck, slot: 0, id: "clap:test.gate".into(), ch: 2, plugin }]
    };
    p.plain.set_external_instances(true);
    p.ahead.set_external_instances(true);
    p.plain.adopt(instance(&Arc::default()));
    p.ahead.adopt(instance(&gate));
    let mut pos = 0;
    let shared = Arc::new(s.clone());
    for _ in 0..20 {
        assert!(p.same(&shared, pos, 128));
        pos += 128;
    }
    (p, s, stuck, Open(gate), pos)
}

#[test]
fn a_helper_that_hangs_fades_out_one_track_and_never_holds_up_the_block() {
    let (mut p, s, stuck, gate, mut pos) = gated();
    let only_fine = {
        let mut o = s.clone();
        o.track_mut(stuck).unwrap().mixer.mute = true;
        Arc::new(o)
    };
    let s = Arc::new(s);
    p.ahead.set_ahead_patience(Duration::ZERO);
    // Shut it, and play until a helper hangs in it and what was ready has played.
    gate.0.0.store(true, Ordering::Release);
    let from = p.ahead.ahead_stats().missed;
    let mut quiet = 0;
    let mut last = [0.0; 2];
    let mut faded = None;
    for _ in 0..40 {
        p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
        // The first block makes room in the ring, so a helper goes in and hangs there. The other
        // helper keeps up with the other track: this waits for that, never for the one that hangs.
        while !gate.0.1.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_micros(200));
        }
        std::thread::sleep(Duration::from_millis(1));
        p.plain.render(&only_fine, pos, 128, &mut p.outs[0]);
        let gone = [0, 1].map(|c| p.outs[1][c][0] - p.outs[0][c][0]);
        if faded.is_none() && p.ahead.ahead_stats().missed > from {
            faded = Some((gone, last));
        }
        last = [0, 1].map(|c| p.outs[1][c][127] - p.outs[0][c][127]);
        quiet += usize::from(p.outs[0].iter().zip(&p.outs[1]).all(|(a, b)| a[..128] == b[..128]));
        pos += 128;
    }
    let (first, before) = faded.unwrap();
    for (a, b) in first.iter().zip(before) {
        assert!((a - b).abs() < 0.05 * b.abs().max(0.01), "it goes on from where it was: {b} then {a}");
    }
    let missed = p.ahead.ahead_stats().missed - from;
    assert_eq!(quiet as u64, missed - 1, "each block without it, after the fade, is the other track alone");
    assert!(quiet >= 40 - DEPTH - 2, "{quiet}");
    // It lets go: the track is back, in time.
    drop(gate);
    p.ahead.set_ahead_patience(Duration::from_secs(20));
    p.settle();
    let same: Vec<bool> = (0..10).map(|k| p.same(&s, pos + k * 128, 128)).collect();
    assert!(same[DEPTH..].iter().all(|x| *x), "{same:?}");
}

#[test]
fn a_note_auditioned_on_a_new_track_waits_until_a_busy_helper_lets_the_track_in() {
    let (mut p, mut s, _, gate, mut pos) = gated();
    let before = Arc::new(s.clone());
    p.ahead.set_ahead_patience(Duration::ZERO);
    // A block makes room in the ring, so a helper goes in and stays there.
    gate.0.0.store(true, Ordering::Release);
    while !gate.0.1.load(Ordering::Acquire) {
        p.ahead.render_shared(&before, pos, 128, &mut p.outs[1]);
        pos += 128;
        std::thread::sleep(Duration::from_millis(1));
    }
    let track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(track).unwrap().instrument = Some(Insert::new("subtractive_synth"));
    let s = Arc::new(s);
    let note = Audition { track, event: AuditionEvent::On { note: 60, velocity: 100 } };
    p.ahead.audition.push(note);
    p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
    pos += 128;
    assert!(!p.ahead.auditioning() && p.ahead.audition_waits(&s, &note), "the track is not in yet");
    drop(gate);
    p.settle();
    p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
    assert!(p.ahead.auditioning() && !p.ahead.audition_waits(&s, &note), "it plays once");
}

/// Shuts the gate and plays until the engine gives up on its helpers, and on to where both engines play the other
/// track alike. The blocks come back to back, as when a device catches up: that alone is no reason to give up.
fn give_up(p: &mut Pair, s: &Arc<Session>, stuck: TrackId, gate: &Open, pos: &mut i64) {
    gate.0.0.store(true, Ordering::Release);
    p.ahead.set_ahead_patience(Duration::ZERO);
    let began = Instant::now();
    while p.ahead.stopped_answering().is_none() {
        assert!(began.elapsed() < Duration::from_secs(60), "it never gives up");
        p.ahead.render_shared(s, *pos, 128, &mut p.outs[1]);
        while !gate.0.1.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_micros(200));
        }
        *pos += 128;
    }
    assert!(began.elapsed() >= Duration::from_millis(400), "it gives up after a time, not after an amount of audio");
    assert_eq!(p.ahead.stopped_answering(), Some(stuck));
    // The other track is worth waiting for again. A block it missed before fades back in, from the start of the song.
    p.ahead.set_ahead_patience(Duration::from_secs(20));
    *pos = 0;
    p.ahead.render_shared(s, *pos, 128, &mut p.outs[1]);
    p.plain.render(s, *pos, 128, &mut p.outs[0]);
    *pos += 128;
}

#[test]
fn edits_go_on_after_a_helper_never_answered() {
    let (mut p, s, stuck, gate, mut pos) = gated();
    let shared = Arc::new(s.clone());
    give_up(&mut p, &shared, stuck, &gate, &mut pos);
    let mut s = s;
    let mut silent = true;
    let mut play = |p: &mut Pair, s: &Session, what: &str| {
        let mut without = s.clone();
        // Deleted and brought back, it is a new track with a source of its own.
        silent &= s.track(stuck).is_some();
        if let Some(t) = without.track_mut(stuck).filter(|_| silent) {
            t.mixer.mute = true;
        }
        let (s, without) = (Arc::new(s.clone()), Arc::new(without));
        let mut loudest = 0.0f32;
        for k in 0..30 {
            p.plain.render(&without, pos, 128, &mut p.outs[0]);
            p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
            assert!(p.ahead.is_synced(&s), "{what}: the engine plays the edited song");
            assert!(k < 2 || p.outs[0].iter().zip(&p.outs[1]).all(|(a, b)| a[..128] == b[..128]), "{what}: block {k}");
            loudest = loudest.max(p.peak_of(128));
            pos += 128;
        }
        loudest
    };
    let one = play(&mut p, &s, "nothing changed");
    let third = audio_track(&mut s, 3, &[]);
    assert!(play(&mut p, &s, "a new track") != one);
    s.track_mut(stuck).unwrap().mixer.inserts.clear();
    play(&mut p, &s, "the hanging plug-in removed");
    let kept = s.clone();
    s.tracks.retain(|t| t.id != stuck);
    play(&mut p, &s, "the hanging track deleted");
    play(&mut p, &kept, "and brought back");
    s.tracks.iter_mut().for_each(|t| t.mixer.mute = true);
    play(&mut p, &s, "all muted");
    assert_eq!(p.peak_of(128), 0.0);
    s.track_mut(third).unwrap().mixer.mute = false;
    // The helper lets go in the end: nothing of the old track comes back.
    drop(gate);
    std::thread::sleep(Duration::from_millis(50));
    assert!(play(&mut p, &s, "after it let go") > 0.0);
}

#[test]
fn a_helper_that_never_answers_leaves_the_rest_to_one_thread() {
    let (mut p, s, stuck, gate, mut pos) = gated();
    let only_fine = {
        let mut o = s.clone();
        o.track_mut(stuck).unwrap().mixer.mute = true;
        Arc::new(o)
    };
    let mut s = Arc::new(s);
    give_up(&mut p, &s, stuck, &gate, &mut pos);
    // The other track plays on without a helper, through a jump and a fader move as well.
    for k in 0..60 {
        if k == 20 {
            pos = 0;
        }
        let mut only_fine = Session::clone(&only_fine);
        if k >= 40 {
            let mut o = Session::clone(&s);
            for x in [&mut o, &mut only_fine] {
                x.tracks.iter_mut().filter(|t| t.id != stuck).for_each(|t| t.mixer.volume_db = -9.0);
            }
            s = Arc::new(o);
        }
        p.plain.render(&only_fine, pos, 128, &mut p.outs[0]);
        p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
        assert!(p.outs[0].iter().zip(&p.outs[1]).all(|(a, b)| a[..128] == b[..128]), "block {k}");
        assert!(p.peak() > 0.01, "something plays");
        pos += 128;
    }
    let st = p.ahead.ahead_stats();
    // It lets go: the track comes back, on this thread, and sounds as it should.
    drop(gate);
    std::thread::sleep(Duration::from_millis(50));
    let mut off = f32::MAX;
    for _ in 0..200 {
        p.plain.render(&s, pos, 128, &mut p.outs[0]);
        p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
        off = apart(&p, 128);
        pos += 128;
    }
    assert!(off < 1e-4, "{off}");
    let now = p.ahead.ahead_stats();
    assert_eq!((st.ready, st.fell_back), (now.ready, now.fell_back), "no helper works any more");
}

#[test]
fn an_engine_can_end_while_a_helper_hangs() {
    let (mut p, s, _, gate, mut pos) = gated();
    let s = Arc::new(s);
    p.ahead.set_ahead_patience(Duration::ZERO);
    gate.0.0.store(true, Ordering::Release);
    while !gate.0.1.load(Ordering::Acquire) {
        p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
        std::thread::sleep(Duration::from_millis(1));
        pos += 128;
    }
    // Without a limit this would wait for the gate, which opens only after it.
    drop(p);
    drop(gate);
}

#[test]
fn a_track_that_comes_while_the_block_has_time_to_spare_is_heard_in_it() {
    let (mut p, s, _, gate, mut pos) = gated();
    let s = Arc::new(s);
    gate.0.0.store(true, Ordering::Release);
    // Play what was ready, so the next block needs what the helper is in the middle of.
    for _ in 0..DEPTH {
        p.plain.render(&s, pos, 128, &mut p.outs[0]);
        p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
        while !gate.0.1.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_micros(200));
        }
        pos += 128;
    }
    let opener = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        drop(gate);
    });
    assert!(p.same(&s, pos, 128));
    opener.join().unwrap();
    let st = p.ahead.ahead_stats();
    assert!(st.waited > 0 && st.missed == 0, "{st:?}");
}

/// Notes the threads it runs on.
struct Where(Box<dyn Plugin>, Arc<Mutex<Vec<std::thread::ThreadId>>>);

impl Plugin for Where {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {
        self.0.reset();
    }
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.0.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.0.param(id)
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
        self.1.lock().unwrap().push(std::thread::current().id());
    }
}

#[test]
fn a_vst3_plugin_stays_on_the_audio_thread_and_a_clap_one_does_not() {
    for (id, keep) in [("clap:test.where", false), ("vst3:00000000000000000000000000000001", true)] {
        let mut s = Session::default();
        let track = audio_track(&mut s, 1, &[id]);
        audio_track(&mut s, 2, &["eq_1band"]);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut p = Pair::new();
        p.ahead.set_external_instances(true);
        let plugin = Box::new(Where(soundcraft_dsp::create("eq_1band").unwrap(), Arc::clone(&seen)));
        p.ahead.adopt(vec![PreparedInstance { track, slot: 0, id: id.into(), ch: 2, plugin }]);
        let s = Arc::new(s);
        for k in 0..20 {
            p.same(&s, k * 128, 128);
        }
        let me = std::thread::current().id();
        let away = seen.lock().unwrap().iter().filter(|t| **t != me).count();
        assert_eq!(away == 0, keep, "{away} blocks on other threads");
        assert!(p.ahead.ahead_stats().ready > 0, "the other track still goes ahead");
    }
}

#[test]
fn a_recording_played_from_disk_is_read_in_time() {
    static DISK: Mutex<()> = Mutex::new(());
    let _one = DISK.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("soundcraft-ahead-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = Session::default();
    for i in 0..6u32 {
        let id = audio_track(&mut s, i + 1, &[]);
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![noise(i + 50, 12 * RATE as usize)] };
        let bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap();
        let path = dir.join(format!("{i}.wav"));
        std::fs::write(&path, bytes).unwrap();
        let src = SourceId(2000 + u64::from(i));
        s.pool.insert(src, open_streamed(&path, 48_000, 0).unwrap().unwrap());
        let clip = s.new_clip_id();
        s.track_mut(id).unwrap().playlist_mut().unwrap().clips = vec![Clip::audio(clip, "d", src, 0, 0, 12 * RATE)];
    }
    let s = Arc::new(s);
    soundcraft_mix::cue_streams(&s, &[0]);
    let mut p = Pair::new();
    let whole = soundcraft_mix::render_range(&s, Range::new(0, 12 * RATE), 512);
    // Faster than real time, with a pause for the disk that a player has too.
    for k in 0..(12 * RATE / 512) {
        p.ahead.render_shared(&s, k * 512, 512, &mut p.outs[1]);
        p.settle();
        std::thread::sleep(Duration::from_millis(1));
        let at = k as usize * 512;
        for (a, b) in whole.iter().zip(&p.outs[1]) {
            assert!(a[at..at + 512] == b[..512], "block {k}");
        }
    }
    drop((p, s));
    let _ = std::fs::remove_dir_all(&dir);
}

/// How far the two engines are apart over the last block.
fn apart(p: &Pair, frames: usize) -> f32 {
    p.outs[0].iter().zip(&p.outs[1]).flat_map(|(a, b)| a[..frames].iter().zip(&b[..frames])).fold(0.0, |m, (a, b)| m.max((a - b).abs()))
}

/// A band held soloed is listened to while the hand is on it, so it can't wait for what was
/// rendered ahead.
#[test]
fn a_band_held_soloed_and_let_go_is_heard_as_on_one_thread() {
    let mut s = Session::default();
    let track = audio_track(&mut s, 1, &["cleanq"]);
    audio_track(&mut s, 2, &["eq_1band"]);
    let insert = s.track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap();
    for (k, v) in [("b01_on", 2.0), ("b01_freq", 200.0), ("b01_gain", 12.0)] {
        insert.params.insert(k.into(), v);
    }
    let s = Arc::new(s);
    let mut p = Pair::new();
    for k in 0..20 {
        assert!(p.same(&s, k * 256, 256));
    }
    let mut held = [None; soundcraft_mix::MAX_AUDITIONS];
    held[0] = Some(soundcraft_mix::BandAudition { track, slot: 0, band: 1.0 });
    for (from, what) in [(20, held), (60, [None; soundcraft_mix::MAX_AUDITIONS])] {
        p.plain.set_auditions(what);
        p.ahead.set_auditions(what);
        let gap: Vec<f32> = (from..from + 40)
            .map(|k| {
                p.same(&s, k * 256, 256);
                apart(&p, 256)
            })
            .collect();
        assert!(gap[DEPTH + 25..].iter().all(|g| *g < 1e-3), "from block {from}: {gap:?}");
    }
}

/// Clip effects that were removed and come back start like new ones, on a helper too.
#[test]
fn clip_effects_removed_while_playing_start_again_like_new_ones() {
    let mut s = Session::default();
    let track = audio_track(&mut s, 1, &[]);
    let clip = s.track(track).unwrap().clips()[0].id.0;
    let with = |s: &Session| {
        let mut s = s.clone();
        s.edit.values.insert(format!("clip_fx.{clip}.comp.lookahead"), 5.0);
        s.edit.values.insert(format!("clip_fx.{clip}.comp.makeup"), 12.0);
        Arc::new(s)
    };
    let mut p = Pair::new();
    let (on, off) = (with(&s), Arc::new(s));
    for k in 0..20 {
        assert!(p.same(&on, k * 256, 256));
    }
    assert!(p.peak() > 0.5, "the effects are heard");
    for k in 20..40 {
        p.same(&off, k * 256, 256);
    }
    // They come back at a jump, so both engines start them at the same place.
    p.plain.reset();
    p.ahead.reset();
    for k in 0..20 {
        assert!(p.same(&on, 40_000 + k * 256, 256), "block {k} after they came back");
    }
}

/// What a lane needs for an edit comes from the control thread, and the edit sounds as on one thread.
#[test]
fn a_track_rendered_ahead_takes_no_memory_on_the_audio_thread() {
    let mut s = Session::default();
    let first = audio_track(&mut s, 1, &["eq_1band"]);
    let clip = s.track(first).unwrap().clips()[0].id.0;
    let mut p = Pair::new();
    p.ahead.set_external_instances(true);
    let mut maker = soundcraft_mix::PartsMaker::default();
    maker.set_ahead(DEPTH);
    for k in 0..140 {
        match k {
            20 => {
                audio_track(&mut s, 2, &[]);
            }
            40 => s.track_mut(first).unwrap().format = ChannelFormat::Mono,
            60 => {
                s.edit.values.insert(format!("clip_fx.{clip}.gain"), -12.0);
                s.edit.values.insert(format!("clip_fx.{clip}.eq.output_gain"), -6.0);
            }
            80 => s.track_mut(first).unwrap().format = ChannelFormat::Stereo,
            100 => s.edit.values.clear(),
            120 => s.tracks.truncate(1),
            _ => {}
        }
        if let Some((parts, now)) = maker.parts(&s, RATE as f32, 1024, &[], &[]) {
            assert!(p.ahead.offer(parts).is_none());
            maker = now;
        }
        let now = Arc::new(s.clone());
        p.same(&now, k * 128, 128);
        if p.ahead.is_synced(&now) {
            p.ahead.take_offered(&mut soundcraft_mix::offers());
        }
        assert!(k % 20 < 15 || apart(&p, 128) < 1e-2, "block {k}: {}", apart(&p, 128));
    }
    assert!(p.ahead.ahead_stats().ready > 0);
    // With every track back, what the helpers made counts too.
    p.ahead.start_ahead(AheadConfig { helpers: 0, blocks: 1 }, leave_priority).unwrap();
    assert_eq!(p.ahead.parts_made_here(), 0);
}

/// A track without memory: what it plays depends only on the song.
fn plain_track(s: &mut Session, seed: u32, format: ChannelFormat) -> TrackId {
    let id = audio_track(s, seed, &[]);
    s.track_mut(id).unwrap().format = format;
    id
}

/// Undo of a delete, or a paste right after one: the new track gets the place of the old one, whose blocks were ready.
#[test]
fn a_track_in_the_place_of_a_deleted_one_plays_its_own_sound_at_once() {
    for gap in 0..DEPTH as i64 {
        let mut s = Session::default();
        let gone = plain_track(&mut s, 1, ChannelFormat::Stereo);
        plain_track(&mut s, 2, ChannelFormat::Stereo);
        let mut p = Pair::new();
        let before = Arc::new(s.clone());
        assert!((0..10).all(|k| p.same(&before, k * 128, 128)));
        s.tracks.retain(|t| t.id != gone);
        let without = Arc::new(s.clone());
        assert!((10..10 + gap).all(|k| p.same(&without, k * 128, 128)), "{gap} blocks without the track");
        plain_track(&mut s, 3, ChannelFormat::Stereo);
        let after = Arc::new(s);
        assert!((10 + gap..30).all(|k| p.same(&after, k * 128, 128)), "a new track {gap} blocks after the old one went");
    }
}

#[test]
fn a_track_plays_on_while_its_width_changes() {
    let mut s = Session::default();
    let id = plain_track(&mut s, 1, ChannelFormat::Stereo);
    let mut p = Pair::new();
    let before = Arc::new(s.clone());
    assert!((0..10).all(|k| p.same(&before, k * 128, 128)));
    for (i, format) in [ChannelFormat::Mono, ChannelFormat::Stereo].into_iter().enumerate() {
        s.track_mut(id).unwrap().format = format;
        let now = Arc::new(s.clone());
        for k in 0..10 {
            p.same(&now, (10 + 10 * i as i64 + k) * 128, 128);
            assert!(p.peak_of(128) > 0.1, "{format:?}, block {k}");
        }
    }
}

/// Random edits, jumps and loops, with helpers that get as far as they get: soon after each edit every sample is the
/// one a single thread makes, and it stays that way.
#[test]
fn random_edits_and_loops_sound_like_one_thread() {
    for song in 0..12u32 {
        let mut x = song.wrapping_mul(2_654_435_761).wrapping_add(12_345).max(1);
        let mut dice = |n: u32| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x % n
        };
        let width = |mono: bool| if mono { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let mut s = Session::default();
        let mut seed = song * 1000;
        for _ in 0..3 + dice(6) {
            seed += 1;
            plain_track(&mut s, seed, width(dice(2) == 0));
        }
        let mut p = Pair::new();
        let frames = [64usize, 128, 256][dice(3) as usize];
        let (mut pos, mut looped, mut since, mut edits) = (0i64, None::<Range>, 0, Vec::new());
        let mut now = Arc::new(s.clone());
        for _ in 0..1_200 {
            if since > 40 {
                since = 0;
                let i = dice(s.tracks.len() as u32) as usize;
                let edit = dice(10);
                edits.push(edit);
                match edit {
                    0 | 1 => {
                        seed += 1;
                        plain_track(&mut s, seed, width(dice(2) == 0));
                    }
                    2 if s.tracks.len() > 1 => {
                        s.tracks.remove(i);
                    }
                    3 => {
                        s.tracks.remove(i);
                        seed += 1;
                        plain_track(&mut s, seed, ChannelFormat::Stereo);
                    }
                    4 => s.tracks[i].format = width(s.tracks[i].format != ChannelFormat::Mono),
                    5 => s.tracks[i].mixer.solo ^= true,
                    6 => s.tracks[i].mixer.mute ^= true,
                    7 => s.tracks[i].playlist_mut().unwrap().clips[0].muted ^= true,
                    8 => {
                        pos = i64::from(dice(40_000));
                        looped = (dice(3) > 0).then(|| Range::new(pos, pos + 300 + i64::from(dice(3_000))));
                        p.ahead.set_ahead_plan(looped, None);
                        p.plain.reset();
                        p.ahead.reset();
                    }
                    _ => s.tracks[i].mixer.volume_db = -(dice(20) as f32),
                }
                now = Arc::new(s.clone());
            }
            if let Some(l) = looped.filter(|l| pos >= l.end) {
                pos = l.start;
            }
            let n = looped.map_or(frames, |l| frames.min((l.end - pos) as usize));
            p.plain.render(&now, pos, n, &mut p.outs[0]);
            p.ahead.render_shared(&now, pos, n, &mut p.outs[1]);
            since += 1;
            let same = p.outs[0].iter().zip(&p.outs[1]).all(|(a, b)| a[..n].iter().zip(&b[..n]).all(|(a, b)| (a - b).abs() < 1e-6));
            assert!(same || since <= 3 * DEPTH, "song {song}, edits {edits:?}, {since} blocks after the last, at {pos}, loop {looped:?}");
            pos += n as i64;
        }
        assert_eq!(p.ahead.ahead_stats().missed, 0);
    }
}

#[test]
fn a_track_frozen_and_unfrozen_while_it_plays_sounds_the_same() {
    let mut s = song();
    let track = s.tracks.iter().find(|t| t.kind == TrackKind::Audio).unwrap().id;
    let render = soundcraft_mix::FreezeRender::new(&s, track).unwrap().step(|| true).unwrap().unwrap();
    let source = SourceId(5_000);
    s.pool.insert(source, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: render })));
    let live = Arc::new(s.clone());
    soundcraft_mix::set_frozen_source(&mut s, track, Some(source));
    let frozen = Arc::new(s);
    let mut p = Pair::new();
    for k in 0..90 {
        let now = if (k / 30) % 2 == 0 { &live } else { &frozen };
        p.same(now, k * 128, 128);
        // The one rendered ahead goes over to its frozen audio once what was ready has played, which rounds differently.
        let off = p.outs[0].iter().flatten().zip(p.outs[1].iter().flatten()).fold(0.0f32, |m, (a, b)| m.max((a - b).abs()));
        assert!(off < 1e-6, "block {k} is off by {off}");
        assert!(k < 30 || p.peak_of(128) > 0.0, "something plays in block {k}");
    }
    assert_eq!(p.ahead.ahead_stats().missed, 0);
}

#[test]
fn blocks_checked_beforehand_sound_the_same() {
    let s = soundcraft_mix::PreparedSendSession::owned(Arc::new(song()));
    let mut p = Pair::new();
    for k in 0..100 {
        p.plain.render_prepared(&s, k * 256, 256, &mut p.outs[0]);
        p.ahead.render_shared_prepared(&s, k * 256, 256, &mut p.outs[1]);
        p.settle();
        assert!(p.outs[0].iter().zip(&p.outs[1]).all(|(a, b)| a[..256] == b[..256]), "block {k}");
    }
    assert!(p.peak() > 0.01, "something plays");
    assert!(p.ahead.ahead_stats().ready > 0);
}

#[test]
fn a_track_says_what_it_costs_and_who_rendered_it() {
    let mut s = Session::default();
    let track = audio_track(&mut s, 1, &["plate_reverb"]);
    let s = Arc::new(s);
    let mut p = Pair::new();
    for k in 0..20 {
        assert!(p.same(&s, k * 128, 128));
    }
    let (plain, ahead) = (p.plain.meters[&track].cost, p.ahead.meters[&track].cost);
    assert!(ahead.helper && !plain.helper);
    for cost in [plain, ahead] {
        assert!(cost.spent > 0.0 && cost.peak > 0.0, "{cost:?}");
        assert!((cost.audio * RATE as f32 - 128.0).abs() < 1.0, "it is for the audio of the block: {cost:?}");
    }
}

/// Notes the values it is sent.
struct Sent(Box<dyn Plugin>, Arc<Mutex<Vec<String>>>);

impl Plugin for Sent {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.0.info()
    }
    fn prepare(&mut self, sr: f32, mb: usize, ch: usize) {
        self.0.prepare(sr, mb, ch);
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, _: f32) -> bool {
        self.1.lock().unwrap().push(id.into());
        true
    }
    fn param(&self, _: &str) -> Option<f32> {
        None
    }
    fn process(&mut self, _: &mut [Vec<f32>], _: usize) {}
}

#[test]
fn a_plugin_on_a_helper_gets_a_value_again_on_request_only() {
    let mut s = Session::default();
    let track = audio_track(&mut s, 1, &["clap:test.sent"]);
    let insert = s.track_mut(track).unwrap().mixer.inserts[0].as_mut().unwrap();
    insert.params.extend([("a".to_string(), 1.0), ("b".to_string(), 2.0)]);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let mut p = Pair::new();
    p.ahead.set_external_instances(true);
    let plugin = Box::new(Sent(soundcraft_dsp::create("eq_1band").unwrap(), Arc::clone(&sent)));
    p.ahead.adopt(vec![PreparedInstance { track, slot: 0, id: "clap:test.sent".into(), ch: 2, plugin }]);
    let s = Arc::new(s);
    let mut pos = 0;
    let mut play = |p: &mut Pair| {
        for _ in 0..20 {
            p.ahead.render_shared(&s, pos, 128, &mut p.outs[1]);
            p.settle();
            pos += 128;
        }
        std::mem::take(&mut *sent.lock().unwrap())
    };
    play(&mut p);
    assert!(play(&mut p).is_empty());
    assert!(p.ahead.ahead_stats().ready > 0, "a helper has the plugin");
    p.ahead.resend_param(&s, track, 0, "b");
    assert_eq!(play(&mut p), ["b"]);
}

/// What the player does between blocks: the sessions the lanes are done with go back to be dropped.
fn give_back(e: &mut MixEngine) {
    let mut room = MixEngine::room_for_old_sessions();
    e.swap_old_sessions(&mut room);
}

/// Session A with four tracks plays and stops, session B with one track is opened and plays.
#[test]
fn another_session_lets_go_of_the_audio_of_the_last_one() {
    let mut a = Session::default();
    for i in 0..4 {
        audio_track(&mut a, 1 + i, &[]);
    }
    let audio = Arc::downgrade(a.pool.get(SourceId(1001)).unwrap());
    let a = Arc::new(a);
    let mut p = Pair::new();
    for k in 0..20 {
        p.ahead.render_shared(&a, k * 128, 128, &mut p.outs[1]);
        p.settle();
    }
    // Stop, as the player's idle callback does it.
    p.ahead.reset();
    p.ahead.flush_edits();
    drop(a);
    let mut b = Session::default();
    // Another id: none of the old tracks is in it.
    for _ in 0..5 {
        b.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    }
    b.tracks.drain(..4);
    let b = Arc::new(b);
    for k in 0..200 {
        p.ahead.render_shared(&b, k * 128, 128, &mut p.outs[1]);
        p.settle();
        give_back(&mut p.ahead);
    }
    p.ahead.reset();
    p.ahead.flush_edits();
    give_back(&mut p.ahead);
    assert_eq!(audio.strong_count(), 0, "the closed session's audio is still in memory");
}

/// Its input is monitored, so it comes back from the helpers. In the next session, a track with the same number stays on
/// the audio thread as well: nobody uses its lane again.
#[test]
fn a_track_that_is_no_longer_with_the_helpers_lets_go_of_the_last_session() {
    let mut a = Session::default();
    let id = audio_track(&mut a, 1, &[]);
    let audio = Arc::downgrade(a.pool.get(SourceId(1001)).unwrap());
    let a = Arc::new(a);
    let mut p = Pair::new();
    p.ahead.keep_on_audio_thread(|plugin| plugin == "eq_7band");
    for k in 0..20 {
        p.ahead.render_shared(&a, k * 128, 128, &mut p.outs[1]);
        p.settle();
    }
    let mut monitored = Session::clone(&a);
    monitored.track_mut(id).unwrap().mixer.input_monitor = true;
    let monitored = Arc::new(monitored);
    for k in 20..40 {
        p.ahead.render_shared(&monitored, k * 128, 128, &mut p.outs[1]);
        p.settle();
    }
    drop((a, monitored));
    let mut b = Session::default();
    assert_eq!(audio_track(&mut b, 2, &["eq_7band"]), id);
    let b = Arc::new(b);
    for k in 40..60 {
        p.ahead.render_shared(&b, k * 128, 128, &mut p.outs[1]);
        p.settle();
        give_back(&mut p.ahead);
    }
    assert_eq!(audio.strong_count(), 0, "the closed session's audio is still in memory");
}

#[test]
fn what_a_track_costs_is_measured_only_while_it_plays() {
    let mut s = Session::default();
    let track = audio_track(&mut s, 1, &["plate_reverb"]);
    let s = Arc::new(s);
    let mut p = Pair::new();
    for k in 0..20 {
        assert!(p.same(&s, k * 128, 128));
    }
    assert!(p.ahead.meters[&track].cost.audio > 0.0);
    p.ahead.monitor_only = true;
    p.ahead.render_shared(&s, 20 * 128, 128, &mut p.outs[1]);
    assert_eq!(p.ahead.meters[&track].cost.audio, 0.0);
}
