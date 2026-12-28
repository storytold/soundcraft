//! Reads something about each file of the Workspace window's folder on a thread, the files on screen
//! first, so a long folder, a slow drive or a damaged file holds up no frame.

use super::Roots;
use soundcraft_engine::file_access;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How often, at most, the window is asked to show what came in.
const SHOW_EVERY: Duration = Duration::from_millis(100);

/// The most threads at a time, all but one of them waiting for a drive that doesn't answer.
const THREADS: usize = 4;

/// What the folder says of a file, by which a changed one is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub size: u64,
    pub time: Option<SystemTime>,
    /// Its content is kept online: reading it would download it.
    pub online: bool,
}

impl Stamp {
    /// Asks for it without opening the file's content. There is none of a file that may not be read.
    pub fn of(path: &Path) -> Option<Self> {
        file_access::check_read(path).ok()?;
        let m = std::fs::metadata(path).ok()?;
        Some(Stamp { size: m.len(), time: m.modified().ok(), online: soundcraft_engine::io::kept_online(&m) })
    }
}

/// How many times as long as a failed read took passes, at least, before it is tried again.
const REST_AFTER_FAILURE: u32 = 20;

/// Something read from a file.
pub(super) trait FromFile: Clone + PartialEq + Send + 'static {
    /// The name of the thread that reads it.
    const THREAD: &'static str;
    /// Reads the file at `path`, which has `stamp`, giving up once `wanted` says no.
    fn read(path: &Path, stamp: Option<Stamp>, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Self;
    /// The stamp the file had.
    fn stamp(&self) -> Option<Stamp>;
    /// Whether the read failed. What kept it from succeeding may pass without the file changing
    /// (another program's lock, a permission), so it is read again with a later listing.
    fn failed(&self) -> bool;
}

struct State<T> {
    /// The files to read, first come first.
    jobs: VecDeque<PathBuf>,
    /// The files to read after them, unless they are known.
    rest: VecDeque<PathBuf>,
    /// The files to ask for their stamps only, in turn with `jobs`.
    dated: VecDeque<PathBuf>,
    stamps: HashMap<PathBuf, Option<Stamp>>,
    /// What was read, and in which listing of the folder it was last looked at.
    known: HashMap<PathBuf, (T, u64)>,
    /// When a file whose read failed may be tried again.
    retry: HashMap<PathBuf, Instant>,
    listing: u64,
    /// Counts what came in that wasn't known before.
    version: u64,
    running: bool,
}

impl<T> State<T> {
    /// The next of the files off screen that nothing is known of.
    fn unknown(&mut self) -> Option<PathBuf> {
        while let Some(path) = self.rest.pop_front() {
            if !self.known.contains_key(&path) {
                return Some(path);
            }
        }
        None
    }
}

struct Shared<T> {
    state: Mutex<State<T>>,
    /// The folder was left: what is being read is given up.
    left: AtomicBool,
}

impl<T> Default for Shared<T> {
    fn default() -> Self {
        let state = State {
            jobs: VecDeque::new(),
            rest: VecDeque::new(),
            dated: VecDeque::new(),
            stamps: HashMap::new(),
            known: HashMap::new(),
            retry: HashMap::new(),
            listing: 0,
            version: 0,
            running: false,
        };
        Shared { state: Mutex::new(state), left: AtomicBool::new(false) }
    }
}

impl<T> Shared<T> {
    fn state(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a thread finds out about the files of one folder at a time.
pub(super) struct Reader<T> {
    dir: String,
    /// What may be read of it.
    roots: Roots,
    /// Held by each thread for as long as it runs. Those of folders that were left end soon, unless
    /// the drive doesn't answer.
    threads: Arc<()>,
    shared: Arc<Shared<T>>,
}

impl<T> Default for Reader<T> {
    fn default() -> Self {
        Reader { dir: String::new(), roots: None, threads: Arc::default(), shared: Arc::default() }
    }
}

impl<T> Drop for Reader<T> {
    fn drop(&mut self) {
        self.shared.left.store(true, Ordering::Relaxed);
    }
}

impl<T: FromFile> Reader<T> {
    /// Turns to folder `dir`, read as far as `roots` allow; what was known of another, or under
    /// others, is dropped. Says whether that was so.
    pub fn show(&mut self, dir: &str, roots: &Roots) -> bool {
        let other = self.dir != dir || !super::same(&self.roots, roots);
        if other {
            // The threads that still run count on.
            *self = Reader { dir: dir.to_owned(), roots: roots.clone(), threads: Arc::clone(&self.threads), shared: Arc::default() };
        }
        other
    }

    /// Reads on for someone who may read more, as `roots` say, in the same listing of the folder.
    /// Nothing that was read is kept, and no path is looked at here, so a slow drive holds nothing
    /// up: the files are read again under `roots`, which may refuse a path the earlier ones allowed,
    /// and a file now at a path may not be the one that was read there (a link may have been
    /// pointed elsewhere with the same size and date). Those on screen come first. A thread that
    /// still reads as before is given up.
    pub fn hand_over(&mut self, roots: &Roots) {
        self.roots.clone_from(roots);
        let shared = Shared::default();
        {
            let (mut s, mut before) = (shared.state(), self.shared.state());
            s.retry = std::mem::take(&mut before.retry);
            // (what was known is gone, which is news)
            (s.listing, s.version) = (before.listing, before.version + 1);
        }
        std::mem::replace(&mut self.shared, Arc::new(shared)).left.store(true, Ordering::Relaxed);
    }

    /// Gives up what is being read, until a folder is shown again.
    pub fn leave(&mut self) {
        self.show("", &None);
    }

    /// The folder was listed again, so its files may have changed.
    pub fn listed_again(&self) {
        self.shared.state().listing += 1;
    }

    /// Whether nothing is waiting to be read and no thread reads: all that was asked for is known.
    pub fn idle(&self) -> bool {
        let s = self.shared.state();
        !s.running && s.jobs.is_empty() && s.rest.is_empty() && s.dated.is_empty()
    }

    pub fn version(&self) -> u64 {
        self.shared.state().version
    }

    /// What is known of `path`.
    pub fn get(&self, path: &Path) -> Option<T> {
        self.shared.state().known.get(path).map(|(d, _)| d.clone())
    }

    /// Runs `f` with everything known, and the stamps asked for alone.
    pub fn with<R>(&self, f: impl for<'a> FnOnce(&'a HashMap<PathBuf, (T, u64)>, &'a HashMap<PathBuf, Option<Stamp>>) -> R) -> R {
        let s = self.shared.state();
        f(&s.known, &s.stamps)
    }

    /// What the folder says of `path`, if it was asked for that alone.
    pub fn stamp(&self, path: &Path) -> Option<Stamp> {
        self.shared.state().stamps.get(path).copied().flatten()
    }

    /// Asks for `rest`, each once: all there is to know, after the files on screen, or only their
    /// `stamps`, in turn with those. In a long folder that is much to go through, so not for every frame.
    pub fn want_all<'a>(&self, rest: impl Iterator<Item = &'a Path>, stamps: bool) {
        let mut s = self.shared.state();
        let rest = rest.filter(|p| !s.known.contains_key(*p) && !(stamps && s.stamps.contains_key(*p))).map(Path::to_owned).collect();
        (s.dated, s.rest) = if stamps { (rest, VecDeque::new()) } else { (VecDeque::new(), rest) };
    }

    /// Asks for `seen`, the files on screen, which are looked at again with each listing of the folder.
    pub fn want<'a>(&self, seen: impl Iterator<Item = &'a Path>, ctx: &egui::Context) {
        let mut s = self.shared.state();
        s.jobs = seen.filter(|p| s.known.get(*p).is_none_or(|(_, at)| *at != s.listing)).map(Path::to_owned).collect();
        if (s.jobs.is_empty() && s.rest.is_empty() && s.dated.is_empty()) || s.running || Arc::strong_count(&self.threads) > THREADS {
            return;
        }
        let (shared, ctx, threads) = (Arc::clone(&self.shared), ctx.clone(), Arc::clone(&self.threads));
        let roots = self.roots.clone();
        let work = move || {
            file_access::confine(roots.as_ref(), || work(&shared, &ctx));
            drop(threads);
            ctx.request_repaint();
        };
        // Where there are no threads (the browser) the list has names only.
        s.running = std::thread::Builder::new().name(T::THREAD.into()).spawn(work).is_ok();
    }
}

fn work<T: FromFile>(shared: &Arc<Shared<T>>, ctx: &egui::Context) {
    let mut shown = Instant::now();
    let mut show = || {
        if shown.elapsed() >= SHOW_EVERY {
            shown = Instant::now();
            ctx.request_repaint();
        }
    };
    let mut read = true;
    loop {
        let dated = {
            let mut s = shared.state();
            // Neither holds the other up: a long folder has many stamps to ask for, and a file may be slow to read.
            if shared.left.load(Ordering::Relaxed) || (!read && !s.jobs.is_empty()) { None } else { s.dated.pop_front() }
        };
        read = dated.is_none();
        if let Some(path) = dated {
            let stamp = Stamp::of(&path);
            let mut s = shared.state();
            s.stamps.insert(path, stamp);
            s.version += 1;
            drop(s);
            show();
            continue;
        }
        let (path, before, due, listing) = {
            let mut s = shared.state();
            let job = if shared.left.load(Ordering::Relaxed) { None } else { s.jobs.pop_front().or_else(|| s.unknown()) };
            let Some(path) = job else {
                s.running = false;
                break;
            };
            let before = s.known.get(&path).map(|(d, _)| d.clone());
            let due = s.retry.get(&path).is_none_or(|at| Instant::now() >= *at);
            (path, before, due, s.listing)
        };
        let stamp = Stamp::of(&path);
        let (found, news, retry) = match before {
            Some(d) if d.stamp() == stamp && stamp.is_some() && !(d.failed() && due) => (d, false, None),
            before => {
                let asked = Arc::clone(shared);
                let began = Instant::now();
                let found = T::read(&path, stamp, move || !asked.left.load(Ordering::Relaxed));
                let retry = found.failed().then(|| Instant::now() + began.elapsed() * REST_AFTER_FAILURE);
                let news = before.as_ref() != Some(&found);
                (found, news, retry)
            }
        };
        let mut s = shared.state();
        if let Some(at) = retry {
            s.retry.insert(path.clone(), at);
        }
        s.known.insert(path, (found, listing));
        s.version += u64::from(news);
        drop(s);
        show();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::details::Details;
    use super::*;

    fn until(what: &str, done: impl Fn() -> bool) {
        let give_up = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < give_up, "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn wav(seconds: usize, channels: usize) -> Vec<u8> {
        let buffer = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; 8_000 * seconds]; channels] };
        craft_audio::encode(&buffer, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()
    }

    #[test]
    fn a_file_says_what_it_is_and_is_read_again_only_when_it_changed() {
        let dir = tempfile::tempdir().unwrap();
        let (good, bad) = (dir.path().join("Take.wav"), dir.path().join("Broken.wav"));
        std::fs::write(&good, wav(2, 2)).unwrap();
        std::fs::write(&bad, "not audio").unwrap();
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        reader.show("a", &None);
        let both = [good.as_path(), bad.as_path()];
        let ask = |reader: &Reader<Details>| reader.want(both.into_iter(), &ctx);
        ask(&reader);
        until("the details never came", || reader.get(&bad).is_some());
        let d = reader.get(&good).unwrap();
        assert_eq!((d.length, d.rate, d.channels), (Some(2.0), Some(8_000), Some(2)));
        assert!(d.format.starts_with("WAV ") && d.trouble.is_none());
        assert!(reader.get(&bad).unwrap().trouble.is_some());

        until("the thread never ended", || !reader.shared.state().running);
        let version = reader.version();
        ask(&reader);
        assert!(!reader.shared.state().running && reader.version() == version, "nothing is looked at twice in one listing");
        reader.listed_again();
        ask(&reader);
        until("the thread never ended", || !reader.shared.state().running);
        assert_eq!(reader.version(), version, "files that stayed as they were are no news");
        std::fs::write(&good, wav(3, 1)).unwrap();
        reader.listed_again();
        ask(&reader);
        until("the change was not noticed", || reader.get(&good).is_some_and(|d| d.length == Some(3.0) && d.channels == Some(1)));
        let threads = Arc::clone(&reader.threads);
        assert!(reader.show("b", &None) && !reader.show("b", &None));
        assert_eq!(reader.get(&good), None, "another folder starts empty");
        reader.leave();
        assert!(Arc::ptr_eq(&threads, &reader.threads), "threads that hang are counted also after the window was closed");
    }

    #[test]
    fn a_folder_an_agent_chose_is_read_only_as_far_as_the_agent_may_read() {
        let (dir, allowed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(2, 2)).unwrap();
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        let agent = file_access::AutomationRoots::new(&[allowed.path()], &[]).unwrap();
        for (roots, length) in [(&agent, None), (&None, Some(2.0))] {
            assert!(reader.show("a", roots));
            reader.want(std::iter::once(path.as_path()), &ctx);
            until("the details never came", || reader.get(&path).is_some());
            let d = reader.get(&path).unwrap();
            assert!(d.length == length && d.stamp.is_some() == length.is_some() && d.trouble.is_none(), "{d:?}");
        }
    }

    /// What was read for someone who could read less shows again only once the thread has read the
    /// file again under the newcomer's scope; a file that changed meanwhile shows as it is now.
    #[test]
    fn what_was_read_before_a_handover_shows_once_the_thread_has_checked_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let (same, changed) = (dir.path().join("Same.wav"), dir.path().join("Changed.wav"));
        std::fs::write(&same, wav(2, 2)).unwrap();
        std::fs::write(&changed, wav(2, 2)).unwrap();
        let agent = file_access::AutomationRoots::new(&[dir.path()], &[]).unwrap();
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        reader.show("a", &agent);
        reader.want([same.as_path(), changed.as_path()].into_iter(), &ctx);
        until("the details never came", || reader.get(&same).is_some() && reader.get(&changed).is_some());
        let (before, old) = (reader.get(&same).unwrap(), reader.get(&changed).unwrap());
        std::fs::write(&changed, wav(2, 4)).unwrap();
        reader.hand_over(&None);
        assert!(reader.get(&same).is_none() && reader.get(&changed).is_none(), "nothing shows before the thread has looked");
        until("the thread never looked", || {
            reader.want([same.as_path(), changed.as_path()].into_iter(), &ctx);
            reader.get(&same).is_some() && reader.get(&changed).is_some()
        });
        assert_eq!(reader.get(&same).unwrap(), before);
        assert_ne!(reader.get(&changed).unwrap(), old, "a file that changed is read again");
    }

    /// What was read for someone who could read less is read again for the newcomer, and nothing of it
    /// shows meanwhile: a file that took the place of the one read, with the same size and date (a
    /// link pointed elsewhere), is not taken for it.
    #[test]
    fn what_was_read_before_a_handover_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(2, 2)).unwrap();
        let agent = file_access::AutomationRoots::new(&[dir.path()], &[]).unwrap();
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        reader.show("a", &agent);
        reader.want(std::iter::once(path.as_path()), &ctx);
        until("the details never came", || reader.get(&path).is_some());
        let old = reader.get(&path).unwrap();
        // Another file of the same size (as many samples), with the old date.
        let time = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, wav(1, 4)).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert_eq!(Stamp::of(&path), old.stamp, "the stamps of the two files are the same");
        reader.hand_over(&None);
        assert!(reader.get(&path).is_none(), "nothing shows before the file was read again");
        until("it was never read again", || {
            reader.want(std::iter::once(path.as_path()), &ctx);
            reader.get(&path).is_some()
        });
        assert_ne!(reader.get(&path).unwrap(), old, "the other file is what shows");
    }

    /// Says who it was read for. A read for an agent takes until the test lets it end.
    #[derive(Clone, PartialEq)]
    struct ReadFor {
        agent: bool,
    }

    static AGENT_READS: AtomicBool = AtomicBool::new(false);
    static LET_GO: AtomicBool = AtomicBool::new(false);

    impl FromFile for ReadFor {
        const THREAD: &'static str = "read-for";
        fn read(_: &Path, _: Option<Stamp>, _: impl Fn() -> bool + Send + Sync + 'static) -> Self {
            let agent = file_access::current().is_some();
            if agent {
                AGENT_READS.store(true, Ordering::Relaxed);
                until("the agent's read was never let go", || LET_GO.load(Ordering::Relaxed));
            }
            ReadFor { agent }
        }
        fn stamp(&self) -> Option<Stamp> {
            None
        }
        fn failed(&self) -> bool {
            false
        }
    }

    /// What is still being read for an agent, which may read less, doesn't come in for the person who goes on.
    #[test]
    fn a_read_begun_for_an_agent_is_given_up_when_the_person_goes_on() {
        let allowed = tempfile::tempdir().unwrap();
        let agent = file_access::AutomationRoots::new(&[allowed.path()], &[]).unwrap();
        let (mut reader, ctx) = (Reader::<ReadFor>::default(), egui::Context::default());
        let path = Path::new("Take.wav");
        reader.show("a", &agent);
        reader.want(std::iter::once(path), &ctx);
        until("the agent's read never began", || AGENT_READS.load(Ordering::Relaxed));
        reader.hand_over(&None);
        LET_GO.store(true, Ordering::Relaxed);
        until("it was never read for the person", || {
            reader.want(std::iter::once(path), &ctx);
            reader.get(path).is_some()
        });
        assert!(!reader.get(path).unwrap().agent);
    }

    #[test]
    fn a_file_with_nothing_to_hear_is_told_from_a_damaged_one() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, broken) = (dir.path().join("Shot.mov"), dir.path().join("Long.wav"));
        std::fs::write(&movie, soundcraft_video::synth::prores_mov(2).unwrap()).unwrap();
        std::fs::write(&broken, "not audio").unwrap();
        // (larger than is looked into; most of it takes no room on the disk)
        std::fs::OpenOptions::new().write(true).open(&broken).unwrap().set_len(super::super::WHOLE + 1).unwrap();
        // As large, with a header that is wrong in itself: it declares no channels.
        let headless = dir.path().join("Empty.wav");
        let mut bytes = wav(1, 1);
        let fmt = bytes.windows(4).position(|w| w == b"fmt ").unwrap();
        bytes[fmt + 10..fmt + 12].fill(0);
        std::fs::write(&headless, bytes).unwrap();
        std::fs::OpenOptions::new().write(true).open(&headless).unwrap().set_len(super::super::WHOLE + 1).unwrap();
        let read = |path: &Path| Details::read(path, Stamp::of(path), || true);
        assert_eq!(read(&movie).trouble, None);
        assert!(read(&broken).trouble.is_some());
        assert!(read(&headless).trouble.is_some());
    }

    /// As when another program held it: the file is as it was, and can be read now.
    #[test]
    fn a_read_that_failed_is_tried_again_with_the_next_listing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.wav");
        let good = wav(1, 1);
        let mut bad = good.clone();
        bad[..4].fill(0);
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let write = |bytes: &[u8]| {
            std::fs::write(&path, bytes).unwrap();
            std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(written).unwrap();
        };
        write(&bad);
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        reader.show("a", &None);
        let ask = |reader: &Reader<Details>| reader.want(std::iter::once(path.as_path()), &ctx);
        ask(&reader);
        until("the details never came", || reader.get(&path).is_some());
        assert!(reader.get(&path).unwrap().trouble.is_some());
        write(&good);
        // (not before it has rested, which is as long as the failure took)
        until("it was not read again", || {
            reader.listed_again();
            ask(&reader);
            reader.get(&path).is_some_and(|d| d.trouble.is_none() && d.length == Some(1.0))
        });
    }

    /// The small waveforms asked for in a wide window are not read on once it is too narrow for them.
    #[test]
    fn a_window_too_narrow_for_the_small_waveforms_asks_for_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(1, 1)).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.show_workspace = true;
        app.ui.workspace_dir = dir.path().to_str().unwrap().to_owned();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut crate::SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        for _ in 0..500 {
            h.run_steps(1);
            let thumbs = &h.state().workspace.thumbs;
            if thumbs.get(&path).is_some() && !thumbs.shared.state().running {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let waiting = |h: &egui_kittest::Harness<'_, crate::SoundApp>| h.state().workspace.thumbs.shared.state().jobs.len();
        // Stands in for a thread that is slow to read, so what is asked for stays asked for.
        h.state().workspace.thumbs.shared.state().running = true;
        h.state().workspace.thumbs.listed_again();
        h.run_steps(1);
        assert_eq!(waiting(&h), 1);
        h.set_size(egui::vec2(420.0, 1000.0));
        h.run_steps(3);
        assert_eq!(waiting(&h), 0);
    }

    /// An agent opens the window, or uses it, on a folder the person turned to.
    #[test]
    fn an_agent_that_opens_or_uses_the_window_reads_only_what_it_may() {
        let (dir, allowed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(2, 2)).unwrap();
        let agent = file_access::AutomationRoots::new(&[allowed.path()], &[]).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.show_workspace = true;
        app.ui.workspace_dir = dir.path().to_str().unwrap().to_owned();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut crate::SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        let read = |h: &mut egui_kittest::Harness<'_, crate::SoundApp>, length: Option<f64>| {
            for _ in 0..500 {
                h.run_steps(1);
                if h.state().workspace.details.get(&path).is_some_and(|d| d.length == length) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("never read as {length:?}: {:?}", h.state().workspace.details.get(&path));
        };
        read(&mut h, Some(2.0));
        // Closed and opened again by the agent.
        file_access::confine(agent.as_ref(), || {
            h.state_mut().run("window.workspace_close", serde_json::json!({})).unwrap();
            h.state_mut().run("window.workspace", serde_json::json!({})).unwrap();
        });
        read(&mut h, None);
        // The person scrolls there, and then the agent does, by input it sends.
        let over = {
            use egui_kittest::kittest::Queryable;
            h.get_by_label("Take.wav").rect().center()
        };
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        h.event(egui::Event::PointerMoved(over));
        h.event(wheel.clone());
        read(&mut h, Some(2.0));
        h.state_mut().agent_input_roots = agent.clone();
        h.event(wheel);
        h.run_steps(1);
        read(&mut h, None);
    }

    #[test]
    fn a_file_kept_online_is_not_opened_for_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Away.wav");
        std::fs::write(&path, wav(2, 2)).unwrap();
        let here = Stamp::of(&path).unwrap();
        assert!(Details::read(&path, Some(here), || true).length.is_some());
        let away = Details::read(&path, Some(Stamp { online: true, ..here }), || true);
        assert!(away.online() && away.length.is_none() && away.trouble.is_none());
    }

    #[test]
    fn the_dates_come_without_reading_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(1, 1)).unwrap();
        let (mut reader, ctx) = (Reader::<Details>::default(), egui::Context::default());
        reader.show("a", &None);
        reader.want_all(std::iter::once(path.as_path()), true);
        reader.want(std::iter::empty(), &ctx);
        until("the thread never ended", || !reader.shared.state().running);
        assert_eq!(reader.with(|_, stamps| stamps.get(&path).copied()), Some(Stamp::of(&path)));
        assert_eq!(reader.get(&path), None);
    }

    #[test]
    fn the_dates_are_asked_for_again_only_of_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = ["1.wav", "2.wav", "3.wav"].map(|n| dir.path().join(n));
        let reader = Reader::<Details>::default();
        let ask = |files: &[PathBuf]| reader.want_all(files.iter().map(PathBuf::as_path), true);
        ask(&paths[..2]);
        work(&reader.shared, &egui::Context::default());
        ask(&paths);
        assert_eq!(Vec::from(std::mem::take(&mut reader.shared.state().dated)), [paths[2].clone()]);
    }

    #[test]
    fn a_folder_that_was_left_is_not_read_on() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Shared::<Details>::default());
        shared.state().jobs = (0..3).map(|i| dir.path().join(format!("{i}.wav"))).collect();
        shared.left.store(true, Ordering::Relaxed);
        work(&shared, &egui::Context::default());
        assert!(shared.state().known.is_empty());
    }

    /// A script turns the window to a folder outside what it may read.
    #[test]
    fn a_folder_a_script_turns_to_is_read_only_as_far_as_the_script_may_read() {
        let (dir, allowed) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let path = dir.path().join("Take.wav");
        std::fs::write(&path, wav(2, 2)).unwrap();
        let script = file_access::AutomationRoots::new(&[allowed.path()], &[]).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.show_workspace = true;
        app.ui.workspace_dir = allowed.path().to_str().unwrap().to_owned();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut crate::SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(5);
        let turn = serde_json::json!({"workspace_dir": dir.path()});
        file_access::confine(script.as_ref(), || h.state_mut().run("ui.set", turn)).unwrap();
        for _ in 0..500 {
            h.run_steps(1);
            if h.state().workspace.details.get(&path).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let d = h.state().workspace.details.get(&path).expect("the details never came");
        assert_eq!((d.length, d.channels), (None, None), "{d:?}");
    }
}
