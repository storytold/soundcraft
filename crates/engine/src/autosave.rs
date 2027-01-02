//! Crash-recovery copies of open sessions, one folder each, written in the background, and the
//! recovery of the ones left behind with unsaved work.

use crate::io::{
    MidiRecording, MidiTakeEvent, MidiTakeTracks, Recording, followed_from, name_part, open_session_linked, sanitize_name, take_file, take_header,
    take_part, with_ending,
};
use crate::{Engine, EngineError, Result};
#[cfg(test)]
use craft_audio::{BitDepth, EncodeOptions};
use folder::Folder;
use soundcraft_model::{Session, Source, SourceAudio, SourceId, TrackId};
use soundcraft_time::{MAX_POSITION, Samples};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use midi_log::MidiLog;

mod history {
    //! Immutable, numbered crash checkpoints. Only the writer that allocated a
    //! generation can retire it. A directory rename publishes all its parts together.
    use super::{
        Anchor, LINKS, Leftover, Mark, ORIGIN, ORIGIN_LEN, RECORDING, RECOVERED, RECOVERED_TMP, SESSION, io_error, saved_name, saved_since,
        write_synced,
    };
    use crate::{EngineError, Result};
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::fs;
    use std::path::{Path, PathBuf};

    const KEEP: usize = 10;
    const DIGEST: &str = "digest";

    struct Version {
        elapsed: u64,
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
                // A scanner can deny reads or deletion of any one file. Check
                // the whole version before unlinking its document, so skipping
                // a busy version does not turn it into an unusable fragment.
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt as _;
                    const READ_AND_DELETE: u32 = 0x8000_0000 | 0x0001_0000;
                    for entry in fs::read_dir(&self.dir).map_err(error)? {
                        let path = entry.map_err(error)?.path();
                        fs::File::options()
                            .read(true)
                            .access_mode(READ_AND_DELETE)
                            .custom_flags(winsafe::co::FILE_FLAG::OPEN_REPARSE_POINT.raw())
                            .open(&path)
                            .map_err(|e| io_error(&path, e))?;
                    }
                }
                let Some(current) = checked(&self.dir).filter(|c| c.digest == self.digest) else { return Ok(false) };
                let finder = self.dir.join(".DS_Store").try_exists().map_err(error)?;
                let files = [ORIGIN, ORIGIN_LEN, DIGEST, LINKS]
                    .into_iter()
                    .chain(current.plan.is_some().then_some(RECORDING))
                    .chain(finder.then_some(".DS_Store"))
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

    #[cfg(windows)]
    #[test]
    fn interrupted_rotation_retries_only_the_original_remaining_files() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for changed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = super::Autosave::create(root.path(), "Song").unwrap();
            for n in 1..=KEEP {
                let session = super::Session { name: format!("Edit {n}"), ..super::Session::default() };
                writer.write(&session, None, None).unwrap();
            }
            // Model a lock arriving after the preflight and the first unlink.
            let first = writer.history.live.front_mut().unwrap();
            let origin = first.dir.join(ORIGIN);
            first.remaining =
                Some([ORIGIN, ORIGIN_LEN, DIGEST, LINKS].into_iter().map(|name| PendingFile::capture(&first.dir, name).unwrap()).collect());
            fs::remove_file(first.dir.join(SESSION)).unwrap();
            let held = fs::File::options().read(true).share_mode(1 | 2).open(&origin).unwrap();
            for n in 11..=16 {
                let session = super::Session { name: format!("Edit {n}"), ..super::Session::default() };
                writer.write(&session, None, None).unwrap();
                let newest = Leftover::newest(writer.dir.clone()).unwrap();
                assert_eq!(newest.name, session.name);
                assert_eq!(newest.earlier().len(), KEEP - 1);
            }
            drop(held);
            if changed {
                fs::write(&origin, "other project").unwrap();
            }
            let dir = writer.dir.clone();
            writer.discard();
            if changed {
                assert_eq!(fs::read_to_string(origin).unwrap(), "other project");
            } else {
                assert!(!dir.exists());
            }
        }
    }

    #[derive(Default)]
    pub(super) struct History {
        next: u64,
        live: VecDeque<Version>,
        started: Option<std::time::Instant>,
        #[cfg(test)]
        pub(super) fixed_elapsed: Option<u64>,
        // Both the flat session and a checkpoint taken over by another
        // project can outlive the numbered versions that share their media.
        mirrored: BTreeSet<String>,
        // Checkpoint digest and exact text hash of the last known flat document.
        last_mirror: Option<(String, blake3::Hash)>,
        last_submission: Option<String>,
        protected: BTreeSet<String>,
        // Previous checkpoints can outlive the writer's current buffer cache.
        stamps: BTreeMap<String, super::CopyStamp>,
        // A locked WAV can outlive its final reference. Retry it on later writes.
        pending_removals: BTreeSet<String>,
    }

    // The original three-field format is accepted only when the fourth file
    // is absent. Even an empty length record is covered in new checkpoints.
    fn digest(session: &str, origin: &str, plan: &str, origin_len: Option<&str>, links: Option<&str>) -> String {
        let mut hash = blake3::Hasher::new();
        for field in [session, origin, plan].into_iter().chain(origin_len).chain(links) {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }

    pub(super) fn sync(dir: &Path) -> Result<()> {
        #[cfg(unix)]
        fs::File::open(dir).and_then(|f| craft_atomic::sync_file(&f)).map_err(|e| io_error(dir, e))?;
        #[cfg(not(unix))]
        let _ = dir;
        Ok(())
    }

    // Steps of 40, 200 and 1200 seconds put the older boundary at about
    // one, five and thirty minutes back (between one and two steps old).
    // Keep the last checkpoint at each of the two most recent boundaries
    // per scale. The newer one ages into the older one's place. Six slots at
    // most are reserved, so at least four always follow the latest edits.
    fn retirement(times: &[u64]) -> usize {
        let now = times.last().copied().unwrap_or_default();
        // Preserve simple FIFO rotation for bursts shorter than ten normal writes.
        if now < KEEP as u64 {
            return 0;
        }
        let mut keep = [false; KEEP];
        for step in [40, 200, 1200] {
            let boundary = now - now % step;
            for cutoff in [Some(boundary), boundary.checked_sub(step)].into_iter().flatten() {
                let end = times.partition_point(|&time| time <= cutoff);
                if let Some(slot) = end.checked_sub(1).and_then(|i| keep.get_mut(i)) {
                    *slot = true;
                }
            }
        }
        keep.iter().position(|&reserved| !reserved).unwrap_or_default()
    }

    #[test]
    fn continuous_edits_keep_recent_work_and_older_restore_points() {
        let mut times = Vec::new();
        for now in 0..=7200 {
            times.push(now);
            if times.len() > KEEP {
                times.remove(retirement(&times));
            }
            if now >= 1800 {
                assert!(times.ends_with(&[now - 3, now - 2, now - 1, now]));
                for age in [60, 300, 1800] {
                    assert!(times.iter().any(|&t| (age * 2 / 3..=age * 4 / 3).contains(&(now - t))));
                }
            }
        }
    }

    impl History {
        pub(super) fn publish(
            &mut self,
            dir: &Path,
            text: &str,
            project: (&str, &str),
            plan: &str,
            anchor: &Anchor,
            media: BTreeSet<String>,
        ) -> Result<()> {
            let (origin, origin_len) = project;
            let encode = |a: &Anchor| serde_json::to_string(&[a]).map_err(|err| EngineError::Io(err.to_string()));
            let mut links = encode(anchor)?;
            // A retry of identical work must not publish a second version
            // just because the previous mirror has since caught up.
            let submission = digest(text, origin, plan, Some(origin_len), Some(&links));
            if self.last_submission.as_ref() == Some(&submission) {
                return Ok(());
            }
            // Even the immediately preceding version can be retired if all
            // older candidates are locked. Preserve the mirror's identity
            // before rotation, including a crash before the next flat update.
            let sum = if let Some((version, hash)) = &self.last_mirror
                && (self.live.len() >= KEEP || self.live.back().is_some_and(|latest| latest.digest != *version))
            {
                let mut anchor = anchor.clone();
                anchor.previous_mirror = Some(hash.to_hex().to_string());
                links = encode(&anchor)?;
                digest(text, origin, plan, Some(origin_len), Some(&links))
            } else {
                submission.clone()
            };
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
                write(LINKS, &links)?;
                // If just the plan becomes unreadable, the session and its
                // references can still be checked without trusting a broken take.
                if plan.is_empty() {
                    write(DIGEST, &sum)?;
                } else {
                    let session_sum = digest(text, origin, "", Some(origin_len), Some(&links));
                    write(DIGEST, &format!("{sum}\n{session_sum}"))?;
                }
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
                    let (from, to) = (path(&from)?, path(&to)?);
                    // A reader can briefly block a directory rename on Windows.
                    // Retry only on the writer thread and never replace a destination.
                    let publish = || winsafe::MoveFileEx(&from, Some(&to), winsafe::co::MOVEFILE::WRITE_THROUGH);
                    let mut moved = publish();
                    for ms in [2, 8, 32] {
                        if !matches!(moved, Err(winsafe::co::ERROR::ACCESS_DENIED | winsafe::co::ERROR::SHARING_VIOLATION)) {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        moved = publish();
                    }
                    moved.map_err(|err| EngineError::Io(err.to_string()))?;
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
            let elapsed = self.started.get_or_insert_with(std::time::Instant::now).elapsed().as_secs();
            #[cfg(test)]
            let elapsed = self.fixed_elapsed.unwrap_or(elapsed);
            self.last_submission = Some(submission);
            self.live.push_back(Version { elapsed, dir: committed, digest: sum, media, remaining: None });
            Ok(())
        }

        pub(super) fn mirror(&mut self, dir: &Path, text: &str) -> Result<()> {
            let path = dir.join(SESSION);
            let Some(version) = self.live.back() else { return Err(EngineError::Io("Missing autosave checkpoint".into())) };
            if let Err(err) = crate::io::replace_recovery_file(&path.with_extension("tmp"), &path, text.as_bytes()) {
                // A failed post-rename flush can leave either session on disk.
                // Protect both until a replacement is confirmed durable.
                if !matches!(path.try_exists(), Ok(false)) {
                    match crate::io::read_session_text(&path) {
                        Ok(found) if found == text => {
                            self.last_mirror = Some((version.digest.clone(), blake3::hash(text.as_bytes())));
                            self.mirrored.extend(version.media.iter().cloned());
                        }
                        Err(_) => self.mirrored.extend(version.media.iter().cloned()),
                        _ => {}
                    }
                }
                return Err(err);
            }
            self.last_mirror = Some((version.digest.clone(), blake3::hash(text.as_bytes())));
            let old = std::mem::replace(&mut self.mirrored, version.media.clone());
            self.release(dir, old);
            Ok(())
        }

        pub(super) fn note_stamps(&mut self, stamps: &BTreeMap<String, super::CopyStamp>) {
            self.stamps.extend(stamps.clone());
        }

        /// Whether the last checkpoint that couldn't be published may be in `dir` after all.
        pub(super) fn unsettled(&self, dir: &Path) -> bool {
            let last = dir.join(format!("version-{:016}", self.next));
            self.live.back().is_none_or(|v| v.dir != last) && !matches!(last.try_exists(), Ok(false))
        }

        /// Delete the copies named by `files` that no checkpoint left needs, now or on a later write.
        pub(super) fn release(&mut self, dir: &Path, files: BTreeSet<String>) {
            let audio = dir.join("Audio Files");
            for name in files {
                if self.mirrored.contains(&name) || self.protected.contains(&name) || self.live.iter().any(|v| v.media.contains(&name)) {
                    continue;
                }
                let Some(stamp) = self.stamps.get(&name) else { continue };
                let gone = match fs::symlink_metadata(&audio) {
                    Ok(meta) => meta.is_dir() && stamp.remove_if_unchanged(&audio.join(&name)),
                    Err(err) => err.kind() == std::io::ErrorKind::NotFound,
                };
                if gone {
                    self.stamps.remove(&name);
                } else {
                    self.pending_removals.insert(name);
                }
            }
        }

        fn owns(&self, left: &Leftover) -> bool {
            let written = self.live.iter().rev().map(|v| (v.dir.clone(), Some(&v.digest)));
            written.eq(left.versions().map(|l| (l.location(), l.digest.as_ref())))
        }

        // An interrupted rotation can leave one extra published version.
        // Retry before allocating any more audio or publishing another one.
        pub(super) fn resume_rotation(&mut self, dir: &Path) -> Result<()> {
            let pending = std::mem::take(&mut self.pending_removals);
            self.release(dir, pending);
            if self.live.len() > KEEP {
                self.finish(dir)?;
            }
            Ok(())
        }

        // Called even for duplicate submissions. A failed sync or removal must
        // leave its owner in the queue until directory changes are durable.
        pub(super) fn finish(&mut self, dir: &Path) -> Result<()> {
            sync(dir)?;
            let mut held = BTreeSet::new();
            let mut interrupted = false;
            while self.live.len() > KEEP {
                // Only try each older version once per pass. The newly
                // published checkpoint is never a candidate for retirement.
                let available: Vec<_> = self.live.iter().enumerate().filter(|(_, v)| !held.contains(&v.dir)).collect();
                let Some((_, older)) = available.split_last() else { break };
                let slot = older.iter().position(|(_, v)| v.remaining.is_some()).unwrap_or_else(|| {
                    let times = available.iter().map(|(_, v)| v.elapsed).collect::<Vec<_>>();
                    retirement(&times).min(older.len().saturating_sub(1))
                });
                let Some(&(index, _)) = older.get(slot) else { break };
                let last = older.len() == 1;
                let count = self.live.len();
                let Some(old) = self.live.get_mut(index) else { break };
                let retired = match old.retire() {
                    Ok(retired) => retired,
                    Err(err) => {
                        log::warn!("Could not retire an old autosave: {err}");
                        // A race after the document was removed can leave
                        // metadata only. Keep at most one such remnant in
                        // addition to ten usable versions. Never cascade
                        // partial deletions through the rest of the history.
                        if old.remaining.is_some() {
                            if interrupted {
                                return Err(err);
                            }
                            interrupted = true;
                            sync(dir)?;
                            if count <= KEEP + 1 {
                                break;
                            }
                        }
                        if last {
                            return Err(err);
                        }
                        held.insert(old.dir.clone());
                        continue;
                    }
                };
                sync(dir)?;
                let Some(old) = self.live.remove(index) else { break };
                if retired {
                    self.release(dir, old.media);
                } else {
                    self.protected.extend(old.media);
                }
                if interrupted && self.live.len() <= KEEP + 1 {
                    break;
                }
            }
            Ok(())
        }
    }

    fn read_small(path: &Path) -> Option<String> {
        use std::io::Read;
        let mut s = String::new();
        let max = crate::io::session_limit();
        super::open_plain(path)?.take(max + 1).read_to_string(&mut s).ok()?;
        (s.len() as u64 <= max).then_some(s)
    }

    /// The token in [`RECOVERED`] in `dir`, `Some(None)` when nothing marked it, and `None` when
    /// that can't be told.
    pub(super) fn recovery_mark(dir: &Path) -> Option<Option<String>> {
        let file = dir.join(RECOVERED);
        match file.try_exists() {
            Ok(false) => Some(None),
            Ok(true) => read_small(&file).map(Some),
            Err(_) => None,
        }
    }

    struct Checkpoint {
        origin: String,
        origin_len: Option<u64>,
        plan: Option<String>,
        links: Option<String>,
        digest: String,
        legacy: bool,
    }

    // Old, unnumbered autosaves have no published digest. Compute one so
    // saving a recovery acknowledges only the exact files that were opened.
    fn snapshot(path: &Path) -> Option<Checkpoint> {
        snapshot_with_text(path, &crate::io::read_session_text(path.join(SESSION)).ok()?)
    }

    fn snapshot_with_text(path: &Path, text: &str) -> Option<Checkpoint> {
        let plan = if path.join(RECORDING).try_exists().ok()? { Some(read_small(&path.join(RECORDING)).filter(|s| !s.is_empty())?) } else { None };
        snapshot_with_plan(path, text, plan)
    }

    fn snapshot_with_plan(path: &Path, text: &str, plan: Option<String>) -> Option<Checkpoint> {
        let origin = read_small(&path.join(ORIGIN))?;
        let len = path.join(ORIGIN_LEN);
        let length = if len.try_exists().ok()? { Some(read_small(&len)?) } else { None };
        let links = path.join(LINKS);
        let links = if links.try_exists().ok()? { Some(read_small(&links)?) } else { None };
        let sum = digest(text, &origin, plan.as_deref().unwrap_or_default(), length.as_deref(), links.as_deref());
        let origin_len = length.as_deref().and_then(|s| s.parse().ok());
        Some(Checkpoint { origin, origin_len, plan, links, digest: sum, legacy: length.is_none() })
    }

    fn checked(path: &Path) -> Option<Checkpoint> {
        let checkpoint = snapshot(path)?;
        (checkpoint.digest == read_small(&path.join(DIGEST))?.lines().next()?).then_some(checkpoint)
    }

    // Only recovery may use the session-only checksum. Cleanup and rotation
    // still require an intact checkpoint. Older versions have just one sum.
    fn recoverable(path: &Path) -> Option<Checkpoint> {
        checked(path).or_else(|| {
            let sums = read_small(&path.join(DIGEST))?;
            let (full, session) = sums.split_once('\n')?;
            let text = crate::io::read_session_text(path.join(SESSION)).ok()?;
            let mut checkpoint = snapshot_with_plan(path, &text, None)?;
            if checkpoint.digest != session {
                return None;
            }
            checkpoint.digest = full.to_owned();
            // An empty plan fails parsing, unlike an absent plan. Never place
            // takes from unchecked bytes, even if they happen to parse.
            checkpoint.plan = Some(String::new());
            Some(checkpoint)
        })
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
        fn matches_origin(&self, stored: &str) -> bool {
            match (&self.origin, self.redacted_origin) {
                (Some(path), None) => path == stored && crate::file_access::check_read(path).is_ok(),
                (None, Some(hash)) => blake3::hash(stored.as_bytes()) == hash,
                (None, None) => stored.is_empty(),
                (Some(_), Some(_)) => false,
            }
        }
        // Return the very bytes covered by the checksum. Never reopen the
        // recording plan after validation or borrow it from the flat mirror.
        pub(super) fn validated_plan(&self) -> Result<Option<String>> {
            if self.number == 0 && self.digest.is_none() {
                return Ok(self.recording.then(String::new));
            }
            let current = if self.number == 0 { snapshot(&self.dir) } else { recoverable(&self.location()) };
            let current = current
                .filter(|c| {
                    self.digest.as_ref() == Some(&c.digest)
                        && self.matches_origin(&c.origin)
                        && self.origin_len == c.origin_len
                        && self.recording == c.plan.is_some()
                })
                .ok_or_else(|| EngineError::Io("Damaged or changed backup. Choose another version.".into()))?;
            Ok(current.plan)
        }

        fn version_files(folder: &Path, allow_markers: bool) -> Option<()> {
            for entry in fs::read_dir(folder).ok()? {
                let entry = entry.ok()?;
                let filename = entry.file_name();
                let name = filename.to_str()?;
                if !entry.file_type().ok()?.is_file()
                    || !(matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING | DIGEST | LINKS | ".DS_Store")
                        || allow_markers && matches!(name, "saved" | ".saved.tmp"))
                {
                    return None;
                }
            }
            Some(())
        }

        // A crash during discard can leave a subset of a checkpoint. The
        // discard marker never covers a project added after that crash.
        pub(super) fn discard_remnant(dir: &Path, name: &str) -> bool {
            if name == "Audio Files" {
                return fs::read_dir(dir).is_ok_and(|mut entries| {
                    entries.all(|entry| {
                        let Ok(entry) = entry else { return false };
                        entry.file_type().is_ok_and(|t| t.is_file())
                            && (entry.file_name() == ".DS_Store" || interrupted_copy(&entry.path()).is_some())
                    })
                });
            }
            if Self::version_id(name).is_some() {
                // A new project may also be named session.scraft. If the
                // document remains, require the original checkpoint checksum.
                return Self::version_files(dir, true).is_some() && (matches!(dir.join(SESSION).try_exists(), Ok(false)) || checked(dir).is_some());
            }
            name.starts_with(".pending-") && Self::pending(dir).is_some()
        }

        fn version_id(name: &str) -> Option<u64> {
            let id = name.strip_prefix("version-")?.parse::<u64>().ok()?;
            (id > 0 && name == format!("version-{id:016}")).then_some(id)
        }

        // Rotation unlinks the document first. Only an older, canonically
        // named checkpoint can be in that state, never an arbitrary folder.
        fn interrupted_rotation(&self, folder: &Path, id: u64) -> Option<()> {
            (id < self.number && self.earlier.len() >= KEEP - 1 && !folder.join(SESSION).try_exists().ok()?).then_some(())?;
            Self::version_files(folder, true)
        }

        // Explicit Discard may also cover a truncated newest document when
        // the mirror reproduces its checksum with that version's own metadata.
        fn owns_damaged_version(&self, folder: &Path) -> Option<()> {
            Self::version_files(folder, true)?;
            let text = crate::io::read_session_text(folder.join(SESSION)).ok()?;
            let mirror = crate::io::read_session_text(self.dir.join(SESSION)).ok()?;
            (mirror.starts_with(&text)
                && serde_json::from_str::<serde::de::IgnoredAny>(&text).is_err_and(|e| e.is_eof())
                && read_small(&folder.join(DIGEST))?.lines().next()? == snapshot_with_text(folder, &mirror)?.digest)
                .then_some(())
        }

        // A pending directory is never a published version. Its contents can
        // be incomplete, but it cannot contain subfolders or unrelated files.
        fn pending(folder: &Path) -> Option<()> {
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

        fn versions(&self) -> impl Iterator<Item = &Self> {
            std::iter::once(self).chain(&self.earlier)
        }

        // The active writer and a later discard use the same file checks.
        // Only a closed history can contain saved markers.
        pub(super) fn owned_contents(&self, writer: Option<&History>) -> Option<()> {
            if writer.is_some_and(|history| !history.owns(self)) {
                return None;
            }
            let mut damaged = !self.latest;
            let marker = self.marker();
            for entry in fs::read_dir(&self.dir).ok()? {
                let entry = entry.ok()?;
                let kind = entry.file_type().ok()?;
                let name = entry.file_name();
                let name = name.to_str()?;
                if kind.is_file() {
                    let known = name == marker
                        || (writer.is_none() && name == super::DISCARDED || super::sync_marker(name)) && super::empty_marker(&self.dir, name)
                        || matches!(name, SESSION | ORIGIN | ORIGIN_LEN | RECORDING | LINKS | super::TAKE_FOLDERS | super::UNANSWERED | ".DS_Store")
                        || super::midi_log::is_file_name(name)
                        || matches!(name, RECOVERED | RECOVERED_TMP)
                        || marker == "lock" && matches!(name, "saved" | ".saved.tmp")
                        || self.number != 0
                            && matches!(
                                name,
                                "session.tmp"
                                    | "origin.tmp"
                                    | "origin-length.tmp"
                                    | "recording.tmp"
                                    | "links.tmp"
                                    | "take-folders.tmp"
                                    | "unanswered-plugin.tmp"
                            );
                    known.then_some(())?;
                } else if !kind.is_dir() {
                    return None;
                } else if name == "Audio Files" {
                    continue;
                } else if self.number != 0 && name.starts_with(".pending-") {
                    Self::pending(&entry.path())?;
                } else if !self.versions().any(|v| v.location() == entry.path()) {
                    let id = Self::version_id(name)?;
                    if damaged && id > self.number {
                        self.owns_damaged_version(&entry.path())?;
                        damaged = false;
                    } else {
                        // A live writer already checked the identity of each
                        // remaining file. Never override its refusal to retire.
                        writer.is_none().then_some(())?;
                        self.interrupted_rotation(&entry.path(), id)?;
                    }
                }
            }
            (!damaged).then_some(())?;
            self.check_copies(writer)
        }

        fn check_copies(&self, writer: Option<&History>) -> Option<()> {
            #[derive(serde::Deserialize)]
            struct Copies {
                #[serde(default)]
                sources: Vec<soundcraft_model::Source>,
            }
            let audio = self.dir.join("Audio Files");
            let check_audio = audio.try_exists().ok()?;
            let mut paths = BTreeSet::new();
            let mut include = |text: &str| {
                if check_audio {
                    let copies = serde_json::from_str::<Copies>(text).ok()?;
                    paths.extend(copies.sources.into_iter().filter(|s| s.unsaved && !crate::io::linked(s)).map(|s| PathBuf::from(s.path)));
                }
                Some(())
            };
            // The flat session is replaced after publication, separately from
            // its metadata. It may still be any retained version, or absent.
            let mirror = self.dir.join(SESSION);
            let mut unmatched = if self.number != 0 && mirror.try_exists().ok()? { Some(crate::io::read_session_text(mirror).ok()?) } else { None };
            // For a verified truncated newest version its audio is listed
            // in the mirror, not necessarily in the previous good version.
            let fallback = (!self.latest && self.number != 0).then(|| self.dir.clone());
            for folder in self.versions().map(Self::location).chain(fallback) {
                if folder != self.dir {
                    Self::version_files(&folder, writer.is_none())?;
                }
                if !check_audio && unmatched.is_none() {
                    continue;
                }
                let text = crate::io::read_session_text(folder.join(SESSION)).ok()?;
                if unmatched.as_ref() == Some(&text) {
                    unmatched = None;
                }
                include(&text)?;
            }
            if let Some(text) = unmatched {
                // A flat document can predate every surviving version. Only
                // accept its exact bytes as witnessed by the newest checkpoint.
                let current = checked(&self.location())?;
                (Some(&current.digest) == self.digest.as_ref()).then_some(())?;
                let [anchor]: [Anchor; 1] = serde_json::from_str(current.links.as_deref()?).ok()?;
                (anchor.previous_mirror.as_deref()? == blake3::hash(text.as_bytes()).to_hex().as_str()).then_some(())?;
                include(&text)?;
            }
            if check_audio {
                for entry in fs::read_dir(audio).ok()? {
                    let entry = entry.ok()?;
                    if !entry.file_type().ok()?.is_file() {
                        return None;
                    }
                    if entry.file_name() == ".DS_Store" {
                        continue;
                    }
                    // A writer knows exactly which copies it made. Refuse to
                    // discard even a correctly named file replaced since then.
                    if let Some(history) = writer {
                        history.stamps.get(entry.file_name().to_str()?)?.reads_same(&entry.path()).then_some(())?;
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
            Self::scan(dir, None)
        }

        pub(super) fn scan(dir: PathBuf, selected: Option<&Self>) -> Option<Self> {
            let mut ids = Vec::new();
            for entry in fs::read_dir(&dir).ok()?.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir())
                    && let Some(n) = entry.file_name().to_str().and_then(Self::version_id)
                {
                    ids.push(n);
                }
            }
            ids.sort_unstable_by(|a, b| b.cmp(a));
            let seen = Mark(recovery_mark(&dir));
            let candidate = |(index, number): (usize, u64)| {
                let path = if number == 0 { dir.clone() } else { dir.join(format!("version-{number:016}")) };
                let mut copy = index != 0;
                let checkpoint = match (index, number) {
                    (0, 0) => snapshot(&path),
                    (_, 0) => None,
                    _ => Some(recoverable(&path)?),
                };
                let (origin, origin_len, recording, digest) = if let Some(c) = checkpoint {
                    copy |= number != 0 && c.legacy;
                    (c.origin, c.origin_len, c.plan.is_some(), Some(c.digest))
                } else {
                    (read_small(&path.join(ORIGIN)).unwrap_or_default(), mirrored_len(&path), path.join(RECORDING).is_file(), None)
                };
                // Remember a hidden origin only by its hash. When a later save
                // rechecks the history outside the original scope, keep those
                // paths hidden and compare the same metadata as at selection.
                let hidden = selected.is_some_and(|s| s.versions().any(|v| v.number == number && v.redacted_origin.is_some()));
                let redacted_origin =
                    (!origin.is_empty() && (hidden || crate::file_access::check_read(&origin).is_err())).then(|| blake3::hash(origin.as_bytes()));
                let origin = (!origin.is_empty() && redacted_origin.is_none()).then_some(origin);
                copy |= redacted_origin.is_some();
                let session = path.join(SESSION);
                let saved = fs::metadata(&session).ok()?.modified().ok()?;
                let name = saved_name(&session)
                    .or_else(|| (number == 0 && index == 0).then(|| dir.file_name().unwrap_or_default().to_string_lossy().into_owned()))?;
                let mut left = Self {
                    dir: dir.clone(),
                    name,
                    origin,
                    redacted_origin,
                    origin_len,
                    latest: index == 0 && digest.is_some(),
                    digest,
                    saved,
                    recording,
                    number,
                    copy,
                    earlier: Vec::new(),
                    unanswered: None,
                    seen: seen.clone(),
                };
                left.copy = left.requires_copy();
                Some(left)
            };
            let legacy = ids.is_empty() && dir.join("lock").is_file() && matches!(dir.join(super::LOCK).try_exists(), Ok(false));
            // A crash can leave the newly published checkpoint alongside
            // all ten predecessors. Account for all verified files on disk.
            let mut found = ids.into_iter().enumerate().filter_map(candidate);
            let Some(mut newest) = found.next() else {
                // The compatibility files weren't published together. Never
                // write back to their origin or repair an unverified take.
                if legacy {
                    // Without a verified plan, don't offer a recovery that could lose a take.
                    dir.join(RECORDING).try_exists().ok()?;
                    return candidate((0, 0));
                }
                let mut fallback = candidate((1, 0))?;
                fallback.recording = false;
                return Some(fallback);
            };
            newest.earlier = found.collect();
            if newest.latest {
                newest.unanswered = read_small(&dir.join(super::UNANSWERED)).and_then(|u| serde_json::from_str(&u).ok());
            }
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
/// The [`Anchor`]s of the snapshot in the folder and the one written before it.
const LINKS: &str = "links";
const LEGACY_LOCK: &str = "lock";
/// Empty, and there while the folder is being deleted: what is left without a session is no work then.
const DISCARDED: &str = "discarded";
/// The [`Unanswered`] plugin a recovery copy was written for, beside the newest checkpoint.
const UNANSWERED: &str = "unanswered-plugin.json";
/// In the root: the ids of plugins that never came back from giving their settings (see [`unanswering`]).
const UNANSWERING: &str = "plugins-that-never-answer.json";
/// The plan of a recording still running when the folder was written.
const RECORDING: &str = "recording.json";
/// The key in [`RECORDING`] that marks a plan a Stop the user asked for kept.
const STOPPED_PLAN: &str = "stopped";
/// The folders that recording's session has recorded into since it started: saving the session
/// somewhere else meanwhile leaves the running takes where they were begun.
const TAKE_FOLDERS: &str = "take-folders.json";
/// A new token each time the work in the folder is recovered: a SoundCraft that found the folder
/// before stops offering it. The folder itself can stay, to be offered at a later start.
const RECOVERED: &str = "recovered";
/// [`RECOVERED`] while it is written.
const RECOVERED_TMP: &str = "recovered.tmp";

/// Keep the recording's own folders under the checkpoint checksum. The flat
/// list changes on the next recording, even if an earlier plan still needs it.
/// Flattening keeps the plan readable by versions that know only Recording.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedRecording {
    #[serde(flatten)]
    plan: Recording,
    #[serde(skip_serializing_if = "Option::is_none")]
    take_folders: Option<Vec<PathBuf>>,
}

/// The text of the plan in [`RECORDING`]: `r`, marked with [`STOPPED_PLAN`] when a Stop the user
/// asked for kept it.
fn plan_text(r: &SavedRecording, stopped: bool) -> serde_json::Result<String> {
    if !stopped {
        return serde_json::to_string(r);
    }
    let mut plan = serde_json::to_value(r)?;
    if let Some(fields) = plan.as_object_mut() {
        fields.insert(STOPPED_PLAN.into(), true.into());
    }
    Ok(plan.to_string())
}

/// Whether the text of a plan in [`RECORDING`] is marked as one a Stop the user asked for kept.
fn plan_stopped(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).ok().and_then(|plan| plan.get(STOPPED_PLAN)?.as_bool()).unwrap_or(false)
}

/// While changes keep coming, the newest is written at most this often.
const INTERVAL: Duration = Duration::from_secs(1);
const STOPPED: &str = "the autosave thread stopped";
/// How long a plugin may take to give its settings before the session is copied for recovery.
const ANSWER_TIME: Duration = Duration::from_secs(10);
/// How long after a failed write it is tried again, with nothing new to write. Twice as long after each further failure,
/// up to [`RETRY_LIMIT`]: a try may copy a lot of audio.
const RETRY: Duration = Duration::from_secs(5);
const RETRY_LIMIT: Duration = Duration::from_secs(120);

/// Writes autosaves on a thread of its own, so the UI never waits on the disk.
pub struct Autosaver {
    published: Arc<Mutex<Published>>,
    jobs: Option<Sender<Job>>,
    thread: Option<std::thread::JoinHandle<()>>,
    failure: Arc<Mutex<Option<String>>>,
    worked: Arc<AtomicBool>,
    /// How many writes were handed over, and the count the newest one on disk had.
    handed: AtomicU64,
    saved: Arc<AtomicU64>,
}

/// A plugin that didn't give its settings when a recovery copy was written.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Unanswered {
    /// Its name.
    pub plugin: String,
    /// The name of its track.
    pub track: String,
    /// Other plugins hadn't given theirs by then either: changes made in their windows may be missing as well.
    #[serde(default)]
    pub others: bool,
}

/// The slot of a plugin: its track and insert slot (`soundcraft_mix::INSTRUMENT_SLOT` for the instrument).
type Slot = (TrackId, usize);

/// What is known of the plugins' settings that the session doesn't hold yet, when a read of others starts.
/// Each comes with whether its plugin still sounds the same (nobody changed it: it only wrote its settings
/// differently), so that a freeze it is heard in stays right.
#[derive(Debug, Default)]
pub struct KnownSettings {
    /// Whole states read before.
    pub states: Vec<((TrackId, usize), Vec<u8>, bool)>,
    /// Values of single parameters.
    pub params: Vec<((TrackId, usize), String, f32, bool)>,
}

/// The plugins' settings being read on the main thread, which a plugin can hold up for good: then the [`Autosaver`]
/// writes what is known so far as a recovery copy. The one who reads says before each plugin that it asks it, and after
/// it what came.
pub struct SettingsRead(Arc<Mutex<Reading>>);

#[derive(Default)]
struct Reading {
    /// The session to copy, until the read is over.
    session: Option<Arc<Session>>,
    origin: Option<String>,
    /// With it, whether a Stop the user asked for kept it ([`Autosaver::write_plan`]).
    recording: Option<(Recording, bool)>,
    known: KnownSettings,
    /// The plugin being asked, and since when.
    asking: Option<(Asked, Instant)>,
    /// What came so far, and whether the plugin still sounds the same.
    read: Vec<(Slot, Vec<u8>, bool)>,
    /// The ids of the plugins a recovery copy was made for.
    late: Vec<String>,
}

#[derive(Clone)]
struct Asked {
    slot: Slot,
    id: String,
    name: String,
}

impl SettingsRead {
    /// The plugin `id`, called `name`, in `slot` is asked for its settings now.
    pub fn asking(&self, slot: (TrackId, usize), id: &str, name: &str) {
        self.lock().asking = Some((Asked { slot, id: id.to_owned(), name: name.to_owned() }, Instant::now()));
    }

    /// The plugin asked last came back, with its settings unless it has none to give, and whether it still sounds the
    /// same with them (see [`KnownSettings`]).
    pub fn answered(&self, settings: Option<(Vec<u8>, bool)>) {
        let mut r = self.lock();
        if let (Some((asked, _)), Some((settings, same_sound))) = (r.asking.take(), settings) {
            r.read.push((asked.slot, settings, same_sound));
        }
    }

    /// Every plugin came back: what they gave, and the ids of those so late that a recovery copy was made meanwhile. No
    /// copy is made from here on, and the session isn't held any longer.
    pub fn finish(self) -> (Vec<(TrackId, usize, Vec<u8>)>, Vec<String>) {
        let done = std::mem::take(&mut *self.lock());
        (done.read.into_iter().map(|((track, slot), settings, _)| (track, slot, settings)).collect(), done.late)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Reading> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for SettingsRead {
    /// A read that ended early (a panic) isn't watched any longer, or its older session would be written later.
    fn drop(&mut self) {
        *self.lock() = Reading::default();
    }
}

impl Reading {
    /// The session with the settings known so far. The others keep the last ones it holds. A frozen track whose
    /// render was made with other settings is unfrozen, as it would be when the session takes them.
    fn copy(&self) -> Option<Arc<Session>> {
        let session = self.session.as_ref()?;
        let mut s = Session::clone(session);
        // What the renders were made with: a plugin that still sounds the same counts as what it is now.
        let mut before = s.tracks.iter().any(|t| t.frozen).then(|| Session::clone(session));
        let insert = |s: &mut Session, (track, slot): Slot, set: &dyn Fn(&mut soundcraft_model::Insert)| {
            if let Some(i) = crate::cmd::insert_mut(s, track, (slot != soundcraft_mix::INSTRUMENT_SLOT).then_some(slot)) {
                set(i);
            }
        };
        let mut store = |slot: Slot, same_sound: bool, set: &dyn Fn(&mut soundcraft_model::Insert)| {
            insert(&mut s, slot, set);
            if let Some(before) = before.as_mut().filter(|_| same_sound) {
                insert(before, slot, set);
            }
        };
        for (slot, param, value, same_sound) in &self.known.params {
            store(*slot, *same_sound, &|i| {
                i.params.insert(param.clone(), *value);
            });
        }
        for (slot, settings, same_sound) in self.known.states.iter().chain(&self.read) {
            if fits(settings) {
                store(*slot, *same_sound, &|i| i.set_state_bytes(settings));
            }
        }
        let mut s = Arc::new(s);
        if let Some(before) = before {
            for name in crate::freeze::settle(Some(&before), &mut s) {
                log::info!("the recovery copy has {name} unfrozen: a plugin it plays changed");
            }
        }
        Some(s)
    }

    /// Whether hosted plugins of `s` besides the one in `asked` gave no settings so far, or some too large for the copy.
    fn unread(&self, s: &Session, asked: Slot) -> bool {
        s.tracks.iter().any(|t| {
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(slot, i)| Some((slot, i.as_ref()?)));
            let instrument = t.instrument.as_ref().map(|i| (soundcraft_mix::INSTRUMENT_SLOT, i));
            inserts.chain(instrument).any(|(slot, i)| {
                let slot = (t.id, slot);
                soundcraft_mix::is_third_party(&i.plugin)
                    && slot != asked
                    && !self.known.states.iter().chain(&self.read).rfind(|(read, ..)| *read == slot).is_some_and(|(_, settings, _)| fits(settings))
            })
        })
    }
}

/// Whether a session can hold these settings of a plugin.
fn fits(settings: &[u8]) -> bool {
    settings.len() <= soundcraft_model::b64::MAX_DECODED_BYTES
}

/// What the writer has to write: the session, the file it was opened from, the recording running in it, and the plugin
/// this copy is made for, if any.
struct Snapshot {
    session: Arc<Session>,
    origin: Option<String>,
    recording: Option<(Recording, bool)>,
    unanswered: Option<Unanswered>,
}

enum Job {
    Write(Arc<Session>, Option<String>, Option<(Recording, bool)>),
    /// As `Write`, but after a failure it waits for the next try.
    WriteNext(Arc<Session>, Option<String>),
    MidiPass(Box<MidiRecording>),
    Midi(Vec<MidiTakeEvent>, Vec<i64>, Samples),
    MidiState(u64, Option<soundcraft_time::Range>),
    MidiTracks(MidiTakeTracks),
    /// [`Autosaver::midi_sysex`].
    MidiSysex(Vec<Vec<u8>>),
    MidiPlaced,
    /// Plugins are being asked for their settings.
    Watch(Arc<Mutex<Reading>>),
    /// This plugin gives its settings after all, or is to be asked again.
    Answers(String),
    /// Done with the session's folder: keep it for the next launch, or delete it.
    Close(bool),
    Flush(Sender<std::result::Result<(), String>>),
}

impl Autosaver {
    /// A writer for autosave folders under `root`.
    pub fn new(root: PathBuf) -> Autosaver {
        Autosaver::with_answer_time(root, ANSWER_TIME)
    }

    /// As [`Autosaver::new`], giving a plugin `answer_time` to give its settings (see [`Autosaver::watch`]).
    pub fn with_answer_time(root: PathBuf, answer_time: Duration) -> Autosaver {
        Autosaver::start(root, answer_time, RETRY)
    }

    pub(crate) fn start(root: PathBuf, answer_time: Duration, retry_time: Duration) -> Autosaver {
        let (tx, rx) = channel();
        let failure = Arc::new(Mutex::new(None));
        let worked = Arc::new(AtomicBool::new(false));
        let saved = Arc::new(AtomicU64::new(0));
        let published = Arc::default();
        let writer = Writer {
            published: Arc::clone(&published),
            root,
            failure: Arc::clone(&failure),
            worked: Arc::clone(&worked),
            received: 0,
            saved: Arc::clone(&saved),
            folder: None,
            previous: Vec::new(),
            pending: None,
            again: false,
            take_folders: Vec::new(),
            midi: Vec::new(),
            midi_passes: 0,
            midi_held: 0,
            midi_stale: Vec::new(),
            last: None,
            written: Ok(()),
            retry_time,
            retry: None,
            answer_time,
            reading: None,
            owed_note: None,
        };
        let thread = std::thread::Builder::new().name("soundcraft-autosave".into()).spawn(move || writer.run(&rx));
        if let Err(e) = &thread {
            report(&failure, format!("{STOPPED}: {e}"));
        }
        Autosaver { jobs: Some(tx), thread: thread.ok(), failure, worked, handed: AtomicU64::new(0), saved, published }
    }

    /// The folder of a successful replacement autosave. The handle expires
    /// when the writer closes that session.
    pub fn replacement(&self) -> Replacement {
        let state = self.published.lock().unwrap_or_else(PoisonError::into_inner);
        let published = if self.newest_saved() && state.folder.upgrade().is_some() { Arc::downgrade(&self.published) } else { Weak::new() };
        Replacement { published, epoch: state.epoch }
    }

    /// Autosave `session`, opened from the session file `origin`, soon, with the plan of the
    /// recording running in it.
    pub fn write(&self, session: Arc<Session>, origin: Option<String>, recording: Option<Recording>) {
        self.write_plan(session, origin, recording, false);
    }

    /// [`Self::write`], saying whether `recording` is a plan a Stop the user asked for kept (a take
    /// Stop couldn't read): recovery then places it by the Stop's rule, not as a take cut off.
    pub fn write_plan(&self, session: Arc<Session>, origin: Option<String>, recording: Option<Recording>, stopped: bool) {
        self.handed.fetch_add(1, Ordering::Relaxed);
        self.send(Job::Write(session, origin, recording.map(|r| (r, stopped))));
    }

    /// [`Self::write`], but after a write that failed it doesn't try again at once: the next try, which comes by itself,
    /// writes `session`.
    pub(crate) fn write_next(&self, session: Arc<Session>, origin: Option<String>) {
        self.handed.fetch_add(1, Ordering::Relaxed);
        self.send(Job::WriteNext(session, origin));
    }

    /// A pass that records MIDI started. Until it stops its notes are in no clip, so they are kept
    /// beside the autosave, for a recovery to place.
    pub fn begin_midi(&self, plan: MidiRecording) {
        self.send(Job::MidiPass(Box::new(plan)));
    }

    /// What Stop would go by besides the events of that pass: how many of them `lost` the way here so far, and
    /// the loop it goes round now. The next [`Self::midi_played`] writes it down.
    pub fn midi_state(&self, lost: u64, looped: Option<soundcraft_time::Range>) {
        self.send(Job::MidiState(lost, looped));
    }

    /// Tracks went in or out of record in that pass, or its input changed: those that record it as of now. The next
    /// [`Self::midi_played`] writes it down.
    pub fn midi_tracks(&self, tracks: MidiTakeTracks) {
        self.send(Job::MidiTracks(tracks));
    }

    /// The SysEx messages of that pass since the last call, each from its `F0` to its `F7`: a [`MidiTakeEvent::SYSEX`] among
    /// the events names one by its place among all of them. The next [`Self::midi_played`] writes them down.
    pub fn midi_sysex(&self, messages: Vec<Vec<u8>>) {
        self.send(Job::MidiSysex(messages));
    }

    /// What was played in that pass since the last call, when each of it `arrived`
    /// ([`MidiTakePoint::time`](crate::io::MidiTakePoint::time)), and where the playhead is.
    pub fn midi_played(&self, events: Vec<MidiTakeEvent>, arrived: Vec<i64>, playhead: Samples) {
        self.send(Job::Midi(events, arrived, playhead));
    }

    /// That pass stopped and its clips are in the session: the next [`Self::write`] holds them.
    pub fn midi_placed(&self) {
        self.send(Job::MidiPlaced);
    }

    /// The plugins of `session` are asked for their settings from now on. When one takes too long, the session is written
    /// to its autosave folder as [`Autosaver::write`] would, with the settings read so far and the `known` ones it
    /// doesn't hold yet; [`Leftover::unanswered`] names the plugin.
    pub fn watch(&self, session: Arc<Session>, origin: Option<String>, recording: Option<(Recording, bool)>, known: KnownSettings) -> SettingsRead {
        let reading = Arc::new(Mutex::new(Reading { session: Some(session), origin, recording, known, ..Default::default() }));
        self.send(Job::Watch(Arc::clone(&reading)));
        SettingsRead(reading)
    }

    /// Takes the plugin `id` off the list of [`unanswering`] ones: it came back late, or is to be asked again.
    pub fn answers(&self, id: &str) {
        self.send(Job::Answers(id.to_owned()));
    }

    /// Done with the open session's folder: keep it for the next launch, or delete it.
    pub fn close(&self, keep: bool) {
        self.send(Job::Close(keep));
    }

    /// Wait until everything handed over so far is done. A failure returned here isn't reported
    /// again by `failure`.
    pub fn flush(&self) -> Result<()> {
        self.wait_for_flush(None)
    }

    /// Like [`Self::flush`], but gives up after `limit` when the writer hasn't answered, a disk
    /// that stalls instead of failing: the write goes on in the background, and its failure, if
    /// any, is reported by `failure` as for any write nobody waited for.
    pub fn flush_within(&self, limit: Duration) -> Result<()> {
        self.wait_for_flush(Some(limit))
    }

    fn wait_for_flush(&self, limit: Option<Duration>) -> Result<()> {
        let (tx, rx) = channel();
        self.send(Job::Flush(tx));
        let done = match answer_within(&rx, limit) {
            Ok(done) => done,
            Err(timed_out) => return Err(EngineError::Io(timed_out)),
        };
        if done.is_err() {
            self.failure();
        }
        done.map_err(EngineError::Io)
    }

    /// The newest failure since the last call, unless a later write made it good.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Whether an autosave was written without a failure since the last call.
    pub fn worked(&self) -> bool {
        self.worked.swap(false, Ordering::Acquire)
    }

    /// Whether the newest write handed over is the one on disk: [`Self::worked`] can be about an older one while the
    /// newest still waits, or is being written.
    pub fn newest_saved(&self) -> bool {
        self.saved.load(Ordering::Relaxed) == self.handed.load(Ordering::Relaxed)
    }

    fn send(&self, job: Job) {
        if self.jobs.as_ref().is_none_or(|tx| tx.send(job).is_err()) {
            report(&self.failure, STOPPED.into());
        }
    }
}

/// The writer's answer to a flush, waiting at most `limit` for it (for ever without one). A
/// writer that is gone answers with a failure; one that is too slow gives the text for the status
/// as the `Err`.
fn answer_within(
    rx: &Receiver<std::result::Result<(), String>>,
    limit: Option<Duration>,
) -> std::result::Result<std::result::Result<(), String>, String> {
    let Some(limit) = limit else { return Ok(rx.recv().unwrap_or_else(|_| Err(STOPPED.into()))) };
    match rx.recv_timeout(limit) {
        Ok(done) => Ok(done),
        Err(RecvTimeoutError::Timeout) => Err(format!("the autosave didn't finish within {} s", limit.as_secs().max(1))),
        Err(RecvTimeoutError::Disconnected) => Ok(Err(STOPPED.into())),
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
    published: Arc<Mutex<Published>>,
    root: PathBuf,
    failure: Arc<Mutex<Option<String>>>,
    /// Set by every write without a failure (`Autosaver::worked`).
    worked: Arc<AtomicBool>,
    /// How many writes came in, and what that was at the last one without a failure (`Autosaver::newest_saved`).
    received: u64,
    saved: Arc<AtomicU64>,
    /// The open session's folder.
    folder: Option<Autosave>,
    /// A missing directory may return after a successor has been created.
    previous: Vec<Autosave>,
    /// The newest session not written yet.
    pending: Option<Snapshot>,
    /// `pending` was tried already and no folder could be made for it.
    again: bool,
    /// Where the takes of the recording still running can be (see [`TAKE_FOLDERS`]).
    take_folders: Vec<PathBuf>,
    /// The MIDI of the running record pass, after that of stopped ones whose clips are in no written
    /// session yet.
    midi: Vec<MidiLog>,
    /// How many passes there were: each is known by its number.
    midi_passes: u64,
    /// The newest pass whose clips the session handed over last holds, with those of all before it.
    midi_held: u64,
    /// Passes the written session holds, whose files couldn't be removed yet.
    midi_stale: Vec<u64>,
    last: Option<Instant>,
    /// How the newest write into the open folder went, for `Flush`.
    written: std::result::Result<(), String>,
    /// How long after a failed write it is tried again the first time.
    retry_time: Duration,
    /// When the newest write failed, and how long after that it is tried again.
    retry: Option<(Instant, Duration)>,
    answer_time: Duration,
    /// The settings being read, the plugin the last recovery copy was made for, and the newest pass whose clips the
    /// session read holds.
    reading: Option<(Arc<Mutex<Reading>>, Option<Slot>, u64)>,
    /// What [`UNANSWERED`] should hold beside the newest copy in the open folder, while it couldn't be brought to that,
    /// and when that was tried last. It goes only once that is done, or with the folder.
    owed_note: Option<(Note, Instant)>,
}

impl Writer {
    fn run(mut self, jobs: &Receiver<Job>) {
        loop {
            let session = match (&self.pending, self.last) {
                (None, _) => Duration::MAX,
                // A failed autosave retains at most the latest edit. A new edit, a flush or shutdown
                // tries it at once; without one it is tried less and less often (except while a
                // recording pass runs, whose plan cannot wait).
                (Some(_), _) if self.written.is_err() && !self.again => self.retry_in(),
                (Some(_), last) => last.map_or(Duration::ZERO, |t| INTERVAL.saturating_sub(t.elapsed())),
            };
            let wait = session.min(self.midi_retry()).min(self.copy_unanswered()).min(self.write_owed_note());
            match jobs.recv_timeout(wait) {
                Ok(Job::Write(session, origin, recording)) => self.queue_write(session, origin, recording),
                Ok(Job::MidiPass(plan)) => {
                    // The clips of the pass before may still wait to be written. If that fails its
                    // file stays, beside the one of this pass: it is all a crash would leave of them.
                    if !self.midi.is_empty() {
                        self.write_pending();
                    }
                    self.midi_passes = self.midi_passes.saturating_add(1);
                    self.midi.push(MidiLog::new(self.midi_passes, *plan));
                }
                Ok(Job::MidiState(lost, looped)) => {
                    if let Some(m) = self.midi.last_mut().filter(|m| !m.placed) {
                        m.set_state(lost, looped);
                    }
                }
                Ok(Job::MidiTracks(tracks)) => {
                    if let Some(m) = self.midi.last_mut().filter(|m| !m.placed) {
                        m.set_tracks(tracks);
                    }
                }
                Ok(Job::MidiSysex(messages)) => {
                    if let Some(m) = self.midi.last_mut().filter(|m| !m.placed) {
                        m.sysex.extend(messages);
                    }
                }
                Ok(Job::Midi(events, arrived, playhead)) => {
                    if let Some(m) = self.midi.last_mut().filter(|m| !m.placed) {
                        m.add(&events, &arrived, playhead);
                    }
                    self.write_midi();
                }
                Ok(Job::MidiPlaced) => {
                    self.midi.iter_mut().filter(|m| !m.placed).for_each(MidiLog::place);
                    self.write_midi();
                }
                Ok(Job::WriteNext(session, origin)) => {
                    self.received += 1;
                    self.pending = Some(Snapshot { session, origin, recording: None, unanswered: None });
                    self.hold_placed_midi(u64::MAX);
                }
                Ok(Job::Watch(reading)) => {
                    let placed = self.midi.iter().filter(|m| m.placed).map(|m| m.number).max().unwrap_or(0);
                    self.reading = Some((reading, None, placed));
                }
                Ok(Job::Answers(id)) => self.list_unanswering(&id, false),
                Ok(Job::Flush(reply)) => {
                    self.retry = None;
                    self.write_pending();
                    let midi = self.midi.iter().find_map(|m| m.failed.clone()).map_or(Ok(()), Err);
                    let _ = reply.send(self.written.clone().and(midi));
                }
                Ok(Job::Close(keep)) => self.close_folder(keep),
                Err(RecvTimeoutError::Timeout) => {
                    let due = match &self.written {
                        Err(_) if !self.again => self.retry_in().is_zero(),
                        _ => self.last.is_none_or(|t| t.elapsed() >= INTERVAL),
                    };
                    if due {
                        self.write_pending();
                    }
                    if self.midi_retry().is_zero() {
                        self.write_midi();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.write_pending();
                    self.settle_owed_note();
                    return;
                }
            }
        }
    }

    /// How long until a write that failed is tried again by itself.
    fn retry_in(&self) -> Duration {
        self.retry.map_or(Duration::ZERO, |(failed, wait)| wait.saturating_sub(failed.elapsed()))
    }

    /// When MIDI that couldn't be written is tried again, though nothing else may come after Stop.
    fn midi_retry(&self) -> Duration {
        self.folder.as_ref().and_then(|_| self.midi.iter().filter_map(MidiLog::retry_in).min()).unwrap_or(Duration::MAX)
    }

    fn queue_write(&mut self, session: Arc<Session>, origin: Option<String>, recording: Option<(Recording, bool)>) {
        self.received += 1;
        // Noted for every change handed over, as only the newest of them is written.
        if recording.is_some() {
            self.note_take_folder(&session.name, origin.as_deref());
        }
        self.pending = Some(Snapshot { session, origin, recording, unanswered: None });
        self.written = Ok(());
        self.again = false;
        self.retry = None;
        self.hold_placed_midi(u64::MAX);
    }

    /// The session to write holds the clips of the stopped passes up to `newest`.
    fn hold_placed_midi(&mut self, newest: u64) {
        for m in self.midi.iter_mut().filter(|m| m.placed && m.number <= newest) {
            m.ended = true;
            self.midi_held = self.midi_held.max(m.number);
        }
    }

    fn close_folder(&mut self, keep: bool) {
        if keep {
            self.write_pending();
            self.settle_owed_note();
        }
        self.owed_note = None;
        // A handle to this session must never follow the next one.
        {
            let mut state = self.published.lock().unwrap_or_else(PoisonError::into_inner);
            state.epoch = state.epoch.wrapping_add(1);
            state.folder = Weak::new();
            state.markers.clear();
        }
        self.pending = None;
        self.take_folders.clear();
        for old in self.previous.drain(..) {
            if !keep {
                old.discard();
            }
        }
        // Never retry into the next session, but let Flush report a failed final write.
        if !keep {
            self.written = Ok(());
        }
        self.midi_stale.clear();
        self.midi.retain(|m| !m.placed);
        self.midi.iter_mut().for_each(MidiLog::left_folder);
        if let Some(a) = self.folder.take()
            && !keep
        {
            a.discard();
        }
    }

    /// Puts the plugin `id` on the list of [`unanswering`] ones, or takes it off.
    fn list_unanswering(&self, id: &str, add: bool) {
        let mut ids = unanswering(&self.root);
        if !(if add { ids.insert(id.to_owned()) } else { ids.remove(id) }) {
            return;
        }
        let file = self.root.join(UNANSWERING);
        let done = if ids.is_empty() {
            std::fs::remove_file(&file).map_err(|err| err.to_string())
        } else {
            create_folder(&self.root)
                .map_err(|err| err.to_string())
                .and_then(|()| serde_json::to_vec(&ids).map_err(|err| err.to_string()))
                .and_then(|ids| write_atomically(&file, &ids).map_err(|err| err.to_string()))
        };
        if let Err(err) = done {
            log::warn!("{}: {err}", file.display());
        }
    }

    fn note_take_folder(&mut self, name: &str, origin: Option<&str>) {
        let folder = take_folder(&self.root, name, origin);
        if !self.take_folders.contains(&folder) {
            self.take_folders.push(folder);
        }
    }

    /// Writes a recovery copy when a plugin asked for its settings has taken too long, once for each such plugin.
    /// Returns when to look again.
    fn copy_unanswered(&mut self) -> Duration {
        let Some((reading, copied_for, midi)) = &mut self.reading else { return Duration::MAX };
        let mut r = reading.lock().unwrap_or_else(PoisonError::into_inner);
        if r.session.is_none() {
            drop(r);
            self.reading = None;
            return Duration::MAX;
        }
        let Some((asked, since)) = &r.asking else { return self.answer_time };
        let left = self.answer_time.saturating_sub(since.elapsed());
        if *copied_for == Some(asked.slot) || !left.is_zero() {
            return if left.is_zero() { self.answer_time } else { left };
        }
        let Asked { slot, id, name: plugin } = asked.clone();
        *copied_for = Some(slot);
        let midi = *midi;
        let Some(session) = r.copy() else { return self.answer_time };
        let others = r.unread(&session, slot);
        let (origin, recording) = (r.origin.clone(), r.recording.clone());
        // From here on the main thread sees that there is a copy to replace, once it goes on.
        if !r.late.contains(&id) {
            r.late.push(id.clone());
        }
        drop(r);
        self.list_unanswering(&id, true);
        let track = session.track(slot.0).map(|t| t.name.clone()).unwrap_or_default();
        log::warn!("the plugin {plugin} on {track} hasn't given its settings: writing a recovery copy of “{}”", session.name);
        if recording.is_some() {
            self.note_take_folder(&session.name, origin.as_deref());
        }
        self.hold_placed_midi(midi);
        self.pending = Some(Snapshot { session, origin, recording, unanswered: Some(Unanswered { plugin, track, others }) });
        self.retry = None;
        self.write_pending();
        if self.written.is_err()
            && let Some((_, copied_for, _)) = &mut self.reading
        {
            // Tried again after the same time: the plugin may never answer, and the disk may be back by then.
            *copied_for = None;
        }
        self.answer_time
    }

    /// Tries an owed note again each time a plugin would have been waited for, also once every plugin has answered: the
    /// copy it belongs to is what recovery offers until another one is written. Returns when to look again.
    fn write_owed_note(&mut self) -> Duration {
        let left = |tried: &Instant| self.answer_time.saturating_sub(tried.elapsed());
        match self.owed_note.as_ref().map(|(_, tried)| left(tried)) {
            None => return Duration::MAX,
            Some(left) if !left.is_zero() => return left,
            Some(_) => self.settle_owed_note(),
        }
        if self.owed_note.is_some() { self.answer_time } else { Duration::MAX }
    }

    fn settle_owed_note(&mut self) {
        let (Some((note, tried)), Some(a)) = (&mut self.owed_note, &mut self.folder) else { return };
        *tried = Instant::now();
        match a.ensure_locked().and_then(|held| if held { put_note(&a.dir, note) } else { Ok(false) }) {
            Ok(true) => self.owed_note = None,
            // (the folder isn't there now, and may come back)
            Ok(false) => {}
            Err(err) => log::warn!("{err}"),
        }
    }

    fn write_pending(&mut self) {
        let Some(Snapshot { session, origin, recording, unanswered }) = self.pending.take() else { return };
        self.last = Some(Instant::now());
        self.again = false;
        let mut folders_noted = true;
        // This write goes over the last one: how that went no longer matters, unless it is tried again and nobody has
        // heard of it yet.
        let untold = self.failure.lock().unwrap_or_else(PoisonError::into_inner).take().is_some();
        let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            // Keep the previous folder and its lock if the drive is temporarily unavailable.
            if !self.folder.as_mut().map(Autosave::ensure_locked).transpose()?.unwrap_or(false) {
                let next = Autosave::create(&self.root, &session.name)?;
                if let Some(mut old) = self.folder.replace(next) {
                    // Retain ownership only, never cached audio references from an old generation.
                    old.copies.clear();
                    old.stamps.clear();
                    self.previous.push(old);
                    // (that note is about the copy in the old folder)
                    self.owed_note = None;
                }
            }
            let Some(a) = &mut self.folder else { return Ok(()) };
            // A replacement may move to a successor when a drive disappears.
            // Transfer its unconfirmed directory entries before any version
            // becomes visible there, including on a failed write's retry.
            let markers = {
                let mut state = self.published.lock().unwrap_or_else(PoisonError::into_inner);
                if state.folder.ptr_eq(&Arc::downgrade(&a.active)) {
                    None
                } else {
                    state.folder = Weak::new();
                    Some(state.markers.clone())
                }
            };
            if let Some(markers) = markers.filter(|m| !m.is_empty()) {
                for name in markers {
                    let path = a.dir.join(&name);
                    match write_synced(&path, &[]) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && empty_marker(&a.dir, &name) => {}
                        Err(e) => return Err(io_error(&path, e)),
                    }
                }
                history::sync(&a.dir)?;
            }
            // Before the plan, so a crash in between never leaves a plan without its folders.
            let recording = if let Some((plan, stopped)) = &recording {
                // (JSON holds no name that isn't UTF-8: a folder left out costs its takes, not the autosave)
                let folders: Vec<PathBuf> = self.take_folders.iter().filter(|d| d.to_str().is_some()).cloned().collect();
                let text = serde_json::to_string(&folders).map_err(|err| EngineError::Io(err.to_string()))?;
                if let Err(err) = write_atomically(&a.dir.join(TAKE_FOLDERS), text.as_bytes()) {
                    // With a take that only the new list would lead recovery to, the last
                    // autosave stays as it is: it can still place that take. Otherwise the
                    // failure is only reported, as the plan must not wait on a list it doesn't
                    // use (a take in a Media Folder is found without one).
                    let found = named_take_folders(&a.dir, &session.name, origin.as_deref(), None);
                    if plan.takes.iter().any(|t| !take_file(&t.path).1 && !t.path.parent().is_some_and(|d| found.iter().any(|f| f == d))) {
                        return Err(err);
                    }
                    report(&self.failure, err.to_string());
                    folders_noted = false;
                }
                Some((SavedRecording { plan: plan.clone(), take_folders: Some(folders) }, *stopped))
            } else {
                None
            };
            a.midi = self.midi_held;
            // The name of the plugin is there before the copy it belongs to, and goes after that is replaced. A copy
            // that can't be written leaves the last one, with its own.
            let last = self.owed_note.as_ref().map_or_else(|| std::fs::read(a.dir.join(UNANSWERED)).ok(), |(note, _)| note.clone());
            let new = unanswered.as_ref().map(serde_json::to_vec).transpose().map_err(|err| EngineError::Io(err.to_string()))?;
            if let Some(u) = &unanswered
                && let Err(err) = note_beside_last(u, new.as_ref(), last.as_ref()).and_then(|note| put_note(&a.dir, &note))
            {
                log::warn!("{err}");
            }
            let wrote = a.write(&session, origin.as_deref(), recording.as_ref().map(|(r, stopped)| (r, *stopped)));
            // Recovery takes the newest checkpoint, also when something failed after it was published.
            let note = if a.published { new } else { last };
            // (a failed write that named no plugin left the note alone, and what is owed)
            if a.published || unanswered.is_some() {
                self.owed_note = put_note(&a.dir, &note).err().map(|err| {
                    log::warn!("{err}");
                    (note, Instant::now())
                });
            }
            wrote?;
            // Retire reachable predecessors only once a new snapshot is committed.
            #[cfg(any(unix, windows))]
            self.previous.retain_mut(|old| {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt as _;
                    if old.directory.as_file().metadata().is_ok_and(|m| m.nlink() == 0) {
                        return false;
                    }
                }
                !old.discard_owned()
            });
            // Only now, and only when no plan is left on disk: until then it still needs them.
            if recording.is_none() && !a.recording {
                self.take_folders.clear();
            }
            Ok(())
        }));
        self.written = match written {
            Ok(written) => written.map_err(|e| e.to_string()),
            Err(_) => Err("internal error (see the log)".into()),
        };
        let again = self.retry.is_some();
        self.retry = self.written.is_err().then(|| {
            let wait = self.retry.map_or(self.retry_time, |(_, wait)| wait.saturating_mul(2).min(RETRY_LIMIT));
            (Instant::now(), wait)
        });
        match &self.written {
            Ok(()) => {
                if folders_noted {
                    if let Some(folder) = &self.folder {
                        self.published.lock().unwrap_or_else(PoisonError::into_inner).folder = Arc::downgrade(&folder.active);
                    }
                    self.saved.store(self.received, Ordering::Relaxed);
                    self.worked.store(true, Ordering::Release);
                }
                if let Some(a) = &self.folder {
                    self.midi_stale.extend(self.midi.iter().filter(|m| m.ended).map(|m| m.number));
                    self.midi.retain(|m| !m.ended);
                    // A file that can't be removed now is tried again after the next write. Until then
                    // recovery passes over it, as the snapshot says it holds that pass.
                    self.midi_stale.retain(|&number| match midi_log::remove(&a.dir, number) {
                        Err(err) => {
                            log::warn!("{err}");
                            true
                        }
                        Ok(()) => false,
                    });
                }
            }
            Err(e) => {
                // Without a folder nothing is kept, and what is being recorded can't be recovered without the
                // session it goes into. No other change may come before Stop, so this one is tried until both are there.
                let pass = recording.is_some() || !self.midi.is_empty();
                self.pending = Some(Snapshot { session, origin, recording, unanswered });
                self.again = pass;
                // (one that failed again by itself is no news)
                if untold || !again {
                    report(&self.failure, e.clone());
                }
            }
        }
        self.write_midi();
    }

    /// Bring the MIDI that is in no written session up to date in the open folder; without a folder
    /// yet it waits for the first autosave to make one.
    fn write_midi(&mut self) {
        let Some(a) = &self.folder else { return };
        for m in &mut self.midi {
            let before = m.failed.clone();
            if let Err(e) = m.write(&a.dir) {
                // It is tried again every second: the same failure is said once.
                let e = e.to_string();
                if before.as_ref() != Some(&e) {
                    report(&self.failure, e);
                }
            }
        }
    }
}

/// What [`UNANSWERED`] holds; `None` without the file.
type Note = Option<Vec<u8>>;

/// The note while the last copy, with the note `last`, is still the newest: `new`, about `next`, which also says that
/// others may be missing when the last copy's own note, that this one goes over, was another.
fn note_beside_last(next: &Unanswered, new: Option<&Vec<u8>>, last: Option<&Vec<u8>>) -> Result<Note> {
    if last.is_none() || last == new {
        return Ok(new.cloned());
    }
    serde_json::to_vec(&Unanswered { others: true, ..next.clone() }).map(Some).map_err(|err| EngineError::Io(err.to_string()))
}

/// Brings [`UNANSWERED`] in the autosave folder `dir` to `note`. True once it is there.
fn put_note(dir: &Path, note: &Note) -> Result<bool> {
    let path = dir.join(UNANSWERED);
    match note {
        Some(text) if std::fs::read(&path).is_ok_and(|there| there == *text) => {}
        Some(text) => write_atomically(&path, text)?,
        None => match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(io_error(&path, err)),
            _ => {}
        },
    }
    Ok(true)
}

fn report(failure: &Mutex<Option<String>>, e: String) {
    log::warn!("autosave failed: {e}");
    *failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
}

// A confined save can be allowed to write inside a numbered checkpoint
// without being allowed to inspect the lock in its parent. Keep the resolved
// working folders available in memory for exactly the lifetime of each writer.
static ACTIVE_FOLDERS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

struct ActiveFolder(PathBuf, #[cfg(any(unix, windows))] same_file::Handle);

#[derive(Default)]
struct Published {
    epoch: u64,
    folder: Weak<ActiveFolder>,
    markers: std::collections::BTreeSet<String>,
}

/// Follows successful replacement autosaves within this session only.
pub struct Replacement {
    published: Weak<Mutex<Published>>,
    epoch: u64,
}

impl Replacement {
    fn active(&self) -> Option<Arc<ActiveFolder>> {
        let published = self.published.upgrade()?;
        let state = published.lock().unwrap_or_else(PoisonError::into_inner);
        let active = state.folder.upgrade()?;
        (self.epoch == state.epoch && active.current()).then_some(active)
    }

    fn remember(&self, name: &str, folder: &Path) -> Result<()> {
        let gone = || EngineError::Io("The replacement autosave is no longer open.".into());
        let published = self.published.upgrade().ok_or_else(gone)?;
        let mut state = published.lock().unwrap_or_else(PoisonError::into_inner);
        if state.epoch != self.epoch || !state.folder.upgrade().is_some_and(|active| active.0 == folder && active.current()) {
            return Err(gone());
        }
        state.markers.insert(name.to_owned());
        Ok(())
    }
}

impl ActiveFolder {
    fn register(dir: &Path) -> Result<Self> {
        let path = dir.canonicalize().map_err(|err| io_error(dir, err))?;
        #[cfg(any(unix, windows))]
        let handle = same_file::Handle::from_path(&path).map_err(|err| io_error(dir, err))?;
        *ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).entry(path.clone()).or_default() += 1;
        Ok(Self(
            path,
            #[cfg(any(unix, windows))]
            handle,
        ))
    }

    fn current(&self) -> bool {
        if !self.0.symlink_metadata().is_ok_and(|m| m.is_dir()) || !self.0.join(SESSION).symlink_metadata().is_ok_and(|m| m.is_file()) {
            return false;
        }
        #[cfg(any(unix, windows))]
        {
            same_file::Handle::from_path(&self.0).is_ok_and(|now| now == self.1)
        }
        #[cfg(not(any(unix, windows)))]
        {
            true
        }
    }
}

impl Drop for ActiveFolder {
    fn drop(&mut self) {
        let mut folders = ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(users) = folders.get_mut(&self.0) {
            *users -= 1;
            if *users == 0 {
                folders.remove(&self.0);
            }
        }
    }
}

pub(crate) fn inside_active_folder(resolved: &Path) -> bool {
    ACTIVE_FOLDERS.lock().unwrap_or_else(PoisonError::into_inner).keys().any(|folder| resolved.starts_with(folder))
}

fn create_new_folder(dir: &Path) -> std::io::Result<()> {
    // Not recursive, so a folder that already exists is reported and the next name tried.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// The session file the relative media paths of a snapshot are taken from (`None`: the snapshot
/// holds none) and the one it was saved to, with the length and hash of the snapshot it was written
/// for. The snapshot and the origin are replaced one after the other, and a crash between them
/// leaves one beside the other's generation: the folder keeps the anchor of the snapshot before the
/// newest too, and recovery takes the one that matches the snapshot it finds.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Anchor {
    len: u64,
    hash: u64,
    from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_mirror: Option<String>,
    /// The session file it was saved to, empty for none. Missing from anchors written before it
    /// was kept.
    #[serde(default)]
    saved_to: Option<String>,
    /// The newest MIDI pass whose clips that snapshot holds, with those of all before it: what is
    /// left of their files ([`midi_log`]) is not placed again.
    #[serde(default)]
    midi: u64,
}

/// The length and FNV-1a hash of bytes given in pieces: what tells one snapshot from another.
struct Stamp {
    len: u64,
    hash: u64,
}

impl Stamp {
    fn new() -> Self {
        Stamp { len: 0, hash: 0xcbf2_9ce4_8422_2325 }
    }

    fn add(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.hash = (self.hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        self.len = self.len.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    }

    /// The stamp of the session file `file`, read a block at a time up to the size limit; `None`
    /// when it can't be read.
    fn of_file(file: &Path) -> Option<Stamp> {
        use std::io::Read as _;
        let mut read = std::fs::File::open(file).ok()?.take(crate::io::session_limit());
        let (mut stamp, mut block) = (Stamp::new(), vec![0; 1 << 16]);
        loop {
            match read.read(&mut block) {
                Ok(0) => return Some(stamp),
                Ok(n) => stamp.add(block.get(..n)?),
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
    }

    fn anchor(self, from: Option<String>, saved_to: &str, midi: u64) -> Anchor {
        Anchor { len: self.len, hash: self.hash, from, previous_mirror: None, saved_to: Some(saved_to.to_owned()), midi }
    }
}

/// The session files of the snapshot in `dir`, as its [`Anchor`] names them: the one its relative
/// paths are taken from (none for a snapshot holding none, or one whose anchor is missing or
/// unreadable, so its paths are never taken from another snapshot's folder), and the one it was
/// saved to (`origin` where no anchor says). A folder written before anchors had a file of their
/// own names the session it came from. With them, the newest MIDI pass whose clips the snapshot
/// holds (0: none is known).
fn snapshot_links(dir: &Path, origin: Option<&str>) -> (Option<PathBuf>, Option<PathBuf>, u64) {
    let origin = origin.map(PathBuf::from);
    let anchors = match std::fs::read_to_string(dir.join(LINKS)) {
        Ok(anchors) => anchors,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (origin.clone(), origin, 0),
        Err(_) => return (None, origin, 0),
    };
    let anchor = Stamp::of_file(&dir.join(SESSION)).and_then(|stamp| {
        let anchors: Vec<Anchor> = serde_json::from_str(&anchors).ok()?;
        anchors.into_iter().find(|a| (a.len, a.hash) == (stamp.len, stamp.hash))
    });
    let Some(anchor) = anchor else { return (None, origin, 0) };
    // Automation roots, when in force, hold for these files as for the origin (see `unheld`).
    let readable = |file: &PathBuf| crate::file_access::check_read(file).is_ok();
    let saved_to = anchor.saved_to.map_or(origin, |to| Some(PathBuf::from(to)).filter(|to| !to.as_os_str().is_empty() && readable(to)));
    (anchor.from.map(PathBuf::from).filter(readable), saved_to, anchor.midi)
}

/// With no session file, a recovery's folder is all the next autosave has to follow a network share
/// from. When a full path in `s` opens from `saved_to` and not from `links` (Undo past a Save As to
/// a share), the folder of `saved_to` becomes the session's, and what is relative to `links` is made
/// full. Nothing changes unless every linked file and movie that opens from `links` would still open:
/// the song's own audio, on the share of `links`, is copied by the next autosave when its full path
/// no longer opens, so it doesn't stop the change. Unless it was missing: there is nothing to copy, and
/// it could never be found again once its drive is back.
fn follow_from_saved_to(s: &mut Session, links: &Path, saved_to: &Path) {
    let Some(folder) = saved_to.parent() else { return };
    let (mut full, mut needed) = (Vec::new(), false);
    let sources = s.sources.iter().map(|src| (&src.path, !crate::io::linked(src) && s.pool.get(src.id).is_some()));
    for (path, copied) in sources.chain(s.videos.iter().map(|v| (&v.path, false))) {
        let here = crate::io::stored_path(path, links);
        let whole = match &here {
            _ if Path::new(path).is_absolute() => path.clone(),
            Ok(found) => match found.to_str() {
                Some(found) => found.to_owned(),
                None => return,
            },
            // Left relative, it would name a file in the other folder.
            Err(_) => return,
        };
        let there = crate::io::stored_path(&whole, saved_to).is_ok();
        if here.is_ok() && !there && !copied {
            return;
        }
        needed |= here.is_err() && there;
        full.push(whole);
    }
    if needed {
        let paths = s.sources.iter_mut().map(|src| &mut src.path).chain(s.videos.iter_mut().map(|v| &mut v.path));
        paths.zip(full).for_each(|(path, whole)| *path = whole);
        s.folder = Some(folder.to_path_buf());
    }
}

/// The path to store for an audio file that stays where it is: its full path `file` when that
/// opens (and is valid Unicode, so it names the file). A folder above the file can have a name that
/// a stored path may not (`AUX`); then the path from `base`, the session's folder, is kept when it
/// opens, as stored (`stored`) or worked out from `file`: it is how the song's own files are named.
/// `None` when there is none, and the audio has to be copied.
fn reference_path(stored: &str, file: &Path, base: Option<&Path>, opens: impl Fn(&str) -> bool) -> Option<String> {
    if let Some(full) = file.to_str().filter(|full| opens(full)) {
        return Some(full.to_owned());
    }
    let short =
        base.and_then(|b| file.strip_prefix(b).ok()).and_then(|rest| rest.components().map(|c| c.as_os_str().to_str()).collect::<Option<Vec<_>>>());
    [Some(stored.to_owned()), short.map(|parts| parts.join("/"))].into_iter().flatten().find(|path| opens(path))
}

/// An open session's autosave folder, locked while the session is open so a later launch can tell
/// it from one a crash left behind.
struct Autosave {
    dir: PathBuf,
    active: Arc<ActiveFolder>,
    #[cfg(any(unix, windows))]
    directory: same_file::Handle,
    #[cfg(target_os = "macos")]
    volume: Option<String>,
    #[cfg(any(unix, windows))]
    lock: Option<same_file::Handle>,
    #[cfg(not(any(unix, windows)))]
    lock: Option<std::fs::File>,
    copies: BTreeMap<SourceId, (Weak<SourceAudio>, String)>,
    /// Copies of a write that failed without telling whether its snapshot is in the folder, or that couldn't be
    /// deleted after it: they stay, for the next try to use, until a snapshot that doesn't need them is written.
    unsure: Vec<(Weak<SourceAudio>, String)>,
    /// A pooled buffer can remain unchanged while its on-disk recovery copy is replaced.
    stamps: BTreeMap<String, CopyStamp>,
    next: u64,
    /// A recording's plan is in the folder.
    recording: bool,
    history: history::History,
    /// The last [`Autosave::write`] got as far as the checkpoint recovery takes, even if it failed later.
    published: bool,
    /// The anchor of the snapshot in the folder.
    anchor: Option<Anchor>,
    /// The newest MIDI pass whose clips the session to write holds (see [`Anchor`]).
    midi: u64,
}

/// Reuse copies whose buffer and file metadata are unchanged. Metadata avoids reading or
/// re-encoding all of a long take for every edit; this detects missing and normally changed
/// files, not a byte-for-byte integrity proof against changes that preserve every stamp.
#[derive(Clone, Debug, Eq, PartialEq)]
struct CopyStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl CopyStamp {
    fn from_metadata(m: &std::fs::Metadata) -> Option<Self> {
        if !m.is_file() {
            return None;
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        Some(Self {
            len: m.len(),
            modified: m.modified().ok()?,
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
        })
    }

    fn reads_same(&self, path: &Path) -> bool {
        std::fs::symlink_metadata(path).ok().and_then(|m| Self::from_metadata(&m)).as_ref() == Some(self)
    }

    /// Cleanup is allowed only while the file still matches the copy we wrote.
    fn remove_if_unchanged(&self, path: &Path) -> bool {
        match std::fs::symlink_metadata(path) {
            Ok(meta) => Self::from_metadata(&meta).as_ref() == Some(self) && remove_file_logged(path),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(err) => {
                log::warn!("autosave: checking an audio copy before removal failed: {}", os_error(&err));
                false
            }
        }
    }
}

/// Pick an unused name, including when another program has created a file at the
/// next numbered name. The later exclusive create actually reserves it.
fn fresh_copy_name(audio_dir: &Path, name: &str, next: &mut u64) -> Result<String> {
    let name = sanitize_name(name.trim_start_matches(['.', ' ']));
    loop {
        let ending = format!(" {next}.autosave.wav");
        // Fitting can expose a space at the cut. The stem must still pass
        // interrupted_copy's name check after a crash during Discard.
        let stem = crate::io::fit_name(&name, &ending).trim_end();
        let candidate = format!("{stem}{ending}");
        *next = next.checked_add(1).ok_or_else(|| EngineError::Io("no unused autosave copy number".into()))?;
        let path = audio_dir.join(&candidate);
        match std::fs::symlink_metadata(&path) {
            Ok(_) => continue,
            // A blocked audio directory must reach the copy step, where a lost streamed
            // original can still be linked. Exclusive creation remains the final check.
            Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Ok(candidate),
            Err(err) => return Err(io_error(&path, err)),
        }
    }
}

// st_dev is assigned at mount time. Read the persistent identifier only at
// creation and when a dead descriptor suggests that a drive has returned.
#[cfg(target_os = "macos")]
fn volume_id(dir: &Path) -> Option<String> {
    use objc2_foundation::{NSArray, NSString, NSURL};
    let url = NSURL::fileURLWithPath_isDirectory(&NSString::from_str(dir.to_str()?), true);
    let key = NSString::from_str("NSURLVolumeUUIDStringKey");
    let keys = NSArray::from_slice(&[&*key]);
    let values = url.resourceValuesForKeys_error(&keys).ok()?;
    let value = values.objectForKey(&key)?;
    Some(value.downcast_ref::<NSString>()?.to_string()).filter(|id| !id.is_empty())
}

impl Autosave {
    /// A new folder under `root` for the session called `name`. Two sessions started within the
    /// same millisecond get folders of their own, never a shared one.
    fn create(root: &Path, name: &str) -> Result<Autosave> {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
        let (name, stamp) = (sanitize_name(name), format!(" {stamp}-{}", std::process::id()));
        let mut n = 1;
        let dir = loop {
            create_folder(root).map_err(|err| io_error(root, err))?;
            let ending = if n == 1 { stamp.clone() } else { format!("{stamp}-{n}") };
            let dir = root.join(with_ending(&name, &ending));
            n += 1;
            match create_new_folder(&dir) {
                Ok(()) => break dir,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(io_error(&dir, err)),
            }
        };
        #[cfg(any(unix, windows))]
        let directory = same_file::Handle::from_path(&dir).map_err(|err| io_error(&dir, err))?;
        let lock = Self::new_lock(
            &dir,
            #[cfg(any(unix, windows))]
            &directory,
        )
        .inspect_err(|_| {
            // Failed initialization must not accumulate empty folders on retries.
            #[cfg(any(unix, windows))]
            if same_file::Handle::from_path(&dir).is_ok_and(|current| current == directory) {
                let _ = std::fs::remove_dir(&dir);
            }
        })?;
        #[cfg(any(unix, windows))]
        let file = lock.as_file();
        #[cfg(not(any(unix, windows)))]
        let file = &lock;
        craft_atomic::sync_file(file).map_err(|err| io_error(&dir, err))?;
        history::sync(root)?;
        Ok(Autosave {
            active: Arc::new(ActiveFolder::register(&dir)?),
            history: history::History::default(),
            #[cfg(target_os = "macos")]
            volume: volume_id(&dir),
            dir,
            #[cfg(any(unix, windows))]
            directory,
            lock: Some(lock),
            copies: BTreeMap::new(),
            unsure: Vec::new(),
            stamps: BTreeMap::new(),
            next: 1,
            recording: false,
            published: false,
            anchor: None,
            midi: 0,
        })
    }

    #[cfg(windows)]
    fn new_lock(dir: &Path, directory: &same_file::Handle) -> Result<same_file::Handle> {
        use std::os::windows::fs::OpenOptionsExt as _;
        // Pin the actual folder without FILE_SHARE_DELETE through publication. A
        // path swapped since ensure_locked must not receive this session's lock.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_SHARE_READ_WRITE: u32 = 0x3;
        let canonical = std::fs::canonicalize(dir).map_err(|err| io_error(dir, err))?;
        let dir = canonical.as_path();
        let pinned = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .and_then(same_file::Handle::from_file)
            .map_err(|err| io_error(dir, err))?;
        if &pinned != directory {
            return Err(EngineError::Io(format!("{}: autosave folder changed", dir.display())));
        }
        let staged = tempfile::NamedTempFile::new_in(dir).map_err(|err| io_error(dir, err))?;
        staged.as_file().try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
        let file = staged.persist_noclobber(dir.join(LOCK)).map_err(|err| io_error(dir, err.error))?;
        same_file::Handle::from_file(file).map_err(|err| io_error(dir, err))
    }

    #[cfg(unix)]
    fn new_lock(dir: &Path, directory: &same_file::Handle) -> Result<same_file::Handle> {
        let file = Self::create_under_guard(dir, directory)?;
        same_file::Handle::from_file(file).map_err(|err| io_error(dir, err))
    }

    // Exclude scanners from exclusive creation through lock acquisition. This
    // requires neither hard links nor exclusive rename. Open relative to the held
    // folder so a concurrent path replacement cannot receive our lock.
    #[cfg(unix)]
    fn create_under_guard(dir: &Path, directory: &same_file::Handle) -> Result<std::fs::File> {
        use rustix::fs::{Mode, OFlags, openat};
        let open = |name: &str, flags| {
            openat(directory.as_file(), name, flags | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::RUSR | Mode::WUSR)
                .map(std::fs::File::from)
                .map_err(|err| io_error(dir, err.into()))
        };
        let guard = open(".", OFlags::RDONLY | OFlags::DIRECTORY)?;
        // A scanner may have opened the previous lock just before it was
        // unlinked. Give its shared directory probe time to finish. Never wait
        // indefinitely for a foreign guard or retry a contested session lock.
        let start = Instant::now();
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_millis(100) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => return Err(EngineError::Io(format!("{}: {err}", dir.display()))),
            }
        }
        let file = open(LOCK, OFlags::CREATE | OFlags::EXCL | OFlags::RDWR)?;
        file.try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
        #[cfg(target_os = "macos")]
        Self::fill_lock(&file, dir);
        Ok(file)
    }

    #[cfg(target_os = "macos")]
    fn fill_lock(mut file: &std::fs::File, dir: &Path) {
        // Empty FAT files have no data cluster and can change file identity
        // across a remount. Allocate one before saving its identity.
        // A full disk must not release a published lock on a live snapshot.
        if let Err(err) = std::io::Write::write_all(&mut file, b"1") {
            log::warn!("{}: could not allocate autosave lock data: {err}", dir.display());
        }
    }

    #[cfg(not(any(unix, windows)))]
    fn new_lock(dir: &Path) -> Result<std::fs::File> {
        let lock = std::fs::File::create_new(dir.join(LOCK)).map_err(|err| io_error(dir, err))?;
        lock.try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", dir.display())))?;
        Ok(lock)
    }

    #[cfg(any(unix, windows))]
    fn check_lock(&self) -> Result<bool> {
        Self::owns_lock(&self.dir, self.lock.as_ref().map(same_file::Handle::as_file), LOCK)
    }

    #[cfg(any(unix, windows))]
    fn owns_lock(dir: &Path, lock: Option<&std::fs::File>, marker: &str) -> Result<bool> {
        use same_file::Handle;
        let path = dir.join(marker);
        let regular = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta.is_file(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(io_error(&path, err)),
        };
        if regular && let Some(file) = lock {
            let held = file.try_clone().and_then(Handle::from_file).map_err(|err| io_error(&path, err))?;
            if Handle::from_path(&path).map_err(|err| io_error(&path, err))? == held {
                return Ok(true);
            }
        }
        Err(EngineError::Io(format!("{}: autosave lock changed", path.display())))
    }

    #[cfg(any(unix, windows))]
    fn still_ours(&self) -> Result<bool> {
        match same_file::Handle::from_path(&self.dir) {
            #[cfg(target_os = "macos")]
            Ok(current) if self.same_volume_folder(&current) => Ok(true),
            Ok(current) => Ok(current == self.directory),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(io_error(&self.dir, err)),
        }
    }

    // A remount can reuse the original device number but invalidate both
    // descriptors. Reopen only the original directory and lock, without stealing
    // either from a replacement or another instance.
    #[cfg(target_os = "macos")]
    fn same_volume_folder(&self, dir: &same_file::Handle) -> bool {
        dir.ino() == self.directory.ino()
            && dir.dev() != self.directory.dev()
            && self.directory.as_file().metadata().is_err()
            && self.volume.as_ref().is_some_and(|id| volume_id(&self.dir).as_ref() == Some(id))
    }

    #[cfg(target_os = "macos")]
    fn relock_after_remount(&mut self) -> Result<()> {
        let Some(old) = &self.lock else { return Ok(()) };
        let dir = same_file::Handle::from_path(&self.dir).map_err(|err| io_error(&self.dir, err))?;
        let moved = dir != self.directory;
        if (moved && !self.same_volume_folder(&dir)) || (!moved && self.volume.as_ref().is_some_and(|id| volume_id(&self.dir).as_ref() != Some(id))) {
            return Err(EngineError::Io(format!("{}: autosave folder changed", self.dir.display())));
        }
        let path = self.dir.join(LOCK);
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        match std::fs::OpenOptions::new().write(true).custom_flags(flags.bits() as i32).open(&path) {
            Ok(file) => {
                let current = same_file::Handle::from_file(file).map_err(|err| io_error(&path, err))?;
                if current.dev() != dir.dev() || current.ino() != old.ino() {
                    return Err(EngineError::Io(format!("{}: autosave lock changed", path.display())));
                }
                current.as_file().try_lock().map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
                self.lock = Some(current);
            }
            Err(err) if !moved && err.kind() == std::io::ErrorKind::NotFound => (),
            Err(err) => return Err(io_error(&path, err)),
        }
        self.directory = dir;
        Ok(())
    }

    /// Recovery needs a lock at this path. Repair it in place only in the original directory.
    fn ensure_locked(&mut self) -> Result<bool> {
        #[cfg(any(unix, windows))]
        if !self.still_ours()? {
            return Ok(false);
        }
        #[cfg(any(unix, windows))]
        {
            #[cfg(target_os = "macos")]
            if self.lock.as_ref().is_some_and(|held| held.as_file().metadata().is_err()) {
                self.relock_after_remount()?;
            }
            if !self.check_lock()? {
                // The missing entry may still be held open by our old handle.
                self.lock = None;
                self.lock = Some(Self::new_lock(&self.dir, &self.directory)?);
                if !self.still_ours()? || !self.check_lock()? {
                    return Err(EngineError::Io(format!("{}: autosave folder changed", self.dir.display())));
                }
            }
            // A verified remount can change the device number. Only refresh
            // the published identity after the lock checks, and retry here
            // if reopening the folder failed on the previous write.
            if self.active.1 != self.directory {
                let active = ActiveFolder::register(&self.dir)?;
                if active.1 != self.directory {
                    return Err(EngineError::Io(format!("{}: autosave folder changed", self.dir.display())));
                }
                self.active = Arc::new(active);
            }
            Ok(true)
        }
        #[cfg(not(any(unix, windows)))]
        Ok(self.dir.join(LOCK).is_file())
    }

    /// Makes the sources of `s` that play `audio` links to its original, when that can no longer be
    /// read ([`crate::io::links_to_unreadable`]); `session` has them as they were before this write.
    fn link_unreadable(s: &mut Session, session: &Session, audio: &Arc<SourceAudio>, failed: crate::io::Failed) -> bool {
        let Some(st) = soundcraft_mix::streamed(audio) else { return false };
        let plays = |src: &soundcraft_model::Source| session.pool.get(src.id).is_some_and(|a| Arc::ptr_eq(a, audio));
        let sources: Vec<_> = session.sources.iter().filter(|src| plays(src)).collect();
        let Some(links) = crate::io::links_to_unreadable(&sources, &st, failed) else { return false };
        for link in links {
            if let Some(src) = s.sources.iter_mut().find(|src| src.id == link.id) {
                *src = link;
            }
        }
        true
    }

    /// Write `session`, opened from the session file `origin`, and the plan of the `recording`
    /// running in it. Audio saved with it is referenced where it is; audio that exists only in
    /// memory is copied, once per recording or render.
    /// With the plan, whether a Stop the user asked for kept it ([`Autosaver::write_plan`]).
    fn write(&mut self, session: &Session, origin: Option<&str>, recording: Option<(&SavedRecording, bool)>) -> Result<()> {
        self.published = false;
        self.history.resume_rotation(&self.dir)?;
        // Relative paths mean the folder this state of the session was saved in, which isn't the one of
        // `origin` when Undo went back past a Save As.
        // The anchor is text: a folder whose name isn't valid Unicode can't be named by it, so
        // nothing is kept relative to it and the audio is copied.
        let links = session.folder.as_ref().and_then(|f| std::path::absolute(f.join(SESSION)).ok()).or_else(|| origin.map(PathBuf::from));
        let links = links.filter(|l| l.to_str().is_some());
        let base = links.as_deref().and_then(Path::parent).and_then(|p| std::path::absolute(p).ok());
        let audio_dir = self.dir.join("Audio Files");
        // A blocked mirror cannot be replaced. Fail before publishing copies
        // or rotating away the last session the compatibility files describe.
        if std::fs::symlink_metadata(self.dir.join(SESSION)).is_ok_and(|m| m.is_dir()) {
            return Err(EngineError::Io("A folder is in the way of the autosave session.".into()));
        }
        let mut s = session.clone();
        // Recovery opens the stored paths from the session file `links` names, and a full path also
        // from the one being saved to.
        let home = links.clone().unwrap_or_else(|| self.dir.join(SESSION));
        let opens = |path: &str| crate::io::stored_path(path, followed_from(path, &home, origin.map(Path::new))).is_ok();
        let mut copies = BTreeMap::new();
        let mut stamps = BTreeMap::new();
        // Copies made in this write, by the audio they hold: sources sharing one decoded buffer
        // (a session may name one file under many ids) share one file.
        let mut written: BTreeMap<*const SourceAudio, String> = BTreeMap::new();
        // Copies still to make, written once the size is checked; their numbers are taken then too.
        let (mut fresh, mut next) = (Vec::new(), self.next);
        for src in &mut s.sources {
            let file = if Path::new(&src.path).is_absolute() { Some(PathBuf::from(&src.path)) } else { base.as_ref().map(|b| b.join(&src.path)) };
            let audio = s.pool.get(src.id);
            // After Undo past a Save As a saved source still names the file in the folder saved in before, and plays
            // the copy the save made. That copy is kept: the old folder may be deleted now.
            let plays = audio.filter(|_| !src.unsaved && !crate::io::linked(src)).and_then(|a| soundcraft_mix::streamed(a));
            let elsewhere = |p: &&Path| p.is_file() && !file.as_ref().is_some_and(|f| crate::io::same_path(p, f));
            let copy = plays.as_ref().map(|st| st.path()).filter(elsewhere);
            if let Some(full) = copy.and_then(Path::to_str).filter(|full| opens(full)) {
                src.path = full.to_owned();
                // The copy isn't the file this was the digest of.
                src.reference.digest = None;
                continue;
            }
            if let Some(f) = &file
                && (crate::io::linked(src) || audio.is_none() || !src.unsaved && f.is_file())
            {
                if let Some(path) = reference_path(&src.path, f, base.as_deref(), opens) {
                    src.path = path;
                    continue;
                }
                // Nothing to copy, or no path that opens: the path is kept for the report of the
                // media that can't be found.
                if crate::io::linked(src) || audio.is_none() {
                    if let Some(path) = f.to_str() {
                        src.path = path.to_owned();
                    }
                    continue;
                }
            }
            let Some(audio) = audio.filter(|_| !crate::io::linked(src)) else { continue };
            let name = if let Some(name) = written.get(&Arc::as_ptr(audio)) {
                name.clone()
            } else if let Some((name, stamp)) = self.copies.get(&src.id).and_then(|(copy, name)| {
                let stamp = self.stamps.get(name)?;
                (copy.upgrade().is_some_and(|a| Arc::ptr_eq(&a, audio)) && stamp.reads_same(&audio_dir.join(name))).then_some((name, stamp))
            }) {
                stamps.insert(name.clone(), stamp.clone());
                name.clone()
            } else if let Some((name, stamp)) = self.unsure_copy(audio, &audio_dir) {
                stamps.insert(name.clone(), stamp);
                name
            } else {
                let name = fresh_copy_name(&audio_dir, &src.name, &mut next)?;
                fresh.push((name.clone(), Arc::clone(audio)));
                name
            };
            src.path = audio_dir.join(&name).to_string_lossy().into_owned();
            src.unsaved = true;
            // The copy isn't the file this was the digest of.
            src.reference.digest = None;
            written.insert(Arc::as_ptr(audio), name.clone());
            copies.insert(src.id, (Arc::downgrade(audio), name));
        }
        let mut text = s.to_json().map_err(|err| EngineError::Io(err.to_string()))?;
        // An autosave too large to recover is not written, nor its new copies: the last autosave
        // stays as it was, and the failure is reported (#892).
        crate::io::session_size("the autosave", text.len() as u64, true)?;
        #[cfg(not(target_arch = "wasm32"))]
        let rate = s.sample_rate.hz();
        // How far the copy that failed got: a copy that couldn't be written (a full volume) says nothing of its
        // original, and one that couldn't be started not much, so it is not read through to ask.
        let failed = std::cell::Cell::new(crate::io::Failed::Before);
        let copy = |name: &str, audio: &Arc<SourceAudio>| -> Result<CopyStamp> {
            failed.set(crate::io::Failed::Before);
            // An import still played from its original can be larger than memory: a block at a time.
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(st) = soundcraft_mix::streamed(audio) {
                let path = audio_dir.join(name);
                create_folder(&audio_dir).map_err(|err| io_error(&path, err))?;
                let stamp = write_copy_with(&path, |file| {
                    crate::io::write_streamed(file.try_clone()?, &st, rate).map_err(|err| {
                        failed.set(if err.writing { crate::io::Failed::Writing } else { crate::io::Failed::Reading });
                        std::io::Error::other(err.to_string())
                    })
                })
                .map_err(|err| io_error(&path, err))?;
                crate::io::note_autosaved(audio, path);
                return Ok(stamp);
            }
            let audio = soundcraft_mix::whole(audio).map_err(EngineError::Io)?;
            let write = |file: &mut std::fs::File| crate::io::write_wav(file.try_clone()?, &audio.buffer);
            create_folder(&audio_dir).and_then(|()| write_copy_with(&audio_dir.join(name), write)).map_err(|err| io_error(&audio_dir, err))
        };
        let mut made = false;
        let mut linked = false;
        for (name, audio) in &fresh {
            match copy(name, audio) {
                Ok(stamp) => {
                    made = true;
                    stamps.insert(name.clone(), stamp);
                }
                // A lost original becomes a link so the rest of the session can still be recovered.
                Err(err) if Self::link_unreadable(&mut s, session, audio, failed.get()) => {
                    log::warn!("autosave without a copy of {name}: {err}");
                    copies.retain(|_, (_, copy)| copy != name);
                    linked = true;
                }
                Err(err) => {
                    self.drop_copies(&fresh, &mut stamps, &audio_dir);
                    return Err(err);
                }
            }
        }
        if linked {
            // A link names the original in full, so the text can be longer than the one checked above.
            text = s
                .to_json()
                .map_err(|err| EngineError::Io(err.to_string()))
                .and_then(|text| crate::io::session_size("the autosave", text.len() as u64, true).map(|_| text))
                .inspect_err(|_| self.drop_copies(&fresh, &mut stamps, &audio_dir))?;
        }
        // A streamed original can be gone by the time Redo needs it. Keep
        // its own verified copy through rotation, even while the clip is absent.
        for (id, (audio, name)) in &self.copies {
            if let std::collections::btree_map::Entry::Vacant(slot) = copies.entry(*id)
                && audio.upgrade().is_some_and(|a| soundcraft_mix::streamed(&a).is_some())
                && let Some(stamp) = self.stamps.get(name)
                && stamp.reads_same(&audio_dir.join(name))
            {
                slot.insert((audio.clone(), name.clone()));
                stamps.insert(name.clone(), stamp.clone());
            }
        }
        let origin_len = origin.and_then(|o| std::fs::metadata(o).ok()).map(|m| m.len().to_string()).unwrap_or_default();
        let mut stamp = Stamp::new();
        stamp.add(text.as_bytes());
        let anchor = stamp.anchor(links.and_then(|l| l.into_os_string().into_string().ok()), origin.unwrap_or_default(), self.midi);
        let origin = origin.unwrap_or_default();
        let prepare = (|| {
            if made {
                history::sync(&audio_dir)?;
            }
            let plan =
                recording.map(|(r, stopped)| plan_text(r, stopped)).transpose().map_err(|err| EngineError::Io(err.to_string()))?.unwrap_or_default();
            let media = copies.values().map(|(_, name)| name.clone()).collect();
            self.history.publish(&self.dir, &text, (origin, &origin_len), &plan, &anchor, media)?;
            Ok::<_, EngineError>(plan)
        })();
        let plan = match prepare {
            Ok(plan) => plan,
            Err(err) => {
                // A drive can report a failure for what it did (a network share that answers too late): the
                // copies a checkpoint may name stay.
                if self.history.unsettled(&self.dir) {
                    self.keep_copies(&fresh, &mut stamps);
                } else {
                    self.drop_copies(&fresh, &mut stamps, &audio_dir);
                }
                return Err(err);
            }
        };
        // From publication onward the checkpoint owns the copies, even if
        // rotation, a directory sync or a later mirror replacement fails.
        self.published = true;
        self.next = next;
        self.history.note_stamps(&stamps);
        self.stamps = stamps;
        self.copies = copies;
        let unsure = std::mem::take(&mut self.unsure);
        self.history.release(&self.dir, unsure.into_iter().map(|(_, name)| name).collect());
        self.history.finish(&self.dir)?;
        // Keep both anchors across the separate flat-file replacements.
        let anchors: Vec<_> = self.anchor.iter().filter(|a| (a.len, a.hash) != (anchor.len, anchor.hash)).chain([&anchor]).collect();
        let anchors = serde_json::to_string(&anchors).map_err(|err| EngineError::Io(err.to_string()))?;
        write_atomically(&self.dir.join(LINKS), anchors.as_bytes())?;
        write_atomically(&self.dir.join(ORIGIN_LEN), origin_len.as_bytes())?;
        write_atomically(&self.dir.join(ORIGIN), origin.as_bytes())?;
        if recording.is_some() {
            write_atomically(&self.dir.join(RECORDING), plan.as_bytes())?;
            self.recording = true;
        } else if self.recording {
            // A plan that couldn't be removed is still there for recovery: it stays tracked, so
            // the folders it needs are kept and the next write tries again.
            match std::fs::remove_file(self.dir.join(RECORDING)) {
                Ok(()) => self.recording = false,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => self.recording = false,
                Err(err) => log::warn!("{}: {err}", self.dir.join(RECORDING).display()),
            }
        }
        self.history.mirror(&self.dir, &text)?;
        self.anchor = Some(anchor);
        Ok(())
    }

    /// The copy of `audio` among the [`Self::unsure`] ones, if its file still reads the same.
    fn unsure_copy(&self, audio: &Arc<SourceAudio>, audio_dir: &Path) -> Option<(String, CopyStamp)> {
        self.unsure.iter().find_map(|(copy, name)| {
            let stamp = self.stamps.get(name)?;
            (copy.upgrade().is_some_and(|a| Arc::ptr_eq(&a, audio)) && stamp.reads_same(&audio_dir.join(name))).then(|| (name.clone(), stamp.clone()))
        })
    }

    /// Remove the copies a failed autosave made: no snapshot names them. One that can't be deleted now
    /// stays known, for the next try to use again or a later one to remove.
    fn drop_copies(&mut self, fresh: &[(String, Arc<SourceAudio>)], stamps: &mut BTreeMap<String, CopyStamp>, audio_dir: &Path) {
        stamps.retain(|name, stamp| fresh.iter().any(|(copy, _)| copy == name) && !stamp.remove_if_unchanged(&audio_dir.join(name)));
        self.keep_copies(fresh, stamps);
    }

    /// Keep track of the copies of a failed autosave that are still there.
    fn keep_copies(&mut self, fresh: &[(String, Arc<SourceAudio>)], stamps: &mut BTreeMap<String, CopyStamp>) {
        for (name, audio) in fresh {
            if let Some(stamp) = stamps.remove(name) {
                self.history.note_stamps(&BTreeMap::from([(name.clone(), stamp.clone())]));
                self.stamps.insert(name.clone(), stamp);
                self.unsure.push((Arc::downgrade(audio), name.clone()));
            }
        }
    }

    /// Keep ownership of both the directory and its lock until cleanup is complete.
    fn discard(mut self) {
        self.discard_owned();
    }

    fn discard_owned(&mut self) -> bool {
        if !self.ensure_locked().unwrap_or(false) {
            return false;
        }
        // A lock may have been released since the last background write.
        // Finish only removals for which this writer still owns the files.
        if self.history.resume_rotation(&self.dir).is_err() {
            return false;
        }
        let Some(lock) = &self.lock else { return false };
        #[cfg(any(unix, windows))]
        let lock = lock.as_file();
        if let Some(left) = Leftover::newest(self.dir.clone()) {
            if left.owned_contents(Some(&self.history)).is_none() {
                return false;
            }
        } else if !only_lock(&self.dir, LOCK) {
            return false;
        }
        if !clear_locked(&self.dir, lock, LOCK) {
            return false;
        }
        self.lock = None;
        if finish_discard(&self.dir, std::fs::remove_dir(&self.dir)).is_err() {
            return false;
        }
        if let Some(root) = self.dir.parent() {
            remove_if_unused(root);
        }
        true
    }
}

/// Unsaved work left behind in an autosave folder.
#[derive(Debug, Clone, PartialEq)]
pub struct Leftover {
    pub dir: PathBuf,
    /// The session's name.
    pub name: String,
    /// The session file it was autosaved from, if visible to the caller.
    pub origin: Option<String>,
    redacted_origin: Option<blake3::Hash>,
    pub saved: SystemTime,
    /// A recording was still running in it.
    pub recording: bool,
    number: u64,
    origin_len: Option<u64>,
    digest: Option<String>,
    latest: bool,
    copy: bool,
    earlier: Vec<Self>,
    unanswered: Option<Unanswered>,
    seen: Mark,
}

/// What [`history::recovery_mark`] said when the folder was looked at.
#[derive(Debug, Clone)]
struct Mark(Option<Option<String>>);

/// Recovering the work changes the mark and nothing of the work, so it doesn't tell offers apart.
impl PartialEq for Mark {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

pub(crate) enum Recovery {
    Complete(Leftover),
    MissingAudio(Leftover),
    Replaced(Replacement),
}

const SYNC_PREFIX: &str = "confirm-directory-";

fn sync_marker(name: &str) -> bool {
    name.strip_prefix(SYNC_PREFIX).is_some_and(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

// When the autosave drive is unavailable, record each new directory on the
// destination drive before creating it. A retry can find the notes by walking
// its own path, without trusting a path supplied by a file or checkpoint.
pub(crate) struct DestinationNotes(Vec<DestinationNote>);

#[derive(PartialEq, Eq)]
struct DestinationNote {
    path: PathBuf,
    #[cfg(any(unix, windows))]
    handle: same_file::Handle,
}

impl DestinationNotes {
    const CONTENTS: &'static [u8] = b"SoundCraft pending directory confirmation v1\n";

    fn marker(child: &Path) -> PathBuf {
        // The filesystem can return another case or Unicode spelling on retry.
        let name = child.file_name().unwrap_or_default();
        let folded = name.to_str().map(crate::io::fold_case);
        let key = blake3::hash(folded.as_deref().map_or(name.as_encoded_bytes(), str::as_bytes));
        child.with_file_name(format!(".soundcraft-confirm-{key}"))
    }

    fn identify(path: &Path) -> Option<DestinationNote> {
        use std::io::Read;
        marker_file(path.parent()?, path.file_name()?.to_str()?, Self::CONTENTS.len() as u64).then_some(())?;
        let mut file = open_plain(path)?;
        let mut bytes = [0; Self::CONTENTS.len()];
        file.read_exact(&mut bytes).ok()?;
        (bytes == Self::CONTENTS).then_some(())?;
        Some(DestinationNote {
            path: path.to_owned(),
            #[cfg(any(unix, windows))]
            handle: same_file::Handle::from_file(file).ok()?,
        })
    }

    pub(crate) fn prepare(base: &Path, missing: &Path, fallback: bool, parents: &mut Vec<PathBuf>, confirm: fn(&Path) -> Result<()>) -> Result<Self> {
        let dest = base.join(missing);
        let mut notes = Vec::new();
        if fallback {
            let new: Vec<_> = dest.ancestors().take_while(|d| *d != base).collect();
            for child in new.into_iter().rev() {
                let path = Self::marker(child);
                // A stop after create_new can leave an empty note. Any entry requires
                // confirmation below, but only an intact, recognized note may be removed.
                match std::fs::File::create_new(&path) {
                    Ok(mut file) => {
                        // Never unlink by name on a write failure. A retry can use the partial note.
                        file.write_all(Self::CONTENTS).and_then(|()| craft_atomic::sync_file(&file)).map_err(|e| io_error(&path, e))?;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(io_error(&path, err)),
                }
                let parent = child.parent().ok_or_else(|| EngineError::Io("Missing session folder".into()))?;
                // A directory can accept writes even when it cannot be opened for sync.
                // Confirmation after writing the session is still mandatory.
                if let Err(err) = confirm(parent) {
                    log::warn!("could not confirm the note for a new folder: {err}");
                }
                std::fs::create_dir(child).map_err(|e| io_error(child, e))?;
                parents.push(parent.to_owned());
            }
        }
        // A previous attempt can have created part or all of this path.
        // Even a damaged note requires confirmation, but we never remove it.
        for child in dest.ancestors() {
            let Some(parent) = child.parent() else { break };
            let path = Self::marker(child);
            match std::fs::symlink_metadata(&path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(io_error(&path, err)),
                Ok(_) => {
                    parents.push(parent.to_owned());
                    notes.extend(Self::identify(&path));
                }
            }
        }
        parents.sort_unstable_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        parents.dedup();
        Ok(Self(notes))
    }

    pub(crate) fn confirmed(self) {
        for note in self.0 {
            if Self::identify(&note.path).as_ref() == Some(&note) {
                remove_file_logged(note.path);
            }
        }
    }
}

#[test]
fn an_interrupted_destination_note_still_requires_confirmation_but_does_not_block_a_retry() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let missing = Path::new("New");
    let child = base.join(missing);
    let note = DestinationNotes::marker(&child);
    // The writer stopped after creating the note, before writing its contents or making the folder.
    std::fs::File::create_new(&note).unwrap();
    let mut parents = Vec::new();
    let notes = DestinationNotes::prepare(&base, missing, true, &mut parents, history::sync).unwrap();
    assert!(child.is_dir());
    assert_eq!(parents, std::slice::from_ref(&base));
    notes.confirmed();
    assert!(std::fs::read(&note).unwrap().is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn directory_notes_follow_normalized_names_and_never_delete_a_replacement() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path().canonicalize().unwrap();
    let missing = Path::new("Caf\u{e9}");
    let marker = DestinationNotes::marker(&base.join("Cafe\u{301}"));
    // A previous save stopped after recording the intent, before mkdir.
    write_synced(&marker, DestinationNotes::CONTENTS).unwrap();
    let mut parents = Vec::new();
    let notes = DestinationNotes::prepare(&base, missing, false, &mut parents, history::sync).unwrap();
    assert_eq!(parents, std::slice::from_ref(&base));
    std::fs::rename(&marker, base.join("old")).unwrap();
    write_synced(&marker, DestinationNotes::CONTENTS).unwrap();
    notes.confirmed();
    assert!(marker.is_file());
}

impl Recovery {
    // Record the intent before creating anything. After a restart a directory
    // may already exist even though its parent's sync never succeeded. The
    // names carry hashes only: a checkpoint cannot supply paths to open.
    pub(crate) fn pending_parents(&self, base: &Path, missing: &Path) -> Result<Vec<PathBuf>> {
        let scoped = crate::file_access::current().is_some();
        let creating = !missing.as_os_str().is_empty();
        if scoped && !creating {
            return Ok(Vec::new());
        }
        // The writer holds the lock on a replacement. Otherwise take the
        // original's lock before adding any new markers to its folder.
        let (_claim, _active);
        let folder = match self {
            Self::Replaced(writer) => {
                _active = writer.active().ok_or_else(|| EngineError::Io("The replacement autosave is no longer open.".into()))?;
                &_active.0
            }
            Self::Complete(left) | Self::MissingAudio(left) => {
                crate::file_access::check_write(left.dir.join(left.marker())).map_err(EngineError::Io)?;
                if creating {
                    _claim = claim(left)?;
                }
                &left.dir
            }
        };
        let dest = if creating { base.join(missing) } else { base.to_owned() };
        let mut parents = Vec::new();
        for dir in dest.ancestors() {
            let Some(parent) = dir.parent() else { break };
            let key = blake3::hash(dir.as_os_str().as_encoded_bytes());
            let name = format!("{SYNC_PREFIX}{key}");
            let path = folder.join(&name);
            crate::file_access::check_write(&path).map_err(EngineError::Io)?;
            if dir != base && dir.starts_with(base) {
                if let Self::Replaced(writer) = self {
                    writer.remember(&name, folder)?;
                }
                match write_synced(&path, &[]) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && empty_marker(folder, &name) => {}
                    Err(err) => return Err(io_error(&path, err)),
                }
            } else if !path.try_exists().map_err(|e| io_error(&path, e))? {
                continue;
            }
            parents.push(parent.to_owned());
        }
        if creating {
            history::sync(folder)?;
        }
        Ok(parents)
    }

    pub(crate) fn saved(&self, path: &Path, session: &Session) -> bool {
        match self {
            Self::Complete(left) => left.retire_saved(path, session),
            // The writer closes its own folder after the confirmed save.
            Self::Replaced(_) => true,
            // Never delete a partially recovered history. Acknowledge only
            // the exact version we opened, under the same lock as discard.
            Self::MissingAudio(left) => left.lock_current().is_some_and(|_lock| left.mark_saved()),
        }
    }
}

impl Leftover {
    /// The plugin that didn't give its settings, when this was written because of it: they may be out of date.
    pub fn unanswered(&self) -> Option<&Unanswered> {
        self.unanswered.as_ref()
    }

    /// Another SoundCraft recovered, saved or discarded it since it was found: its session is no
    /// longer there, or the folder that stays says so. When that can't be told, it counts as still
    /// there.
    pub fn gone(&self) -> bool {
        matches!(self.location().join(SESSION).try_exists(), Ok(false))
            || self.handled()
            || matches!((&self.seen.0, history::recovery_mark(&self.dir)), (Some(then), Some(Some(now))) if then.as_ref() != Some(&now))
    }

    /// Say that the work has been recovered, to whoever else offers it. The folder is claimed.
    fn mark_recovered(&self) {
        use std::hash::{BuildHasher as _, Hasher as _};
        let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
        let tmp = self.dir.join(RECOVERED_TMP);
        // One a crash left behind would stop the write.
        if crate::file_access::check_write(&tmp).is_ok() {
            remove_file_logged(&tmp);
        }
        let token = format!("{:016x}{:016x}", random(), random());
        if write_atomically(&self.dir.join(RECOVERED), token.as_bytes()).is_err() {
            log::warn!("autosave: a recovery couldn't be marked, so another SoundCraft may still offer it");
        }
    }

    /// The newest published checkpoint or a complete, unnumbered legacy autosave.
    pub fn is_latest(&self) -> bool {
        self.latest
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
            return self.mark_saved();
        }
        discard_locked(self, lock).is_ok()
    }

    fn mark_saved(&self) -> bool {
        let Some(sum) = &self.digest else { return false };
        let dir = self.location();
        if self.handled() {
            // A previous rename may have succeeded but its directory sync failed.
            return history::sync(&dir).is_ok();
        }
        crate::io::replace_recovery_file(&dir.join(".saved.tmp"), &dir.join("saved"), sum.as_bytes()).is_ok()
    }

    // Recheck published versions and any interrupted write under the writer lock.
    fn lock_current(&self) -> Option<std::fs::File> {
        let claim = Claim::take(&self.dir)?;
        self.current_contents()?;
        Some(claim.lock)
    }

    fn current_contents(&self) -> Option<()> {
        let mut current = Self::scan(self.dir.clone(), Some(self))?;
        // Saving the project can turn this same checkpoint into a copy.
        // Compare everything else, including the verified earlier versions.
        if self.latest {
            current.copy = self.copy;
        }
        if current != *self {
            return None;
        }
        self.owned_contents(None)
    }

    fn marker(&self) -> &'static str {
        if self.number == 0 && self.latest { "lock" } else { LOCK }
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

/// The ids of plugins that never came back from giving their settings with autosaves under `root`, in an earlier run or
/// this one. They aren't to be asked again until the user wants it: they would hold the app up for good once more.
pub fn unanswering(root: &Path) -> BTreeSet<String> {
    std::fs::read(root.join(UNANSWERING)).ok().and_then(|ids| serde_json::from_slice(&ids).ok()).unwrap_or_default()
}

/// One offer per unlocked session, newest first. Suppress a single redundant
/// snapshot only while a matching project exists. Scanning never discards
/// recordings or earlier versions, even if the latest edit has been saved.
pub fn leftovers(root: &Path) -> Vec<Leftover> {
    let mut out = Vec::new();
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path()) {
        match unheld(&dir) {
            None => {}
            Some(Some((left, newer))) => {
                // A sync tool can change the timestamp, and the flat mirror
                // can lag behind. Compare the actual recovery document (#925).
                let redundant = newer
                    && left.latest
                    && left.earlier().is_empty()
                    && !left.recording
                    && !midi_log::any(&left.dir, snapshot_links(&left.location(), left.origin.as_deref()).2)
                    && left.origin.as_ref().is_some_and(|o| saved_in(&left.location(), o));
                if !redundant {
                    out.push(left);
                }
            }
            Some(None) => remove_empty(&dir),
        }
    }
    out.sort_by_key(|l| std::cmp::Reverse(l.saved));
    out
}

/// Whether the session file `origin` holds the work autosaved in `dir`: the same document, apart from the view and from
/// where and how its audio is stored, playing the same audio. Anything that can't be read, opened or matched counts as
/// not holding it, so the autosave stays.
fn saved_in(dir: &Path, origin: &str) -> bool {
    let read = |file: &Path| crate::io::read_session_text(file).ok().and_then(|text| Session::from_json(&text).ok());
    let session = dir.join(SESSION);
    let (Some(mut ours), Some(mut theirs)) = (read(&session), read(Path::new(origin))) else { return false };
    if ours.sources.len() != theirs.sources.len() {
        return false;
    }
    // The autosave's paths open as recovery opens them.
    let (links, saved_to, _) = snapshot_links(dir, Some(origin));
    let home = links.unwrap_or_else(|| session.clone());
    let mut audio = Vec::new();
    for (a, b) in ours.sources.iter_mut().zip(&mut theirs.sources) {
        // Audio the session file doesn't have on disk yet isn't saved in it.
        if b.unsaved {
            return false;
        }
        let mine = crate::io::stored_path(&a.path, followed_from(&a.path, &home, saved_to.as_deref()));
        let (Ok(mine), Ok(saved)) = (mine, crate::io::stored_path(&b.path, Path::new(origin))) else { return false };
        audio.push((mine, saved));
        // What a save changes in a source when it writes its audio: the audio itself is compared below.
        for src in [a, b] {
            src.path.clear();
            src.unsaved = false;
            src.format = soundcraft_model::FileFormat::Wav;
            src.reference.digest = None;
        }
    }
    // The audio last: it can be gigabytes.
    crate::dirty::same_document(&theirs, &ours) && audio.iter().all(|(a, b)| same_audio(a, b))
}

/// Whether the audio files `a` and `b` are one file, hold the same bytes or decode to the same audio. False when
/// either can't be read or decoded.
fn same_audio(a: &Path, b: &Path) -> bool {
    if crate::io::same_path(a, b) {
        return true;
    }
    let (Ok(x), Ok(y)) = (crate::io::read_file(a), crate::io::read_file(b)) else { return false };
    let decoded = |bytes: &[u8], file: &Path| craft_audio::decode(bytes, file.extension().and_then(|e| e.to_str())).ok().map(|(_, buf)| buf);
    x == y || decoded(&x, a).zip(decoded(&y, b)).is_some_and(|(x, y)| x == y)
}

/// Whether the session file `left` came from was saved after it was autosaved, so it can hold newer work than the
/// autosave: its time is at least the autosave's (coarse timestamps can give a later save the same time). False when
/// it has no session file or that file's time can't be read.
pub fn origin_saved_after(left: &Leftover) -> bool {
    let time =
        left.origin.as_ref().and_then(|o| present(std::fs::metadata(o).and_then(|m| m.modified()), "reading when the original document was saved"));
    time.is_some_and(|t| t >= left.saved)
}

/// Delete the folders under `root` that no open session holds and that hold no session: a crash
/// during a first autosave leaves one, and so does a discard that couldn't delete everything.
pub(crate) fn sweep(root: &Path) {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten().map(|d| d.path()) {
        if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) && matches!(unheld(&dir), Some(None)) {
            remove_empty(&dir);
        }
    }
}

/// Delete the autosave folder `dir`, unless it is in use or holds a session by now.
fn remove_empty(dir: &Path) {
    if let Some(claim) = Claim::take(dir)
        && matches!(dir.join(SESSION).try_exists(), Ok(false))
        && holds_no_work(dir)
    {
        claim.discard();
    }
}

/// Every leftover autosave under `root`, newest first, and whether the session file it came from
/// is newer. Unlike [`leftovers`], it deletes nothing, and it fails when `root` can't be read.
pub fn find(root: &Path) -> std::result::Result<Vec<(Leftover, bool)>, String> {
    crate::file_access::check_read(root)?;
    let dirs = match std::fs::read_dir(root) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {err}", root.display())),
        dirs => dirs.into_iter().flatten().flatten().map(|d| d.path()),
    };
    // With automation roots in force, a link here may lead out of them.
    let within = |dir: &PathBuf| crate::file_access::check_read(dir).is_ok() && crate::file_access::check_write(dir).is_ok();
    let mut out: Vec<_> = dirs.filter(within).filter_map(|dir| unheld(&dir).flatten()).collect();
    out.sort_by_key(|(l, _)| std::cmp::Reverse(l.saved));
    Ok(out)
}

// The scanner and recovery claims must own the current lock, even if a
// writer repaired it after the directory was listed.
fn lock_unheld(dir: &Path) -> Option<(std::fs::File, &'static str)> {
    #[cfg(unix)]
    let _guard = {
        let folder = std::fs::File::open(dir).ok()?;
        folder.try_lock_shared().ok()?;
        folder
    };
    let marker = match std::fs::symlink_metadata(dir.join(LOCK)) {
        Ok(meta) if meta.is_file() => LOCK,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && std::fs::symlink_metadata(dir.join(LEGACY_LOCK)).ok()?.is_file() => LEGACY_LOCK,
        _ => return None,
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        options.custom_flags(flags.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(winsafe::co::FILE_FLAG::OPEN_REPARSE_POINT.raw());
    }
    let lock = present(options.open(dir.join(marker)), "opening a leftover autosave's lock file")?;
    lock.try_lock().ok()?;
    #[cfg(any(unix, windows))]
    if !Autosave::owns_lock(dir, Some(&lock), marker).ok()? {
        return None;
    }
    Some((lock, marker))
}

/// One unlocked offer, and whether its project has since been saved.
/// A newer project can be another window's work, so it only forces Save As.
fn unheld(dir: &Path) -> Option<Option<(Leftover, bool)>> {
    let _claim = Claim::take(dir)?;
    let plain = |name: &str| match std::fs::symlink_metadata(dir.join(name)) {
        Ok(meta) => meta.is_file(),
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    };
    if ![LOCK, LEGACY_LOCK, ORIGIN, ORIGIN_LEN, LINKS, SESSION, RECORDING, TAKE_FOLDERS, UNANSWERED, DISCARDED].into_iter().all(plain) {
        return None;
    }
    if matches!(dir.join(SESSION).try_exists(), Ok(false)) && holds_no_work(dir) {
        return Some(None);
    }
    let left = Leftover::newest(dir.to_owned())?;
    if left.handled() {
        return None;
    }
    let outdated = origin_saved_after(&left);
    Some(Some((left, outdated)))
}

// A second name for someone else's file is never our marker.
fn empty_marker(dir: &Path, name: &str) -> bool {
    marker_file(dir, name, 0)
}

fn marker_file(dir: &Path, name: &str, len: u64) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir.join(name)) else { return false };
    if !meta.is_file() || meta.len() != len {
        return false;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::MetadataExt::nlink(&meta) == 1
    }
    #[cfg(windows)]
    {
        use winsafe::{HFILE, co};
        let Ok(folder) = std::fs::canonicalize(dir) else { return false };
        let path = folder.join(name);
        let Some(name) = path.to_str() else { return false };
        let share = co::FILE_SHARE::READ | co::FILE_SHARE::WRITE | co::FILE_SHARE::DELETE;
        let Ok((file, _)) = HFILE::CreateFile(
            name,
            co::GENERIC::default(),
            Some(share),
            None,
            co::DISPOSITION::OPEN_EXISTING,
            co::FILE_ATTRIBUTE::NORMAL,
            Some(co::FILE_FLAG::OPEN_REPARSE_POINT),
            None,
            None,
        ) else {
            return false;
        };
        file.GetFileInformationByHandle()
            .is_ok_and(|info| info.nNumberOfLinks == 1 && info.nFileSize() == len && !info.dwFileAttributes.has(co::FILE_ATTRIBUTE::REPARSE_POINT))
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// The autosave folder `dir`, which has no session file, is certain to hold no work: only the files
/// that say which session it was for, where its takes were going and which plugin stopped answering, and no audio. Anything else
/// counts as work, such as the `session.tmp` a crash leaves just before it becomes the session
/// file, and so does a folder that can't be listed. After a discard, recognize the files
/// that could still be waiting for removal.
fn holds_no_work(dir: &Path) -> bool {
    let discarded = empty_marker(dir, DISCARDED);
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let name = entry.file_name();
        let empty = match name.to_str() {
            Some(
                LOCK
                | "lock"
                | ORIGIN
                | ORIGIN_LEN
                | LINKS
                | TAKE_FOLDERS
                | UNANSWERED
                | "unanswered-plugin.tmp"
                | RECOVERED
                | RECOVERED_TMP
                | "origin.tmp"
                | "origin-length.tmp"
                | "links.tmp"
                | "take-folders.tmp",
            ) => entry.file_type().is_ok_and(|t| t.is_file()),
            Some(DISCARDED | RECORDING | "session.tmp" | "recording.tmp" | "saved" | ".saved.tmp" | ".DS_Store") if discarded => {
                entry.file_type().is_ok_and(|t| t.is_file())
            }
            Some(name) if discarded && midi_log::is_file_name(name) => entry.file_type().is_ok_and(|t| t.is_file()),
            Some(name) if discarded && sync_marker(name) => empty_marker(dir, name),
            Some(name) if discarded && entry.file_type().is_ok_and(|t| t.is_dir()) => Leftover::discard_remnant(&entry.path(), name),
            Some("Audio Files") => {
                entry.file_type().is_ok_and(|t| t.is_dir()) && std::fs::read_dir(entry.path()).is_ok_and(|mut files| files.next().is_none())
            }
            _ => false,
        };
        if !empty {
            return false;
        }
    }
    true
}

/// The name of the session saved in `file`, read without keeping the rest of it; `None` when the
/// file is missing, not a session, or too large to open (#892).
fn saved_name(file: &Path) -> Option<String> {
    use std::io::Read as _;
    #[derive(serde::Deserialize)]
    struct Named {
        name: String,
    }
    let read = open_plain(file)?;
    if present(read.metadata(), "reading the size of an autosaved session")?.len() > crate::io::session_limit() {
        return None;
    }
    let read = read.take(crate::io::session_limit());
    serde_json::from_reader::<_, Named>(std::io::BufReader::new(read)).ok().map(|n| n.name)
}

/// Open `file` to read, unless it is a link or was swapped for another file since it was checked:
/// with automation roots in force, a link may lead out of them.
#[cfg(any(unix, windows))]
fn open_plain(file: &Path) -> Option<std::fs::File> {
    let opened = crate::io::open_read(file).ok()?;
    // Looked at again after the open: what the name leads to now is the file that was opened.
    let plain = std::fs::symlink_metadata(file).is_ok_and(|m| m.is_file()) && crate::file_access::check_read(file).is_ok();
    let same = same_file::Handle::from_file(opened.try_clone().ok()?).ok()? == same_file::Handle::from_path(file).ok()?;
    (plain && same).then_some(opened)
}

#[cfg(not(any(unix, windows)))]
fn open_plain(file: &Path) -> Option<std::fs::File> {
    present(std::fs::File::open(file), "opening an autosaved session")
}

/// Open `left` as an unsaved version of the session it came from, with the takes of a recording
/// that never finished placed with every loop pass they reached (by the Stop's rule for a plan a
/// Stop kept), except that no edit-locked clip is cut: an audio take that would change one is held
/// ([`Engine::locked_takes`]). Save writes it back to the session's file only
/// when that file is strictly older than the autosave and still the length recorded with it; when
/// it may have been saved since (or its length can't be told), the recovery has no file and Save
/// asks where. Returns the media that couldn't be loaded.
pub fn recover(e: &mut Engine, left: &Leftover) -> Result<Vec<String>> {
    recover_with_status(e, left).map(|(missing, _)| missing)
}

/// Why a recovery keeps the plan of a recording: a take couldn't be placed, and a later recovery
/// may still place it, or the plan itself couldn't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKept {
    /// Its Media Folder isn't connected (or its drive went away while the take was read).
    Away,
    /// Its folder is there but isn't one of the listed Media Folders.
    NotListed,
    /// The Media Catalog is off, so no Media Folder is in use.
    CatalogOff,
    /// It couldn't be read from the session's own folder, which it was recorded into (its drive is away, say).
    SessionAway,
    /// The file of the MIDI that was being recorded is there but couldn't be read.
    MidiUnread,
    /// The plan is there but can't be read or is damaged, so which takes it names isn't known.
    Unreadable,
}

/// What [`recover_reporting`] couldn't bring back.
#[derive(Debug, Default)]
pub struct Recovered {
    /// The media that couldn't be loaded and the takes that couldn't be placed.
    pub missing: Vec<String>,
    /// Why a later recovery from the same autosave may still place what this one couldn't.
    pub keep_plan: Option<PlanKept>,
    /// What went wrong with each file of recorded MIDI of which some or all isn't in the session.
    pub midi_unread: Vec<String>,
    /// In how many places the MIDI that was placed lacks input that was dropped as it was
    /// recorded ([`crate::io::MidiTake::gaps`]).
    pub midi_gaps: usize,
    /// The inputs it was dropped on ([`crate::io::MidiTake::dropped`]).
    pub midi_dropped: crate::io::DroppedMidi,
}

impl Recovered {
    pub(crate) fn with_status(mut self) -> (Vec<String>, Option<PlanKept>) {
        self.missing.append(&mut self.midi_unread);
        (self.missing, self.keep_plan)
    }
}

/// Like [`recover`], also reporting whether a skipped managed take still needs
/// the original plan, and why. Its mount point can exist even while its drive is away, and the
/// drive can go between repairing a take and reading it to place it.
pub fn recover_with_status(e: &mut Engine, left: &Leftover) -> Result<(Vec<String>, Option<PlanKept>)> {
    recover_reporting(e, left).map(Recovered::with_status)
}

/// Like [`recover_with_status`], telling recorded MIDI that is lost or incomplete apart from
/// missing audio.
pub fn recover_reporting(e: &mut Engine, left: &Leftover) -> Result<Recovered> {
    claim(left)?.recover(e)
}

impl Claim {
    /// [`recover_reporting`] under the same lock through validation, reading the audio, and any replacement autosave.
    pub fn recover(&self, e: &mut Engine) -> Result<Recovered> {
        let left = self.selected.as_ref().ok_or_else(|| EngineError::Io("No recovery version selected".into()))?;
        let done = recover_with_reader(e, left, open_session_linked)?;
        left.mark_recovered();
        Ok(done)
    }

    /// Only replace a single, complete checkpoint once a fresh autosave holds all its audio.
    pub fn retire_replaced(self, e: &mut Engine, replacement: Option<Replacement>) -> bool {
        let Some(replacement) = replacement.filter(|r| r.active().is_some()) else { return false };
        let Some(left) = &self.selected else { return false };
        let removed = left.number == 1
            && left.earlier.is_empty()
            && matches!(&e.recovered, Some(Recovery::Complete(current)) if current == left)
            // A fresh autosave doesn't confirm a previous Save As. Keep the
            // pending confirmations with the original until a verified save.
            && std::fs::read_dir(&left.dir).is_ok_and(|mut entries| {
                entries.all(|entry| entry.is_ok_and(|entry| !entry.file_name().to_str().is_some_and(sync_marker)))
            })
            && left.independent(None, e.session())
            && self.discard();
        if removed {
            e.recovered = Some(Recovery::Replaced(replacement));
        }
        removed
    }
}

fn recover_with_reader(
    e: &mut Engine,
    left: &Leftover,
    read: impl FnOnce(&mut Engine, &Path, &Path, Option<&Path>) -> Result<Vec<String>>,
) -> Result<Recovered> {
    if let Some(u) = &left.unanswered {
        log::warn!("recovering “{}”: the plugin {} on {} didn't give its settings, so they may be out of date", left.name, u.plugin, u.track);
    }
    let mut r = Engine::default();
    r.set_src_quality(e.src_quality());
    #[cfg(any(unix, windows))]
    {
        r.set_media_catalog(e.media_catalog.clone());
        r.catalog_index = e.catalog_index.clone();
        r.defer_catalog = e.defer_catalog;
    }
    let plan = left.validated_plan()?;
    let folder = left.location();
    let session = folder.join(SESSION);
    let (links, saved_to, midi_held) = snapshot_links(&folder, left.origin.as_deref());
    let base = links.as_deref().unwrap_or(&session);
    let mut missing = read(&mut r, &session, base, saved_to.as_deref())?;
    let missing_sources = missing.len();
    let mut s = r.session().clone();
    let mut keep_plan = None;
    let stopped = plan.as_deref().is_some_and(plan_stopped);
    let unfinished = plan.and_then(|text| match serde_json::from_str(&text) {
        Ok(plan) => unfinished_takes(e, left, plan, base, &s, &mut missing, &mut keep_plan),
        Err(err) => {
            log::warn!("recovery couldn't read the plan of a recording, so its takes aren't placed: {err}");
            keep_plan = Some(PlanKept::Unreadable);
            None
        }
    });
    // A take that ends at a file recovery can't use went on after it: the user didn't stop its last pass here.
    let stopped = stopped && missing.len() == missing_sources;
    let origin = left.origin.clone().filter(|_| missing.is_empty() && keep_plan.is_none() && !left.requires_copy());
    // Undo past a Save As leaves the links in the folder saved in before: then no path is made one of the original's.
    let linked_from = links.as_deref().and_then(Path::parent);
    if let Some(home) = origin.as_deref().and_then(|o| Path::new(o).parent()).filter(|home| linked_from == Some(*home)) {
        for src in s.sources.iter_mut().filter(|src| !src.unsaved && !crate::io::linked(src)) {
            // A folder saved in before can lie inside this one: its audio keeps its full path, so
            // the next save copies it in.
            if let Ok(rel) = Path::new(&src.path).strip_prefix(home)
                && rel.starts_with("Audio Files")
            {
                src.path = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
            }
        }
    }
    // The paths still relative now are from the folder of the session file they were stored for:
    // saving takes them from there, not from the autosave's folder.
    if let Some(home) = linked_from {
        s.folder = Some(home.to_path_buf());
    }
    if origin.is_none()
        && let (Some(links), Some(saved_to)) = (&links, &saved_to)
    {
        follow_from_saved_to(&mut s, links, saved_to);
    }
    e.replace_session(Session::default());
    *e.session_mut() = s;
    e.renew_state_generations();
    e.path = origin;
    // Opened again without a save, that file plays its own sources: no new audio takes their names until then.
    e.recovered_over = e.path.as_deref().and_then(|own| match crate::io::sources_of(Path::new(own)) {
        Ok(sources) => Some(Arc::new(sources)),
        Err(err) => {
            log::warn!("recovery couldn't read which audio the saved session plays: {err}");
            None
        }
    });
    // The recovered work is not what the file at `path` holds, and the Undo that led to it is gone: no track ID is
    // known to be the file's own track (Revert drops copied track markers).
    e.id_floor = 0;
    e.file_seen = e.path.as_deref().and_then(|own| crate::io::held_by(Path::new(own)));
    // Nobody allowed this pass to cut an edit-locked clip: the choice of a pass run earlier in
    // this process is not its choice, and the plan stores none.
    e.over_edit_locked = crate::io::OverEditLocked::Keep;
    let mut with_audio = false;
    if let Some((plan, takes, placed)) = unfinished {
        let (clips, unread) = crate::io::place_recording_reporting(e, &plan, takes, &placed, stopped);
        with_audio = !clips.is_empty();
        // A take repaired on a drive that went away before it could be read is placed by recovering
        // again from the plan, once the drive is back.
        for unread in unread {
            if unread.managed {
                keep_plan.get_or_insert(PlanKept::Away);
            } else if unread.away {
                keep_plan.get_or_insert(PlanKept::SessionAway);
            }
            log::warn!("recovery skipped the take {}", unread.error);
            missing.push(unread.error);
        }
    }
    // Each pass goes over the ones before it, as it was recorded. The plan of the audio is as old as
    // the snapshot, so its takes are of the oldest pass that is in neither.
    let (mut midi_unread, mut midi_gaps, mut midi_dropped) = (Vec::new(), 0, crate::io::DroppedMidi::default());
    for pass in midi_log::read_passes(&left.dir, midi_held) {
        // A pass that couldn't be read is still the one the audio is of.
        let same_pass = std::mem::take(&mut with_audio);
        if let Some((plan, events, playhead)) = pass.take {
            let lost = pass.lost > 0;
            let take = crate::io::MidiTakeData { events: &events, sysex: &pass.sysex };
            let made = crate::io::place_midi_recording(e, &plan, &pass.tracks, take, playhead, lost, same_pass);
            midi_gaps += made.gaps + usize::from(lost);
            midi_dropped.merge(made.dropped, made.gaps);
            midi_dropped.unnamed |= lost;
        }
        if let Some(loss) = pass.loss {
            // Read again later, the file may give more of it; what is damaged in one that was read never will.
            if loss.retry {
                keep_plan.get_or_insert(PlanKept::MidiUnread);
            }
            log::warn!("recovery couldn't read all of the recorded MIDI: {}", loss.error);
            midi_unread.push(loss.error);
        }
    }
    e.protect_recovered_streams = true;
    // A drive can disappear after repair, before Stop places the take. Never
    // retire a history whose plan or missing media could still be recovered.
    if !missing.is_empty() || keep_plan.is_some() {
        e.path = None;
        // A pending or skipped take still needs the normal retry. A plan
        // whose takes were all placed doesn't prevent saving missing sources.
        if left.is_latest() && keep_plan.is_none() && missing.len() == missing_sources {
            e.recovered = Some(Recovery::MissingAudio(left.clone()));
        }
    } else if left.is_latest() && !midi_unread.is_empty() {
        // The rest of a damaged file of recorded MIDI won't be read later either, but it is never deleted.
        e.recovered = Some(Recovery::MissingAudio(left.clone()));
    } else if left.is_latest() {
        e.recovered = Some(Recovery::Complete(left.clone()));
    }
    Ok(Recovered { missing, keep_plan, midi_unread, midi_gaps, midi_dropped })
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

/// The takes of the recording `left` holds the plan of, repaired, minus those already in `s`
/// (a relative path in `s` is from `links`, the session file it was opened by).
/// A take that filled its first file goes on in the next ones ([`take_part`]): all of them are
/// taken, in order, up to the first that holds nothing. A file already in `s` (Stop placed it
/// before a later one couldn't be read) isn't repaired; when a later file of its take is taken,
/// so is it, and it is returned with the files already placed: it only holds its place in the
/// take, for the files after it to go where they were recorded. So does one after the last file taken,
/// for the take's length. A take file the plan names that
/// isn't a take SoundCraft recorded, in a folder it records into (for `e`, in its Media
/// Folders), is left untouched and added to `skipped`, and ends its take there. So does a Media
/// Folder that isn't available while its take's next part is looked for ([`next_part`]). For a
/// Media Folder take, `keep_plan` says why a later recovery may still place it ([`why_kept`]), and
/// for one in the session's folder whether it can ([`may_come_back`]); it stays empty when none can. A plan that can't be read is kept too ([`PlanKept::Unreadable`]).
/// When the plan's start lies beyond ±[`MAX_POSITION`], none of its takes is placed: each is added
/// to `skipped`, its file untouched, and `None` is returned.
fn unfinished_takes(
    e: &Engine,
    left: &Leftover,
    recording: SavedRecording,
    links: &Path,
    s: &Session,
    skipped: &mut Vec<String>,
    keep_plan: &mut Option<PlanKept>,
) -> Option<(Recording, Vec<(soundcraft_model::TrackId, PathBuf)>, Vec<(PathBuf, i64)>)> {
    let SavedRecording { plan, take_folders: listed } = recording;
    // A start off the timeline is a damaged plan: placing the takes at the nearest end instead
    // would overwrite what is there, so they are left where they are and reported.
    if !(-MAX_POSITION..=MAX_POSITION).contains(&plan.start) {
        for t in &plan.takes {
            let err = format!("{}: the recording's start {} is outside the timeline", t.path.display(), plan.start);
            log::warn!("recovery skipped the take {err}");
            skipped.push(err);
        }
        return None;
    }
    // How long a source with audio in the session is: of a file that was cut off since, as long as it was,
    // so that the rest of the take goes where it was recorded.
    let len = |src: &Source| s.pool.get(src.id).map(|audio| i64::try_from(crate::io::frames_to_save(src, audio)).unwrap_or(i64::MAX));
    // A path still relative is from the session file the recovery opened it by.
    let file = |src: &Source| {
        let path = crate::io::stored_path(&src.path, links).unwrap_or_else(|_| PathBuf::from(&src.path));
        present(std::fs::canonicalize(path), "resolving the path of a source media file")
    };
    let known: Vec<(PathBuf, i64)> = s.sources.iter().filter_map(|src| len(src).zip(file(src))).map(|(len, file)| (file, len)).collect();
    let (folders, media) = (take_folders(left, listed), media_folders(e));
    // How long the part of a take recorded at `path` is, if Stop placed it, unless that was undone or
    // the session has no audio for it. Its source may play from another file by now. After an Undo the
    // id can be another source's, even one of the same name: an import, say. So the source must be
    // that recording.
    let placed_by_stop = |path: &Path| {
        plan.placed.iter().filter(|done| done.path == path).find_map(|done| {
            let source = s.sources.iter().find(|src| src.id == done.source && crate::io::is_take(src, done))?;
            len(source)
        })
    };
    let (mut takes, mut placed) = (Vec::new(), Vec::new());
    for t in &plan.takes {
        // With automation roots in force, a plan anyone may have written names nothing outside
        // them, not even to look it up.
        if let (Err(why), Err(_)) = (crate::file_access::check_read(&t.path), crate::file_access::check_write(&t.path)) {
            skipped.push(why);
            continue;
        }
        let mut path = t.path.clone();
        // This take's files already in `s`, since the last one taken.
        let mut known_run = Vec::new();
        let first = takes.len();
        for n in 2.. {
            let (file, in_media) = take_file(&path);
            let here = || std::fs::canonicalize(&file).ok().and_then(|file| known.iter().find(|(known, _)| *known == file).map(|(_, len)| *len));
            if let Some(len) = placed_by_stop(&path).or_else(here) {
                known_run.push((path.clone(), len));
            } else {
                let folders = if in_media { &media } else { &folders };
                match repair_take(&path, &file, folders, t.channels, [s.sample_rate.hz(), plan.rate], true) {
                    Ok(frames) if frames > 0 => {
                        for done in known_run.drain(..) {
                            takes.push((t.track, done.0.clone()));
                            placed.push(done);
                        }
                        takes.push((t.track, path.clone()));
                    }
                    Ok(_) => break,
                    Err(err) => {
                        if in_media && keep_plan.is_none() && (drive_away(e, &file) || !deleted_from_connected_folder(&path, &file, &err)) {
                            *keep_plan = why_kept(e, &file, &media, &err);
                        }
                        if !in_media && err.kind() != std::io::ErrorKind::InvalidData && may_come_back(&path) {
                            keep_plan.get_or_insert(PlanKept::SessionAway);
                        }
                        log::warn!("recovery skipped the take {}: {err}", path.display());
                        skipped.push(format!("{}: {err}", path.display()));
                        break;
                    }
                }
            }
            let next = take_part(&t.path, n);
            // A part Stop placed is known, also when its file and the one before it are gone.
            let found = if placed_by_stop(&next).is_some() { Ok(true) } else { next_part(&next, &path, in_media) };
            match found {
                Ok(true) => path = next,
                // Nothing says whether the take goes on while the drive its session is on is away.
                Ok(false) if !in_media && may_come_back(&next) => {
                    keep_plan.get_or_insert(PlanKept::SessionAway);
                    log::warn!("recovery can't look for the take {}: its folder isn't available", next.display());
                    skipped.push(format!("{}: its folder isn't available", next.display()));
                    break;
                }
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
        // The take is as long as with those after the last one taken: a loop's last pass is kept by it.
        if takes.len() > first {
            for done in known_run {
                takes.push((t.track, done.0.clone()));
                placed.push(done);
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
        if drive_away(e, file) {
            return Some(PlanKept::Away);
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

/// Whether the take at `file` was recorded into a Media Folder whose drive is away, though a folder
/// may be left at its path, with other files in it.
fn drive_away(e: &Engine, file: &Path) -> bool {
    #[cfg(any(unix, windows))]
    if file.parent().is_some_and(|folder| e.media_catalog.drive_away(folder)) {
        return true;
    }
    let _ = (e, file);
    false
}

/// `err`, from repairing the take recorded at `path` (at `file` then), is that it isn't there while
/// its folder is connected and holds other files: the file was deleted, and no later recovery will
/// find it ([`crate::io::deleted_from_connected_folder`], which Stop asks too, so it doesn't keep
/// a plan for a take that recovery would give up).
fn deleted_from_connected_folder(path: &Path, file: &Path, err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::NotFound && crate::io::deleted_from_connected_folder(path, file)
}

/// The take file at `path`, in a session's own folder, couldn't be read, and may be later: once the
/// drive it is on is connected again, say. One missing from a folder that is there was deleted, or
/// kept nothing (Stop removes its file), and one that starts unlike any take the recorder writes
/// won't get better by waiting.
pub(crate) fn may_come_back(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => {
            let mut head = [0; 4];
            match std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)) {
                Ok(()) => matches!(&head, b"RIFF" | b"RF64"),
                Err(e) => e.kind() != std::io::ErrorKind::UnexpectedEof,
            }
        }
        Ok(_) => true,
        Err(_) => path.parent().is_none_or(|folder| std::fs::read_dir(folder).is_err()),
    }
}

#[cfg(test)]
thread_local! {
    /// A take file, the test's drive it is on, and where to move that drive just before Stop reads
    /// the file, once.
    static AWAY_AT_TAKE: std::cell::RefCell<Option<(PathBuf, PathBuf, PathBuf)>> = const { std::cell::RefCell::new(None) };
    /// Whether that drive goes only as the file is decoded, after its length was read.
    static AWAY_AT_DECODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A test's Media Folder and where to move it while recovery looks for the next part of a
    /// take, once: as a drive that goes away for that moment and is back before placement.
    static AWAY_FOR_NEXT_PART: std::cell::RefCell<Option<(PathBuf, PathBuf, bool)>> = const { std::cell::RefCell::new(None) };
}

/// The test's drive goes away ([`AWAY_AT_TAKE`]) if `take` is the file it waits for.
#[cfg(test)]
pub(crate) fn drive_goes_away_at(take: &Path, decoding: bool) {
    if AWAY_AT_DECODE.get() == decoding
        && let Some((_, drive, away)) = AWAY_AT_TAKE.with_borrow_mut(|at| at.take_if(|(waits_for, ..)| waits_for == take))
    {
        std::fs::rename(drive, away).expect("the test moves its drive away");
    }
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

/// The folder a recording that never finished in `left` most likely wrote its takes into: the first
/// its list ([`TAKE_FOLDERS`]) names, as a rename or Save As while it ran moves only where the next one goes.
pub fn takes_folder(left: &Leftover) -> PathBuf {
    let saved = left
        .validated_plan()
        .ok()
        .flatten()
        .filter(|_| left.number != 0)
        .and_then(|text| serde_json::from_str::<SavedRecording>(&text).ok()?.take_folders);
    let listed = listed_take_folders(&left.dir, saved).into_iter().next();
    listed.unwrap_or_else(|| take_folder(left.dir.parent().unwrap_or(&left.dir), &left.name, left.origin.as_deref()))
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

/// The folder a recording started in the session called `name` writes its takes into: the `Audio
/// Files` next to the session file `origin`, or, never saved, the one in its folder under the
/// autosave root.
fn take_folder(root: &Path, name: &str, origin: Option<&str>) -> PathBuf {
    origin.and_then(|o| Path::new(o).parent()).map_or_else(|| root.join(sanitize_name(name)), Path::to_path_buf).join("Audio Files")
}

/// The folders the autosave folder `dir`, of the session called `name` saved at `origin`, leads
/// recovery to for the takes of a recording: where that session would record now, and those its
/// list ([`TAKE_FOLDERS`]) names. A session never saved had its folder under the autosave root
/// without the `_` in front of a device's name (`AUX`) before [`sanitize_name`] put it there.
fn named_take_folders(dir: &Path, name: &str, origin: Option<&str>, listed: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    let mut folders = listed_take_folders(dir, listed);
    if let Some(root) = dir.parent() {
        folders.push(take_folder(root, name, None));
        folders.push(take_folder(root, name, origin));
        folders.push(root.join(name_part(name)).join("Audio Files"));
    }
    folders
}

/// Use the shared list only for plans written before folders were saved per checkpoint.
fn listed_take_folders(dir: &Path, listed: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    let mut folders = listed.unwrap_or_else(|| {
        std::fs::read_to_string(dir.join(TAKE_FOLDERS)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    });
    // Takes only ever go into a folder of this name: a damaged list opens no other to recovery.
    folders.retain(|d| d.file_name().is_some_and(|name| name == "Audio Files"));
    folders
}

/// The folders the takes of `left`'s recording can be in: where its session would record now, and
/// everywhere it has recorded into since that recording started.
fn take_folders(left: &Leftover, listed: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
    // Automation roots, when in force, hold for the folders of the list as for the origin (see `unheld`).
    let listed = listed.filter(|_| left.number != 0);
    let folders = named_take_folders(&left.dir, &left.name, left.origin.as_deref(), listed).into_iter();
    folders
        .filter(|d| crate::file_access::check_read(d).is_ok())
        .filter_map(|d| present(std::fs::canonicalize(d), "resolving the path of a take folder"))
        .collect()
}

/// Make the header of the take recorded at `path`, which is at `file` now, cover all the audio in
/// it, and cut the file to whole frames, dropping a partial last frame; returns its frames. The
/// recorder rewrites the header only every second, so a crash leaves up to a second uncovered.
/// A bus take uses the session rate and an input take uses the device rate.
/// Only a regular file in one of `folders` that starts with the header the recorder writes, and
/// that may be written where automation folders are in force, is touched. The header is put back
/// as it was should writing the new one fail. `sync`: whether to wait until the file is on disk;
/// Stop doesn't, as that waits for all the audio the system still holds for the file.
fn repair_take(path: &Path, file: &Path, folders: &[PathBuf], channels: usize, rates: [u32; 2], sync: bool) -> std::io::Result<u64> {
    let refuse = |why: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, why.to_string());
    // The file is rewritten: reading it isn't enough when automation folders are in force.
    crate::file_access::check_write(file).map_err(|why| std::io::Error::new(std::io::ErrorKind::PermissionDenied, why))?;
    if !std::fs::symlink_metadata(file)?.file_type().is_file() {
        return Err(refuse("not a regular file"));
    }
    let folder = file.parent().and_then(|d| present(std::fs::canonicalize(d), "resolving the folder of a take"));
    if !folder.is_some_and(|d| folders.contains(&d)) {
        return Err(refuse("not in a folder SoundCraft records into"));
    }
    // A WAV header holds no more channels than this: the plan is damaged.
    let channels = u16::try_from(channels).map_err(|_| refuse("not a take SoundCraft recorded"))?;
    let header = |rate, frames| take_header(path, rate, channels, frames);
    let block = u64::from(channels.max(1)) * 4;
    // As long at any rate.
    let expected = header(rates[0], 0)?;
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(file)?;
    let mut head = vec![0u8; expected.len()];
    // A file cut short before its header was whole is no take; a read that failed (its drive went
    // away) says nothing about the file, so it stays a failure a later recovery may get past.
    let rate = match std::io::Read::read_exact(&mut f, &mut head) {
        Ok(()) => rates.into_iter().find(|rate| is_take_header(&head, block, |frames| header(*rate, frames))),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => None,
        Err(e) => return Err(e),
    };
    let rate = rate.ok_or_else(|| refuse("not a take SoundCraft recorded"))?;
    let audio = f.metadata()?.len().saturating_sub(expected.len() as u64);
    let frames = audio / block;
    rewrite_header(&mut f, &head, &header(rate, frames)?)?;
    // Without the start of a frame it ends in.
    f.set_len(expected.len() as u64 + frames * block)?;
    if sync {
        craft_atomic::sync_file(&f)?;
    }
    Ok(frames)
}

/// Writes the header `new` over the start of `f`, which holds the header `old`. Should that fail
/// part-way, `old` is put back (as far as that can be), so the file still starts with a header
/// that recovery accepts and repairs.
fn rewrite_header<F: std::io::Write + std::io::Seek>(f: &mut F, old: &[u8], new: &[u8]) -> std::io::Result<()> {
    let put = |f: &mut F, header: &[u8]| f.seek(std::io::SeekFrom::Start(0)).and_then(|_| f.write_all(header));
    put(f, new).inspect_err(|_| {
        let _ = put(f, old);
    })
}

/// The same for a take at Stop (which doesn't wait for the disk), recorded at `path` and at `file` now, which reads as `frames` long:
/// only when the file holds more than its header says, because the last header couldn't be written.
pub(crate) fn cover_take(path: &Path, file: &Path, frames: u64, channels: usize, rate: u32) -> std::io::Result<()> {
    use std::io::Read as _;
    let first = take_header(path, rate, u16::try_from(channels).unwrap_or(u16::MAX), 0)?;
    let mut head = Vec::new();
    std::fs::File::open(file)?.take(first.len() as u64).read_to_end(&mut head)?;
    // The header a take starts with says 0 frames, but reads as one for all the audio after it. A
    // Media Folder goes by what it says.
    let frames = if head == first { 0 } else { frames };
    let audio = std::fs::metadata(file)?.len().saturating_sub(first.len() as u64);
    if audio / (channels.max(1) as u64).saturating_mul(4) <= frames {
        return Ok(());
    }
    let folder: Vec<PathBuf> = file.parent().and_then(|d| std::fs::canonicalize(d).ok()).into_iter().collect();
    repair_take(path, file, &folder, channels, [rate; 2], false).map(drop)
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
    data_len.filter(|n| block > 0 && n % block == 0).is_some_and(|n| match header(n / block) {
        Ok(written) => written == head,
        Err(err) => {
            log::warn!("take header: {err}");
            false
        }
    })
}

/// The kind of `err` and, when it has one, the OS error code: what a log line says about a failed
/// file operation without the path, which can hold a user's name, project or share.
fn os_error(err: &std::io::Error) -> String {
    match err.raw_os_error() {
        Some(code) => format!("{:?} (os error {code})", err.kind()),
        None => format!("{:?}", err.kind()),
    }
}

/// The value of `result`, or None when `operation` failed; a failure other than a missing file is
/// logged. A path under a plain file is missing too: a stray file in the autosave folder, such as a
/// `.DS_Store`, has no `lock` inside it, and that isn't worth a warning on every scan.
fn present<T>(result: std::io::Result<T>, operation: &str) -> Option<T> {
    match result {
        Ok(v) => Some(v),
        Err(err) if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => None,
        Err(err) => {
            log::warn!("autosave: {operation} failed: {}", os_error(&err));
            None
        }
    }
}

fn remove_file_logged(path: impl AsRef<Path>) -> bool {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("autosave: removing an autosave file failed: {}", os_error(&err));
        return false;
    }
    true
}

/// Delete only the recovery files that still belong to this offer.
pub fn discard(left: &Leftover) -> Result<()> {
    if matches!(left.dir.try_exists(), Ok(false)) {
        return Ok(());
    }
    let held = claim(left)?;
    held.remove()
}

fn discard_locked(left: &Leftover, lock: std::fs::File) -> Result<()> {
    Claim { dir: left.dir.clone(), lock, marker: left.marker(), selected: None }.remove()
}

// On SMB the deleted lock file can keep the folder nonempty until its handle closes.
// Without the lock we may only remove an empty folder, never any new contents.
fn finish_discard(dir: &Path, removed: std::io::Result<()>) -> Result<()> {
    let result = match removed {
        Err(err) if err.kind() == std::io::ErrorKind::DirectoryNotEmpty => std::fs::remove_dir(dir),
        other => other,
    };
    match result {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(io_error(dir, err)),
        _ => Ok(()),
    }
}

/// Whether the session just recovered from `left` lacks audio that may still be in its folder: a copy
/// there that couldn't be read. It can be the only one, so the folder must stay.
pub fn holds_unread_audio(e: &Engine, left: &Leftover) -> bool {
    let s = e.session();
    s.sources.iter().any(|src| {
        let file = Path::new(&src.path);
        file.starts_with(&left.dir) && s.pool.get(src.id).is_none() && !matches!(file.try_exists(), Ok(false))
    })
}

/// A leftover autosave held by this process, so no other one opens or deletes it.
pub struct Claim {
    dir: PathBuf,
    marker: &'static str,
    selected: Option<Leftover>,
    lock: std::fs::File,
}

/// Take `left` for as long as the claim lives; an error when it is gone or taken.
pub fn claim(left: &Leftover) -> Result<Claim> {
    // (`Claim::discard` deletes the session first)
    let claim = Claim::take(&left.dir).filter(|_| left.location().join(SESSION).is_file()).map(|mut c| {
        c.selected = Some(left.clone());
        c
    });
    claim.ok_or_else(|| EngineError::Io("this unsaved work is gone, or another SoundCraft is recovering it".into()))
}

impl Claim {
    fn take(dir: &Path) -> Option<Claim> {
        // A link to a folder is no autosave: clearing it would delete the files of the other folder.
        if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return None;
        }
        let (lock, marker) = lock_unheld(dir)?;
        Some(Claim { dir: dir.to_owned(), lock, marker, selected: None })
    }

    /// Delete the autosave; `false` when some of it is still there: with its session it is offered
    /// again, without it a later cleanup ([`sweep`]) tries again. The folder an agent's session made in
    /// its write root goes with the last one in it.
    pub fn discard(self) -> bool {
        self.remove().is_ok()
    }

    /// Like [`Self::discard`], saying why some of it is still there.
    pub fn remove(self) -> Result<()> {
        let Claim { dir, lock, marker, selected } = self;
        if let Some(left) = selected {
            left.current_contents().ok_or_else(|| EngineError::Io("The backup has changed or contains other files.".into()))?;
        }
        if !clear_locked(&dir, &lock, marker) {
            return Err(EngineError::Io("The backup could not be completely removed.".into()));
        }
        drop(lock);
        finish_discard(&dir, std::fs::remove_dir(&dir))?;
        if let Some(root) = dir.parent() {
            remove_if_unused(root);
        }
        Ok(())
    }
}

fn clear_locked(dir: &Path, lock: &std::fs::File, marker: &'static str) -> bool {
    let Some(folder) = Folder::open(dir, lock, marker) else { return false };
    // A session that can't be deleted keeps the audio it plays.
    folder.mark_discarded();
    if !folder.remove(SESSION) {
        folder.remove(DISCARDED);
        return false;
    }
    // Remove the marker last, while the lock is held. A writer waiting
    // on the old lock must not publish in the folder we are clearing.
    folder.clear() && folder.remove(DISCARDED) && folder.remove(marker)
}

/// Emptying a claimed autosave folder.
mod folder {
    use super::{DISCARDED, SESSION};
    use std::fs::File;
    use std::path::Path;

    /// A claimed autosave folder while it is emptied. It is the folder its lock file is in, and stays that
    /// one until this is dropped, whatever its path leads to by then.
    pub(super) struct Folder(imp::Folder);

    impl Folder {
        /// The folder at `dir`; `None` when that isn't the one `lock` was taken in.
        pub(super) fn open(dir: &Path, lock: &File, marker: &'static str) -> Option<Folder> {
            imp::Folder::open(dir, lock, marker).map(Folder)
        }

        /// Delete the file `name`; `false` when it is still there.
        pub(super) fn remove(&self, name: &str) -> bool {
            self.0.remove(name)
        }

        /// Say that the folder is being deleted, so a deletion that is cut off is finished later. Without
        /// room for the file, a cut-off one leaves the folder.
        pub(super) fn mark_discarded(&self) {
            self.0.create(DISCARDED);
        }

        /// Delete all that is in the folder but its lock file and [`DISCARDED`]; `false` when some of it
        /// is still there.
        pub(super) fn clear(&self) -> bool {
            self.0.clear()
        }
    }

    /// Everything goes through the opened folder, never through a path.
    #[cfg(unix)]
    mod imp {
        use super::{DISCARDED, File, Path, SESSION};
        use crate::file_access;
        use rustix::fs::{AtFlags, CWD, Dir, Mode, OFlags, fstat, openat, statat, unlinkat};
        use rustix::io::Errno;
        use std::ffi::CStr;
        use std::os::fd::{AsFd, OwnedFd};

        pub(super) struct Folder(OwnedFd, &'static str);

        impl Folder {
            pub(super) fn open(dir: &Path, lock: &File, marker: &'static str) -> Option<Folder> {
                let folder = open_within_roots(dir)?;
                let (held, found) = (fstat(lock).ok()?, statat(&folder, marker, AtFlags::SYMLINK_NOFOLLOW).ok()?);
                (held.st_dev == found.st_dev && held.st_ino == found.st_ino).then_some(Folder(folder, marker))
            }

            pub(super) fn remove(&self, name: &str) -> bool {
                matches!(unlinkat(&self.0, name, AtFlags::empty()), Ok(()) | Err(Errno::NOENT))
            }

            pub(super) fn clear(&self) -> bool {
                clear(&self.0, &[self.1, DISCARDED])
            }

            pub(super) fn create(&self, name: &str) {
                let new = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
                let _ = openat(&self.0, name, new, Mode::RUSR | Mode::WUSR);
            }
        }

        /// Open `dir`; with automation roots in force, only one inside them, going down from the root
        /// without following a link.
        fn open_within_roots(dir: &Path) -> Option<OwnedFd> {
            let Some(roots) = file_access::current().filter(|r| !r.is_local()) else {
                return openat(CWD, dir, FOLDER, Mode::empty()).ok();
            };
            let real = std::fs::canonicalize(dir).ok()?;
            file_access::check_write_canonical(&real).ok()?;
            // (the outermost root: one inside another could be replaced)
            let root = roots.write_folders().filter(|r| real.starts_with(r)).min_by_key(|r| r.components().count())?;
            let mut folder = openat(CWD, root, FOLDER, Mode::empty()).ok()?;
            for name in real.strip_prefix(root).ok()? {
                folder = openat(&folder, name, FOLDER, Mode::empty()).ok()?;
            }
            Some(folder)
        }

        // (a link is not opened, and neither is anything that isn't a folder)
        const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

        fn clear(folder: impl AsFd, keep: &[&str]) -> bool {
            // All names first: deleting while the folder is read may skip some.
            let Ok(names) =
                Dir::read_from(&folder).and_then(|entries| entries.map(|e| Ok(e?.file_name().to_owned())).collect::<Result<Vec<_>, Errno>>())
            else {
                return false;
            };
            let mut cleared = true;
            for name in names {
                if name.as_bytes() == b"." || name.as_bytes() == b".." || keep.iter().any(|k| k.as_bytes() == name.as_bytes()) {
                    continue;
                }
                cleared &= remove_entry(&folder, &name);
            }
            cleared
        }

        /// Delete `name` in `folder`, with all that is in it when it is a folder. A link is deleted, not followed.
        fn remove_entry(folder: impl AsFd, name: &CStr) -> bool {
            let gone = match openat(&folder, name, FOLDER, Mode::empty()) {
                Ok(inner) => {
                    // A checkpoint whose document survives needs all its
                    // metadata for the next sweep to verify its checksum.
                    if !matches!(unlinkat(&inner, SESSION, AtFlags::empty()), Ok(()) | Err(Errno::NOENT)) || !clear(&inner, &[SESSION]) {
                        return false;
                    }
                    unlinkat(&folder, name, AtFlags::REMOVEDIR)
                }
                // (an empty folder goes even when it can't be opened)
                Err(_) => unlinkat(&folder, name, AtFlags::empty()).or_else(|_| unlinkat(&folder, name, AtFlags::REMOVEDIR)),
            };
            matches!(gone, Ok(()) | Err(Errno::NOENT))
        }
    }

    /// Everything goes by path, which on Windows keeps leading to the same folder while a file in it is held.
    #[cfg(not(unix))]
    mod imp {
        use super::{DISCARDED, File, Path, SESSION};
        use std::path::PathBuf;

        pub(super) struct Folder {
            marker: &'static str,
            dir: PathBuf,
            #[cfg(windows)]
            held: Held,
        }

        impl Folder {
            #[cfg(windows)]
            pub(super) fn open(dir: &Path, lock: &File, marker: &'static str) -> Option<Folder> {
                // The path without links: the folders in it are the ones `held` keeps. The way to the
                // folder may have one (a person's folders can be on another drive), the folder is none.
                let name = std::fs::canonicalize(dir.parent()?).ok()?.join(dir.file_name()?);
                let dir = std::fs::canonicalize(dir).ok().filter(|real| *real == name)?;
                let held = Held::new(&dir)?;
                let same = held.is_in(&dir) && is_at(lock, &dir.join(marker)) && held.is_in(&dir);
                (same && crate::file_access::check_write_canonical(&dir).is_ok()).then_some(Folder { dir, held, marker })
            }

            /// The browser has no other program that could change `dir`.
            #[cfg(not(windows))]
            pub(super) fn open(dir: &Path, _: &File, marker: &'static str) -> Option<Folder> {
                Some(Folder { dir: dir.to_owned(), marker })
            }

            pub(super) fn remove(&self, name: &str) -> bool {
                let path = self.dir.join(name);
                let _ = std::fs::remove_file(&path);
                matches!(std::fs::symlink_metadata(&path), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
            }

            pub(super) fn clear(&self) -> bool {
                let Ok(entries) = std::fs::read_dir(&self.dir) else { return false };
                let mut cleared = true;
                for entry in entries {
                    let Ok(entry) = entry else { return false };
                    if entry.file_name() == self.marker || entry.file_name() == DISCARDED || self.keeps(&entry.file_name()) {
                        continue;
                    }
                    let path = entry.path();
                    if entry.file_name().to_str().is_some_and(|s| s.starts_with("version-") || s.starts_with(".pending-"))
                        && entry.file_type().is_ok_and(|t| t.is_dir())
                    {
                        cleared &= clear_checkpoint(&path);
                        continue;
                    }
                    // (a link is deleted, not followed; Windows deletes one to a folder as a folder)
                    let gone = match entry.file_type() {
                        Ok(t) if t.is_dir() => std::fs::remove_dir_all(&path),
                        _ => std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)),
                    };
                    cleared &= gone.is_ok();
                }
                cleared
            }

            pub(super) fn create(&self, name: &str) {
                let _ = std::fs::OpenOptions::new().write(true).create_new(true).open(self.dir.join(name));
            }

            #[cfg(windows)]
            fn keeps(&self, name: &std::ffi::OsStr) -> bool {
                self.held.name == *name
            }

            #[cfg(not(windows))]
            fn keeps(&self, _: &std::ffi::OsStr) -> bool {
                false
            }
        }

        /// Preserve the checksum and everything it covers until the document
        /// is gone. Checkpoints contain only files, never subdirectories.
        fn clear_checkpoint(dir: &Path) -> bool {
            #[cfg(windows)]
            let pinned = {
                use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
                use winsafe::co;
                // Open the folder itself without following a junction, and
                // deny renames while removing files through its path.
                let flags = co::FILE_FLAG::BACKUP_SEMANTICS | co::FILE_FLAG::OPEN_REPARSE_POINT;
                let Ok(file) = File::options().read(true).share_mode(co::FILE_SHARE::READ.raw()).custom_flags(flags.raw()).open(dir) else {
                    return false;
                };
                let Ok(meta) = file.metadata() else { return false };
                if !meta.is_dir() || meta.file_attributes() & co::FILE_ATTRIBUTE::REPARSE_POINT.raw() != 0 {
                    return false;
                }
                file
            };
            let document = dir.join(SESSION);
            let _ = std::fs::remove_file(&document);
            if !matches!(std::fs::symlink_metadata(&document), Err(err) if err.kind() == std::io::ErrorKind::NotFound) {
                return false;
            }
            let Ok(entries) = std::fs::read_dir(dir) else { return false };
            for entry in entries {
                let Ok(entry) = entry else { return false };
                if entry.file_name() == SESSION || std::fs::remove_file(entry.path()).is_err() {
                    return false;
                }
            }
            #[cfg(windows)]
            drop(pinned);
            std::fs::remove_dir(dir).is_ok()
        }

        /// A file of our own in the folder. Nobody else can delete it, so the folder is never empty, and
        /// Windows neither renames it nor turns it into a link. The file goes when it is closed.
        #[cfg(windows)]
        struct Held {
            name: std::ffi::OsString,
            file: File,
        }

        #[cfg(windows)]
        impl Held {
            fn new(dir: &Path) -> Option<Held> {
                use std::os::windows::fs::OpenOptionsExt;
                const DELETE: u32 = 0x0001_0000;
                const FILE_SHARE_READ: u32 = 0x1;
                const FILE_SHARE_WRITE: u32 = 0x2;
                const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
                // A power cut can leave one behind, which `clear` then deletes: take the next name.
                (0..100).find_map(|n| {
                    let name = std::ffi::OsString::from(format!("clearing-{}-{n}", std::process::id()));
                    // (no FILE_SHARE_DELETE: that is what keeps it)
                    let file = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .access_mode(DELETE)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
                        .open(dir.join(&name))
                        .ok()?;
                    Some(Held { name, file })
                })
            }

            /// The file is in `dir`, with no link on the way.
            fn is_in(&self, dir: &Path) -> bool {
                let path = dir.join(&self.name);
                is_at(&self.file, &path) && std::fs::canonicalize(&path).is_ok_and(|real| real == path) && is_at(&self.file, &path)
            }
        }

        #[cfg(windows)]
        fn is_at(file: &File, path: &Path) -> bool {
            use same_file::Handle;
            let held = file.try_clone().and_then(Handle::from_file);
            // (compared while both are open)
            matches!((held, Handle::from_path(path)), (Ok(held), Ok(found)) if held == found)
        }
    }
}

/// The autosave folder of a session confined to automation roots, in one of its write roots.
pub const AGENT_FOLDER: &str = "SoundCraft Autosave";

/// Delete the [`AGENT_FOLDER`] `root` when nothing is in it; any other autosave folder stays.
pub(crate) fn remove_if_unused(root: &Path) {
    if root.file_name().is_some_and(|n| n == AGENT_FOLDER) {
        // (fails, as it should, while anything is in it)
        let _ = std::fs::remove_dir(root);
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

#[cfg(test)]
fn write_new_copy(path: &Path, bytes: &[u8]) -> std::io::Result<CopyStamp> {
    write_copy_with(path, |file| file.write_all(bytes).and_then(|()| craft_atomic::sync_file(file)))
}

/// Write a new recovery WAV and remember the metadata of the file actually written,
/// not that of a replacement opened later. Never truncate a file at this name.
fn write_copy_with(path: &Path, write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>) -> std::io::Result<CopyStamp> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    if let Err(err) = write(&mut f) {
        let stamp = f.metadata().ok().and_then(|m| CopyStamp::from_metadata(&m));
        drop(f);
        if let Some(stamp) = stamp {
            stamp.remove_if_unchanged(path);
        }
        return Err(err);
    }
    finish_copy(path, f, |file| file.metadata().ok().and_then(|m| CopyStamp::from_metadata(&m)))
}

// A copy without a stamp can neither be reused nor retired. Fail the snapshot
// so the writer retains the previous one and retries the latest edit.
fn finish_copy(_path: &Path, file: std::fs::File, stamp: impl FnOnce(&std::fs::File) -> Option<CopyStamp>) -> std::io::Result<CopyStamp> {
    if let Some(stamp) = stamp(&file) {
        return Ok(stamp);
    }
    #[cfg(any(unix, windows))]
    if let Ok(written) = same_file::Handle::from_file(file)
        && std::fs::symlink_metadata(_path).is_ok_and(|m| m.is_file())
        && same_file::Handle::from_path(_path).is_ok_and(|current| current == written)
    {
        let _ = std::fs::remove_file(_path);
    }
    Err(std::io::Error::other("cannot verify autosave audio copy"))
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut f = std::fs::File::create_new(path)?;
    let result = f.write_all(bytes).and_then(|()| craft_atomic::sync_file(&f));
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

mod midi_log {
    //! The MIDI of a record pass, written into the autosave folder while it is played. The notes only
    //! become clips when the pass stops, so until then this file is all a crash would leave of them.
    //!
    //! One JSON value per line, appended as they come in: the [`MidiRecording`], then a
    //! `[at, device, status, data1, data2, echo, arrived]` for each event and a bare number for the playhead. Between them a
    //! `{"lost", "looped"}` when either changed and a `{"inputs", "spans"}` ([`MidiTakeTracks`]) when tracks went in or out
    //! of record, before the events of the same write; the last of each counts. Each SysEx message is a
    //! `{"place", "sysex"}` before the event that names its place, its bytes in hex. A
    //! crash can cut the last line short; everything before it still counts.
    //!
    //! Each pass has a file of its own, by its number, until a session with its clips is written.

    use super::{io_error, write_atomically};
    use crate::io::{MAX_MIDI_TAKE_EVENTS, MidiRecording, MidiTakeEvent, MidiTakeTracks};
    use crate::{EngineError, Result};
    use soundcraft_time::{MAX_POSITION, Range, Samples};
    use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// A pass's file is this, its number and [`FILE_END`].
    const FILE: &str = "midi-recording-";
    const FILE_END: &str = ".jsonl";
    /// While nothing is played, the playhead is written this often.
    const PLAYHEAD: Duration = Duration::from_millis(100);
    /// What was written reaches the disk itself, for a power cut, at most this often.
    const SYNC: Duration = Duration::from_secs(1);
    /// One more event than a take keeps: placing the take tells from it that it was cut.
    const MOST: usize = MAX_MIDI_TAKE_EVENTS + 1;
    /// After a failed write, the next one is tried this much later.
    const RETRY: Duration = Duration::from_secs(1);

    /// A line after the first.
    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(untagged)]
    enum Line {
        Event(Samples, u8, u8, u8, u8, bool, i64),
        Playhead(Samples),
        /// [`super::Autosaver::midi_state`].
        State {
            lost: u64,
            looped: Option<Range>,
        },
        /// [`super::Autosaver::midi_tracks`].
        Tracks(MidiTakeTracks),
        /// [`super::Autosaver::midi_sysex`].
        Sysex {
            place: u16,
            sysex: String,
        },
    }

    /// The SysEx message that `hex` says, whole.
    fn sysex_of(hex: &str) -> Option<Vec<u8>> {
        let byte = |two: &[u8]| u8::from_str_radix(std::str::from_utf8(two).ok()?, 16).ok();
        let message = hex.as_bytes().chunks(2).map(byte).collect::<Option<Vec<u8>>>()?;
        let whole = matches!(&message[..], [0xF0, data @ .., 0xF7] if data.iter().all(|b| *b < 0x80));
        whole.then_some(message)
    }

    fn file(dir: &Path, number: u64) -> PathBuf {
        dir.join(format!("{FILE}{number}{FILE_END}"))
    }

    /// The MIDI of a record pass, for the writer thread.
    pub(super) struct MidiLog {
        pub(super) number: u64,
        plan: MidiRecording,
        /// Events that never reached this thread. Their number says nothing of where they were.
        lost: u64,
        /// `lost` or the loop in `plan` isn't what the file says.
        changed: bool,
        /// The tracks that record it, once some went in or out of record.
        tracks: Option<MidiTakeTracks>,
        /// `tracks` isn't what the file says.
        tracks_changed: bool,
        /// Each with when it arrived.
        events: Vec<(MidiTakeEvent, i64)>,
        /// The SysEx messages among them, by the place an event names.
        pub(super) sysex: Vec<Vec<u8>>,
        /// How many of `sysex` are in the file.
        sysex_written: usize,
        playhead: Samples,
        /// How many of `events` are in the open folder, and how long that makes the file; `None`
        /// before the file is started there.
        written: Option<(usize, u64)>,
        last: Option<Instant>,
        synced: Option<Instant>,
        /// Why the last write failed.
        pub(super) failed: Option<String>,
        /// The pass stopped and its clips are in the session.
        pub(super) placed: bool,
        /// The session with those clips is the next one to write: the file goes once it is.
        pub(super) ended: bool,
    }

    impl MidiLog {
        pub(super) fn new(number: u64, plan: MidiRecording) -> MidiLog {
            MidiLog {
                number,
                playhead: plan.start,
                plan,
                lost: 0,
                changed: false,
                tracks: None,
                tracks_changed: false,
                events: Vec::new(),
                sysex: Vec::new(),
                sysex_written: 0,
                written: None,
                last: None,
                synced: None,
                failed: None,
                placed: false,
                ended: false,
            }
        }

        pub(super) fn add(&mut self, events: &[MidiTakeEvent], arrived: &[i64], playhead: Samples) {
            let room = MOST.saturating_sub(self.events.len());
            let arrived = arrived.iter().copied().chain(std::iter::repeat(0));
            self.events.extend(events.iter().copied().zip(arrived).take(room));
            self.playhead = playhead;
        }

        pub(super) fn set_state(&mut self, lost: u64, looped: Option<Range>) {
            self.changed |= (self.lost, self.plan.looped) != (lost, looped);
            (self.lost, self.plan.looped) = (lost, looped);
        }

        pub(super) fn set_tracks(&mut self, tracks: MidiTakeTracks) {
            self.tracks = Some(tracks);
            self.tracks_changed = true;
        }

        /// The pass stopped: the next write takes in where, and leaves nothing of it off the disk itself.
        pub(super) fn place(&mut self) {
            self.placed = true;
            (self.last, self.synced) = (None, None);
        }

        /// How long until a write that failed is tried again (`None`: none failed).
        pub(super) fn retry_in(&self) -> Option<Duration> {
            self.failed.as_ref().map(|_| self.last.map_or(Duration::ZERO, |t| RETRY.saturating_sub(t.elapsed())))
        }

        /// The folder it was written into is gone: the next one gets all of it.
        pub(super) fn left_folder(&mut self) {
            self.written = None;
            self.failed = None;
        }

        /// Bring the file in `dir` up to date. After a failure (a full disk) it is tried again
        /// every [`RETRY`], and what is in the file already stays.
        pub(super) fn write(&mut self, dir: &Path) -> Result<()> {
            let new = self.events.get(self.written.map_or(0, |(events, _)| events)..).unwrap_or_default();
            let sysex_written = self.written.map_or(0, |_| self.sysex_written);
            let since = self.last.map(|t| t.elapsed());
            // A stopped pass is done after one more write that worked.
            let up_to_date = if self.placed { since.is_some() && self.failed.is_none() } else { since.is_some_and(|t| t < PLAYHEAD) };
            let idle = self.written.is_some() && new.is_empty() && !self.changed && !self.tracks_changed && up_to_date;
            if idle || (self.failed.is_some() && since.is_some_and(|t| t < RETRY)) {
                return Ok(());
            }
            let mut text = String::new();
            let mut line = |l: serde_json::Result<String>| l.map(|l| text.extend([l.as_str(), "\n"]));
            let mut lines = || -> serde_json::Result<()> {
                if self.written.is_none() {
                    line(serde_json::to_string(&self.plan))?;
                }
                if self.changed || (self.written.is_none() && self.lost > 0) {
                    line(serde_json::to_string(&Line::State { lost: self.lost, looped: self.plan.looped }))?;
                }
                if let Some(tracks) = self.tracks.as_ref().filter(|_| self.tracks_changed || self.written.is_none()) {
                    line(serde_json::to_string(tracks))?;
                }
                for (place, message) in (0..=u16::MAX).zip(&self.sysex).skip(sysex_written) {
                    let sysex = message.iter().map(|b| format!("{b:02X}")).collect();
                    line(serde_json::to_string(&Line::Sysex { place, sysex }))?;
                }
                for (e, arrived) in new {
                    line(serde_json::to_string(&Line::Event(e.at, e.device, e.status, e.data1, e.data2, e.echo, *arrived)))?;
                }
                line(serde_json::to_string(&Line::Playhead(self.playhead)))
            };
            lines().map_err(|e| EngineError::Io(e.to_string()))?;
            let path = file(dir, self.number);
            let sync = self.synced.is_none_or(|t| t.elapsed() >= SYNC);
            let written = match self.written {
                Some((_, len)) => append(&path, len, text.as_bytes(), sync).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        self.written = None;
                    }
                    io_error(&path, e)
                }),
                None => write_atomically(&path, text.as_bytes()),
            };
            self.failed = written.as_ref().err().map(ToString::to_string);
            if written.is_ok() {
                if sync || self.written.is_none() {
                    self.synced = Some(Instant::now());
                }
                let len = self.written.map_or(0, |(_, len)| len);
                self.written = Some((self.events.len(), len.saturating_add(text.len() as u64)));
                self.sysex_written = self.sysex.len();
                self.changed = false;
                self.tracks_changed = false;
            }
            self.last = Some(Instant::now());
            written
        }
    }

    /// Add `text` to the file, of which the first `len` bytes are good: a write that failed may
    /// have left half a line after them. With `sync` all of it is on the disk before this returns.
    fn append(path: &Path, len: u64, text: &[u8], sync: bool) -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new().write(true).open(path)?;
        f.set_len(len)?;
        f.seek(SeekFrom::Start(len))?;
        f.write_all(text)?;
        if sync { f.sync_data() } else { Ok(()) }
    }

    /// Delete the file of the pass `number`, if there is one.
    pub(super) fn remove(dir: &Path, number: u64) -> Result<()> {
        let path = file(dir, number);
        match std::fs::remove_file(&path) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(io_error(&path, err)),
            _ => Ok(()),
        }
    }

    /// What each pass was recording, what was played, and where the playhead got to.
    pub(super) type Take = (MidiRecording, Vec<MidiTakeEvent>, Samples);

    /// A pass as far as its file could be read.
    pub(super) struct Pass {
        pub(super) take: Option<Take>,
        /// The tracks that recorded it, settled for the events of `take`.
        pub(super) tracks: MidiTakeTracks,
        /// The SysEx messages the events of `take` name; one that couldn't be read is empty.
        pub(super) sysex: Vec<Vec<u8>>,
        /// How many events of it were lost while it was recorded, with no mark among the events.
        pub(super) lost: u64,
        /// Why that isn't all the file holds. A last line that a crash cut short is no loss.
        pub(super) loss: Option<Loss>,
    }

    pub(super) struct Loss {
        pub(super) error: String,
        /// The file couldn't be read now, which says nothing about what is in it.
        pub(super) retry: bool,
    }

    /// The number of the pass whose file is called `name`.
    fn pass_number(name: &str) -> Option<u64> {
        name.strip_prefix(FILE)?.strip_suffix(FILE_END)?.parse().ok()
    }

    /// Whether `name` is that of a pass's file, or of one a crash left before it was complete.
    pub(super) fn is_file_name(name: &str) -> bool {
        pass_number(name).is_some() || name.strip_prefix(FILE).and_then(|n| n.strip_suffix(".tmp")).is_some_and(|n| n.parse::<u64>().is_ok())
    }

    /// Whether the autosave folder `dir` may hold MIDI of a pass after the pass `held`.
    pub(super) fn any(dir: &Path, held: u64) -> bool {
        std::fs::read_dir(dir)
            .is_ok_and(|mut files| files.any(|f| f.is_ok_and(|f| f.file_name().to_str().and_then(pass_number).is_some_and(|n| n > held))))
    }

    /// The MIDI passes after the pass `held` in the autosave folder `dir`, oldest first.
    pub(super) fn read_passes(dir: &Path, held: u64) -> Vec<Pass> {
        let number = |f: std::fs::DirEntry| pass_number(f.file_name().to_str()?);
        let listed = std::fs::read_dir(dir).and_then(Iterator::collect::<std::io::Result<Vec<_>>>);
        let files = match listed {
            Ok(files) => files,
            Err(err) => {
                return vec![Pass { take: None, tracks: MidiTakeTracks::default(), sysex: Vec::new(), lost: 0, loss: Some(unread(dir, &err)) }];
            }
        };
        let mut passes: Vec<u64> = files.into_iter().filter_map(number).filter(|&n| n > held).collect();
        passes.sort_unstable();
        passes.into_iter().map(|n| read_pass(&file(dir, n))).collect()
    }

    #[cfg(test)]
    pub(super) fn read(dir: &Path, held: u64) -> Vec<Take> {
        read_passes(dir, held).into_iter().filter_map(|p| p.take).collect()
    }

    fn unread(path: &Path, err: &std::io::Error) -> Loss {
        Loss { error: format!("{}: {err}", path.display()), retry: true }
    }

    fn read_pass(path: &Path) -> Pass {
        let damaged = |what: &str| Some(Loss { error: format!("{}: {what}", path.display()), retry: false });
        let mut file = match std::fs::File::open(path) {
            Ok(file) => BufReader::new(file),
            Err(err) => return Pass { take: None, tracks: MidiTakeTracks::default(), sysex: Vec::new(), lost: 0, loss: Some(unread(path, &err)) },
        };
        let mut loss = None;
        // A last line without its end was cut short, and may still read as a (wrong) number. After a power cut there can
        // be zeros where the last lines belong: those are lost.
        let mut next_line = |loss: &mut Option<Loss>| {
            let mut line = Vec::new();
            match file.read_until(b'\n', &mut line) {
                Ok(_) => {
                    let text = String::from_utf8_lossy(&line);
                    if matches!(text, std::borrow::Cow::Owned(_)) {
                        *loss = damaged("there are bytes in it that aren't text");
                    }
                    let line = text.into_owned();
                    if line.contains('\0') {
                        *loss = damaged("there are zeros in it");
                    }
                    line.ends_with('\n').then_some(line)
                }
                Err(err) => {
                    *loss = Some(unread(path, &err));
                    None
                }
            }
        };
        let Some(mut plan) = next_line(&mut loss).and_then(|l| serde_json::from_str::<MidiRecording>(&l).ok()) else {
            let mut loss = loss.or_else(|| damaged("it doesn't say what was being recorded"));
            // Without it nothing says where the notes go, but they are there: the file isn't thrown away.
            if next_line(&mut None).is_some()
                && let Some(loss) = &mut loss
            {
                loss.retry = true;
            }
            return Pass { take: None, tracks: MidiTakeTracks::default(), sysex: Vec::new(), lost: 0, loss };
        };
        let on_timeline = |at: &Samples| (-MAX_POSITION..=MAX_POSITION).contains(at);
        // The punch after a pre-roll to an insertion point has no end.
        let punch_end = plan.punch.map(|r| r.end).filter(|&end| end != Samples::MAX);
        if ![Some(plan.start), plan.punch.map(|r| r.start), punch_end, plan.looped.map(|r| r.start), plan.looped.map(|r| r.end)]
            .iter()
            .flatten()
            .all(on_timeline)
        {
            return Pass {
                take: None,
                tracks: MidiTakeTracks::default(),
                sysex: Vec::new(),
                lost: 0,
                loss: damaged("the take is outside the timeline"),
            };
        }
        let (mut events, mut arrivals, mut playhead, mut lost) = (Vec::new(), Vec::new(), plan.start, 0);
        let mut tracks = MidiTakeTracks::new(plan.inputs.clone(), Vec::new());
        let mut messages: Vec<Vec<u8>> = Vec::new();
        while let Some(line) = next_line(&mut loss) {
            match serde_json::from_str::<Line>(&line) {
                // (no more than this is written, and placing the take tells that it was cut)
                Ok(Line::Event(..)) if events.len() >= MOST => break,
                Ok(Line::Event(at, device, status, data1, data2, echo, arrived)) if on_timeline(&at) => {
                    // The next round: the playhead noted before it says nothing about this one.
                    if let (MidiTakeEvent::WRAP, Some(l)) = (status, plan.looped) {
                        playhead = l.start;
                    }
                    events.push(MidiTakeEvent { at, device, status, data1, data2, echo });
                    arrivals.push(arrived);
                }
                Ok(Line::Tracks(now)) => tracks = now,
                Ok(Line::Sysex { place, sysex }) => match sysex_of(&sysex) {
                    Some(message) => {
                        let place = usize::from(place);
                        messages.resize(messages.len().max(place + 1), Vec::new());
                        messages[place] = message;
                    }
                    None => loss = damaged("a SysEx message in it is damaged"),
                },
                Ok(Line::Playhead(at)) if on_timeline(&at) => playhead = at,
                Ok(Line::State { lost: now, looped }) if looped.is_none_or(|l| on_timeline(&l.start) && on_timeline(&l.end)) => {
                    (lost, plan.looped) = (now, looped);
                }
                // What comes after it was recorded as well.
                _ => loss = damaged("a line in it is damaged"),
            }
        }
        tracks.settle(&events, &arrivals, lost > 0);
        Pass { take: Some((plan, events, playhead)), tracks, sysex: messages, lost, loss }
    }
}

#[cfg(test)]
mod tests_folder;

#[cfg(test)]
mod tests {
    // Even a fresh lock must have stable FAT file identity.
    #[cfg(target_os = "macos")]
    #[test]
    fn initial_and_repaired_locks_have_storage_before_remount() {
        let root = tempfile::tempdir().unwrap();
        let mut active = Autosave::create(root.path(), "FAT volume").unwrap();
        let lock = active.dir.join(LOCK);
        assert_eq!(std::fs::read(&lock).unwrap(), b"1");
        std::fs::remove_file(&lock).unwrap();
        assert!(active.ensure_locked().unwrap());
        assert_eq!(std::fs::read(&lock).unwrap(), b"1");
        assert!(Claim::take(&active.dir).is_none());
    }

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
        e.execute("mix.volume", &json!({"tracks": [track.0], "db": -6.0})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        e.execute("mix.input_monitor", &json!({"tracks": [track.0], "value": true})).unwrap();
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

    /// The session open before, or another one recovered, can have the same plugin in the same slot of the same track.
    #[test]
    fn a_recovered_session_gives_each_of_its_plugin_slots_a_generation_not_seen_before() {
        let root = folder("plugin-slot-recovery");
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "sampler"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Keys", "plugin": "gain", "slot": 2})).unwrap();
        let track = e.session().tracks[0].id;
        let mut autosave = Autosave::create(&root, "Plugins").unwrap();
        autosave.write(e.session(), None, None).unwrap();
        drop(autosave);
        let left = leftovers(&root);
        let mut seen = std::collections::HashSet::new();
        for _ in 0..3 {
            for slot in [2, soundcraft_mix::INSTRUMENT_SLOT] {
                assert!(seen.insert((slot, e.state_generation(track, slot))), "slot {slot} goes on with the last session's instance");
            }
            recover(&mut e, &left[0]).unwrap();
        }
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

    // These tests need a burst, where rotation retires the oldest checkpoint first.
    // Slow disk writes can otherwise span enough time to keep it as a restore point.
    fn burst(root: &Path) -> Autosave {
        let mut writer = Autosave::create(root, "Song").unwrap();
        writer.history.fixed_elapsed = Some(0);
        writer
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
    fn long_multibyte_names_leave_room_for_the_copy_number_and_suffix() {
        let root = tempfile::tempdir().unwrap();
        let name = "\u{97f3}".repeat(120);
        let mut writer = Autosave::create(root.path(), &name).unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        record(&mut e, -0.5);
        for src in &mut e.session_mut().sources {
            src.name.clone_from(&name);
        }
        writer.write(e.session(), None, None).unwrap();
        let audio = writer.dir.join("Audio Files");
        drop(writer);
        let copies: Vec<_> = std::fs::read_dir(audio).unwrap().map(|f| f.unwrap().file_name()).collect();
        for n in [1, 2] {
            assert!(copies.iter().any(|name| name.to_string_lossy().ends_with(&format!(" {n}.autosave.wav"))));
        }
        let left = leftovers(root.path()).remove(0);
        recover(&mut e, &left).unwrap();
        assert_eq!(levels(&e), [0.5, -0.5]);
    }

    #[test]
    fn interrupted_discard_recognizes_fitted_multibyte_copy_names() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        record(&mut e, -0.5);
        // The next character after the space won't fit before the suffix.
        let note = "\u{97f3}";
        e.session_mut().sources[0].name = format!("{} {}", note.repeat(79), note.repeat(20));
        e.session_mut().sources[1].name = ". . take".into();
        writer.write(e.session(), None, None).unwrap();
        let dir = writer.dir.clone();
        drop(writer);
        let audio = dir.join("Audio Files");
        assert_eq!(std::fs::read_dir(&audio).unwrap().count(), 2);
        assert!(Leftover::discard_remnant(&audio, "Audio Files"));
        // Discard removed the document but stopped before deleting the WAVs.
        std::fs::write(dir.join(DISCARDED), "").unwrap();
        std::fs::remove_file(dir.join(SESSION)).unwrap();
        sweep(root.path());
        assert!(!dir.exists());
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

    /// A recovery that has its session's file notices when another copy saves there before it does.
    #[test]
    fn a_recovery_does_not_replace_what_is_saved_to_its_file_later() {
        let dir = Gone(folder("autosave-saved-after"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave"));
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(r.path.as_deref(), path.to_str());
        std::fs::write(&path, b"another copy's work").unwrap();
        assert!(r.execute("session.save", &serde_json::json!({})).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"another copy's work");
    }

    #[cfg(unix)]
    #[test]
    fn guarded_publication_hides_an_unlocked_file_and_refuses_to_replace_it() {
        let root = tempfile::tempdir().unwrap();
        let mut active = Autosave::create(root.path(), "Open").unwrap();
        active.write(&Session::default(), None, None).unwrap();
        let dir = active.dir.clone();
        drop(active);
        let guard = std::fs::File::open(&dir).unwrap();
        guard.try_lock().unwrap();
        assert!(leftovers(root.path()).is_empty());
        drop(guard);
        assert_eq!(leftovers(root.path()).len(), 1);
        let lock = dir.join(LOCK);
        std::fs::write(&lock, b"foreign").unwrap();
        assert!(Autosave::create_under_guard(&dir, &same_file::Handle::from_path(&dir).unwrap()).is_err());
        assert_eq!(std::fs::read(&lock).unwrap(), b"foreign");
        std::fs::remove_file(&lock).unwrap();
        let held = Autosave::create_under_guard(&dir, &same_file::Handle::from_path(&dir).unwrap()).unwrap();
        #[cfg(target_os = "macos")]
        assert!(held.metadata().unwrap().len() > 0);
        assert!(leftovers(root.path()).is_empty());
        drop(held);
        assert_eq!(leftovers(root.path()).len(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_different_volume_cannot_reacquire_a_lock_even_if_the_device_number_matches() {
        let root = tempfile::tempdir().unwrap();
        let mut active = Autosave::create(root.path(), "Open").unwrap();
        active.lock.as_ref().unwrap().as_file().unlock().unwrap();
        active.volume = Some("another-volume".into());
        assert!(active.relock_after_remount().is_err());
        assert!(lock_unheld(&active.dir).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn remount_reacquires_only_the_original_uncontended_lock() {
        let root = tempfile::tempdir().unwrap();
        let mut active = Autosave::create(root.path(), "Open").unwrap();
        active.write(&Session::default(), None, None).unwrap();
        let path = active.dir.join(LOCK);
        // Model loss of the kernel lock while retaining the cached file identity.
        active.lock.as_ref().unwrap().as_file().unlock().unwrap();
        let other = std::fs::File::open(&path).unwrap();
        other.try_lock().unwrap();
        assert!(active.relock_after_remount().is_err());
        drop(other);
        active.relock_after_remount().unwrap();
        assert!(leftovers(root.path()).is_empty());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"another owner").unwrap();
        assert!(active.relock_after_remount().is_err());
        active.discard();
        assert_eq!(std::fs::read(&path).unwrap(), b"another owner");
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_write_after_a_verified_remount_refreshes_the_replacement_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut folder = Autosave::create(root.path(), "Open").unwrap();
        folder.write(&Session::default(), None, None).unwrap();
        let path = folder.dir.canonicalize().unwrap();
        // Model the state after relocking the original folder on a new device.
        // Its lock and directory are current, but the published handle is stale.
        Arc::get_mut(&mut folder.active).unwrap().1 = same_file::Handle::from_path(root.path()).unwrap();
        let published = Arc::new(Mutex::new(Published { folder: Arc::downgrade(&folder.active), ..Published::default() }));
        let replacement = Replacement { published: Arc::downgrade(&published), epoch: 0 };
        assert!(replacement.active().is_none());
        let mut writer = Writer {
            published,
            root: root.path().to_owned(),
            failure: Arc::default(),
            worked: Arc::default(),
            received: 1,
            saved: Arc::default(),
            folder: Some(folder),
            previous: Vec::new(),
            pending: Some(Snapshot {
                session: Arc::new(Session { name: "After remount".into(), ..Session::default() }),
                origin: None,
                recording: None,
                unanswered: None,
            }),
            again: false,
            take_folders: Vec::new(),
            midi: Vec::new(),
            midi_passes: 0,
            midi_held: 0,
            midi_stale: Vec::new(),
            last: None,
            written: Ok(()),
            answer_time: ANSWER_TIME,
            reading: None,
            owed_note: None,
            retry_time: RETRY,
            retry: None,
        };
        writer.write_pending();
        writer.written.as_ref().unwrap();
        assert!(replacement.active().is_some_and(|active| active.0 == path));
        assert!(inside_active_folder(&path));
        drop(writer);
        assert!(!inside_active_folder(&path));
    }

    #[cfg(windows)]
    #[test]
    fn a_repair_refuses_a_different_windows_folder_before_staging() {
        let root = tempfile::tempdir().unwrap();
        let a = Autosave::create(root.path(), "Open").unwrap();
        // Present a different folder at the point after the ownership check.
        let replacement = root.path().join("replacement");
        std::fs::create_dir(&replacement).unwrap();
        assert!(Autosave::new_lock(&replacement, &a.directory).is_err());
        assert!(std::fs::read_dir(&replacement).unwrap().next().is_none());
        assert!(a.check_lock().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_repair_cannot_publish_into_a_replacement_folder() {
        let root = tempfile::tempdir().unwrap();
        let a = Autosave::create(root.path(), "Open").unwrap();
        let original = root.path().join("moved");
        std::fs::remove_file(a.dir.join(LOCK)).unwrap();
        std::fs::rename(&a.dir, &original).unwrap();
        std::fs::create_dir(&a.dir).unwrap();
        let _held = Autosave::new_lock(&a.dir, &a.directory).unwrap();
        assert!(original.join(LOCK).is_file());
        assert!(!a.dir.join(LOCK).exists());
    }

    #[cfg(unix)]
    #[test]
    fn scanners_never_find_a_live_snapshot_while_its_lock_is_repaired() {
        let dir = Gone(folder("repair-scan"));
        let root = dir.0.join("Autosave");
        let mut active = Autosave::create(&root, "Open").unwrap();
        active.write(&Session::default(), None, None).unwrap();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    start.wait();
                    for _ in 0..400 {
                        assert!(leftovers(&root).is_empty());
                    }
                });
            }
            start.wait();
            for _ in 0..128 {
                std::fs::remove_file(active.dir.join(LOCK)).unwrap();
                assert!(active.ensure_locked().unwrap());
                assert!(active.check_lock().unwrap());
            }
        });
        drop(active);
        assert_eq!(leftovers(&root).len(), 1);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_foreign_replacement_lock_blocks_writes_and_discard() {
        let dir = Gone(folder("foreign-lock"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let previous = std::fs::read(active.join(SESSION)).unwrap();
        std::fs::remove_file(active.join(LOCK)).unwrap();
        let other = std::fs::File::create_new(active.join(LOCK)).unwrap();
        other.try_lock().unwrap();
        assert!(Autosave::new_lock(&active, &same_file::Handle::from_path(&active).unwrap()).is_err(), "an existing lock cannot be overwritten");
        e.session_mut().comments = "must wait".into();
        saver.write(e.session_arc(), None, None);
        assert!(saver.flush().is_err());
        assert_eq!(std::fs::read(active.join(SESSION)).unwrap(), previous);
        drop(other);
        assert!(saver.flush().is_err(), "even an unlocked replacement is not ours");
        saver.close(false);
        saver.flush().unwrap();
        assert_eq!(std::fs::read(active.join(SESSION)).unwrap(), previous);
    }

    #[test]
    fn a_failed_snapshot_write_retries_on_flush_and_a_failed_keep_is_reported() {
        let dir = Gone(folder("retry-snapshot"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let block = active.join(SESSION).with_extension("tmp");
        std::fs::create_dir(&block).unwrap();
        e.session_mut().comments = "retry".into();
        saver.write(e.session_arc(), None, None);
        assert!(saver.flush().is_err());
        std::fs::remove_dir(&block).unwrap();
        saver.flush().unwrap();
        std::fs::create_dir(&block).unwrap();
        e.session_mut().comments = "cannot save".into();
        saver.write(e.session_arc(), None, None);
        saver.close(true);
        assert!(saver.flush().is_err());
        // The retry reached the flat session. The last edit could not
        // replace it, but its numbered checkpoint was already durable.
        let mut flat = Engine::default();
        open_session(&mut flat, active.join(SESSION)).unwrap();
        assert_eq!(flat.session().comments, "retry");
        let newest = leftovers(&root).remove(0);
        let mut latest = Engine::default();
        recover(&mut latest, &newest).unwrap();
        assert_eq!(latest.session().comments, "cannot save");
        let mut recovered = Engine::default();
        recover(&mut recovered, &newest.earlier()[0]).unwrap();
        assert_eq!(recovered.session().comments, "retry");
    }

    #[test]
    fn a_failed_final_checkpoint_keeps_the_last_successful_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let flat = active.join(SESSION);
        let previous = active.join("previous");
        let block = || {
            std::fs::rename(&flat, &previous).unwrap();
            std::fs::create_dir(&flat).unwrap();
        };
        let unblock = || {
            std::fs::remove_dir(&flat).unwrap();
            std::fs::rename(&previous, &flat).unwrap();
        };
        block();
        e.session_mut().comments = "retry".into();
        saver.write(e.session_arc(), None, None);
        assert!(saver.flush().is_err());
        unblock();
        saver.flush().unwrap();
        block();
        e.session_mut().comments = "cannot save".into();
        saver.write(e.session_arc(), None, None);
        saver.close(true);
        assert!(saver.flush().is_err());
        unblock();
        let mut recovered = Engine::default();
        recover(&mut recovered, &leftovers(&root)[0]).unwrap();
        assert_eq!(recovered.session().comments, "retry");
    }

    #[cfg(unix)]
    #[test]
    fn refused_predecessor_cleanup_is_retried_on_discard() {
        let dir = Gone(folder("retry-old"));
        let root = dir.0.join("Autosave");
        let away = dir.0.join("Away");
        let mut e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let old = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(&old, &away).unwrap();
        e.session_mut().name = "Second".into();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        std::fs::rename(&away, &old).unwrap();
        std::fs::rename(old.join(LOCK), old.join("held")).unwrap();
        std::fs::write(old.join(LOCK), b"other owner").unwrap();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        assert!(old.join(SESSION).is_file());
        std::fs::remove_file(old.join(LOCK)).unwrap();
        std::fs::rename(old.join("held"), old.join(LOCK)).unwrap();
        saver.close(false);
        saver.flush().unwrap();
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    // Simulating this outage requires renaming a directory with an open lock file.
    #[cfg(unix)]
    #[test]
    fn flush_retries_the_newest_snapshot_after_the_root_returns() {
        let dir = Gone(folder("retry-root"));
        let root = dir.0.join("Autosave");
        let away = dir.0.join("Away");
        let mut e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        std::fs::rename(&root, &away).unwrap();
        std::fs::write(&root, b"unavailable").unwrap();
        for text in ["first", "latest"] {
            e.session_mut().comments = text.into();
            saver.write(e.session_arc(), None, None);
            assert!(saver.flush().is_err());
        }
        std::fs::remove_file(&root).unwrap();
        std::fs::rename(away, &root).unwrap();
        saver.flush().unwrap();
        drop(saver);
        let mut recovered = Engine::default();
        recover(&mut recovered, &leftovers(&root)[0]).unwrap();
        assert_eq!(recovered.session().comments, "latest");
    }

    #[test]
    fn losing_only_the_lock_keeps_the_same_recovery_folder_until_discard() {
        let dir = Gone(folder("lost-lock"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(active.join(LOCK)).unwrap();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        assert!(active.join(LOCK).is_file());
        assert!(leftovers(&root).is_empty());
        saver.close(false);
        saver.flush().unwrap();
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    // Simulating this outage requires renaming a directory with an open lock file.
    #[cfg(unix)]
    #[test]
    fn a_returned_predecessor_is_still_owned_after_a_successful_replacement() {
        let dir = Gone(folder("returning-predecessor"));
        let root = dir.0.join("Autosave");
        let away = dir.0.join("Away");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let old = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(&old, &away).unwrap();
        e.session_mut().name = "New name".into();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        std::fs::rename(&away, &old).unwrap();
        assert!(leftovers(&root).is_empty());
        saver.close(false);
        saver.flush().unwrap();
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    // Simulating this outage requires renaming a directory with an open lock file.
    #[cfg(unix)]
    #[test]
    fn a_temporarily_unavailable_root_keeps_cleanup_ownership() {
        let dir = Gone(folder("lost-root"));
        let root = dir.0.join("Autosave");
        let away = dir.0.join("Away");
        let e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        std::fs::rename(&root, &away).unwrap();
        std::fs::write(&root, b"unavailable").unwrap();
        saver.write(e.session_arc(), None, None);
        assert!(saver.flush().is_err());
        std::fs::remove_file(&root).unwrap();
        std::fs::rename(away, &root).unwrap();
        saver.close(false);
        saver.flush().unwrap();
        assert!(leftovers(&root).is_empty());
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 0);
    }

    // Simulating this outage requires renaming a directory with an open lock file.
    #[cfg(unix)]
    #[test]
    fn a_replacement_directory_at_the_old_name_is_left_alone() {
        let dir = Gone(folder("replaced-root"));
        let root = dir.0.join("Autosave");
        let e = Engine::default();
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::rename(&active, dir.0.join("Away")).unwrap();
        std::fs::create_dir(&active).unwrap();
        std::fs::write(active.join(SESSION), b"unrelated").unwrap();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        saver.close(false);
        saver.flush().unwrap();
        assert_eq!(std::fs::read(active.join(SESSION)).unwrap(), b"unrelated");
        assert!(!active.join(LOCK).exists());
    }

    #[test]
    fn a_deleted_autosave_directory_is_discoverable_after_the_next_write() {
        let dir = Gone(folder("autosave-folder-gone"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let saver = Autosaver::new(root.clone());
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        let active = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let recovery = Recovery::Replaced(saver.replacement());
        let base = dir.0.canonicalize().unwrap();
        let project = base.join("New");
        assert_eq!(recovery.pending_parents(&base, Path::new("New")).unwrap(), std::slice::from_ref(&base));
        std::fs::create_dir(&project).unwrap();
        std::fs::remove_dir_all(active).unwrap();
        e.session_mut().comments = "after deletion".into();
        saver.write(e.session_arc(), None, None);
        saver.flush().unwrap();
        assert_eq!(recovery.pending_parents(&project, Path::new("")).unwrap(), [base]);
        assert!(leftovers(&root).is_empty());
        drop(saver);
        assert!(recovery.pending_parents(&project, Path::new("")).is_err());
        let left = leftovers(&root);
        assert_eq!(left.len(), 1);
        let mut recovered = Engine::default();
        assert!(recover(&mut recovered, &left[0]).unwrap().is_empty());
        assert_eq!(levels(&recovered), [0.5]);
        assert_eq!(recovered.session().comments, "after deletion");
    }

    #[test]
    fn a_replaced_wave_survives_rotation_and_writer_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut saver = Autosave::create(dir.path(), "Song").unwrap();
        saver.write(e.session(), None, None).unwrap();
        let wave = std::fs::read_dir(saver.dir.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
        let replacement = craft_audio::encode(
            &AudioBuffer { sample_rate: 48_000, channels: vec![vec![-0.25; 4_800]] },
            &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32),
        )
        .unwrap();
        std::fs::write(&wave, &replacement).unwrap();
        backdate(&wave);
        for n in 0..14 {
            e.session_mut().comments = format!("New edit {n}");
            saver.write(e.session(), None, None).unwrap();
        }
        assert_eq!(std::fs::read(&wave).unwrap(), replacement);
        saver.discard();
        assert_eq!(std::fs::read(&wave).unwrap(), replacement);
    }

    /// If a recovery WAV disappears or is replaced before the next autosave, that write must
    /// name a fresh copy of the original audio, even while the live pooled buffer is unchanged.
    #[test]
    fn autosave_rebuilds_an_externally_changed_or_missing_copy() {
        let dir = Gone(folder("autosave-changed-copy"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let stored_path = |a: &Autosave| {
            let mut r = Engine::default();
            open_session(&mut r, a.dir.join(SESSION)).unwrap();
            PathBuf::from(&r.session().sources[0].path)
        };
        let first = stored_path(&a);
        a.write(e.session(), None, None).unwrap();
        assert_eq!(stored_path(&a), first, "unchanged recovery WAV is still reused");
        // Even a conflicting newly selected name is not owned by the autosaver.
        let occupied = first.with_file_name(format!("{} {}.autosave.wav", sanitize_name(&e.session().sources[0].name), a.next));
        std::fs::write(&occupied, b"other file").unwrap();
        let replacement = craft_audio::encode(
            &AudioBuffer { sample_rate: 48_000, channels: vec![vec![-0.25; 4_800]] },
            &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32),
        )
        .unwrap();
        std::fs::write(&first, replacement).unwrap();
        backdate(&first);
        a.write(e.session(), None, None).unwrap();
        let second = stored_path(&a);
        assert_ne!(first, second, "changed WAV must not be reused");
        assert_eq!(std::fs::read(&occupied).unwrap(), b"other file");
        std::fs::remove_file(&second).unwrap();
        a.write(e.session(), None, None).unwrap();
        assert_ne!(stored_path(&a), second, "missing WAV must not be reused");
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5]);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn missing_copy_stamp_aborts_without_removing_a_replacement() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("take.wav");
        let file = std::fs::File::create_new(&path).unwrap();
        assert!(finish_copy(&path, file, |_| None).is_err());
        assert!(!path.exists());
        let file = std::fs::File::create_new(root.path().join("moved")).unwrap();
        std::fs::write(&path, b"other").unwrap();
        assert!(finish_copy(&path, file, |_| None).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"other");
    }

    #[test]
    fn cleanup_removes_unchanged_copies_but_keeps_replacements() {
        let dir = Gone(folder("autosave-copy-cleanup"));
        std::fs::create_dir(&dir.0).unwrap();
        let unchanged = dir.0.join("unchanged.wav");
        let changed = dir.0.join("changed.wav");
        let unchanged_stamp = write_new_copy(&unchanged, b"copy").unwrap();
        let changed_stamp = write_new_copy(&changed, b"copy").unwrap();
        // Replace a completed copy before its cleanup, as can happen while a later copy fails.
        std::fs::remove_file(&changed).unwrap();
        std::fs::write(&changed, b"replacement").unwrap();
        unchanged_stamp.remove_if_unchanged(&unchanged);
        changed_stamp.remove_if_unchanged(&changed);
        assert!(!unchanged.exists());
        assert_eq!(std::fs::read(&changed).unwrap(), b"replacement");
    }

    /// Undo past a Save As goes back to a session whose paths mean the folder saved in before. A file
    /// of the same name in the new folder holds other audio, so it isn't the one to recover.
    #[test]
    fn a_session_undone_past_a_save_as_recovers_its_own_audio() {
        let dir = Gone(folder("autosave-undone-save-as"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        record(&mut e, -0.25);
        crate::io::save_session(&mut e, &dir.0.join("First/Song.scraft").to_string_lossy()).unwrap();
        let before = e.session_arc();
        e.session_mut().sources.remove(0);
        e.push_undo("Clear Unused", before);
        let second = dir.0.join("Second/Song.scraft");
        crate::io::save_session(&mut e, &second.to_string_lossy()).unwrap();
        backdate(&second);
        e.undo();
        assert_eq!(levels(&e), [0.5, -0.25]);

        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&dir.0.join("Autosave"))[0]).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5, -0.25]);
    }

    /// A folder saved in before can be one that full paths aren't followed into (a network share other
    /// than the origin's; here a reserved device name). Its audio comes back all the same.
    #[test]
    fn a_session_undone_to_a_folder_full_paths_are_refused_for_keeps_its_audio() {
        let dir = Gone(folder("autosave-undone-refused"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &dir.0.join("COM0/Song.scraft").to_string_lossy()).unwrap();
        let before = e.session_arc();
        e.session_mut().comments = "an edit".into();
        e.push_undo("Edit", before);
        let second = dir.0.join("Second/Song.scraft");
        crate::io::save_session(&mut e, &second.to_string_lossy()).unwrap();
        backdate(&second);
        e.undo();

        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &left).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5]);
        // Saved again, the audio is in the new session's own folder.
        let third = dir.0.join("Third/Song.scraft");
        crate::io::save_session(&mut r, &third.to_string_lossy()).unwrap();
        std::fs::remove_dir_all(dir.0.join("COM0")).unwrap();
        let mut again = Engine::default();
        assert_eq!(crate::io::open_session(&mut again, &third).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&again), [0.5]);
    }

    /// Undo past a Save As to a network share leaves the folder on this computer, while links and
    /// movies are still on the share. Recovery refuses them only where the session file saved to
    /// would too: Windows follows that share, the other systems open no share path. (The share
    /// here doesn't exist.)
    #[test]
    fn recovery_after_an_undo_past_save_as_follows_the_share_saved_to() {
        let dir = Gone(folder("autosave-undone-share-link"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &dir.0.join("Old/Song.scraft").to_string_lossy()).unwrap();
        let src = &mut e.session_mut().sources[0];
        src.path = r"\\localhost\soundcraft-no-share\linked.wav".into();
        src.reference.external = true;
        let id = SourceId(e.session_mut().alloc());
        e.session_mut().videos.push(soundcraft_model::VideoSource {
            id,
            name: "movie".into(),
            path: r"\\localhost\soundcraft-no-share\movie.mov".into(),
            width: 0,
            height: 0,
            frame_rate: 0.0,
            duration: 0.0,
            codec: String::new(),
            offline: None,
        });
        let saved_to = r"\\localhost\soundcraft-no-share\Song.scraft";
        e.path = Some(saved_to.into());

        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let mut r = Engine::default();
        let missing = recover(&mut r, &leftovers(&dir.0.join("Autosave"))[0]).unwrap();
        assert_eq!(missing.len(), 2, "{missing:?}");
        let refused = missing.iter().any(|m| m.contains("another computer"));
        let there = crate::io::stored_path(r"\\localhost\soundcraft-no-share\movie.mov", Path::new(saved_to));
        assert_eq!(refused, there.is_err(), "{missing:?}");

        // The session file can't be checked, so the recovery has none: another crash before it is
        // saved must still follow the share.
        assert_eq!(r.path, None);
        let mut a = Autosave::create(&dir.0.join("Again"), "Song").unwrap();
        a.write(r.session(), None, None).unwrap();
        drop(a);
        let mut again = Engine::default();
        let missing = recover(&mut again, &leftovers(&dir.0.join("Again"))[0]).unwrap();
        assert_eq!(missing.len(), 2, "{missing:?}");
        assert_eq!(missing.iter().any(|m| m.contains("another computer")), there.is_err(), "{missing:?}");
    }

    /// The song's own audio on the share saved to before goes along to the new share as a copy, so a link there
    /// is followed. Audio that was missing can't be copied: it is only found again from the folder it has.
    /// (Only Windows opens a path on a share.)
    #[cfg(windows)]
    #[test]
    fn missing_audio_keeps_the_folder_it_is_found_from() {
        for missing in [false, true] {
            let mut e = Engine::default();
            record(&mut e, 0.5);
            record(&mut e, -0.25);
            let s = e.session_mut();
            s.sources[0].path = r"\\localhost\old\Audio Files\take.wav".into();
            s.sources[1].path = r"\\localhost\new\linked.wav".into();
            s.sources[1].reference.external = true;
            if missing {
                s.pool.remove(s.sources[0].id);
            }
            let old = Path::new(r"\\localhost\old");
            s.folder = Some(old.to_path_buf());
            follow_from_saved_to(s, &old.join("Song.scraft"), Path::new(r"\\localhost\new\Song.scraft"));
            assert_eq!(s.folder.as_deref() == Some(old), missing);
        }
    }

    /// A write stopped between replacing the origin and the snapshot leaves the later origin beside
    /// the earlier snapshot, which is still recovered by the session files it was written for.
    #[test]
    fn an_interrupted_write_keeps_the_snapshots_session_files() {
        let dir = Gone(folder("autosave-interrupted-session-files"));
        let file = |name: &str| dir.0.join(name).join("Song.scraft").to_string_lossy().into_owned();
        let (first, later) = (file("First"), file("Later"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), Some(&first), None).unwrap();
        let snapshot = std::fs::read(a.dir.join(SESSION)).unwrap();
        e.session_mut().comments = "an edit".into();
        a.write(e.session(), Some(&later), None).unwrap();
        std::fs::write(a.dir.join(SESSION), &snapshot).unwrap();
        let (links, saved_to, _) = snapshot_links(&a.dir, Some(&later));
        assert_eq!((links, saved_to), (Some(PathBuf::from(&first)), Some(PathBuf::from(&first))));

        // Another save replaces both flat anchors. The first checkpoint must
        // still resolve its relative paths from the original project.
        e.session_mut().comments = "another edit".into();
        a.write(e.session(), Some(&later), None).unwrap();
        drop(a);
        let latest = leftovers(&dir.0.join("Autosave")).remove(0);
        let first_edit = latest.earlier().last().unwrap();
        let mut restored = Engine::default();
        recover(&mut restored, first_edit).unwrap();
        assert_eq!(restored.session().folder.as_deref(), Path::new(&first).parent());
        std::fs::write(first_edit.location().join(LINKS), "[]").unwrap();
        assert!(recover(&mut restored, first_edit).is_err());
    }

    /// The folder saved in before can lie inside the new one. The recovered session, saved again,
    /// has its audio in its own `Audio Files`, so the old folder can go.
    #[test]
    fn a_session_undone_past_a_save_as_to_the_folder_above_keeps_its_audio() {
        let dir = Gone(folder("autosave-undone-to-above"));
        let old = dir.0.join("Film/Old");
        let above = dir.0.join("Film/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &old.join("Song.scraft").to_string_lossy()).unwrap();
        let before = e.session_arc();
        e.session_mut().comments = "an edit".into();
        e.push_undo("Edit", before);
        crate::io::save_session(&mut e, &above.to_string_lossy()).unwrap();
        backdate(&above);
        e.undo();

        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let mut r = Engine::default();
        recover(&mut r, &left).unwrap();
        crate::io::save_session(&mut r, &above.to_string_lossy()).unwrap();

        std::fs::remove_dir_all(&old).unwrap();
        let mut again = Engine::default();
        assert_eq!(open_session(&mut again, &above).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&again), [0.5]);
    }

    /// Audio away on a drive during a crash is found again once the drive is back, also after the
    /// recovered session was saved.
    #[test]
    fn a_recovered_session_saved_while_audio_is_missing_still_names_it() {
        let dir = Gone(folder("autosave-missing-saved"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        record(&mut e, -0.25);
        e.session_mut().sources[1].name = "Audio 1_02".into();
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop(a);
        let (audio, away) = (dir.0.join("Song/Audio Files"), dir.0.join("Away"));
        std::fs::rename(&audio, &away).unwrap();

        let left = leftovers(&dir.0.join("Autosave")).remove(0);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &left).unwrap().len(), 1, "the saved take is away");
        assert!(crate::io::save_session(&mut r, path.join("Blocked.scraft").to_str().unwrap()).is_err());
        assert!(leftovers(&dir.0.join("Autosave")).contains(&left));
        crate::io::save_session(&mut r, &path.to_string_lossy()).unwrap();
        assert!(leftovers(&dir.0.join("Autosave")).is_empty());
        assert!(left.location().join(SESSION).is_file());
        discard(&left).unwrap();
        for f in std::fs::read_dir(&away).unwrap().flatten() {
            std::fs::rename(f.path(), audio.join(f.file_name())).unwrap();
        }
        let mut again = Engine::default();
        assert_eq!(open_session(&mut again, &path).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&again), [0.5, -0.25]);
    }

    /// The song on disk plays a file that is missing, and the recovered work no longer does. Until a save, that song
    /// can still be opened again: new audio with the missing file's name would play in its clips.
    #[test]
    fn new_audio_after_a_recovery_never_takes_the_name_of_a_file_the_song_on_disk_misses() {
        let dir = Gone(folder("autosave-missing-in-song"));
        let path = dir.0.join("Song/Song.scraft");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        backdate(&path);
        let s = e.session_mut();
        s.sources.clear();
        s.tracks[0].playlist_mut().unwrap().clips.clear();
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        drop((a, e));
        std::fs::remove_file(dir.0.join("Song/Audio Files/Audio 1_01.wav")).unwrap();

        let mut r = Engine::default();
        assert!(recover(&mut r, &leftovers(&dir.0.join("Autosave")).remove(0)).unwrap().is_empty());
        assert!(r.path.is_some() && r.session().sources.is_empty());
        let track = r.session().tracks[0].id;
        r.execute("mix.record_arm", &serde_json::json!({"tracks": [track.0], "value": true})).unwrap();
        let taken = |e: &Engine| {
            let import = crate::io::LargeImport::for_session(e, None).unwrap().named.contains("audio 1_01.wav");
            let take = crate::io::plan_takes(e, &dir.0, 1).unwrap().remove(0).2;
            (import, take.file_name().unwrap() != "Audio 1_01.wav")
        };
        assert_eq!(taken(&r), (true, true));
        crate::io::save_session(&mut r, &path.to_string_lossy()).unwrap();
        assert_eq!(taken(&r), (false, false), "no session names the file any more");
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

    #[cfg(any(unix, windows))]
    #[test]
    fn recovered_bounce_preserves_the_original_relative_recording() {
        use serde_json::json;
        use soundcraft_model::FileFormat;

        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("Project");
        let dir = project.join("Audio Files");
        std::fs::create_dir_all(&dir).unwrap();
        let origin = project.join("Song.scraft");
        let take = dir.join("Take.wav");
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
        let original = craft_audio::encode(&audio, &EncodeOptions::default()).unwrap();
        std::fs::write(&take, &original).unwrap();
        let mut e = Engine::default();
        e.session_mut().folder = Some(project);
        crate::io::add_source(e.session_mut(), "Take", audio, Some("Audio Files/Take.wav"), FileFormat::Wav);
        e.session_mut().sources[0].unsaved = false;
        let mut autosave = Autosave::create(&root.path().join("Autosave"), "Song").unwrap();
        std::fs::write(&origin, e.session().to_json().unwrap()).unwrap();
        backdate(&origin);
        autosave.write(e.session(), origin.to_str(), None).unwrap();
        let mut recovered = Engine::default();
        drop(autosave);
        let left = leftovers(&root.path().join("Autosave")).remove(0);
        assert!(recover(&mut recovered, &left).unwrap().is_empty());
        assert_eq!(recovered.session().sources[0].path, "Audio Files/Take.wav");
        let source = &recovered.session().sources[0];
        assert!(!crate::io::linked(source));
        assert!(soundcraft_mix::streamed(recovered.session().pool.get(source.id).unwrap()).is_none());
        let args = |path: &Path| json!({"path": path, "start": 0, "end": 1024, "replace": true});
        let error = recovered.execute("file.bounce_mix", &args(&take)).unwrap_err();
        assert!(error.to_string().contains("used by session media"), "{error}");
        assert_eq!(std::fs::read(&take).unwrap(), original);
        recovered.execute("file.bounce_mix", &args(&root.path().join("Mix.wav"))).unwrap();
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

    /// Windows can't make a folder with a device's name; elsewhere a song may be in one.
    #[cfg(not(windows))]
    #[test]
    fn a_session_in_a_folder_named_like_a_device_is_recovered_with_its_audio() {
        let dir = folder("autosave-device-folder");
        let root = dir.join("Autosave");
        std::fs::create_dir_all(dir.join("AUX")).unwrap();
        let path = dir.join("AUX/Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path).unwrap();
        backdate(Path::new(&path));
        e.session_mut().name = "Changed".into();
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), Some(&path), None).unwrap();
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5]);
        // A take placed since the last save has its full path: it is kept by its path from the
        // song's folder, not copied, as it is already in the song's `Audio Files`.
        let take = dir.join("AUX/Audio Files").join(Path::new(&e.session().sources[0].path).file_name().unwrap());
        e.session_mut().sources[0].path = take.to_string_lossy().into_owned();
        let root = dir.join("Placed");
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), Some(&path), None).unwrap();
        assert!(!a.dir.join("Audio Files").exists(), "no copy of audio the song holds");
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5]);
        // Never saved, playing a file there: nothing to be relative to.
        e.session_mut().folder = None;
        let root = dir.join("Unsaved");
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        drop(a);
        let mut r = Engine::default();
        assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
        assert_eq!(levels(&r), [0.5]);
        // A song in a folder whose name isn't valid Unicode (where the file system takes one), with
        // no session file: no anchor can name the folder, so its audio is copied, not kept relative.
        let odd = dir.join(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b"odd-\xff".to_vec()));
        if std::fs::create_dir_all(odd.join("Audio Files")).is_ok() {
            let name = take.file_name().unwrap();
            std::fs::copy(&take, odd.join("Audio Files").join(name)).unwrap();
            e.session_mut().sources[0].path = Path::new("Audio Files").join(name).to_string_lossy().into_owned();
            e.session_mut().folder = Some(odd);
            let root = dir.join("Odd");
            let mut a = Autosave::create(&root, "Song").unwrap();
            a.write(e.session(), None, None).unwrap();
            assert!(a.dir.join("Audio Files").is_dir(), "the audio is copied");
            drop(a);
            let mut r = Engine::default();
            assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
            assert_eq!(levels(&r), [0.5]);
        }
        // A take the recovery placed from a kept plan, in the song's own folder: it is autosaved
        // by its path from the song's folder, which still tells the plan it is placed.
        {
            use crate::io::Take;
            let mut t = Engine::default();
            let track =
                soundcraft_model::TrackId(t.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let song = dir.join("AUX/Vox.scraft").to_string_lossy().into_owned();
            crate::io::save_session(&mut t, &song).unwrap();
            backdate(Path::new(&song));
            let file = dir.join("AUX/Audio Files/Vox_01.wav");
            let audio: Vec<u8> = (0..480).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
            std::fs::write(&file, [craft_audio::wav_float_header(48_000, 1, 100).unwrap(), audio].concat()).unwrap();
            let plan = Recording {
                start: 48_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: file, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let root = dir.join("Plan");
            let mut a = Autosave::create(&root, "Vox").unwrap();
            let plan = SavedRecording { plan, take_folders: None };
            a.write(t.session(), Some(&song), Some((&plan, false))).unwrap();
            drop(a);
            let mut placed = Engine::default();
            recover(&mut placed, &leftovers(&root)[0]).unwrap();
            assert_eq!(placed.session().sources.len(), 1);
            let root = dir.join("PlanAgain");
            let mut a = Autosave::create(&root, "Vox").unwrap();
            a.write(placed.session(), placed.path.as_deref(), Some((&plan, false))).unwrap();
            drop(a);
            let mut again = Engine::default();
            recover(&mut again, &leftovers(&root)[0]).unwrap();
            assert_eq!(again.session().sources.len(), 1, "placed once");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A link in such a folder is autosaved as it was stored, relative to the session: saving the
    /// recovered session must not take it from the autosave's folder. Nor must a second autosave
    /// of a recovery that got no file, or one whose origin was replaced and snapshot not.
    #[cfg(not(windows))]
    #[test]
    fn a_link_beside_a_session_in_a_folder_named_like_a_device_survives_recovery_and_save() {
        let dir = Gone(folder("autosave-device-link"));
        let home = dir.0.join("AUX");
        std::fs::create_dir_all(home.join("Audio Files")).unwrap();
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
        let take = dir.0.join("Take.wav");
        std::fs::write(&take, craft_audio::encode(&audio, &EncodeOptions::default()).unwrap()).unwrap();
        std::fs::copy(&take, home.join("Audio Files/Take.wav")).unwrap();
        let song = home.join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": take, "link": true})).unwrap();
        // As a session moved into the folder keeps it: linking a file there is refused.
        e.session_mut().sources[0].path = "Audio Files/Take.wav".into();
        e.session_mut().folder = Some(home.clone());
        e.execute("session.save", &json!({"path": song})).unwrap();
        backdate(Path::new(&song));
        let root = dir.0.join("Autosave");
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), Some(&song), None).unwrap();
        drop(a);
        let mut r = Engine::default();
        assert!(recover(&mut r, &leftovers(&root)[0]).unwrap().is_empty());
        r.execute("session.save", &json!({})).unwrap();
        let mut opened = Engine::default();
        assert_eq!(opened.execute("session.open", &json!({"path": song})).unwrap()["missing"], json!([]));
        assert_eq!(opened.session().sources[0].path, "Audio Files/Take.wav");

        // When the session file was saved again before Recover, the recovery has no file; the
        // autosave written right after it must still find the link from the folder it came from.
        backdate(Path::new(&song));
        let mut a = Autosave::create(&dir.0.join("First"), "Song").unwrap();
        a.write(e.session(), Some(&song), None).unwrap();
        drop(a);
        let left = leftovers(&dir.0.join("First")).remove(0);
        std::fs::File::options().write(true).open(&song).unwrap().set_modified(left.saved + Duration::from_secs(2)).unwrap();
        let mut first = Engine::default();
        assert!(recover(&mut first, &left).unwrap().is_empty());
        assert_eq!(first.path, None);
        let mut a = Autosave::create(&dir.0.join("Second"), "Song").unwrap();
        a.write(first.session(), first.path.as_deref(), None).unwrap();
        drop(a);
        let mut second = Engine::default();
        assert!(recover(&mut second, &leftovers(&dir.0.join("Second")).remove(0)).unwrap().is_empty());
        assert!(second.session().pool.get(second.session().sources[0].id).is_some());

        // Replacing the origin and the snapshot are two writes: a crash between them leaves the
        // new origin beside the old snapshot, whose relative paths are from the old one.
        backdate(Path::new(&song));
        let mut a = Autosave::create(&dir.0.join("Interrupted"), "Song").unwrap();
        a.write(e.session(), Some(&song), None).unwrap();
        let snapshot = std::fs::read(a.dir.join(SESSION)).unwrap();
        let elsewhere = dir.0.join("Elsewhere/Song.scraft").to_string_lossy().into_owned();
        // As Save As leaves the session: in its new folder.
        let mut moved = e.session().clone();
        moved.folder = Path::new(&elsewhere).parent().map(Path::to_path_buf);
        a.write(&moved, Some(&elsewhere), None).unwrap();
        assert_ne!(std::fs::read(a.dir.join(SESSION)).unwrap(), snapshot);
        std::fs::write(a.dir.join(SESSION), &snapshot).unwrap();
        // The second checkpoint has not been published at the simulated crash.
        std::fs::remove_dir_all(a.dir.join("version-0000000000000002")).unwrap();
        drop(a);
        let mut third = Engine::default();
        assert!(recover(&mut third, &leftovers(&dir.0.join("Interrupted")).remove(0)).unwrap().is_empty());
        assert!(third.session().pool.get(third.session().sources[0].id).is_some());

        // A folder written before anchors had a file of their own names its session as the origin.
        let mut a = Autosave::create(&dir.0.join("Older"), "Song").unwrap();
        a.write(e.session(), Some(&song), None).unwrap();
        std::fs::remove_file(a.dir.join(LINKS)).unwrap();
        drop(a);
        let mut older = Engine::default();
        assert!(recover(&mut older, &leftovers(&dir.0.join("Older")).remove(0)).unwrap().is_empty());
        assert!(older.session().pool.get(older.session().sources[0].id).is_some());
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

    #[test]
    fn a_flush_gives_up_on_a_writer_that_never_answers() {
        let (tx, rx) = channel();
        let started = Instant::now();
        let gave_up = answer_within(&rx, Some(Duration::from_millis(50))).unwrap_err();
        assert!(gave_up.contains("didn't finish"), "{gave_up}");
        assert!(started.elapsed() < Duration::from_secs(30), "it did not wait for ever");
        tx.send(Ok(())).unwrap();
        assert_eq!(answer_within(&rx, Some(Duration::from_secs(30))), Ok(Ok(())), "an answer in time is the answer");
        drop(tx);
        assert_eq!(answer_within(&rx, Some(Duration::from_secs(30))), Ok(Err(STOPPED.into())), "a writer that is gone is a failure");
    }

    #[test]
    fn a_flush_within_a_limit_returns_the_write_that_finished() {
        let root = folder("autosave-flush-within");
        let w = Autosaver::new(root.clone());
        let mut e = Engine::default();
        record(&mut e, 0.5);
        w.write(e.session_arc(), None, None);
        w.flush_within(Duration::from_secs(60)).unwrap();
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// An older write that worked says nothing of a newer one still waiting for its turn.
    #[test]
    fn the_newest_write_counts_as_saved_only_once_it_is_written() {
        let root = folder("autosave-newest");
        let w = Autosaver::new(root.clone());
        let mut e = Engine::default();
        record(&mut e, 0.5);
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        assert!(w.newest_saved());
        w.write(e.session_arc(), None, None);
        assert!(w.worked() && !w.newest_saved(), "only the older one is on disk");
        w.flush().unwrap();
        assert!(w.worked() && w.newest_saved());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Nothing is edited after the write that failed, and nobody waits for it. A session that is closed isn't written
    /// any more.
    #[test]
    fn a_failed_write_is_tried_again_by_itself() {
        for closed in [false, true] {
            let dir = Gone(folder(&format!("autosave-by-itself-{closed}")));
            let root = dir.0.join("Autosave");
            let mut e = Engine::default();
            record(&mut e, 0.5);
            // A file where the folder goes.
            std::fs::create_dir_all(&dir.0).unwrap();
            std::fs::write(&root, b"a file where the folder goes").unwrap();
            let w = Autosaver::start(root.clone(), ANSWER_TIME, Duration::from_millis(20));
            w.write(e.session_arc(), None, None);
            wait_for(|| w.failure().is_some());
            // Long enough for more tries, which say nothing new.
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(w.failure(), None);
            assert!(!w.newest_saved());
            if closed {
                w.close(false);
                w.flush().unwrap();
            }
            std::fs::remove_file(&root).unwrap();
            if closed {
                std::thread::sleep(Duration::from_millis(800));
                assert!(!root.exists());
            } else {
                wait_for(|| w.newest_saved());
                assert!(w.worked());
            }
        }
    }

    #[test]
    fn a_flush_that_succeeds_drops_the_failure_of_an_older_write() {
        let dir = folder("autosave-superseded");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        // A file where the folder goes: the first write fails.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&root, b"a file where the folder goes").unwrap();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, None);
        assert!(w.flush().is_err(), "the write fails");
        assert_eq!(w.failure(), None, "a failure flush returned isn't reported again");
        // The older write fails in the background; the next one, flushed, succeeds.
        w.write(e.session_arc(), None, None);
        let (tx, rx) = channel();
        w.send(Job::Flush(tx));
        assert!(rx.recv().unwrap().is_err());
        std::fs::remove_file(&root).unwrap();
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        assert_eq!(w.failure(), None, "the write that succeeded made the older failure good");
        let _ = std::fs::remove_dir_all(&dir);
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

    /// A link in the autosave folder to a folder elsewhere is not offered, and what it leads to is not deleted, by
    /// Discard or at a start.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_autosave_folder_leaves_the_other_folder_alone() {
        let mut kept = Vec::new();
        for outdated in [false, true] {
            let dir = Gone(folder(&format!("autosave-link-{outdated}")));
            let (root, elsewhere) = (dir.0.join("Autosave"), dir.0.join("Elsewhere"));
            std::fs::create_dir_all(&root).unwrap();
            let song = dir.0.join("Song.scraft");
            std::fs::write(&song, "").unwrap();
            let mut e = Engine::default();
            record(&mut e, 0.5);
            let mut a = Autosave::create(&elsewhere, "Song").unwrap();
            a.write(e.session(), song.to_str().filter(|_| outdated), None).unwrap();
            let real = a.dir.clone();
            drop(a);
            if outdated {
                backdate(&real.join(SESSION));
            }
            let mut left = find(&elsewhere).unwrap().remove(0).0;
            std::os::unix::fs::symlink(&real, root.join("Song 1")).unwrap();
            assert!(leftovers(&root).is_empty() && find(&root).unwrap().is_empty());
            // It can become a link after it was offered.
            left.dir = root.join("Song 1");
            assert!(discard(&left).is_err());
            kept.push(std::fs::read_dir(real.join("Audio Files")).map_or(0, Iterator::count));
        }
        assert_eq!(kept, [1, 1], "files left in the other folder: after Discard, and after a start with an outdated one");
    }

    /// A file whose next write stores only `room` bytes and then fails once, as a drive that hiccups does.
    struct Failing {
        data: std::io::Cursor<Vec<u8>>,
        room: Option<usize>,
    }

    impl std::io::Write for Failing {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            match self.room {
                Some(0) => {
                    self.room = None;
                    Err(std::io::Error::other("the drive hiccuped"))
                }
                Some(room) => {
                    let n = bytes.len().min(room);
                    self.room = Some(room - n);
                    self.data.write(&bytes[..n])
                }
                None => self.data.write(bytes),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl std::io::Seek for Failing {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.data.seek(to)
        }
    }

    /// A header that fails part-way is put back as it was, so recovery still accepts and repairs
    /// the take; one that is written whole is kept.
    #[test]
    fn a_header_that_fails_part_way_is_put_back() {
        let (old, new) = (take_header(1, 48_000, 100).unwrap(), take_header(1, 48_000, 200).unwrap());
        assert_eq!(old.len(), new.len());
        let audio = vec![7u8; 16];
        for room in [Some(0), Some(4), Some(old.len() - 1), None] {
            let mut f = Failing { data: std::io::Cursor::new([old.clone(), audio.clone()].concat()), room };
            let written = rewrite_header(&mut f, &old, &new);
            let kept = if room.is_some() { &old } else { &new };
            assert_eq!(written.is_ok(), room.is_none(), "{room:?}");
            assert_eq!(f.data.get_ref()[..old.len()], kept[..], "{room:?}");
            assert_eq!(f.data.get_ref()[old.len()..], audio[..], "the audio is untouched");
        }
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
        let plan = Recording {
            start: 48_000,
            pass: None,
            punch: None,
            placement_offset: 128,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let clips = |e: &Engine| e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect::<Vec<_>>();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        drop(w);
        let left = leftovers(&root);
        assert!(left[0].recording);
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(clips(&r), [(48_000, 352, 128)], "keep the corrected origin and all audio after the trim");
        discard(&left[0]).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(r.session_arc(), None, Some(plan));
        drop(w);
        let mut again = Engine::default();
        recover(&mut again, &leftovers(&root)[0]).unwrap();
        assert_eq!((clips(&again), again.session().sources.len()), (vec![(48_000, 352, 128)], 1), "placed once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The plan holds the rate of the input. A take of a bus is at the session's.
    #[test]
    fn a_take_of_the_input_and_one_of_a_bus_are_each_recovered_at_its_own_rate() {
        use crate::io::Take;
        for (what, rate, frames) in [("the input", 44_100, 441), ("a bus", 48_000, 480)] {
            let dir = folder(&format!("autosave-take-at-{rate}"));
            let root = dir.join("Autosave");
            let mut e = Engine::default();
            let track = soundcraft_model::TrackId(e.execute("track.new", &json!({"format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
            std::fs::create_dir_all(take.parent().unwrap()).unwrap();
            std::fs::write(&take, [take_header(1, rate, 100).unwrap(), vec![0; 4 * frames]].concat()).unwrap();
            let plan = Recording {
                start: 48_000,
                pass: None,
                punch: None,
                placement_offset: -120,
                record_offset: 120,
                rate: 44_100,
                takes: vec![Take { track, path: take, channels: 1, bus: rate == 48_000, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, Some(plan));
            drop(w);
            let mut r = Engine::default();
            recover(&mut r, &leftovers(&root)[0]).unwrap();
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!(clips, [(if rate == 48_000 { 48_000 } else { 48_120 }, 480)], "a take of {what}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A plan with Create New Playlists when Loop Recording on is recovered as Stop places it: the
    /// earlier takes get their playlists, as an undo step after the recording's.
    #[test]
    fn a_loop_take_still_recording_at_a_crash_gets_its_new_playlists_on_recovery() {
        use crate::io::Take;
        let dir = Gone(folder("autosave-loop-take"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        // Two whole passes of 400 and a third past its middle.
        std::fs::write(&take, [craft_audio::wav_float_header(48_000, 1, 1_050).unwrap(), vec![0; 1_050 * 4]].concat()).unwrap();
        let plan = Recording {
            start: 1_000,
            pass: Some(400),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: true,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let playlists = |r: &Engine| {
            let t = r.session().track(track).unwrap();
            t.playlists.iter().map(|p| p.clips.iter().map(|c| c.name.clone()).collect::<Vec<_>>()).collect::<Vec<_>>()
        };
        assert_eq!(playlists(&r), [["Vox_01-03"], ["Vox_01-01"], ["Vox_01-02"]]);
        r.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(playlists(&r), [["Vox_01-03"]], "the first undo removes just the new playlists");
    }

    /// A crash in a version that recorded a session named AUX into a folder called AUX. Windows can't
    /// make that folder.
    #[cfg(not(windows))]
    #[test]
    fn a_take_in_a_folder_named_like_a_device_is_placed_on_recovery() {
        let dir = folder("autosave-device-take");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        e.execute("session.new", &json!({"name": "AUX"})).unwrap();
        let track = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(track);
        let take = root.join("AUX/Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        std::fs::write(&take, [craft_audio::wav_float_header(48_000, 1, 480).unwrap(), vec![0; 480 * 4]].concat()).unwrap();
        let takes = vec![crate::io::Take { track, path: take, channels: 1, bus: false, input_offset: 0 }];
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(r.session().track(track).unwrap().clips().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crash early in the first pass of a loop recording is no choice to discard the take:
    /// recovery places the partial pass from the loop start, however short it is.
    #[test]
    fn a_loop_take_cut_off_early_in_its_first_pass_is_placed_on_recovery() {
        use crate::io::Take;
        let dir = folder("autosave-loop-take-cut-off");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        // 480 samples of a 4,800-sample loop, a tenth of the first pass.
        let audio: Vec<u8> = (0..480).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect();
        std::fs::write(&take, [craft_audio::wav_float_header(48_000, 1, 480).unwrap(), audio].concat()).unwrap();
        let plan = Recording {
            start: 48_000,
            pass: Some(4_800),
            punch: Some(soundcraft_time::Range::new(48_000, 52_800)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        drop(w);
        let left = leftovers(&root);
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!(clips, [(48_000, 480)], "the partial first pass is placed");
        discard(&left[0]).unwrap();
        // The same plan kept by a Stop the user asked for (its take couldn't be read then) keeps
        // the Stop's rule: a first pass stopped before its middle is not placed.
        let w = Autosaver::new(root.clone());
        w.write_plan(e.session_arc(), None, Some(plan), true);
        drop(w);
        let mut stopped = Engine::default();
        recover(&mut stopped, &leftovers(&root)[0]).unwrap();
        assert!(stopped.session().track(track).unwrap().clips().is_empty(), "a Stop's plan keeps the Stop's rule");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The second file of a loop take Stop couldn't read is damaged: recovery keeps all of the first
    /// file, though its last pass stops there before its middle.
    #[test]
    fn a_loop_take_that_goes_on_in_a_damaged_file_keeps_its_last_pass() {
        use crate::io::Take;
        let dir = folder("autosave-loop-take-damaged-rest");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        // The third pass starts 50 samples before the first file ends.
        let take = managed_take(&media, "Vox_01.wav", &[0.5; 2_400], &[1_650, 750]);
        std::fs::write(take_part(&take, 2), b"JUNK").unwrap();
        let plan = Recording {
            start: 120,
            pass: Some(800),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write_plan(e.session_arc(), None, Some(plan), true);
        drop(w);
        let mut r = engine();
        let (missing, _) = recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap();
        assert_eq!(missing.len(), 1, "the damaged file is reported: {missing:?}");
        let s = r.session();
        let passes = s.sources.iter().filter(|src| src.name.starts_with("Vox_01-0"));
        let lens: Vec<_> = passes.map(|src| s.pool.get(src.id).unwrap().buffer.frames()).collect();
        assert_eq!(lens, [800, 800, 50]);
    }

    /// Of a loop take whose third file Stop can't read, the last pass it places can lie in the second file
    /// alone: recovery doesn't place the first one again.
    #[test]
    fn a_file_before_the_last_pass_stop_placed_isnt_recovered_again() {
        use crate::io::Take;
        let dir = folder("autosave-loop-take-first-file");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let audio: Vec<f32> = (0..2_400).map(|i| (i + 1) as f32 / 2_400.0).collect();
        // Passes of 800: the third starts in the second file.
        let take = managed_take(&media, "Vox_01.wav", &audio, &[1_000, 1_000, 400]);
        let plan = Recording {
            start: 120,
            pass: Some(800),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let part = |n| take_part(&take, n);
        fail_reads_of(&part(3), false);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part(2)), (track, part(3))]);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        let mut r = engine();
        assert_eq!(recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap(), (Vec::<String>::new(), None));
        let s = r.session();
        let passes = s.sources.iter().filter(|src| src.name.starts_with("Vox_01-0"));
        let mut heard: Vec<f32> = passes.flat_map(|src| s.pool.get(src.id).unwrap().buffer.channels[0].clone()).collect();
        heard.sort_by(f32::total_cmp);
        assert_eq!(heard, audio, "the whole take, once");
    }

    /// Saving the session, or saving it somewhere else, while it records leaves the running take in
    /// the folder it was started in: a crash then must not leave it out.
    #[test]
    fn a_take_still_recording_when_its_session_was_saved_elsewhere_is_placed_on_recovery() {
        use crate::io::Take;
        // `None` is a session never saved; `flush` writes each step, else only the newest is.
        for (from, flush) in [(None, true), (None, false), (Some("First"), true), (Some("First"), false)] {
            let dir = Gone(folder("autosave-take-saved-elsewhere"));
            let root = dir.0.join("Autosave");
            let file = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
            let mut e = Engine::default();
            let track =
                soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let origin = from.map(file);
            let take = take_folder(&root, &e.session().name, origin.as_deref()).join("Vox_01.wav");
            std::fs::create_dir_all(take.parent().unwrap()).unwrap();
            std::fs::write(&take, [take_header(1, 48_000, 100).unwrap(), vec![0; 480 * 4]].concat()).unwrap();
            let plan = Recording {
                start: 48_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), origin, Some(plan.clone()));
            for to in ["Second", "Third"] {
                if flush {
                    w.flush().unwrap();
                }
                std::fs::create_dir_all(dir.0.join(to)).unwrap();
                e.session_mut().name = format!("Song {to}");
                w.write(e.session_arc(), Some(file(to)), Some(plan.clone()));
            }
            drop(w);
            let mut r = Engine::default();
            let skipped = recover(&mut r, &leftovers(&root)[0]).unwrap();
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!(clips, [(48_000, 480)], "from {from:?}, each step written: {flush}: {skipped:?}");
        }
    }

    /// SysEx played before a crash comes back with its bytes, also from a folder begun during the pass. A damaged
    /// message costs only itself: the ones after it stay the ones that were played there.
    #[test]
    fn sysex_still_recording_at_a_crash_is_placed_on_recovery() {
        let dir = folder("autosave-sysex");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap();
        let track = e.session().tracks[0].id;
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        let message = |n: u8| vec![0xF0, 0x7D, n, 0x7F, 0xF7];
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, None);
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: vec!["Keys".into()], inputs: crate::io::midi_record_inputs(&e) });
        let play = |n: u8| {
            w.midi_sysex(vec![message(n)]);
            let at = Samples::from(n) * 2_400;
            w.midi_played(vec![MidiTakeEvent { at, device: 0, status: MidiTakeEvent::SYSEX, data1: n, data2: 0, echo: false }], Vec::new(), at + 100);
        };
        play(0);
        w.flush().unwrap();
        w.close(false);
        w.write(e.session_arc(), None, None);
        play(1);
        w.flush().unwrap();
        play(2);
        drop(w);

        let left = leftovers(&root).remove(0);
        let recovered = || {
            let mut r = Engine::default();
            let told = recover_reporting(&mut r, &left).unwrap().midi_unread.len();
            let clips = r.session().track(track).unwrap().clips().to_vec();
            let soundcraft_model::ClipContent::Midi { sequence } = &clips[0].content else { panic!("{clips:?}") };
            (sequence.sysex.iter().map(|m| (m.tick, [&[m.status], &m.data[..]].concat())).collect::<Vec<_>>(), told)
        };
        let all = [(0, message(0)), (96, message(1)), (192, message(2))];
        assert_eq!(recovered(), (all.to_vec(), 0));
        let log = left.dir.join("midi-recording-1.jsonl");
        let text = std::fs::read_to_string(&log).unwrap();
        let damaged = text.replace("F07D01", "F07D8");
        assert_ne!(damaged, text);
        std::fs::write(&log, damaged).unwrap();
        assert_eq!(recovered(), (vec![all[0].clone(), all[2].clone()], 1));
    }

    #[test]
    fn midi_still_recording_at_a_crash_is_placed_on_recovery() {
        let dir = folder("autosave-midi");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track = soundcraft_model::TrackId(
            e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap(),
        );
        e.execute("mix.record_arm", &json!({"tracks": [track.0], "value": true})).unwrap();
        let notes = |e: &Engine| -> Vec<(Samples, Samples, Vec<u8>)> {
            let clips = e.session().track(track).unwrap().clips();
            clips
                .iter()
                .map(|c| match &c.content {
                    soundcraft_model::ClipContent::Midi { sequence, .. } => (c.start, c.length, sequence.notes.iter().map(|n| n.pitch).collect()),
                    _ => (c.start, c.length, Vec::new()),
                })
                .collect()
        };
        let key = |at, status, pitch| MidiTakeEvent { at, device: 0, status, data1: pitch, data2: 100, echo: false };
        let pass =
            |punch| MidiRecording { start: 1_000, punch, looped: None, devices: vec!["Keys".into()], inputs: crate::io::midi_record_inputs(&e) };
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 0,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let recovered = |root: &Path| {
            let left = leftovers(root);
            let mut r = Engine::default();
            recover(&mut r, &left[0]).unwrap();
            (r, left)
        };

        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.begin_midi(pass(None));
        w.midi_played(vec![key(2_000, 0x90, 60), key(9_000, 0x80, 60)], Vec::new(), 9_500);
        w.flush().unwrap();
        // The session's folder is given up during the pass (a save): the next one has it all.
        w.close(false);
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.midi_played(vec![key(12_000, 0x90, 64)], Vec::new(), 20_000);
        drop(w);
        let (r, left) = recovered(&root);
        assert_eq!(notes(&r), [(1_000, 19_000, vec![60, 64])], "up to where the playhead was");

        // The crash cut the last line short.
        let log = left[0].dir.join("midi-recording-1.jsonl");
        let whole = std::fs::read(&log).unwrap();
        let cut = whole.iter().take(whole.len() - 3).copied().collect::<Vec<_>>();
        std::fs::write(&log, cut).unwrap();
        assert_eq!(notes(&recovered(&root).0)[0].2, [60, 64], "a cut line loses only itself");
        discard(&left[0]).unwrap();

        // A punch that didn't reach its end leaves what comes after alone.
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        w.begin_midi(pass(Some(soundcraft_time::Range::new(4_000, 90_000))));
        w.midi_played(vec![key(5_000, 0x90, 60)], Vec::new(), 20_000);
        w.flush().unwrap();
        // Stop: the clips are in the session, and recovery must not add the notes again.
        let mut stopped = Engine::default();
        recover_held(&mut stopped, &std::fs::read_dir(&root).unwrap().flatten().next().unwrap().path());
        assert_eq!(notes(&stopped), [(4_000, 16_000, vec![60])]);
        w.midi_placed();
        w.write(e.session_arc(), None, None);
        drop(w);
        assert!(notes(&recovered(&root).0).is_empty(), "the notes of a pass that stopped are the session's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The notes of a crashed take go to the grid Input Quantize had when it started, as Stop would have
    /// moved them, and Restore Performance knows them as played.
    #[test]
    fn midi_recovered_after_a_crash_is_input_quantized_as_stop_does() {
        let dir = folder("autosave-midi-quantized");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
        e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        let inputs = crate::io::midi_record_inputs(&e);
        // Off since: the take goes by what was on when it started.
        e.execute("event.input_quantize", &json!({"enabled": false})).unwrap();
        let key = |at, status| MidiTakeEvent { at, device: 0, status, data1: 60, data2: 100, echo: false };
        let events = [key(25_000, 0x90), key(30_000, 0x80), key(47_000, 0x90), key(60_000, 0x80)];
        let devices = vec!["Keys".to_string()];

        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 0,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: devices.clone(), inputs: inputs.clone() });
        w.midi_played(events.to_vec(), Vec::new(), 96_000);
        drop(w);
        let mut recovered = Engine::default();
        recover(&mut recovered, &leftovers(&root)[0]).unwrap();

        crate::io::add_midi_recording_from(
            &mut e,
            soundcraft_time::Range::new(0, 96_000),
            crate::io::MidiPass::Linear,
            &events,
            &devices,
            &inputs,
            false,
        );
        let take = |e: &Engine| {
            let notes = e.session().all_clips().find_map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence, .. } => Some(sequence.notes.clone()),
                _ => None,
            });
            (notes.unwrap(), e.session().midi_originals.values().map(|s| s.notes.clone()).collect::<Vec<_>>())
        };
        assert!(!take(&e).1.is_empty(), "the notes were off the grid");
        assert_eq!(take(&recovered), take(&e));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Notes already in the file survive a write that fails, and so does the file of the pass before.
    #[test]
    fn a_failed_write_keeps_the_midi_already_saved() {
        let dir = folder("autosave-midi-failed");
        std::fs::create_dir_all(&dir).unwrap();
        let plan = |start| MidiRecording { start, punch: None, looped: None, devices: Vec::new(), inputs: Vec::new() };
        let note = |at| MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false };
        let saved = || -> Vec<_> {
            midi_log::read(&dir, 0).iter().map(|(plan, events, _)| (plan.start, events.iter().map(|e| e.at).collect::<Vec<_>>())).collect()
        };
        let mut first = MidiLog::new(1, plan(1));
        first.add(&[note(10)], &[], 20);
        first.write(&dir).unwrap();
        // The disk filled up in the middle of a line.
        let log = dir.join("midi-recording-1.jsonl");
        std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(b"[30,0,14").unwrap();
        first.add(&[note(30)], &[], 40);
        first.write(&dir).unwrap();
        assert_eq!(saved(), [(1, vec![10, 30])]);

        // The next pass can't write its file: a folder is where it is made.
        let blocked = dir.join("midi-recording-2.tmp");
        std::fs::create_dir(&blocked).unwrap();
        let mut second = MidiLog::new(2, plan(2));
        second.add(&[note(50)], &[], 60);
        assert!(second.write(&dir).is_err());
        assert_eq!(saved(), [(1, vec![10, 30])], "the pass before is still there");
        assert!(second.write(&dir).is_ok(), "not tried again at once");
        std::fs::remove_dir(&blocked).unwrap();
        std::thread::sleep(Duration::from_millis(1_100));
        second.write(&dir).unwrap();
        assert_eq!(saved(), [(1, vec![10, 30]), (2, vec![50])]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The MIDI of stopped passes comes back once, whatever becomes of its files: the pass before is
    /// kept when a new one starts while its clips can't be saved, and a file that can't be removed
    /// doesn't bring back a take the user has since deleted.
    #[test]
    fn stopped_midi_passes_are_recovered_only_while_their_clips_are_unsaved() {
        let dir = Gone(folder("autosave-midi-passes"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let track = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
        e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        let inputs = crate::io::midi_record_inputs(&e);
        let pass = |start| MidiRecording { start, punch: None, looped: None, devices: vec!["Keys".into()], inputs: inputs.clone() };
        let note = |at| vec![MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }];
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 0,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let folder = || std::fs::read_dir(&root).unwrap().flatten().next().unwrap().path();
        let starts = || -> Vec<Samples> {
            let mut r = Engine::default();
            recover_held(&mut r, &folder());
            r.session().all_clips().map(|c| c.start).collect()
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.begin_midi(pass(1_000));
        w.midi_played(note(2_000), Vec::new(), 3_000);
        w.flush().unwrap();

        // Stop, but the session with the clips can't be saved.
        let blocked = NoCheckpoints::block(&folder());
        w.midi_placed();
        e.session_mut().name = "With the clips".into();
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.begin_midi(pass(50_000));
        w.midi_played(note(51_000), Vec::new(), 52_000);
        assert!(w.flush().is_err());
        assert_eq!(starts(), [1_000, 50_000], "the pass before is still there");

        // It can be again, but the files of the passes can't be removed. (The session has no clips:
        // the user deleted the takes.)
        drop(blocked);
        let first = folder().join("midi-recording-1.jsonl");
        let text = std::fs::read(&first).unwrap();
        std::fs::remove_file(&first).unwrap();
        std::fs::create_dir_all(first.join("in the way")).unwrap();
        w.midi_placed();
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        assert!(first.exists(), "it could not be removed");
        std::fs::remove_dir_all(&first).unwrap();
        std::fs::write(&first, text).unwrap();
        assert!(starts().is_empty(), "the session has those passes");
        e.session_mut().name = "Changed".into();
        w.write(e.session_arc(), None, None);
        w.flush().unwrap();
        assert!(!first.exists(), "removed with the next write");
        drop(w);
    }

    /// No autosave folder could be made when Record was pressed (the drive was away). Nothing changes in
    /// the session until Stop, and still the notes are kept as soon as it can be made.
    #[test]
    fn midi_is_kept_once_a_folder_can_be_made() {
        let dir = Gone(folder("autosave-midi-late-folder"));
        let root = dir.0.join("Autosave");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(&root, "in the way").unwrap();
        let e = Engine::default();
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 0,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: Vec::new(), inputs: Vec::new() });
        w.midi_played(vec![MidiTakeEvent { at: 10, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }], Vec::new(), 20);
        assert!(w.flush().is_err());
        std::thread::sleep(INTERVAL + Duration::from_millis(300));
        assert_eq!(w.failure(), None, "said once, not with every try");
        std::fs::remove_file(&root).unwrap();
        let kept = || {
            let folder = std::fs::read_dir(&root).ok()?.flatten().next()?.path();
            Some(midi_log::read(&folder, 0).first()?.1.len())
        };
        let started = Instant::now();
        while kept() != Some(1) {
            assert!(started.elapsed() < Duration::from_secs(20), "the notes were never written");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Where a pass stopped is written down however soon that is after the last write, so that a key held
    /// to Stop comes back whole while the clips can't be saved. When that write fails it is tried again
    /// though nothing else happens in the session, and after it worked the file is left alone.
    #[test]
    fn the_stop_of_a_midi_pass_is_in_its_file() {
        let dir = Gone(folder("autosave-midi-stop"));
        let root = dir.0.join("Autosave");
        let e = Engine::default();
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 0,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: Vec::new(), inputs: Vec::new() });
        w.flush().unwrap();
        let folder = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let (file, away) = (folder.join("midi-recording-1.jsonl"), dir.0.join("away"));
        w.midi_played(vec![MidiTakeEvent { at: 10, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }], Vec::new(), 20);
        w.flush().unwrap();
        // The file can't be written at that moment.
        std::fs::rename(&file, &away).unwrap();
        std::fs::create_dir(&file).unwrap();
        w.midi_played(Vec::new(), Vec::new(), 4_000);
        w.midi_placed();
        assert!(w.flush().is_err());
        std::fs::remove_dir(&file).unwrap();
        std::fs::rename(&away, &file).unwrap();
        let started = Instant::now();
        while midi_log::read(&folder, 0)[0].2 != 4_000 {
            assert!(started.elapsed() < Duration::from_secs(20), "where the pass stopped was never written");
            std::thread::sleep(Duration::from_millis(20));
        }
        w.flush().unwrap();
        let written = std::fs::read(&file).unwrap();
        w.midi_placed();
        std::thread::sleep(Duration::from_millis(200));
        w.midi_placed();
        w.flush().unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), written, "a stopped pass is written once");
    }

    /// The loop went round and the crash cut off the playhead after it: the key still down ends with
    /// the round it was heard in, not where the playhead was a round ago.
    #[test]
    fn a_playhead_of_the_round_before_does_not_end_a_held_key() {
        let dir = Gone(folder("autosave-midi-round"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let looped = Some(soundcraft_time::Range::new(48_000, 96_000));
        let mut log = MidiLog::new(1, MidiRecording { start: 48_000, punch: None, looped, devices: Vec::new(), inputs: Vec::new() });
        log.add(&[MidiTakeEvent { at: 90_000, device: 0, status: 0x90, data1: 60, data2: 100, echo: true }], &[], 94_000);
        log.write(&dir.0).unwrap();
        assert!(midi_log::read(&dir.0, 0)[0].1[0].echo, "an echo of a clip's output is still one after a crash");
        log.add(&[MidiTakeEvent { at: 96_000, device: 255, status: MidiTakeEvent::WRAP, data1: 0, data2: 0, echo: false }], &[], 54_000);
        log.write(&dir.0).unwrap();
        let playhead = || midi_log::read(&dir.0, 0)[0].2;
        assert_eq!(playhead(), 54_000);
        let file = dir.0.join("midi-recording-1.jsonl");
        let text = std::fs::read(&file).unwrap();
        std::fs::write(&file, &text[..text.len() - 2]).unwrap();
        assert_eq!(playhead(), 48_000, "no further than the start of the round");
    }

    /// A pass whose file can't be read now is not passed over in silence: the others are placed,
    /// the autosave is kept, and recovering again brings it back.
    #[test]
    fn a_midi_pass_that_cant_be_read_is_reported_and_can_be_recovered_later() {
        let dir = Gone(folder("autosave-midi-unread"));
        let (root, left) = midi_passes(&dir.0, &[&[key(1_000, 0x90), key(2_000, 0x80)], &[key(1_000, 0x90), key(2_000, 0x80)]]);
        let (log, aside) = (left.dir.join("midi-recording-1.jsonl"), dir.0.join("aside"));
        std::fs::rename(&log, &aside).unwrap();
        // (no file can be read here, whoever runs the test)
        std::fs::create_dir(&log).unwrap();
        let mut e = Engine::default();
        let got = recover_reporting(&mut e, &left).unwrap();
        assert_eq!(e.session().all_clips().count(), 1, "the other pass is placed");
        assert_eq!((got.keep_plan, got.midi_unread.len(), got.missing.len()), (Some(PlanKept::MidiUnread), 1, 0));

        std::fs::remove_dir(&log).unwrap();
        std::fs::rename(&aside, &log).unwrap();
        let mut e = Engine::default();
        let got = recover_reporting(&mut e, &leftovers(&root)[0]).unwrap();
        assert_eq!(e.session().all_clips().count(), 2);
        assert!(got.keep_plan.is_none() && got.midi_unread.is_empty(), "{got:?}");
    }

    /// A line cut short by the crash is no loss, a damaged one before the end is: what comes
    /// before it is placed and the rest is reported, but trying again wouldn't help.
    #[test]
    fn recovery_tells_a_damaged_midi_file_from_one_cut_short() {
        let dir = Gone(folder("autosave-midi-damaged"));
        let (_, left) = midi_passes(&dir.0, &[&[key(1_000, 0x90), key(2_000, 0x80)]]);
        let log = left.dir.join("midi-recording-1.jsonl");
        let whole = std::fs::read_to_string(&log).unwrap();
        let later = "[52000,0,144,62,100,false,0]\n[53000,0,128,62,0,false,0]\n";
        for (tail, unread, notes) in [("[3000,0,14", 0, 1), ("\0\0\0\0", 1, 1), (&format!("[3000,0,14\n{later}"), 1, 2)] {
            std::fs::write(&log, format!("{whole}{tail}")).unwrap();
            let mut e = Engine::default();
            let got = recover_reporting(&mut e, &left).unwrap();
            let clips: Vec<_> = e.session().all_clips().collect();
            let soundcraft_model::ClipContent::Midi { sequence } = &clips[0].content else { panic!("a MIDI clip") };
            assert_eq!((clips.len(), sequence.notes.len()), (1, notes), "{tail:?}");
            assert_eq!((got.midi_unread.len(), got.keep_plan), (unread, None), "{tail:?}");
        }
    }

    /// Damage that isn't even text costs its own line only. With the first line gone nothing says which tracks the
    /// notes are for, so the file stays, unless there is nothing after it.
    #[test]
    fn recovery_keeps_the_midi_around_damaged_bytes() {
        let dir = Gone(folder("autosave-midi-bytes"));
        let (_, left) = midi_passes(&dir.0, &[&[key(1_000, 0x90), key(2_000, 0x80)]]);
        let log = left.dir.join("midi-recording-1.jsonl");
        let whole = std::fs::read(&log).unwrap();
        let first = whole.iter().position(|&b| b == b'\n').unwrap() + 1;
        let bad = b"[3000,\xff\xfe\n";
        let later = b"[52000,0,144,62,100,false,0]\n[53000,0,128,62,0,false,0]\n";
        let unread = Some(PlanKept::MidiUnread);
        for (bytes, notes, kept) in
            [([&whole[..], bad, later].concat(), 2, None), ([&bad[..], &whole[first..]].concat(), 0, unread), (whole[..first / 2].to_vec(), 0, None)]
        {
            std::fs::write(&log, bytes).unwrap();
            let mut e = Engine::default();
            let got = recover_reporting(&mut e, &left).unwrap();
            assert_eq!((played(&e).len(), got.midi_unread.len(), got.keep_plan), (notes, 1, kept));
        }
    }

    /// The folder can be made as Record is pressed, but the session in it can't be written yet (a full disk).
    /// The MIDI beside it is of no use without the session, or with an older one that hasn't got its track, so that
    /// one is tried again.
    #[test]
    fn a_session_that_could_not_be_written_is_tried_again_while_midi_is_recorded() {
        for older in [false, true] {
            midi_beside_an_unwritten_session(older);
        }
    }

    fn midi_beside_an_unwritten_session(older: bool) {
        let dir = Gone(folder("autosave-midi-no-session"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 0,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let mut w = Writer {
            published: Arc::default(),
            root: root.clone(),
            failure: Arc::default(),
            worked: Arc::default(),
            received: 0,
            saved: Arc::default(),
            folder: None,
            previous: Vec::new(),
            pending: Some(Snapshot { session: e.session_arc(), origin: None, recording: Some((plan, false)), unanswered: None }),
            answer_time: ANSWER_TIME,
            reading: None,
            owed_note: None,
            again: false,
            take_folders: Vec::new(),
            midi: Vec::new(),
            midi_passes: 1,
            midi_held: 0,
            midi_stale: Vec::new(),
            last: None,
            written: Ok(()),
            retry: None,
            retry_time: RETRY,
        };
        if older {
            let newer = w.pending.replace(Snapshot { session: Engine::default().session_arc(), origin: None, recording: None, unanswered: None });
            w.write_pending();
            assert!(w.written.is_ok());
            w.pending = newer;
        }
        {
            let _full = crate::io::SessionLimit::set(1);
            w.write_pending();
        }
        assert!(w.folder.is_some() && w.written.is_err());
        let inputs = crate::io::midi_record_inputs(&e);
        let mut log = MidiLog::new(1, MidiRecording { start: 0, punch: None, looped: None, devices: Vec::new(), inputs });
        log.add(&[key(1_000, 0x90)], &[], 2_000);
        w.midi.push(log);
        // (what the writer does a second later)
        w.write_pending();
        w.write_midi();
        drop(w);
        let mut back = Engine::default();
        recover(&mut back, leftovers(&root).first().expect("nothing to recover")).unwrap();
        assert_eq!(back.session().all_clips().count(), 1, "an older session in the folder: {older}");
    }

    /// Input that was dropped while recording is told after a recovery too, as Stop tells it.
    #[test]
    fn recovery_reports_a_gap_in_the_recorded_midi() {
        for lost in [false, true] {
            let dir = Gone(folder("autosave-midi-gap"));
            let mut events = vec![key(1_000, 0x90), key(2_000, 0x80)];
            if lost {
                events.insert(1, key(1_500, MidiTakeEvent::LOST));
            }
            let (_, left) = midi_passes(&dir.0, &[&events]);
            let got = recover_reporting(&mut Engine::default(), &left).unwrap();
            assert_eq!((got.midi_gaps > 0, !got.midi_dropped.names.is_empty()), (lost, lost), "the input is named, as at Stop");
            assert!(got.keep_plan.is_none() && got.midi_unread.is_empty(), "{got:?}");
        }
    }

    /// The newest events were dropped and nothing came after them, so there is no mark of it in the take: only
    /// the count tells. What was dropped may be the loop going round, so the key still down is held to its end.
    #[test]
    fn recovery_reports_events_lost_at_the_end_of_the_recorded_midi() {
        let on_loop = soundcraft_time::Range::new(0, 96_000);
        for (lost, end) in [(0, 50_000), (3, 96_000)] {
            let dir = Gone(folder("autosave-midi-lost-tail"));
            let (w, left, plan) = midi_autosave(&dir.0);
            w.begin_midi(MidiRecording { looped: Some(on_loop), ..plan });
            w.midi_played(vec![key(1_000, 0x90)], Vec::new(), 50_000);
            w.midi_state(lost, Some(on_loop));
            w.midi_played(Vec::new(), Vec::new(), 50_000);
            w.flush().unwrap();
            let mut e = Engine::default();
            let got = recover_held(&mut e, &left());
            assert_eq!((got.midi_gaps > 0, played(&e)), (lost > 0, vec![(0, 96_000, 1_000, end)]));
        }
    }

    /// Playing on from somewhere else ends the loop the pass went round. What was played there is past the
    /// loop, and comes back where it was played, as Stop places it.
    #[test]
    fn recovery_goes_by_the_loop_the_pass_went_round_last() {
        let dir = Gone(folder("autosave-midi-loop-left"));
        let (w, left, plan) = midi_autosave(&dir.0);
        w.begin_midi(MidiRecording { looped: Some(soundcraft_time::Range::new(0, 48_000)), ..plan });
        w.midi_played(Vec::new(), Vec::new(), 20_000);
        w.midi_state(0, None);
        w.midi_played(vec![key(60_000, 0x90), key(72_000, 0x80)], Vec::new(), 96_000);
        w.flush().unwrap();
        let mut e = Engine::default();
        recover_held(&mut e, &left());
        assert_eq!(played(&e), [(0, 96_000, 60_000, 72_000)]);
    }

    /// With a pre-roll and no range selected, the pass is a punch from the insertion point on, without an end.
    #[test]
    fn recovery_brings_back_midi_recorded_after_a_pre_roll_to_an_insertion_point() {
        let dir = Gone(folder("autosave-midi-pre-roll"));
        let (w, left, plan) = midi_autosave(&dir.0);
        w.begin_midi(MidiRecording { punch: Some(soundcraft_time::Range::new(48_000, Samples::MAX)), ..plan });
        w.midi_played(vec![key(60_000, 0x90), key(72_000, 0x80)], Vec::new(), 96_000);
        w.flush().unwrap();
        let mut e = Engine::default();
        let got = recover_held(&mut e, &left());
        assert_eq!((played(&e), got.midi_unread.len()), (vec![(48_000, 96_000, 60_000, 72_000)], 0));
    }

    /// What a recovery after a crash now would bring back from the folder `dir`, which its writer still holds.
    fn recover_held(e: &mut Engine, dir: &Path) -> Recovered {
        recover_with_reader(e, &Leftover::newest(dir.to_owned()).unwrap(), open_session_linked).unwrap()
    }

    /// Lets no checkpoint be written into the autosave folder `dir` until this is dropped: files are where
    /// the next ones are made.
    struct NoCheckpoints(Vec<PathBuf>);

    impl NoCheckpoints {
        fn block(dir: &Path) -> NoCheckpoints {
            let paths: Vec<_> = (1..60).map(|n| dir.join(format!(".pending-{n}"))).collect();
            paths.iter().for_each(|p| std::fs::write(p, "").unwrap());
            NoCheckpoints(paths)
        }
    }

    impl Drop for NoCheckpoints {
        fn drop(&mut self) {
            self.0.iter().for_each(|p| std::fs::remove_file(p).unwrap());
        }
    }

    /// An open autosave in `dir` of a session with an instrument track in record, its folder, and a MIDI pass from the start of the timeline.
    fn midi_autosave(dir: &Path) -> (Autosaver, impl Fn() -> PathBuf, MidiRecording) {
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 0,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.flush().unwrap();
        let inputs = crate::io::midi_record_inputs(&e);
        let left = move || std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path()).find(|d| d.join("recording.json").is_file()).unwrap();
        (w, left, MidiRecording { start: 0, punch: None, looped: None, devices: Vec::new(), inputs })
    }

    /// The MIDI clips and notes of `e`: where each clip starts and ends, and each note in it, in samples.
    fn played(e: &Engine) -> Vec<(i64, i64, i64, i64)> {
        let s = e.session();
        let at =
            |clip: &soundcraft_model::Clip, tick| s.tempo.tick_to_samples(s.tempo.samples_to_ticks(clip.start, s.sample_rate) + tick, s.sample_rate);
        let notes = s.all_clips().flat_map(|c| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => {
                sequence.notes.iter().map(|n| (c.start, c.end(), at(c, n.start), at(c, n.end()))).collect::<Vec<_>>()
            }
            _ => Vec::new(),
        });
        notes.collect()
    }

    fn key(at: i64, status: u8) -> MidiTakeEvent {
        MidiTakeEvent { at, device: 0, status, data1: 60, data2: 100, echo: false }
    }

    /// An autosave in `dir`, left by a crash, with a file for each of `passes`, one after another
    /// on the timeline: its folder and what a recovery finds there.
    fn midi_passes(dir: &Path, passes: &[&[MidiTakeEvent]]) -> (PathBuf, Leftover) {
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let inputs = crate::io::midi_record_inputs(&e);
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 0,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.flush().unwrap();
        drop(w);
        let left = leftovers(&root).remove(0);
        for (n, events) in (1_u32..).zip(passes) {
            let start = i64::from(n) * 48_000;
            let events: Vec<_> = events.iter().map(|e| MidiTakeEvent { at: start + e.at, ..*e }).collect();
            let plan = MidiRecording { start, punch: None, looped: None, devices: vec!["Keys".into()], inputs: inputs.clone() };
            let mut log = MidiLog::new(u64::from(n), plan);
            log.add(&events, &[], start + 10_000);
            log.write(&left.dir).unwrap();
        }
        (root, left)
    }

    /// The project was saved as the autosave has it, and only a file beside that holds the MIDI played since: it is
    /// offered.
    #[test]
    fn midi_beside_an_autosave_that_is_saved_already_is_offered() {
        let dir = Gone(folder("autosave-midi-saved"));
        let (root, path) = (dir.0.join("Autosave"), dir.0.join("Song.scraft"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), e.path.clone(), None);
        w.flush().unwrap();
        // Saved again, with nothing changed since.
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let inputs = crate::io::midi_record_inputs(&e);
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: vec!["Keys".into()], inputs });
        w.midi_played(vec![key(1_000, 0x90), key(2_000, 0x80)], Vec::new(), 3_000);
        w.flush().unwrap();
        drop(w);
        let left = leftovers(&root);
        assert_eq!(left.len(), 1);
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(played(&r).len(), 1);
        std::fs::remove_file(left[0].dir.join("midi-recording-1.jsonl")).unwrap();
        assert!(leftovers(&root).is_empty(), "without it all is in the project");
    }

    /// Saving a session recovered beside damaged MIDI leaves the file of that MIDI where it is.
    #[test]
    fn damaged_midi_stays_when_the_recovered_session_is_saved() {
        let dir = Gone(folder("autosave-midi-damaged-saved"));
        for damaged in [true, false] {
            let (_, mut left) = midi_passes(&dir.0.join(damaged.to_string()), &[&[key(1_000, 0x90), key(2_000, 0x80)]]);
            // (no plan of audio in the checkpoint, which would keep the folder as well)
            let id = left.dir.clone();
            let mut a = Engine::default();
            recover(&mut a, &left).unwrap();
            let root = dir.0.join(format!("Again {damaged}"));
            let w = Autosaver::new(root.clone());
            w.write(a.session_arc(), None, None);
            w.flush().unwrap();
            drop(w);
            left = leftovers(&root).remove(0);
            let mut text = std::fs::read(id.join("midi-recording-1.jsonl")).unwrap();
            if damaged {
                text.extend(b"[3000,0,14\n[52000,0,144,62,100,false,0]\n");
            }
            let log = left.dir.join("midi-recording-1.jsonl");
            std::fs::write(&log, text).unwrap();
            let mut e = Engine::default();
            let got = recover_reporting(&mut e, &left).unwrap();
            assert_eq!((got.midi_unread.len(), got.keep_plan), (usize::from(damaged), None));
            crate::io::save_session(&mut e, &dir.0.join(format!("Song {damaged}.scraft")).to_string_lossy()).unwrap();
            assert_eq!(log.is_file(), damaged, "kept only when some of it couldn't be read");
        }
    }

    /// A discard that couldn't delete the MIDI is finished at the next start.
    #[test]
    fn midi_left_by_a_discard_is_deleted_at_the_next_start() {
        let dir = Gone(folder("autosave-midi-discarded"));
        let (root, left) = midi_passes(&dir.0, &[&[key(1_000, 0x90), key(2_000, 0x80)]]);
        let log = std::fs::read(left.dir.join("midi-recording-1.jsonl")).unwrap();
        discard(&left).unwrap();
        std::fs::create_dir_all(&left.dir).unwrap();
        std::fs::write(left.dir.join("midi-recording-1.jsonl"), log).unwrap();
        std::fs::write(left.dir.join(left.marker()), "").unwrap();
        sweep(&root);
        assert!(left.dir.is_dir(), "without the mark of a discard it is work");
        std::fs::write(left.dir.join(DISCARDED), "").unwrap();
        sweep(&root);
        assert!(!left.dir.exists());
    }

    /// Recording again right after Stop, before the autosave has the clips of the pass before.
    #[test]
    fn a_new_midi_pass_waits_for_the_clips_of_the_one_before() {
        let dir = folder("autosave-midi-again");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap();
        let pass = |start| MidiRecording { start, punch: None, looped: None, devices: Vec::new(), inputs: Vec::new() };
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 0,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.begin_midi(pass(1));
        w.flush().unwrap();
        w.midi_placed();
        e.session_mut().name = "With the clips".into();
        w.write(e.session_arc(), None, Some(plan));
        w.begin_midi(pass(2));
        w.midi_played(Vec::new(), Vec::new(), 10);
        let file = || std::fs::read_dir(&root).unwrap().flatten().next().unwrap().path();
        let started = Instant::now();
        while !midi_log::read(&file(), 0).iter().any(|(plan, ..)| plan.start == 2) {
            assert!(started.elapsed() < Duration::from_secs(20), "the second pass was never written");
            std::thread::yield_now();
        }
        let session = std::fs::read_to_string(file().join(SESSION)).unwrap();
        assert!(session.contains("With the clips"), "the second pass replaced the first before its clips were saved");
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_earlier_recording_keeps_its_take_folder_after_save_as_and_a_new_recording() {
        use crate::io::Take;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let project = |name: &str| dir.path().join(name).join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let recording = |name: &str, start| {
            let path = dir.path().join(name).join("Audio Files/Vox_01.wav");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [take_header(1, 48_000, 100).unwrap(), vec![0; 480 * 4]].concat()).unwrap();
            Recording {
                start,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            }
        };
        let writer = Autosaver::new(root.clone());
        let first = recording("First", 48_000);
        writer.write(e.session_arc(), Some(project("First")), Some(first.clone()));
        writer.write(e.session_arc(), Some(project("Second")), Some(first));
        writer.flush().unwrap();
        writer.write(e.session_arc(), Some(project("Second")), None);
        writer.flush().unwrap();
        writer.write(e.session_arc(), Some(project("Second")), Some(recording("Second", 96_000)));
        writer.flush().unwrap();
        drop(writer);

        let latest = leftovers(&root).remove(0);
        let earlier = latest.earlier().iter().find(|left| left.recording).unwrap();
        assert_eq!(earlier.origin, latest.origin);
        for (left, name, start) in [(earlier, "First", 48_000), (&latest, "Second", 96_000)] {
            let mut back = Engine::default();
            let skipped = recover(&mut back, left).unwrap();
            assert!(skipped.is_empty(), "{skipped:?}");
            let clips: Vec<_> = back.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!(clips, [(start, 480)]);
            assert_eq!(takes_folder(left), dir.path().join(name).join("Audio Files"));
        }
    }

    /// A change that couldn't be written leaves the last autosave whole: its plan still finds its
    /// take, though that recording has stopped and another one started somewhere else since.
    #[test]
    fn a_failed_write_after_stop_keeps_the_folders_of_the_plan_before_it() {
        use crate::io::Take;
        let dir = Gone(folder("autosave-take-failed-write"));
        let root = dir.0.join("Autosave");
        let file = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let plan = |folder: &str| {
            let path = dir.0.join(folder).join("Audio Files/Vox_01.wav");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [take_header(1, 48_000, 100).unwrap(), vec![0; 480 * 4]].concat()).unwrap();
            Recording {
                start: 48_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            }
        };
        let first = plan("First");
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), Some(file("First")), Some(first.clone()));
        w.write(e.session_arc(), Some(file("Second")), Some(first));
        w.flush().unwrap();
        let folder = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::create_dir(folder.join(SESSION).with_extension("tmp")).unwrap();
        w.write(e.session_arc(), Some(file("Second")), None);
        w.write(e.session_arc(), Some(file("Second")), Some(plan("Second")));
        assert!(w.flush().is_err());
        drop(w);
        let mut r = Engine::default();
        let skipped = recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(r.session().track(track).unwrap().clips().len(), 1, "{skipped:?}");
    }

    /// A plan that Stop couldn't remove is still on disk, so the folders it needs stay listed when
    /// the next recording starts elsewhere.
    #[test]
    fn a_plan_that_stop_couldnt_remove_keeps_its_folders() {
        use crate::io::Take;
        let dir = Gone(folder("autosave-take-plan-stays"));
        let root = dir.0.join("Autosave");
        let file = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let plan = |folder: &str| Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: dir.0.join(folder).join("Audio Files/Vox_01.wav"), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), Some(file("First")), Some(plan("First")));
        w.flush().unwrap();
        // The plan can't be removed: a folder stands where the file was.
        let folder = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(folder.join(RECORDING)).unwrap();
        std::fs::create_dir_all(folder.join(RECORDING).join("held")).unwrap();
        w.write(e.session_arc(), Some(file("First")), None);
        w.flush().unwrap();
        w.write(e.session_arc(), Some(file("Second")), Some(plan("Second")));
        let _ = w.flush();
        drop(w);
        let listed: Vec<PathBuf> = serde_json::from_str(&std::fs::read_to_string(folder.join(TAKE_FOLDERS)).unwrap()).unwrap();
        assert!(listed.contains(&dir.0.join("First").join("Audio Files")), "{listed:?}");
    }

    /// With a list that can't be written, the plan goes on to disk only while recovery finds its
    /// take without it: saved somewhere else, the autosave stays as it was.
    #[test]
    fn a_folder_list_that_cant_be_written_keeps_the_autosave_that_finds_the_take() {
        use crate::io::Take;
        let dir = Gone(folder("autosave-take-list-stale"));
        let root = dir.0.join("Autosave");
        let file = |folder: &str| dir.0.join(folder).join("Song.scraft").to_string_lossy().into_owned();
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let plan = |folder: &str| {
            let path = dir.0.join(folder).join("Audio Files/Vox_01.wav");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [take_header(1, 48_000, 100).unwrap(), vec![0; 480 * 4]].concat()).unwrap();
            Recording {
                start: 48_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            }
        };
        let w = Autosaver::new(root.clone());
        // An earlier recording leaves its list behind.
        w.write(e.session_arc(), Some(file("First")), Some(plan("First")));
        w.write(e.session_arc(), Some(file("First")), None);
        w.flush().unwrap();
        let folder = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::create_dir(folder.join(TAKE_FOLDERS).with_extension("tmp")).unwrap();
        let second = plan("Second");
        w.write(e.session_arc(), Some(file("Second")), Some(second.clone()));
        w.flush().unwrap();
        w.write(e.session_arc(), Some(file("Third")), Some(second));
        assert!(w.flush().is_err());
        drop(w);
        let mut r = Engine::default();
        let skipped = recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert_eq!(r.session().track(track).unwrap().clips().len(), 1, "{skipped:?}");
    }

    /// The folder list is no use to a take in a Media Folder, so a list that can't be written
    /// doesn't keep its plan from the disk (it is reported).
    #[test]
    fn a_folder_list_that_cant_be_written_doesnt_stop_the_plan() {
        let dir = Gone(folder("autosave-take-list-fails"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox"})).unwrap();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        w.flush().unwrap();
        let folder = std::fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(folder.join(RECORDING)).unwrap();
        std::fs::create_dir(folder.join(TAKE_FOLDERS).with_extension("tmp")).unwrap();
        w.write(e.session_arc(), None, Some(plan));
        w.flush().unwrap();
        assert!(folder.join(RECORDING).is_file(), "the plan is written");
        assert!(w.failure().is_some(), "the list's failure is reported");
    }

    /// A folder whose name isn't UTF-8 can't be listed, but the work itself is still autosaved.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_that_isnt_utf8_doesnt_stop_the_autosave_of_a_recording() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = Gone(folder("autosave-not-utf8"));
        let root = dir.0.join(std::ffi::OsStr::from_bytes(b"Auto\xffsave"));
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox"})).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(
            e.session_arc(),
            None,
            Some(Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            }),
        );
        w.flush().unwrap();
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        assert!(r.session().track_by_name("Vox").is_some());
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
        e.session_mut().timecode_start = 100_000;
        let take = root.join(sanitize_name(&e.session().name)).join("Audio Files/Vox_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let audio = |n: usize| (0..n).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect::<Vec<u8>>();
        std::fs::write(&take, [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        std::fs::write(take_part(&take, 2), [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        std::fs::write(take_part(&take, 3), [take_header(1, 48_000, 100).unwrap(), audio(250)].concat()).unwrap();
        let plan = Recording {
            start: 48_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.length)).collect();
        assert_eq!(clips, [("Vox_01".into(), 48_000, 300), ("Vox_01-2".into(), 48_300, 300), ("Vox_01-3".into(), 48_600, 250)]);
        let stamps: Vec<_> = r.session().sources.iter().map(|src| src.time_reference).collect();
        assert_eq!(stamps, [148_000, 148_300, 148_600], "counted from the start of the recovered session");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass that was allowed to cut an edit-locked clip, run earlier in the same process, does not allow the
    /// recovered one to: its take is held, and the locked clip stays whole.
    #[test]
    fn recovery_never_cuts_an_edit_locked_clip_by_an_earlier_passs_choice() {
        use crate::io::{OverEditLocked, Take};
        let dir = folder("autosave-locked-take");
        let root = dir.join("Autosave");
        let mut e = Engine::default();
        let track =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let takes = root.join(sanitize_name(&e.session().name)).join("Audio Files");
        std::fs::create_dir_all(&takes).unwrap();
        let audio = |n: usize| (0..n).flat_map(|i| (i as f32 / 1000.0).to_le_bytes()).collect::<Vec<u8>>();
        let (base, take) = (takes.join("Base_01.wav"), takes.join("Vox_01.wav"));
        std::fs::write(&base, [take_header(1, 48_000, 900).unwrap(), audio(900)].concat()).unwrap();
        std::fs::write(&take, [take_header(1, 48_000, 300).unwrap(), audio(300)].concat()).unwrap();
        let clip = crate::io::add_recording(&mut e, 0, vec![(track, base)], None)[0];
        e.execute("clip.edit_lock", &json!({"clips": [clip.0]})).unwrap();
        let plan = Recording {
            start: 300,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = Engine::default();
        r.execute("transport.record", &json!({"over_edit_locked": "place"})).unwrap();
        assert_eq!(r.over_edit_locked, OverEditLocked::Place);
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
        assert_eq!(clips, [(0, 900, true)]);
        assert_eq!(r.locked_takes.held.len(), 1, "the take is held");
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
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        // The autosave as the pass was under way, with its plan.
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan.clone()));
        drop(w);
        // Stop places the punch; the session it gives is never autosaved.
        let placed = crate::io::finish_recording(&mut e, &plan, vec![(track, take.clone()), (track, take_part(&take, 2))]);
        assert_eq!(placed.clips.len(), 1);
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
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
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
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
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

    /// A loop take the user discarded while its drive was away isn't recovered; one stopped past the middle of its first
    /// pass, or cut off anywhere in it, is.
    #[test]
    fn a_loop_take_the_user_discarded_while_its_drive_was_away_isnt_recovered() {
        use crate::io::{Take, finish_recording_cut_off, finish_recording_keeping};
        let dir = folder("autosave-managed-discarded-loop");
        let _gone = Gone(dir.clone());
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let audio: Vec<f32> = (0..700).map(|i| i as f32 / 700.0).collect();
        for (n, (asked, len, comes_back)) in [(true, 400usize, false), (true, 700, true), (false, 400, true)].into_iter().enumerate() {
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let vox =
                soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let take = managed_take(&media, &format!("Vox_{n}.wav"), &audio[..len], &[len]);
            let plan = Recording {
                start: 0,
                pass: Some(1_000),
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let aside = dir.join("aside.wav");
            std::fs::rename(&take, &aside).unwrap();
            let takes = vec![(vox, take.clone())];
            let (placed, kept) = if asked { finish_recording_keeping(&mut e, &plan, takes) } else { finish_recording_cut_off(&mut e, &plan, takes) };
            std::fs::rename(&aside, &take).unwrap();
            assert!(placed.clips.is_empty());

            let root = dir.join(format!("Autosave {n}"));
            let w = Autosaver::new(root.clone());
            w.write_plan(e.session_arc(), None, kept, asked);
            drop(w);
            let mut r = engine();
            recover(&mut r, &leftovers(&root)[0]).unwrap();
            let clips: Vec<_> = r.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!(clips, if comes_back { vec![(0, len as i64)] } else { vec![] }, "asked {asked}, {len}");
        }
    }

    /// A pass cut off early in its first round, whose second file Stop couldn't read: recovery places the rest where it was
    /// recorded, on a playlist of its own.
    #[test]
    fn the_rest_of_a_first_loop_pass_in_a_file_stop_cant_read_is_recovered() {
        use crate::io::{Take, finish_recording_cut_off};
        let dir = folder("autosave-managed-loop-parts");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let vox =
            soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
        let audio: Vec<f32> = (0..700).map(|i| i as f32 / 700.0).collect();
        let take = managed_take(&media, "Vox_01.wav", &audio, &[400, 300]);
        let plan = Recording {
            start: 0,
            pass: Some(1_000),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let part = take_part(&take, 2);
        fail_reads_of(&part, false);
        let (placed, kept) = finish_recording_cut_off(&mut e, &plan, vec![(vox, take.clone()), (vox, part.clone())]);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        assert_eq!(placed.clips.len(), 1);

        let w = Autosaver::new(root.clone());
        w.write_plan(e.session_arc(), None, kept, false);
        drop(w);
        let mut r = engine();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let track = r.session().track(vox).unwrap();
        let clips: Vec<Vec<_>> = track.playlists.iter().map(|p| p.clips.iter().map(|c| (c.start, c.length)).collect()).collect();
        assert_eq!(clips, [vec![(0, 400)], vec![(400, 300)]]);
    }

    /// The second file of a loop take was deleted while its first is still in the folder: recovery can't go on
    /// after the first, so Stop's own rule holds for the pass that was cut short, and no plan is kept.
    #[test]
    fn a_loop_take_whose_next_file_was_deleted_ends_as_stop_ends_it() {
        use crate::io::Take;
        let dir = folder("autosave-managed-loop-part-deleted");
        let _gone = Gone(dir.clone());
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut e = Engine::default();
        e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let take = managed_take(&media, "Vox_01.wav", &[0.5; 1_300], &[1_000, 300]);
        let part = take_part(&take, 2);
        std::fs::remove_file(&part).unwrap();
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        let plan = Recording {
            start: 120,
            pass: Some(800),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take), (track, part)]);
        let clips: Vec<_> = e.session().track(track).unwrap().playlists.iter().flat_map(|p| &p.clips).map(|c| (c.start, c.length)).collect();
        assert_eq!((clips, kept), (vec![(120, 800)], None), "the 200 samples of the second pass are under half of it");
    }

    /// Makes every read of the take file recorded at `path` fail, until `FAIL_TAKE_READ_OF` is cleared: with
    /// `refused`, under the name it was recorded under, as its Media Folder refuses it another; else under the
    /// name it gets there. Its file stays where it is, since one missing beside the take's others was deleted.
    fn fail_reads_of(path: &Path, refused: bool) {
        let names = crate::io::take_names(path);
        let name = names[usize::from(!refused)].file_name().unwrap().to_string_lossy().into_owned();
        crate::io::FAIL_TAKE_READ_OF.set(Some(Box::leak(name.into_boxed_str())));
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
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![
                Take { track: vox, path: vox_take.clone(), channels: 1, bus: false, input_offset: 0 },
                Take { track: gtr, path: gtr_take.clone(), channels: 1, bus: false, input_offset: 0 },
            ],
            new_playlists: false,
            placed: Vec::new(),
        };
        let clips = |e: &Engine, t| e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();

        // The second part can't be read at Stop, though it is there: its folder is connected and
        // holds other files, so a missing file would be one deleted, which recovery gives up.
        let part = take_part(&vox_take, 2);
        let takes = vec![(vox, vox_take.clone()), (vox, part.clone()), (gtr, gtr_take.clone())];
        // (with the hyphen: the first part's own name is `Vox_01-`, then an id that can start with a 2)
        crate::io::FAIL_TAKE_READ_OF.set(Some("Vox_01-2-"));
        let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, takes);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        assert_eq!(placed.clips.len(), 2);
        assert_eq!((clips(&e, vox), clips(&e, gtr)), (vec![(120, 1_200)], vec![(120, 500)]));
        let kept_plan = kept.as_ref().unwrap();
        assert_eq!((&kept_plan.takes[..], kept_plan.start), (&plan.takes[..1], 120), "only the take Stop couldn't finish");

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

    /// The plan Stop keeps for a Media Folder take it couldn't read carries the take's measured
    /// placement offset, and recovery places the rest by it: each part once, moved as the part Stop
    /// placed was, and cropped at the record start the same way.
    #[test]
    fn a_kept_media_folder_plan_places_the_rest_by_its_placement_offset() {
        use crate::io::Take;
        // Placement offset, then the clips Stop and recovery leave together.
        for (offset, expected) in [(-50, vec![(170, 1_200), (1_370, 400)]), (100, vec![(120, 1_100), (1_220, 400)])] {
            let dir = folder(&format!("autosave-managed-offset-{offset}"));
            let _gone = Gone(dir.clone());
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let vox =
                soundcraft_model::TrackId(e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap());
            let voice: Vec<f32> = (0..1_600).map(|i| i as f32 / 1_600.0).collect();
            let take = managed_take(&media, "Vox_01.wav", &voice, &[1_200, 400]);
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                placement_offset: offset,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let clips = |e: &Engine| e.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>();
            let (part, aside) = (take_part(&take, 2), dir.join("aside.wav"));
            // (a file that is gone from a connected folder counts as deleted: this one is there, unreadable)
            std::fs::rename(&part, &aside).unwrap();
            std::fs::write(&part, b"unreadable").unwrap();
            let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(vox, take.clone()), (vox, part.clone())]);
            std::fs::rename(&aside, &part).unwrap();
            assert_eq!(placed.clips.len(), 1, "{offset}");
            assert_eq!(kept.as_ref().map(|k| k.placement_offset), Some(offset), "{offset}: the kept plan keeps the measured offset");
            assert_eq!(clips(&e), expected[..1], "{offset}: the part Stop read, moved by the offset");
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, kept);
            drop(w);
            let left = leftovers(&root).remove(0);
            let mut r = engine();
            assert_eq!(recover_with_status(&mut r, &left).unwrap(), (Vec::<String>::new(), None), "{offset}");
            assert_eq!(clips(&r), expected, "{offset}: the rest by the same offset, nothing placed twice");
        }
    }

    /// A take whose file is gone from a Media Folder that is connected and holds other files was
    /// deleted: recovery gives it up, so Stop keeps no plan for it and doesn't promise one. In an
    /// empty folder, which may be the mount point of a drive that is away, the plan is kept.
    #[test]
    fn a_media_folder_take_deleted_from_a_connected_folder_keeps_no_plan() {
        use crate::io::Take;
        for other in [true, false] {
            let dir = folder(&format!("autosave-managed-stop-deleted-{other}"));
            let _gone = Gone(dir.clone());
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            let mut track = |name: &str| {
                soundcraft_model::TrackId(e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap()["tracks"][0].as_u64().unwrap())
            };
            let (vox, gtr) = (track("Vox"), track("Gtr"));
            let audio: Vec<f32> = (0..500).map(|i| i as f32 / 500.0).collect();
            // The first take's file isn't there; the second's is, when there is one.
            let missing = crate::io::take_into(&media, Path::new("Vox_01.wav"));
            let mut takes = vec![(vox, missing.clone())];
            let mut plan_takes = vec![Take { track: vox, path: missing, channels: 1, bus: false, input_offset: 0 }];
            if other {
                let present = managed_take(&media, "Gtr_01.wav", &audio, &[500]);
                takes.push((gtr, present.clone()));
                plan_takes.push(Take { track: gtr, path: present, channels: 1, bus: false, input_offset: 0 });
            }
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: plan_takes,
                new_playlists: false,
                placed: Vec::new(),
            };
            let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, takes);
            assert_eq!(placed.clips.len(), usize::from(other), "other file: {other}");
            assert_eq!(placed.load_errors.len(), 1, "the missing file is reported: {:?}", placed.load_errors);
            let kept_plan = Some(Recording { takes: vec![plan.takes[0].clone()], ..plan.clone() });
            assert_eq!(kept, if other { None } else { kept_plan }, "other file: {other}");
        }
    }

    /// A take of several files recorded into a Media Folder, stopped as the drive goes away before
    /// its second file is read. What Stop placed stays as it is, and recovering the plan it keeps
    /// places the rest, once: also when the first file couldn't get its name in the folder (its
    /// audio is kept with the session, not linked), and when loop recording split it into passes,
    /// wherever in a pass that file ended, and once that file itself is gone while its audio is
    /// still kept with the session.
    #[test]
    fn a_take_stop_placed_part_of_is_recovered_from_where_it_ended() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        for (refused, gone, pass, first, starts) in [
            (true, false, None, 1_200, vec![120, 1_320]),
            (true, true, None, 1_200, vec![120, 1_320]),
            (false, false, Some(800), 1_200, vec![120, 120, 520, 120]),
            (true, false, Some(800), 1_200, vec![120, 120, 520, 120]),
            (true, true, Some(800), 1_200, vec![120, 120, 520, 120]),
            // A pass that has only just begun is kept too, and the first pass can be the one cut.
            (true, false, Some(800), 1_650, vec![120, 120, 120, 170]),
            (true, false, Some(2_400), 1_200, vec![120, 1_320]),
        ] {
            let dir = folder(&format!("autosave-managed-stop-part-{refused}-{gone}-{pass:?}-{first}").replace(['(', ')'], "-"));
            let _gone = Gone(dir.clone());
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
            let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
            let audio: Vec<f32> = (0..2_400).map(|i| (i + 1) as f32 / 2_400.0).collect();
            let take = managed_take(&media, "Vox 1.5_01.wav", &audio, &[first, 2_400 - first]);
            let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
            let plan = Recording {
                start: 120,
                pass,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            };

            let part = take_part(&take, 2);
            fail_reads_of(&part, refused);
            REFUSE_PUBLICATION.set(refused);
            let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part.clone())]);
            REFUSE_PUBLICATION.set(false);
            crate::io::FAIL_TAKE_READ_OF.set(None);
            assert!(!placed.clips.is_empty());
            // What each clip plays, and where; of a loop take, each numbered take in the Clip List.
            let heard = |e: &Engine| {
                let s = e.session();
                let samples = |id| &s.pool.get(id).unwrap().buffer.channels[0];
                let mut heard: Vec<(i64, Vec<f32>)> = if pass.is_some() {
                    let numbered = s.sources.iter().filter(|src| src.name.starts_with("Vox 1.5_01-0"));
                    numbered.map(|src| (src.time_reference as i64, samples(src.id).clone())).collect()
                } else {
                    let clips = s.track(track).unwrap().clips().iter();
                    clips.map(|c| (c.start, samples(c.source().unwrap())[c.source_offset() as usize..][..c.length as usize].to_vec())).collect()
                };
                heard.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
                heard
            };
            let before = heard(&e);

            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, kept);
            drop(w);
            if gone {
                std::fs::remove_file(&take).unwrap();
            }
            let left = leftovers(&root).remove(0);
            assert!(left.recording, "refused {refused}, pass {pass:?}: the plan of the rest is kept");
            let mut r = engine();
            assert_eq!(recover_with_status(&mut r, &left).unwrap(), (Vec::<String>::new(), None));
            let after = heard(&r);
            assert_eq!(after[..before.len()], before[..], "what Stop placed isn't placed again");
            assert_eq!(after.iter().flat_map(|(_, a)| a.clone()).collect::<Vec<_>>(), audio, "the whole take, once");
            // Each file's clips are where the take put them: one after another, or from the start of the loop.
            assert_eq!(after.iter().map(|(at, _)| *at).collect::<Vec<_>>(), starts);
            let playlists = r.session().track(track).unwrap().playlists.iter().map(|p| p.clips.len()).collect::<Vec<_>>();
            assert_eq!(playlists, if pass.is_some() { vec![1, 1] } else { vec![2] }, "the rest of a loop take has a playlist of its own");
            if pass.is_some() {
                let clips = |e: &Engine| e.session().track(track).unwrap().playlists[0].clips.clone();
                assert_eq!(clips(&r), clips(&e), "what Stop put on the track's playlist stays as it is");
                let mut names: Vec<_> = r.session().sources.iter().map(|src| &src.name).collect();
                names.sort();
                names.dedup();
                assert_eq!(names.len(), r.session().sources.len(), "no two takes share a name");
            }
        }
    }

    /// What Stop placed is only left alone while the session still has it: undone, or with its
    /// audio lost from the autosave, it is recovered with the rest.
    #[test]
    fn a_placed_part_the_session_no_longer_has_is_recovered_too() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        for undone in [true, false] {
            let dir = folder(&format!("autosave-managed-stop-part-gone-{undone}"));
            let _gone = Gone(dir.clone());
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
            let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
            let audio: Vec<f32> = (0..2_400).map(|i| (i + 1) as f32 / 2_400.0).collect();
            let take = managed_take(&media, "Vox_01.wav", &audio, &[1_200, 1_200]);
            let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            };
            let part = take_part(&take, 2);
            fail_reads_of(&part, true);
            REFUSE_PUBLICATION.set(true);
            let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take), (track, part.clone())]);
            REFUSE_PUBLICATION.set(false);
            crate::io::FAIL_TAKE_READ_OF.set(None);
            if undone {
                // Another file can get the ids the undone recording had.
                e.execute("edit.undo", &json!({})).unwrap();
                let other = dir.join("Other.wav");
                std::fs::write(&other, take_header(1, 48_000, 500).unwrap()).unwrap();
                std::fs::OpenOptions::new().append(true).open(&other).unwrap().write_all(&[0; 2_000]).unwrap();
                e.execute("file.import_audio", &json!({"path": other})).unwrap();
            }
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, kept);
            drop(w);
            let left = leftovers(&root).remove(0);
            if !undone {
                std::fs::remove_dir_all(left.dir.join("Audio Files")).unwrap();
            }
            let mut r = engine();
            let (missing, keep) = recover_with_status(&mut r, &left).unwrap();
            assert_eq!((missing.len(), keep), (usize::from(!undone), None));
            let s = r.session();
            let heard: Vec<(i64, f32)> = s
                .track(track)
                .unwrap()
                .clips()
                .iter()
                .map(|c| (c.start, s.pool.get(c.source().unwrap()).unwrap().buffer.channels[0][c.source_offset() as usize]))
                .collect();
            assert_eq!(heard, [(120, audio[0]), (1_320, audio[1_200])], "undone: {undone}");
        }
    }

    /// The part of a loop take Stop placed was undone and something else recorded there: the take
    /// comes back whole beside it.
    #[test]
    fn a_recovered_loop_take_leaves_what_replaced_its_undone_part() {
        use crate::io::Take;
        let dir = folder("autosave-managed-stop-part-replaced");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let audio = vec![0.5; 2_400];
        let take = managed_take(&media, "Vox_01.wav", &audio, &[1_200, 1_200]);
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        let plan = Recording {
            start: 120,
            pass: Some(2_400),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let part = take_part(&take, 2);
        fail_reads_of(&part, false);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take), (track, part.clone())]);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        e.execute("edit.undo", &json!({})).unwrap();
        let other = managed_take(&media, "Other_01.wav", &[0.25; 600], &[600]);
        crate::io::add_recording(&mut e, 300, vec![(track, other)], None);
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        let mut r = engine();
        recover(&mut r, &leftovers(&root).remove(0)).unwrap();
        let playlists = &r.session().track(track).unwrap().playlists;
        let clips = playlists.iter().map(|p| p.clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(clips, [vec![(300, 600)], vec![(120, 1_200), (1_320, 1_200)]]);
    }

    /// A session on a drive that goes away as Stop reads its takes, whole or after the first part of
    /// one: the plan is kept, also by a recovery while the drive is still away, and recovering
    /// with the drive back places the rest of the take once, where it was recorded. A take
    /// deleted from a folder that is there is given up.
    #[test]
    fn a_take_stop_cant_read_as_the_sessions_drive_goes_away_is_recovered_once_it_is_back() {
        use crate::io::Take;
        for parts in [&[1_600][..], &[1_200, 400]] {
            let dir = folder(&format!("autosave-session-away-{}", parts.len()));
            let _gone = Gone(dir.clone());
            let (drive, away, root) = (dir.join("drive"), dir.join("away"), dir.join("Autosave"));
            let (song, audio_files) = (drive.join("Song.scraft"), drive.join("Audio Files"));
            let mut e = Engine::default();
            let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
            let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
            e.execute("session.save", &json!({"path": song})).unwrap();
            std::fs::create_dir_all(&audio_files).unwrap();
            let audio: Vec<f32> = (0..1_600).map(|i| (i + 1) as f32 / 1_600.0).collect();
            let take = audio_files.join("Vox_01.wav");
            let files: Vec<PathBuf> = (1..=parts.len()).map(|n| if n == 1 { take.clone() } else { take_part(&take, n) }).collect();
            let mut from = 0;
            for (path, len) in files.iter().zip(parts) {
                let header = crate::io::take_header(path, 48_000, 1, *len as u64).unwrap();
                std::fs::write(path, [header, audio[from..from + len].iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
                from += len;
            }
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                placement_offset: 0,
                record_offset: 0,
                new_playlists: false,
                placed: Vec::new(),
            };
            let takes = || files.iter().map(|f| (track, f.clone())).collect::<Vec<_>>();
            let last = files.last().unwrap();

            // Deleted from a folder that is there: nothing to wait for.
            let aside = dir.join("aside.wav");
            std::fs::rename(last, &aside).unwrap();
            let mut deleted = Engine::default();
            *deleted.session_mut() = e.session().clone();
            assert_eq!(crate::io::finish_recording_keeping(&mut deleted, &plan, takes()).1, None);
            std::fs::rename(&aside, last).unwrap();

            // Still listed, but it can't be read.
            let mut failing = Engine::default();
            *failing.session_mut() = e.session().clone();
            crate::io::FAIL_TAKE_READS.set(true);
            let kept = crate::io::finish_recording_keeping(&mut failing, &plan, takes()).1;
            crate::io::FAIL_TAKE_READS.set(false);
            assert_eq!(kept.as_ref().map(|k| &k.takes), Some(&plan.takes), "{parts:?}");

            // The drive goes away once the parts before the last were read.
            let kept = if parts.len() == 1 {
                std::fs::rename(&drive, &away).unwrap();
                crate::io::finish_recording_keeping(&mut e, &plan, takes()).1
            } else {
                AWAY_AT_TAKE.set(Some((last.clone(), drive.clone(), away.clone())));
                crate::io::finish_recording_keeping(&mut e, &plan, takes()).1
            };
            assert_eq!(kept.as_ref().map(|k| &k.takes), Some(&plan.takes), "{parts:?}");
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), song.to_str().map(str::to_owned), kept);
            drop(w);

            let left = leftovers(&root).remove(0);
            let (_, waiting) = recover_with_status(&mut Engine::default(), &left).unwrap();
            assert_eq!(waiting, Some(PlanKept::SessionAway), "{parts:?}: still away");

            // The drive is back, but drops out again before the take that recovery repaired is read.
            std::fs::rename(&away, &drive).unwrap();
            AWAY_AT_TAKE.set(Some((last.clone(), drive.clone(), away.clone())));
            let (_, waiting) = recover_with_status(&mut Engine::default(), &left).unwrap();
            assert_eq!(waiting, Some(PlanKept::SessionAway), "{parts:?}: away while the take was placed");

            std::fs::rename(&away, &drive).unwrap();
            let mut r = Engine::default();
            assert_eq!(recover_with_status(&mut r, &left).unwrap(), (Vec::new(), None), "{parts:?}");
            let s = r.session();
            let clips = s.track(track).unwrap().clips();
            let heard: Vec<f32> = clips
                .iter()
                .flat_map(|c| {
                    let from = c.source_offset() as usize;
                    s.pool.get(c.source().unwrap()).unwrap().buffer.channels[0][from..from + c.length as usize].to_vec()
                })
                .collect();
            assert_eq!(heard, audio, "{parts:?}: the whole take, once");
            assert!(clips[0].start == 120 && clips.windows(2).all(|c| c[1].start == c[0].start + c[0].length), "{parts:?}");
        }
    }

    /// A session saved in `dir` with a take of two files in its folder. Stop placed the first and keeps
    /// the plan of the second, which it couldn't read then.
    fn placed_in_part(dir: &Path) -> (Engine, soundcraft_model::TrackId, [PathBuf; 2], Option<Recording>) {
        let (song, audio_files) = (dir.join("Song.scraft"), dir.join("Audio Files"));
        let mut e = Engine::default();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        e.execute("session.save", &json!({"path": song})).unwrap();
        std::fs::create_dir_all(&audio_files).unwrap();
        let take = audio_files.join("Vox_01.wav");
        let files = [take.clone(), take_part(&take, 2)];
        for path in &files {
            let header = crate::io::take_header(path, 48_000, 1, 1_200).unwrap();
            std::fs::write(path, [header, 0.5_f32.to_le_bytes().repeat(1_200)].concat()).unwrap();
        }
        let plan = json!({"start": 120, "pass": null, "punch": null, "rate": 48_000, "takes": [{"track": track, "path": take, "channels": 1}]});
        let plan: Recording = serde_json::from_value(plan).unwrap();
        fail_reads_of(&files[1], true);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, files.iter().map(|f| (track, f.clone())).collect());
        crate::io::FAIL_TAKE_READ_OF.set(None);
        assert_eq!(kept.as_ref().map(|k| k.placed.len()), Some(1));
        (e, track, files, kept)
    }

    /// The first file of a take in the session's folder was undone, and a file imported since got its
    /// name and id: the whole take is recovered beside it, also when the import is as long as that
    /// file, as every file a take filled is.
    #[test]
    fn an_undone_part_in_the_sessions_folder_is_recovered_though_an_import_has_its_name() {
        for frames in [500, 1_200] {
            let dir = folder(&format!("autosave-session-same-name-{frames}"));
            let _gone = Gone(dir.clone());
            let root = dir.join("Autosave");
            let (mut e, track, _, kept) = placed_in_part(&dir);
            let undone = e.session().sources[0].clone();
            e.execute("edit.undo", &json!({})).unwrap();
            let other = dir.join("Vox_01.wav");
            std::fs::write(&other, [take_header(1, 48_000, frames).unwrap(), vec![0; frames as usize * 4]].concat()).unwrap();
            e.execute("file.import_audio", &json!({"path": other})).unwrap();
            let import = &e.session().sources[0];
            assert_eq!((import.id, &import.name), (undone.id, &undone.name));
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), dir.join("Song.scraft").to_str().map(str::to_owned), kept);
            drop(w);
            let mut r = Engine::default();
            assert_eq!(recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap(), (Vec::new(), None));
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!(clips, [(120, 1_200), (1_320, 1_200)], "an import of {frames}");
        }
    }

    /// Save As took the audio of a take's first file along, and that file lost its end or is gone since:
    /// what Stop placed stays, and the rest goes where it was recorded.
    #[test]
    fn the_rest_of_a_take_in_the_sessions_folder_stays_in_time_after_save_as() {
        for gone in [false, true] {
            let dir = folder(&format!("autosave-session-part-saved-{gone}"));
            let _gone = Gone(dir.clone());
            let (root, second) = (dir.join("Autosave"), dir.join("Second").join("Song.scraft"));
            let (mut e, track, files, kept) = placed_in_part(&dir);
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), dir.join("Song.scraft").to_str().map(str::to_owned), kept.clone());
            w.flush().unwrap();
            std::fs::create_dir_all(second.parent().unwrap()).unwrap();
            e.execute("session.save_as", &json!({"path": second})).unwrap();
            w.write(e.session_arc(), second.to_str().map(str::to_owned), kept);
            drop(w);
            if gone {
                std::fs::remove_file(&files[0]).unwrap();
            } else {
                let whole = std::fs::read(&files[0]).unwrap();
                std::fs::write(&files[0], &whole[..whole.len() - 300 * 4]).unwrap();
            }
            let mut r = Engine::default();
            assert_eq!(recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap(), (Vec::new(), None), "gone: {gone}");
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!((clips, r.session().sources.len()), (vec![(120, 1_200), (1_320, 1_200)], 2), "gone: {gone}");
        }
    }

    /// A loop take in the session's folder whose second file Stop can't read: the pass that goes on
    /// in it keeps its start, however short, and recovery places the rest of it. A file that
    /// doesn't start like a take isn't waited for.
    #[test]
    fn a_loop_take_stop_cant_read_to_its_end_in_the_sessions_folder_is_finished_by_recovery() {
        use crate::io::Take;
        let dir = folder("autosave-session-away-loop");
        let _gone = Gone(dir.clone());
        let (drive, away, root) = (dir.join("drive"), dir.join("away"), dir.join("Autosave"));
        let (song, audio_files) = (drive.join("Song.scraft"), drive.join("Audio Files"));
        let mut e = Engine::default();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        e.execute("session.save", &json!({"path": song})).unwrap();
        std::fs::create_dir_all(&audio_files).unwrap();
        let audio: Vec<f32> = (0..1_600).map(|i| (i + 1) as f32 / 1_600.0).collect();
        let take = audio_files.join("Vox_01.wav");
        let files = [take.clone(), take_part(&take, 2)];
        for (path, part) in files.iter().zip([&audio[..1_200], &audio[1_200..]]) {
            let header = crate::io::take_header(path, 48_000, 1, part.len() as u64).unwrap();
            std::fs::write(path, [header, part.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
        }
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        // The second pass is 200 samples into the first file, and 600 with the second one.
        let plan = Recording {
            start: 0,
            pass: Some(1_000),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let recorded = || files.iter().map(|f| (track, f.clone())).collect::<Vec<_>>();
        // Each pass is a take of its own in the Clip List.
        let heard = |e: &Engine| {
            let s = e.session();
            let passes = s.sources.iter().filter(|src| src.name.starts_with("Vox_01-0"));
            let mut passes: Vec<Vec<f32>> = passes.map(|src| s.pool.get(src.id).unwrap().buffer.channels[0].clone()).collect();
            passes.sort_by(|a, b| a[0].total_cmp(&b[0]));
            passes.concat()
        };

        // A damaged second file: waiting wouldn't make it readable.
        let good = std::fs::read(&files[1]).unwrap();
        std::fs::write(&files[1], [b"JUNK", &good[4..]].concat()).unwrap();
        let mut damaged = Engine::default();
        *damaged.session_mut() = e.session().clone();
        assert_eq!(crate::io::finish_recording_keeping(&mut damaged, &plan, recorded()).1, None);
        std::fs::write(&files[1], good).unwrap();

        // Only the second file can't be read, or the whole drive is gone: not even the first can be loaded, or it was
        // just before the drive went.
        let session = e.session().clone();
        for (gone, late, now) in [(false, false, &audio[..1_200]), (true, false, &[][..]), (true, true, &audio[..1_200])] {
            let mut e = Engine::default();
            *e.session_mut() = session.clone();
            let aside = dir.join("aside.wav");
            if gone {
                AWAY_AT_DECODE.set(late);
                AWAY_AT_TAKE.set(Some((files[1].clone(), drive.clone(), away.clone())));
            } else {
                std::fs::rename(&files[1], &aside).unwrap();
                std::fs::create_dir(&files[1]).unwrap();
            }
            let kept = crate::io::finish_recording_keeping(&mut e, &plan, recorded()).1;
            AWAY_AT_DECODE.set(false);
            assert_eq!(kept.as_ref().map(|k| &k.takes), Some(&plan.takes), "drive gone: {gone}, late: {late}");
            assert_eq!(heard(&e), now, "drive gone: {gone}, late: {late}");
            let root = root.join(format!("{gone}-{late}"));
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), song.to_str().map(str::to_owned), kept);
            drop(w);

            if gone {
                std::fs::rename(&away, &drive).unwrap();
            } else {
                std::fs::remove_dir(&files[1]).unwrap();
                std::fs::rename(&aside, &files[1]).unwrap();
            }
            let mut r = Engine::default();
            assert_eq!(recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap(), (Vec::new(), None));
            assert_eq!(heard(&r), audio, "every pass, once; drive gone: {gone}, late: {late}");
        }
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
            let plan = Recording {
                start: 120,
                pass: None,
                punch,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
            let (placed, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(vox, take.clone())]);
            assert_eq!((placed.clips.len(), kept), (usize::from(punch.is_none()), None), "{punch:?}");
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
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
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
            let plan = Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            };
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
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: paths.iter().map(|p| Take { track, path: p.clone(), channels: 1, bus: false, input_offset: 0 }).collect(),
            new_playlists: false,
            placed: Vec::new(),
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
            let pending = Some(Snapshot { session: e.session_arc(), origin: None, recording: None, unanswered: None });
            let mut w = Writer {
                published: Arc::default(),
                root: dir.0.join("Writer"),
                failure: Arc::clone(&failure),
                worked: Arc::default(),
                received: 0,
                saved: Arc::default(),
                folder: None,
                previous: Vec::new(),
                pending,
                again: false,
                take_folders: Vec::new(),
                midi: Vec::new(),
                midi_passes: 0,
                midi_held: 0,
                midi_stale: Vec::new(),
                last: None,
                written: Ok(()),
                retry_time: RETRY,
                retry: None,
                answer_time: ANSWER_TIME,
                reading: None,
                owed_note: None,
            };
            w.write_pending();
            let reported = failure.lock().unwrap().take().unwrap_or_default();
            assert!(reported.starts_with("the autosave is too large to save"), "{reported}");
        }
        a.write(e.session(), None, None).unwrap();
        let after = state(&a);
        assert_eq!((after.0.len(), after.1.len()), (2, 2));
        assert!(after.0.contains(&before.0[0]));
    }

    /// The names of the audio copies in the autosave folder, sorted.
    fn copies_in(a: &Autosave) -> Vec<String> {
        let mut files: Vec<String> = std::fs::read_dir(a.dir.join("Audio Files"))
            .map(|dir| dir.map(|f| f.unwrap().file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        files.sort();
        files
    }

    /// Whichever part of an autosave can't be written, trying again piles up no copies, and the last one that was
    /// written keeps its audio.
    #[test]
    fn autosaves_that_keep_failing_pile_up_no_copies_and_keep_the_last_one_whole() {
        for blocked in ["checkpoint", "links.tmp", "origin-length.tmp", "origin.tmp", "session.tmp"] {
            let dir = Gone(folder(&format!("autosave-keeps-failing-{blocked}")));
            let mut e = Engine::default();
            record(&mut e, 0.5);
            let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
            // Without its checkpoint nothing stays of an autosave; with one it is recovered from that.
            let kept = usize::from(blocked != "checkpoint");
            let folder = a.dir.clone();
            let failing = |a: &mut Autosave, e: &Engine, before: usize| {
                let block = folder.join(blocked);
                let no_checkpoints = (kept == 0).then(|| NoCheckpoints::block(&folder));
                if kept == 1 {
                    std::fs::create_dir(&block).unwrap();
                }
                for _ in 0..3 {
                    a.write(e.session(), None, None).unwrap_err();
                    assert_eq!(copies_in(a).len(), before + kept, "{blocked}: {:?}", copies_in(a));
                }
                if no_checkpoints.is_none() {
                    std::fs::remove_dir(&block).unwrap();
                }
            };
            failing(&mut a, &e, 0);
            a.write(e.session(), None, None).unwrap();
            let last = copies_in(&a);
            assert_eq!(last.len(), 1);

            // One after a good one.
            let mut both = levels(&e);
            record(&mut e, 0.25);
            failing(&mut a, &e, 1);
            both.push(0.25);
            let mut back = Engine::default();
            assert!(recover_held(&mut back, &folder).missing.is_empty(), "{blocked}: the last autosave lost its audio");
            let mut found = levels(&back);
            found.sort_by(|a, b| b.total_cmp(a));
            assert_eq!(found, both[..=kept]);

            // Once it can be written, both recordings are in it.
            a.write(e.session(), None, None).unwrap();
            assert_eq!(copies_in(&a).len(), 2);
            let mut back = Engine::default();
            assert!(recover_held(&mut back, &folder).missing.is_empty(), "{blocked}");
            let mut found = levels(&back);
            found.sort_by(|a, b| b.total_cmp(a));
            assert_eq!(found, both);
        }
    }

    /// A drive that reports a failure may have written the checkpoint all the same.
    #[test]
    fn copies_of_an_autosave_that_may_be_written_stay_and_are_used_again() {
        let dir = Gone(folder("autosave-unsure"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        let there: Vec<_> = (1..=4).map(|n| a.dir.join(format!("version-{n:016}"))).collect();
        for version in &there {
            std::fs::create_dir_all(version.join("held")).unwrap();
        }
        a.write(e.session(), None, None).unwrap_err();
        let kept = copies_in(&a);
        assert_eq!(kept.len(), 1);
        for _ in 0..3 {
            a.write(e.session(), None, None).unwrap_err();
            assert_eq!(copies_in(&a), kept);
        }
        // A snapshot that doesn't need them takes them away.
        a.write(Engine::default().session(), None, None).unwrap();
        assert!(copies_in(&a).is_empty());
    }

    /// A copy of a failed autosave that can't be deleted is used by the next try, not left beside another one.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_cant_be_deleted_after_a_failed_autosave_is_used_again() {
        let dir = Gone(folder("autosave-copy-stays"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let audio = Arc::clone(e.session().pool.get(e.session().sources[0].id).unwrap());
        for needed in [true, false] {
            let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
            let audio_dir = a.dir.join("Audio Files");
            create_folder(&audio_dir).unwrap();
            let name = "Audio 1_01 7.autosave.wav".to_string();
            let mut stamps = BTreeMap::from([(name.clone(), write_new_copy(&audio_dir.join(&name), b"copy").unwrap())]);
            // (a folder that can't be written stops nobody running the tests as root: there the path leads elsewhere)
            let away = a.dir.join("away");
            std::fs::rename(&audio_dir, &away).unwrap();
            std::fs::write(&audio_dir, "").unwrap();
            a.drop_copies(&[(name.clone(), Arc::clone(&audio))], &mut stamps, &audio_dir);
            std::fs::remove_file(&audio_dir).unwrap();
            std::fs::rename(&away, &audio_dir).unwrap();
            assert_eq!(copies_in(&a), std::slice::from_ref(&name));
            if needed {
                a.write(e.session(), None, None).unwrap();
                assert_eq!(copies_in(&a), std::slice::from_ref(&name), "the copy that was still there");
            } else {
                a.write(Engine::default().session(), None, None).unwrap();
                assert!(copies_in(&a).is_empty(), "nothing needs it");
            }
        }
    }

    fn streamed_import(wav: &Path) -> (Engine, AudioBuffer) {
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
        let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
        std::fs::write(wav, craft_audio::encode(&tone, &opts).unwrap()).unwrap();
        let _threshold = crate::io::StreamThreshold::set(10_000);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        assert!(soundcraft_mix::streamed(e.session().pool.get(e.session().sources[0].id).unwrap()).is_some());
        (e, tone)
    }

    #[test]
    fn rotation_keeps_the_only_copy_of_an_import_that_redo_can_restore() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let wav = dir.path().join("long.wav");
        let (mut e, tone) = streamed_import(&wav);
        let mut writer = burst(&root);
        writer.write(e.session(), None, None).unwrap();
        std::fs::write(&wav, b"gone").unwrap();
        assert!(e.undo());
        let mut without = e.session().clone();
        for n in 0..15 {
            without.name = format!("Without import {n}");
            writer.write(&without, None, None).unwrap();
        }
        assert!(!writer.dir.join("version-0000000000000001").exists());
        assert!(e.redo());
        writer.write(e.session(), None, None).unwrap();
        drop(writer);
        let mut back = Engine::default();
        assert!(recover(&mut back, &leftovers(&root)[0]).unwrap().is_empty());
        let audio = back.session().pool.get(back.session().sources[0].id).unwrap();
        assert!(soundcraft_mix::whole(audio).unwrap().buffer.channels == tone.channels);
    }

    #[test]
    fn a_streamed_copy_never_overwrites_or_rolls_back_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let (e, _) = streamed_import(&dir.path().join("long.wav"));
        let mut writer = Autosave::create(&dir.path().join("Autosave"), "Song").unwrap();
        let audio = writer.dir.join("Audio Files");
        std::fs::create_dir(&audio).unwrap();
        let existing = audio.join(format!("{} 1.autosave.wav", e.session().sources[0].name));
        std::fs::write(&existing, b"keep").unwrap();
        writer.write(e.session(), None, None).unwrap();
        let recovered = audio.join(format!("{} 2.autosave.wav", e.session().sources[0].name));
        assert!(recovered.is_file());
        assert_eq!(std::fs::read(&existing).unwrap(), b"keep");
    }
    #[test]
    fn redo_autosaves_the_same_stream_copy_after_the_original_is_lost() {
        let dir = Gone(folder("autosave-stream-redo"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let wav = dir.0.join("long.wav");
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 200_000]] };
        std::fs::write(&wav, craft_audio::encode(&tone, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        let _threshold = crate::io::StreamThreshold::set(10_000);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav})).unwrap();
        let mut a = Autosave::create(&dir.0.join("Autosave"), "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let stored = |a: &Autosave| {
            let mut r = Engine::default();
            open_session(&mut r, a.dir.join(SESSION)).unwrap();
            PathBuf::from(&r.session().sources[0].path)
        };
        let first = stored(&a);
        assert_ne!(first, wav);
        std::fs::write(&wav, b"gone").unwrap();
        assert!(e.undo());
        a.write(e.session(), None, None).unwrap();
        assert!(e.redo());
        a.write(e.session(), None, None).unwrap();
        assert_eq!(stored(&a), first);
        assert!(first.is_file());
    }

    #[test]
    fn an_autosave_that_grows_too_large_with_a_link_leaves_nothing() {
        // An import whose original is gone is linked by its full path and digest, after the size check.
        let dir = Gone(folder("autosave-link-too-large"));
        let far = dir.0.join("a folder with a long name ".repeat(4).trim());
        std::fs::create_dir_all(&far).unwrap();
        let wav = far.join("long.wav");
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 200_000]] };
        std::fs::write(&wav, craft_audio::encode(&tone, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        let _threshold = crate::io::StreamThreshold::set(10_000);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
        record(&mut e, 0.5);
        std::fs::write(&wav, b"gone").unwrap();
        let write = |name: &str| {
            let mut a = Autosave::create(&dir.0.join(name), "Song").unwrap();
            let done = a.write(e.session(), None, None);
            let copies = std::fs::read_dir(a.dir.join("Audio Files")).map_or(0, Iterator::count);
            (done, copies, std::fs::metadata(a.dir.join(SESSION)).map(|m| m.len()).ok())
        };
        let (done, copies, linked) = write("Autosave");
        done.unwrap();
        assert_eq!(copies, 1, "the take is copied and the lost import linked");
        // Well under the link's own length, so only the size with the link is too large.
        let _limit = crate::io::SessionLimit::set(linked.unwrap() - 40);
        let (done, copies, session) = write("Limited");
        assert!(done.unwrap_err().to_string().starts_with("the autosave is too large to save"));
        assert_eq!((copies, session), (0, None));
    }

    /// A copy that can't be made again and again doesn't read the original through each time to ask whether it
    /// is lost; one that is lost is still found, and linked.
    #[test]
    fn a_copy_that_cannot_be_made_does_not_read_the_original_through() {
        let dir = Gone(folder("autosave-copy-blocked"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let wav = dir.0.join("long.wav");
        let tone = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.2; 200_000]] };
        std::fs::write(&wav, craft_audio::encode(&tone, &EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        let _threshold = crate::io::StreamThreshold::set(10_000);
        let mut e = Engine::default();
        e.execute("file.import_audio", &json!({"path": wav.to_string_lossy()})).unwrap();
        let blocked = |name: &str| {
            let a = Autosave::create(&dir.0.join(name), "Song").unwrap();
            // A file where the audio folder goes.
            std::fs::write(a.dir.join("Audio Files"), b"in the way").unwrap();
            a
        };
        let mut a = blocked("Blocked");
        let reads = crate::io::lost_reads();
        for _ in 0..3 {
            let err = a.write(e.session(), None, None).unwrap_err().to_string();
            assert!(err.contains("Audio Files"), "{err}");
        }
        assert_eq!(crate::io::lost_reads(), reads, "the original that reads well was not read through");
        // Lost, it is found by its two ends and linked, as before.
        std::fs::write(&wav, b"gone").unwrap();
        let mut b = blocked("Lost");
        b.write(e.session(), None, None).unwrap();
        assert!(b.dir.join(SESSION).is_file());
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

    /// Windows can't make a folder whose name up to its first dot is a device's, whatever follows.
    #[test]
    fn a_session_named_like_a_device_gets_a_folder_windows_can_make() {
        let dir = folder("autosave-device-names");
        for name in ["Aux.L", "AUX", "Aux.", "NUL.v2", "com1.mix"] {
            let made = Autosave::create(&dir, name).unwrap();
            let folder = made.dir.file_name().unwrap().to_str().unwrap();
            assert_eq!(craft_docpath::classify(folder), craft_docpath::PathKind::Local, "{folder}");
        }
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
        assert!(discard(&previous).is_err(), "a substituted project is not ours");
        // Only a truncated version whose full document survives in the
        // mirror can be discarded alongside the previous good version.
        std::fs::write(left.location().join(SESSION), "{").unwrap();
        let fallback = leftovers(root.path()).remove(0);
        discard(&fallback).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn a_project_added_to_an_active_checkpoint_survives_rotation_and_close() {
        for rotate in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = burst(root.path());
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

    #[test]
    fn finder_metadata_does_not_prevent_rotation_or_authorize_saved_markers() {
        for marker in [None, Some("saved"), Some(".saved.tmp")] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = burst(root.path());
            let first = writer.dir.join("version-0000000000000001");
            writer.write(&Session::default(), None, None).unwrap();
            std::fs::write(first.join(".DS_Store"), b"Finder").unwrap();
            if let Some(name) = marker {
                std::fs::write(first.join(name), b"keep").unwrap();
            }
            for n in 0..10 {
                writer.write(&Session { name: format!("New edit {n}"), ..Session::default() }, None, None).unwrap();
            }
            assert_eq!(first.exists(), marker.is_some());
            let dir = writer.dir.clone();
            writer.discard();
            if let Some(name) = marker {
                assert_eq!(std::fs::read(first.join(name)).unwrap(), b"keep");
            } else {
                assert!(!dir.exists());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_old_checkpoint_does_not_block_new_edits_or_lose_the_latest_take() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for file in [SESSION, ORIGIN] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = burst(root.path());
            let mut e = Engine::default();
            writer.write(e.session(), None, None).unwrap();
            let first = writer.dir.join("version-0000000000000001");
            let held = std::fs::File::options().read(true).share_mode(1 | 2).open(first.join(file)).unwrap();
            for n in 2..=16 {
                if n == 16 {
                    record(&mut e, 0.5);
                }
                e.session_mut().name = format!("Edit {n}");
                writer.write(e.session(), None, None).unwrap();
            }
            assert!(first.join(SESSION).is_file());
            let newest = Leftover::newest(writer.dir.clone()).unwrap();
            assert_eq!(newest.earlier().len(), 9);
            assert_eq!(newest.name, "Edit 16");
            if file == SESSION {
                drop(writer);
                drop(held);
                let mut back = Engine::default();
                recover(&mut back, &leftovers(root.path())[0]).unwrap();
                assert_eq!(back.session().name, "Edit 16");
                assert_eq!(levels(&back), [0.5]);
            } else {
                drop(held);
                e.session_mut().name = "Last".into();
                writer.write(e.session(), None, None).unwrap();
                assert!(!first.exists());
                writer.discard();
                assert!(leftovers(root.path()).is_empty());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_blocked_mirror_survives_when_its_source_is_the_only_unlocked_predecessor() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        let mut held = Vec::new();
        for n in 1..=9 {
            e.session_mut().name = format!("Edit {n}");
            writer.write(e.session(), None, None).unwrap();
            let path = writer.dir.join(format!("version-{n:016}")).join(SESSION);
            held.push(std::fs::File::options().read(true).share_mode(1 | 2).open(path).unwrap());
        }
        record(&mut e, 0.25);
        writer.write(e.session(), None, None).unwrap();
        let dir = writer.dir.clone();
        let blocker = dir.join(SESSION).with_extension("tmp");
        std::fs::create_dir(&blocker).unwrap();
        assert!(e.undo());
        e.session_mut().name = "Newest".into();
        assert!(writer.write(e.session(), None, None).is_err());
        assert!(!dir.join("version-0000000000000010").exists());
        drop(held);
        drop(writer);
        std::fs::remove_dir(blocker).unwrap();
        let mut flat = Engine::default();
        open_session(&mut flat, dir.join(SESSION)).unwrap();
        assert_eq!(levels(&flat), [0.25]);
        drop(flat);
        let left = leftovers(root.path()).remove(0);
        assert_eq!(left.name, "Newest");
        discard(&left).unwrap();
        assert!(!dir.exists());
    }

    #[cfg(windows)]
    #[test]
    fn all_predecessors_locked_bound_rotation_and_protect_replaced_metadata() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for changed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = Autosave::create(root.path(), "Song").unwrap();
            let mut e = Engine::default();
            record(&mut e, 0.25);
            writer.write(e.session(), None, None).unwrap();
            let first = writer.dir.join("version-0000000000000001");
            let origin = first.join(ORIGIN);
            // Block deletion of only the metadata in the oldest version.
            let held = std::fs::OpenOptions::new().read(true).share_mode(1 | 2).open(&origin).unwrap();
            assert!(e.undo());
            let mut others = Vec::new();
            for n in 0..9 {
                e.session_mut().name = format!("New edit {n}");
                writer.write(e.session(), None, None).unwrap();
                let document = writer.dir.join(format!("version-{:016}", n + 2)).join(SESSION);
                others.push(std::fs::File::options().read(true).share_mode(1 | 2).open(document).unwrap());
            }
            e.session_mut().name = "Rotate".into();
            assert!(writer.write(e.session(), None, None).is_err());
            assert!(first.join(SESSION).exists() && origin.exists());
            assert_eq!(Leftover::newest(writer.dir.clone()).unwrap().name, "Rotate");
            for n in 0..3 {
                record(&mut e, 0.5);
                e.session_mut().name = format!("Blocked edit {n}");
                assert!(writer.write(e.session(), None, None).is_err());
                assert!(!writer.dir.join("version-0000000000000012").exists());
                assert_eq!(std::fs::read_dir(writer.dir.join("Audio Files")).unwrap().count(), 1);
            }
            drop(held);
            drop(others);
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
        let mut writer = burst(root.path());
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
        let mut writer = burst(root.path());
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

    #[cfg(windows)]
    #[test]
    fn a_locked_wave_can_be_retired_on_retry_or_close_but_a_replacement_stays() {
        use std::os::windows::fs::OpenOptionsExt as _;
        for action in ["retry", "close", "replace"] {
            let root = tempfile::tempdir().unwrap();
            let mut writer = burst(root.path());
            let mut e = Engine::default();
            record(&mut e, 0.25);
            writer.write(e.session(), None, None).unwrap();
            let dir = writer.dir.clone();
            let wav = std::fs::read_dir(dir.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
            let held = std::fs::File::options().read(true).share_mode(1 | 2).open(&wav).unwrap();
            assert!(e.undo());
            for n in 0..12 {
                e.session_mut().name = format!("New edit {n}");
                writer.write(e.session(), None, None).unwrap();
            }
            assert!(!dir.join("version-0000000000000001").exists() && wav.is_file());
            drop(held);
            if action == "replace" {
                std::fs::write(&wav, b"other project").unwrap();
            }
            if action != "close" {
                writer.write(e.session(), None, None).unwrap();
                assert_eq!(wav.exists(), action == "replace");
            }
            writer.discard();
            if action == "replace" {
                assert_eq!(std::fs::read(wav).unwrap(), b"other project");
            } else {
                assert!(!dir.exists());
            }
        }
    }

    #[test]
    fn a_lagging_mirror_remains_verifiable_after_rotation_and_restart() {
        for action in ["discard", "save", "replace"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("Autosave");
            let mut writer = burst(&root);
            let mut e = Engine::default();
            record(&mut e, 0.25);
            writer.write(e.session(), None, None).unwrap();
            let flat = writer.dir.join(SESSION);
            let blocker = flat.with_extension("tmp");
            std::fs::create_dir(&blocker).unwrap();
            assert!(e.undo());
            record(&mut e, -0.5);
            for n in 0..13 {
                e.session_mut().name = format!("New edit {n}");
                assert!(writer.write(e.session(), None, None).is_err());
            }
            assert!(!writer.dir.join("version-0000000000000001").exists());
            drop(writer);
            std::fs::remove_dir(blocker).unwrap();
            let left = leftovers(&root).remove(0);
            assert_eq!(left.name, "New edit 12");
            if action == "replace" {
                let other = Session { name: "Other project".into(), ..Session::default() }.to_json().unwrap();
                std::fs::write(&flat, &other).unwrap();
                assert!(discard(&left).is_err());
                assert_eq!(std::fs::read_to_string(flat).unwrap(), other);
                continue;
            }
            if action == "save" {
                recover(&mut e, &left).unwrap();
                let saved = dir.path().join("Saved.scraft");
                crate::io::save_session(&mut e, saved.to_str().unwrap()).unwrap();
                open_session(&mut e, &saved).unwrap();
                assert_eq!(levels(&e), [-0.5]);
            } else {
                discard(&left).unwrap();
            }
            assert!(!left.dir.exists());
        }
    }

    #[test]
    fn rotation_keeps_audio_for_the_flat_session_until_a_successful_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = burst(root.path());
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
        let mut writer = burst(root.path());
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
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            new_playlists: false,
            takes: vec![],
            placed: Vec::new(),
        };
        let plan = SavedRecording { plan, take_folders: None };
        writer.write(&Session::default(), None, Some((&plan, false))).unwrap();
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
    fn discard_retries_only_the_empty_folder_after_unlocking() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("Recovery");
        std::fs::create_dir(&dir).unwrap();
        let pending = || Err(std::io::ErrorKind::DirectoryNotEmpty.into());
        let other = dir.join("other.scraft");
        std::fs::write(&other, b"new work").unwrap();
        assert!(finish_discard(&dir, pending()).is_err());
        assert_eq!(std::fs::read(&other).unwrap(), b"new work");

        std::fs::remove_file(other).unwrap();
        finish_discard(&dir, pending()).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn interrupted_writes_allow_discard_and_retirement_after_save() {
        use std::fs;
        let mut failures = Vec::new();
        for interruption in
            ["checkpoint", "old mirror", "no mirror", "temporary", "partial audio", "unpublished audio", "published", "retiring", "finder"]
        {
            for save in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let backups = root.path().join("Backups");
                let mut writer = burst(&backups);
                let mut e = Engine::default();
                record(&mut e, 0.5);
                writer.write(e.session(), None, None).unwrap();
                let dir = writer.dir.clone();
                let mirror = dir.join(SESSION);
                let first = fs::read(&mirror).unwrap();
                let rotating = matches!(interruption, "published" | "retiring");
                let oldest = dir.join("version-0000000000000001");
                let aside = root.path().join("aside");
                if rotating {
                    for n in 2..=10 {
                        e.session_mut().name = format!("Edit {n}");
                        writer.write(e.session(), None, None).unwrap();
                    }
                    // Restore the disk state between publishing version 11 and
                    // retiring version 1, before the mirror advances past 10.
                    fs::rename(&oldest, &aside).unwrap();
                    fs::copy(&mirror, root.path().join("previous")).unwrap();
                }
                e.session_mut().name = "Latest edit".into();
                writer.write(e.session(), None, None).unwrap();
                drop(writer);
                match interruption {
                    "published" | "retiring" => {
                        fs::rename(aside, &oldest).unwrap();
                        fs::copy(root.path().join("previous"), &mirror).unwrap();
                        if interruption == "retiring" {
                            fs::remove_file(oldest.join(SESSION)).unwrap();
                            fs::write(oldest.join(".DS_Store"), b"view").unwrap();
                            let other = oldest.join("Notes.txt");
                            fs::write(&other, "keep me").unwrap();
                            assert!(discard(&leftovers(&backups)[0]).is_err());
                            assert_eq!(fs::read_to_string(&other).unwrap(), "keep me");
                            fs::remove_file(other).unwrap();
                        }
                    }
                    "finder" => {
                        for folder in [&dir, &oldest, &dir.join("Audio Files")] {
                            fs::write(folder.join(".DS_Store"), b"view").unwrap();
                        }
                    }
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
        for name in [".pending-2/Keep.scraft", "other.tmp", "Audio Files/Take 2.wav", "Audio Files/.DS_Store.wav"] {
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
    fn a_scoped_recovery_opens_as_a_copy_when_the_original_is_outside_the_roots() {
        use crate::file_access::{AutomationRoots, confine};
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let root = work.join(AGENT_FOLDER);
        let song = dir.path().join("Song.scraft");
        let mut source = Engine::default();
        crate::io::save_session(&mut source, song.to_str().unwrap()).unwrap();
        backdate(&song);
        let original = std::fs::read(&song).unwrap();
        let mut writer = Autosave::create(&root, "Song").unwrap();
        writer.write(source.session(), source.path.as_deref(), None).unwrap();
        source.execute("track.new", &json!({"name": "Vocal"})).unwrap();
        writer.write(source.session(), source.path.as_deref(), None).unwrap();
        drop(writer);

        let mut e = Engine::default();
        let roots = AutomationRoots::new(&[&work], &[&work]).unwrap();
        confine(roots.as_ref(), || {
            let listed = e.execute("session.recovery.list", &json!({})).unwrap();
            let entry = &listed["found"][0];
            assert!(entry["session_file"].is_null());
            let left = find(&root).unwrap().remove(0).0;
            assert!(left.is_copy() && left.origin.is_none());
            assert!(left.earlier()[0].origin.is_none());
            // Changing the stored origin must still invalidate the offer.
            let origin = left.location().join(ORIGIN);
            let before = std::fs::read(&origin).unwrap();
            std::fs::write(&origin, b"another project").unwrap();
            assert!(recover(&mut e, &left).is_err());
            std::fs::write(origin, before).unwrap();

            let opened = e.execute("session.recovery.open", &json!({"dir": entry["dir"]})).unwrap();
            assert!(opened["path"].is_null() && e.path.is_none());
            assert!(e.is_dirty() && e.session().track_by_name("Vocal").is_some());
        });
        // Leaving the scope must not grant an implicit write-back.
        assert!(e.execute("session.save", &json!({})).is_err());
        e.execute("session.save_as", &json!({"path": work.join("Recovered.scraft")})).unwrap();
        assert!(!e.needs_recovery_copy() && leftovers(&root).is_empty());
        assert_eq!(std::fs::read(song).unwrap(), original);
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

    /// Audio and MIDI of one pass are one undo step after Recover too, also over an earlier clip.
    #[test]
    fn a_recovered_pass_of_audio_and_midi_is_one_undo_step() {
        use crate::io::Take;
        let dir = Gone(folder("autosave-one-step"));
        let root = dir.0.join("Autosave");
        let mut e = Engine::default();
        let new = |e: &mut Engine, p| soundcraft_model::TrackId(e.execute("track.new", &p).unwrap()["tracks"][0].as_u64().unwrap());
        let vox = new(&mut e, json!({"name": "Vox", "format": "mono"}));
        let keys = new(&mut e, json!({"name": "Keys", "kind": "instrument", "format": "stereo"}));
        e.execute("mix.record_arm", &json!({"tracks": [keys.0], "value": true})).unwrap();
        let audio = take_folder(&root, &e.session().name, None);
        std::fs::create_dir_all(&audio).unwrap();
        let plan = |name: &str, frames: usize| {
            let path = audio.join(name);
            std::fs::write(&path, [take_header(1, 48_000, frames as u64).unwrap(), vec![0; frames * 4]].concat()).unwrap();
            Recording {
                start: 0,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![Take { track: vox, path, channels: 1, bus: false, input_offset: 0 }],
                new_playlists: false,
                placed: Vec::new(),
            }
        };
        let first = plan("Vox_01.wav", 240);
        crate::io::place_recording(&mut e, &first, vec![(vox, first.takes[0].path.clone())]);
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan("Vox_02.wav", 480)));
        let inputs = crate::io::midi_record_inputs(&e);
        w.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: vec!["Keys".into()], inputs });
        w.midi_played(vec![MidiTakeEvent { at: 100, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }], Vec::new(), 480);
        drop(w);
        let mut r = Engine::default();
        recover(&mut r, &leftovers(&root)[0]).unwrap();
        let lengths = |r: &Engine, t| r.session().track(t).unwrap().clips().iter().map(|c| c.length).collect::<Vec<_>>();
        assert_eq!((lengths(&r, vox), lengths(&r, keys)), (vec![480], vec![480]));
        r.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((lengths(&r, vox), lengths(&r, keys)), (vec![240], vec![]), "after one Undo");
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
        let held = claim(&left.earlier()[0]).unwrap();
        let Recovered { missing, .. } = recover_with_reader(&mut earlier, &left.earlier()[0], |e, session, links, saved_to| {
            // The other instance saves after validation, before the first read.
            crate::io::save_session(&mut newest, path.to_str().unwrap())?;
            open_session_linked(e, session, links, saved_to)
        })
        .unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        drop(held);
        assert_eq!(levels(&earlier), [0.5]);
        assert!(left.dir.exists());
        crate::io::save_session(&mut newest, path.to_str().unwrap()).unwrap();
        assert!(!left.dir.exists(), "cleanup can retry after the reader releases the lock");
    }

    #[test]
    fn discard_can_retry_after_marking_a_still_recoverable_session() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        writer.write(e.session(), None, None).unwrap();
        let dir = writer.dir.clone();
        drop(writer);

        // Simulate stopping after the marker was created, before removing the session.
        let marker = dir.join(DISCARDED);
        fs::write(&marker, b"").unwrap();
        sweep(root.path());
        let left = leftovers(root.path()).remove(0);
        let mut restored = Engine::default();
        assert!(recover(&mut restored, &left).unwrap().is_empty());
        assert_eq!(levels(&restored), [0.5]);
        drop(restored);

        // A marker cannot give permission to delete unrelated data.
        let other = dir.join("Keep.scraft");
        fs::write(&other, "keep").unwrap();
        assert!(discard(&left).is_err());
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        fs::remove_file(other).unwrap();
        discard(&left).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn discard_refuses_foreign_files_in_place_of_its_marker() {
        use std::fs;
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        writer.write(Engine::default().session(), None, None).unwrap();
        let marker = writer.dir.join(DISCARDED);
        fs::write(&marker, b"").unwrap();
        writer.discard();
        let left = leftovers(root.path()).remove(0);
        fs::write(&marker, "keep").unwrap();
        assert!(discard(&left).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
        fs::remove_file(&marker).unwrap();
        let other = root.path().join("empty");
        fs::write(&other, b"").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, &marker).unwrap();
            assert!(discard(&left).is_err());
            fs::remove_file(&marker).unwrap();
        }
        #[cfg(any(unix, windows))]
        {
            fs::hard_link(&other, &marker).unwrap();
            assert!(discard(&left).is_err());
            assert!(marker.is_file() && other.is_file());
        }
        assert!(left.dir.join(SESSION).is_file());
    }

    #[test]
    fn a_deletion_that_was_cut_off_is_finished_at_the_next_start() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let dir = a.dir.clone();
        drop(a);
        // The program stopped right after the session file went.
        std::fs::write(dir.join(DISCARDED), "").unwrap();
        std::fs::remove_file(dir.join(SESSION)).unwrap();
        let other = dir.join("version-0000000000000001").join("New project.scraft");
        std::fs::write(&other, "keep").unwrap();
        sweep(&root);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "keep");
        std::fs::remove_file(other).unwrap();
        let document = dir.join("version-0000000000000001").join(SESSION);
        let original = std::fs::read(&document).unwrap();
        let mut project: serde_json::Value = serde_json::from_slice(&original).unwrap();
        project["name"] = "New project".into();
        let replacement = serde_json::to_vec(&project).unwrap();
        std::fs::write(&document, &replacement).unwrap();
        sweep(&root);
        assert_eq!(std::fs::read(&document).unwrap(), replacement);
        std::fs::write(document, original).unwrap();
        assert!(leftovers(&root).is_empty());
        assert!(!dir.exists());
    }

    /// The window crashed during its first autosave; then a session without the window ends.
    #[test]
    fn a_session_without_the_window_keeps_the_audio_of_a_crashed_first_autosave() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("Autosave");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let dir = a.dir.clone();
        drop(a);
        // No version was published before this crash.
        std::fs::remove_dir_all(dir.join("version-0000000000000001")).unwrap();
        std::fs::remove_file(dir.join(SESSION)).unwrap();
        assert!(leftovers(&root).is_empty());
        assert!(dir.join("Audio Files").is_dir(), "a start keeps it");
        // The end of `soundcraft-cli mcp`: `Recovery` is dropped.
        e.recovery.folder = Some(root.clone());
        e.recovery.keeper = crate::recovery::Keeper::Commands;
        crate::recovery::keep_changes(&mut e);
        drop(e);
        assert!(dir.join("Audio Files/Audio 1_01 1.autosave.wav").is_file(), "the end of a session without the window keeps it");
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_version_keeps_its_checksum_until_discard_can_finish() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let mut writer = Autosave::create(root.path(), "Song").unwrap();
        writer.write(Engine::default().session(), None, None).unwrap();
        drop(writer);
        let left = leftovers(root.path()).remove(0);
        let document = left.location().join(SESSION);
        // The document can be read for verification, but not deleted.
        let held = std::fs::File::options().read(true).share_mode(1).open(&document).unwrap();
        assert!(discard(&left).is_err());
        assert!(left.dir.join(DISCARDED).is_file() && !left.dir.join(SESSION).exists());
        assert!(document.is_file());
        drop(held);
        sweep(root.path());
        assert!(!left.dir.exists());
    }

    /// Another program may hold a file of it open (on Windows), or its folder may be read-only.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_discard_that_could_not_delete_everything_is_finished_by_a_later_cleanup() {
        let root = folder("autosave-half-discarded");
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let mut a = Autosave::create(&root, "Song").unwrap();
        a.write(e.session(), None, None).unwrap();
        let held = a.dir.join("Audio Files");
        let file = std::fs::read_dir(&held).unwrap().next().unwrap().unwrap().path();
        #[cfg(windows)]
        let block = {
            use std::os::windows::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new().read(true).share_mode(0).open(&file).unwrap()
        };
        #[cfg(unix)]
        let mode = |bits| std::fs::set_permissions(&held, std::os::unix::fs::PermissionsExt::from_mode(bits)).unwrap();
        #[cfg(unix)]
        {
            mode(0o500);
            if std::fs::write(held.join("try"), "").is_ok() {
                // The administrator may delete anything.
                std::fs::remove_dir_all(&root).unwrap();
                return;
            }
        }
        drop(a);
        let left = leftovers(&root);
        assert!(discard(&left[0]).is_err());
        assert!(file.exists());
        assert!(leftovers(&root).is_empty(), "discarded work is not offered again");
        assert!(file.exists());
        #[cfg(windows)]
        drop(block);
        #[cfg(unix)]
        mode(0o700);
        sweep(&root);
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A take recorded after that Undo is a file in the new folder, and one of the same name is in the old one.
    #[test]
    fn a_take_recorded_after_the_undo_stays_itself() {
        let dir = Gone(folder("autosave-undone-then-recorded"));
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let first = dir.0.join("First/Song.scraft");
        crate::io::save_session(&mut e, &first.to_string_lossy()).unwrap();
        let before = e.session_arc();
        e.session_mut().comments = "an edit".into();
        e.push_undo("Edit", before);
        let second = dir.0.join("Second/Song.scraft");
        crate::io::save_session(&mut e, &second.to_string_lossy()).unwrap();
        backdate(&second);
        e.undo();
        // The take, as Stop places it: its full path in the new folder.
        let wav = |level: f32| {
            let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
            craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Float32)).unwrap()
        };
        std::fs::write(dir.0.join("First/Audio Files/Vox_01.wav"), wav(0.75)).unwrap();
        let take = dir.0.join("Second/Audio Files/Vox_01.wav");
        std::fs::write(&take, wav(-0.25)).unwrap();
        record(&mut e, -0.25);
        let src = &mut e.session_mut().sources[1];
        (src.path, src.unsaved) = (take.to_string_lossy().into_owned(), false);

        for round in 0..3 {
            let root = dir.0.join(format!("Autosave {round}"));
            let mut a = Autosave::create(&root, "Song").unwrap();
            a.write(e.session(), e.path.as_deref(), None).unwrap();
            drop(a);
            let mut r = Engine::default();
            assert_eq!(recover(&mut r, &leftovers(&root)[0]).unwrap(), Vec::<String>::new());
            assert_eq!(levels(&r), [0.5, -0.25], "recovery {round}");
            e = r;
        }
    }

    #[test]
    fn an_origin_only_touched_is_offered_and_one_saved_since_is_not() {
        let dir = Gone(folder("autosave-touched-or-saved"));
        let path = dir.0.join("Song.scraft");
        let root = dir.0.join("Autosave");
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let mut a = Autosave::create(&root, "Song").unwrap();
        record(&mut e, -0.25);
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        backdate(&a.dir.join(SESSION));
        let recorded = a.dir.join(ORIGIN_LEN);
        drop(a);
        // A sync tool only moved the file's time.
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now()).unwrap();
        assert_eq!(leftovers(&root).len(), 1, "only the time of the session file moved");
        // Without the length nothing says that the file was saved since.
        let len = std::fs::read(&recorded).unwrap();
        std::fs::remove_file(&recorded).unwrap();
        assert_eq!(leftovers(&root).len(), 1, "the length isn't known");
        std::fs::write(&recorded, len).unwrap();
        // Now what was autosaved is saved.
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        assert!(leftovers(&root).is_empty(), "the session file was saved since");
        // A later failure of the original must make the backup available again.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(leftovers(&root).len(), 1);
    }

    #[test]
    fn a_matching_project_does_not_hide_an_earlier_take() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let path = dir.path().join("Song.scraft");
        let mut e = Engine::default();
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let mut writer = Autosave::create(&root, "Song").unwrap();
        for level in [0.5, -0.25] {
            record(&mut e, level);
            writer.write(e.session(), e.path.as_deref(), None).unwrap();
        }
        drop(writer);
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let left = leftovers(&root).remove(0);
        assert!(saved_in(&left.location(), path.to_str().unwrap()));
        let mut earlier = Engine::default();
        recover(&mut earlier, &left.earlier()[0]).unwrap();
        assert_eq!(levels(&earlier), [0.5]);
        assert!(earlier.path.is_none());
    }

    /// A session file replaced after the autosave by other work, of another length (another copy of the song saved it,
    /// or a sync tool brought another version), doesn't hold the autosaved work: it is still offered.
    #[test]
    fn an_origin_replaced_by_other_work_keeps_the_autosave() {
        let dir = Gone(folder("autosave-replaced-by-other-work"));
        let path = dir.0.join("Song.scraft");
        let root = dir.0.join("Autosave");
        std::fs::create_dir_all(&dir.0).unwrap();
        let mut e = Engine::default();
        record(&mut e, 0.5);
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let mut a = Autosave::create(&root, "Song").unwrap();
        record(&mut e, -0.25);
        a.write(e.session(), e.path.as_deref(), None).unwrap();
        backdate(&a.dir.join(SESSION));
        let recorded = std::fs::read_to_string(a.dir.join(ORIGIN_LEN)).unwrap();
        drop(a);
        // Another copy opens the saved file, changes something else and saves over it.
        let mut other = Engine::default();
        crate::io::open_session(&mut other, &path).unwrap();
        let before = other.session_arc();
        other.session_mut().comments = "notes written in the other copy".into();
        other.push_undo("Comments", before);
        crate::io::save_session(&mut other, &path.to_string_lossy()).unwrap();
        assert_ne!(std::fs::metadata(&path).unwrap().len().to_string(), recorded, "the session file has another length now");
        let left = leftovers(&root);
        assert_eq!(left.len(), 1, "the session file holds other work than the autosave");
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(levels(&r), [0.5, -0.25], "with the autosaved take");
    }

    /// Another file imported after an Undo got the name and the id the source of a take's first part
    /// had, whether that part had got its name in the Media Folder or was refused it. The take is
    /// still recovered whole, and one whose first part is gone is reported, not taken for the import.
    #[test]
    fn an_undone_part_is_recovered_though_another_file_has_its_name() {
        for (refused, gone) in [(false, false), (true, false), (true, true)] {
            let dir = folder(&format!("autosave-managed-same-name-{refused}-{gone}"));
            let _gone = Gone(dir.clone());
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
            let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
            let audio: Vec<f32> = (0..2_400).map(|i| (i + 1) as f32 / 2_400.0).collect();
            let take = managed_take(&media, "Vox_01.wav", &audio, &[1_200, 1_200]);
            let plan = json!({"start": 120, "pass": null, "punch": null, "rate": 48_000, "takes": [{"track": track, "path": take, "channels": 1}]});
            let plan: Recording = serde_json::from_value(plan).unwrap();
            let part = take_part(&take, 2);
            fail_reads_of(&part, refused);
            crate::io::REFUSE_PUBLICATION.set(refused);
            let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part.clone())]);
            crate::io::REFUSE_PUBLICATION.set(false);
            crate::io::FAIL_TAKE_READ_OF.set(None);
            assert!(kept.is_some() && take.exists() == refused, "the plan of the rest is kept");
            let undone = e.session().sources[0].clone();
            e.execute("edit.undo", &json!({})).unwrap();
            let other = dir.join(format!("{}.wav", undone.name));
            std::fs::write(&other, [take_header(1, 48_000, 500).unwrap(), vec![0; 2_000]].concat()).unwrap();
            e.execute("file.import_audio", &json!({"path": other})).unwrap();
            let import = e.session().sources[0].clone();
            assert_eq!((import.id, &import.name), (undone.id, &undone.name), "the import is taken for the part by id and name");
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, kept);
            drop(w);
            if gone {
                std::fs::remove_file(&take).unwrap();
            }
            let mut r = engine();
            let (skipped, _) = recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap();
            let s = r.session();
            let heard: Vec<(i64, i64, f32)> = s
                .track(track)
                .unwrap()
                .clips()
                .iter()
                .map(|c| (c.start, c.length, s.pool.get(c.source().unwrap()).unwrap().buffer.channels[0][c.source_offset() as usize]))
                .collect();
            let whole = vec![(120, 1_200, audio[0]), (1_320, 1_200, audio[1_200])];
            assert_eq!(heard, if gone { Vec::new() } else { whole }, "refused: {refused}, gone: {gone}");
            assert_eq!(skipped.len(), usize::from(gone), "{skipped:?}");
            assert!(part.exists() || !gone, "the part that couldn't be placed stays");
            let kept = s.sources.iter().find(|src| src.id == import.id).unwrap();
            assert_eq!(s.pool.get(kept.id).unwrap().buffer.channels[0], [0.0; 500], "the import stays as it was");
        }
    }

    /// Stop places two files of a take that couldn't get their names in the Media Folder, and can't
    /// read the third. The third is recovered also when the files of the others are gone.
    #[test]
    fn a_take_goes_on_after_every_part_kept_with_the_session() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        for gone in [&[0][..], &[1], &[0, 1]] {
            let dir = folder(&format!("autosave-managed-three-parts-{}", gone.iter().sum::<usize>() + gone.len()));
            let _gone = Gone(dir.clone());
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            let engine = || {
                let mut e = Engine::default();
                e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
                e
            };
            let mut e = engine();
            let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
            let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
            let take = managed_take(&media, "Vox_01.wav", &[0.5; 3_000], &[1_000; 3]);
            let files = [take.clone(), take_part(&take, 2), take_part(&take, 3)];
            let takes = vec![Take { track, path: take, channels: 1, bus: false, input_offset: 0 }];
            let plan = Recording {
                start: 120,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            };
            fail_reads_of(&files[2], true);
            REFUSE_PUBLICATION.set(true);
            let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, files.iter().map(|f| (track, f.clone())).collect());
            REFUSE_PUBLICATION.set(false);
            crate::io::FAIL_TAKE_READ_OF.set(None);
            let w = Autosaver::new(root.clone());
            w.write(e.session_arc(), None, kept);
            drop(w);
            gone.iter().for_each(|n| std::fs::remove_file(&files[*n]).unwrap());
            let mut r = engine();
            let status = recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap();
            let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
            assert_eq!((clips, status), (vec![(120, 1_000), (1_120, 1_000), (2_120, 1_000)], (Vec::new(), None)), "gone: {gone:?}");
        }
    }

    /// The copy an autosave kept of a placed part was cut off, and the file it came from is gone: the
    /// rest of the take still goes where it was recorded.
    #[test]
    fn the_rest_of_a_take_stays_in_time_after_a_part_that_was_cut_off() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        let dir = folder("autosave-managed-part-cut-off");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let take = managed_take(&media, "Vox_01.wav", &[0.5; 2_400], &[1_200, 1_200]);
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let part = take_part(&take, 2);
        fail_reads_of(&part, true);
        REFUSE_PUBLICATION.set(true);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part.clone())]);
        REFUSE_PUBLICATION.set(false);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        std::fs::remove_file(&take).unwrap();
        let left = leftovers(&root).remove(0);
        let copy = std::fs::read_dir(left.dir.join("Audio Files")).unwrap().next().unwrap().unwrap().path();
        let whole = std::fs::read(&copy).unwrap();
        std::fs::write(&copy, &whole[..whole.len() - 600 * 4]).unwrap();
        let mut r = engine();
        let (missing, _) = recover_with_status(&mut r, &left).unwrap();
        assert!(missing.len() == 1 && missing[0].contains("shorter"), "{missing:?}");
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!(clips, [(120, 1_200), (1_320, 1_200)]);
    }

    /// Of a loop take only the second file is still in the session. The first comes back with every
    /// pass in it, also the one that goes on in the second file and has only a short part here.
    #[test]
    fn a_loop_take_followed_by_a_known_part_keeps_its_last_pass() {
        use crate::io::Take;
        let dir = folder("autosave-managed-known-after");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let take = managed_take(&media, "Vox_01.wav", &[0.5; 2_400], &[1_200, 1_200]);
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        let plan = Recording {
            start: 120,
            pass: Some(800),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        crate::io::finish_recording(&mut e, &plan, vec![(track, take.clone()), (track, take_part(&take, 2))]);
        let s = e.session_mut();
        s.sources.retain(|src| src.name == "Vox_01-2");
        assert_eq!(s.sources.len(), 1);
        let known: Vec<_> = s.sources.iter().map(|src| src.id).collect();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, Some(plan));
        drop(w);
        let mut r = engine();
        assert_eq!(recover_with_status(&mut r, &leftovers(&root).remove(0)).unwrap(), (Vec::<String>::new(), None));
        let s = r.session();
        let back = s.sources.iter().filter(|src| !known.contains(&src.id) && src.name.starts_with("Vox_01-0"));
        let lens: Vec<_> = back.map(|src| s.pool.get(src.id).unwrap().buffer.frames()).collect();
        assert_eq!(lens, [800, 400]);
    }

    /// The file of a placed part was cut off, and the copy an autosave kept of it is whole: the rest of the take
    /// goes where it was recorded.
    #[test]
    fn the_rest_of_a_take_stays_in_time_after_a_file_that_was_cut_off() {
        use crate::io::{REFUSE_PUBLICATION, Take};
        let dir = folder("autosave-managed-file-cut-off");
        let _gone = Gone(dir.clone());
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let take = managed_take(&media, "Vox_01.wav", &[0.5; 2_400], &[1_200, 1_200]);
        let takes = vec![Take { track, path: take.clone(), channels: 1, bus: false, input_offset: 0 }];
        let plan = Recording {
            start: 120,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let part = take_part(&take, 2);
        fail_reads_of(&part, true);
        REFUSE_PUBLICATION.set(true);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part.clone())]);
        REFUSE_PUBLICATION.set(false);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        let whole = std::fs::read(&take).unwrap();
        std::fs::write(&take, &whole[..whole.len() - 600 * 4]).unwrap();
        let left = leftovers(&root).remove(0);
        let mut r = engine();
        let st = recover_with_status(&mut r, &left).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!((clips, st), (vec![(120, 1_200), (1_320, 1_200)], (Vec::new(), None)));
    }

    /// The same after importing a linked file of that name from another folder: only the take's own recording
    /// counts as its part.
    #[test]
    fn an_undone_part_is_recovered_though_a_linked_file_has_its_name() {
        let dir = folder("autosave-managed-same-name-linked");
        let _gone = Gone(dir.clone());
        let (media, root, second) = (dir.join("Stage"), dir.join("Autosave"), dir.join("Second"));
        std::fs::create_dir_all(&second).unwrap();
        std::fs::create_dir_all(&media).unwrap();
        let engine = || {
            let mut e = Engine::default();
            e.execute("media.configure", &json!({"enabled": true, "folders": [media, second], "record_to": media})).unwrap();
            e
        };
        let mut e = engine();
        let made = e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let track = soundcraft_model::TrackId(made["tracks"][0].as_u64().unwrap());
        let audio: Vec<f32> = (0..2_400).map(|i| (i + 1) as f32 / 2_400.0).collect();
        let take = managed_take(&media, "Vox_01.wav", &audio, &[1_200, 1_200]);
        let plan = json!({"start": 120, "pass": null, "punch": null, "rate": 48_000, "takes": [{"track": track, "path": take, "channels": 1}]});
        let plan: Recording = serde_json::from_value(plan).unwrap();
        let part = take_part(&take, 2);
        fail_reads_of(&part, false);
        let (_, kept) = crate::io::finish_recording_keeping(&mut e, &plan, vec![(track, take.clone()), (track, part.clone())]);
        crate::io::FAIL_TAKE_READ_OF.set(None);
        assert!(kept.is_some() && !take.exists(), "published, and the plan of the rest is kept");
        e.execute("edit.undo", &json!({})).unwrap();
        let other = second.join("Vox_01.wav");
        std::fs::write(
            &other,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 500]] }, &EncodeOptions::default())
                .unwrap(),
        )
        .unwrap();
        e.execute("file.import_audio", &json!({"path": other, "link": true})).unwrap();
        let w = Autosaver::new(root.clone());
        w.write(e.session_arc(), None, kept);
        drop(w);
        let mut r = engine();
        recover(&mut r, &leftovers(&root).remove(0)).unwrap();
        let clips: Vec<_> = r.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        assert_eq!(clips, [(120, 1_200), (1_320, 1_200)]);
    }
    /// Every file under `dir` with its bytes.
    fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        for path in std::fs::read_dir(dir).into_iter().flatten().map(|d| d.unwrap().path()) {
            if path.is_dir() {
                out.extend(files(&path));
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                out.insert(path, bytes);
            }
        }
        out
    }

    /// An autosave folder under `root` of a session with a take in memory and a recording running,
    /// left behind by a crash.
    fn crashed(root: &Path) -> PathBuf {
        let mut e = Engine::default();
        record(&mut e, 0.5);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        let mut a = Autosave::create(root, "Song").unwrap();
        let plan = SavedRecording { plan, take_folders: None };
        a.write(e.session(), None, Some((&plan, false))).unwrap();
        // These cases damage the only session in a pre-checkpoint folder.
        // Leave no verified version for recovery to prefer over that file.
        let dir = a.dir.clone();
        drop(a);
        std::fs::remove_dir_all(dir.join("version-0000000000000001")).unwrap();
        std::fs::rename(dir.join(LOCK), dir.join("lock")).unwrap();
        dir
    }

    #[test]
    fn a_folder_without_a_readable_session_keeps_whatever_work_it_holds() {
        let dir = Gone(folder("autosave-unreadable"));
        let remove = |file: PathBuf| std::fs::remove_file(file).unwrap();
        let no_audio = |d: &Path| std::fs::remove_dir_all(d.join("Audio Files")).unwrap();
        type Damage<'a> = &'a dyn Fn(&Path);
        let cases: &[(&str, Damage)] = &[
            ("only audio", &|d| {
                remove(d.join(SESSION));
                remove(d.join(RECORDING));
            }),
            ("only a recording's plan", &|d| {
                remove(d.join(SESSION));
                no_audio(d);
            }),
            ("a session cut off before its rename", &|d| {
                std::fs::rename(d.join(SESSION), d.join("session.tmp")).unwrap();
                remove(d.join(RECORDING));
                no_audio(d);
            }),
            ("a file SoundCraft doesn't know", &|d| {
                remove(d.join(SESSION));
                remove(d.join(RECORDING));
                no_audio(d);
                std::fs::write(d.join("notes.txt"), "mine").unwrap();
            }),
            // Its date can't be read, though it is there.
            #[cfg(unix)]
            ("a session that fails to open", &|d| {
                remove(d.join(SESSION));
                remove(d.join(RECORDING));
                no_audio(d);
                std::os::unix::fs::symlink(SESSION, d.join(SESSION)).unwrap();
            }),
        ];
        for (k, (case, damage)) in cases.iter().enumerate() {
            let root = dir.0.join(k.to_string());
            damage(&crashed(&root));
            let before = files(&root);
            for _ in 0..2 {
                assert!(leftovers(&root).is_empty(), "{case}: nothing can be offered without a session");
                assert_eq!(files(&root), before, "{case}: every file is left as it was");
            }
        }
    }

    /// The project was saved after the autosave, so only the recording's plan can keep the folder.
    #[cfg(unix)]
    #[test]
    fn an_outdated_leftover_whose_recording_plan_cant_be_checked_is_kept() {
        let dir = Gone(folder("autosave-plan-unknown"));
        let left = crashed(&dir.0.join("Autosave"));
        let project = dir.0.join("Song.scraft");
        std::fs::write(&project, "saved since").unwrap();
        let later = SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options().write(true).open(&project).unwrap().set_modified(later).unwrap();
        std::fs::write(left.join(ORIGIN), project.to_string_lossy().as_bytes()).unwrap();
        std::fs::remove_file(left.join(RECORDING)).unwrap();
        std::os::unix::fs::symlink(RECORDING, left.join(RECORDING)).unwrap();
        let before = files(&left);
        assert!(leftovers(&dir.0.join("Autosave")).is_empty());
        assert_eq!(files(&left), before);
    }

    #[test]
    fn a_leftover_whose_session_is_damaged_is_offered_and_survives_a_failed_recovery() {
        let root = Gone(folder("autosave-damaged"));
        let left = crashed(&root.0);
        std::fs::write(left.join(SESSION), "{\"name\": \"So").unwrap();
        let before = files(&root.0);
        let offered = leftovers(&root.0);
        assert_eq!(offered.len(), 1);
        assert!(recover(&mut Engine::default(), &offered[0]).is_err());
        assert_eq!(files(&root.0), before);
    }

    #[test]
    fn a_folder_with_nothing_but_its_own_bookkeeping_is_deleted() {
        let root = Gone(folder("autosave-empty"));
        let started = Autosave::create(&root.0, "Song").unwrap().dir.clone();
        let cut_off = crashed(&root.0);
        for file in [SESSION, RECORDING] {
            std::fs::remove_file(cut_off.join(file)).unwrap();
        }
        for file in std::fs::read_dir(cut_off.join("Audio Files")).unwrap() {
            std::fs::remove_file(file.unwrap().path()).unwrap();
        }
        for file in ["origin.tmp", "links.tmp", TAKE_FOLDERS, "take-folders.tmp", UNANSWERED, "unanswered-plugin.tmp"] {
            std::fs::write(cut_off.join(file), "").unwrap();
        }
        assert!(leftovers(&root.0).is_empty());
        assert!(!started.exists() && !cut_off.exists());
    }

    /// Two plugins, `a` with settings the song hasn't got yet, and `b`.
    fn asked(dir: &Path) -> (Engine, PathBuf, [(TrackId, usize); 2]) {
        std::fs::create_dir_all(dir).unwrap();
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        for slot in 0..2 {
            e.execute("mix.insert", &json!({"track": t.0, "slot": slot, "plugin": "gain"})).unwrap();
            e.execute("mix.insert_state", &json!({"track": t.0, "slot": slot, "state": soundcraft_model::b64::encode(b"last known")})).unwrap();
        }
        let song = dir.join("Song.scraft");
        e.execute("session.save_as", &json!({"path": song})).unwrap();
        (e, song, [(t, 0), (t, 1)])
    }

    fn settings(e: &Engine, (track, slot): (TrackId, usize)) -> Vec<u8> {
        e.session().track(track).unwrap().mixer.inserts[slot].as_ref().unwrap().state_bytes().unwrap()
    }

    fn wait_for(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(20), "it never came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Files of that name in the folders under `root`.
    fn named(root: &Path, name: &str) -> usize {
        std::fs::read_dir(root).into_iter().flatten().flatten().filter(|d| d.path().join(name).is_file()).count()
    }

    /// Stop put a take's clips in the session, and a plugin hangs before that is autosaved: the copy made for it
    /// holds them, so recovery must not add the notes again.
    #[test]
    fn a_copy_made_for_a_plugin_holds_the_midi_of_the_pass_that_stopped() {
        let dir = folder("never-answers-midi");
        let (root, (mut e, _, [a, _])) = (dir.join("Autosave"), asked(&dir));
        let track = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument", "format": "stereo"})).unwrap()["tracks"][0].clone();
        e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        saver.write(e.session_arc(), e.path.clone(), None);
        let inputs = crate::io::midi_record_inputs(&e);
        saver.begin_midi(MidiRecording { start: 0, punch: None, looped: None, devices: vec!["Keys".into()], inputs });
        saver.midi_played(vec![MidiTakeEvent { at: 10, device: 0, status: 0x90, data1: 60, data2: 100, echo: false }], Vec::new(), 48_000);
        saver.flush().unwrap();
        let clips = |e: &Engine| e.session().all_clips().count();
        let copy = || {
            let mut r = Engine::default();
            // (beside the folder there can be the list of plugins that don't answer)
            recover_held(&mut r, &std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path()).find(|d| d.is_dir()).unwrap());
            clips(&r)
        };
        assert_eq!(copy(), clips(&e) + 1, "until Stop, recovery places the notes");
        saver.midi_placed();
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        wait_for(|| named(&root, UNANSWERED) == 1 && copy() == clips(&e));
        drop(reading);
        drop(saver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_plugin_that_never_answers_leaves_a_recovery_copy_and_the_song_alone() {
        let dir = folder("never-answers");
        let (root, (e, song, [a, b])) = (dir.join("Autosave"), asked(&dir));
        let before = std::fs::read(&song).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        // An autosave of the older session is still waiting its turn: the copy is the newer one.
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.write(e.session_arc(), e.path.clone(), None);
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        reading.answered(Some((b"new".to_vec(), false)));
        reading.asking(b, "b", "B");
        wait_for(|| named(&root, UNANSWERED) == 1);
        // (killed here; ending the writer lets its folder go as that would)
        drop(saver);
        let left = leftovers(&root);
        assert_eq!(left.len(), 1);
        assert_eq!(unanswering(&root), BTreeSet::from(["b".to_owned()]));
        assert_eq!(left[0].unanswered, Some(Unanswered { plugin: "B".into(), track: "Vox".into(), others: false }));
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!((settings(&r, a), settings(&r, b)), (b"new".to_vec(), b"last known".to_vec()));
        assert_eq!(std::fs::read(&song).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether the plugin that hangs is asked first or last, a knob turned since on the other one is in the copy, and the
    /// copy says whether what only that plugin knows can be missing. Settings too large for a session are missing too.
    #[test]
    fn a_recovery_copy_tells_of_the_plugins_whose_settings_it_lacks() {
        for (hangs_first, too_large) in [(true, false), (false, false), (false, true)] {
            let dir = folder(&format!("hangs-{hangs_first}-{too_large}"));
            let (root, (mut e, _, [a, b])) = (dir.join("Autosave"), asked(&dir));
            for i in e.session_mut().track_mut(a.0).unwrap().mixer.inserts.iter_mut().flatten() {
                i.plugin = "clap:org.soundcraft.test.none".into();
            }
            e.session_mut().track_mut(b.0).unwrap().mixer.inserts[b.1].as_mut().unwrap().params.insert("gain".into(), -7.5);
            std::thread::sleep(Duration::from_millis(20));
            let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
            let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
            if !hangs_first {
                reading.asking(b, "b", "B");
                let settings = if too_large { vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1] } else { b"new".to_vec() };
                reading.answered(Some((settings, false)));
            }
            reading.asking(a, "a", "A");
            wait_for(|| named(&root, SESSION) == 1);
            drop(saver);
            let left = leftovers(&root);
            assert_eq!(left[0].unanswered.as_ref().unwrap().others, hangs_first || too_large);
            let mut r = Engine::default();
            recover(&mut r, &left[0]).unwrap();
            let other = r.session().track(b.0).unwrap().mixer.inserts[b.1].as_ref().unwrap();
            assert_eq!(other.params.get("gain"), Some(&-7.5));
            assert_eq!(settings(&r, b), if hangs_first || too_large { b"last known".to_vec() } else { b"new".to_vec() });
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_recovery_copy_that_could_not_be_written_is_tried_again() {
        let dir = folder("copy-again");
        let (root, (e, _, [a, _])) = (dir.join("Autosave"), asked(&dir));
        std::thread::sleep(Duration::from_millis(20));
        // A file where the folder has to go.
        std::fs::write(&root, "").unwrap();
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        wait_for(|| saver.failure().is_some());
        std::fs::remove_file(&root).unwrap();
        wait_for(|| named(&root, SESSION) == 1);
        drop(saver);
        assert!(leftovers(&root)[0].unanswered.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A second plugin is late too, and its copy can't be written: the first copy stays, and still names its plugin.
    #[test]
    fn a_recovery_copy_keeps_its_note_when_the_next_one_cannot_be_written() {
        let dir = folder("copy-keeps-note");
        let (root, (e, _, [a, b])) = (dir.join("Autosave"), asked(&dir));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        let note = || noted(&root);
        reading.asking(a, "a", "A");
        wait_for(|| saver.worked());
        let (folder, _) = note().unwrap();
        // A folder where the session file has to go.
        std::fs::rename(folder.join(SESSION), folder.join("aside")).unwrap();
        std::fs::create_dir(folder.join(SESSION)).unwrap();
        reading.answered(Some((b"A".to_vec(), false)));
        reading.asking(b, "b", "B");
        wait_for(|| saver.failure().is_some());
        // (each new try names its own plugin for a moment)
        wait_for(|| note().is_some_and(|(_, plugin)| plugin == "A"));
        drop((reading, saver));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A crash before the next copy is there leaves the last one with the next one's note: it still tells that the plugin
    /// the last one was written for may be missing.
    #[test]
    fn the_note_of_the_next_copy_does_not_hide_what_the_last_one_misses() {
        let late = |plugin: &str| Unanswered { plugin: plugin.into(), track: "Vox".into(), others: false };
        let text = |u: &Unanswered| serde_json::to_vec(u).unwrap();
        let beside = |last: Option<&Unanswered>| {
            let note = note_beside_last(&late("B"), Some(&text(&late("B"))), last.map(text).as_ref()).unwrap().unwrap();
            serde_json::from_slice::<Unanswered>(&note).unwrap()
        };
        assert_eq!(beside(Some(&late("A"))), Unanswered { others: true, ..late("B") });
        assert_eq!(beside(None), late("B"));
        assert_eq!(beside(Some(&late("B"))), late("B"));
    }

    fn noted(root: &Path) -> Option<(PathBuf, String)> {
        let folder = std::fs::read_dir(root).ok()?.flatten().find(|d| d.path().join(UNANSWERED).is_file())?.path();
        let note: Unanswered = serde_json::from_slice(&std::fs::read(folder.join(UNANSWERED)).ok()?).ok()?;
        Some((folder, note.plugin))
    }

    /// The second copy is there for recovery, though writing it failed further on: the note names its plugin.
    #[test]
    fn a_note_goes_with_the_copy_that_recovery_takes() {
        let dir = folder("note-of-the-newest");
        let (root, (e, _, [a, b])) = (dir.join("Autosave"), asked(&dir));
        std::thread::sleep(Duration::from_millis(20));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        wait_for(|| saver.worked());
        // In the way of the file that is replaced after the checkpoint is published.
        let blocker = noted(&root).unwrap().0.join("session.tmp");
        std::fs::create_dir(&blocker).unwrap();
        reading.answered(Some((b"new".to_vec(), false)));
        reading.asking(b, "b", "B");
        wait_for(|| saver.failure().is_some());
        drop((reading, saver));
        std::fs::remove_dir(&blocker).unwrap();
        assert_eq!(noted(&root).unwrap().1, "B");
        let left = leftovers(&root);
        let mut r = Engine::default();
        recover(&mut r, &left[0]).unwrap();
        assert_eq!(settings(&r, a), b"new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_that_could_not_be_written_is_tried_again_while_the_plugin_is_late() {
        let dir = folder("note-again");
        let (root, (e, _, [a, b])) = (dir.join("Autosave"), asked(&dir));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.flush().unwrap();
        let folder = std::fs::read_dir(&root).unwrap().flatten().find(|d| d.path().join(SESSION).is_file()).unwrap().path();
        let blocker = folder.join("unanswered-plugin.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        reading.answered(Some((b"new".to_vec(), false)));
        reading.asking(b, "b", "B");
        let new = soundcraft_model::b64::encode(b"new");
        wait_for(|| std::fs::read_to_string(folder.join(SESSION)).is_ok_and(|s| s.contains(&new)));
        assert!(noted(&root).is_none());
        std::fs::remove_dir(&blocker).unwrap();
        wait_for(|| noted(&root).is_some_and(|(_, plugin)| plugin == "B"));
        drop((reading, saver));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first copy is still what recovery offers when the next write fails: its note is written once that works,
    /// though the plugin has answered by then.
    #[test]
    fn a_note_still_owed_outlives_a_write_that_failed() {
        let dir = folder("note-after-a-failed-write");
        let (root, (mut e, _, [a, _])) = (dir.join("Autosave"), asked(&dir));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.flush().unwrap();
        saver.worked();
        let folder = std::fs::read_dir(&root).unwrap().flatten().find(|d| d.path().join(SESSION).is_file()).unwrap().path();
        let blocker = folder.join("unanswered-plugin.tmp");
        std::fs::create_dir(&blocker).unwrap();
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        wait_for(|| saver.worked());
        reading.answered(None);
        reading.finish();
        // In the way of the next checkpoint.
        std::fs::remove_file(folder.join(SESSION)).unwrap();
        std::fs::create_dir(folder.join(SESSION)).unwrap();
        e.session_mut().name = "Later".into();
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.flush().unwrap_err();
        assert!(noted(&root).is_none());
        std::fs::remove_dir(&blocker).unwrap();
        wait_for(|| noted(&root).is_some_and(|(_, plugin)| plugin == "A"));
        let left = Leftover::newest(folder.clone()).unwrap();
        assert_ne!(left.name, "Later");
        assert_eq!(left.unanswered().map(|u| u.plugin.as_str()), Some("A"));
        drop(saver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_note_that_could_not_be_removed_goes_later() {
        let dir = folder("note-in-use");
        let (root, (e, _, [a, _])) = (dir.join("Autosave"), asked(&dir));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        reading.asking(a, "a", "A");
        wait_for(|| saver.worked());
        reading.answered(None);
        reading.finish();
        let note = noted(&root).unwrap().0.join(UNANSWERED);
        let text = std::fs::read(&note).unwrap();
        // (a folder can't be removed as a file)
        std::fs::remove_file(&note).unwrap();
        std::fs::create_dir(&note).unwrap();
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.flush().unwrap();
        std::fs::remove_dir(&note).unwrap();
        std::fs::write(&note, text).unwrap();
        wait_for(|| !note.exists());
        drop(saver);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The old render must not play beside new settings. A plugin that only wrote its settings differently keeps it.
    #[test]
    fn a_recovery_copy_unfreezes_a_track_whose_plugin_changed() {
        for (how, same_sound) in [("read", false), ("known", false), ("value", false), ("read", true), ("value", true)] {
            let dir = folder(&format!("frozen-{how}-{same_sound}"));
            let (root, (mut e, song, [a, b])) = (dir.join("Autosave"), asked(&dir));
            record(&mut e, 0.5);
            e.execute("track.freeze", &json!({"tracks": [a.0.0], "value": true})).unwrap();
            e.execute("session.save_as", &json!({"path": song})).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            let mut known = KnownSettings::default();
            match how {
                "known" => known.states.push((a, b"new".to_vec(), same_sound)),
                "value" => known.params.push((a, "gain".into(), -7.5, same_sound)),
                _ => {}
            }
            let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
            let reading = saver.watch(e.session_arc(), e.path.clone(), None, known);
            if how == "read" {
                reading.asking(a, "a", "A");
                reading.answered(Some((b"new".to_vec(), same_sound)));
            }
            reading.asking(b, "b", "B");
            wait_for(|| saver.worked());
            drop((reading, saver));
            let mut r = Engine::default();
            recover(&mut r, &leftovers(&root)[0]).unwrap();
            let track = r.session().track(a.0).unwrap();
            assert_eq!(track.frozen, same_sound, "{how}");
            let plugin = track.mixer.inserts[a.1].as_ref().unwrap();
            let new = if how == "value" { plugin.params.get("gain") == Some(&-7.5) } else { plugin.state_bytes().unwrap() == b"new" };
            assert!(new, "{how}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn an_autosave_after_a_late_answer_replaces_the_recovery_copy() {
        let dir = folder("late-answer");
        let (root, (mut e, _, [a, b])) = (dir.join("Autosave"), asked(&dir));
        std::thread::sleep(Duration::from_millis(20));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(30));
        let reading = saver.watch(e.session_arc(), e.path.clone(), None, KnownSettings::default());
        // Two are late, one after the other: the copy goes with the times.
        for (slot, name) in [(a, "A"), (b, "B")] {
            reading.asking(slot, name, name);
            wait_for(|| {
                std::fs::read_dir(&root).into_iter().flatten().flatten().any(|d| {
                    std::fs::read(d.path().join(UNANSWERED))
                        .ok()
                        .and_then(|u| serde_json::from_slice::<Unanswered>(&u).ok())
                        .is_some_and(|u| u.plugin == name)
                })
            });
            reading.answered(Some((name.as_bytes().to_vec(), false)));
        }
        let (states, late) = reading.finish();
        assert_eq!(late, ["A", "B"]);
        assert_eq!(unanswering(&root).len(), 2, "were the app ended here, neither would be asked in the next run");
        late.iter().for_each(|id| saver.answers(id));
        assert_eq!(states, [(a.0, a.1, b"A".to_vec()), (b.0, b.1, b"B".to_vec())]);
        e.session_mut().name = "Later".into();
        saver.write(e.session_arc(), e.path.clone(), None);
        saver.flush().unwrap();
        assert!(unanswering(&root).is_empty());
        assert_eq!((named(&root, SESSION), named(&root, UNANSWERED)), (1, 0));
        drop(saver);
        assert_eq!(leftovers(&root)[0].name, "Later");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugins_that_answer_in_time_leave_nothing_behind() {
        let dir = folder("answers-in-time");
        let (root, (e, _, [a, _])) = (dir.join("Autosave"), asked(&dir));
        let saver = Autosaver::with_answer_time(root.clone(), Duration::from_millis(40));
        let reading = saver.watch(e.session_arc(), None, None, KnownSettings::default());
        reading.asking(a, "a", "A");
        reading.answered(None);
        assert_eq!(reading.finish(), (Vec::new(), Vec::new()));
        std::thread::sleep(Duration::from_millis(120));
        saver.flush().unwrap();
        assert!(!root.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
