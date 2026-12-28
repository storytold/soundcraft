//! MIDI device input (midir: ALSA sequencer on Linux, CoreMIDI on macOS; WinMM on Windows through
//! soundcraft-winmm-midi).
//!
//! [`MidiInputs`] (UI thread) keeps a connection to every enabled input port and follows devices
//! being plugged in and removed ([`MidiInputs::rescan`]). Each connection's callback runs on a
//! thread of the MIDI system and puts channel messages, stamped with their arrival time, into
//! the [`MidiFeed`]. The audio callback takes them out without locking or allocating
//! ([`crate::Player::set_midi`]), plays them through the mix engine's MIDI thru and, while
//! recording, writes them back with their timeline position for the UI thread to collect
//! ([`MidiFeed::take_recorded`]).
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
//!   counted ([`MidiFeed::take_recorded_lost`]) and followed by such an entry for all ports.
//!   The UI reports a take with either as incomplete.
//!
//! On other systems (FreeBSD, the web) there is no MIDI input: the port list stays empty.

use soundcraft_mix::{LiveMidi, MidiPorts, midi_port_bit};
use soundcraft_time::Samples;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

/// Events waiting for the audio thread. A callback takes them all, so this covers one callback.
/// More than that marks the port as having lost events (see the module text).
pub(crate) const INCOMING: usize = 1024;
/// Recorded events waiting for the UI thread, which collects every frame.
const RECORDED: usize = 16_384;

/// A fixed-size queue of stamped events for one reader and one writer at a time. Lock-free.
struct Ring {
    stamps: Vec<AtomicI64>,
    events: Vec<AtomicU32>,
    write: AtomicUsize,
    read: AtomicUsize,
}

impl Ring {
    fn new(capacity: usize) -> Ring {
        let n = capacity.next_power_of_two();
        Ring {
            stamps: (0..n).map(|_| AtomicI64::new(0)).collect(),
            events: (0..n).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
        }
    }

    /// False when full (the event is dropped).
    fn push(&self, stamp: i64, event: u32) -> bool {
        let n = self.events.len();
        let w = self.write.load(Ordering::Relaxed);
        if w.wrapping_sub(self.read.load(Ordering::Acquire)) >= n {
            return false;
        }
        let (Some(s), Some(e)) = (self.stamps.get(w % n), self.events.get(w % n)) else { return false };
        s.store(stamp, Ordering::Relaxed);
        e.store(event, Ordering::Relaxed);
        self.write.store(w.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<(i64, u32)> {
        let n = self.events.len();
        let r = self.read.load(Ordering::Relaxed);
        if r == self.write.load(Ordering::Acquire) {
            return None;
        }
        let out = (self.stamps.get(r % n)?.load(Ordering::Relaxed), self.events.get(r % n)?.load(Ordering::Relaxed));
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(out)
    }
}

fn pack(e: &LiveMidi) -> u32 {
    u32::from_be_bytes([e.port, e.status, e.data1, e.data2])
}

fn unpack(v: u32) -> LiveMidi {
    let [port, status, data1, data2] = v.to_be_bytes();
    LiveMidi { offset: 0, port, status, data1, data2 }
}

/// A recorded MIDI message at its timeline position, or (status [`RecordedMidi::LOST`]) the point
/// where events of `port` were dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordedMidi {
    pub at: Samples,
    /// Index into the feed's [`MidiPorts`].
    pub port: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

impl RecordedMidi {
    /// The `status` of an entry that stands for dropped events instead of a message: events of
    /// `port` (of every port when it is `u8::MAX`) were lost at `at`. Notes those ports held end
    /// there, and the take is incomplete.
    pub const LOST: u8 = 0xFF;

    /// The `status` of an entry that says loop recording went back to the start of the loop
    /// here: what follows was played in the next round. Without it, a key pressed in one round
    /// and released later in the next would look like one short note.
    pub const WRAP: u8 = 0xFE;

    /// Whether this entry marks dropped events.
    pub fn is_lost(&self) -> bool {
        self.status == Self::LOST
    }

    /// Whether this entry marks the loop going round.
    pub fn is_wrap(&self) -> bool {
        self.status == Self::WRAP
    }
}

/// The place of the bit of `port` in the lost-ports mask ([`midi_port_bit`]): ports without an
/// index of their own share the last one.
fn lost_bit(port: u8) -> usize {
    usize::from(port).min(63)
}

/// The recorded entry for events dropped on `port`.
fn lost_entry(port: u8) -> u32 {
    pack(&LiveMidi { offset: 0, port, status: RecordedMidi::LOST, data1: 0, data2: 0 })
}

/// The path of MIDI events from the device threads to the audio thread, and of recorded events
/// from the audio thread to the UI.
pub struct MidiFeed {
    ports: Arc<MidiPorts>,
    incoming: Ring,
    /// Device threads write one at a time. Holds the ports ([`midi_port_bit`]) whose loss from
    /// a full queue is not written into the queue yet.
    writers: Mutex<u64>,
    recorded: Ring,
    /// When the feed was made. Not on the web: there is no MIDI input there, and no clock in std.
    #[cfg(not(target_arch = "wasm32"))]
    epoch: Instant,
    /// Open input ports.
    connected: AtomicUsize,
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
    stop_pass: AtomicU64,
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
            recorded: Ring::new(RECORDED),
            #[cfg(not(target_arch = "wasm32"))]
            epoch: Instant::now(),
            connected: AtomicUsize::new(0),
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
            begin_pending: AtomicBool::new(false),
            overflow_at: (0..64).map(|_| AtomicI64::new(i64::MIN)).collect(),
            stop_at: AtomicI64::new(0),
            stop_rendered: AtomicI64::new(0),
            stop_pass: AtomicU64::new(0),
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
    /// the audio thread; system messages (clock, SysEx, active sensing) are dropped.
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
        let Some(&status) = bytes.first().filter(|s| (0x80..0xF0).contains(*s)) else { return };
        // Program change and channel pressure have one data byte, the rest two.
        let needs = if matches!(status & 0xF0, 0xC0 | 0xD0) { 2 } else { 3 };
        if bytes.len() < needs {
            return;
        }
        let data = |i: usize| bytes.get(i).copied().unwrap_or(0) & 0x7F;
        let e = pack(&LiveMidi { offset: 0, port, status, data1: data(1), data2: data(2) });
        {
            let mut owed = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
            // Shut off under the same lock that `close_port` holds: a message is either in the
            // queue before the port's loss is marked, or it is discarded here.
            if open.is_some_and(|o| !o.load(Ordering::Acquire)) {
                return;
            }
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
            if *owed != 0 || !self.incoming.push(now, e) {
                // The queue is full. This may be a release, so the port's notes have to go.
                self.dropped.fetch_add(1, Ordering::Relaxed);
                // One time for the drop and for the loss it is: the mark in the queue and the
                // port's flag are then known to stand for the same loss.
                if let Some(at) = self.overflow_at.get(lost_bit(port)) {
                    at.fetch_max(now, Ordering::AcqRel);
                }
                self.port_lost_at(port, now);
                *owed |= midi_port_bit(port);
            }
        }
        let count = (self.activity.load(Ordering::Relaxed) >> 32).wrapping_add(1) & 0xFFFF_FFFF;
        self.activity.store(count << 32 | u64::from(e), Ordering::Relaxed);
    }

    /// The connection of `port` that delivers through `open` ([`Self::receive_while_open`]) is
    /// being closed: shut it off and mark the port as having lost its input, in one step. What
    /// the connection delivered before is in the queue with an earlier time than the loss; what
    /// its device thread delivers from now on is discarded. Dropping the connection afterwards
    /// may or may not wait for that thread (the system decides): it no longer matters.
    pub fn close_port(&self, open: &AtomicBool, port: u8) {
        let _writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        open.store(false, Ordering::Release);
        self.port_lost(port);
    }

    /// Events of `port` did not (or will not) reach the audio thread: it releases what the port
    /// holds. Called when the queue is full and when a port closes.
    pub fn port_lost(&self, port: u8) {
        self.port_lost_at(port, self.now());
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

    pub(crate) fn clock(&self) -> i64 {
        self.now()
    }

    /// Audio thread: an event played while recording, at timeline position `at`.
    pub(crate) fn record(&self, at: Samples, e: &LiveMidi) {
        self.record_entry(at, pack(e));
    }

    /// Audio thread: events of the ports in `lost` ([`midi_port_bit`]) were dropped at `at`.
    pub(crate) fn record_lost(&self, at: Samples, lost: u64) {
        // The top bit stands for the ports without an index: that is any of them.
        if lost >> 63 != 0 {
            self.record_entry(at, lost_entry(u8::MAX));
            return;
        }
        for port in (0..63u8).filter(|p| lost & midi_port_bit(*p) != 0) {
            self.record_entry(at, lost_entry(port));
        }
    }

    /// Audio thread: loop recording went back to the start of the loop, which ends at `at`.
    pub(crate) fn record_wrap(&self, at: Samples) {
        self.record_entry(at, pack(&LiveMidi { offset: 0, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0 }));
    }

    /// Put a recorded entry in the queue to the UI thread. One that does not fit is counted, and
    /// the next that fits is preceded by a [`RecordedMidi::LOST`] for all ports.
    fn record_entry(&self, at: Samples, entry: u32) {
        if self.record_gap.load(Ordering::Relaxed) {
            if !self.recorded.push(at, lost_entry(u8::MAX)) {
                self.recorded_lost.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.record_gap.store(false, Ordering::Relaxed);
        }
        if !self.recorded.push(at, entry) {
            self.recorded_lost.fetch_add(1, Ordering::Relaxed);
            self.record_gap.store(true, Ordering::Relaxed);
        }
    }

    /// UI thread: a record pass begins now, just before the audio thread is told to record.
    /// While the transport is already running, what arrives from here on belongs to the pass,
    /// also when the audio thread takes it in before it reads that command.
    pub fn begin_pass(&self) {
        // The time first: whoever sees the pass as begun also sees when.
        self.pass_begin.store(self.now(), Ordering::Release);
        self.begin_pending.store(true, Ordering::Release);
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

    /// Audio thread: the command that starts the pass was read.
    pub(crate) fn pass_begun(&self) {
        self.begin_pending.store(false, Ordering::Release);
    }

    /// UI thread: a record pass ends. Returns its number, to stop the recording with
    /// ([`crate::Player::end_recording`]) and to wait for ([`Self::captured`]). Numbers only go
    /// up, so the late answer to an earlier pass is never taken for this one.
    pub fn end_pass(&self) -> u64 {
        // The cutoff is in force from this one store on ([`Self::record_until`]).
        self.pass_end.store(self.now(), Ordering::Release);
        self.passes.fetch_add(1, Ordering::AcqRel).saturating_add(1)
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
    pub(crate) fn capture_done(&self, pass: u64, at: Samples, rendered: Samples) {
        self.stop_at.store(at, Ordering::Release);
        self.stop_rendered.store(rendered, Ordering::Release);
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
    /// nothing is owed any more.
    pub fn forgive_passes(&self) {
        self.pass_end.store(i64::MAX, Ordering::Release);
        self.captures_done.fetch_max(self.passes.load(Ordering::Acquire), Ordering::AcqRel);
    }

    /// UI thread: how many recorded events were dropped since the last call (the UI did not
    /// collect them in time). The take is incomplete when this is not zero.
    pub fn take_recorded_lost(&self) -> u32 {
        self.recorded_lost.swap(0, Ordering::Relaxed)
    }

    /// UI thread: move the recorded events so far to the end of `out`.
    pub fn take_recorded(&self, out: &mut Vec<RecordedMidi>) {
        while let Some((at, e)) = self.recorded.pop() {
            let e = unpack(e);
            out.push(RecordedMidi { at, port: e.port, status: e.status, data1: e.data1, data2: e.data2 });
        }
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

/// The MIDI input ports of this machine and the connections to the enabled ones.
pub struct MidiInputs {
    feed: Arc<MidiFeed>,
    /// Ports the user switched off, by name.
    disabled: Vec<String>,
    ports: Vec<MidiPort>,
    error: Option<String>,
    backend: backend::Backend,
    /// A given list of port names stands in for the system's (see [`MidiInputs::with_port_names`]).
    stand_in: Option<Vec<String>>,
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
            backend: backend::Backend::default(),
            stand_in: None,
            followed: Vec::new(),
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
            backend: backend::Backend::default(),
            stand_in: Some(names),
            followed: Vec::new(),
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
        }
        self.rescan();
    }

    /// Look for ports again: open the new ones, close the ones that went away or were switched
    /// off. True when the list changed.
    pub fn rescan(&mut self) -> bool {
        let before = std::mem::take(&mut self.ports);
        let found = match &self.stand_in {
            Some(names) => Ok(names
                .iter()
                .map(|name| {
                    let enabled = !self.disabled.contains(name);
                    // Give the port its index, as connecting to a device does.
                    self.feed.ports().assign(name);
                    MidiPort { name: name.clone(), enabled, open: enabled }
                })
                .collect()),
            None => self.backend.sync(&self.disabled, &self.feed),
        };
        self.take_scan(before, found)
    }

    /// Take in what a scan `found` (the ports, or why the system's MIDI could not be read), after
    /// one that found `before`. True when the list changed.
    fn take_scan(&mut self, before: Vec<MidiPort>, found: Result<Vec<MidiPort>, String>) -> bool {
        match found {
            Ok(ports) => {
                self.ports = ports;
                self.error = None;
                let followed = std::mem::replace(&mut self.followed, self.ports.clone());
                self.follow_devices(&followed);
            }
            Err(e) => {
                if self.error.as_deref() != Some(e.as_str()) {
                    log::warn!("MIDI input: {e}");
                }
                self.error = Some(e);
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
        // Close first: once the old connections are gone, nothing more arrives through them.
        // Only then say that their ports lost input, so that no note-on can slip in after the
        // release it stands for; then open them again.
        self.backend.close_all(&self.feed);
        self.backend = backend::Backend::default();
        for p in self.ports.iter().filter(|p| p.open) {
            self.feed.port_lost(self.feed.ports().assign(&p.name));
        }
        self.rescan();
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
/// an input handle does). Returns whether any input was closed, and the hold.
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
    hold_outputs: impl FnOnce() -> H,
) -> (bool, Option<H>) {
    let new = listed.iter().enumerate().any(|(i, (id, _))| !seen.contains(id) && !open.iter().any(|(o, ..)| o == id) && wanted(i));
    if !new {
        return (false, None);
    }
    // The MIDI outputs' connections are handles of the process too: they are closed first,
    // whether or not an input is open, and opened again when the hold is dropped, after the
    // inputs.
    let held = hold_outputs();
    if open.is_empty() {
        return (false, Some(held));
    }
    // Every connection is dropped (closed): none is open when the new port is opened.
    open.clear();
    (true, Some(held))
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
            feed.port_lost(feed.ports().assign(name));
        }
        Reopening { closed }
    }

    /// Just before the input `name` opens again, `elapsed` after the inputs were closed: when it
    /// was one of them and has been without a connection longer than [`REOPEN_KEEPS_NOTES`],
    /// release what it holds now, before its new connection delivers anything. Returns whether
    /// it did.
    fn before_open(&self, name: &str, elapsed: std::time::Duration, feed: &MidiFeed) -> bool {
        let kept = self.closed.iter().any(|(identity, n)| n == name && !identity.starts_with('#'));
        if !kept || elapsed <= REOPEN_KEEPS_NOTES {
            return false;
        }
        feed.port_lost(feed.ports().assign(name));
        true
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
/// second "Keys" becomes "Keys (2)". `known` holds `(identity, name)` and loses the
/// ports that went away.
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
        while known.iter().any(|(_, used)| *used == name) {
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
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod backend {
    use super::{FailedPorts, Gate, Gone, MidiFeed, MidiPort, assign_names};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    #[derive(Default)]
    pub(super) struct Backend {
        /// Lists the ports; kept, so a rescan does not make a new client each time.
        scanner: Option<sys::Scanner>,
        /// The name each port that is there goes by: `(identity, name)`, see `assign_names`.
        names: Vec<(String, String)>,
        /// The open connections: `(identity, name, gate, connection)`.
        open: Vec<(String, String, Gate, sys::Connection)>,
        /// The identities of the ports already reported as unusable until a restart.
        told: Vec<String>,
        /// The identities the last scan listed that the next one does not treat as new (`settled`).
        seen: Vec<String>,
        /// The ports whose connection the last scans found lost.
        lost: super::LostStreaks,
        /// The enabled ports that are there and not open.
        failed: FailedPorts,
    }

    impl Backend {
        /// Shut every connection off and mark its port as having lost its input, before the
        /// connections are dropped.
        pub(super) fn close_all(&mut self, feed: &MidiFeed) {
            for (_, name, gate, _) in &self.open {
                feed.close_port(gate, feed.ports().assign(name));
            }
        }

        /// Open the enabled ports that are not open yet, close the rest, and return the list.
        pub(super) fn sync(&mut self, disabled: &[String], feed: &Arc<MidiFeed>) -> Result<Vec<MidiPort>, String> {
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
                let began = std::time::Instant::now();
                let closing: Vec<(String, String)> = self.open.iter().map(|(identity, name, ..)| (identity.clone(), name.clone())).collect();
                let (closed, held) = super::close_all_for_new(&mut self.open, &self.seen, &listed, wanted, sys::hold_outputs);
                outputs = held;
                if closed {
                    log::info!("MIDI input: a port was added; every input is opened again so that it is heard");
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
                    if let Some((began, reopening)) = &reopened
                        && reopening.before_open(&name, began.elapsed(), feed)
                    {
                        log::info!("MIDI input {name}: opened again {:?} after it was closed; the notes held on it are released", began.elapsed());
                    }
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
            // The inputs are open: the MIDI outputs open again.
            sys::let_outputs_open(outputs);
            Ok(out)
        }
    }

    fn connect(name: &str, port: &sys::Port, feed: &Arc<MidiFeed>) -> Result<(Gate, sys::Connection), String> {
        let index = feed.ports().assign(name);
        let feed = Arc::clone(feed);
        let gate: Gate = Arc::new(AtomicBool::new(true));
        let open = Arc::clone(&gate);
        let connection = sys::connect(port, move |bytes| feed.receive_while_open(&open, index, bytes))?;
        Ok((gate, connection))
    }

    /// The system's MIDI service through midir (ALSA sequencer, CoreMIDI).
    #[cfg(not(target_os = "windows"))]
    mod sys {
        use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};

        const CLIENT: &str = super::super::INPUT_CLIENT;

        pub(super) struct Scanner(MidiInput);
        pub(super) type Connection = MidiInputConnection<()>;

        /// A port that comes back is heard by a connection opened next to the old ones.
        pub(super) const REOPEN_ALL_FOR_NEW: bool = false;

        /// A port the system lists, with what tells it apart from another with the same name:
        /// the system's id for it (an ALSA address, a CoreMIDI unique id), with its name.
        pub(super) struct Port {
            pub(super) identity: String,
            pub(super) raw: String,
            port: MidiInputPort,
        }

        impl Scanner {
            pub(super) fn new() -> Result<Scanner, String> {
                MidiInput::new(CLIENT).map(Scanner).map_err(|e| format!("MIDI is not available: {e}"))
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

        pub(super) fn connect(port: &Port, mut on_message: impl FnMut(&[u8]) + Send + 'static) -> Result<Connection, String> {
            let mut input = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
            // Clock, SysEx and active sensing are not used; do not wake up for them.
            input.ignore(Ignore::All);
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
        /// of its name without one and how many those are), with its name.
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
            let (hold, all) = crate::sync_output::hold_outputs(std::time::Duration::from_millis(500));
            if !all {
                log::warn!("MIDI input: a MIDI output did not close in time; an input opened again now may stay silent");
            }
            hold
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
            // SysEx is not used: no SysEx buffers, so closing never waits for the driver to give
            // them back. Clock and active sensing arrive and are dropped by the feed.
            soundcraft_winmm_midi::Input::open(&port.port, false, Box::new(on_message))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod backend {
    use super::{MidiFeed, MidiPort};
    use std::sync::Arc;

    #[derive(Default)]
    pub(super) struct Backend;

    impl Backend {
        pub(super) fn close_all(&mut self, _feed: &MidiFeed) {}

        pub(super) fn sync(&mut self, _disabled: &[String], _feed: &Arc<MidiFeed>) -> Result<Vec<MidiPort>, String> {
            Err("MIDI devices are not supported on this system yet".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let ev = |port, status, data1, data2| LiveMidi { offset: 0, port, status, data1, data2 };
        assert_eq!(got, [ev(3, 0x90, 60, 100), ev(1, 0xC5, 7, 0), ev(3, 0x80, 60, 0x7F)]);
        assert_eq!(f.activity(), (3, Some(ev(3, 0x80, 60, 0x7F))));
    }

    #[test]
    fn malformed_messages_from_a_device_are_dropped_or_masked() {
        let f = MidiFeed::default();
        // Too short for their kind, not a status byte, system messages, nothing at all.
        for bad in
            [&[0x90][..], &[0x90, 60], &[0xB0, 7], &[0xE0, 1], &[0xC0], &[0xD0], &[60, 100, 0], &[0x7F], &[0xF0, 1, 2, 0xF7], &[0xFF, 0, 0], &[]]
        {
            f.receive(0, bad);
        }
        assert_eq!((f.activity().0, f.dropped(), f.take_lost()), (0, 0, 0), "none of them counts");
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

    /// End to end with the system's MIDI service: a virtual device shows up in the port list, what
    /// it sends arrives, and when it goes away its port is closed and marked as having lost input.
    /// Skipped where there is no MIDI service (a CI machine without the ALSA sequencer).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_virtual_device_is_found_heard_and_followed_when_it_goes_away() {
        use midir::os::unix::VirtualOutput;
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
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, || ()).0);
        assert!(open.is_empty(), "no connection is left open when KB is opened");
        // SYN is opened again under its name, so its port keeps its index and the keys held on
        // it are released by its new connection: plugging KB in cuts nothing off.
        assert_eq!(feed.take_lost(), 0, "SYN ({syn}) keeps its notes; KB ({kb}) was released when it went");
        assert!(syn_gate.load(Ordering::Acquire), "SYN's connection delivers until it is dropped");
        // The next scan lists the same ports: nothing is new, nothing is closed.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ()), ("kb-path".to_string(), "KB".to_string(), gate(), ())];
        let seen: Vec<String> = listed.iter().map(|(i, _)| i.clone()).collect();
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, || ()).0);
        assert_eq!(open.len(), 2);
        // A port listed before that failed to open is not new: the others are not reopened for it
        // at every scan.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |_| true, || ()).0);
        // A new port that is switched off (or cannot be used) is not opened: nothing to close for.
        let seen = ["syn-path".to_string()];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, || ()).0);
        assert_eq!(open.len(), 1);
        // Nothing open: nothing to close (the first scan).
        let mut none: Vec<(String, String, Gate, ())> = Vec::new();
        let (closed, held) = close_all_for_new(&mut none, &[], &listed, |_| true, || "held");
        assert!(!closed);
        assert_eq!(held, Some("held"), "the MIDI outputs are closed for a new port all the same");
        // Nothing new: the outputs are not touched.
        let seen: Vec<String> = listed.iter().map(|(i, _)| i.clone()).collect();
        assert_eq!(close_all_for_new(&mut none, &seen, &listed, |_| true, || "held"), (false, None));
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
    fn a_port_that_comes_back_switched_off_still_reopens_the_others_when_switched_on() {
        let id = |a: &str, b: &str| (a.to_string(), b.to_string());
        let gate = || Arc::new(AtomicBool::new(true));
        // SYN stays open; KB was removed and is back, switched off: nothing is opened for it.
        let mut open = vec![("syn-path".to_string(), "SYN".to_string(), gate(), ())];
        let listed = [id("syn-path", "SYN"), id("kb-path", "KB")];
        let seen = ["syn-path".to_string()];
        assert!(!close_all_for_new(&mut open, &seen, &listed, |i| i == 0, || ()).0);
        let seen = settled(&seen, &listed, &open, true);
        assert_eq!(seen, ["syn-path"], "KB came back while SYN's older connection stayed open");
        // A later scan, KB still off: it stays out.
        let seen = settled(&seen, &listed, &open, true);
        assert_eq!(seen, ["syn-path"]);
        // KB is switched on: SYN's connection is closed before KB is opened.
        assert!(close_all_for_new(&mut open, &seen, &listed, |_| true, || ()).0);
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
            let (_, held) = close_all_for_new(&mut s.open, &s.seen, &listed, wanted, || ());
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
        let e = LiveMidi { offset: 0, port: 1, status: 0x90, data1: 60, data2: 100 };
        let capacity = RECORDED.next_power_of_two();
        for at in 0..capacity + 3 {
            f.record(at as i64, &e);
        }
        let mut out = Vec::new();
        f.take_recorded(&mut out);
        assert_eq!((out.len(), f.take_recorded_lost(), f.take_recorded_lost()), (capacity, 3, 0));
        // The next event that fits comes after an entry that ends every held note.
        f.record(99, &LiveMidi { status: 0x80, ..e });
        out.clear();
        f.take_recorded(&mut out);
        assert_eq!(out.len(), 2);
        assert!(out[0].is_lost() && out[0].port == u8::MAX && out[0].at == 99);
        assert_eq!((out[1].status, out[1].is_lost()), (0x80, false));
        // Ports that lost input get an entry each; a port without an index means all of them.
        f.record_lost(7, midi_port_bit(0) | midi_port_bit(4));
        f.record_lost(8, midi_port_bit(3) | midi_port_bit(u8::MAX));
        out.clear();
        f.take_recorded(&mut out);
        assert_eq!(out.iter().map(|e| (e.at, e.port, e.is_lost())).collect::<Vec<_>>(), [(7, 0, true), (7, 4, true), (8, u8::MAX, true)]);
    }

    #[test]
    fn recorded_events_come_back_with_their_position() {
        let f = MidiFeed::default();
        f.record(48_000, &LiveMidi { offset: 9, port: 2, status: 0x91, data1: 64, data2: 90 });
        let mut out = Vec::new();
        f.take_recorded(&mut out);
        f.take_recorded(&mut out);
        assert_eq!(out, [RecordedMidi { at: 48_000, port: 2, status: 0x91, data1: 64, data2: 90 }]);
    }
}
