//! Opening a session in two steps, so a host can read a big one on a worker thread: an
//! [`OpenRequest`] reads the session file and the audio it names without the engine, and
//! [`Engine::offer_session`] hands the result over for `session.open` (or `session.revert`) to
//! put in place.

use super::overviews::Overviews;
use super::session::{SourceReader, install_session, load_session};
use super::{Engine, EngineError, Path, PathBuf, Result, Session, file_key};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// How far reading a session got. Shared with the worker that reads it.
#[derive(Debug, Default)]
pub struct OpenProgress {
    cancelled: AtomicBool,
    files: AtomicUsize,
    files_done: AtomicUsize,
    samples: AtomicU64,
    samples_done: AtomicU64,
}

impl OpenProgress {
    /// Stop at the next audio file: one being decoded into memory can't stop early.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    /// The sources read and how many there are: `None` while the session file itself is read.
    pub fn sources(&self) -> Option<(usize, usize)> {
        let files = self.files.load(Ordering::Acquire);
        (files > 0).then(|| (self.files_done.load(Ordering::Relaxed).min(files), files))
    }

    /// The share of the audio read, from 0 to 1, a long file counting for more than a short one.
    pub fn fraction(&self) -> f32 {
        let all = self.samples.load(Ordering::Relaxed);
        if all == 0 {
            return 0.0;
        }
        (self.samples_done.load(Ordering::Relaxed) as f64 / all as f64).clamp(0.0, 1.0) as f32
    }

    pub(super) fn begin(&self, s: &Session) {
        self.samples.store(s.sources.iter().fold(0, |n: u64, src| n.saturating_add(weight(src))), Ordering::Relaxed);
        self.files.store(s.sources.len(), Ordering::Release);
    }

    pub(super) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(EngineError::Io("opening the session was cancelled".into()));
        }
        Ok(())
    }

    pub(super) fn read(&self, weight: u64) {
        let done = self.samples_done.load(Ordering::Relaxed);
        self.samples_done.store(done.saturating_add(weight), Ordering::Relaxed);
        self.files_done.fetch_add(1, Ordering::Relaxed);
    }
}

/// What a source counts for in [`OpenProgress::fraction`]. The numbers are the session file's
/// own, so they can be anything.
pub(super) fn weight(src: &soundcraft_model::Source) -> u64 {
    src.frames.saturating_mul(src.channels as u64).max(1)
}

/// A session to read, with the settings of the engine that will open it.
pub struct OpenRequest {
    path: PathBuf,
    reader: SourceReader,
}

impl OpenRequest {
    pub fn new(e: &Engine, path: impl Into<PathBuf>) -> Self {
        // The rate is the session's, known once its file is read.
        let path = path.into();
        let mut reader = SourceReader::new(e, 0, super::DecodedAudioUse::default());
        reader.overviews = Overviews::of_session(&path, e);
        Self { path, reader }
    }

    /// Reads the session and its audio. Paths are checked against the automation roots of the
    /// thread this runs on ([`crate::file_access::confine`]).
    pub fn read(self, progress: &OpenProgress) -> Result<LoadedSession> {
        load_session(self.reader, &self.path, &self.path, None, progress)
    }
}

/// A session read by [`OpenRequest::read`], not open yet.
pub struct LoadedSession {
    pub(super) session: Session,
    pub(super) path: PathBuf,
    /// It is a backup: once open, Save asks where to put it.
    pub(super) backup: bool,
    pub(super) missing: Vec<String>,
    /// The fingerprint of the file as it was read ([`super::changed_on_disk`]).
    pub(super) seen: blake3::Hash,
}

impl Engine {
    /// Hands over a session read off the UI thread: the next `session.open` or `session.revert`
    /// of the same file puts it in place instead of reading the file again.
    pub fn offer_session(&mut self, loaded: LoadedSession) {
        self.offered_session = Some(loaded);
    }

    /// Drops a session offered for a command that never ran.
    pub fn drop_offered_session(&mut self) {
        self.offered_session = None;
    }

    /// Opens the session offered for `path`; `None` when there isn't one.
    pub(super) fn open_offered(&mut self, path: &Path) -> Option<Result<Vec<String>>> {
        let loaded = self.offered_session.take_if(|l| file_key(&l.path) == file_key(path))?;
        // The command still checks the path may be read.
        if let Err(why) = crate::file_access::check_read(path) {
            return Some(Err(EngineError::Io(why)));
        }
        Some(Ok(install_session(self, loaded)))
    }
}
