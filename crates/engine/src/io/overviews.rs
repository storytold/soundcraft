//! Where a session keeps the waveform overviews of the takes it plays from disk: one peak file per
//! audio file, in [`FOLDER`] beside the session file (and so beside its `Audio Files`).
//!
//! The files are a cache. One that is missing, damaged or made from other audio is built again
//! from the take, and one that can't be written is left out: neither stops a session from opening.
//! A linked take outside the session has its peak file here too, so nothing is ever written next
//! to audio the session doesn't own.
//!
//! None is saved inside a Media Folder, where a session may be kept: on Windows a scan of the folder fails on a file
//! being written, and everywhere on a folder that changes under it, and opening a session starts one.

use super::{Path, PathBuf};
use crate::file_access::{self, AutomationRoots};
use crate::{Engine, EngineError, Result};
use soundcraft_mix::BuiltOverview;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, TryLockError};
use std::time::{Duration, Instant};

/// The folder of the peak files, in the session's folder.
pub(super) const FOLDER: &str = "Waveform Cache";
/// A part file untouched for this long is not being written any more.
const ABANDONED: Duration = Duration::from_secs(60 * 60);
/// The most memory held by overviews that wait to be written: those of about four hours of stereo
/// at 48 kHz. One that finds no room is left out, and built again on the next open.
const MAX_WAITING: usize = 64 << 20;
/// The most files with work waiting.
const MAX_FILES: usize = 4096;
/// The longest a change of the Media Folders waits for the overview being written.
const ACTIVATION_WAIT: Duration = Duration::from_secs(2);

/// The Media Folders as they are now, shared with the thread that writes: they can change between
/// opening a session and writing its last overview.
#[derive(Clone, Debug, Default)]
pub(crate) struct MediaFolders(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    folders: RwLock<super::managed::Settings>,
    /// Read-locked by the writer while it works on files, so that a change of the folders can wait
    /// until the work that was under way is done.
    working: RwLock<()>,
}

impl MediaFolders {
    /// Uses `settings` from the next job on, without waiting for one under way.
    pub(crate) fn set(&self, settings: &super::managed::Settings) {
        self.0.folders.write().unwrap_or_else(PoisonError::into_inner).clone_from(settings);
    }

    /// [`MediaFolders::set`], and when the folders change, waits for the job under way, for no
    /// longer than [`ACTIVATION_WAIT`] so a drive that hangs can't hold the caller up: a scan that
    /// follows then does not meet a file that job writes. Whether it was done. A job that starts
    /// later already sees the new folders.
    pub(crate) fn activate(&self, settings: &super::managed::Settings) -> bool {
        self.activate_within(settings, ACTIVATION_WAIT)
    }

    fn activate_within(&self, settings: &super::managed::Settings, within: Duration) -> bool {
        let changed = *self.0.folders.read().unwrap_or_else(PoisonError::into_inner) != *settings;
        self.set(settings);
        if !changed {
            return true;
        }
        let until = Instant::now() + within;
        loop {
            match self.0.working.try_write() {
                Ok(_) => return true,
                Err(TryLockError::Poisoned(_)) => return true,
                Err(TryLockError::WouldBlock) if Instant::now() >= until => return false,
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    }

    /// Held while files are worked on.
    fn working(&self) -> std::sync::RwLockReadGuard<'_, ()> {
        self.0.working.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the peak file at `path` would be in one.
    fn hold(&self, path: &Path) -> bool {
        // The folder itself: it may be a link, or a Media Folder of its own, made or not.
        let settings = self.0.folders.read().unwrap_or_else(PoisonError::into_inner).clone();
        path.parent().is_some_and(|folder| settings.would_hold(folder))
    }
}

/// The peak files of the session in one folder.
#[derive(Clone, Debug)]
pub(crate) struct Overviews {
    dir: PathBuf,
    media: MediaFolders,
    cleaned: Arc<AtomicBool>,
}

impl Overviews {
    /// Those of the session file at `session`, opened in `e`.
    pub(crate) fn of_session(session: &Path, e: &Engine) -> Option<Overviews> {
        let full = std::path::absolute(session).ok()?;
        let dir = full.parent()?.to_path_buf();
        e.media_folders.set(&e.media_catalog);
        Some(Overviews { dir, media: e.media_folders.clone(), cleaned: Arc::default() })
    }

    /// These, for the session file at `session` instead.
    pub(crate) fn beside(self, session: &Path) -> Option<Overviews> {
        let dir = std::path::absolute(session).ok()?.parent()?.to_path_buf();
        Some(Overviews { dir, ..self })
    }

    /// The peak file of the audio file at `audio`. It is named after the audio file's place in
    /// the session's folder, so a session moved or copied with its media keeps its overviews;
    /// for a take elsewhere, after its whole path.
    pub(crate) fn file_of(&self, audio: &Path) -> OverviewFile {
        let place = audio.strip_prefix(&self.dir).unwrap_or(audio);
        // Separators and `.` are left out, so one file has one name however its path is spelled.
        let mut name = blake3::Hasher::new();
        for part in place.components() {
            name.update(part.as_os_str().as_encoded_bytes()).update(&[0]);
        }
        let name = name.finalize().to_hex();
        let path = self.dir.join(FOLDER).join(format!("{}.peaks", name.get(..32).unwrap_or(&name)));
        OverviewFile { path, media: self.media.clone(), cleaned: Arc::clone(&self.cleaned) }
    }
}

/// One take's peak file.
#[derive(Clone, Debug)]
pub(crate) struct OverviewFile {
    path: PathBuf,
    media: MediaFolders,
    /// Whether this open of the session has had its folder cleaned up.
    cleaned: Arc<AtomicBool>,
}

impl OverviewFile {
    /// Whether it would be in a Media Folder, by the folders set now.
    pub(super) fn in_media_folder(&self) -> bool {
        self.media.hold(&self.path)
    }
}

impl soundcraft_mix::OverviewStore for OverviewFile {
    /// The first one asked for since the session opened has the folder cleaned up too, off this thread: a part left
    /// beside an overview that is whole would stay, as that one isn't written again.
    fn open(&self) -> Option<super::OpenFile> {
        if !self.cleaned.swap(true, Ordering::Relaxed)
            && let Some(w) = writer()
        {
            w.clean_up(self);
        }
        super::open_read(&self.path).ok()
    }

    /// Hands the overview to a thread that writes it: opening a session never waits for it.
    fn save(&self, built: BuiltOverview) {
        match file_access::check_write(&self.path) {
            Ok(()) => match writer() {
                Some(w) => w.write(self, built),
                None => not_saved(&"its writer did not start"),
            },
            Err(why) => not_saved(&why),
        }
    }
}

fn not_saved(why: &dyn std::fmt::Display) {
    log::info!("a waveform overview was not saved: {why}");
}

/// The work handed over and not done yet.
#[derive(Default)]
struct Waiting {
    bytes: usize,
    paths: HashSet<PathBuf>,
}

/// One job's place in [`Waiting`], given back when the job is done or dropped.
struct Place {
    waiting: Arc<Mutex<Waiting>>,
    path: PathBuf,
    bytes: usize,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.bytes = waiting.bytes.saturating_sub(self.bytes);
        waiting.paths.remove(&self.path);
    }
}

/// `roots`: the automation roots in force where the take was opened.
enum Job {
    Write {
        file: OverviewFile,
        built: BuiltOverview,
        roots: Option<Arc<AutomationRoots>>,
        place: Place,
    },
    /// Removes what stopped runs left in the folder of `file`.
    CleanUp {
        file: OverviewFile,
        roots: Option<Arc<AutomationRoots>>,
        place: Place,
    },
    /// Answers once the jobs before it are done.
    Settle(Sender<()>),
}

/// Hands jobs to the thread that does them. It never waits for that thread, and what the jobs hold
/// is limited, so a drive that is slow or hangs costs neither time nor more and more memory.
struct Writer {
    jobs: Sender<Job>,
    waiting: Arc<Mutex<Waiting>>,
    /// The most bytes that may wait.
    most: usize,
}

impl Writer {
    fn new(most: usize) -> (Writer, Receiver<Job>) {
        let (jobs, rx) = channel();
        (Writer { jobs, waiting: Arc::default(), most }, rx)
    }

    /// A place for `bytes` of work on `path`, unless some waits for it already or there is no room.
    /// Alone, an overview of any size has room.
    fn place(&self, path: &Path, bytes: usize) -> Option<Place> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let total = waiting.bytes.saturating_add(bytes);
        let room = waiting.paths.len() < MAX_FILES && (waiting.bytes == 0 || total <= self.most);
        if !room || !waiting.paths.insert(path.to_path_buf()) {
            return None;
        }
        waiting.bytes = total;
        Some(Place { waiting: Arc::clone(&self.waiting), path: path.to_path_buf(), bytes })
    }

    fn write(&self, file: &OverviewFile, built: BuiltOverview) {
        let Some(place) = self.place(&file.path, built.size()) else {
            return not_saved(&"earlier ones are still being written");
        };
        if self.jobs.send(Job::Write { file: file.clone(), built, roots: file_access::current(), place }).is_err() {
            not_saved(&"its writer stopped");
        }
    }

    fn clean_up(&self, file: &OverviewFile) {
        let Some(place) = file.path.parent().and_then(|dir| self.place(dir, 0)) else { return };
        // If the writer stopped, they stay until another run.
        let _ = self.jobs.send(Job::CleanUp { file: file.clone(), roots: file_access::current(), place });
    }
}

fn run(jobs: Receiver<Job>) {
    for job in jobs {
        match job {
            Job::Write { file, built, roots, place } => {
                let working = file.media.working();
                if let Err(why) = file_access::confine(roots.as_ref(), || write(&file, &built)) {
                    not_saved(&why);
                }
                drop(working);
                drop(built);
                drop(place);
            }
            Job::CleanUp { file, roots, place } => {
                let working = file.media.working();
                file_access::confine(roots.as_ref(), || clean_up(&file));
                drop(working);
                drop(place);
            }
            Job::Settle(done) => drop(done.send(())),
        }
    }
}

/// The one writer, started by the first overview; `None` when its thread could not start.
static WRITER: OnceLock<Option<Writer>> = OnceLock::new();

fn writer() -> Option<&'static Writer> {
    let start = || {
        let (writer, jobs) = Writer::new(MAX_WAITING);
        std::thread::Builder::new().name("soundcraft-overviews".into()).spawn(move || run(jobs)).ok().map(|_| writer)
    };
    WRITER.get_or_init(start).as_ref()
}

/// Removes the parts left by runs that stopped while they wrote an overview. A recent one may be
/// another run's, still being written.
fn clean_up(file: &OverviewFile) {
    let Some(dir) = file.path.parent().filter(|_| !file.in_media_folder()) else { return };
    let abandoned = |n: &str| {
        let changed = super::file_stamp(dir.join(n)).ok().flatten();
        changed.and_then(|(_, at)| at.elapsed().ok()).is_some_and(|age| age > ABANDONED)
    };
    super::remove_files_named(dir, |n| n.contains(".peaks.") && n.ends_with(".part") && abandoned(n));
}

/// Writes the peak file beside its place and moves it there, so a crash part-way leaves the
/// file as it was.
fn write(file: &OverviewFile, built: &BuiltOverview) -> Result<()> {
    let refused = || if file.in_media_folder() { Err(std::io::Error::other("it would be in a Media Folder")) } else { Ok(()) };
    refused().map_err(|why| EngineError::Io(why.to_string()))?;
    let path = file.path.as_path();
    let dir = path.parent().unwrap_or(Path::new(""));
    // The session's own folder is not made: a session deleted meanwhile does not come back.
    super::make_folder_in_place(dir)?;
    for tmp in super::temp_names(path) {
        let Some(part) = super::create_new_file(&tmp)? else { continue };
        let mut out = std::io::BufWriter::new(part);
        let written =
            built.write_to(&mut out).and_then(|()| craft_atomic::sync_file(&out.into_inner().map_err(std::io::IntoInnerError::into_error)?));
        // Writing a long take's takes a while: a Media Folder may have been set meanwhile.
        let written = written.and_then(|()| refused());
        return super::replace_with(&tmp, path, written);
    }
    Err(EngineError::Io(format!("{}: no name left to write it under", path.display())))
}

/// Waits until every overview handed over so far is written, for a program about to exit: its
/// writer would stop part-way, and the next open would scan the take again. No longer than
/// `within`, so a drive that hangs can't keep the program running. Whether all were done.
pub fn finish_overviews(within: Duration) -> bool {
    let Some(Some(writer)) = WRITER.get() else { return true };
    let (tx, rx) = channel();
    writer.jobs.send(Job::Settle(tx)).is_ok() && rx.recv_timeout(within).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_mix::OverviewStore;

    /// Hands every overview to `writer`, whose thread is stuck.
    struct Stuck<'a> {
        writer: &'a Writer,
        file: OverviewFile,
    }

    impl OverviewStore for Stuck<'_> {
        fn open(&self) -> Option<super::super::OpenFile> {
            None
        }

        fn save(&self, built: BuiltOverview) {
            self.writer.write(&self.file, built);
        }
    }

    #[test]
    fn turning_on_a_media_folder_waits_for_the_write_under_way_but_not_forever() {
        let folders = MediaFolders::default();
        let on = super::super::managed::Settings { enabled: true, folders: vec![std::env::temp_dir()], ..Default::default() };
        let (short, long) = (Duration::from_millis(50), Duration::from_secs(30));
        // A write is under way: a change is not complete, and the next job sees it.
        let working = folders.working();
        let before = Instant::now();
        assert!(!folders.activate_within(&on, short));
        assert!(before.elapsed() >= short);
        assert_eq!(*folders.0.folders.read().unwrap(), on);
        drop(working);
        // Nothing is under way, or the folders stay as they are: no wait.
        let off = super::super::managed::Settings::default();
        assert!(folders.activate_within(&off, long));
        // The write ends while the change waits for it.
        let ends = std::thread::scope(|scope| {
            let (started, running) = channel();
            let shared = &folders;
            scope.spawn(move || {
                let working = shared.working();
                started.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
                drop(working);
            });
            running.recv().unwrap();
            let before = Instant::now();
            let done = folders.activate_within(&on, long);
            assert!(before.elapsed() >= Duration::from_millis(50), "it waited for the write");
            done
        });
        assert!(ends);
        // The same folders again wait for nothing.
        let working = folders.working();
        assert!(folders.activate_within(&on, short));
        drop(working);
    }

    #[test]
    fn a_stuck_drive_neither_holds_up_opening_takes_nor_fills_memory() {
        let dir = std::env::temp_dir().join(format!("soundcraft-overviews-stuck-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("Take.wav");
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 200_000]] };
        std::fs::write(&take, craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let session = dir.join("Song.scraft");
        let overviews = Overviews::of_session(&session, &Engine::default()).unwrap();
        // Nobody takes the jobs until the end.
        let most = 50_000;
        let (writer, jobs) = Writer::new(most);
        let held = || {
            let waiting = writer.waiting.lock().unwrap();
            (waiting.bytes, waiting.paths.len())
        };
        let open = |name: &str| {
            let store = Stuck { writer: &writer, file: overviews.file_of(&dir.join(name)) };
            let opened = soundcraft_mix::open_streamed_kept(&take, 48_000, 1, &store).unwrap().unwrap();
            assert!(soundcraft_mix::streamed(&opened).unwrap().overview()[0].iter().any(|p| p.1 > 0.4), "the waveform is there");
        };
        open("the same.wav");
        let one = held();
        assert!(one.0 > 0 && one.0 * 2 <= most);
        open("the same.wav");
        assert_eq!(held(), one, "one overview waits for a take, however often it is opened");
        for i in 0..50 {
            open(&format!("take {i}.wav"));
        }
        let full = held();
        assert!(full.0 <= most && full.1 > 1 && full.1 < 50, "{full:?}");
        // The drive answers again: what waited is written, and there is room for more.
        let Writer { jobs: sender, waiting, .. } = writer;
        drop(sender);
        run(jobs);
        let waiting = waiting.lock().unwrap();
        assert!(waiting.bytes == 0 && waiting.paths.is_empty());
        assert_eq!(std::fs::read_dir(dir.join(FOLDER)).unwrap().count(), full.1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
