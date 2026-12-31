//! Tracks rendered ahead of the audio thread, on helper threads.
//!
//! A track that needs no live input has its source and inserts (its clips or instrument, trim and
//! plug-ins) rendered a few blocks ahead by a helper, into a small ring of blocks (a *lane*). The
//! audio thread takes the block it needs from the ring and does the rest itself, as before: solo,
//! mute, fader, pan, sends, delay compensation, auxes and masters. So those are heard at once.
//!
//! The audio thread never waits for a helper. A plug-in's state exists once, so whoever renders a
//! track holds its [`Back`]; both sides only ever *try* to take it:
//! - the ring has the block: it is copied;
//! - the ring is empty and nobody holds the track: the audio thread renders it, as it does today;
//! - the ring is empty and a helper is in the middle of that track: the audio thread does the
//!   other tracks first and tries again, for as long as the block has time to spare
//!   ([`MixEngine::set_ahead_patience`]). If the helper still has it then, the track fades out for
//!   that block, counted in [`AheadStats::missed`], and back in when it returns. The other tracks
//!   play on, and the block is on time.
//!
//! A track that a helper keeps for [`GIVE_UP_SECONDS`] ends all of this: the audio thread takes every
//! other track back and renders alone until the host starts the helpers again
//! ([`MixEngine::stopped_answering`]). An edit of the tracks or plug-ins then no longer waits for that
//! helper, and the track stays silent until the engine starts again.
//!
//! Time in a lane is counted in frames rendered since the engine started ([`Back::at`]), not in
//! timeline positions, so a loop that comes round to the same place is not taken for the past.
//! Audio in the ring is dropped only when playback is reset or jumps where the loop did not say.

use super::helper_priority::Raise;
use super::live_midi::{Audition, LiveMidi, midi_thru};
use super::send_automation::{PreparedSendSession, SignalAge, TrackValidity};
use super::strip::{ArmedInput, Block, LiveInput, Strip, process_source};
use super::{BusBuf, BusId, MixEngine, PluginFailures, Range, Samples, Session, Track, TrackId, TrackKind, is_live};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant};

/// Tracks that can be rendered ahead; the ones after that stay on the audio thread.
const LANES: usize = 256;

/// Length of the fades around a block a track missed.
const DECLICK: usize = 64;

/// How long a track may be missing before its helper counts as one that no longer answers.
const GIVE_UP_SECONDS: f64 = 0.5;

/// Settings that can wait to be sent again. A plug-in that refuses more at once keeps its own.
const RESENDS: usize = 256;

/// Room for sessions the lanes have let go of. Each is kept once, so this many never wait.
const OLD_SESSIONS: usize = 64;

/// How much of the longest rest of a block still counts one block later.
const REST_KEPT: f64 = 0.95;

/// The longest the control thread waits for the helpers to answer or to end. One that hangs in a plug-in
/// is left to itself.
const HELPER_LIMIT: Duration = Duration::from_secs(1);

/// How to render ahead ([`MixEngine::start_ahead`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AheadConfig {
    /// Helper threads. 0 renders everything on the audio thread.
    pub helpers: usize,
    /// Blocks a track is rendered ahead of the one that plays, at least 1.
    pub blocks: usize,
}

/// What became of the blocks of the tracks that render ahead, since the start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AheadStats {
    /// Track blocks that were ready.
    pub ready: u64,
    /// Track blocks the audio thread rendered itself.
    pub fell_back: u64,
    /// Track blocks that came while the audio thread had time to spare for them.
    pub waited: u64,
    /// Track blocks that faded to silence: a helper was in the middle of the track all the while. Each is a gap that
    /// can be heard, as when the whole block is late. A track that hangs is not counted here any more.
    pub missed: u64,
}

/// One rendered block, before the mute and the fader.
struct Slot {
    epoch: u64,
    at: u64,
    frames: usize,
    buf: Vec<Vec<f32>>,
    meta: Meta,
}

/// What a rendered block says besides its audio.
#[derive(Clone, Copy, Default)]
struct Meta {
    latency: usize,
    gr: f32,
    pre_age: SignalAge,
    post_age: SignalAge,
    failures: PluginFailures,
    /// Seconds it took to render.
    spent: f32,
}

impl Meta {
    fn of(st: &Strip) -> Self {
        Meta { latency: st.latency, gr: st.gr, pre_age: st.send_pre_age, post_age: st.send_post_age, failures: st.failures, spent: st.spent }
    }

    /// `share`: how much of the block is used now.
    fn give(self, st: &mut Strip, share: f32) {
        st.latency = self.latency;
        st.gr = self.gr;
        st.send_pre_age = self.pre_age;
        st.send_post_age = self.post_age;
        st.failures = self.failures;
        // A block put together from two has the cost of both.
        st.spent += self.spent * share;
    }
}

/// Everything needed to render the next block of a track. Whoever has it locked renders it.
struct Back {
    strip: Strip,
    session: Option<Arc<Session>>,
    track: TrackId,
    epoch: u64,
    /// The track is to be reset before its next block. Whoever renders that does it: it can take
    /// longer than the block.
    reset: bool,
    /// The next block: where on the timeline, and in frames since the engine started.
    pos: Samples,
    at: u64,
    /// Where the last rendered block ended on the timeline: another place is a jump.
    last_end: Samples,
    /// Where playback last started or jumped to: automation is not read before it.
    start: Samples,
    quantum: usize,
    looped: Option<Range>,
    end: Option<Samples>,
    recording: bool,
    /// What a block of the track takes to render: the most of the last ones.
    takes: Duration,
}

struct Lane {
    /// A track's source is in `back`, for the helpers to render.
    active: AtomicBool,
    /// The audio thread wants the track back: helpers leave it alone.
    held: AtomicBool,
    back: Mutex<Back>,
    /// Single producer (who holds `back`), single consumer (the audio thread). A slot's lock is
    /// never contended: the counters keep the two apart.
    slots: Box<[Mutex<Slot>]>,
    written: AtomicU64,
    read: AtomicU64,
}

/// Locks without waiting.
fn take<T>(m: &Mutex<T>) -> Option<MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

impl Back {
    fn new() -> Self {
        Back {
            strip: Strip::new(),
            session: None,
            track: TrackId(0),
            epoch: 0,
            reset: false,
            pos: 0,
            at: 0,
            last_end: 0,
            start: 0,
            quantum: 0,
            looped: None,
            end: None,
            recording: false,
            takes: Duration::ZERO,
        }
    }

    /// Frames of the next block a helper may render, 0 at the end of playback. Goes round the loop
    /// exactly as the player does.
    fn next_frames(&mut self) -> usize {
        if let Some(l) = self.looped {
            if self.pos >= l.end {
                self.pos = l.start;
            }
            return self.quantum.min(usize::try_from((l.end - self.pos).max(1)).unwrap_or(usize::MAX));
        }
        match self.end {
            Some(e) => self.quantum.min(usize::try_from((e - self.pos).max(0)).unwrap_or(usize::MAX)),
            None => self.quantum,
        }
    }

    /// Renders the next `frames` into `self.strip.buf`.
    fn render(&mut self, frames: usize, no_busses: &HashMap<BusId, BusBuf>) -> bool {
        let Some(s) = self.session.clone() else { return false };
        let Some(t) = s.track(self.track) else { return false };
        let began = Instant::now();
        if std::mem::take(&mut self.reset) {
            self.strip.reset();
        }
        if self.pos != self.last_end {
            silence_notes(&mut self.strip);
            self.start = self.pos;
        }
        self.strip.clip_fx.retain(|&clip, _| super::clips::stored_clip_fx_params(&s, clip).is_some());
        const NO_MIDI: &[LiveMidi] = &[];
        const NO_AUDITION: &[Audition] = &[];
        let live = LiveInput {
            input: &[],
            midi: NO_MIDI,
            ports: None,
            midi_lost: 0,
            direct_monitor_available: false,
            audition: NO_AUDITION,
            audition_lost: false,
            monitor_only: false,
            recording: self.recording,
            // Only tracks that are not record-enabled get here: nothing they do depends on it.
            armed_input: ArmedInput::Clips,
            // Only tracks that hear a bus read it, and those stay on the audio thread.
            bus_pos: self.pos,
        };
        process_source(&s, t, &mut self.strip, no_busses, &live, Block { pos: self.pos, start: Some(self.start), frames, soloed_out: false });
        self.pos = self.pos.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        self.last_end = self.pos;
        self.at += frames as u64;
        self.strip.note_started();
        let took = began.elapsed();
        self.strip.spent = took.as_secs_f32();
        self.takes = took.max(self.takes.mul_f64(REST_KEPT));
        true
    }
}

/// What a jump on the timeline does to an instrument (as `begin_block` does for the others).
fn silence_notes(st: &mut Strip) {
    if let Some(i) = &mut st.instrument {
        i.plugin.all_notes_off();
    }
    st.held.fill(0);
    st.chase = true;
    st.live.clear();
}

impl Lane {
    fn new(blocks: usize) -> Self {
        let slot = || Mutex::new(Slot { epoch: 0, at: 0, frames: 0, buf: Vec::new(), meta: Meta::default() });
        let lane = Lane {
            active: AtomicBool::new(false),
            held: AtomicBool::new(false),
            back: Mutex::new(Back::new()),
            slots: (0..blocks).map(|_| slot()).collect(),
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
        };
        // On macOS a lock takes its memory when it is first taken: here, and not on the audio thread.
        drop(take(&lane.back));
        lane.slots.iter().for_each(|s| drop(take(s)));
        lane
    }

    fn slot(&self, n: u64) -> Option<&Mutex<Slot>> {
        let i = usize::try_from(n % (self.slots.len().max(1) as u64)).ok()?;
        self.slots.get(i)
    }

    fn filled(&self) -> usize {
        let (w, r) = (self.written.load(Ordering::Acquire), self.read.load(Ordering::Acquire));
        usize::try_from(w.saturating_sub(r)).unwrap_or(usize::MAX)
    }

    fn wants_more(&self) -> bool {
        self.active.load(Ordering::Acquire) && !self.held.load(Ordering::Acquire) && self.filled() < self.slots.len()
    }

    /// A helper renders one block ahead. False when there was nothing to do or the track is taken.
    /// Nor when the track is still where playback was before a jump (`now`): what it makes there is thrown away, and
    /// the audio thread, which has to tell it where playback is, would find it busy again and again.
    /// Nor when the track lately took longer than `spare`.
    fn advance(&self, now: &Now, no_busses: &HashMap<BusId, BusBuf>, spare: Option<Duration>) -> bool {
        let Some(mut back) = take(&self.back) else { return false };
        if !self.wants_more() || now.is_past(&back) || spare.is_some_and(|spare| back.takes > spare) {
            return false;
        }
        let frames = back.next_frames();
        if frames == 0 {
            return false;
        }
        let (epoch, at) = (back.epoch, back.at);
        // Counted in blocks, as on the audio thread: both write the clock that tells which files still play.
        super::stream::set_render_round(now.round.load(Ordering::Acquire) + 1 + self.filled() as u64);
        if !back.render(frames, no_busses) {
            return false;
        }
        let w = self.written.load(Ordering::Relaxed);
        let Some(mut slot) = self.slot(w).and_then(take) else { return false };
        slot.epoch = epoch;
        slot.at = at;
        slot.frames = frames;
        slot.meta = Meta::of(&back.strip);
        for (d, src) in slot.buf.iter_mut().zip(&back.strip.buf) {
            copy_part(d, 0, src, 0, frames);
        }
        drop(slot);
        self.written.store(w + 1, Ordering::Release);
        true
    }
}

fn copy_part(dst: &mut [f32], to: usize, src: &[f32], from: usize, n: usize) {
    if let (Some(d), Some(s)) = (dst.get_mut(to..to + n), src.get(from..from + n)) {
        d.copy_from_slice(s);
    }
}

/// Where playback is, for the helpers.
struct Now {
    epoch: AtomicU64,
    at: AtomicU64,
    /// The audio thread's hint round.
    round: AtomicU64,
}

impl Now {
    /// Whether the track's next block belongs before a reset or a jump, or its time has begun.
    fn is_past(&self, back: &Back) -> bool {
        back.epoch != self.epoch.load(Ordering::Acquire) || back.at < self.at.load(Ordering::Acquire)
    }
}

struct Shared {
    now: Now,
    lanes: Box<[Lane]>,
    /// Lanes in use are below this.
    used: AtomicUsize,
    quit: AtomicBool,
    /// Each helper, and whether it sleeps because there was nothing to do.
    helpers: OnceLock<Vec<(Thread, AtomicBool)>>,
    /// Counts the times the audio thread asked for more.
    asked: AtomicU64,
}

impl Shared {
    /// The audio thread has taken blocks: there is work.
    fn ask(&self) {
        // Either this then finds the helper asleep, or the helper sees in `rest` that it was asked.
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.wake_one();
    }

    /// Wakes one helper that sleeps, if there is work for it; it wakes the next. So the audio thread's part takes as
    /// long with many helpers as with one, and helpers that are not needed sleep on.
    fn wake_one(&self) {
        let mut asleep = self.helpers.get().into_iter().flatten();
        if self.has_work()
            && let Some((t, _)) = asleep.find(|(_, asleep)| asleep.swap(false, Ordering::SeqCst))
        {
            t.unpark();
        }
    }

    fn has_work(&self) -> bool {
        self.lanes.iter().take(self.used.load(Ordering::Acquire)).any(Lane::wants_more)
    }

    /// Helper `me` sleeps until it is woken, unless the audio thread has asked since it was at `asked`.
    fn rest(&self, me: usize, asked: u64) {
        let asleep = self.helpers.get().and_then(|h| h.get(me)).map(|(_, asleep)| asleep);
        asleep.into_iter().for_each(|a| a.store(true, Ordering::SeqCst));
        if self.asked.load(Ordering::SeqCst) == asked {
            std::thread::park_timeout(Duration::from_millis(50));
        }
        asleep.into_iter().for_each(|a| a.store(false, Ordering::SeqCst));
    }

    /// Renders until every ring is full, the emptiest first.
    fn fill(&self, no_busses: &HashMap<BusId, BusBuf>) {
        loop {
            let used = self.used.load(Ordering::Acquire);
            let depth = self.lanes.first().map_or(0, |l| l.slots.len());
            let mut did = false;
            for level in 0..depth {
                for l in self.lanes.iter().take(used) {
                    if self.quit.load(Ordering::Relaxed) {
                        return;
                    }
                    if l.wants_more() && l.filled() <= level {
                        did |= l.advance(&self.now, no_busses, None);
                    }
                }
                if did {
                    break;
                }
            }
            if !did {
                return;
            }
        }
    }
}

/// The engine's side of rendering ahead.
pub(crate) struct Ahead {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    /// The session the engine renders. A new one with other tracks or plug-ins waits here until
    /// every helper has let go of its track: the edit waits, not the audio.
    session: Option<Arc<Session>>,
    /// Sessions let go of, for the host to drop off the audio thread.
    pub(crate) old: Vec<Arc<Session>>,
    no_busses: HashMap<BusId, BusBuf>,
    epoch: u64,
    /// The epoch of the last block.
    at_epoch: u64,
    /// Where a jump went whose first block is being made ready.
    primed: Option<Samples>,
    /// The block being rendered: in frames since the start, on the timeline, and its length.
    at: u64,
    pos: Samples,
    quantum: usize,
    recording: bool,
    looped: Option<Range>,
    end: Option<Samples>,
    stats: AheadStats,
    /// How long after a block began the audio thread still looks for tracks a helper has, less what the
    /// rest of the block takes. None: three quarters of the block.
    patience: Option<Duration>,
    /// What the rest of a block takes once every track is there: the most of the last blocks.
    rest: Duration,
    /// When the block being rendered had its tracks.
    pulled: Instant,
    /// When the block being rendered began.
    began: Instant,
    /// Where the engine's last block ended, and where playback last started or jumped to.
    last_end: Samples,
    start: Samples,
    /// Blocks in a row that a session with other tracks or plug-ins has waited for a helper.
    refused: usize,
    /// Which plug-ins, by id, must stay on the audio thread, and so their tracks.
    keep: fn(&str) -> bool,
    /// The track whose helper no longer answers: every other track is rendered by the audio thread.
    given_up: Option<TrackId>,
    /// Settings to send again to plug-ins that are in a lane ([`MixEngine::resend_param`]).
    resend: Vec<(TrackId, usize, &'static str)>,
}

impl Ahead {
    /// Starts the helpers. Each one asks for its priority itself, on its own thread; if the system
    /// refuses any of them, all of them end again.
    fn new(cfg: AheadConfig, raise: Raise) -> Result<Self, String> {
        let blocks = cfg.blocks.max(1);
        let shared = Arc::new(Shared {
            now: Now { epoch: AtomicU64::new(1), at: AtomicU64::new(0), round: AtomicU64::new(0) },
            lanes: (0..LANES).map(|_| Lane::new(blocks)).collect(),
            used: AtomicUsize::new(0),
            quit: AtomicBool::new(false),
            helpers: OnceLock::new(),
            asked: AtomicU64::new(0),
        });
        let (tell, told) = std::sync::mpsc::channel();
        let threads = (0..cfg.helpers)
            .map(|i| {
                let sh = Arc::clone(&shared);
                let tell = tell.clone();
                std::thread::Builder::new().name(format!("sc-ahead-{i}")).spawn(move || {
                    let (_raised, answer) = match raise() {
                        Ok(r) => (Some(r), Ok(())),
                        Err(e) => (None, Err(e)),
                    };
                    let refused = answer.is_err();
                    if tell.send(answer).is_err() || refused {
                        return;
                    }
                    drop(tell);
                    // Helpers follow the audio thread's rules: nothing here may block on a disk.
                    super::mark_audio_thread();
                    let none = HashMap::new();
                    let mut passed_on = 0;
                    while !sh.quit.load(Ordering::Acquire) {
                        let asked = sh.asked.load(Ordering::SeqCst);
                        // Once each time the audio thread asks. The work may be a track another helper is in the middle
                        // of, and those with nothing to do would wake each other until it is done.
                        if asked != passed_on {
                            passed_on = asked;
                            sh.wake_one();
                        }
                        sh.fill(&none);
                        sh.rest(i, asked);
                    }
                })
            })
            .collect::<Vec<_>>();
        drop(tell);
        let mut refused = None;
        let threads: Vec<_> = threads.into_iter().filter_map(|t| t.map_err(|e| refused = Some(e.to_string())).ok()).collect();
        let _ = shared.helpers.set(threads.iter().map(|t| (t.thread().clone(), AtomicBool::new(false))).collect());
        // Until every helper has answered: then the channel has no sender left.
        let limit = Instant::now() + HELPER_LIMIT;
        loop {
            match told.recv_timeout(limit.saturating_duration_since(Instant::now())) {
                Ok(answer) => refused = refused.or(answer.err()),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    refused = refused.or_else(|| Some("a helper thread did not start in time".into()));
                    break;
                }
            }
        }
        let mut a = Ahead {
            shared,
            threads,
            session: None,
            old: Vec::with_capacity(OLD_SESSIONS),
            no_busses: HashMap::new(),
            epoch: 1,
            at_epoch: 0,
            primed: None,
            at: 0,
            pos: 0,
            quantum: 0,
            recording: false,
            looped: None,
            end: None,
            stats: AheadStats::default(),
            patience: None,
            rest: Duration::ZERO,
            pulled: Instant::now(),
            began: Instant::now(),
            last_end: 0,
            start: 0,
            refused: 0,
            keep: runs_only_here,
            given_up: None,
            resend: Vec::with_capacity(RESENDS),
        };
        match refused {
            Some(why) => {
                a.stop();
                Err(why)
            }
            None => Ok(a),
        }
    }

    fn stop(&mut self) {
        self.shared.quit.store(true, Ordering::Release);
        self.threads.iter().for_each(|t| t.thread().unpark());
        let limit = Instant::now() + HELPER_LIMIT;
        for t in self.threads.drain(..) {
            while !t.is_finished() && Instant::now() < limit {
                std::thread::sleep(Duration::from_micros(200));
            }
            // One that hangs keeps the track it is in the middle of, and ends when it is done with it.
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }

    /// Whether a plug-in of this track must stay on the audio thread.
    fn keeps(&self, t: &Track) -> bool {
        t.instrument.iter().chain(t.mixer.inserts.iter().flatten()).any(|i| (self.keep)(&i.plugin))
    }

    /// Keeps a session no lane needs any more for the host to drop, once: dropping another reference to it here frees
    /// nothing.
    fn let_go(&mut self, s: Option<Arc<Session>>) {
        if let Some(s) = s.filter(|s| !self.old.iter().any(|o| Arc::ptr_eq(o, s))) {
            self.old.push(s);
        }
    }

    /// What was rendered ahead so far belongs elsewhere.
    fn new_epoch(&mut self) {
        self.epoch += 1;
        self.shared.now.epoch.store(self.epoch, Ordering::Release);
    }

    fn lane(&self, st: &Strip) -> Option<&Lane> {
        self.shared.lanes.get(st.lane?)
    }

    /// Whether the helpers start no new block until a session that waits for them is in. Busy helpers are never all
    /// between two blocks by chance, so it would wait for as long as they are busy. Not for longer than the rings last,
    /// though: when one helper hangs, the other tracks go on.
    fn pauses(&self) -> bool {
        let depth = self.shared.lanes.first().map_or(1, |l| l.slots.len().max(1));
        (self.refused / depth).is_multiple_of(2)
    }

    /// Hands the track to the helpers, or takes it back once its ring has played out. With `pause` they don't start on
    /// it yet.
    fn place(&mut self, t: &Track, st: &mut Strip, ahead: bool, pause: bool) {
        let shared = Arc::clone(&self.shared);
        let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)) else { return };
        if st.lost {
            return;
        }
        if ahead == st.away {
            if ahead {
                lane.held.store(pause, Ordering::Release);
            }
            return;
        }
        if ahead {
            let Some(mut back) = take(&lane.back) else { return };
            st.swap_source(&mut back.strip);
            back.track = t.id;
            back.epoch = self.epoch;
            back.reset = false;
            back.pos = self.pos;
            back.last_end = self.last_end;
            back.start = self.start;
            back.at = self.at;
            // Before a helper can take it: the lane may still hold the session and the loop of an earlier playback.
            self.brief_back(&mut back, 0);
            st.away = true;
            st.gone = false;
            (st.gone_for, st.gone_since) = (0, None);
            drop(back);
            lane.held.store(pause, Ordering::Release);
            lane.active.store(true, Ordering::Release);
            return;
        }
        self.take_back(lane, st);
    }

    /// Takes the track back from the helpers, once its ring has played out and none is in the middle of it.
    fn take_back(&mut self, lane: &Lane, st: &mut Strip) {
        lane.held.store(true, Ordering::Release);
        self.drop_stale(lane);
        if lane.filled() == 0
            && let Some(mut back) = take(&lane.back)
            // Else a block arrived between the look at the ring and the lock: it plays first.
            && lane.filled() == 0
        {
            lane.active.store(false, Ordering::Release);
            if std::mem::take(&mut back.reset) || back.epoch != self.epoch {
                back.strip.reset();
            }
            st.swap_source(&mut back.strip);
            st.away = false;
            self.let_go(back.session.take());
        }
    }

    /// Whether the block that plays next is in the ring. Not one from before a jump, which a helper may have put there
    /// just now.
    fn is_ready(&self, lane: &Lane) -> bool {
        self.drop_stale(lane);
        let next = |slot: MutexGuard<'_, Slot>| slot.epoch == self.epoch && slot.at <= self.at;
        lane.filled() > 0 && lane.slot(lane.read.load(Ordering::Relaxed)).and_then(take).is_some_and(next)
    }

    /// Drops blocks from before the last reset or jump, and ones whose time has passed.
    fn drop_stale(&self, lane: &Lane) {
        while lane.filled() > 0 {
            let r = lane.read.load(Ordering::Relaxed);
            let Some(slot) = lane.slot(r).and_then(take) else { return };
            if slot.epoch == self.epoch && slot.at + slot.frames as u64 > self.at {
                return;
            }
            drop(slot);
            lane.read.store(r + 1, Ordering::Release);
        }
    }

    /// Tells the track's lane what has changed. False when a helper has it right now: the next block tells it.
    fn brief(&mut self, st: &Strip) -> bool {
        let shared = Arc::clone(&self.shared);
        let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)) else { return true };
        let Some(mut back) = take(&lane.back) else { return false };
        self.brief_back(&mut back, 0);
        true
    }

    /// [`Ahead::brief`] for a track already locked, `got` frames into the block.
    fn brief_back(&mut self, back: &mut Back, got: usize) {
        if let Some(s) = &self.session
            && back.session.as_ref().is_none_or(|b| !Arc::ptr_eq(b, s))
        {
            let old = back.session.replace(Arc::clone(s));
            self.let_go(old);
        }
        back.quantum = self.quantum;
        back.looped = self.looped;
        back.end = self.end;
        back.recording = self.recording;
        let at = self.at + got as u64;
        let reset = back.epoch != self.epoch;
        if reset {
            back.epoch = self.epoch;
            back.reset = true;
            back.start = self.pos;
        }
        // Behind when blocks went by without it (a stalled helper): go on from where playback is.
        if reset || back.at < at {
            back.at = at;
            back.pos = self.pos.saturating_add(i64::try_from(got).unwrap_or(0));
        }
    }

    /// Gets `frames` of the track into `st.buf`: from the ring, or by rendering what is missing.
    /// False when a helper is in the middle of it, or when what is missing would not be done by `until`, in time since
    /// the block began; what it got so far is in `st.got`.
    fn pull(&mut self, st: &mut Strip, frames: usize, until: Option<Duration>) -> bool {
        if st.lost {
            return false;
        }
        let shared = Arc::clone(&self.shared);
        let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)) else { return true };
        loop {
            self.drop_stale(lane);
            while st.got < frames && lane.filled() > 0 {
                let r = lane.read.load(Ordering::Relaxed);
                let Some(slot) = lane.slot(r).and_then(take) else { break };
                if slot.epoch != self.epoch {
                    // A helper finished it just now, for where playback was before a jump.
                    break;
                }
                let now = self.at + st.got as u64;
                let Some(from) = now.checked_sub(slot.at).and_then(|f| usize::try_from(f).ok()) else { break };
                let n = slot.frames.saturating_sub(from).min(frames - st.got);
                for (d, src) in st.buf.iter_mut().zip(&slot.buf) {
                    copy_part(d, st.got, src, from, n);
                }
                slot.meta.give(st, n as f32 / slot.frames.max(1) as f32);
                let used_up = from + n >= slot.frames;
                drop(slot);
                st.got += n;
                if used_up {
                    lane.read.store(r + 1, Ordering::Release);
                }
            }
            if st.got >= frames {
                self.stats.ready += 1;
                return true;
            }
            let Some(mut back) = take(&lane.back) else { return false };
            if lane.filled() > 0 {
                // It arrived between the look at the ring and the lock.
                continue;
            }
            self.brief_back(&mut back, st.got);
            if until.is_some_and(|until| self.began.elapsed() + back.takes > until) {
                return false;
            }
            // Nothing is ready, so this block is the track's next one: also when playback has just gone round the
            // loop, which the track, still at the loop's end, has not done yet.
            back.at = self.at + st.got as u64;
            back.pos = self.pos.saturating_add(i64::try_from(st.got).unwrap_or(0));
            let n = frames - st.got;
            if !back.render(n, &self.no_busses) {
                return false;
            }
            for (d, src) in st.buf.iter_mut().zip(&back.strip.buf) {
                copy_part(d, st.got, src, 0, n);
            }
            Meta::of(&back.strip).give(st, 1.0);
            st.got = frames;
            self.stats.fell_back += 1;
            return true;
        }
    }
}

/// Whether a helper has kept the track for so long that it counts as hanging: in audio, and in time, as a device
/// that catches up asks for many blocks at once.
fn hangs(st: &Strip, rate: f64) -> bool {
    st.lost || (st.gone_for as f64 >= rate * GIVE_UP_SECONDS && st.gone_since.is_some_and(|t| t.elapsed().as_secs_f64() >= GIVE_UP_SECONDS))
}

/// Fades from the track's last sample to silence in place of what is missing of the block.
fn fade_out(st: &mut Strip, frames: usize) {
    let got = st.got.min(frames);
    for (c, last) in st.buf.iter_mut().zip(&mut st.tail) {
        if let Some(x) = got.checked_sub(1).and_then(|i| c.get(i)) {
            *last = *x;
        }
        let rest = c.iter_mut().take(frames).skip(got).enumerate();
        rest.for_each(|(i, x)| *x = *last * DECLICK.saturating_sub(i + 1) as f32 / DECLICK as f32);
        *last = 0.0;
    }
    st.gone = true;
}

/// Fades back in after [`fade_out`], and remembers where the block ends.
fn arrived(st: &mut Strip, frames: usize) {
    let back = std::mem::take(&mut st.gone);
    (st.gone_for, st.gone_since) = (0, None);
    for (c, last) in st.buf.iter_mut().zip(&mut st.tail) {
        if back {
            c.iter_mut().take(frames.min(DECLICK)).enumerate().for_each(|(i, x)| *x *= i as f32 / DECLICK as f32);
        }
        *last = frames.checked_sub(1).and_then(|i| c.get(i)).copied().unwrap_or(0.0);
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether nothing live reaches this track, so it can be rendered before its time.
fn can_go_ahead(t: &Track, playing: bool, audition: &[Audition]) -> bool {
    playing && has_lane(t) && !midi_thru(t) && !audition.iter().any(|a| a.track == t.id)
}

impl MixEngine {
    /// Renders tracks ahead on helper threads in [`MixEngine::render_shared`]. Allocates
    /// and starts threads: call it before playback.
    ///
    /// Every helper gets its priority from `raise`, which is [`helper_priority`](super::helper_priority)
    /// when it matters: on a busy computer helpers without audio priority are late more often than one
    /// thread alone. So if the system refuses it, there are no helpers: the audio thread renders
    /// everything, as without this, and the reason comes back.
    pub fn start_ahead(&mut self, cfg: AheadConfig, raise: Raise) -> Result<(), String> {
        self.stop_ahead();
        self.synced = (usize::MAX, usize::MAX, usize::MAX);
        if cfg.helpers > 0 {
            self.ahead = Some(Ahead::new(cfg, raise)?);
        }
        Ok(())
    }

    /// Where playback goes round or ends, so the helpers go there too.
    pub fn set_ahead_plan(&mut self, looped: Option<Range>, end: Option<Samples>) {
        if let Some(a) = &mut self.ahead {
            a.looped = looped;
            a.end = end;
        }
    }

    /// How long after a block begins the audio thread may still look for tracks a helper is in the
    /// middle of: most of the time the block has, by the device's real deadline. What the rest of the
    /// block takes comes off it, down to a third. Zero: once, when the other tracks are done.
    pub fn set_ahead_patience(&mut self, patience: Duration) {
        if let Some(a) = &mut self.ahead {
            a.patience = Some(patience);
        }
    }

    /// Another choice of the plug-ins, by id, that run on the audio thread only: their tracks are not rendered
    /// ahead. Without it those are the VST3 and Audio Unit ones.
    pub fn keep_on_audio_thread(&mut self, keep: fn(&str) -> bool) {
        if let Some(a) = &mut self.ahead {
            a.keep = keep;
        }
    }

    /// Ends rendering ahead: waits for the helpers and takes every track back. Not for the audio
    /// thread.
    pub(crate) fn stop_ahead(&mut self) {
        let Some(mut a) = self.ahead.take() else { return };
        a.stop();
        for st in self.strips.values_mut().filter(|st| st.away) {
            st.away = false;
            if std::mem::take(&mut st.lost) {
                st.lane = None;
                continue;
            }
            if let Some(mut b) = st.lane.take().and_then(|l| a.shared.lanes.get(l)).and_then(|l| take(&l.back)) {
                st.swap_source(&mut b.strip);
            }
        }
    }

    /// [`MixEngine::ensure_synced`] with tracks out with the helpers. When one is busy it is left
    /// for the next block.
    pub(crate) fn ensure_synced_ahead(&mut self, s: &Session) {
        if !self.is_synced(s)
            && let Some(mut a) = self.ahead.take()
        {
            self.sync_ahead(&mut a, s);
            self.ahead = Some(a);
        }
    }

    /// The track a helper has kept for so long that the engine gave up on all helpers and renders alone, until
    /// [`MixEngine::start_ahead`]. That track is silent until its helper lets go of it.
    pub fn stopped_answering(&self) -> Option<TrackId> {
        self.ahead.as_ref()?.given_up
    }

    pub fn ahead_stats(&self) -> AheadStats {
        self.ahead.as_ref().map(|a| a.stats).unwrap_or_default()
    }

    /// Whether every track is as far ahead as it goes, for tests and measurements.
    pub fn ahead_settled(&self) -> bool {
        self.ahead.as_ref().is_none_or(|a| {
            a.shared.lanes.iter().all(|l| take(&l.back).is_some_and(|mut b| !l.wants_more() || a.shared.now.is_past(&b) || b.next_frames() == 0))
        })
    }

    /// The sessions the tracks rendered ahead are done with, to drop off the audio thread, in
    /// exchange for `room`: an empty list from [`MixEngine::room_for_old_sessions`].
    pub fn swap_old_sessions(&mut self, room: &mut Vec<Arc<Session>>) {
        if let Some(a) = &mut self.ahead
            && room.is_empty()
            && room.capacity() >= OLD_SESSIONS
            && !a.old.is_empty()
        {
            std::mem::swap(&mut a.old, room);
        }
    }

    /// An empty list with room for all sessions one exchange can give back.
    pub fn room_for_old_sessions() -> Vec<Arc<Session>> {
        Vec::with_capacity(OLD_SESSIONS)
    }

    /// While nothing plays: goes over to `s`, so that the session before it can be dropped now and not at the next
    /// playback.
    pub fn follow_ahead(&mut self, s: &Arc<Session>) {
        let has_it = |a: &Ahead| a.session.as_ref().is_some_and(|c| Arc::ptr_eq(c, s));
        if self.ahead.as_ref().is_none_or(has_it) || !self.is_synced(s) || self.strips.values().any(|st| st.away) {
            return;
        }
        let Some(a) = &mut self.ahead else { return };
        let old = a.session.replace(Arc::clone(s));
        a.let_go(old);
        let shared = Arc::clone(&a.shared);
        for l in shared.lanes.iter().take(shared.used.load(Ordering::Relaxed)) {
            a.let_go(take(&l.back).and_then(|mut b| b.session.take()));
        }
    }

    /// Whether the instrument of an audition was with the helpers in the last block, and so has not heard it yet. The
    /// host leaves it in [`MixEngine::audition`]: that calls the track back.
    pub fn audition_waits(&self, s: &Session, a: &Audition) -> bool {
        // A track that has no strip yet gets it once the helpers let the new session in.
        let waits = self.strips.get(&a.track).map_or_else(|| !self.is_synced(s), |st| st.away && !st.lost);
        waits && s.track(a.track).is_some_and(is_live)
    }

    /// Whether tracks are rendered ahead.
    pub fn renders_ahead(&self) -> bool {
        self.ahead.is_some()
    }

    /// Tells the lanes about the block at `pos`: the session, where playback is, which tracks they
    /// have. Returns the session to render, and whether the lanes are up to date with `s`.
    fn brief_ahead(&mut self, a: &mut Ahead, s: &Arc<Session>, pos: Samples, frames: usize) -> (Arc<Session>, bool) {
        let mut now = Arc::clone(s);
        let mut synced = true;
        if !self.is_synced(s) {
            // A host with plans of its own for the delays syncs before it installs one: a session that got in here would
            // play with the plan of the last one.
            synced = !self.path_pdc_controlled && self.sync_ahead(a, s);
            // Synced, each lane stays held until it has the new session: a helper must not render the old
            // one with the new plugins.
            if !synced && let Some(cur) = &a.session {
                now = Arc::clone(cur);
            }
        }
        if a.session.as_ref().is_none_or(|c| !Arc::ptr_eq(c, &now)) {
            let old = a.session.replace(Arc::clone(&now));
            a.let_go(old);
        }
        // A jump the loop did not announce: what was rendered ahead belongs elsewhere.
        let wrapped = a.looped.is_some_and(|l| pos == l.start && self.last_end >= l.end);
        if !self.monitor_only && pos != self.last_end && !wrapped && a.primed != Some(pos) {
            a.new_epoch();
            a.primed = Some(pos);
        }
        let playing = !self.monitor_only;
        (a.pos, a.recording) = (pos, self.recording);
        (a.last_end, a.start) = (self.last_end, self.moved_to);
        // A block cut short by the end of the loop or of playback is not the usual length.
        let stop = pos.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        if frames > a.quantum || !(a.looped.is_some_and(|l| stop == l.end) || a.end == Some(stop)) {
            a.quantum = frames;
        }
        let held = self.auditions;
        let solo = super::any_solo(&now);
        let pause = !synced && a.pauses();
        for t in now.tracks.iter().filter(|t| is_live(t)) {
            let plays_bus = self.plays_bus(&now, t);
            let Some(st) = self.strips.get_mut(&t.id) else { continue };
            // A band held soloed for listening is heard at once, so its track stays here.
            let solo_held = held.iter().flatten().any(|x| x.track == t.id);
            let ahead = a.given_up.is_none()
                && !plays_bus
                && can_go_ahead(t, playing, &self.audition)
                && !solo_held
                && !a.keeps(t)
                && !super::freeze::plays_frozen(&now, t, st, self.monitor_only, solo)
                && (st.away || !(st.live.touched() || st.live.auditioning()));
            // A reset or a jump reaches the track before it is handed over or taken back.
            if st.away && !a.brief(st) && ahead {
                continue;
            }
            let was_away = st.away;
            a.place(t, st, ahead, pause);
            if was_away && !st.away {
                super::audition_strip(t.id, st, &held);
            }
            if st.away {
                // Room in the ring for the helpers after a jump.
                a.lane(st).into_iter().for_each(|l| a.drop_stale(l));
            }
        }
        self.send_again(a, &now);
        // Nothing is ready after a start or a jump: the helpers start now.
        if a.at_epoch != a.epoch {
            a.at_epoch = a.epoch;
            a.shared.ask();
        }
        (now, synced)
    }

    /// Before the first block after a start or a jump: gets that block of every track ready, together
    /// with the helpers, for at most about `budget`. False when some are not ready: the host plays
    /// silence instead and calls this again, so playback starts a little later and not in pieces.
    pub fn prepare_ahead(&mut self, s: &Arc<Session>, pos: Samples, frames: usize, budget: Duration) -> bool {
        let Some(mut a) = self.ahead.take() else { return true };
        if a.given_up.is_some() {
            // Nothing is made ahead any more, and the track that hangs is not waited for.
            self.ahead = Some(a);
            return true;
        }
        let began = Instant::now();
        let frames = frames.min(self.max_block);
        let ready = loop {
            let (_, synced) = self.brief_ahead(&mut a, s, pos, frames);
            let mut ready = synced;
            for st in self.strips.values().filter(|st| st.away) {
                let Some(lane) = a.lane(st) else { continue };
                let spare = budget.saturating_sub(began.elapsed());
                if !a.is_ready(lane) && !spare.is_zero() {
                    lane.advance(&a.shared.now, &a.no_busses, Some(spare));
                }
                // Nothing in the ring and nothing to come: playback ends here.
                ready &= a.is_ready(lane) || take(&lane.back).is_some_and(|mut b| b.epoch == a.epoch && b.next_frames() == 0);
            }
            if ready || began.elapsed() >= budget {
                break ready;
            }
            std::hint::spin_loop();
        };
        if !ready {
            // Also after a wait for a helper, when the tracks were not theirs yet at the first look.
            a.shared.ask();
        }
        self.ahead = Some(a);
        ready
    }

    /// The block of a host that waits after [`MixEngine::prepare_ahead`]: monitored inputs are heard as while stopped,
    /// and what plays is not. Live notes and auditions wait too, as the first block played silences what sounds.
    pub fn render_held(&mut self, s: &Arc<Session>, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        let current = self.ahead.as_ref().and_then(|a| a.session.as_ref()).filter(|_| !self.is_synced(s));
        let now = Arc::clone(current.unwrap_or(s));
        let (midi, audition) = (std::mem::take(&mut self.midi), std::mem::take(&mut self.audition));
        let lost = (std::mem::take(&mut self.midi_lost), std::mem::take(&mut self.audition_lost));
        let monitor_only = std::mem::replace(&mut self.monitor_only, true);
        self.hold_sync = true;
        self.render_inner(&now, pos, frames, out, None);
        self.hold_sync = false;
        self.monitor_only = monitor_only;
        (self.midi, self.audition) = (midi, audition);
        (self.midi_lost, self.audition_lost) = lost;
    }

    /// [`MixEngine::render`], with the tracks that need no live input rendered ahead.
    pub fn render_shared(&mut self, s: &Arc<Session>, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        self.render_shared_inner(s, None, pos, frames, out);
    }

    /// [`MixEngine::render_shared`] with what [`MixEngine::render_prepared`] has made ready.
    pub fn render_shared_prepared(&mut self, prepared: &PreparedSendSession, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        self.render_shared_inner(prepared, prepared.tracks.as_deref(), pos, frames, out);
    }

    fn render_shared_inner(&mut self, s: &Arc<Session>, prepared: Option<&[TrackValidity]>, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        let Some(mut a) = self.ahead.take() else { return self.render_inner(s, pos, frames, out, prepared) };
        a.began = Instant::now();
        a.shared.now.at.store(a.at, Ordering::Release);
        a.shared.now.round.store(super::stream::render_round(), Ordering::Release);
        let frames = frames.min(self.max_block);
        let playing = !self.monitor_only;
        let (now, synced) = self.brief_ahead(&mut a, s, pos, frames);
        a.refused = if synced { 0 } else { a.refused.wrapping_add(1) };
        if playing {
            a.primed = None;
        }
        self.ahead = Some(a);
        self.hold_sync = true;
        // Made for `s`, not for the session that plays on until a helper lets an edit in.
        let prepared = prepared.filter(|_| Arc::ptr_eq(&now, s));
        self.render_inner(&now, pos, frames, out, prepared);
        self.hold_sync = false;
        if let Some(a) = &mut self.ahead
            && playing
        {
            a.at += frames as u64;
            a.rest = a.pulled.elapsed().max(a.rest.mul_f64(REST_KEPT));
        }
    }

    /// The first half of [`MixEngine::render`] for the tracks rendered ahead: gets each one's block.
    pub(crate) fn pull_ahead(&mut self, work: &mut [(usize, Strip)], frames: usize) {
        let Some(mut a) = self.ahead.take() else { return };
        let playing = !self.monitor_only;
        for (_, st) in work.iter_mut() {
            st.got = 0;
            st.spent = 0.0;
            if st.away && !playing {
                // Playback has stopped and a helper is not done with the track yet: silence, as from every other one.
                st.buf.iter_mut().chain(std::iter::once(&mut st.tail)).for_each(|c| c.fill(0.0));
                st.got = frames;
            }
            if st.away && std::mem::take(&mut st.listening) {
                st.forget_all_delay();
            }
            if st.away {
                // No frame of it is live input now, whatever its last block here was.
                st.heard = 0..0;
            }
        }
        // The tracks a helper is busy with come last: it has until then to finish them, and after
        // that while the block has time to spare, less what is still to do when they are here.
        let rate = f64::from(self.sample_rate).max(1.0);
        let patience = a.patience.unwrap_or_else(|| Duration::from_secs_f64(frames as f64 / rate * 0.75));
        // What the rest takes has to fit into the block in any case, also when that leaves no time to wait.
        let until = (patience * 4 / 3).saturating_sub(a.rest.mul_f64(1.1));
        let patience = patience.saturating_sub(a.rest.mul_f64(1.25)).max(patience / 3).min(until);
        let mut round = 0;
        loop {
            let mut missing = false;
            for (_, st) in work.iter_mut().rev().filter(|(_, st)| st.away && st.got < frames) {
                if a.pull(st, frames, (round > 0).then_some(until)) {
                    arrived(st, frames);
                    a.stats.waited += u64::from(round > 1);
                } else {
                    missing |= !hangs(st, rate);
                }
            }
            if !missing || (round > 0 && a.began.elapsed() >= patience) {
                break;
            }
            round += 1;
            std::hint::spin_loop();
        }
        for (i, st) in work.iter_mut().filter(|(_, st)| st.away && st.got < frames) {
            fade_out(st, frames);
            // One that hangs is reported as such, not block by block.
            a.stats.missed += u64::from(!hangs(st, rate));
            st.gone_for = st.gone_for.saturating_add(frames);
            st.gone_since.get_or_insert_with(Instant::now);
            if a.given_up.is_none() && hangs(st, rate) {
                a.given_up = a.session.as_ref().and_then(|s| s.tracks.get(*i)).map(|t| t.id);
            }
        }
        // From here on this thread takes no track: the helpers have until the next block.
        a.shared.ask();
        a.pulled = Instant::now();
        self.ahead = Some(a);
    }

    /// While nothing is rendered: takes back every track no helper is in the middle of, so the host can reach their plug-ins.
    pub(crate) fn recall_ahead(&mut self) {
        let Some(a) = &mut self.ahead else { return };
        let shared = Arc::clone(&a.shared);
        for st in self.strips.values_mut().filter(|st| st.away && !st.lost) {
            if let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)) {
                a.take_back(lane, st);
            }
        }
    }

    pub(crate) fn resend_ahead(&mut self, track: TrackId, slot: usize, id: &'static str) {
        if let Some(a) = &mut self.ahead
            && a.resend.len() < a.resend.capacity()
        {
            a.resend.push((track, slot, id));
        }
    }

    /// Sends the settings that wait for it to each plug-in that no helper is using now.
    fn send_again(&mut self, a: &mut Ahead, s: &Session) {
        let shared = Arc::clone(&a.shared);
        a.resend.retain(|&(track, slot, id)| {
            let (Some(t), Some(st)) = (s.track(track), self.strips.get_mut(&track)) else { return false };
            if !st.away {
                st.send_again(t, slot, id);
                return false;
            }
            let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)).filter(|_| !st.lost) else { return false };
            let Some(mut back) = take(&lane.back) else { return true };
            back.strip.send_again(t, slot, id);
            false
        });
    }

    /// Resets the tracks that are with a helper: each is reset when it is next free.
    pub(crate) fn reset_ahead(&mut self) {
        if let Some(a) = &mut self.ahead {
            a.new_epoch();
        }
    }

    /// Takes every track back, syncs plug-ins with `s`, and gives each track a lane. False (and
    /// nothing done) while a helper is in the middle of a track. Not for one that hangs, once the engine has given up
    /// on the helpers: its track is lost to them, and the edit goes on without it.
    fn sync_ahead(&mut self, a: &mut Ahead, s: &Session) -> bool {
        a.shared.lanes.iter().for_each(|l| l.held.store(true, Ordering::Release));
        let shared = Arc::clone(&a.shared);
        let used = shared.used.load(Ordering::Relaxed);
        let mut backs: [Option<MutexGuard<'_, Back>>; LANES] = [const { None }; LANES];
        for (b, l) in backs.iter_mut().zip(shared.lanes.iter()).take(used) {
            *b = take(&l.back);
            if b.is_none() && a.given_up.is_none() {
                return false;
            }
        }
        let rate = f64::from(self.sample_rate).max(1.0);
        let taken = |st: &Strip| st.away && st.lane.and_then(|l| backs.get(l)).is_some_and(Option::is_none);
        if self.strips.values().any(|st| taken(st) && !hangs(st, rate)) {
            return false;
        }
        self.strips.values_mut().filter(|st| taken(st)).for_each(|st| st.lost = true);
        let mut swap = |strips: &mut HashMap<TrackId, Strip>| {
            for st in strips.values_mut().filter(|st| st.away && !st.lost) {
                if let Some(Some(b)) = st.lane.and_then(|l| backs.get_mut(l)) {
                    st.swap_source(&mut b.strip);
                }
            }
        };
        swap(&mut self.strips);
        let mut gone = [false; LANES];
        for lane in self.strips.iter().filter(|(id, _)| s.track(**id).is_none()).filter_map(|(_, st)| st.lane) {
            gone.iter_mut().skip(lane).take(1).for_each(|g| *g = true);
        }
        self.sync_now(s);
        swap(&mut self.strips);
        // A lane whose track is gone, or here now, would keep the last session and all its audio.
        for (i, b) in backs.iter_mut().enumerate() {
            if let Some(b) = b
                && !self.strips.values().any(|st| st.away && st.lane == Some(i))
            {
                a.let_go(b.session.take());
            }
        }
        for (lane, _) in shared.lanes.iter().zip(gone).filter(|(_, gone)| *gone) {
            lane.active.store(false, Ordering::Release);
            // The next track in this lane must not play what was made ahead for this one.
            lane.read.store(lane.written.load(Ordering::Acquire), Ordering::Release);
        }
        drop(backs);
        for t in s.tracks.iter().filter(|t| has_lane(t)) {
            let Some(ch) = self.strips.get(&t.id).map(|st| st.buf.len()) else { continue };
            if self.strips.get(&t.id).is_some_and(|st| st.lane.is_none()) {
                let taken = |i: usize| self.strips.values().any(|st| st.lane == Some(i));
                let free = (0..LANES).find(|&i| !taken(i));
                if let Some(st) = self.strips.get_mut(&t.id) {
                    st.lane = free;
                }
                if let Some(i) = free {
                    shared.used.fetch_max(i + 1, Ordering::AcqRel);
                }
            }
            let Some(st) = self.strips.get_mut(&t.id) else { continue };
            let Some(lane) = st.lane.and_then(|l| shared.lanes.get(l)) else { continue };
            st.tail.resize(ch, 0.0);
            let Some(mut back) = take(&lane.back) else { continue };
            if fits(&back.strip.buf, ch, self.max_block) {
                continue;
            }
            // What the lane had for a track of another width goes with this strip, back to the control thread.
            let mut room = st.lane_room.take().filter(|r| r.slots.len() == lane.slots.len() && fits(&r.buf, ch, self.max_block));
            if room.is_none() {
                self.offered.made_here();
                room = Some(LaneRoom::new(lane.slots.len(), ch, self.max_block));
            }
            if let Some(r) = &mut room {
                std::mem::swap(&mut back.strip.buf, &mut r.buf);
                std::mem::swap(&mut back.strip.scratch, &mut r.scratch);
                for (slot, buf) in lane.slots.iter().zip(&mut r.slots) {
                    if let Some(mut slot) = take(slot) {
                        std::mem::swap(&mut slot.buf, buf);
                        // What was made ahead is still to be heard, like after any other edit.
                        refit(&mut slot.buf, buf);
                    }
                }
            }
            st.lane_room = room;
        }
        true
    }
}

/// Copies a block into buffers for another width: a mono one into each channel, and a wider one mixed down to mono.
fn refit(to: &mut [Vec<f32>], from: &[Vec<f32>]) {
    let down = to.len() == 1;
    let share = if down { 1.0 / from.len().max(1) as f32 } else { 1.0 };
    for (c, d) in to.iter_mut().enumerate() {
        d.fill(0.0);
        for (_, src) in from.iter().enumerate().filter(|(k, _)| down || from.len() == 1 || *k == c) {
            d.iter_mut().zip(src).for_each(|(d, x)| *d += x * share);
        }
    }
}

fn fits(buf: &[Vec<f32>], ch: usize, frames: usize) -> bool {
    buf.len() == ch && buf.iter().all(|c| c.len() == frames)
}

/// The buffers a lane needs for a track. Made on the control thread with the track's strip ([`super::parts`]).
pub(crate) struct LaneRoom {
    buf: Vec<Vec<f32>>,
    scratch: Vec<f32>,
    slots: Vec<Vec<Vec<f32>>>,
}

impl LaneRoom {
    pub(crate) fn new(blocks: usize, ch: usize, frames: usize) -> Self {
        let buf = || vec![vec![0.0; frames]; ch];
        LaneRoom { buf: buf(), scratch: vec![0.0; frames], slots: (0..blocks).map(|_| buf()).collect() }
    }
}

/// VST3 plug-ins and Audio Units until real ones have been measured on helper threads: their documentation does
/// not say that blocks may come on changing threads. CLAP's does.
fn runs_only_here(plugin: &str) -> bool {
    plugin.starts_with(soundcraft_vst3_host::ID_PREFIX) || plugin.starts_with(soundcraft_au_host::ID_PREFIX)
}

/// Whether tracks of this kind can have a lane.
pub(crate) fn has_lane(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Audio | TrackKind::Instrument | TrackKind::Midi)
}

#[cfg(test)]
mod tests {
    use super::super::leave_priority;
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, Clip, SourceAudio, SourceId};

    const FRAMES: usize = 128;

    fn add_track(s: &mut Session, key: u64) {
        let src = SourceId(1000 + key);
        let audio = (0..48_000u64).map(|i| ((i * (key + 1) * 7_919) % 997) as f32 / 997.0 - 0.5).collect();
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![audio] })));
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let clip = s.new_clip_id();
        s.track_mut(id).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "c", src, 0, 0, 48_000));
    }

    fn song(tracks: u64) -> Session {
        let mut s = Session::default();
        (0..tracks).for_each(|k| add_track(&mut s, k));
        s
    }

    /// An engine whose helpers are the test itself: nothing is rendered ahead unless it calls [`Lane::advance`].
    fn engine() -> MixEngine {
        let mut m = MixEngine::new(48_000.0, 1024);
        m.ahead = Some(Ahead::new(AheadConfig { helpers: 0, blocks: 3 }, leave_priority).unwrap());
        m
    }

    fn lanes(m: &MixEngine) -> Arc<Shared> {
        Arc::clone(&m.ahead.as_ref().unwrap().shared)
    }

    fn active(shared: &Shared) -> Vec<&Lane> {
        shared.lanes.iter().filter(|l| l.active.load(Ordering::Acquire)).collect()
    }

    /// The disk reader takes a file for stopped when the round of its last block is far from the round written last, and
    /// both the helpers and the audio thread write it.
    #[test]
    fn helpers_and_the_audio_thread_count_the_same_rounds() {
        let s = Arc::new(song(2));
        let mut m = engine();
        let mut out = vec![vec![0.0; FRAMES]; 2];
        for k in 0..20 {
            m.render_shared(&s, k * FRAMES as Samples, FRAMES, &mut out);
            let here = crate::stream::render_round();
            let shared = lanes(&m);
            let helper = || {
                let made = active(&shared).iter().filter(|l| l.advance(&shared.now, &HashMap::new(), None)).count();
                (made, crate::stream::render_round())
            };
            let (made, there) = std::thread::scope(|scope| scope.spawn(helper).join().unwrap());
            assert!(made > 0, "block {k}: the helper has work");
            assert!(there.abs_diff(here) <= 3, "block {k}: the helper is at {there}, the audio thread at {here}");
        }
    }

    /// A helper must not render the old song with the new song's plug-ins.
    #[test]
    fn a_helper_leaves_a_track_alone_after_an_edit_until_it_is_told() {
        let mut s = song(3);
        let mut m = engine();
        let mut out = vec![vec![0.0; FRAMES]; 2];
        let none = HashMap::new();
        m.render_shared(&Arc::new(s.clone()), 0, FRAMES, &mut out);
        let shared = lanes(&m);
        assert!(active(&shared).iter().all(|l| l.advance(&shared.now, &none, None)), "before the edit the helpers go on");
        add_track(&mut s, 9);
        let now = Arc::new(s);
        let mut a = m.ahead.take().unwrap();
        assert!(m.sync_ahead(&mut a, &now));
        assert!(active(&shared).iter().all(|l| !l.advance(&shared.now, &none, None)), "after the edit no helper starts with the old song");
        m.brief_ahead(&mut a, &now, FRAMES as Samples, FRAMES);
        assert_eq!(active(&shared).len(), 4);
        for l in active(&shared) {
            assert!(l.advance(&shared.now, &none, None), "told about the new song they go on");
            assert!(take(&l.back).unwrap().session.as_ref().is_some_and(|b| Arc::ptr_eq(b, &now)));
        }
    }

    /// Helpers that always have something to do would keep an edit waiting for as long as they are busy.
    #[test]
    fn an_edit_waits_for_the_helpers_one_block_and_a_hanging_one_does_not_stop_the_others() {
        let mut s = song(3);
        let mut m = engine();
        let mut out = vec![vec![0.0; FRAMES]; 2];
        m.render_shared(&Arc::new(s.clone()), 0, FRAMES, &mut out);
        let shared = lanes(&m);
        add_track(&mut s, 9);
        let now = Arc::new(s);
        let busy = take(&active(&shared).first().unwrap().back).unwrap();
        let mut pos = 0;
        let mut rests = Vec::new();
        for _ in 0..12 {
            pos += FRAMES as Samples;
            m.render_shared(&now, pos, FRAMES, &mut out);
            assert!(!m.is_synced(&now));
            rests.push(active(&shared).iter().skip(1).all(|l| !l.wants_more()));
        }
        assert!(rests[0], "nobody starts a new block while the edit waits");
        assert!(rests.contains(&false), "but not for ever: {rests:?}");
        drop(busy);
        m.render_shared(&now, pos + FRAMES as Samples, FRAMES, &mut out);
        assert!(m.is_synced(&now));
    }

    /// Where a loop comes round nobody may have the block ready: then it is the loop's first one all the same.
    #[test]
    fn a_loop_goes_round_when_nothing_is_ready() {
        let s = Arc::new(song(2));
        let l = Range::new(1_000, 1_000 + 2 * FRAMES as Samples + 40);
        let (mut one, mut m) = (MixEngine::new(48_000.0, 1024), engine());
        m.set_ahead_plan(Some(l), None);
        let mut outs = [vec![vec![0.0; FRAMES]; 2], vec![vec![0.0; FRAMES]; 2]];
        let mut pos = l.start;
        for block in 0..12 {
            let n = FRAMES.min((l.end - pos) as usize);
            one.render(&s, pos, n, &mut outs[0]);
            m.render_shared(&s, pos, n, &mut outs[1]);
            assert_eq!(outs[0][0][..n], outs[1][0][..n], "block {block}");
            pos = if pos + n as Samples >= l.end { l.start } else { pos + n as Samples };
        }
    }

    /// One track that has played its first block, and the next one with a helper in the middle of that track for `ms`.
    /// `before` comes in between.
    fn with_a_busy_helper(ms: u64, before: impl FnOnce(&mut MixEngine), then: impl FnOnce(&mut MixEngine, &Arc<Session>)) {
        let s = Arc::new(song(1));
        let mut m = engine();
        m.render_shared(&s, 0, FRAMES, &mut [vec![0.0; FRAMES], vec![0.0; FRAMES]]);
        let shared = lanes(&m);
        before(&mut m);
        std::thread::scope(|threads| {
            let (tell, told) = std::sync::mpsc::channel();
            threads.spawn(move || {
                let back = take(&active(&shared).first().unwrap().back).unwrap();
                tell.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(ms));
                drop(back);
            });
            told.recv().unwrap();
            then(&mut m, &s);
        });
    }

    fn next_block(m: &mut MixEngine, s: &Arc<Session>) -> f32 {
        let mut out = vec![vec![1.0; FRAMES]; 2];
        m.render_shared(s, FRAMES as Samples, FRAMES, &mut out);
        out.iter().flatten().fold(0.0, |a, x| x.abs().max(a))
    }

    #[test]
    fn after_a_stop_a_track_that_is_with_a_helper_is_silent_and_not_a_gap() {
        for patience in [Duration::from_secs(20), Duration::ZERO] {
            let stop = |m: &mut MixEngine| {
                m.set_ahead_patience(patience);
                m.reset();
                m.monitor_only = true;
            };
            with_a_busy_helper(30, stop, |m, s| {
                assert_eq!(next_block(m, s), 0.0);
                assert_eq!(m.ahead_stats().missed, 0);
            });
        }
    }

    /// What was made ahead before a jump is not what a start waits for.
    #[test]
    fn a_start_is_not_ready_with_what_was_made_before_it() {
        let jump = |m: &mut MixEngine| {
            let shared = lanes(m);
            active(&shared).iter().for_each(|l| assert!(l.advance(&shared.now, &HashMap::new(), None)));
            m.reset();
            assert!(active(&shared).iter().all(|l| !l.advance(&shared.now, &HashMap::new(), None)), "nor is more of that made");
        };
        with_a_busy_helper(100, jump, |m, s| assert!(!m.prepare_ahead(s, 20_000, FRAMES, Duration::ZERO)));
    }

    /// The block lasts four seconds here, so the test does not depend on the computer's speed.
    #[test]
    fn a_wait_leaves_time_for_what_is_still_to_do() {
        let long = |m: &mut MixEngine| m.set_ahead_patience(Duration::from_secs(3));
        with_a_busy_helper(200, long, |m, s| assert!(next_block(m, s) > 0.0 && m.ahead_stats().missed == 0));
        let much_to_do = |m: &mut MixEngine| {
            long(m);
            m.ahead.as_mut().unwrap().rest = Duration::from_secs(4);
        };
        with_a_busy_helper(700, much_to_do, |m, s| {
            next_block(m, s);
            let still_busy = active(&lanes(m)).iter().all(|l| take(&l.back).is_none());
            assert!(still_busy && m.ahead_stats().missed == 1, "the rest takes the whole block: no wait");
        });
        let slow_track = |m: &mut MixEngine| {
            long(m);
            let shared = lanes(m);
            active(&shared).iter().for_each(|l| take(&l.back).unwrap().takes = Duration::from_secs(5));
        };
        with_a_busy_helper(200, slow_track, |m, s| {
            next_block(m, s);
            assert_eq!(m.ahead_stats().missed, 1, "the track itself takes longer than what is left");
        });
    }

    /// A track that takes long keeps one helper busy. The others can do nothing for it, so they sleep until the audio
    /// thread asks again, and don't wake each other all the while.
    #[test]
    fn helpers_sleep_while_the_only_work_is_with_another_one() {
        let s = Arc::new(song(1));
        let mut m = MixEngine::new(48_000.0, 1024);
        m.start_ahead(AheadConfig { helpers: 3, blocks: 3 }, leave_priority).unwrap();
        m.render_shared(&s, 0, FRAMES, &mut [vec![0.0; FRAMES], vec![0.0; FRAMES]]);
        let shared = lanes(&m);
        while !m.ahead_settled() {
            std::thread::yield_now();
        }
        let lane = *active(&shared).first().unwrap();
        let busy = lane.back.lock().unwrap();
        // The audio thread has taken a block.
        lane.read.fetch_add(1, Ordering::AcqRel);
        shared.ask();
        let all_asleep = || shared.helpers.get().unwrap().iter().all(|(_, asleep)| asleep.load(Ordering::SeqCst));
        let looks = 100;
        let quiet = (0..looks).filter(|_| {
            std::thread::sleep(Duration::from_millis(1));
            all_asleep()
        });
        let quiet = quiet.count();
        drop(busy);
        assert!(quiet > looks / 2, "all asleep in {quiet} of {looks} looks");
    }
}
