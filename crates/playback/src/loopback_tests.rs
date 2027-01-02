//! Device-free duplex tests. The source is synthesized here, with one-frame impulses
//! on the session timeline. The cable delays actual callback output independently
//! of the latencies the two callbacks report.

use super::{Recorder, TakeFiles};
use crate::{AudioState, Cmd, Shared, channel, latency};
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, Clip, Session, SourceAudio, SourceId, TrackKind};
use soundcraft_time::{Range, SampleRate};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
struct Loopback {
    rate: u32,
    block: usize,
    /// Actual delay and the two reports, all in frames.
    delay: usize,
    input: usize,
    output: usize,
    /// A late input callback still carries the device time of its first sample.
    late: usize,
    shared_clock: bool,
}

// The loop recorder writes a separate file beside the original for each pass.
struct TakeDir(std::path::PathBuf);

impl TakeDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("soundcraft-loopback-{}-{index}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TakeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

enum Pass {
    Punch { pre_roll: usize },
    Loop { rounds: usize },
}

fn add_impulses(session: &mut Session, from: i64, frames: usize, positions: &[usize]) {
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut signal = vec![0.0; frames];
    for &at in positions {
        signal[at] = 0.5;
    }
    let audio = craft_audio::AudioBuffer { sample_rate: session.sample_rate.hz(), channels: vec![signal] };
    let id = SourceId(1);
    session.pool.insert(id, Arc::new(SourceAudio::new(audio)));
    let clip = Clip::audio(session.new_clip_id(), "impulses", id, 0, from, frames as i64);
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
}

fn peaks(samples: &[f32]) -> impl Iterator<Item = usize> {
    samples.iter().enumerate().filter_map(|(i, x)| (x.abs() > 0.1).then_some(i))
}

impl Loopback {
    /// Run the duplex callbacks for a whole number of blocks, without sleeping.
    fn run(self, state: &mut AudioState, recorder: &Recorder, frames: usize) {
        let Self { rate, block, delay, input, output, late, shared_clock } = self;
        let hz = f64::from(rate);
        let time = |frames: usize| Duration::from_secs_f64(frames as f64 / hz);
        let (input, output, late) = (time(input), time(output), time(late));
        state.shared.output_latency.observe(Some(output), block, rate);
        // Both callbacks belong to the same cycle. Only the frame counter advances
        // time. An input sample at n comes from output n - delay, even across wraps.
        let origin = Instant::now() + input;
        let mut cable = vec![0.0; delay];
        let mut out = vec![0.0; 2 * block];
        let mut capture = vec![0.0; block];
        for frame in (0..frames).step_by(block) {
            let called = origin + time(frame);
            let clock = shared_clock.then_some(10.0 + frame as f64 / hz);
            state.callback_at = Some(called);
            state.playback_clock = clock.map(|c| c + output.as_secs_f64());
            state.fill(&mut out, 2);
            for (i, sample) in capture.iter_mut().enumerate() {
                *sample = std::mem::replace(&mut cable[(frame + i) % delay], out[2 * i]);
            }
            // Recorder::feed supplies only samples. Supply the stamp a hardware
            // input callback latches before handing its block to the recorder.
            recorder.shared.latch_first_capture(called + late - input, clock.map(|c| c - input.as_secs_f64()), Some(input));
            recorder.feed(&capture);
        }
    }

    fn check(self, pass: Pass, expected_shift: i64) {
        let (pre_roll, rounds) = match pass {
            Pass::Punch { pre_roll } => (pre_roll, 1),
            Pass::Loop { rounds } => (0, rounds),
        };
        let Self { rate, block, delay, .. } = self;
        let hz = f64::from(rate);
        let from = 731;
        let start = from + pre_roll;
        let length = 8 * block + 17;
        let range = Range::new(start as i64, (start + length) as i64);
        let looped = (rounds > 1).then_some(range);
        let tail = if looped.is_some() { 0 } else { block };
        let mut impulses = Vec::new();
        // Only the raw WAV should contain the impulses outside the punch
        // unless an offset moves one inside it.
        if pre_roll > 0 {
            impulses.push(pre_roll / 2);
        }
        impulses.extend([block, 3 * block - 1, length - block + 1].map(|m| pre_roll + m));
        if tail > 0 {
            impulses.push(pre_roll + length + tail / 2);
        }

        let dir = TakeDir::new();
        let path = dir.0.join("input.wav");
        let mut engine = Engine::default();
        let session = engine.session_mut();
        session.sample_rate = SampleRate::new(rate).unwrap();
        session.edit.click = false;
        add_impulses(session, from as i64, pre_roll + length + tail, &impulses);
        let target = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);

        let shared = Shared::new();
        let (tx, rx) = channel();
        let mut state = AudioState::new(rx, shared.clone(), engine.session_arc(), hz, channel().0);
        let mut recorder = Recorder::without_device(rate, 1);
        let files = TakeFiles { create_parent: true, samples: u64::MAX, part: io::take_part, header: io::take_header };
        recorder.arm(vec![(target, vec![0], path.clone())], files).unwrap();
        shared.heard.begin_record();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        tx.send(Cmd::Play { id: 0, from: from as i64, end: None, looped }).unwrap();

        let frames = (pre_roll + rounds * length + tail + delay).next_multiple_of(block);
        self.run(&mut state, &recorder, frames);
        let captured = recorder.first_capture().unwrap();
        let input_latency = recorder.first_capture_latency();
        let (heard, output_latency) =
            shared.heard.take_start_heard(from as f64, hz, looped.map(|r| r.len() as f64), Some(captured), input_latency).unwrap();
        let round_trip = input_latency.zip(output_latency).map(|(a, b)| a + b);
        let placement_offset = latency::placement_offset(heard, captured, hz, round_trip);
        let (done, problem) = recorder.finish();
        assert_eq!(problem, None);

        // Check the file before placement. A matching mistake in the writer and
        // the timestamp could otherwise make a misplaced sample look correct.
        let wav = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap().1;
        assert_eq!(wav.sample_rate, rate);
        assert_eq!(wav.channels[0].len(), frames);
        let returns: Vec<_> = (0..rounds).flat_map(|i| impulses.iter().map(move |m| i * length + m + delay)).collect();
        assert_eq!(peaks(&wav.channels[0]).collect::<Vec<_>>(), returns, "raw take {self:?}");

        let plan = io::Recording {
            start: from as i64,
            pass: looped.map(|r| r.len()),
            punch: Some(range),
            placement_offset,
            record_offset: 0,
            rate,
            takes: vec![io::Take { track: target, path, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: looped.is_some(),
            placed: Vec::new(),
        };
        let placed = io::place_recording(&mut engine, &plan, done);
        assert!(placed.load_errors.is_empty() && placed.write_errors.is_empty(), "{placed:?}");
        let s = engine.session();
        let track = s.track(target).unwrap();
        // Shift on the timeline before clipping. A late callback can move a
        // pre-roll impulse just inside the punch when the stream clock is missing.
        let expected: Vec<_> =
            impulses.iter().map(|m| (from + m) as i64 + expected_shift).filter(|at| (range.start..range.end).contains(at)).collect();
        assert_eq!(track.playlists.len(), rounds);
        let mut spans = std::collections::HashSet::new();
        for playlist in &track.playlists {
            let [take] = playlist.clips.as_slice() else { panic!("expected one take") };
            assert_eq!((take.start, take.length), (range.start, range.len()));
            // The passes sound identical. A reused take would pass the timing checks alone.
            let id = take.source().unwrap();
            assert!(spans.insert((id, take.source_offset())), "two playlists reused the same recording");
            let source = soundcraft_mix::whole(s.pool.get(id).unwrap()).unwrap();
            let begin = take.source_offset() as usize;
            let kept = &source.buffer.channels[0][begin..begin + take.length as usize];
            let timeline: Vec<_> = peaks(kept).map(|i| take.start + i as i64).collect();
            assert_eq!(timeline, expected, "placed take {self:?}, pre-roll {pre_roll}");
        }
    }
}

#[test]
fn a_punched_loopback_keeps_only_the_selected_impulses_in_time() {
    // Block-aligned delay, then fractional blocks in both the cable and pre-roll.
    for (rate, block, extra) in [(48_000, 256, 0), (48_000, 512, 37), (44_100, 127, 19)] {
        let device = Loopback { rate, block, delay: 2 * block + extra, input: block, output: block + extra, late: 0, shared_clock: false };
        device.check(Pass::Punch { pre_roll: 0 }, 0);
        device.check(Pass::Punch { pre_roll: 2 * block + 13 }, 0);
    }
}

#[test]
fn a_shared_clock_corrects_callback_lateness_but_not_a_wrong_latency_report() {
    let device = Loopback { rate: 48_000, block: 128, delay: 283, input: 128, output: 155, late: 31, shared_clock: true };
    // The shared clock removes the late callback. Over- and under-reporting
    // the delay by one sample must still move the actual clip in opposite directions.
    for (output, shift) in [(device.output, 0), (device.output + 1, -1), (device.output - 1, 1)] {
        Loopback { output, ..device }.check(Pass::Punch { pre_roll: 53 }, shift);
    }
    // Without a shared clock, only the callback time can place the take.
    Loopback { shared_clock: false, ..device }.check(Pass::Punch { pre_roll: 53 }, device.late as i64);
}

#[test]
fn each_short_loop_pass_lands_back_on_the_original_impulses() {
    let device = Loopback { rate: 48_000, block: 256, delay: 605, input: 256, output: 349, late: 0, shared_clock: true };
    device.check(Pass::Loop { rounds: 3 }, 0);
}
