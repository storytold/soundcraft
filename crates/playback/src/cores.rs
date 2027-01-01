//! How many processor cores play the song: helper threads render tracks ahead of the audio thread
//! (`soundcraft_mix::AheadConfig`), unless the user, the computer or a helper is against it.

use soundcraft_mix::MixEngine;
#[cfg(not(target_arch = "wasm32"))]
use soundcraft_mix::{AheadConfig, PartsMaker};
#[cfg(not(target_arch = "wasm32"))]
use soundcraft_model::Session;
use soundcraft_model::TrackId;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

/// Cores left free on a computer with enough of them: one for the audio thread, one for the system.
#[cfg(not(target_arch = "wasm32"))]
const LEFT_FREE: usize = 2;

/// What a computer with few cores gets, up to one for every two threads it runs at once.
#[cfg(not(target_arch = "wasm32"))]
const FEW_HELPERS: usize = 6;

/// As many as were measured. On 16 cores, 200 tracks with nine of our own plug-ins each lost blocks with 6 helpers and
/// none with 9 to 20; one that is not needed sleeps. The system chooses their cores: keeping 14 of them on one of that
/// processor's two shared caches was no faster. A computer with several memory (NUMA) nodes was not measured.
#[cfg(not(target_arch = "wasm32"))]
const MOST_HELPERS: usize = 20;

/// How many blocks ahead a track is rendered. More brought nothing.
#[cfg(not(target_arch = "wasm32"))]
const BLOCKS: usize = 4;

/// Why one core plays the whole song.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OneCore {
    /// The user chose it ([`crate::AudioConfig::one_core`]).
    Chosen,
    /// There is no audio device, so nothing is played in time anyway.
    NoDevice,
    /// The computer has no core to spare.
    SmallComputer,
    /// The helper threads did not start with audio priority: other programs could hold them up.
    NoPriority,
    /// A helper has been busy with this track for so long that it is taken to hang. The track is silent.
    NotAnswering(TrackId),
    /// The web version has no helper threads.
    Web,
}

impl OneCore {
    /// For commands and the control channel.
    pub fn english(self) -> &'static str {
        match self {
            OneCore::Chosen => "chosen",
            OneCore::NoDevice => "no audio device",
            OneCore::SmallComputer => "this computer has too few cores",
            OneCore::NoPriority => "the helper threads could not start with audio priority",
            OneCore::NotAnswering(_) => "a track stopped answering on another core",
            OneCore::Web => "the web version plays on one core",
        }
    }
}

/// How many cores render tracks, or why it is one.
pub type CoresInUse = Result<usize, OneCore>;

/// Helper threads for a computer with `cores` that runs `threads` at once, often two on each core.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn helpers_for(threads: usize, cores: usize) -> usize {
    if threads <= 2 {
        return 0;
    }
    // The app may have been given only some of the computer's cores.
    let spare = cores.min(threads).saturating_sub(LEFT_FREE);
    (threads / 2).min(FEW_HELPERS).max(spare).min(MOST_HELPERS)
}

/// Helper threads for a Mac with efficiency cores and `cores` others. With the audio thread they fill those: on 6 and 6,
/// 200 tracks had no late block with 4 or 5 helpers and many with 6 to 10. The efficiency cores are left to the system.
/// A Mac with 10 and 4 did not show that gain: 9 helpers were late about as often as 12, and no number was best for
/// every song.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn helpers_beside_efficiency(cores: usize) -> usize {
    cores.saturating_sub(1).clamp(1, MOST_HELPERS)
}

/// What the engines of one output play with, and what became of it.
pub(crate) struct Cores {
    /// Set before the first engine is made, or by an engine being made: never by the audio thread.
    now: Mutex<CoresInUse>,
    #[cfg(not(target_arch = "wasm32"))]
    wanted: Option<AheadConfig>,
    #[cfg(not(target_arch = "wasm32"))]
    raise: soundcraft_mix::Raise,
    /// Written by the audio thread: the track whose helper hangs.
    hangs: AtomicBool,
    hanging: AtomicU64,
    /// Whether the user has been told.
    told: AtomicBool,
    /// Sessions the audio thread is done with, to be dropped by the control thread: always with room for more.
    #[cfg(not(target_arch = "wasm32"))]
    old: Mutex<Vec<Arc<Session>>>,
}

impl Default for Cores {
    /// One core, as without an audio device.
    fn default() -> Self {
        Cores {
            now: Mutex::new(Err(OneCore::NoDevice)),
            #[cfg(not(target_arch = "wasm32"))]
            wanted: None,
            #[cfg(not(target_arch = "wasm32"))]
            raise: soundcraft_mix::helper_priority,
            hangs: AtomicBool::new(false),
            hanging: AtomicU64::new(0),
            told: AtomicBool::new(false),
            #[cfg(not(target_arch = "wasm32"))]
            old: used_once(Mutex::new(MixEngine::room_for_old_sessions())),
        }
    }
}

/// A lock may take its memory when it is first used (macOS): not on the audio thread then.
#[cfg(not(target_arch = "wasm32"))]
fn used_once<T>(m: Mutex<T>) -> Mutex<T> {
    drop(m.lock());
    m
}

impl Cores {
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn of(_: bool) -> Self {
        Cores { now: Mutex::new(Err(OneCore::Web)), ..Cores::default() }
    }

    /// For a real output device.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn of(one_core: bool) -> Self {
        let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        let helpers = soundcraft_mix::cores_beside_efficiency().map_or_else(
            || helpers_for(threads, soundcraft_mix::physical_cores().unwrap_or(threads / 2)),
            |cores| helpers_beside_efficiency(cores.min(threads)),
        );
        Cores::with_helpers(one_core, helpers, soundcraft_mix::helper_priority)
    }

    #[cfg(test)]
    pub(crate) fn with(one_core: bool, (threads, cores): (usize, usize), raise: soundcraft_mix::Raise) -> Self {
        Cores::with_helpers(one_core, helpers_for(threads, cores), raise)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn with_helpers(one_core: bool, helpers: usize, raise: soundcraft_mix::Raise) -> Self {
        let (wanted, now) = match (one_core, helpers) {
            (true, _) => (None, Err(OneCore::Chosen)),
            (false, 0) => (None, Err(OneCore::SmallComputer)),
            (false, _) => (Some(AheadConfig { helpers, blocks: BLOCKS }), Ok(helpers + 1)),
        };
        Cores { now: Mutex::new(now), wanted, raise, ..Cores::default() }
    }

    /// `SOUNDCRAFT_AHEAD=<helpers>,<blocks ahead>`, for measurements, wins over everything else; 0 helpers is one core. With `,all` after that
    /// also the tracks that otherwise stay on the audio thread for their plug-ins.
    #[cfg(not(target_arch = "wasm32"))]
    fn wanted(&self) -> Option<AheadConfig> {
        let Ok(asked) = std::env::var("SOUNDCRAFT_AHEAD") else { return self.wanted };
        let mut parts = asked.split(',');
        let mut number = || parts.next()?.trim().parse().ok();
        let (Some(helpers), Some(blocks)) = (number(), number()) else { return self.wanted };
        Some(AheadConfig { helpers, blocks }).filter(|c| c.helpers > 0)
    }

    /// Starts the helpers of an engine being made. Not for the audio thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start(&self, mix: &mut MixEngine) {
        // Once refused, an engine for another sample rate does not ask again: nothing is made ahead for helpers.
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        if *now == Err(OneCore::NoPriority) {
            return;
        }
        let Some(cfg) = self.wanted() else {
            if now.is_ok() {
                *now = Err(OneCore::Chosen);
            }
            return;
        };
        // One core is safer than helpers other programs can hold up.
        *now = mix.start_ahead(cfg, self.raise).map(|()| cfg.helpers + 1).map_err(|e| {
            log::warn!("playing on one core: {e}");
            OneCore::NoPriority
        });
        if std::env::var("SOUNDCRAFT_AHEAD").is_ok_and(|v| v.ends_with(",all")) {
            mix.keep_on_audio_thread(|_| false);
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn start(&self, _: &mut MixEngine) {}

    /// Makes ahead what an engine started here needs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn fit(&self, maker: &mut PartsMaker) {
        maker.set_ahead(self.wanted().filter(|_| self.in_use() != Err(OneCore::NoPriority)).map_or(0, |c| c.blocks.max(1)));
    }

    /// From the audio thread: hands over the sessions `mix` has let go of. They wait there while the control thread is at
    /// the list, or has not emptied it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn give_back(&self, mix: &mut MixEngine) {
        if let Ok(mut old) = self.old.try_lock() {
            mix.swap_old_sessions(&mut old);
        }
    }

    /// Drops them. Not for the audio thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn drop_given_back(&self) {
        let mut old = self.old.lock().unwrap_or_else(PoisonError::into_inner);
        if !old.is_empty() {
            let gone = std::mem::replace(&mut *old, MixEngine::room_for_old_sessions());
            drop(old);
            drop(gone);
        }
    }

    /// From the audio thread, after each block of the engine that plays: one for another sample rate starts afresh.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn watch(&self, mix: &MixEngine) {
        match mix.stopped_answering() {
            Some(t) if !self.hangs.load(Ordering::Relaxed) => {
                self.hanging.store(t.0, Ordering::Relaxed);
                self.told.store(false, Ordering::Relaxed);
                self.hangs.store(true, Ordering::Release);
            }
            None if self.hangs.load(Ordering::Relaxed) => self.hangs.store(false, Ordering::Release),
            _ => {}
        }
    }

    /// The track whose helper hangs, once.
    pub(crate) fn news(&self) -> Option<TrackId> {
        match self.in_use() {
            Err(OneCore::NotAnswering(track)) if !self.told.swap(true, Ordering::Relaxed) => Some(track),
            _ => None,
        }
    }

    pub(crate) fn in_use(&self) -> CoresInUse {
        if self.hangs.load(Ordering::Acquire) {
            return Err(OneCore::NotAnswering(TrackId(self.hanging.load(Ordering::Relaxed))));
        }
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn a_big_computer_keeps_cores_free_and_a_small_one_still_gets_helpers() {
        for (threads, cores) in [(8, 8), (18, 18), (32, 16), (256, 128)] {
            let helpers = helpers_for(threads, cores);
            assert!(helpers > 0 && helpers + 1 < cores, "{helpers} helpers on {cores} cores");
        }
        assert!(helpers_for(32, 16) > helpers_for(12, 6));
        assert!(helpers_for(4, 2) > 0);
        assert_eq!(helpers_for(4, 64), helpers_for(4, 4), "the app may use only four of the computer's cores");
    }

    #[test]
    fn helpers_and_the_audio_thread_fit_beside_the_efficiency_cores() {
        for cores in [2, 4, 6, 12] {
            let helpers = helpers_beside_efficiency(cores);
            assert!(helpers > 0 && helpers < cores, "{helpers} helpers on {cores} cores");
        }
    }

    /// A session at another sample rate brings an engine with helpers of its own.
    #[test]
    fn a_new_engine_is_not_blamed_for_the_helper_that_hung_in_the_last_one() {
        let cores = Cores::with(false, (8, 4), soundcraft_mix::leave_priority);
        let hang = |c: &Cores| {
            c.hanging.store(7, Ordering::Relaxed);
            c.hangs.store(true, Ordering::Release);
        };
        hang(&cores);
        assert_eq!((cores.news(), cores.news()), (Some(TrackId(7)), None), "it is told once");
        let mut next = MixEngine::new(96_000.0, 512);
        cores.start(&mut next);
        assert_eq!(cores.in_use(), Err(OneCore::NotAnswering(TrackId(7))), "the last engine still plays");
        cores.watch(&next);
        assert!(cores.in_use().is_ok_and(|n| n > 1));
    }
}
