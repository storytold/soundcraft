use super::reader::{FADE, sample};
use super::*;

/// The sample the main output renders for frame `at` on channel `c`: a slow sine, so that a jump
/// shows as a step.
fn tone(at: u64, c: usize) -> f32 {
    ((at as f64 * 0.02).sin() * 0.5) as f32 + c as f32
}

/// Two callbacks in device time: the main one renders `block` frames every `block` ticks, the
/// further one reads `read` frames every `read * pace` ticks. What the further device plays.
struct Pair {
    feed: Arc<Feed>,
    reader: Reader,
    block: usize,
    read: usize,
    pace: f64,
    rendered: u64,
    next_write: f64,
    next_read: f64,
    /// The main output renders nothing from this time to that.
    pause: std::ops::Range<f64>,
}

impl Pair {
    fn new(block: usize, read: usize, pace: f64) -> Pair {
        let feed = Arc::new(Feed::new(2, 2));
        Pair {
            reader: Reader::new(Arc::clone(&feed)),
            feed,
            block,
            read,
            pace,
            rendered: 0,
            next_write: 0.0,
            next_read: read as f64 * 0.37,
            pause: 0.0..0.0,
        }
    }

    fn run(&mut self, ticks: f64) -> Vec<[f32; 2]> {
        let mut played = Vec::new();
        let until = self.next_read + ticks;
        while self.next_read < until {
            if self.next_write <= self.next_read {
                if !self.pause.contains(&self.next_write) {
                    let block: Vec<f32> =
                        (0..self.block as u64).flat_map(|i| (0..4).map(move |c| (i, c))).map(|(i, c)| tone(self.rendered + i, c)).collect();
                    self.feed.write(&block, 4);
                    self.rendered += self.block as u64;
                }
                self.next_write += self.block as f64;
            } else {
                let mut out = vec![9.0; self.read * 2];
                self.reader.fill(&mut out, 2);
                played.extend(out.as_chunks::<2>().0);
                self.next_read += self.read as f64 * self.pace;
            }
        }
        played
    }

    fn gaps(&self) -> u64 {
        self.feed.gaps.load(Ordering::Relaxed)
    }
}

/// The largest step between neighbouring frames, past what the tone itself does.
fn jump(played: &[[f32; 2]]) -> f32 {
    played.array_windows::<2>().map(|[a, b]| (b[0] - a[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn devices_on_one_clock_play_the_mix_as_rendered() {
    for (block, read) in [(480, 480), (128, 480), (512, 64), (441, 1024)] {
        let mut pair = Pair::new(block, read, 1.0);
        let played = pair.run(400_000.0);
        // Its reserve may take a moment to settle.
        let from = 300_000;
        // Its own channels, 3 and 4 of the mix, and every frame in turn.
        let first = (0..pair.rendered).find(|&at| tone(at, 2) == played[from][0] && tone(at + 1, 2) == played[from + 1][0]).unwrap();
        for (i, frame) in played[from..].iter().enumerate() {
            assert_eq!(*frame, [tone(first + i as u64, 2), tone(first + i as u64, 3)], "block {block}, read {read}, frame {i}");
        }
        assert_eq!(pair.gaps(), 0);
    }
}

#[test]
fn clocks_that_drift_apart_neither_run_dry_nor_fall_behind() {
    for pace in [1.0003, 0.9997] {
        let mut pair = Pair::new(128, 128, pace);
        // The callbacks overtake each other three times.
        let played = pair.run(1_300_000.0);
        assert_eq!(pair.gaps(), 0, "pace {pace}");
        let from = 4 * 128 + 4 * FADE;
        assert!(jump(&played[from..]) < 0.02, "no click at pace {pace}: {}", jump(&played[from..]));
        let behind = pair.rendered - pair.reader.at;
        assert!(behind < 6 * 128, "pace {pace}: {behind} frames behind");
    }
}

#[test]
fn a_pause_of_either_side_fades_and_comes_back() {
    let mut pair = Pair::new(480, 480, 1.0);
    pair.pause = 48_000.0..96_000.0;
    let played = pair.run(200_000.0);
    assert!(played[90_000..95_000].iter().all(|f| *f == [0.0, 0.0]), "silent while nothing is rendered");
    assert!(played.last().unwrap()[0] != 0.0, "plays again");
    assert!(jump(&played) < 0.05, "without a click: {}", jump(&played));

    // The further device stops asking for a while: the main one is not held up, what waited is old.
    pair.next_read += 10.0 * FRAMES as f64;
    let late = pair.next_read;
    while pair.next_write < late {
        pair.feed.write(&vec![0.25; 480 * 4], 4);
        pair.next_write += 480.0;
    }
    assert_eq!(ExtraState::Opening, pair.feed.state());
    pair.feed.set_state(ExtraState::Playing);
    assert_eq!(ExtraState::Lost, pair.feed.state());
    let played = pair.run(100_000.0);
    assert!(jump(&played) < 0.05, "without a click: {}", jump(&played));
    assert!(pair.rendered.min(pair.feed.written.load(Ordering::Relaxed) - pair.reader.at) < 5 * 480, "at what is rendered now");
    assert_eq!(ExtraState::Playing, pair.feed.state());
}

/// A device plays once it asks for audio, however long that took, and an error it reported first stays.
#[test]
fn a_device_plays_once_it_asks_for_audio() {
    let mut pair = Pair::new(480, 480, 1.0);
    // The main output fills the feed while the device has yet to ask.
    for _ in 0..2 * FRAMES / 480 {
        pair.feed.write(&vec![0.25; 480 * 4], 4);
    }
    assert_eq!(ExtraState::Opening, pair.feed.state());
    pair.reader.fill(&mut [0.0; 960], 2);
    pair.feed.confirm(ExtraState::Playing);
    assert_eq!(ExtraState::Playing, pair.feed.state());
    pair.feed.set_state(ExtraState::Lost);
    pair.feed.confirm(ExtraState::Playing);
    assert_eq!(ExtraState::Lost, pair.feed.state());
}

/// After a pause of the further device alone, short or long, its outputs are back in time at once instead of
/// staying late by it.
#[test]
fn a_short_pause_of_the_further_device_leaves_it_in_time() {
    for pause in [4_800.0, 28_800.0] {
        let mut pair = Pair::new(480, 480, 1.0);
        pair.run(48_000.0);
        pair.next_read += pause;
        let played = pair.run(48_000.0);
        let behind = pair.rendered - pair.reader.at;
        assert!(behind < 6 * 480, "{behind} frames behind after a pause of {pause}");
        // The pause itself is a step: the outputs were silent in it.
        assert!(jump(&played[2 * 480..]) < 0.05, "without a click: {}", jump(&played[2 * 480..]));
    }
}

#[test]
fn each_device_keeps_its_own_outputs() {
    let extra = |device: &str, first, channels| ExtraOutput { device: device.into(), first, channels };
    let cfg = AudioConfig {
        extra_outputs: vec![extra("3-4", 2, 2), extra("again", 3, 2), extra("7-8", 6, 2), extra("none", 8, 0), extra("far", 1023, 2)],
        ..AudioConfig::default()
    };
    let states = |extras: &Extras| extras.status().iter().map(|s| (s.output.device.clone(), s.state)).collect::<Vec<_>>();
    let extras = Extras::new("WASAPI", &cfg, 2);
    let named = |device: &str, state| (device.to_string(), state);
    assert_eq!(states(&extras), [named("3-4", ExtraState::Opening), named("again", ExtraState::Taken), named("7-8", ExtraState::Opening)]);
    assert_eq!((extras.width(2), extras.feeds().len()), (8, 2));
    // A main device with more outputs than when they were chosen keeps its own.
    let wider = Extras::new("WASAPI", &cfg, 4);
    assert_eq!(wider.feeds().iter().map(|f| f.first).collect::<Vec<_>>(), [6]);
    // One device is a whole interface there.
    assert!(Extras::new("ASIO", &cfg, 2).status().is_empty());
}

/// A device is told about once, and again when it stops after it played in between.
#[test]
fn a_device_that_stops_again_is_told_again() {
    let output = ExtraOutput { device: "A".into(), first: 2, channels: 2 };
    let extras = Extras::new("WASAPI", &AudioConfig { extra_outputs: vec![output], ..Default::default() }, 2);
    let told = |state: ExtraState| {
        extras.feeds()[0].set_state(state);
        extras.trouble().iter().map(|s| s.state).collect::<Vec<_>>()
    };
    assert_eq!(told(ExtraState::NotAnswering), [ExtraState::NotAnswering]);
    assert_eq!(told(ExtraState::NotAnswering), []);
    assert_eq!(told(ExtraState::Playing), []);
    assert_eq!(told(ExtraState::Lost), [ExtraState::Lost]);
    assert_eq!(told(ExtraState::Playing), []);
    // Its last outputs were silent, now all of them are.
    assert_eq!(told(ExtraState::Narrow), [ExtraState::Narrow]);
    assert_eq!(told(ExtraState::Lost), [ExtraState::Lost]);
}

/// A choice that is turned down takes no outputs from the next one, and outputs without a device are known.
#[test]
fn a_device_that_is_turned_down_blocks_no_other() {
    let extra = |device: &str, first, channels| ExtraOutput { device: device.into(), first, channels };
    let cfg = AudioConfig { extra_outputs: vec![extra("2-4", 1, 3), extra("3-4", 2, 2), extra("7-8", 6, 2)], ..Default::default() };
    let extras = Extras::new("WASAPI", &cfg, 2);
    assert_eq!(extras.status().iter().map(|s| s.state).collect::<Vec<_>>(), [ExtraState::Taken, ExtraState::Opening, ExtraState::Opening]);
    assert!(extras.have(2, 0..4) && extras.have(2, 6..8));
    assert!(!extras.have(2, 4..6) && !extras.have(2, 3..7), "no device plays 5 and 6");
}

/// Outputs of a device that is missing, stopped, not answering or narrower are not available.
#[test]
fn outputs_of_a_device_that_cannot_play_are_not_available() {
    let output = ExtraOutput { device: "A".into(), first: 2, channels: 4 };
    let extras = Extras::new("WASAPI", &AudioConfig { extra_outputs: vec![output], ..Default::default() }, 2);
    let feed = Arc::clone(&extras.feeds()[0]);
    for state in [ExtraState::Opening, ExtraState::Playing] {
        feed.set_state(state);
        assert!(extras.have(2, 0..6), "{state:?}");
    }
    for state in [ExtraState::Unavailable, ExtraState::Lost, ExtraState::Taken, ExtraState::NotAnswering] {
        feed.set_state(state);
        assert!(extras.have(2, 0..2) && !extras.have(2, 2..3) && !extras.have(2, 5..6), "{state:?}");
    }
    // It opened two of its four outputs: the last two have none.
    feed.set_state(ExtraState::Narrow);
    feed.opened.store(2, Ordering::Relaxed);
    assert!(extras.have(2, 0..4) && !extras.have(2, 4..5) && !extras.have(2, 3..6));
}

/// A device that has not asked for audio yet covers its outputs, but they are not confirmed.
#[test]
fn outputs_of_a_device_that_is_opening_are_not_confirmed() {
    let output = ExtraOutput { device: "A".into(), first: 2, channels: 2 };
    let extras = Extras::new("WASAPI", &AudioConfig { extra_outputs: vec![output], ..Default::default() }, 2);
    let feed = Arc::clone(&extras.feeds()[0]);
    feed.set_state(ExtraState::Opening);
    assert!(extras.have(2, 0..4) && extras.confirmed(2, 0..2) && !extras.confirmed(2, 0..4) && !extras.confirmed(2, 3..4));
    for state in [ExtraState::Playing, ExtraState::Narrow] {
        feed.set_state(state);
        assert!(extras.confirmed(2, 0..4), "{state:?}");
    }
    for state in [ExtraState::Unavailable, ExtraState::Lost, ExtraState::Taken, ExtraState::NotAnswering] {
        feed.set_state(state);
        assert!(!extras.confirmed(2, 2..3), "{state:?}");
    }
}

/// The mix gets a further device's outputs only while it plays them: an AFL/PFL path on one that
/// does not is heard nowhere, and mutes nothing.
#[test]
fn only_a_device_that_plays_gives_the_mix_its_outputs() {
    let feed = Feed::new(2, 4);
    let silent = [ExtraState::Opening, ExtraState::Unavailable, ExtraState::Lost, ExtraState::Taken, ExtraState::NotAnswering];
    for state in silent {
        feed.set_state(state);
        assert_eq!(feed.playing_outputs(), None, "{state:?}");
    }
    feed.set_state(ExtraState::Playing);
    assert_eq!(feed.playing_outputs(), Some(2..6));
    feed.set_state(ExtraState::Narrow);
    feed.opened.store(2, Ordering::Relaxed);
    assert_eq!(feed.playing_outputs(), Some(2..4), "the two it opened");
}

#[test]
fn the_main_device_and_the_further_ones_each_get_their_outputs() {
    let feed = Arc::new(Feed::new(3, 1));
    let mix: Vec<f32> = (0..32 * 4).map(|i| i as f32).collect();
    let mut main = vec![-1.0f32; 32 * 2];
    crate::stream::share(&mix, 4, &mut main, 2, &[Arc::clone(&feed)]);
    for (i, played) in main.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(*played, [mix[i * 4], mix[i * 4 + 1]]);
        assert_eq!(sample(&feed, i as u64, 0), mix[i * 4 + 3]);
    }
}

/// A device set to more or fewer outputs since it was chosen still opens, and a mono one too.
#[test]
fn a_device_opens_with_the_outputs_it_has_now() {
    let has = |channels: u16| {
        [cpal::SupportedStreamConfigRange::new(channels, 48_000, 48_000, cpal::SupportedBufferSize::Unknown, cpal::SampleFormat::F32)]
    };
    for (given, now) in [(2, 2), (2, 8), (8, 2), (1, 1)] {
        assert_eq!(pick_config(&has(now), 48_000, given).unwrap().0.channels, now);
    }
}
