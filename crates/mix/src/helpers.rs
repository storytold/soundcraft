//! Realtime threads that render strips beside the audio thread, so that a heavy session has more than one processor.
//!
//! The audio thread never depends on them: it renders strips itself from the first on, and a helper takes one that nobody has
//! begun. One that wakes late, or not at all, leaves the strips to the others. At the end the audio thread waits only for
//! strips a helper is rendering at that moment. Nothing here allocates, and no lock is ever waited for in the system: what a
//! block needs is moved into [`Job`], which helpers only try to read and the audio thread takes back when they are done.
//!
//! Light sessions stay on the audio thread, where waking others would cost more than it brings.

use super::strip::{ArmedInput, Block, BusBuf, LiveInput, Strip, process_strip};
use super::{Audition, LiveMidi, MidiPorts};
use soundcraft_model::{BusId, Session};
use std::collections::HashMap;
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, TryLockError};
use std::time::{Duration, Instant};

/// Strips one round can hand out. Of a session with more, the audio thread renders the rest.
const SLOTS: usize = 256;
/// The strips' work in a block from which on the helpers take part.
const WORTH: Duration = Duration::from_micros(150);
/// How long a helper stays awake for the next round: the waves of one block follow at once.
const LINGER: Duration = Duration::from_micros(40);
/// At most this many. More share little: the longest strip and the auxes set the time.
const MOST: usize = 7;

/// A strip on its way through a round, with its track's index.
type Slot = Mutex<Option<(usize, Strip)>>;

/// What the strips of a block read, lent to the helpers by moving it here and back.
pub(crate) struct Job {
    pub(crate) session: Arc<Session>,
    pub(crate) busses: HashMap<BusId, BusBuf>,
    pub(crate) ghosts: HashMap<BusId, BusBuf>,
    pub(crate) input: Vec<Vec<f32>>,
    pub(crate) midi: Vec<LiveMidi>,
    pub(crate) ports: Option<Arc<MidiPorts>>,
    pub(crate) midi_lost: u64,
    pub(crate) audition: Vec<Audition>,
    pub(crate) audition_lost: bool,
    pub(crate) monitor_only: bool,
    pub(crate) recording: bool,
    pub(crate) cycle: Option<soundcraft_time::Range>,
    pub(crate) armed_input: ArmedInput,
    pub(crate) blk: Block,
    /// The block's hint round ([`super::stream::render_round`]), which is counted per thread.
    pub(crate) hints: u64,
}

impl Job {
    fn render(&self, i: usize, st: &mut Strip) {
        let Some(t) = self.session.tracks.get(i) else { return };
        let live = LiveInput {
            input: &self.input,
            midi: &self.midi,
            ports: self.ports.as_deref(),
            midi_lost: self.midi_lost,
            audition: &self.audition,
            audition_lost: self.audition_lost,
            monitor_only: self.monitor_only,
            recording: self.recording,
            cycle: self.cycle,
            armed_input: self.armed_input,
            ghosts: &self.ghosts,
        };
        let blk = Block { soloed_out: st.soloed_out && !st.ghost, ..self.blk };
        process_strip(&self.session, t, st, &self.busses, &live, blk);
    }
}

struct Shared {
    job: RwLock<Option<Job>>,
    slots: Box<[Slot]>,
    /// The next strip nobody has begun, and how many there are.
    next: AtomicUsize,
    count: AtomicUsize,
    /// Counts the rounds, so that a helper knows a new one.
    round: AtomicU64,
    /// Which helpers sleep and have to be woken.
    asleep: Box<[AtomicBool]>,
    /// The time the strips of the round took together, in nanoseconds.
    spent: AtomicU64,
    /// A strip panicked on a helper. The audio thread takes the panic up.
    failed: AtomicBool,
}

impl Shared {
    /// Renders strips until none is left to begin.
    fn work(&self, job: &Job) {
        loop {
            let at = self.next.fetch_add(1, AcqRel);
            if at >= self.count.load(Acquire) {
                return;
            }
            let Some(slot) = self.slots.get(at) else { return };
            // Whoever counted to `at` has the slot alone, so no lock is ever waited for.
            let Some((i, mut st)) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() else { continue };
            let began = Instant::now();
            job.render(i, &mut st);
            self.spent.fetch_add(u64::try_from(began.elapsed().as_nanos()).unwrap_or(0), Relaxed);
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((i, st));
        }
    }

    /// A helper's life.
    fn help(&self, me: usize) {
        super::mark_audio_thread();
        raise_priority();
        let mut seen = self.round.load(Acquire);
        loop {
            seen = self.next_round(me, seen);
            // Not there any more when the others were faster.
            let Ok(job) = self.job.try_read() else { continue };
            let Some(job) = job.as_ref() else { continue };
            super::stream::join_render_round(job.hints);
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.work(job))).is_err() {
                self.failed.store(true, Release);
            }
        }
    }

    /// Waits for a round after `seen`, awake for a moment and then asleep.
    fn next_round(&self, me: usize, seen: u64) -> u64 {
        let began = Instant::now();
        loop {
            let round = self.round.load(Acquire);
            if round != seen {
                return round;
            }
            if began.elapsed() < LINGER {
                std::hint::spin_loop();
                continue;
            }
            let Some(asleep) = self.asleep.get(me) else { return round };
            asleep.store(true, std::sync::atomic::Ordering::SeqCst);
            // A round that began meanwhile may not have seen the flag.
            if self.round.load(std::sync::atomic::Ordering::SeqCst) == seen {
                std::thread::park();
            }
            asleep.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// The threads. They live as long as the app.
pub(crate) struct Helpers {
    shared: Arc<Shared>,
    threads: Vec<std::thread::Thread>,
}

impl Helpers {
    /// The app's own, started at the first call. `None` where there is no processor to spare.
    pub(crate) fn of_the_app() -> Option<Arc<Helpers>> {
        static HELPERS: OnceLock<Option<Arc<Helpers>>> = OnceLock::new();
        HELPERS
            .get_or_init(|| {
                let processors = std::thread::available_parallelism().map_or(1, usize::from);
                // Half of them: the rest is for the interface, the plug-ins' own threads and the disk.
                Helpers::start((processors / 2).min(MOST).saturating_sub(usize::from(processors < 4))).map(Arc::new)
            })
            .clone()
    }

    fn start(count: usize) -> Option<Helpers> {
        let shared = Arc::new(Shared {
            job: RwLock::new(None),
            slots: std::iter::repeat_with(|| Mutex::new(None)).take(SLOTS).collect(),
            next: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
            round: AtomicU64::new(0),
            asleep: std::iter::repeat_with(|| AtomicBool::new(false)).take(count).collect(),
            spent: AtomicU64::new(0),
            failed: AtomicBool::new(false),
        });
        let start = |me: usize| {
            let shared = Arc::clone(&shared);
            let started = std::thread::Builder::new().name(format!("audio-helper-{me}")).spawn(move || shared.help(me));
            started.inspect_err(|e| log::warn!("audio helper thread: {e}")).ok().map(|t| t.thread().clone())
        };
        let threads: Vec<_> = (0..count).map_while(start).collect();
        (!threads.is_empty()).then(|| {
            log::info!("{} threads help the audio thread", threads.len());
            Helpers { shared, threads }
        })
    }

    /// Whether strips that took `spent` in the last block are worth sharing.
    pub(crate) fn worth(spent: Duration, strips: usize) -> bool {
        strips >= 2 && spent >= WORTH
    }

    /// Renders the strips `work[from..from + len]` with `job`, together with the helpers, and leaves them where they were.
    /// Gives the job back, with the time they took. Not when another audio thread is at it (a device that is being
    /// replaced): then nothing has happened.
    pub(crate) fn run(&self, work: &mut Vec<(usize, Strip)>, from: usize, len: usize, job: Job) -> (Job, Option<Duration>) {
        let shared = &*self.shared;
        let len = len.min(SLOTS);
        let hold = match shared.job.try_write() {
            Ok(hold) => Some(hold),
            Err(TryLockError::Poisoned(hold)) => Some(hold.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        let Some(mut hold) = hold.filter(|h| h.is_none()) else { return (job, None) };
        for (slot, strip) in shared.slots.iter().zip(work.drain(from..from + len)) {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(strip);
        }
        shared.next.store(0, Release);
        shared.count.store(len, Release);
        shared.spent.store(0, Relaxed);
        *hold = Some(job);
        drop(hold);
        shared.round.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // One thread can take the last strip itself.
        for (thread, asleep) in self.threads.iter().zip(&shared.asleep).take(len - 1) {
            if asleep.load(std::sync::atomic::Ordering::SeqCst) {
                thread.unpark();
            }
        }
        // A strip that panics here goes on to the caller, once nobody else has the job.
        let own = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(job) = shared.job.read().unwrap_or_else(PoisonError::into_inner).as_ref() {
                shared.work(job);
            }
        }));
        let job = take_back(shared);
        for slot in shared.slots.iter().take(len) {
            work.extend(slot.lock().unwrap_or_else(PoisonError::into_inner).take());
        }
        if let Err(why) = own {
            std::panic::resume_unwind(why);
        }
        let Some(job) = job.filter(|_| !shared.failed.swap(false, AcqRel)) else {
            std::panic::resume_unwind(Box::new("a strip panicked on a helper thread"));
        };
        // Back in their place, before those that came after them.
        if let Some(behind) = work.get_mut(from..) {
            behind.rotate_right(len);
        }
        (job, Some(Duration::from_nanos(shared.spent.load(Relaxed))))
    }
}

/// The job once no helper reads it: each has only the strip it is at left to do.
fn take_back(shared: &Shared) -> Option<Job> {
    loop {
        match shared.job.try_write() {
            Ok(mut hold) => return hold.take(),
            Err(TryLockError::Poisoned(hold)) => return hold.into_inner().take(),
            Err(TryLockError::WouldBlock) => std::hint::spin_loop(),
        }
    }
}

/// As high as the audio thread's own: it waits for the strip a helper is at.
fn raise_priority() {
    #[cfg(target_os = "linux")]
    if let Err(e) = super::raise_audio_priority() {
        log::info!("no realtime priority for an audio helper thread: {e}");
    }
    // Windows gives the audio thread the place it keeps for professional audio, so the helpers belong there too.
    #[cfg(windows)]
    if audio_thread_priority::promote_current_thread_to_real_time(512, 48_000).is_err()
        && let Err(e) = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Os(
            thread_priority::windows::WinAPIThreadPriority::TimeCritical.into(),
        ))
    {
        log::info!("no realtime priority for an audio helper thread: {e:?}");
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    if let Err(e) = thread_priority::set_current_thread_priority(thread_priority::ThreadPriority::Max) {
        log::info!("no higher priority for an audio helper thread: {e:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MixEngine;
    use soundcraft_dsp::Plugin;
    use soundcraft_midi::{Note, Sequence};
    use soundcraft_model::{ChannelFormat, Clip, Insert, TrackKind};

    /// Synths through effects, a sidechain listener and an aux.
    fn session(tracks: usize) -> Arc<Session> {
        let mut s = Session::default();
        for i in 0..tracks {
            let t = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
            let mut seq = Sequence::default();
            let note = |k: u8| Note { pitch: 40 + i as u8 % 40 + k * 4, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
            seq.notes.extend((0..3).map(note));
            let clip = s.new_clip_id();
            let t = s.track_mut(t).unwrap();
            t.playlist_mut().unwrap().clips.push(Clip::midi(clip, "n", 0, 48_000, seq));
            t.instrument = Some(Insert::new("subtractive_synth"));
            t.mixer.inserts[0] = Some(Insert::new("eq_7band"));
            t.mixer.inserts[1] = Some(Insert::new("room_reverb"));
        }
        Arc::new(s)
    }

    fn engine(helpers: usize) -> MixEngine {
        let mut m = MixEngine::new(48_000.0, 512);
        m.helpers = Helpers::start(helpers).map(Arc::new);
        assert_eq!(m.helpers.is_some(), helpers > 0);
        m
    }

    fn play(m: &mut MixEngine, s: &Arc<Session>, blocks: i64) -> Vec<f32> {
        let mut out = vec![vec![0.0; 512]; 2];
        let mut heard = Vec::new();
        for k in 0..blocks {
            // Always worth it.
            m.spent = Duration::from_secs(1);
            m.render_shared(s, k * 512, 512, &mut out);
            heard.extend_from_slice(&out[0]);
            heard.extend_from_slice(&out[1]);
        }
        heard
    }

    #[test]
    fn helpers_change_nothing_in_the_sound() {
        for tracks in [2, 9, 30] {
            let s = session(tracks);
            let alone = play(&mut engine(0), &s, 60);
            assert!(alone.iter().any(|x| x.abs() > 0.01));
            for helpers in [1, 3] {
                assert!(play(&mut engine(helpers), &s, 60) == alone, "{tracks} tracks, {helpers} helpers");
            }
        }
    }

    /// Works for a while and says which thread it ran on, or panics on a helper.
    struct Slow(Arc<Mutex<Vec<bool>>>, bool);

    impl Plugin for Slow {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            soundcraft_dsp::plugins()[0]
        }
        fn prepare(&mut self, _: f32, _: usize, _: usize) {}
        fn reset(&mut self) {}
        fn set_param(&mut self, _: &str, _: f32) -> bool {
            true
        }
        fn param(&self, _: &str) -> Option<f32> {
            None
        }
        fn process(&mut self, _: &mut [Vec<f32>], _: usize) {
            let helper = std::thread::current().name().is_some_and(|n| n.starts_with("audio-helper"));
            assert!(!helper || crate::on_audio_thread(), "a helper counts as an audio thread");
            std::thread::sleep(Duration::from_millis(5));
            self.0.lock().unwrap().push(helper);
            assert!(!(helper && self.1), "on purpose");
        }
    }

    fn slow_session(panics: bool) -> (Arc<Session>, Arc<Mutex<Vec<bool>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let given = Arc::clone(&seen);
        crate::instances::register_test_plugin("test.slow", move || Box::new(Slow(Arc::clone(&given), panics)));
        let mut s = Session::default();
        for _ in 0..8 {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            s.track_mut(t).unwrap().mixer.inserts[0] = Some(Insert::new("test.slow"));
        }
        (Arc::new(s), seen)
    }

    #[test]
    fn helpers_take_part_and_the_audio_thread_does_not_wait_for_more_than_they_began() {
        let (s, seen) = slow_session(false);
        play(&mut engine(2), &s, 10);
        crate::instances::unregister_test_plugin("test.slow");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 80, "every strip once in every block");
        let by_helpers = seen.iter().filter(|h| **h).count();
        assert!((10..75).contains(&by_helpers), "{by_helpers} of 80 by helpers");
    }

    #[test]
    fn a_light_session_stays_on_the_audio_thread() {
        assert!(!Helpers::worth(Duration::from_micros(50), 8));
        assert!(!Helpers::worth(Duration::from_secs(1), 1));
        assert!(Helpers::worth(Duration::from_micros(500), 8));
    }

    #[test]
    fn a_strip_that_panics_on_a_helper_reaches_the_audio_thread_and_the_helpers_go_on() {
        let (s, _) = slow_session(true);
        let mut m = engine(2);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&mut m, &s, 20))).is_err());
        crate::instances::unregister_test_plugin("test.slow");
        let mut again = MixEngine::new(48_000.0, 512);
        again.helpers = m.helpers.take();
        let s = session(6);
        assert!(play(&mut again, &s, 40) == play(&mut engine(0), &s, 40));
    }
}
