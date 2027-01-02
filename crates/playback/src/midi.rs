//! MIDI device input (the ALSA sequencer on Linux through midir, CoreMIDI on macOS through coremidi, WinMM on
//! Windows through soundcraft-winmm-midi).
//!
//! [`MidiInputs`] (UI thread) keeps a connection to every enabled input port and follows devices
//! being plugged in and removed ([`MidiInputs::rescan`]). Each connection's callback runs on a
//! thread of the MIDI system and puts channel messages, stamped with their arrival time, into
//! the [`MidiFeed`]; control changes assigned (or being learned) with MIDI Learn go to the UI
//! thread instead. The audio callback takes them out without locking or allocating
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
//! - The echo of the clips is never sent on by thru, except that a release in it (Note-Off,
//!   Note-On with velocity 0, sustain pedal up) is queued for the worker, marked, to let go of
//!   what the same input holds through thru: it may be the player's own release, taken for the
//!   echo of an identical one of the clips. It is never played or used to start anything. It
//!   is marked ([`LiveMidi::echo`]): the track whose
//!   MIDI output is that device and channel neither plays nor records it (it is its own
//!   playback), while another track that takes that input records it as any input.
//!
//! The check does not depend on the audio thread's port table ([`MidiPorts`], room for
//! [`MAX_MIDI_PORTS`] names for good, enough for any setup: a port that has one is told apart
//! from a track's own output by it, in what the track plays and in what it records): an input
//! that got no slot is known by its own name
//! ([`MidiFeed::input_device`]), so its echo is told as any other's. One that has no name at all
//! is played and recorded as before but not thru'd. Each record of a send is kept for the
//! window, up to `SENT_KEPT` of them; past that the oldest goes and what comes back from its
//! device within the window without a record is treated as an echo of the clips (not thru'd).
//! A send the port refuses is taken back ([`MidiFeed::unsent`]).
//!
//! On other systems (FreeBSD, the web) there is no MIDI input: the port list stays empty.

mod controls;

use controls::ControlTap;
pub use controls::{ControlChange, GESTURE_PAUSE};
use soundcraft_mix::{LiveMidi, MAX_MIDI_PORTS, MidiPorts, midi_port_bit};
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
use soundcraft_model::is_control_port;
use soundcraft_model::same_midi_device;
use soundcraft_time::Samples;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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
pub(crate) const RECORDED: usize = 16_384;
/// Events waiting for the MIDI output worker (MIDI Thru), which is woken for each.
const THRU: usize = 1024;
/// How long after SoundCraft sent a message to an output the same bytes arriving on an input of
/// that device count as its echo, in microseconds. A loop through the system (IAC) takes well
/// under a millisecond, one through DIN and a USB interface a few.
pub(crate) const ECHO_WINDOW_US: i64 = 20_000;
/// Messages sent lately, kept for the echo check. Clip output can send a few hundred messages
/// within the window (a dense passage on several channels), so there is room for several times
/// that. Past it, the oldest record goes and its device is marked as unaccounted for
/// ([`Sent::saturated`]): what comes back from it is not sent on.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
const SENT_KEPT: usize = 4096;
/// Most input device names kept for the echo check ([`Sent::inputs`]). An input past it has no
/// identity there, and what it sends is not played through to external gear.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
const INPUT_DEVICES: usize = 256;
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

/// The top bit of a channel message's first data byte carries [`LiveMidi::echo`] through the queues.
const ECHO_BIT: u8 = 0x80;

fn pack(e: &LiveMidi) -> u32 {
    let data1 = if e.status >= 0xF0 {
        e.data1
    } else if e.echo {
        e.data1 | ECHO_BIT
    } else {
        e.data1 & !ECHO_BIT
    };
    u32::from_be_bytes([e.port, e.status, data1, e.data2])
}

/// Whether a channel message ends something a key or a pedal holds: a Note-Off, a Note-On with
/// velocity 0, or a sustain pedal up.
fn ends_hold(status: u8, data1: u8, data2: u8) -> bool {
    match status & 0xF0 {
        0x80 => true,
        0x90 => data2 == 0,
        0xB0 => data1 == 64 && data2 < 64,
        _ => false,
    }
}

fn unpack(v: u32) -> LiveMidi {
    let [port, status, data1, data2] = v.to_be_bytes();
    // A SysEx placeholder stores a full 16-bit index in the data bytes.
    let echo = status < 0xF0 && data1 & ECHO_BIT != 0;
    LiveMidi { offset: 0, port, status, data1: if echo { data1 & !ECHO_BIT } else { data1 }, data2, echo }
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
    /// An echo of SoundCraft's own clip output ([`LiveMidi::echo`]).
    pub echo: bool,
    /// When it arrived, on the feed's clock ([`MidiFeed::clock`]): for dropped events, when they
    /// were lost; for a [`RecordedMidi::WRAP`], when the mark was written down. The audio thread
    /// writes an event down up to a callback after it arrived.
    pub arrived: i64,
}

impl RecordedMidi {
    /// The `status` of an entry that stands for dropped events instead of a message: events of
    /// `port` (of every port when it is `u8::MAX`) were lost at `at`. Notes those ports held end
    /// there, and the take is incomplete; on the MIDI Keyboard window's port it is the user
    /// closing the window, which ends its notes but leaves the take complete.
    pub const LOST: u8 = 0xFF;

    /// The `data1` of a [`Self::LOST`] entry that stands for the MIDI Keyboard window closing
    /// ([`MidiFeed::set_keyboard_open`]): its notes end there, but nothing was dropped.
    pub const WINDOW_CLOSED: u8 = 1;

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

/// The words of a port's keys held down ([`MidiFeed::holds`]): 16 channels × 128 keys.
const KEY_WORDS: usize = 32;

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
    /// The clips: its echo is not thru'd and is not played or recorded on the track whose own
    /// output it is ([`LiveMidi::echo`]).
    Clips,
}

/// A message reserved in the echo check by [`MidiFeed::sent`]: handed back to
/// [`MidiFeed::unsent`] when the port refused the message, so that the record of a message that
/// never left cannot be taken for the echo of a real one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reserved(u64);

/// What was sent lately, for the echo check: each message with when ([`MidiFeed::now`]), its
/// [`echo_key`], the output port (an index into `outputs`), who sent it and its [`Reserved`] number.
#[derive(Default)]
struct Sent {
    recent: std::collections::VecDeque<(i64, u32, u16, SentBy, u64)>,
    /// Output port labels seen, kept (a session routes to a few).
    outputs: Vec<String>,
    /// Names of the input devices opened, kept apart from the audio thread's port table
    /// ([`MidiPorts`]), which has room for [`MAX_MIDI_PORTS`] names for good: an input that did
    /// not get a slot is still known here by its name ([`MidiFeed::input_device`]).
    inputs: Vec<String>,
    /// Per output (an index into `outputs`): when a record of a message sent to it was last dropped
    /// to make room. A message that comes back from that device within the window and matches no
    /// record may be the echo of the one dropped, and is not sent on.
    saturated: Vec<(u16, i64)>,
    /// The number the next [`Reserved`] gets.
    next: u64,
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
    controls: Mutex<ControlTap>,
    control_wake: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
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
    /// The window's port index (`u16::MAX` before the window was first closed).
    keyboard_port: std::sync::atomic::AtomicU16,
    /// When the window was last closed ([`Self::now`]; `i64::MIN` before): the loss of its port
    /// at that very time is recorded as the window closing ([`RecordedMidi::WINDOW_CLOSED`]),
    /// not as a drop. Any other loss of its port (a full queue) stays a loss.
    keyboard_closed_at: AtomicI64,
    /// Events received so far (low 32 bits: the last one), for the "is my keyboard seen" readout.
    activity: AtomicU64,
    /// Ports ([`midi_port_bit`]) whose events did not all reach the audio thread, until it asks.
    lost: AtomicU64,
    /// The keys each port holds down, as its messages came in: 16 channels × 128 keys, two words
    /// a channel, by the place of the port's bit in `lost` ([`Self::holds`]).
    keys_down: Vec<AtomicU64>,
    /// The channels of each port holding a sustain pedal down, by the place of its bit.
    pedal_down: Vec<AtomicU16>,
    /// When each port last lost input ([`Self::now`]), by the place of its bit in `lost`;
    /// `i64::MIN` before the first time.
    lost_at: Vec<AtomicI64>,
    /// Events dropped on the way to the audio thread so far.
    dropped: AtomicU64,
    /// Events dropped from live playback by an overflowing audio-thread queue.
    unplayed: AtomicU64,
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
    /// Whether the pass last begun was begun by an event while stopped (Wait for Note): the audio
    /// thread holds what arrives for it until the transport starts.
    pass_on_event: AtomicBool,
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
    /// Wait for Note ([`Self::wait_for_event`]): for each channel, the ports ([`midi_port_bit`])
    /// whose events on it start the pass. All zero: nothing is waited for.
    wait_ports: [AtomicU64; 16],
    /// Wait for Note: the kinds of message that start the pass, a bit per status nibble
    /// (`1 << (status >> 4 & 7)`, note-on to pitch bend).
    wait_kinds: AtomicU32,
    /// When the first event that starts the pass arrived (the clock of the stamps); `i64::MAX`
    /// while none has.
    waited: AtomicI64,
    /// The way to the MIDI output worker (MIDI Thru).
    thru: ThruLink,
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
    /// A clock set by a test in place of the real one (`i64::MIN`: the real one).
    #[cfg(test)]
    test_clock: AtomicI64,
    /// Run by every [`Self::next`] before it takes an entry, for tests: what a device thread
    /// sends while the audio thread reads the queue.
    #[cfg(test)]
    on_next: Mutex<Option<Box<dyn FnMut() + Send>>>,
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
            controls: Mutex::default(),
            control_wake: std::sync::OnceLock::new(),
            retro_played: Ring::new(RETRO),
            retro_lost: AtomicU32::new(0),
            #[cfg(not(target_arch = "wasm32"))]
            epoch: Instant::now(),
            connected: AtomicUsize::new(0),
            keyboard: AtomicBool::new(false),
            keyboard_port: std::sync::atomic::AtomicU16::new(u16::MAX),
            keyboard_closed_at: AtomicI64::new(i64::MIN),
            activity: AtomicU64::new(0),
            lost: AtomicU64::new(0),
            lost_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            keys_down: (0..64 * KEY_WORDS).map(|_| AtomicU64::new(0)).collect(),
            pedal_down: (0..64).map(|_| AtomicU16::new(0)).collect(),
            dropped: AtomicU64::new(0),
            unplayed: AtomicU64::new(0),
            recorded_lost: AtomicU32::new(0),
            record_gap: AtomicBool::new(false),
            captures_done: AtomicU64::new(0),
            passes: AtomicU64::new(0),
            pass_end: AtomicI64::new(i64::MAX),
            pass_begin: AtomicI64::new(i64::MIN),
            pass_on_event: AtomicBool::new(false),
            pass_start: AtomicI64::new(i64::MIN),
            begin_pending: AtomicBool::new(false),
            overflow_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            stop_at: AtomicI64::new(0),
            stop_rendered: AtomicI64::new(0),
            stop_unstarted: AtomicBool::new(false),
            stop_pass: AtomicU64::new(0),
            wait_ports: std::array::from_fn(|_| AtomicU64::new(0)),
            wait_kinds: AtomicU32::new(0),
            waited: AtomicI64::new(i64::MAX),
            thru: ThruLink::default(),
            sysex_unrecorded: AtomicU32::new(0),
            sysex: Mutex::new(SysexStore::default()),
            sysex_open: AtomicU64::new(0),
            sysex_arriving: AtomicU64::new(0),
            #[cfg(test)]
            test_clock: AtomicI64::new(i64::MIN),
            // Locked once here: on macOS the first lock of a `Mutex` takes memory, which the audio thread must not.
            #[cfg(test)]
            on_next: {
                let lock = Mutex::new(None);
                drop(lock.lock());
                lock
            },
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
            let port = self.ports.assign(KEYBOARD_PORT);
            let now = self.now();
            // The port and the time first: whoever sees the loss sees what it stands for.
            self.keyboard_port.store(u16::from(port), Ordering::Release);
            self.keyboard_closed_at.store(now, Ordering::Release);
            self.port_lost_at(port, now);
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

    /// Run `sent` each time the audio thread is about to take an entry from the queue, for
    /// tests: it stands for a device thread sending while the queue is read.
    #[cfg(test)]
    pub(crate) fn while_read(&self, sent: Option<Box<dyn FnMut() + Send>>) {
        *self.on_next.lock().unwrap_or_else(PoisonError::into_inner) = sent;
    }

    /// A message arrived from `port` (called on a MIDI system thread). Channel messages go on to
    /// the audio thread, except control changes assigned (or being learned) with MIDI Learn, which
    /// go to the UI thread; SysEx is kept while a record pass runs (see the module text); other
    /// system messages (clock, active sensing) are dropped.
    ///
    /// The bytes come from a device, real or virtual, and are not trusted: a message that does
    /// not start with a channel status byte or is shorter than its kind needs is dropped, data
    /// bytes are masked to 7 bits, and bytes past the message are ignored. Nothing downstream
    /// (the engine, instruments, the recorded take) sees anything else.
    pub fn receive(&self, port: u8, bytes: &[u8]) {
        self.receive_from(None, port, None, bytes);
    }

    /// [`Self::receive`] for a connection that can be shut off: once `open` is false
    /// ([`Self::close_port`]) the message is discarded.
    pub fn receive_while_open(&self, open: &AtomicBool, port: u8, bytes: &[u8]) {
        self.receive_from(Some(open), port, None, bytes);
    }

    /// [`Self::receive_while_open`] for a device that may have no name in the port table
    /// ([`MidiPorts::assign`] ran out of slots, `port` is `u8::MAX`): `device` is its name, which
    /// the echo check uses in its place ([`Self::input_device`]).
    #[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) fn receive_while_open_as(&self, open: &AtomicBool, port: u8, device: &str, bytes: &[u8]) {
        self.receive_from(Some(open), port, Some(device), bytes);
    }

    fn receive_from(&self, open: Option<&AtomicBool>, port: u8, device: Option<&str>, bytes: &[u8]) {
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
        if first < 0xF8 && !self.silent(open, port) {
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
        let (e, wake) = {
            let mut owed = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
            // Check under the same lock as close_port, before consuming any echo.
            if self.input_shut(open, port) {
                return;
            }
            // The table's name for the port, or the connection's own when the table was full.
            let identity = self.ports.name(port).or(device);
            let echo = self.echo_of(identity, bytes);
            if echo == Some(SentBy::Thru) {
                return;
            }
            let clip_echo = echo == Some(SentBy::Clips);
            let e = pack(&LiveMidi { offset: 0, port, status, data1: data(1), data2: data(2), echo: clip_echo });
            if status & 0xf0 == 0xb0
                && soundcraft_model::is_mixer_cc(data(1))
                && let Some(device) = self.ports.name(port)
            {
                let captured = self.controls.lock().unwrap_or_else(PoisonError::into_inner).capture(device, unpack(e), self.now());
                if let Some(wake) = captured {
                    self.count_activity(e);
                    drop(owed);
                    if wake && let Some(notify) = self.control_wake.get() {
                        notify();
                    }
                    return;
                }
            }
            let now = self.now();
            self.enqueue(&mut owed, port, e, now, None);
            // The clips' echo is never sent on by Thru, where it could loop. Only a release
            // (Note-Off, Note-On with velocity 0, pedal up) of it is queued, marked as the clips':
            // it may be the player's own release, taken for the echo, and the worker lets go of
            // what that input holds with it, and never plays it. Nor does input of a port with no
            // index and no name go through Thru: what it gets sent on could come back as itself,
            // with nothing to tell it from a keyboard. It is still played and recorded.
            let unidentified = identity.is_none() && port == u8::MAX;
            let mut wake = false;
            if (!clip_echo || ends_hold(status, data(1), data(2))) && !unidentified && self.thru.attached.load(Ordering::Acquire) {
                wake = self.thru.events.push(now, e);
                if !wake {
                    self.thru.port_lost(port, now);
                }
            }
            (e, wake)
        };
        if wake {
            self.thru.wake();
        }
        self.count_activity(e);
    }

    /// Follow what `port` holds down ([`Self::holds`]) as a message it sent went on.
    fn follow_held(&self, port: u8, status: u8, data1: u8, data2: u8) {
        let channel = usize::from(status & 0x0F);
        let words = lost_bit(port) * KEY_WORDS + channel * 2;
        let key = |k: u8| (self.keys_down.get(words + usize::from(k >> 6)), 1u64 << (k & 63));
        match status & 0xF0 {
            0x90 if data2 > 0 => {
                if let (Some(w), bit) = key(data1) {
                    w.fetch_or(bit, Ordering::Relaxed);
                }
            }
            0x80 | 0x90 => {
                if let (Some(w), bit) = key(data1) {
                    w.fetch_and(!bit, Ordering::Relaxed);
                }
            }
            0xB0 if data1 == 64 => {
                if let Some(p) = self.pedal_down.get(lost_bit(port)) {
                    let bit = 1u16 << channel;
                    if data2 >= 64 {
                        p.fetch_or(bit, Ordering::Relaxed);
                    } else {
                        p.fetch_and(!bit, Ordering::Relaxed);
                    }
                }
            }
            // All Sound Off, All Notes Off: the keys of that channel.
            0xB0 if data1 == 120 || data1 == 123 => {
                for w in self.keys_down.iter().skip(words).take(2) {
                    w.store(0, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }

    /// Whether `port` holds a key or the sustain pedal down, as far as its messages tell (a key
    /// pressed before its connection opened is not known; a release that was lost is not either,
    /// so this errs on holding).
    pub(crate) fn holds(&self, port: u8) -> bool {
        let at = lost_bit(port) * KEY_WORDS;
        self.keys_down.iter().skip(at).take(KEY_WORDS).any(|w| w.load(Ordering::Relaxed) != 0)
            || self.pedal_down.get(lost_bit(port)).is_some_and(|p| p.load(Ordering::Relaxed) != 0)
    }

    /// Whether nothing of `port` is heard through `open`: its connection was closed
    /// ([`Self::close_port`]), or the port is shut off ([`Self::shut_off`]).
    fn silent(&self, open: Option<&AtomicBool>, port: u8) -> bool {
        shut_off(open) || self.shut.load(Ordering::Acquire) & midi_port_bit(port) != 0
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
        if self.silent(open, port) {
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
        if self.silent(open, port) {
            return;
        }
        self.sysex_piece(&mut st, open, port, bytes);
        self.sysex_open.store(open_ports(&st.open), Ordering::Release);
    }

    /// A message `port` left open is cut off by another status byte: it is dropped and counted.
    /// Not by one from a connection that was shut off.
    fn end_open_sysex(&self, open: Option<&AtomicBool>, port: u8) {
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        if self.silent(open, port) {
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
        let queued = {
            let mut owed = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
            !self.input_shut(open, port) && self.enqueue(&mut owed, port, placeholder, self.now(), Some(at))
        };
        if !queued {
            // Not in the queue: the message is not kept, and is counted when the queue was full.
            // It was the last one stored, and the store is still held.
            if let Some((_, msg)) = st.whole.pop_back() {
                st.bytes = st.bytes.saturating_sub(msg.len());
            }
            st.next = n;
            st.kept -= 1;
            if !self.silent(open, port) {
                st.dropped = st.dropped.saturating_add(1);
            }
        }
    }

    /// Called with the device writers locked, so a close cannot race with insertion.
    fn input_shut(&self, open: Option<&AtomicBool>, port: u8) -> bool {
        self.shut.load(Ordering::Acquire) & midi_port_bit(port) != 0 || shut_off(open)
    }

    /// Put a channel message or SysEx placeholder in the audio queue with the writers locked.
    /// A dropped placeholder does not mark the port's loss: it holds no note.
    fn enqueue(&self, owed: &mut u64, port: u8, e: u32, now: i64, stamp: Option<i64>) -> bool {
        // A SysEx holds nothing that would need a release.
        if stamp.is_none() {
            self.heard.fetch_or(midi_port_bit(port), Ordering::Release);
        }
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
        // Wait for Note: the first event that starts the pass, noted before it is in the queue, so
        // the audio thread that takes it out sees that it does. A SysEx placeholder (`stamp`)
        // never starts one.
        if stamp.is_none() {
            let ev = unpack(e);
            if self.starts_waiting_pass(port, ev.status, ev.data2) {
                self.waited.fetch_min(now, Ordering::AcqRel);
            }
        }
        if *owed != 0 || !self.incoming.push(stamp.unwrap_or(now).min(now), e) {
            // A placeholder is counted with the SysEx of the take, not with the events whose
            // loss released held notes.
            if stamp.is_some() {
                return false;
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
        } else if stamp.is_none() {
            // What the port holds follows what got in, under the same lock that shutting
            // it off takes: a close or a loss sees every key that is in the queue, and none
            // that comes after it.
            let m = unpack(e);
            self.follow_held(port, m.status, m.data1, m.data2);
        }
        true
    }

    /// The connection of `port` that delivers through `open` ([`Self::receive_while_open`]) is
    /// being closed: shut it off and mark the port as having lost its input, in one step. What
    /// the connection delivered before is in the queue with an earlier time than the loss; what
    /// its device thread delivers from now on is discarded. Dropping the connection afterwards
    /// may or may not wait for that thread (the system decides): it no longer matters. A SysEx
    /// message the connection left unfinished is dropped and counted: the port's next connection
    /// does not continue it.
    pub fn close_port(&self, open: &AtomicBool, port: u8) {
        self.shut_off_connection(open, port, true);
    }

    /// As [`Self::close_port`], for a connection that is closed only to be opened again at once
    /// under the same name (`close_all_for_new`): the keys held through it stay held, and its next
    /// connection releases them ([`Reopening`] releases them itself when that is not soon). A
    /// SysEx message it left unfinished is dropped and counted all the same.
    #[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn shut_off_to_reopen(&self, open: &AtomicBool, port: u8) {
        self.shut_off_connection(open, port, false);
    }

    /// A port closed to be opened again (`shut_off_to_reopen`) did not open: it lost its input
    /// after all. What it holds is released, as [`Self::close_port`] would have; a port that holds
    /// nothing is not marked, as a take would be reported incomplete for it.
    #[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn not_reopened(&self, port: u8) {
        if self.holds(port) {
            self.port_lost(port);
        }
        self.heard.fetch_and(!midi_port_bit(port), Ordering::Release);
    }

    /// Let a connection that was not heard yet be heard: `decide` (which may mark the port's loss,
    /// but takes no lock of the feed's) runs, then the gate opens, both under the lock a message
    /// takes to get into the queue. A message turned away by the closed gate was turned away
    /// before `decide` ran, and the connection noted it before trying; one that comes after gets
    /// in. So a rejected release is always seen by `decide`, and nothing new gets in before it.
    #[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn admit(&self, gate: &AtomicBool, decide: impl FnOnce() -> bool) -> bool {
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let released = decide();
        gate.store(true, Ordering::Release);
        released
    }

    /// Shut the connection off, drop the SysEx message it left unfinished and, when `lost`,
    /// mark its port as having lost its input.
    fn shut_off_connection(&self, open: &AtomicBool, port: u8, lost: bool) {
        // The store first (device threads take it before `writers`): a piece the connection
        // delivers is either put together before the close or discarded.
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        open.store(false, Ordering::Release);
        self.controls.lock().unwrap_or_else(PoisonError::into_inner).disconnect(port);
        self.closed.fetch_or(midi_port_bit(port), Ordering::Release);
        if lost {
            self.heard.fetch_and(!midi_port_bit(port), Ordering::Release);
            self.port_lost(port);
        }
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
    /// step: what they hold has no release coming. One that never delivered holds nothing and is not marked, as a take
    /// would be reported incomplete for it.
    fn shut_off(&self, ports: u64) {
        // The store first, as in `close_port`.
        let mut st = self.sysex.lock().unwrap_or_else(PoisonError::into_inner);
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        // The rest of a SysEx message these ports have begun is not heard, so none of it is kept.
        let (cut, open): (Vec<_>, Vec<_>) = std::mem::take(&mut st.open).into_iter().partition(|o| ports & midi_port_bit(o.port) != 0);
        st.open = open;
        for o in cut {
            st.bytes = st.bytes.saturating_sub(o.msg.len());
            st.dropped = st.dropped.saturating_add(1);
        }
        self.sysex_open.store(open_ports(&st.open), Ordering::Release);
        self.sysex_arriving.fetch_and(!ports, Ordering::Relaxed);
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
    /// the notes they hold through thru have to be released.
    pub(crate) fn take_thru_lost(&self) -> u64 {
        self.thru.lost.swap(0, Ordering::AcqRel)
    }

    /// When `port` last lost input, on the clock of the stamps [`Self::next_thru`] returns: what
    /// the port started up to then is let go of, what it started after is not.
    pub(crate) fn thru_lost_at(&self, port: u8) -> i64 {
        self.thru.lost_at.get(lost_bit(port)).map_or(i64::MIN, |at| at.load(Ordering::Acquire))
    }

    /// A place in the queue for the worker: everything queued so far is before it, whatever is
    /// queued after is not ([`Self::discard_thru_until`]).
    pub(crate) fn thru_mark(&self) -> usize {
        self.thru.events.write.load(Ordering::Acquire)
    }

    /// Worker: drop the events queued before `mark` ([`Self::thru_mark`]) that it has not taken
    /// yet, as a Stop or All MIDI Notes Off that came after them lets go of what they would
    /// start. Those queued after stay.
    pub(crate) fn discard_thru_until(&self, mark: usize) {
        let me = std::thread::current().id();
        let worker = self.thru.waker.lock().unwrap_or_else(PoisonError::into_inner);
        if !worker.as_ref().is_some_and(|t| t.id() == me) {
            return;
        }
        let events = &self.thru.events;
        // Counts wrap, so how far `read` is behind `mark` is read as a signed distance.
        while mark.wrapping_sub(events.read.load(Ordering::Relaxed)).cast_signed() > 0 && events.pop().is_some() {}
    }

    /// Worker: `bytes` is about to go out on the output port `output`, from `sender`. The same
    /// message arriving within [`ECHO_WINDOW_US`] on an input that is the same device
    /// ([`same_midi_device`]) is its echo, once. An input of another device is never taken for
    /// an echo, whatever it sends. Nothing is kept for an output that is no input's device.
    ///
    /// The record is made before the message leaves, as its echo may be back before the send
    /// returns. The number it returns goes to [`Self::unsent`] when the port refuses the message.
    /// None when nothing was kept.
    ///
    /// Every send within the window keeps its record, up to [`SENT_KEPT`]. Past that the oldest
    /// goes, and its device is marked: what comes back from it within the window and matches no
    /// record is taken for the echo of that one ([`Self::echo_of`]), so a burst bigger than the
    /// record cannot be sent on in a loop.
    pub(crate) fn sent(&self, output: &str, bytes: &[u8], sender: SentBy) -> Option<Reserved> {
        let key = echo_key(bytes)?;
        let ports = &self.ports;
        let named = (0..MAX_MIDI_PORTS).filter_map(|i| ports.name(u8::try_from(i).ok()?)).any(|input| same_midi_device(input, output));
        let now = self.now();
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        if !named && !sent.inputs.iter().any(|input| same_midi_device(input, output)) {
            return None;
        }
        let out = match sent.outputs.iter().position(|o| o == output) {
            Some(i) => i,
            None => {
                sent.outputs.push(output.to_owned());
                sent.outputs.len() - 1
            }
        };
        let out = u16::try_from(out).unwrap_or(u16::MAX);
        while sent.recent.front().is_some_and(|&(at, ..)| now.saturating_sub(at) > ECHO_WINDOW_US) {
            sent.recent.pop_front();
        }
        if sent.recent.len() >= SENT_KEPT
            && let Some((at, _, dropped, ..)) = sent.recent.pop_front()
        {
            match sent.saturated.iter_mut().find(|(o, _)| *o == dropped) {
                Some((_, last)) => *last = (*last).max(at),
                None => sent.saturated.push((dropped, at)),
            }
        }
        let number = sent.next;
        sent.next = number.wrapping_add(1);
        sent.recent.push_back((now, key, out, sender, number));
        Some(Reserved(number))
    }

    /// Worker: the message reserved as `reserved` ([`Self::sent`]) did not go out. Its record is
    /// taken back, unless an input already used it up: then it was another message's echo, and
    /// nothing is left of it to take back. A record of another message with the same bytes stays.
    pub(crate) fn unsent(&self, reserved: Option<Reserved>) {
        let Some(Reserved(number)) = reserved else { return };
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = sent.recent.iter().position(|&(.., n)| n == number) {
            sent.recent.remove(i);
        }
    }

    /// The input device `name` is opened, whether or not the port table has a slot for it
    /// ([`MidiPorts::assign`]): outputs of the same device are watched for its echo. False when
    /// the room for such names is full: the device then has no identity here, and
    /// [`Self::receive_while_open_as`] is not to name it.
    #[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) fn input_device(&self, name: &str) -> bool {
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        if sent.inputs.iter().any(|n| n == name) {
            return true;
        }
        if sent.inputs.len() >= INPUT_DEVICES {
            return false;
        }
        sent.inputs.push(name.to_owned());
        true
    }

    /// Whether `bytes`, just arrived from the input `input` (its name), is the echo of a message
    /// sent lately to an output of the same device, and who sent that. An echo found is used up:
    /// a second copy is not one.
    fn echo_of(&self, input: Option<&str>, bytes: &[u8]) -> Option<SentBy> {
        let key = echo_key(bytes)?;
        let input = input?;
        let now = self.now();
        let mut sent = self.thru.sent.lock().unwrap_or_else(PoisonError::into_inner);
        let Sent { recent, outputs, saturated, .. } = &mut *sent;
        let found = recent.iter().position(|&(at, k, out, ..)| {
            k == key
                && (0..=ECHO_WINDOW_US).contains(&now.saturating_sub(at))
                && outputs.get(usize::from(out)).is_some_and(|o| same_midi_device(input, o))
        });
        let sender = match found {
            Some(i) => recent.remove(i).map(|(.., sender, _)| sender)?,
            // A record of this device was dropped lately: this may be what it was for. Not sent
            // on, as that could loop; still played and recorded.
            None if saturated.iter().any(|&(out, at)| {
                (0..=ECHO_WINDOW_US).contains(&now.saturating_sub(at)) && outputs.get(usize::from(out)).is_some_and(|o| same_midi_device(input, o))
            }) =>
            {
                SentBy::Clips
            }
            None => return None,
        };
        self.thru.echoes.fetch_add(1, Ordering::Relaxed);
        Some(sender)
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
        // What the port held is released with the loss.
        for w in self.keys_down.iter().skip(lost_bit(port) * KEY_WORDS).take(KEY_WORDS) {
            w.store(0, Ordering::Relaxed);
        }
        if let Some(p) = self.pedal_down.get(lost_bit(port)) {
            p.store(0, Ordering::Relaxed);
        }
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

    /// Events lost to a full live playback queue, including pending events cleared for its ports.
    pub fn unplayed(&self) -> u64 {
        self.unplayed.load(Ordering::Relaxed)
    }

    pub(crate) fn count_unplayed(&self, count: usize) {
        self.unplayed.fetch_add(count as u64, Ordering::Relaxed);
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
        #[cfg(test)]
        if let Some(sent) = self.on_next.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            sent();
        }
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
    /// the time `arrived` (when the loss happened, [`Self::lost_at`]): the MIDI Keyboard window's
    /// port lost at the time the window was closed is recorded as that.
    pub(crate) fn record_lost(&self, at: Samples, arrived: i64, lost: u64) {
        // The top bit stands for the ports without an index: that is any of them.
        if lost >> 63 != 0 {
            self.record_entry(at, arrived, lost_entry(u8::MAX));
            return;
        }
        for port in (0..63u8).filter(|p| lost & midi_port_bit(*p) != 0) {
            let closed_at = self.keyboard_closed_at.load(Ordering::Acquire);
            let closed = closed_at != i64::MIN && arrived == closed_at && u16::from(port) == self.keyboard_port.load(Ordering::Acquire);
            let entry = if closed {
                pack(&LiveMidi { offset: 0, port, status: RecordedMidi::LOST, data1: RecordedMidi::WINDOW_CLOSED, data2: 0, echo: false })
            } else {
                lost_entry(port)
            };
            self.record_entry(at, arrived, entry);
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
        self.begin_pass_since(start, self.now(), false);
    }

    /// A pass that starts the transport at `start` (`i64::MIN`: it runs already, or starts with
    /// an event) and keeps what arrives `since` on; `on_event`: it was begun by an event.
    fn begin_pass_since(&self, start: i64, since: i64, on_event: bool) {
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
        self.pass_begin.store(since, Ordering::Release);
        self.pass_on_event.store(on_event, Ordering::Release);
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

    /// UI thread: Wait for Note. Until [`Self::stop_waiting`], note the first event of a kind in
    /// `kinds` (a bit per status nibble, `1 << (status >> 4 & 7)`) that arrives from a port in
    /// `ports[channel]` ([`midi_port_bit`]): [`Self::waited_event`] says when. A note-off (or a
    /// note-on of velocity 0) never counts: it is the release of a key pressed before. Called
    /// again with other inputs (a track's input changed, a device came or went), it keeps an
    /// event already noted.
    pub fn wait_for_event(&self, ports: [u64; 16], kinds: u32) {
        for (slot, p) in self.wait_ports.iter().zip(ports) {
            slot.store(p, Ordering::Release);
        }
        self.wait_kinds.store(kinds, Ordering::Release);
    }

    /// UI thread: stop waiting for an event, and forget one that came. Under the lock a device
    /// thread notes the event in: one that matched the old wait is noted before this and
    /// forgotten here, or arrives after and finds nothing waited for.
    pub fn stop_waiting(&self) {
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        self.wait_kinds.store(0, Ordering::Release);
        for slot in &self.wait_ports {
            slot.store(0, Ordering::Release);
        }
        self.waited.store(i64::MAX, Ordering::Release);
    }

    /// When the first event that [`Self::wait_for_event`] waits for arrived, on the clock of the
    /// stamps ([`Self::now_micros`]); `None` while none has.
    pub fn waited_event(&self) -> Option<i64> {
        Some(self.waited.load(Ordering::Acquire)).filter(|at| *at != i64::MAX)
    }

    /// Whether a message from `port` starts the pass that waits for one.
    fn starts_waiting_pass(&self, port: u8, status: u8, data2: u8) -> bool {
        let kinds = self.wait_kinds.load(Ordering::Acquire);
        let kind = status >> 4;
        let release = kind == 0x8 || (kind == 0x9 && data2 == 0);
        kinds & (1 << (kind & 7)) != 0
            && !release
            && self.wait_ports.get(usize::from(status & 0x0F)).is_some_and(|p| p.load(Ordering::Acquire) & midi_port_bit(port) != 0)
    }

    /// The clock the events are stamped with, in microseconds.
    pub fn now_micros(&self) -> i64 {
        self.now()
    }

    /// UI thread: [`Self::begin_pass`] for a pass from stop that started with an event that
    /// arrived at `at` ([`Self::waited_event`]): that event and what came after it belong to the
    /// pass. The audio thread holds them until the transport starts ([`crate::Player::play_from_event`]),
    /// which places them by their time after `at`.
    pub fn begin_pass_on_event(&self, at: i64) {
        self.begin_pass_since(i64::MIN, at.min(self.now()), true);
    }

    /// Audio thread: whether the pass last begun was begun by an event ([`Self::begin_pass_on_event`])
    /// and its start command has not been read yet.
    pub(crate) fn event_pass_pending(&self) -> bool {
        self.begin_pending() && self.pass_on_event.load(Ordering::Acquire)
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
        Self::open_with_feed(disabled, Arc::new(MidiFeed::default()))
    }

    /// Install mixer routes before opening ports, including the first callback on startup.
    pub fn open_with_feed(disabled: Vec<String>, feed: Arc<MidiFeed>) -> MidiInputs {
        let mut m = MidiInputs {
            feed,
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
            // Only one that holds a key or pedal is marked: a take would be reported incomplete
            // for one that held nothing. A connection closed by the scan has been marked already
            // when it held something (its keys are let go of with that).
            let port = self.feed.ports().assign(gone);
            if self.feed.holds(port) {
                self.feed.port_lost(port);
            }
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

/// The port list from `list`, read again up to `tries` more times (after `pause`) while it lacks
/// the port of a connection in `open` that nothing reported gone (`lost` says `None`). A driver
/// that rebuilds its port list when one of its ports is removed can leave the others out for a
/// moment; taken for unplugged, they would be closed and opened again only at the next scan,
/// losing what is played meanwhile. A port reported gone, or still missing after the tries, goes
/// as before. Returns the list and the identities of the open ports that were missing and are
/// back: their driver may have created them again, so they are to be opened again now.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn list_steady<C, P>(
    open: &[(String, String, Gate, C)],
    lost: impl Fn(&C) -> Option<Gone>,
    tries: u32,
    mut list: impl FnMut() -> Vec<P>,
    identity: impl Fn(&P) -> &str,
    mut pause: impl FnMut(),
) -> (Vec<P>, Vec<String>) {
    let missing = |found: &[P]| -> Vec<String> {
        open.iter()
            .filter(|(id, _, _, c)| lost(c).is_none() && !found.iter().any(|p| identity(p) == id.as_str()))
            .map(|(id, ..)| id.clone())
            .collect()
    };
    let mut found = list();
    let mut still = missing(&found);
    // Missing from any listing: one that left out a port the one before had is as telling.
    let mut ever = still.clone();
    for _ in 0..tries {
        if still.is_empty() {
            break;
        }
        pause();
        found = list();
        still = missing(&found);
        for id in &still {
            if !ever.contains(id) {
                ever.push(id.clone());
            }
        }
    }
    let back = ever.into_iter().filter(|id| !still.contains(id) && found.iter().any(|p| identity(p) == id.as_str())).collect();
    (found, back)
}

/// Close the connections in `open` whose identity is in `ids` (ports left out of the list for a
/// moment, opened again in the same scan): each is shut off, and marked as having lost its input
/// only when it holds a key or pedal ([`MidiFeed::holds`]), as a take would be reported incomplete
/// for it otherwise.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn retire_ids<C>(open: &mut Vec<(String, String, Gate, C)>, ids: &[String], feed: &MidiFeed) {
    if ids.is_empty() {
        return;
    }
    let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(open).into_iter().partition(|(id, ..)| ids.contains(id));
    *open = keep;
    for (_, name, gate, connection) in gone {
        let port = feed.ports().assign(&name);
        // Shut off first, then asked what it holds: nothing it sends gets in after that.
        feed.shut_off_connection(&gate, port, false);
        feed.not_reopened(port);
        drop(connection);
    }
}

/// How a connection was found to hear nothing more ([`retire_lost`]).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gone {
    /// The system reported its port's device removed.
    Removed,
    /// Its driver dropped it, without a removal being reported.
    Dropped,
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
impl Gone {
    fn says(self) -> &'static str {
        match self {
            Gone::Removed => "the system reported its device removed",
            Gone::Dropped => "its driver closed the connection",
        }
    }
}

/// Close the connections in `open` whose device went away since they were opened, as `lost` says
/// (how, or `None` for one still alive), whether or not their port is listed now, telling `feed`
/// that each of those ports lost its input as [`retire`] does. A port that was removed and created
/// again between two scans is listed the same way by both: without this its old connection stays,
/// hears nothing, and no later scan sees a change (#1890). The caller then takes their identities
/// out of `seen` ([`LostStreaks`]), so that [`close_all_for_new`] takes a port that is listed again
/// for a new one. Returns `(identity, name, why)` of each connection closed.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn retire_lost<C>(open: &mut Vec<(String, String, Gate, C)>, lost: impl Fn(&C) -> Option<Gone>, feed: &MidiFeed) -> Vec<(String, String, Gone)> {
    let mut out = Vec::new();
    let mut keep = Vec::with_capacity(open.len());
    for (identity, name, gate, connection) in std::mem::take(open) {
        match lost(&connection) {
            None => keep.push((identity, name, gate, connection)),
            Some(why) => {
                feed.close_port(&gate, feed.ports().assign(&name));
                drop(connection);
                out.push((identity, name, why));
            }
        }
    }
    *open = keep;
    out
}

/// How many scans in a row found a port's connection dropped by its driver ([`Gone::Dropped`]), at
/// most this many of which close every input so that it is opened again as a new port; after that
/// only its own connection is opened again, until a scan finds it working or its device reported
/// removed. A removal reported by the system always reopens every input: the port was created
/// again, and on Windows is heard only so.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
const LOST_REOPENS_ALL: u32 = 3;

/// The ports whose connection the last scans found dropped by its driver ([`retire_lost`]), with
/// how many scans in a row did. A driver that drops a connection again as soon as it is opened
/// would otherwise close every input at every scan, and with them the notes held on the others
/// when reopening them is slow.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Debug, Default)]
struct LostStreaks(Vec<(String, u32)>);

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
impl LostStreaks {
    /// Take in the identities a scan found `lost` and how, and take out of `seen` those whose port
    /// is to be opened again as a new one (closing every input first). Returns the identities whose
    /// streak just went past [`LOST_REOPENS_ALL`], to say so once.
    fn note(&mut self, lost: &[(String, Gone)], seen: &mut Vec<String>) -> Vec<String> {
        self.0.retain(|(id, _)| lost.iter().any(|(l, how)| l == id && *how == Gone::Dropped));
        let mut past = Vec::new();
        for (id, how) in lost {
            if *how == Gone::Removed {
                seen.retain(|s| s != id);
                continue;
            }
            let n = match self.0.iter_mut().find(|(s, _)| s == id) {
                Some((_, n)) => {
                    *n = n.saturating_add(1);
                    *n
                }
                None => {
                    self.0.push((id.clone(), 1));
                    1
                }
            };
            if n <= LOST_REOPENS_ALL {
                seen.retain(|s| s != id);
            } else if n == LOST_REOPENS_ALL + 1 {
                past.push(id.clone());
            }
        }
        past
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
/// a listed port is to be opened (switched on, and usable). Whenever a port is new,
/// `hold_outputs` closes the process's MIDI output connections, input or not, until what it
/// returns is dropped (on Windows an open output handle keeps a port that came back as silent as
/// an input handle does). `force` closes them all although no port is new (an output handle may
/// have been open when they were last opened). Returns when the inputs were shut off, if any was (after the wait for
/// the outputs: [`Reopening`] measures from then), and the hold.
///
/// The ports closed here are opened again by the same scan, under the same names, so they keep
/// their places in the feed: the keys held through them stay held, and their new connections
/// release them. Plugging in one device does not cut off a chord held on another, as long as the
/// reopen is quick and the port is told apart by more than its place ([`Reopening`]). A port that
/// does not open again loses its input then ([`MidiInputs::rescan`] releases what it holds).
/// What the old connections deliver until they are closed goes on as usual: dropping a WinMM
/// connection waits for a message being passed on, and the new ones are opened only after.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn close_all_for_new<C, H>(
    open: &mut Vec<(String, String, Gate, C)>,
    seen: &[String],
    listed: &[(String, String)],
    wanted: impl Fn(usize) -> bool,
    force: bool,
    feed: &MidiFeed,
    hold_outputs: impl FnOnce() -> H,
) -> (Option<std::time::Instant>, Option<H>) {
    let new = force || listed.iter().enumerate().any(|(i, (id, _))| !seen.contains(id) && !open.iter().any(|(o, ..)| o == id) && wanted(i));
    if !new {
        return (None, None);
    }
    // The MIDI outputs' connections are handles of the process too: they are closed first,
    // whether or not an input is open, and opened again when the hold is dropped, after the
    // inputs.
    let held = hold_outputs();
    if open.is_empty() {
        return (None, Some(held));
    }
    // Every connection is shut off first (its unfinished SysEx goes, its held keys stay), then
    // all are dropped (closed): none is open when the new port is opened. The inputs hear nothing
    // from here on: what [`Reopening`] measures starts now, after the wait for the outputs.
    let shut = std::time::Instant::now();
    for (_, name, gate, _) in open.iter() {
        feed.shut_off_to_reopen(gate, feed.ports().assign(name));
    }
    open.clear();
    (Some(shut), Some(held))
}

/// How long an input closed by [`close_all_for_new`] may stay without a connection while the
/// notes held through it are kept. A key released in that time is not heard, so an input opened
/// again later than this has what it holds released first.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
const REOPEN_KEEPS_NOTES: std::time::Duration = std::time::Duration::from_millis(20);

/// The inputs [`close_all_for_new`] closed, `(identity, name)`, while they are opened again.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
struct Reopening {
    closed: Vec<(String, String)>,
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
impl Reopening {
    /// Before any input opens again: release what the inputs told apart only by their place
    /// among ports of one name (an identity starting with `#`, Windows ports without an
    /// interface path) hold. A port of that name listed before them takes their identities and
    /// names, so the device behind a name may have changed, and its releases would come under
    /// another name.
    fn start(closed: Vec<(String, String)>, feed: &MidiFeed) -> Reopening {
        for (_, name) in closed.iter().filter(|(identity, _)| identity.starts_with('#')) {
            let port = feed.ports().assign(name);
            if feed.holds(port) {
                feed.port_lost(port);
            }
        }
        Reopening { closed }
    }

    /// Just before the input `name` opens again, `elapsed` after the inputs were closed: when it
    /// was one of them and has been without a connection longer than [`REOPEN_KEEPS_NOTES`],
    /// release what it holds now, before its new connection delivers anything. Returns whether
    /// it did.
    fn before_open(&self, name: &str, elapsed: std::time::Duration, feed: &MidiFeed) -> bool {
        let kept = self.closed.iter().any(|(identity, n)| n == name && !identity.starts_with('#'));
        let port = feed.ports().assign(name);
        // Nothing held: nothing to release, and the take loses nothing.
        if !kept || elapsed <= REOPEN_KEEPS_NOTES || !feed.holds(port) {
            return false;
        }
        feed.port_lost(port);
        true
    }

    /// The input `name` has its new connection, behind its `gate`; the inputs were closed at
    /// `began`: release what it holds when it was without a connection too long
    /// ([`Self::before_open`]), then let its connection be heard. Nothing the new connection sends
    /// gets in before the release, so no loss is marked after a new message. The time without a
    /// connection is read once the admission holds the queue's lock, so a wait for that lock
    /// counts too. Returns whether it released.
    fn admit(&self, name: &str, began: std::time::Instant, gate: &AtomicBool, missed: &AtomicBool, feed: &MidiFeed) -> bool {
        feed.admit(gate, || {
            let elapsed = began.elapsed();
            // A message the new connection delivered before this was turned away: it may have
            // been a release, so the notes it holds are not kept, however quick the reopen.
            let elapsed = if missed.load(Ordering::Acquire) { elapsed.max(REOPEN_KEEPS_NOTES * 2) } else { elapsed };
            self.before_open(name, elapsed, feed)
        })
    }

    /// After the scan has opened what it could: an input that was closed and did not open again
    /// lost its input. This scan says so itself, as the caller may take its answer late (it runs
    /// on the MIDI thread) and no longer see the input as open before it.
    fn finish<C>(&self, open: &[(String, String, Gate, C)], feed: &MidiFeed) {
        for (_, name) in self.closed.iter().filter(|(identity, _)| !open.iter().any(|(o, ..)| o == identity)) {
            feed.not_reopened(feed.ports().assign(name));
        }
    }
}

/// The identities the next scan does not treat as new ([`close_all_for_new`]'s `seen`), after a
/// scan that listed `listed` and kept the connections in `open`. A port counts as seen once no
/// connection opened before it appeared is open any more: it was listed before (`seen`), it is
/// open, or nothing is open: no input, and no other handle unless `others_closed` (the MIDI
/// outputs' connections, which may be open unless this scan holds them closed). A port that
/// appears while switched off (or unusable) and while other connections stay open is left out, so
/// that switching it on later still closes those first; on Windows its new connection would
/// otherwise hear nothing (#1890).
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn settled<C>(seen: &[String], listed: &[(String, String)], open: &[(String, String, Gate, C)], others_closed: bool) -> Vec<String> {
    let nothing_open = open.is_empty() && others_closed;
    listed.iter().map(|(id, _)| id).filter(|id| nothing_open || seen.contains(id) || open.iter().any(|(o, ..)| o == *id)).cloned().collect()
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
    use super::{ANSWER_LIMIT, FailedPorts, Found, Gate, Gone, MidiFeed, MidiPort, Scan, Worker, assign_names};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    /// How many times a scan reads the port list again while it lacks an open port that nothing
    /// reported gone, and how long it waits before each (`list_steady`).
    const RELIST_TRIES: u32 = 3;
    const RELIST_PAUSE: std::time::Duration = std::time::Duration::from_millis(50);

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
        /// The ports whose connection the last scans found lost.
        lost: super::LostStreaks,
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

        /// The ports there are. SoundCraft's own ALSA ports are left out ([`super::offered_port`]).
        /// On Windows the list is read again when it lacks an open port that nothing reported
        /// gone (`list_steady`): a driver can leave its other ports out for a moment while one of
        /// them is removed. A port that was left out and is back may have been created again: its
        /// old connection is closed, and it is opened again as a new one in this scan.
        fn list(&mut self, scanner: &sys::Scanner, feed: &MidiFeed) -> Vec<sys::Port> {
            let list = || scanner.ports().into_iter().filter(|p| super::offered_port(&p.raw)).collect::<Vec<sys::Port>>();
            let tries = if sys::REOPEN_ALL_FOR_NEW { RELIST_TRIES } else { 0 };
            let mut reads = 0;
            let (found, back) = super::list_steady(
                &self.open,
                sys::lost,
                tries,
                list,
                |p: &sys::Port| p.identity.as_str(),
                || {
                    reads += 1;
                    std::thread::sleep(RELIST_PAUSE);
                },
            );

            if reads > 0 {
                log::info!("MIDI input: the port list lacked an open input that was not reported gone; read it again {reads} time(s)");
            }
            for (_, name, ..) in self.open.iter().filter(|(id, ..)| back.contains(id)) {
                log::info!("MIDI input {name}: left out of the port list for a moment; it is opened again");
            }
            super::retire_ids(&mut self.open, &back, feed);
            self.seen.retain(|id| !back.contains(id));
            found
        }

        fn sync_inner(&mut self, disabled: &[String], feed: &Arc<MidiFeed>) -> Result<Vec<MidiPort>, String> {
            let scanner = match self.scanner.take() {
                Some(s) => s,
                None => sys::Scanner::new()?,
            };
            let found = self.list(&scanner, feed);
            let listed: Vec<(String, String)> = found.iter().map(|p| (p.identity.clone(), p.raw.clone())).collect();
            let names = assign_names(&mut self.names, &listed);
            self.scanner = Some(scanner);
            // A connection whose device went away is closed, even when its port is listed again
            // (removed and created again since the last scan, faster than scans come): it hears
            // nothing more. Its port, when it is to be opened, is opened again below as a new one.
            let lost = super::retire_lost(&mut self.open, sys::lost, feed);
            let ids: Vec<(String, Gone)> = lost.iter().map(|(identity, _, how)| (identity.clone(), *how)).collect();
            let past = self.lost.note(&ids, &mut self.seen);
            for (identity, name, how) in &lost {
                let why = how.says();
                if past.contains(identity) {
                    log::warn!(
                        "MIDI input {name}: its connection was lost at every scan ({why}); only it is opened again from now on, not every input"
                    );
                } else if !self.seen.contains(identity) && listed.iter().any(|(id, _)| id == identity) {
                    log::info!("MIDI input {name}: its device went away and is back ({why}); every input is opened again");
                } else if !listed.iter().any(|(id, _)| id == identity) {
                    log::info!("MIDI input {name}: its device went away ({why})");
                }
            }
            // A connection belongs to its port, not to a name: it stays while that port is there
            // and switched on, and no other port takes it over.
            // One that goes says so, before anything is opened: a device replugged between two
            // scans comes back under the same name, and its old connection's releases never
            // come. What the new connection sends is stamped after this and is kept. Dropping
            // the old connection closes it before the port is opened again (on Windows that
            // matters: a new handle to a port hears nothing while an old one is open).
            super::retire(&mut self.open, &listed, disabled, feed);
            let mut reopened = None;
            // The MIDI outputs, closed while the inputs open: let go of after they are open.
            let mut outputs = None;
            if sys::REOPEN_ALL_FOR_NEW {
                let wanted = |i: usize| names.get(i).is_some_and(|n| !disabled.contains(n)) && found.get(i).is_some_and(|p| !sys::is_stuck(p));
                let closing: Vec<(String, String)> = self.open.iter().map(|(identity, name, ..)| (identity.clone(), name.clone())).collect();
                // An output handle may have been open while the inputs last opened again (an
                // output being opened settled after they stopped waiting): every input is opened
                // again, as for a new port.
                let force = sys::outputs_settled_late();
                let (shut, held) = super::close_all_for_new(&mut self.open, &self.seen, &listed, wanted, force, feed, sys::hold_outputs);
                outputs = held;
                if let Some(began) = shut {
                    if force {
                        log::info!("MIDI input: a MIDI output settled after the inputs opened again; every input is opened again");
                    } else {
                        log::info!("MIDI input: a port was added; every input is opened again so that it is heard");
                    }
                    reopened = Some((began, super::Reopening::start(closing, feed)));
                }
            }
            // On Windows the MIDI outputs may be open, unless this scan holds them closed.
            self.seen = super::settled(&self.seen, &listed, &self.open, !sys::REOPEN_ALL_FOR_NEW || outputs.is_some());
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
                        Ok((gate, missed, c)) => {
                            // Heard from now on. An input opened again is first released when it was
                            // without a connection too long, opening included: nothing it sends
                            // through the new connection gets in before that is decided.
                            match &reopened {
                                Some((began, reopening)) => {
                                    if reopening.admit(&name, *began, &gate, &missed, feed) {
                                        log::info!(
                                            "MIDI input {name}: opened again {:?} after it was closed; the notes held on it are released",
                                            began.elapsed()
                                        );
                                    }
                                }
                                None => gate.store(true, std::sync::atomic::Ordering::Release),
                            }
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
            if let Some((_, reopening)) = &reopened {
                reopening.finish(&self.open, feed);
            }
            // The inputs are open: the MIDI outputs open again.
            sys::let_outputs_open(outputs);
            Ok(out)
        }
    }

    fn connect(name: &str, port: &sys::Port, feed: &Arc<MidiFeed>) -> Result<(Gate, Gate, sys::Connection), String> {
        let index = feed.ports().assign(name);
        feed.port_opening(index);
        let unheard = super::unheard(name, index);
        let feed = Arc::clone(feed);
        // Not heard until the scan says so (`sync_inner`): an input opened again may first have
        // what it holds released. A message turned away meanwhile is noted (`missed`): it may have
        // been a release.
        let gate: Gate = Arc::new(AtomicBool::new(false));
        let missed = Arc::new(AtomicBool::new(false));
        let (open, turned_away) = (Arc::clone(&gate), Arc::clone(&missed));
        // A port the table has no slot for ([`MidiPorts::assign`]) still has its name for the
        // echo check. When even that room is full it has none, and thru does not take its input.
        let device = (index == u8::MAX && feed.input_device(name)).then(|| name.to_owned());
        let connection = sys::connect(port, move |bytes| {
            if !open.load(std::sync::atomic::Ordering::Acquire) {
                turned_away.store(true, std::sync::atomic::Ordering::Release);
            }
            if !unheard {
                match &device {
                    Some(device) => feed.receive_while_open_as(&open, index, device, bytes),
                    None => feed.receive_while_open(&open, index, bytes),
                }
            }
        })?;
        Ok((gate, missed, connection))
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

        /// A connection whose port goes away is closed when the port leaves the list.
        pub(super) fn lost(_connection: &Connection) -> Option<super::Gone> {
            None
        }

        /// Nothing to close: the inputs are never all opened again here (`REOPEN_ALL_FOR_NEW`).
        pub(super) fn hold_outputs() {}

        pub(super) fn let_outputs_open(_held: Option<()>) {}

        pub(super) fn outputs_settled_late() -> bool {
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

        /// A connection whose port goes away is closed when the port leaves the list.
        pub(super) fn lost(_connection: &Connection) -> Option<super::Gone> {
            None
        }

        /// Nothing to close: the inputs are never all opened again here (`REOPEN_ALL_FOR_NEW`).
        pub(super) fn hold_outputs() {}

        pub(super) fn let_outputs_open(_held: Option<()>) {}

        pub(super) fn outputs_settled_late() -> bool {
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
        /// of its name without one and a generation of that name; see `soundcraft_winmm_midi::Port`),
        /// with its name.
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

        /// Close every MIDI output connection of the process until what this returns is dropped,
        /// waiting a moment for them to close (`close_all_for_new`).
        pub(super) fn hold_outputs() -> crate::sync_output::OutputHold {
            // The scan runs on the MIDI thread: a long wait makes its answer late, not the caller.
            let (hold, all) = crate::sync_output::hold_outputs(std::time::Duration::from_millis(500));
            if !all {
                log::warn!("MIDI input: a MIDI output did not close in time; an input opened again now may stay silent");
            }
            hold
        }

        /// Whether an output was still being opened when the inputs last opened again, and has
        /// settled since: they are to be opened again.
        pub(super) fn outputs_settled_late() -> bool {
            crate::sync_output::outputs_settled_late()
        }

        /// Let go of the hold of `hold_outputs`: the outputs open again.
        pub(super) fn let_outputs_open(held: Option<crate::sync_output::OutputHold>) {
            drop(held);
        }

        /// Whether the connection's device went away, and how that was found.
        pub(super) fn lost(connection: &Connection) -> Option<super::Gone> {
            connection.lost().map(|how| match how {
                soundcraft_winmm_midi::Lost::DriverClosed => super::Gone::Dropped,
                soundcraft_winmm_midi::Lost::Removed => super::Gone::Removed,
            })
        }

        pub(super) fn connect(port: &Port, on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<Connection, String> {
            // No SysEx buffers are queued. A device that goes away (or a virtual MIDI driver that
            // drops every handle when one of its ports is removed or created) does not give them
            // back: `midiInClose` then fails with MIDIERR_STILLPLAYING for good, the handle stays
            // open, and the port is not heard again until SoundCraft restarts, nor, on the same
            // driver, any port that comes back. So SysEx is not received on Windows, as before
            // SysEx recording; clock and active sensing arrive and are dropped by the feed.
            soundcraft_winmm_midi::Input::open(&port.port, false, Box::new(on_message))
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

    /// The contract a scan that reopens every input keeps on the MIDI thread (`close_all_for_new`
    /// with the hold of the MIDI outputs, released by the same scan): answered too late for the
    /// caller, it still lets the outputs open again and leaves no input shut, whether or not its
    /// answer is ever taken.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_late_scan_lets_go_of_the_outputs_and_opens_the_inputs_again() {
        struct Hold(Arc<AtomicBool>);
        impl Drop for Hold {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let outputs_held = Arc::new(AtomicBool::new(false));
        let (inputs_tx, inputs_rx) = channel::<usize>();
        let held = Arc::clone(&outputs_held);
        let worker = Worker::start(Duration::from_millis(20), move || {
            let feed = MidiFeed::default();
            move |_: Scan| {
                let id = |a: &str| (a.to_string(), a.to_string());
                let mut open = vec![("syn".to_string(), "syn".to_string(), Arc::new(AtomicBool::new(true)), ())];
                let listed = [id("syn"), id("kb")];
                let (_, hold) = close_all_for_new(
                    &mut open,
                    &["syn".to_string()],
                    &listed,
                    |_| true,
                    false,
                    &feed,
                    || {
                        held.store(true, Ordering::Release);
                        Hold(Arc::clone(&held))
                    },
                );
                // Opening takes longer than the caller waits.
                std::thread::sleep(Duration::from_millis(80));
                for (id, name) in &listed {
                    open.push((id.clone(), name.clone(), Arc::new(AtomicBool::new(true)), ()));
                }
                drop(hold);
                let _ = inputs_tx.send(open.len());
                Ok(Vec::new())
            }
        });
        let mut worker = worker.unwrap();
        assert!(worker.ask(&[], false).is_none(), "not answered in time");
        assert_eq!(inputs_rx.recv_timeout(Duration::from_secs(5)), Ok(2), "both inputs are open again");
        assert!(!outputs_held.load(Ordering::Acquire), "the outputs are let go of with the scan, not with its answer");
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
        // A long message comes in pieces (as `soundcraft-winmm-midi` hands it over, 1 KiB at a time), with a clock byte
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
    fn a_sysex_placeholder_keeps_its_full_index_alongside_echo_marked_notes() {
        let feed = MidiFeed::default();
        let port = feed.ports().assign("DIN");
        feed.set_clock(1);
        feed.begin_pass();
        for _ in 0..128 {
            feed.receive(port, &[0xF0, 0x01, 0xF7]);
        }
        feed.sent("DIN", &[0x90, 60, 100], SentBy::Clips);
        feed.receive(port, &[0x90, 60, 100]);
        feed.receive(port, &[0xF0, 0x02, 0xF7]);
        let (events, sysex) = record_all(&feed);
        assert_eq!(sysex.messages.last().unwrap(), &[0xF0, 0x02, 0xF7]);
        assert!(events[128].echo);
        assert!(!events[129].echo);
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

    /// A port that is shut off while its connection is still open sends no SysEx into the take either, and what it
    /// had begun is not finished by what comes once it is on again.
    #[test]
    fn a_port_that_is_shut_off_sends_no_sysex() {
        let f = MidiFeed::default();
        f.begin_pass();
        let open = AtomicBool::new(true);
        f.receive_while_open(&open, 0, &[0xF0, 0x01]);
        f.receive_while_open(&open, 1, &[0xF0, 0x11]);
        f.shut_off(midi_port_bit(0));
        assert_eq!(f.take_sysex_dropped(), 1, "the message it had begun");
        let before = f.activity().0;
        f.receive_while_open(&open, 0, &[0x02, 0xF7]);
        f.receive_while_open(&open, 0, &[0xF0, 0x03, 0xF7]);
        assert_eq!((f.activity().0, f.take_sysex_dropped()), (before, 0));
        f.receive_while_open(&open, 1, &[0x12, 0xF7]);
        f.shut_off(0);
        f.receive_while_open(&open, 0, &[0x04, 0xF7]);
        f.receive_while_open(&open, 0, &[0xF0, 0x05, 0xF7]);
        assert_eq!(record_all(&f).1.messages, [vec![0xF0, 0x11, 0x12, 0xF7], vec![0xF0, 0x05, 0xF7]]);
        assert_eq!((f.take_sysex_dropped(), f.take_lost()), (0, 0), "a SysEx holds no note");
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
        // A SysEx message whose end never comes, from a cable that is pulled halfway, is over with the next note.
        #[cfg(target_os = "macos")]
        {
            device.send(&[0xF0, 0x7D, 1, 2, 3]).unwrap();
            device.send(&[0x92, 62, 100]).unwrap();
            let heard = until(&mut || feed.activity().1.is_some_and(|e| (e.port, e.status, e.data1) == (index, 0x92, 62)));
            assert!(heard, "the note after it isn't heard: {:?}", feed.activity());
        }
        for other in &others {
            inputs.set_enabled(other, true);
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
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, false, &feed, || ()).0.is_some());
        assert!(open.is_empty(), "no connection is left open when KB is opened");
        // SYN is opened again under its name, so its port keeps its index and the keys held on
        // it are released by its new connection: plugging KB in cuts nothing off.
        assert_eq!(feed.take_lost(), 0, "SYN ({syn}) keeps its notes; KB ({kb}) was released when it went");
        assert!(!syn_gate.load(Ordering::Acquire), "SYN's old connection is shut off before it is dropped");
        // The next scan lists the same ports: nothing is new, nothing is closed.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ()), ("kb-path".to_string(), "KB".to_string(), gate(), ())];
        let seen: Vec<String> = listed.iter().map(|(i, _)| i.clone()).collect();
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, false, &feed, || ()).0.is_some());
        assert_eq!(open.len(), 2);
        // A port listed before that failed to open is not new: the others are not reopened for it
        // at every scan.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, false, &feed, || ()).0.is_some());
        // A new port that is switched off (or cannot be used) is not opened: nothing to close for.
        let seen = ["syn-path".to_string()];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, false, &feed, || ()).0.is_some());
        assert_eq!(open.len(), 1);
        // Nothing open: nothing to close (the first scan).
        let mut none: Vec<(String, String, Gate, ())> = Vec::new();
        let (closed, held) = close_all_for_new(&mut none, &[], &listed, |_| true, false, &feed, || "held");
        assert!(closed.is_none());
        assert_eq!(held, Some("held"), "the MIDI outputs are closed for a new port all the same");
        // Nothing new: the outputs are not touched.
        let seen: Vec<String> = listed.iter().map(|(i, _)| i.clone()).collect();
        assert_eq!(close_all_for_new(&mut none, &seen, &listed, |_| true, false, &feed, || "held"), (None, None));
    }

    #[test]
    fn a_port_left_out_of_the_list_for_a_moment_while_another_is_removed_stays_open() {
        let gate = || Arc::new(AtomicBool::new(true));
        let alive = |c: &Option<Gone>| *c;
        // KB was reported removed; SYN, open, was not.
        let open = vec![("kb".to_string(), "KB".to_string(), gate(), Some(Gone::Removed)), ("syn".to_string(), "SYN".to_string(), gate(), None)];
        // The driver leaves SYN out of the first listing while it removes KB.
        let mut listings = vec![vec!["syn"], vec![]].into_iter();
        let mut pauses = 0;
        let (found, back) = list_steady(&open, alive, 3, || listings.next_back().unwrap_or_default(), |p: &&str| p, || pauses += 1);
        assert_eq!(found, ["syn"], "listed again, SYN is there");
        assert_eq!(back, ["syn"], "and it is opened again in this scan, not closed until the next");
        assert_eq!(pauses, 1);
        // Missing for good: listed again a few times, then it goes as before.
        let mut pauses = 0;
        let (found, back): (Vec<&str>, _) = list_steady(&open, alive, 3, Vec::new, |p: &&str| p, || pauses += 1);
        assert!(found.is_empty() && back.is_empty());
        assert_eq!(pauses, 3);
        // Only KB missing, and it was reported gone: no second look.
        let mut pauses = 0;
        let (_, back) = list_steady(&open, alive, 3, || vec!["syn"], |p: &&str| p, || pauses += 1);
        assert_eq!(pauses, 0);
        assert!(back.is_empty());
    }

    #[test]
    fn a_port_left_out_of_the_list_is_released_only_when_it_holds_something() {
        let feed = MidiFeed::default();
        let (vout, syn) = (feed.ports().assign("VOUT"), feed.ports().assign("SYN"));
        feed.receive(syn, &[0x90, 60, 100]);
        let gate = || Arc::new(AtomicBool::new(true));
        let mut open = vec![("vout".to_string(), "VOUT".to_string(), gate(), ()), ("syn".to_string(), "SYN".to_string(), gate(), ())];
        retire_ids(&mut open, &["vout".to_string(), "syn".to_string()], &feed);
        assert!(open.is_empty(), "both are closed, to be opened again");
        assert_eq!(feed.take_lost(), midi_port_bit(syn), "VOUT ({vout}) held nothing: no loss, no drop in the take");
        assert_eq!(feed.heard.load(Ordering::Acquire) & midi_port_bit(vout), 0, "nothing is left to release for VOUT");
        assert_ne!(feed.closed.load(Ordering::Acquire) & midi_port_bit(vout), 0, "VOUT counts as closed until it opens again");
    }

    #[test]
    fn a_port_missing_only_from_a_later_listing_is_opened_again_too() {
        let gate = || Arc::new(AtomicBool::new(true));
        let alive = |c: &Option<Gone>| *c;
        let open = vec![("a".to_string(), "A".to_string(), gate(), None), ("b".to_string(), "B".to_string(), gate(), None)];
        // A is missing first; the second listing has A but not B; the third has both.
        let mut listings = vec![vec!["a", "b"], vec!["a"], vec!["b"]].into_iter();
        let (found, mut back) = list_steady(&open, alive, 3, || listings.next_back().unwrap_or_default(), |p: &&str| p, || {});
        back.sort();
        assert_eq!(found, ["a", "b"]);
        assert_eq!(back, ["a", "b"], "B was left out by a listing too");
    }

    #[test]
    fn a_listed_port_whose_connection_was_reported_gone_is_opened_again_at_once() {
        // A removal reported for SYN (or its driver closing it) while SYN stays listed: its
        // connection is replaced in the same scan, not at the next one.
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        for (_, mark) in ports.marks.iter().filter(|(m, _)| m == "syn") {
            mark.store(true, Ordering::Release);
        }
        assert_eq!(ports.scan(&mut s, &feed), ["syn"]);
        assert!(s.open.iter().any(|(o, .., c)| o == "syn" && !c.lost.load(Ordering::Acquire)), "SYN has a new connection");
        assert!(ports.heard(&s, "kb"));
    }

    #[test]
    fn an_input_reopened_quickly_that_missed_a_message_is_released() {
        // Reopened within the grace, but its new connection delivered something before it was
        // admitted (turned away): that may have been a key-up, so what it holds goes.
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.receive(syn, &[0x90, 60, 100]);
        let reopening = Reopening::start(vec![("syn-path\u{1f}SYN".to_string(), "SYN".to_string())], &feed);
        let (gate, missed) = (AtomicBool::new(false), AtomicBool::new(true));
        assert!(reopening.admit("SYN", std::time::Instant::now(), &gate, &missed, &feed));
        assert_eq!(feed.take_lost(), midi_port_bit(syn));
        // Nothing missed and quick: kept.
        feed.receive(syn, &[0x90, 61, 100]);
        let (gate, missed) = (AtomicBool::new(false), AtomicBool::new(false));
        assert!(!reopening.admit("SYN", std::time::Instant::now(), &gate, &missed, &feed));
        assert_eq!(feed.take_lost(), 0);
    }

    #[test]
    fn an_input_whose_admission_waits_for_the_queue_counts_the_wait() {
        // Opened again within the grace, but its admission waits for the queue's lock (a device
        // thread or the audio thread holds it) past the grace: a key released meanwhile was not
        // heard, so what it holds goes.
        let feed = Arc::new(MidiFeed::default());
        let syn = feed.ports().assign("SYN");
        feed.receive(syn, &[0x90, 60, 100]);
        let reopening = Arc::new(Reopening::start(vec![("syn-path\u{1f}SYN".to_string(), "SYN".to_string())], &feed));
        let writers = feed.hold_writers().expect("nothing else holds the queue");
        let began = std::time::Instant::now();
        let admission = {
            let (feed, reopening) = (Arc::clone(&feed), Arc::clone(&reopening));
            std::thread::spawn(move || {
                let (gate, missed) = (AtomicBool::new(false), AtomicBool::new(false));
                reopening.admit("SYN", began, &gate, &missed, &feed)
            })
        };
        std::thread::sleep(REOPEN_KEEPS_NOTES * 3);
        drop(writers);
        assert!(admission.join().unwrap(), "the wait for the queue counts as time without a connection");
        assert_eq!(feed.take_lost(), midi_port_bit(syn));
    }

    #[test]
    fn an_input_opened_again_is_heard_only_after_its_release_is_decided() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.receive(syn, &[0x90, 60, 100]);
        let reopening = Reopening::start(vec![("syn-path\u{1f}SYN".to_string(), "SYN".to_string())], &feed);
        // The new connection is open but not heard yet: a key it delivers while opening does
        // not get in, and cannot be taken for one after the loss.
        let gate = AtomicBool::new(false);
        let missed = AtomicBool::new(false);
        feed.receive_while_open(&gate, syn, &[0x90, 62, 100]);
        assert!(std::iter::from_fn(|| feed.next()).all(|(_, e)| e.data1 != 62), "nothing from the new connection before the decision");
        // Opening took long: the loss is marked, then the connection is heard.
        assert!(reopening.admit("SYN", std::time::Instant::now() - REOPEN_KEEPS_NOTES * 3, &gate, &missed, &feed));
        assert_eq!(feed.take_lost(), midi_port_bit(syn));
        feed.receive_while_open(&gate, syn, &[0x90, 64, 100]);
        assert!(std::iter::from_fn(|| feed.next()).any(|(_, e)| e.data1 == 64), "heard after it");
        assert!(feed.holds(syn), "the key pressed after the release is held");
    }

    #[test]
    fn an_input_closed_to_reopen_that_does_not_open_again_is_released_by_the_scan() {
        let feed = MidiFeed::default();
        let (syn, pad) = (feed.ports().assign("SYN"), feed.ports().assign("PAD"));
        feed.receive(syn, &[0x90, 60, 100]);
        let closed = vec![("syn-path\u{1f}SYN".to_string(), "SYN".to_string()), ("pad-path\u{1f}PAD".to_string(), "PAD".to_string())];
        let reopening = Reopening::start(closed, &feed);
        // Neither opened again (the driver refused): SYN's held key is released by the scan
        // itself; PAD held nothing and is not marked.
        let open: Vec<(String, String, Gate, ())> = Vec::new();
        reopening.finish(&open, &feed);
        assert_eq!(feed.take_lost(), midi_port_bit(syn), "PAD ({pad}) is not marked");
        // One that opened again is left to its new connection.
        feed.receive(syn, &[0x90, 61, 100]);
        let open = vec![("syn-path\u{1f}SYN".to_string(), "SYN".to_string(), Arc::new(AtomicBool::new(true)), ())];
        reopening.finish(&open, &feed);
        assert_eq!(feed.take_lost(), 0);
    }

    #[test]
    fn an_input_opened_again_late_that_holds_nothing_is_not_released() {
        // Closed and opened again late, with every key and the pedal up: nothing to release, so
        // no loss is marked and the take does not say the input was dropped.
        let feed = MidiFeed::default();
        let (kb, cable) = (feed.ports().assign("KB"), feed.ports().assign("Cable"));
        feed.receive(kb, &[0x90, 60, 100]);
        feed.receive(kb, &[0x80, 60, 0]);
        feed.receive(kb, &[0xB0, 64, 127]);
        feed.receive(kb, &[0xB0, 64, 0]);
        feed.receive(cable, &[0x90, 62, 90]);
        feed.receive(cable, &[0x90, 62, 0]);
        let closed = vec![("kb-path\u{1f}KB".to_string(), "KB".to_string()), ("#1@0\u{1f}Cable".to_string(), "Cable".to_string())];
        let reopening = Reopening::start(closed, &feed);
        assert!(!reopening.before_open("KB", REOPEN_KEEPS_NOTES * 10, &feed));
        assert_eq!(feed.take_lost(), 0, "neither KB nor the cable ({cable}) is marked lost");
        // A pedal held down is held: KB is released then.
        feed.receive(kb, &[0xB0, 64, 127]);
        assert!(reopening.before_open("KB", REOPEN_KEEPS_NOTES * 10, &feed));
        assert_eq!(feed.take_lost(), midi_port_bit(kb));
        // Released once: it holds nothing any more.
        assert!(!feed.holds(kb));
        // A key down on one channel is not let go of by All Notes Off on another, nor by a
        // release before it was counted (a key pressed before the connection opened).
        feed.receive(kb, &[0x80, 61, 0]);
        feed.receive(kb, &[0x91, 60, 100]);
        feed.receive(kb, &[0xB0, 123, 0]);
        assert!(feed.holds(kb), "channel 2's key is still down");
        feed.receive(kb, &[0xB1, 123, 0]);
        assert!(!feed.holds(kb));
    }

    #[test]
    fn an_input_opened_again_late_or_known_only_by_its_place_has_its_notes_released() {
        let feed = MidiFeed::default();
        let (syn, kb, cable) = (feed.ports().assign("SYN"), feed.ports().assign("KB"), feed.ports().assign("Cable"));
        let closed = vec![
            ("syn-path\u{1f}SYN".to_string(), "SYN".to_string()),
            ("kb-path\u{1f}KB".to_string(), "KB".to_string()),
            ("#1@0\u{1f}Cable".to_string(), "Cable".to_string()),
        ];
        // Each holds a key down.
        for port in [syn, kb, cable] {
            feed.receive(port, &[0x90, 60, 100]);
        }
        // A port known only by its place may now be another device: released before anything opens.
        let reopening = Reopening::start(closed, &feed);
        assert_eq!(feed.take_lost(), midi_port_bit(cable));
        // SYN opens again quickly: its held notes stay, its new connection releases them.
        assert!(!reopening.before_open("SYN", REOPEN_KEEPS_NOTES, &feed));
        assert_eq!(feed.take_lost(), 0);
        // KB only after a while: a release sent meanwhile was lost, so what it holds goes now,
        // before its new connection delivers anything.
        assert!(reopening.before_open("KB", REOPEN_KEEPS_NOTES + std::time::Duration::from_millis(1), &feed));
        assert_eq!(feed.take_lost(), midi_port_bit(kb), "SYN ({syn}) is not touched");
        // A port that was not closed (the new one) has nothing to release, however late.
        assert!(!reopening.before_open("New", REOPEN_KEEPS_NOTES * 10, &feed));
        assert!(!reopening.before_open("Cable", REOPEN_KEEPS_NOTES * 10, &feed), "already released");
    }

    #[test]
    fn the_time_without_a_connection_is_counted_from_the_shut_off_not_from_the_wait_for_the_outputs() {
        let feed = MidiFeed::default();
        feed.ports().assign("SYN");
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), Arc::new(AtomicBool::new(true)), ())];
        let listed = [id("syn-path", "SYN"), id("kb-path", "KB")];
        let before = std::time::Instant::now();
        // The MIDI outputs take a while to close; SYN still delivers meanwhile.
        let wait = REOPEN_KEEPS_NOTES * 2;
        let (shut, _) = close_all_for_new(&mut open, &["syn-path".to_string()], &listed, |_| true, false, &feed, || std::thread::sleep(wait));
        let shut = shut.expect("SYN was closed");
        assert!(shut.duration_since(before) >= wait, "shut off after the outputs closed");
        // SYN opens again at once: it keeps its notes, although the scan began longer ago.
        let reopening = Reopening::start(vec![id("syn-path\u{1f}SYN", "SYN")], &feed);
        assert!(!reopening.before_open("SYN", std::time::Duration::ZERO, &feed));
        assert_eq!(feed.take_lost(), 0);
    }

    #[test]
    fn a_reopen_forced_after_a_late_output_keeps_quick_inputs_notes() {
        // Nothing is new, but an output settled after the inputs opened: every input is closed
        // to open again, through the same path as for a new port (its held keys stay).
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.receive(syn, &[0x90, 60, 100]);
        let id = |a: &str| (a.to_string(), a.to_string());
        let mut open = vec![("syn".to_string(), "SYN".to_string(), Arc::new(AtomicBool::new(true)), ())];
        let listed = [id("syn")];
        let seen = ["syn".to_string()];
        assert_eq!(close_all_for_new(&mut open, &seen, &listed, |_| true, false, &feed, || ()), (None, None), "nothing new");
        let (shut, held) = close_all_for_new(&mut open, &seen, &listed, |_| true, true, &feed, || ());
        assert!(shut.is_some() && held.is_some() && open.is_empty());
        assert_eq!(feed.take_lost(), 0, "no loss: SYN opens again and keeps its key");
        assert!(feed.holds(syn));
    }

    #[test]
    fn a_sysex_left_unfinished_by_an_input_closed_to_reopen_is_dropped_and_not_continued() {
        let feed = MidiFeed::default();
        feed.begin_pass();
        let syn = feed.ports().assign("SYN");
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        // SYN is sending a dump when KB comes back: every input is closed to open again.
        let old = Arc::new(AtomicBool::new(true));
        feed.receive_while_open(&old, syn, &[0xF0, 0x41, 0x01]);
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), Arc::clone(&old), ())];
        let listed = [id("syn-path", "SYN"), id("kb-path", "KB")];
        assert!(close_all_for_new(&mut open, &["syn-path".to_string()], &listed, |_| true, false, &feed, || ()).0.is_some());
        assert_eq!(feed.take_sysex_dropped(), 1, "the unfinished dump is dropped and counted at once");
        assert_eq!(feed.take_lost(), 0, "SYN keeps its notes: it opens again at once");
        // The rest of the dump comes on SYN's new connection: it does not complete the old one,
        // and a late piece of the old connection changes nothing.
        let new = Arc::new(AtomicBool::new(true));
        feed.receive_while_open(&old, syn, &[0x02]);
        feed.receive_while_open(&new, syn, &[0x03, 0xF7]);
        feed.receive_while_open(&new, syn, &[0xF0, 0x7E, 0xF7]);
        let (_, sysex) = record_all(&feed);
        assert_eq!(sysex.messages, [vec![0xF0, 0x7E, 0xF7]]);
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
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, false, &feed, || ()).0.is_some());
        let seen = settled(&seen, &listed, &open, true);
        assert_eq!(seen, ["syn-path"], "KB came back while SYN's older connection stayed open");
        // A later scan, KB still off: it stays out.
        let seen = settled(&seen, &listed, &open, true);
        assert_eq!(seen, ["syn-path"]);
        // KB is switched on: SYN's connection is closed before KB is opened.
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, false, &feed, || ()).0.is_some());
        assert!(open.is_empty());
        // Every connection opened from here on is newer than KB: both are seen.
        assert_eq!(settled(&seen, &listed, &open, true), ["syn-path", "kb-path"]);
        // A port that appears switched off while nothing is open is seen at once: whatever opens
        // later is newer than it.
        let none: Vec<(String, String, Gate, ())> = Vec::new();
        assert_eq!(settled(&[], &listed, &none, true), ["syn-path", "kb-path"]);
        // An open port is seen.
        let open = vec![("kb-path".to_string(), "KB".to_string(), gate(), ())];
        assert_eq!(settled(&[], &listed, &open, true), ["kb-path"]);
    }

    /// A stand-in for WinMM's input ports as #1890 found them: a port can be removed and created
    /// again between two scans, listed the same way after as before; the system marks every
    /// connection to a port that is removed (its device notification); a connection opened
    /// before its port was last created hears nothing, and so does one opened while a connection
    /// opened before that creation is open.
    #[derive(Default)]
    struct Ports {
        tick: u64,
        /// `(identity, when it was created)`, in the system's order.
        listed: Vec<(String, u64)>,
        /// The marks of the connections opened, by identity.
        marks: Vec<(String, Arc<AtomicBool>)>,
        /// A port whose driver drops every connection to it as soon as it is opened, without a
        /// removal.
        flaky: Option<String>,
        /// The open MIDI output handles of the process: `(port, when it was opened)`. They count
        /// as older handles as the inputs' do.
        outputs: Vec<(String, u64)>,
        /// How many times the outputs were closed and opened again.
        output_reopens: usize,
        /// The ports switched off.
        off: Vec<String>,
    }

    struct Connection {
        opened: u64,
        deaf: bool,
        /// Marked by a removal of its port.
        lost: Arc<AtomicBool>,
        /// Dropped by its driver.
        dropped: bool,
    }

    /// What a scan keeps: the open connections and the identities it does not treat as new.
    #[derive(Default)]
    struct Scans {
        open: Vec<(String, String, Gate, Connection)>,
        seen: Vec<String>,
        streaks: LostStreaks,
    }

    impl Ports {
        fn with(ids: &[&str]) -> Ports {
            Ports { listed: ids.iter().map(|id| (id.to_string(), 0)).collect(), ..Ports::default() }
        }
        fn remove(&mut self, id: &str) {
            self.tick += 1;
            self.listed.retain(|(l, _)| l != id);
            for (_, mark) in self.marks.iter().filter(|(m, _)| m == id) {
                mark.store(true, Ordering::Release);
            }
        }
        fn add(&mut self, id: &str) {
            self.tick += 1;
            self.listed.push((id.to_string(), self.tick));
        }
        /// Removed and created again before the next scan.
        fn replug(&mut self, id: &str) {
            self.remove(id);
            self.add(id);
        }
        fn open_output(&mut self, port: &str) {
            self.outputs.push((port.to_string(), self.tick));
        }
        fn created(&self, id: &str) -> u64 {
            self.listed.iter().find(|(l, _)| l == id).map_or(u64::MAX, |(_, at)| *at)
        }
        /// One scan as the Windows backend makes it: lost connections go, ports that left the
        /// list go, every connection is closed when a port is new, then what is listed is opened.
        /// Returns the identities of the lost connections it closed.
        fn scan(&mut self, s: &mut Scans, feed: &MidiFeed) -> Vec<String> {
            self.tick += 1;
            let listed: Vec<(String, String)> = self.listed.iter().map(|(id, _)| (id.clone(), id.clone())).collect();
            let gone = |c: &Connection| {
                if c.lost.load(Ordering::Acquire) { Some(Gone::Removed) } else { c.dropped.then_some(Gone::Dropped) }
            };
            let lost = retire_lost(&mut s.open, gone, feed);
            let ids: Vec<(String, Gone)> = lost.iter().map(|(id, _, how)| (id.clone(), *how)).collect();
            s.streaks.note(&ids, &mut s.seen);
            retire(&mut s.open, &listed, &self.off, feed);
            let off = self.off.clone();
            let wanted = |i: usize| listed.get(i).is_some_and(|(id, _)| !off.contains(id));
            let (_, held) = close_all_for_new(&mut s.open, &s.seen, &listed, wanted, false, feed, || ());
            let closed_outputs = if held.is_some() { std::mem::take(&mut self.outputs) } else { Vec::new() };
            s.seen = settled(&s.seen, &listed, &s.open, held.is_some());
            for (id, name) in &listed {
                if !s.open.iter().any(|(o, ..)| o == id) && !self.off.contains(id) {
                    let created = self.created(id);
                    let deaf = s.open.iter().any(|(.., c)| c.opened < created) || self.outputs.iter().any(|(_, at)| *at < created);
                    let lost = Arc::new(AtomicBool::new(false));
                    let dropped = self.flaky.as_ref() == Some(id);
                    self.marks.push((id.clone(), Arc::clone(&lost)));
                    s.open.push((id.clone(), name.clone(), Arc::new(AtomicBool::new(true)), Connection { opened: self.tick, deaf, lost, dropped }));
                }
            }
            // The hold is let go of: the outputs open again, after the inputs.
            if held.is_some() {
                for (port, _) in closed_outputs {
                    self.outputs.push((port, self.tick));
                    self.output_reopens += 1;
                }
            }
            ids.into_iter().map(|(id, _)| id).collect()
        }
        /// Whether what is played on port `id` is heard.
        fn heard(&self, s: &Scans, id: &str) -> bool {
            s.open.iter().any(|(o, .., c)| o == id && !c.deaf && !c.dropped && c.opened > self.created(id) && !c.lost.load(Ordering::Acquire))
        }
    }

    #[test]
    fn a_port_removed_and_created_again_between_two_scans_is_opened_again() {
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
        // KB goes and comes back in 0.3 s, between two scans: the list is the same at both.
        ports.replug("kb");
        assert_eq!(ports.scan(&mut s, &feed), ["kb"], "its old connection is closed though KB is listed");
        assert!(ports.heard(&s, "kb"), "KB is heard again");
        assert!(ports.heard(&s, "syn"), "SYN is opened again with it and still heard");
        // The scan after changes nothing.
        assert!(ports.scan(&mut s, &feed).is_empty());
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
    }

    #[test]
    fn every_replug_is_noticed_after_one_between_two_scans() {
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        // A fast replug, then more of them, each between two scans: none is missed.
        for round in 0..4 {
            ports.replug("kb");
            ports.scan(&mut s, &feed);
            assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"), "round {round}");
        }
        // Twice between two scans.
        ports.replug("kb");
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
        // A slow replug that a scan sees in between, then a fast one again.
        ports.remove("kb");
        assert_eq!(ports.scan(&mut s, &feed), ["kb"], "its connection is closed while KB is not listed");
        assert!(!s.open.iter().any(|(o, ..)| o == "kb"));
        ports.add("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
        // SYN replugged fast too.
        ports.replug("syn");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
    }

    #[test]
    fn a_port_replugged_while_an_output_is_open_is_heard_and_the_output_opens_again() {
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        // A track plays to VOUT, a port of the same driver: its output handle is open.
        ports.open_output("vout");
        ports.tick += 1;
        assert!(ports.scan(&mut s, &feed).is_empty());
        assert_eq!(ports.output_reopens, 0, "nothing new: the output stays open");
        // KB is replugged between two scans, then slowly, then quickly again.
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"), "KB is heard though VOUT's output was open");
        assert_eq!(ports.output_reopens, 1, "VOUT's output was closed and opened again");
        assert!(ports.outputs.iter().all(|(_, at)| *at >= ports.created("kb")), "after KB came back");
        ports.remove("kb");
        ports.scan(&mut s, &feed);
        ports.add("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb"));
        assert_eq!(ports.output_reopens, 2);
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
        assert_eq!(ports.output_reopens, 3);
        assert_eq!(ports.outputs.len(), 1);
    }

    #[test]
    fn a_port_back_switched_off_while_only_an_output_is_open_is_heard_when_switched_on() {
        // No input is open, but VOUT's output is: KB comes back switched off, so nothing is
        // opened or closed for it then. Switched on later, it still counts as new.
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        ports.open_output("vout");
        ports.tick += 1;
        ports.off.push("kb".to_string());
        ports.scan(&mut s, &feed);
        ports.remove("kb");
        ports.scan(&mut s, &feed);
        ports.add("kb");
        ports.scan(&mut s, &feed);
        assert_eq!(ports.output_reopens, 0, "KB is off: nothing to open, so the output stays");
        ports.off.clear();
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb"), "VOUT's older output was closed before KB opened");
        assert_eq!(ports.output_reopens, 1);
    }

    #[test]
    fn the_only_input_replugged_while_an_output_is_open_is_heard() {
        // No other input is open, so no input is closed for KB; VOUT's output still is.
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        ports.open_output("vout");
        ports.tick += 1;
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        assert!(ports.heard(&s, "kb"));
        assert_eq!(ports.output_reopens, 1);
    }

    #[test]
    fn a_connection_lost_at_every_scan_stops_reopening_the_others() {
        let feed = MidiFeed::default();
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        let syn_opened = |s: &Scans| s.open.iter().find(|(o, ..)| o == "syn").map(|(.., c)| c.opened);
        // KB's driver now drops each connection as soon as it is opened.
        ports.flaky = Some("kb".to_string());
        // KB is replugged: its device's removal reopens every input, and KB's new connection is
        // dropped at once.
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        let mut reopened_all = 0;
        for _ in 0..8 {
            let before = syn_opened(&s);
            assert_eq!(ports.scan(&mut s, &feed), ["kb"]);
            reopened_all += usize::from(syn_opened(&s) != before);
            assert!(ports.heard(&s, "syn"));
        }
        assert_eq!(reopened_all, LOST_REOPENS_ALL as usize, "SYN is reopened only for the first few");
        // The driver behaves again: KB's next connection works and is kept.
        ports.flaky = None;
        ports.scan(&mut s, &feed);
        assert!(ports.scan(&mut s, &feed).is_empty());
        // The streak is over: a fast replug reopens every input again, so that KB is heard.
        ports.replug("kb");
        let before = syn_opened(&s);
        ports.scan(&mut s, &feed);
        assert_ne!(syn_opened(&s), before);
        assert!(ports.heard(&s, "kb") && ports.heard(&s, "syn"));
    }

    #[test]
    fn a_lost_connection_releases_what_its_port_holds_and_the_others_keep_theirs() {
        let feed = MidiFeed::default();
        let (kb, syn) = (feed.ports().assign("kb"), feed.ports().assign("syn"));
        let mut ports = Ports::with(&["kb", "syn"]);
        let mut s = Scans::default();
        ports.scan(&mut s, &feed);
        let _ = feed.take_lost();
        ports.replug("kb");
        ports.scan(&mut s, &feed);
        // KB's releases went with its device; SYN is opened again under its name, quickly, so
        // its held keys stay held (the backend's `Reopening` releases them when it is slow).
        assert_eq!(feed.take_lost(), midi_port_bit(kb), "SYN ({syn}) is not released");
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
        feed.record(10, 1_000_400, &e);
        let mut out = Vec::new();
        feed.take_recorded(&mut out);
        assert_eq!(out, [RecordedMidi { at: 10, port: syn, status: 0x92, data1: 64, data2: 90, arrived: 1_000_400, echo: true }]);
        // Used up: a second copy is input.
        feed.receive(syn, &[0x92, 64, 90]);
        assert!(!feed.next().unwrap().1.echo && feed.next_thru().is_some());
    }

    #[test]
    fn a_release_taken_for_the_clips_echo_still_reaches_thru_as_an_ownership_release() {
        let feed = MidiFeed::default();
        let syn = feed.ports().assign("SYN");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        for msg in [[0x82u8, 64, 0], [0x92, 64, 0], [0xb2, 64, 0]] {
            feed.sent("SYN", &msg, SentBy::Clips);
            feed.receive(syn, &msg);
            let (_, played) = feed.next().unwrap();
            let (_, thru) = feed.next_thru().unwrap_or_else(|| panic!("{msg:?}: the release is queued"));
            assert!(played.echo && thru.echo, "{msg:?}: marked as the clips'");
            assert_eq!((thru.status, thru.data1, thru.data2), (msg[0], 64, 0));
        }
        // What starts or moves something is not.
        for msg in [[0x92u8, 64, 90], [0xb2, 64, 127], [0xb2, 1, 5]] {
            feed.sent("SYN", &msg, SentBy::Clips);
            feed.receive(syn, &msg);
            assert!(feed.next().unwrap().1.echo && feed.next_thru().is_none(), "{msg:?}");
        }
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
    fn a_release_during_admission_gets_in_after_the_gate_opens() {
        // The connection's callback notes that its gate turned a message away, then tries to
        // queue it. Admission (decide, then open the gate) holds the queue's lock, so the
        // callback either is turned away before the decision (and the decision sees it) or gets
        // in after the gate is open: never turned away unseen.
        let feed = Arc::new(MidiFeed::default());
        let syn = feed.ports().assign("SYN");
        let (gate, missed) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let callback = {
            let (feed, gate, missed) = (Arc::clone(&feed), Arc::clone(&gate), Arc::clone(&missed));
            move || {
                if !gate.load(Ordering::Acquire) {
                    missed.store(true, Ordering::Release);
                }
                feed.receive_while_open(&gate, syn, &[0x80, 60, 0]);
            }
        };
        // The key-up comes while the decision is being made: the decision has read `missed`
        // already, so the key-up must get in (after the gate opens), not be turned away.
        let saw = feed.admit(&gate, || {
            let seen = missed.load(Ordering::Acquire);
            let thread = std::thread::spawn(callback.clone());
            // It has noted the closed gate and now waits for the lock.
            while !missed.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            assert!(!thread.is_finished(), "the callback waits for the admission");
            std::mem::forget(thread);
            seen
        });
        assert!(!saw);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut got = false;
        while !got && std::time::Instant::now() < deadline {
            got = std::iter::from_fn(|| feed.next()).any(|(_, e)| e.status == 0x80);
        }
        assert!(got, "the key-up got in once the gate was open");
    }

    #[test]
    fn the_keyboard_window_closing_is_recorded_apart_from_a_drop() {
        let f = MidiFeed::default();
        f.begin_pass();
        f.set_keyboard_open(true);
        let kb = f.ports().assign(KEYBOARD_PORT);
        // The window closes: its loss at that time is recorded as the close.
        f.set_keyboard_open(false);
        let closed = f.lost_at(kb);
        // A drop from a full queue on the window's port, before or after: a loss, also with the
        // close still unrecorded (an overflow and a close told by one flag keep their times).
        f.record_lost(10, closed - 5, midi_port_bit(kb));
        f.record_lost(20, closed, midi_port_bit(kb));
        f.record_lost(30, closed + 5, midi_port_bit(kb));
        // Closed while no pass recorded, then open again: a later drop is a loss, not a close.
        f.set_keyboard_open(true);
        f.record_lost(40, i64::MIN, midi_port_bit(kb));
        let mut out = Vec::new();
        f.take_recorded(&mut out);
        let marks: Vec<(i64, u8)> = out.iter().filter(|e| e.is_lost()).map(|e| (e.at, e.data1)).collect();
        assert_eq!(marks, [(10, 0), (20, RecordedMidi::WINDOW_CLOSED), (30, 0), (40, 0)]);
    }

    #[test]
    fn a_key_that_did_not_get_into_the_queue_is_not_held() {
        // The queue is full: a note-on is dropped and the port's loss marked. The port holds
        // nothing then, and a reopen does not mark a loss for that key.
        let f = MidiFeed::default();
        for _ in 0..INCOMING {
            f.receive(5, &[0xB0, 1, 0]);
        }
        f.receive(2, &[0x90, 60, 100]);
        assert_eq!(f.dropped(), 1);
        assert!(!f.holds(2), "the dropped note-on is not counted as held");
        // A connection shut off holds nothing that it sends afterwards.
        let gate = AtomicBool::new(true);
        std::iter::from_fn(|| f.next()).for_each(drop);
        f.close_port(&gate, 3);
        f.receive_while_open(&gate, 3, &[0x90, 62, 100]);
        assert!(!f.holds(3));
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

    /// A feed whose port table is full, so that the next name gets no slot.
    fn full_table() -> MidiFeed {
        let feed = MidiFeed::default();
        for n in 0..MAX_MIDI_PORTS {
            // Devices seen once and gone: their names stay in the table.
            feed.ports().assign(&format!("Gone {n}"));
        }
        feed
    }

    #[test]
    fn an_input_the_port_table_has_no_slot_for_is_still_known_for_its_echo() {
        let feed = full_table();
        assert_eq!(feed.ports().assign("Loop"), u8::MAX, "the 33rd name");
        assert!(feed.input_device("Loop"));
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        let open = AtomicBool::new(true);
        // The output that loops back to it is watched, and what comes back is an echo.
        assert!(feed.sent("Loop", &[0xB0, 1, 20], SentBy::Thru).is_some());
        feed.receive_while_open_as(&open, u8::MAX, "Loop", &[0xB0, 1, 20]);
        assert_eq!(feed.thru_echoes(), 1);
        assert!(feed.next().is_none() && feed.next_thru().is_none(), "not played, sent on or recorded");
        // The same input's own message is played, recorded and thru'd.
        feed.receive_while_open_as(&open, u8::MAX, "Loop", &[0xB0, 1, 21]);
        assert!(feed.next().is_some() && feed.next_thru().is_some());
        // With no name at all there is no telling an echo: it plays and records, but is not sent on.
        feed.receive_while_open(&open, u8::MAX, &[0xB0, 1, 22]);
        assert!(feed.next().is_some());
        assert!(feed.next_thru().is_none());
        // And an input whose name does not fit the room for names is treated alike.
        for n in 0..INPUT_DEVICES {
            feed.input_device(&format!("Seen {n}"));
        }
        assert!(!feed.input_device("One too many"));
        assert!(feed.input_device("Loop"), "one that is known stays known");
    }

    #[test]
    fn what_a_burst_sends_is_accounted_for_however_late_the_loopback_delivers_it() {
        // More messages inside the window than the old record kept (512).
        let feed = MidiFeed::default();
        let bus = feed.ports().assign("IAC Driver Bus 1");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        let message = |n: usize| [0x90 | (n % 16) as u8, (n % 128) as u8, 1 + (n / 128 % 100) as u8];
        let n = SENT_KEPT - 100;
        assert!(n > 512);
        for i in 0..n {
            feed.sent("IAC Driver Bus 1", &message(i), SentBy::Thru);
        }
        feed.set_clock(1_015_000);
        for i in 0..n {
            feed.receive(bus, &message(i));
        }
        assert_eq!(feed.thru_echoes(), n as u64, "every one of them is an echo");
        assert!(feed.next().is_none() && feed.next_thru().is_none());
        // A burst bigger than the record: what it cannot account for is not sent on either.
        feed.set_clock(2_000_000);
        let n = SENT_KEPT + 700;
        for i in 0..n {
            feed.sent("IAC Driver Bus 1", &message(i), SentBy::Thru);
        }
        feed.set_clock(2_015_000);
        for i in 0..n {
            feed.receive(bus, &message(i));
        }
        assert!(feed.next_thru().is_none(), "no message of the burst goes round again");
        // Once the window has passed, the device's input is its own again.
        feed.set_clock(2_100_000);
        feed.receive(bus, &message(1));
        assert!(feed.next_thru().is_some());
    }

    #[test]
    fn a_send_the_port_refused_is_taken_back_only_while_its_record_is_unused() {
        let feed = MidiFeed::default();
        let bus = feed.ports().assign("IAC Driver Bus 1");
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        let m = [0xB0, 1, 20];
        let first = feed.sent("IAC Driver Bus 1", &m, SentBy::Thru);
        let second = feed.sent("IAC Driver Bus 1", &m, SentBy::Thru);
        // The echo of the first is back before the refusal is known, and uses its record up.
        feed.receive(bus, &m);
        assert_eq!(feed.thru_echoes(), 1);
        feed.unsent(first);
        // The second send, the same bytes, keeps its record.
        feed.receive(bus, &m);
        assert_eq!(feed.thru_echoes(), 2);
        feed.unsent(second);
        // A refused send leaves nothing for a real input of the same bytes to be taken for.
        let third = feed.sent("IAC Driver Bus 1", &m, SentBy::Thru);
        feed.unsent(third);
        feed.receive(bus, &m);
        assert_eq!(feed.thru_echoes(), 2);
        assert!(feed.next_thru().is_some());
    }

    #[test]
    fn two_devices_whose_names_start_with_midi_through_are_not_each_others_echo() {
        let feed = MidiFeed::default();
        let (keys, synth) = (feed.ports().assign("Midi Through Keys"), feed.ports().assign("Midi Through Synth"));
        feed.attach_thru(std::thread::current());
        feed.set_clock(1_000_000);
        // Thru plays a note to the synth; the keyboard plays the same bytes just after.
        assert!(feed.sent("Midi Through Synth", &[0x92, 64, 90], SentBy::Thru).is_some());
        feed.receive(keys, &[0x92, 64, 90]);
        assert_eq!(feed.thru_echoes(), 0);
        let (_, played) = feed.next().expect("the keyboard's note reaches the recording");
        assert_eq!(played.port, keys);
        assert!(feed.next_thru().is_some(), "and is played through");
        // What the synth itself sends back is its echo.
        feed.receive(synth, &[0x92, 64, 90]);
        assert_eq!(feed.thru_echoes(), 1);
        assert!(feed.next().is_none());
        // Nothing is kept for an output no input is the device of.
        assert!(feed.sent("Midi Through Other", &[0x92, 64, 90], SentBy::Thru).is_none());
    }

    /// A device thread notes the waited event under the writers lock, between reading what is
    /// waited for and storing the time. Stopping the wait takes the same lock, so an event that
    /// matched the old wait is either cleared by the stop or never noted.
    #[test]
    fn stopping_the_wait_waits_for_a_device_thread_noting_an_event() {
        let f = Arc::new(MidiFeed::default());
        let mut ports = [0u64; 16];
        ports[0] = midi_port_bit(1);
        f.wait_for_event(ports, 1 << (0x9 & 7));
        let device = f.hold_writers().expect("no device thread is in");
        let (g, done) = (Arc::clone(&f), Arc::new(AtomicBool::new(false)));
        let d = Arc::clone(&done);
        let stop = std::thread::spawn(move || {
            g.stop_waiting();
            d.store(true, Ordering::Release);
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!done.load(Ordering::Acquire), "the stop waits while a device thread is in");
        drop(device);
        stop.join().unwrap();
        assert!(done.load(Ordering::Acquire));
    }

    #[test]
    fn wait_for_note_notes_the_first_event_a_listening_input_sends_and_nothing_else() {
        let f = MidiFeed::default();
        let notes_and_cc = 1 << (0x9 & 7) | 1 << (0xB & 7);
        let mut ports = [0u64; 16];
        ports[0] = midi_port_bit(1);
        f.set_clock(100);
        f.receive(1, &[0x90, 60, 100]);
        assert_eq!(f.waited_event(), None, "nothing is waited for yet");
        f.wait_for_event(ports, notes_and_cc);
        f.set_clock(200);
        // Not what the pass waits for: a release, another port, another channel, a filtered kind.
        f.receive(1, &[0x80, 60, 0]);
        f.receive(1, &[0x90, 60, 0]);
        f.receive(2, &[0x90, 60, 100]);
        f.receive(1, &[0x91, 60, 100]);
        f.receive(1, &[0xE0, 0, 64]);
        assert_eq!(f.waited_event(), None);
        f.set_clock(300);
        f.receive(1, &[0xB0, 1, 20]);
        f.set_clock(400);
        f.receive(1, &[0x90, 62, 100]);
        assert_eq!(f.waited_event(), Some(300), "the first one counts, a controller as much as a note");
        // New inputs keep what came; stopping forgets it.
        f.wait_for_event(ports, notes_and_cc);
        assert_eq!(f.waited_event(), Some(300));
        f.stop_waiting();
        assert_eq!(f.waited_event(), None);
        f.receive(1, &[0x90, 62, 100]);
        assert_eq!(f.waited_event(), None);
    }
}
