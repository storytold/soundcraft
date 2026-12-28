//! Keeping time with other machines over MIDI: MIDI timecode that comes in ([`TimecodeIn`]), and the MIDI beat clock that
//! goes out ([`BeatClock`]).
//!
//! None of it runs on the audio thread. Timecode is read on the thread of the MIDI system that delivers it; the clock is
//! sent by a thread of its own, told by the UI where the playhead is and going by its own time in between, so a slow frame
//! moves no clock.

use soundcraft_time::{SampleRate, Samples, TempoMap, Timecode};
use web_time::{Duration, Instant};

/// How fast timecode runs, as a quarter-frame message tells it: 24 stands for 23.976 too, and 30 for 29.97.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeRate {
    Fps24,
    Fps25,
    Fps30Drop,
    Fps30,
}

impl CodeRate {
    fn of(bits: u8) -> CodeRate {
        match bits & 3 {
            0 => CodeRate::Fps24,
            1 => CodeRate::Fps25,
            2 => CodeRate::Fps30Drop,
            _ => CodeRate::Fps30,
        }
    }
}

/// A whole timecode, and when it was right.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Incoming {
    pub code: Timecode,
    pub rate: CodeRate,
    pub at: Instant,
}

/// Timecode with no message for this long has stopped: messages come every 10 ms at most.
const SILENCE: Duration = Duration::from_millis(200);

/// Puts timecode together from its quarter-frame messages: eight of them, each with a digit of the frame at which the
/// first one was sent.
#[derive(Debug, Default)]
pub struct TimecodeIn {
    digits: [u8; 8],
    /// The digit due next, and when the first of these eight came.
    due: u8,
    first: Option<Instant>,
    /// The port that sends, and when it last did.
    from: Option<(u8, Instant)>,
    last: Option<Incoming>,
}

impl TimecodeIn {
    /// The data byte of a quarter-frame message from `port`.
    pub fn quarter_frame(&mut self, port: u8, data: u8, now: Instant) {
        // One source at a time: the digits of two would mix.
        if self.from.is_some_and(|(p, at)| p != port && now.duration_since(at) < SILENCE) {
            return;
        }
        if self.from.is_none_or(|(_, at)| now.duration_since(at) >= SILENCE) {
            (self.due, self.last) = (0, None);
        }
        self.from = Some((port, now));
        let (digit, value) = (data >> 4 & 7, data & 15);
        // Not in turn (run backwards, or one was lost): wait for the first digit.
        if digit != self.due && digit != 0 {
            (self.due, self.last) = (0, None);
            return;
        }
        if digit == 0 {
            self.first = Some(now);
        }
        if let Some(d) = self.digits.get_mut(usize::from(digit)) {
            *d = value;
        }
        self.due = (digit + 1) % 8;
        let [f0, f1, s0, s1, m0, m1, h0, h1] = self.digits;
        if digit != 7 {
            return;
        }
        let two = |low: u8, high: u8| i64::from(low | high << 4);
        let code = Timecode { negative: false, hours: two(h0, h1 & 1), minutes: two(m0, m1 & 3), seconds: two(s0, s1 & 3), frames: two(f0, f1 & 1) };
        self.last = self.first.map(|at| Incoming { code, rate: CodeRate::of(h1 >> 1), at });
    }

    /// The last whole timecode, while it keeps coming.
    pub fn incoming(&self, now: Instant) -> Option<Incoming> {
        self.last.filter(|_| self.from.is_some_and(|(_, at)| now.duration_since(at) < SILENCE))
    }
}

/// Where the playhead is heard, for the clock to go on from.
#[derive(Debug, Clone)]
pub struct Playhead {
    pub playing: bool,
    pub at: Instant,
    pub position: Samples,
    pub tempo: std::sync::Arc<TempoMap>,
    pub sample_rate: SampleRate,
}

/// MIDI clocks in a quarter note, and in the sixteenth notes a song position counts.
const CLOCKS: f64 = 24.0;
const CLOCKS_IN_SIXTEENTH: i64 = 6;
/// A playhead this far from where the clock takes it to be has jumped; less is made up for bit by bit.
const JUMP_SECONDS: f64 = 0.06;
/// Song positions go up to 14 bits.
const LAST_SIXTEENTH: i64 = 0x3FFF;

/// Which messages are due, worked out apart from the device and the thread.
#[derive(Debug, Default)]
pub struct ClockOut {
    head: Option<Playhead>,
    /// The next clock to send, counted from the start of the session; none while stopped.
    next: Option<i64>,
}

impl ClockOut {
    fn position(head: &Playhead, now: Instant) -> f64 {
        head.position as f64 + now.duration_since(head.at).as_secs_f64() * head.sample_rate.as_f64()
    }

    /// The playhead as it is now. Sends what a stop or a jump takes.
    pub fn follow(&mut self, mut head: Playhead, mut send: impl FnMut(&[u8])) {
        let mut jumped = true;
        if let Some(old) = self.head.as_ref().filter(|old| old.playing && head.playing && self.next.is_some()) {
            let ahead = Self::position(old, head.at) - head.position as f64;
            jumped = ahead.abs() > JUMP_SECONDS * head.sample_rate.as_f64();
            if !jumped {
                // What is told moves by a buffer or a frame each time: a tenth of the way is steady and still follows.
                head.position += (ahead * 0.9).round() as Samples;
            }
        }
        if jumped && self.next.take().is_some() {
            send(&[0xFC]);
        }
        self.head = Some(head);
    }

    /// Sends the clocks due by `now`, and before the first one where they start from.
    pub fn send_due(&mut self, now: Instant, mut send: impl FnMut(&[u8])) {
        let Some(head) = self.head.as_ref().filter(|h| h.playing) else { return };
        let position = Self::position(head, now);
        if position < 0.0 {
            return;
        }
        let ticks = head.tempo.samples_to_ticks_f(position as Samples, head.sample_rate);
        let clock = ticks * CLOCKS / soundcraft_time::TICKS_PER_QUARTER as f64;
        let mut next = match self.next {
            Some(next) => next,
            None => {
                let sixteenth = (clock / CLOCKS_IN_SIXTEENTH as f64).ceil() as i64;
                if sixteenth > LAST_SIXTEENTH {
                    return;
                }
                send(&[0xF2, (sixteenth & 0x7F) as u8, (sixteenth >> 7 & 0x7F) as u8]);
                send(&[if sixteenth == 0 { 0xFA } else { 0xFB }]);
                sixteenth * CLOCKS_IN_SIXTEENTH
            }
        };
        while next as f64 <= clock {
            send(&[0xF8]);
            next += 1;
        }
        self.next = Some(next);
    }
}

/// The MIDI beat clock on its way to one output port, sent until it is dropped.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub struct BeatClock {
    port: String,
    heads: Option<std::sync::mpsc::Sender<Playhead>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod out {
    use super::{BeatClock, ClockOut, Duration, Instant, Playhead};
    use midir::{MidiOutput, MidiOutputConnection};
    use std::sync::mpsc::{RecvTimeoutError, channel};

    const CLIENT: &str = "Orion-Studio";

    // midir panics on a few failures of the MIDI system.
    fn guarded<T>(what: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(what)).unwrap_or_else(|_| Err("the system's MIDI service failed".into()))
    }

    /// The names of the MIDI outputs, in the system's order.
    pub fn output_ports() -> Result<Vec<String>, String> {
        guarded(|| {
            let out = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?;
            Ok(out.ports().iter().filter_map(|p| out.port_name(p).ok()).collect())
        })
    }

    fn connect(port: &str) -> Result<MidiOutputConnection, String> {
        guarded(|| {
            let out = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?;
            let found = out.ports().into_iter().find(|p| out.port_name(p).is_ok_and(|n| n.trim() == port.trim()));
            out.connect(&found.ok_or("this MIDI output isn't there")?, "clock").map_err(|e| e.to_string())
        })
    }

    /// A message the device doesn't take is lost, as on the wire.
    fn send(to: &mut MidiOutputConnection, message: &[u8]) {
        let _ = to.send(message);
    }

    /// An output port that messages are sent to one at a time.
    pub struct MidiOut {
        port: String,
        to: MidiOutputConnection,
    }

    impl MidiOut {
        pub fn open(port: &str) -> Result<MidiOut, String> {
            Ok(MidiOut { port: port.into(), to: connect(port)? })
        }

        pub fn port(&self) -> &str {
            &self.port
        }

        /// Sends `message`; an error when the device doesn't take it.
        pub fn send(&mut self, message: &[u8]) -> Result<(), String> {
            self.to.send(message).map_err(|e| e.to_string())
        }
    }

    impl BeatClock {
        pub fn open(port: &str) -> Result<BeatClock, String> {
            let mut to = connect(port)?;
            let (heads, told) = channel::<Playhead>();
            let run = move || {
                let mut clock = ClockOut::default();
                let mut wait = Duration::from_millis(100);
                loop {
                    match told.recv_timeout(wait) {
                        Ok(head) => {
                            // Asleep while stopped.
                            wait = Duration::from_millis(if head.playing { 1 } else { 100 });
                            clock.follow(head, |m| send(&mut to, m));
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                    clock.send_due(Instant::now(), |m| send(&mut to, m));
                }
                if clock.next.is_some() {
                    send(&mut to, &[0xFC]);
                }
            };
            let thread = std::thread::Builder::new().name("midi beat clock".into()).spawn(run).map_err(|e| e.to_string())?;
            Ok(BeatClock { port: port.into(), heads: Some(heads), thread: Some(thread) })
        }

        pub fn port(&self) -> &str {
            &self.port
        }

        pub fn follow(&self, head: Playhead) {
            if let Some(heads) = &self.heads {
                let _ = heads.send(head);
            }
        }
    }

    impl Drop for BeatClock {
        fn drop(&mut self) {
            self.heads = None;
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }
}
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use out::{MidiOut, output_ports};

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub struct MidiOut;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
impl MidiOut {
    pub fn open(_port: &str) -> Result<MidiOut, String> {
        Err("MIDI devices are not supported on this system yet".into())
    }

    pub fn port(&self) -> &str {
        ""
    }

    pub fn send(&mut self, _message: &[u8]) -> Result<(), String> {
        Err("MIDI devices are not supported on this system yet".into())
    }
}

/// Elsewhere there are no MIDI devices.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub struct BeatClock;

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
impl BeatClock {
    pub fn open(_port: &str) -> Result<BeatClock, String> {
        Err("MIDI devices are not supported on this system yet".into())
    }

    pub fn port(&self) -> &str {
        ""
    }

    pub fn follow(&self, _head: Playhead) {}
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn output_ports() -> Result<Vec<String>, String> {
    Err("MIDI devices are not supported on this system yet".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_time::FrameRate;

    /// The quarter-frame data bytes of `code`.
    fn quarter_frames(code: Timecode, rate: u8) -> [u8; 8] {
        let b = |v: i64| u8::try_from(v).unwrap();
        let (f, s, m, h) = (b(code.frames), b(code.seconds), b(code.minutes), b(code.hours) | rate << 5);
        [f & 15, 0x10 | f >> 4, 0x20 | s & 15, 0x30 | s >> 4, 0x40 | m & 15, 0x50 | m >> 4, 0x60 | h & 15, 0x70 | h >> 4]
    }

    #[test]
    fn quarter_frames_come_together_as_the_timecode_of_their_first() {
        let start = Instant::now();
        let mut code = TimecodeIn::default();
        for (rate, bits, read) in [
            (FrameRate::Fps24, 0, CodeRate::Fps24),
            (FrameRate::Fps25, 1, CodeRate::Fps25),
            (FrameRate::Fps29_97Drop, 2, CodeRate::Fps30Drop),
            (FrameRate::Fps30, 3, CodeRate::Fps30),
        ] {
            let sent = Timecode::parse("13:47:58:23").unwrap();
            let mut now = start + Duration::from_secs(u64::from(bits) * 10);
            let first = now;
            for data in quarter_frames(sent, bits) {
                assert!(code.incoming(now).is_none(), "{rate:?}: not whole yet");
                code.quarter_frame(0, data, now);
                now += Duration::from_millis(10);
            }
            let got = code.incoming(now).unwrap();
            assert_eq!((got.code, got.rate, got.at), (sent, read, first));
            assert!(code.incoming(now + Duration::from_millis(300)).is_none(), "it stopped");
        }
    }

    #[test]
    fn a_lost_digit_or_a_second_source_makes_no_wrong_timecode() {
        let start = Instant::now();
        let all = quarter_frames(Timecode::parse("01:00:00:00").unwrap(), 1);
        let other = quarter_frames(Timecode::parse("09:59:59:24").unwrap(), 1);
        let mut code = TimecodeIn::default();
        let mut now = start;
        for (i, data) in all.into_iter().enumerate() {
            now += Duration::from_millis(10);
            if i != 3 {
                code.quarter_frame(0, data, now);
            }
        }
        assert!(code.incoming(now).is_none());
        for (a, b) in all.into_iter().zip(other) {
            now += Duration::from_millis(10);
            code.quarter_frame(0, a, now);
            code.quarter_frame(1, b, now);
        }
        assert_eq!(code.incoming(now).unwrap().code, Timecode::parse("01:00:00:00").unwrap());
        // Backwards: no timecode to go by.
        for data in all.into_iter().rev() {
            now += Duration::from_millis(10);
            code.quarter_frame(0, data, now);
        }
        assert!(code.incoming(now).is_none());
    }

    fn head(position: Samples, at: Instant, playing: bool) -> Playhead {
        Playhead { playing, at, position, tempo: std::sync::Arc::new(TempoMap::new(120.0, 4, 4).unwrap()), sample_rate: SampleRate::HZ_48000 }
    }

    #[test]
    fn the_clock_starts_on_a_sixteenth_keeps_the_tempo_and_stops() {
        let start = Instant::now();
        let mut clock = ClockOut::default();
        let mut sent: Vec<(u64, Vec<u8>)> = Vec::new();
        // The playhead is told every 16 ms, up to 8 ms off as a buffer makes it; the clock is asked every millisecond.
        for ms in 0..10_000u64 {
            let now = start + Duration::from_millis(ms);
            if ms % 16 == 0 {
                let off = i64::try_from(ms * 7 % 9).unwrap() * 48;
                clock.follow(head(i64::try_from(ms).unwrap() * 48 - off, now, true), |m| sent.push((ms, m.to_vec())));
            }
            clock.send_due(now, |m| sent.push((ms, m.to_vec())));
        }
        assert_eq!((&sent[0].1[..], &sent[1].1[..]), (&[0xF2, 0, 0][..], &[0xFA][..]), "from the start");
        let clocks: Vec<u64> = sent.iter().filter(|(_, m)| m == &[0xF8]).map(|(ms, _)| *ms).collect();
        assert_eq!(sent.len(), clocks.len() + 2, "no stop in between");
        // 120 BPM: 48 clocks a second.
        assert!((478..=481).contains(&clocks.len()), "{}", clocks.len());
        let widest = clocks.windows(2).skip(48).map(|w| w[1] - w[0]).fold((99, 0), |(lo, hi), d| (d.min(lo), d.max(hi)));
        assert!(widest.0 >= 19 && widest.1 <= 23, "even clocks: {widest:?} ms apart");
        clock.follow(head(480_000, start + Duration::from_secs(10), false), |m| sent.push((10_000, m.to_vec())));
        assert_eq!(sent.last().unwrap().1, [0xFC]);
    }

    #[test]
    fn a_jump_tells_the_new_song_position() {
        let start = Instant::now();
        let mut clock = ClockOut::default();
        let mut sent: Vec<Vec<u8>> = Vec::new();
        clock.follow(head(0, start, true), |m| sent.push(m.to_vec()));
        clock.send_due(start, |m| sent.push(m.to_vec()));
        sent.clear();
        // Two bars on, at 120 BPM: 32 sixteenths.
        clock.follow(head(192_000, start + Duration::from_millis(16), true), |m| sent.push(m.to_vec()));
        clock.send_due(start + Duration::from_millis(16), |m| sent.push(m.to_vec()));
        assert_eq!(sent, [vec![0xFC], vec![0xF2, 32, 0], vec![0xFB], vec![0xF8]]);
    }
}
