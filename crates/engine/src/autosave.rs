//! Crash-recovery copies of open sessions, one folder each, written in the background, and the
//! recovery of the ones left behind with unsaved work.

use crate::io::{Recording, open_session_linked, sanitize_name, take_file, take_header, take_part};
use crate::{Engine, EngineError, Result};
use craft_audio::{BitDepth, EncodeOptions};
use soundcraft_model::{Session, SourceAudio, SourceId};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

mod history {
    //! Immutable, numbered crash checkpoints. Only the writer that allocated a
    //! generation can retire it. A directory rename publishes all its parts together.
    use super::{Leftover, ORIGIN, ORIGIN_LEN, RECORDING, SESSION, io_error, saved_name, saved_since, write_synced};
    use crate::{EngineError, Result};
    use std::collections::{BTreeSet, VecDeque};
    use std::fs;
    use std::path::{Path, PathBuf};

    const KEEP: usize = 10;
    const DIGEST: &str = "digest";

    struct Version {
        dir: PathBuf,
        digest: String,
        media: BTreeSet<String>,
        remaining: Option<VecDeque<PendingFile>>,
    }

    // Once SESSION is gone the whole-checkpoint digest cannot be checked
    // again. Keep the identity and contents of only the remaining files.
    #[derive(PartialEq, Eq)]
    struct PendingFile {
        name: &'static str,
        hash: blake3::Hash,
        #[cfg(any(unix, windows))]
        handle: same_file::Handle,
    }

    impl PendingFile {
        fn capture(dir: &Path, name: &'static str) -> std::io::Result<Self> {
            use std::io::Read;
            let file = fs::File::open(dir.join(name))?;
            let hash = blake3::Hasher::new().update_reader((&file).take(crate::io::session_limit() + 1))?.finalize();
            Ok(Self {
                name,
                hash,
                #[cfg(any(unix, windows))]
                handle: same_file::Handle::from_file(file)?,
            })
        }

        fn unchanged(dir: &Path, remaining: &VecDeque<Self>) -> std::io::Result<bool> {
            let mut count = 0;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(expected) = remaining.iter().find(|file| name == file.name) else { return Ok(false) };
                if !entry.file_type()?.is_file() || Self::capture(dir, expected.name)? != *expected {
                    return Ok(false);
                }
                count += 1;
            }
            Ok(count == remaining.len())
        }
    }

    impl Version {
        // A separate Save As can put a project inside a live checkpoint or
        // replace it entirely. Even a valid digest must be the one we wrote.
        fn retire(&mut self) -> Result<bool> {
            let error = |e| io_error(&self.dir, e);
            match fs::symlink_metadata(&self.dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
                Err(e) => return Err(error(e)),
                Ok(m) if !m.is_dir() => return Ok(false),
                Ok(_) => {}
            }
            let remaining = if let Some(files) = &mut self.remaining {
                if !PendingFile::unchanged(&self.dir, files).map_err(error)? {
                    return Ok(false);
                }
                files
            } else {
                if Leftover::version_files(&self.dir, false).is_none() {
                    return Ok(false);
                }
                let Some(current) = checked(&self.dir).filter(|c| c.digest == self.digest) else { return Ok(false) };
                let files = [ORIGIN, ORIGIN_LEN, DIGEST]
                    .into_iter()
                    .chain(current.recording.then_some(RECORDING))
                    .map(|name| PendingFile::capture(&self.dir, name))
                    .collect::<std::io::Result<_>>()
                    .map_err(error)?;
                fs::remove_file(self.dir.join(SESSION)).map_err(error)?;
                self.remaining.insert(files)
            };
            // Never recurse into an entry added after the check.
            while let Some(file) = remaining.front() {
                let path = self.dir.join(file.name);
                fs::remove_file(&path).map_err(|e| io_error(&path, e))?;
                remaining.pop_front();
            }
            fs::remove_dir(&self.dir).map_err(|e| io_error(&self.dir, e))?;
            Ok(true)
        }
    }

    #[derive(Default)]
    pub(super) struct History {
        next: u64,
        live: VecDeque<Version>,
        // Both the flat session and a checkpoint taken over by another
        // project can outlive the numbered versions that share their media.
        mirrored: BTreeSet<String>,
        protected: BTreeSet<String>,
    }

    // The original three-field format is accepted only when the fourth file
    // is absent. Even an empty length record is covered in new checkpoints.
    fn digest(session: &str, origin: &str, plan: &str, origin_len: Option<&str>) -> String {
        let mut hash = blake3::Hasher::new();
        for field in [session, origin, plan].into_iter().chain(origin_len) {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }

    pub(super) fn sync(dir: &Path) -> Result<()> {
        #[cfg(unix)]
        fs::File::open(dir).and_then(|f| f.sync_all()).map_err(|e| io_error(dir, e))?;
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    }

    impl History {
        pub(super) fn publish(&mut self, dir: &Path, text: &str, origin: &str, origin_len: &str, plan: &str, media: BTreeSet<String>) -> Result<()> {
            let sum = digest(text, origin, plan, Some(origin_len));
            if self.live.back().is_some_and(|version| version.digest == sum) {
                return Ok(());
            }
            self.next += 1;
            let staging = dir.join(format!(".pending-{}", self.next));
            let committed = dir.join(format!("version-{:016}", self.next));
            fs::create_dir(&staging).map_err(|e| io_error(&staging, e))?;
            let mut created = Vec::new();
            let mut write = |name: &str, value: &str| {
                let file = staging.join(name);
                write_synced(&file, value.as_bytes()).map_err(|e| io_error(&file, e))?;
                created.push(file);
                Ok::<_, EngineError>(())
            };
            let result = (|| {
                write(ORIGIN, origin)?;
                write(ORIGIN_LEN, origin_len)?;
                if !plan.is_empty() {
                    write(RECORDING, plan)?;
                }
                write(DIGEST, &sum)?;
                // A complete document in staging must already be verifiable.
                write(SESSION, text)?;
                sync(&staging)?;
                #[cfg(windows)]
                {
                    let path = |p: &Path| p.to_str().map(str::to_owned).ok_or_else(|| EngineError::Io("Invalid recovery path".into()));
                    // canonicalize supplies the verbatim drive or UNC prefix for long profiles.
                    let parent = fs::canonicalize(dir).map_err(|e| io_error(dir, e))?;
                    let from = parent.join(format!(".pending-{}", self.next));
                    let to = parent.join(format!("version-{:016}", self.next));
                    winsafe::MoveFileEx(&path(&from)?, Some(&path(&to)?), winsafe::co::MOVEFILE::WRITE_THROUGH)
                        .map_err(|err| EngineError::Io(err.to_string()))?;
                }
                #[cfg(not(windows))]
                fs::rename(&staging, &committed).map_err(|e| io_error(&committed, e))?;
                Ok::<(), EngineError>(())
            })();
            if result.is_err() {
                for path in created {
                    let _ = fs::remove_file(path);
                }
                let _ = fs::remove_dir(&staging);
            }
            result?;
            self.live.push_back(Version { dir: committed, digest: sum, media, remaining: None });
            Ok(())
        }

        pub(super) fn mirror(&mut self, dir: &Path, text: &str) -> Result<()> {
            let path = dir.join(SESSION);
            let Some(version) = self.live.back() else { return Err(EngineError::Io("Missing autosave checkpoint".into())) };
            if let Err(err) = crate::io::replace_recovery_file(&path.with_extension("tmp"), &path, text.as_bytes()) {
                // A failed post-rename flush can leave either session on disk.
                // Protect both until a replacement is confirmed durable.
                if !matches!(path.try_exists(), Ok(false)) && !matches!(crate::io::read_session_text(&path), Ok(found) if found != text) {
                    self.mirrored.extend(version.media.iter().cloned());
                }
                return Err(err);
            }
            let old = std::mem::replace(&mut self.mirrored, version.media.clone());
            self.release(dir, old);
            Ok(())
        }

        fn release(&self, dir: &Path, files: BTreeSet<String>) {
            for name in files {
                if !self.mirrored.contains(&name) && !self.protected.contains(&name) && !self.live.iter().any(|v| v.media.contains(&name)) {
                    let audio = dir.join("Audio Files");
                    if fs::symlink_metadata(&audio).is_ok_and(|m| m.is_dir()) {
                        let _ = fs::remove_file(audio.join(name));
                    }
                }
            }
        }

        pub(super) fn owns(&self, left: &Leftover) -> bool {
            self.live.len() == left.earlier.len() + 1
                && self
                    .live
                    .iter()
                    .rev()
                    .zip(std::iter::once(left).chain(&left.earlier))
                    .all(|(v, l)| v.dir == l.location() && Some(&v.digest) == l.digest.as_ref() && Leftover::version_files(&v.dir, false).is_some())
        }

        // Called even for duplicate submissions. A failed sync or removal must
        // leave its owner in the queue until directory changes are durable.
        pub(super) fn finish(&mut self, dir: &Path) -> Result<()> {
            sync(dir)?;
            while self.live.len() > KEEP {
                let Some(old) = self.live.front_mut() else { break };
                let retired = old.retire()?;
                sync(dir)?;
                let Some(old) = self.live.pop_front() else { break };
                if retired {
                    self.release(dir, old.media);
                } else {
                    self.protected.extend(old.media);
                }
            }
            Ok(())
        }
    }

    fn read_small(path: &Path) -> Option<String> {
        use std::io::Read;
        let mut s = String::new();
        let max = crate::io::session_limit();
        fs::File::open(path).ok()?.take(max + 1).read_to_string(&mut s).ok()?;
        (s.len() as u64 <= max).then_some(s)
    }

    struct Checkpoint {
        origin: String,
        origin_len: Option<u64>,
        recording: bool,
        digest: String,
        legacy: bool,
    }

    // Old, unnumbered autosaves have no published digest. Compute one so
    // saving a recovery acknowledges only the exact files that were opened.
    fn snapshot(path: &Path) -> Option<Checkpoint> {
        let origin = read_small(&path.join(ORIGIN))?;
        let len = path.join(ORIGIN_LEN);
        let length = if len.try_exists().ok()? { Some(read_small(&len)?) } else { None };
        let plan = if path.join(RECORDING).try_exists().ok()? { read_small(&path.join(RECORDING)).filter(|s| !s.is_empty())? } else { String::new() };
        let text = crate::io::read_session_text(path.join(SESSION)).ok()?;
        let sum = digest(&text, &origin, &plan, length.as_deref());
        let origin_len = length.as_deref().and_then(|s| s.parse().ok());
        Some(Checkpoint { origin, origin_len, recording: !plan.is_empty(), digest: sum, legacy: length.is_none() })
    }

    fn checked(path: &Path) -> Option<Checkpoint> {
        let checkpoint = snapshot(path)?;
        (checkpoint.digest == read_small(&path.join(DIGEST))?).then_some(checkpoint)
    }

    fn mirrored_len(dir: &Path) -> Option<u64> {
        read_small(&dir.join(ORIGIN_LEN))?.trim().parse().ok()
    }

    // Audio is written before the checkpoint that references it. Older writers
    // used ordinary numbered WAV names, so never claim a complete old-style
    // file by name alone. Only a torn RIFF copy may lack the reserved suffix.
    fn interrupted_copy(path: &Path) -> Option<()> {
        use std::io::Read;
        let stem = path.file_name()?.to_str()?.strip_suffix(".wav")?;
        let reserved = stem.strip_suffix(".autosave");
        let (source, number) = reserved.unwrap_or(stem).rsplit_once(' ')?;
        let id = number.parse::<u64>().ok()?;
        if id == 0 || id.to_string() != number || super::sanitize_name(source) != source {
            return None;
        }
        let file = fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len();
        let mut header = [0; 12];
        let n = len.min(12) as usize;
        (&file).read_exact(&mut header[..n]).ok()?;
        if header[..n.min(4)] != b"RIFF"[..n.min(4)] || n > 8 && header[8..n] != b"WAVE"[..n - 8] {
            return None;
        }
        let size = u32::from_le_bytes(header[4..8].try_into().ok()?);
        (reserved.is_some() || n < 12 || len < u64::from(size) + 8).then_some(())
    }

    impl Leftover {
        /// Verified earlier checkpoints, most recent first.
        pub fn earlier(&self) -> &[Self] {
            &self.earlier
        }
        /// Earlier versions and newer on-disk projects require an explicit Save As.
        pub fn is_copy(&self) -> bool {
            self.copy
        }
        /// A flat compatibility record can veto a write-back, never authorize one
        /// in place of a numbered checkpoint's own verified length.
        pub(super) fn requires_copy(&self) -> bool {
            self.copy
                || self
                    .origin
                    .as_ref()
                    .is_some_and(|o| saved_since(Path::new(o), self.saved, self.origin_len) || mirrored_len(&self.dir) != self.origin_len)
        }
        /// Generation within this recovery folder, zero for legacy autosaves.
        pub fn number(&self) -> u64 {
            self.number
        }
        pub(super) fn location(&self) -> PathBuf {
            if self.number == 0 { self.dir.clone() } else { self.dir.join(format!("version-{:016}", self.number)) }
        }
        pub(super) fn handled(&self) -> bool {
            self.latest && self.digest.as_ref().is_some_and(|sum| read_small(&self.location().join("saved")).as_ref() == Some(sum))
        }
        pub(crate) fn validate(&self) -> Result<()> {
            if self.number == 0 && self.digest.is_none() {
                return Ok(());
            }
            let current = if self.number == 0 { snapshot(&self.dir) } else { checked(&self.location()) };
            if !current.is_some_and(|c| {
                self.digest.as_ref() == Some(&c.digest)
                    && self.origin.as_deref().unwrap_or_default() == c.origin
                    && self.origin_len == c.origin_len
                    && self.recording == c.recording
            }) {
                return Err(EngineError::Io("Damaged or changed backup. Choose another version.".into()));
            }
            Ok(())
        }
        fn version_files(folder: &Path, allow_markers: bool) -> Option<()> {
            for entry in fs::read_dir(folder).ok()? {
                let entry = entry.ok()?;
                let filename = entry.file_name();
                let name = filename.to_str()?;
                if !entry.file_type().ok()?.is_file()
                    || !(matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING | DIGEST)
                        || allow_markers && matches!(name, "saved" | ".saved.tmp"))
                {
                    return None;
                }
            }
            Some(())
        }

        // A torn checkpoint can leave only its flat mirror usable. Allow an
        // explicit discard if the mirror accounts for the writer's digest and
        // the damaged document hasn't been replaced by another project.
        pub(super) fn owns_damaged_version(&self, folder: &Path) -> Option<()> {
            let id = folder.file_name()?.to_str()?.strip_prefix("version-")?.parse::<u64>().ok()?;
            if id == 0 || self.dir.join(format!("version-{id:016}")) != folder {
                return None;
            }
            Self::version_files(folder, true)?;
            let text = crate::io::read_session_text(folder.join(SESSION)).ok()?;
            if serde_json::from_str::<serde::de::IgnoredAny>(&text).is_ok() || read_small(&folder.join(DIGEST))? != snapshot(&self.dir)?.digest {
                return None;
            }
            Some(())
        }

        // A pending directory is never a published version. Its contents can
        // be incomplete, but it cannot contain subfolders or unrelated files.
        pub(super) fn pending(folder: &Path) -> Option<()> {
            let name = folder.file_name()?.to_str()?;
            let number = name.strip_prefix(".pending-")?.parse::<u64>().ok()?;
            (number != 0 && name == format!(".pending-{number}")).then_some(())?;
            Self::version_files(folder, false)?;
            let session = folder.join(SESSION);
            if session.try_exists().ok()? && checked(folder).is_none() {
                // A separate Save As can also be named session.scraft. Only
                // accept an unverified document if its JSON was cut short.
                use std::io::Read;
                let mut bytes = Vec::new();
                let limit = crate::io::session_limit();
                fs::File::open(session).ok()?.take(limit + 1).read_to_end(&mut bytes).ok()?;
                if bytes.len() as u64 > limit || !serde_json::from_slice::<serde::de::IgnoredAny>(&bytes).is_err_and(|e| e.is_eof()) {
                    return None;
                }
            }
            Some(())
        }

        // A user can Save As inside a backup. Only remove the files the
        // writer owns, including copies referenced by retained checkpoints.
        pub(super) fn owns_children(&self) -> Option<()> {
            #[derive(serde::Deserialize)]
            struct Copies {
                #[serde(default)]
                sources: Vec<soundcraft_model::Source>,
            }
            let audio = self.dir.join("Audio Files");
            let check_audio = audio.try_exists().ok()?;
            let mut paths = BTreeSet::new();
            // The flat session is replaced after publication, separately from
            // its metadata. It may still be any retained version, or absent.
            let mirror = self.dir.join(SESSION);
            let mut unmatched = if self.number != 0 && mirror.try_exists().ok()? { Some(crate::io::read_session_text(mirror).ok()?) } else { None };
            for left in std::iter::once(self).chain(&self.earlier) {
                let folder = left.location();
                if left.number != 0 {
                    Self::version_files(&folder, true)?;
                }
                if !check_audio && unmatched.is_none() {
                    continue;
                }
                let text = crate::io::read_session_text(folder.join(SESSION)).ok()?;
                if unmatched.as_ref() == Some(&text) {
                    unmatched = None;
                }
                if check_audio {
                    let copies = serde_json::from_str::<Copies>(&text).ok()?;
                    paths.extend(copies.sources.into_iter().filter(|s| s.unsaved && !crate::io::linked(s)).map(|s| PathBuf::from(s.path)));
                }
            }
            if unmatched.is_some() {
                return None;
            }
            if check_audio {
                for entry in fs::read_dir(audio).ok()? {
                    let entry = entry.ok()?;
                    if !entry.file_type().ok()?.is_file() {
                        return None;
                    }
                    if !paths.contains(&entry.path()) {
                        (self.number != 0).then_some(())?;
                        interrupted_copy(&entry.path())?;
                    }
                }
            }
            Some(())
        }
        pub(super) fn newest(dir: PathBuf) -> Option<Self> {
            let mut ids = Vec::new();
            for entry in fs::read_dir(&dir).ok()?.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir())
                    && let Some(n) = entry.file_name().to_str().and_then(|s| s.strip_prefix("version-")).and_then(|s| s.parse::<u64>().ok())
                    && n > 0
                {
                    ids.push(n);
                }
            }
            ids.sort_unstable_by(|a, b| b.cmp(a));
            let candidate = |(index, number): (usize, u64)| {
                let path = if number == 0 { dir.clone() } else { dir.join(format!("version-{number:016}")) };
                let mut copy = index != 0;
                let checkpoint = match (index, number) {
                    (0, 0) => snapshot(&path),
                    (_, 0) => None,
                    _ => Some(checked(&path)?),
                };
                let (origin, origin_len, recording, digest) = if let Some(c) = checkpoint {
                    copy |= number != 0 && c.legacy;
                    (c.origin, c.origin_len, c.recording, Some(c.digest))
                } else {
                    (read_small(&path.join(ORIGIN)).unwrap_or_default(), mirrored_len(&path), path.join(RECORDING).is_file(), None)
                };
                let origin = (!origin.is_empty()).then_some(origin);
                let session = path.join(SESSION);
                let saved = fs::metadata(&session).ok()?.modified().ok()?;
                let name = saved_name(&session)?;
                let mut left = Self {
                    dir: dir.clone(),
                    name,
                    origin,
                    origin_len,
                    latest: index == 0 && digest.is_some(),
                    digest,
                    saved,
                    recording,
                    number,
                    copy,
                    earlier: Vec::new(),
                };
                left.copy = left.requires_copy();
                Some(left)
            };
            let legacy = ids.is_empty() && dir.join("lock").is_file() && matches!(dir.join(super::LOCK).try_exists(), Ok(false));
            let mut found = ids.into_iter().enumerate().filter_map(candidate).take(KEEP);
            let Some(mut newest) = found.next() else {
                // The compatibility files weren't published together. Never
                // write back to their origin or repair an unverified take.
                if legacy {
                    return candidate((0, 0));
                }
                let mut fallback = candidate((1, 0))?;
                fallback.recording = false;
                return Some(fallback);
            };
            newest.earlier = found.collect();
            Some(newest)
        }
    }
}

const SESSION: &str = "session.scraft";
const ORIGIN: &str = "origin";
/// The length of the session file `ORIGIN` names, as it was when the folder was written.
const ORIGIN_LEN: &str = "origin-length";
// An older scanner deletes folders containing "lock" on a timestamp check.
pub(crate) const LOCK: &str = "checkpoints.lock";
/// The plan of a recording still running when the folder was written.
const RECORDING: &str = "recording.json";
/// While changes keep coming, the newest is written at most this often.
const INTERVAL: Duration = Duration::from_secs(1);
const STOPPED: &str = "the autosave thread stopped";

/// Writes autosaves on a thread of its own, so the UI never waits on the disk.
pub struct Autosaver {
    jobs: Option<Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
}

enum Job {
    Write(Arc<Session>, Option<String>, Option<Recording>),
    /// Done with the session's folder: keep it for the next launch, or delete it.
    Close(bool),
    Flush(Sender<std::result::Result<(), String>>),
}

impl Autosaver {
    /// A writer for autosave folders under `root`.
    pub fn new(root: PathBuf) -> Autosaver {
        let (tx, rx) = channel();
        let failure = Arc::new(Mutex::new(None));
        let writer = Writer { root, failure: Arc::clone(&failure), folder: None, pending: None, last: None, written: Ok(()) };
        let thread = std::thread::Builder::new().name("soundcraft-autosave".into()).spawn(move || writer.run(&rx));
        if let Err(e) = &thread {
            report(&failure, format!("{STOPPED}: {e}"));
        }
        Autosaver { jobs: Some(tx), thread: thread.ok(), failure }
    }

    /// Autosave `session`, opened from the session file `origin`, soon, with the plan of the
    /// recording running in it.
    pub fn write(&self, session: Arc<Session>, origin: Option<String>, recording: Option<Recording>) {
        self.send(Job::Write(session, origin, recording));
    }

    /// Done with the open session's folder: keep it for the next launch, or delete it.
    pub fn close(&self, keep: bool) {
        self.send(Job::Close(keep));
    }

    /// Wait until everything handed over so far is done. A failure returned here isn't reported
    /// again by `failure`.
    pub fn flush(&self) -> Result<()> {
        let (tx, rx) = channel();
        self.send(Job::Flush(tx));
        let done = rx.recv().unwrap_or_else(|_| Err(STOPPED.into()));
        if done.is_err() {
            self.failure();
        }
        done.map_err(EngineError::Io)
    }

    /// The newest failure since the last call.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn send(&self, job: Job) {
        if self.jobs.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
            report(&self.failure, STOPPED.into());
        }
    }
}

impl Drop for Autosaver {
    /// What was handed over is written, and an open folder stays for the next launch.
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The writer thread.
struct Writer {
    root: PathBuf,
    failure: Arc<Mutex<Option<String>>>,
    /// The open session's folder.
    folder: Option<Autosave>,
    /// The newest session not written yet.
    pending: Option<(Arc<Session>, Option<String>, Option<Recording>)>,
    last: Option<Instant>,
    /// How the newest write into the open folder went, for `Flush`.
    written: std::result::Result<(), String>,
}

impl Writer {
    fn run(mut self, jobs: &Receiver<Job>) {
        loop {
            let wait = match (&self.pending, self.last) {
                (None, _) => Duration::MAX,
                (Some(_), last) => last.map_or(Duration::ZERO, |t| INTERVAL.saturating_sub(t.elapsed())),
            };
            match jobs.recv_timeout(wait) {
                Ok(Job::Write(session, origin, recording)) => self.pending = Some((session, origin, recording)),
                Ok(Job::Flush(reply)) => {
                    self.write_pending();
                    let _ = reply.send(self.written.clone());
                }
                Ok(Job::Close(keep)) => {
                    if keep {
                        self.write_pending();
                    }
                    self.pending = None;
                    self.written = Ok(());
                    if let Some(a) = self.folder.take()
                        && !keep
                    {
                        a.discard();
                    }
                }
                Err(RecvTimeoutError::Timeout) => self.write_pending(),
                Err(RecvTimeoutError::Disconnected) => {
                    self.write_pending();
                    return;
                }
            }
        }
    }

    fn write_pending(&mut self) {
        let Some((session, origin, recording)) = self.pending.take() else { return };
        self.last = Some(Instant::now());
        let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            if self.folder.is_none() {
                self.folder = Some(Autosave::create(&self.root, &session.name)?);
            }
            self.folder.as_mut().map_or(Ok(()), |a| a.write(&session, origin.as_deref(), recording.as_ref()))
        }));
        self.written = match written {
            Ok(written) => written.map_err(|e| e.to_string()),
            Err(_) => Err("internal error (see the log)".into()),
        };
        if let Err(e) = &self.written {
            report(&self.failure, e.clone());
        }
    }
}

fn report(failure: &Mutex<Option<String>>, e: String) {
    log::warn!("autosave failed: {e}");
    *failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
}

// A confined save can be allowed to write inside a numbered checkpoint
// without being allowed to inspect the lock in its parent. Keep the resolved
// working folders available in memory for exactly the lifetime of each writer.
static ACTIVE_FOLDERS: Mutex<std::collections::BTreeSet<PathBuf>> = Mutex::new(std::collections::BTreeSet::new());

struct ActiveFolder(PathBuf);

impl ActiveFolder {
    fn register(dir: &Path) -> Result<Self> {
        let path = dir.canonicalize().map_err(|err| io_error(dir, err))?;
        ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).insert(path.clone());
        Ok(Self(path))
    }
}

impl Drop for ActiveFolder {
    fn drop(&mut self) {
        ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.0);
    }
}

pub(crate) fn inside_active_folder(resolved: &Path) -> bool {
    ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|folder| resolved.starts_with(folder))
}

/// An open session's autosave folder, locked while the session is open so a later launch can tell
/// it from one a crash left behind.
struct Autosave {
    dir: PathBuf,
    _active: ActiveFolder,
    lock: std::fs::File,
    copies: BTreeMap<SourceId, (Weak<SourceAudio>, String)>,
    next: u64,
    /// A recording's plan is in the folder.
    recording: bool,
    history: history::History,
}

impl Autosave {
    /// A new folder under `root` for the session called `name`. Two sessions started within the
    /// same millisecond get folders of their own, never a shared one.
    fn create(root: &Path, name: &str) -> Result<Autosave> {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        let base = format!("{} {stamp}-{}", sanitize_name(name), std::process::id());
        create_folder(root).map_err(|err| io_error(root, err))?;
        let mut dir = root.join(&base);
        let mut n = 1;
        loop {
            // Not recursive, so a folder that already exists is reported and the next name tried.
            #[cfg_attr(not(unix), allow(unused_mut))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            match builder.create(&dir) {
                Ok(()) => break,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    n += 1;
                    dir = root.join(format!("{base}-{n}"));
                }
                Err(err) => return Err(io_error(&dir, err)),
            }
        }
        let lock = std::fs::File::create_new(dir.join(LOCK)).map_err(|err| io_error(&dir, err))?;
        lock.try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
        lock.sync_all().map_err(|e| io_error(&dir, e))?;
        history::sync(root)?;
        Ok(Autosave {
            _active: ActiveFolder::register(&dir)?,
            dir,
            lock,
            copies: BTreeMap::new(),
            next: 1,
            recording: false,
            history: history::History::default(),
        })
    }

    /// Write `session`, opened from the session file `origin`, and the plan of the `recording`
    /// running in it. Audio saved with it is referenced where it is; audio that exists only in
    /// memory is copied, once per recording or render.
    fn write(&mut self, session: &Session, origin: Option<&str>, recording: Option<&Recording>) -> Result<()> {
        let base = origin.and_then(|p| Path::new(p).parent()).and_then(|p| std::path::absolute(p).ok());
        let audio_dir = self.dir.join("Audio Files");
        let mut s = session.clone();
        let mut copies = BTreeMap::new();
        // Copies made in this write, by the audio they hold: sources sharing one decoded buffer
        // (a session may name one file under many ids) share one file.
        let mut written: BTreeMap<*const SourceAudio, String> = BTreeMap::new();
        // Copies still to make, written once the size is checked; their numbers are taken then too.
        let (mut fresh, mut next) = (Vec::new(), self.next);
        for src in &mut s.sources {
            let file = if Path::new(&src.path).is_absolute() { Some(PathBuf::from(&src.path)) } else { base.as_ref().map(|b| b.join(&src.path)) };
            let audio = s.pool.get(src.id);
            if let Some(f) = &file
                && (crate::io::linked(src) || audio.is_none() || !src.unsaved && f.is_file())
            {
                src.path = f.to_string_lossy().into_owned();
                continue;
            }
            let Some(audio) = audio.filter(|_| !crate::io::linked(src)) else { continue };
            let name = match self.copies.get(&src.id) {
                Some((copy, name)) if copy.upgrade().is_some_and(|a| Arc::ptr_eq(&a, audio)) => name.clone(),
                _ if written.contains_key(&Arc::as_ptr(audio)) => written.get(&Arc::as_ptr(audio)).cloned().unwrap_or_default(),
                _ => {
                    // Reserve a suffix so a crash before publication doesn't
                    // leave a complete copy indistinguishable from user audio.
                    let name = format!("{} {next}.autosave.wav", sanitize_name(&src.name));
                    next += 1;
                    fresh.push((name.clone(), Arc::clone(audio)));
                    name
                }
            };
            src.path = audio_dir.join(&name).to_string_lossy().into_owned();
            src.unsaved = true;
            written.insert(Arc::as_ptr(audio), name.clone());
            copies.insert(src.id, (Arc::downgrade(audio), name));
        }
        let text = s.to_json().map_err(|err| EngineError::Io(err.to_string()))?;
        // An autosave too large to recover is not written, nor its new copies: the last autosave
        // stays as it was, and the failure is reported (#892).
        crate::io::session_size("the autosave", text.len() as u64, true)?;
        let copy = |name: &str, audio: &Arc<SourceAudio>| -> Result<()> {
            let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
            let audio = soundcraft_mix::whole(audio).map_err(EngineError::Io)?;
            let bytes = craft_audio::encode(&audio.buffer, &opts).map_err(|err| EngineError::Io(err.to_string()))?;
            create_folder(&audio_dir).and_then(|()| write_synced(&audio_dir.join(name), &bytes)).map_err(|err| io_error(&audio_dir, err))
        };
        for (k, (name, audio)) in fresh.iter().enumerate() {
            if let Err(err) = copy(name, audio) {
                // The copies of a failed autosave are tracked nowhere, so no later cleanup would
                // find them: remove them now (a streamed source that no longer decodes fails here).
                for (done, _) in fresh.iter().take(k) {
                    let _ = std::fs::remove_file(audio_dir.join(done));
                }
                return Err(err);
            }
        }
        self.next = next;
        let origin_len = origin.and_then(|o| std::fs::metadata(o).ok()).map(|m| m.len().to_string()).unwrap_or_default();
        let origin = origin.unwrap_or_default();
        let prepare = (|| {
            if !fresh.is_empty() {
                history::sync(&audio_dir)?;
            }
            let plan = recording.map(serde_json::to_string).transpose().map_err(|err| EngineError::Io(err.to_string()))?.unwrap_or_default();
            let media = copies.values().map(|(_, name)| name.clone()).collect();
            self.history.publish(&self.dir, &text, origin, &origin_len, &plan, media)?;
            Ok::<_, EngineError>(plan)
        })();
        let plan = prepare.inspect_err(|_| {
            for (name, _) in &fresh {
                let _ = std::fs::remove_file(audio_dir.join(name));
            }
        })?;
        self.copies = copies;
        self.history.finish(&self.dir)?;
        // Keep the conventional path for older readers and latest_autosave.
        write_atomically(&self.dir.join(ORIGIN_LEN), origin_len.as_bytes())?;
        write_atomically(&self.dir.join(ORIGIN), origin.as_bytes())?;
        if recording.is_some() {
            write_atomically(&self.dir.join(RECORDING), plan.as_bytes())?;
        } else if self.recording {
            let _ = std::fs::remove_file(self.dir.join(RECORDING));
        }
        self.history.mirror(&self.dir, &text)?;
        self.recording = recording.is_some();
        Ok(())
    }

    /// Keep the writer lock through cleanup. A project may have been saved
    /// here while the session was open, including inside an old checkpoint.
    fn discard(self) {
        if let Some(left) = Leftover::newest(self.dir.clone()) {
            if self.history.owns(&left) && left.owned_contents().is_some() {
                let _ = discard_locked(&left, &self.lock);
            }
        } else if only_lock(&self.dir, LOCK) {
            drop(self.lock);
            let _ = std::fs::remove_file(self.dir.join(LOCK));
            let _ = std::fs::remove_dir(self.dir);
        }
    }
}

/// Unsaved work left behind in an autosave folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Leftover {
    pub dir: PathBuf,
    /// The session's name.
    pub name: String,
    /// The session file it was autosaved from, if it had one.
    pub origin: Option<String>,
    pub saved: SystemTime,
    /// A recording was still running in it.
    pub recording: bool,
    number: u64,
    origin_len: Option<u64>,
    digest: Option<String>,
    latest: bool,
    copy: bool,
    earlier: Vec<Self>,
}

impl Leftover {
    /// The newest published checkpoint or a complete, unnumbered legacy autosave.
    pub fn is_latest(&self) -> bool {
        self.latest
    }

    /// Called only after a fresh autosave has captured a complete recovery.
    /// Keep a history, a fallback, and any source still using the old folder.
    pub fn retire_replaced(&self, e: &Engine) -> Result<()> {
        if self.number != 1 || !self.earlier.is_empty() || e.recovered.as_ref() != Some(self) {
            return Ok(());
        }
        let Some(lock) = self.lock_current() else { return Ok(()) };
        if self.independent(None, e.session()) {
            discard_locked(self, &lock)?;
        }
        Ok(())
    }

    /// Only a complete recovery of the newest checkpoint is registered for
    /// retirement. A recording plan can still be useful for explicit recovery.
    pub(crate) fn retire_saved(&self, saved: &Path, session: &Session) -> bool {
        if matches!(self.dir.try_exists(), Ok(false)) {
            return true;
        }
        let Some(lock) = self.lock_current() else { return false };
        if !self.independent(Some(saved), session) {
            return false;
        }
        if self.number == 0 || self.recording || self.earlier.iter().any(|older| older.recording) {
            let Some(sum) = &self.digest else { return false };
            let dir = self.location();
            if self.handled() {
                // A previous rename may have succeeded but its directory sync failed.
                return history::sync(&dir).is_ok();
            }
            return crate::io::replace_recovery_file(&dir.join(".saved.tmp"), &dir.join("saved"), sum.as_bytes()).is_ok();
        }
        discard_locked(self, &lock).is_ok()
    }

    // Recheck published versions and any interrupted write under the writer lock.
    fn lock_current(&self) -> Option<std::fs::File> {
        let legacy = self.number == 0 && self.latest;
        let fallback = self.number == 0 && !self.latest;
        let marker = if legacy { "lock" } else { LOCK };
        let lock = std::fs::OpenOptions::new().write(true).open(self.dir.join(marker)).ok()?;
        lock.try_lock().ok()?;
        let current = Self::newest(self.dir.clone())?;
        if fallback {
            if current != *self {
                return None;
            }
        } else if !self.latest
            || !current.latest
            || current.number != self.number
            || current.digest != self.digest
            || current.saved != self.saved
            || current.earlier != self.earlier
        {
            return None;
        }
        self.owned_contents()?;
        Some(lock)
    }

    fn owned_contents(&self) -> Option<()> {
        let legacy = self.number == 0 && self.latest;
        let marker = if legacy { "lock" } else { LOCK };
        let mut needs_damaged_version = self.number == 0 && !self.latest;
        for entry in std::fs::read_dir(&self.dir).ok()? {
            let entry = entry.ok()?;
            let ty = entry.file_type().ok()?;
            let filename = entry.file_name();
            let name = filename.to_str()?;
            if ty.is_file() {
                let known = name == marker
                    || matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING)
                    || legacy && matches!(name, "saved" | ".saved.tmp")
                    || self.number != 0 && matches!(name, "session.tmp" | "origin.tmp" | "origin-length.tmp" | "recording.tmp");
                known.then_some(())?;
                continue;
            }
            if !ty.is_dir() {
                return None;
            }
            if name == "Audio Files" {
                continue;
            }
            if self.number != 0 && name.starts_with(".pending-") {
                Self::pending(&entry.path())?;
            } else if needs_damaged_version {
                self.owns_damaged_version(&entry.path())?;
                needs_damaged_version = false;
            } else if !std::iter::once(self).chain(&self.earlier).any(|l| l.location() == entry.path()) {
                return None;
            }
        }
        if needs_damaged_version {
            return None;
        }
        self.owns_children()
    }

    // A replacement autosave copies in-memory audio again. Linked media must
    // already live outside the old folder, even after a successful Save As.
    fn independent(&self, saved: Option<&Path>, session: &Session) -> bool {
        let Ok(dir) = self.dir.canonicalize() else { return false };
        let outside = |p: &Path| p.canonicalize().is_ok_and(|f| !f.starts_with(&dir));
        let base = saved.or_else(|| self.origin.as_deref().map(Path::new));
        let independent = |path: &str| match base {
            Some(base) => crate::io::stored_path(path, base).is_ok_and(|f| outside(&f)),
            None => Path::new(path).is_absolute() && outside(Path::new(path)),
        };
        saved.is_none_or(outside)
            && session
                .sources
                .iter()
                .all(|s| session.pool.get(s.id).is_some() && ((saved.is_none() && s.unsaved && !crate::io::linked(s)) || independent(&s.path)))
            && session.videos.iter().all(|v| independent(&v.path))
    }
}

fn only_lock(dir: &Path, marker: &str) -> bool {
    std::fs::read_dir(dir)
        .is_ok_and(|mut entries| entries.all(|entry| entry.is_ok_and(|f| f.file_name() == marker && f.file_type().is_ok_and(|t| t.is_file()))))
}

/// One offer per unlocked session. Timestamps only affect ordering and Save As.
/// A newer original can belong to another window, so scanning never deletes data.
pub fn leftovers(root: &Path) -> Vec<Leftover> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.path();
        let marker = match dir.join(LOCK).try_exists() {
            Ok(true) => LOCK,
            Ok(false) => "lock",
            Err(_) => continue,
        };
        let Ok(lock) = std::fs::OpenOptions::new().write(true).open(dir.join(marker)) else { continue };
        if lock.try_lock().is_err() {
            continue;
        }
        if let Some(left) = Leftover::newest(dir.clone()) {
            if !left.handled() {
                out.push(left);
            }
        } else if only_lock(&dir, marker) {
            // A crash before the first write can leave just the lock. Never
            // recursively delete an unreadable checkpoint or abandoned audio.
            drop(lock);
            if std::fs::remove_file(dir.join(marker)).is_ok() {
                let _ = std::fs::remove_dir(&dir);
            }
        }
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.saved));
    out
}

/// The name of the session saved in `file`, read without keeping the rest of it; `None` when the
/// file is missing, not a session, or too large to open (#892).
fn saved_name(file: &Path) -> Option<String> {
    use std::io::Read as _;
    #[derive(serde::Deserialize)]
    struct Named {
        name: String,
    }
    if std::fs::metadata(file).ok()?.len() > crate::io::session_limit() {
        return None;
    }
    let read = std::fs::File::open(file).ok()?.take(crate::io::session_limit());
    serde_json::from_reader::<_, Named>(std::io::BufReader::new(read)).ok().map(|n| n.name)
}

/// Open `left` as an unsaved version of the session it came from, with the takes of a recording
/// that never finished placed as Stop would have. Save writes it back to the session's file only
/// when that file is strictly older than the autosave and still the length recorded with it; when
/// it may have been saved since (or its length can't be told), the recovery has no file and Save
/// asks where. Returns the media that couldn't be loaded.
pub fn recover(e: &mut Engine, left: &Leftover) -> Result<Vec<String>> {
    recover_with_status(e, left).map(|(missing, _)| missing)
}

/// Why a recovery keeps the plan of a recording: a take in a Media Folder couldn't be placed, and
/// a later recovery may still place it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKept {
    /// Its Media Folder isn't connected (or its drive went away while the take was read).
    Away,
    /// Its folder is there but isn't one of the listed Media Folders.
    NotListed,
    /// The Media Catalog is off, so no Media Folder is in use.
    CatalogOff,
}

/// Like [`recover`], also reporting whether a skipped managed take still needs
/// the original plan, and why. Its mount point can exist even while its drive is away, and the
/// drive can go between repairing a take and reading it to place it.
pub fn recover_with_status(e: &mut Engine, left: &Leftover) -> Result<(Vec<String>, Option<PlanKept>)> {
    recover_with_reader(e, left, open_session_linked)
}

fn recover_with_reader(
    e: &mut Engine,
    left: &Leftover,
    read: impl FnOnce(&mut Engine, &Path, &Path) -> Result<Vec<String>>,
) -> Result<(Vec<String>, Option<PlanKept>)> {
    // Scanning releases the lock while the user chooses a version. Hold it
    // again from validation through loading the media and placing any takes,
    // so saving another version cannot retire this one between those steps.
    // The flat fallback still belongs to the numbered history's lock.
    let marker = left.dir.join(LOCK);
    let marker = if left.number == 0 && matches!(marker.try_exists(), Ok(false)) { left.dir.join("lock") } else { marker };
    let lock = std::fs::OpenOptions::new().write(true).open(&marker).map_err(|err| io_error(&marker, err))?;
    lock.try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", marker.display())))?;
    let mut r = Engine::default();
    #[cfg(any(unix, windows))]
    {
        r.media_catalog = e.media_catalog.clone();
        r.catalog_index = e.catalog_index.clone();
        r.defer_catalog = e.defer_catalog;
    }
    left.validate()?;
    let session = left.location().join(SESSION);
    let links = left.origin.as_deref().map_or(session.as_path(), Path::new);
    let mut missing = read(&mut r, &session, links)?;
    let mut s = r.session().clone();
    let mut keep_plan = None;
    let unfinished = if left.recording { unfinished_takes(e, left, &s, &mut missing, &mut keep_plan) } else { None };
    // Recheck the project at recovery time. It may have changed since the scan.
    let origin = left.origin.clone().filter(|_| missing.is_empty() && keep_plan.is_none() && !left.requires_copy());
    if let Some(home) = origin.as_deref().and_then(|o| Path::new(o).parent()) {
        for src in s.sources.iter_mut().filter(|src| !src.unsaved && !crate::io::linked(src)) {
            if let Ok(rel) = Path::new(&src.path).strip_prefix(home) {
                src.path = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            }
        }
    }
    e.replace_session(Session::default());
    *e.session_mut() = s;
    e.path = origin;
    if let Some((plan, takes, placed)) = unfinished {
        // A take repaired in a Media Folder whose drive went away before it could be read is
        // placed by recovering again from the plan, once the drive is back.
        for unread in crate::io::place_recording_reporting(e, &plan, takes, &placed).1 {
            if unread.managed {
                keep_plan.get_or_insert(PlanKept::Away);
            }
            log::warn!("recovery skipped the take {}", unread.error);
            missing.push(unread.error);
        }
    }
    // A drive can disappear after repair, before Stop places the take. Never
    // retire a history whose plan or missing media could still be recovered.
    if !missing.is_empty() || keep_plan.is_some() {
        e.path = None;
    } else if left.is_latest() {
        e.recovered = Some(left.clone());
    }
    Ok((missing, keep_plan))
}

/// `file` may hold work newer than an autosave written at `time`, when it was `len` bytes long:
/// unless it is strictly older than the autosave and still that long. A tie counts as newer, as
/// coarse filesystem timestamps can give a later save the autosave's own; so does a file whose
/// time can't be read, and one whose length then is unknown (`None`: not recorded or not
/// readable), so the recovery never takes a file it can't tell is the one the autosave came from.
fn saved_since(file: &Path, time: SystemTime, len: Option<u64>) -> bool {
    let Ok(meta) = std::fs::metadata(file) else { return true };
    !meta.modified().is_ok_and(|m| m < time) || len != Some(meta.len())
}

/// The takes of the recording `left` holds the plan of, repaired, minus those already in `s`.
/// A take that filled its first file goes on in the next ones ([`take_part`]): all of them are
/// taken, in order, up to the first that holds nothing. A file already in `s` (Stop placed it
/// before a later one couldn't be read) isn't repaired; when a later file of its take is taken,
/// so is it, and it is returned with the files already placed: it only holds its place in the
/// take, for the files after it to go where they were recorded. A take file the plan names that
/// isn't a take SoundCraft recorded, in a folder it records into (for `e`, in its Media
/// Folders), is left untouched and added to `skipped`, and ends its take there. So does a Media
/// Folder that isn't available while its take's next part is looked for ([`next_part`]). For a
/// Media Folder take, `keep_plan` says why a later recovery may still place it ([`why_kept`]); it
/// stays empty when none can.
fn unfinished_takes(
    e: &Engine,
    left: &Leftover,
    s: &Session,
    skipped: &mut Vec<String>,
    keep_plan: &mut Option<PlanKept>,
) -> Option<(Recording, Vec<(soundcraft_model::TrackId, PathBuf)>, Vec<PathBuf>)> {
    let Some(plan) = unfinished_plan(left) else {
        skipped.push("Could not read the recording plan".to_string());
        return None;
    };
    let known: Vec<PathBuf> =
        s.sources.iter().filter(|src| s.pool.get(src.id).is_some()).filter_map(|src| std::fs::canonicalize(&src.path).ok()).collect();
    let (folders, media) = (take_folders(left), media_folders(e));
    let (mut takes, mut placed) = (Vec::new(), Vec::new());
    for t in &plan.takes {
        let mut path = t.path.clone();
        // This take's files already in `s`, since the last one taken.
        let mut known_run = Vec::new();
        for n in 2.. {
            let (file, in_media) = take_file(&path);
            if std::fs::canonicalize(&file).is_ok_and(|p| known.contains(&p)) {
                known_run.push(path.clone());
            } else {
                let folders = if in_media { &media } else { &folders };
                match repair_take(&path, &file, folders, t.channels, plan.rate) {
                    Ok(frames) if frames > 0 => {
                        for done in known_run.drain(..) {
                            takes.push((t.track, done.clone()));
                            placed.push(done);
                        }
                        takes.push((t.track, path.clone()));
                    }
                    Ok(_) => break,
                    Err(err) => {
                        if in_media && keep_plan.is_none() && !deleted_from_connected_folder(&path, &file, &err) {
                            *keep_plan = why_kept(e, &file, &media, &err);
                        }
                        log::warn!("recovery skipped the take {}: {err}", path.display());
                        skipped.push(format!("{}: {err}", path.display()));
                        break;
                    }
                }
            }
            let next = take_part(&t.path, n);
            match next_part(&next, &path, in_media) {
                Ok(true) => path = next,
                Ok(false) => break,
                // The rest of a take in a Media Folder that went away is recovered again from the plan.
                Err(err) => {
                    keep_plan.get_or_insert(PlanKept::Away);
                    log::warn!("recovery skipped the take {}: {err}", next.display());
                    skipped.push(format!("{}: {err}", next.display()));
                    break;
                }
            }
        }
    }
    Some((plan, takes, placed))
}

/// Why the take at `file` in a Media Folder couldn't be repaired (with `err`), though it may be
/// later: the Media Catalog is off, its folder is there but not one of `media` (the connected
/// Media Folders in use), or its folder isn't connected. `None` when no later recovery can
/// repair it: its folder is connected and listed, and the file is there but isn't usable (not a
/// regular file, or not a take SoundCraft recorded, such as one cut short before its header was
/// whole), so keeping the plan would only ask again at every launch.
fn why_kept(e: &Engine, file: &Path, media: &[PathBuf], err: &std::io::Error) -> Option<PlanKept> {
    #[cfg(any(unix, windows))]
    {
        if !e.media_catalog.enabled {
            return Some(PlanKept::CatalogOff);
        }
        if file.parent().and_then(|d| std::fs::canonicalize(d).ok()).is_some_and(|d| !media.contains(&d)) {
            return Some(PlanKept::NotListed);
        }
        if err.kind() == std::io::ErrorKind::InvalidData {
            return None;
        }
    }
    let _ = (e, file, media, err);
    Some(PlanKept::Away)
}

/// `err`, from repairing the take recorded at `path` (at `file` then), is that it isn't there while
/// its folder is connected and holds other files: the file was deleted, and no later recovery will
/// find it. An empty folder may be the mount point of a drive that is away, which a later recovery
/// can still find it on. A folder that came back after the first look holds the take again, so the
/// take must still be missing under both its names once the folder is seen.
fn deleted_from_connected_folder(path: &Path, file: &Path, err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::NotFound
        && file.parent().and_then(|d| std::fs::read_dir(d).ok()).is_some_and(|mut entries| entries.next().is_some())
        && crate::io::take_names(path).iter().map(PathBuf::as_path).chain([file]).all(|f| matches!(f.try_exists(), Ok(false)))
}

#[cfg(test)]
thread_local! {
    /// A test's Media Folder and where to move it while recovery looks for the next part of a
    /// take, once: as a drive that goes away for that moment and is back before placement.
    static AWAY_FOR_NEXT_PART: std::cell::RefCell<Option<(PathBuf, PathBuf, bool)>> = const { std::cell::RefCell::new(None) };
}

/// Whether the take whose file before it is `previous` goes on in `part`. In a Media Folder
/// (`managed`), the take ends where a part isn't found only while `previous` still is: when it
/// isn't either, or the folder can't be looked in, the folder isn't available, which is an error.
fn next_part(part: &Path, previous: &Path, managed: bool) -> std::io::Result<bool> {
    #[cfg(test)]
    if let Some((folder, away, reconnect)) = AWAY_FOR_NEXT_PART.take() {
        std::fs::rename(&folder, &away).expect("the test moves its Media Folder away");
        let mut reconnected = false;
        let found = find_next_part(part, previous, managed, |path| {
            let found = take_file(path).0.try_exists();
            if reconnect && !reconnected {
                std::fs::rename(&away, &folder).expect("the test reconnects after the first lookup");
                reconnected = true;
            }
            found
        });
        if !reconnected {
            std::fs::rename(&away, &folder).expect("the test moves its Media Folder back");
        }
        return found;
    }
    find_next_part(part, previous, managed, |path| take_file(path).0.try_exists())
}

/// [`next_part`].
fn find_next_part(part: &Path, previous: &Path, managed: bool, mut exists: impl FnMut(&Path) -> std::io::Result<bool>) -> std::io::Result<bool> {
    let found = exists(part);
    if !managed {
        return Ok(found.unwrap_or(false));
    }
    if found? {
        return Ok(true);
    }
    let unavailable = || std::io::Error::new(std::io::ErrorKind::NotFound, "its Media Folder isn't available");
    if !exists(previous)? {
        return Err(unavailable());
    }

    // The first miss may have happened during an outage that ended before the previous file
    // was checked. Recheck the next part while the previous file is visible.
    if exists(part)? {
        return Ok(true);
    }
    if !exists(previous)? {
        return Err(unavailable());
    }
    Ok(false)
}

/// The plan of the recording that never finished in `left`.
fn unfinished_plan(left: &Leftover) -> Option<Recording> {
    serde_json::from_str(&std::fs::read_to_string(left.location().join(RECORDING)).ok()?).ok()
}

/// The Media Folders `e` has in use that are connected.
fn media_folders(e: &Engine) -> Vec<PathBuf> {
    #[cfg(any(unix, windows))]
    if e.media_catalog.enabled {
        return e.media_catalog.folders.iter().filter_map(|d| std::fs::canonicalize(d).ok()).collect();
    }
    let _ = e;
    Vec::new()
}

/// The folders a recording in `left`'s session writes its takes into: the `Audio Files` next to
/// the session file, or, never saved, the one in its folder under the autosave root.
fn take_folders(left: &Leftover) -> Vec<PathBuf> {
    let saved = left.origin.as_deref().and_then(|o| Path::new(o).parent()).map(|d| d.join("Audio Files"));
    let unsaved = left.dir.parent().map(|root| root.join(sanitize_name(&left.name)).join("Audio Files"));
    saved.into_iter().chain(unsaved).filter_map(|d| std::fs::canonicalize(d).ok()).collect()
}

/// Make the header of the take recorded at `path`, which is at `file` now, cover all the audio in
/// it, and cut the file to whole frames, dropping a partial last frame; returns its frames. The
/// recorder rewrites the header only every second, so a crash leaves up to a second uncovered.
/// Only a regular file in one of `folders` that starts with the header the recorder writes is
/// touched.
fn repair_take(path: &Path, file: &Path, folders: &[PathBuf], channels: usize, rate: u32) -> std::io::Result<u64> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    if !std::fs::symlink_metadata(file)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = file.parent().and_then(|d| std::fs::canonicalize(d).ok());
    if !folder.is_some_and(|d| folders.contains(&d)) {
        return Err(refuse("not in a folder SoundCraft records into"));
    }
    let header = |frames| take_header(path, rate, u16::try_from(channels).unwrap_or(u16::MAX), frames);
    let block = channels.max(1) as u64 * 4;
    let expected = header(0)?;
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(file)?;
    let mut head = vec![0u8; expected.len()];
    // A file cut short before its header was whole is no take; a read that failed (its drive went
    // away) says nothing about the file, so it stays a failure a later recovery may get past.
    match std::io::Read::read_exact(&mut f, &mut head) {
        Ok(()) if is_take_header(&head, block, header) => {}
        Ok(()) => return Err(refuse("not a take SoundCraft recorded")),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Err(refuse("not a take SoundCraft recorded")),
        Err(e) => return Err(e),
    }
    let audio = f.metadata()?.len().saturating_sub(expected.len() as u64);
    let frames = audio / block;
    std::io::Seek::rewind(&mut f)?;
    f.write_all(&header(frames)?)?;
    // Without the start of a frame it ends in.
    f.set_len(expected.len() as u64 + frames * block)?;
    f.sync_all()?;
    Ok(frames)
}

/// `head` is a header the recorder writes for a take whose frames are `block` bytes (`header`
/// makes the one for a frame count): exactly the one for the frame count its data chunk claims,
/// RIFF or RF64. The recorder rewrites only the sizes and frame counts as the take grows, so a
/// WAV with anything else in the header (its own metadata in the reserved chunk, another chunk,
/// another format) isn't a take.
fn is_take_header(head: &[u8], block: u64, header: impl Fn(u64) -> std::io::Result<Vec<u8>>) -> bool {
    let data_len = match head.get(..4) {
        Some(b"RIFF") => {
            head.len().checked_sub(4).and_then(|at| head.get(at..)).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).map(u64::from)
        }
        Some(b"RF64") => head.get(28..36).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes),
        _ => None,
    };
    data_len.filter(|n| block > 0 && n % block == 0).and_then(|n| header(n / block).ok()).is_some_and(|written| written == head)
}

/// Delete only the recovery files that still belong to this offer.
pub fn discard(left: &Leftover) -> Result<()> {
    if matches!(left.dir.try_exists(), Ok(false)) {
        return Ok(());
    }
    let lock = left.lock_current().ok_or_else(|| EngineError::Io("The backup is in use, has changed, or contains other files.".into()))?;
    discard_locked(left, &lock)
}

fn discard_locked(left: &Leftover, _lock: &std::fs::File) -> Result<()> {
    match std::fs::remove_dir_all(&left.dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(io_error(&left.dir, err)),
        _ => Ok(()),
    }
}

/// Create `dir` and its missing parents under the autosave root. On Unix every folder made here is
/// owner-only (`0o700`): autosaves and the takes of a session never saved are unsaved work, and
/// with the default mode other accounts on the machine could read them. A folder that already
/// exists keeps its mode.
pub fn create_folder(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// A new folder directly in `parent`, named `{prefix}-` and 32 random hex digits. It is made
/// exclusively (it is created by this call or the call fails), so a folder or link another account
/// put there first is never used, and the name cannot be guessed ahead. On Unix it is owner-only
/// (`0o700`); on other systems it has the mode `parent` gives it.
pub fn create_unique_folder(parent: &Path, prefix: &str) -> std::io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    // One plain name: a prefix like `../x` would make a sibling of `parent`, not a child.
    let mut parts = Path::new(prefix).components();
    if !matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(_)), None)) || prefix.contains(['/', '\\']) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "the folder prefix must be a single name"));
    }
    for _ in 0..16 {
        let random = |_| std::collections::hash_map::RandomState::new().build_hasher().finish();
        let dir = parent.join(format!("{prefix}-{:016x}{:016x}", random(0), random(1)));
        // Only Unix sets a mode on the builder, so elsewhere it is never mutated.
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no unused folder name"))
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::File::create_new(path)?;
    let result = f.write_all(bytes).and_then(|()| f.sync_all());
    if result.is_err() {
        drop(f);
        let _ = std::fs::remove_file(path);
    }
    result
}

fn write_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::io::replace_file(&path.with_extension("tmp"), path, bytes)
}

fn io_error(path: &Path, err: std::io::Error) -> EngineError {
    EngineError::Io(format!("{}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::open_session;
    use craft_audio::AudioBuffer;

    #[test]
    fn unique_folders_are_new_and_owner_only() {
        let parent = std::env::temp_dir().join(format!("soundcraft-unique-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let (a, b) = (create_unique_folder(&parent, "T").unwrap(), create_unique_folder(&parent, "T").unwrap());
        assert_ne!(a, b);
        assert!(a.is_dir() && a.parent() == Some(parent.as_path()));
        assert_eq!(a.file_name().unwrap().len(), "T-".len() + 32);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&a).unwrap().permissions()) & 0o777, 0o700);
        assert!(create_unique_folder(&parent.join("missing"), "T").is_err(), "no parents are made");
        for bad in ["../outside", "a/b", "a\\b", "..", ".", "", "/abs"] {
            assert!(create_unique_folder(&parent, bad).is_err(), "{bad:?} is not a single name");
        }
        let _ = std::fs::remove_dir_all(&parent);
    }

    use serde_json::json;
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};

    /// Recovery loads document edits without re-enabling live inputs from an autosave.
    #[test]
    fn recovered_live_input_states_start_disabled() {
        let root = folder("live-input-recovery");
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let track = e.session().tracks[0].id;
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        e.execute("mix.input_monitor", &json!({"tracks": [track.0], "value": true})).unwrap();
        e.execute("mix.volume", &json!({"tracks": [track.0], "db": -6.0})).unwrap();
        let mut autosave = Autosave::create(&root, "Live inputs").unwrap();
        autosave.write(e.session(), None, None).unwrap();
        drop(autosave);
        let mut recovered = Engine::default();
        recover(&mut recovered, &leftovers(&root)[0]).unwrap();
        let mixer = &recovered.session().track(track).unwrap().mixer;
        assert!(!mixer.record_arm && !mixer.input_monitor);
        assert_eq!(mixer.volume_db, -6.0);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Moves a saved session file's mtime a second into the past. Filesystems with coarse
    /// timestamps (tmpfs) can give it and an autosave written right after it the same mtime,
    /// so a save needs to predate recovery unambiguously to allow writing back.
    fn backdate(path: &Path) {
        let then = SystemTime::now() - Duration::from_secs(1);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(then).unwrap();
    }

    fn record(e: &mut Engine, level: f32) {
        let before = e.session_arc();
        let s = e.session_mut();
        let t = match s.tracks.first() {
            Some(t) => t.id,
            None => s.add_track(TrackKind::Audio, ChannelFormat::Mono, None),
        };
        let src =
            crate::io::add_source(s, "Audio 1_01", AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(id, "Audio 1_01", src, 0, 0, 4_800));
        e.push_undo("Record", before);
    }

    fn levels(e: &Engine) -> Vec<f32> {
        let s = e.session();
        s.sources.iter().map(|src| s.pool.get(src.id).map_or(f32::NAN, |a| a.buffer.channels[0][0])).collect()
    }

    #[test]
    fn saved_audio_is_referenced_and_takes_are_copied_once() {
        let dir = folder("autosave-copies");
        let path = dir.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        assert_eq!(std::fs::read_dir(a.dir.join("Audio Files")).unwrap().count(), 1);
        drop(a);
        let left = leftovers(&dir.join("Autosave"));
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &left[0]).unwrap(), Vec::<String>::new());
        let paths: Vec<_> = r.session().sources.iter().map(|s| (s.path.starts_with("Audio Files/"), s.unsaved)).collect();
        assert_eq!(paths, [(true, false), (false, true)]);
        assert_eq!(levels(&r), [0.5, -0.25]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Recovering again from an autosave whose session was saved since (one kept to place a take
    /// later) doesn't take that session's file, so a Save can't replace the newer work in it.
    #[test]
    fn a_recovery_of_a_session_saved_since_gets_no_file() {
        let dir = Gone(folder("autosave-saved-since"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let mut first = Engine::default();
        recover(&mut first, &left).unwrap();
        assert_eq!(first.path, left.origin, "the session's own file, before it's saved again");

        std::fs::File::options().write(true).open(&path).unwrap().set_modified(left.saved + Duration::from_secs(2)).unwrap();
        let mut again = Engine::default();
        recover(&mut again, &left).unwrap();
        assert_eq!(again.path, None);
        assert_eq!(levels(&again), [0.5, -0.25], "with all its audio");
    }

    /// A save the filesystem stamps with the autosave's own time (coarse timestamps), or one that
    /// changed the file's length, still counts as saved since: Save asks where.
    #[test]
    fn a_recovery_of_a_session_saved_in_the_autosaves_tick_gets_no_file() {
        let dir = Gone(folder("autosave-saved-same-tick"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let set_time = |t: SystemTime| std::fs::File::options().write(true).open(&path).unwrap().set_modified(t).unwrap();

        set_time(left.saved);
        let mut tie = Engine::default();
        recover(&mut tie, &left).unwrap();
        assert_eq!(tie.path, None, "a save in the autosave's own tick");

        std::fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(b" ").unwrap();
        set_time(left.saved - Duration::from_secs(1));
        let mut longer = Engine::default();
        recover(&mut longer, &left).unwrap();
        assert_eq!(longer.path, None, "a save that changed the file, stamped before the autosave");
    }

    /// An autosave whose record of the session file's length is missing or unreadable can't show
    /// that file is the one it came from: the recovery gets no file, and the file is left as it is.
    #[test]
    fn a_recovery_without_a_readable_origin_length_gets_no_file() {
        let dir = Gone(folder("autosave-no-origin-length"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let before = std::fs::read(&path).unwrap();
        let mut known = Engine::default();
        recover(&mut known, &left).unwrap();
        assert_eq!(known.path, left.origin, "with its length recorded, the session's own file");

        for written in [None, Some("not a length"), Some("")] {
            let record = left.dir.join(ORIGIN_LEN);
            match written {
                None => std::fs::remove_file(&record).unwrap(),
                Some(text) => std::fs::write(&record, text).unwrap(),
            }
            let mut r = Engine::default();
            recover(&mut r, &left).unwrap();
            assert_eq!(r.path, None, "{written:?}");
            assert_eq!(levels(&r), [0.5, -0.25], "{written:?}: with all its audio");
            assert!(r.execute("session.save", &json!({})).is_err(), "{written:?}: Save asks where");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{written:?}: the session file is left as it was");
        }
    }

    #[test]
    fn linked_audio_is_neither_copied_nor_lost() {
        let dir = folder("autosave-linked");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("linked.wav");
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
        std::fs::write(&wav, craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav, "link": true})).unwrap();
        let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        assert!(!a.dir.join("Audio Files").exists());
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&dir.join("Autosave"))[0]).unwrap(), Vec::<String>::new());
        assert_eq!(r.session().sources, e.session().sources);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn recovered_link_in_the_session_folder_survives_save_and_reopen() {
        let dir = folder("autosave-link-home");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("linked.wav");
        let song = dir.join("Song.scraft");
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
        std::fs::write(&wav, craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path":wav,"link":true})).unwrap();
        e.execute("session.save", &json!({"path":song})).unwrap();
        backdate(&song);
        let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let mut r = Engine::default();
        assert!(recover(&mut r, &leftovers(&dir.join("Autosave"))[0]).unwrap().is_empty());
        r.execute("session.save", &json!({})).unwrap();
        let mut opened = Engine::default();
        assert_eq!(opened.execute("session.open", &json!({"path":song})).unwrap()["missing"], json!([]));
        assert_eq!(Path::new(&opened.session().sources[0].path), wav);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_sharing_one_buffer_share_one_copy() {
        let dir = folder("autosave-aliases");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        // Nine more source ids over the same decoded audio, as a session file may declare.
        let s = e.session_mut();
        let (src, audio) = (s.sources[0].clone(), s.pool.get(s.sources[0].id).cloned().unwrap());
        for _ in 0..9 {
            let id = SourceId(s.alloc());
            s.sources.push(soundcraft_model::Source { id, ..src.clone() });
            s.pool.insert(id, audio.clone());
        }
        let mut a = Autosave::create(&dir.join("Autosave"), "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        assert_eq!(std::fs::read_dir(a.dir.join("Audio Files")).unwrap().count(), 1, "one file for the ten ids");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_recorded_after_undo_gets_its_own_copy() {
        let dir = folder("autosave-undo");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&dir, "Untitled").unwrap();
        a.write(e.session(), None, None).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        record(&mut e, -0.25);
        a.write(e.session(), None, None).unwrap();
        drop(a);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&dir)[0]).unwrap();
        assert_eq!(levels(&r), [-0.25]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_writer_saves_the_newest_change_and_drops_the_folder_when_done() {
        let root = folder("autosave-writer");
        let w = Autosaver::new(root.clone());
        let mut e = Engine::default();
        for _ in 0..5 {
            record(&mut e, 0.5);
            w.write(e.session_arc(), None, None);
        }
        w.flush().unwrap();
        let file = std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path().join(SESSION)).collect::<Vec<_>>();
        let mut r = Engine::default();
        open_session(&mut r, &file[0]).unwrap();
        assert_eq!((file.len(), r.session().sources.len()), (1, 5));
        w.close(false);
        w.flush().unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        record(&mut e, 0.5);
        w.write(e.session_arc(), None, None);
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(r.session().sources.len(), 6);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Autosaves are unsaved work: on Unix the folders the autosaver makes are owner-only, and an
    /// autosave root that already exists keeps its mode.
    #[cfg(unix)]
    #[test]
    fn the_autosaver_makes_owner_only_folders() {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let base = folder("autosave-modes");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        // A root that doesn't exist yet is made with the first autosave, owner-only like the
        // session's folder and the audio copied into it.
        let new = base.join("Autosave");
        let w = Autosaver::new(new.clone());
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        let session = std::fs::read_dir(&new).unwrap().flatten().map(|d| d.path()).next().unwrap();
        assert_eq!((mode(&new), mode(&session), mode(&session.join("Audio Files"))), (0o700, 0o700, 0o700));
        w.close(false);
        w.flush().unwrap();
        // A root that already exists keeps its mode; the folders made inside it are owner-only.
        let old = base.join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        let w = Autosaver::new(old.clone());
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        let session = std::fs::read_dir(&old).unwrap().flatten().map(|d| d.path()).next().unwrap();
        assert_eq!((mode(&old), mode(&session)), (0o755, 0o700));
        // A session never saved records its takes into `<name>/Audio Files` under the root. Both
        // are made owner-only, and so is `Audio Files` in a take folder an earlier version left.
        let takes = old.join("Untitled").join("Audio Files");
        create_folder(&takes).unwrap();
        assert_eq!((mode(&old.join("Untitled")), mode(&takes)), (0o700, 0o700));
        let earlier = old.join("Earlier");
        std::fs::create_dir_all(&earlier).unwrap();
        std::fs::set_permissions(&earlier, std::fs::Permissions::from_mode(0o755)).unwrap();
        create_folder(&earlier.join("Audio Files")).unwrap();
        assert_eq!((mode(&earlier), mode(&earlier.join("Audio Files"))), (0o755, 0o700));
        w.close(false);
        w.flush().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    fn take_header(channels: u16, rate: u32, frames: u64) -> std::io::Result<Vec<u8>> {
        crate::io::take_header(Path::new("Vox_01.wav"), rate, channels, frames)
    }

    #[test]
    fn a_take_still_recording_at_a_crash_is_placed_on_recovery() {
        use crate::io::Take;
        let dir = folder("autosave-take");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let audio: Vec<u8> = (0..480).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
        std::fs::write(&take, [craft_audio::wav_float_header(48_000, 1, 100).unwrap(), audio].concat()).unwrap();
        let plan = Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
        let clips = |e: &Engine| e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        drop(w);
        let left = leftovers(&root);
        assert!(left[0].recording);
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(clips(&r), [(48_000, 480)], "all of the take, its last second included");
        discard(&left[0]).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(r.session_arc(), None, Some(plan));
        drop(w);
        let mut again = Engine::default();
        recover(&mut again, &leftovers(&root)[0]).unwrap();
        assert_eq!((clips(&again), again.session().sources.len()), (vec![(48_000, 480)], 1), "placed once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take that went on in more files before the crash is placed whole: the full files as they
    /// are, the last one repaired, end to end.
    #[test]
    fn a_take_in_several_files_at_a_crash_is_placed_whole_on_recovery() {
        use crate::io::Take;
        let dir = folder("autosave-take-files");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let audio = |n: usize| (0..n).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect::<Vec<u8>>();
        std::fs::write(&take, [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        std::fs::write(take_part(&take, 2), [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        std::fs::write(take_part(&take, 3), [take_header(1, 48_000, 100).unwrap(), audio(250)].concat()).unwrap();
        let plan = Recording { start: 48_000, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.length)).collect();
        assert_eq!(clips, [("Vox_01".into(), 48_000, 300), ("Vox_01-2".into(), 48_300, 300), ("Vox_01-3".into(), 48_600, 250)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stop on a punch that starts in a take's second file, then an interruption before the
    /// finished session is autosaved: the autosave still holds the pass as unfinished, and
    /// recovering it still places the punch from the second file. Stop must not have removed the
    /// first, pre-roll-only file, where recovery starts the take.
    #[test]
    fn a_punch_in_a_later_file_survives_stop_then_recovery_from_the_unfinished_pass() {
        use crate::io::Take;
        let dir = folder("autosave-punch-part");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let audio = |n: usize| (0..n).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect::<Vec<u8>>();
        std::fs::write(&take, [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        std::fs::write(take_part(&take, 2), [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        let plan = Recording {
            start: 48_000,
            pass: None,
            punch: Some(soundcraft_time::Range::new(48_400, 48_550)),
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1 }],
        };
        // The autosave as the pass was under way, with its plan.
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        drop(w);
        // Stop places the punch; the session it gives is never autosaved.
        let placed = crate::io::finish_recording(&mut e, &plan, vec![(track, take.clone()), (track, take_part(&take, 2))]);
        assert_eq!(placed.len(), 1);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.length)).collect();
        assert_eq!(clips, [("Vox_01-2".into(), 48_400, 150)], "the punch is recovered from the second file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take recorded into a Media Folder, repaired by recovery, that then can't be read to be
    /// placed keeps the plan and is reported; recovering again once it can be read places it once.
    #[test]
    fn a_media_folder_take_that_cant_be_read_after_repair_keeps_its_plan() {
        use crate::io::{FAIL_TAKE_READS, Take};
        let dir = folder("autosave-managed-unread");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = crate::io::take_into(&media, Path::new("Vox_01.wav"));
        let audio: Vec<f32> = (0..1_000).map(|i| i as f32 / 1_000.0).collect();
        // The last second of the take isn't in its header yet.
        let header = crate::io::take_header(&take, 48_000, 1, 400).unwrap();
        std::fs::write(&take, [header, audio.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
        let plan = Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let left = leftovers(&root).remove(0);
        let clips = |e: &Engine| e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();

        let mut failed = engine();
        FAIL_TAKE_READS.set(true);
        let recovered = recover_with_status(&mut failed, &left);
        FAIL_TAKE_READS.set(false);
        let (missing, keep_plan) = recovered.unwrap();
        assert!(keep_plan.is_some(), "the plan is kept to place the take later");
        assert!(missing.len() == 1 && missing[0].contains("injected read failure"), "{missing:?}");
        assert!(failed.session().sources.is_empty() && clips(&failed).is_empty());

        let mut retried = engine();
        assert_eq!(recover_with_status(&mut retried, &left).unwrap(), (Vec::<String>::new(), None));
        assert_eq!(clips(&retried), [(120, 1_000)], "placed once, where it was recorded");
        let s = retried.session();
        assert_eq!(s.sources.len(), 1);
        assert_eq!(s.pool.get(s.sources[0].id).unwrap().buffer.channels[0], audio);
    }

    /// A Media Folder that is away while recovery looks for a take's second part, and back by
    /// placement, isn't the end of the take: the plan is kept and the part reported. Recovering
    /// again, with the first part already placed in its Media Folder, places each part once, and
    /// that take, which really ends, gives up the plan.
    #[test]
    fn a_media_folder_away_while_looking_for_a_later_part_keeps_the_plan() {
        recover_split_take_across_an_outage(false);
    }

    #[test]
    fn a_media_folder_reconnecting_between_part_checks_recovers_both_parts() {
        recover_split_take_across_an_outage(true);
    }

    fn recover_split_take_across_an_outage(reconnect: bool) {
        use crate::io::Take;
        let dir = folder(if reconnect { "autosave-managed-part-reconnect" } else { "autosave-managed-part-away" });
        let _gone = Gone(dir.clone());
        let (media, away, root) = (dir.join("Stage"), dir.join("Unmounted"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = crate::io::take_into(&media, Path::new("Vox_01.wav"));
        let audio: Vec<f32> = (0..1_600).map(|i| i as f32 / 1_600.0).collect();
        for (path, part) in [(take.clone(), &audio[..1_200]), (take_part(&take, 2), &audio[1_200..])] {
            let header = crate::io::take_header(&path, 48_000, 1, part.len() as u64).unwrap();
            std::fs::write(&path, [header, part.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
        }
        let plan = Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let left = leftovers(&root).remove(0);
        let clips = |e: &Engine| e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();

        let mut first = engine();
        AWAY_FOR_NEXT_PART.set(Some((media.clone(), away.clone(), reconnect)));
        let recovered = recover_with_status(&mut first, &left);
        AWAY_FOR_NEXT_PART.set(None);
        let (missing, keep_plan) = recovered.unwrap();
        assert!(media.is_dir() && !away.exists());

        let retried = if reconnect {
            assert!(keep_plan.is_none() && missing.is_empty(), "both parts were available after reconnect: {missing:?}");
            first
        } else {
            assert!(keep_plan.is_some(), "the rest of the take is recovered later");
            assert!(missing.len() == 1 && missing[0].contains("isn't available"), "{missing:?}");
            assert_eq!(clips(&first), [(120, 1_200)]);
            let mut retried = engine();
            assert_eq!(recover_with_status(&mut retried, &left).unwrap(), (Vec::<String>::new(), None), "the take ends after its second part");
            retried
        };
        assert_eq!(clips(&retried), [(120, 1_200), (1_320, 400)], "each part once, where it was recorded");
        let s = retried.session();
        let heard: Vec<f32> = s.sources.iter().flat_map(|src| s.pool.get(src.id).unwrap().buffer.channels[0].clone()).collect();
        assert_eq!(heard, audio);
        let files: Vec<String> = std::fs::read_dir(&media).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        let waves: Vec<&String> = files.iter().filter(|f| f.ends_with(".wav")).collect();
        assert!(waves.len() == 2 && waves.iter().all(|f| !f.starts_with('.')), "one published file per part: {files:?}");
    }

    /// The files of a take recorded into a Media Folder, as the recorder closes them: `parts`
    /// frames each, from `audio`, the first named after `name`. Returns the take's first file.
    fn managed_take(media: &Path, name: &str, audio: &[f32], parts: &[usize]) -> PathBuf {
        let take = crate::io::take_into(media, Path::new(name));
        let mut from = 0;
        for (n, len) in parts.iter().enumerate() {
            let path = if n == 0 { take.clone() } else { take_part(&take, n + 1) };
            let header = crate::io::take_header(&path, 48_000, 1, *len as u64).unwrap();
            std::fs::write(&path, [header, audio[from..from + len].iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
            from += len;
        }
        take
    }

    /// Stop that can't read the second part of a take in a Media Folder (its drive went away for
    /// that moment) places what it could and keeps the plan of that take alone; the autosave
    /// after it holds that plan, and recovering it places the rest once, where it was recorded,
    /// without placing again what Stop placed.
    #[test]
    fn a_media_folder_take_stop_cant_read_keeps_its_plan_for_recovery() {
        use crate::io::Take;
        let dir = folder("autosave-managed-stop-unread");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let mut track = |name: &str| {
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap())
        };
        let (vox, gtr) = (track("Vox"), track("Gtr"));
        let voice: Vec<f32> = (0..1_600).map(|i| i as f32 / 1_600.0).collect();
        let guitar: Vec<f32> = (0..500).map(|i| -(i as f32) / 500.0).collect();
        let (vox_take, gtr_take) = (managed_take(&media, "Vox_01.wav", &voice, &[1_200, 400]), managed_take(&media, "Gtr_01.wav", &guitar, &[500]));
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            rate: 48_000,
            takes: vec![Take { track: vox, path: vox_take.clone(), channels: 1 }, Take { track: gtr, path: gtr_take.clone(), channels: 1 }],
        };
        let clips = |e: &Engine, t| e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();

        let (part, aside) = (take_part(&vox_take, 2), dir.join("aside.wav"));
        std::fs::rename(&part, &aside).unwrap();
        let takes = vec![(vox, vox_take.clone()), (vox, part.clone()), (gtr, gtr_take.clone())];
        let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, takes);
        std::fs::rename(&aside, &part).unwrap();
        assert_eq!(placed.len(), 2);
        assert_eq!((clips(&e, vox), clips(&e, gtr)), (vec![(120, 1_200)], vec![(120, 500)]));
        assert_eq!(kept, Some(Recording { takes: vec![plan.takes[0].clone()], ..plan.clone() }), "only the take Stop couldn't finish");

        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        let left = leftovers(&root).remove(0);
        assert!(left.recording, "the autosave after Stop holds the plan");
        let mut r = engine();
        assert_eq!(recover_with_status(&mut r, &left).unwrap(), (Vec::<String>::new(), None));
        assert_eq!(clips(&r, vox), [(120, 1_200), (1_320, 400)], "the rest of the take, where it was recorded");
        assert_eq!(clips(&r, gtr), [(120, 500)], "what Stop placed isn't placed again");
        let s = r.session();
        assert_eq!(s.sources.len(), 3);
        let rest = s.sources.iter().find(|src| src.name == "Vox_01-2").unwrap();
        assert_eq!(s.pool.get(rest.id).unwrap().buffer.channels[0], voice[1_200..]);
        let files: Vec<String> = std::fs::read_dir(&media).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        let waves: Vec<&String> = files.iter().filter(|f| f.ends_with(".wav")).collect();
        assert!(waves.len() == 3 && waves.iter().all(|f| !f.starts_with('.')), "each part published once: {files:?}");
    }

    /// A take in a Media Folder a punch keeps nothing of isn't one Stop couldn't read: its plan
    /// isn't kept and its file is removed, as is a healthy take's plan.
    #[test]
    fn a_media_folder_take_left_out_by_the_punch_keeps_no_plan() {
        use crate::io::Take;
        let dir = folder("autosave-managed-stop-punch");
        let _gone = Gone(dir.clone());
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        let vox =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let audio: Vec<f32> = (0..1_000).map(|i| i as f32 / 1_000.0).collect();
        for punch in [Some(soundcraft_time::Range::new(5_000, 6_000)), None] {
            let take = managed_take(&media, "Vox_01.wav", &audio, &[1_000]);
            let plan = Recording { start: 120, pass: None, punch, rate: 48_000, takes: vec![Take { track: vox, path: take.clone(), channels: 1 }] };
            let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(vox, take.clone())]);
            assert_eq!((placed.len(), kept), (usize::from(punch.is_none()), None), "{punch:?}");
            assert!(!take.exists(), "{punch:?}: removed or published");
        }
    }

    /// A take recovery finds already published in its Media Folder, which can't be linked there
    /// again, is read from its published name and kept like unsaved audio.
    #[test]
    fn a_published_take_that_cant_be_linked_again_is_read_where_it_is() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        let dir = folder("autosave-managed-unlinked");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let audio: Vec<f32> = (0..1_000).map(|i| i as f32 / 1_000.0).collect();
        let take = managed_take(&media, "Vox_01.wav", &audio, &[1_000]);
        let plan = Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take.clone(), channels: 1 }] };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let left = leftovers(&root).remove(0);
        // A first recovery publishes the take.
        assert_eq!(recover_with_status(&mut engine(), &left).unwrap(), (Vec::<String>::new(), None));
        assert!(!take.exists());

        let mut r = engine();
        REFUSE_PUBLICATION.set(true);
        let recovered = recover_with_status(&mut r, &left);
        REFUSE_PUBLICATION.set(false);
        assert_eq!(recovered.unwrap(), (Vec::<String>::new(), None));
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!(clips, [(120, 1_000)]);
        let s = r.session();
        let src = &s.sources[0];
        let published = crate::io::take_file(&take).0;
        assert!(src.unsaved && Path::new(&src.path) == published && published != take, "{}", src.path);
        assert_eq!(s.pool.get(src.id).unwrap().buffer.channels[0], audio);
    }

    /// A take's parts after an empty one, or one that isn't a take, are not recovered: the take
    /// ends there, as where they go depends on what it holds.
    #[test]
    fn recovery_stops_a_take_at_a_part_that_holds_nothing() {
        use crate::io::Take;
        for (case, second) in [("empty", take_header(1, 48_000, 0).unwrap()), ("not a take", b"not audio".repeat(8))] {
            let dir = folder(&format!("autosave-take-stops-{}", case.replace(' ', "-")));
            let root = dir.join("Autosave");
            let mut e = Engine::default();
            let track =
                soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
            std::fs::create_dir_all(take.parent().unwrap()).unwrap();
            let audio = |n: usize| (0..n).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect::<Vec<u8>>();
            std::fs::write(&take, [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
            std::fs::write(take_part(&take, 2), &second).unwrap();
            std::fs::write(take_part(&take, 3), [take_header(1, 48_000, 200).unwrap(), audio(200)].concat()).unwrap();
            let plan = Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take, channels: 1 }] };
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, Some(plan));
            drop(w);
            let mut r = Engine::default();
            recover(&mut r, &leftovers(&root)[0]).unwrap();
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| c.name.clone()).collect();
            assert_eq!(clips, ["Vox_01"], "part 2 {case}: part 3 isn't placed");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn recovery_never_writes_a_file_that_isnt_a_take_in_a_take_folder() {
        use crate::io::Take;
        let dir = folder("autosave-hostile-take");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
        std::fs::create_dir_all(&takes).unwrap();
        let wav = [craft_audio::wav_float_header(48_000, 1, 0).unwrap(), vec![0; 4_000]].concat();
        let text = b"not audio at all, but long enough to be mistaken for a header if nobody looked at it ......".repeat(4);
        // another app's WAV with its own metadata where the recorder reserves room, chunk sizes unchanged
        let mut tagged = wav.clone();
        tagged[12..48].copy_from_slice(b"LIST\x1c\0\0\0INFOISFT\x10\0\0\0another recorder");
        let files = [
            (takes.join("notes.wav"), text.clone()),
            (dir.join("Elsewhere/Vox_01.wav"), wav.clone()),
            (takes.join("../Vox_02.wav"), wav.clone()),
            (takes.join("Vox_04.wav"), tagged),
        ];
        for (path, bytes) in &files {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        // Only the symlink case below adds to it, and symlinks are a Unix-only part of the test.
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut paths: Vec<PathBuf> = files.iter().map(|(p, _)| p.clone()).collect();
        #[cfg(unix)]
        {
            let link = takes.join("Vox_03.wav");
            std::os::unix::fs::symlink(&files[1].0, &link).unwrap();
            paths.push(link);
        }
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            rate: 48_000,
            takes: paths.iter().map(|p| Take { track, path: p.clone(), channels: 1 }).collect(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = Engine::default();
        let skipped = recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(skipped.len(), paths.len(), "{skipped:?}");
        assert!(r.session().sources.is_empty());
        for (path, bytes) in &files {
            assert_eq!(&std::fs::read(path).unwrap(), bytes, "{} untouched", path.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A test folder, removed when the test ends, passed or not.
    struct Gone(PathBuf);

    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn an_autosave_too_large_to_open_writes_nothing_and_keeps_the_last() {
        // #892, with the limit lowered for this test: a refused autosave makes no audio copies
        // and keeps the last autosave and its copies as they were.
        let dir = Gone(folder("autosave-too-large"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let state = |a: &Autosave| {
            let mut files: Vec<String> =
                std::fs::read_dir(a.dir.join("Audio Files")).unwrap().map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect();
            files.sort();
            let copies: Vec<(SourceId, String)> = a.copies.iter().map(|(id, (_, name))| (*id, name.clone())).collect();
            (files, copies, a.next, std::fs::read_to_string(a.dir.join(SESSION)).unwrap())
        };
        let before = state(&a);
        record(&mut e, 0.25);
        {
            let _limit = crate::io::SessionLimit::set(before.3.len() as u64);
            for _ in 0..2 {
                let err = a.write(e.session(), None, None).unwrap_err().to_string();
                assert!(err.starts_with("the autosave is too large to save"), "{err}");
                assert!(state(&a) == before);
            }
            // The writer thread reports it as it reports any failed autosave.
            let failure = Arc::new(Mutex::new(None));
            let pending = Some((e.session_arc(), None, None));
            let mut w = Writer { root: dir.0.join("Writer"), failure: Arc::clone(&failure), folder: None, pending, last: None, written: Ok(()) };
            w.write_pending();
            let reported = failure.lock().unwrap().take().unwrap_or_default();
            assert!(reported.starts_with("the autosave is too large to save"), "{reported}");
        }
        a.write(e.session(), None, None).unwrap();
        let after = state(&a);
        assert_eq!((after.0.len(), after.1.len()), (2, 2));
        assert!(after.0.contains(&before.0[0]));
    }

    #[test]
    fn a_leftover_is_named_from_its_session_without_reading_a_huge_one() {
        // #892: the name is read on its own, and an autosave too large to open is not read.
        let dir = Gone(folder("autosave-names"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let file = dir.0.join(SESSION);
        let s = Session { name: "Song".into(), ..Session::default() };
        std::fs::write(&file, s.to_json().unwrap()).unwrap();
        assert_eq!(saved_name(&file).as_deref(), Some("Song"));
        std::fs::write(&file, r#"{"name": 5}"#).unwrap();
        assert_eq!(saved_name(&file), None);
        std::fs::File::create(&file).unwrap().set_len(crate::io::MAX_SESSION_BYTES + 1).unwrap();
        assert_eq!(saved_name(&file), None);
        assert_eq!(saved_name(&dir.0.join("none")), None);
    }

    #[test]
    fn a_take_header_is_one_the_recorder_writes_for_its_frames() {
        let header = |frames| take_header(2, 48_000, frames).unwrap();
        let is_take_header = |head: &[u8], channels: u16, rate| {
            super::is_take_header(head, u64::from(channels) * 4, |n| crate::io::take_header(Path::new("Vox_01.wav"), rate, channels, n))
        };
        for frames in [0, 1, 48_000, 1 << 31] {
            assert!(is_take_header(&header(frames), 2, 48_000), "{frames} frames");
        }
        assert!(header(1 << 31).starts_with(b"RF64"));
        assert!(!is_take_header(&header(10), 1, 48_000));
        assert!(!is_take_header(&header(10), 2, 44_100));
        let mut odd = header(10);
        let at = odd.len() - 4;
        odd[at..].copy_from_slice(&79u32.to_le_bytes());
        assert!(!is_take_header(&odd, 2, 48_000), "a data size that isn't whole frames");
        let mut fact = header(10);
        let at = fact.len() - 12;
        fact[at..at + 4].copy_from_slice(&11u32.to_le_bytes());
        assert!(!is_take_header(&fact, 2, 48_000), "a frame count the data doesn't hold");
    }

    #[test]
    fn sessions_started_together_get_folders_of_their_own() {
        // #579: the folder name has millisecond resolution, so two sessions created back to back
        // shared one folder and the second overwrote the first's unsaved work.
        let dir = folder("autosave-unique");
        let root = dir.join("Autosave");
        let made: Vec<Autosave> = (0..20).map(|_| Autosave::create(&root, "Song").unwrap()).collect();
        let mut dirs: Vec<&PathBuf> = made.iter().map(|a| &a.dir).collect();
        dirs.sort();
        dirs.dedup();
        assert_eq!(dirs.len(), made.len());
        drop(made);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_history_survives_torn_writes_and_retains_previous_audio() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        writer.write(e.session(), None, None).unwrap();
        writer.write(e.session(), None, None).unwrap();
        assert!(e.undo());
        record(&mut e, -0.25);
        writer.write(e.session(), None, None).unwrap();
        let dir = writer.dir.clone();
        drop(writer);
        let left = leftovers(root.path()).remove(0);
        assert_eq!(left.earlier().len(), 1);
        let mut r = Engine::default();
        recover(&mut r, &left).unwrap();
        assert_eq!(levels(&r), [-0.25]);
        let pending = dir.join(".pending-3");
        std::fs::create_dir(&pending).unwrap();
        std::fs::write(pending.join(SESSION), "{").unwrap();
        // Even a syntactically valid substitution must fail verification.
        std::fs::write(left.location().join(SESSION), Session::default().to_json().unwrap()).unwrap();
        assert!(recover(&mut r, &left).is_err());
        assert_eq!(levels(&r), [-0.25]);
        let previous = leftovers(root.path()).remove(0);
        assert!(previous.is_copy());
        recover(&mut r, &previous).unwrap();
        assert_eq!(levels(&r), [0.5]);
        assert!(r.path.is_none());
    }

    #[test]
    fn a_project_added_to_an_active_checkpoint_survives_rotation_and_close() {
        for rotate in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = Autosave::create(root.path(), "Song").unwrap();
            let mut e = Engine::default();
            record(&mut e, 0.25);
            writer.write(e.session(), None, None).unwrap();
            let first = writer.dir.join("version-0000000000000001");
            let outside = root.path().join("Other");
            let mut other = Engine::default();
            record(&mut other, -0.5);
            crate::io::save_session(&mut other, outside.join("Other.scraft").to_str().unwrap()).unwrap();
            let nested = first.join("Other");
            std::fs::rename(outside, &nested).unwrap();
            if rotate {
                e.session_mut().name = "Shared audio".into();
                writer.write(e.session(), None, None).unwrap();
                assert!(e.undo());
                for n in 0..12 {
                    e.session_mut().name = format!("New edit {n}");
                    writer.write(e.session(), None, None).unwrap();
                }
                assert!(!writer.dir.join("version-0000000000000002").exists());
            }
            writer.discard();
            assert!(open_session(&mut other, nested.join("Other.scraft")).unwrap().is_empty());
            assert_eq!(levels(&other), [-0.5]);
            assert!(open_session(&mut e, first.join(SESSION)).unwrap().is_empty());
            assert_eq!(levels(&e), [0.25]);
        }
    }

    #[test]
    fn rotation_preserves_a_replaced_checkpoint_even_with_a_valid_digest() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        writer.write(&Session::default(), None, None).unwrap();
        let first = writer.dir.join("version-0000000000000001");
        let mut other = Autosave::create(root.path(), "Other").unwrap();
        other.write(&Session { name: "Other".into(), ..Session::default() }, None, None).unwrap();
        for file in [SESSION, "digest"] {
            std::fs::copy(other.dir.join("version-0000000000000001").join(file), first.join(file)).unwrap();
        }
        for n in 0..12 {
            writer.write(&Session { name: format!("New edit {n}"), ..Session::default() }, None, None).unwrap();
        }
        writer.discard();
        assert_eq!(saved_name(&first.join(SESSION)).as_deref(), Some("Other"));
    }

    #[cfg(windows)]
    #[test]
    fn interrupted_rotation_retries_only_the_original_remaining_files() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for changed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = Autosave::create(root.path(), "Song").unwrap();
            let mut e = Engine::default();
            record(&mut e, 0.25);
            writer.write(e.session(), None, None).unwrap();
            let first = writer.dir.join("version-0000000000000001");
            let origin = first.join(ORIGIN);
            // Share reads and writes but refuse the second unlink.
            let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&origin).unwrap();
            assert!(e.undo());
            for n in 0..9 {
                e.session_mut().name = format!("New edit {n}");
                writer.write(e.session(), None, None).unwrap();
            }
            e.session_mut().name = "Rotate".into();
            assert!(writer.write(e.session(), None, None).is_err());
            assert!(!first.join(SESSION).exists() && origin.exists());
            drop(held);
            if changed {
                std::fs::write(&origin, "other project").unwrap();
            }
            writer.write(e.session(), None, None).unwrap();
            let dir = writer.dir.clone();
            writer.discard();
            if changed {
                assert_eq!(std::fs::read_to_string(origin).unwrap(), "other project");
            } else {
                assert!(!dir.exists());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn inconclusive_mirror_metadata_keeps_the_take_until_replacement() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let flat = writer.dir.join(SESSION);
        let blocker = flat.with_extension("tmp");
        std::fs::create_dir(&blocker).unwrap();
        std::os::unix::fs::symlink(SESSION, &flat).unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.25);
        assert!(writer.write(e.session(), None, None).is_err());
        assert!(e.undo());
        for n in 0..12 {
            e.session_mut().name = format!("New edit {n}");
            assert!(writer.write(e.session(), None, None).is_err());
        }
        let audio = writer.dir.join("Audio Files");
        assert_eq!(std::fs::read_dir(&audio).unwrap().count(), 1);
        std::fs::remove_file(flat).unwrap();
        std::fs::remove_dir(blocker).unwrap();
        writer.write(e.session(), None, None).unwrap();
        assert_eq!(std::fs::read_dir(audio).unwrap().count(), 0);
    }

    #[test]
    fn a_blocked_first_mirror_does_not_pin_every_new_take() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        std::fs::create_dir(writer.dir.join(SESSION).with_extension("tmp")).unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.25);
        assert!(writer.write(e.session(), None, None).is_err());
        assert!(e.undo());
        for n in 0..12 {
            e.session_mut().name = format!("New edit {n}");
            assert!(writer.write(e.session(), None, None).is_err());
        }
        assert_eq!(std::fs::read_dir(writer.dir.join("Audio Files")).unwrap().count(), 0);
    }

    #[test]
    fn rotation_keeps_audio_for_the_flat_session_until_a_successful_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.25);
        writer.write(e.session(), None, None).unwrap();
        let flat = writer.dir.join(SESSION);
        let blocker = flat.with_extension("tmp");
        std::fs::create_dir(&blocker).unwrap();
        let other = writer.dir.join("Audio Files").join("Other.wav");
        std::fs::write(&other, "keep").unwrap();
        e.session_mut().name = "Shared take".into();
        assert!(writer.write(e.session(), None, None).is_err());
        assert!(e.undo());
        for n in 0..15 {
            e.session_mut().name = format!("New edit {n}");
            assert!(writer.write(e.session(), None, None).is_err());
        }
        assert!(!writer.dir.join("version-0000000000000001").exists());
        let mut older = Engine::default();
        assert!(open_session(&mut older, &flat).unwrap().is_empty());
        assert_eq!(levels(&older), [0.25]);
        let take = PathBuf::from(&older.session().sources[0].path);
        assert!(take.is_file());
        drop(older);
        std::fs::remove_dir(blocker).unwrap();
        writer.write(e.session(), None, None).unwrap();
        assert!(!take.exists());
        assert_eq!(std::fs::read_to_string(other).unwrap(), "keep");
    }

    #[test]
    fn versions_rotate_only_after_publication_and_keep_shared_takes() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.25);
        for n in 0..15 {
            e.session_mut().name = format!("Song {n}");
            writer.write(e.session(), None, None).unwrap();
        }
        let blocker = writer.dir.join(".pending-16");
        std::fs::write(&blocker, "keep").unwrap();
        e.session_mut().name = "Failed".into();
        assert!(writer.write(e.session(), None, None).is_err());
        assert_eq!(std::fs::read_to_string(blocker).unwrap(), "keep");
        let mut disk: Vec<_> = std::fs::read_dir(&writer.dir)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.strip_prefix("version-")?.parse::<u64>().ok())
            .collect();
        disk.sort_unstable();
        assert_eq!(disk, (6..=15).collect::<Vec<_>>());
        drop(writer);
        let left = leftovers(root.path()).remove(0);
        assert_eq!(left.name, "Song 14");
        assert!(!left.earlier().is_empty() && left.earlier().len() < 14);
        for version in left.earlier() {
            let mut r = Engine::default();
            assert!(recover(&mut r, version).unwrap().is_empty());
            assert_eq!(levels(&r), [0.25]);
        }
    }

    #[test]
    fn a_legacy_autosave_is_offered_until_an_independent_save_and_again_if_changed() {
        for with_length in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join("Old autosave");
            let path = root.path().join("Song.scraft");
            let mut e = Engine::default();
            crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
            backdate(&path);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join("lock"), "").unwrap();
            std::fs::write(dir.join(ORIGIN), path.to_str().unwrap()).unwrap();
            if with_length {
                std::fs::write(dir.join(ORIGIN_LEN), path.metadata().unwrap().len().to_string()).unwrap();
            }
            let mut old = Session { name: "Old session".into(), ..Session::default() };
            std::fs::write(dir.join(SESSION), old.to_json().unwrap()).unwrap();
            let left = leftovers(root.path()).remove(0);
            recover(&mut e, &left).unwrap();
            assert_eq!(e.path.is_some(), with_length);
            let blocked = path.join("Blocked.scraft");
            assert!(crate::io::save_session(&mut e, blocked.to_str().unwrap()).is_err());
            assert!(!leftovers(root.path()).is_empty());
            let copy = root.path().join("Copy.scraft");
            let saved = if with_length { &path } else { &copy };
            crate::io::save_session(&mut e, saved.to_str().unwrap()).unwrap();
            assert!(leftovers(root.path()).is_empty());
            assert!(dir.join(SESSION).is_file());

            old.name = "Changed session".into();
            std::fs::write(dir.join(SESSION), old.to_json().unwrap()).unwrap();
            assert!(recover(&mut e, &left).is_err());
            let changed = leftovers(root.path()).remove(0);
            assert!(discard(&left).is_err(), "a stale offer cannot delete changed work");
            recover(&mut e, &changed).unwrap();
            assert_eq!(e.session().name, old.name);
            crate::io::save_session(&mut e, copy.to_str().unwrap()).unwrap();
            assert!(leftovers(root.path()).is_empty());
            let audio = dir.join("Audio Files");
            std::fs::create_dir(&audio).unwrap();
            let extra = audio.join("Other.wav");
            std::fs::write(&extra, "unrelated audio").unwrap();
            assert!(discard(&changed).is_err());
            assert_eq!(std::fs::read_to_string(&extra).unwrap(), "unrelated audio");
            std::fs::remove_file(extra).unwrap();
            discard(&changed).unwrap();
            assert!(!dir.exists());
        }
    }

    #[test]
    fn compatibility_copy_survives_a_broken_numbered_version() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut engine = Engine::default();
        record(&mut engine, 0.5);
        writer.write(engine.session(), None, None).unwrap();
        assert!(!writer.dir.join("lock").exists());
        drop(writer);
        let left = leftovers(root.path()).remove(0);
        std::fs::write(left.location().join(SESSION), "{").unwrap();
        let fallback = leftovers(root.path()).remove(0);
        assert!(fallback.is_copy());
        recover(&mut engine, &fallback).unwrap();
        assert_eq!(levels(&engine), [0.5]);
        crate::io::save_session(&mut engine, root.path().join("Copy.scraft").to_str().unwrap()).unwrap();
        assert!(!leftovers(root.path()).is_empty());
        discard(&fallback).unwrap();
        discard(&fallback).unwrap();
    }
    #[test]
    fn failed_publication_reclaims_only_fresh_audio() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut engine = Engine::default();
        record(&mut engine, 0.5);
        writer.write(engine.session(), None, None).unwrap();
        record(&mut engine, 0.25);
        std::fs::write(writer.dir.join(".pending-2"), "blocked").unwrap();
        assert!(writer.write(engine.session(), None, None).is_err());
        assert_eq!(std::fs::read_dir(writer.dir.join("Audio Files")).unwrap().count(), 1);
        writer.write(engine.session(), None, None).unwrap();
        drop(writer);
        let latest = leftovers(root.path()).remove(0);
        recover(&mut engine, &latest).unwrap();
        assert_eq!(levels(&engine), [0.5, 0.25]);
    }
    #[cfg(windows)]
    #[test]
    fn portable_checkpoint_beyond_max_path() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("deep".repeat(34)).join("portable".repeat(15));
        let mut writer = Autosave::create(&path, "Song").unwrap();
        writer.write(&Session::default(), None, None).unwrap();
        drop(writer);
        assert_eq!(leftovers(&path).len(), 1);
    }

    #[test]
    fn only_a_successful_independent_save_of_the_newest_edit_retires_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut writer = Autosave::create(&root, "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        writer.write(e.session(), None, None).unwrap();
        assert!(e.undo());
        record(&mut e, -0.25);
        writer.write(e.session(), None, None).unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        recover(&mut e, &left.earlier()[0]).unwrap();
        let earlier = dir.path().join("Earlier.scraft");
        crate::io::save_session(&mut e, earlier.to_str().unwrap()).unwrap();
        assert!(!leftovers(&root).is_empty());
        recover(&mut e, &left).unwrap();
        let blocked = earlier.join("Save.scraft");
        assert!(crate::io::save_session(&mut e, blocked.to_str().unwrap()).is_err());
        assert!(!leftovers(&root).is_empty());
        let latest = dir.path().join("Newest.scraft");
        crate::io::save_session(&mut e, latest.to_str().unwrap()).unwrap();
        assert!(!left.dir.exists());
        open_session(&mut e, &earlier).unwrap();
        assert_eq!(levels(&e), [0.5]);
        open_session(&mut e, &latest).unwrap();
        assert_eq!(levels(&e), [-0.25]);
    }

    #[test]
    fn saving_retries_a_torn_recording_marker_without_writing_through_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut writer = Autosave::create(&root, "Song").unwrap();
        let plan = Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![] };
        writer.write(&Session::default(), None, Some(&plan)).unwrap();
        drop(writer);
        let left = leftovers(&root).remove(0);
        let mut e = Engine::default();
        recover(&mut e, &left).unwrap();
        let marker = left.location().join("saved");
        let project = dir.path().join("Song.scraft");
        std::fs::create_dir(&marker).unwrap();
        crate::io::save_session(&mut e, project.to_str().unwrap()).unwrap();
        assert!(e.recovered.is_some());
        std::fs::remove_dir(&marker).unwrap();
        let other = dir.path().join("other");
        std::fs::write(&other, "partial").unwrap();
        std::fs::hard_link(&other, &marker).unwrap();
        std::fs::hard_link(&other, left.location().join(".saved.tmp")).unwrap();
        crate::io::save_session(&mut e, project.to_str().unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(other).unwrap(), "partial");
        assert!(e.recovered.is_none() && leftovers(&root).is_empty());
        assert!(left.location().join(RECORDING).exists());
        assert!(left.retire_saved(&project, e.session()));
    }

    #[test]
    fn recovery_checks_the_length_in_each_version_and_rechecks_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.scraft");
        let mut e = Engine::default();
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        backdate(&path);
        let mut writer = Autosave::create(dir.path(), "Song").unwrap();
        writer.write(e.session(), path.to_str(), None).unwrap();
        record(&mut e, 0.5);
        writer.write(e.session(), path.to_str(), None).unwrap();
        drop(writer);
        let left = leftovers(dir.path()).remove(0);
        assert!(!left.is_copy());
        std::fs::remove_file(&path).unwrap();
        recover(&mut e, &left).unwrap();
        assert!(e.path.is_none());
        std::fs::write(left.location().join(ORIGIN_LEN), "0").unwrap();
        assert!(recover(&mut e, &left).is_err());
        let fallback = leftovers(dir.path()).remove(0);
        assert_eq!(fallback.number(), left.earlier()[0].number());
        recover(&mut e, &fallback).unwrap();
        assert!(e.path.is_none() && e.session().sources.is_empty());
    }

    #[test]
    fn scanning_removes_only_unlocked_empty_autosaves() {
        let root = tempfile::tempdir().unwrap();
        let writer = Autosave::create(root.path(), "Empty").unwrap();
        let empty = writer.dir.clone();
        let abandoned = Autosave::create(root.path(), "Partial").unwrap();
        let part = abandoned.dir.join(".pending-1");
        std::fs::create_dir(&part).unwrap();
        drop(abandoned);
        assert!(leftovers(root.path()).is_empty());
        assert!(empty.exists());
        drop(writer);
        assert!(leftovers(root.path()).is_empty());
        assert!(part.is_dir() && !empty.exists());
    }

    #[test]
    fn interrupted_writes_allow_discard_and_retirement_after_save() {
        use std::fs;
        let mut failures = Vec::new();
        for interruption in ["checkpoint", "old mirror", "no mirror", "temporary", "partial audio", "unpublished audio"] {
            for save in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let backups = root.path().join("Backups");
                let mut writer = Autosave::create(&backups, "Song").unwrap();
                let mut e = Engine::default();
                record(&mut e, 0.5);
                writer.write(e.session(), None, None).unwrap();
                let dir = writer.dir.clone();
                let mirror = dir.join(SESSION);
                let first = fs::read(&mirror).unwrap();
                e.session_mut().name = "Latest edit".into();
                writer.write(e.session(), None, None).unwrap();
                drop(writer);
                match interruption {
                    "checkpoint" => {
                        let staging = dir.join(".pending-3");
                        fs::create_dir(&staging).unwrap();
                        fs::write(staging.join(SESSION), b"{").unwrap();
                    }
                    "old mirror" => fs::write(mirror, first).unwrap(),
                    "no mirror" => fs::remove_file(mirror).unwrap(),
                    "temporary" => {
                        for file in [SESSION, ORIGIN, ORIGIN_LEN, RECORDING] {
                            fs::write(dir.join(file).with_extension("tmp"), b"{").unwrap();
                        }
                    }
                    "partial audio" => fs::write(dir.join("Audio Files/Audio 1_01 2.wav"), b"RIFF").unwrap(),
                    _ => {
                        let audio = dir.join("Audio Files");
                        let take = fs::read_dir(&audio).unwrap().next().unwrap().unwrap().path();
                        fs::copy(take, audio.join("Take 2.autosave.wav")).unwrap();
                    }
                }
                let left = leftovers(&backups).remove(0);
                if save {
                    let mut recovered = Engine::default();
                    recover(&mut recovered, &left).unwrap();
                    assert_eq!(recovered.session().name, "Latest edit");
                    let saved = root.path().join("Saved.scraft");
                    crate::io::save_session(&mut recovered, saved.to_str().unwrap()).unwrap();
                    open_session(&mut e, &saved).unwrap();
                    assert_eq!(levels(&e), [0.5]);
                } else if discard(&left).is_err() {
                    failures.push((interruption, "discard"));
                    continue;
                }
                if !leftovers(&backups).is_empty() {
                    failures.push((interruption, "still offered"));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn interrupted_writes_do_not_authorize_deleting_other_files() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        writer.write(e.session(), None, None).unwrap();
        drop(writer);
        let left = leftovers(root.path()).remove(0);
        let audio = left.dir.join("Audio Files");
        let take = fs::read_dir(&audio).unwrap().next().unwrap().unwrap().path();
        let data = fs::read(take).unwrap();
        fs::create_dir(left.dir.join(".pending-2")).unwrap();
        for name in [".pending-2/Keep.scraft", "other.tmp", "Audio Files/Take 2.wav"] {
            let other = left.dir.join(name);
            fs::write(&other, &data).unwrap();
            assert!(discard(&left).is_err(), "{name}");
            assert_eq!(fs::read(&other).unwrap(), data);
            fs::remove_file(other).unwrap();
        }
        let project = left.dir.join(SESSION);
        let other = Session::default().to_json().unwrap();
        let nested = left.dir.join(".pending-2").join(SESSION);
        fs::write(&nested, &other).unwrap();
        assert!(discard(&left).is_err());
        assert_eq!(fs::read_to_string(&nested).unwrap(), other);
        fs::remove_file(nested).unwrap();
        fs::write(&project, &other).unwrap();
        assert!(discard(&left).is_err());
        assert_eq!(fs::read_to_string(project).unwrap(), other);
    }

    #[test]
    fn a_project_saved_in_the_recovery_folder_must_survive_later_saves() {
        for location in ["", "version-0000000000000001", "Audio Files"] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = Autosave::create(root.path(), "Song").unwrap();
            let mut e = Engine::default();
            writer.write(e.session(), None, None).unwrap();
            drop(writer);
            let left = leftovers(root.path()).remove(0);
            recover(&mut e, &left).unwrap();
            let project = left.dir.join(location).join("Keep.scraft");
            crate::io::save_session(&mut e, project.to_str().unwrap()).unwrap();
            crate::io::save_session(&mut e, root.path().join("Elsewhere.scraft").to_str().unwrap()).unwrap();
            assert!(project.is_file(), "{location}");
            assert!(discard(&left).is_err(), "{location}");
            open_session(&mut e, &project).unwrap();
            record(&mut e, 0.5);
            crate::io::save_session(&mut e, project.to_str().unwrap()).unwrap();
            let offered = leftovers(root.path()).remove(0);
            assert!(discard(&offered).is_err(), "{location}");
            assert!(open_session(&mut e, &project).unwrap().is_empty());
            assert_eq!(levels(&e), [0.5], "{location}");
        }
    }

    #[test]
    fn newer_origin_preserves_unsaved_work_as_a_copy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Song.scraft");
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        writer.write(e.session(), path.to_str(), None).unwrap();
        drop(writer);
        let original = b"another window";
        std::fs::write(&path, original).unwrap();
        let left = leftovers(root.path()).remove(0);
        assert!(left.is_copy());
        recover(&mut e, &left).unwrap();
        assert!(e.path.is_none());
        assert!(e.execute("session.save", &json!({})).is_err());
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(levels(&e), [0.5]);
    }

    #[test]
    fn unsaved_work_is_offered_once_its_session_closes() {
        let dir = folder("autosave-leftovers");
        let path = dir.join("Song.scraft").to_string_lossy().into_owned();
        let root = dir.join("Autosave");
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::default();
        crate::io::save_session(&mut e, &path).unwrap();
        backdate(Path::new(&path));
        record(&mut e, 0.5);
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        assert!(leftovers(&root).is_empty());
        drop(a);
        let left = leftovers(&root);
        assert_eq!((left.len(), left[0].name.as_str(), left[0].origin.as_deref()), (1, "Song", Some(path.as_str())));
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert!(r.is_dirty());
        r.execute("session.save", &json!({})).unwrap();
        assert!(leftovers(&root).is_empty());
        assert!(!left[0].dir.exists());
        let mut reopened = Engine::default();
        open_session(&mut reopened, &path).unwrap();
        assert_eq!(levels(&reopened), [0.5]);
        Autosave::create(&root, "Song").unwrap().discard();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_the_latest_edit_cannot_remove_audio_while_an_earlier_edit_opens() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut writer = Autosave::create(&root, "Song").unwrap();
        let mut newest = Engine::default();
        record(&mut newest, 0.5);
        writer.write(newest.session(), None, None).unwrap();
        assert!(newest.undo());
        record(&mut newest, -0.25);
        writer.write(newest.session(), None, None).unwrap();
        drop(writer);

        let left = leftovers(&root).remove(0);
        recover(&mut newest, &left).unwrap();
        let path = dir.path().join("Newest.scraft");
        let mut earlier = Engine::default();
        let (missing, _) = recover_with_reader(&mut earlier, &left.earlier()[0], |e, session, links| {
            // The other instance saves after validation, before the first read.
            crate::io::save_session(&mut newest, path.to_str().unwrap())?;
            open_session_linked(e, session, links)
        })
        .unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(levels(&earlier), [0.5]);
        assert!(left.dir.exists());
        crate::io::save_session(&mut newest, path.to_str().unwrap()).unwrap();
        assert!(!left.dir.exists(), "cleanup can retry after the reader releases the lock");
    }
}
