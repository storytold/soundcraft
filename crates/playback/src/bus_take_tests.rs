//! Takes of busses (#1931), as the output callback writes them.

use super::record::{InputRing, Recorder, TakeFiles};
use super::*;
use soundcraft_mix::render_bus;
use soundcraft_model::{BusId, ChannelFormat, Clip, Insert, Route, SourceAudio, SourceId, TrackKind};
use std::path::{Path, PathBuf};

/// Delay compensation makes the bus of [`session`] this late.
const LATE: usize = 240;

/// Frames of a callback here: not a whole number of blocks.
const CALLBACK: usize = 700;

/// A session whose bus `Mix` gets a clip of `format`. No two samples of a channel are alike.
fn session_of(format: ChannelFormat) -> (Session, BusId) {
    let mut s = Session::default();
    s.edit.click = false;
    let mix = s.add_bus("Mix", format);
    let source = s.add_track(TrackKind::Audio, format, None);
    let ramp = |level: f32| (0..24_000).map(|i| level * (0.5 + i as f32 / 48_000.0)).collect();
    let channels = [0.5, -0.25, 0.4, -0.3].into_iter().take(format.channels()).map(ramp).collect();
    s.pool.insert(SourceId(6), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels })));
    let id = s.new_clip_id();
    let track = s.track_mut(source).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(id, "ramp", SourceId(6), 0, 0, 24_000));
    track.mixer.output = Route::Bus(mix);
    (s, mix)
}

/// An insert that only delays, by [`LATE`].
fn delay() -> Option<Insert> {
    let mut delay = Insert::new("compressor");
    delay.params.insert("lookahead".into(), 5.0);
    delay.params.insert("ratio".into(), 1.0);
    Some(delay)
}

/// A stereo one, whose clip goes through an insert that delays it.
fn session() -> (Session, BusId) {
    let (mut s, mix) = session_of(ChannelFormat::Stereo);
    s.tracks[0].mixer.inserts[0] = delay();
    (s, mix)
}

/// The output callback playing a session, and a recorder armed for a take of its bus.
struct Pass {
    st: AudioState,
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    /// An input device, which sends the same loud signal all the time.
    input: Arc<InputRing>,
    recorder: Recorder,
    file: PathBuf,
}

impl Pass {
    fn new(name: &str, s: &Session, bus: BusId, format: ChannelFormat) -> Pass {
        let shared = Shared::new();
        let (tx, rx) = channel();
        let mut st = AudioState::new(rx, Arc::clone(&shared), Arc::new(s.clone()), 48_000.0, channel().0);
        // The player sends this with each session. The tests that send another one go on without.
        st.mix.replace_path_pdc(PreparedPathPdc::prepare(s, BLOCK));
        let input = InputRing::new(2, 48_000);
        tx.send(Cmd::Input(Arc::clone(&input), false)).unwrap();
        let file = std::env::temp_dir().join(format!("soundcraft-bus-take-{name}-{}.wav", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut recorder = Recorder::of_bus(Route::Bus(bus), format, 48_000);
        let files = TakeFiles {
            create_parent: false,
            samples: u64::MAX,
            part: |first: &Path, _| first.to_path_buf(),
            header: |_, rate, channels, frames| craft_audio::wav_float_header(rate, channels, frames).map_err(std::io::Error::other),
        };
        recorder.arm(vec![(TrackId(1), (0..format.channels()).collect(), file.clone())], files).unwrap();
        Pass { st, tx, shared, input, recorder, file }
    }

    fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.tx.send(Cmd::Play { id: 0, from, end, looped }).unwrap();
    }

    /// What [`Player::record_busses`] and [`Player::set_recording`] send.
    fn record(&self, start: Option<Samples>) {
        self.tx.send(Cmd::Busses([self.recorder.tap(start).unwrap()].into())).unwrap();
        self.tx.send(Cmd::Recording(true, 0)).unwrap();
    }

    fn callbacks(&mut self, count: usize) {
        for _ in 0..count {
            self.input.push(&[0.9; 2 * CALLBACK]);
            self.st.fill(&mut [0.0; 2 * CALLBACK], 2);
        }
    }

    fn position(&self) -> Samples {
        self.shared.position.load(Ordering::Relaxed)
    }

    fn playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// The channels of the take.
    fn take(mut self) -> Vec<Vec<f32>> {
        let (takes, problem) = self.recorder.finish();
        assert_eq!((takes, problem), (vec![(TrackId(1), self.file.clone())], None));
        let audio = craft_audio::decode(&std::fs::read(&self.file).unwrap(), None).unwrap().1;
        let _ = std::fs::remove_file(&self.file);
        audio.channels
    }
}

/// `take` is what `file.bounce_mix` writes for the bus of `s` from `from` on, on every channel.
fn assert_bus(s: &Session, bus: BusId, take: &[Vec<f32>], from: Samples, what: &str) {
    let len = take[0].len();
    let want = render_bus(s, bus, Range::new(from, from + len as i64), 512);
    assert_eq!(take.len(), want.len());
    for (c, (got, want)) in take.iter().zip(&want).enumerate() {
        // Without delay compensation the bus starts with the delay.
        assert!(want.iter().skip(LATE).all(|x| x.abs() > 0.1), "{what}: the bus is heard all the time");
        let off = got.iter().zip(want).position(|(a, b)| (a - b).abs() > 1e-5);
        assert_eq!(off, None, "{what}: channel {c} of {len} frames differs from there on");
    }
}

#[test]
fn a_stopped_track_hears_and_meters_its_bus_without_an_input_device() {
    let (mut s, bus) = session_of(ChannelFormat::Stereo);
    s.tracks[0].mixer.inserts[0] = Some(Insert::new("signal_generator"));
    let source = s.tracks[0].id;
    let rec = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    for input in [Route::Hardware("In 1".into()), Route::Bus(bus)] {
        let mixer = &mut s.track_mut(rec).unwrap().mixer;
        (mixer.input, mixer.input_monitor) = (input.clone(), true);
        let mut st = AudioState::new(channel().1, tests::test_shared(), Arc::new(s.clone()), 48_000.0, channel().0);
        let mut out = [0.0; 2 * CALLBACK];
        st.fill(&mut out, 2);
        let heard = input == Route::Bus(bus);
        assert_eq!(out.iter().any(|x| x.abs() > 0.0), heard, "{input:?}");
        let meters = st.shared.meters.lock().unwrap();
        assert_eq!(meters.tracks.get(&source).is_some_and(|m| m.peak[0] > 0.0), heard, "{input:?}");
        assert_eq!(meters.main.peak[0] > 0.0, heard, "{input:?}");
    }
}

/// Also at half speed: the bus goes at the pace of the timeline, unlike an input (#3279).
#[test]
fn a_take_of_a_bus_is_the_bus_sample_by_sample() {
    for (compensated, speed) in [(true, 1_000), (false, 1_000), (true, 500)] {
        let (mut s, bus) = session();
        s.edit.delay_compensation = compensated;
        let mut pass = Pass::new(&format!("plain-{compensated}-{speed}"), &s, bus, ChannelFormat::Stereo);
        pass.shared.speed.store(speed, Ordering::Relaxed);
        pass.record(None);
        pass.play(1_000, None, None);
        pass.callbacks(10);
        let played = usize::try_from(pass.position() - 1_000).unwrap();
        let take = pass.take();
        // At half speed the mix is a little ahead of the playhead, for the filter that slows it down.
        let ahead = take[0].len() + if compensated { LATE } else { 0 } - played;
        assert!(ahead == 0 || speed < 1_000 && ahead < 64, "{ahead} frames more than played at speed {speed}");
        assert_bus(&s, bus, &take, 1_000, &format!("delay compensation {compensated}, speed {speed}"));
    }
}

/// As the track hears the bus: both sides at -6 dB.
#[test]
fn a_mono_take_of_a_stereo_bus_holds_both_sides() {
    let (s, bus) = session();
    let mut pass = Pass::new("mono", &s, bus, ChannelFormat::Mono);
    pass.record(None);
    pass.play(1_000, None, None);
    pass.callbacks(4);
    let take = pass.take();
    let both = render_bus(&s, bus, Range::new(1_000, 1_000 + take[0].len() as i64), 512);
    assert_eq!(take.len(), 1);
    for (at, got) in take[0].iter().enumerate() {
        let want = 0.5 * (both[0][at] + both[1][at]);
        assert!((got - want).abs() < 1e-5, "sample {at}: {got}, want {want}");
    }
}

/// As the track hears the bus: a quad one has nothing for the centre and the LFE of a 5.1 track.
#[test]
fn a_surround_take_of_another_surround_bus_has_every_channel_in_its_place() {
    let (s, bus) = session_of(ChannelFormat::Quad);
    let mut pass = Pass::new("surround", &s, bus, ChannelFormat::Surround51);
    pass.record(None);
    pass.play(1_000, None, None);
    pass.callbacks(4);
    let mut take = pass.take();
    // L, R, C, LFE, Ls, Rs.
    assert!(take.drain(2..4).flatten().all(|x| x == 0.0), "the centre and the LFE");
    assert_bus(&s, bus, &take, 1_000, "the channels of the bus");
}

/// The bus has what is at the end later than the pass gets there.
#[test]
fn a_pass_that_ends_by_itself_holds_the_bus_up_to_the_end() {
    let (s, bus) = session();
    let mut pass = Pass::new("end", &s, bus, ChannelFormat::Stereo);
    pass.record(None);
    pass.play(1_000, Some(5_000), None);
    pass.callbacks(10);
    assert!(!pass.playing());
    let take = pass.take();
    assert_eq!(take[0].len(), 4_000);
    assert_bus(&s, bus, &take, 1_000, "up to the end");
}

/// The last punched frame reaches the bus after punch-out. Post-roll may be shorter
/// than that delay, or the app may see the next block well after the bus caught up.
#[test]
fn a_punched_bus_stops_exactly_at_the_selection_during_post_roll() {
    for post_roll in [120, 2_400] {
        let (s, bus) = session();
        let mut pass = Pass::new(&format!("bus-post-roll-{post_roll}"), &s, bus, ChannelFormat::Stereo);
        let start = 1_000;
        let frames = 4 * CALLBACK;
        let punch = Range::new(start + 400, start + frames as i64);
        let end = punch.end + post_roll;
        pass.record(None);
        pass.tx.send(Cmd::Punch(Some(punch), false)).unwrap();
        pass.play(start, Some(end), None);
        pass.callbacks(4);
        assert_eq!(pass.position(), punch.end);
        assert_eq!(pass.recorder.taken(), (frames - LATE) as u64, "the last frames are still on their way");
        pass.callbacks(1);
        assert_eq!(pass.recorder.taken(), frames as u64);
        assert_eq!(pass.position(), end.min(punch.end + CALLBACK as i64));
        pass.callbacks(5);
        assert!(!pass.playing());
        let take = pass.take();
        assert_eq!(take[0].len(), frames, "the bus records no post-roll");
        assert_bus(&s, bus, &take, start, "pre-roll and the complete punch");
    }
}

#[test]
fn short_post_roll_finishes_a_late_bus_while_midi_waits_for_the_heard_punch() {
    let (s, bus) = session();
    let mut pass = Pass::new("bus-midi-post-roll", &s, bus, ChannelFormat::Stereo);
    let feed = Arc::new(midi::MidiFeed::default());
    feed.set_connected(1);
    feed.set_clock(1_000);
    pass.shared.output_latency.observe(Some(std::time::Duration::from_millis(10)), 480, 48_000);
    pass.tx.send(Cmd::Midi(Arc::clone(&feed))).unwrap();
    pass.record(None);
    let punch = Range::new(0, 2_800);
    let end = punch.end + 120;
    pass.tx.send(Cmd::Punch(Some(punch), true)).unwrap();
    pass.play(0, Some(end), None);
    pass.callbacks(5);
    assert_eq!((pass.position(), pass.playing()), (end, true));
    // At the next callback the event is 7 ms old. It belongs to the selection even
    // though the app has already reached the end of the post-roll.
    feed.set_clock(67_000);
    feed.receive(0, &[0x90, 60, 100]);
    feed.set_clock(74_000);
    pass.callbacks(1);
    let mut events = Vec::new();
    feed.take_recorded(&mut events);
    assert_eq!(events.iter().map(|e| e.at).collect::<Vec<_>>(), [3_500 - 480 - 336]);
    assert_eq!((pass.position(), pass.playing()), (end, false));
    let take = pass.take();
    assert_eq!(take[0].len(), punch.end as usize);
    assert_bus(&s, bus, &take, 0, "short post-roll with MIDI");
}

/// For MIDI the pass is over at its end, also when Stop comes while it waits for the bus: a key held that long doesn't
/// make the take longer, and one pressed meanwhile isn't in it.
#[test]
fn a_midi_take_ends_with_the_pass_while_the_bus_catches_up() {
    for stop in [false, true] {
        let (s, bus) = session();
        let mut pass = Pass::new("midi", &s, bus, ChannelFormat::Stereo);
        let feed = Arc::new(midi::MidiFeed::default());
        feed.set_connected(1);
        feed.set_clock(1);
        pass.tx.send(Cmd::Midi(Arc::clone(&feed))).unwrap();
        let end = (4 * CALLBACK - LATE / 2) as i64;
        pass.play(0, Some(end), None);
        pass.callbacks(1);
        pass.record(Some(pass.position()));
        pass.callbacks(1);
        feed.receive(0, &[0x90, 60, 100]);
        pass.callbacks(2);
        assert_eq!((pass.position(), pass.playing()), (end, true), "the bus isn't there yet");
        feed.receive(0, &[0x80, 60, 0]);
        feed.receive(0, &[0x90, 64, 100]);
        if stop {
            pass.tx.send(Cmd::Stop).unwrap();
        }
        pass.callbacks(1);
        assert_eq!((pass.position(), pass.playing()), (end, false), "stop: {stop}");
        let ended = feed.end_pass();
        pass.tx.send(Cmd::Recording(false, ended)).unwrap();
        pass.callbacks(1);
        let mut played = Vec::new();
        feed.take_recorded(&mut played);
        let keys: Vec<_> = played.iter().map(|e| (e.status, e.data1)).collect();
        assert_eq!((keys, feed.stopped_at(ended)), (vec![(0x90, 60)], Some(end)), "stop: {stop}");
        pass.take();
    }
}

/// The pass plays on for the bus that a return with a delay plays into. The other bus isn't late.
#[test]
fn takes_of_busses_that_are_not_equally_late_both_end_where_the_pass_does() {
    let (mut s, bus) = session_of(ChannelFormat::Stereo);
    let late = s.add_bus("Late", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mixer = &mut s.track_mut(aux).unwrap().mixer;
    (mixer.input, mixer.output, mixer.inserts[0]) = (Route::Bus(bus), Route::Bus(late), delay());
    let mut pass = Pass::new("not-late", &s, bus, ChannelFormat::Stereo);
    let other = Pass::new("late", &s, late, ChannelFormat::Stereo);
    pass.tx.send(Cmd::Busses([&pass, &other].map(|p| p.recorder.tap(None).unwrap()).into())).unwrap();
    pass.tx.send(Cmd::Recording(true, 0)).unwrap();
    pass.play(1_000, Some(5_000), None);
    pass.callbacks(10);
    for (pass, bus, what) in [(pass, bus, "the bus that isn't late"), (other, late, "the bus that is late")] {
        let take = pass.take();
        assert_eq!(take[0].len(), 4_000, "{what}");
        assert_bus(&s, bus, &take, 1_000, what);
    }
}

/// Two returns, each with a delay, come one after the other before the bus. The take is what went into the first one.
#[test]
fn a_take_of_a_bus_behind_two_late_returns_is_in_time() {
    let (source, first) = session();
    let mut s = source.clone();
    let [second, last] = ["Second", "Last"].map(|name| s.add_bus(name, ChannelFormat::Stereo));
    for (input, output) in [(first, second), (second, last)] {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let mixer = &mut s.track_mut(aux).unwrap().mixer;
        (mixer.input, mixer.output, mixer.inserts[0]) = (Route::Bus(input), Route::Bus(output), delay());
    }
    let rec = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    s.track_mut(rec).unwrap().mixer.input = Route::Bus(last);
    for heard in [false, true] {
        s.track_mut(rec).unwrap().mixer.input_monitor = heard;
        let mut pass = Pass::new(&format!("two-returns-{heard}"), &s, last, ChannelFormat::Stereo);
        pass.record(None);
        pass.play(1_000, Some(5_000), None);
        pass.callbacks(10);
        assert!(!pass.playing());
        let take = pass.take();
        assert_eq!(take[0].len(), 4_000);
        assert_bus(&source, first, &take, 1_000, &format!("its track hears it: {heard}"));
    }
}

#[test]
fn loop_recording_a_bus_keeps_in_step_with_the_loop() {
    let (s, bus) = session();
    let mut pass = Pass::new("loop", &s, bus, ChannelFormat::Stereo);
    pass.record(None);
    pass.play(1_000, None, Some(Range::new(1_000, 4_000)));
    pass.callbacks(15);
    let take = pass.take();
    assert!(take[0].len() > 3 * 3_000);
    for round in 0..3 {
        let round_of = |c: &Vec<f32>| c[round * 3_000..(round + 1) * 3_000].to_vec();
        assert_bus(&s, bus, &take.iter().map(round_of).collect::<Vec<_>>(), 1_000, &format!("round {round}"));
    }
}

/// Where Record was pressed is where the take goes. By the time the callback hears of it, it is `gone` further on. The bus
/// is late, so it still holds what is up to that far back; the rest is silence.
#[test]
fn a_take_of_a_bus_begun_while_playing_starts_where_record_was_pressed() {
    for gone in [0, 100, LATE + 60] {
        let (s, bus) = session();
        let mut pass = Pass::new(&format!("punch-in-{gone}"), &s, bus, ChannelFormat::Stereo);
        pass.play(0, None, None);
        pass.callbacks(3);
        let pressed = pass.position() - gone as i64;
        pass.record(Some(pressed));
        pass.callbacks(5);
        let mut take = pass.take();
        let silent = gone.saturating_sub(LATE);
        assert!(take.iter().all(|c| c[..silent].iter().all(|x| *x == 0.0)), "{gone}");
        take.iter_mut().for_each(|c| drop(c.drain(..silent)));
        assert_bus(&s, bus, &take, pressed + silent as i64, &format!("{gone} further on"));
    }
}

/// Record is pressed 710 samples before the callback hears of it. In between, the loop went round.
#[test]
fn a_take_of_a_bus_begun_just_before_the_loop_goes_round_starts_where_record_was_pressed() {
    let (s, bus) = session();
    let mut pass = Pass::new("punch-in-loop", &s, bus, ChannelFormat::Stereo);
    pass.play(0, None, Some(Range::new(0, 3_000)));
    pass.callbacks(5);
    let at = pass.position();
    assert!((LATE as i64..710).contains(&at), "just gone round: {at}");
    pass.record(Some(at + 3_000 - 710));
    pass.callbacks(2);
    let more = pass.position() - at;
    let mut take = pass.take();
    let silent = 710 - LATE;
    assert_eq!(take[0].len(), silent + more as usize);
    take.iter_mut().for_each(|c| drop(c.drain(..silent)));
    assert_bus(&s, bus, &take, at - LATE as i64, "the round after");
}

/// The insert that delays the bus is taken out in the middle of the pass, and put in again. When it goes, the bus jumps over
/// what is still in it.
#[test]
fn a_take_of_a_bus_stays_in_step_when_the_delay_changes() {
    let (s, bus) = session();
    let mut prompt = s.clone();
    prompt.tracks[0].mixer.inserts[0] = None;
    let mut pass = Pass::new("delay-changes", &s, bus, ChannelFormat::Stereo);
    pass.record(None);
    pass.play(1_000, None, None);
    for s in [&s, &prompt, &s] {
        pass.tx.send(Cmd::Session(Arc::new(s.clone()), Vec::new(), None)).unwrap();
        pass.callbacks(4);
    }
    let played = usize::try_from(pass.position() - 1_000).unwrap();
    let take = pass.take();
    assert_eq!(take[0].len(), played - LATE);
    let want = render_bus(&s, bus, Range::new(1_000, 1_000 + take[0].len() as i64), 512);
    let off: Vec<usize> = (0..take[0].len()).filter(|&i| (take[0][i] - want[0][i]).abs() > 1e-5).collect();
    assert_eq!(off, (off[0]..off[0] + LATE).collect::<Vec<_>>(), "only what the bus jumped over is not in the take");
    assert!(off.iter().all(|&i| take[0][i] == 0.0), "that is silence");
}

/// The pass plays on for a bus that is later still. When the delay of the other one goes meanwhile, what its take lacks up
/// to the end is silence, and nothing comes after that.
#[test]
fn a_take_of_a_bus_is_as_long_as_the_pass_when_the_delay_goes_at_its_end() {
    let (mut s, bus) = session();
    let later = s.add_bus("Later", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mixer = &mut s.track_mut(aux).unwrap().mixer;
    (mixer.input, mixer.output, mixer.inserts[0]) = (Route::Bus(bus), Route::Bus(later), delay());
    let mut prompt = s.clone();
    prompt.tracks[0].mixer.inserts[0] = None;
    for before in 1..8 {
        let mut pass = Pass::new(&format!("delay-goes-{before}"), &s, bus, ChannelFormat::Stereo);
        let other = Pass::new(&format!("later-{before}"), &s, later, ChannelFormat::Stereo);
        pass.tx.send(Cmd::Busses([&pass, &other].map(|p| p.recorder.tap(None).unwrap()).into())).unwrap();
        pass.tx.send(Cmd::Recording(true, 0)).unwrap();
        pass.play(1_000, Some(5_000), None);
        pass.callbacks(before);
        pass.tx.send(Cmd::Session(Arc::new(prompt.clone()), Vec::new(), None)).unwrap();
        pass.callbacks(8);
        assert!(!pass.playing());
        other.take();
        assert_eq!(pass.take()[0].len(), 4_000, "after {before} callbacks");
    }
}

#[test]
fn takes_of_busses_are_freed_on_the_ui_thread() {
    let (s, bus) = session();
    let mut pass = Pass::new("freed", &s, bus, ChannelFormat::Stereo);
    let mut side = Side::new(48_000.0, channel().1);
    let mut given = Vec::new();
    for _ in 0..3 {
        let taps: Arc<[record::BusTap]> = [pass.recorder.tap(None).unwrap()].into();
        given.push(Arc::downgrade(&taps));
        side.give_busses(&pass.tx, taps);
        pass.callbacks(1);
        assert!(given.iter().all(|taps| taps.strong_count() > 0), "freed on the audio thread");
    }
    side.collect_garbage();
    let kept: Vec<_> = given.iter().map(|taps| taps.strong_count() > 0).collect();
    assert_eq!(kept, [false, false, true], "only what the audio thread has is left");
}

/// An armed track with no clips hears its delayed bus only where it punches in.
fn monitored_bus(name: &str, round: Range, punch: Option<Range>) -> Pass {
    let (mut s, bus) = session();
    let rec = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mixer = &mut s.track_mut(rec).unwrap().mixer;
    (mixer.input, mixer.record_arm) = (Route::Bus(bus), true);
    s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, true);
    let pass = Pass::new(name, &s, bus, ChannelFormat::Stereo);
    pass.record(None);
    pass.tx.send(Cmd::Punch(punch, false)).unwrap();
    pass.play(round.start, None, Some(round));
    pass
}

/// An aux plays a hardware input into the bus (#1960), beside a clip. The take has the two as they were heard, also when
/// a slow insert makes the clips late, on the track of the clip or on one that plays elsewhere. Someone who plays along
/// hears them that much later, too.
#[test]
fn a_take_of_a_bus_has_a_live_input_beside_the_clips_as_it_was_heard() {
    for slow in [None, Some(0), Some(3)] {
        let (mut s, bus) = session_of(ChannelFormat::Stereo);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let rec = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mixer = &mut s.track_mut(aux).unwrap().mixer;
        (mixer.input, mixer.output) = (Route::Hardware("In 1".into()), Route::Bus(bus));
        let mixer = &mut s.track_mut(rec).unwrap().mixer;
        (mixer.input, mixer.input_monitor) = (Route::Bus(bus), true);
        if let Some(track) = slow {
            s.tracks[track].mixer.inserts[0] = delay();
        }
        let mut pass = Pass::new(&format!("live-{slow:?}"), &s, bus, ChannelFormat::Stereo);
        pass.record(None);
        pass.play(1_000, None, None);
        // The input rises by the same step from frame to frame.
        let mut input = (0..).map(|i| i as f32 / 20_000.0).flat_map(|x| [x, -x]);
        // Fewer than three blocks are not enough to start reading from.
        for _ in 0..3 {
            pass.input.push(&input.by_ref().take(2 * CALLBACK).collect::<Vec<_>>());
        }
        let mut heard = Vec::new();
        for _ in 0..10 {
            pass.input.push(&input.by_ref().take(2 * CALLBACK).collect::<Vec<_>>());
            let mut out = [0.0; 2 * CALLBACK];
            pass.st.fill(&mut out, 2);
            heard.extend(out);
        }
        let late = pass.st.mix.latency;
        assert_eq!(late, if slow.is_some() { LATE } else { 0 });
        let take = pass.take();
        for (c, channel) in take.iter().enumerate() {
            let heard = heard.iter().skip(2 * late + c).step_by(2);
            let off = channel.iter().zip(heard).position(|(a, b)| (a - b).abs() > 1e-5);
            assert_eq!(off, None, "slow track {slow:?}: channel {c} differs from what was heard from there on");
        }
        let step = 0.5 / 48_000.0 + 1.0 / 20_000.0;
        assert!(take[0][CALLBACK..].windows(2).all(|w| (w[1] - w[0] - step).abs() < 1e-5), "the clip and the input, without a gap");
    }
}

/// Loop Record uses the loop as the punch range so the track plays its clips through the pre-roll.
#[test]
fn loop_record_keeps_the_delayed_bus_audible_across_the_wrap() {
    let round = Range::new(4_800, 14_400);
    let wrap = usize::try_from(round.len()).unwrap();
    for punch in [None, Some(round)] {
        let mut pass = monitored_bus(&format!("round-{}", punch.is_some()), round, punch);
        let mut left = Vec::new();
        while left.len() < wrap + CALLBACK {
            let mut out = [0.0; 2 * CALLBACK];
            pass.st.fill(&mut out, 2);
            left.extend(out.into_iter().step_by(2));
        }
        pass.take();
        let silent = left[wrap - CALLBACK..wrap + CALLBACK].iter().filter(|x| x.abs() < 0.1).count();
        assert_eq!(silent, 0, "silent samples around the wrap, punch {punch:?}");
    }
}

/// The player can loop a wider range than the part being punched.
#[test]
fn loop_record_keeps_a_shorter_punch_on_the_next_round() {
    let round = Range::new(4_800, 14_400);
    let punch = Range::new(6_000, 12_000);
    let mut pass = monitored_bus("short-punch", round, Some(punch));
    let mut out = vec![0.0; 2 * usize::try_from(round.len()).unwrap()];
    pass.st.fill(&mut out, 2);
    pass.st.fill(&mut out, 2);
    pass.take();
    for (frame, x) in out.iter().step_by(2).enumerate() {
        let at = round.start + frame as i64 - LATE as i64;
        assert_eq!(x.abs() > 0.1, punch.contains(at), "second round at {at}");
    }
}

/// A transport move can take a running pass back into the pre-roll.
#[test]
fn loop_record_keeps_the_pre_roll_when_moved_back_before_the_loop() {
    let round = Range::new(4_800, 14_400);
    let play = Cmd::Play { id: 0, from: 0, end: None, looped: Some(round) };
    for (name, cmd) in [("locate", Cmd::Locate(0)), ("restart", play)] {
        let mut pass = monitored_bus(name, round, Some(round));
        pass.callbacks(usize::try_from(round.len()).unwrap() / CALLBACK + 1);
        pass.tx.send(cmd).unwrap();
        let mut out = [0.0; 2 * CALLBACK];
        pass.st.fill(&mut out, 2);
        pass.take();
        assert!(out.iter().all(|x| *x == 0.0), "{name}: the recording track has no clips in the pre-roll");
    }
}
