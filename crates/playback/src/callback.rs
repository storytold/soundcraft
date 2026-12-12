use super::{
    ACCEPTING_START, Arc, AtomicBool, AtomicU32, BLOCK, BTreeMap, Cmd, EditorEdit, HashMap, HashSet, MAX_CHANNELS, MeterSnapshot, MixEngine,
    Ordering, OutputTrouble, PluginEditor, PluginStateReader, PluginStates, PreparedInstance, Publication, PublicationClosed, Range, Receiver,
    Samples, Sender, Session, Shared, Start, SyncSender, TrackId, TryRecvError, TrySendError, devices, itu_stereo_fold, main_channels, midi, record,
};
use super::{RECORD_ACCEPTED, RECORD_IDLE, RECORD_PENDING};
use soundcraft_mix::{LiveMidi, midi_port_bit, midi_thru};
use soundcraft_model::TrackKind;

/// How the audio output is doing, for the UI.
#[derive(Default)]
pub(crate) struct Fault {
    /// A block panicked: output stays silent from then on.
    failed: AtomicBool,
    /// The device went away or the stream was invalidated: only a reconnect can restore audio.
    pub(crate) gone: AtomicBool,
    /// Blocks so far, to tell a device that stopped asking for audio.
    pub(crate) beats: std::sync::atomic::AtomicU64,
    /// The UI has been told.
    reported: AtomicBool,
    /// Underruns the device reported, callbacks that overran their buffer period, and the worst
    /// callback's share of its buffer time (‰), since the stream opened or the last
    /// [`Player::take_health`], and the device callbacks in that time.
    xruns: std::sync::atomic::AtomicU64,
    late_callbacks: std::sync::atomic::AtomicU64,
    worst_load: AtomicU32,
    callbacks: std::sync::atomic::AtomicU64,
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
    pub(crate) fn unavailable(&self) -> bool {
        self.failed.load(Ordering::Acquire) || self.gone.load(Ordering::Acquire)
    }

    /// What stopped the output, once.
    pub(crate) fn trouble(&self, stalled: bool) -> Option<OutputTrouble> {
        let trouble = if self.failed.load(Ordering::Relaxed) {
            OutputTrouble::Bug
        } else if self.gone.load(Ordering::Relaxed) {
            OutputTrouble::Gone
        } else if stalled {
            OutputTrouble::Stalled
        } else {
            return None;
        };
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
    /// as gone; a transient xrun is counted and the stream keeps playing.
    pub(crate) fn note_stream_error(&self, e: &cpal::Error) {
        if devices::stream_lost(e) {
            self.gone.store(true, Ordering::Relaxed);
        } else if e.kind() == cpal::ErrorKind::Xrun {
            self.xruns.fetch_add(1, Ordering::Relaxed);
        }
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
        shared.starting.store(0, Ordering::Release);
        out.fill(0.0);
    }
}

/// State owned by the audio callback.
pub(crate) struct AudioState {
    rx: Receiver<Cmd>,
    pub(crate) shared: Arc<Shared>,
    pub(crate) session: Arc<Session>,
    pub(crate) mix: MixEngine,
    pos: Samples,
    playing: bool,
    end: Option<Samples>,
    looped: Option<Range>,
    /// Rendered frames waiting to be consumed (planar, main channels) and the fractional read index.
    pending: Vec<Vec<f32>>,
    /// Stereo fold-down gains per main channel (used when the device has fewer channels).
    fold: [(f32, f32); MAX_CHANNELS],
    pub(crate) pending_len: usize,
    read: f64,
    pub(crate) device_rate: f64,
    input: Option<Arc<record::InputRing>>,
    recording: bool,
    midi: Option<Arc<midi::MidiFeed>>,
    /// Live MIDI events of this callback not played yet: frames (session rate) until each is due.
    midi_pending: Vec<(i64, LiveMidi)>,
    /// The delay every live event gets so that all keep their spacing: one callback (frames).
    midi_delay: i64,
    /// Ports ([`midi_port_bit`]) that lost events and still have to let go of their notes in
    /// the engine: it is told with the next block it renders.
    midi_lost: u64,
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
    /// A command of this callback started a pass that the UI had begun while the transport was
    /// running: should the pass also end in this callback, its last read of the queue still
    /// counts from when it began.
    midi_started: bool,
    /// Where the transport last started (Play), was moved to (Locate) or went round the loop to:
    /// the first position the player heard since. A recorded event heard before it (in the first
    /// output latency) goes there.
    heard_from: Samples,
    /// Called between taking the MIDI in and reading the commands, for tests of what arrives
    /// right there.
    #[cfg(test)]
    pub(crate) before_commands: Option<Box<dyn FnMut() + Send>>,
    /// Called after the callback has looked at the state of the pass and before it takes the
    /// MIDI in, for tests of what happens right there.
    #[cfg(test)]
    pub(crate) before_capture: Option<Box<dyn FnMut() + Send>>,
    /// Retired plugin instances go back to the UI thread to be dropped there.
    garbage: SyncSender<Box<Publication>>,
    returning: Option<Box<Publication>>,
    publications: Receiver<Box<Publication>>,
    install_pending: bool,
    installed_revision: u64,
    pending_start: Option<Start>,
    /// Meters of blocks rendered while the UI held the shared snapshot (`try_lock` failed), so
    /// their peaks reach it with the next block instead of being lost.
    pub(crate) unsent: MeterSnapshot,
    /// Deleted tracks still to drop from the shared snapshot (it was locked when they went).
    forget_shared: Vec<TrackId>,
}

/// Live MIDI events one device callback can take in. More than that in one callback counts as
/// lost input for the ports concerned (see `take_midi`).
pub(crate) const MIDI_EVENTS: usize = 256;

fn new_engine(sr: f32) -> MixEngine {
    let mut m = MixEngine::new(sr, BLOCK);
    m.midi = Vec::with_capacity(MIDI_EVENTS);
    m.set_external_instances(true);
    m.metronome = true;
    m
}

impl AudioState {
    pub(crate) fn new(
        rx: Receiver<Cmd>,
        shared: Arc<Shared>,
        session: Arc<Session>,
        device_rate: f64,
        garbage: SyncSender<Box<Publication>>,
    ) -> Self {
        let sr = session.sample_rate.as_f64() as f32;
        let nch = main_channels(&session);
        let publications = super::sync_channel(1).1;
        AudioState {
            garbage,
            returning: None,
            publications,
            install_pending: false,
            installed_revision: 0,
            pending_start: None,
            fold: fold_gains(&session),
            rx,
            shared,
            mix: new_engine(sr),
            session,
            pos: 0,
            playing: false,
            end: None,
            looped: None,
            pending: vec![vec![0.0; BLOCK]; nch],
            pending_len: 0,
            read: 0.0,
            device_rate,
            input: None,
            recording: false,
            midi: None,
            midi_pending: Vec::with_capacity(MIDI_EVENTS),
            midi_delay: 0,
            midi_lost: 0,
            midi_loss_seen: [i64::MIN; 64],
            midi_flag_seen: [i64::MIN; 64],
            midi_speed: 1.0,
            midi_wraps: 0,
            midi_reach: Samples::MIN,
            midi_ended: None,
            midi_stopped: None,
            midi_stopped_loop: None,
            midi_started: false,
            heard_from: 0,
            #[cfg(test)]
            before_commands: None,
            #[cfg(test)]
            before_capture: None,
            unsent: MeterSnapshot::default(),
            forget_shared: Vec::new(),
        }
    }

    /// Hook up the one-slot control-to-callback pipe before the callback's first block.
    pub(crate) fn publication_sender(&mut self) -> SyncSender<Box<Publication>> {
        let (tx, rx) = super::sync_channel(1);
        self.publications = rx;
        tx
    }

    fn install_pending(&mut self) {
        if self.install_pending
            && self.returning.is_none()
            && let Ok(p) = self.publications.try_recv()
        {
            self.install_pending = false;
            self.install_publication(p);
        }
    }

    fn return_publication(&mut self) {
        if let Some(p) = self.returning.take()
            && let Err(err) = self.garbage.try_send(p)
        {
            self.returning = Some(match err {
                TrySendError::Full(p) | TrySendError::Disconnected(p) => p,
            });
        }
    }

    fn install_publication(&mut self, mut p: Box<Publication>) {
        let Some(s) = p.session.take() else {
            self.returning = Some(p);
            return;
        };
        let rate_changed = (s.sample_rate.as_f64() - self.session.sample_rate.as_f64()).abs() > 0.5;
        let format_changed = s.main_format() != self.session.main_format();
        if rate_changed {
            // Return the complete old engine, including its retired and unadopted instances.
            p.old_mix = Some(std::mem::replace(&mut self.mix, new_engine(s.sample_rate.as_f64() as f32)));
            self.mix.midi_ports = self.midi.as_ref().map(|f| Arc::clone(f.ports()));
        }
        self.mix.adopt_from(&mut p.instances);
        let nch = main_channels(&s);
        if rate_changed || format_changed || self.pending.len() != nch {
            p.old_pending = Some(std::mem::replace(&mut self.pending, vec![vec![0.0; BLOCK]; nch]));
            self.pending_len = 0;
            self.read = 0.0;
        }
        self.fold = fold_gains(&s);
        p.old_session = Some(std::mem::replace(&mut self.session, s));
        self.mix.ensure_synced(&self.session);
        p.retired = self.mix.take_retired();
        self.forget_tracks(&p.gone);
        self.installed_revision = p.revision;
        self.start_when_current();
        self.returning = Some(p);
        self.return_publication();
    }

    fn forget_tracks(&mut self, gone: &[TrackId]) {
        if !gone.is_empty() {
            self.unsent.forget(gone);
            self.forget_shared.extend_from_slice(gone);
            self.forget_meters();
        }
    }

    fn start(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.pos = from;
        self.heard_from = from;
        self.end = end;
        self.looped = looped.filter(|r| super::loops(*r));
        self.midi_wraps = 0;
        self.midi_reach = Samples::MIN;
        self.midi_stopped = None;
        self.playing = true;
        self.pending_len = 0;
        self.read = 0.0;
        self.mix.reset();
    }

    fn start_when_current(&mut self) {
        let Some(start) = self.pending_start else { return };
        if self.shared.starting.load(Ordering::Acquire) != start.serial {
            self.pending_start = None;
        } else if self.installed_revision >= start.revision {
            self.pending_start = None;
            if self.shared.starting.compare_exchange(start.serial, ACCEPTING_START, Ordering::AcqRel, Ordering::Relaxed).is_err() {
                return;
            }
            self.start(start.from, start.end, start.looped);
            if let Some(audio) = start.record {
                // This is the same callback that will render the first backing frames. Input
                // monitoring kept running while waiting, but the take did not take those frames.
                let claimed = self.shared.record_phase.compare_exchange(RECORD_PENDING, RECORD_ACCEPTED, Ordering::AcqRel, Ordering::Relaxed).is_ok();
                if !claimed || (audio && !self.input.as_ref().is_some_and(|input| input.start_capture())) {
                    if claimed {
                        self.shared.record_phase.store(RECORD_IDLE, Ordering::Release);
                    }
                    self.playing = false;
                    self.end = None;
                    self.looped = None;
                    self.acknowledge_start();
                    return;
                }
                if let Some(feed) = &self.midi {
                    feed.begin_pass();
                    feed.pass_begun();
                }
                self.midi_started = false;
                self.recording = true;
            }
            self.shared.position.store(start.from, Ordering::Relaxed);
            self.shared.playing.store(true, Ordering::Relaxed);
            self.acknowledge_start();
        }
    }

    fn acknowledge_start(&self) {
        let _ = self.shared.starting.compare_exchange(ACCEPTING_START, 0, Ordering::Release, Ordering::Relaxed);
    }

    fn drain(&mut self) {
        self.return_publication();
        self.install_pending();
        while let Ok(c) = self.rx.try_recv() {
            match c {
                Cmd::Input(r) => self.input = Some(r),
                Cmd::Midi(f) => {
                    self.mix.midi_ports = Some(Arc::clone(f.ports()));
                    self.midi = Some(f);
                    // Another feed: releases of what is held now would never come.
                    self.midi_pending.clear();
                    self.midi_lost = u64::MAX;
                    // Its times are on its own clock.
                    self.midi_loss_seen = [i64::MIN; 64];
                    self.midi_flag_seen = [i64::MIN; 64];
                }
                #[cfg(test)]
                Cmd::Forget(gone) => self.forget_tracks(&gone),
                Cmd::Recording(r, pass) => {
                    self.recording = r;
                    // Rounds a pass that ends here owes the take (rendered, not heard yet), and
                    // how far its take reached, are still settled by the capture that ends it
                    // (`fill` kept them). A pass begun while the transport runs may have written
                    // to the take before this command was read: it keeps how far that reached.
                    if r {
                        self.midi_wraps = 0;
                    } else {
                        self.midi_reach = Samples::MIN;
                    }
                    self.midi_stopped = None;
                    // The pass has begun here: its start is no longer waited for.
                    if r && let Some(feed) = &self.midi {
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
                Cmd::InstallPublication => {
                    self.install_pending = true;
                    self.install_pending();
                }
                // Older transport tests inject already prepared snapshots directly.
                #[cfg(test)]
                Cmd::Session(p) => self.install_publication(p),
                Cmd::Start(start) => {
                    if self.shared.starting.load(Ordering::Acquire) == start.serial {
                        self.pending_start = Some(start);
                        // A restart waiting on edits must not keep playing the old selection.
                        self.playing = false;
                        self.pending_len = 0;
                        self.read = 0.0;
                        self.end = None;
                        self.looped = None;
                        self.start_when_current();
                    }
                }
                #[cfg(test)]
                Cmd::Play { from, end, looped } => self.start(from, end, looped),
                Cmd::Stop => {
                    if let Some(start) = self.pending_start.take() {
                        let _ = self.shared.starting.compare_exchange(start.serial, 0, Ordering::Release, Ordering::Relaxed);
                    }
                    self.midi_stopped = (self.playing && self.recording).then(|| self.midi.as_ref().map_or(i64::MAX, |f| f.clock()));
                    self.midi_stopped_loop = self.looped;
                    self.playing = false;
                    self.end = None;
                    self.looped = None;
                    self.mix.reset();
                }
                Cmd::Locate(at) => {
                    if let Some(start) = &mut self.pending_start {
                        start.from = at;
                    }
                    self.midi_stopped = None;
                    // Rounds the render went before the move are not the player's any more: what
                    // is played next is heard from the new place (`heard_from`).
                    self.midi_wraps = 0;
                    self.midi_reach = Samples::MIN;
                    self.pos = at;
                    self.heard_from = at;
                    self.pending_len = 0;
                    self.read = 0.0;
                    self.mix.reset();
                }
            }
        }
        self.shared.playing.store(self.playing, Ordering::Relaxed);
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
        (f64::from(self.shared.speed.load(Ordering::Relaxed)) / 1000.0).clamp(0.1, 4.0)
    }

    /// How far behind `pos` the playhead the player hears is: the output latency the stream
    /// reports (from a callback to when its first frame is heard), in session frames at the
    /// transport speed `speed`. The device buffer is filled with whole blocks, so the next frame
    /// out is the one at `pos` (to within a frame when the device rate differs). 0 when the
    /// stream has not reported a latency (the silent clock, WASAPI, or before its first report).
    /// `rate` is the session's sample rate the frames are counted at.
    fn heard_lag(&self, rate: f64, speed: f64) -> i64 {
        self.shared.output_latency.get().map_or(0, |l| (l.as_secs_f64() * rate * speed).round() as i64)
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
        // for an event, by when it happened (`TakeWriter::within`).
        let record = pass.record || pass.playing;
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
            looped: pass.looped,
            wraps: pass.wraps,
            running: pass.running,
            playing: pass.playing,
            begun: pass.begun,
            until: pass.until,
            stopped: pass.stopped,
        };
        // The lost ports whose mark is not in the take yet. Each goes in where its loss was.
        let mut marks = if record { input_lost } else { 0 };
        let mut unplayed = 0u64;
        while let Some((stamp, e)) = feed.next() {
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
                if record && !told {
                    while let Some((other, at)) = next_mark(&lost_time, marks, stamp) {
                        take.lost(at, take_frames(at).min(callback).max(take_age), other);
                        flag_seen(&mut self.midi_flag_seen, other, at);
                        marks &= !other;
                    }
                    take.lost(stamp, take_age, bit);
                }
                self.midi_pending.retain(|(_, p)| bit & midi_port_bit(p.port) == 0);
                self.midi_lost |= bit;
                if let Some(seen) = self.midi_loss_seen.get_mut(place) {
                    *seen = (*seen).max(stamp);
                }
                continue;
            }
            if record {
                while let Some((bit, at)) = next_mark(&lost_time, marks, stamp) {
                    // Not older than this callback's own events, nor newer than this one.
                    take.lost(at, take_frames(at).min(callback).max(take_age), bit);
                    flag_seen(&mut self.midi_flag_seen, bit, at);
                    marks &= !bit;
                }
            }
            // Asked for every event: a pass may begin while the queue is being read.
            take.event(stamp, take_age, &e);
            // From before its port's loss: its release may be among what was lost.
            if input_lost & midi_port_bit(e.port) != 0 && stamp <= feed.lost_at(e.port) {
                continue;
            }
            if self.midi_pending.len() < self.midi_pending.capacity() {
                // Due a callback after it arrived, and not before what arrived ahead of it: the
                // list is in order of arrival, so its last entry is the latest due.
                let due = callback.saturating_sub(age).max(0);
                let due = self.midi_pending.last().map_or(due, |(last, _)| due.max(*last));
                self.midi_pending.push((due, e));
            } else {
                // More than one callback holds: this event is not played (it is recorded), and
                // its port lets go of its notes.
                unplayed |= midi_port_bit(e.port);
            }
        }
        if record {
            // Nothing arrived after these losses: their marks close the callback's events.
            while let Some((bit, at)) = next_mark(&lost_time, marks, i64::MAX) {
                take.lost(at, take_frames(at).min(callback), bit);
                flag_seen(&mut self.midi_flag_seen, bit, at);
                marks &= !bit;
            }
            // Rounds rendered but not heard yet stay owed to the next callback.
            let owed = take.flush();
            self.midi_wraps = self.midi_wraps.saturating_add(owed);
        }
        let heard = take.heard();
        self.midi_reach = take.reach;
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

    /// Hand the engine the live MIDI events due in the next `n` frames.
    fn due_midi(&mut self, n: usize) {
        self.mix.midi.clear();
        // Ports that lost events let go of their notes at the start of this block.
        self.mix.midi_lost = std::mem::take(&mut self.midi_lost);
        let frames = i64::try_from(n).unwrap_or(i64::MAX);
        let out = &mut self.mix.midi;
        let mut lost = 0u64;
        self.midi_pending.retain_mut(|(due, e)| {
            if *due >= frames {
                *due -= frames;
                return true;
            }
            if out.len() >= out.capacity() {
                // The engine's list is full (it holds as much as `midi_pending`, so this does
                // not happen): treated like any other event that is not played.
                lost |= midi_port_bit(e.port);
                return false;
            }
            out.push(LiveMidi { offset: u32::try_from(*due).unwrap_or(0), ..*e });
            false
        });
        self.midi_lost(lost);
    }

    /// Render the next block at the session rate into `pending`.
    fn render_next(&mut self, quantum: usize) {
        let mut n = quantum.clamp(1, BLOCK);
        if let Some(l) = self.looped
            && self.pos >= l.end
        {
            self.pos = l.start;
            // From the next round on, the loop start is the first position heard.
            self.heard_from = l.start;
            if self.playing && self.recording {
                self.midi_wraps = self.midi_wraps.saturating_add(1);
            }
        }
        if let Some(l) = self.looped {
            n = n.min(usize::try_from((l.end - self.pos).max(1)).unwrap_or(BLOCK));
        } else if let Some(e) = self.end {
            if self.pos >= e {
                // A record pass is not over yet: the UI ends it. What was played up to here
                // still belongs to it.
                if self.playing && self.recording {
                    self.midi_stopped = Some(self.midi.as_ref().map_or(i64::MAX, |f| f.clock()));
                    self.midi_stopped_loop = None;
                }
                self.playing = false;
                self.end = None;
                self.shared.playing.store(false, Ordering::Relaxed);
                n = 0;
            } else {
                n = n.min(usize::try_from(e - self.pos).unwrap_or(BLOCK));
            }
        }
        if n == 0 {
            for c in &mut self.pending {
                c.iter_mut().for_each(|x| *x = 0.0);
            }
            self.pending_len = BLOCK;
            return;
        }
        if let Some(ring) = &self.input {
            let ch = ring.channels.load(Ordering::Relaxed).max(1);
            if self.mix.input.len() != ch {
                self.mix.input = vec![vec![0.0; BLOCK]; ch];
            }
            ring.pop_into(&mut self.mix.input, n, self.session.sample_rate.hz());
        }
        self.due_midi(n);
        self.mix.monitor_only = !self.playing;
        self.mix.recording = self.recording;
        self.mix.render(&self.session, self.pos, n, &mut self.pending);
        self.pending_len = n;
        self.publish_meters();
        if self.playing {
            self.pos += n as i64;
            self.shared.position.store(self.pos, Ordering::Relaxed);
        }
    }

    /// Drop deleted tracks' meters from the shared snapshot, unless the UI holds it right now.
    fn forget_meters(&mut self) {
        if !self.forget_shared.is_empty()
            && let Ok(mut m) = self.shared.meters.try_lock()
        {
            m.forget(&self.forget_shared);
            self.forget_shared.clear();
        }
    }

    /// Hand this block's meters to the UI without blocking: they are folded (max) into what the
    /// UI has not taken yet. If the UI holds the snapshot right now, they wait in `unsent`.
    fn publish_meters(&mut self) {
        self.unsent.accumulate(&self.mix.main_meter, &self.mix.meters);
        self.forget_meters();
        if let Ok(mut m) = self.shared.meters.try_lock() {
            m.accumulate(&self.unsent.main, &self.unsent.tracks);
            self.unsent.reset_levels();
        }
    }

    /// Fill an interleaved device buffer.
    pub(crate) fn fill(&mut self, out: &mut [f32], channels: usize) {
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
            until: self.midi_stopped.unwrap_or(i64::MAX),
            stopped: self.midi_stopped.is_some(),
            pos: self.pos,
            // A pass the transport stopped in goes on in the loop it was recording.
            looped: if self.midi_stopped.is_some() { self.midi_stopped_loop } else { self.looped },
            floor: self.heard_from,
            wraps: self.midi_wraps,
            reach: self.midi_reach,
            rate: self.session.sample_rate.as_f64(),
        };
        #[cfg(test)]
        if let Some(hook) = &mut self.before_capture {
            hook();
        }
        let _ = self.capture_midi(callback, age_speed, pass);
        let (owed, reach) = (self.midi_wraps, self.midi_reach);
        #[cfg(test)]
        if let Some(hook) = &mut self.before_commands {
            hook();
        }
        self.drain();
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
            let pass = Pass { begun: pass.begun || std::mem::take(&mut self.midi_started), wraps: owed, reach, ..pass };
            let heard = self.capture_midi(callback, age_speed, pass);
            if let Some(feed) = &feed {
                feed.capture_done(ended, heard);
            }
            // The pass is over: rounds it rendered but nobody heard are not in its take.
            self.midi_wraps = 0;
            self.midi_reach = Samples::MIN;
            drop(quiet);
        }
        self.midi_started = false;
        // A command may have installed a session at another sample rate: the audio is rendered
        // at the rate that is there now, at the same speed.
        let step = self.step(speed);
        // A keyboard plays through record-enabled and input-monitored MIDI and instrument tracks.
        let midi_live = self.midi.as_ref().is_some_and(|f| f.connected() > 0)
            && self.session.tracks.iter().any(|t| matches!(t.kind, TrackKind::Instrument | TrackKind::Midi) && midi_thru(t));
        let monitoring = midi_live || (self.input.is_some() && self.session.tracks.iter().any(|t| t.mixer.input_monitor || t.mixer.record_arm));
        if !self.playing && !monitoring {
            self.drop_midi();
            out.iter_mut().for_each(|x| *x = 0.0);
            self.unsent.silence();
            self.forget_meters();
            if let Ok(mut m) = self.shared.meters.try_lock() {
                m.silence();
            }
            return;
        }
        let quantum = ((callback_frames as f64 * step).ceil() as usize).clamp(1, BLOCK);
        if !midi_live {
            self.drop_midi();
        }
        for frame in out.chunks_mut(channels) {
            while self.read >= self.pending_len as f64 {
                self.read -= self.pending_len as f64;
                if !self.playing && !monitoring {
                    break;
                }
                self.render_next(quantum);
                if self.pending_len == 0 {
                    break;
                }
            }
            let i0 = self.read.floor() as usize;
            let fr = (self.read - i0 as f64) as f32;
            let sounding = self.playing || monitoring;
            let nch = self.pending.len();
            let sample = |c: usize| {
                let ch = self.pending.get(c);
                let a = ch.and_then(|v| v.get(i0)).copied().unwrap_or(0.0);
                // `pending` is BLOCK long; only `pending_len` frames are valid. Hold the last one at the edge.
                let b = if i0 + 1 < self.pending_len { ch.and_then(|v| v.get(i0 + 1)).copied().unwrap_or(a) } else { a };
                a * (1.0 - fr) + b * fr
            };
            write_frame(frame, channels, nch, sounding, &self.fold, sample);
            self.read += step;
        }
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
    /// Times the loop went round that are not in the take yet (`AudioState::midi_wraps`): for
    /// the capture that ends the pass, those the first read of the queue left owed. A Play or a
    /// new pass read with the end starts the count anew for the next pass.
    wraps: u8,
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
    /// Entries stamped later than this are not part of it either (the transport stopped then).
    until: i64,
    /// The playhead stands where the pass ends.
    stopped: bool,
}

impl TakeWriter<'_> {
    /// Whether an entry stamped `stamp` is part of the take: not from before the pass began, nor
    /// from after it was ended. The end is asked for every entry: a Stop may come while the
    /// queue is being read.
    fn within(&self, stamp: i64) -> bool {
        // Whether a pass was begun first, then when: the time is stored before the pass counts
        // as begun, so a pass seen as begun here has its own start time.
        let on = self.running || (self.playing && (self.begun || self.feed.begin_pending()));
        on && stamp >= self.feed.record_from() && stamp <= self.until.min(self.feed.record_until())
    }

    /// Write down the event `e`, stamped `stamp`, that arrived `age` session frames ago.
    fn event(&mut self, stamp: i64, age: i64, e: &LiveMidi) {
        if self.within(stamp) {
            let at = self.at(age);
            self.feed.record(at, e);
        }
    }

    /// Write down that the ports in `bits` lost input at the time `stamp`, `age` session frames
    /// ago.
    fn lost(&mut self, stamp: i64, age: i64, bits: u64) {
        if self.within(stamp) {
            let at = self.at(age);
            self.feed.record_lost(at, bits);
        }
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
    fn at(&mut self, age: i64) -> Samples {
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
        let at = self.pos.saturating_sub(self.lag);
        let heard = match self.looped.map(|l| (l, self.rounds_back(at, l))) {
            Some((l, back)) if back > 0 => at.saturating_add(i64::from(back).saturating_mul(l.len().max(1))).max(l.start),
            _ => at.max(self.floor),
        };
        heard.max(self.reach)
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
        let owed = self.looped.map_or(0, |l| self.rounds_back(self.pos.saturating_sub(self.lag), l));
        if self.wraps > owed {
            self.reach = Samples::MIN;
        }
        self.wrapped(self.wraps - owed);
        self.wraps = owed;
        owed
    }
}

/// Write one device frame from `nch` rendered channels: fold surround to stereo (a mono device
/// averages the two sides), or copy the channels straight through. `sample(c)` is channel `c`.
fn write_frame(frame: &mut [f32], channels: usize, nch: usize, sounding: bool, fold: &[(f32, f32)], sample: impl Fn(usize) -> f32) {
    if channels < nch {
        // Fold surround to stereo first; a mono device averages the two sides.
        let (mut l, mut r) = (0.0f32, 0.0f32);
        if sounding {
            if nch == 2 {
                (l, r) = (sample(0), sample(1));
            } else {
                for (c, (gl, gr)) in fold.iter().enumerate().take(nch) {
                    let v = sample(c);
                    l += v * gl;
                    r += v * gr;
                }
            }
        }
        for (c, o) in frame.iter_mut().enumerate() {
            *o = match c {
                0 if channels == 1 => out_sample(0.5 * l + 0.5 * r),
                0 => out_sample(l),
                1 => out_sample(r),
                _ => 0.0,
            };
        }
    } else {
        for (c, o) in frame.iter_mut().enumerate() {
            *o = if c < nch.max(1) && sounding { out_sample(sample(c)) } else { 0.0 };
        }
    }
}

/// Clamp to the device range, mapping NaN and infinities to silence.
fn out_sample(v: f32) -> f32 {
    if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
}

struct DeferredEdit {
    id: String,
    value: f32,
    /// Value in the document whose handle emitted this gesture, not the waiting replacement.
    previous: Option<u32>,
}

/// UI-thread bookkeeping of the third-party instances the audio thread holds.
pub(crate) struct Side {
    /// What was last created for each slot: (plugin id, channels, created ok).
    pub(crate) shadow: HashMap<(TrackId, usize), (String, usize, bool)>,
    /// Session sample rate the instances were prepared for.
    rate: f32,
    /// Editor handles of the live instances.
    pub(crate) editors: HashMap<(TrackId, usize), Box<dyn PluginEditor>>,
    /// State readers of the live instances.
    pub(crate) states: BTreeMap<(TrackId, usize), Box<dyn PluginStateReader>>,
    /// Instances that refused their stored state: saves keep that state until the plugin's editor
    /// is opened.
    pub(crate) refused: HashSet<(TrackId, usize)>,
    garbage: Receiver<Box<Publication>>,
    outstanding: bool,
    pub(crate) latest: Option<Arc<Session>>,
    pub(crate) revision: u64,
    pub(crate) play_serial: u64,
    /// Coalesced editor changes belonging to the retained handle for this slot.
    deferred_edits: HashMap<(TrackId, usize), Vec<DeferredEdit>>,
    pub(crate) admitted: Option<Arc<Session>>,
    closed: bool,
    /// The tracks of the session last sent, to tell the audio thread which ones went.
    tracks: HashSet<TrackId>,
}

impl Side {
    pub(crate) fn new(rate: f32, garbage: Receiver<Box<Publication>>) -> Side {
        Side {
            shadow: HashMap::new(),
            rate,
            editors: HashMap::new(),
            states: BTreeMap::new(),
            refused: HashSet::new(),
            garbage,
            outstanding: false,
            latest: None,
            revision: 0,
            play_serial: 0,
            deferred_edits: HashMap::new(),
            admitted: None,
            closed: false,
            tracks: HashSet::new(),
        }
    }

    /// Note `s`'s tracks; the ones the previous session had and `s` doesn't.
    #[cfg(test)]
    pub(crate) fn gone_tracks(&mut self, s: &Session) -> Vec<TrackId> {
        let now: HashSet<TrackId> = s.tracks.iter().map(|t| t.id).collect();
        let gone = self.tracks.difference(&now).copied().collect();
        self.tracks = now;
        gone
    }

    #[cfg(test)]
    pub(crate) fn outstanding_for_test(&mut self) {
        self.outstanding = true;
    }

    /// Drop retired instances and snapshots only on the control owner.
    pub(crate) fn collect_garbage(&mut self) {
        loop {
            match self.garbage.try_recv() {
                Ok(publication) => {
                    drop(publication);
                    self.outstanding = false;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
    }

    pub(crate) fn publish_latest(&mut self, tx: &Sender<Cmd>, publications: &SyncSender<Box<Publication>>) -> Result<bool, PublicationClosed> {
        self.collect_garbage();
        if self.closed {
            self.latest = None;
            return Err(PublicationClosed);
        }
        if self.outstanding {
            return Ok(false);
        }
        let Some(session) = self.latest.take() else { return Ok(false) };
        let prepared = self.plan(&session);
        let tracks = session.tracks.iter().map(|t| t.id).collect();
        let gone = self.tracks.difference(&tracks).copied().collect();
        let mut p = Publication::new(Arc::clone(&session), prepared.instances);
        p.revision = self.revision;
        p.gone = gone;
        // Until the send succeeds, don't retire the old editor/state handles or advance shadow.
        match publications.try_send(p) {
            Ok(()) => {}
            Err(TrySendError::Full(mut p)) => {
                self.latest = p.session.take();
                return Ok(false);
            }
            Err(TrySendError::Disconnected(_)) => {
                self.closed = true;
                return Err(PublicationClosed);
            }
        }
        if tx.send(Cmd::InstallPublication).is_err() {
            self.closed = true;
            return Err(PublicationClosed);
        }
        self.install_shadow(prepared.rate, prepared.keep, prepared.handles);
        self.admitted = Some(session);
        self.tracks = tracks;
        self.outstanding = true;
        Ok(true)
    }

    // While a newer snapshot is deferred, a caller must not borrow an older plugin whose
    // identity or channel geometry differs from that slot in the requested snapshot.
    pub(crate) fn permitted_slots(&self) -> Option<HashSet<(TrackId, usize)>> {
        let latest = self.latest.as_ref()?;
        if (latest.sample_rate.as_f64() as f32 - self.rate).abs() > 0.5 {
            return Some(HashSet::new());
        }
        Some(
            self.shadow
                .iter()
                .filter_map(|(&key, (id, ch, active))| {
                    (*active && soundcraft_mix::hosted_slot_identity(latest, key.0, key.1) == Some((id.as_str(), *ch))).then_some(key)
                })
                .collect(),
        )
    }

    pub(crate) fn forget(&mut self, key: (TrackId, usize)) {
        self.shadow.remove(&key);
        self.deferred_edits.remove(&key);
        self.states.remove(&key);
        self.refused.remove(&key);
        if let Some(mut e) = self.editors.remove(&key) {
            e.close();
        }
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
}

fn insert_value(session: Option<&Session>, (track, slot): (TrackId, usize), id: &str) -> Option<u32> {
    Some(session?.track(track)?.mixer.inserts.get(slot)?.as_ref()?.params.get(id)?.to_bits())
}

impl Side {
    pub(crate) fn idle_editors(&mut self, current: Option<&Session>) -> Vec<EditorEdit> {
        let allowed = self.permitted_slots();
        let document = current;
        let current = current.or(self.latest.as_deref()).or(self.admitted.as_deref());
        let admitted = self.admitted.as_deref();
        let mut out = Vec::new();
        for (&key, editor) in &mut self.editors {
            let changes = editor.idle();
            if self.closed {
                self.deferred_edits.remove(&key);
                continue;
            }
            let present = document.is_none_or(|doc| {
                self.shadow.get(&key).is_some_and(|(id, ch, active)| {
                    *active
                        && (doc.sample_rate.as_f64() as f32 - self.rate).abs() <= 0.5
                        && soundcraft_mix::hosted_slot_identity(doc, key.0, key.1) == Some((id.as_str(), *ch))
                })
            });
            if present && allowed.as_ref().is_none_or(|slots| slots.contains(&key)) {
                let deferred = self.deferred_edits.remove(&key).into_iter().flatten().filter_map(|edit| {
                    (insert_value(current, key, &edit.id) == edit.previous && !changes.iter().any(|(id, _)| *id == edit.id))
                        .then_some((edit.id, edit.value))
                });
                out.extend(deferred.chain(changes.iter().cloned()).map(|(id, v)| (key.0, key.1, id, v)));
            } else if !changes.is_empty() {
                let saved = self.deferred_edits.entry(key).or_default();
                for (id, value) in changes {
                    if let Some(prior) = saved.iter().position(|old| old.id == id) {
                        saved.remove(prior);
                    }
                    let previous = insert_value(admitted, key, &id);
                    saved.push(DeferredEdit { id, value, previous });
                }
            }
        }
        out
    }

    pub(crate) fn capture_states(&mut self) -> PluginStates {
        let allowed = self.permitted_slots();
        self.states
            .iter_mut()
            .filter(|(k, _)| !self.refused.contains(*k) && allowed.as_ref().is_none_or(|a| a.contains(*k)))
            .filter_map(|(&(t, slot), r)| Some((t, slot, r.save_state()?)))
            .collect()
    }

    pub(crate) fn changed_states(&mut self) -> Vec<(TrackId, usize)> {
        let allowed = self.permitted_slots();
        self.editors
            .iter_mut()
            .filter(|(k, _)| allowed.as_ref().is_none_or(|a| a.contains(*k)))
            .filter_map(|(k, e)| e.state_changed().then_some(*k))
            .collect()
    }

    pub(crate) fn capture_states_of(&mut self, slots: &[(TrackId, usize)]) -> PluginStates {
        let allowed = self.permitted_slots();
        self.states
            .iter_mut()
            .filter(|(k, _)| !self.refused.contains(*k) && slots.contains(k) && allowed.as_ref().is_none_or(|a| a.contains(*k)))
            .filter_map(|(&(t, slot), r)| Some((t, slot, r.save_state()?)))
            .collect()
    }

    /// A plugin that marks its state changed while it loads or restores it hasn't changed.
    pub(crate) fn add_editor(&mut self, key: (TrackId, usize), mut e: Box<dyn PluginEditor>) {
        let _ = e.state_changed();
        self.deferred_edits.remove(&key);
        self.editors.insert(key, e);
    }

    pub(crate) fn open_editor(&mut self, key: (TrackId, usize)) -> Result<(), String> {
        if self.permitted_slots().is_some_and(|a| !a.contains(&key)) {
            return Err("this plugin has no editor (or it is not loaded)".to_string());
        }
        let e = self.editors.get_mut(&key).ok_or_else(|| "this plugin has no editor (or it is not loaded)".to_string())?;
        e.open()?;
        self.refused.remove(&key);
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn prepare(&mut self, s: &Session) -> Vec<PreparedInstance> {
        let plan = self.plan(s);
        self.install_shadow(plan.rate, plan.keep, plan.handles);
        plan.instances
    }

    fn plan(&self, s: &Session) -> PreparedSlots {
        let rate = s.sample_rate.as_f64() as f32;
        let same_rate = (rate - self.rate).abs() <= 0.5;
        let mut plan = PreparedSlots { rate, keep: HashSet::new(), handles: Vec::new(), instances: Vec::new() };
        for spec in soundcraft_mix::instance_specs(s) {
            let key = (spec.track, spec.slot);
            if same_rate && self.shadow.get(&key).is_some_and(|(id, ch, _)| *id == spec.id && *ch == spec.ch) {
                plan.keep.insert(key);
                continue;
            }
            let mut handles = SlotHandles { key, id: spec.id.clone(), ch: spec.ch, editor: None, state: None, refused: false, active: false };
            if let Some(soundcraft_mix::NewInstance { mut plugin, refused_state }) =
                soundcraft_mix::create_instance(&spec.id, spec.state.as_deref(), rate, BLOCK, spec.ch)
            {
                handles.editor = plugin.editor();
                handles.state = plugin.state_reader();
                handles.refused = refused_state;
                handles.active = true;
                plan.instances.push(PreparedInstance { track: spec.track, slot: spec.slot, id: spec.id, ch: spec.ch, plugin });
            }
            plan.handles.push(handles);
        }
        plan
    }

    fn install_shadow(&mut self, rate: f32, keep: HashSet<(TrackId, usize)>, handles: Vec<SlotHandles>) {
        let stale: Vec<_> = self.shadow.keys().filter(|k| !keep.contains(k)).copied().collect();
        for key in stale {
            self.forget(key);
        }
        self.rate = rate;
        for slot in handles {
            self.shadow.insert(slot.key, (slot.id, slot.ch, slot.active));
            if let Some(editor) = slot.editor {
                self.add_editor(slot.key, editor);
            }
            if let Some(state) = slot.state {
                self.states.insert(slot.key, state);
            }
            if slot.refused {
                self.refused.insert(slot.key);
            }
        }
    }
}

struct PreparedSlots {
    rate: f32,
    keep: HashSet<(TrackId, usize)>,
    handles: Vec<SlotHandles>,
    instances: Vec<PreparedInstance>,
}

struct SlotHandles {
    key: (TrackId, usize),
    id: String,
    ch: usize,
    editor: Option<Box<dyn PluginEditor>>,
    state: Option<Box<dyn PluginStateReader>>,
    refused: bool,
    active: bool,
}

/// ITU stereo fold-down gains for each main channel of a session.
fn fold_gains(s: &Session) -> [(f32, f32); MAX_CHANNELS] {
    let mut g = [(0.0, 0.0); MAX_CHANNELS];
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
mod publication_tests {
    use super::*;
    use crate::{AtomicI64, AtomicU8, AtomicU64, Mutex, channel, sync_channel};

    fn content(name: &str, sample: f32) -> Arc<Session> {
        use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId};
        let mut session = Session::new(name, soundcraft_time::SampleRate::new(48_000).unwrap());
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let clip = session.new_clip_id();
        session
            .pool
            .insert(SourceId(1), Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![sample; 1024]] })));
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, SourceId(1), 0, 0, 1024));
        Arc::new(session)
    }

    #[test]
    fn short_selection_waits_for_a_coalesced_session_and_renders_no_old_audio() {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            starting: AtomicU64::new(1),
            start_position: AtomicI64::new(0),
            record_phase: AtomicU8::new(RECORD_IDLE),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let (tx, rx) = channel();
        let (returns, returned) = sync_channel(1);
        let mut state = AudioState::new(rx, Arc::clone(&shared), content("old", -0.6), 48_000.0, returns);
        let publications = state.publication_sender();
        let mut side = Side::new(48_000.0, returned);
        side.revision = 1;
        side.latest = Some(content("outstanding", -0.8));
        assert_eq!(side.publish_latest(&tx, &publications), Ok(true));
        side.revision = 2;
        side.latest = Some(content("required", 0.2));
        assert_eq!(side.publish_latest(&tx, &publications), Ok(false));
        tx.send(Cmd::Start(Start { serial: 1, record: None, revision: 2, from: 0, end: Some(64), looped: None })).unwrap();

        let mut out = [1.0f32; 128];
        state.fill(&mut out, 2);
        assert_eq!(state.installed_revision, 1);
        assert!(out.iter().all(|v| *v == 0.0), "no audio from the stale publication");
        assert_eq!(shared.starting.load(Ordering::Acquire), 1);
        assert!(!state.playing);

        // Undo supersedes the queued revision before it was prepared. The approved newer
        // publication becomes the first snapshot this selection can render.
        side.revision = 3;
        side.latest = Some(content("newer", 0.7));
        assert_eq!(side.publish_latest(&tx, &publications), Ok(true));
        state.fill(&mut out, 2);
        assert_eq!(state.installed_revision, 3);
        assert_eq!(shared.starting.load(Ordering::Acquire), 0);
        assert!(out.iter().all(|v| *v > 0.4), "the 64-frame selection came from the latest PCM: {out:?}");
        state.fill(&mut out, 2);
        assert!(out.iter().all(|v| *v == 0.0), "the selection still ends at frame 64");
    }

    #[test]
    fn recorded_input_begins_with_current_backing_and_cancelled_starts_capture_nothing() {
        use std::path::{Path, PathBuf};
        fn part(path: &Path, index: usize) -> PathBuf {
            path.with_extension(format!("{index}.wav"))
        }
        for (tag, cancel, connect) in [("live", false, true), ("cancelled", true, true), ("failed", false, false)] {
            let shared = Arc::new(Shared {
                position: AtomicI64::new(0),
                playing: AtomicBool::new(false),
                starting: AtomicU64::new(1),
                start_position: AtomicI64::new(0),
                record_phase: AtomicU8::new(RECORD_PENDING),
                speed: AtomicU32::new(1000),
                meters: Mutex::new(MeterSnapshot::default()),
                output_latency: Default::default(),
            });
            let (tx, rx) = channel();
            let (returns, returned) = sync_channel(1);
            let mut state = AudioState::new(rx, Arc::clone(&shared), content("old", -0.5), 48_000.0, returns);
            let publications = state.publication_sender();
            let mut recorder = record::Recorder::test_input();
            let wav = std::env::temp_dir().join(format!("soundcraft-record-publication-{tag}-{}.wav", std::process::id()));
            let _ = std::fs::remove_file(&wav);
            recorder.arm_waiting(vec![(TrackId(1), vec![0], wav.clone())], record::TakeFiles { samples: u64::MAX, part }).unwrap();
            if connect {
                tx.send(Cmd::Input(Arc::clone(&recorder.monitor))).unwrap();
            }
            tx.send(Cmd::Start(Start { serial: 1, record: Some(true), revision: 2, from: 0, end: None, looped: None })).unwrap();
            let mut out = [1.0f32; 128];
            state.fill(&mut out, 2);
            recorder.deliver_test_samples(&[-0.75; 64]);
            assert!(out.iter().all(|x| *x == 0.0));
            assert!(!state.recording);
            if cancel {
                tx.send(Cmd::Stop).unwrap();
            }
            let mut update = Publication::new(content("backing", 0.7), Vec::new());
            update.revision = 2;
            assert!(publications.try_send(update).is_ok());
            tx.send(Cmd::InstallPublication).unwrap();
            state.fill(&mut out, 2);
            assert!(returned.try_recv().is_ok());
            recorder.deliver_test_samples(&[0.375; 64]);
            let (takes, problem) = recorder.finish();
            assert_eq!(problem, None);
            if cancel || !connect {
                assert!(takes.is_empty());
                assert!(out.iter().all(|x| *x == 0.0));
                assert!(!state.recording && !state.playing);
                assert_eq!(shared.starting.load(Ordering::Acquire), 0);
            } else {
                assert!(state.recording && shared.record_phase.load(Ordering::Acquire) == RECORD_ACCEPTED);
                assert!(out.iter().all(|x| *x > 0.4));
                let take = craft_audio::decode(&std::fs::read(&takes[0].1).unwrap(), None).unwrap().1;
                assert_eq!(take.channels, vec![vec![0.375; out.len() / 2]]);
            }
            let _ = std::fs::remove_file(wav);
        }
    }

    #[test]
    fn stop_cancels_waiting_play_and_locate_is_serviced_before_the_snapshot_arrives() {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            starting: AtomicU64::new(1),
            start_position: AtomicI64::new(0),
            record_phase: AtomicU8::new(RECORD_IDLE),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let (tx, rx) = channel();
        let (returns, returned) = sync_channel(1);
        let mut state = AudioState::new(rx, Arc::clone(&shared), content("old", -0.6), 48_000.0, returns);
        let publications = state.publication_sender();
        tx.send(Cmd::Start(Start { serial: 1, record: None, revision: 1, from: 0, end: Some(64), looped: None })).unwrap();
        tx.send(Cmd::Locate(37)).unwrap();
        let mut out = [1.0f32; 128];
        state.fill(&mut out, 2);
        assert_eq!(state.pos, 37);
        assert_eq!(state.pending_start.unwrap().from, 37);
        tx.send(Cmd::Stop).unwrap();
        state.fill(&mut out, 2);
        assert!(state.pending_start.is_none());
        assert_eq!(shared.starting.load(Ordering::Acquire), 0);
        let mut update = Publication::new(content("required", 0.8), Vec::new());
        update.revision = 1;
        assert!(publications.try_send(update).is_ok());
        tx.send(Cmd::InstallPublication).unwrap();
        state.fill(&mut out, 2);
        assert!(out.iter().all(|v| *v == 0.0));
        assert_eq!(state.pos, 37, "a cancelled start cannot reset the playhead");
        assert!(returned.try_recv().is_ok());
    }

    #[test]
    fn compatible_publication_keeps_unheard_pcm_but_new_rate_discards_it() {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            starting: AtomicU64::new(0),
            start_position: AtomicI64::new(0),
            record_phase: AtomicU8::new(RECORD_IDLE),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let (tx, rx) = channel();
        let (returns, returned) = sync_channel(1);
        let original = Arc::new(Session::new("Test", soundcraft_time::SampleRate::new(48_000).unwrap()));
        let mut state = AudioState::new(rx, shared, Arc::clone(&original), 48_000.0, returns);
        let publications = state.publication_sender();
        state.pending_len = 32;
        state.read = 5.5;
        state.pending[0][5] = 0.25;

        let compatible = Session { name: "metadata only".into(), ..(*original).clone() };
        assert!(publications.try_send(Publication::new(Arc::new(compatible), Vec::new())).is_ok());
        tx.send(Cmd::InstallPublication).unwrap();
        state.drain();
        assert_eq!((state.pending_len, state.read, state.pending[0][5]), (32, 5.5, 0.25));
        assert!(returned.try_recv().unwrap().old_pending.is_none());

        let new_rate = Session { sample_rate: soundcraft_time::SampleRate::new(44_100).unwrap(), ..(*original).clone() };
        assert!(publications.try_send(Publication::new(Arc::new(new_rate), Vec::new())).is_ok());
        tx.send(Cmd::InstallPublication).unwrap();
        state.drain();
        assert_eq!((state.pending_len, state.read), (0, 0.0));
        let p = returned.try_recv().unwrap();
        assert!(p.old_pending.is_some() && p.old_mix.is_some());
    }

    #[test]
    fn publication_backpressure_does_not_block_transport_or_drop_the_old_session() {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            starting: AtomicU64::new(0),
            start_position: AtomicI64::new(0),
            record_phase: AtomicU8::new(RECORD_IDLE),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let initial = Arc::new(Session::default());
        let weak = Arc::downgrade(&initial);
        let (tx, rx) = channel();
        let (returns, returned) = sync_channel(1);
        returns.send(Publication::new(Arc::new(Session::default()), Vec::new())).unwrap();
        let mut state = AudioState::new(rx, Arc::clone(&shared), initial, 48_000.0, returns);
        let publications = state.publication_sender();
        let mut out = [0.0; 64];

        let first = Session { name: "first snapshot".into(), ..Session::default() };
        assert!(publications.try_send(Publication::new(Arc::new(first), Vec::new())).is_ok());
        tx.send(Cmd::InstallPublication).unwrap();
        state.fill(&mut out, 2);
        assert_eq!(state.session.name, "first snapshot");
        assert!(weak.upgrade().is_some(), "the full return must retain the displaced session");

        let last = Session { name: "last snapshot".into(), ..Session::default() };
        assert!(publications.try_send(Publication::new(Arc::new(last), Vec::new())).is_ok());
        tx.send(Cmd::InstallPublication).unwrap();
        tx.send(Cmd::Stop).unwrap();
        tx.send(Cmd::Locate(777)).unwrap();
        state.fill(&mut out, 2);
        assert_eq!(state.session.name, "first snapshot");
        assert_eq!(state.pos, 777);
        assert!(!shared.playing.load(Ordering::Relaxed));

        drop(returned.try_recv().unwrap());
        state.fill(&mut out, 2);
        assert_eq!(state.session.name, "last snapshot");
        drop(returned.try_recv().unwrap());
        assert!(weak.upgrade().is_none(), "the control thread collected the displaced session");
    }
}
