use super::{
    Arc, AtomicBool, AtomicU32, Auditions, BLOCK, BTreeMap, Cmd, HashMap, HashSet, MAX_MAIN_CHANNELS, MeterSnapshot, MixEngine, Ordering,
    OutputTrouble, Plugin, PluginEditor, PluginStateReader, PluginStates, PreparedInstance, PreparedPathPdc, Range, ReadState, Receiver, Samples,
    Sender, Session, Shared, StateGenerations, StripMeter, TrackId, devices, itu_stereo_fold, line, main_channels, midi, record,
};
#[cfg(test)]
use super::{OLD_SESSIONS, SyncSender, sync_channel};
use soundcraft_dsp::ParamAdmission;
use soundcraft_dsp::offline::LiveKernel;
use soundcraft_mix::{LiveMidi, MAX_CHANNELS, Parts, PartsMaker, PreparedSendSession, main_first_channel, midi_port_bit, midi_thru};
use soundcraft_model::{ChannelFormat, TrackKind, TrackPlugins};
use std::sync::{Mutex, MutexGuard, TryLockError, Weak};

impl Fault {
    /// The state of an ASIO output that runs on `record_clock`, the callback clock an input opened
    /// before it already shares.
    #[cfg(all(windows, feature = "asio"))]
    pub(crate) fn with_record_clock(record_clock: std::sync::Arc<crate::record_clock::OutputClock>) -> Fault {
        Fault { record_clock, ..Fault::default() }
    }
}

/// How the audio output is doing, for the UI.
#[derive(Default)]
pub(crate) struct Fault {
    /// Callback cycles of an ASIO output, shared with a recorder on the same device.
    #[cfg(all(windows, feature = "asio"))]
    pub(crate) record_clock: std::sync::Arc<crate::record_clock::OutputClock>,
    /// A block panicked: output stays silent from then on.
    pub(crate) failed: AtomicBool,
    /// The device went away or the stream was invalidated: a reconnect restores audio, and with
    /// `reset` the UI reopens the device itself.
    pub(crate) gone: AtomicBool,
    /// Set with `gone` when the stream was invalidated on a device that is still present (cpal's
    /// `StreamInvalidated` on any audio system, such as an ASIO driver's reset request), so the UI
    /// can reopen it without asking the user.
    pub(crate) reset: AtomicBool,
    /// The device stopped asking for audio while playing (reported as `Stalled`): only a
    /// reconnect can restore audio, as for a lost stream. Kept on every audio system, from one
    /// observation: on Windows (WASAPI, a Model 12 just replugged) Play was accepted after the
    /// stall with the position stuck at 0. Also seen after a Windows sleep and wake (Model 12):
    /// the output stalled, and again after each Reconnect until the interface was replugged (see
    /// the UI's `STALLED_AGAIN`).
    stalled: AtomicBool,
    /// Blocks so far, to tell a device that stopped asking for audio.
    pub(crate) beats: std::sync::atomic::AtomicU64,
    /// One more than `beats` was where the output was last found stalled; 0 if it never was.
    pub(crate) stalled_at: std::sync::atomic::AtomicU64,
    /// Frames an ASIO output has asked for so far, to tell a clock that stopped keeping time.
    #[cfg(all(windows, feature = "asio"))]
    pub(crate) asio_frames: std::sync::atomic::AtomicU64,
    /// The UI has been told of a bug or a lost device.
    reported: AtomicBool,
    /// The UI has been told of a stall or a slow clock since the transport last started
    /// ([`Fault::playing_again`]). Apart from `reported`, so a second Play on a stream that is
    /// still slow is stopped again, and a device lost later is still told.
    clock_reported: AtomicBool,
    /// The UI has been told of a reset. Apart from `reported`, so a reset that follows a stall or a
    /// slow clock already reported is still told once: the UI reopens the device on a reset.
    reset_reported: AtomicBool,
    /// Underruns the device reported, callbacks that overran their buffer period, and the worst
    /// callback's share of its buffer time (‰), since the stream opened or the last
    /// [`Player::take_health`], and the device callbacks in that time.
    xruns: std::sync::atomic::AtomicU64,
    late_callbacks: std::sync::atomic::AtomicU64,
    worst_load: AtomicU32,
    callbacks: std::sync::atomic::AtomicU64,
    /// Underruns the device reported since the stream opened; [`Player::take_health`] leaves it.
    dropouts: std::sync::atomic::AtomicU64,
}

/// How the realtime audio path keeps up, for the UI and for stress tests: since the output
/// opened, or since the last [`Player::take_health`].
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct AudioHealth {
    /// Device callbacks (none for the silent clock).
    pub callbacks: u64,
    /// Underruns (dropouts) the device reported.
    pub xruns: u64,
    /// Callbacks that overran their buffer period. Not every one is an audible gap, and the
    /// device may report the same overrun as an xrun too (CoreAudio does).
    pub late_callbacks: u64,
    /// The slowest callback's render time as a share of its buffer period, to 0.001 (1.0 = it
    /// overran).
    pub worst_load: f64,
}

impl Fault {
    /// Whether the output still plays: the engine runs, the device is there, and it has not stalled.
    pub(crate) fn works(&self) -> bool {
        !self.lost()
    }

    /// True while the output cannot play: a block panicked, the stream was lost, or the device
    /// stopped asking for audio. Unlike [`Fault::trouble`], it keeps answering after the UI has
    /// been told.
    pub(crate) fn lost(&self) -> bool {
        self.failed.load(Ordering::Relaxed) || self.gone.load(Ordering::Relaxed) || self.stalled.load(Ordering::Relaxed)
    }

    /// Whether the audio output has stopped permanently (stream lost or callback panicked).
    pub(crate) fn is_dead(&self) -> bool {
        self.gone.load(Ordering::Relaxed) || self.failed.load(Ordering::Relaxed)
    }

    /// The stream was lost; `reset` when it asked to be rebuilt on a present device. The first
    /// lost-stream error classifies the loss, as on the input (`record.rs`): a device that went
    /// away and then reports an invalidated stream stays a lost device, not a reset to reopen.
    pub(crate) fn note_lost(&self, reset: bool) {
        if !self.gone.load(Ordering::Acquire) {
            // Set before `gone`, so a reader that sees `gone` also sees whether it was a reset.
            self.reset.store(reset, Ordering::Relaxed);
            self.gone.store(true, Ordering::Release);
        }
    }

    /// A new Play starts: a stall or a slow clock is told again if it is still there. A bug, a
    /// lost device and a reset stay told once.
    pub(crate) fn playing_again(&self) {
        self.clock_reported.store(false, Ordering::Relaxed);
    }

    /// What stopped the output, once; a reset once more after any other trouble, and a stall or
    /// slow clock once for each Play. `clock` is what the watch on the device's callbacks found,
    /// if anything.
    pub(crate) fn trouble(&self, clock: Option<OutputTrouble>) -> Option<OutputTrouble> {
        let trouble = if self.failed.load(Ordering::Relaxed) {
            OutputTrouble::Bug
        } else if self.gone.load(Ordering::Acquire) {
            if self.reset.load(Ordering::Relaxed) { OutputTrouble::Reset } else { OutputTrouble::Gone }
        } else if clock == Some(OutputTrouble::Stalled) || self.stalled.load(Ordering::Relaxed) {
            // Kept: the stall is measured only while playing, and the transport stops on it.
            self.stalled.store(true, Ordering::Relaxed);
            return (!self.clock_reported.swap(true, Ordering::Relaxed)).then_some(OutputTrouble::Stalled);
        } else {
            let clock = clock?;
            return (!self.clock_reported.swap(true, Ordering::Relaxed)).then_some(clock);
        };
        if trouble == OutputTrouble::Reset {
            self.reported.store(true, Ordering::Relaxed);
            return (!self.reset_reported.swap(true, Ordering::Relaxed)).then_some(trouble);
        }
        (!self.reported.swap(true, Ordering::Relaxed)).then_some(trouble)
    }

    /// A device callback rendered `frames` at `rate` in `took`. Lock-free and allocation-free.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn note_callback(&self, took: std::time::Duration, frames: usize, rate: f64) {
        self.callbacks.fetch_add(1, Ordering::Relaxed);
        if frames == 0 || rate <= 0.0 {
            return;
        }
        let load = took.as_secs_f64() * rate / frames as f64;
        if load > 1.0 {
            self.late_callbacks.fetch_add(1, Ordering::Relaxed);
        }
        self.worst_load.fetch_max((load * 1000.0).min(f64::from(u32::MAX)) as u32, Ordering::Relaxed);
    }

    /// The stream reported an error (on the audio thread or another). A lost stream is recorded
    /// as gone (or, for an invalidated stream on a present device, as a reset: see
    /// [`Fault::note_lost`]); a transient xrun is counted and the stream keeps playing. True for an
    /// xrun.
    pub(crate) fn note_stream_error(&self, e: &cpal::Error) -> bool {
        if devices::stream_lost(e) {
            self.note_lost(devices::stream_reset(e));
        } else if e.kind() == cpal::ErrorKind::Xrun {
            self.xruns.fetch_add(1, Ordering::Relaxed);
            self.dropouts.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub(crate) fn dropouts(&self) -> u64 {
        self.dropouts.load(Ordering::Relaxed)
    }

    pub(crate) fn health(&self) -> AudioHealth {
        AudioHealth {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            xruns: self.xruns.load(Ordering::Relaxed),
            late_callbacks: self.late_callbacks.load(Ordering::Relaxed),
            worst_load: f64::from(self.worst_load.load(Ordering::Relaxed)) / 1000.0,
        }
    }

    /// The health so far, counting afresh from here: each counter is swapped for zero, so an
    /// event the callback records meanwhile lands in this reading or the next, never in neither.
    pub(crate) fn take_health(&self) -> AudioHealth {
        AudioHealth {
            callbacks: self.callbacks.swap(0, Ordering::Relaxed),
            xruns: self.xruns.swap(0, Ordering::Relaxed),
            late_callbacks: self.late_callbacks.swap(0, Ordering::Relaxed),
            worst_load: f64::from(self.worst_load.swap(0, Ordering::Relaxed)) / 1000.0,
        }
    }
}

/// Some ASIO drivers keep calling back sporadically after USB removal. Count actual device frames
/// over a full stall interval so those callbacks cannot indefinitely mask a dead audio clock.
/// `seen` holds the frames at the window's start, when it started, and the last look. A look
/// further apart than [`ASIO_LOOK_GAP`] from the last one starts a new window: the machine slept
/// or the app ran no frames, and the frames since then say nothing about the time before.
#[cfg(any(test, all(windows, feature = "asio")))]
pub(crate) fn asio_clock_slow(
    seen: &mut Option<(u64, std::time::Instant, std::time::Instant)>,
    frames: u64,
    now: std::time::Instant,
    rate: u32,
    playing: bool,
) -> bool {
    if !playing || seen.is_some_and(|(_, _, looked)| now.saturating_duration_since(looked) > ASIO_LOOK_GAP) {
        *seen = None;
    }
    if !playing {
        return false;
    }
    let (previous, since, _) = *seen.get_or_insert((frames, now, now));
    if let Some((_, _, looked)) = seen {
        *looked = now;
    }
    let elapsed = now.saturating_duration_since(since);
    if elapsed < STALL {
        return false;
    }
    *seen = Some((frames, now, now));
    // Allow normal callback jitter and brief load spikes; only a severe, sustained slowdown counts.
    (frames.wrapping_sub(previous) as f64) < f64::from(rate) * elapsed.as_secs_f64() * 0.5
}

/// Looks at an ASIO output's frames further apart than this start its window afresh (see
/// [`asio_clock_slow`]).
#[cfg(any(test, all(windows, feature = "asio")))]
pub(crate) const ASIO_LOOK_GAP: std::time::Duration = std::time::Duration::from_millis(2_500);

/// How long a playing output may go without a block before it counts as stalled.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const STALL: std::time::Duration = std::time::Duration::from_secs(2);

/// True once the block count `beats` has stood still for `STALL` while playing; `seen` is the
/// count last seen and since when.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn stalled(seen: &mut Option<(u64, std::time::Instant)>, beats: u64, playing: bool) -> bool {
    match *seen {
        Some((b, since)) if playing && b == beats => since.elapsed() >= STALL,
        _ => {
            *seen = Some((beats, std::time::Instant::now()));
            false
        }
    }
}

/// Fill one block with `fill`. If it panics, the block and every later one are silent and the
/// transport stops, rather than the panic taking the app down.
pub(crate) fn guarded_block(fault: &Fault, shared: &Shared, out: &mut [f32], fill: impl FnOnce(&mut [f32])) {
    fault.beats.fetch_add(1, Ordering::Relaxed);
    if fault.failed.load(Ordering::Relaxed) || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fill(out))).is_err() {
        fault.failed.store(true, Ordering::Relaxed);
        shared.playing.store(false, Ordering::Relaxed);
        shared.scrubbing.store(false, Ordering::Relaxed);
        out.fill(0.0);
    }
}

/// A command and its return storage in one control-owned slot. The callback never needs
/// to send newly retired resources into a second, possibly full, channel.
pub(crate) type PublicationSlot = Mutex<Publication>;

/// A routing change may also remove a plan.
struct PathChange(Option<PreparedPathPdc>);

/// Until a block renders, only the latest change needs to be installed. A
/// contended return slot can defer retirement, never adoption of the next plan.
enum PathTransfer {
    Pending(PathChange),
    Retired(PreparedPathPdc),
}

pub(crate) struct Publication {
    path: Option<PathChange>,
    retired_path: Option<PreparedPathPdc>,
    pub(crate) session: Option<PreparedSendSession>,
    /// The number the MIDI outputs know the session by.
    generation: u64,
    instances: Vec<PreparedInstance>,
    failed: Vec<(TrackId, usize)>,
    auditions: Option<Auditions>,
    gone: Vec<TrackId>,
    old_session: Option<PreparedSendSession>,
    old_mix: Option<MixEngine>,
    /// The callback's buffers for another main format, and what they replaced.
    output: Option<(Vec<Vec<f32>>, line::Line)>,
    retired: Vec<Box<dyn Plugin>>,
    pub(crate) synced_retired: Vec<Box<dyn Plugin>>,
    /// What an earlier synchronization retired and could not hand back, because its slot was in use just then.
    pub(crate) left_retired: Vec<Box<dyn Plugin>>,
    /// What the audio thread would otherwise make itself; back here when the engine has no room for it.
    parts: Option<Parts>,
    /// The engine for a session at another sample rate.
    mix: Option<MixEngine>,
    /// The parts it took, with what they replaced.
    synced_parts: Vec<Parts>,
    /// Empty meters for the new tracks, for `unsent` and for the snapshot the UI reads.
    pub(crate) meters: [HashMap<TrackId, StripMeter>; 2],
    old_meters: Vec<StripMeter>,
}

impl Publication {
    #[cfg(test)]
    pub(crate) fn retains_path(&self) -> bool {
        self.retired_path.is_some()
    }

    /// Whether a path plan waits here for the callback.
    #[cfg(test)]
    pub(crate) fn waits_with_path(&self) -> bool {
        self.path.as_ref().is_some_and(|change| change.0.is_some())
    }

    /// `session` with `instances`, all else left to the callback.
    #[cfg(test)]
    pub(crate) fn bringing(session: Arc<Session>, instances: Vec<PreparedInstance>) -> Self {
        let ahead = Ahead { path: None, output: None, parts: None, mix: None, meters: Default::default(), slots: instances.len() };
        Self::new(PreparedSendSession::owned(session), 1, instances, Vec::new(), Vec::new(), None, ahead)
    }

    fn new(
        session: PreparedSendSession,
        generation: u64,
        instances: Vec<PreparedInstance>,
        failed: Vec<(TrackId, usize)>,
        gone: Vec<TrackId>,
        auditions: Option<Auditions>,
        ahead: Ahead,
    ) -> Self {
        let Ahead { path, output, parts, mix, meters, slots } = ahead;
        Self {
            path,
            retired_path: None,
            session: Some(session),
            generation,
            instances,
            failed,
            auditions,
            old_session: None,
            old_mix: None,
            output,
            old_meters: Vec::with_capacity(gone.len().saturating_mul(2)),
            gone,
            retired: Vec::with_capacity(slots),
            synced_retired: Vec::with_capacity(slots),
            left_retired: Vec::with_capacity(slots),
            synced_parts: soundcraft_mix::offers(),
            parts,
            mix,
            meters,
        }
    }
}

/// The session a rendered block is of, as the MIDI outputs know it: its generation, sample rate and
/// mixer delay.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
type Rendered = (u64, soundcraft_time::SampleRate, usize);

/// What is made ahead for the audio thread.
struct Ahead {
    /// When the routing graph changes.
    path: Option<PathChange>,
    /// When the main format changes.
    output: Option<(Vec<Vec<f32>>, line::Line)>,
    parts: Option<Parts>,
    mix: Option<MixEngine>,
    /// Of the new tracks.
    meters: [HashMap<TrackId, StripMeter>; 2],
    /// How many plugins can go.
    slots: usize,
}

/// Empty meters for the tracks of `s` that are not in `known`, in maps with room for every track.
fn new_meters(s: &Session, known: &HashSet<TrackId>, maker: &PartsMaker) -> [HashMap<TrackId, StripMeter>; 2] {
    let new = || s.tracks.iter().filter(|t| !known.contains(&t.id));
    [(); 2].map(|()| {
        let mut meters = HashMap::with_capacity(if new().next().is_some() { s.tracks.len().saturating_mul(2) } else { 0 });
        meters.extend(new().map(|t| (t.id, StripMeter::with_channels(maker.channels(t.id)))));
        meters
    })
}

/// Realtime tape-style scrub and shuttle state owned by the audio callback.
#[derive(Default)]
struct ScrubState {
    active: bool,
    ending: bool,
    shuttle: bool,
    shuttle_speed: f64,
    track: Option<TrackId>,
    pos: f64,
    target: f64,
    vel: f64,
    gain: f32,
}

/// State owned by the audio callback.
pub(crate) struct AudioState {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    clock: Option<super::sync_clock::Publisher>,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) device_timing: Option<super::sync_clock::DeviceTiming>,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub(crate) device_buffer_frames: usize,
    rx: Receiver<Cmd>,
    pub(crate) shared: Arc<Shared>,
    pub(crate) session: PreparedSendSession,
    session_generation: u64,
    /// The session the last rendered block is of.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    rendered: Option<Rendered>,
    /// Frames of an earlier session that wait before those of the last rendered block: whose they
    /// are, and how many are still to be played (fractional).
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    old_tail: Option<(Rendered, f64)>,
    pub(crate) mix: MixEngine,
    /// The playhead: the next frame out.
    pos: Samples,
    /// The next frame to render. It is ahead of `pos` by the frames that wait in `line`, and may
    /// be in a later round of the loop.
    next: Samples,
    /// Rounds of the loop the render has begun and the playhead has not.
    rounds_ahead: u8,
    /// Whether the render has gone round the loop since Play or Locate.
    wrapped: bool,
    playing: bool,
    rendered_since_reset: bool,
    path_transfer: Option<(PathTransfer, Arc<PublicationSlot>)>,
    end: Option<Samples>,
    looped: Option<Range>,
    /// The block just rendered (planar, main channels), before it joins `line`.
    pending: Vec<Vec<f32>>,
    /// Stereo fold-down gains per main channel (used when the device has fewer channels).
    fold: [(f32, f32); MAX_MAIN_CHANNELS],
    /// The rendered frames that wait to be played: how many, the position in them (fractional) of
    /// the next frame out, and the frames. The last one is the frame before `next`.
    pub(crate) pending_len: usize,
    /// The main mix's delay compensation ([`MixEngine::latency`]) the last block that waits to be
    /// played was rendered with: a stamp of one of its frames counts with it, not with that of a
    /// block rendered after it.
    pending_latency: usize,
    /// How many of the waiting frames come from blocks rendered with another compensation, and
    /// that one.
    former_latency: (usize, usize),
    pub(crate) read: f64,
    line: line::Line,
    pub(crate) device_rate: f64,
    /// When the device callback that is filling now was called (set by the output stream; `None`
    /// for the silent clock).
    pub(crate) callback_at: Option<std::time::Instant>,
    /// When that callback's first frame is heard, on the stream clock (see
    /// [`super::latency::clock_seconds`]); `None` where the output does not share its clock with
    /// the input (see [`super::latency::shares_stream_clock`]).
    pub(crate) playback_clock: Option<f64>,
    /// The frame of that callback's buffer this fill starts at.
    pub(crate) chunk_offset: usize,
    /// A Play was read since the last fill: this fill starts the pass.
    pass_started: bool,
    /// The stamp of the pass's first sample, until the UI's lock lets it be published.
    pending_pass: Option<super::latency::Heard>,
    /// A record pass began (its number, see [`super::latency::HeardStamps::begin_record`]): the
    /// next fill that plays latches the first sample it outputs as the pass's record stamp.
    record_begun: Option<u64>,
    /// That record stamp, until the UI's lock lets it be published.
    pending_record: Option<(u64, super::latency::Heard)>,
    /// The stamp of the last fill, while the next one goes on from it (see `stamp_heard`).
    last_heard: Option<super::latency::Heard>,
    /// A record stamp was latched by the last fill: this fill notes the one after it.
    record_after: Option<u64>,
    /// The stamps of the fills just before and just after the record stamp, until the UI's lock
    /// lets them be published (see [`super::latency::HeardStamps::record_beside`]).
    pending_beside: Option<super::latency::Beside>,
    input: Option<Arc<record::InputRing>>,
    /// `input` is captured on the interface the output opened on, as [`Cmd::Input`] said.
    one_interface: bool,
    /// The monitor input went unread (stopped, nothing monitored) since it was last read: what it
    /// holds is from before anyone listened, so the first callback that reads it again drops it
    /// ([`record::InputRing::clear`]).
    input_unread: bool,
    recording: bool,
    /// This block is the first of a play that started with recording on.
    pub(crate) started_now: bool,
    /// The record pass records MIDI only ([`soundcraft_mix::MixEngine::midi_only`]).
    midi_only: bool,
    /// [`Cmd::MidiOnlyPass`] came: the next pass that starts is MIDI only.
    next_midi_only: bool,
    /// The range the recording punches into ([`crate::Player::set_punch`]).
    punch: Option<Range>,
    /// Whether this selected pass has MIDI to monitor beyond a short post-roll.
    midi_drain: bool,
    /// The takes of busses the recording fills ([`crate::Player::record_busses`]).
    taps: Option<Arc<[record::BusTap]>>,
    /// Scratch for them: a block of the widest bus, planar and interleaved.
    tapped: (Vec<Vec<f32>>, Vec<f32>),
    midi: Option<Arc<midi::MidiFeed>>,
    /// Live MIDI events not played yet, of this callback and earlier ones ([`MIDI_WAITING`] at most): frames (session
    /// rate) until each is due.
    midi_pending: Vec<(i64, LiveMidi)>,
    /// The delay every live event gets so that all keep their spacing: one callback (frames).
    midi_delay: i64,
    /// Ports ([`midi_port_bit`]) that lost events and still have to let go of their notes in
    /// the engine: it is told with the next block it renders.
    midi_lost: u64,
    /// The audition queue's place of `mix.audition[0]`: the auditions taken for the next block
    /// are the ones from there on, in order ([`AudioState::take_auditions`]).
    audition_from: usize,
    /// Auditions queued before this place were cancelled by a Play, Stop or Locate
    /// ([`Cmd::CutAuditions`]): they are dropped, whether already taken or still queued.
    audition_cut: usize,
    /// Adds the file being listened to, after the session's mix.
    preview: crate::preview::PreviewOut,
    /// For each port (by the place of its bit in `midi_lost`), the time up to which its losses
    /// were dealt with at their mark in the queue: the port's flag for the same loss, seen a
    /// callback later, is not a second loss.
    midi_loss_seen: [i64; 64],
    /// For each port, the time of the last loss that was dealt with from the port's flag (and
    /// written to the take from it): the mark of that same loss, which gets into the queue only
    /// with the next event, is not a second loss.
    midi_flag_seen: [i64; 64],
    /// The transport speed of the last callback: the playhead moved at it while the events the
    /// next callback takes were arriving.
    midi_speed: f64,
    /// Times loop recording went back to the start of the loop since the take was last written
    /// to. A short loop goes round several times in one callback.
    midi_wraps: u8,
    /// The furthest position written to the take in the round of the pass it is writing
    /// (`Samples::MIN`: none). Where the pass stops is not before it (`TakeWriter::heard`). A
    /// callback that runs late reads events that are older than it thinks by its lateness: they
    /// are not written before it either (`TakeWriter::at`).
    midi_reach: Samples,
    /// Times loop recording went back to the start of the loop since the pass began, the
    /// transport started or moved: the rounds the render went, written to the take or not. A
    /// SysEx message is stamped with when it began, which may be rounds ago by the time its last
    /// byte arrives (`TakeWriter::sysex`).
    midi_rounds: u32,
    /// `heard_from` in the first round of the pass, kept once the loop went round
    /// (`midi_rounds`): a SysEx message begun then is not placed before it.
    midi_first_floor: Samples,
    /// When the queue was last read to its end, on the clock of the stamps: what the take holds
    /// (`midi_reach`) arrived before then.
    midi_read_at: i64,
    /// The record pass a command of this callback ended, to be confirmed once the MIDI that
    /// arrived up to that command is written down.
    midi_ended: Option<u64>,
    /// The transport stopped while a record pass ran. The pass goes on until the command that
    /// ends it (the UI sends the two one after the other, and they may reach two callbacks):
    /// what arrived before the stop is still written down. The value is the time up to which
    /// that holds, which is when the transport stopped (after playback ran to its end by itself
    /// the UI ends the pass only when it notices; for a Stop it gives the time itself, a little
    /// earlier). The ages of the pass's last events are counted up to then.
    midi_stopped: Option<i64>,
    /// The loop a pass was recording when the transport stopped (`midi_stopped`): the transport
    /// no longer plays it, but the pass goes on in it until the command that ends it, and is
    /// confirmed in the round the player was hearing.
    midi_stopped_loop: Option<Range>,
    /// Where the pass the transport stopped in (`midi_stopped`) was to end by itself: its take has nothing from there on,
    /// also not what is played while the pass waits for a late bus.
    midi_stopped_end: Option<Samples>,
    /// A command of this callback started a pass that the UI had begun while the transport was
    /// running: should the pass also end in this callback, its last read of the queue still
    /// counts from when it began.
    midi_started: bool,
    /// Wait for Note: the events that arrived since the one that starts the pass, while the
    /// transport is stopped ([`midi::MidiFeed::waited_event`]), and the losses of input among them
    /// (entries of status [`midi::RecordedMidi::LOST`]). The pass is not running yet; the command
    /// that starts it ([`Cmd::PlayFromEvent`]) writes them into the take. Room for
    /// [`MIDI_HELD`], allocated here and never grown.
    midi_held: Vec<(i64, LiveMidi)>,
    /// Wait for Note: when `midi_held` was full, the first event that did not fit and the ports
    /// ([`midi_port_bit`]) of all that did not: the take says input was lost there.
    midi_held_lost: Option<(i64, u64)>,
    /// Wait for Note: the time the pass that a note began counts from, once the command that
    /// turns recording on was read while stopped, until the one that starts the transport is
    /// ([`Cmd::PlayFromEvent`]). The UI stops waiting in between, and the feed no longer says a
    /// pass is pending: what arrives meanwhile is still held for the pass.
    midi_hold_from: Option<i64>,
    /// Where the transport will start for a pass begun from stop whose start command was read
    /// and whose Play was not: what is played until then goes there.
    midi_waiting: Option<Samples>,
    /// The same for a pass whose start command this callback read, also after its Play: should
    /// the pass end in this callback too, its last read of the queue still needs it.
    midi_started_at: Option<Samples>,
    /// Where the transport last started (Play), was moved to (Locate) or went round the loop to:
    /// the first position the player heard since. A recorded event heard before it (in the first
    /// output latency) goes there.
    heard_from: Samples,
    /// Where the transport last started (Play) or was moved to (Locate), and the round (`laps`)
    /// it was then: Retrospective Record looks for what was heard no further back than that.
    started: (Samples, u32),
    /// Times the loop went round since the transport last started (a Locate does not start the
    /// count anew): the round being rendered, for the round marks of Retrospective Record.
    laps: u32,
    /// The round (counted like `laps`) the last event kept for Retrospective Record was heard in:
    /// one heard in a later round goes after a mark for each round between (`MidiFeed::retro`).
    retro_lap: u32,
    /// What this callback read the MIDI queue with (the state, its length and the speed), while a
    /// playback ran outside a record pass: what arrives after that read was still played in that
    /// playback, and is read before its end is marked ([`Self::read_before_mark`]).
    retro_read: Option<(Pass, i64, f64)>,
    /// Called between taking the MIDI in and reading the commands, for tests of what arrives
    /// right there.
    #[cfg(test)]
    pub(crate) before_commands: Option<Box<dyn FnMut() + Send>>,
    /// Called after the callback has looked at the state of the pass and before it takes the
    /// MIDI in, for tests of what happens right there.
    #[cfg(test)]
    pub(crate) before_capture: Option<Box<dyn FnMut() + Send>>,
    /// Retired plugin instances go back to the UI thread to be dropped there.
    #[cfg(test)]
    garbage: Sender<Vec<Box<dyn Plugin>>>,
    #[cfg(test)]
    old_sessions: Option<SyncSender<Arc<Session>>>,
    /// A contended publication stays here, before later commands in the same FIFO.
    pending_publication: Option<Arc<PublicationSlot>>,
    /// The last installed publication also returns retirements from the one final sync.
    sync_publication: Option<Arc<PublicationSlot>>,
    /// Engines for another sample rate, and output buffers for another main format, that no publication brought along.
    #[cfg(test)]
    pub(crate) made_here: usize,
    /// A loss reported before a publication stalled audition-queue reading.
    deferred_audition_loss: bool,
    #[cfg(test)]
    pub(crate) before_publication_sync: Option<Box<dyn FnMut() + Send>>,
    /// Counts the Play, Stop and Locate commands taken, for the app (see [`super::asked`]).
    taken: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// Meters of blocks rendered while the UI held the shared snapshot (`try_lock` failed), so
    /// their peaks reach it with the next block instead of being lost.
    pub(crate) unsent: MeterSnapshot,
    /// Deleted tracks still to drop from the shared snapshot (it was locked when they went).
    #[cfg(test)]
    forget_shared: Vec<TrackId>,
    /// Installed while the UI held the snapshot: their tracks still have to go in and out of it, oldest first.
    meters_due: Vec<Arc<PublicationSlot>>,
    /// Active single-track scrub audition state.
    scrub: ScrubState,
    /// Pre-allocated visited-bus scratch buffer for cycle-safe scrub routing checks.
    scrub_visited: Vec<soundcraft_model::BusId>,
}

/// Live MIDI events the engine is handed in one block, within what every instrument's own event
/// queue holds. More than that due in one block wait for the next one ([`AudioState::due_midi`]).
pub(crate) const MIDI_EVENTS: usize = 256;

/// Wait for Note: live MIDI events (and losses) held from the waited event until the pass
/// starts. The wait lasts until the UI notices the event and its command arrives: a frame and a
/// few callbacks, not one callback. So it holds as much as the recorded queue
/// ([`midi::RECORDED`]): a pass that a note starts keeps a burst played right after the key, as
/// a pass started with Play does. Allocated with the state (16 bytes an event, 256 KiB), never
/// on the audio thread.
pub(crate) const MIDI_HELD: usize = midi::RECORDED;

/// Live MIDI events waiting to be played: all that one callback can find in the queue from the
/// devices, on top of as many still waiting from the callbacks before. More than that counts as
/// lost input for the port that has the most in it (see `capture_midi`).
pub(crate) const MIDI_WAITING: usize = 2 * midi::INCOMING;

/// The bit ([`midi_port_bit`]) of the port with the most events in `waiting`.
fn busiest_port(waiting: &[(i64, LiveMidi)]) -> u64 {
    let mut counts = [0usize; 64];
    for (_, e) in waiting {
        if let Some(n) = counts.get_mut(midi_port_bit(e.port).trailing_zeros() as usize) {
            *n += 1;
        }
    }
    (0..64u32).zip(counts).max_by_key(|(_, n)| *n).map_or(0, |(bit, _)| 1u64 << bit)
}

/// For a main mix of `main` channels, and a line with the device's `hardware` channels, as the output paths play on
/// them, behind those.
fn new_output(main: usize, hardware: usize) -> (Vec<Vec<f32>>, line::Line) {
    (vec![vec![0.0; BLOCK]; main], line::Line::new(main + hardware))
}

fn new_engine(sr: f32) -> MixEngine {
    let mut m = MixEngine::new(sr, BLOCK);
    m.midi = Vec::with_capacity(MIDI_EVENTS);
    m.audition = Vec::with_capacity(crate::audition::AUDITIONS);
    m.set_external_instances(true);
    m.set_path_pdc_controlled();
    m.metronome = true;
    m.measure_loudness(true);
    m
}

impl AudioState {
    pub(crate) fn new(
        rx: Receiver<Cmd>,
        shared: Arc<Shared>,
        session: Arc<Session>,
        device_rate: f64,
        _garbage: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Self {
        let sr = session.sample_rate.as_f64() as f32;
        let nch = main_channels(&session);
        let mut unsent = MeterSnapshot::with_room();
        ensure_meter_tracks(&mut unsent, &session);
        let bus_cap = session.busses.len();
        AudioState {
            #[cfg(test)]
            garbage: _garbage,
            #[cfg(test)]
            old_sessions: None,
            pending_publication: None,
            sync_publication: None,
            #[cfg(test)]
            made_here: 0,
            deferred_audition_loss: false,
            #[cfg(test)]
            before_publication_sync: None,
            taken: None,
            fold: fold_gains(&session),
            rx,
            shared,
            mix: new_engine(sr),
            session: PreparedSendSession::owned_with_budget(session, 0),
            session_generation: 0,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            rendered: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            old_tail: None,
            pos: 0,
            next: 0,
            rounds_ahead: 0,
            wrapped: false,
            playing: false,
            rendered_since_reset: false,
            path_transfer: None,
            end: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            clock: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            device_timing: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            device_buffer_frames: 0,
            looped: None,
            pending: vec![vec![0.0; BLOCK]; nch],
            pending_len: 0,
            pending_latency: 0,
            former_latency: (0, 0),
            read: 0.0,
            line: line::Line::new(nch),
            device_rate,
            callback_at: None,
            playback_clock: None,
            chunk_offset: 0,
            pass_started: false,
            pending_pass: None,
            record_begun: None,
            pending_record: None,
            last_heard: None,
            record_after: None,
            pending_beside: None,
            input: None,
            one_interface: false,
            input_unread: false,
            recording: false,
            started_now: false,
            midi_only: false,
            next_midi_only: false,
            punch: None,
            midi_drain: false,
            taps: None,
            tapped: (vec![vec![0.0; BLOCK]; MAX_CHANNELS], vec![0.0; BLOCK * MAX_CHANNELS]),
            midi: None,
            midi_pending: Vec::with_capacity(MIDI_WAITING),
            midi_delay: 0,
            midi_lost: 0,
            audition_from: 0,
            audition_cut: 0,
            preview: crate::preview::PreviewOut::default(),
            midi_loss_seen: [i64::MIN; 64],
            midi_flag_seen: [i64::MIN; 64],
            midi_speed: 1.0,
            midi_wraps: 0,
            midi_reach: Samples::MIN,
            midi_rounds: 0,
            midi_first_floor: 0,
            midi_read_at: i64::MIN,
            midi_ended: None,
            midi_stopped: None,
            midi_stopped_loop: None,
            midi_stopped_end: None,
            midi_started: false,
            midi_held: Vec::with_capacity(MIDI_HELD),
            midi_held_lost: None,
            midi_hold_from: None,
            midi_waiting: None,
            midi_started_at: None,
            heard_from: 0,
            started: (0, 0),
            laps: 0,
            retro_lap: 0,
            retro_read: None,
            #[cfg(test)]
            before_commands: None,
            #[cfg(test)]
            before_capture: None,
            unsent,
            #[cfg(test)]
            forget_shared: Vec::new(),
            meters_due: Vec::with_capacity(soundcraft_mix::MAX_OFFERS),
            scrub: ScrubState::default(),
            scrub_visited: Vec::with_capacity(bus_cap.max(8)),
        }
    }

    /// Apply the commands sent since the last fill; `speed` is the one this fill renders at.
    fn drain(&mut self, speed: f64) {
        #[cfg(test)]
        let mut changed = false;
        // Whether the transport was rendering before these commands: a punch on the fly. A Play
        // read here starts rendering only with this fill.
        let mut rolling = self.playing;
        let mut answered = 0;
        while self.install_pending_publication() {
            let Ok(c) = self.rx.try_recv() else { break };
            let transport = matches!(c, Cmd::Play { .. } | Cmd::PlayFromEvent { .. } | Cmd::Stop | Cmd::Locate(_));
            answered += u64::from(transport);
            if transport || matches!(c, Cmd::Recording(..) | Cmd::Punch(..)) {
                self.shared.heard.midi_punch_read.store(false, Ordering::Relaxed);
            }
            match c {
                Cmd::Input(r, direct) => {
                    r.swap_block(&mut self.mix.input);
                    self.input = Some(r);
                    self.one_interface = direct;
                }
                Cmd::MidiOnlyPass => self.next_midi_only = true,
                Cmd::Midi(f) => {
                    self.mix.midi_ports = Some(Arc::clone(f.ports()));
                    self.midi = Some(f);
                    self.midi_held.clear();
                    self.midi_held_lost = None;
                    self.midi_hold_from = None;
                    // Another feed: releases of what is held now would never come.
                    self.midi_pending.clear();
                    self.midi_lost = u64::MAX;
                    // Its times are on its own clock.
                    self.midi_loss_seen = [i64::MIN; 64];
                    self.midi_flag_seen = [i64::MIN; 64];
                    self.midi_read_at = i64::MIN;
                }
                Cmd::CutAuditions(cut) => {
                    self.audition_cut = cut;
                    // Those already taken for the next block that were queued before the cut go:
                    // the Play, Stop or Locate after this resets the engine, and they would sound after it.
                    let d = cut.wrapping_sub(self.audition_from);
                    let k = if crate::audition::before(self.audition_from, cut) { d.min(self.mix.audition.len()) } else { 0 };
                    self.mix.audition.drain(..k);
                    self.audition_from = self.audition_from.wrapping_add(k);
                }
                Cmd::GiveOwn(track, slot, id) => {
                    // The plugin may have come with a session taken just before this.
                    self.finish_publication_sync();
                    self.mix.give_own(track, slot, id);
                }
                Cmd::ResendParam(track, slot, id) => self.mix.resend_param(&self.session, track, slot, id),
                Cmd::Publish(slot) => self.pending_publication = Some(slot),
                #[cfg(test)]
                Cmd::Forget(gone) => {
                    self.unsent.forget(&gone, &mut Vec::new());
                    if self.forget_shared.is_empty() {
                        self.forget_shared = gone;
                    } else {
                        self.forget_shared.extend_from_slice(&gone);
                    }
                    self.forget_meters();
                }
                Cmd::ResetLoudness => {
                    self.mix.reset_loudness();
                    // Nothing is rendered while the transport is stopped, so say so here.
                    self.unsent.loudness = self.mix.main_loudness;
                    self.unsent.loudness_resets_done += 1;
                    self.unsent.fresh = true;
                    if let Ok(mut m) = self.shared.meters.try_lock() {
                        m.loudness = self.unsent.loudness;
                        m.loudness_resets_done = self.unsent.loudness_resets_done;
                        m.fresh = true;
                    }
                }
                Cmd::Recording(r, pass) => {
                    self.recording = r;
                    // Only the pass `MidiOnlyPass` announced is MIDI only.
                    self.midi_only = r && std::mem::take(&mut self.next_midi_only);
                    // A new pass, or none: the last pass's punch range no longer applies.
                    self.punch = None;
                    self.midi_drain = false;
                    // The heard moment of the record start is latched as the pass begins: once
                    // the loop has gone round, the record start is heard again in later rounds.
                    self.record_begun = r.then(|| self.shared.heard.latest_record());
                    // Rounds a pass that ends here owes the take (rendered, not heard yet), and
                    // how far its take reached, are still settled by the capture that ends it
                    // (`fill` kept them). A pass begun while the transport runs may have written
                    // to the take before this command was read: it keeps how far that reached.
                    if r {
                        self.midi_wraps = 0;
                        self.midi_rounds = 0;
                    } else {
                        self.midi_reach = Samples::MIN;
                    }
                    self.midi_stopped = None;
                    self.midi_waiting = None;
                    self.midi_hold_from = None;
                    // The pass has begun here: its start is no longer waited for.
                    if r && let Some(feed) = &self.midi {
                        // A pass that a note began from stop: held for until its start is read.
                        if !self.playing && feed.event_pass_pending() {
                            self.midi_hold_from = Some(feed.record_from());
                        }
                        if feed.begin_pending() {
                            self.midi_waiting = feed.pass_start();
                            self.midi_started_at = self.midi_waiting;
                        }
                        self.midi_started = self.playing && feed.begin_pending();
                        feed.pass_begun();
                    }
                    // The UI thread waits for this pass before it builds the clips. It is told
                    // once the callback has also taken what arrived since it last looked at the
                    // MIDI queue (see `fill`).
                    if !r && pass != 0 {
                        self.midi_ended = Some(self.midi_ended.map_or(pass, |p| p.max(pass)));
                    }
                }
                Cmd::Punch(p, midi) => {
                    self.punch = p;
                    self.midi_drain = midi;
                }
                // `Side` holds the ones that go, so that they are freed on the UI thread.
                Cmd::Busses(taps) => self.taps = Some(taps),
                #[cfg(test)]
                Cmd::Session(s, instances, auditions) => {
                    changed = true;
                    if (s.sample_rate.as_f64() - self.session.sample_rate.as_f64()).abs() > 0.5 {
                        let mut old = std::mem::replace(&mut self.mix, new_engine(s.sample_rate.as_f64() as f32));
                        // Keep even an incompatible graph owned until the control-side return
                        // slot is available. Rate checks keep its histories out of the render.
                        self.mix.replace_path_pdc(old.replace_path_pdc(None));
                        self.mix.set_auditions(old.auditions());
                        self.mix.watch_as(&old);
                        // The auditions taken for the next block go with it (both hold
                        // `AUDITIONS`: nothing is allocated).
                        self.mix.audition.append(&mut old.audition);
                        self.mix.audition_lost = old.audition_lost;
                        let _ = self.garbage.send(old.drain_plugins());
                        self.mix.midi_ports = self.midi.as_ref().map(|f| Arc::clone(f.ports()));
                        self.drop_waiting();
                    }
                    self.mix.adopt(instances);
                    // The main format changed (a document edit, not steady state): resize.
                    let nch = main_channels(&s);
                    if self.pending.len() != nch {
                        self.pending = vec![vec![0.0; BLOCK]; nch];
                        self.line = line::Line::new(nch);
                        self.drop_waiting();
                    }
                    if self.scrub_visited.capacity() < s.busses.len() {
                        self.scrub_visited.reserve(s.busses.len() - self.scrub_visited.capacity());
                    }
                    self.fold = fold_gains(&s);
                    let old = std::mem::replace(&mut self.session, PreparedSendSession::owned_with_budget(s, 0)).into_source();
                    if let Some(tx) = &self.old_sessions {
                        let _ = tx.try_send(old);
                    }
                    if let Some(a) = auditions {
                        self.mix.set_auditions(a);
                    }
                }
                #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                Cmd::Clock(clock) => self.clock = clock,
                #[cfg(test)]
                Cmd::OldSessions(tx) => self.old_sessions = Some(tx),
                Cmd::PlayFromEvent { id, from, end, looped, at } => {
                    // Numbered as a Play is, for Retrospective Record. The transport stood still
                    // while it waited: nothing played before it is kept, and the event that
                    // starts the pass, and what follows, are the take's.
                    if let Some(feed) = &self.midi {
                        feed.retro_mark(i64::try_from(id).unwrap_or(i64::MAX), midi::RetroMidi::PLAY);
                    }
                    let looped = looped.filter(|r| super::loops(*r));
                    // The event is at `from`, and the player hears the timeline go on from it:
                    // the playhead is where it would be had it started with the event, plus the
                    // output latency, since what is rendered now is heard that much later. The
                    // held events are placed by their time after the event and the live ones by
                    // the heard playhead (`TakeWriter::at`), which both count from the event, so
                    // the first live events never land before the held ones. Inside what is to
                    // be played.
                    let room = looped.map(|l| l.end).or(end).map_or(i64::MAX, |e| e.saturating_sub(from).saturating_sub(1).max(0));
                    let lag = self.heard_lag(self.session.sample_rate.as_f64(), self.speed());
                    let since = self.midi.as_ref().map_or(0, |f| self.frames_since(f.clock(), at)).saturating_add(lag).min(room);
                    self.break_heard();
                    self.pos = from.saturating_add(since);
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    if let Some(clock) = &mut self.clock {
                        clock.locate(self.pos);
                    }
                    self.shared.event_start.store(since, Ordering::Relaxed);
                    // Nothing before the event was heard in this pass, and its take starts empty:
                    // `write_held` says how far the held events reach.
                    self.heard_from = from;
                    self.midi_reach = Samples::MIN;
                    self.end = end;
                    self.looped = looped;
                    self.midi_wraps = 0;
                    self.midi_rounds = 0;
                    self.midi_stopped = None;
                    self.midi_waiting = None;
                    self.midi_hold_from = None;
                    // A playback of its own, as after a Play.
                    self.wrapped = false;
                    self.started = (from, 0);
                    self.laps = 0;
                    self.retro_lap = 0;
                    self.playing = true;
                    self.drop_waiting();
                    self.rendered_since_reset = false;
                    // Not a reset: the key that started the pass is still down, and it goes on
                    // sounding as it did while the transport waited.
                    self.mix.start_at(self.pos);
                    self.pass_started = true;
                    self.write_held(from, at);
                }
                Cmd::Taken(count) => self.taken = Some(count),
                Cmd::Play { id, from, end, looped } => {
                    self.midi_held.clear();
                    self.midi_held_lost = None;
                    self.midi_hold_from = None;
                    // What was played before this Play is in the queue ahead of its mark.
                    self.read_before_mark();
                    if let Some(feed) = &self.midi {
                        feed.retro_mark(i64::try_from(id).unwrap_or(i64::MAX), midi::RetroMidi::PLAY);
                    }
                    if rolling {
                        self.latch_record_before_jump(speed);
                    }
                    self.break_heard();
                    self.scrub = ScrubState::default();
                    self.started_now = self.recording;
                    self.pos = from;
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    if let Some(clock) = &mut self.clock {
                        clock.locate(from);
                    }
                    self.heard_from = from;
                    self.wrapped = false;
                    self.started = (from, 0);
                    self.laps = 0;
                    self.retro_lap = 0;
                    self.end = end;
                    self.looped = looped.filter(|r| super::loops(*r));
                    self.midi_wraps = 0;
                    self.midi_reach = Samples::MIN;
                    self.midi_rounds = 0;
                    self.midi_stopped = None;
                    self.midi_waiting = None;
                    self.playing = true;
                    self.drop_waiting();
                    self.rendered_since_reset = false;
                    self.mix.reset();
                    self.pass_started = true;
                }
                Cmd::Auditions(a) => self.mix.set_auditions(a),
                Cmd::WatchInserts(track, slots) => self.mix.watch_inserts(track, slots),
                Cmd::Stop => {
                    self.midi_held.clear();
                    self.midi_held_lost = None;
                    self.midi_hold_from = None;
                    // Everything played up to the Stop is in the queue ahead of its mark: what
                    // Retrospective Record waits for.
                    if self.playing {
                        self.read_before_mark();
                        if let Some(feed) = &self.midi {
                            feed.retro_mark(self.pos, midi::RetroMidi::STOP);
                        }
                    }
                    rolling = false;
                    self.break_heard();
                    self.scrub = ScrubState::default();
                    self.midi_stopped = (self.playing && self.recording).then(|| self.midi.as_ref().map_or(i64::MAX, |f| f.clock()));
                    self.midi_stopped_loop = self.looped;
                    self.midi_stopped_end = self.pass_end();
                    self.midi_waiting = None;
                    self.playing = false;
                    self.pos = self.shown();
                    self.end = None;
                    self.looped = None;
                    self.drop_waiting();
                    self.rendered_since_reset = false;
                    self.mix.reset();
                }
                Cmd::Locate(at) => {
                    self.midi_held.clear();
                    self.midi_held_lost = None;
                    self.midi_hold_from = None;
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    if let Some(clock) = &mut self.clock {
                        clock.locate(at);
                    }
                    if rolling {
                        self.latch_record_before_jump(speed);
                    }
                    self.midi_stopped = None;
                    // Rounds the render went before the move are not the player's any more: what
                    // is played next is heard from the new place (`heard_from`).
                    self.midi_wraps = 0;
                    self.midi_rounds = 0;
                    self.midi_reach = Samples::MIN;
                    self.break_heard();
                    self.pos = at;
                    self.heard_from = at;
                    self.wrapped = false;
                    self.started = (at, self.laps);
                    self.drop_waiting();
                    self.rendered_since_reset = false;
                    self.mix.reset();
                }
                Cmd::Scrub { track, at } => self.apply_scrub(track, at),
                Cmd::Shuttle { track, start, speed } => self.apply_shuttle(track, start, speed),
                Cmd::ScrubEnd => {
                    if self.scrub.active {
                        self.scrub.ending = true;
                    }
                }
            }
        }
        #[cfg(test)]
        if changed {
            // Place adopted instances now (not only once playback starts), so editors see them;
            // `sync` creates no third-party plugins here.
            self.mix.ensure_synced(&self.session);
            ensure_meter_tracks(&mut self.unsent, &self.session);
            // `render` sends an insert's values only when it processes it. With the transport
            // stopped, or for a bypassed or inactive insert, an Undo (or a control) reaches a
            // hosted plugin here; else a value its own editor moved would stay. Built-ins are not
            // sent here: they take their values at the playback position when they render.
            self.mix.apply_insert_params(&self.session, self.pos);
        }
        #[cfg(test)]
        self.send_garbage();
        self.shared.playing.store(self.playing, Ordering::Relaxed);
        if answered > 0 {
            self.shared.position.store(self.pos, Ordering::Relaxed);
            if let Some(taken) = &self.taken {
                // Last: once the app sees this count, it goes by what is stored above.
                taken.fetch_add(answered, Ordering::Release);
            }
        }
        self.shared.scrubbing.store(self.scrub.active, Ordering::Relaxed);
    }

    /// The counts a playback keeps from its Play on: whether the loop went round, where it
    /// started and the rounds since, and the round Retrospective Record last marked.
    #[cfg(test)]
    pub(crate) fn play_counts(&self) -> (bool, (Samples, u32), u32, u32) {
        (self.wrapped, self.started, self.laps, self.retro_lap)
    }

    /// Session frames (at normal speed) from `since` to `now`, both on the feed's clock.
    fn frames_since(&self, now: i64, since: i64) -> i64 {
        (now.saturating_sub(since).max(0) as f64 * self.session.sample_rate.as_f64() / 1e6) as i64
    }

    /// Wait for Note: write the events held since the one that arrived at `at` into the take, at
    /// their places from `from` on (never past the playhead), and let the rest go. The take's
    /// reach (`midi_reach`) moves to the last of them, so a live event read later is never placed
    /// before what was held.
    fn write_held(&mut self, from: Samples, at: i64) {
        let held = std::mem::take(&mut self.midi_held);
        let overflow = self.midi_held_lost.take();
        if let Some(feed) = &self.midi
            && self.recording
        {
            let kept = |stamp: i64| stamp >= at && stamp <= feed.record_until();
            let place = |stamp: i64| from.saturating_add(self.frames_since(stamp, at)).min(self.pos.saturating_sub(1).max(from));
            let mut reach = self.midi_reach;
            for (stamp, e) in held.iter().filter(|(stamp, _)| kept(*stamp)) {
                let at = place(*stamp);
                if e.status == midi::RecordedMidi::LOST {
                    feed.record_lost(at, *stamp, midi_port_bit(e.port));
                } else {
                    feed.record(at, *stamp, e);
                }
                reach = reach.max(at);
            }
            // What did not fit came after all of it.
            if let Some((stamp, ports)) = overflow.filter(|(stamp, _)| kept(*stamp)) {
                let at = place(stamp);
                feed.record_lost(at, stamp, ports);
                reach = reach.max(at);
            }
            self.midi_reach = reach;
        }
        self.midi_held = held;
        self.midi_held.clear();
    }

    /// Install in FIFO order. The worker uses only try_lock. A short control-side
    /// coalescing operation may defer the command to the next callback but cannot
    /// let a following transport command run on an older document.
    fn install_pending_publication(&mut self) -> bool {
        let Some(slot) = self.pending_publication.clone() else { return true };
        // Transport commands may be queued behind this one: only with no room left does it wait for the UI.
        if self.meters_due.len() == self.meters_due.capacity() {
            self.forget_meters();
            if self.meters_due.len() == self.meters_due.capacity() {
                return false;
            }
        }
        let mut publication = match slot.try_lock() {
            Ok(p) => p,
            Err(TryLockError::WouldBlock | TryLockError::Poisoned(_)) => return false,
        };
        self.install_publication(&mut publication, &slot);
        drop(publication);
        self.meters_due.push(Arc::clone(&slot));
        self.forget_meters();
        self.sync_publication = Some(slot);
        self.pending_publication = None;
        true
    }

    fn install_publication(&mut self, publication: &mut Publication, slot: &Arc<PublicationSlot>) {
        let Some(session) = publication.session.take() else { return };
        self.session_generation = publication.generation;
        let rate_changed = (session.sample_rate.as_f64() - self.session.sample_rate.as_f64()).abs() > 0.5;
        let layout_changed = session.main_format() != self.session.main_format();
        // Put displaced resources in the control-owned slot *before* any plugin call.
        // If a plugin panics during sync, unwinding leaves these resources with the slot.
        publication.old_session = Some(std::mem::replace(&mut self.session, session));
        if rate_changed {
            let mix = publication.mix.take().unwrap_or_else(|| {
                #[cfg(test)]
                {
                    self.made_here += 1;
                }
                new_engine(self.session.sample_rate.as_f64() as f32)
            });
            publication.old_mix = Some(std::mem::replace(&mut self.mix, mix));
            if let Some(old) = &mut publication.old_mix {
                self.rendered_since_reset = false;
                self.mix.take_hardware_channels(old);
                self.mix.set_auditions(old.auditions());
                self.mix.watch_as(old);
                self.mix.audition.append(&mut old.audition);
                self.mix.audition_lost = old.audition_lost;
                std::mem::swap(&mut self.mix.input, &mut old.input);
            }
            self.mix.midi_ports = self.midi.as_ref().map(|f| Arc::clone(f.ports()));
            self.drop_waiting();
        }
        if let Some(parts) = publication.parts.take() {
            publication.parts = self.mix.offer(parts);
        }
        // `adopt_from` and `sync` each need room for the plugins they retire, and each hand theirs back.
        self.mix.swap_retired(&mut publication.left_retired);
        self.mix.swap_retired(&mut publication.synced_retired);
        if layout_changed {
            self.rendered_since_reset = false;
        }
        // Leave the last rendered history in the mixer until the next render,
        // even across transport boundaries and callbacks that only drain audio.
        if let Some(path) = publication.path.take()
            && let Some((previous, _)) = self.path_transfer.replace((PathTransfer::Pending(path), Arc::clone(slot)))
        {
            publication.path = Some(match previous {
                PathTransfer::Pending(change) => change,
                PathTransfer::Retired(old) => PathChange(Some(old)),
            });
        }
        self.mix.adopt_from(&mut publication.instances);
        self.mix.unload_from(&publication.failed);
        let nch = main_channels(&self.session);
        if self.pending.len() != nch || layout_changed {
            // The control thread made them, unless this state started with another format or device than it knew of.
            let hardware = self.mix.hardware_output().len();
            if !publication.output.as_ref().is_some_and(|(p, line)| p.len() == nch && line.width() == nch + hardware) {
                #[cfg(test)]
                {
                    self.made_here += 1;
                }
                publication.output = None;
            }
            let (pending, line) = publication.output.get_or_insert_with(|| new_output(nch, hardware));
            std::mem::swap(&mut self.pending, pending);
            std::mem::swap(&mut self.line, line);
            self.drop_waiting();
        } else if publication.old_session.as_ref().is_some_and(|old| old.outputs != self.session.outputs) {
            // What waits was rendered for the old channels.
            self.drop_waiting();
        }
        self.fold = fold_gains(&self.session);
        if let Some(a) = publication.auditions.take() {
            self.mix.set_auditions(a);
        }
        self.mix.swap_retired(&mut publication.retired);
        let Publication { gone, meters: [unsent, _], old_meters, .. } = publication;
        self.unsent.forget(gone, old_meters);
        self.unsent.expect(unsent);
    }

    fn install_render_path(&mut self) {
        let Some((transfer, slot)) = self.path_transfer.take() else { return };
        let old = match transfer {
            PathTransfer::Pending(change) => {
                let old = self.mix.replace_path_pdc(change.0);
                if self.playing && self.rendered_since_reset {
                    self.mix.warm_path_pdc_on_edit();
                }
                let Some(old) = old else { return };
                old
            }
            PathTransfer::Retired(old) => old,
        };
        if let Ok(mut publication) = slot.try_lock() {
            publication.retired_path = Some(old);
        } else {
            self.path_transfer = Some((PathTransfer::Retired(old), slot));
        }
    }

    /// As on main, only synchronize the final installed document. Confirm a MIDI
    /// take before doing that structural work, and return its retired resources
    /// in the last publication rather than in a second queue.
    fn finish_publication_sync(&mut self) {
        let Some(slot) = self.sync_publication.clone() else { return };
        #[cfg(test)]
        if let Some(hook) = &mut self.before_publication_sync {
            hook();
        }
        self.mix.ensure_synced(&self.session);
        // `render` sends an insert's values only when it processes it. With the transport stopped,
        // or for a bypassed or inactive insert, an Undo (or a control) reaches a hosted plugin
        // here; else a value its own editor moved would stay. Built-ins are not sent here: they
        // take their values at the playback position when they render.
        self.mix.apply_insert_params(&self.session, self.pos);
        // The UI can briefly hold this slot while discovering it was consumed.
        // Leave retirement storage with the mix and keep the slot owned until next time.
        if let Ok(mut publication) = slot.try_lock() {
            self.mix.swap_retired(&mut publication.synced_retired);
            self.mix.take_offered(&mut publication.synced_parts);
            drop(publication);
            self.sync_publication = None;
        }
    }

    #[cfg(test)]
    fn send_garbage(&mut self) {
        if self.sync_publication.is_some() {
            return; // It takes them itself.
        }
        let mut g = Vec::new();
        self.mix.swap_retired(&mut g);
        if !g.is_empty() {
            let _ = self.garbage.send(g);
        }
    }

    /// A command or the end of what is played is about to close the running playback: take in
    /// what arrived since this callback read the MIDI queue, with the playback as it was then, so
    /// that Retrospective Record gets it ahead of the mark. A record pass, also one that began
    /// meanwhile, reads its own.
    fn read_before_mark(&mut self) {
        let Some((pass, callback, speed)) = self.retro_read.take() else { return };
        if self.recording || self.midi.as_ref().is_some_and(|f| f.begin_pending()) {
            return;
        }
        let _ = self.capture_midi(callback, speed, pass);
    }

    /// Events of the ports in `lost` ([`midi_port_bit`]) will not be played, and any of them may
    /// have been a note-off or a pedal release. What is still queued from those ports goes too,
    /// so that no note-on from before the loss is played after the release, and the engine lets
    /// go of what the ports hold at its next block.
    fn midi_lost(&mut self, lost: u64) {
        if lost == 0 {
            return;
        }
        self.midi_pending.retain(|(_, e)| lost & midi_port_bit(e.port) == 0);
        self.midi_lost |= lost;
    }

    /// The transport speed now, as a factor.
    fn speed(&self) -> f64 {
        // Acquire: a speed the UI set after sending a command finds that command in the queue.
        (f64::from(self.shared.speed.load(Ordering::Acquire)) / 1000.0).clamp(0.1, 4.0)
    }

    /// Where the buffers the callback renders and meters with are and how much room they have, for
    /// tests that none grows or is replaced. The mix engine's strips are checked in its crate.
    #[cfg(test)]
    pub(crate) fn places(&self) -> Vec<(usize, usize)> {
        fn place<T>(v: &Vec<T>) -> (usize, usize) {
            (v.as_ptr() as usize, v.capacity())
        }
        let shared = self.shared.meters.lock().unwrap();
        let mut out = vec![place(&self.pending), place(&self.midi_pending), place(&self.mix.midi), place(&self.mix.input)];
        out.extend(self.pending.iter().chain(&self.mix.input).map(place));
        for (main, tracks) in [(&self.mix.main_meter, &self.mix.meters), (&self.unsent.main, &self.unsent.tracks), (&shared.main, &shared.tracks)] {
            let mut tracks: Vec<_> = tracks.iter().collect();
            tracks.sort_by_key(|(id, _)| **id);
            out.push(place(&main.peaks));
            out.extend(tracks.iter().map(|(_, m)| place(&m.peaks)));
        }
        out
    }

    /// How far behind `pos` the playhead the player hears is: the output latency the stream
    /// reports (from a callback to when its first frame is heard), in session frames at the
    /// transport speed `speed`. The next frame out is the one at `pos` (to within a frame when the
    /// device rate differs), however many were rendered ahead of it. 0 when the stream has not
    /// reported a latency (the silent clock, WASAPI, or before its first report). `rate` is the
    /// session's sample rate the frames are counted at.
    fn heard_lag(&self, rate: f64, speed: f64) -> i64 {
        self.shared.output_latency.last_report().map_or(0, |l| (l.as_secs_f64() * rate * speed).round() as i64)
    }

    /// Session frames to a device frame at the transport speed `speed`.
    fn step(&self, speed: f64) -> f64 {
        self.session.sample_rate.as_f64() / self.device_rate.max(1.0) * speed
    }

    /// Take the MIDI events that arrived since the callback last looked. `fill` does that before
    /// this callback's commands are read, with the state of the pass as it was then (`pass`), so
    /// that what was played up to a Stop still belongs to the pass; and once more after a command
    /// that ended a pass, for what arrived in between. `callback` is the length of the callback
    /// in session frames, `speed` the transport speed the events' ages are counted at.
    ///
    /// Of a pass that was ended, only what arrived up to the Stop is written down
    /// ([`midi::MidiFeed::record_until`], asked for every entry); the rest is played like any
    /// live input. Of a pass the UI has begun during playback whose command has not been read
    /// yet, what arrived since it began is written down already
    /// ([`midi::MidiFeed::record_from`]).
    ///
    /// Recording and playing are separate from here on. While a pass runs, each event is written
    /// to the take now, at the position the player was hearing when it arrived: the position of
    /// this callback less the event's age and less the output latency ([`Self::heard_lag`]),
    /// since what is rendered at `pos` is heard that much later (Pro Tools Reference Guide
    /// p.1505: recorded MIDI lines up with what was heard). To be heard, each is due `callback`
    /// session frames after it arrived, so that events keep their spacing instead of bunching up
    /// at the start of a block; that countdown is only for playing (MIDI Thru) and never moves
    /// the recorded position, nor does the latency move it.
    ///
    /// Returns where the heard playhead stands (see [`TakeWriter::heard`]): where a pass that is
    /// ended now stops.
    ///
    /// An age is real time; the playhead covered it at the transport speed of the callback
    /// before this one (half speed: half as many session frames). That speed is kept from then:
    /// by now the UI may have set another (it puts the speed back before a Stop). A callback
    /// reads the speed once, and renders at the very speed it keeps for the next one.
    ///
    /// To be played, events stay in the order they arrived in: one is never due before an
    /// earlier one that is still waiting (a callback shorter than the one before would
    /// otherwise put a release ahead of its note-on).
    ///
    /// Lost input has its place in that order. The events of a lost port that arrived before
    /// the loss are written to the take but not played (their releases may be missing); the mark
    /// follows them in the take; what arrived after the loss comes after the mark and is played,
    /// after the engine let go of the port's notes at the start of its next block. Every port
    /// has its own time of loss, so one port's loss does not take along what another sent.
    ///
    /// A loss from a full queue also has a mark in the queue itself, ahead of the first event
    /// that fitted again. That is its exact place even when the port's flag was raised after
    /// this callback read the flags (the queue was drained meanwhile and a new note got in): the
    /// mark is dealt with where it stands, and the flag, seen by the next callback, is known to
    /// be the same loss (`midi_loss_seen`) instead of ending the new note. The other way round,
    /// a loss told by the flag whose mark gets into the queue later is in the take once
    /// (`midi_flag_seen`). A mark is stamped with the time of its loss: when the port's last loss
    /// is later than that (the port overflowed, played on and was then closed), that later loss
    /// keeps its own mark.
    fn capture_midi(&mut self, callback: i64, speed: f64, pass: Pass) -> Samples {
        let lag = self.heard_lag(pass.rate, speed);
        let Some(feed) = &self.midi else { return pass.pos };
        // The loss flags first, then the time they stand for: see `MidiFeed::take_lost`.
        let mut input_lost = feed.take_lost();
        let now = feed.clock();
        // A flag for a loss that was already met at its mark in the queue is not a new loss.
        // Losses are followed whenever a pass runs or may begin while the queue is read (the
        // transport is running): whether one is written to the take is decided for each, like
        // for an event, by when it happened (`TakeWriter::within`). A pass may also be begun from
        // stop while the queue is read, so that is asked again below.
        let record = pass.record || pass.playing || pass.start.is_some();
        // Wait for Note, stopped: what comes from the event that starts the pass on is held for
        // it, losses too, at their places (see `hold`). That event may come while the queue is
        // read: from then on this callback holds too (see below). Once the UI has begun the pass
        // its time counts, also after the command that turns recording on was read and until
        // the one that starts the transport is (`midi_hold_from`): the UI stops waiting in
        // between.
        let hold_from = self.midi_hold_from;
        let waited = || feed.waited_event().or_else(|| feed.event_pass_pending().then(|| feed.record_from())).or(hold_from);
        let waiting = !pass.playing && !pass.running;
        let mut holding = waiting && waited().is_some();
        // When each flagged port lost its input, by the place of its bit.
        let mut lost_time = [i64::MIN; 64];
        let flagged = input_lost;
        for bit in (0..64u8).filter(|b| flagged & (1u64 << b) != 0) {
            let seen = self.midi_loss_seen.get(usize::from(bit)).copied().unwrap_or(i64::MIN);
            let at = feed.lost_at(bit_port(bit));
            // Nor is one for a loss that was dealt with from an earlier flag: a port closed
            // while the callback was reading the queue is met there through the mark of its
            // overflow, and its own flag comes a callback later.
            let told = seen.max(self.midi_flag_seen.get(usize::from(bit)).copied().unwrap_or(i64::MIN));
            if at <= told {
                input_lost &= !(1u64 << bit);
                continue;
            }
            // The flag may stand for two losses: the queue overflowed, and the port was closed
            // later. The overflow comes first when nothing has told of it yet (not its mark in
            // the queue, not an earlier flag): it has its own time, and nothing of the port got
            // into the queue between the two.
            let overflow = feed.overflow_at(bit_port(bit));
            let at = if overflow > told { overflow.min(at) } else { at };
            if let Some(t) = lost_time.get_mut(usize::from(bit)) {
                *t = at;
            }
        }
        let per_us = pass.rate / 1e6 * speed;
        let frames = |since: i64| (now.saturating_sub(since).max(0) as f64 * per_us) as i64;
        // For the take, ages are counted up to when the transport stopped, if it has: the
        // playhead stands still since then, and the time gone by since is not part of an age.
        let take_now = now.min(pass.until);
        let take_frames = |since: i64| (take_now.saturating_sub(since).max(0) as f64 * per_us) as i64;
        self.midi_delay = callback;
        // The rounds owed are the pass's (`Pass::wraps`): what is left owed is counted anew.
        self.midi_wraps = 0;
        if input_lost != 0 {
            // What is already waiting from those ports came before the loss.
            self.midi_pending.retain(|(_, e)| input_lost & midi_port_bit(e.port) == 0);
            self.midi_lost |= input_lost;
        }
        let mut take = TakeWriter {
            feed,
            reach: pass.reach,
            pos: pass.pos,
            lag,
            floor: pass.floor,
            end: pass.end,
            started: pass.started,
            laps: pass.laps,
            first_floor: pass.first_floor,
            looped: pass.looped,
            wraps: pass.wraps,
            running: pass.running,
            playing: pass.playing,
            begun: pass.begun,
            start: pass.start,
            until: pass.until,
            stopped: pass.stopped,
            rounds: pass.rounds,
            read_at: self.midi_read_at,
            read_reach: (i64::from(pass.rounds.saturating_sub(u32::from(pass.wraps))), pass.reach),
        };
        // The lost ports whose mark is not in the take yet. Each goes in where its loss was.
        let mut marks = input_lost;
        let mut unplayed = 0u64;
        while let Some((stamp, e)) = feed.next() {
            // The event that starts the pass arrived after the callback began to read the queue
            // (it is noted before it is in the queue): what follows it in the queue, a mark of a
            // loss too, is held for the pass like what a later callback reads.
            if !holding && waiting && waited().is_some() {
                holding = true;
            }
            let record = record || take.waiting().is_some();
            let age = frames(stamp);
            let take_age = take_frames(stamp);
            if e.status == midi::RecordedMidi::LOST {
                // The queue dropped events of this port here. What it sent before is above and
                // may lack its releases: it is not played, and the engine lets go of the port's
                // notes at its next block. What follows was sent after the loss and plays.
                let bit = midi_port_bit(e.port);
                let place = usize::from(e.port).min(63);
                // The port's flag told of this very loss before the mark got into the queue.
                let told = stamp <= self.midi_flag_seen.get(place).copied().unwrap_or(i64::MIN);
                // The port lost its input again later (it was closed after it played on): the
                // flag stands for that loss too, whose mark stays owed and goes in at its own
                // time.
                let again = feed.lost_at(e.port);
                if again <= stamp {
                    marks &= !bit;
                } else if input_lost & bit != 0
                    && let Some(t) = lost_time.get_mut(place)
                    && *t <= stamp
                {
                    // Dealt with in this callback (what the port sent up to it is not played,
                    // see below), at its own mark in the queue if it has one, else at the end.
                    // A loss the flag told of that is later than this mark keeps its own time:
                    // an overflow whose mark never got into the queue comes before the close.
                    *t = again;
                }
                if (record || holding) && !told {
                    while let Some((other, at)) = next_mark(&lost_time, marks, stamp) {
                        take.lost(at, take_frames(at).min(callback).max(take_age), other);
                        if holding {
                            hold_lost(&mut self.midi_held, &mut self.midi_held_lost, waited(), at, other);
                        }
                        flag_seen(&mut self.midi_flag_seen, other, at);
                        marks &= !other;
                    }
                    take.lost(stamp, take_age, bit);
                    if holding {
                        hold_lost(&mut self.midi_held, &mut self.midi_held_lost, waited(), stamp, bit);
                    }
                }
                self.midi_pending.retain(|(_, p)| bit & midi_port_bit(p.port) == 0);
                self.midi_lost |= bit;
                if let Some(seen) = self.midi_loss_seen.get_mut(place) {
                    *seen = (*seen).max(stamp);
                }
                continue;
            }
            if record || holding {
                while let Some((bit, at)) = next_mark(&lost_time, marks, stamp) {
                    // Not older than this callback's own events, nor newer than this one.
                    take.lost(at, take_frames(at).min(callback).max(take_age), bit);
                    if holding {
                        hold_lost(&mut self.midi_held, &mut self.midi_held_lost, waited(), at, bit);
                    }
                    flag_seen(&mut self.midi_flag_seen, bit, at);
                    marks &= !bit;
                }
            }
            // A SysEx message is recorded, not played. It is stamped with when it began.
            if e.status == midi::RecordedMidi::SYSEX {
                take.sysex(stamp, take_age, &e);
                continue;
            }
            // Asked for every event: a pass may begin while the queue is being read.
            take.event(stamp, take_age, &e);
            // Wait for Note: from the event that starts the pass on, kept for the command that
            // starts it. Once the UI has begun the pass, the time it begun it from counts (the
            // UI may stop waiting before this thread reads the command).
            if held_for_wait(&pass, &waited, stamp) {
                hold(&mut self.midi_held, &mut self.midi_held_lost, stamp, e);
            }
            keep_retro(feed, &take, &pass, &mut self.retro_lap, (stamp, take_age), &e);
            // From before its port's loss: its release may be among what was lost.
            if input_lost & midi_port_bit(e.port) != 0 && stamp <= feed.lost_at(e.port) {
                continue;
            }
            // More than can wait: the port that fills the list lets go of its notes, and what it has
            // in this callback is not played (it is recorded). Another port, whose event may be the
            // one that finds the list full, plays on. A port goes once a callback, so the list is
            // counted no more often than there are ports.
            if unplayed & midi_port_bit(e.port) == 0 && self.midi_pending.len() >= self.midi_pending.capacity() {
                let most = busiest_port(&self.midi_pending);
                self.midi_pending.retain(|(_, p)| most & midi_port_bit(p.port) == 0);
                unplayed |= most;
            }
            if unplayed & midi_port_bit(e.port) != 0 {
                continue;
            }
            // Due a callback after it arrived, and not before what arrived ahead of it: the
            // list is in order of arrival, so its last entry is the latest due.
            let due = callback.saturating_sub(age).max(0);
            let due = self.midi_pending.last().map_or(due, |(last, _)| due.max(*last));
            self.midi_pending.push((due, e));
        }
        if record || holding || take.waiting().is_some() {
            // Nothing arrived after these losses: their marks close the callback's events.
            while let Some((bit, at)) = next_mark(&lost_time, marks, i64::MAX) {
                take.lost(at, take_frames(at).min(callback), bit);
                if holding {
                    hold_lost(&mut self.midi_held, &mut self.midi_held_lost, waited(), at, bit);
                }
                flag_seen(&mut self.midi_flag_seen, bit, at);
                marks &= !bit;
            }
        }
        if record {
            // Rounds rendered but not heard yet stay owed to the next callback.
            let owed = take.flush();
            self.midi_wraps = self.midi_wraps.saturating_add(owed);
        }
        let heard = take.heard();
        self.midi_reach = take.reach;
        self.midi_read_at = feed.clock();
        // Every loss a flag told of was dealt with here, up to its time: the same loss told
        // again (by its mark in the queue, or by a flag raised while the queue was read) is
        // not news.
        for bit in (0..64u8).filter(|b| input_lost & (1u64 << b) != 0) {
            flag_seen(&mut self.midi_flag_seen, 1u64 << bit, lost_time.get(usize::from(bit)).copied().unwrap_or(i64::MIN));
        }
        self.midi_lost(unplayed);
        heard
    }

    /// Nothing plays live MIDI: let the queued events go, so that they do not sound late. Their
    /// releases go with them, so every port lets go of its notes when the engine runs again.
    /// (A take already has them: `capture_midi` wrote them down.)
    fn drop_midi(&mut self) {
        self.midi_pending.clear();
        self.midi_lost = u64::MAX;
    }

    /// Hand the engine the auditions queued since the last callback, for the next block it
    /// renders. What does not fit counts as dropped: every auditioned note is released after
    /// the ones it gets.
    fn take_auditions(&mut self, end: usize, lost: bool) {
        loop {
            let at = self.shared.audition.next();
            let Some(a) = self.shared.audition.pop_before(end) else { break };
            // Queued before a Play, Stop or Locate already handled: cancelled.
            if crate::audition::before(at, self.audition_cut) {
                continue;
            }
            if self.mix.audition.is_empty() {
                self.audition_from = at;
            }
            if self.mix.audition.len() < self.mix.audition.capacity() {
                self.mix.audition.push(a);
            } else {
                self.mix.audition_lost = true;
            }
        }
        if lost {
            self.mix.audition_lost = true;
        }
    }

    /// Hand the engine the live MIDI events due in the next `n` frames, at most [`MIDI_EVENTS`]:
    /// the rest of a dense burst follows at the start of the next block, in order.
    fn due_midi(&mut self, n: usize) {
        self.mix.midi.clear();
        // Ports that lost events let go of their notes at the start of this block.
        self.mix.midi_lost = std::mem::take(&mut self.midi_lost);
        let frames = i64::try_from(n).unwrap_or(i64::MAX);
        let out = &mut self.mix.midi;
        self.midi_pending.retain_mut(|(due, e)| {
            // The list is in order of due time, so once the block is full all that follows waits.
            if *due >= frames || out.len() >= MIDI_EVENTS {
                *due = due.saturating_sub(frames).max(0);
                return true;
            }
            out.push(LiveMidi { offset: u32::try_from(*due).unwrap_or(0), ..*e });
            false
        });
    }

    /// Where playback ends by itself. A loop has no end.
    fn pass_end(&self) -> Option<Samples> {
        self.end.filter(|_| self.looped.is_none())
    }

    /// On a selected pass the bus owes audio through punch-out, not the post-roll.
    /// An open-ended pass or a loop still records every frame.
    fn bus_take_end(&self) -> Option<Samples> {
        self.pass_end().map(|end| self.punch.map_or(end, |p| p.end.min(end)))
    }

    /// A pass that stops by itself plays on until even the latest bus holds the end of the take.
    fn render_end(&self) -> Option<Samples> {
        let end = self.end?;
        let taps = self.taps.as_ref().filter(|_| self.playing && self.recording);
        let behind = taps.map_or(0, |taps| taps.iter().map(|tap| tap.behind(&self.mix)).max().unwrap_or(0));
        Some(end.max(self.bus_take_end().unwrap_or(end).saturating_add(behind)))
    }

    /// Give each take the frames just rendered.
    fn record_busses(&mut self, n: usize) {
        if let Some(taps) = self.taps.as_ref().filter(|_| self.playing && self.recording) {
            let end = self.bus_take_end();
            for tap in taps.iter() {
                tap.capture(&self.mix, self.next, end, self.looped, n, &mut self.tapped);
            }
        }
    }

    /// Whether what is rendered now is played after the end of playback: the transport stops with
    /// the next block.
    fn at_end(&self) -> bool {
        self.playing && self.looped.is_none() && self.render_end().is_some_and(|e| self.next >= e)
    }

    /// Render until the frame at `read` can be played: it waits, and so do the `ahead` frames after
    /// it that the filter reads. `left` more frames, `step` apart, follow it in this callback;
    /// nothing past what they read is rendered, since a frame rendered early is one whose input
    /// was monitored late. The whole device callback takes `demand` frames. Whether any block was
    /// rendered.
    fn render_ahead(&mut self, step: f64, ahead: usize, left: usize, demand: usize, monitoring: bool) -> bool {
        let mut rendered = false;
        while self.read as usize + ahead >= self.pending_len {
            // The frames before the end are all played before the transport stops. The filter reads
            // silence after them.
            let waits = (self.read as usize) < self.pending_len;
            if (!self.playing && !monitoring) || (waits && self.at_end()) {
                break;
            }
            let last = (self.read + step * left as f64) as usize;
            rendered |= self.render_next((last + ahead + 1).saturating_sub(self.pending_len), demand);
        }
        rendered
    }

    /// Add the first `n` frames of `pending` to those that wait, in place of those played.
    fn queue(&mut self, n: usize) {
        let played = (self.read as usize).min(self.pending_len);
        self.line.push(self.pending.iter().chain(self.mix.hardware_output()), n, self.pending_len, played);
        self.read -= played as f64;
        let waiting = self.pending_len - played;
        self.former_latency.0 = self.former_latency.0.saturating_sub(played);
        if self.mix.latency != self.pending_latency {
            self.former_latency = (waiting, self.pending_latency);
            self.pending_latency = self.mix.latency;
        }
        self.pending_len = waiting + n;
    }

    /// Like [`Self::set_hardware_channels`], for `channels` outputs of which only the first `main` are
    /// the main device's.
    pub(crate) fn set_outputs(&mut self, channels: usize, main: usize) {
        self.set_hardware_channels(channels);
        self.mix.set_main_device_outputs(main);
    }

    /// Tell the mix how many output channels the device has, before it plays or when it changes.
    pub(crate) fn set_hardware_channels(&mut self, channels: usize) {
        self.mix.set_hardware_channels(channels);
        self.line = new_output(self.pending.len(), self.mix.hardware_output().len()).1;
        self.drop_waiting();
    }

    /// Let go of what was rendered and not played: the render goes on from the playhead.
    fn drop_waiting(&mut self) {
        self.pending_len = 0;
        self.former_latency = (0, 0);
        self.read = 0.0;
        self.next = self.pos;
        self.rounds_ahead = 0;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.old_tail = None;
        }
    }

    /// Move the playhead to the next frame out: `next`, less the frames that wait. Halfway between two
    /// frames it is at the later one, since the one before was played. It stands at the end of the loop
    /// until a frame of the next round was played.
    fn move_playhead(&mut self) {
        self.pos = self.next - (self.pending_len as f64 - self.read - 0.5).ceil().max(0.0) as i64;
        if let Some(l) = self.looped {
            let mut ahead = 0;
            while ahead < self.rounds_ahead && self.pos <= l.start {
                self.pos += l.len();
                ahead += 1;
            }
            let rounds = self.rounds_ahead - ahead;
            self.rounds_ahead = ahead;
            if rounds > 0 {
                if self.recording && self.midi_rounds == 0 {
                    self.midi_first_floor = self.heard_from;
                }
                // From the next round on, the loop start is the first position heard.
                self.heard_from = l.start;
                self.laps = self.laps.saturating_add(u32::from(rounds));
                #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                if let Some(clock) = &mut self.clock {
                    clock.rounds(l.start, rounds);
                }
                if self.recording {
                    self.midi_wraps = self.midi_wraps.saturating_add(rounds);
                    self.midi_rounds = self.midi_rounds.saturating_add(u32::from(rounds));
                }
            }
        }
        self.shared.position.store(self.shown(), Ordering::Relaxed);
    }

    /// The playhead for the app. Waiting for a late bus or for MIDI after a short post-roll does not move it on:
    /// a MIDI take of the pass ends where it stands.
    fn shown(&self) -> Samples {
        self.pass_end().map_or(self.pos, |end| self.pos.min(end.max(self.heard_from)))
    }

    // MIDI arrives once per callback. Keep monitoring until a callback begins
    // past the heard punch-out, even if this buffer straddles that boundary.
    fn draining_midi(&self, end: Samples) -> bool {
        self.recording && self.midi_drain && self.punch.is_some_and(|p| p.end < end) && !self.shared.heard.midi_punch_read.load(Ordering::Relaxed)
    }

    fn queue_silence(&mut self, n: usize) {
        for channel in &mut self.pending {
            channel.iter_mut().for_each(|x| *x = 0.0);
        }
        self.mix.clear_hardware_output(n);
        self.queue(n);
    }

    /// Render the next block at the session rate, of `quantum` frames at most, for `line`. The whole
    /// device callback takes `demand` frames. False when playback ran to its end and there was
    /// nothing to render, so no plugin was processed.
    fn render_next(&mut self, quantum: usize, demand: usize) -> bool {
        let mut n = quantum.clamp(1, BLOCK);
        let mut draining = false;
        if let Some(l) = self.looped
            && self.next >= l.end
        {
            self.next = l.start;
            self.wrapped = true;
            self.rounds_ahead = self.rounds_ahead.saturating_add(1);
        }
        if let Some(l) = self.looped {
            n = n.min(usize::try_from((l.end - self.next).max(1)).unwrap_or(BLOCK));
        } else if let Some(e) = self.render_end() {
            if self.next >= e && self.end.is_some_and(|end| self.draining_midi(end)) {
                draining = true;
            } else if self.next >= e {
                // A record pass is not over yet: the UI ends it. What was played up to here
                // still belongs to it.
                if self.playing && self.recording {
                    self.midi_stopped = Some(self.midi.as_ref().map_or(i64::MAX, |f| f.clock()));
                    self.midi_stopped_loop = None;
                    self.midi_stopped_end = self.end;
                }
                self.move_playhead();
                if self.playing {
                    self.read_before_mark();
                    if let Some(feed) = &self.midi {
                        feed.retro_mark(self.pos, midi::RetroMidi::STOP);
                    }
                }
                self.playing = false;
                self.pos = self.shown();
                self.end = None;
                self.shared.playing.store(false, Ordering::Relaxed);
                n = 0;
            } else {
                n = n.min(usize::try_from(e - self.next).unwrap_or(BLOCK));
            }
        }
        if n == 0 {
            self.queue_silence(BLOCK);
            return false;
        }
        if let Some(ring) = &self.input {
            let ch = ring.channels.load(Ordering::Relaxed).max(1);
            if self.mix.input.len() != ch {
                self.mix.input = vec![vec![0.0; BLOCK]; ch];
            }
            if self.input_unread {
                // Nobody hears the input (a keyboard plays through the stopped engine): leave it.
                self.mix.input.iter_mut().for_each(|c| c.iter_mut().take(n).for_each(|x| *x = 0.0));
            } else {
                ring.pop_into(&mut self.mix.input, n, demand, self.session.sample_rate.hz());
            }
        }
        self.due_midi(n);
        self.mix.monitor_only = !self.playing || draining;
        self.mix.recording = self.recording;
        self.mix.midi_only = self.midi_only;
        self.mix.direct_monitor_available = self.one_interface && self.shared.one_device.load(Ordering::Relaxed);
        // Loop Record needs the punch only for pre-roll. After a wrap a late bus still holds the end of the last round.
        self.mix.punch = self.punch.filter(|p| !self.wrapped || self.looped != Some(*p));
        self.install_render_path();
        self.mix.render_prepared(&self.session, self.next, n, &mut self.pending);
        self.record_busses(n);
        self.rendered_since_reset = self.playing;
        // The block played the auditions.
        self.mix.audition.clear();
        self.mix.audition_lost = false;
        #[cfg(test)]
        self.send_garbage();
        self.queue(n);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.rendered = Some((self.session_generation, self.session.sample_rate, self.system_delay()));
        }
        self.publish_meters();
        if self.playing {
            self.next += n as i64;
        }
        true
    }

    /// Drop deleted tracks' meters from the shared snapshot and put the new tracks' in, unless the UI holds it right now.
    pub(crate) fn forget_meters(&mut self) {
        if !self.meters_due.is_empty()
            && let Some(mut m) = lock_if_free(&self.shared.meters)
        {
            let mut done = 0;
            for slot in &self.meters_due {
                let Some(mut publication) = lock_if_free(slot) else { break };
                let Publication { gone, meters: [_, shown], old_meters, .. } = &mut *publication;
                m.forget(gone, old_meters);
                m.expect(shown);
                done += 1;
            }
            self.meters_due.drain(..done);
        }
        #[cfg(test)]
        if !self.forget_shared.is_empty()
            && let Ok(mut m) = self.shared.meters.try_lock()
        {
            m.forget(&self.forget_shared, &mut Vec::new());
            self.forget_shared.clear();
        }
    }

    /// Hand this block's meters to the UI without blocking: they are folded (max) into what the
    /// UI has not taken yet. If the UI holds the snapshot right now, they wait in `unsent`.
    fn publish_meters(&mut self) {
        self.unsent.accumulate(&self.mix.main_meter, &self.mix.meters);
        self.unsent.accumulate_listen(&self.mix.listen_peaks());
        // Monitoring an input with the transport stopped comes through here too.
        self.unsent.loudness = if self.playing { self.mix.main_loudness } else { self.mix.main_loudness.while_stopped() };
        self.forget_meters();
        // While they wait, the new tracks have no entries there yet.
        if self.meters_due.is_empty()
            && let Ok(mut m) = self.shared.meters.try_lock()
        {
            m.accumulate(&self.unsent.main, &self.unsent.tracks);
            m.accumulate_listen(&self.unsent.listen.0);
            m.loudness = self.unsent.loudness;
            m.loudness_resets_done = self.unsent.loudness_resets_done;
            self.unsent.reset_levels();
        }
    }

    /// Note when `next`, the first sample this fill outputs (see `next_heard`, taken before the
    /// fill renders), is heard, and publish it: moved later by `latency`, the delay compensation
    /// of the main mix that sample's block was rendered with (`compensated`): one rendered by an
    /// earlier fill, or the first this fill rendered, as for a pass's first block.
    fn stamp_heard(&mut self, next: Option<super::latency::Heard>, latency: usize) {
        let pass_started = std::mem::take(&mut self.pass_started);
        let Some(heard) = next.and_then(|h| self.compensated(h, latency)) else {
            self.break_heard();
            return;
        };
        self.shared.heard.note_compensation(latency);
        self.shared.heard.record(heard, pass_started, &mut self.pending_pass);
        // The fills just before and after the record stamp's are noted with it: the take's first
        // capture can be from the device cycle of either (see `HeardStamps::take_start_heard`).
        if let Some(n) = self.record_after.take() {
            super::latency::Beside::note_after(&mut self.pending_beside, n, heard);
        }
        if let Some(n) = self.record_begun.take() {
            self.pending_record = Some((n, heard));
            self.pending_beside = Some(super::latency::Beside { record: n, before: self.last_heard, after: None });
            self.record_after = Some(n);
        }
        self.shared.heard.record_begun(&mut self.pending_record);
        self.shared.heard.record_beside(&mut self.pending_beside);
        self.last_heard = Some(heard);
    }

    /// The next fill does not go on from the last one (a jump, a stop, an untimed fill): neither
    /// stands beside a record stamp of the other.
    fn break_heard(&mut self) {
        self.last_heard = None;
        self.record_after = None;
    }

    /// When the next output frame of this fill leaves the mix, and which session sample it is:
    /// the device callback's time, plus the output latency the stream reports, plus where in the
    /// device buffer this fill starts; and the same on the stream clock where the output has one
    /// (see [`super::latency::playback_clock`]). `None` while stopped or untimed. What is heard
    /// then is that sample less the delay compensation: see `compensated`.
    fn next_heard(&self, speed: f64) -> Option<super::latency::Heard> {
        let called = self.callback_at.filter(|_| self.playing)?;
        let into = self.chunk_offset as f64 / self.device_rate.max(1.0);
        // Without a report yet the stamp is the callback's time alone, and says so: a take it
        // times is placed without the device timing, whatever the stream reports later. A stream
        // marked lost that plays on keeps its last report, as the audio it times does.
        let output_latency = self.shared.output_latency.last_report();
        let lead = output_latency.unwrap_or_default().as_secs_f64() + into;
        let at = super::latency::shift(called, lead)?;
        let when = super::latency::Moment { at, clock: self.playback_clock.map(|p| p + into) };
        // The next output frame: `read` frames into the waiting ones, which end at `next`. That may be
        // in a later round of the loop than the frame. Once they are all read at the loop end, the
        // next block starts at the loop start (`render_next`), so that is where the frame is.
        let waiting = (self.pending_len as f64 - self.read).max(0.0);
        let mut sample = match self.looped {
            Some(l) if waiting == 0.0 && self.next >= l.end => l.start as f64,
            _ => self.next as f64 - waiting,
        };
        if let Some(l) = self.looped {
            for _ in 0..self.rounds_ahead {
                if sample < l.start as f64 {
                    sample += l.len() as f64;
                }
            }
        }
        let round = self.looped.map(|l| l.len() as f64);
        Some(super::latency::Heard { sample, when, speed, output_latency, round, compensation: 0 })
    }

    /// The delay compensation the next output frame was rendered with.
    fn waiting_latency(&self) -> usize {
        let (frames, latency) = self.former_latency;
        if (self.read as usize) < frames { latency } else { self.pending_latency }
    }

    /// `heard` moved later by `latency`, the main mix's delay compensation its block was rendered
    /// with ([`MixEngine::latency`], session samples; 0 with compensation off): the mix delays
    /// every track to the slowest one, the aux returns to the slowest return, and adds the master
    /// faders' inserts, so the sample at `heard.sample` reaches the output that much after the
    /// frame `next_heard` timed. At the speed the callback renders, session samples go by at the
    /// session rate times that speed.
    fn compensated(&self, heard: super::latency::Heard, latency: usize) -> Option<super::latency::Heard> {
        let seconds = latency as f64 / (self.session.sample_rate.as_f64() * heard.speed).max(1.0);
        Some(super::latency::Heard { when: heard.when.shifted(seconds)?, compensation: latency, ..heard })
    }

    /// A record pass punched in while the transport was rendering, read by this callback together
    /// with a jump (PlayFrom, Locate) that follows it: its record start was the frame due before
    /// the jump, so that frame latches it now. After the jump `stamp_heard` would latch the first
    /// frame of the new position. A pass started from stop keeps the first frame its pass renders
    /// (the caller, `drain`, latches here only while rendering).
    fn latch_record_before_jump(&mut self, speed: f64) {
        if self.record_begun.is_some()
            && let Some(heard) = self.next_heard(speed).and_then(|h| self.compensated(h, self.waiting_latency()))
            && let Some(n) = self.record_begun.take()
        {
            self.pending_record = Some((n, heard));
            // The frame due before the jump goes on from the last fill; nothing after it does.
            self.pending_beside = Some(super::latency::Beside { record: n, before: self.last_heard, after: None });
        }
    }

    /// Fill an interleaved device buffer.
    pub(crate) fn fill(&mut self, out: &mut [f32], channels: usize) {
        self.fill_part(out, channels, out.len() / channels.max(1));
    }

    /// Fill a part of an interleaved device buffer of `device_frames` frames, whose parts are all
    /// filled in one device callback: no input arrives between them.
    pub(crate) fn fill_part(&mut self, out: &mut [f32], channels: usize, device_frames: usize) {
        // Set by a test only (`Player::hold_callbacks_until_stop_for_tests`).
        if self.shared.held.load(Ordering::Acquire) {
            out.fill(0.0);
            return;
        }
        if let Some(at) = self.callback_at.filter(|_| self.chunk_offset == 0) {
            let latency = &self.shared.output_latency;
            latency.clock.asked_for(device_frames, at, latency.last_report());
        }
        let mut unplayable: soundcraft_mix::OutputMask = [0; soundcraft_mix::MAX_HARDWARE_CHANNELS / 64];
        for (bits, word) in unplayable.iter_mut().zip(&self.shared.unplayable) {
            *bits = word.load(Ordering::Relaxed);
        }
        self.mix.set_unplayable_outputs(unplayable);
        self.fill_session(out, channels, device_frames);
        let main = self.mix.main_device_outputs(channels.max(1));
        self.preview.mix(&self.shared.preview, out, channels, main);
        // Only a quiet, stopped device can send a measurement. Work after the mix so
        // the signal cannot enter a track, meter, send, print or recorded take.
        if let Some(at) = self.callback_at {
            self.shared.probe.send(at, device_frames, channels, out, || {
                !self.playing && !self.recording && !soundcraft_mix::monitors_audio_input(&self.session, self.input.is_some())
            });
        }
    }

    /// The session's part of it: silence while nothing plays or is monitored.
    fn fill_session(&mut self, out: &mut [f32], channels: usize, device_frames: usize) {
        self.started_now = false;
        let channels = channels.max(1);
        let callback_frames = out.len() / channels;
        // The speed is read once: the callback renders at the speed it keeps for the ages of
        // the events the next one takes.
        let speed = self.speed();
        let step = self.step(speed);
        let callback = ((callback_frames as f64 * step).ceil() as i64).max(0);
        let age_speed = std::mem::replace(&mut self.midi_speed, speed);
        // A pass runs while playing and recording, and on through a transport stop until the
        // command that ends it. One the UI has begun during playback counts from when it began,
        // though the command that starts it is only read below.
        let running = self.recording && (self.playing || self.midi_stopped.is_some());
        let begun = self.midi.as_ref().is_some_and(|f| f.begin_pending());
        let pass = Pass {
            record: running || (self.playing && begun),
            running,
            playing: self.playing,
            begun,
            // Read after `begun`: a pass seen as begun has its own start.
            start: if begun { self.midi.as_ref().and_then(|f| f.pass_start()) } else { self.midi_waiting },
            until: self.midi_stopped.unwrap_or(i64::MAX),
            stopped: self.midi_stopped.is_some(),
            pos: self.pos,
            // A pass the transport stopped in goes on in the loop it was recording.
            looped: if self.midi_stopped.is_some() { self.midi_stopped_loop } else { self.looped },
            floor: self.heard_from,
            end: if self.midi_stopped.is_some() { self.midi_stopped_end } else { self.pass_end() },
            started: self.started,
            laps: self.laps,
            first_floor: if self.midi_rounds == 0 { self.heard_from } else { self.midi_first_floor },
            wraps: self.midi_wraps,
            rounds: self.midi_rounds,
            reach: self.midi_reach,
            rate: self.session.sample_rate.as_f64(),
        };
        #[cfg(test)]
        if let Some(hook) = &mut self.before_capture {
            hook();
        }
        let heard = self.capture_midi(callback, age_speed, pass);
        // Output latency is measured from the first frame. A later part of the same device
        // buffer can reach punch-out on the timeline before the performer has heard it.
        if self.chunk_offset == 0 && pass.playing && pass.running && self.punch.is_some_and(|p| heard >= p.end) {
            self.shared.heard.midi_punch_read.store(true, Ordering::Release);
        }
        self.retro_read = (pass.playing && !pass.record).then_some((pass, callback, age_speed));
        let (owed, reach) = (self.midi_wraps, self.midi_reach);
        #[cfg(test)]
        if let Some(hook) = &mut self.before_commands {
            hook();
        }
        // Snapshot the auditions BEFORE commands: a publication sent before one
        // is then among the commands. Only take those events after all earlier
        // publications have installed, otherwise a new instrument would lose its note.
        // Loss is read before the end and retained while a publication waits.
        self.deferred_audition_loss |= self.shared.audition.take_lost();
        let audition_end = self.shared.audition.end();
        self.drain(speed);
        if self.pending_publication.is_none() {
            let lost = std::mem::take(&mut self.deferred_audition_loss);
            self.take_auditions(audition_end, lost);
        }
        if let Some(ended) = self.midi_ended.take() {
            // A command ended the pass. What arrived after the queue was read above and before
            // that command belongs to the pass too: take it in as well, with the pass as it was,
            // and only then say that everything up to the stop is written down.
            // The device threads are kept out of the queue meanwhile, so that a message one
            // of them stamped before the Stop is in the queue by now and not put in after the
            // answer. (When one is in there this very moment and does not come out at once,
            // the answer is given without that: the audio thread does not wait.)
            let feed = self.midi.clone();
            let quiet = feed.as_ref().and_then(|f| f.hold_writers());
            // A pass that was started by a command of this same callback (while the transport
            // was running) is still that pass here, though it no longer waits to be started.
            // The rounds it still owes are those the first read of the queue left owed: a Play
            // or a new pass read with the end forgets them for what comes next, not for this, and
            // so for how far the take reached.
            let pass = Pass {
                begun: pass.begun || std::mem::take(&mut self.midi_started),
                start: pass.start.or(self.midi_started_at),
                wraps: owed,
                reach,
                ..pass
            };
            let heard = self.capture_midi(callback, age_speed, pass);
            if let Some(feed) = &feed {
                // A pass whose transport had not started got no further than its start: the
                // playhead still stands where an earlier playback left it.
                feed.capture_done(ended, heard, pass.start.unwrap_or(pass.pos), pass.start.is_some());
            }
            // The pass is over: rounds it rendered but nobody heard are not in its take.
            self.midi_wraps = 0;
            self.midi_rounds = 0;
            self.midi_reach = Samples::MIN;
            drop(quiet);
        }
        self.midi_started = false;
        // A pass read together with its Stop has not started: that still holds when its end is read
        // by a later callback.
        if self.playing || !self.recording {
            self.midi_started_at = None;
        }
        // A stopped transport might never ask for a block. Release the
        // publication now when no uninterrupted playback history is at stake.
        if !self.playing || !self.rendered_since_reset {
            self.install_render_path();
        }
        self.finish_publication_sync();
        let next = self.next_heard(speed);
        if self.scrub.active {
            self.drop_midi();
            if let Some(ring) = &self.input {
                ring.clear();
            }
            self.input_unread = true;
            self.mix.forget_live_input();
            self.fill_scrub(out, channels);
            return;
        }
        // A command may have installed a session at another sample rate: the audio is rendered
        // at the rate that is there now, at the same speed.
        let step = self.step(speed);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let presentation = self.presentation(callback_frames, speed, step);
        // At the session's own rate and normal speed frames go out as they were rendered. Else a
        // filter reads between them, up to `ahead` frames past the one that is played; also when another
        // speed has left the playhead between two frames.
        let ahead = if step == 1.0 && self.read.fract() == 0.0 { 0 } else { LiveKernel::reach(step) };
        // A keyboard plays through record-enabled and input-monitored MIDI and instrument tracks:
        // a connected port, or the MIDI Keyboard window while it is open (`MidiFeed::live`).
        let midi_live = self.midi.as_ref().is_some_and(|f| f.live())
            && self.session.tracks.iter().any(|t| matches!(t.kind, TrackKind::Instrument | TrackKind::Midi) && midi_thru(&self.session, t));
        // A note the editor auditions plays while stopped too, until its tail has rung out.
        let auditioning = !self.mix.audition.is_empty() || self.mix.audition_lost || self.mix.auditioning();
        let audio_monitoring = soundcraft_mix::monitors_audio_input(&self.session, self.input.is_some());
        if !self.playing && !audio_monitoring {
            // Nothing reads the monitor input now. It fills the ring and is dropped there.
            self.input_unread = true;
        } else if std::mem::take(&mut self.input_unread)
            && let Some(ring) = &self.input
        {
            // Reading it again: what is queued is from before anyone listened.
            ring.clear();
        }
        let monitoring = midi_live || auditioning || audio_monitoring;
        if !self.playing && !monitoring {
            // Plugins whose editor changed a parameter (CLAP `request_flush`) apply it without
            // processing audio. Nothing is rendered here, so every plugin that asked is flushed.
            self.mix.flush_requested();
            self.drop_midi();
            // Edits from a plugin's window reach it in every callback, so a state read finds them.
            // Flushing one may start its instrument (as a block would): then no plugin is started
            // ahead in this callback as well.
            if !self.mix.flush_edits() {
                self.mix.start_one_ahead(&self.session);
            }
            // Tracks that were hearing their input drop what their delay compensation still
            // holds of it, so monitoring that starts again does not replay it; others keep theirs.
            self.mix.forget_live_input();
            // Rendered frames not yet played are stale too: monitoring that starts again begins fresh.
            self.drop_waiting();
            out.iter_mut().for_each(|x| *x = 0.0);
            self.unsent.silence();
            self.forget_meters();
            // Nothing is measured while stopped, but the mix may have started its measurement again (another
            // main format, a session at another rate): what it holds now is what is shown, less the readings
            // of the moment.
            self.unsent.loudness = self.mix.main_loudness.while_stopped();
            if let Ok(mut m) = self.shared.meters.try_lock() {
                m.silence();
                m.loudness = self.unsent.loudness;
                m.loudness_resets_done = self.unsent.loudness_resets_done;
            }
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            self.publish_presentation(presentation, callback_frames, step);
            self.stamp_heard(next, self.waiting_latency());
            return;
        }
        let main = self.mix.main_device_outputs(channels);
        // Session frames the whole device callback takes, of which this may be a part, and what the
        // filter reads ahead.
        let demand = (device_frames as f64 * step).ceil() as usize + ahead;
        let first = main_first_channel(&self.session, main);
        if !midi_live {
            self.drop_midi();
        }
        // The compensation of the block this fill's first frame comes from.
        let mut first_latency = None;
        let mut rendered = false;
        for (i, frame) in out.chunks_mut(channels).enumerate() {
            rendered |= self.render_ahead(step, ahead, callback_frames.saturating_sub(i + 1), demand, monitoring);
            first_latency.get_or_insert(self.waiting_latency());
            let sounding = self.playing || monitoring;
            if sounding {
                self.line.aim(self.read, step, ahead);
                self.read += step;
            }
            // The output paths' channels wait behind the main mix's in the same line.
            let nch = self.pending.len();
            write_frame(frame, first..main, nch, sounding, &self.fold, |c| self.line.sample(c), |c| self.line.sample(nch + c));
        }
        // After the render, so that only the plugins it did not process (idle, bypassed or
        // inactive) are flushed: processing answers a request itself, and a flush would stop and
        // restart the plugin. A callback that rendered nothing leaves the requests to the next one
        // that does.
        if rendered {
            self.mix.flush_requested();
        }
        if self.playing {
            self.move_playhead();
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.publish_presentation(presentation, callback_frames, step);
        self.stamp_heard(next, first_latency.unwrap_or(self.pending_latency));
    }

    /// What this callback plays, from its first frame, and when that is heard, for the MIDI outputs.
    /// Taken before it renders.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn presentation(&mut self, frames: usize, speed: f64, step: f64) -> Option<super::sync_clock::Presentation> {
        let sample = if self.playing { self.next_out() } else { self.pos as f64 };
        let clock = self.clock.as_mut()?;
        let origin = *clock.origin.get_or_insert(sample.floor() as i64);
        let (heard_at, lead) = match self.device_timing {
            Some(t) => {
                clock.observe(t, self.device_buffer_frames as f64 / self.device_rate);
                (t.heard_instant(self.device_rate, 0), t.lead())
            }
            None => (std::time::Instant::now(), None),
        };
        // The audio that waits is of the session it was rendered with.
        let waiting = self.pending_len as f64 - self.read;
        if let Some(rendered) = self.rendered.filter(|r| r.0 != self.session_generation && waiting > 0.0) {
            self.old_tail = Some((rendered, waiting));
        }
        Some(super::sync_clock::Presentation {
            generation: self.session_generation,
            sample_rate: self.session.sample_rate,
            system_delay_samples: 0,
            pass: clock.pass,
            origin,
            playing: self.playing,
            sample,
            limit: whole(sample + frames as f64 * step),
            samples_per_second: speed * self.session.sample_rate.as_f64(),
            looped: self.looped,
            end: self.end,
            heard_at,
            lead,
        })
    }

    /// The exact position of the next frame out, in the loop round the playhead is in (`pos` is the
    /// whole frame by it): `next`, less the frames that wait and the rounds that only the render began.
    /// With nothing waiting and `next` at or past the loop end (a locate behind it), the render goes on
    /// from the loop start: the position is the loop end, which the presentation wraps to the start.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn next_out(&self) -> f64 {
        let rounds = self.looped.map_or(0, |l| i64::from(self.rounds_ahead) * l.len());
        let waiting = self.pending_len as f64 - self.read;
        let next = match self.looped {
            Some(l) if self.next > l.end && waiting <= 0.0 => l.end,
            _ => self.next,
        };
        let at = whole((next + rounds) as f64 - waiting);
        self.end.filter(|_| self.midi_drain).map_or(at, |end| at.min(end as f64))
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn system_delay(&self) -> usize {
        if self.session.edit.delay_compensation { self.mix.latency } else { 0 }
    }

    /// Tell the MIDI outputs what this callback of `frames` played. The first frames may still be of
    /// the session before the last edit: they are a block of their own.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn publish_presentation(&mut self, block: Option<super::sync_clock::Presentation>, frames: usize, step: f64) {
        let (Some(clock), Some(mut block)) = (&self.clock, block) else { return };
        if let Some(((generation, sample_rate, system_delay_samples), left)) = self.old_tail {
            let at = (whole(left / step).ceil() as usize).min(frames);
            let limit = whole(block.sample + at as f64 * step);
            clock.publish(super::sync_clock::Presentation { generation, sample_rate, system_delay_samples, limit, ..block });
            let left = left - frames as f64 * step;
            self.old_tail = (left > 0.0).then_some(((generation, sample_rate, system_delay_samples), left));
            if at == frames {
                return;
            }
            if block.playing {
                block.sample = limit;
            }
            block.heard_at = self
                .device_timing
                .map_or_else(|| super::sync_clock::shift(block.heard_at, at as f64 / self.device_rate), |t| t.heard_instant(self.device_rate, at));
        }
        block.system_delay_samples = self.system_delay();
        clock.publish(block);
    }

    fn apply_scrub(&mut self, track: TrackId, at: Samples) {
        if self.recording {
            return;
        }
        self.playing = false;
        self.pending_len = 0;
        self.read = 0.0;
        self.end = None;
        self.looped = None;
        let target = at.max(0) as f64;
        if !self.scrub.active || self.scrub.track != Some(track) {
            self.scrub = ScrubState {
                active: true,
                ending: false,
                shuttle: false,
                shuttle_speed: 0.0,
                track: Some(track),
                pos: target,
                target,
                vel: 0.0,
                gain: 0.0,
            };
        } else {
            self.scrub.shuttle = false;
            self.scrub.target = target;
            self.scrub.ending = false;
        }
    }

    fn apply_shuttle(&mut self, track: TrackId, start: Option<(Samples, u64)>, speed: f32) {
        if self.recording {
            if let Some((_, seq)) = start {
                let _ = self.shared.shuttle_pending_seq.compare_exchange(seq, 0, Ordering::AcqRel, Ordering::Relaxed);
            }
            return;
        }
        self.playing = false;
        self.pending_len = 0;
        self.read = 0.0;
        self.end = None;
        self.looped = None;
        let speed = f64::from(speed).clamp(-4.0, 4.0);
        if !self.scrub.active || self.scrub.track != Some(track) {
            let pos = start.map_or(self.scrub.pos, |(at, _)| at.max(0) as f64);
            self.scrub = ScrubState {
                active: true,
                ending: false,
                shuttle: true,
                shuttle_speed: speed,
                track: Some(track),
                pos,
                target: pos,
                vel: 0.0,
                gain: 0.0,
            };
        } else {
            if let Some((at, _)) = start {
                self.scrub.pos = at.max(0) as f64;
                self.scrub.target = self.scrub.pos;
                self.scrub.vel = 0.0;
            }
            self.scrub.shuttle = true;
            self.scrub.shuttle_speed = speed;
            self.scrub.ending = false;
        }
        if let Some((at, seq)) = start {
            self.shared.position.store(at.max(0), Ordering::Release);
            let _ = self.shared.shuttle_pending_seq.compare_exchange(seq, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
    }

    /// Render tape-style forward/backward audition-solo scrub directly into `out`.
    fn fill_scrub(&mut self, out: &mut [f32], channels: usize) {
        let Some(track) = self.scrub.track else {
            self.scrub.active = false;
            self.shared.scrubbing.store(false, Ordering::Relaxed);
            out.fill(0.0);
            return;
        };
        let dev_sr = self.device_rate.max(1.0);
        let rate_ratio = (self.session.sample_rate.as_f64() / dev_sr).max(0.01);
        let max_vel = 4.0 * rate_ratio;
        let chase_frames = 0.040 * dev_sr;
        let vel_alpha = 1.0 - (-1.0 / (0.005 * dev_sr)).exp();
        let attack = 1.0 / (0.004 * dev_sr as f32).max(1.0);
        let release = 1.0 / (0.010 * dev_sr as f32).max(1.0);
        let max_pos = soundcraft_time::MAX_POSITION as f64;
        let (mut peak_l, mut peak_r) = (0.0f32, 0.0f32);

        soundcraft_mix::next_scrub_round();
        let reaches_main = soundcraft_mix::scrub_track_reaches_main(&self.session, track, self.scrub.pos.floor() as Samples, &mut self.scrub_visited);
        for frame in out.chunks_mut(channels) {
            let (want_vel, moving) = if self.scrub.ending {
                (0.0, false)
            } else if self.scrub.shuttle {
                let want = (self.scrub.shuttle_speed * rate_ratio).clamp(-max_vel, max_vel);
                (want, self.scrub.shuttle_speed.abs() > 0.01 || self.scrub.vel.abs() > 0.02)
            } else {
                let err = self.scrub.target - self.scrub.pos;
                let want = (err / chase_frames).clamp(-max_vel, max_vel);
                (want, err.abs() > 1.0 || self.scrub.vel.abs() > 0.02)
            };
            self.scrub.vel += (want_vel - self.scrub.vel) * vel_alpha;
            if moving {
                self.scrub.gain = (self.scrub.gain + attack).min(1.0);
            } else {
                self.scrub.gain = (self.scrub.gain - release).max(0.0);
            }
            self.scrub.pos = (self.scrub.pos + self.scrub.vel).clamp(0.0, max_pos);
            let (l, r) = if reaches_main && self.scrub.gain > 1e-5 {
                let (sl, sr) = soundcraft_mix::scrub_track_stereo_checked(&self.session, track, self.scrub.pos);
                (sl * self.scrub.gain, sr * self.scrub.gain)
            } else {
                (0.0, 0.0)
            };
            peak_l = peak_l.max(l.abs());
            peak_r = peak_r.max(r.abs());
            write_scrub_frame(frame, l, r);
        }

        self.shared.position.store(self.scrub.pos.round() as i64, Ordering::Relaxed);
        self.publish_scrub_meters(track, peak_l, peak_r);
        if self.scrub.ending && self.scrub.gain <= 1e-5 {
            self.scrub = ScrubState::default();
            self.shared.scrubbing.store(false, Ordering::Relaxed);
        }
    }

    fn publish_scrub_meters(&mut self, track: TrackId, peak_l: f32, peak_r: f32) {
        accumulate_stereo_peak(&mut self.unsent.main, peak_l, peak_r);
        if let Some(m) = self.unsent.tracks.get_mut(&track) {
            accumulate_stereo_peak(m, peak_l, peak_r);
        }
        self.unsent.fresh = true;
        self.forget_meters();
        if let Ok(mut m) = self.shared.meters.try_lock() {
            m.accumulate(&self.unsent.main, &self.unsent.tracks);
            self.unsent.reset_levels();
        }
    }
}

/// `x`, or the whole number it stands for when it is off by no more than what adding up fractional
/// steps leaves: a position that lies on a loop end is on it in every block.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn whole(x: f64) -> f64 {
    let n = x.round();
    if (n - x).abs() < 1e-6 { n } else { x }
}

/// Pre-populate per-track and main meter storage on session load/change so steady-state scrub
/// callbacks can publish track meters without allocating even before ordinary playback has run.
fn ensure_meter_tracks(unsent: &mut MeterSnapshot, session: &Session) {
    let main_ch = main_channels(session);
    if unsent.main.peaks.len() != main_ch {
        unsent.main.peaks.resize(main_ch, 0.0);
        unsent.main.reset_levels();
    }
    for t in &session.tracks {
        let m = unsent.tracks.entry(t.id).or_default();
        let ch = soundcraft_mix::strip_processing_format(t, main_ch).channels().clamp(1, MAX_CHANNELS);
        if m.peaks.len() != ch {
            m.peaks.resize(ch, 0.0);
            m.reset_levels();
        }
    }
}

/// Outside a pass, while the transport runs, `e` (that arrived at `stamp`, `age` ago) is kept for
/// Retrospective Record where it was heard. Nothing is kept while the transport stands still,
/// also while it waits for a note. A round the loop went since the last one kept (`retro_lap`) is
/// marked ahead of it.
fn keep_retro(feed: &midi::MidiFeed, take: &TakeWriter<'_>, pass: &Pass, retro_lap: &mut u32, (stamp, age): (i64, i64), e: &LiveMidi) {
    if !take.within(stamp) && pass.playing && !pass.stopped {
        let (at, lap) = take.heard_at(age);
        let wraps = u8::try_from(lap.saturating_sub(*retro_lap).min(2)).unwrap_or(2);
        if feed.retro(at, e, wraps, pass.looped.map_or(at, |l| l.end)) {
            *retro_lap = (*retro_lap).max(lap);
        }
    }
}

fn accumulate_stereo_peak(m: &mut soundcraft_mix::StripMeter, peak_l: f32, peak_r: f32) {
    if m.peaks.len() == 1 {
        let mono = peak_l.max(peak_r);
        m.peak[0] = m.peak[0].max(mono);
        m.peak[1] = m.peak[1].max(mono);
        if let Some(p) = m.peaks.first_mut() {
            *p = p.max(mono);
        }
    } else {
        m.peak[0] = m.peak[0].max(peak_l);
        m.peak[1] = m.peak[1].max(peak_r);
        if let Some(p) = m.peaks.first_mut() {
            *p = p.max(peak_l);
        }
        if let Some(p) = m.peaks.get_mut(1) {
            *p = p.max(peak_r);
        }
    }
}

fn write_scrub_frame(frame: &mut [f32], l: f32, r: f32) {
    if frame.len() == 1 {
        if let Some(o) = frame.first_mut() {
            *o = ((l + r) * 0.5).clamp(-1.0, 1.0);
        }
        return;
    }
    if let Some(o) = frame.first_mut() {
        *o = l.clamp(-1.0, 1.0);
    }
    if let Some(o) = frame.get_mut(1) {
        *o = r.clamp(-1.0, 1.0);
    }
    for o in frame.iter_mut().skip(2) {
        *o = 0.0;
    }
}

/// Wait for Note: whether an event that arrived at `stamp` is held for the pass that a note
/// starts: the transport stands still and the event is not before the one it waited for
/// (`waited`, read only then).
fn held_for_wait(pass: &Pass, waited: &impl Fn() -> Option<i64>, stamp: i64) -> bool {
    !pass.playing && !pass.running && waited().is_some_and(|w| stamp >= w)
}

/// Wait for Note: keep `e`, stamped `stamp`, for the pass in `held`. Once that is full, or
/// something already did not fit, it goes: `lost` keeps when the first of those came and the
/// ports of all of them, so the take says input was lost there (a release may be among it).
fn hold(held: &mut Vec<(i64, LiveMidi)>, lost: &mut Option<(i64, u64)>, stamp: i64, e: LiveMidi) {
    if lost.is_none() && held.len() < held.capacity() {
        held.push((stamp, e));
    } else {
        let bits = midi_port_bit(e.port);
        *lost = Some(lost.map_or((stamp, bits), |(at, b)| (at, b | bits)));
    }
}

/// [`hold`] the loss of the ports in `bits` at `at`, when it is not before the event the wait
/// started from (`waited`).
fn hold_lost(held: &mut Vec<(i64, LiveMidi)>, lost: &mut Option<(i64, u64)>, waited: Option<i64>, at: i64, bits: u64) {
    if !waited.is_some_and(|w| at >= w) {
        return;
    }
    for bit in (0..64u8).filter(|b| bits & (1u64 << b) != 0) {
        hold(held, lost, at, LiveMidi { offset: 0, port: bit_port(bit), status: midi::RecordedMidi::LOST, data1: 0, data2: 0, echo: false });
    }
}

/// A port that the bit at place `bit` of a lost-ports mask ([`midi_port_bit`]) stands for. The
/// last bit stands for the ports without an index, which share one time of loss.
fn bit_port(bit: u8) -> u8 {
    if bit >= 63 { u8::MAX } else { bit }
}

/// Of the lost ports in `marks` ([`midi_port_bit`]), the one that lost its input first
/// (`lost_time`, by the place of each port's bit), if that was before `before` (or at any time,
/// for `i64::MAX`): its bit and the time.
fn next_mark(lost_time: &[i64; 64], marks: u64, before: i64) -> Option<(u64, i64)> {
    (0..64u8)
        .filter(|b| marks & (1u64 << b) != 0)
        .map(|b| (1u64 << b, lost_time.get(usize::from(b)).copied().unwrap_or(i64::MIN)))
        .filter(|(_, at)| *at < before || before == i64::MAX)
        .min_by_key(|(_, at)| *at)
}

/// Note in `seen` (by the place of each port's bit) that the loss at `at` of the ports in `bits`
/// was dealt with from the ports' flags.
fn flag_seen(seen: &mut [i64; 64], bits: u64, at: i64) {
    for (bit, seen) in seen.iter_mut().enumerate() {
        if bits & (1u64 << bit) != 0 {
            *seen = (*seen).max(at);
        }
    }
}

/// The record pass as a callback finds it, before it reads its commands: what the MIDI that
/// arrived until then is written down with.
#[derive(Clone, Copy)]
struct Pass {
    /// A pass is running, or one was begun that the transport is running for.
    record: bool,
    /// A pass is running: recording, and playing or stopped with the pass still open.
    running: bool,
    /// The transport is running: a pass that is begun now (also while the queue is being read)
    /// records from when it began.
    playing: bool,
    /// A pass was begun for the running transport when the callback started, or by one of its
    /// commands.
    begun: bool,
    /// Where the transport will start for a pass begun from stop, while it has not started: when
    /// the callback started, or for a pass that one of its commands began.
    start: Option<Samples>,
    /// Entries stamped later than this are from after the transport stopped by itself.
    until: i64,
    /// The transport has stopped: the playhead stands where the pass ends.
    stopped: bool,
    /// The playhead at the start of the callback.
    pos: Samples,
    looped: Option<Range>,
    /// The first position heard since the transport started or moved, at the start of the
    /// callback (`AudioState::heard_from`): a Play or Locate read with the command that ends the
    /// pass is where the next pass starts, not this one.
    floor: Samples,
    /// Where the pass ends by itself (`AudioState::pass_end`).
    end: Option<Samples>,
    /// Where the transport started or moved to, and in which round (`AudioState::started`).
    started: (Samples, u32),
    /// The round being rendered (`AudioState::laps`).
    laps: u32,
    /// The first position heard in the first round of the pass (`AudioState::midi_first_floor`).
    first_floor: Samples,
    /// Times the loop went round that are not in the take yet (`AudioState::midi_wraps`): for
    /// the capture that ends the pass, those the first read of the queue left owed. A Play or a
    /// new pass read with the end starts the count anew for the next pass.
    wraps: u8,
    /// Times the loop went round since the pass began (`AudioState::midi_rounds`).
    rounds: u32,
    /// The furthest position written to the take in its round (`AudioState::midi_reach`): for
    /// the capture that ends the pass, where the first read of the queue left it.
    reach: Samples,
    /// The session's sample rate the pass was rendered at, that ages and the output latency are
    /// counted in: a session at another rate read with the end of the pass is the next one's.
    rate: f64,
}

/// Writes one callback's MIDI into the take: gives each entry its timeline position and says
/// where loop recording went round.
struct TakeWriter<'a> {
    feed: &'a midi::MidiFeed,
    /// The furthest position written in the round of the take being written (`Samples::MIN`:
    /// none yet): an entry is never placed before it, so the take keeps the order things were
    /// played in.
    reach: Samples,
    /// The playhead at the start of this callback.
    pos: Samples,
    /// How far behind `pos` the heard playhead is (see [`AudioState::heard_lag`]).
    lag: i64,
    /// The first position heard since the transport started or moved: nothing was heard before
    /// it, so an entry is never placed before it.
    floor: Samples,
    /// Where the pass ends by itself. It may play on for a bus that is late; nothing from there on is in the take.
    end: Option<Samples>,
    /// Where the transport started or moved to, and in which round.
    started: (Samples, u32),
    /// The round being rendered, counted since the transport started.
    laps: u32,
    /// The first position heard in the first round of the pass.
    first_floor: Samples,
    looped: Option<Range>,
    /// Times the loop went round, as rendered, that are not written to the take yet: since the
    /// last callback, and any the player has not heard yet.
    wraps: u8,
    /// A pass is running.
    running: bool,
    /// The transport is running: a pass begun meanwhile records from when it began.
    playing: bool,
    /// A pass was begun for the running transport, as far as the callback saw.
    begun: bool,
    /// A pass was begun from stop and the transport has not started for it yet, as far as the
    /// callback saw: where it will start.
    start: Option<Samples>,
    /// Entries stamped later than this are not part of it either (the transport stopped then).
    until: i64,
    /// The playhead stands where the pass ends.
    stopped: bool,
    /// Times the loop went round since the pass began (`AudioState::midi_rounds`).
    rounds: u32,
    /// When the queue was last read to its end (`AudioState::midi_read_at`).
    read_at: i64,
    /// The round of the take (counted like `rounds`) and `reach` in it as this read of the
    /// queue began: what they stand for arrived before `read_at`.
    read_reach: (i64, Samples),
}

impl TakeWriter<'_> {
    /// Where the transport will start for a pass begun from stop, while it has not started yet.
    /// Asked for every entry, as the pass may be begun while the queue is being read.
    fn waiting(&self) -> Option<Samples> {
        self.start.or_else(|| if self.feed.begin_pending() { self.feed.pass_start() } else { None })
    }

    /// Whether an entry stamped `stamp` is part of the take: not from before the pass began, nor
    /// from after it was ended. The end is asked for every entry: a Stop may come while the
    /// queue is being read.
    fn within(&self, stamp: i64) -> bool {
        // Whether a pass was begun first, then when: the time is stored before the pass counts
        // as begun, so a pass seen as begun here has its own start time.
        if self.waiting().is_some() {
            return stamp >= self.feed.record_from() && stamp <= self.feed.record_until();
        }
        let on = self.running || (self.playing && (self.begun || self.feed.begin_pending()));
        on && stamp >= self.feed.record_from() && stamp <= self.until.min(self.feed.record_until())
    }

    /// Write down the event `e`, stamped `stamp`, that arrived `age` session frames ago.
    fn event(&mut self, stamp: i64, age: i64, e: &LiveMidi) {
        if self.within(stamp) {
            let at = self.at(age);
            if self.before_end(at) {
                self.feed.record(at, stamp, e);
            }
        }
    }

    /// Write down the SysEx placeholder `e`, whose message began (its `F0` arrived) at the
    /// time `stamp`, `age` session frames ago. Its last byte came now, so it may be older than
    /// entries already written, also from rounds of a loop ago. It is placed by the rules of
    /// [`Self::at`], for when it began: where the player heard the music then (less the output
    /// latency), in the round of the loop that was heard then, not before the first position
    /// heard in that round (in the first round: since the transport started, also when the loop
    /// has gone round since), and not before what the take held in that round from before it
    /// began (`read_reach`, for a callback that runs late). The loop's rounds are said to the take
    /// by the entries in the order of the queue: this one writes no mark. The take lays the
    /// SysEx of all rounds over the loop in time order.
    fn sysex(&mut self, stamp: i64, age: i64, e: &LiveMidi) {
        if !self.within(stamp) {
            return;
        }
        let heard = self.pos.saturating_sub(age.max(0)).saturating_sub(self.lag).min(self.pos.saturating_sub(1));
        // The round the take is writing, counted from the start of the pass: the rounds the
        // render went less those not in the take yet.
        let take_round = i64::from(self.rounds.saturating_sub(u32::from(self.wraps)));
        let (at, round) = match self.looped {
            Some(l) => {
                let len = l.len().max(1);
                // Where it was heard on the timeline unrolled over the rounds gone since the
                // pass began; before the loop start: in the pre-roll.
                let unrolled = heard.saturating_add(i64::from(self.rounds).saturating_mul(len));
                let round = if unrolled < l.start { 0 } else { (unrolled - l.start) / len };
                let at = if unrolled < l.start { unrolled } else { l.start + (unrolled - l.start) % len };
                // Not before the first position heard in its round: in the round being heard now
                // and in the first round, which began where the transport started. The others
                // began at the loop start.
                let at = if round == i64::from(self.rounds) {
                    at.max(self.floor)
                } else if round == 0 {
                    at.max(self.first_floor)
                } else {
                    at
                };
                (at.min(l.end.saturating_sub(1).max(l.start)), round)
            }
            None => (heard.max(self.floor), 0),
        };
        // Not before what the take held in that round when this read began, all from before the
        // message began. What this read wrote since may be from after it (a note played on
        // another port while the message came in); what it wrote from before it lies before it.
        let (read_round, read_reach) = self.read_reach;
        let at = if round == read_round && stamp > self.read_at { at.max(read_reach) } else { at };
        // A pass that is being ended stops at the playhead (see `at`).
        let ending = self.looped.is_none() && (self.stopped || self.feed.record_until() != i64::MAX);
        let at = if ending { at.min(self.pos.saturating_sub(1)) } else { at };
        if round == take_round {
            self.reach = self.reach.max(at);
        }
        self.feed.record(at, stamp, e);
    }

    /// Write down that the ports in `bits` lost input at the time `stamp`, `age` session frames
    /// ago.
    fn lost(&mut self, stamp: i64, age: i64, bits: u64) {
        if self.within(stamp) {
            let at = self.at(age);
            if self.before_end(at) {
                self.feed.record_lost(at, stamp, bits);
            }
        }
    }

    /// Whether `at` is before the end of the pass. The start of a pass that has not started yet is: the end may still be
    /// that of the playback before it.
    fn before_end(&self, at: Samples) -> bool {
        self.waiting().is_some() || self.end.is_none_or(|end| at < end)
    }

    /// The timeline position the player was hearing `age` session frames ago: the playhead less
    /// the age and less the output latency (`lag`). Ages only get smaller from one call to the
    /// next.
    ///
    /// When the loop went round (a short loop: perhaps several times) and that is not in the
    /// take yet, the entry belongs to the round it was heard in: as many rounds back as its
    /// heard position reaches behind the start of the loop. A round the render has started but
    /// the player has not heard yet is one of those. The rounds before that one are said to the
    /// take ahead of the entry, the rest after it, so that two entries a round apart have one
    /// mark between them however often the loop went round.
    ///
    /// Within the first output latency after Play or Locate nothing of the timeline was heard
    /// yet: an entry from then goes to where the transport started (`floor`), so a key played
    /// with the first beat of a pass from stop stays at its start. The take keeps only what is
    /// inside its range: before a punch-in (in the pre-roll) is still outside.
    ///
    /// What the callback reads arrived before it read it, and the player had heard no further
    /// than the frame before the playhead: an entry is never placed at the playhead itself, also
    /// without an output latency and for an entry less than a frame old. So the capture that
    /// ends a pass, which places its entries before the playhead, never puts one before an
    /// entry an earlier read of the same callback wrote.
    ///
    /// An age is counted up to when the callback runs, and the playhead is where it was when it
    /// should have run: a callback that runs late finds every event older by its lateness, and
    /// would place them all that much early, before what the callback ahead of it placed last.
    /// An entry is never placed before the one written ahead of it, in the same round of the
    /// pass, so the take keeps the order things were played in.
    ///
    /// What is played after Record and before the audio thread has started the transport goes to
    /// where it will start.
    fn at(&mut self, age: i64) -> Samples {
        if let Some(start) = self.waiting() {
            return start;
        }
        let at = self.pos.saturating_sub(age.max(0)).saturating_sub(self.lag).min(self.pos.saturating_sub(1));
        let Some(l) = self.looped else {
            let at = at.max(self.floor).max(self.reach);
            // A pass that is being ended stops at the playhead, and its range ends there: what
            // was played just before the Stop is the last thing inside it, not the first thing
            // outside.
            let ending = self.stopped || self.feed.record_until() != i64::MAX;
            let at = if ending { at.min(self.pos.saturating_sub(1)) } else { at };
            self.reach = self.reach.max(at);
            return at;
        };
        let len = l.len().max(1);
        let back = self.rounds_back(at, l);
        if self.wraps > back {
            // A new round starts in the take: its positions start again from the loop start.
            self.reach = Samples::MIN;
        }
        self.wrapped(self.wraps - back);
        self.wraps = back;
        let at = if back > 0 { at.saturating_add(i64::from(back).saturating_mul(len)).max(l.start) } else { at.max(self.floor) };
        // The playhead stands at the end of the loop until the next block takes it round (and
        // stays there if the pass is stopped first): what is played now is the last thing of
        // this round, not the first of a round that may never start.
        let at = if at >= l.end { l.end.saturating_sub(1).max(l.start) } else { at };
        let at = at.max(self.reach).min(l.end.saturating_sub(1).max(l.start));
        self.reach = at;
        at
    }

    /// The timeline position the player was hearing `age` session frames ago, for an event that is
    /// not part of a take (Retrospective Record): [`Self::at`] without its take's order, ends or
    /// rounds owed. In a loop, a position before the loop start was heard in an earlier round, as
    /// many back as it reaches behind the loop start (a short loop: perhaps several), but none from
    /// before the Play or Locate (`started`). In the first round since then, as in the first output
    /// latency after it, nothing was heard before where the transport started. With the round it
    /// was heard in (`laps`, less the rounds gone back).
    fn heard_at(&self, age: i64) -> (Samples, u32) {
        let at = self.pos.saturating_sub(age.max(0)).saturating_sub(self.lag).min(self.pos.saturating_sub(1));
        let Some(l) = self.looped else { return (at.max(self.floor), self.laps) };
        let (start, start_lap) = self.started;
        let len = l.len().max(1);
        let rounds = self.laps.saturating_sub(start_lap);
        let behind = l.start.saturating_sub(at).max(0).saturating_add(len - 1) / len;
        let back = u32::try_from(behind).unwrap_or(u32::MAX).min(rounds);
        let at = at.saturating_add(i64::from(back).saturating_mul(len));
        // A start past the loop end was never heard: the playback went straight back to the loop.
        let floor = if back == rounds && start < l.end { start } else { l.start };
        (at.max(floor).min(l.end.saturating_sub(1).max(l.start)), self.laps.saturating_sub(back))
    }

    /// Of the rounds not in the take yet, how many lie between the heard position `at` and now.
    /// One from before every round counted here stays at the start of the oldest of them.
    fn rounds_back(&self, at: Samples, l: Range) -> u8 {
        if self.wraps == 0 || at >= l.start {
            return 0;
        }
        let len = l.len().max(1);
        let rounds = l.start.saturating_sub(at).saturating_add(len - 1) / len;
        u8::try_from(rounds).unwrap_or(u8::MAX).min(self.wraps)
    }

    /// Where the heard playhead stands now: [`Self::at`] for an age of 0, without writing
    /// anything. In a loop, in the round the player is hearing, which may be one the render
    /// has already left.
    ///
    /// Not before anything written to the take in that round: an entry written by an earlier
    /// read, when the output latency was shorter (it grows when the transport speed goes back
    /// up from half speed), may be later than the heard playhead now.
    fn heard(&self) -> Samples {
        if let Some(start) = self.waiting() {
            return start;
        }
        let at = self.pos.saturating_sub(self.lag);
        let heard = match self.looped.map(|l| (l, self.rounds_back(at, l))) {
            Some((l, back)) if back > 0 => at.saturating_add(i64::from(back).saturating_mul(l.len().max(1))).max(l.start),
            _ => at.max(self.floor),
        };
        let heard = heard.max(self.reach);
        self.end.map_or(heard, |end| heard.min(end.max(self.floor)))
    }

    /// Say that the loop went round `rounds` times. Two marks stand for any more: a note held
    /// that long covers the whole loop either way.
    fn wrapped(&mut self, rounds: u8) {
        for _ in 0..rounds.min(2) {
            self.feed.record_wrap(self.looped.map_or(self.pos, |l| l.end));
        }
    }

    /// Say that the loop went round, for the rounds the player has heard that no entry was
    /// written in. Returns the rounds still owed: the render went round, the player has not
    /// heard it yet, and what arrives meanwhile still belongs to the round before.
    fn flush(&mut self) -> u8 {
        // Rounds from before a pass whose transport has not started are not its own.
        if self.waiting().is_some() {
            return 0;
        }
        let owed = self.looped.map_or(0, |l| self.rounds_back(self.pos.saturating_sub(self.lag), l));
        if self.wraps > owed {
            self.reach = Samples::MIN;
        }
        self.wrapped(self.wraps - owed);
        self.wraps = owed;
        owed
    }
}

/// Write one device frame from `nch` rendered main-mix channels placed from device channel
/// `main_range.start`: fold surround to stereo when `main_range` is narrower (a mono device
/// averages the two sides), or copy the channels straight through. `sample(c)` is main channel
/// `c`; `physical(c)`, the named output paths' signal on device channel `c`, is added to every
/// channel.
fn write_frame(
    frame: &mut [f32],
    main_range: std::ops::Range<usize>,
    nch: usize,
    sounding: bool,
    fold: &[(f32, f32)],
    sample: impl Fn(usize) -> f32,
    physical: impl Fn(usize) -> f32,
) {
    if !sounding {
        frame.fill(0.0);
        return;
    }
    let first = main_range.start;
    let channels = main_range.len();
    if channels > 0 && channels < nch {
        // Fold surround to stereo first; a mono device averages the two sides.
        let (mut l, mut r) = (0.0f32, 0.0f32);
        if nch == 2 {
            (l, r) = (sample(0), sample(1));
        } else {
            for (c, (gl, gr)) in fold.iter().enumerate().take(nch) {
                let v = sample(c);
                l += v * gl;
                r += v * gr;
            }
        }
        for (c, o) in frame.iter_mut().enumerate() {
            let main = match c.checked_sub(first) {
                Some(0) if channels == 1 => 0.5 * l + 0.5 * r,
                Some(0) => l,
                Some(1) if channels > 1 => r,
                _ => 0.0,
            };
            *o = out_sample(main + physical(c));
        }
    } else {
        for (c, o) in frame.iter_mut().enumerate() {
            let main = c.checked_sub(first).filter(|&index| channels > 0 && index < nch).map_or(0.0, &sample);
            *o = out_sample(main + physical(c));
        }
    }
}

/// `m`'s lock when nobody holds it. A thread that panicked while it did doesn't keep it.
fn lock_if_free<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Clamp to the device range, mapping NaN and infinities to silence.
fn out_sample(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

/// An instance that refused its stored state.
pub(crate) enum Refused {
    /// Its editor has not been open. The ids of its parameters.
    Unopened(Vec<&'static str>),
    /// Settings to compare with a save. Some plugins finish updating their state as the first window
    /// settles, or write its size when the view goes away. Neither is an edit.
    Opened {
        state: Vec<u8>,
        params: HashMap<&'static str, f32>,
        /// Whether its editor has reported another value of a parameter since. Then the part of a VST3 state for what the
        /// editor shows counts too: some plugins keep a parameter only there.
        edited: bool,
        /// `state` from before the last close. An edit can reach the plugin with the close and be reported only after it.
        before_close: Option<Vec<u8>>,
    },
}

impl Refused {
    fn unchanged_since_open(&self, plugin: &str, live: &[u8]) -> bool {
        let Self::Opened { state, edited, .. } = self else { return false };
        state == live || !edited && soundcraft_mix::same_settings(plugin, state, live)
    }

    /// Only the close itself may have changed the settings. Keep the old comparison if either read fails.
    fn note_close(&mut self, plugin: &str, before: &[u8], reader: &mut dyn PluginStateReader) {
        if self.unchanged_since_open(plugin, before)
            && let Self::Opened { state, edited: false, before_close, .. } = self
            && let Some(after) = reader.save_state()
            && after != *state
        {
            *before_close = Some(std::mem::replace(state, after));
        }
    }

    /// The editor reported these values. One that moved ends what the last close was taken for.
    fn note_edits(&mut self, edits: &[(String, f32)]) {
        if let Self::Opened { state, params, edited, before_close } = self
            && edits.iter().any(|(id, v)| params.get(id.as_str()) != Some(v))
        {
            *edited = true;
            if let Some(before) = before_close.take() {
                *state = before;
            }
        }
    }
}

/// Gives a plugin that refused its stored state the parameters stored beside it, before the audio thread has it. CLAP and
/// VST3 plugins take them with a block only, and only so many with one. So its state is the one it plays with before its
/// editor can open, before the user has had a chance to change it.
pub(crate) fn play_stored_params(plugin: &mut dyn Plugin, s: &Session, spec: &soundcraft_mix::InstanceSpec) {
    let slot = u8::try_from(spec.slot).unwrap_or(soundcraft_model::INSTRUMENT_AUTO_SLOT);
    let mut left: Vec<_> = s.track(spec.track).and_then(|t| t.plugin_at(slot)).into_iter().flat_map(|ins| &ins.params).collect();
    loop {
        let before = left.len();
        left.retain(|(id, value)| plugin.admit_param(id, **value) == ParamAdmission::Retry);
        plugin.process(&mut vec![vec![0.0; BLOCK]; spec.ch], BLOCK);
        if left.is_empty() || left.len() == before {
            break; // It has them all, or takes no more of them.
        }
    }
}

/// Reads a hosted plugin's state. [`PluginStateReader::save_state`] is the plain read of the live instance; every read
/// the app makes (saves, autosave, the window watch, moving a plugin, freezing) uses it. [`PluginStateReader::save_base_state`]
/// also puts back the values the mixer holds under lanes the insert doesn't store, on another instance made from the
/// bytes, so the playing one never moves. That costs the time of making an instance (a second or more for a big
/// plugin), so no command of the app calls it on the window's thread.
struct BaseReader {
    reader: Box<dyn PluginStateReader>,
    bases: soundcraft_dsp::AutomationBases,
    info: &'static soundcraft_dsp::PluginInfo,
    rate: f32,
    ch: usize,
}

impl PluginStateReader for BaseReader {
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.reader.save_state()
    }

    fn save_base_state(&mut self) -> Option<Vec<u8>> {
        let (info, bases) = (self.info, &self.bases);
        let held_values = || info.params.iter().enumerate().filter_map(|(i, p)| Some((p.id, bases.get(i)?))).collect::<Vec<_>>();
        // A hold can end while the plugin writes the bytes, or begin before it finishes, and one can do both in
        // between with nothing held on either side: the bytes may hold a lane's value that nothing here would put back.
        let (changes, held) = (bases.changes(), held_values());
        let data = self.reader.save_state()?;
        if held != held_values() || changes != bases.changes() {
            return None;
        }
        if held.is_empty() {
            return Some(data);
        }
        put_bases_back(info, self.rate, self.ch, data, held)
    }
}

/// Keep the live state when copying is unsupported. Once a copy accepts targets,
/// a failed batch or an unreadable corrected state must be reported to the caller.
fn put_bases_back(info: &soundcraft_dsp::PluginInfo, rate: f32, ch: usize, data: Vec<u8>, mut held: Vec<(&'static str, f32)>) -> Option<Vec<u8>> {
    let Some(mut copy) = soundcraft_mix::create_instance(info.id, Some(&data), rate, BLOCK, ch) else { return Some(data) };
    if copy.refused_state {
        return Some(data);
    }
    let mut silence = vec![vec![0.; BLOCK]; ch];
    let mut accepted = false;
    while !held.is_empty() {
        let before = held.len();
        let mut rejected = false;
        held.retain(|&(id, value)| match copy.plugin.admit_param(id, value) {
            ParamAdmission::Accepted => {
                accepted = true;
                false
            }
            ParamAdmission::Retry => true,
            ParamAdmission::Rejected => {
                rejected = true;
                false
            }
        });
        if rejected || before == held.len() {
            // The original bytes are the fallback only when the copy took no
            // targets. A partial correction would silently save a driven value.
            return (!accepted).then_some(data);
        }
        for samples in &mut silence {
            samples.fill(0.);
        }
        copy.plugin.process(&mut silence, BLOCK);
        if !copy.plugin.restored_params_applied() {
            return None;
        }
    }
    copy.plugin.state_reader()?.save_state()
}

/// The reader of `plugin`'s state, one that can also give the state without the values held under lanes (see [`BaseReader`])
/// where the plugin shares them with the mixer.
pub(crate) fn capture_reader(plugin: &mut dyn Plugin, rate: f32, ch: usize) -> Option<Box<dyn PluginStateReader>> {
    let reader = plugin.state_reader()?;
    let info = plugin.info();
    let Some(shared) = plugin.automation_bases() else { return Some(reader) };
    *shared = soundcraft_dsp::AutomationBases::new(info.params.len());
    Some(Box::new(BaseReader { reader, bases: shared.clone(), info, rate, ch }))
}

/// UI-thread bookkeeping of the third-party instances the audio thread holds.
pub(crate) struct Side {
    /// What was last created for each slot: (plugin id, channels, created ok).
    pub(crate) shadow: HashMap<(TrackId, usize), (String, usize, bool)>,
    /// The slots without an instance only because their plugin was being tried in a helper process, or had to wait for
    /// its turn (`by_turns`): the next session sent makes them again.
    pub(crate) waiting: HashSet<(TrackId, usize)>,
    /// Whether the window's thread makes one hosted plugin per turn ([`soundcraft_dsp::load_turn`]), so that a session
    /// full of them doesn't hold the window up. Not for a new player: what it is asked next is whether its plugins took
    /// their settings.
    pub(crate) by_turns: bool,
    /// Another document came since the last session sent: nothing live here is of its plugins.
    pub(crate) replaced: bool,
    /// The impulse response each of those was made with, for built-ins that play one: the decoded
    /// audio itself, since another session can have other audio under the same source id.
    impulses: HashMap<(TrackId, usize), std::sync::Weak<soundcraft_model::SourceAudio>>,
    /// The state generation each slot's instance was made for (see [`StateGenerations`]).
    pub(crate) made_for: HashMap<(TrackId, usize), u64>,
    /// Session sample rate the instances were prepared for.
    rate: f32,
    /// Editor handles of the live instances.
    pub(crate) editors: HashMap<(TrackId, usize), Box<dyn PluginEditor>>,
    /// The open editor window that was served last (see [`Side::service_windows`]).
    served: Option<(TrackId, usize)>,
    /// When each editor's reports are edits (see [`Side::editor_edits`]).
    pub(crate) heard: HashMap<(TrackId, usize), Heard>,
    /// The track name each editor was last given (see [`Side::name_tracks`]).
    named: HashMap<(TrackId, usize), String>,
    /// State readers of the live instances.
    pub(crate) states: BTreeMap<(TrackId, usize), Box<dyn PluginStateReader>>,
    /// Saves keep the refused settings until the live ones change. The comparison follows the plugin's
    /// own changes on first opening and on closing an unchanged editor (see [`Refused`]).
    pub(crate) refused: HashMap<(TrackId, usize), Refused>,
    /// Why the last try to open a slot's editor failed, until it opens or its instance goes.
    pub(crate) editor_errors: HashMap<(TrackId, usize), String>,
    /// Instances whose editor was opened, or that hear a MIDI input: only there can someone have
    /// changed what they hold without the session knowing.
    pub(crate) touched: HashSet<(TrackId, usize)>,
    /// The touched ones [`Side::take_settled`] gave since they were last touched, and how many more
    /// times it gives them while their state can't be read.
    settled: HashMap<(TrackId, usize), u8>,
    /// The tracks a freeze in the session last prepared holds the sound of: the frozen ones and
    /// what feeds them.
    pub(crate) frozen: HashSet<TrackId>,
    /// The tracks that play a MIDI input: its controllers and program changes reach the plugins.
    plays_input: HashSet<TrackId>,
    /// The tracks that no longer do in the session last sent. Until the audio thread has that one it
    /// can still play them the input (see [`Side::take_settled`]).
    leaving_input: HashSet<TrackId>,
    /// What plugins on frozen tracks held just before they were first touched, and right after their
    /// window opened.
    untouched: PluginStates,
    /// The ids of the plugins that aren't asked for their state (see [`super::Player::leave_alone`]).
    pub(crate) left_alone: std::collections::BTreeSet<String>,
    /// Which stored values the live instances have.
    pub(crate) values: HashMap<(TrackId, usize), Arc<soundcraft_mix::LiveValues>>,
    /// What each of those said right before its state was last read.
    captured: HashMap<(TrackId, usize), Vec<(&'static str, f32)>>,
    /// The values of instances that went, until the audio thread let go of them too: it must not
    /// be the one to free them.
    old_values: Vec<Arc<soundcraft_mix::LiveValues>>,
    /// The own values of the instances that went, here and in the player before this one: Undo can bring a slot back.
    pub(crate) own_before: OwnValues,
    garbage: Receiver<Vec<Box<dyn Plugin>>>,
    #[cfg(test)]
    old_sessions: Option<Receiver<Arc<Session>>>,
    pub(crate) publications: Vec<Arc<PublicationSlot>>,
    /// The live inputs sent, for as long as the callback may use them: it must not be the last to let one go.
    pub(crate) inputs: Vec<Arc<record::InputRing>>,
    pub(crate) feeds: Vec<Arc<midi::MidiFeed>>,
    /// Only plain edits may coalesce into this still-pending publication. Commands
    /// and plugin/shape changes make new boundaries.
    coalescible: Option<Weak<PublicationSlot>>,
    /// The maker and the tracks from before that one, which brought no hosted plugin. An edit that changes the
    /// structure takes its place with parts made from these, or they would pile up while no callback comes.
    before: Option<(PartsMaker, HashSet<TrackId>)>,
    path_key: Option<(usize, u32)>,
    // One bounded set of delay buffers from a completed publication.
    spare_path: Option<PreparedPathPdc>,
    /// The main format of the session last sent.
    sent_format: Option<ChannelFormat>,
    /// How many of the device's channels the output paths can play on.
    hardware: usize,
    /// The tracks of the session last sent, to tell the audio thread which ones went.
    tracks: HashSet<TrackId>,
    /// The number the MIDI outputs know the next session by (0 where there are none).
    pub(crate) revision: u64,
    /// What the engine holds after that session, to make ahead what the next one needs.
    maker: PartsMaker,
    /// How many plugins the engine can retire at its next synchronization: what it held at the last one, and every
    /// instance sent since.
    may_retire: usize,
    /// Plugins that couldn't start as the session sent has them (see [`Side::take_trouble`]).
    trouble: Vec<((TrackId, usize), super::PluginTrouble)>,
    /// Slots `prepare` was to give a new instance of the plugin they already run but could not:
    /// the audio thread must stop playing the old one (see [`Side::take_failed`]).
    #[cfg(test)]
    failed: Vec<(TrackId, usize)>,
    /// The takes of busses the audio thread was given, kept until it is done with them, so that it
    /// never frees any ([`Side::collect_garbage`]).
    taps: Vec<Arc<[record::BusTap]>>,
    /// The transport runs, as of the last [`super::Player::idle`].
    pub(crate) playing: bool,
    /// [`soundcraft_dsp::plugin_activity::releases`] when the instances were last made.
    releases: u64,
    /// Called once a publication's plan and parts are made and before it is queued, for tests of
    /// a callback that runs right there.
    #[cfg(test)]
    pub(crate) before_queue: Option<Box<dyn FnMut() + Send>>,
}

/// The longest [`Side::service_windows`] goes on to a next window.
pub(crate) const WINDOWS_FOR: std::time::Duration = std::time::Duration::from_millis(10);

/// How long after a plugin's window opens its reports are still the plugin's own.
pub(crate) const OPENING: std::time::Duration = std::time::Duration::from_millis(500);
/// How long after a value is set from here the plugin may report others that moved with it.
const AFTER_SET: std::time::Duration = std::time::Duration::from_millis(500);
/// How long after its first block a plugin may still report values it loaded with.
const AFTER_START: std::time::Duration = std::time::Duration::from_millis(500);

/// What tells the edits made in one editor from what its plugin reports by itself.
#[derive(Default)]
pub(crate) struct Heard {
    pub(crate) opened: Option<std::time::Instant>,
    was_open: bool,
    was_settled: bool,
    /// This opening supplied the state in `Refused::Opened`. A later one could hide a state-only edit.
    first_open: bool,
    pub(crate) set: Option<std::time::Instant>,
    /// A value was set and nothing was read since: a frame can come later than `AFTER_SET`, and
    /// where the plugin hands its edits over with a block, so can the first one while stopped.
    /// Holds how many blocks had run by then: a bypassed plugin gets none, playing or not.
    set_unread: Option<u64>,
    /// The plugin has reported something: the values it announces after loading are behind it.
    reported: bool,
    /// The window closed without a last report, and the plugin hands its edits over with a block:
    /// while the transport is stopped the next one can be a long time off. Opening the window
    /// again keeps it, until a report comes.
    /// Holds how many blocks had run by then: after the next one nothing is on its way any more.
    closed_unread: Option<u64>,
    /// The values the plugin had before its first block, read once an edit could be waiting for that
    /// block: what it then reports with the same value is what it loaded with, not that edit. A value
    /// leaves this list once the plugin reports another for it.
    start: Option<HashMap<String, f32>>,
    /// When the plugin is done reporting what it loaded with. Not set before its first block.
    pub(crate) start_ends: Option<std::time::Instant>,
}

impl Heard {
    /// Notes what `e`'s plugin has before its first block (see [`Heard::start`]).
    fn note_start(&mut self, e: &dyn PluginEditor) {
        let starting = !self.reported && self.start_ends.is_none_or(|at| std::time::Instant::now() < at);
        if starting && self.start.is_none() && e.edits_come_with_a_block() {
            self.start = Some(e.values().into_iter().collect());
        }
    }

    /// Takes out of `edits` what the plugin loaded with.
    fn drop_start_values(&mut self, edits: &mut Vec<(String, f32)>) {
        let Some(start) = &mut self.start else { return };
        edits.retain(|(id, v)| match start.get(id) {
            Some(had) if (had - v).abs() <= 1e-4 * (1.0 + had.abs()) => false,
            Some(_) => {
                start.remove(id);
                true
            }
            None => true,
        });
    }
}

/// Whether the plugin in `slot` (an insert index or [`soundcraft_mix::INSTRUMENT_SLOT`]) is active, on an active track
/// that plays its plugins and not a render made with them.
fn is_active(s: &Session, track: TrackId, slot: usize) -> bool {
    s.track(track).filter(|t| !t.inactive && !soundcraft_mix::plays_render(s, t)).is_some_and(|t| {
        let plugin = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot).and_then(Option::as_ref) };
        plugin.is_some_and(|p| p.active)
    })
}

type OwnKey = (TrackId, usize, u64);

/// Instances that went whose own values are kept, more than Undo has steps by default: a player lives
/// through many songs.
const MAX_GONE: usize = 1024;

/// The own values of a player's plugins, for the player that replaces it: see [`super::Player::own_values`].
/// By slot and the state generation its instance was made for.
#[derive(Default, Clone)]
pub struct OwnValues {
    of: HashMap<OwnKey, (String, Arc<soundcraft_mix::LiveValues>)>,
    /// Those of `of`, the one that went last at the end.
    order: std::collections::VecDeque<OwnKey>,
    /// Asked for while the output was gone, so no plugin got them (see [`super::Player::give_own_param`]).
    pub(crate) owed: Vec<(TrackId, usize, u64, &'static str)>,
}

impl OwnValues {
    fn keep(&mut self, (key, values): (OwnKey, (String, Arc<soundcraft_mix::LiveValues>))) {
        if self.of.insert(key, values).is_some() {
            self.order.retain(|k| *k != key);
        }
        self.order.push_back(key);
    }

    #[cfg(test)]
    pub(crate) fn has(&self, key: OwnKey) -> bool {
        self.of.contains_key(&key)
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.of.len().max(self.order.len())
    }

    fn drop_oldest(&mut self) {
        while self.order.len() > MAX_GONE
            && let Some(key) = self.order.pop_front()
        {
            self.of.remove(&key);
        }
    }
}

impl Side {
    pub(crate) fn own_values(&self) -> OwnValues {
        let mut all = self.own_before.clone();
        self.values.keys().filter_map(|&key| self.own_of(key)).for_each(|own| all.keep(own));
        all
    }

    fn own_of(&self, key: (TrackId, usize)) -> Option<(OwnKey, (String, Arc<soundcraft_mix::LiveValues>))> {
        let ((id, ..), v) = (self.shadow.get(&key)?, self.values.get(&key)?);
        Some(((key.0, key.1, self.made_for.get(&key).copied().unwrap_or(0)), (id.clone(), Arc::clone(v))))
    }

    pub(crate) fn new(rate: f32, garbage: Receiver<Vec<Box<dyn Plugin>>>) -> Side {
        Side {
            shadow: HashMap::new(),
            waiting: HashSet::new(),
            by_turns: false,
            replaced: false,
            impulses: HashMap::new(),
            made_for: HashMap::new(),
            rate,
            editors: HashMap::new(),
            served: None,
            heard: HashMap::new(),
            named: HashMap::new(),
            states: BTreeMap::new(),
            refused: HashMap::new(),
            editor_errors: HashMap::new(),
            touched: HashSet::new(),
            settled: HashMap::new(),
            frozen: HashSet::new(),
            plays_input: HashSet::new(),
            leaving_input: HashSet::new(),
            untouched: Vec::new(),
            left_alone: Default::default(),
            values: HashMap::new(),
            captured: HashMap::new(),
            old_values: Vec::new(),
            own_before: OwnValues::default(),
            garbage,
            #[cfg(test)]
            old_sessions: None,
            publications: Vec::new(),
            inputs: Vec::new(),
            feeds: Vec::new(),
            coalescible: None,
            before: None,
            path_key: None,
            spare_path: None,
            sent_format: None,
            hardware: 0,
            tracks: HashSet::new(),
            revision: 0,
            maker: PartsMaker::default(),
            may_retire: 0,
            trouble: Vec::new(),
            #[cfg(test)]
            failed: Vec::new(),
            taps: Vec::new(),
            playing: false,
            releases: soundcraft_dsp::plugin_activity::releases(),
            #[cfg(test)]
            before_queue: None,
        }
    }

    /// For a device with `channels` output channels.
    pub(crate) fn with_device_channels(mut self, channels: usize) -> Side {
        self.hardware = channels.clamp(1, soundcraft_mix::MAX_HARDWARE_CHANNELS);
        self
    }

    /// Note `s`'s tracks; the ones the previous session had and `s` doesn't.
    #[cfg(test)]
    pub(crate) fn gone_tracks(&mut self, s: &Session) -> Vec<TrackId> {
        let now: HashSet<TrackId> = s.tracks.iter().map(|t| t.id).collect();
        let gone = self.tracks.difference(&now).copied().collect();
        self.tracks = now;
        gone
    }

    /// Drops retired instances (closing their editors first, inside the plugin's drop), replaced
    /// session snapshots and the takes of busses the audio thread is done with.
    pub(crate) fn collect_garbage(&mut self) {
        while let Ok(g) = self.garbage.try_recv() {
            for p in g {
                log::debug!("plugin instance released: {}", p.info().name);
                drop(p);
            }
        }
        self.old_values.retain(|v| Arc::strong_count(v) > 1);
        #[cfg(test)]
        if let Some(rx) = &self.old_sessions {
            rx.try_iter().for_each(drop);
        }
        // The control thread is the final strong owner. It does not release a slot
        // merely because the callback has marked completion while still holding it.
        self.taps.retain(|taps| Arc::strong_count(taps) != 1);
        self.publications.retain(|p| {
            if Arc::strong_count(p) != 1 {
                return true;
            }
            if let Ok(mut publication) = p.try_lock()
                && let Some(retired) = publication.retired_path.take()
            {
                self.spare_path = Some(retired);
            }
            false
        });
        self.inputs.retain(|r| Arc::strong_count(r) != 1);
        self.feeds.retain(|f| Arc::strong_count(f) != 1);
    }

    pub(crate) fn send_input(&mut self, tx: &Sender<Cmd>, ring: Arc<record::InputRing>, direct: bool) {
        self.seal_publication();
        ring.prepare_block();
        if !self.inputs.iter().any(|r| Arc::ptr_eq(r, &ring)) {
            self.inputs.push(Arc::clone(&ring));
        }
        let _ = tx.send(Cmd::Input(ring, direct));
    }

    pub(crate) fn send_midi(&mut self, tx: &Sender<Cmd>, feed: Arc<midi::MidiFeed>) {
        self.seal_publication();
        if !self.feeds.iter().any(|f| Arc::ptr_eq(f, &feed)) {
            self.feeds.push(Arc::clone(&feed));
        }
        let _ = tx.send(Cmd::Midi(feed));
    }

    /// Give the audio thread the takes of busses that a record pass fills.
    pub(crate) fn give_busses(&mut self, tx: &Sender<Cmd>, taps: Arc<[record::BusTap]>) {
        self.seal_publication();
        self.taps.push(Arc::clone(&taps));
        let _ = tx.send(Cmd::Busses(taps));
    }

    #[cfg(test)]
    pub(crate) fn return_old_sessions(&mut self, tx: &Sender<Cmd>) {
        let (otx, orx) = sync_channel(OLD_SESSIONS);
        self.old_sessions = Some(orx);
        let _ = tx.send(Cmd::OldSessions(otx));
    }

    pub(crate) fn forget(&mut self, key: (TrackId, usize)) {
        if let Some(own) = self.own_of(key) {
            self.own_before.keep(own);
            self.own_before.drop_oldest();
        }
        self.shadow.remove(&key);
        self.impulses.remove(&key);
        self.made_for.remove(&key);
        self.states.remove(&key);
        self.refused.remove(&key);
        self.editor_errors.remove(&key);
        self.waiting.remove(&key);
        self.trouble.retain(|(slot, _)| *slot != key);
        self.touched.remove(&key);
        self.settled.remove(&key);
        self.untouched.retain(|(t, slot, _)| (*t, *slot) != key);
        self.heard.remove(&key);
        self.old_values.extend(self.values.remove(&key));
        self.captured.remove(&key);
        self.named.remove(&key);
        if let Some(mut e) = self.editors.remove(&key) {
            e.close();
        }
    }

    /// Tells each editor the name of its track: a new editor, and every editor of a renamed track.
    /// A plugin can keep the name in its state and mark that changed. A new editor's first name comes
    /// with loading, so that is no change ([`Side::add_editor`]); a rename is.
    pub(crate) fn name_tracks(&mut self, s: &Session) {
        if self.editors.is_empty() {
            return;
        }
        let names: HashMap<TrackId, &str> = s.tracks.iter().map(|t| (t.id, t.name.as_str())).collect();
        for (key, e) in &mut self.editors {
            let Some(&name) = names.get(&key.0) else { continue };
            if self.named.get(key).is_none_or(|n| n != name) {
                e.set_track_name(name);
                if self.named.insert(*key, name.to_string()).is_none() {
                    let _ = e.state_changed();
                }
            }
        }
    }
}

/// How often a plugin whose window was closed is asked for its state when it doesn't give it.
const SETTLED_READS: u8 = 5;

/// Notes what the plugin at `key` holds, before it is touched for the first time, when a freeze holds its sound.
fn note_untouched(
    key: (TrackId, usize),
    frozen: &HashSet<TrackId>,
    touched: &HashSet<(TrackId, usize)>,
    refused: &HashMap<(TrackId, usize), Refused>,
    states: &mut BTreeMap<(TrackId, usize), Box<dyn PluginStateReader>>,
    untouched: &mut PluginStates,
) {
    if frozen.contains(&key.0)
        && !touched.contains(&key)
        && !refused.contains_key(&key)
        && let Some(state) = states.get_mut(&key).and_then(|r| r.save_state())
        && untouched.last().is_none_or(|(t, slot, was)| (*t, *slot) != key || *was != state)
    {
        untouched.push((key.0, key.1, state));
    }
}

/// `false` when no block was rendered since the last take (`out` keeps its readings).
pub(crate) fn take_meter_snapshot(source: &mut MeterSnapshot, out: &mut MeterSnapshot) -> bool {
    if !source.fresh {
        // No block since the last take: keep the readings, but not those of deleted tracks.
        out.tracks.retain(|id, _| source.tracks.contains_key(id));
        return false;
    }
    copy_meter_snapshot(source, out);
    source.reset_levels();
    true
}

pub(crate) fn copy_meter_snapshot(source: &MeterSnapshot, out: &mut MeterSnapshot) {
    out.tracks.retain(|id, _| source.tracks.contains_key(id));
    for (id, meter) in &source.tracks {
        out.tracks.entry(*id).or_default().copy_from(meter);
    }
    out.main.copy_from(&source.main);
    out.listen = source.listen;
    out.loudness = source.shown_loudness();
}

/// Reads a plugin's state, and into `captured` the stored values it holds: those the plugin had
/// played with before and still has after, as it may be given others meanwhile.
fn read_state(
    r: &mut dyn PluginStateReader,
    values: Option<&Arc<soundcraft_mix::LiveValues>>,
    captured: &mut Vec<(&'static str, f32)>,
    base: bool,
) -> Option<Vec<u8>> {
    let played = || values.map(|v| v.played()).unwrap_or_default();
    *captured = played();
    let data = if base { r.save_base_state() } else { r.save_state() };
    let after: HashMap<_, _> = played().into_iter().collect();
    captured.retain(|(id, v)| after.get(id) == Some(v));
    data
}

impl Side {
    pub(crate) fn capture_states(&mut self) -> PluginStates {
        self.capture_states_checked().0
    }

    /// The slots whose instance can be asked for its state.
    pub(crate) fn state_slots(&self) -> Vec<(TrackId, usize)> {
        self.states.keys().filter(|k| !matches!(self.refused.get(*k), Some(Refused::Unopened(_)))).copied().collect()
    }

    /// Every live instance's state, and the slots whose instance failed to give one. A plain read of each live
    /// instance: where the mixer holds a parameter under a lane the insert doesn't store, the state has the lane's value.
    pub(crate) fn capture_states_checked(&mut self) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.read_states(|_| true, false)
    }

    /// As [`Self::capture_states_checked`], where each state has the value its parameter returns to under such a lane
    /// (see [`BaseReader`]): it can take long for each such instance, so the app's saves don't use it.
    pub(crate) fn capture_base_states_checked(&mut self) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.read_states(|_| true, true)
    }

    /// As [`Self::capture_states_checked`], of the instances in `slots`.
    pub(crate) fn capture_states_of_checked(&mut self, slots: &[(TrackId, usize)]) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.read_states(|k| slots.contains(k), false)
    }

    fn read_states(&mut self, wanted: impl Fn(&(TrackId, usize)) -> bool, base: bool) -> (PluginStates, Vec<(TrackId, usize)>) {
        let (mut read, mut failed) = (Vec::new(), Vec::new());
        for (&key, r) in self.states.iter_mut().filter(|(k, _)| !matches!(self.refused.get(*k), Some(Refused::Unopened(_))) && wanted(k)) {
            match read_state(r.as_mut(), self.values.get(&key), self.captured.entry(key).or_default(), base) {
                Some(data) => read.push((key.0, key.1, data)),
                None => failed.push(key),
            }
        }
        self.leave_out_refused(&mut read);
        (read, failed)
    }

    pub(crate) fn close_editor(&mut self, key: (TrackId, usize)) {
        let Some(e) = self.editors.get_mut(&key) else { return };
        if e.is_open()
            && let Some(refused @ Refused::Opened { .. }) = self.refused.get_mut(&key)
            && let Some(reader) = self.states.get_mut(&key)
            && let Some(before) = reader.save_state()
        {
            e.close();
            let plugin = self.shadow.get(&key).map_or("", |(id, _, _)| id.as_str());
            refused.note_close(plugin, &before, reader.as_mut());
        } else {
            e.close();
        }
    }

    fn unchanged_since_open(&self, key: (TrackId, usize), live: &[u8]) -> bool {
        let Some(refused) = self.refused.get(&key) else { return false };
        let plugin = self.shadow.get(&key).map_or("", |(id, _, _)| id.as_str());
        refused.unchanged_since_open(plugin, live)
    }

    /// Leave the stored settings in place until the first save with different settings.
    fn leave_out_refused(&mut self, read: &mut PluginStates) {
        read.retain(|(t, slot, state)| {
            let key = (*t, *slot);
            if self.unchanged_since_open(key, state) {
                return false;
            }
            self.refused.remove(&key);
            true
        });
    }

    /// Lets the open editor windows run their timers and paint, in turn: once [`WINDOWS_FOR`] is used
    /// up, the rest waits for the next call, which goes on after the window served last. SoundCraft
    /// answers nothing meanwhile, so many or slow windows must not all run in one UI frame.
    pub(crate) fn service_windows(&mut self) {
        let mut open: Vec<_> = self.editors.iter().filter(|(_, e)| e.is_open()).map(|(&key, _)| key).collect();
        open.sort_unstable();
        let next = self.served.map_or(0, |last| open.partition_point(|key| *key <= last));
        open.rotate_left(next);
        let started = web_time::Instant::now();
        for key in open {
            if let Some(e) = self.editors.get_mut(&key) {
                e.service_window();
            }
            self.served = Some(key);
            if started.elapsed() >= WINDOWS_FOR {
                break;
            }
        }
    }

    /// Gives every open editor window its turn, however long that takes: what a plugin reports only
    /// from its window's timer can't wait for a next call when its instance is about to go away.
    pub(crate) fn service_every_window(&mut self) {
        for e in self.editors.values_mut().filter(|e| e.is_open()) {
            e.service_window();
        }
    }

    /// Services the editors; returns the parameter edits made in them since the last call. A plugin
    /// also reports values nobody turned, as when it loads or builds its window, and taken as edits
    /// those would replace the ones the session holds. So a report counts only from a window that has
    /// been open for a moment (or closed since the last one), or just after a value was set from
    /// here, which can move other parameters of the same plugin.
    pub(crate) fn editor_edits(&mut self) -> Vec<super::EditorEdit> {
        let mut out = Vec::new();
        for (&key, e) in &mut self.editors {
            let heard = self.heard.entry(key).or_default();
            // The user closed the window, or its close was deferred. The view is still attached until idle.
            let before = if heard.was_open && matches!(self.refused.get(&key), Some(Refused::Opened { .. })) && !e.is_open() {
                self.states.get_mut(&key).and_then(|r| r.save_state())
            } else {
                None
            };
            let settled = heard.opened.is_none_or(|at| at.elapsed() >= OPENING);
            if settled && !heard.was_settled && e.is_open() {
                // Among many slow windows it may not have had its turn yet (see `service_windows`). What the plugin
                // does as its window opens belongs to this look: later it would pass for the user's edit.
                e.service_window();
            }
            // Before the reports are read: those of every block counted here are among them.
            let blocks = e.blocks_run();
            let mut edits = e.idle();
            let read_nothing = edits.is_empty();
            let now = std::time::Instant::now();
            // Not `playing`: a monitored input or a MIDI keyboard runs blocks while stopped.
            if heard.start_ends.is_none() && blocks > 0 {
                heard.start_ends = Some(now + AFTER_START);
            }
            let started = heard.start_ends.is_some_and(|at| at <= now);
            if started {
                heard.start = None;
            }
            heard.drop_start_values(&mut edits);
            let is_open = e.is_open();
            let note_open = is_open && settled && std::mem::take(&mut heard.first_open);
            if is_open && settled {
                // On the first look after `OPENING`: a block can run before the next one.
                heard.note_start(e.as_ref());
            }
            // A slow first frame of the window can end after `OPENING`: what is read then came during it.
            let settled = std::mem::replace(&mut heard.was_settled, settled) && settled;
            let set_unread = heard.set_unread;
            let set_here = set_unread.is_some() || heard.set.is_some_and(|at| at.elapsed() < AFTER_SET);
            // A plugin that hands its edits over with a block has nothing to read until one runs. Its
            // first report may be the values it loaded with: that one is waited for only when those
            // are known, or behind it.
            let past_start = started || heard.reported || heard.start.as_ref().is_some_and(|s| !s.is_empty());
            let waits = set_unread.filter(|_| past_start && e.edits_come_with_a_block());
            if waits.is_some_and(|at| at != blocks) {
                // Its blocks run now: what moved with the value comes in the next moment.
                heard.set = Some(std::time::Instant::now());
            }
            heard.set_unread = waits.filter(|&at| at == blocks && read_nothing);
            heard.reported |= !read_nothing;
            let unread = heard.closed_unread;
            let from_window = ((is_open || heard.was_open) && settled) || unread.is_some();
            // Kept while the window is open again: the report may still be due from before it closed.
            // Once a block has run, what it handed over is read: the next report is the plugin's own.
            let due = from_window && (unread.is_some() || !is_open) && read_nothing && e.edits_come_with_a_block();
            heard.closed_unread = due.then(|| unread.unwrap_or(blocks)).filter(|&at| at == blocks);
            if from_window || set_here {
                // Values the plugin reports while its window opens don't get here: they are not the user's work.
                if let Some(refused) = self.refused.get_mut(&key) {
                    refused.note_edits(&edits);
                }
                out.extend(edits.into_iter().map(|(id, v)| (key.0, key.1, id, v)));
            }
            // Count any last edits from idle before comparing the state from just before it.
            if let Some(before) = before
                && let Some(refused) = self.refused.get_mut(&key)
                && let Some(reader) = self.states.get_mut(&key)
            {
                let plugin = self.shadow.get(&key).map_or("", |(id, _, _)| id.as_str());
                refused.note_close(plugin, &before, reader.as_mut());
            }
            if heard.closed_unread.is_none()
                && let Some(Refused::Opened { before_close, .. }) = self.refused.get_mut(&key)
            {
                // Only a report still due from this close can make the earlier state relevant.
                *before_close = None;
            }
            if note_open
                && let Some(Refused::Opened { state, edited: false, .. }) = self.refused.get_mut(&key)
                && let Some(live) = self.states.get_mut(&key).and_then(|r| r.save_state())
            {
                *state = live;
            }
            heard.was_open = is_open;
        }
        out
    }

    pub(crate) fn captured_values(&self, key: (TrackId, usize)) -> Vec<(&'static str, f32)> {
        self.captured.get(&key).cloned().unwrap_or_default()
    }

    pub(crate) fn changed_states(&mut self) -> Vec<(TrackId, usize)> {
        self.editors.iter_mut().filter_map(|(k, e)| e.state_changed().then_some(*k)).collect()
    }

    pub(crate) fn capture_states_of(&mut self, slots: &[(TrackId, usize)]) -> PluginStates {
        let read = self.capture_states_of_checked(slots).0;
        for (t, slot, _) in &read {
            if let Some(left) = self.settled.get_mut(&(*t, *slot)) {
                *left = 0;
            }
        }
        read
    }

    /// A plugin that marks its state changed while it loads or restores it hasn't changed.
    pub(crate) fn add_editor(&mut self, key: (TrackId, usize), mut e: Box<dyn PluginEditor>) {
        let _ = e.state_changed();
        self.editor_errors.remove(&key);
        self.heard.remove(&key);
        self.named.remove(&key);
        self.editors.insert(key, e);
    }

    /// The open editor's picture, only from an instance of `plugin`: a slot replaced since its instance was made
    /// still holds the old plugin's editor until the next session update, and its picture isn't the new one's.
    pub(crate) fn capture(&mut self, key: (TrackId, usize), plugin: &str) -> Result<soundcraft_dsp::EditorImage, String> {
        // A built-in plugin has no window of its own: refused before anything is read, whatever editor the slot still
        // holds from the plugin it replaced. Only a hosted one gets an instance (and may still be loading).
        if !soundcraft_mix::is_third_party(plugin) {
            return Err("this plugin has no window of its own".into());
        }
        if self.shadow.get(&key).is_none_or(|(id, _, _)| id != plugin) {
            return Err("the plugin in that slot is still loading; open its window once it has loaded".into());
        }
        let e = self.editors.get_mut(&key).ok_or_else(|| "this plugin has no window of its own (or it is not loaded)".to_string())?;
        if !e.is_open() {
            return Err("open the plugin's window first".into());
        }
        e.capture()
    }

    /// Shows a value set elsewhere in the open editor at `key`. False when there is none, or it
    /// can't show a value from the host (`PluginEditor::shows_host_values`).
    pub(crate) fn editor_set_param(&mut self, key: (TrackId, usize), id: &str, value: f32) -> bool {
        let shows = self.editor_show_param(key, id, value);
        self.value_set(key);
        shows
    }

    /// As [`Self::editor_set_param`], for a value that goes back to an earlier one: what the plugin
    /// reports then is no edit.
    pub(crate) fn editor_show_param(&mut self, key: (TrackId, usize), id: &str, value: f32) -> bool {
        let Some(e) = self.editors.get_mut(&key) else { return false };
        e.set_param(id, value);
        e.shows_host_values()
    }

    /// A value of the plugin at `key` was set from here: what it reports in the next moment moved with it.
    pub(crate) fn value_set(&mut self, key: (TrackId, usize)) {
        if let Some(e) = self.editors.get(&key) {
            let heard = self.heard.entry(key).or_default();
            heard.note_start(e.as_ref());
            // A change made here can reach the state before its report arrives.
            heard.first_open = false;
            (heard.set, heard.set_unread) = (Some(std::time::Instant::now()), Some(e.blocks_run()));
        }
    }

    pub(crate) fn open_editor(&mut self, key: (TrackId, usize)) -> Result<(), String> {
        let asks = self.asks(key);
        let e = self.editors.get_mut(&key).ok_or_else(|| "this plugin has no editor (or it is not loaded)".to_string())?;
        let was_open = e.is_open();
        // Opening it to have a look must not count as a change.
        if asks {
            note_untouched(key, &self.frozen, &self.touched, &self.refused, &mut self.states, &mut self.untouched);
        }
        if let Err(reason) = e.open() {
            // An editor that didn't come forward had still opened: once it closes, this isn't why.
            if !was_open {
                self.editor_errors.insert(key, reason.clone());
            }
            return Err(reason);
        }
        self.editor_errors.remove(&key);
        // Some plugins write their settings differently from then on. Nobody can have changed anything
        // in the window yet. Closing it is no such moment: a preset picked there may still be loading.
        if asks {
            note_untouched(key, &self.frozen, &self.touched, &self.refused, &mut self.states, &mut self.untouched);
        }
        self.touched.insert(key);
        self.settled.remove(&key);
        // Not every plugin says when its state changes, so a later state is compared with this one.
        let mut first_open = false;
        if let Some(Refused::Unopened(ids)) = self.refused.get(&key) {
            if asks && let Some(state) = self.states.get_mut(&key).and_then(|r| r.save_state()) {
                let params = ids.iter().filter_map(|&id| Some((id, e.param(id)?))).collect();
                self.refused.insert(key, Refused::Opened { state, params, edited: false, before_close: None });
                first_open = true;
            } else {
                // Without it, what the user does can't be told from the plugin's defaults: saves read it from now on.
                self.refused.remove(&key);
            }
        }
        if !was_open {
            let heard = self.heard.entry(key).or_default();
            // An edit made before the window closed can still be on its way while no blocks run. Playing, it has come,
            // and what is reported now is the window's own.
            if self.playing {
                heard.closed_unread = None;
            }
            heard.first_open = first_open;
            (heard.opened, heard.was_settled) = (Some(std::time::Instant::now()), false);
        }
        Ok(())
    }

    /// The plugins that didn't start as the session has them, each told once. One that is inactive in `s`, or on an
    /// inactive track or one that plays its render, wouldn't play anyway: it waits here until it would.
    pub(crate) fn take_trouble(&mut self, s: &Session) -> Vec<((TrackId, usize), super::PluginTrouble)> {
        let (told, waiting) = std::mem::take(&mut self.trouble).into_iter().partition(|((track, slot), _)| is_active(s, *track, *slot));
        self.trouble = waiting;
        told
    }

    /// Forgets the slots (and closes the editors) whose plugin `s` removed or replaced by another,
    /// without creating anything: for a player whose output is gone, so its editor handles stay
    /// current. A width change keeps the slot: the instance is still that plugin, and its state
    /// reader still holds edits the session may not have yet.
    pub(crate) fn forget_removed(&mut self, s: &Session) {
        self.close_inactive_editors(s);
        self.forget_stale(&soundcraft_mix::instance_specs(s), false);
    }

    /// Editors can be opened directly, without a SoundCraft plugin window. Closes their UI on
    /// inactive tracks while retaining the live instance and its stored state.
    fn close_inactive_editors(&mut self, s: &Session) {
        for (&(track, _), editor) in &mut self.editors {
            if editor.is_open() && s.track(track).is_some_and(|t| t.inactive) {
                editor.close();
            }
        }
    }

    /// Forgets every slot whose plugin is no longer the one in `specs` (also when only its channel
    /// count changed, with `by_width`: it is recreated for the new width).
    fn forget_stale(&mut self, specs: &[soundcraft_mix::InstanceSpec], by_width: bool) {
        let stale: Vec<(TrackId, usize)> = self
            .shadow
            .iter()
            .filter(|(k, (id, ch, _))| !specs.iter().any(|x| (x.track, x.slot) == **k && x.id == *id && (!by_width || x.ch == *ch)))
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            self.forget(k);
        }
    }

    /// See [`Side::untouched`]. Each is given once.
    pub(crate) fn take_untouched(&mut self) -> PluginStates {
        std::mem::take(&mut self.untouched)
    }

    /// The session has taken what every plugin but the `unread` ones holds, to render `tracks`: an
    /// editor that is closed changes them no more. The plugins of every other track may still change:
    /// another freeze can hold their sound, or come back with Undo.
    pub(crate) fn forget_touched(&mut self, tracks: &[TrackId], unread: &[(TrackId, usize)]) {
        self.note_adopted();
        let mut touched = std::mem::take(&mut self.touched);
        touched.retain(|k| !tracks.contains(&k.0) || unread.contains(k) || self.hears_input(k.0) || self.editors.get(k).is_some_and(|e| e.is_open()));
        self.touched = touched;
    }

    /// Whether the audio thread can still play a MIDI input through this track.
    fn hears_input(&self, track: TrackId) -> bool {
        self.plays_input.contains(&track) || self.leaving_input.contains(&track)
    }

    /// Once the audio thread has every session it was sent, no track is left that only the one before played an input.
    fn note_adopted(&mut self) {
        if !self.leaving_input.is_empty() && self.publications.iter().all(|p| p.try_lock().is_ok_and(|p| p.session.is_none())) {
            self.leaving_input.clear();
        }
    }

    /// The touched plugins a freeze holds the sound of that nobody can change any more: the editor
    /// was closed, or the track no longer plays its MIDI input, also on the audio thread. Not every plugin says that its
    /// state changed, so theirs is read then. Each is given until it was read, a few times at most.
    pub(crate) fn take_settled(&mut self) -> Vec<(TrackId, usize)> {
        self.note_adopted();
        let can_change = |k: &(TrackId, usize)| self.hears_input(k.0) || self.editors.get(k).is_some_and(|e| e.is_open());
        let left = |k: &(TrackId, usize)| self.settled.get(k).copied().unwrap_or(SETTLED_READS);
        let due: Vec<_> = self.touched.iter().filter(|k| self.frozen.contains(&k.0) && left(k) > 0 && !can_change(k)).copied().collect();
        for k in &due {
            let left = self.settled.entry(*k).or_insert(SETTLED_READS);
            *left = left.saturating_sub(1);
        }
        due
    }

    /// Whether the plugin at `key` may be asked for its state.
    fn asks(&self, key: (TrackId, usize)) -> bool {
        !self.shadow.get(&key).is_some_and(|(id, ..)| self.left_alone.contains(id))
    }

    /// The plugins of the tracks that play a MIDI input can be changed from it.
    fn touch_from_input(&mut self) {
        self.settled.retain(|k, _| !self.plays_input.contains(&k.0));
        let heard: Vec<_> = self.states.keys().filter(|k| self.plays_input.contains(&k.0) && !self.touched.contains(k)).copied().collect();
        for key in heard {
            if self.asks(key) {
                note_untouched(key, &self.frozen, &self.touched, &self.refused, &mut self.states, &mut self.untouched);
            }
            self.touched.insert(key);
        }
    }

    /// The slots the last `prepare` could not make a new instance of the plugin they run for.
    #[cfg(test)]
    pub(crate) fn take_failed(&mut self) -> Vec<(TrackId, usize)> {
        std::mem::take(&mut self.failed)
    }

    /// The state generation the live instance of `key` was made for, if it has one.
    pub(crate) fn generation(&self, key: (TrackId, usize)) -> Option<u64> {
        self.shadow.get(&key).filter(|(_, _, made)| *made).map(|_| self.made_for.get(&key).copied().unwrap_or(0))
    }

    /// Whether `key`'s instance is the one `prepare` keeps for a session that needs `spec` there
    /// (plugin, channel count and state generation), or, with no `spec`, none: a slot the player
    /// knows nothing of.
    pub(crate) fn holds(&self, key: (TrackId, usize), spec: Option<(&str, usize, u64)>) -> bool {
        match (self.shadow.get(&key), spec) {
            (None, None) => true,
            (Some((id, ch, _)), Some((want_id, want_ch, generation))) => {
                id == want_id && *ch == want_ch && self.made_for.get(&key).copied().unwrap_or(0) == generation
            }
            _ => false,
        }
    }

    /// Commands must never observe a later edit coalesced ahead of them. Do
    /// not reclaim here: a slow destructor must not delay sending transport or
    /// record-end. The existing idle and publication paths collect resources.
    pub(crate) fn seal_publication(&mut self) {
        self.coalescible = None;
    }

    /// Sends `session` to the audio thread, then tells the editors their tracks' names. In that order,
    /// so a plugin that is slow to take its name doesn't hold the session up.
    pub(crate) fn publish_session(
        &mut self,
        tx: &Sender<Cmd>,
        session: Arc<Session>,
        gens: &StateGenerations,
        auditions: Option<Auditions>,
        read: ReadState<'_>,
    ) -> bool {
        let sent = self.send_session(tx, Arc::clone(&session), gens, auditions, read);
        if sent {
            self.name_tracks(&session);
        }
        sent
    }

    fn send_session(
        &mut self,
        tx: &Sender<Cmd>,
        session: Arc<Session>,
        gens: &StateGenerations,
        auditions: Option<Auditions>,
        read: ReadState<'_>,
    ) -> bool {
        self.collect_garbage();
        let mut plan = self.plan(&session, gens, read);
        // Before the audio thread can have the session: from then on a MIDI input it arms changes the
        // plugins, and what they held until now is read here. Freezing and arming are plain edits too.
        self.note_frozen(plan.frozen.clone(), plan.plays_input.clone());
        let tracks = session.tracks.iter().map(|t| t.id).collect();
        let gone: Vec<_> = self.tracks.difference(&tracks).copied().collect();
        // A same-shape edit keeps either the live plan or the plan already in the
        // coalescing slot. Build replacements before locking that slot.
        let key = PreparedPathPdc::session_key(&session);
        let mut path = (self.path_key != Some(key)).then(|| PathChange(PreparedPathPdc::prepare_reusing(&session, BLOCK, self.spare_path.take())));
        let new_plan = path.is_some();
        // Scan before locking a coalescible slot. The index and its document move together,
        // including when the callback returns the previous snapshot for control-side disposal.
        // A stalled callback can leave arbitrarily many sealed edits queued. Bound
        // the extra indexes to the same window as prepared offers. Overflow edits
        // still publish their exact snapshot and use the ordinary send reader.
        let session = if self.publications.len() < soundcraft_mix::MAX_OFFERS {
            PreparedSendSession::owned(session)
        } else {
            PreparedSendSession::owned_with_budget(session, 0)
        };
        // Keep only the last edit in the most recent pending slot. A rate change, new hosted
        // instance, removed/replaced slot, or failure carries its own ordered envelope.
        let ahead = self.maker.parts(&session, plan.rate, BLOCK, &plan.instances, &plan.failed);
        #[cfg(test)]
        if let Some(hook) = &mut self.before_queue {
            hook();
        }
        let same_hosted = plan.handles.is_empty() && plan.keep.len() == self.shadow.len() && plan.rate == self.rate;
        if same_hosted
            && ahead.is_none()
            && let Some(slot) = self.coalescible.as_ref().and_then(Weak::upgrade)
            && let Ok(mut pending) = slot.try_lock()
            && pending.session.as_ref().is_some_and(|s| s.main_format() == session.main_format())
        {
            let old = pending.session.replace(session);
            let old_path = path.and_then(|change| pending.path.replace(change));
            pending.generation = self.revision;
            if auditions.is_some() {
                pending.auditions = auditions;
            }
            for id in gone {
                if !pending.gone.contains(&id) {
                    pending.gone.push(id);
                }
            }
            drop(pending);
            drop(old_path);
            drop(old);
            if new_plan {
                self.withdraw_waiting_plans();
            }
            self.path_key = Some(key);
            self.tracks = tracks;
            self.releases = plan.releases;
            return true;
        }
        if same_hosted && self.replace_waiting(&session, &tracks, &mut path, auditions) {
            if new_plan {
                self.withdraw_waiting_plans();
            }
            self.path_key = Some(key);
            self.tracks = tracks;
            self.releases = plan.releases;
            return true;
        }
        // If the previous slot had already been consumed, it cannot be replaced.
        let (parts, mut maker) = ahead.unzip();
        Self::fit_room(self.publications.len(), maker.as_mut());
        if self.publications.is_empty() {
            self.may_retire = 0;
        }
        self.may_retire = self.may_retire.max(self.maker.plugins()).saturating_add(plan.instances.len());
        let replaceable = plan.handles.is_empty() && plan.rate == self.rate;
        let format = session.main_format();
        let ahead = Ahead {
            path,
            output: (self.sent_format != Some(format)).then(|| new_output(main_channels(&session), self.hardware)),
            parts,
            mix: ((plan.rate - self.rate).abs() > 0.5).then(|| {
                let mut mix = new_engine(plan.rate);
                mix.fit_main(&session);
                mix
            }),
            meters: new_meters(&session, &self.tracks, maker.as_ref().unwrap_or(&self.maker)),
            slots: self.may_retire,
        };
        let slot =
            Publication::new(session, self.revision, std::mem::take(&mut plan.instances), std::mem::take(&mut plan.failed), gone, auditions, ahead);
        let slot = Arc::new(Mutex::new(slot));
        // On macOS a lock takes its memory when it is first taken: here, not on the audio thread.
        drop(slot.lock());
        if tx.send(Cmd::Publish(Arc::clone(&slot))).is_err() {
            drop(plan);
            drop(slot);
            return false;
        }
        self.install_shadow(plan);
        let maker = maker.unwrap_or_else(|| self.maker.clone());
        let before = (std::mem::replace(&mut self.maker, maker), std::mem::replace(&mut self.tracks, tracks));
        self.before = replaceable.then_some(before);
        self.path_key = Some(key);
        self.sent_format = Some(format);
        self.coalescible = Some(Arc::downgrade(&slot));
        self.publications.push(slot);
        if new_plan {
            self.withdraw_waiting_plans();
        }
        true
    }

    /// Takes the plan out of every publication before the newest that the callback has not used yet:
    /// those plans would only wait for memory, as each one holds up to the per-plan sample budget.
    /// Call it only once the new plan is in the newest publication, sent or already waiting. The
    /// callback empties the queue before it renders, so it goes on to that plan before the next
    /// block. Newest first: where it stops at a slot locked here, the publication it took just
    /// before still has its plan, unless an earlier call took it. Only a callback that far behind
    /// renders a session without its plan: with the engine's plan, or the strips' own delays when
    /// that one is not for the session. A publication the callback holds just now keeps its plan;
    /// the callback replaces it when it takes the next. The plans are dropped after the slots are
    /// free again, so the callback never waits for it.
    fn withdraw_waiting_plans(&mut self) {
        let mut withdrawn = Vec::new();
        for slot in self.publications.iter().rev().skip(1) {
            if let Some(mut publication) = lock_if_free(slot)
                && let Some(PathChange(Some(plan))) = publication.path.take()
            {
                withdrawn.push(plan);
            }
        }
        drop(withdrawn);
    }

    /// The engine may have as many offers waiting as it keeps, and refuse the next one with its larger tables.
    /// `before` is how many publications go before the one the maker is for.
    fn fit_room(before: usize, maker: Option<&mut PartsMaker>) {
        if before >= soundcraft_mix::MAX_OFFERS
            && let Some(maker) = maker
        {
            maker.forget_room();
        }
    }

    /// Puts `session`, which brings no hosted plugin, in the place of the waiting publication. False when there is none
    /// it can replace. The parts are made before the slot is taken, so the callback never waits for them.
    fn replace_waiting(
        &mut self,
        session: &PreparedSendSession,
        tracks: &HashSet<TrackId>,
        path: &mut Option<PathChange>,
        auditions: Option<Auditions>,
    ) -> bool {
        let Some(slot) = self.coalescible.as_ref().and_then(Weak::upgrade) else { return false };
        let Some((maker, had)) = &self.before else { return false };
        let same = |p: &Publication| p.session.as_ref().is_some_and(|s| s.main_format() == session.main_format());
        if !lock_if_free(&slot).is_some_and(|p| same(&p)) {
            return false;
        }
        let (parts, mut made) = maker.parts(session, self.rate, BLOCK, &[], &[]).unzip();
        Self::fit_room(self.publications.len().saturating_sub(1), made.as_mut());
        let made = made.unwrap_or_else(|| maker.clone());
        let gone = had.difference(tracks).copied().collect();
        let may_retire = self.may_retire.max(self.maker.plugins());
        let ahead = Ahead { path: None, output: None, parts, mix: None, meters: new_meters(session, had, &made), slots: may_retire };
        let mut next = Publication::new(session.clone(), self.revision, Vec::new(), Vec::new(), gone, auditions, ahead);
        // What it replaces is dropped here, once the slot is free again.
        let Some(mut pending) = lock_if_free(&slot).filter(|p| same(p)) else { return false };
        next.auditions = next.auditions.or_else(|| pending.auditions.take());
        // Without a new plan, the one that waits is still the one the engine needs.
        next.path = path.take().or_else(|| pending.path.take());
        next.output = pending.output.take();
        std::mem::swap(&mut *pending, &mut next);
        drop(pending);
        self.may_retire = may_retire;
        self.maker = made;
        true
    }

    #[cfg(test)]
    pub(crate) fn last_publication(&self) -> Option<Arc<PublicationSlot>> {
        self.publications.last().cloned()
    }

    /// Return the count of whole engines and individual plugins held in consumed publications.
    #[cfg(test)]
    pub(crate) fn retained_resources(&self) -> (usize, usize) {
        self.publications.iter().filter_map(|s| s.try_lock().ok()).fold((0, 0), |(engines, plugins), p| {
            (engines + usize::from(p.old_mix.is_some()), plugins + p.retired.len() + p.synced_retired.len() + p.left_retired.len())
        })
    }

    /// What the new plugins of `s` held when they were planned, before anything is sent.
    #[cfg(test)]
    pub(crate) fn held_when_planned(&mut self, s: &Session) -> Vec<Option<Vec<u8>>> {
        self.plan(s, &StateGenerations::new(), &mut |_, read| read()).handles.into_iter().map(|h| h.held).collect()
    }

    /// The tests exercise the same plan and install path without a running audio peer.
    #[cfg(test)]
    pub(crate) fn prepare(&mut self, s: &Session, gens: &StateGenerations) -> Vec<PreparedInstance> {
        self.collect_garbage();
        let mut plan = self.plan(s, gens, &mut |_, read| read());
        let instances = std::mem::take(&mut plan.instances);
        self.failed = std::mem::take(&mut plan.failed);
        self.install_shadow(plan);
        instances
    }

    /// `specs`, where a plugin to be made again only because its track has another width goes on from
    /// its settings of now, which the stored state can be behind. Also the stored states those
    /// replace (`None` for a slot with none), for a plugin that refuses the settings of now, and the
    /// stored values that are in the settings of now.
    fn with_live_settings(
        &mut self,
        mut specs: Vec<soundcraft_mix::InstanceSpec>,
        gens: &StateGenerations,
        read: ReadState<'_>,
    ) -> (Vec<soundcraft_mix::InstanceSpec>, HashMap<(TrackId, usize), Replaced>) {
        let mut stored = HashMap::new();
        for spec in &mut specs {
            let key = (spec.track, spec.slot);
            let mut has = Vec::new();
            let rewidened = self.shadow.get(&key).is_some_and(|(id, ch, _)| *id == spec.id && *ch != spec.ch)
                && self.made_for.get(&key).copied().unwrap_or(0) == gens.get(&key).copied().unwrap_or(0);
            if rewidened
                && !matches!(self.refused.get(&key), Some(Refused::Unopened(_)))
                && let Some(live) = self.states.get_mut(&key)
                && let Some(state) = read(key, &mut || read_state(live.as_mut(), self.values.get(&key), &mut has, false))
                && !self.unchanged_since_open(key, &state)
            {
                stored.insert(key, Replaced { state: spec.state.replace(state), has });
            }
        }
        (specs, stored)
    }

    fn plan(&mut self, s: &Session, gens: &StateGenerations, read: ReadState<'_>) -> PreparedSlots {
        self.close_inactive_editors(s);
        let rate = s.sample_rate.as_f64() as f32;
        let same_rate = (rate - self.rate).abs() <= 0.5;
        // A plugin that was kept switched off may load now: what couldn't be made is tried again.
        let releases = soundcraft_dsp::plugin_activity::releases();
        let retry = releases != self.releases;
        let frozen = s.tracks.iter().filter(|t| t.frozen).flat_map(|t| std::iter::once(t.id).chain(soundcraft_mix::freeze_feeds(s, t.id))).collect();
        let midi = |t: &&soundcraft_model::Track| matches!(t.kind, TrackKind::Instrument | TrackKind::Midi);
        let plays_input = s.tracks.iter().filter(midi).filter(|t| soundcraft_mix::midi_thru(s, t)).map(|t| t.id).collect();
        let mut plan = PreparedSlots {
            rate,
            releases,
            keep: HashSet::new(),
            handles: Vec::new(),
            instances: Vec::new(),
            failed: Vec::new(),
            frozen,
            plays_input,
        };
        let specs = soundcraft_mix::instance_specs(s);
        // A rate change makes every instance anew, so there is nothing live to read settings from.
        let (specs, stored) = if same_rate { self.with_live_settings(specs, gens, read) } else { (specs, HashMap::new()) };
        let replaced = std::mem::take(&mut self.replaced);
        let mut made_one = false;
        for spec in specs {
            let key = (spec.track, spec.slot);
            let generation = gens.get(&key).copied().unwrap_or(0);
            let impulse = spec.impulse.and_then(|id| s.pool.get(id));
            let same_impulse = match (self.impulses.get(&key), impulse) {
                (Some(had), Some(now)) => std::ptr::eq(had.as_ptr(), Arc::as_ptr(now)),
                (None, None) => true,
                _ => false,
            };
            let same_slot = self.shadow.get(&key).is_some_and(|(id, ch, _)| *id == spec.id && *ch == spec.ch);
            let try_again = retry && self.shadow.get(&key).is_some_and(|(_, _, made)| !made);
            let same_made = self.made_for.get(&key).copied().unwrap_or(0) == generation && !self.waiting.contains(&key);
            if same_rate && same_slot && !try_again && same_made && same_impulse {
                plan.keep.insert(key);
                continue;
            }
            // On a rate change the whole old engine goes in the same envelope.
            let was_live = same_rate && same_slot && self.shadow.get(&key).is_some_and(|(_, _, made)| *made);
            let (_, tries_ended) = soundcraft_mix::plugin_tries();
            let hosted = soundcraft_mix::is_third_party(&spec.id);
            let used_up = hosted && self.by_turns && soundcraft_dsp::load_turn::used_up();
            // Only what already waited, or what another document brings. A plugin just put or moved in a slot is made at
            // once, and so is one that takes over from a live instance: it would be silent meanwhile.
            let waited = self.waiting.contains(&key) && self.shadow.get(&key).is_some_and(|(id, ..)| *id == spec.id);
            let later = used_up && (waited || (replaced && made_one));
            let mut made = if later { None } else { soundcraft_mix::create_spec_instance(&spec, s, rate, BLOCK) };
            if hosted && made.is_some() {
                soundcraft_dsp::load_turn::take(&spec.id);
                made_one = true;
            }
            let from_now = stored.get(&key);
            if let (Some(m), Some(was)) = (&mut made, from_now)
                && !m.refused_state
            {
                m.has(&was.has);
            }
            if made.as_ref().is_some_and(|m| m.refused_state)
                && let Some(was) = from_now
            {
                // The plugin refused its settings of now: it starts from what the session holds, that
                // state or, with none, its defaults.
                let again = soundcraft_mix::InstanceSpec { state: was.state.clone(), ..spec.clone() };
                made = soundcraft_mix::create_spec_instance(&again, s, rate, BLOCK).or(made);
            }
            if hosted && let Some(m) = &mut made {
                let (id, was) = (spec.id.as_str(), generation);
                let here = self.shadow.get(&key).filter(|(had, ..)| had == id && self.made_for.get(&key).copied().unwrap_or(0) == was);
                let before = match here {
                    Some(_) => self.values.get(&key),
                    None => self.own_before.of.get(&(key.0, key.1, was)).filter(|(had, _)| had == id).map(|(_, v)| v),
                };
                let owed = self.own_before.owed.iter().filter(|(t, k, g, _)| (*t, *k, *g) == (key.0, key.1, was)).map(|(.., id)| *id);
                m.keep_own(s, spec.track, spec.slot, before.map(Arc::as_ref), owed);
            }
            // Its try may have ended just after there was no instance yet: then it is made the next time, too.
            let waiting =
                made.is_none() && hosted && (later || soundcraft_mix::plugin_trying(&spec.id) || soundcraft_mix::plugin_tries().1 != tries_ended);
            let mut slot = PreparedSlot {
                key,
                id: spec.id.clone(),
                ch: spec.ch,
                generation,
                held: None,
                impulse: impulse.map(Arc::downgrade),
                editor: None,
                state: None,
                values: None,
                refused: None,
                active: made.is_some(),
                waiting,
                trouble: match &made {
                    Some(new) if new.plugin.is_ready() => new.refused_state.then_some(super::PluginTrouble::SettingsRefused),
                    _ if waiting => None,
                    _ => Some(super::PluginTrouble::NotLoaded),
                },
            };
            if made.is_none() && was_live {
                plan.failed.push(key);
            }
            log::debug!("plugin instance for {:?} slot {}: {} ({} ch, created: {})", spec.track, spec.slot, spec.id, spec.ch, made.is_some());
            if let Some(soundcraft_mix::NewInstance { mut plugin, refused_state, values }) = made {
                if refused_state {
                    play_stored_params(&mut *plugin, s, &spec);
                    slot.refused = Some(Refused::Unopened(plugin.info().params.iter().map(|p| p.id).collect()));
                }
                // Its first block can take a second or more (it starts threads, or fills its
                // buffers). An insert has that while the transport is stopped, but an instrument is
                // first heard in the middle of playback, and so is all of a frozen track.
                if spec.slot == soundcraft_mix::INSTRUMENT_SLOT || plan.frozen.contains(&spec.track) {
                    soundcraft_mix::start_instance(plugin.as_mut(), spec.ch, BLOCK);
                }
                slot.editor = plugin.editor();
                slot.state = capture_reader(plugin.as_mut(), rate, spec.ch);
                if !refused_state
                    && plan.frozen.contains(&spec.track)
                    && plan.plays_input.contains(&spec.track)
                    && !self.left_alone.contains(&slot.id)
                {
                    slot.held = slot.state.as_mut().and_then(|r| r.save_state());
                }
                slot.values = Some(Arc::clone(&values));
                plan.instances.push(PreparedInstance { track: spec.track, slot: spec.slot, id: spec.id, ch: spec.ch, plugin, values: Some(values) });
            }
            plan.handles.push(slot);
        }
        plan
    }

    fn install_shadow(&mut self, plan: PreparedSlots) {
        let stale: Vec<_> = self.shadow.keys().filter(|k| !plan.keep.contains(k)).copied().collect();
        for key in stale {
            self.forget(key);
        }
        self.rate = plan.rate;
        self.releases = plan.releases;
        for slot in plan.handles {
            self.shadow.insert(slot.key, (slot.id, slot.ch, slot.active));
            self.made_for.insert(slot.key, slot.generation);
            if let Some(impulse) = slot.impulse {
                self.impulses.insert(slot.key, impulse);
            }
            if let Some(editor) = slot.editor {
                self.add_editor(slot.key, editor);
            }
            if let Some(state) = slot.state {
                self.states.insert(slot.key, state);
            }
            if let Some(values) = slot.values {
                self.old_values.extend(self.values.insert(slot.key, values));
            }
            if let Some(refused) = slot.refused {
                self.refused.insert(slot.key, refused);
            }
            if slot.waiting {
                self.waiting.insert(slot.key);
            }
            self.trouble.extend(slot.trouble.map(|trouble| (slot.key, trouble)));
            if let Some(held) = slot.held {
                self.untouched.push((slot.key.0, slot.key.1, held));
                self.touched.insert(slot.key);
            }
        }
        self.note_frozen(plan.frozen, plan.plays_input);
    }

    /// The session just sent has these frozen tracks, and these that play a MIDI input.
    fn note_frozen(&mut self, frozen: HashSet<TrackId>, plays_input: HashSet<TrackId>) {
        self.frozen = frozen;
        self.leaving_input.extend(self.plays_input.iter().copied());
        self.leaving_input.retain(|t| !plays_input.contains(t));
        self.plays_input = plays_input;
        self.touch_from_input();
    }
}

/// What a plugin's settings of now stand in for: see [`Side::with_live_settings`].
struct Replaced {
    /// The state stored for the slot.
    state: Option<Vec<u8>>,
    /// The stored values that are in the settings of now.
    has: Vec<(&'static str, f32)>,
}

struct PreparedSlots {
    rate: f32,
    releases: u64,
    keep: HashSet<(TrackId, usize)>,
    handles: Vec<PreparedSlot>,
    instances: Vec<PreparedInstance>,
    failed: Vec<(TrackId, usize)>,
    /// See [`Side::frozen`].
    frozen: HashSet<TrackId>,
    /// See [`Side::plays_input`].
    plays_input: HashSet<TrackId>,
}

struct PreparedSlot {
    key: (TrackId, usize),
    id: String,
    ch: usize,
    generation: u64,
    /// What a plugin that a MIDI input can change from the start held before that, on a frozen track.
    held: Option<Vec<u8>>,
    impulse: Option<Weak<soundcraft_model::SourceAudio>>,
    editor: Option<Box<dyn PluginEditor>>,
    state: Option<Box<dyn PluginStateReader>>,
    values: Option<Arc<soundcraft_mix::LiveValues>>,
    refused: Option<Refused>,
    active: bool,
    /// It has no instance yet: its plugin is still being tried.
    waiting: bool,
    trouble: Option<super::PluginTrouble>,
}

/// ITU stereo fold-down gains for each main channel of a session.
fn fold_gains(s: &Session) -> [(f32, f32); MAX_MAIN_CHANNELS] {
    let mut g = [(0.0, 0.0); MAX_MAIN_CHANNELS];
    let f = s.main_format();
    let sp = f.speakers();
    if sp.len() == f.channels() {
        for (o, x) in g.iter_mut().zip(sp.iter()) {
            *o = itu_stereo_fold(*x);
        }
    } else {
        // Ambisonics: W only, at -3 dB per side.
        g[0] = (std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2);
    }
    g
}

#[cfg(test)]
mod scrub_tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Clip, ClipId, SourceAudio, SourceId};

    #[test]
    fn scrub_plays_soloed_track_forward_and_backward_and_fades_out() {
        let mut s = Session::default();
        // Track 1: 440 Hz tone; Track 2: loud constant 1.0 (must remain silent when scrubbing Track 1).
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { channels: vec![tone], sample_rate: 48_000 })));
        s.pool.insert(SourceId(2), Arc::new(SourceAudio::new(AudioBuffer { channels: vec![vec![1.0; 48_000]], sample_rate: 48_000 })));

        let t1 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t1).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 48_000));
        let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Music"));
        s.track_mut(t2).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(2), "mus", SourceId(2), 0, 0, 48_000));

        let (tx, rx) = std::sync::mpsc::channel();
        let (gtx, _grx) = crate::queue::channel();
        let shared = Shared::new();
        let mut audio = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, gtx);
        let mut out = vec![0.0f32; 512 * 2];

        // Start scrubbing Track 1 at 10_000 and move forward to 12_000.
        tx.send(Cmd::Scrub { track: t1, at: 10_000 }).unwrap();
        audio.fill(&mut out, 2);
        tx.send(Cmd::Scrub { track: t1, at: 12_000 }).unwrap();
        audio.fill(&mut out, 2);
        let fwd_peak = out.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(fwd_peak > 0.05 && fwd_peak < 0.6, "forward scrub should hear VO only, peak={fwd_peak}");
        let pos_after_fwd = shared.position.load(Ordering::Relaxed);
        assert!(pos_after_fwd > 10_000, "playhead should advance forward: {pos_after_fwd}");

        // Move backward to 8_000.
        tx.send(Cmd::Scrub { track: t1, at: 8_000 }).unwrap();
        for _ in 0..3 {
            audio.fill(&mut out, 2);
        }
        let rev_peak = out.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(rev_peak > 0.05, "reverse scrub should remain audible, peak={rev_peak}");
        assert!(shared.position.load(Ordering::Relaxed) < pos_after_fwd, "playhead should move backward");

        // End scrub: should fade cleanly to silence.
        tx.send(Cmd::ScrubEnd).unwrap();
        for _ in 0..4 {
            audio.fill(&mut out, 2);
        }
        let end_peak = out.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(end_peak < 1e-4, "scrub end should fade to silence, peak={end_peak}");

        // Shuttle forward then backward continuously at variable speed.
        tx.send(Cmd::Shuttle { track: t1, start: Some((10_000, 1)), speed: 1.5 }).unwrap();
        for _ in 0..3 {
            audio.fill(&mut out, 2);
        }
        let shuttle_fwd_pos = shared.position.load(Ordering::Relaxed);
        let shuttle_fwd_peak = out.iter().map(|v| v.abs()).fold(0.0f32, f32::max);
        assert!(shuttle_fwd_pos > 11_000, "shuttle forward should advance continuously: {shuttle_fwd_pos}");
        assert!(shuttle_fwd_peak > 0.05 && shuttle_fwd_peak < 0.6, "shuttle should hear VO only, peak={shuttle_fwd_peak}");

        tx.send(Cmd::Shuttle { track: t1, start: None, speed: -2.0 }).unwrap();
        for _ in 0..4 {
            audio.fill(&mut out, 2);
        }
        assert!(shared.position.load(Ordering::Relaxed) < shuttle_fwd_pos, "shuttle reverse should move backward");

        // Restarting a same-track shuttle during the release tail jumps to the new requested start.
        tx.send(Cmd::ScrubEnd).unwrap();
        audio.fill(&mut out, 2);
        tx.send(Cmd::Shuttle { track: t1, start: Some((25_000, 2)), speed: 1.0 }).unwrap();
        audio.fill(&mut out, 2);
        let restarted_pos = shared.position.load(Ordering::Relaxed);
        assert!(restarted_pos >= 25_000, "shuttle restarted during release tail should start from 25_000, got {restarted_pos}");

        // Direct Scrub/Shuttle commands arriving while recording is active are ignored.
        tx.send(Cmd::Play { id: 0, from: 0, end: None, looped: None }).unwrap();
        tx.send(Cmd::Recording(true, 0)).unwrap();
        audio.fill(&mut out, 2);
        tx.send(Cmd::Scrub { track: t1, at: 5_000 }).unwrap();
        tx.send(Cmd::Shuttle { track: t1, start: Some((5_000, 3)), speed: 1.0 }).unwrap();
        audio.fill(&mut out, 2);
        assert!(shared.playing.load(Ordering::Relaxed), "scrub/shuttle during recording must not interrupt playback/take");
        assert!(!shared.scrubbing.load(Ordering::Relaxed), "scrubbing must stay inactive while recording");
    }

    #[test]
    fn scrub_publishes_track_meters_before_playback_and_retains_peaks_under_lock_contention() {
        let mut s = Session::default();
        // Constant 0.8 signal from 0..10_000, silence from 10_000..20_000.
        let mut samples = vec![0.8f32; 10_000];
        samples.extend(vec![0.0f32; 10_000]);
        s.pool.insert(SourceId(1), Arc::new(SourceAudio::new(AudioBuffer { channels: vec![samples], sample_rate: 48_000 })));
        let t1 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("VO"));
        s.track_mut(t1).unwrap().mixer.pan = vec![1.0]; // hard right: mono track meter must still populate peak[0]
        s.track_mut(t1).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(1), "vo", SourceId(1), 0, 0, 20_000));

        let (tx, rx) = std::sync::mpsc::channel();
        let (gtx, _grx) = crate::queue::channel();
        let shared = Shared::new();
        let mut audio = AudioState::new(rx, Arc::clone(&shared), Arc::new(s), 48_000.0, gtx);
        let ring = record::InputRing::new(1, 48_000);
        ring.push(&vec![0.5f32; 2048]);
        tx.send(Cmd::Input(Arc::clone(&ring), false)).unwrap();
        let mut out = vec![0.0f32; 512 * 2];

        // Scrubbing before any normal playback publishes both main and track meters, marks scrubbing active,
        // and discards suppressed live monitoring input so it does not build up stale latency.
        tx.send(Cmd::Scrub { track: t1, at: 1_000 }).unwrap();
        audio.fill(&mut out, 2);
        let mut mon = vec![vec![0.0f32; 64]];
        ring.pop_into(&mut mon, 64, 64, 48_000);
        assert!(mon[0].iter().all(|v| *v == 0.0), "monitored InputRing should be discarded during scrub");

        tx.send(Cmd::Scrub { track: t1, at: 3_000 }).unwrap();
        audio.fill(&mut out, 2);
        assert!(shared.scrubbing.load(Ordering::Relaxed), "scrubbing should be live while active");

        let mut ui = MeterSnapshot::default();
        assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
        assert!(ui.main.peak[1] > 0.1, "main meter should register hard-right scrub peak: {:?}", ui.main);
        assert!(
            ui.tracks.get(&t1).is_some_and(|m| m.peak[0] > 0.1 && m.peak[1] > 0.1),
            "hard-right mono track meter should repeat mono peak in both compatibility channels: {:?}",
            ui.tracks
        );

        // Hold the shared meters lock during a loud scrub callback so try_lock fails, then release before a quiet callback.
        {
            let _guard = shared.meters.lock().unwrap();
            tx.send(Cmd::Scrub { track: t1, at: 5_000 }).unwrap();
            audio.fill(&mut out, 2);
        }
        // Jump into the silent half via shuttle; the retained loud peak must still be delivered.
        tx.send(Cmd::Shuttle { track: t1, start: Some((15_000, 1)), speed: 1.0 }).unwrap();
        audio.fill(&mut out, 2);
        assert!(take_meter_snapshot(&mut shared.meters.lock().unwrap(), &mut ui));
        assert!(ui.tracks.get(&t1).is_some_and(|m| m.peak[0] > 0.1), "unpublished scrub peak must survive try_lock contention: {:?}", ui.tracks);

        // Ending scrub clears `shared.scrubbing` once the fade-out tail completes.
        tx.send(Cmd::ScrubEnd).unwrap();
        for _ in 0..4 {
            audio.fill(&mut out, 2);
        }
        assert!(!shared.scrubbing.load(Ordering::Relaxed), "scrubbing should clear after fade-out completes");
    }
}
