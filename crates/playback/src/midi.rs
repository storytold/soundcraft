//! MIDI device input (the ALSA sequencer on Linux through midir, CoreMIDI on macOS through coremidi, WinMM on
//! Windows through soundcraft-winmm-midi).
//!
//! [`MidiInputs`] (UI thread) keeps a connection to every enabled input port and follows devices
//! being plugged in and removed ([`MidiInputs::rescan`]). Each connection's callback runs on a
//! thread of the MIDI system and puts channel messages, stamped with their arrival time, into
//! the [`MidiFeed`]. The audio callback takes them out without locking or allocating
//! ([`crate::Player::set_midi`]), plays them through the mix engine's MIDI thru and, while
//! recording, writes them back with their timeline position for the UI thread to collect
//! ([`MidiFeed::take_recorded`]). System Exclusive messages are recorded too (see below).
//!
//! # When a queue is full
//!
//! Both queues have a fixed size, and a dropped event may be a note-off or a pedal release. So a
//! drop is never silent:
//!
//! - An event that does not reach the audio thread marks its port as having lost events
//!   ([`MidiFeed::port_lost`]; a port that closes does the same, as its releases will not come).
//!   The audio thread then releases every note and pedal that port holds on every track, and
//!   drops what it had from that port from before the loss, so no note can be left sounding.
//!   The time of the loss is kept with the mark, for each port ([`MidiFeed::lost_at`]): what the port sends
//!   after it (a replugged device, a queue that has room again) is played and recorded as usual,
//!   after the release. A loss from a full queue is also written into the queue itself, ahead of
//!   the next event that fits: the audio thread meets it at its exact place, also when it had
//!   already looked at the marks for this callback.
//! - A connection that is closed is shut off first ([`MidiFeed::close_port`]): what its device
//!   thread still delivers after that is discarded, whether or not the system waits for that
//!   thread when a connection is dropped.
//! - While recording, that point goes into the take as a [`RecordedMidi::LOST`] entry: the notes
//!   the port held end there. Recorded events that do not fit the queue to the UI thread are
//!   counted ([`MidiFeed::take_recorded_lost`]) and followed by such an entry for all ports
//!   (a SysEx placeholder is counted as a dropped SysEx message instead: no note was lost).
//!   The UI reports a take with either as incomplete, except for the mark of the MIDI Keyboard
//!   window's port, which loses its input when the user closes the window
//!   ([`MidiFeed::set_keyboard_open`]): its notes end there, but nothing was dropped.
//!
//! # A MIDI system that does not answer
//!
//! The system's MIDI calls can block without end (CoreMIDI, when its server hangs), and
//! [`MidiInputs`] lives on the UI thread. So they are all made on a thread of their own
//! (`Service`), which a scan waits for only so long. An answer that comes later is taken up by a
//! later scan.
//!
//! # System Exclusive
//!
//! A SysEx message has no fixed length, so it does not travel in the queues itself. While a
//! record pass runs ([`MidiFeed::begin_pass`] to [`MidiFeed::end_pass`], or to
//! [`MidiFeed::let_go_of_sysex`] for a pass that is not ended on the feed) the device thread puts
//! the whole message (`F0` … `F7`, put together again when the system hands it over in pieces)
//! into a store, and a placeholder with status `F0` that names it goes through the queues like a
//! channel message, stamped with when the `F0` arrived: the audio thread gives it the timeline
//! position where the message began (a long one arrives over its transfer time: a 4 KiB dump over
//! DIN takes about 1.3 s) and writes it into the take, without playing it and without touching
//! the bytes. (WinMM and CoreMIDI hand a message that arrives in several parts over part by part, but
//! midir on ALSA whole: there its `F0` arrives here with its `F7`.) The UI thread gets the bytes back with
//! [`MidiFeed::take_recorded_sysex`]. A message that does not fit the store
//! ([`MAX_SYSEX_BYTES`] for the messages kept and the ones still coming in together, at most
//! [`MAX_SYSEX_MESSAGES`] in a pass), whose placeholder does not fit the full queue (the port
//! keeps its notes: no channel message was lost), is broken, or is left unfinished when the pass
//! ends is dropped and counted ([`MidiFeed::take_sysex_dropped`]). Outside a pass SysEx is not
//! kept. Each connection puts its own messages together, also two that share a port index.
//!
//! # MIDI Thru to external gear
//!
//! Once the MIDI output worker attaches ([`MidiFeed::attach_thru`]), each channel message also
//! goes into a second queue for it, and the worker is woken: it sends the message on to the MIDI
//! output of the tracks that play live input without waiting for an audio block
//! (`crate::thru`).
//!
//! # Echoes
//!
//! The output worker tells the feed what it sends to each output port ([`MidiFeed::sent`]). The
//! very same bytes arriving shortly after ([`ECHO_WINDOW_US`]) on an input that is the *same
//! device* as that output ([`same_midi_device`]: an IAC bus, a virtual port, a device with soft
//! thru) are its echo, once per message sent. Input from any other device is never one, however
//! fast it repeats what was just sent: a keyboard striking one key quickly on the synth's channel
//! plays and records every strike.
//!
//! - The echo of thru is dropped before it is played, sent on or recorded.
//! - The echo of the clips is marked ([`LiveMidi::echo`]): the track whose MIDI output is that
//!   device and channel neither plays nor records it (it is its own playback), while another
//!   track that takes that input records it as any input. It is not thru'd, except a release
//!   (Note-Off, pedal up): the player may have let go right after the clips with the same bytes,
//!   so it still ends what Thru holds from that port, and a take keeps it when it ends a key or
//!   pedal the player holds.
//! - When more waits on a line than the check keeps (a record dropped for [`SENT_KEPT`] or after
//!   [`ECHO_BURST_US`] while its echo may still come), the echo of a message whose record is gone
//!   would look like input. From that device's inputs, Thru then passes nothing but releases,
//!   and controls back at rest ([`at_rest`]) to where it moved them from that input, until the
//!   line has caught up: until the echo of something sent after the drop comes back, or the
//!   device stays quiet for [`ECHO_WINDOW_US`], and for [`ECHO_BURST_US`] after the last drop at
//!   most. The input still plays and is recorded, late echoes included.
//! - A device input without an index of its own ([`MidiPorts`] names a few) is not thru'd: it has
//!   no name for the check to know its device by, so its echoes could not be told from input.
//!   Input the app feeds in itself (the MIDI Keyboard window) has no device to echo it.
//!
//! On other systems (FreeBSD, the web) there is no MIDI input: the port list stays empty.

use soundcraft_mix::{LiveMidi, MAX_MIDI_PORTS, MidiPorts, midi_port_bit};
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
use soundcraft_model::is_control_port;
use soundcraft_model::same_midi_device;
use soundcraft_time::Samples;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// Events waiting for the audio thread. A callback takes them all, so this covers one callback.
/// More than that marks the port as having lost events (see the module text).
pub(crate) const INCOMING: usize = 1024;
/// Recorded events waiting for the UI thread, which collects every frame.
const RECORDED: usize = 16_384;
/// Events played outside a record pass while the transport ran, waiting for the UI thread's
/// retrospective buffer.
const RETRO: usize = 4096;
/// Room in the retrospective queue that played events and round marks leave free, for the marks the audio thread
/// puts among them ([`RetroMidi::PLAY`], [`RetroMidi::STOP`]): a full queue loses what was played,
/// never where a playback began or ended.
const RETRO_MARKS: usize = 8;
/// Most bytes of SysEx kept for one record pass, waiting in the feed or collected by the UI (the
/// budget the Standard MIDI File reader allows a file).
pub const MAX_SYSEX_BYTES: usize = 16 << 20;
/// Most SysEx messages kept for one record pass. A placeholder names its message by 16 bits, so
/// no two messages of a pass may share them: one whose placeholder was dropped stays in the store
/// until a later one is collected, and must not be taken for it. Nor may a message of the pass
/// share them with a placeholder of the pass before, written down late (a callback held up as
/// the pass begins): that one is at most the queue to the audio thread ([`INCOMING`]) older than
/// the first message of the pass, and the pass stops short of reaching round to it.
pub const MAX_SYSEX_MESSAGES: u32 = 64_000;
const _: () = assert!(MAX_SYSEX_MESSAGES as usize + INCOMING < 1 << 16);
/// Events waiting for the MIDI output worker (MIDI Thru), which is woken for each.
const THRU: usize = 1024;
/// How long after SoundCraft sent a message to an output the same bytes arriving on an input of
/// that device count as its echo, in microseconds. A loop through the system (IAC) takes well
/// under a millisecond, one through DIN and a USB interface a few.
pub(crate) const ECHO_WINDOW_US: i64 = 20_000;
/// Messages sent lately to one output, kept for the echo check. Clip output can send a few hundred
/// messages within the window (a dense passage on several channels); the oldest go first.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SENT_KEPT: usize = 512;

/// Longest a message's echo is waited for while the echoes of its output keep coming
/// ([`ECHO_WINDOW_US`] from the echo before it): a burst of [`SENT_KEPT`] messages on a DIN line,
/// about 1 ms each, and the window.
const ECHO_BURST_US: i64 = 532_000;

/// A fixed-size queue of stamped events for one reader and one writer at a time. Lock-free.
struct Ring {
    stamps: Vec<AtomicI64>,
    /// A second time of each entry, for the queue that needs one ([`Ring::push_with`]).
    extras: Vec<AtomicI64>,
    events: Vec<AtomicU32>,
    write: AtomicUsize,
    read: AtomicUsize,
}

impl Ring {
    fn new(capacity: usize) -> Ring {
        let n = capacity.next_power_of_two();
        Ring {
            stamps: (0..n).map(|_| AtomicI64::new(0)).collect(),
            extras: (0..n).map(|_| AtomicI64::new(0)).collect(),
            events: (0..n).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }

    /// False when full (the event is dropped).
    fn push(&self, stamp: i64, event: u32) -> bool {
        self.push_with(stamp, 0, event)
    }

    /// [`Ring::push`] with a second time, `extra`.
    fn push_with(&self, stamp: i64, extra: i64, event: u32) -> bool {
        let n = self.events.len();
        let w = self.write.load(Ordering::Relaxed);
        if w.wrapping_sub(self.read.load(Ordering::Acquire)) >= n {
            return false;
        }
        let (Some(s), Some(x), Some(e)) = (self.stamps.get(w % n), self.extras.get(w % n), self.events.get(w % n)) else { return false };
        s.store(stamp, Ordering::Relaxed);
        x.store(extra, Ordering::Relaxed);
        e.store(event, Ordering::Relaxed);
        self.write.store(w.wrapping_add(1), Ordering::Release);
        true
    }

    /// How many more entries fit. For the one writer: the reader only makes more room.
    fn room(&self) -> usize {
        let n = self.events.len();
        n.saturating_sub(self.write.load(Ordering::Relaxed).wrapping_sub(self.read.load(Ordering::Acquire)))
    }

    fn pop(&self) -> Option<(i64, u32)> {
        self.pop_with().map(|(stamp, _, event)| (stamp, event))
    }

    /// [`Ring::pop`] with the second time the entry was pushed with.
    fn pop_with(&self) -> Option<(i64, i64, u32)> {
        let n = self.events.len();
        let r = self.read.load(Ordering::Relaxed);
        if r == self.write.load(Ordering::Acquire) {
            return None;
        }
        let out = (
            self.stamps.get(r % n)?.load(Ordering::Relaxed),
            self.extras.get(r % n)?.load(Ordering::Relaxed),
            self.events.get(r % n)?.load(Ordering::Relaxed),
        );
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(out)
    }
}

/// The top bit of the first data byte, which a MIDI data byte never has, carries
/// [`LiveMidi::echo`] of a channel message through the queues. The entries with a status of
/// their own (a SysEx placeholder, a loss, a mark) keep all eight bits.
const ECHO_BIT: u8 = 0x80;

/// Whether `status` is a channel message's, whose first data byte has room for [`ECHO_BIT`].
fn carries_echo(status: u8) -> bool {
    (0x80..0xF0).contains(&status)
}

fn pack(e: &LiveMidi) -> u32 {
    let data1 = match (carries_echo(e.status), e.echo) {
        (false, _) => e.data1,
        (true, true) => e.data1 | ECHO_BIT,
        (true, false) => e.data1 & !ECHO_BIT,
    };
    u32::from_be_bytes([e.port, e.status, data1, e.data2])
}

fn unpack(v: u32) -> LiveMidi {
    let [port, status, data1, data2] = v.to_be_bytes();
    let echo = carries_echo(status) && data1 & ECHO_BIT != 0;
    LiveMidi { offset: 0, port, status, data1: if carries_echo(status) { data1 & !ECHO_BIT } else { data1 }, data2, echo }
}

/// A recorded MIDI message at its timeline position, or (status [`RecordedMidi::LOST`]) the point
/// where events of `port` were dropped. With the status [`RecordedMidi::SYSEX`] it is a System
/// Exclusive message, whose bytes [`MidiFeed::take_recorded_sysex`] hands over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedMidi {
    pub at: Samples,
    /// Index into the feed's [`MidiPorts`].
    pub port: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
    /// When it arrived, on the feed's clock ([`MidiFeed::clock`]): for dropped events, when they
    /// were lost; for a [`RecordedMidi::WRAP`], when the mark was written down. The audio thread
    /// writes an event down up to a callback after it arrived.
    pub arrived: i64,
    /// An echo of SoundCraft's own clip output ([`LiveMidi::echo`]).
    pub echo: bool,
}

impl RecordedMidi {
    /// The `status` of an entry that stands for dropped events instead of a message: events of
    /// `port` (of every port when it is `u8::MAX`) were lost at `at`. Notes those ports held end
    /// there, and the take is incomplete; on the MIDI Keyboard window's port it is the user
    /// closing the window, which ends its notes but leaves the take complete.
    pub const LOST: u8 = 0xFF;

    /// The `status` of an entry that says loop recording went back to the start of the loop
    /// here: what follows was played in the next round. Without it, a key pressed in one round
    /// and released later in the next would look like one short note.
    pub const WRAP: u8 = 0xFE;

    /// The `status` of a System Exclusive message. `data1 | data2 << 8` is the place of its bytes
    /// in [`RecordedSysex::messages`].
    pub const SYSEX: u8 = 0xF0;

    /// Whether this entry marks dropped events.
    pub fn is_lost(&self) -> bool {
        self.status == Self::LOST
    }

    /// Whether this entry marks the loop going round.
    pub fn is_wrap(&self) -> bool {
        self.status == Self::WRAP
    }
}

/// A MIDI message played outside a record pass while the transport ran, for Retrospective Record;
/// or, by its `status`, a mark the audio thread put among them: the loop went round
/// ([`Self::WRAP`]), it applied a Play ([`Self::PLAY`]) or a Stop ([`Self::STOP`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetroMidi {
    /// The timeline position the player was hearing when it arrived. For a mark of Play, the
    /// number of that Play ([`crate::Player::play`]).
    pub at: i64,
    /// Index into the feed's [`MidiPorts`].
    pub port: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
    /// An echo of SoundCraft's own clip output ([`LiveMidi::echo`]).
    pub echo: bool,
}

impl RetroMidi {
    /// The `status` of a mark that says the loop went round: what follows was heard in a later
    /// round. It goes in before the next event, by the round that event was heard in, one for
    /// each round between, two at most (two say that a key held across them was held for a
    /// whole round), at the loop end.
    pub const WRAP: u8 = 0xFE;
    /// The `status` of a mark that says the audio thread applied a Stop (or the transport stopped
    /// at the end of what it played): everything played before it is in the queue ahead of it.
    pub const STOP: u8 = 0xFD;
    /// The `status` of a mark that says the audio thread applied Play number `at`: what follows
    /// was played after it, and what is ahead of it belongs to what played before.
    pub const PLAY: u8 = 0xFC;

    /// Whether this entry marks the loop going round.
    pub fn is_wrap(&self) -> bool {
        self.status == Self::WRAP
    }

    /// Whether this entry marks a Stop the audio thread applied.
    pub fn is_stop(&self) -> bool {
        self.status == Self::STOP
    }

    /// The number of the Play this entry marks, if it is such a mark.
    pub fn play(&self) -> Option<u64> {
        (self.status == Self::PLAY).then(|| u64::try_from(self.at).unwrap_or(0))
    }
}

/// The place of the bit of `port` in the lost-ports mask ([`midi_port_bit`]): ports without an
/// index of their own share the last one.
fn lost_bit(port: u8) -> usize {
    usize::from(port).min(63)
}

/// The recorded entry for events dropped on `port`.
fn lost_entry(port: u8) -> u32 {
    pack(&LiveMidi { offset: 0, port, status: RecordedMidi::LOST, data1: 0, data2: 0, echo: false })
}

/// The path of live input to the MIDI output worker, for MIDI Thru to external gear.
struct ThruLink {
    /// Events for the worker, written while it is attached.
    events: Ring,
    attached: AtomicBool,
    /// The worker's thread, woken after each event.
    waker: Mutex<Option<std::thread::Thread>>,
    /// Ports ([`midi_port_bit`]) whose events did not all reach the worker, until it asks.
    lost: AtomicU64,
    /// When each port last lost input, on the clock of the events' stamps
    /// ([`MidiFeed::lost_at`] keeps the same for the audio thread).
    lost_at: Vec<AtomicI64>,
    /// What was sent lately to outputs that are also inputs, for the echo check.
    sent: Mutex<Sent>,
    /// Echoes thru did not send on so far.
    echoes: AtomicU64,
}

impl Default for ThruLink {
    fn default() -> Self {
        ThruLink {
            events: Ring::new(THRU),
            attached: AtomicBool::new(false),
            waker: Mutex::new(None),
            lost: AtomicU64::new(0),
            lost_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            sent: Mutex::new(Sent::default()),
            echoes: AtomicU64::new(0),
        }
    }
}

impl ThruLink {
    fn wake(&self) {
        if let Some(t) = self.waker.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            t.unpark();
        }
    }

    /// The worker has to let go of what `port` holds: input lost at `now`. What the port queued
    /// up to then is not sent on ([`MidiFeed::next_thru`]); the release does not cover it.
    fn port_lost(&self, port: u8, now: i64) {
        // The time first: whoever sees the port's bit also sees a time that covers this loss.
        if let Some(at) = self.lost_at.get(lost_bit(port)) {
            at.fetch_max(now, Ordering::AcqRel);
        }
        if self.attached.load(Ordering::Acquire) {
            self.lost.fetch_or(midi_port_bit(port), Ordering::Release);
            self.wake();
        }
    }
}

/// Who sent a message to an output port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SentBy {
    /// MIDI Thru: its echo is dropped altogether.
    Thru,
    /// The clips: its echo is not thru'd (a release only ends what Thru holds) and is not played
    /// or recorded on the track whose own output it is, unless it is a release that ends what
    /// the player holds ([`LiveMidi::echo`]).
    Clips,
}

/// What was sent lately, for the echo check: each message with when ([`MidiFeed::now`]), its
/// [`echo_key`], the output port (an index into `outputs`) and who sent it.
#[derive(Default)]
struct Sent {
    recent: std::collections::VecDeque<(i64, u32, u16, SentBy)>,
    /// Output port labels seen, kept (a session routes to a few).
    outputs: Vec<String>,
    /// When the last echo of each output came back. While they keep coming, the echo of a message
    /// may still be on its way however long ago it was sent: a slow line (DIN, about 1 ms per message)
    /// sends a burst, such as the controllers chased at a start, one after the other.
    echoed: Vec<i64>,
    /// Per output, when a record was last dropped while its echo could still come (`i64::MIN`:
    /// none since the line caught up): Thru passes only releases from that device meanwhile.
    overrun: Vec<i64>,
    /// Per output, when an input of its device last delivered during an overrun.
    heard: Vec<i64>,
}

/// Whether the echo of a message sent `at` may still come at `now`, the output's last echo having
/// come at `echoed`: `(within ECHO_WINDOW_US of the send or of that echo, not past ECHO_BURST_US)`;
/// it may when both hold. What was sent there before the last echo, longer than the window before
/// it, is gone ([`MidiFeed::echo_of`]), so a chain of echoes extends only what is still on the line.
fn expected(at: i64, echoed: i64, now: i64) -> (bool, bool) {
    let waiting = (0..=ECHO_WINDOW_US).contains(&now.saturating_sub(at.max(echoed)));
    (waiting, now.saturating_sub(at) <= ECHO_BURST_US)
}

/// What [`MidiFeed::echo_of`] takes an arriving message for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Echo {
    /// The echo of a message sent lately, and who sent it.
    Of(SentBy),
    /// Not known: its device's line is behind what the check keeps ([`Sent::overrun`]), so it may
    /// be the echo of a message whose record is gone. It is played and recorded as input; Thru
    /// takes only a release or a control back at rest from it.
    Unsure,
}

impl Sent {
    /// Forgets what is no longer expected at `now`. A record dropped for its age while its
    /// output's echoes still come may have its echo on the line yet: that output is overrun.
    fn prune(&mut self, now: i64) {
        let Self { recent, echoed, overrun, .. } = self;
        recent.retain(|&(at, _, out, _)| {
            let (waiting, young) = expected(at, echoed.get(usize::from(out)).copied().unwrap_or(i64::MIN), now);
            if waiting
                && !young
                && let Some(o) = overrun.get_mut(usize::from(out))
            {
                *o = now;
            }
            waiting && young
        });
    }

    /// Whether Thru waits for the output `out` to catch up, as an input of its device delivers at
    /// `now`: it was overrun within [`ECHO_BURST_US`], and that device has not been quiet for
    /// [`ECHO_WINDOW_US`] since. The bound is the check's own: an echo is never waited for longer,
    /// and a keyboard that echoes nothing but streams a controller is not kept waiting for good.
    fn behind(&mut self, out: usize, now: i64) -> bool {
        let (Some(overrun), Some(heard)) = (self.overrun.get_mut(out), self.heard.get_mut(out)) else { return false };
        if *overrun == i64::MIN {
            return false;
        }
        if now.saturating_sub((*overrun).max(*heard)) > ECHO_WINDOW_US || now.saturating_sub(*overrun) > ECHO_BURST_US {
            *overrun = i64::MIN;
            return false;
        }
        *heard = now;
        true
    }
}

/// Whether a channel message puts a continuous control back at rest: pitch bend at its centre,
/// channel or key pressure at 0, the modulation wheel at 0, or a pedal (64 to 69) up.
pub(crate) fn at_rest(status: u8, data1: u8, data2: u8) -> bool {
    matches!((status & 0xF0, data1 & 0x7F, data2 & 0x7F), (0xE0, 0, 64) | (0xD0, 0, _) | (0xA0, _, 0) | (0xB0, 1, 0) | (0xB0, 64..=69, 0..=63))
}

/// A channel message as the echo check compares it: status and the data bytes its kind has.
fn echo_key(bytes: &[u8]) -> Option<u32> {
    let &status = bytes.first().filter(|s| (0x80..0xF0).contains(*s))?;
    let len = if matches!(status & 0xF0, 0xC0 | 0xD0) { 2 } else { 3 };
    let data = |i: usize| if i < len { bytes.get(i).map_or(0, |b| b & 0x7F) } else { 0 };
    (bytes.len() >= len).then(|| u32::from_be_bytes([0, status, data(1), data(2)]))
}

/// The SysEx messages of a record pass, collected by the UI thread
/// ([`MidiFeed::take_recorded_sysex`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedSysex {
    /// Each message from its `F0` to its `F7`, by the place a [`RecordedMidi::SYSEX`] entry names.
    pub messages: Vec<Vec<u8>>,
    /// Their bytes together.
    bytes: usize,
}

impl RecordedSysex {
    /// Start over for another pass.
    pub fn clear(&mut self) {
        self.messages.clear();
        self.bytes = 0;
    }
}

/// The status byte that ends a SysEx message.
const SYSEX_END: u8 = 0xF7;

/// A SysEx message a port has begun and not ended yet.
struct OpenSysex {
    port: u8,
    /// The connection that is sending it ([`connection`]): ports past the last index share one,
    /// and each connection's pieces belong to its own message.
    from: usize,
    /// When its `F0` arrived ([`MidiFeed::now`]): the message is placed there, not where its
    /// `F7` arrives. A long one takes its transfer time to come in (a 4 KiB dump over DIN about
    /// 1.3 s), and it belongs where it began, as a key belongs where it was pressed.
    began: i64,
    msg: Vec<u8>,
}

/// The ports ([`midi_port_bit`]) of the messages in `open`.
fn open_ports(open: &[OpenSysex]) -> u64 {
    open.iter().fold(0, |bits, o| bits | midi_port_bit(o.port))
}

/// Which connection delivers through `open` (0: one that cannot be shut off): the address of its
/// gate, which lives as long as the connection.
fn connection(open: Option<&AtomicBool>) -> usize {
    open.map_or(0, |o| std::ptr::from_ref(o).addr())
}

/// Whether the connection that delivers through `open` was shut off ([`MidiFeed::close_port`]).
fn shut_off(open: Option<&AtomicBool>) -> bool {
    open.is_some_and(|o| !o.load(Ordering::Acquire))
}

/// SysEx messages of the record pass on their way from the device threads to the UI thread.
#[derive(Default)]
struct SysexStore {
    /// A record pass runs: SysEx is kept.
    wanted: bool,
    /// Whole messages whose placeholders are in the queues, oldest first, by number.
    whole: VecDeque<(u64, Vec<u8>)>,
    /// The bytes of `whole` and of `open` together.
    bytes: usize,
    /// The bytes of the messages the UI has collected for the take of this pass: they count
    /// against its budget too ([`MAX_SYSEX_BYTES`]).
    collected: usize,
    /// The number the next message gets.
    next: u64,
    /// Messages stored in `whole` since the pass began.
    kept: u32,
    /// Messages a port has begun and not ended yet (the system hands a long one over in pieces).
    open: Vec<OpenSysex>,
    /// Messages dropped since the pass began.
    dropped: u32,
}

impl SysexStore {
    /// The bytes of the pass held here or collected by the UI.
    fn held(&self) -> usize {
        self.bytes.saturating_add(self.collected)
    }

    /// The bytes of the message the placeholder `id` names. The placeholders come out of the
    /// queues in the order the messages were stored, so the ones before it were not recorded
    /// (their placeholder was dropped): they go. A pass keeps at most [`MAX_SYSEX_MESSAGES`],
    /// so none of those left behind has the same `id` as a later one. `whole` holds messages
    /// numbered one after the other: an `id` that names none of them is from a pass that was
    /// let go (its placeholder written down late), and takes nothing of this one.
    fn take(&mut self, id: u16) -> Option<Vec<u8>> {
        let first = self.whole.front()?.0;
        let skip = usize::from(id.wrapping_sub(first as u16));
        if skip >= self.whole.len() {
            return None;
        }
        for (_, msg) in self.whole.drain(..skip) {
            self.bytes = self.bytes.saturating_sub(msg.len());
        }
        let (_, msg) = self.whole.pop_front()?;
        self.bytes = self.bytes.saturating_sub(msg.len());
        Some(msg)
    }
}

/// The path of MIDI events from the device threads to the audio thread, and of recorded events
/// from the audio thread to the UI.
pub struct MidiFeed {
    ports: Arc<MidiPorts>,
    incoming: Ring,
    /// Device threads write one at a time. Holds the ports ([`midi_port_bit`]) whose loss from
    /// a full queue is not written into the queue yet.
    writers: Mutex<u64>,
    /// Ports ([`midi_port_bit`]) whose connections are not heard, whether or not they are closed yet
    /// ([`Self::shut_off`]).
    shut: AtomicU64,
    /// Ports ([`midi_port_bit`]) that delivered something since a connection of theirs was last closed: only they can
    /// hold notes or pedals.
    heard: AtomicU64,
    /// Ports whose last connection was closed, or is being closed ([`midi_port_bit`]).
    closed: AtomicU64,
    recorded: Ring,
    /// Played outside a record pass while the transport ran, at the timeline position heard
    /// ([`Self::take_retro`]). Full: the newest events are dropped and counted in `retro_lost`.
    retro_played: Ring,
    retro_lost: AtomicU32,
    /// When the feed was made. Not on the web: there is no MIDI input there, and no clock in std.
    #[cfg(not(target_arch = "wasm32"))]
    epoch: Instant,
    /// Open input ports.
    connected: AtomicUsize,
    /// The MIDI Keyboard window is open: it plays in like a connected port.
    keyboard: AtomicBool,
    /// Events received so far (low 32 bits: the last one), for the "is my keyboard seen" readout.
    activity: AtomicU64,
    /// Ports ([`midi_port_bit`]) whose events did not all reach the audio thread, until it asks.
    lost: AtomicU64,
    /// When each port last lost input ([`Self::now`]), by the place of its bit in `lost`;
    /// `i64::MIN` before the first time.
    lost_at: Vec<AtomicI64>,
    /// Events dropped on the way to the audio thread so far.
    dropped: AtomicU64,
    /// Recorded events the UI thread never got, until it asks.
    recorded_lost: AtomicU32,
    /// The last recorded event was dropped: the next one is preceded by a [`RecordedMidi::LOST`].
    record_gap: AtomicBool,
    /// The last record pass ([`Self::end_pass`]) whose MIDI the audio thread has finished writing
    /// down.
    captures_done: AtomicU64,
    /// Record passes ended so far: the number of the last one.
    passes: AtomicU64,
    /// When the last record pass was ended ([`Self::end_pass`]), on the clock of the stamps.
    pass_end: AtomicI64,
    /// When the last record pass was begun ([`Self::begin_pass`]); `i64::MIN` before the first.
    pass_begin: AtomicI64,
    /// Where the transport starts for the last pass begun, when it was begun from stop
    /// ([`Self::begin_pass_from`]); `i64::MIN` for one begun while the transport was running.
    pass_start: AtomicI64,
    /// A pass was begun whose start command the audio thread has not read yet.
    begin_pending: AtomicBool,
    /// When each port last had an event dropped by the full queue, by the place of its bit in
    /// `lost`; `i64::MIN` before the first time. Kept apart from `lost_at`, which a later close
    /// of the port moves on.
    overflow_at: Vec<AtomicI64>,
    /// Where the playhead the player heard stood when the audio thread finished `stop_pass`.
    stop_at: AtomicI64,
    /// Where the render position stood then: how far the transport had got.
    stop_rendered: AtomicI64,
    /// The transport had not started for that pass.
    stop_unstarted: AtomicBool,
    stop_pass: AtomicU64,
    /// SysEx placeholders the audio thread could not write down (the queue to the UI was full),
    /// until the UI asks ([`Self::take_sysex_dropped`]).
    sysex_unrecorded: AtomicU32,
    /// SysEx of the record pass. Device threads take this lock before `writers`, never after.
    sysex: Mutex<SysexStore>,
    /// The ports ([`midi_port_bit`]) with a SysEx message begun and not ended, as `sysex` holds
    /// them: read without the lock for every message.
    sysex_open: AtomicU64,
    /// The ports ([`midi_port_bit`]) sending a SysEx message now, kept or not: for the readout
    /// alone ([`Self::sysex_activity`]).
    sysex_arriving: AtomicU64,
    /// The way to the MIDI output worker (MIDI Thru).
    thru: ThruLink,
    /// A clock set by a test in place of the real one (`i64::MIN`: the real one).
    #[cfg(test)]
    test_clock: AtomicI64,
}

impl Default for MidiFeed {
    fn default() -> Self {
        MidiFeed {
            ports: Arc::new(MidiPorts::default()),
            incoming: Ring::new(INCOMING),
            writers: Mutex::new(0),
            shut: AtomicU64::new(0),
            heard: AtomicU64::new(0),
            closed: AtomicU64::new(0),
            recorded: Ring::new(RECORDED),
            retro_played: Ring::new(RETRO),
            retro_lost: AtomicU32::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            epoch: Instant::now(),
            connected: AtomicUsize::new(0),
            keyboard: AtomicBool::new(false),
            activity: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            lost_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            dropped: AtomicU64::new(0),
            recorded_lost: AtomicU32::new(0),
            record_gap: AtomicBool::new(false),
            captures_done: AtomicU64::new(0),
            passes: AtomicU64::new(0),
            pass_end: AtomicI64::new(i64::MAX),
            pass_begin: AtomicI64::new(i64::MIN),
            pass_start: AtomicI64::new(i64::MIN),
            begin_pending: AtomicBool::new(false),
            overflow_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            stop_at: AtomicI64::new(0),
            stop_rendered: AtomicI64::new(0),
            stop_unstarted: AtomicBool::new(false),
            stop_pass: AtomicU64::new(0),
            sysex_unrecorded: AtomicU32::new(0),
            sysex: Mutex::new(SysexStore::default()),
            sysex_open: AtomicU64::new(0),
            sysex_arriving: AtomicU64::new(0),
            thru: ThruLink::default(),
            #[cfg(test)]
            test_clock: AtomicI64::new(i64::MIN),
        }
    }
}

impl MidiFeed {
    /// Names of the ports events come from, by [`LiveMidi::port`].
    pub fn ports(&self) -> &Arc<MidiPorts> {
        &self.ports
    }

    /// How many input ports are open.
    pub fn connected(&self) -> usize {
        self.connected.load(Ordering::Relaxed)
    }

    pub(crate) fn set_connected(&self, ports: usize) {
        self.connected.store(ports, Ordering::Relaxed);
    }

    /// Say whether the MIDI Keyboard window is open: it sends what is played through
    /// [`Self::receive`], so the audio thread plays live MIDI while it is, with or without a
    /// device (#1752). Closing it lets go of what its port holds, as a device port that closes
    /// does, so no note it sent keeps sounding while a device keeps live MIDI on.
    pub fn set_keyboard_open(&self, open: bool) {
        if self.keyboard.swap(open, Ordering::Relaxed) && !open {
            self.port_lost(self.ports.assign(KEYBOARD_PORT));
        }
    }

    /// Whether the MIDI Keyboard window is open, as [`Self::set_keyboard_open`] last said.
    pub fn keyboard_open(&self) -> bool {
        self.keyboard.load(Ordering::Relaxed)
    }

    /// Whether live MIDI can come in: an input port is open, or the MIDI Keyboard window is.
    pub fn live(&self) -> bool {
        self.connected() > 0 || self.keyboard_open()
    }

    /// Microseconds since the feed was made.
    fn now(&self) -> i64 {
        #[cfg(test)]
        {
            let set = self.test_clock.load(Ordering::Relaxed);
            if set != i64::MIN {
                return set;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        return i64::try_from(self.epoch.elapsed().as_micros()).unwrap_or(i64::MAX);
        #[cfg(target_arch = "wasm32")]
        0
    }

    /// Stop the clock at `micros`, for tests: stamps and ages no longer depend on how fast the
    /// test runs.
    #[cfg(test)]
    pub(crate) fn set_clock(&self, micros: i64) {
        self.test_clock.store(micros, Ordering::Relaxed);
    }

    /// A message arrived from `port` (called on a MIDI system thread). Channel messages go on to
    /// the audio thread; SysEx is kept while a record pass runs (see the module text); other
    /// system messages (clock, active sensing) are dropped.
    ///
    /// The bytes come from a device, real or virtual, and are not trusted: a message that does
    /// not start with a channel status byte or is shorter than its kind needs is dropped, data
    /// bytes are masked to 7 bits, and bytes past the message are ignored. Nothing downstream
    /// (the engine, instruments, the recorded take) sees anything else.
    pub fn receive(&self, port: u8, bytes: &[u8]) {
        self.receive_from(None, port, bytes);
    }

    /// [`Self::receive`] for a connection that can be shut off: once `open` is false
    /// ([`Self::close_port`]) the message is discarded.
    pub fn receive_while_open(&self, open: &AtomicBool, port: u8, bytes: &[u8]) {
        self.receive_from(Some(open), port, bytes);
    }

    fn receive_from(&self, open: Option<&AtomicBool>, port: u8, bytes: &[u8]) {
        let Some(&first) = bytes.first() else { return };
        let sysex_open = self.sysex_open.load(Ordering::Acquire) & midi_port_bit(port) != 0;
        // Outside a pass nothing is kept, but the readout still follows a message the port began.
        let arriving = self.sysex_arriving.load(Ordering::Relaxed) & midi_port_bit(port) != 0;
        // A SysEx message, or the next piece of one: pieces after the first start with a data
        // byte, or are the closing `F7` alone (WinMM hands a message over 1 KiB at a time, so one
        // of 1024·k + 1 bytes ends with that). Real-time bytes may come inside a message and do
        // not end it.
        if first == RecordedMidi::SYSEX || first < 0x80 || first == SYSEX_END || (first >= 0xF8 && (sysex_open || arriving)) {
            self.sysex_activity(open, port, bytes);
            self.receive_sysex(open, port, bytes);
            return;
        }
        // Any other status byte ends a message the port left open: it is incomplete. Not one from
        // a connection that was shut off: the port's next connection may be sending a message.
        if first < 0xF8 && !shut_off(open) {
            self.sysex_arriving.fetch_and(!midi_port_bit(port), Ordering::Relaxed);
        }
        if sysex_open && first < 0xF8 {
            self.end_open_sysex(open, port);
        }
        let Some(&status) = Some(&first).filter(|s| (0x80..0xF0).contains(*s)) else { return };
        // Program change and channel pressure have one data byte, the rest two.
        let needs = if matches!(status & 0xF0, 0xC0 | 0xD0) { 2 } else { 3 };
        if bytes.len() < needs {
            return;
        }
        let data = |i: usize| bytes.get(i).copied().unwrap_or(0) & 0x7F;
        let e = pack(&LiveMidi { offset: 0, port, status, data1: data(1), data2: data(2), echo: false });
        if let Some(e) = self.enqueue(open, port, e, bytes) {
            self.count_activity(e);
        }
    }

    /// One more message arrived, `e` the last, for the readout ([`Self::activity`]).
    fn count_activity(&self, e: u32) {
        let count = (self.activity.load(Ordering::Relaxed) >> 32).wrapping_add(1) & 0xFFFF_FFFF;
        self.activity.store(count << 32 | u64::from(e), Ordering::Relaxed);
    }

    /// A SysEx message, or a piece of one, arrived from `port`: the readout counts it, whether
    /// or not a record pass keeps it, so that it keeps moving during a long dump. A piece that
    /// continues a message counts when the port began one (outside a pass too); a stray data
    /// byte, a piece of real-time bytes alone, or one from a connection that was shut off does
    /// not. The last event shown is a SysEx (status `F0`) of the port.
    fn sysex_activity(&self, open: Option<&AtomicBool>, port: u8, bytes: &[u8]) {
        let bit = midi_port_bit(port);
        // Real-time bytes leading a piece are not part of the message: the piece is what follows.
        let bytes = &bytes[bytes.iter().take_while(|b| **b >= 0xF8).count()..];
        let Some(&first) = bytes.first() else { return };
        if shut_off(open) {
            return;
        }
        if first != RecordedMidi::SYSEX && self.sysex_arriving.load(Ordering::Relaxed) & bit == 0 {
            return;
        }
        // Ended by its `F7` (or cut off by another status byte) in this piece, or continued by
        // the next one.
        if first == SYSEX_END || bytes.iter().skip(1).any(|b| (0x80..0xF8).contains(b)) {
            self.sysex_arriving.fetch_and(!bit, Ordering::Relaxed);
        } else {
            self.sysex_arriving.fetch_or(bit, Ordering::Relaxed);
        }
        self.count_activity(pack(&LiveMidi { offset: 0, port, status: RecordedMidi::SYSEX, data1: 0, data2: 0, echo: false }));
    }

    /// Put a SysEx message, or a piece of one (`bytes`), together; a whole one is stored and its
    /// placeholder queued. Outside a record pass it is dropped. Real-time bytes inside it (`F8` to
    /// `FF`) are left out and a piece of them alone changes nothing; any other status byte in it,
    /// a message that does not fit the store or whose placeholder does not fit the queue, and
    /// one begun again before it ended are dropped and counted.
    fn receive_sysex(&self, open: Option<&AtomicBool>, port: u8, bytes: &[u8]) {
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        // From a connection that was shut off ([`Self::close_port`]): a late piece must not
        // become part of a message the port's next connection is sending.
        if shut_off(open) {
            return;
        }
        self.sysex_piece(&mut st, open, port, bytes);
        self.sysex_open.store(open_ports(&st.open), Ordering::Release);
    }

    /// A message `port` left open is cut off by another status byte: it is dropped and counted.
    /// Not by one from a connection that was shut off.
    fn end_open_sysex(&self, open: Option<&AtomicBool>, port: u8) {
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        if shut_off(open) {
            return;
        }
        let from = connection(open);
        if let Some(i) = st.open.iter().position(|o| o.port == port && o.from == from) {
            let msg = st.open.swap_remove(i).msg;
            st.bytes = st.bytes.saturating_sub(msg.len());
            st.dropped = st.dropped.saturating_add(1);
        }
        self.sysex_open.store(open_ports(&st.open), Ordering::Release);
    }

    /// [`Self::receive_sysex`] with the store held.
    fn sysex_piece(&self, st: &mut SysexStore, open: Option<&AtomicBool>, port: u8, bytes: &[u8]) {
        let from = connection(open);
        let begun = st.open.iter().position(|o| o.port == port && o.from == from).map(|i| st.open.swap_remove(i));
        // Counted again below if it is still kept.
        if let Some(o) = &begun {
            st.bytes = st.bytes.saturating_sub(o.msg.len());
        }
        if !st.wanted {
            return;
        }
        let first = bytes.first().copied();
        let (began, mut msg) = match begun {
            Some(_) if first == Some(RecordedMidi::SYSEX) => {
                st.dropped = st.dropped.saturating_add(1);
                (self.now(), Vec::new())
            }
            Some(o) => (o.began, o.msg),
            // A piece without its beginning, or a stray data byte.
            None if first != Some(RecordedMidi::SYSEX) => return,
            None => (self.now(), Vec::new()),
        };
        let mut ended = false;
        for &b in bytes {
            match b {
                0xF8..=0xFF => {}
                // No room for this byte in the pass's budget: the message goes before it is copied
                // any further (a device may hand over a huge one in one piece).
                SYSEX_END | RecordedMidi::SYSEX | 0..=0x7F if st.held().saturating_add(msg.len()) >= MAX_SYSEX_BYTES => {
                    st.dropped = st.dropped.saturating_add(1);
                    return;
                }
                SYSEX_END => {
                    msg.push(b);
                    ended = true;
                    break;
                }
                RecordedMidi::SYSEX if msg.is_empty() => msg.push(b),
                0..=0x7F => msg.push(b),
                _ => {
                    st.dropped = st.dropped.saturating_add(1);
                    return;
                }
            }
        }
        // One budget for the messages kept and the ones still coming in, on every port (checked
        // byte by byte above), and a number of messages for the pass.
        if st.held().saturating_add(msg.len()) > MAX_SYSEX_BYTES || (ended && st.kept >= MAX_SYSEX_MESSAGES) {
            st.dropped = st.dropped.saturating_add(1);
            return;
        }
        st.bytes = st.bytes.saturating_add(msg.len());
        if !ended {
            st.open.push(OpenSysex { port, from, began, msg });
            return;
        }
        let n = st.next;
        st.next = n.wrapping_add(1);
        st.kept += 1;
        st.whole.push_back((n, msg));
        let [id1, id2, ..] = n.to_le_bytes();
        // Queued while the store is held: placeholders are in the queue in the order of the
        // messages in the store, whichever device thread comes first. Stamped with when the
        // message began (not before the pass did: a message begun just as Record was pressed
        // is part of it), so the audio thread places it there; it is written to the take and
        // never played, so its place in the queue among the channel messages does not matter.
        let at = began.max(self.record_from());
        let placeholder = pack(&LiveMidi { offset: 0, port, status: RecordedMidi::SYSEX, data1: id1, data2: id2, echo: false });
        if self.enqueue_at(open, port, &mut { placeholder }, Some(at), None) != Some(true) {
            // Not in the queue: the message is not kept, and is counted when the queue was full.
            // It was the last one stored, and the store is still held.
            if let Some((_, msg)) = st.whole.pop_back() {
                st.bytes = st.bytes.saturating_sub(msg.len());
            }
            st.next = n;
            st.kept -= 1;
            if !shut_off(open) {
                st.dropped = st.dropped.saturating_add(1);
            }
        }
    }

    /// Put the packed channel message `e` of `port`, which arrived as `bytes`, into the queue to the
    /// audio thread, stamped now, and into the one to the MIDI output worker for MIDI Thru. `None`
    /// when the connection was shut off or the message is the echo of what thru sent (see "Echoes"
    /// in the module text); otherwise the event as queued, marked when it is the clips' echo. A full
    /// queue drops it and marks the port's loss.
    fn enqueue(&self, open: Option<&AtomicBool>, port: u8, e: u32, bytes: &[u8]) -> Option<u32> {
        let mut e = e;
        self.enqueue_at(open, port, &mut e, None, Some(bytes)).map(|_| e)
    }

    /// [`Self::enqueue`], stamped `stamp` instead of now when it is given (a SysEx placeholder:
    /// when its message began). `None` when the connection was shut off, otherwise whether it is
    /// in the queue. A placeholder the full queue drops does not mark the port's loss: it holds
    /// no note, and the caller drops and counts its message.
    /// `live`: the bytes of a channel message, which the echo check and MIDI Thru take ([`Self::enqueue`]).
    fn enqueue_at(&self, open: Option<&AtomicBool>, port: u8, e: &mut u32, stamp: Option<i64>, live: Option<&[u8]>) -> Option<bool> {
        let mut thru = false;
        {
            let mut owed = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
            // Shut off under the same lock that `close_port` holds: a message is either in the
            // queue before the port's loss is marked, or it is discarded here, before it can use
            // up the record of an echo that the connection replacing it may still bring.
            let shut = || self.shut.load(Ordering::Acquire) & midi_port_bit(port) != 0;
            if shut() || open.is_some_and(|o| !o.load(Ordering::Acquire)) {
                return None;
            }
            let echo = live.and_then(|bytes| self.echo_of(port, bytes));
            if echo == Some(Echo::Of(SentBy::Thru)) {
                return None;
            }
            let clip_echo = echo == Some(Echo::Of(SentBy::Clips));
            // Neither the clips' echo nor one that may be an echo is sent on, nor what a device input
            // without an index (and so without a name) delivers: the check could not know its echoes.
            let thru_held = clip_echo || echo == Some(Echo::Unsure) || (port == u8::MAX && open.is_some());
            if clip_echo {
                *e = pack(&LiveMidi { echo: true, ..unpack(*e) });
            }
            self.heard.fetch_or(midi_port_bit(port), Ordering::Release);
            let now = self.now();
            // Losses from a full queue go into the queue first, where they happened: ahead of
            // the first event that fits again. Each mark carries the time its port's events
            // were dropped at (nothing of that port got into the queue since), so the audio
            // thread can tell it from another loss of the same port, such as a later close.
            let announce = *owed;
            for bit in (0..64u8).filter(|b| announce & (1u64 << b) != 0) {
                let port = if bit == 63 { u8::MAX } else { bit };
                if !self.incoming.push(self.overflow_at(port).min(now), lost_entry(port)) {
                    break;
                }
                *owed &= !(1u64 << bit);
            }
            if *owed != 0 || !self.incoming.push(stamp.unwrap_or(now).min(now), *e) {
                // A placeholder is counted with the SysEx of the take, not with the events whose
                // loss released held notes.
                if stamp.is_some() {
                    return Some(false);
                }
                self.dropped.fetch_add(1, Ordering::Relaxed);
                // The queue is full. This may be a release, so the port's notes have to go.
                // One time for the drop and for the loss it is: the mark in the queue and the
                // port's flag are then known to stand for the same loss.
                if let Some(at) = self.overflow_at.get(lost_bit(port)) {
                    at.fetch_max(now, Ordering::AcqRel);
                }
                self.port_lost_at(port, now);
                *owed |= midi_port_bit(port);
            }
            // An echo of the clips is not thru'd: the device already got it, and sending it on
            // could make it loop. A release is queued all the same: the player may have let go
            // of a key or the pedal right after the clips' own release, with the same bytes, and
            // `Thru::route` lets it end only what Thru holds from this port.
            let ev = unpack(*e);
            let release = matches!((ev.status & 0xF0, ev.data1, ev.data2), (0x80, _, _) | (0x90, _, 0) | (0xB0, 64, 0..=63));
            // While the line is behind, a control back at rest goes to Thru marked as an echo:
            // it then only brings back to rest what Thru moved from this port
            // (`Thru::route`), so the synth does not stay bent, modulated or pressed until the
            // control moves again, and a late echo of the clips' own value changes nothing.
            let unsure_rest = echo == Some(Echo::Unsure) && !release && at_rest(ev.status, ev.data1, ev.data2);
            let to_thru = if unsure_rest { pack(&LiveMidi { echo: true, ..ev }) } else { *e };
            if live.is_some() && (!thru_held || release || unsure_rest) && self.thru.attached.load(Ordering::Acquire) {
                if self.thru.events.push(now, to_thru) {
                    thru = true;
                } else {
                    // The worker is far behind: what the port holds there has to go.
                    self.thru.port_lost(port, now);
                }
            }
        }
        if thru {
            self.thru.wake();
        }
        Some(true)
    }

    /// The connection of `port` that delivers through `open` ([`Self::receive_while_open`]) is
    /// being closed: shut it off and mark the port as having lost its input, in one step. What
    /// the connection delivered before is in the queue with an earlier time than the loss; what
    /// its device thread delivers from now on is discarded. Dropping the connection afterwards
    /// may or may not wait for that thread (the system decides): it no longer matters. A SysEx
    /// message the connection left unfinished is dropped and counted: the port's next connection
    /// does not continue it.
    pub fn close_port(&self, open: &AtomicBool, port: u8) {
        // The store first (device threads take it before `writers`): a piece the connection
        // delivers is either put together before the close or discarded.
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        open.store(false, Ordering::Release);
        self.closed.fetch_or(midi_port_bit(port), Ordering::Release);
        self.heard.fetch_and(!midi_port_bit(port), Ordering::Release);
        self.port_lost(port);
        self.sysex_arriving.fetch_and(!midi_port_bit(port), Ordering::Relaxed);
        let from = connection(Some(open));
        if let Some(i) = st.open.iter().position(|o| o.port == port && o.from == from) {
            let msg = st.open.swap_remove(i).msg;
            st.bytes = st.bytes.saturating_sub(msg.len());
            st.dropped = st.dropped.saturating_add(1);
        }
        self.sysex_open.store(open_ports(&st.open), Ordering::Release);
    }

    /// A new connection of `port` is about to be made.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn port_opening(&self, port: u8) {
        self.closed.fetch_and(!midi_port_bit(port), Ordering::Release);
    }

    /// From now on nothing from these ports ([`midi_port_bit`]) gets into the queue,
    /// and from all others it does. Those that were heard until now are marked as having lost their input in the same
    /// step, for the audio thread and for MIDI Thru: what they hold has no release coming. One that never delivered
    /// holds nothing and is not marked, as a take would be reported incomplete for it.
    fn shut_off(&self, ports: u64) {
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let new = ports & !self.shut.swap(ports, Ordering::AcqRel) & self.heard.load(Ordering::Acquire);
        let now = self.now();
        for bit in (0..64u8).filter(|b| new & (1u64 << b) != 0) {
            let port = if bit == 63 { u8::MAX } else { bit };
            self.port_lost_at(port, now);
            self.thru.port_lost(port, now);
        }
    }

    /// The MIDI output worker (on `worker`) takes live input from now on, for MIDI Thru
    /// ([`Self::next_thru`]). It is woken for each event.
    pub(crate) fn attach_thru(&self, worker: std::thread::Thread) {
        *self.thru.waker.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker);
        self.thru.attached.store(true, Ordering::Release);
    }

    /// Whether a worker takes live input for thru.
    #[cfg(test)]
    pub(crate) fn thru_attached(&self) -> bool {
        self.thru.attached.load(Ordering::Acquire)
    }

    /// The worker on `worker` stops taking live input. Nothing changes when another worker has
    /// attached since (a new audio device brings a new worker, which may attach before the old
    /// one has ended). Under the device threads' lock: one that saw the worker attached has
    /// queued its message before the queue is emptied, so no Note-On whose Note-Off will not be
    /// queued is left there for the next attach.
    pub(crate) fn detach_thru(&self, worker: std::thread::ThreadId) {
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let mut waker = self.thru.waker.lock().unwrap_or_else(PoisonError::into_inner);
        if waker.as_ref().is_some_and(|t| t.id() == worker) {
            self.thru.attached.store(false, Ordering::Release);
            *waker = None;
            while self.thru.events.pop().is_some() {}
        }
    }

    /// Worker: the next live event for MIDI Thru and when it arrived ([`Self::clock`]). Only the
    /// worker attached last takes them (the queue has one reader): an old one that has not ended
    /// yet gets nothing. An event of a port that lost input after it was queued is skipped: the
    /// loss releases what the port holds through thru ([`Self::take_thru_lost`]), and a Note-On
    /// from before it would sound for good. As for the audio thread ([`Self::lost_at`]), one with
    /// the stamp of the loss counts as before it.
    pub(crate) fn next_thru(&self) -> Option<(i64, LiveMidi)> {
        let me = std::thread::current().id();
        let worker = self.thru.waker.lock().unwrap_or_else(PoisonError::into_inner);
        if !worker.as_ref().is_some_and(|t| t.id() == me) {
            return None;
        }
        while let Some((stamp, e)) = self.thru.events.pop() {
            let e = unpack(e);
            let lost = self.thru.lost_at.get(lost_bit(e.port)).map_or(i64::MIN, |at| at.load(Ordering::Acquire));
            if stamp > lost {
                return Some((stamp, e));
            }
        }
        None
    }

    /// Worker: whether live events are waiting for it.
    pub(crate) fn thru_pending(&self) -> bool {
        let t = &self.thru;
        t.events.write.load(Ordering::Acquire) != t.events.read.load(Ordering::Relaxed) || t.lost.load(Ordering::Acquire) != 0
    }

    /// Worker: the ports ([`midi_port_bit`]) whose input was lost or closed since it last asked:
    /// the notes they hold through thru have to be released, those that arrived up to
    /// [`Self::thru_lost_at`].
    pub(crate) fn take_thru_lost(&self) -> u64 {
        self.thru.lost.swap(0, Ordering::AcqRel)
    }

    /// Worker: when `port` last lost input for thru, on the clock of the events' stamps
    /// (`i64::MIN`: never). Read after [`Self::take_thru_lost`]: it covers every loss that
    /// returned.
    pub(crate) fn thru_lost_at(&self, port: u8) -> i64 {
        self.thru.lost_at.get(lost_bit(port)).map_or(i64::MIN, |at| at.load(Ordering::Acquire))
    }

    /// Worker: `bytes` is about to go out on the output port `output`, from `sender`. The same
    /// message arriving within [`ECHO_WINDOW_US`] on an input that is the same device
    /// ([`same_midi_device`]) is its echo, once. An input of another device is never taken for
    /// an echo, whatever it sends. Nothing is kept for an output that is no input's device.
    pub(crate) fn sent(&self, output: &str, bytes: &[u8], sender: SentBy) {
        let Some(key) = echo_key(bytes) else { return };
        let ports = &self.ports;
        if !(0..MAX_MIDI_PORTS).filter_map(|i| ports.name(u8::try_from(i).ok()?)).any(|input| same_midi_device(input, output)) {
            return;
        }
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        // Read under the lock: an echo noted by another thread is never later than this.
        let now = self.now();
        let out = match sent.outputs.iter().position(|o| o == output) {
            Some(i) => i,
            None => {
                sent.outputs.push(output.to_owned());
                sent.echoed.push(i64::MIN);
                sent.overrun.push(i64::MIN);
                sent.heard.push(i64::MIN);
                sent.outputs.len() - 1
            }
        };
        let out = u16::try_from(out).unwrap_or(u16::MAX);
        sent.prune(now);
        // Still expected, the output's oldest record goes for the newest: its echo may yet come.
        // Each output keeps its own: what another device gets never pushes this one's out.
        let mut kept = sent.recent.iter().filter(|r| r.2 == out).count();
        while kept >= SENT_KEPT {
            if let Some(i) = sent.recent.iter().position(|r| r.2 == out) {
                sent.recent.remove(i);
            }
            if let Some(o) = sent.overrun.get_mut(usize::from(out)) {
                *o = now;
            }
            kept -= 1;
        }
        sent.recent.push_back((now, key, out, sender));
    }

    /// Whether `bytes`, just arrived from `port`, is the echo of a message sent lately to an
    /// output of the same device, and who sent that. An echo found is used up: a second copy is
    /// not one. [`Echo::Unsure`] when none is found while an output of the device is behind.
    fn echo_of(&self, port: u8, bytes: &[u8]) -> Option<Echo> {
        let key = echo_key(bytes)?;
        let input = self.ports.name(port)?;
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        // Read under the lock, as in `sent`: the output's last echo is never later than this.
        let now = self.now();
        sent.prune(now);
        let found =
            sent.recent.iter().position(|&(_, k, out, _)| k == key && sent.outputs.get(usize::from(out)).is_some_and(|o| same_midi_device(input, o)));
        let Some(i) = found else {
            // Every output of the device is looked at: each one's wait ends on its own.
            let mut behind = false;
            for o in 0..sent.outputs.len() {
                if sent.overrun.get(o).is_some_and(|&t| t != i64::MIN) && same_midi_device(input, &sent.outputs[o]) {
                    behind |= sent.behind(o, now);
                }
            }
            return behind.then_some(Echo::Unsure);
        };
        let (at, _, out, sender) = sent.recent.remove(i)?;
        // The line has caught up once what was sent after the drop comes back.
        let o = usize::from(out);
        if sent.overrun.get(o).is_some_and(|&overrun| at > overrun) {
            sent.overrun[o] = i64::MIN;
        } else {
            sent.behind(o, now);
        }
        // A line sends in the order it was given: what went out there before this one and longer
        // ago than the window is not still coming, and is not kept alive by the echoes after it.
        // What went out within it may be: this can have been the player's own message on that
        // device, with the same bytes. The next echo found drops it once it is older.
        let mut before = 0..i;
        sent.recent.retain(|&(at, _, o, _)| before.next().is_none() || o != out || now.saturating_sub(at) <= ECHO_WINDOW_US);
        if let Some(echoed) = sent.echoed.get_mut(usize::from(out)) {
            *echoed = now;
        }
        self.thru.echoes.fetch_add(1, Ordering::Relaxed);
        Some(Echo::Of(sender))
    }

    /// Echoes of SoundCraft's own output that thru did not send on so far (a MIDI loop).
    pub fn thru_echoes(&self) -> u64 {
        self.thru.echoes.load(Ordering::Relaxed)
    }

    /// Events of `port` did not (or will not) reach the audio thread: it releases what the port
    /// holds. Called when the queue is full and when a port closes.
    pub fn port_lost(&self, port: u8) {
        let now = self.now();
        self.port_lost_at(port, now);
        self.thru.port_lost(port, now);
    }

    /// [`Self::port_lost`] at the time `now`.
    fn port_lost_at(&self, port: u8, now: i64) {
        // The time first: whoever sees the port's bit also sees a time that covers this loss.
        if let Some(at) = self.lost_at.get(lost_bit(port)) {
            at.fetch_max(now, Ordering::AcqRel);
        }
        self.lost.fetch_or(midi_port_bit(port), Ordering::Release);
    }

    /// Audio thread: the ports that lost events since the last call ([`midi_port_bit`]). Ask
    /// before taking events with [`Self::next`], then read [`Self::lost_at`]: the events of
    /// those ports stamped up to that time preceded the loss and are dropped with it, later ones
    /// came after it.
    pub(crate) fn take_lost(&self) -> u64 {
        self.lost.swap(0, Ordering::AcqRel)
    }

    /// Mark `lost` again, as [`Self::take_lost`] returned it: for tests that play out a loss
    /// the audio thread learns of one callback late.
    #[cfg(test)]
    pub(crate) fn put_back_lost(&self, lost: u64) {
        self.lost.fetch_or(lost, Ordering::Release);
    }

    /// Audio thread: when `port` last lost input, on the clock of the events' stamps. Each port
    /// has its own time: a loss on one port says nothing about what another sent before it. An
    /// event of a lost port with a later stamp arrived after the loss. One with the same stamp
    /// counts as before it: dropping a fresh event is safe, playing a note-on from before the
    /// release is not.
    pub(crate) fn lost_at(&self, port: u8) -> i64 {
        self.lost_at.get(lost_bit(port)).map_or(i64::MIN, |at| at.load(Ordering::Acquire))
    }

    /// Audio thread: when the full queue last dropped an event of `port` (`i64::MIN`: never).
    /// The mark of that loss in the queue is stamped with this time.
    pub(crate) fn overflow_at(&self, port: u8) -> i64 {
        self.overflow_at.get(lost_bit(port)).map_or(i64::MIN, |at| at.load(Ordering::Acquire))
    }

    /// Events dropped on the way to the audio thread so far (a full queue).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// How many events arrived so far, and the last one.
    pub fn activity(&self) -> (u32, Option<LiveMidi>) {
        let a = self.activity.load(Ordering::Relaxed);
        let count = u32::try_from(a >> 32).unwrap_or(u32::MAX);
        (count, (count > 0).then(|| unpack(u32::try_from(a & 0xFFFF_FFFF).unwrap_or(0))))
    }

    /// Audio thread: the next event and when it arrived ([`Self::clock`], microseconds). An entry
    /// with the status [`RecordedMidi::LOST`] is not an event: events of its port (of the ports
    /// without an index, for `u8::MAX`) were dropped at this place in the queue, at the time it
    /// is stamped with ([`Self::lost_at`] as it was when the mark was written).
    pub(crate) fn next(&self) -> Option<(i64, LiveMidi)> {
        self.incoming.pop().map(|(stamp, e)| (stamp, unpack(e)))
    }

    /// Now, on the clock of the events' arrival times ([`RecordedMidi::arrived`]):
    /// microseconds since the feed was made.
    pub fn clock(&self) -> i64 {
        self.now()
    }

    /// Audio thread: an event played while recording, at timeline position `at`, that arrived
    /// at `arrived`.
    pub(crate) fn record(&self, at: Samples, arrived: i64, e: &LiveMidi) {
        if e.status != RecordedMidi::SYSEX {
            self.record_entry(at, arrived, pack(e));
            return;
        }
        // A SysEx placeholder that does not fit is a SysEx message dropped, not a gap: no note
        // or release was lost, so it does not end the notes held in the take. A gap owed by an
        // event dropped before still goes first.
        if self.record_gap.load(Ordering::Relaxed) {
            if !self.recorded.push_with(at, arrived, lost_entry(u8::MAX)) {
                self.sysex_unrecorded.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.record_gap.store(false, Ordering::Relaxed);
        }
        if !self.recorded.push_with(at, arrived, pack(e)) {
            self.sysex_unrecorded.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Audio thread: events of the ports in `lost` ([`midi_port_bit`]) were dropped at `at`, at
    /// the time `arrived`.
    pub(crate) fn record_lost(&self, at: Samples, arrived: i64, lost: u64) {
        // The top bit stands for the ports without an index: that is any of them.
        if lost >> 63 != 0 {
            self.record_entry(at, arrived, lost_entry(u8::MAX));
            return;
        }
        for port in (0..63u8).filter(|p| lost & midi_port_bit(*p) != 0) {
            self.record_entry(at, arrived, lost_entry(port));
        }
    }

    /// Audio thread: loop recording went back to the start of the loop, which ends at `at`.
    pub(crate) fn record_wrap(&self, at: Samples) {
        let mark = pack(&LiveMidi { offset: 0, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0, echo: false });
        self.record_entry(at, self.now(), mark);
    }

    /// Put a recorded entry in the queue to the UI thread. One that does not fit is counted, and
    /// the next that fits is preceded by a [`RecordedMidi::LOST`] for all ports.
    fn record_entry(&self, at: Samples, arrived: i64, entry: u32) {
        if self.record_gap.load(Ordering::Relaxed) {
            if !self.recorded.push_with(at, arrived, lost_entry(u8::MAX)) {
                self.recorded_lost.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.record_gap.store(false, Ordering::Relaxed);
        }
        if !self.recorded.push_with(at, arrived, entry) {
            self.recorded_lost.fetch_add(1, Ordering::Relaxed);
            self.record_gap.store(true, Ordering::Relaxed);
        }
    }

    /// UI thread: a record pass begins now, just before the audio thread is told to record.
    /// While the transport is already running, what arrives from here on belongs to the pass,
    /// also when the audio thread takes it in before it reads that command.
    pub fn begin_pass(&self) {
        self.begin_pass_at(i64::MIN);
    }

    /// UI thread: like [`Self::begin_pass`], for a pass that starts the transport at `start`.
    /// The audio thread may take a while to start it: what is played meanwhile belongs to the
    /// pass and goes to its start.
    pub fn begin_pass_from(&self, start: Samples) {
        self.begin_pass_at(start);
    }

    fn begin_pass_at(&self, start: i64) {
        {
            // SysEx from here on is kept; what is left of an earlier pass goes.
            let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
            let next = st.next;
            *st = SysexStore { wanted: true, next, ..SysexStore::default() };
            self.sysex_open.store(0, Ordering::Release);
            self.sysex_unrecorded.store(0, Ordering::Relaxed);
        }
        // Place and time first: whoever sees the pass as begun also sees where and when.
        self.pass_start.store(start, Ordering::Release);
        self.pass_begin.store(self.now(), Ordering::Release);
        self.begin_pending.store(true, Ordering::Release);
    }

    /// UI thread: the pass just begun does not start after all (its audio could not be made
    /// ready), and the audio thread was not told of it.
    pub fn cancel_pass(&self) {
        self.begin_pending.store(false, Ordering::Release);
    }

    /// Audio thread: since when arriving events belong to the pass that was last begun. It
    /// holds for the whole pass: what was played before Record stays out of the take also when
    /// the audio thread takes it in after it has read the start command.
    pub(crate) fn record_from(&self) -> i64 {
        self.pass_begin.load(Ordering::Acquire)
    }

    /// Audio thread: whether a pass was begun whose start command has not been read yet.
    pub(crate) fn begin_pending(&self) -> bool {
        self.begin_pending.load(Ordering::Acquire)
    }

    /// Audio thread: where the transport starts for the pass last begun; `None` when it was
    /// running already.
    pub(crate) fn pass_start(&self) -> Option<Samples> {
        Some(self.pass_start.load(Ordering::Acquire)).filter(|at| *at != i64::MIN)
    }

    /// Audio thread: the command that starts the pass was read.
    pub(crate) fn pass_begun(&self) {
        self.begin_pending.store(false, Ordering::Release);
    }

    /// UI thread: a record pass ends. Returns its number, to stop the recording with
    /// ([`crate::Player::end_recording`]) and to wait for ([`Self::captured`]). Numbers only go
    /// up, so the late answer to an earlier pass is never taken for this one.
    pub fn end_pass(&self) -> u64 {
        {
            // No more SysEx is kept. A message begun and not ended is not part of the take.
            let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
            st.wanted = false;
            let open = std::mem::take(&mut st.open);
            st.bytes = st.bytes.saturating_sub(open.iter().map(|o| o.msg.len()).sum());
            let unfinished = u32::try_from(open.len()).unwrap_or(u32::MAX);
            st.dropped = st.dropped.saturating_add(unfinished);
            self.sysex_open.store(0, Ordering::Release);
        }
        // The cutoff is in force from this one store on ([`Self::record_until`]).
        self.pass_end.store(self.now(), Ordering::Release);
        self.passes.fetch_add(1, Ordering::AcqRel).saturating_add(1)
    }

    /// UI thread: the take of the pass was collected ([`Self::take_recorded_sysex`]). SysEx is
    /// no longer kept, and what is left of it goes. This also ends a pass [`Self::end_pass`] was
    /// not called for (no track records its MIDI, or no audio engine writes it down), so what
    /// a device sends while the transport is stopped is never kept.
    pub fn let_go_of_sysex(&self) {
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        let next = st.next;
        *st = SysexStore { next, ..SysexStore::default() };
        self.sysex_open.store(0, Ordering::Release);
    }

    /// Audio thread: up to when arriving events belong to the take. While an ended pass is not
    /// confirmed yet that is the time it was ended at: what a device sends after the Stop is
    /// played but not recorded, however long the audio thread takes to hear of the Stop.
    pub(crate) fn record_until(&self) -> i64 {
        self.pass_end.load(Ordering::Acquire)
    }

    /// Audio thread: keep the device threads from putting anything into the queue until the
    /// guard is dropped, so that the queue as it is read next holds everything that was stamped
    /// so far (a device thread stamps a message and puts it in under this lock). Does not wait:
    /// when a device thread is in there right now it tries a few times, and gives up (`None`)
    /// rather than hold the audio thread up.
    pub(crate) fn hold_writers(&self) -> Option<std::sync::MutexGuard<'_, u64>> {
        for _ in 0..256 {
            match self.writers.try_lock() {
                Ok(guard) => return Some(guard),
                Err(std::sync::TryLockError::Poisoned(p)) => return Some(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => std::hint::spin_loop(),
            }
        }
        None
    }

    /// Audio thread: recording was switched off for `pass`, and everything played before that is
    /// recorded. `at` is where the heard playhead stood then (the render position less the
    /// output latency), and not before anything the take holds in that round: the positions in
    /// the take, and the marks of the loop going round, are all from before it or at it.
    /// `rendered` is the render position then: how far the transport had got, which tells a
    /// pass that ran to the end of its range from one stopped just before (the heard position
    /// alone cannot: it is held at the first position heard, and lags by the output latency at the
    /// transport speed of the capture).
    /// `unstarted`: the transport had not started for the pass.
    pub(crate) fn capture_done(&self, pass: u64, at: Samples, rendered: Samples, unstarted: bool) {
        self.stop_at.store(at, Ordering::Release);
        self.stop_rendered.store(rendered, Ordering::Release);
        self.stop_unstarted.store(unstarted, Ordering::Release);
        self.stop_pass.store(pass, Ordering::Release);
        // The last pass that was ended: its cutoff goes, before the UI can see the answer and
        // begin another pass.
        if pass >= self.passes.load(Ordering::Acquire) {
            self.pass_end.store(i64::MAX, Ordering::Release);
        }
        self.captures_done.fetch_max(pass, Ordering::AcqRel);
    }

    /// Where the pass stopped, once the audio thread has confirmed it ([`Self::captured`]): the
    /// heard playhead as the take saw it. The player's position may be further on by then (in the
    /// next round of a loop, which the take knows nothing about). `None` while the pass is not
    /// confirmed, or when it was let go without an answer ([`Self::forgive_passes`]).
    pub fn stopped_at(&self, pass: u64) -> Option<Samples> {
        (self.captured(pass) && self.stop_pass.load(Ordering::Acquire) == pass).then(|| self.stop_at.load(Ordering::Acquire))
    }

    /// Where the render position stood when the audio thread confirmed `pass`
    /// ([`Self::stopped_at`] is the heard position of the same answer): how far the transport
    /// had got by the end of the pass. `None` as for [`Self::stopped_at`].
    pub fn stopped_rendered_at(&self, pass: u64) -> Option<Samples> {
        (self.captured(pass) && self.stop_pass.load(Ordering::Acquire) == pass).then(|| self.stop_rendered.load(Ordering::Acquire))
    }

    /// UI thread: whether the last pass, begun from stop ([`Self::begin_pass_from`]), was
    /// confirmed as ended before the audio thread had started the transport for it.
    pub fn stopped_before_it_ran(&self) -> bool {
        let pass = self.passes.load(Ordering::Acquire);
        self.stopped_rendered_at(pass).is_some() && self.stop_unstarted.load(Ordering::Acquire)
    }

    /// Whether the audio thread has seen the end of `pass` ([`Self::end_pass`]) and has written
    /// down all that was played up to it: collect the take ([`Self::take_recorded`]) once this
    /// is true.
    pub fn captured(&self, pass: u64) -> bool {
        self.captures_done.load(Ordering::Acquire) >= pass
    }

    /// Whether a record pass that was ended ([`Self::end_pass`]) is not confirmed yet. The audio
    /// thread takes the MIDI that arrived since its last callback in one go, with the state of
    /// the pass it knows about: a pass started and stopped before it runs again would have its
    /// notes written at the old pass's position. So no pass that records MIDI starts while this
    /// is true.
    pub fn pass_owed(&self) -> bool {
        self.captures_done.load(Ordering::Acquire) < self.passes.load(Ordering::Acquire)
    }

    /// The audio engine that owed the passes ended so far is gone (another one takes the feed):
    /// nothing is owed any more, and a pass it never heard of does not begin in the next one.
    pub fn forgive_passes(&self) {
        self.begin_pending.store(false, Ordering::Release);
        self.pass_end.store(i64::MAX, Ordering::Release);
        self.captures_done.fetch_max(self.passes.load(Ordering::Acquire), Ordering::AcqRel);
    }

    /// UI thread: how many recorded events were dropped since the last call (the UI did not
    /// collect them in time). The take is incomplete when this is not zero.
    pub fn take_recorded_lost(&self) -> u32 {
        self.recorded_lost.swap(0, Ordering::Relaxed)
    }

    /// Audio thread: an event played outside a record pass while the transport runs, for
    /// Retrospective Record, at `at`, the timeline position the player was hearing when it arrived;
    /// after `wraps` marks of the loop going round ([`RetroMidi::WRAP`], at `wrap_at`), for the
    /// rounds between the last event kept and this one. False when they do not fit: the event is
    /// counted as lost and no mark is written (the rounds stay owed to the next event).
    pub(crate) fn retro(&self, at: Samples, e: &LiveMidi, wraps: u8, wrap_at: Samples) -> bool {
        if self.retro_played.room() <= usize::from(wraps) + RETRO_MARKS {
            self.retro_lost.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let wrap = pack(&LiveMidi { offset: 0, port: 0, status: RetroMidi::WRAP, data1: 0, data2: 0, echo: false });
        for _ in 0..wraps {
            self.retro_played.push(wrap_at, wrap);
        }
        self.retro_played.push(at, pack(e))
    }

    /// Audio thread: a mark for Retrospective Record ([`RetroMidi::PLAY`] or
    /// [`RetroMidi::STOP`]) at `at`. It may use
    /// the room events leave free.
    pub(crate) fn retro_mark(&self, at: i64, status: u8) {
        if !self.retro_played.push(at, pack(&LiveMidi { offset: 0, port: 0, status, data1: 0, data2: 0, echo: false })) {
            self.retro_lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// UI thread: move what was played outside record passes since the last call to the end of
    /// `out`, oldest first, with the marks among it ([`RetroMidi`]); and how many events did not
    /// fit the queue meanwhile.
    pub fn take_retro(&self, out: &mut Vec<RetroMidi>) -> u32 {
        while let Some((at, e)) = self.retro_played.pop() {
            let e = unpack(e);
            out.push(RetroMidi { at, port: e.port, status: e.status, data1: e.data1, data2: e.data2, echo: e.echo });
        }
        self.retro_lost.swap(0, Ordering::Relaxed)
    }

    /// UI thread: move the recorded events so far to the end of `out`. SysEx messages are left
    /// out ([`Self::take_recorded_sysex`] keeps them).
    pub fn take_recorded(&self, out: &mut Vec<RecordedMidi>) {
        self.take_recorded_into(out, None);
    }

    /// UI thread: [`Self::take_recorded`], with the SysEx messages: their bytes go to the end of
    /// `sysex`, and each [`RecordedMidi::SYSEX`] entry names its place there. A message that
    /// would take the pass past [`MAX_SYSEX_BYTES`] or [`MAX_SYSEX_MESSAGES`] is dropped and
    /// counted.
    pub fn take_recorded_sysex(&self, out: &mut Vec<RecordedMidi>, sysex: &mut RecordedSysex) {
        self.take_recorded_into(out, Some(sysex));
    }

    fn take_recorded_into(&self, out: &mut Vec<RecordedMidi>, mut sysex: Option<&mut RecordedSysex>) {
        while let Some((at, arrived, e)) = self.recorded.pop_with() {
            let mut e = unpack(e);
            if e.status == RecordedMidi::SYSEX {
                // One hold of the store: a message the take keeps moves from what is held to what
                // was collected without the budget looking free in between.
                let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
                // None: from a pass that was let go, not this one's to keep or count.
                let Some(msg) = st.take(u16::from_le_bytes([e.data1, e.data2])) else {
                    continue;
                };
                let Some(kept) = sysex.as_deref_mut() else { continue };
                let place = u16::try_from(kept.messages.len()).ok();
                match (msg, place) {
                    (msg, Some(place)) if kept.bytes.saturating_add(msg.len()) <= MAX_SYSEX_BYTES => {
                        kept.bytes += msg.len();
                        st.collected = st.collected.saturating_add(msg.len());
                        drop(st);
                        kept.messages.push(msg);
                        [e.data1, e.data2] = place.to_le_bytes();
                    }
                    _ => {
                        st.dropped = st.dropped.saturating_add(1);
                        continue;
                    }
                }
            }
            out.push(RecordedMidi { at, port: e.port, status: e.status, data1: e.data1, data2: e.data2, arrived, echo: e.echo });
        }
    }

    /// UI thread: how many SysEx messages of the record pass were dropped since the last call
    /// (see the module text). The take is incomplete when this is not zero.
    pub fn take_sysex_dropped(&self) -> u32 {
        let unrecorded = self.sysex_unrecorded.swap(0, Ordering::Relaxed);
        std::mem::take(&mut self.sysex.lock().unwrap_or_else(PoisonError::into_inner).dropped).saturating_add(unrecorded)
    }
}

/// An input port as the Setup dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPort {
    pub name: String,
    /// Not switched off by the user.
    pub enabled: bool,
    /// Connected and delivering events.
    pub open: bool,
}

/// The port the MIDI Keyboard window plays through ([`MidiFeed::receive`]), and the device a
/// track that listens to the window keeps in its input route (`MIDI:<channel>:<this>`). It is an
/// id, not a name to show: the app shows the window's localized name for it. No device port goes
/// by it (a port the system calls that is listed as "soundcraft:midi-keyboard (2)"), so a
/// device called "MIDI Keyboard" stays a source of its own.
pub const KEYBOARD_PORT: &str = "soundcraft:midi-keyboard";

/// `name`, unless it is [`KEYBOARD_PORT`]: a device port that would go by it is called
/// "<name> (2)" instead.
fn device_port_name(name: &str) -> String {
    if name == KEYBOARD_PORT { format!("{name} (2)") } else { name.to_string() }
}

/// Devices that went away or came back since the UI last asked ([`MidiInputs::take_news`]), by
/// port name. A port the user switched off is not among them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortNews {
    /// Ports that were open and are no longer listed: the device was unplugged or closed.
    pub gone: Vec<String>,
    /// Ports in an earlier `gone` that are listed and open again.
    pub back: Vec<String>,
}

impl PortNews {
    pub fn is_empty(&self) -> bool {
        self.gone.is_empty() && self.back.is_empty()
    }

    /// A port went away: it is news as gone, not as back.
    fn gone(&mut self, name: &str) {
        self.back.retain(|b| b != name);
        if !self.gone.iter().any(|g| g == name) {
            self.gone.push(name.to_string());
        }
    }

    /// A port came back: it is news as back, not as gone.
    fn back(&mut self, name: &str) {
        self.gone.retain(|g| g != name);
        if !self.back.iter().any(|b| b == name) {
            self.back.push(name.to_string());
        }
    }
}

/// [`MidiInputs::error`] while the system's MIDI has not answered in time.
const NO_ANSWER: &str = "the system's MIDI service does not answer";

/// The MIDI input ports of this machine and the connections to the enabled ones.
pub struct MidiInputs {
    feed: Arc<MidiFeed>,
    /// Ports the user switched off, by name.
    disabled: Vec<String>,
    ports: Vec<MidiPort>,
    error: Option<String>,
    service: backend::Service,
    /// A given list of port names stands in for the system's (see [`MidiInputs::with_port_names`]).
    stand_in: Option<Vec<String>>,
    /// Why the stand-in system's MIDI cannot be opened (see [`MidiInputs::set_unavailable`]).
    stand_in_unavailable: Option<String>,
    /// Every connection is to be closed and opened again, and no scan has answered since.
    reconnecting: bool,
    /// The ports with a connection as of the last scan that answered, by name: also those switched off since, whose
    /// connections stand until the next one.
    live: Vec<String>,
    /// The ports of the last scan that answered, which the next one that answers is compared with
    /// for [`MidiInputs::take_news`]: a failed scan lists none, and must not hide a device that went
    /// away during it.
    followed: Vec<MidiPort>,
    /// Ports that went away while open and have not come back, by name.
    missing: Vec<String>,
    /// What changed since [`MidiInputs::take_news`] was last called.
    news: PortNews,
}

impl MidiInputs {
    /// Connects to every input port except the `disabled` ones.
    pub fn open(disabled: Vec<String>) -> MidiInputs {
        let mut m = MidiInputs {
            feed: Arc::new(MidiFeed::default()),
            disabled,
            ports: Vec::new(),
            error: None,
            service: backend::Service::default(),
            stand_in: None,
            stand_in_unavailable: None,
            followed: Vec::new(),
            reconnecting: false,
            live: Vec::new(),
            missing: Vec::new(),
            news: PortNews::default(),
        };
        m.rescan();
        m
    }

    /// Inputs that list `names` as their ports instead of asking the system, for tests and for
    /// running without MIDI hardware. No device is opened; an enabled port counts as open, and
    /// messages come in through the feed ([`MidiFeed::receive`]). Switches, rescans and the
    /// release of a port that goes away work as with real devices.
    pub fn with_port_names(disabled: Vec<String>, names: Vec<String>) -> MidiInputs {
        let mut m = MidiInputs {
            feed: Arc::new(MidiFeed::default()),
            disabled,
            ports: Vec::new(),
            error: None,
            service: backend::Service::default(),
            stand_in: Some(names),
            stand_in_unavailable: None,
            followed: Vec::new(),
            reconnecting: false,
            live: Vec::new(),
            missing: Vec::new(),
            news: PortNews::default(),
        };
        m.rescan();
        m
    }

    /// The devices of [`MidiInputs::with_port_names`] changed (one was plugged in or removed);
    /// the next [`MidiInputs::rescan`] sees it. Nothing happens on inputs that use the system's.
    pub fn set_port_names(&mut self, names: Vec<String>) {
        if let Some(n) = &mut self.stand_in {
            *n = names;
        }
    }

    /// The MIDI of [`MidiInputs::with_port_names`] cannot be opened, for `reason` (as when the
    /// system's MIDI service is not there), or can again with `None`; the next
    /// [`MidiInputs::rescan`] sees it. Nothing happens on inputs that use the system's.
    pub fn set_unavailable(&mut self, reason: Option<String>) {
        if self.stand_in.is_some() {
            self.stand_in_unavailable = reason;
        }
    }

    /// What the audio engine reads ([`crate::Player::set_midi`]).
    pub fn feed(&self) -> &Arc<MidiFeed> {
        &self.feed
    }

    /// The ports found by the last scan.
    pub fn ports(&self) -> &[MidiPort] {
        &self.ports
    }

    /// Why there is no MIDI input, when the system's MIDI could not be opened.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn disabled(&self) -> &[String] {
        &self.disabled
    }

    /// Switch a port on or off (it stays off across rescans and, through the prefs, launches).
    pub fn set_enabled(&mut self, name: &str, on: bool) {
        self.disabled.retain(|d| d != name);
        if !on {
            self.disabled.push(name.to_string());
            // A scan still under way may be about to connect it: with an index it can be shut off before that.
            // The next one is told that it is off, and the indices are few.
            if self.service.scanning() {
                self.feed.ports().assign(name);
            }
        }
        self.rescan();
    }

    /// Look for ports again: open the new ones, close the ones that went away or were switched
    /// off. True when the list changed.
    pub fn rescan(&mut self) -> bool {
        self.scan(false)
    }

    /// Stops listening to the ports switched off, and to all of them while `reconnecting`. The
    /// connections are closed by the next scan, which may have to wait for the system's MIDI.
    fn shut_off(&mut self) {
        // The ports past the last index share its bit, so one of those is heard (and reported open) until it is closed.
        // One without an index has never been connected: the indices are few, and not for devices that aren't there.
        let off = |name: &String| self.feed.ports().index(name).filter(|p| lost_bit(*p) < 63).map_or(0, midi_port_bit);
        let shut = if self.reconnecting { u64::MAX } else { self.disabled.iter().map(off).fold(0, |all, bit| all | bit) };
        self.feed.shut_off(shut);
        for p in &mut self.ports {
            p.enabled = !self.disabled.contains(&p.name);
            let port = self.feed.ports().index(&p.name).unwrap_or(u8::MAX);
            // Without an index of its own it can't be shut off: its connection delivers until the scan closes it, so
            // it stays open until then. No loss is marked before that (it would cut the notes of every device, and
            // of this one if it is switched on again); the close marks it, as for any connection.
            let shared = lost_bit(port) == 63;
            // Switched on again before its connection was closed, it is heard as before.
            // The service may have begun closing it since the scan `live` is from.
            let closed = self.feed.closed.load(Ordering::Acquire) & midi_port_bit(port) != 0;
            p.open = (p.enabled || shared) && !self.reconnecting && !closed && self.live.contains(&p.name);
        }
    }

    /// [`MidiInputs::rescan`]; `afresh` closes every connection first.
    fn scan(&mut self, afresh: bool) -> bool {
        let before = self.ports.clone();
        self.reconnecting |= afresh;
        self.shut_off();
        if let Some(names) = &self.stand_in {
            // Give each port its index, as connecting to a device does. One switched off can be shut off only then, and
            // no missing connection keeps it silent as it does a device.
            for name in names {
                self.feed.ports().assign(name);
            }
            self.shut_off();
        }
        let found = match (&self.stand_in, &self.stand_in_unavailable) {
            (Some(_), Some(reason)) => Err(unavailable(reason)),
            (Some(names), None) => Ok(names
                .iter()
                .map(|name| {
                    let name = device_port_name(name);
                    let enabled = !self.disabled.contains(&name);
                    // Give the port its index, as connecting to a device does.
                    self.feed.ports().assign(&name);
                    MidiPort { name, enabled, open: enabled }
                })
                .collect()),
            (None, _) => match self.service.ask(&self.disabled, afresh, &self.feed) {
                Some(found) => found,
                // Nothing else is known to have changed: the ports stay as they were.
                None => {
                    if self.service.overdue() && self.error.as_deref() != Some(NO_ANSWER) {
                        log::warn!("MIDI input: {NO_ANSWER}");
                        self.error = Some(NO_ANSWER.to_string());
                    }
                    self.feed.set_connected(self.ports.iter().filter(|p| p.open).count());
                    return before != self.ports;
                }
            },
        };
        self.ports.clear();
        if std::mem::take(&mut self.reconnecting) {
            self.shut_off();
        }
        self.take_scan(before, found)
    }

    /// Take in what a scan `found` (the ports, or why the system's MIDI could not be read), after
    /// one that found `before`. True when the list changed.
    fn take_scan(&mut self, before: Vec<MidiPort>, found: Result<Vec<MidiPort>, String>) -> bool {
        match found {
            Ok(ports) => {
                self.ports = ports;
                self.live = self.ports.iter().filter(|p| p.open).map(|p| p.name.clone()).collect();
                self.error = None;
                let followed = std::mem::replace(&mut self.followed, self.ports.clone());
                self.follow_devices(&followed);
            }
            Err(e) => {
                if self.error.as_deref() != Some(e.as_str()) {
                    log::warn!("MIDI input: {e}");
                }
                self.error = Some(e);
                self.live.clear();
            }
        }
        // A port that is no longer open sends no releases: let go of what it holds.
        for gone in closed_ports(&before, &self.ports) {
            self.feed.port_lost(self.feed.ports().assign(gone));
        }
        self.feed.set_connected(self.ports.iter().filter(|p| p.open).count());
        before != self.ports
    }

    /// The devices that went away or came back since the last call (for the status line), and
    /// none of them again until something else changes.
    pub fn take_news(&mut self) -> PortNews {
        std::mem::take(&mut self.news)
    }

    /// Note which ports went away since the scan that answered with `before`, and which of the ports that
    /// went away earlier are back. A port that is still listed did not go away, whether or not it
    /// is open: switched off by the user, or failing to open (that is said where it fails).
    fn follow_devices(&mut self, before: &[MidiPort]) {
        for b in before.iter().filter(|b| b.open) {
            if !self.ports.iter().any(|p| p.name == b.name) {
                log::warn!("MIDI input {}: disconnected", b.name);
                if !self.missing.contains(&b.name) {
                    self.missing.push(b.name.clone());
                }
                self.news.gone(&b.name);
            }
        }
        let ports = &self.ports;
        let mut back = Vec::new();
        self.missing.retain(|name| match ports.iter().find(|p| p.name == *name) {
            // Listed and open: back. Listed but switched off: the user's choice, nothing to say.
            Some(p) if p.open || !p.enabled => {
                if p.open {
                    back.push(name.clone());
                }
                false
            }
            // Not listed yet, or listed and not open yet (it may still fail): still missing.
            _ => true,
        });
        for name in back {
            log::info!("MIDI input {name}: connected again");
            self.news.back(&name);
        }
    }

    /// Close every connection and open them again (after a device was replugged in place).
    pub fn reconnect(&mut self) {
        self.scan(true);
    }
}

/// What a scan came to: the ports, or why the system's MIDI could not be read.
type Found = Result<Vec<MidiPort>, String>;

/// How long a scan may hold the calling thread (the UI thread). The first one may have to wait for
/// the system to start its MIDI server.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
const ANSWER_LIMIT: Duration = Duration::from_secs(1);

/// One scan for the service thread: the ports switched off, and whether to close every connection
/// first.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct Scan {
    disabled: Vec<String>,
    afresh: bool,
}

/// The thread that makes the calls to the system's MIDI, one scan at a time.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
struct Worker {
    /// `None` once the worker is to end.
    scans: Option<Sender<Scan>>,
    /// What each scan found and how long it took.
    answers: Receiver<(Found, Duration)>,
    limit: Duration,
    /// The scan that has not been answered yet, and when it was asked for.
    asked: Option<(Scan, Instant)>,
    /// Whether the last answer came within the limit. A slow system is not waited for: its answer
    /// is taken up by the next scan.
    prompt: bool,
    /// A scan that was to close every connection could not be asked for yet.
    afresh_owed: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl Worker {
    /// `make` runs on the new thread and gives what scans there.
    fn start<S: FnMut(Scan) -> Found>(limit: Duration, make: impl FnOnce() -> S + Send + 'static) -> Result<Worker, String> {
        let (scans, to_do) = channel::<Scan>();
        let (answer, answers) = channel();
        std::thread::Builder::new()
            .name("soundcraft-midi".to_string())
            .spawn(move || {
                let mut scan = make();
                for s in to_do {
                    let start = Instant::now();
                    let found = scan(s);
                    if answer.send((found, start.elapsed())).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("the MIDI thread failed: {e}"))?;
        Ok(Worker { scans: Some(scans), answers, limit, asked: None, prompt: true, afresh_owed: false })
    }

    /// Whether a scan has been waited for as long as one may take. One that was asked for a moment ago has not, also
    /// when the call did not wait for it.
    fn overdue(&self) -> bool {
        self.asked.as_ref().is_some_and(|(_, start)| start.elapsed() >= self.limit)
    }

    /// Ask for a scan. `None` when there is no answer yet; a later call has it.
    fn ask(&mut self, disabled: &[String], afresh: bool) -> Option<Found> {
        let ended = || Some(Err("the MIDI thread ended".to_string()));
        self.afresh_owed |= afresh;
        if let Some((asked, _)) = &self.asked {
            match self.answers.try_recv() {
                Ok((found, took)) => {
                    self.prompt = took <= self.limit;
                    let current = asked.disabled == disabled && !self.afresh_owed;
                    self.asked = None;
                    if current {
                        return Some(found);
                    }
                }
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return ended(),
            }
        }
        let scan = Scan { disabled: disabled.to_vec(), afresh: std::mem::take(&mut self.afresh_owed) };
        let start = Instant::now();
        if self.scans.as_ref().is_none_or(|s| s.send(scan.clone()).is_err()) {
            return ended();
        }
        let wait = if self.prompt { self.limit } else { Duration::ZERO };
        match self.answers.recv_timeout(wait) {
            Ok((found, _)) => Some(found),
            Err(RecvTimeoutError::Timeout) => {
                self.asked = Some((scan, start));
                None
            }
            Err(RecvTimeoutError::Disconnected) => ended(),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
impl Drop for Worker {
    /// The connections are closed when this returns, unless the system does not answer.
    fn drop(&mut self) {
        self.scans = None;
        if self.asked.is_none() {
            // No answer is due: this ends when the thread has.
            let _ = self.answers.recv_timeout(self.limit);
        }
    }
}

/// The names of the ports that were open in `before` and are not open in `after` (unplugged,
/// switched off, or failed).
fn closed_ports<'a>(before: &'a [MidiPort], after: &'a [MidiPort]) -> impl Iterator<Item = &'a str> {
    before.iter().filter(|b| b.open && !after.iter().any(|p| p.open && p.name == b.name)).map(|b| b.name.as_str())
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
/// A port name without the parts that change between sessions or say things twice. ALSA names
/// read `Client:Port name 28:0`: the address goes, and so does a client name the port repeats.
/// The MIDI output list names its ports the same way (`sync_output::ports`).
pub(crate) fn tidy_port_name(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some((head, tail)) = s.rsplit_once(' ')
        && let Some((client, port)) = tail.split_once(':')
        && !client.is_empty()
        && !port.is_empty()
        && client.bytes().chain(port.bytes()).all(|b| b.is_ascii_digit())
    {
        s = head.trim_end();
    }
    if let Some((client, port)) = s.split_once(':')
        && !client.trim().is_empty()
        && port.trim_start().starts_with(client.trim())
    {
        s = port.trim();
    }
    if s.is_empty() { "MIDI input".to_string() } else { s.to_string() }
}

/// The ALSA clients SoundCraft makes: one per input connection ([`backend`], with a port "in"
/// that takes input) and one per output connection (`sync_output::ports`, with a port of the
/// client's name that gives output).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) const INPUT_CLIENT: &str = "SoundCraft";
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) const OUTPUT_CLIENT: &str = "SoundCraft MIDI output";

/// Whether `raw`, as midir names an ALSA port (`client:port client_id:port_id`), is a port of a
/// client SoundCraft made ([`INPUT_CLIENT`], [`OUTPUT_CLIENT`]). The ALSA sequencer lists those
/// ports to every program, SoundCraft included: the port an input connection receives on would
/// be offered as an output, and the port an output connection sends from as an input, each a
/// MIDI loop straight back into SoundCraft. Neither list offers them. A CoreMIDI or WinMM name
/// has no sequencer address and is never one: those systems do not list a connection's own port.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn own_alsa_port(raw: &str) -> bool {
    let Some((head, tail)) = raw.trim().rsplit_once(' ') else { return false };
    let address = tail
        .split_once(':')
        .is_some_and(|(client, port)| !client.is_empty() && !port.is_empty() && client.bytes().chain(port.bytes()).all(|b| b.is_ascii_digit()));
    address && [INPUT_CLIENT, OUTPUT_CLIENT].iter().any(|c| head.strip_prefix(c).is_some_and(|rest| rest.starts_with(':')))
}

/// Whether a port the system lists is offered in SoundCraft's port lists: all of them but
/// SoundCraft's own ALSA ports ([`own_alsa_port`]).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn offered_port(raw: &str) -> bool {
    !(cfg!(target_os = "linux") && own_alsa_port(raw))
}

/// The names a list of ports goes by before repeated names get their number: each tidied
/// ([`tidy_port_name`]), and the ALSA loopback port plain "Midi Through" while it is the only
/// one, "Midi Through 0", "Midi Through 1" otherwise. The MIDI input and output lists both name
/// their ports this way, so one ALSA port that is in both has one name.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
pub(crate) fn port_base_names<'a>(raw: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let tidy: Vec<String> = raw.into_iter().map(tidy_port_name).collect();
    let through = tidy.iter().filter(|n| through_number(n).is_some()).count();
    tidy.into_iter()
        .map(|base| match through_number(&base) {
            Some(_) if through == 1 => "Midi Through".to_string(),
            Some(n) => format!("Midi Through {n}"),
            None => base,
        })
        .collect()
}

/// Close the connections in `open` (`(identity, name, connection)`) whose port is not in `listed`
/// (`(identity, system name)`) any more or was switched off, and tell `feed` that each of those
/// ports lost its input ([`MidiFeed::port_lost`]): the keys held through it have no release
/// coming. That is by connection, not by name: a port that went away and came back with another
/// identity keeps its name, and the list of open port names never shows it was gone.
///
/// Each connection is shut off and its port marked in one step ([`MidiFeed::close_port`]), then
/// dropped. Nothing its device thread delivers after that step gets into the queue, so no
/// note-on can follow the release, whether or not dropping the connection waits for that thread
/// (ALSA joins it, and on Windows closing waits for a message being passed on; CoreMIDI does not
/// promise to).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn retire<C>(open: &mut Vec<(String, String, Gate, C)>, listed: &[(String, String)], disabled: &[String], feed: &MidiFeed) {
    let (keep, gone): (Vec<_>, Vec<_>) =
        std::mem::take(open).into_iter().partition(|(id, name, ..)| listed.iter().any(|(l, _)| l == id) && !disabled.contains(name));
    *open = keep;
    for (_, name, gate, connection) in gone {
        feed.close_port(&gate, feed.ports().assign(&name));
        drop(connection);
    }
}

/// Whether no track may take what the port `name`, with the index `index`, sends: a control port
/// ([`is_control_port`]) past the ports the engine tells apart. Its events would carry no name, so
/// "all devices" could not leave it out, and no track can choose it: its connection passes
/// nothing on.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn unheard(name: &str, index: u8) -> bool {
    index == u8::MAX && is_control_port(name)
}

/// Before a scan opens a port that the scan before did not list (plugged in, or back after it
/// went away), on a system where such a port is heard only once the process has no input
/// connection left open (`sys::REOPEN_ALL_FOR_NEW`): close every connection, so that the ones
/// that stay are opened again with it. On Windows (WinMM under Windows MIDI Services) a port that was removed
/// and created again delivers nothing to a new connection while another port's connection,
/// opened before, stays open; closing them all and opening them again makes it heard (#1890).
/// A port that was listed before and failed to open is not new: nothing is closed for it, so a
/// port that cannot be opened does not make the others reopen at every scan.
///
/// `seen` holds the identities the last scan listed and [`settled`] kept; `wanted` says whether
/// a listed port is to be opened (switched on, and usable). The connections closed lose their input like any other
/// ([`MidiFeed::close_port`]): what they hold is released. Returns whether any was closed.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn close_all_for_new<C>(
    open: &mut Vec<(String, String, Gate, C)>,
    seen: &[String],
    listed: &[(String, String)],
    wanted: impl Fn(usize) -> bool,
    feed: &MidiFeed,
) -> bool {
    let new = listed.iter().enumerate().any(|(i, (id, _))| !seen.contains(id) && !open.iter().any(|(o, ..)| o == id) && wanted(i));
    if !new || open.is_empty() {
        return false;
    }
    for (_, name, gate, _) in open.iter() {
        feed.close_port(gate, feed.ports().assign(name));
    }
    // Every connection is shut off first, then all are dropped (closed): none is open when the
    // new port is opened.
    open.clear();
    true
}

/// The identities the next scan does not treat as new ([`close_all_for_new`]'s `seen`), after a
/// scan that listed `listed` and kept the connections in `open`. A port counts as seen once no
/// connection opened before it appeared is open any more: it was listed before (`seen`), it is
/// open, or nothing is open. A port that appears while switched off (or unusable) and while other
/// connections stay open is left out, so that switching it on later still closes those first; on
/// Windows its new connection would otherwise hear nothing (#1890).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn settled<C>(seen: &[String], listed: &[(String, String)], open: &[(String, String, Gate, C)]) -> Vec<String> {
    listed.iter().map(|(id, _)| id).filter(|id| open.is_empty() || seen.contains(id) || open.iter().any(|(o, ..)| o == *id)).cloned().collect()
}

/// Whether a connection still delivers: its callback asks under the feed's lock
/// ([`MidiFeed::receive_while_open`]), and [`MidiFeed::close_port`] says no.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
type Gate = Arc<AtomicBool>;

/// The number of an ALSA loopback port ("Midi Through Port-0").
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn through_number(name: &str) -> Option<&str> {
    name.strip_prefix("Midi Through Port-").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The names the ports go by, kept per port. `found` lists the ports that are there now, each
/// with what tells it apart from the others (`identity`: the system's id for the port) and the
/// name the system gives it. A port keeps the name it got for as long as it is there, whatever
/// happens to the others: with two keyboards called "Keys", unplugging the first leaves the
/// second as "Keys (2)", connected, and the tracks that listen to it still do.
///
/// A new port gets its tidy name ([`port_base_names`]), made unique among the names in use: a
/// second "Keys" becomes "Keys (2)", and one that would go by [`KEYBOARD_PORT`] gets a number too.
/// `known` holds `(identity, name)` and loses the ports that went away.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn assign_names(known: &mut Vec<(String, String)>, found: &[(String, String)]) -> Vec<String> {
    known.retain(|(identity, _)| found.iter().any(|(f, _)| f == identity));
    let bases = port_base_names(found.iter().map(|(_, raw)| raw.as_str()));
    for ((identity, _), base) in found.iter().zip(bases) {
        if known.iter().any(|(k, _)| k == identity) {
            continue;
        }
        let mut name = base.clone();
        let mut n = 2;
        while name == KEYBOARD_PORT || known.iter().any(|(_, used)| *used == name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        known.push((identity.clone(), name));
    }
    found.iter().map(|(identity, _)| known.iter().find(|(k, _)| k == identity).map(|(_, name)| name.clone()).unwrap_or_default()).collect()
}

/// The ports that are there but could not be opened: `(identity, error, attempts)`. Every scan tries them again, which
/// is every two seconds, and the log gets a line only when that is news (#1837).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Default)]
struct FailedPorts(Vec<(String, String, u32)>);

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
impl FailedPorts {
    /// Forgets the ports that went away: one that comes back and fails again is news.
    fn keep_listed(&mut self, found: &[(String, String)]) {
        self.0.retain(|(identity, ..)| found.iter().any(|(f, _)| f == identity));
    }

    /// Counts a failed attempt. Whether to log it: the port's first, or the first with this error.
    fn failed(&mut self, identity: &str, error: &str) -> bool {
        let Some((_, last, attempts)) = self.0.iter_mut().find(|(i, ..)| i == identity) else {
            self.0.push((identity.to_owned(), error.to_owned(), 1));
            return true;
        };
        *attempts = attempts.saturating_add(1);
        let changed = last != error;
        if changed {
            *last = error.to_owned();
        }
        changed
    }

    /// The port is open: how many attempts failed before.
    fn opened(&mut self, identity: &str) -> u32 {
        self.0.iter().position(|(i, ..)| i == identity).map_or(0, |at| self.0.swap_remove(at).2)
    }
}

/// The names a first scan gives the ports with these system names, in order.
#[cfg(test)]
pub(crate) fn unique_names(raw: impl IntoIterator<Item = String>) -> Vec<String> {
    let found: Vec<(String, String)> = raw.into_iter().enumerate().map(|(i, r)| (i.to_string(), r)).collect();
    assign_names(&mut Vec::new(), &found)
}
/// Why there is no MIDI input when the system's MIDI cannot be opened; `reason` is the system's.
fn unavailable(reason: impl std::fmt::Display) -> String {
    format!("MIDI is not available: {reason}")
}

/// The messages in what CoreMIDI delivered at once, each as [`MidiFeed::receive`] takes it: a SysEx message or the piece of
/// one that is there, up to its `F7` or the next status byte, and every other message by itself. Real-time bytes (clock,
/// active sensing) between messages are left out.
#[cfg(any(test, target_os = "macos"))]
fn messages(packet: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = packet;
    std::iter::from_fn(move || {
        rest = &rest[rest.iter().take_while(|b| **b >= 0xF8).count()..];
        let first = *rest.first()?;
        let data = |most: usize| 1 + rest.iter().skip(1).take(most).take_while(|b| **b < 0x80).count();
        let len = match first {
            SYSEX_END => 1,
            0..=0x7F | RecordedMidi::SYSEX => {
                let more = rest.iter().skip(1).take_while(|b| !(0x80..0xF8).contains(*b)).count();
                1 + more + usize::from(rest.get(1 + more) == Some(&SYSEX_END))
            }
            0xC0..=0xDF | 0xF1 | 0xF3 => data(1),
            0x80..=0xEF | 0xF2 => data(2),
            _ => 1,
        };
        let (message, after) = rest.split_at_checked(len)?;
        rest = after;
        Some(message)
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod backend {
    use super::{ANSWER_LIMIT, FailedPorts, Found, Gate, MidiFeed, MidiPort, Scan, Worker, assign_names};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// The system's MIDI, asked on a thread of its own from the first scan on.
    #[derive(Default)]
    pub(super) struct Service(pub(super) Option<Worker>);

    impl Service {
        /// Open the enabled ports that are not open yet, close the rest, and return the list;
        /// `None` when the system has not answered yet.
        pub(super) fn ask(&mut self, disabled: &[String], afresh: bool, feed: &Arc<MidiFeed>) -> Option<Found> {
            if self.0.is_none() {
                let feed = Arc::clone(feed);
                let started = Worker::start(ANSWER_LIMIT, move || {
                    let mut backend = Backend::default();
                    move |scan: Scan| {
                        if scan.afresh {
                            backend.close_all(&feed);
                            backend = Backend::default();
                        }
                        hear_of_changes();
                        backend.sync(&scan.disabled, &feed)
                    }
                });
                match started {
                    Ok(w) => self.0 = Some(w),
                    Err(e) => return Some(Err(e)),
                }
            }
            self.0.as_mut()?.ask(disabled, afresh)
        }

        /// Whether a scan has not been answered yet.
        pub(super) fn scanning(&self) -> bool {
            self.0.as_ref().is_some_and(|w| w.asked.is_some())
        }

        /// Whether one should have been by now.
        pub(super) fn overdue(&self) -> bool {
            self.0.as_ref().is_some_and(Worker::overdue)
        }
    }

    /// CoreMIDI tells a process of devices that come and go through the run loop of the thread
    /// that first used it, and lists the same ports for ever when that loop never runs. This runs
    /// what is waiting there.
    #[cfg(target_os = "macos")]
    fn hear_of_changes() {
        use objc2_core_foundation::{CFRunLoop, CFRunLoopRunResult, CFString};
        /// More than this waits for the next scan.
        const MOST: usize = 256;
        let mode = CFString::from_static_str("kCFRunLoopDefaultMode");
        for _ in 0..MOST {
            if CFRunLoop::run_in_mode(Some(&mode), 0.0, true) != CFRunLoopRunResult::HandledSource {
                break;
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn hear_of_changes() {}

    #[derive(Default)]
    struct Backend {
        /// Lists the ports; kept, so a rescan does not make a new client each time.
        scanner: Option<sys::Scanner>,
        /// The name each port that is there goes by: `(identity, name)`, see `assign_names`.
        names: Vec<(String, String)>,
        /// The open connections: `(identity, name, gate, connection)`.
        open: Vec<(String, String, Gate, sys::Connection)>,
        /// The enabled ports that are there and not open.
        failed: FailedPorts,
        /// The identities of the ports already reported as unusable until a restart.
        told: Vec<String>,
        /// The identities the last scan listed that the next one does not treat as new (`settled`).
        seen: Vec<String>,
    }

    impl Backend {
        /// Shut every connection off and mark its port as having lost its input, before the
        /// connections are dropped.
        fn close_all(&mut self, feed: &MidiFeed) {
            for (_, name, gate, _) in &self.open {
                feed.close_port(gate, feed.ports().assign(name));
            }
        }

        /// Open the enabled ports that are not open yet, close the rest, and return the list.
        fn sync(&mut self, disabled: &[String], feed: &Arc<MidiFeed>) -> Result<Vec<MidiPort>, String> {
            // midir panics on a few failures of the MIDI system (it unwraps them); those become
            // errors here.
            catch_unwind(AssertUnwindSafe(|| self.sync_inner(disabled, feed))).unwrap_or_else(|_| {
                self.scanner = None;
                Err("the system's MIDI service failed".to_string())
            })
        }

        fn sync_inner(&mut self, disabled: &[String], feed: &Arc<MidiFeed>) -> Result<Vec<MidiPort>, String> {
            let scanner = match self.scanner.take() {
                Some(s) => s,
                None => sys::Scanner::new()?,
            };
            // SoundCraft's own ALSA ports are left out ([`super::offered_port`]).
            let found: Vec<sys::Port> = scanner.ports().into_iter().filter(|p| super::offered_port(&p.raw)).collect();
            let listed: Vec<(String, String)> = found.iter().map(|p| (p.identity.clone(), p.raw.clone())).collect();
            let names = assign_names(&mut self.names, &listed);
            self.scanner = Some(scanner);
            // A connection belongs to its port, not to a name: it stays while that port is there
            // and switched on, and no other port takes it over.
            // One that goes says so, before anything is opened: a device replugged between two
            // scans comes back under the same name, and its old connection's releases never
            // come. What the new connection sends is stamped after this and is kept. Dropping
            // the old connection closes it before the port is opened again (on Windows that
            // matters: a new handle to a port hears nothing while an old one is open).
            super::retire(&mut self.open, &listed, disabled, feed);
            if sys::REOPEN_ALL_FOR_NEW {
                let wanted = |i: usize| names.get(i).is_some_and(|n| !disabled.contains(n)) && found.get(i).is_some_and(|p| !sys::is_stuck(p));
                if super::close_all_for_new(&mut self.open, &self.seen, &listed, wanted, feed) {
                    log::info!("MIDI input: a port was added; every input is opened again so that it is heard");
                }
            }
            self.seen = super::settled(&self.seen, &listed, &self.open);
            self.told.retain(|t| listed.iter().any(|(id, _)| id == t));
            self.failed.keep_listed(&listed);
            let mut out = Vec::with_capacity(names.len());
            for (name, port) in names.into_iter().zip(found.iter()) {
                let enabled = !disabled.contains(&name);
                let mut open = self.open.iter().any(|(i, ..)| *i == port.identity);
                if enabled && !open && sys::is_stuck(port) {
                    // Opening it again would look connected and deliver nothing.
                    if !self.told.contains(&port.identity) {
                        log::warn!("MIDI input {name}: restart SoundCraft to use it again (its previous connection could not be closed)");
                        self.told.push(port.identity.clone());
                    }
                } else if enabled && !open {
                    match connect(&name, port, feed) {
                        Ok((gate, c)) => {
                            match self.failed.opened(&port.identity) {
                                0 => log::info!("MIDI input: {name}"),
                                n => log::info!("MIDI input {name}: opened after {n} failed attempt(s)"),
                            }
                            self.open.push((port.identity.clone(), name.clone(), gate, c));
                            open = true;
                        }
                        Err(e) => {
                            if self.failed.failed(&port.identity, &e) {
                                log::warn!("MIDI input {name}: {e}");
                            }
                        }
                    }
                }
                out.push(MidiPort { name, enabled, open });
            }
            Ok(out)
        }
    }

    fn connect(name: &str, port: &sys::Port, feed: &Arc<MidiFeed>) -> Result<(Gate, sys::Connection), String> {
        let index = feed.ports().assign(name);
        feed.port_opening(index);
        let unheard = super::unheard(name, index);
        let feed = Arc::clone(feed);
        let gate: Gate = Arc::new(AtomicBool::new(true));
        let open = Arc::clone(&gate);
        let connection = sys::connect(port, move |bytes| {
            if !unheard {
                feed.receive_while_open(&open, index, bytes);
            }
        })?;
        Ok((gate, connection))
    }

    /// CoreMIDI through coremidi. midir joins a SysEx message itself, without a limit, and takes all that follows one that
    /// never ends for more of it, notes too. Here each packet goes to the feed as it comes in (#2255).
    #[cfg(target_os = "macos")]
    mod sys {
        use coremidi::{Client, InputPort, Source, Sources};

        const CLIENT: &str = crate::midi::INPUT_CLIENT;

        pub(super) struct Scanner(#[allow(dead_code)] Client);

        /// The port is closed before the client that made it.
        pub(super) struct Connection {
            _port: InputPort,
            _client: Client,
        }

        /// A port that comes back is heard by a connection opened next to the old ones.
        pub(super) const REOPEN_ALL_FOR_NEW: bool = false;

        /// A port the system lists, with what tells it apart from another with the same name: CoreMIDI's unique id for it,
        /// with its name.
        pub(super) struct Port {
            pub(super) identity: String,
            pub(super) raw: String,
            source: Source,
        }

        fn failed(what: &str, status: i32) -> String {
            format!("{what} (CoreMIDI error {status})")
        }

        impl Scanner {
            pub(super) fn new() -> Result<Scanner, String> {
                Client::new(CLIENT).map(Scanner).map_err(|e| crate::midi::unavailable(failed("no client", e)))
            }

            pub(super) fn ports(&self) -> Vec<Port> {
                Sources
                    .into_iter()
                    .map(|source| {
                        let raw = source.display_name().unwrap_or_default();
                        Port { identity: format!("{}\u{1f}{raw}", source.unique_id().unwrap_or(0)), raw, source }
                    })
                    .collect()
            }
        }

        pub(super) fn is_stuck(_port: &Port) -> bool {
            false
        }

        pub(super) fn connect(port: &Port, mut on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<Connection, String> {
            let client = Client::new(CLIENT).map_err(|e| failed("no client", e))?;
            let input = client
                .input_port("in", move |packets| {
                    for p in packets.iter() {
                        crate::midi::messages(p.data()).for_each(&mut on_message);
                    }
                })
                .map_err(|e| failed("no input port", e))?;
            input.connect_source(&port.source).map_err(|e| failed("the port can't be opened", e))?;
            Ok(Connection { _port: input, _client: client })
        }
    }

    /// The system's MIDI service through midir (ALSA sequencer).
    #[cfg(target_os = "linux")]
    mod sys {
        use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};

        const CLIENT: &str = crate::midi::INPUT_CLIENT;

        pub(super) struct Scanner(MidiInput);
        pub(super) type Connection = MidiInputConnection<()>;

        /// A port that comes back is heard by a connection opened next to the old ones.
        pub(super) const REOPEN_ALL_FOR_NEW: bool = false;

        /// A port the system lists, with what tells it apart from another with the same name:
        /// the system's id for it (an ALSA address), with its name.
        pub(super) struct Port {
            pub(super) identity: String,
            pub(super) raw: String,
            port: MidiInputPort,
        }

        impl Scanner {
            pub(super) fn new() -> Result<Scanner, String> {
                MidiInput::new(CLIENT).map(Scanner).map_err(crate::midi::unavailable)
            }

            pub(super) fn ports(&self) -> Vec<Port> {
                self.0
                    .ports()
                    .into_iter()
                    .map(|port| {
                        let raw = self.0.port_name(&port).unwrap_or_default();
                        Port { identity: format!("{}\u{1f}{raw}", port.id()), raw, port }
                    })
                    .collect()
            }
        }

        pub(super) fn is_stuck(_port: &Port) -> bool {
            false
        }

        pub(super) fn connect(port: &Port, mut on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<Connection, String> {
            let mut input = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
            // SysEx is recorded. Clock and active sensing are not used; do not wake up for them.
            input.ignore(Ignore::TimeAndActiveSense);
            input.connect(&port.port, "in", move |_, bytes, ()| on_message(bytes), ()).map_err(|e| e.to_string())
        }
    }

    /// WinMM through soundcraft-winmm-midi, which closes a connection for real or keeps what its
    /// callback uses (midir 0.11 does neither when the device went away; #1890).
    #[cfg(target_os = "windows")]
    mod sys {
        pub(super) struct Scanner;
        pub(super) type Connection = soundcraft_winmm_midi::Input;

        /// A port that was removed and created again is heard only by a connection opened while
        /// no other input of the process is open (#1890; see `close_all_for_new`).
        pub(super) const REOPEN_ALL_FOR_NEW: bool = true;

        /// A port the system lists, with what tells it apart from another with the same name:
        /// its device interface path (or, for a driver that gives none, its place among the ports
        /// of its name without one), with its name.
        pub(super) struct Port {
            pub(super) identity: String,
            pub(super) raw: String,
            port: soundcraft_winmm_midi::Port,
        }

        impl Scanner {
            pub(super) fn new() -> Result<Scanner, String> {
                Ok(Scanner)
            }

            pub(super) fn ports(&self) -> Vec<Port> {
                soundcraft_winmm_midi::ports()
                    .into_iter()
                    .map(|port| Port { identity: format!("{}\u{1f}{}", port.id, port.name), raw: port.name.clone(), port })
                    .collect()
            }
        }

        pub(super) fn is_stuck(port: &Port) -> bool {
            port.port.is_stuck()
        }

        pub(super) fn connect(port: &Port, on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<Connection, String> {
            // SysEx is recorded: its buffers are queued, and each piece the driver gives back goes
            // to the feed, which joins them. Clock and active sensing arrive and are dropped by
            // the feed.
            soundcraft_winmm_midi::Input::open(&port.port, true, Box::new(on_message))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod backend {
    use super::{Found, MidiFeed};
    use std::sync::Arc;

    #[derive(Default)]
    pub(super) struct Service;

    impl Service {
        pub(super) fn ask(&mut self, _disabled: &[String], _afresh: bool, _feed: &Arc<MidiFeed>) -> Option<Found> {
            Some(Err("MIDI devices are not supported on this system yet".to_string()))
        }

        pub(super) fn scanning(&self) -> bool {
            false
        }

        pub(super) fn overdue(&self) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A control port past the ports the engine tells apart would reach tracks on all devices.
    #[test]
    fn only_a_control_port_without_a_name_is_unheard() {
        let ports = MidiPorts::default();
        let (early, late) = ("Early Mackie/HUI", "Late Mackie/HUI");
        assert!(!unheard(early, ports.assign(early)), "with a name, each track decides");
        for i in 0..soundcraft_mix::MAX_MIDI_PORTS {
            ports.assign(&format!("port {i}"));
        }
        assert!(unheard(late, ports.assign(late)));
        assert!(!unheard("Late Keys", ports.assign("Late Keys")), "all devices still takes a keyboard");
        assert!(!unheard(early, ports.assign(early)), "a name is kept when the port is opened again");
    }

    /// A port that cannot be opened is tried with every scan, and logged when that is news (#1837).
    #[test]
    fn a_port_that_stays_unopenable_is_logged_once() {
        let listed = |ports: &[&str]| -> Vec<(String, String)> { ports.iter().map(|p| ((*p).to_owned(), String::new())).collect() };
        let (keys, pads) = ("1 Keys", "2 Pads");
        let mut ports = FailedPorts::default();
        let mut scan = |found: &[&str], failing: &[(&str, &str)]| -> Vec<String> {
            ports.keep_listed(&listed(found));
            failing.iter().filter(|(port, error)| ports.failed(port, error)).map(|(port, _)| (*port).to_owned()).collect()
        };
        assert_eq!(scan(&[keys, pads], &[(keys, "in use"), (pads, "in use")]), [keys, pads], "each port's first failure");
        for _ in 0..100 {
            assert!(scan(&[keys, pads], &[(keys, "in use"), (pads, "in use")]).is_empty(), "nothing changed");
        }
        assert_eq!(scan(&[keys, pads], &[(keys, "no driver"), (pads, "in use")]), [keys], "another error");
        assert!(scan(&[keys], &[(keys, "no driver")]).is_empty(), "the other port went away");
        assert_eq!(scan(&[keys, pads], &[(keys, "no driver"), (pads, "in use")]), [pads], "it came back");
        assert_eq!((ports.opened(keys), ports.opened(keys)), (104, 0), "the attempts that failed, once");
        assert!(ports.failed(keys, "no driver"), "a port that had opened fails again");
    }

    /// A MIDI system that hangs must not hold the caller (the UI thread), and what it says when it
    /// answers after all is taken up, with the switches as they are by then.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_midi_system_that_hangs_does_not_hold_the_caller() {
        let (let_go, held) = channel::<()>();
        let worker = Worker::start(Duration::from_millis(20), move || {
            move |scan: Scan| {
                // Hangs until the test lets go; answers at once after that.
                let _ = held.recv();
                let port = |name: &str| {
                    let enabled = !scan.disabled.iter().any(|d| d == name);
                    MidiPort { name: name.to_string(), enabled, open: enabled }
                };
                Ok(vec![port("Keys"), port("Pad")])
            }
        });
        let mut m = MidiInputs::with_port_names(Vec::new(), Vec::new());
        m.stand_in = None;
        m.service = backend::Service(Some(worker.unwrap()));
        // Each of these would never return if it waited for the answer.
        assert!(!m.rescan());
        m.set_enabled("Pad", false);
        m.reconnect();
        assert_eq!((m.ports().len(), m.error()), (0, Some(NO_ANSWER)));
        drop(let_go);
        let start = Instant::now();
        while m.ports().is_empty() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
            m.rescan();
        }
        let open: Vec<_> = m.ports().iter().map(|p| (p.name.as_str(), p.open)).collect();
        assert_eq!((open, m.error()), (vec![("Keys", true), ("Pad", false)], None));
    }

    /// A port that is switched off, or reconnected, is not heard from then on, also while the system's
    /// MIDI doesn't answer and its old connection is still there.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_port_is_shut_off_before_the_midi_system_answers() {
        let (let_go, held) = channel::<()>();
        let worker = Worker::start(Duration::from_millis(20), move || {
            move |scan: Scan| {
                let _ = held.recv();
                let enabled = scan.disabled.is_empty();
                Ok(vec![MidiPort { name: "Keys".to_string(), enabled, open: enabled }])
            }
        });
        let mut m = MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]);
        m.stand_in = None;
        m.service = backend::Service(Some(worker.unwrap()));
        let feed = Arc::clone(m.feed());
        let keys = feed.ports().assign("Keys");
        // The connection, which nobody closes here.
        let open = AtomicBool::new(true);
        let heard = || {
            let before = feed.activity().0;
            feed.receive_while_open(&open, keys, &[0x90, 60, 100]);
            feed.activity().0 != before
        };
        assert!(heard());
        feed.take_lost();
        m.set_enabled("Keys", false);
        assert_eq!(m.error(), Some(NO_ANSWER));
        assert!(!heard(), "switched off");
        assert_ne!(feed.take_lost() & midi_port_bit(keys), 0, "what it held is let go of");
        assert_eq!(m.ports().iter().map(|p| (p.enabled, p.open)).collect::<Vec<_>>(), [(false, false)]);
        m.set_enabled("Keys", true);
        assert!(heard(), "on again");
        assert_eq!((m.ports()[0].open, feed.connected()), (true, 1), "and it counts as connected");
        feed.take_lost();
        m.set_enabled("Keys", false);
        assert_ne!(feed.take_lost() & midi_port_bit(keys), 0, "off once more, what it held since is let go of");
        m.set_enabled("Keys", true);
        feed.take_lost();
        m.reconnect();
        assert_ne!(feed.take_lost() & midi_port_bit(keys), 0, "and so it is when the ports are opened again");
        assert!(!heard(), "the old connection is not heard while the ports are opened again");
        drop(let_go);
        let start = Instant::now();
        while m.error().is_some() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
            m.rescan();
        }
        assert!(heard(), "{:?}", m.error());
    }

    /// A port without a device behind it is silent from the start when it starts switched off.
    #[test]
    fn a_stand_in_port_that_starts_switched_off_is_not_heard() {
        let m = MidiInputs::with_port_names(vec!["Keys".to_string()], vec!["Keys".to_string(), "Pad".to_string()]);
        for (name, heard) in [("Keys", 0), ("Pad", 1)] {
            m.feed().receive(m.feed().ports().index(name).unwrap(), &[0x90, 60, 100]);
            assert_eq!(m.feed().activity().0, heard, "{name}");
        }
    }

    /// A port nothing came from holds nothing: shutting it off is no loss, which a take would report as a gap.
    #[test]
    fn shutting_off_a_port_that_was_never_heard_is_no_loss() {
        let mut m = MidiInputs::with_port_names(vec!["Keys".to_string()], vec!["Keys".to_string(), "Pad".to_string()]);
        assert_eq!(m.feed().take_lost(), 0, "off from the start");
        m.reconnect();
        assert_eq!(m.feed().take_lost(), 0, "all shut off to be opened again");
        let pad = m.feed().ports().index("Pad").unwrap();
        m.feed().receive(pad, &[0x90, 60, 100]);
        m.feed().close_port(&AtomicBool::new(true), pad);
        m.feed().take_lost();
        m.reconnect();
        assert_eq!(m.feed().take_lost(), 0, "what it held was let go of when its connection closed");
    }

    /// Devices switched off long ago and not here now take no index from the ones that are.
    #[test]
    fn devices_that_are_not_here_take_no_port_index() {
        let gone = (0..soundcraft_mix::MAX_MIDI_PORTS).map(|n| format!("Gone {n}")).collect();
        let mut m = MidiInputs::with_port_names(gone, vec!["Keys".to_string()]);
        let keys = m.feed().ports().index("Keys").unwrap();
        // A port without a device behind it is switched off like any other.
        m.set_enabled("Keys", false);
        let before = m.feed().activity().0;
        m.feed().receive(keys, &[0x90, 60, 100]);
        assert_eq!(m.feed().activity().0, before);
        for n in 0..soundcraft_mix::MAX_MIDI_PORTS {
            m.set_enabled(&format!("Never here {n}"), false);
        }
        m.set_port_names(vec!["Keys".to_string(), "Pad".to_string()]);
        m.rescan();
        assert!(m.feed().ports().index("Pad").is_some(), "nor do those switched off while they are not here");
    }

    /// After a slow scan the next ones are not waited for. One that has only just been asked for is no news; one that
    /// goes unanswered is.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_scan_that_was_not_waited_for_is_not_reported_as_unanswered() {
        let limit = Duration::from_millis(200);
        let (answer, held) = channel::<()>();
        let (begin, began) = channel();
        let worker = Worker::start(limit, move || {
            move |_: Scan| {
                let _ = begin.send(());
                let _ = held.recv();
                Ok(vec![MidiPort { name: "Keys".to_string(), enabled: true, open: true }])
            }
        });
        let mut m = MidiInputs::with_port_names(Vec::new(), Vec::new());
        m.stand_in = None;
        m.service = backend::Service(Some(worker.unwrap()));
        m.rescan();
        assert_eq!(m.error(), Some(NO_ANSWER));
        // The thread measures from when it took the scan up, which may be later than this one asked.
        began.recv().unwrap();
        std::thread::sleep(limit);
        answer.send(()).unwrap();
        let start = Instant::now();
        while m.ports().is_empty() && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
            m.rescan();
        }
        assert_eq!((m.ports().len(), m.error()), (1, None));
        m.rescan();
        assert_eq!((m.ports().len(), m.error()), (1, None), "asked for just now");
        std::thread::sleep(limit);
        m.rescan();
        assert_eq!(m.error(), Some(NO_ANSWER), "and not answered since");
    }

    /// A port is heard from the moment it is connected, which may be long before the scan that connects it answers.
    /// Switched off in between, it lets go of what it holds.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_port_connected_by_an_unanswered_scan_lets_go_when_it_is_switched_off() {
        let (_let_go, held) = channel::<()>();
        let worker = Worker::start(Duration::from_millis(20), move || {
            move |_: Scan| {
                let _ = held.recv();
                Ok(Vec::new())
            }
        });
        let mut m = MidiInputs::with_port_names(vec!["Keys".to_string()], vec!["Keys".to_string()]);
        m.stand_in = None;
        m.service = backend::Service(Some(worker.unwrap()));
        let feed = Arc::clone(m.feed());
        m.set_enabled("Keys", true);
        let keys = feed.ports().assign("Keys");
        feed.receive_while_open(&AtomicBool::new(true), keys, &[0x90, 60, 100]);
        assert_eq!(feed.activity().0, 1);
        feed.take_lost();
        m.set_enabled("Keys", false);
        assert_ne!(feed.take_lost() & midi_port_bit(keys), 0);
        m.rescan();
        assert_eq!(feed.take_lost(), 0, "once");
    }

    /// A port without an index of its own can't be shut off before its connection is closed: it stays open until then,
    /// and switching it off marks no loss, which would cut the notes of every device.
    #[test]
    fn a_port_without_an_index_is_open_and_no_loss_until_it_is_closed() {
        let mut m = MidiInputs::with_port_names(Vec::new(), Vec::new());
        for n in 0..soundcraft_mix::MAX_MIDI_PORTS {
            m.feed().ports().assign(&format!("Slot {n}"));
        }
        assert!(m.feed().ports().index("Late").is_none());
        m.ports = vec![MidiPort { name: "Late".to_string(), enabled: true, open: true }];
        m.live = vec!["Late".to_string()];
        m.feed().receive(u8::MAX, &[0x90, 60, 100]);
        m.feed().take_lost();
        m.disabled.push("Late".to_string());
        m.shut_off();
        assert_eq!(m.feed().take_lost(), 0, "nothing is lost until the connection is closed");
        assert!(!m.ports()[0].enabled && m.ports()[0].open, "it still delivers");
        m.feed().receive(u8::MAX, &[0x90, 61, 100]);
        assert_eq!(m.feed().activity().0, 2, "and is heard");
        m.disabled.clear();
        m.shut_off();
        assert_eq!(m.feed().take_lost(), 0);
        assert!(m.ports()[0].enabled && m.ports()[0].open);
    }

    /// Switched on again while its connection is being closed, a port doesn't count as open: that connection sends nothing
    /// more, and a new one has to wait for the next scan.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_port_whose_connection_is_being_closed_is_not_open() {
        let (_let_go, held) = channel::<()>();
        let worker = Worker::start(Duration::from_millis(20), move || {
            move |_: Scan| {
                let _ = held.recv();
                Ok(Vec::new())
            }
        });
        let mut m = MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]);
        m.stand_in = None;
        m.service = backend::Service(Some(worker.unwrap()));
        let feed = Arc::clone(m.feed());
        let connection = AtomicBool::new(true);
        m.set_enabled("Keys", false);
        // What the service does first, before the system lets go of the connection.
        feed.close_port(&connection, feed.ports().assign("Keys"));
        m.set_enabled("Keys", true);
        assert_eq!((m.ports()[0].enabled, m.ports()[0].open, feed.connected()), (true, false, 0));
    }

    #[test]
    fn port_names_lose_addresses_and_repeated_client_names() {
        for (raw, want) in [
            ("Launchkey MK3:Launchkey MK3 MIDI 1 28:0", "Launchkey MK3 MIDI 1"),
            ("Midi Through:Midi Through Port-0 14:0", "Midi Through Port-0"),
            ("VMPK Output:out 130:0", "VMPK Output:out"),
            ("IAC Driver Bus 1", "IAC Driver Bus 1"),
            ("Piano 2", "Piano 2"),
            ("  ", "MIDI input"),
        ] {
            assert_eq!(tidy_port_name(raw), want);
        }
        assert_eq!(unique_names(["Keys 20:0".to_string(), "Keys 24:0".into(), "Pad".into(), "Keys".into()]), ["Keys", "Keys (2)", "Pad", "Keys (3)"]);
        assert_eq!(unique_names(["Midi Through:Midi Through Port-0 14:0".to_string(), "Pad".into()]), ["Midi Through", "Pad"]);
        assert_eq!(
            unique_names(["Midi Through:Midi Through Port-0 14:0".to_string(), "Midi Through:Midi Through Port-1 14:1".into()]),
            ["Midi Through 0", "Midi Through 1"]
        );
    }

    /// No device port goes by the MIDI Keyboard window's id, whatever the system calls it; a
    /// device called "MIDI Keyboard" keeps that name.
    #[test]
    fn no_device_port_takes_the_midi_keyboard_window_id() {
        let raw = [KEYBOARD_PORT.to_string(), format!("soundcraft:{KEYBOARD_PORT}"), "MIDI Keyboard".into()];
        let named = unique_names(raw.clone());
        assert_eq!(named, [format!("{KEYBOARD_PORT} (2)"), format!("{KEYBOARD_PORT} (3)"), "MIDI Keyboard".to_string()]);
        let stand_in = MidiInputs::with_port_names(Vec::new(), raw[..1].to_vec());
        assert_eq!(stand_in.ports().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), [format!("{KEYBOARD_PORT} (2)")]);
        assert_ne!(stand_in.feed().ports().assign(KEYBOARD_PORT), stand_in.feed().ports().assign(&named[0]));
    }

    #[test]
    fn soundcrafts_own_alsa_ports_are_told_from_other_ports() {
        // midir names an ALSA port `client:port client_id:port_id`. Each input connection is a
        // client "SoundCraft" with a port "in" that takes input, so the output list shows it;
        // each output connection is a client "SoundCraft MIDI output" with a port of that name
        // that gives output, so the input list shows it.
        assert!(own_alsa_port("SoundCraft:in 128:0"));
        assert!(own_alsa_port("SoundCraft MIDI output:SoundCraft MIDI output 129:0"));
        // Other clients, a test device of ours included, are anyone's.
        for raw in [
            "Midi Through:Midi Through Port-0 14:0",
            "SoundCraft test device:soundcraft-test-1 130:0",
            "VMPK Output:out 130:0",
            "SoundCraftX:in 131:0",
        ] {
            assert!(!own_alsa_port(raw), "{raw}");
        }
        // CoreMIDI and WinMM names have no sequencer address: never taken for ours, so those
        // lists stay as they were, whatever a device calls itself.
        for raw in ["SoundCraft", "SoundCraft:in", "SoundCraft MIDI output", "MIDIOUT2 (SoundCraft)", "IAC Driver Bus 1", ""] {
            assert!(!own_alsa_port(raw), "{raw}");
        }
    }

    #[test]
    fn a_port_keeps_its_name_when_another_with_the_same_name_goes_away() {
        let port = |id: &str, raw: &str| (id.to_string(), raw.to_string());
        let mut known = Vec::new();
        // Two keyboards that call themselves the same, and a pad.
        let (a, b, pad) = (port("20:0", "Keys 20:0"), port("24:0", "Keys 24:0"), port("28:0", "Pad 28:0"));
        assert_eq!(assign_names(&mut known, &[a.clone(), b.clone(), pad.clone()]), ["Keys", "Keys (2)", "Pad"]);
        // The first is unplugged: the second is still "Keys (2)", so its connection and the
        // tracks that listen to it stay with it.
        assert_eq!(assign_names(&mut known, &[b.clone(), pad.clone()]), ["Keys (2)", "Pad"]);
        // Another "Keys" arrives (the first one again, at a new address): the free name is its.
        let c = port("32:0", "Keys 32:0");
        assert_eq!(assign_names(&mut known, &[b.clone(), pad.clone(), c.clone()]), ["Keys (2)", "Pad", "Keys"]);
        // The order the system lists them in does not matter.
        assert_eq!(assign_names(&mut known, &[c, pad, b]), ["Keys", "Pad", "Keys (2)"]);
        assert_eq!(known.len(), 3);
        assert!(assign_names(&mut known, &[]).is_empty() && known.is_empty(), "ports that went away are forgotten");
    }

    #[test]
    fn the_feed_passes_channel_messages_in_order_and_drops_the_rest() {
        let f = MidiFeed::default();
        assert_eq!(f.activity(), (0, None));
        f.receive(3, &[0x90, 60, 100]);
        f.receive(3, &[0xF8]);
        f.receive(3, &[]);
        f.receive(1, &[0xC5, 7]);
        f.receive(3, &[0x80, 60, 0xFF]);
        let got: Vec<LiveMidi> = std::iter::from_fn(|| f.next())
            .map(|(age, e)| {
                assert!(age >= 0);
                e
            })
            .collect();
        let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2, echo: false };
        assert_eq!(got, [ev(3, 0x90, 60, 100), ev(1, 0xC5, 7, 0), ev(3, 0x80, 60, 0x7F)]);
        assert_eq!(f.activity(), (3, Some(ev(3, 0x80, 60, 0x7F))));
    }

    #[test]
    fn a_long_sysex_is_stamped_with_when_it_began() {
        let f = MidiFeed::default();
        f.set_clock(1_000);
        f.begin_pass();
        // A dump arrives in pieces over 1.3 s (4 KiB over DIN); a note comes from another port
        // meanwhile.
        f.set_clock(2_000);
        f.receive(0, &[0xF0, 0x41, 0x10]);
        f.set_clock(700_000);
        f.receive(1, &[0x90, 60, 100]);
        f.receive(0, &[0x42, 0x12]);
        f.set_clock(1_302_000);
        f.receive(0, &[0x00, 0xF7]);
        let got: Vec<(i64, u8)> = std::iter::from_fn(|| f.next()).map(|(stamp, e)| (stamp, e.status)).collect();
        // The message where its `F0` came, not where its `F7` did; the note at its own time.
        assert_eq!(got, [(700_000, 0x90), (2_000, RecordedMidi::SYSEX)]);
    }

    #[test]
    fn sysex_counts_as_activity_piece_by_piece_kept_or_not() {
        let f = MidiFeed::default();
        let sysex = LiveMidi { offset: 0, port: 2, status: RecordedMidi::SYSEX, data1: 0, data2: 0, echo: false };
        // Outside a pass, a dump in pieces: each piece moves the readout.
        f.receive(2, &[0xF0, 0x41, 0x10]);
        assert_eq!(f.activity(), (1, Some(sysex)));
        f.receive(2, &[0x42, 0x12]);
        f.receive(2, &[0xF8]);
        assert_eq!(f.activity().0, 2, "a clock byte alone is not part of the dump");
        f.receive(2, &[0x00, 0xF7]);
        assert_eq!(f.activity().0, 3);
        f.receive(2, &[0x01]);
        assert_eq!(f.activity().0, 3, "after the `F7` a data byte is stray");
        // During a pass the same, and a note after it is shown as the last message.
        f.begin_pass();
        f.receive(2, &[0xF0, 0x43]);
        f.receive(2, &[0x10, 0xF7]);
        assert_eq!(f.activity(), (5, Some(sysex)));
        f.receive(2, &[0x90, 60, 100]);
        assert_eq!(f.activity().0, 6);
        // A message cut off by another status byte: what follows is not part of it.
        f.receive(2, &[0xF0, 0x43]);
        f.receive(2, &[0x90, 61, 100]);
        f.receive(2, &[0x10]);
        assert_eq!(f.activity().0, 8);
        // From a connection that was shut off: nothing.
        let open = AtomicBool::new(true);
        f.receive_while_open(&open, 2, &[0xF0, 0x01]);
        f.close_port(&open, 2);
        f.receive_while_open(&open, 2, &[0x02, 0xF7]);
        f.receive(2, &[0x02]);
        assert_eq!(f.activity().0, 9, "the close ends the message for the readout too");
    }

    /// What the audio thread would write into the take for everything queued now (all at
    /// position 0), and what the UI thread then collects.
    fn record_all(f: &MidiFeed) -> (Vec<RecordedMidi>, RecordedSysex) {
        while let Some((_, e)) = f.next() {
            f.record(0, 0, &e);
        }
        let (mut out, mut sysex) = (Vec::new(), RecordedSysex::default());
        f.take_recorded_sysex(&mut out, &mut sysex);
        (out, sysex)
    }

    #[test]
    fn sysex_is_kept_during_a_record_pass_and_put_together_from_its_pieces() {
        let f = MidiFeed::default();
        let xg_on = [0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
        f.receive(0, &xg_on);
        assert!(f.next().is_none(), "outside a pass SysEx is not kept");
        f.begin_pass();
        f.receive(0, &[0x90, 60, 100]);
        f.receive(0, &xg_on);
        // A long message comes in pieces (WinMM hands over 1 KiB at a time), with a clock byte
        // in the middle; a note from another port arrives meanwhile.
        f.receive(2, &[0xF0, 0x41, 0x10]);
        f.receive(1, &[0x90, 62, 100]);
        f.receive(2, &[0x42, 0xF8, 0x12]);
        f.receive(2, &[0x00, 0xF7, 0x90]);
        let (out, sysex) = record_all(&f);
        let got: Vec<(u8, u8, u8, u8)> = out.iter().map(|e| (e.port, e.status, e.data1, e.data2)).collect();
        assert_eq!(got, [(0, 0x90, 60, 100), (0, 0xF0, 0, 0), (1, 0x90, 62, 100), (2, 0xF0, 1, 0)]);
        assert_eq!(sysex.messages, [xg_on.to_vec(), vec![0xF0, 0x41, 0x10, 0x42, 0x12, 0x00, 0xF7]]);
        assert_eq!((f.take_sysex_dropped(), f.dropped(), f.take_lost()), (0, 0, 0));
        // The readout counts every delivery: the message before the pass (not kept), the two
        // notes, the whole message and the three pieces of the long one.
        assert_eq!(f.activity().0, 7);
        // The bytes left the feed with the take.
        assert!(f.sysex.lock().unwrap().whole.is_empty());
    }

    #[test]
    fn a_sysex_whose_last_piece_is_its_closing_byte_alone_is_whole() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.receive(0, &[0xF0, 0x01, 0x02]);
        f.receive(0, &[0xF7]);
        // WinMM hands a message over 1 KiB at a time: one of 1024·k + 1 bytes ends with `F7`
        // alone. Sizes either side of that too.
        for len in [1024, 1025, 2048, 2049, 4097] {
            let mut msg = vec![0x11; len];
            msg[0] = 0xF0;
            msg[len - 1] = 0xF7;
            for piece in msg.chunks(1024) {
                f.receive(1, piece);
            }
        }
        let (out, sysex) = record_all(&f);
        assert_eq!(out.len(), 6);
        assert_eq!(sysex.messages[0], [0xF0, 0x01, 0x02, 0xF7]);
        assert_eq!(sysex.messages[1..].iter().map(Vec::len).collect::<Vec<_>>(), [1024, 1025, 2048, 2049, 4097]);
        assert!(sysex.messages.iter().all(|m| m.first() == Some(&0xF0) && m.last() == Some(&0xF7)));
        assert_eq!(f.take_sysex_dropped(), 0);
        // A closing byte with nothing open is nothing.
        f.receive(0, &[0xF7]);
        assert!(f.next().is_none());
        assert_eq!(f.take_sysex_dropped(), 0);
    }

    #[test]
    fn real_time_bytes_inside_a_sysex_do_not_end_it_and_another_status_byte_does() {
        let f = MidiFeed::default();
        f.begin_pass();
        // Clock, start, stop, reset between the pieces, alone or leading a piece: left out.
        f.receive(0, &[0xF0, 0x01]);
        f.receive(0, &[0xF8]);
        f.receive(0, &[0xFA, 0x02]);
        f.receive(0, &[0xFC]);
        f.receive(0, &[0x03, 0xFE, 0xF7]);
        // A note on another port while one is open does not touch it.
        f.receive(1, &[0xF0, 0x05]);
        f.receive(2, &[0x90, 60, 100]);
        f.receive(1, &[0xF7]);
        let (out, sysex) = record_all(&f);
        assert_eq!(out.iter().map(|e| (e.port, e.status)).collect::<Vec<_>>(), [(0, 0xF0), (2, 0x90), (1, 0xF0)]);
        assert_eq!(sysex.messages, [vec![0xF0, 0x01, 0x02, 0x03, 0xF7], vec![0xF0, 0x05, 0xF7]]);
        assert_eq!(f.take_sysex_dropped(), 0);
        // A channel message on the port ends its message there (incomplete, counted) and is
        // itself played; so does a system common message. What follows is not a continuation.
        for status in [[0x90, 64, 100], [0xF2, 0, 0]] {
            f.receive(0, &[0xF0, 0x01]);
            f.receive(0, &status);
            f.receive(0, &[0x02, 0xF7]);
            assert_eq!(f.take_sysex_dropped(), 1, "{status:?}");
        }
        let (out, sysex) = record_all(&f);
        assert_eq!(out.iter().map(|e| e.status).collect::<Vec<_>>(), [0x90]);
        assert!(sysex.messages.is_empty());
    }

    #[test]
    fn sysex_that_is_broken_too_large_or_unfinished_is_dropped_and_counted() {
        let f = MidiFeed::default();
        f.begin_pass();
        // Begun again before it ended; a status byte inside it; a piece without its start.
        f.receive(0, &[0xF0, 0x43, 0x10]);
        f.receive(0, &[0xF0, 0x43, 0x10, 0x4C, 0xF7]);
        f.receive(1, &[0xF0, 0x01, 0x90, 0x02, 0xF7]);
        f.receive(3, &[0x01, 0x02, 0xF7]);
        assert_eq!(f.take_sysex_dropped(), 2);
        // More than a pass keeps.
        let mut big = vec![0x01; MAX_SYSEX_BYTES];
        big[0] = 0xF0;
        big.push(0xF7);
        f.receive(0, &big);
        assert_eq!(f.take_sysex_dropped(), 1);
        // One that fills the budget exactly fits; one byte more, in one piece or in two, does not,
        // and is not copied past the budget.
        let mut exact = vec![0x01; MAX_SYSEX_BYTES];
        exact[0] = 0xF0;
        exact[MAX_SYSEX_BYTES - 1] = 0xF7;
        let g = MidiFeed::default();
        g.begin_pass();
        g.receive(0, &exact);
        assert_eq!((g.take_sysex_dropped(), g.sysex.lock().unwrap().bytes), (0, MAX_SYSEX_BYTES));
        g.let_go_of_sysex();
        g.begin_pass();
        g.receive(0, &exact[..MAX_SYSEX_BYTES - 1]);
        g.receive(0, &[0x01, 0xF7]);
        assert_eq!((g.take_sysex_dropped(), g.sysex.lock().unwrap().bytes), (1, 0));
        // Left unfinished when the pass ends.
        f.receive(2, &[0xF0, 0x01]);
        f.end_pass();
        f.receive(2, &[0x02, 0xF7]);
        assert_eq!(f.take_sysex_dropped(), 1);
        let (out, sysex) = record_all(&f);
        assert_eq!(out.iter().map(|e| e.status).collect::<Vec<_>>(), [0xF0], "only the whole message is in the take");
        assert_eq!(sysex.messages, [vec![0xF0, 0x43, 0x10, 0x4C, 0xF7]]);
        assert_eq!(f.dropped(), 0, "none of it is a lost channel event");
    }

    #[test]
    fn unfinished_sysex_counts_against_the_budget_of_the_pass() {
        let f = MidiFeed::default();
        f.begin_pass();
        // Two ports each begin a message of 9 MiB: together they do not fit, the second goes.
        let mut nine = vec![0x01; 9 << 20];
        nine[0] = 0xF0;
        f.receive(0, &nine);
        f.receive(1, &nine);
        assert_eq!(f.take_sysex_dropped(), 1);
        assert_eq!(f.sysex.lock().unwrap().bytes, 9 << 20);
        // Its next piece is not a continuation of anything; a short message in between still fits.
        f.receive(1, &[0x01, 0xF7]);
        f.receive(2, &[0xF0, 0x02, 0xF7]);
        // The first message grows past the budget as its pieces come in: it goes too.
        f.receive(0, &vec![0x01; 7 << 20]);
        assert_eq!(f.take_sysex_dropped(), 1);
        assert_eq!(f.sysex.lock().unwrap().bytes, 3, "only the short message is held");
        // Unfinished messages that go free their bytes: cut off, and left open at the end.
        f.receive(0, &[0xF0, 0x01]);
        f.receive(0, &[0x90, 60, 100]);
        f.receive(1, &[0xF0, 0x01]);
        f.end_pass();
        assert_eq!(f.take_sysex_dropped(), 2);
        assert_eq!(f.sysex.lock().unwrap().bytes, 3);
        let (_, sysex) = record_all(&f);
        assert_eq!(sysex.messages, [vec![0xF0, 0x02, 0xF7]]);
        assert_eq!(f.sysex.lock().unwrap().bytes, 0);
    }

    #[test]
    fn a_later_sysex_is_never_taken_for_one_whose_placeholder_was_dropped() {
        let f = MidiFeed::default();
        f.begin_pass();
        let msg = |n: u32| vec![0xF0, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F, 0xF7];
        // The audio thread takes every placeholder and writes none down (the recorded queue was
        // full): the bytes stay stored until a later one is collected.
        for n in 0..MAX_SYSEX_MESSAGES {
            f.receive(0, &msg(n));
            assert!(f.next().is_some());
        }
        // The pass keeps no more than that many: the next one is dropped and counted.
        f.receive(0, &msg(MAX_SYSEX_MESSAGES));
        assert!(f.next().is_none());
        assert_eq!(f.take_sysex_dropped(), 1);
        // A new pass keeps messages again.
        f.begin_pass();
        f.receive(0, &msg(7));
        assert_eq!(record_all(&f).1.messages, [msg(7)]);
    }

    #[test]
    fn a_sysex_whose_placeholder_does_not_fit_the_queue_is_dropped_and_the_port_keeps_its_notes() {
        let f = MidiFeed::default();
        f.begin_pass();
        // The queue to the audio thread is full of the port's notes.
        for n in 0..1024 {
            f.receive(0, &[0x90, (n % 128) as u8, 100]);
        }
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        // The message is not kept and is counted; the port did not lose a channel event, so its
        // notes are not released.
        assert_eq!((f.take_sysex_dropped(), f.take_lost(), f.dropped()), (1, 0, 0), "no channel event was dropped");
        assert_eq!(f.sysex.lock().unwrap().bytes, 0);
        let (out, sysex) = record_all(&f);
        assert!(sysex.messages.is_empty());
        assert!(out.iter().all(|e| e.status == 0x90), "no loss marked");
        // The next one fits and is kept.
        f.receive(0, &[0xF0, 0x02, 0xF7]);
        assert_eq!(record_all(&f).1.messages, [vec![0xF0, 0x02, 0xF7]]);
    }

    #[test]
    fn a_placeholder_written_down_after_its_pass_was_let_go_takes_nothing_of_the_next_pass() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        let (_, stale) = f.next().unwrap();
        // The UI collects what was recorded and begins the next pass; only then does the audio
        // thread, held up, write the old placeholder down.
        f.take_recorded(&mut Vec::new());
        f.begin_pass();
        f.record(0, 0, &stale);
        f.receive(0, &[0xF0, 0x02, 0xF7]);
        let (out, sysex) = record_all(&f);
        assert_eq!(sysex.messages, [vec![0xF0, 0x02, 0xF7]]);
        assert_eq!(out.iter().filter(|e| e.status == RecordedMidi::SYSEX).count(), 1);
        assert_eq!(f.take_sysex_dropped(), 0, "the old message is not this pass's to count");
    }

    #[test]
    fn a_placeholder_of_an_ended_pass_takes_nothing_of_a_next_pass_that_is_full() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        let (_, stale) = f.next().unwrap();
        f.take_recorded(&mut Vec::new());
        f.begin_pass();
        f.record(0, 0, &stale);
        // The next pass keeps as many messages as it may before the take is collected; only the
        // last one's placeholder is written down.
        let msg = |n: u32| vec![0xF0, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F, 0xF7];
        for n in 0..MAX_SYSEX_MESSAGES {
            f.receive(0, &msg(n));
            let (_, e) = f.next().unwrap();
            if n + 1 == MAX_SYSEX_MESSAGES {
                f.record(5, 0, &e);
            }
        }
        let (out, sysex) = record_all(&f);
        assert_eq!(sysex.messages, [msg(MAX_SYSEX_MESSAGES - 1)]);
        // At the place of its own placeholder, not the old one's.
        assert_eq!(out.iter().map(|e| e.at).collect::<Vec<_>>(), [5]);
    }

    #[test]
    fn a_sysex_the_recorded_queue_cannot_take_is_counted_and_does_not_end_held_notes() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        let (_, placeholder) = f.next().unwrap();
        let note = LiveMidi { offset: 0, port: 0, status: 0x90, data1: 60, data2: 100, echo: false };
        for _ in 0..RECORDED {
            f.record(0, 0, &note);
        }
        f.record(0, 0, &placeholder);
        let (out, _) = record_all(&f);
        assert_eq!(out.len(), RECORDED);
        // The next entry is not preceded by a loss for all ports: no event was lost.
        f.record(1, 0, &LiveMidi { status: 0x80, data2: 0, ..note });
        let (out, _) = record_all(&f);
        assert_eq!(out.iter().map(|e| e.status).collect::<Vec<_>>(), [0x80]);
        assert_eq!((f.take_recorded_lost(), f.take_sysex_dropped()), (0, 1));
    }

    #[test]
    fn sysex_the_ui_has_collected_still_counts_against_the_budget_of_the_pass() {
        let f = MidiFeed::default();
        f.begin_pass();
        let mut nine = vec![0x01; 9 << 20];
        nine[0] = 0xF0;
        let whole = [&nine[..], &[0xF7]].concat();
        f.receive(0, &whole);
        let (_, sysex) = record_all(&f);
        assert_eq!(sysex.messages.len(), 1);
        // The take holds 9 MiB: a second message of 9 MiB does not fit beside it while it comes in.
        f.receive(0, &nine);
        assert_eq!(f.take_sysex_dropped(), 1);
        assert_eq!(f.sysex.lock().unwrap().bytes, 0);
        // A new pass has the whole budget again.
        f.begin_pass();
        f.receive(0, &nine);
        assert_eq!((f.take_sysex_dropped(), f.sysex.lock().unwrap().bytes), (0, 9 << 20));
    }

    #[test]
    fn a_sysex_piece_led_by_a_real_time_byte_counts_and_can_end_the_message() {
        let f = MidiFeed::default();
        f.receive(2, &[0xF0, 0x01]);
        f.receive(2, &[0xFA, 0x02, 0xF7]);
        assert_eq!(f.activity().0, 2);
        f.receive(2, &[0x03]);
        assert_eq!(f.activity().0, 2, "after the `F7` a data byte is stray");
        f.receive(2, &[0xF8]);
        assert_eq!(f.activity().0, 2, "real-time bytes alone are not a piece");
    }

    #[test]
    fn two_connections_without_a_port_index_of_their_own_keep_their_sysex_apart() {
        let f = MidiFeed::default();
        f.begin_pass();
        let (a, b) = (AtomicBool::new(true), AtomicBool::new(true));
        // Both share the index of the ports past the last one. The first begins a dump; the
        // second sends a whole one, a note, and is then closed: the first dump goes on.
        f.receive_while_open(&a, u8::MAX, &[0xF0, 0x01]);
        f.receive_while_open(&b, u8::MAX, &[0xF0, 0x02, 0xF7]);
        f.receive_while_open(&b, u8::MAX, &[0x90, 60, 100]);
        f.receive_while_open(&b, u8::MAX, &[0xF0, 0x03]);
        f.close_port(&b, u8::MAX);
        f.receive_while_open(&a, u8::MAX, &[0x04, 0xF7]);
        let (_, sysex) = record_all(&f);
        assert_eq!(sysex.messages, [vec![0xF0, 0x02, 0xF7], vec![0xF0, 0x01, 0x04, 0xF7]]);
        assert_eq!(f.take_sysex_dropped(), 1, "the one the closed connection left unfinished");
    }

    #[test]
    fn a_closed_connection_does_not_end_the_readout_of_the_next_ones_sysex() {
        let f = MidiFeed::default();
        let (old, new) = (AtomicBool::new(true), AtomicBool::new(true));
        f.close_port(&old, 2);
        f.receive_while_open(&new, 2, &[0xF0, 0x01]);
        // A late note of the old connection: discarded, and the dump still moves the readout.
        f.receive_while_open(&old, 2, &[0x90, 60, 100]);
        f.receive_while_open(&new, 2, &[0x02]);
        f.receive_while_open(&new, 2, &[0x03, 0xF7]);
        assert_eq!(f.activity().0, 3);
    }

    #[test]
    fn a_closed_connection_neither_ends_nor_adds_to_a_sysex_of_the_next_one() {
        let f = MidiFeed::default();
        f.begin_pass();
        let (old, new) = (AtomicBool::new(true), AtomicBool::new(true));
        // The old connection leaves a message unfinished and is closed: the message goes, counted,
        // and the next connection's data does not continue it.
        f.receive_while_open(&old, 0, &[0xF0, 0x01]);
        f.close_port(&old, 0);
        assert_eq!(f.take_sysex_dropped(), 1);
        f.receive_while_open(&new, 0, &[0x02, 0xF7]);
        // The new connection begins a message; late pieces of the old one, data or a status byte,
        // change nothing.
        f.receive_while_open(&new, 0, &[0xF0, 0x41]);
        f.receive_while_open(&old, 0, &[0x22]);
        f.receive_while_open(&old, 0, &[0x90, 60, 100]);
        f.receive_while_open(&old, 0, &[0xF0, 0x55, 0xF7]);
        f.receive_while_open(&new, 0, &[0x33, 0xF7]);
        let (out, sysex) = record_all(&f);
        assert_eq!(sysex.messages, [vec![0xF0, 0x41, 0x33, 0xF7]]);
        assert_eq!(out.iter().filter(|e| e.status == RecordedMidi::SYSEX).count(), 1);
        assert_eq!(f.take_sysex_dropped(), 0);
    }

    #[test]
    fn sysex_not_recorded_is_let_go_and_plain_collection_leaves_it_out() {
        let f = MidiFeed::default();
        f.begin_pass();
        // The first message is not recorded (the audio thread found it outside the pass).
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        f.receive(0, &[0xF0, 0x02, 0xF7]);
        let first = f.next().unwrap();
        assert_eq!(first.1.status, RecordedMidi::SYSEX);
        let (out, sysex) = record_all(&f);
        assert_eq!((out.len(), sysex.messages), (1, vec![vec![0xF0, 0x02, 0xF7]]));
        assert!(f.sysex.lock().unwrap().whole.is_empty(), "the one passed over went too");
        // Collected without the bytes: the entry is left out and the bytes go.
        f.receive(0, &[0xF0, 0x03, 0xF7]);
        while let Some((_, e)) = f.next() {
            f.record(0, 0, &e);
        }
        let mut plain = Vec::new();
        f.take_recorded(&mut plain);
        assert!(plain.is_empty() && f.sysex.lock().unwrap().whole.is_empty());
        // A new pass starts with an empty store.
        f.receive(0, &[0xF0, 0x04, 0xF7]);
        f.begin_pass();
        assert!(f.sysex.lock().unwrap().whole.is_empty());
    }

    #[test]
    fn sysex_is_not_kept_once_the_take_was_collected_also_without_the_end_of_the_pass() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.receive(0, &[0xF0, 0x01, 0xF7]);
        f.receive(0, &[0xF0, 0x02]);
        // A pass that records no MIDI is not ended on the feed (nothing to wait for): its take is
        // collected and that is all.
        f.let_go_of_sysex();
        let st = f.sysex.lock().unwrap();
        assert!(!st.wanted && st.whole.is_empty() && st.open.is_empty() && st.bytes == 0);
        drop(st);
        // Stopped: a whole message, and a broken one, are neither kept nor counted.
        f.receive(0, &[0xF0, 0x03, 0xF7]);
        f.receive(0, &[0xF0, 0x04]);
        f.receive(0, &[0x90, 60, 100]);
        assert!(f.sysex.lock().unwrap().whole.is_empty());
        assert_eq!(f.take_sysex_dropped(), 0);
        // The next pass keeps SysEx again, numbered on from the last message kept: a
        // placeholder still queued from before never names one of its messages.
        f.begin_pass();
        f.receive(0, &[0xF0, 0x05, 0xF7]);
        assert_eq!(f.sysex.lock().unwrap().whole.front().map(|(n, _)| *n), Some(1));
    }

    #[test]
    fn malformed_messages_from_a_device_are_dropped_or_masked() {
        let f = MidiFeed::default();
        // Too short for their kind, not a status byte, system messages, nothing at all.
        for bad in [&[0x90][..], &[0x90, 60], &[0xB0, 7], &[0xE0, 1], &[0xC0], &[0xD0], &[60, 100, 0], &[0x7F], &[0xFF, 0, 0], &[]] {
            f.receive(0, bad);
        }
        assert_eq!((f.activity().0, f.dropped(), f.take_lost()), (0, 0, 0), "none of them counts");
        // A SysEx message outside a pass is not kept, but the readout sees it arrive.
        f.receive(0, &[0xF0, 1, 2, 0xF7]);
        assert_eq!((f.activity().0, f.dropped(), f.take_lost()), (1, 0, 0));
        assert!(f.next().is_none());
        f.receive(0, &[0x7F]);
        assert_eq!(f.activity().0, 1, "a data byte after the message ended is stray");
        // Data bytes above 127 are masked, bytes past the message are ignored, and a short kind
        // keeps its one data byte.
        f.receive(0, &[0x9F, 0xFF, 0x80, 0x55, 0x66]);
        f.receive(0, &[0xC2, 0x85, 0x99]);
        f.receive(0, &[0xD0, 0x40]);
        let got: Vec<(u8, u8, u8)> = std::iter::from_fn(|| f.next()).map(|(_, e)| (e.status, e.data1, e.data2)).collect();
        assert_eq!(got, [(0x9F, 0x7F, 0x00), (0xC2, 0x05, 0x19), (0xD0, 0x40, 0x00)]);
    }

    #[test]
    fn a_device_that_goes_away_or_comes_back_is_news_and_a_switch_is_not() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_string()).collect::<Vec<_>>();
        let mut m = MidiInputs::with_port_names(Vec::new(), names(&["Keys", "Pad"]));
        assert!(m.take_news().is_empty(), "the devices found at the start are not news");
        // Pad is switched off: not gone.
        m.set_enabled("Pad", false);
        assert!(m.take_news().is_empty(), "a port the user switched off did not go away");
        // Keys is unplugged; Pad, switched off, goes away too.
        m.set_port_names(Vec::new());
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: names(&["Keys"]), back: Vec::new() });
        assert!(m.take_news().is_empty(), "said once");
        m.rescan();
        assert!(m.take_news().is_empty(), "still gone is not news");
        // Pad comes back switched off: nothing to say. Keys comes back: back.
        m.set_port_names(names(&["Pad", "Keys"]));
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: Vec::new(), back: names(&["Keys"]) });
        // Gone and back again between two looks: the last thing that happened is the news.
        m.set_port_names(names(&["Pad"]));
        m.rescan();
        m.set_port_names(names(&["Pad", "Keys"]));
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: Vec::new(), back: names(&["Keys"]) });
        m.set_port_names(names(&["Pad"]));
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: names(&["Keys"]), back: Vec::new() });
        // A new device that was never there before is not "back".
        m.set_port_names(names(&["Pad", "Drums"]));
        m.rescan();
        assert!(m.take_news().is_empty());
    }

    /// The system's MIDI fails to answer for a while (the list is then empty): a device that went
    /// away meanwhile is still news on the next scan that answers, and so is its return.
    #[test]
    fn a_device_that_goes_away_during_a_failed_scan_is_still_news() {
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_string()).collect::<Vec<_>>();
        let mut m = MidiInputs::with_port_names(Vec::new(), names(&["Keys", "Pad"]));
        let before = std::mem::take(&mut m.ports);
        m.take_scan(before, Err("the MIDI service failed".into()));
        assert!(m.ports().is_empty() && m.error().is_some(), "a failed scan lists nothing, as before");
        assert!(m.take_news().is_empty(), "a failed scan is not news about devices");
        m.set_port_names(names(&["Pad"]));
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: names(&["Keys"]), back: Vec::new() });
        m.set_port_names(names(&["Pad", "Keys"]));
        m.rescan();
        assert_eq!(m.take_news(), PortNews { gone: Vec::new(), back: names(&["Keys"]) });
    }

    #[test]
    fn ports_that_close_are_told_apart_from_ports_that_stay_or_were_never_open() {
        let port = |name: &str, enabled, open| MidiPort { name: name.to_string(), enabled, open };
        let before = [port("Keys", true, true), port("Pad", true, true), port("Off", false, false), port("Stays", true, true)];
        // Keys is unplugged, Pad is switched off, a new one arrives.
        let after = [port("Pad", false, false), port("Off", false, false), port("Stays", true, true), port("New", true, true)];
        assert_eq!(closed_ports(&before, &after).collect::<Vec<_>>(), ["Keys", "Pad"]);
        assert_eq!(closed_ports(&before, &[]).count(), 3, "the MIDI service failed: every open port is gone");
        assert_eq!(closed_ports(&[], &after).count(), 0);
    }

    #[test]
    fn a_packet_is_split_into_its_messages() {
        let split = |p: &'static [u8]| messages(p).collect::<Vec<_>>();
        assert_eq!(split(&[0x90, 60, 100]), [&[0x90, 60, 100][..]]);
        assert_eq!(split(&[0x90, 60, 100, 0xC1, 5, 0xE0, 0, 64]), [&[0x90, 60, 100][..], &[0xC1, 5], &[0xE0, 0, 64]]);
        assert_eq!(split(&[0xF0, 1, 2, 0xF7, 0x80, 60, 0]), [&[0xF0, 1, 2, 0xF7][..], &[0x80, 60, 0]]);
        // Pieces of a message, with clock in one of them, and one that a note cuts off.
        assert_eq!(split(&[0xF0, 1, 2]), [&[0xF0, 1, 2][..]]);
        assert_eq!(split(&[3, 0xF8, 4, 0xF7]), [&[3, 0xF8, 4, 0xF7][..]]);
        assert_eq!(split(&[0xF7]), [&[0xF7][..]]);
        assert_eq!(split(&[5, 6, 0x90, 60, 100]), [&[5, 6][..], &[0x90, 60, 100]]);
        // Clock alone, a note cut short and nothing at all.
        assert_eq!(split(&[0xF8, 0xFE, 0x90, 60]), [&[0x90, 60][..]]);
        assert_eq!(split(&[0x90, 0x80, 60, 0]), [&[0x90][..], &[0x80, 60, 0]]);
        assert!(split(&[]).is_empty());
        // Any bytes end, and none but real-time ones are left out.
        let mut x = 7u32;
        for len in 0..2_000 {
            let bytes: Vec<u8> = std::iter::repeat_with(|| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .take(len % 40)
            .collect();
            let kept = |b: &[u8]| b.iter().copied().filter(|b| *b < 0xF8).collect::<Vec<_>>();
            assert_eq!(kept(&messages(&bytes).collect::<Vec<_>>().concat()), kept(&bytes), "{bytes:02X?}");
        }
    }

    /// End to end with the system's MIDI service: a virtual device shows up in the port list, what
    /// it sends arrives, and when it goes away its port is closed and marked as having lost input.
    /// Skipped where there is no MIDI service (a CI machine without the ALSA sequencer).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_virtual_device_is_found_heard_and_followed_when_it_goes_away() {
        use midir::ext::VirtualOutput;
        use std::time::{Duration, Instant};
        let name = format!("soundcraft-test-{}", std::process::id());
        let device = midir::MidiOutput::new("SoundCraft test device").ok().and_then(|o| o.create_virtual(&name).ok());
        let Some(mut device) = device else {
            eprintln!("skipped: this machine has no MIDI service to make a virtual device with");
            return;
        };
        let until = |what: &mut dyn FnMut() -> bool| {
            let start = Instant::now();
            while !what() {
                if start.elapsed() > Duration::from_secs(5) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        };
        let mut inputs = MidiInputs::open(Vec::new());
        assert_eq!(inputs.error(), None);
        let found = |inputs: &MidiInputs| inputs.ports().iter().find(|p| p.name.contains(&name)).cloned();
        assert!(until(&mut || inputs.rescan() || found(&inputs).is_some()), "the device is listed");
        let port = found(&inputs).unwrap();
        assert!(port.enabled && port.open, "{port:?}");
        // Other devices of the machine may be sending (a keyboard's noisy pitch wheel): only this
        // one is heard here.
        let others: Vec<String> = inputs.ports().iter().filter(|p| p.name != port.name).map(|p| p.name.clone()).collect();
        for other in &others {
            inputs.set_enabled(other, false);
        }
        assert!(inputs.feed().connected() >= 1);
        let index = inputs.feed().ports().assign(&port.name);
        // What it sends arrives, tagged with its port; a system message does not.
        let feed = Arc::clone(inputs.feed());
        let before = feed.activity().0;
        device.send(&[0xF8]).unwrap();
        device.send(&[0x92, 60, 100]).unwrap();
        assert!(until(&mut || feed.activity().0 > before), "the note arrives");
        let last = feed.activity().1.unwrap();
        assert_eq!((last.port, last.status, last.data1, last.data2), (index, 0x92, 60, 100));
        for other in &others {
            inputs.set_enabled(other, true);
        }
        // A SysEx message whose end never comes, from a cable that is pulled halfway, is over with the next note.
        #[cfg(target_os = "macos")]
        {
            device.send(&[0xF0, 0x7D, 1, 2, 3]).unwrap();
            device.send(&[0x92, 62, 100]).unwrap();
            let heard = until(&mut || feed.activity().1.is_some_and(|e| (e.port, e.status, e.data1) == (index, 0x92, 62)));
            assert!(heard, "the note after it isn't heard: {:?}", feed.activity());
        }
        // Switched off: closed, and what it held is to be released. On again: open.
        feed.take_lost();
        inputs.set_enabled(&port.name, false);
        assert_eq!(found(&inputs).map(|p| (p.enabled, p.open)), Some((false, false)));
        assert_ne!(feed.take_lost() & midi_port_bit(index), 0);
        assert_eq!(inputs.disabled(), std::slice::from_ref(&port.name));
        inputs.set_enabled(&port.name, true);
        assert_eq!(found(&inputs).map(|p| (p.enabled, p.open)), Some((true, true)));
        // Unplugged: it leaves the list on a rescan, and its port is marked.
        feed.take_lost();
        drop(device);
        assert!(until(&mut || {
            inputs.rescan();
            found(&inputs).is_none()
        }));
        assert_ne!(feed.take_lost() & midi_port_bit(index), 0, "a device that goes away lets go of its notes");
    }

    /// A device another program makes after the inputs were opened is found. CoreMIDI tells a process of
    /// it only through a run loop ([`backend`]), but knows of the process's own devices without, so
    /// this takes two processes: the test runs itself again as the one that looks.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_device_that_another_program_adds_later_is_found() {
        use midir::ext::VirtualOutput;
        use std::io::BufRead;
        const LOOK_FOR: &str = "SOUNDCRAFT_TEST_LOOK_FOR_MIDI";
        if let Ok(name) = std::env::var(LOOK_FOR) {
            let mut inputs = MidiInputs::open(Vec::new());
            let start = Instant::now();
            // The device is to come after a scan that has answered.
            while inputs.error() == Some(NO_ANSWER) && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(20));
                inputs.rescan();
            }
            assert_eq!(inputs.error(), None);
            println!("\nlooking");
            let start = Instant::now();
            while !inputs.ports().iter().any(|p| p.name.contains(&name)) {
                assert!(start.elapsed() < Duration::from_secs(10), "{name} is not among {:?} ({:?})", inputs.ports(), inputs.error());
                std::thread::sleep(Duration::from_millis(20));
                inputs.rescan();
            }
            return;
        }
        let Ok(out) = midir::MidiOutput::new("SoundCraft test program") else {
            eprintln!("skipped: this machine has no MIDI service to make a virtual device with");
            return;
        };
        let name = format!("soundcraft-later-{}", std::process::id());
        let mut looks = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "midi::tests::a_device_that_another_program_adds_later_is_found", "--nocapture"])
            .env(LOOK_FOR, &name)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = std::io::BufReader::new(looks.stdout.take().unwrap()).lines();
        assert!(said.any(|l| l.is_ok_and(|l| l == "looking")), "the other process opened its inputs");
        let device = out.create_virtual(&name).ok();
        // Read on to the end, so that it is not cut off while it writes.
        said.for_each(drop);
        assert!(looks.wait().unwrap().success(), "the device is found (made: {})", device.is_some());
    }

    #[test]
    fn a_connection_that_is_closed_marks_its_port_even_when_the_name_stays() {
        let feed = MidiFeed::default();
        let (keys, pad, off) = (feed.ports().assign("Keys"), feed.ports().assign("Pad"), feed.ports().assign("Off"));
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        let gate = || Arc::new(AtomicBool::new(true));
        let mut open = vec![
            ("20:0".to_string(), "Keys".to_string(), gate(), ()),
            ("24:0".to_string(), "Pad".to_string(), gate(), ()),
            ("28:0".to_string(), "Off".to_string(), gate(), ()),
        ];
        let pad_gate = Arc::clone(&open[1].2);
        // Keys was unplugged and plugged in again between two scans: the same name at another
        // address. Pad is as before. Off was switched off.
        let listed = [id("32:0", "Keys"), id("24:0", "Pad"), id("28:0", "Off")];
        retire(&mut open, &listed, &["Off".to_string()], &feed);
        assert_eq!(open.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>(), ["24:0"], "the old Keys connection is closed");
        assert!(pad_gate.load(Ordering::Acquire), "the connection that stays still delivers");
        assert_eq!(feed.take_lost(), midi_port_bit(keys) | midi_port_bit(off), "and what it held is released; Pad ({pad}) keeps its notes");
        // The lists of open ports before and after both show an open "Keys": nothing to see there.
        let port = |name: &str| MidiPort { name: name.to_string(), enabled: true, open: true };
        assert_eq!(closed_ports(&[port("Keys"), port("Pad")], &[port("Keys"), port("Pad")]).count(), 0);
    }

    #[test]
    fn a_port_that_comes_back_has_every_connection_closed_before_it_is_opened() {
        let feed = MidiFeed::default();
        let (kb, syn) = (feed.ports().assign("KB"), feed.ports().assign("SYN"));
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        let gate = || Arc::new(AtomicBool::new(true));
        // Two ports were listed and opened; then KB was removed: the scan retired it.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        let syn_gate = Arc::clone(&open[0].2);
        let seen = ["syn-path".to_string()];
        // KB is back. It is listed after SYN now: its place in the system's list moved.
        let listed = [id("syn-path", "SYN"), id("kb-path", "KB")];
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, &feed));
        assert!(open.is_empty(), "no connection is left open when KB is opened");
        assert!(!syn_gate.load(Ordering::Acquire), "SYN's connection delivers nothing more");
        assert_eq!(feed.take_lost(), midi_port_bit(syn), "and what SYN held is released; KB ({kb}) was released when it went");
        // The next scan lists the same ports: nothing is new, nothing is closed.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ()), ("kb-path".to_string(), "KB".to_string(), gate(), ())];
        let seen: Vec<String> = listed.iter().map(|(i, _)| i.clone()).collect();
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, &feed));
        assert_eq!(open.len(), 2);
        // A port listed before that failed to open is not new: the others are not reopened for it
        // at every scan.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, &feed));
        // A new port that is switched off (or cannot be used) is not opened: nothing to close for.
        let seen = ["syn-path".to_string()];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, &feed));
        assert_eq!(open.len(), 1);
        // Nothing open: nothing to close (the first scan).
        let mut none: Vec<(String, String, Gate, ())> = Vec::new();
        assert!(!close_all_for_new(&mut none, &[], &listed, |_| true, &feed));
    }

    #[test]
    fn a_port_that_comes_back_switched_off_still_reopens_the_others_when_switched_on() {
        let feed = MidiFeed::default();
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        let gate = || Arc::new(AtomicBool::new(true));
        // SYN stays open; KB was removed and is back, switched off: nothing is opened for it.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        let listed = [id("syn-path", "SYN"), id("kb-path", "KB")];
        let seen = ["syn-path".to_string()];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, &feed));
        let seen = settled(&seen, &listed, &open);
        assert_eq!(seen, ["syn-path"], "KB came back while SYN's older connection stayed open");
        // A later scan, KB still off: it stays out.
        let seen = settled(&seen, &listed, &open);
        assert_eq!(seen, ["syn-path"]);
        // KB is switched on: SYN's connection is closed before KB is opened.
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, &feed));
        assert!(open.is_empty());
        // Every connection opened from here on is newer than KB: both are seen.
        assert_eq!(settled(&seen, &listed, &open), ["syn-path", "kb-path"]);
        // A port that appears switched off while nothing is open is seen at once: whatever opens
        // later is newer than it.
        let none: Vec<(String, String, Gate, ())> = Vec::new();
        assert_eq!(settled(&[], &listed, &none), ["syn-path", "kb-path"]);
        // An open port is seen.
        let open = vec![("kb-path".to_string(), "KB".to_string(), gate(), ())];
        assert_eq!(settled(&[], &listed, &open), ["kb-path"]);
    }

    #[test]
    fn what_a_connection_delivers_while_it_closes_never_follows_the_loss() {
        /// A connection whose device thread delivers one more note-on while it is dropped, as
        /// a system that does not wait for that thread allows.
        struct Closing(Arc<MidiFeed>, Gate, u8);
        impl Drop for Closing {
            fn drop(&mut self) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                self.0.receive_while_open(&self.1, self.2, &[0x90, 60, 100]);
            }
        }
        let feed = Arc::new(MidiFeed::default());
        let keys = feed.ports().assign("Keys");
        let gate: Gate = Arc::new(AtomicBool::new(true));
        // Open, it delivers.
        feed.receive_while_open(&gate, keys, &[0x90, 50, 100]);
        let mut open = vec![("20:0".to_string(), "Keys".to_string(), Arc::clone(&gate), Closing(Arc::clone(&feed), Arc::clone(&gate), keys))];
        retire(&mut open, &[], &[], &feed);
        assert_eq!(feed.take_lost(), midi_port_bit(keys));
        let (stamp, e) = feed.next().unwrap();
        assert_eq!(e.data1, 50);
        assert!(stamp <= feed.lost_at(keys), "what came before the close is from before the loss");
        assert!(feed.next().is_none(), "the note-on delivered during the close is discarded: nothing can play after the release");
        assert_eq!(feed.lost_at(keys + 1), i64::MIN, "another port has no loss");
    }

    #[test]
    fn a_loss_from_a_full_queue_is_written_into_the_queue_where_it_happened() {
        let f = MidiFeed::default();
        for _ in 0..INCOMING {
            f.receive(1, &[0xB0, 1, 0]);
        }
        // Two ports lose a release each; the second drop cannot write the first one's mark.
        f.receive(0, &[0x80, 60, 0]);
        f.receive(2, &[0x80, 62, 0]);
        assert_eq!(f.dropped(), 2);
        assert_eq!(std::iter::from_fn(|| f.next()).take(INCOMING - 2).count(), INCOMING - 2);
        // Room again: the marks come first, then what is played after the loss.
        f.receive(0, &[0x90, 64, 100]);
        let got: Vec<(u8, u8, u8)> = std::iter::from_fn(|| f.next()).map(|(_, e)| (e.port, e.status, e.data1)).collect();
        assert_eq!(got, [(1, 0xB0, 1), (1, 0xB0, 1), (0, RecordedMidi::LOST, 0), (2, RecordedMidi::LOST, 0), (0, 0x90, 64)]);
        assert_eq!(f.dropped(), 2, "nothing more was dropped");
        // Written once.
        f.receive(0, &[0x80, 64, 0]);
        assert_eq!(std::iter::from_fn(|| f.next()).map(|(_, e)| e.status).collect::<Vec<_>>(), [0x80]);
    }

    #[test]
    fn a_detach_waits_for_a_device_thread_queueing_for_thru() {
        let feed = Arc::new(MidiFeed::default());
        feed.attach_thru(std::thread::current());
        // A device thread saw thru attached and is about to queue a Note-On, under the writers lock.
        let writers = feed.writers.lock().unwrap();
        let (f, me) = (feed.clone(), std::thread::current().id());
        let detach = std::thread::spawn(move || f.detach_thru(me));
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(feed.thru.events.push(0, pack(&LiveMidi { offset: 0, port: 0, status: 0x90, data1: 60, data2: 100, echo: false })));
        drop(writers);
        detach.join().unwrap();
        feed.attach_thru(std::thread::current());
        assert!(feed.next_thru().is_none(), "the detach let go of it: its Note-Off will not be queued");
    }

    #[test]
    fn only_the_attached_worker_takes_thru_events() {
        let feed = Arc::new(MidiFeed::default());
        let f = feed.clone();
        let old = std::thread::spawn(move || {
            f.attach_thru(std::thread::current());
            std::thread::park();
            f.next_thru()
        });
        while !feed.thru_attached() {
            std::thread::yield_now();
        }
        // A new worker attaches while the old one has not ended yet.
        feed.attach_thru(std::thread::current());
        feed.receive(0, &[0x90, 60, 100]);
        old.thread().unpark();
        assert!(old.join().unwrap().is_none(), "the old worker gets nothing");
        assert_eq!(feed.next_thru().map(|(_, e)| e.data1), Some(60));
    }

    #[test]
    fn thru_events_queued_before_their_port_was_lost_are_not_sent_on() {
        let feed = MidiFeed::default();
        feed.attach_thru(std::thread::current());
        feed.set_clock(10);
        feed.receive(0, &[0x90, 60, 100]);
        feed.receive(1, &[0x90, 61, 100]);
        feed.set_clock(20);
        feed.port_lost(0);
        feed.set_clock(30);
        feed.receive(0, &[0x90, 62, 100]);
        // The worker releases port 0's notes, then takes what is queued: the Note-On from before
        // the loss would sound for good, as its release will not come.
        assert_eq!(feed.take_thru_lost(), midi_port_bit(0));
        let got: Vec<(u8, u8)> = std::iter::from_fn(|| feed.next_thru()).map(|(_, e)| (e.port, e.data1)).collect();
        assert_eq!(got, [(1, 61), (0, 62)], "another port's note, and what came after the loss, play");
    }

    /// A port switched off is shut at once, before the scan closes its connection: what it holds
    /// through thru is let go of then, as for the audio thread, and nothing it delivers meanwhile is
    /// sent on.
    #[test]
    fn a_port_shut_off_lets_go_of_what_thru_holds_from_it() {
        let feed = MidiFeed::default();
        feed.attach_thru(std::thread::current());
        feed.set_clock(10);
        feed.receive(0, &[0x90, 60, 100]);
        feed.receive(1, &[0x90, 61, 100]);
        while feed.next_thru().is_some() {}
        feed.set_clock(20);
        feed.shut_off(midi_port_bit(0));
        assert_eq!(feed.take_thru_lost(), midi_port_bit(0), "the shut port's note is let go of");
        feed.set_clock(30);
        feed.receive(0, &[0x80, 60, 0]);
        assert!(feed.next_thru().is_none(), "nothing from it is sent on");
        // Still shut, or never heard: nothing more to let go of.
        feed.shut_off(midi_port_bit(0) | midi_port_bit(2));
        assert_eq!(feed.take_thru_lost(), 0);
    }

    /// The echo mark rides in the top bit of a channel message's first data byte. A SysEx
    /// placeholder names its message with all 16 bits of its data bytes, and keeps them.
    #[test]
    fn the_echo_mark_leaves_a_sysex_placeholder_whole() {
        let placeholder = LiveMidi { offset: 0, port: 2, status: RecordedMidi::SYSEX, data1: 0xC3, data2: 0x9A, echo: false };
        assert_eq!(unpack(pack(&placeholder)), placeholder);
        let echo = LiveMidi { offset: 0, port: 2, status: 0x92, data1: 64, data2: 90, echo: true };
        assert_eq!(unpack(pack(&echo)), echo);
        assert_eq!(unpack(pack(&LiveMidi { echo: false, ..echo })), LiveMidi { echo: false, ..echo });
    }

    #[test]
    fn thru_gets_live_input_only_once_a_worker_attached_and_is_woken() {
        let feed = MidiFeed::default();
        feed.receive(0, &[0x90, 60, 100]);
        assert!(feed.next_thru().is_none() && !feed.thru_pending(), "no worker: nothing is kept for one");
        feed.attach_thru(std::thread::current());
        feed.receive(1, &[0x91, 61, 90]);
        assert!(feed.thru_pending());
        // The thread was unparked: this returns at once.
        std::thread::park_timeout(std::time::Duration::from_secs(5));
        assert_eq!(feed.next_thru().map(|(_, e)| (e.port, e.status, e.data1, e.data2)), Some((1, 0x91, 61, 90)));
        // The audio thread still gets both.
        assert_eq!(std::iter::from_fn(|| feed.next()).count(), 2);
        feed.port_lost(1);
        assert_eq!(feed.take_thru_lost(), midi_port_bit(1));
        // A worker that is not the one attached does not detach it.
        let other = std::thread::spawn(|| {}).thread().id();
        feed.detach_thru(other);
        assert!(feed.thru_attached());
        feed.detach_thru(std::thread::current().id());
        feed.receive(1, &[0x91, 62, 90]);
        assert!(feed.next_thru().is_none());
    }

    #[test]
    fn input_the_app_feeds_in_under_a_port_name_of_its_own_thrus_with_no_device_connected() {
        // Thru takes whatever comes in through `receive`, from a device thread or from the app
        // itself (an on-screen keyboard), on the port it names, whether or not a device is open.
        let feed = MidiFeed::default();
        assert_eq!(feed.connected(), 0);
        feed.attach_thru(std::thread::current());
        let port = feed.ports().assign("On-screen keys");
        feed.receive(port, &[0x90, 60, 100]);
        feed.receive(port, &[0x80, 60, 0]);
        let thru: Vec<(u8, u8, u8)> = std::iter::from_fn(|| feed.next_thru()).map(|(_, e)| (e.port, e.status, e.data1)).collect();
        assert_eq!(thru, [(port, 0x90, 60), (port, 0x80, 60)]);
        assert_eq!(std::iter::from_fn(|| feed.next()).count(), 2, "the audio thread gets them too");
    }

    #[test]
    fn an_echo_of_what_thru_sent_is_dropped_once_and_only_while_fresh() {
        let feed = MidiFeed::default();
        let bus = feed.ports().assign("IAC Driver Bus 1");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent("IAC Driver Bus 1", &[0x92, 60, 100], SentBy::Thru);
        feed.set_clock(1_000_500);
        feed.receive(bus, &[0x92, 60, 100]);
        assert_eq!(feed.thru_echoes(), 1);
        assert!(feed.next().is_none() && feed.next_thru().is_none(), "the echo is not played, sent on or recorded");
        // A second copy is not the echo of that one message.
        feed.receive(bus, &[0x92, 60, 100]);
        assert!(feed.next().is_some());
        // Other bytes are not an echo, nor the same bytes after the window.
        feed.sent("IAC Driver Bus 1", &[0xC2, 5], SentBy::Thru);
        feed.receive(bus, &[0xC2, 6]);
        feed.set_clock(1_000_500 + ECHO_WINDOW_US + 1);
        feed.receive(bus, &[0xC2, 5]);
        assert_eq!(feed.thru_echoes(), 1);
        assert_eq!(std::iter::from_fn(|| feed.next()).count(), 2);
    }

    /// A start chases the controllers of many tracks at once. Over DIN they take about 1 ms each, so
    /// the last echo of the burst comes back long after it was handed over: it is still an echo.
    #[test]
    fn the_echo_of_a_burst_on_a_slow_line_is_known_to_its_end() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        for n in 0..100u8 {
            feed.sent("SYN", &[0x90, n, 100], SentBy::Clips);
        }
        for n in 0..100u8 {
            feed.set_clock(1_000_000 + (i64::from(n) + 1) * 960);
            feed.receive(syn, &[0x90, n, 100]);
        }
        assert_eq!(feed.thru_echoes(), 100);
        assert!(feed.next_thru().is_none(), "none is sent on");
    }

    /// The echoes that come back on `port` of `device`, one every `gap` µs from `from`: what Thru
    /// sends on of them (port, status, key), and how many the audio thread gets.
    fn echoes_back(feed: &MidiFeed, port: u8, from: i64, gap: i64, sent: &[[u8; 3]]) -> (Vec<(u8, u8, u8)>, usize) {
        let (mut thru, mut played) = (Vec::new(), 0);
        for (n, m) in (1i64..).zip(sent) {
            feed.set_clock(from + n * gap);
            feed.receive(port, m);
            thru.extend(std::iter::from_fn(|| feed.next_thru()).map(|(_, e)| (e.port, e.status, e.data1)));
            played += std::iter::from_fn(|| feed.next()).count();
        }
        (thru, played)
    }

    /// More on a slow line than the check keeps: the echoes of the oldest come back after their
    /// records went for the newest. Not one is sent on as input (it would come back again and
    /// again), while a release still ends what Thru holds; once the device is quiet, Thru goes on.
    #[test]
    fn echoes_past_the_records_kept_are_not_sent_on() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        let burst: Vec<[u8; 3]> = (0..600u16).map(|n| [0xB0 | u8::try_from(n / 120).unwrap(), u8::try_from(n % 120).unwrap(), 100]).collect();
        for m in &burst {
            feed.sent("SYN", m, SentBy::Clips);
        }
        let (thru, played) = echoes_back(&feed, syn, 1_000_000, 800, &burst[..300]);
        assert!(thru.is_empty(), "none sent on: {}", thru.len());
        assert_eq!(played, 300, "played and recorded as input all the same");
        // The player lets go of a key Thru holds while the line is behind: it is sent on.
        feed.set_clock(1_000_000 + 300 * 800 + 100);
        feed.receive(syn, &[0x80, 60, 0]);
        assert_eq!(feed.next_thru().map(|(_, e)| (e.status, e.data1)), Some((0x80, 60)));
        let (thru, _) = echoes_back(&feed, syn, 1_000_000 + 300 * 800, 800, &burst[300..]);
        assert!(thru.is_empty(), "none sent on: {}", thru.len());
        // The line has caught up and the device is quiet: a key is sent on again.
        feed.set_clock(1_000_000 + 600 * 800 + ECHO_WINDOW_US + 1);
        feed.receive(syn, &[0x90, 60, 100]);
        assert!(feed.next_thru().is_some());
    }

    /// While a line is behind, a pitch bend, pressure, modulation wheel or pedal back at rest is
    /// sent on: the synth does not stay bent until the wheel moves again.
    #[test]
    fn a_control_back_at_rest_is_sent_on_while_the_line_is_behind() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.receive(keys, &[0xE0, 0, 0x60]);
        assert!(feed.next_thru().is_some(), "the bend up");
        for n in 0..600u16 {
            feed.sent("Keys", &[0xB1, u8::try_from(n % 120).unwrap(), u8::try_from(n / 120).unwrap()], SentBy::Clips);
        }
        let mut thru = Vec::new();
        for (i, m) in [[0xE0, 0, 0x50], [0xE0, 0, 0x40], [0xD0, 10, 0], [0xD0, 0, 0], [0xB0, 1, 5], [0xB0, 1, 0], [0xB0, 66, 0]].iter().enumerate() {
            feed.set_clock(1_001_000 + i64::try_from(i).unwrap() * 5_000);
            feed.receive(keys, m);
            thru.extend(std::iter::from_fn(|| feed.next_thru()).map(|(_, e)| [e.status, e.data1, e.data2]));
        }
        assert_eq!(thru, [[0xE0, 0, 0x40], [0xD0, 0, 0], [0xB0, 1, 0], [0xB0, 66, 0]]);
    }

    /// A keyboard that is input and output and echoes nothing gets a chase too large to keep, then
    /// the player streams pressure: Thru waits no longer than an echo is ever waited for. What
    /// another device gets does not make it wait at all.
    #[test]
    fn a_keyboard_that_echoes_nothing_is_not_kept_waiting_after_a_large_chase() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent("Keys", &[0xB0, 1, 100], SentBy::Thru);
        for n in 0..600u16 {
            feed.sent("SYN", &[0xB0 | u8::try_from(n / 120).unwrap(), u8::try_from(n % 120).unwrap(), 100], SentBy::Clips);
        }
        feed.receive(keys, &[0x90, 61, 100]);
        assert!(feed.next_thru().is_some(), "another device's chase keeps this one waiting for nothing");
        for n in 0..600u16 {
            feed.sent("Keys", &[0xB0 | u8::try_from(n / 120).unwrap(), u8::try_from(n % 120).unwrap(), 100], SentBy::Clips);
        }
        let mut at = 1_000_000;
        let mut thru = 0;
        while at < 1_000_000 + ECHO_BURST_US + 20_000 {
            at += 10_000;
            feed.set_clock(at);
            feed.receive(keys, &[0xD0, u8::try_from(at / 10_000 % 100).unwrap(), 0]);
            thru += std::iter::from_fn(|| feed.next_thru()).count();
        }
        assert!(thru > 0, "Thru goes on within the bound");
        feed.receive(keys, &[0x90, 60, 100]);
        assert!(feed.next_thru().is_some());
    }

    /// A line that takes longer than the echo is waited for: the last echoes of the burst come
    /// back after their records went for their age. They are not sent on either.
    #[test]
    fn echoes_that_outlast_the_wait_are_not_sent_on() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        let burst: Vec<[u8; 3]> = (0..500u16).map(|n| [0xB0 | u8::try_from(n / 100).unwrap(), u8::try_from(n % 100).unwrap(), 100]).collect();
        for m in &burst {
            feed.sent("SYN", m, SentBy::Thru);
        }
        let (thru, played) = echoes_back(&feed, syn, 1_000_000, 1_200, &burst);
        assert!(thru.is_empty(), "none sent on: {thru:?}");
        let waited = usize::try_from(ECHO_BURST_US / 1_200).unwrap();
        assert_eq!(feed.thru_echoes(), u64::try_from(waited).unwrap(), "those that came back in time are echoes");
        assert_eq!(played, 500 - waited, "the later ones are played as input");
        // What is sent after the drop and comes back ends the wait at once.
        feed.set_clock(1_000_000 + 501 * 1_200);
        feed.sent("SYN", &[0xC0, 5], SentBy::Clips);
        feed.set_clock(1_000_000 + 502 * 1_200);
        feed.receive(syn, &[0xC0, 5]);
        feed.receive(syn, &[0x90, 60, 100]);
        assert!(feed.next_thru().is_some(), "the line has caught up");
    }

    /// Past the ports with a name, a device has none for the echo check to know it by: its input
    /// is played and recorded, and not sent on, as its echoes could not be told from it. The MIDI
    /// Keyboard window, given no index either, is sent on: nothing echoes it.
    #[test]
    fn an_input_without_a_name_is_not_thrud() {
        let feed = MidiFeed::default();
        feed.attach_thru(std::thread::current());
        for n in 0..MAX_MIDI_PORTS {
            feed.ports().assign(&format!("Port {n}"));
        }
        assert_eq!(feed.ports().assign("Port 32"), u8::MAX, "the table is full");
        let open = AtomicBool::new(true);
        feed.receive_while_open(&open, u8::MAX, &[0x90, 60, 100]);
        assert!(feed.next().is_some());
        assert!(feed.next_thru().is_none());
        feed.receive_while_open(&open, 0, &[0x90, 60, 100]);
        assert!(feed.next_thru().is_some(), "a named one is");
        // What the app feeds in itself has no device to echo it.
        feed.receive(u8::MAX, &[0x90, 62, 100]);
        assert!(feed.next_thru().is_some());
    }

    /// A keyboard that is input and output and echoes nothing: a controller that comes back the way
    /// it went is taken for an echo only just after it turned.
    #[test]
    fn a_controller_that_returns_is_not_taken_for_the_echo_of_its_way_up() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        for i in 0..255i64 {
            feed.set_clock(1_000_000 + i * 3_000);
            feed.receive(keys, &[0xB0, 1, u8::try_from(i.min(254 - i)).unwrap()]);
            while let Some((_, e)) = feed.next_thru() {
                feed.sent("Keys", &[e.status, e.data1, e.data2], SentBy::Thru);
            }
        }
        assert!(feed.thru_echoes() <= 4, "{}", feed.thru_echoes());
    }

    /// A keyboard that is input and output and echoes nothing: pressure that wavers between two
    /// values is taken for echoes now and then, and those keep the window open. A pedal-up that
    /// went out before them is not kept with it: the same pedal-up 400 ms later is played.
    #[test]
    fn echoes_taken_in_a_row_do_not_keep_an_older_message_waiting_for_its_echo() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        let mut played = Vec::new();
        let mut play = |at: i64, bytes: &[u8]| {
            feed.set_clock(at);
            feed.receive(keys, bytes);
            while let Some((_, e)) = feed.next_thru() {
                played.push([e.status, e.data1]);
                feed.sent("Keys", &[e.status, e.data1, e.data2], SentBy::Thru);
            }
        };
        play(1_000_000, &[0xB0, 64, 0]);
        for i in 0..80i64 {
            play(1_005_000 + i * 5_000, &[0xD0, 40 + u8::from(i % 2 == 1), 0]);
        }
        let taken = feed.thru_echoes();
        assert!(taken > 10, "the pressure is taken for echoes now and then: {taken}");
        play(1_400_000, &[0xB0, 64, 0]);
        assert_eq!(played.iter().filter(|m| **m == [0xB0, 64]).count(), 2, "both pedal-ups are played");
        assert_eq!(feed.thru_echoes(), taken);
    }

    /// A keyboard that is input and output, echoes, and is played itself: a key let go there just after Thru sent
    /// the same Note-Off is taken for its echo. What went out a moment before is still on its way back: its echo is not
    /// taken for a key pressed there.
    #[test]
    fn an_echo_taken_too_early_leaves_those_still_on_their_way() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent("Keys", &[0x90, 62, 100], SentBy::Thru);
        feed.sent("Keys", &[0x80, 60, 0], SentBy::Thru);
        feed.set_clock(1_001_000);
        feed.receive(keys, &[0x80, 60, 0]);
        feed.set_clock(1_002_000);
        feed.receive(keys, &[0x90, 62, 100]);
        assert!(feed.next_thru().is_none(), "the echo of the Note-On is no key pressed there");
        // The echo of the Note-Off then ends the key let go.
        feed.receive(keys, &[0x80, 60, 0]);
        assert_eq!(feed.next_thru().map(|(_, e)| [e.status, e.data1]), Some([0x80, 60]));
    }

    /// A device that echoes its notes but not its controllers: each controller sent just before a
    /// note is kept past that note's echo for the window only, and the next echo drops it. The
    /// line is never taken to be behind, so a key pressed there afterwards is sent on.
    #[test]
    fn a_message_passed_by_a_later_echo_does_not_hold_the_line_behind() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        let mut at = 1_000_000;
        for i in 0..100u8 {
            feed.set_clock(at);
            feed.sent("Keys", &[0xB0, 1, i], SentBy::Thru);
            feed.sent("Keys", &[0x90, 20 + i % 50, 100], SentBy::Thru);
            feed.set_clock(at + 1_000);
            feed.receive(keys, &[0x90, 20 + i % 50, 100]);
            assert!(feed.next_thru().is_none(), "the note's echo");
            at += 10_000;
        }
        assert_eq!(feed.thru_echoes(), 100);
        feed.set_clock(at);
        feed.receive(keys, &[0x90, 100, 90]);
        assert_eq!(feed.next_thru().map(|(_, e)| [e.status, e.data1]), Some([0x90, 100]), "a key pressed there");
    }

    #[test]
    fn an_alsa_port_echo_is_known_by_the_names_the_two_lists_give_it() {
        // A Linux machine with the kernel's loopback and a USB interface: both are in the input
        // list and the output list, under the names each list gives them, and what goes out on
        // one comes back on the input of the same port.
        let raw = ["Midi Through:Midi Through Port-0 14:0", "UM-ONE:UM-ONE MIDI 1 20:0"];
        let inputs = unique_names(raw.map(String::from));
        let outputs = port_base_names(raw);
        assert_eq!(inputs, ["Midi Through", "UM-ONE MIDI 1"]);
        let feed = MidiFeed::default();
        let ports: Vec<u8> = inputs.iter().map(|name| feed.ports().assign(name)).collect();
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        for (output, &port) in outputs.iter().zip(&ports) {
            feed.sent(output, &[0x92, 60, 100], SentBy::Thru);
            feed.receive(port, &[0x92, 60, 100]);
        }
        assert_eq!(feed.thru_echoes(), 2, "{inputs:?} {outputs:?}");
        assert!(feed.next().is_none() && feed.next_thru().is_none());
        // What goes out on one port and comes in on the other is not an echo.
        feed.sent(&outputs[0], &[0x92, 61, 100], SentBy::Thru);
        feed.receive(ports[1], &[0x92, 61, 100]);
        assert_eq!(feed.thru_echoes(), 2);
        assert!(feed.next_thru().is_some());
    }

    /// Two ALSA loopback ports: what goes out on one and comes back on it is its echo; the same
    /// message arriving on the other at once is played, not taken for that echo.
    #[test]
    fn an_echo_on_one_alsa_loopback_port_is_not_taken_from_the_other() {
        let raw = ["Midi Through:Midi Through Port-0 14:0", "Midi Through:Midi Through Port-1 14:1"];
        let inputs = unique_names(raw.map(String::from));
        let outputs = port_base_names(raw);
        assert_eq!(inputs, ["Midi Through 0", "Midi Through 1"]);
        let feed = MidiFeed::default();
        let ports: Vec<u8> = inputs.iter().map(|name| feed.ports().assign(name)).collect();
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent(&outputs[0], &[0x92, 60, 100], SentBy::Thru);
        feed.receive(ports[1], &[0x92, 60, 100]);
        assert_eq!(feed.thru_echoes(), 0, "port 1 is not port 0");
        assert_eq!(std::iter::from_fn(|| feed.next()).map(|(_, e)| e.port).collect::<Vec<_>>(), [ports[1]]);
        feed.receive(ports[0], &[0x92, 60, 100]);
        assert_eq!(feed.thru_echoes(), 1, "port 0's echo is still known");
        assert!(feed.next().is_none());
    }

    /// A WinMM interface with two ports: a keyboard on the first (`Model 12`) plays a synth on the
    /// second (`MIDIOUT2 (Model 12)`). What the keyboard sends again right after Thru sent it on is
    /// played, not taken for an echo; what comes back on the second port's input still is one.
    #[test]
    fn the_ports_of_one_winmm_interface_are_told_apart_by_their_number() {
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Model 12");
        let second = feed.ports().assign("MIDIIN2 (Model 12)");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        for _ in 0..10 {
            feed.receive(keys, &[0xB0, 64, 0]);
            while let Some((_, e)) = feed.next_thru() {
                feed.sent("MIDIOUT2 (Model 12)", &[e.status, e.data1, e.data2], SentBy::Thru);
            }
        }
        assert_eq!(feed.thru_echoes(), 0, "the first port is not the second");
        assert_eq!(std::iter::from_fn(|| feed.next()).count(), 10, "all ten are recorded");
        feed.receive(second, &[0xB0, 64, 0]);
        assert_eq!(feed.thru_echoes(), 1, "the second port's echo is still known");
        assert!(feed.next().is_none());
    }

    #[test]
    fn a_closed_connection_does_not_use_up_the_echo_the_new_one_brings() {
        let feed = MidiFeed::default();
        let bus = feed.ports().assign("IAC Driver Bus 1");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent("IAC Driver Bus 1", &[0x92, 60, 100], SentBy::Thru);
        feed.set_clock(1_000_500);
        // The old connection, shut off, still delivers the echo: it is discarded and uses nothing.
        let (old, new) = (AtomicBool::new(true), AtomicBool::new(true));
        feed.close_port(&old, bus);
        feed.receive_while_open(&old, bus, &[0x92, 60, 100]);
        assert_eq!(feed.thru_echoes(), 0);
        // The same echo through the connection that replaced it is still known as one.
        feed.receive_while_open(&new, bus, &[0x92, 60, 100]);
        assert_eq!(feed.thru_echoes(), 1);
        assert!(std::iter::from_fn(|| feed.next()).all(|(_, e)| e.status == RecordedMidi::LOST), "nothing played");
        assert!(feed.next_thru().is_none(), "nothing sent on");
    }

    /// Plays `script` (`(ms, bytes)`) from the keyboard KB through thru to the synth SYN on the
    /// same channel, as the worker does: each message is sent on 200 µs after it arrives. With
    /// `echoing`, SYN sends back what it gets 300 µs later, as a soft-thru device or a loop does.
    /// Returns what reached the audio thread (played and recorded) and what thru got, by port.
    fn through_syn(script: &[(i64, &[u8])], echoing: bool) -> (MidiFeed, Vec<(u8, u8, u8, u8)>, Vec<(u8, u8, u8, u8)>) {
        let feed = MidiFeed::default();
        let (kb, syn) = (feed.ports().assign("KB"), feed.ports().assign("SYN"));
        feed.attach_thru(std::thread::current());
        for &(ms, bytes) in script {
            feed.set_clock(1_000_000 + ms * 1000);
            feed.receive(kb, bytes);
            feed.set_clock(1_000_000 + ms * 1000 + 200);
            feed.sent("SYN", bytes, SentBy::Thru);
            if echoing {
                feed.set_clock(1_000_000 + ms * 1000 + 500);
                feed.receive(syn, bytes);
            }
        }
        let played = std::iter::from_fn(|| feed.next()).map(|(_, e)| (e.port, e.status, e.data1, e.data2)).collect();
        let thru = std::iter::from_fn(|| feed.next_thru()).map(|(_, e)| (e.port, e.status, e.data1, e.data2)).collect();
        (feed, played, thru)
    }

    #[test]
    fn a_keyboard_repeating_what_thru_just_sent_elsewhere_is_never_taken_for_an_echo() {
        // The Windows repros (KB channel 1 thru'd to SYN channel 1, no loop): channel pressure
        // 64 three times 5 ms apart, note 60 on/off/on/off 6 ms apart, mod wheel 20 twice 10 ms
        // apart: 9 sent, 5 arrived while the guard ignored the port.
        let script: [(i64, &[u8]); 9] = [
            (0, &[0xD0, 0x40]),
            (5, &[0xD0, 0x40]),
            (10, &[0xD0, 0x40]),
            (100, &[0x90, 60, 100]),
            (106, &[0x80, 60, 0]),
            (112, &[0x90, 60, 100]),
            (118, &[0x80, 60, 0]),
            (200, &[0xB0, 1, 20]),
            (210, &[0xB0, 1, 20]),
        ];
        let (feed, played, thru) = through_syn(&script, false);
        assert_eq!(feed.thru_echoes(), 0);
        let kb: Vec<(u8, u8, u8, u8)> = script.iter().map(|(_, b)| (0, b[0], b[1], b.get(2).copied().unwrap_or(0))).collect();
        assert_eq!(played, kb, "everything played is played, and recorded");
        assert_eq!(thru, kb, "and thru'd");
        // The same with SYN echoing what it gets: its echoes go, the keyboard's repeats stay.
        let (feed, played, thru) = through_syn(&script, true);
        assert_eq!(feed.thru_echoes(), 9);
        assert_eq!((played, thru), (kb.clone(), kb));
    }

    #[test]
    fn ten_quick_strikes_of_one_key_all_reach_the_take() {
        // Windows: 10 strikes of C4 12 ms apart (on 6 ms, off 6 ms later) recorded a 5-note take.
        let script: Vec<(i64, &[u8])> = (0..10).flat_map(|i| [(i * 12, &[0x90u8, 60, 100][..]), (i * 12 + 6, &[0x80u8, 60, 0][..])]).collect();
        for echoing in [false, true] {
            let (_, played, _) = through_syn(&script, echoing);
            assert_eq!(played.iter().filter(|e| e.1 == 0x90).count(), 10, "echoing: {echoing}");
            assert!(played.iter().all(|e| e.0 == 0), "only the keyboard's own");
        }
    }

    #[test]
    fn an_echo_of_the_clip_output_is_marked_and_not_thrud() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.sent("SYN", &[0x92, 64, 90], SentBy::Clips);
        // An output that is no input's device keeps nothing to check against.
        feed.sent("Synth", &[0x92, 64, 90], SentBy::Clips);
        assert_eq!(feed.thru.sent.lock().unwrap().recent.len(), 1);
        feed.set_clock(1_000_400);
        feed.receive(syn, &[0x92, 64, 90]);
        let (_, e) = feed.next().unwrap();
        assert!(e.echo && (e.port, e.status, e.data1, e.data2) == (syn, 0x92, 64, 90), "played, marked as the clips' echo");
        assert!(feed.next_thru().is_none(), "never thru'd: the device already got it");
        // The mark goes into the take with it.
        feed.record(10, 0, &e);
        let mut out = Vec::new();
        feed.take_recorded(&mut out);
        assert_eq!(out, [RecordedMidi { at: 10, port: syn, status: 0x92, data1: 64, data2: 90, arrived: 0, echo: true }]);
        // Used up: a second copy is input.
        feed.receive(syn, &[0x92, 64, 90]);
        assert!(!feed.next().unwrap().1.echo && feed.next_thru().is_some());
    }

    #[test]
    fn a_full_ring_drops_new_events_and_recovers() {
        let r = Ring::new(4);
        assert!((0..4).all(|i| r.push(i, 1)));
        assert!(!r.push(9, 1));
        assert_eq!(r.pop(), Some((0, 1)));
        assert!(r.push(4, 2));
        assert_eq!(std::iter::from_fn(|| r.pop()).map(|(s, _)| s).collect::<Vec<_>>(), [1, 2, 3, 4]);
    }

    #[test]
    fn a_full_input_queue_marks_the_port_and_counts_the_drop() {
        let f = MidiFeed::default();
        // A key and the pedal go down, then the queue fills and the releases do not fit.
        f.receive(2, &[0x90, 60, 100]);
        f.receive(2, &[0xB0, 64, 127]);
        for _ in 0..INCOMING - 2 {
            f.receive(5, &[0xB0, 1, 0]);
        }
        assert_eq!((f.dropped(), f.take_lost()), (0, 0));
        f.receive(2, &[0x80, 60, 0]);
        f.receive(2, &[0xB0, 64, 0]);
        f.receive(u8::MAX, &[0x80, 1, 0]);
        f.receive(2, &[0xF8]);
        assert_eq!(f.dropped(), 3, "system messages are not counted");
        assert_eq!(f.take_lost(), midi_port_bit(2) | midi_port_bit(u8::MAX));
        assert_eq!(f.take_lost(), 0, "told once");
        assert_eq!(std::iter::from_fn(|| f.next()).count(), INCOMING);
        f.receive(2, &[0x90, 61, 100]);
        assert_eq!((f.dropped(), f.take_lost()), (3, 0), "the queue works again");
    }

    #[test]
    fn a_full_recorded_queue_is_counted_and_leaves_a_lost_entry() {
        let f = MidiFeed::default();
        let e = LiveMidi { offset: 0, port: 1, status: 0x90, data1: 60, data2: 100, echo: false };
        let capacity = RECORDED.next_power_of_two();
        for at in 0..capacity + 3 {
            f.record(at as i64, 0, &e);
        }
        let mut out = Vec::new();
        f.take_recorded(&mut out);
        assert_eq!((out.len(), f.take_recorded_lost(), f.take_recorded_lost()), (capacity, 3, 0));
        // The next event that fits comes after an entry that ends every held note.
        f.record(99, 0, &LiveMidi { status: 0x80, ..e });
        out.clear();
        f.take_recorded(&mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0].is_lost() && out[0].port == u8::MAX && out[0].at == 99);
        assert_eq!((out[1].status, out[1].is_lost()), (0x80, false));
        // Ports that lost input get an entry each; a port without an index means all of them.
        f.record_lost(7, 0, midi_port_bit(0) | midi_port_bit(4));
        f.record_lost(8, 0, midi_port_bit(3) | midi_port_bit(u8::MAX));
        out.clear();
        f.take_recorded(&mut out);
        assert_eq!(out.iter().map(|e| (e.at, e.port, e.is_lost())).collect::<Vec<_>>(), [(7, 0, true), (7, 4, true), (8, u8::MAX, true)]);
    }

    #[test]
    fn recorded_events_come_back_with_their_position() {
        let f = MidiFeed::default();
        f.record(48_000, 1_234, &LiveMidi { offset: 9, port: 2, status: 0x91, data1: 64, data2: 90, echo: false });
        let mut out = Vec::new();
        f.take_recorded(&mut out);
        f.take_recorded(&mut out);
        assert_eq!(out, [RecordedMidi { at: 48_000, port: 2, status: 0x91, data1: 64, data2: 90, arrived: 1_234, echo: false }]);
    }

    /// The clips play a keyboard with sounds of its own ("Keys"), and the player plays another synth
    /// from it through MIDI Thru. A key or the pedal let go just after the clips' own Note-Off or
    /// pedal up on "Keys" has the same bytes and counts as their echo. It still ends what Thru holds.
    #[test]
    fn a_release_taken_for_the_clips_echo_still_ends_what_thru_holds() {
        use soundcraft_model::{ChannelFormat, MidiOutput, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
        s.track_mut(t).unwrap().mixer.record_arm = true;
        MidiOutput::store(&mut s.edit, t, Some(MidiOutput { device: "Synth", channel: 4 }));
        let feed = MidiFeed::default();
        let keys = feed.ports().assign("Keys");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        feed.receive(keys, &[0x90, 60, 100]);
        feed.receive(keys, &[0xB0, 64, 127]);
        // A second later the clips end their own note and pedal on "Keys", and 10 ms after that the
        // player lets go of theirs.
        feed.set_clock(2_000_000);
        feed.sent("Keys", &[0x80, 60, 0], SentBy::Clips);
        feed.sent("Keys", &[0xB0, 64, 0], SentBy::Clips);
        feed.set_clock(2_010_000);
        feed.receive(keys, &[0x80, 60, 0]);
        feed.receive(keys, &[0xB0, 64, 0]);
        let (mut thru, mut wire) = (crate::thru::Thru::default(), Vec::new());
        while let Some((arrived, e)) = feed.next_thru() {
            thru.route(&s, feed.ports(), 0, arrived, &e, &mut |_, m| wire.push(m.to_vec()));
        }
        assert_eq!(wire, [vec![0x94, 60, 100], vec![0xB4, 64, 127], vec![0x84, 60, 0], vec![0xB4, 64, 0]]);
        assert!(!thru.holds(), "nothing hangs on the synth");
    }
}
