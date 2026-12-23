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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

/// The folder of the peak files, in the session's folder.
pub(super) const FOLDER: &str = "Waveform Cache";
/// A part file untouched for this long is not being written any more.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

/// The Media Folders as they are now, shared with the thread that writes: they can change between
/// opening a session and writing its last overview.
#[derive(Clone, Debug, Default)]
pub(crate) struct MediaFolders(Arc<RwLock<super::managed::Settings>>);

impl MediaFolders {
    pub(crate) fn set(&self, settings: &super::managed::Settings) {
        self.0.write().unwrap_or_else(PoisonError::into_inner).clone_from(settings);
    }

    /// Whether the peak file at `path` would be in one.
    fn hold(&self, path: &Path) -> bool {
        // The folder itself: it may be a link, or a Media Folder of its own, made or not.
        let settings = self.0.read().unwrap_or_else(PoisonError::into_inner).clone();
        path.parent().is_some_and(|folder| settings.would_hold(folder))
    }
}

/// The peak files of the session in one folder.
#[derive(Clone, Debug)]
pub(crate) struct Overviews {
    dir: PathBuf,
    media: MediaFolders,
    /// Whether the folder was asked to be cleaned up since the session opened.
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
        if !self.cleaned.swap(true, Ordering::Relaxed) {
            queue(Job::CleanUp { file: self.clone(), roots: file_access::current() });
        }
        super::open_read(&self.path).ok()
    }

    /// Hands the overview to a thread that writes it: opening a session never waits for it.
    fn save(&self, built: BuiltOverview) {
        let roots = file_access::current();
        match file_access::check_write(&self.path) {
            Ok(()) => queue(Job::Write { file: self.clone(), built, roots }),
            Err(why) => not_saved(&why),
        }
    }
}

fn not_saved(why: &dyn std::fmt::Display) {
    log::info!("a waveform overview was not saved: {why}");
}

enum Job {
    /// `roots`: the automation roots in force where the take was opened.
    Write { file: OverviewFile, built: BuiltOverview, roots: Option<Arc<AutomationRoots>> },
    /// Removes the parts left in the folder of `file`.
    CleanUp { file: OverviewFile, roots: Option<Arc<AutomationRoots>> },
    /// Answers once the jobs before it are done.
    Settle(Sender<()>),
}

/// The thread that writes, started by the first overview; `None` when it could not start.
static WRITER: OnceLock<Option<Sender<Job>>> = OnceLock::new();

fn queue(job: Job) {
    let writer = WRITER.get_or_init(|| {
        let (tx, rx) = channel();
        let run = move || {
            for job in rx {
                match job {
                    Job::Write { file, built, roots } => {
                        if let Err(why) = file_access::confine(roots.as_ref(), || write(&file, &built)) {
                            not_saved(&why);
                        }
                    }
                    Job::CleanUp { file, roots } => file_access::confine(roots.as_ref(), || clean_up(&file)),
                    Job::Settle(done) => drop(done.send(())),
                }
            }
        };
        std::thread::Builder::new().name("soundcraft-overviews".into()).spawn(run).ok().map(|_| tx)
    });
    if writer.as_ref().is_none_or(|w| w.send(job).is_err()) {
        not_saved(&"its writer did not start");
    }
}

/// Removes the parts left by runs that stopped while they wrote an overview into the folder of `file`. A recent one may
/// be another run's, still being written.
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
        let written = built.write_to(&mut out).and_then(|()| out.into_inner().map_err(std::io::IntoInnerError::into_error)?.sync_all());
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
    writer.send(Job::Settle(tx)).is_ok() && rx.recv_timeout(within).is_ok()
}
