//! The waveform of the file chosen in the Workspace window. A thread decodes the file and keeps
//! only its peaks, a fixed number of them however long the file is; the window shows them as they
//! come in.

use super::Roots;
use super::reader::Stamp;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most peaks kept of a file: more than a wide window has pixels for.
const PEAKS: usize = 4096;
/// Frames of the first peaks of a file that doesn't say how long it is.
const FEW: u64 = 1;
/// The largest file read that has to be held in memory whole.
const WHOLE: u64 = 1 << 30;
/// The most threads at a time, all but one of them waiting for a drive that doesn't answer.
const THREADS: usize = 4;
const SHOW_EVERY: Duration = Duration::from_millis(60);

/// The lowest and highest sample of each run of `run` frames, over all channels.
#[derive(Debug, Clone, Default)]
pub(super) struct Peaks {
    pub peaks: Vec<(f32, f32)>,
    run: u64,
    /// Frames in the last run so far.
    filled: u64,
    /// Frames read so far.
    pub frames: u64,
    /// Frames of the whole file, when known.
    pub total: Option<u64>,
    pub rate: u32,
    stamp: Option<Stamp>,
    done: bool,
}

impl Peaks {
    pub fn new(total: Option<u64>, rate: u32) -> Self {
        let run = total.map_or(FEW, |n| n.div_ceil(PEAKS as u64)).max(1);
        Peaks { run, filled: run, total, rate, ..Peaks::default() }
    }

    pub fn push(&mut self, block: &[Vec<f32>]) {
        for i in 0..block.iter().map(Vec::len).max().unwrap_or(0) {
            if self.filled >= self.run {
                if self.peaks.len() >= PEAKS {
                    self.halve();
                }
                if self.filled >= self.run {
                    self.peaks.push((0.0, 0.0));
                    self.filled = 0;
                }
            }
            if let Some((lo, hi)) = self.peaks.last_mut() {
                for x in block.iter().filter_map(|c| c.get(i)).filter(|x| x.is_finite()) {
                    (*lo, *hi) = (lo.min(*x), hi.max(*x));
                }
            }
            self.filled += 1;
            self.frames += 1;
        }
    }

    /// Joins the peaks two by two: the file is longer than it said, or didn't say.
    fn halve(&mut self) {
        let odd = self.peaks.len() % 2 == 1;
        self.peaks = self.peaks.chunks(2).map(|p| p.iter().fold((0.0, 0.0), |(lo, hi): (f32, f32), (l, h)| (lo.min(*l), hi.max(*h)))).collect();
        self.filled = if odd { self.run } else { 2 * self.run };
        self.run *= 2;
    }

    /// The whole file was read.
    pub fn finish(&mut self) {
        self.done = true;
    }

    /// The file's length in seconds, once it is known.
    pub fn length(&self) -> Option<f64> {
        let frames = if self.done { Some(self.frames) } else { self.total };
        frames.filter(|n| *n > 0 && self.rate > 0).map(|n| n as f64 / f64::from(self.rate))
    }

    /// The peaks between the parts `from` and `to` of the file, each from 0 to 1. `None` where
    /// nothing was read yet.
    pub fn between(&self, from: f64, to: f64) -> Option<(f32, f32)> {
        let whole = if self.done { self.frames } else { self.total.unwrap_or(self.frames).max(self.frames) };
        let runs = whole as f64 / self.run.max(1) as f64;
        let (a, b) = ((from * runs) as usize, ((to * runs).ceil() as usize).max((from * runs) as usize + 1));
        let part = self.peaks.get(a..b.min(self.peaks.len()))?;
        part.iter().copied().reduce(|(lo, hi), (l, h)| (lo.min(l), hi.max(h)))
    }
}

#[derive(Default)]
struct Shared {
    peaks: Mutex<Peaks>,
    /// Another file was chosen: this one is not read on.
    left: AtomicBool,
}

impl Shared {
    fn peaks(&self) -> MutexGuard<'_, Peaks> {
        self.peaks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The waveform of one file at a time.
#[derive(Default)]
pub(super) struct Overview {
    path: PathBuf,
    /// What the list said of the file when it was last compared with what is read here.
    listed: Option<Stamp>,
    /// It was fetched, or tried, for the preview that plays: once for each.
    fetched: bool,
    /// The list could not read the file when last asked.
    troubled: bool,
    /// Held by each thread for as long as it runs.
    threads: Arc<()>,
    shared: Arc<Shared>,
}

impl Drop for Overview {
    fn drop(&mut self) {
        self.shared.left.store(true, Ordering::Relaxed);
    }
}

impl Overview {
    /// Turns to the file at `path`, which has `stamp` as far as known, and starts reading it
    /// unless that was done before, or the list was `troubled` by it then and isn't now.
    /// One kept online is read only with `fetch`, as that downloads it, and any only if `roots` allow it.
    pub fn show(&mut self, path: &Path, stamp: Option<Stamp>, troubled: bool, fetch: bool, roots: &Roots, ctx: &egui::Context) {
        let (had, done) = self.with(|p| (p.stamp, p.done));
        self.fetched &= fetch;
        let recovered = std::mem::replace(&mut self.troubled, troubled) && !troubled;
        let left_online = done && had.is_some_and(|s| s.online);
        let ask_again = fetch && !self.fetched && left_online;
        // What may be downloaded is the file that was left online, or one not looked at before:
        // not one that has taken its name since.
        let may_fetch = fetch && (self.path != path || ask_again);
        if self.path == path && !ask_again && !recovered {
            // Each stamp the list has is compared once: the file may have grown since the list looked,
            // and reading it over and over wouldn't make the two agree.
            // (while it is being read, what the list says is kept for afterwards)
            if stamp.is_none() || stamp == self.listed || (had.is_none() && !done) {
                return;
            }
            self.listed = stamp;
            // What was read of a file is right also while the list still has it as kept online.
            let here = stamp.map(|s| Stamp { online: false, ..s });
            if had.is_some() && (had == stamp || had == here) {
                return;
            }
        }
        // The last file is given up either way; this one is asked for again with the next frame.
        let threads = Arc::clone(&self.threads);
        if Arc::strong_count(&threads) > THREADS + 1 {
            self.leave();
            return;
        }
        *self = Overview { path: path.to_owned(), listed: stamp, fetched: fetch, troubled, threads: Arc::clone(&threads), shared: Arc::default() };
        let (path, shared, ctx) = (path.to_owned(), Arc::clone(&self.shared), ctx.clone());
        let roots = roots.clone();
        // Where there are no threads (the browser) there is no waveform.
        let _ = std::thread::Builder::new().name("workspace-waveform".into()).spawn(move || {
            // A damaged file shows what of it could be read, also when it makes the decoder panic.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                soundcraft_engine::file_access::confine(roots.as_ref(), || read(&path, &shared, may_fetch, &ctx))
            }));
            shared.peaks().finish();
            drop(threads);
            ctx.request_repaint();
        });
    }

    /// Gives up the file being read; none is shown.
    pub fn leave(&mut self) {
        if !self.path.as_os_str().is_empty() {
            let threads = Arc::clone(&self.threads);
            let mut fresh = Overview::default();
            fresh.threads = threads;
            *self = fresh;
        }
    }

    /// Runs `f` with what is known of the waveform by now.
    pub fn with<R>(&self, f: impl FnOnce(&Peaks) -> R) -> R {
        f(&self.shared.peaks())
    }
}

fn read(path: &Path, shared: &Arc<Shared>, fetch: bool, ctx: &egui::Context) -> Result<(), String> {
    let stamp = Stamp::of(path);
    shared.peaks().stamp = stamp;
    if !fetch && stamp.is_some_and(|s| s.online) {
        return Ok(());
    }
    let asked = Arc::clone(shared);
    let mut dec = match super::decoder(path, WHOLE, fetch, move || !asked.left.load(Ordering::Relaxed)) {
        // Gone online since its stamp was taken: playing it asks for it again.
        Err(e) if super::left_online(&e) => {
            shared.peaks().stamp = stamp.map(|s| Stamp { online: true, ..s });
            return Ok(());
        }
        opened => opened?,
    };
    // Opened, it is a file like any other. One that couldn't be fetched is asked for again when it is played again.
    let stamp = stamp.map(|s| Stamp { online: false, ..s });
    let total = dec.length_known().then(|| dec.info().frames);
    *shared.peaks() = Peaks { stamp, ..Peaks::new(total, dec.info().sample_rate) };
    let mut shown = Instant::now();
    while let Some(block) = dec.next_block().map_err(|e| e.to_string())? {
        if shared.left.load(Ordering::Relaxed) {
            break;
        }
        shared.peaks().push(&block.channels);
        if shown.elapsed() >= SHOW_EVERY {
            shown = Instant::now();
            ctx.request_repaint();
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Silence, with one loud frame at `at` of `frames`, read in blocks of `block`.
    fn click(total: Option<u64>, frames: usize, at: usize, block: usize) -> Peaks {
        let mut audio = vec![0.0f32; frames];
        audio[at] = -0.9;
        let mut p = Peaks::new(total, 48_000);
        for part in audio.chunks(block) {
            p.push(&[part.to_vec(), vec![f32::NAN; part.len()]]);
        }
        p.done = true;
        p
    }

    #[test]
    fn a_sound_shows_where_it_is_in_the_file_whatever_its_length_and_whether_it_says_so() {
        for frames in [100, 5_000, 1_000_003] {
            // A length that is right, none, and one that is far too short.
            for total in [Some(frames as u64), None, Some(10)] {
                let p = click(total, frames, frames * 3 / 4, 1_777);
                assert!(p.peaks.len() <= PEAKS && p.frames == frames as u64);
                let loud: Vec<usize> =
                    (0..100).filter(|i| p.between(*i as f64 / 100.0, (*i + 1) as f64 / 100.0).is_some_and(|(lo, _)| lo < -0.8)).collect();
                assert!(!loud.is_empty() && loud.iter().all(|i| (73..=76).contains(i)), "{frames} {total:?}: {loud:?}");
            }
        }
    }

    #[test]
    fn a_file_the_list_knows_an_older_state_of_is_not_read_over_and_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Copying.wav");
        std::fs::write(&path, "RIFF").unwrap();
        let (mut overview, ctx) = (Overview::default(), egui::Context::default());
        let settle = |o: &Overview| {
            while !o.with(|p| p.done) {
                std::thread::sleep(Duration::from_millis(1));
            }
            Arc::clone(&o.shared)
        };
        let state = |size, online| Some(Stamp { size, time: None, online });
        let old = state(1, false);
        overview.show(&path, None, false, false, &None, &ctx);
        settle(&overview);
        overview.show(&path, old, false, false, &None, &ctx);
        let read = settle(&overview);
        for _ in 0..3 {
            overview.show(&path, old, false, false, &None, &ctx);
        }
        assert!(Arc::ptr_eq(&read, &overview.shared));
        overview.show(&path, state(2, false), false, false, &None, &ctx);
        assert!(!Arc::ptr_eq(&read, &overview.shared), "news from the list is followed");
        let (read, threads) = (Arc::clone(&overview.shared), Arc::clone(&overview.threads));
        overview.leave();
        assert!(read.left.load(Ordering::Relaxed) && Arc::ptr_eq(&threads, &overview.threads));
    }

    #[test]
    fn a_file_kept_online_is_read_when_it_is_played_and_again_once_it_has_come_down() {
        let path = Path::new("Away.wav");
        let state = |online| Some(Stamp { size: 1, time: None, online });
        let ctx = egui::Context::default();
        // Each step says what the last read found, what the list says, whether it plays, and whether it is read again.
        let mut overview = Overview::default();
        overview.path = path.to_owned();
        overview.shared.peaks().finish();
        let mut step = |found: Option<Stamp>, listed: Option<Stamp>, fetch: bool, again: bool, why: &str| {
            let before = Arc::clone(&overview.shared);
            while !before.peaks().done {
                std::thread::sleep(Duration::from_millis(1));
            }
            *before.peaks() = Peaks { stamp: found, done: true, ..Peaks::default() };
            overview.show(path, listed, false, fetch, &None, &ctx);
            assert_eq!(!Arc::ptr_eq(&before, &overview.shared), again, "{why}");
        };
        step(state(true), state(true), false, false, "choosing it reads nothing");
        step(state(true), state(true), true, true, "playing it does");
        step(state(true), state(true), true, false, "one that can't be had is tried once");
        step(state(true), state(true), false, false, "and left alone when it stopped");
        step(state(true), state(true), true, true, "until it is played again");
        step(state(false), state(true), true, false, "one that was read is known");
        step(state(false), state(false), false, false, "also when the list notices");
        step(state(true), state(true), false, false, "left online");
        step(state(true), state(false), false, true, "something else brought it down");
        step(None, state(false), false, false, "the list has said that before");
        step(None, Some(Stamp { size: 2, time: None, online: false }), false, true, "the drive answers again");
    }

    #[test]
    fn a_file_being_read_leaves_the_rest_empty() {
        let mut p = Peaks::new(Some(1_000), 8_000);
        p.push(&[vec![0.5; 500]]);
        assert!(p.between(0.4, 0.45).is_some_and(|(_, hi)| hi == 0.5) && p.between(0.6, 0.65).is_none());
        assert_eq!(p.length(), Some(0.125));
    }
}
